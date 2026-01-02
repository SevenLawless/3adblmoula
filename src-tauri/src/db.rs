// SQLite-based caching and persistence layer
use rusqlite::{Connection, params, OptionalExtension};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use dirs;

const SCHEMA_VERSION: i32 = 1;

// Global database connection (cached)
static DB_CONNECTION: OnceLock<Mutex<Connection>> = OnceLock::new();

/// Get the database file path (same directory as music_config.json)
pub fn get_db_path() -> PathBuf {
    let music_dir = dirs::audio_dir()
        .or_else(|| dirs::home_dir().map(|p| p.join("Music")))
        .expect("Could not find music directory");
    
    music_dir.join("music_dl.db")
}

/// Get or initialize the cached database connection
fn get_connection() -> &'static Mutex<Connection> {
    DB_CONNECTION.get_or_init(|| {
        let conn = Connection::open(get_db_path()).expect("Failed to open database");
        
        // Enable WAL mode for better concurrency
        conn.execute_batch("PRAGMA journal_mode=WAL;").ok();
        
        // Enable foreign keys
        conn.execute_batch("PRAGMA foreign_keys=ON;").ok();
        
        // Ensure download_history has all required columns (for existing databases)
        // Check if title column exists
        let has_title_result = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('download_history') WHERE name='title'",
            [],
            |row| row.get::<_, i32>(0).map(|count| count > 0)
        );
        
        if let Ok(has_title) = has_title_result {
            if !has_title {
                println!("→ Migrating download_history table schema...");
                
                // Add the missing columns
                let _ = conn.execute_batch("
                    ALTER TABLE download_history ADD COLUMN title TEXT;
                    ALTER TABLE download_history ADD COLUMN artist TEXT;
                    ALTER TABLE download_history ADD COLUMN duration_seconds INTEGER;
                ");
                
                // Try to populate from tracks table
                let _ = conn.execute("
                    UPDATE download_history 
                    SET title = (SELECT title FROM tracks WHERE tracks.songlink_entity_id = download_history.songlink_entity_id),
                        artist = (SELECT artist FROM tracks WHERE tracks.songlink_entity_id = download_history.songlink_entity_id)
                    WHERE title IS NULL
                ", []);
                
                println!("✓ Download history schema updated");
            }
        }
        
        Mutex::new(conn)
    })
}

/// Initialize or open the database with proper configuration
pub fn init_db() -> Result<Connection, rusqlite::Error> {
    let db_path = get_db_path();
    let conn = Connection::open(&db_path)?;
    
    // Enable WAL mode for better concurrency
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    
    // Enable foreign keys
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    
    // Check schema version
    let current_version = get_schema_version(&conn)?;
    
    if current_version == 0 {
        // First time - create schema
        create_schema(&conn)?;
    } else if current_version < SCHEMA_VERSION {
        // Migration needed
        migrate_schema(&conn, current_version, SCHEMA_VERSION)?;
    }
    
    // Always check for missing columns in download_history (handles pre-migration databases)
    ensure_download_history_columns(&conn)?;
    
    Ok(conn)
}

/// Get current schema version
fn get_schema_version(conn: &Connection) -> Result<i32, rusqlite::Error> {
    // Check if schema_version table exists
    let table_exists: bool = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_version'",
        [],
        |row| row.get(0)
    ).map(|count: i32| count > 0)?;
    
    if !table_exists {
        return Ok(0);
    }
    
    // Get version
    conn.query_row(
        "SELECT version FROM schema_version ORDER BY applied_at DESC LIMIT 1",
        [],
        |row| row.get(0)
    ).optional()
    .map(|v| v.unwrap_or(0))
}

/// Create initial schema
fn create_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch("
        -- Schema versioning table
        CREATE TABLE schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );
        
        -- Main track table (song.link entity ID or URL as primary key)
        CREATE TABLE tracks (
            songlink_entity_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            spotify_url TEXT,
            youtube_url TEXT,
            tidal_url TEXT,
            amazon_url TEXT,
            apple_music_url TEXT,
            soundcloud_url TEXT,
            deezer_url TEXT,
            thumbnail_url TEXT,
            cached_at TEXT NOT NULL,
            last_verified TEXT
        );
        
        -- URL mapping (any input URL → song.link entity)
        CREATE TABLE url_to_track (
            source_url TEXT PRIMARY KEY,
            songlink_entity_id TEXT NOT NULL,
            resolved_at TEXT NOT NULL,
            FOREIGN KEY (songlink_entity_id) REFERENCES tracks(songlink_entity_id)
        );
        CREATE INDEX idx_url_to_track_entity ON url_to_track(songlink_entity_id);
        
        -- YouTube search cache (for local files)
        CREATE TABLE youtube_search_cache (
            search_query TEXT PRIMARY KEY,
            youtube_url TEXT NOT NULL,
            cached_at TEXT NOT NULL,
            hit_count INTEGER DEFAULT 0
        );
        
        -- Download history (source of truth for what files exist)
        CREATE TABLE download_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            songlink_entity_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            quality TEXT NOT NULL,
            source_platform TEXT NOT NULL,
            file_path TEXT NOT NULL,
            file_size INTEGER NOT NULL,
            downloaded_at TEXT NOT NULL,
            verified_at TEXT,
            verification_status TEXT NOT NULL DEFAULT 'unverified',
            duration_seconds INTEGER,
            FOREIGN KEY (songlink_entity_id) REFERENCES tracks(songlink_entity_id)
        );
        
        -- Download queue for queued downloads
        CREATE TABLE download_queue (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            url TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            quality TEXT NOT NULL,
            priority INTEGER DEFAULT 0,
            status TEXT DEFAULT 'pending',
            added_at TEXT NOT NULL,
            started_at TEXT,
            completed_at TEXT,
            error_message TEXT,
            retry_count INTEGER DEFAULT 0
        );
        CREATE INDEX idx_downloads_entity_id ON download_history(songlink_entity_id);
        CREATE INDEX idx_downloads_file_path ON download_history(file_path);
        
        -- Playlist state cache
        CREATE TABLE playlists (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            source_url TEXT NOT NULL,
            last_synced_at TEXT NOT NULL,
            track_count INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX idx_playlists_source_url ON playlists(source_url);
        
        CREATE TABLE playlist_tracks (
            playlist_id INTEGER NOT NULL,
            songlink_entity_id TEXT NOT NULL,
            original_url TEXT NOT NULL,
            position INTEGER NOT NULL,
            added_at TEXT NOT NULL,
            FOREIGN KEY (playlist_id) REFERENCES playlists(id) ON DELETE CASCADE,
            FOREIGN KEY (songlink_entity_id) REFERENCES tracks(songlink_entity_id),
            PRIMARY KEY (playlist_id, position)
        );
        CREATE INDEX idx_playlist_tracks_entity ON playlist_tracks(playlist_id, songlink_entity_id);
    ")?;
    
    // Record schema version
    conn.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (?1, datetime('now'))",
        params![SCHEMA_VERSION]
    )?;
    
    println!("✓ Database schema v{} created at: {:?}", SCHEMA_VERSION, get_db_path());
    
    Ok(())
}

/// Migrate schema from old version to new version
fn migrate_schema(conn: &Connection, from: i32, to: i32) -> Result<(), rusqlite::Error> {
    println!("Migrating database schema from v{} to v{}", from, to);
    
    // Future migrations will go here
    // For now, we only have v1
    
    // Record new schema version
    conn.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (?1, datetime('now'))",
        params![to]
    )?;
    
    Ok(())
}

/// Check if download_history has the new columns and add them if missing
/// This handles databases created before the title/artist/duration columns were added
fn ensure_download_history_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    // Check if title column exists
    let has_title: bool = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('download_history') WHERE name='title'",
        [],
        |row| row.get::<_, i32>(0).map(|count| count > 0)
    )?;
    
    if !has_title {
        println!("→ Adding missing columns to download_history table...");
        
        // Add the missing columns
        conn.execute_batch("
            ALTER TABLE download_history ADD COLUMN title TEXT;
            ALTER TABLE download_history ADD COLUMN artist TEXT;
            ALTER TABLE download_history ADD COLUMN duration_seconds INTEGER;
        ")?;
        
        // Try to populate the new columns from tracks table where possible
        conn.execute("
            UPDATE download_history 
            SET title = (SELECT title FROM tracks WHERE tracks.songlink_entity_id = download_history.songlink_entity_id),
                artist = (SELECT artist FROM tracks WHERE tracks.songlink_entity_id = download_history.songlink_entity_id)
            WHERE title IS NULL
        ", [])?;
        
        println!("✓ Updated download_history schema");
    }
    
    Ok(())
}

// ============================================================================
// Track and URL Mapping Operations
// ============================================================================

#[derive(Debug, Clone)]
pub struct Track {
    pub songlink_entity_id: String,
    pub title: String,
    pub artist: String,
    pub spotify_url: Option<String>,
    pub youtube_url: Option<String>,
    pub tidal_url: Option<String>,
    pub amazon_url: Option<String>,
    pub apple_music_url: Option<String>,
    pub soundcloud_url: Option<String>,
    pub deezer_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub cached_at: String,
    pub last_verified: Option<String>,
}

/// Get track by song.link entity ID
pub fn get_track(entity_id: &str) -> Result<Option<Track>, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.query_row(
        "SELECT songlink_entity_id, title, artist, spotify_url, youtube_url, tidal_url, 
                amazon_url, apple_music_url, soundcloud_url, deezer_url, thumbnail_url, 
                cached_at, last_verified 
         FROM tracks WHERE songlink_entity_id = ?1",
        params![entity_id],
        |row| {
            Ok(Track {
                songlink_entity_id: row.get(0)?,
                title: row.get(1)?,
                artist: row.get(2)?,
                spotify_url: row.get(3)?,
                youtube_url: row.get(4)?,
                tidal_url: row.get(5)?,
                amazon_url: row.get(6)?,
                apple_music_url: row.get(7)?,
                soundcloud_url: row.get(8)?,
                deezer_url: row.get(9)?,
                thumbnail_url: row.get(10)?,
                cached_at: row.get(11)?,
                last_verified: row.get(12)?,
            })
        }
    ).optional()
}

/// Save or update track
pub fn save_track(track: &Track) -> Result<(), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.execute(
        "INSERT OR REPLACE INTO tracks 
         (songlink_entity_id, title, artist, spotify_url, youtube_url, tidal_url, 
          amazon_url, apple_music_url, soundcloud_url, deezer_url, thumbnail_url, 
          cached_at, last_verified)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            &track.songlink_entity_id,
            &track.title,
            &track.artist,
            &track.spotify_url,
            &track.youtube_url,
            &track.tidal_url,
            &track.amazon_url,
            &track.apple_music_url,
            &track.soundcloud_url,
            &track.deezer_url,
            &track.thumbnail_url,
            &track.cached_at,
            &track.last_verified,
        ]
    )?;
    
    Ok(())
}

/// Get entity ID by source URL
pub fn get_cached_entity_id(source_url: &str) -> Result<Option<String>, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.query_row(
        "SELECT songlink_entity_id FROM url_to_track WHERE source_url = ?1",
        params![source_url],
        |row| row.get(0)
    ).optional()
}

/// Save URL to entity ID mapping
pub fn save_url_mapping(source_url: &str, entity_id: &str) -> Result<(), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.execute(
        "INSERT OR REPLACE INTO url_to_track (source_url, songlink_entity_id, resolved_at)
         VALUES (?1, ?2, datetime('now'))",
        params![source_url, entity_id]
    )?;
    
    Ok(())
}

// ============================================================================
// YouTube Search Cache Operations
// ============================================================================

/// Get cached YouTube URL for a search query
pub fn get_youtube_search_cache(query: &str) -> Result<Option<String>, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    let result = conn.query_row(
        "SELECT youtube_url FROM youtube_search_cache WHERE search_query = ?1",
        params![query],
        |row| row.get(0)
    ).optional()?;
    
    // Increment hit count if found
    if result.is_some() {
        conn.execute(
            "UPDATE youtube_search_cache SET hit_count = hit_count + 1 WHERE search_query = ?1",
            params![query]
        )?;
    }
    
    Ok(result)
}

/// Save YouTube search result
pub fn save_youtube_search_cache(query: &str, youtube_url: &str) -> Result<(), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.execute(
        "INSERT OR REPLACE INTO youtube_search_cache (search_query, youtube_url, cached_at, hit_count)
         VALUES (?1, ?2, datetime('now'), 0)",
        params![query, youtube_url]
    )?;
    
    Ok(())
}

// ============================================================================
// Cache Statistics and Maintenance
// ============================================================================

#[derive(Debug, Clone)]
pub struct CacheStats {
    pub total_tracks: usize,
    pub total_url_mappings: usize,
    pub total_youtube_cache: usize,
    pub cache_size_mb: f64,
}

pub fn get_cache_stats() -> Result<CacheStats, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    let total_tracks: usize = conn.query_row(
        "SELECT COUNT(*) FROM tracks",
        [],
        |row| row.get(0)
    )?;
    
    let total_mappings: usize = conn.query_row(
        "SELECT COUNT(*) FROM url_to_track",
        [],
        |row| row.get(0)
    )?;
    
    let total_yt_cache: usize = conn.query_row(
        "SELECT COUNT(*) FROM youtube_search_cache",
        [],
        |row| row.get(0)
    )?;
    
    // Estimate database size
    let db_path = get_db_path();
    let size_mb = std::fs::metadata(&db_path)
        .map(|m| m.len() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);
    
    Ok(CacheStats {
        total_tracks,
        total_url_mappings: total_mappings,
        total_youtube_cache: total_yt_cache,
        cache_size_mb: size_mb,
    })
}

pub fn clear_old_cache(days: i64) -> Result<(usize, usize), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    let cutoff = chrono::Utc::now() - chrono::Duration::days(days);
    let cutoff_str = cutoff.to_rfc3339();
    
    let deleted_tracks = conn.execute(
        "DELETE FROM tracks WHERE last_verified IS NULL AND cached_at < ?1",
        params![cutoff_str]
    )?;
    
    let deleted_yt = conn.execute(
        "DELETE FROM youtube_search_cache WHERE hit_count = 0 AND cached_at < ?1",
        params![cutoff_str]
    )?;
    
    Ok((deleted_tracks, deleted_yt))
}

// ============================================================================
// Download History Operations
// ============================================================================

#[derive(Debug, Clone)]
pub struct DownloadRecord {
    pub id: i64,
    pub songlink_entity_id: String,
    pub title: String,
    pub artist: String,
    pub quality: String,
    pub source_platform: String,
    pub file_path: String,
    pub file_size: i64,
    pub downloaded_at: String,
}

pub fn save_download_record(
    entity_id: &str,
    title: &str,
    artist: &str,
    quality: &str,
    platform: &str,
    file_path: &str,
    file_size: i64,
) -> Result<i64, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.execute(
        "INSERT INTO download_history 
         (songlink_entity_id, title, artist, quality, source_platform, file_path, file_size, downloaded_at, verification_status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, datetime('now'), 'verified')",
        params![entity_id, title, artist, quality, platform, file_path, file_size]
    )?;
    
    Ok(conn.last_insert_rowid())
}

/// Check if track exists with same or better quality
pub fn check_existing_download(artist: &str, title: &str, requested_quality: &str) -> Result<Option<DownloadRecord>, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    // Quality ranking: lossless > high > normal
    let quality_rank = |q: &str| match q {
        "lossless" => 3,
        "high" => 2,
        "normal" => 1,
        _ => 0,
    };
    
    let requested_rank = quality_rank(requested_quality);
    
    let mut stmt = conn.prepare(
        "SELECT id, songlink_entity_id, title, artist, quality, source_platform, file_path, file_size, downloaded_at
         FROM download_history
         WHERE LOWER(TRIM(artist)) = LOWER(TRIM(?1))
           AND LOWER(TRIM(title)) = LOWER(TRIM(?2))
           AND verification_status = 'verified'
         ORDER BY downloaded_at DESC
         LIMIT 1"
    )?;
    
    let result = stmt.query_row(params![artist, title], |row| {
        Ok(DownloadRecord {
            id: row.get(0)?,
            songlink_entity_id: row.get(1)?,
            title: row.get(2)?,
            artist: row.get(3)?,
            quality: row.get(4)?,
            source_platform: row.get(5)?,
            file_path: row.get(6)?,
            file_size: row.get(7)?,
            downloaded_at: row.get(8)?,
        })
    }).optional()?;
    
    // Return existing download if same or better quality
    if let Some(record) = result {
        let existing_rank = quality_rank(&record.quality);
        if existing_rank >= requested_rank {
            return Ok(Some(record));
        }
    }
    
    Ok(None)
}

pub fn get_download_stats() -> Result<(usize, i64, usize), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    let total_downloads: usize = conn.query_row(
        "SELECT COUNT(*) FROM download_history",
        [],
        |row| row.get(0)
    )?;
    
    let total_size: i64 = conn.query_row(
        "SELECT COALESCE(SUM(file_size), 0) FROM download_history",
        [],
        |row| row.get(0)
    )?;
    
    let this_month: usize = conn.query_row(
        "SELECT COUNT(*) FROM download_history WHERE downloaded_at >= date('now', 'start of month')",
        [],
        |row| row.get(0)
    )?;
    
    Ok((total_downloads, total_size, this_month))
}

// ============================================================================
// Download Queue Operations
// ============================================================================

#[derive(Debug, Clone)]
pub struct QueueItem {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub artist: String,
    pub quality: String,
    pub priority: i32,
    pub status: String,
}

pub fn add_to_queue(
    url: &str,
    title: &str,
    artist: &str,
    quality: &str,
    priority: i32,
) -> Result<i64, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    conn.execute(
        "INSERT INTO download_queue (url, title, artist, quality, priority, status, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'pending', datetime('now'))",
        params![url, title, artist, quality, priority]
    )?;
    
    Ok(conn.last_insert_rowid())
}

pub fn get_pending_queue_items() -> Result<Vec<QueueItem>, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    let mut stmt = conn.prepare(
        "SELECT id, url, title, artist, quality, priority, status
         FROM download_queue
         WHERE status = 'pending'
         ORDER BY priority DESC, added_at ASC"
    )?;
    
    let items = stmt.query_map([], |row| {
        Ok(QueueItem {
            id: row.get(0)?,
            url: row.get(1)?,
            title: row.get(2)?,
            artist: row.get(3)?,
            quality: row.get(4)?,
            priority: row.get(5)?,
            status: row.get(6)?,
        })
    })?.collect::<Result<Vec<_>, _>>()?;
    
    Ok(items)
}

pub fn update_queue_status(id: i64, status: &str, error: Option<&str>) -> Result<(), rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    
    if let Some(err) = error {
        conn.execute(
            "UPDATE download_queue SET status = ?1, error_message = ?2, retry_count = retry_count + 1
             WHERE id = ?3",
            params![status, err, id]
        )?;
    } else {
        conn.execute(
            "UPDATE download_queue SET status = ?1, completed_at = datetime('now')
             WHERE id = ?2",
            params![status, id]
        )?;
    }
    
    Ok(())
}

pub fn clear_completed_queue() -> Result<usize, rusqlite::Error> {
    let conn = get_connection().lock().unwrap();
    let deleted = conn.execute(
        "DELETE FROM download_queue WHERE status = 'completed'",
        []
    )?;
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    
    #[test]
    fn test_db_init() {
        let conn = init_db().expect("Failed to initialize database");
        
        // Verify schema version
        let version = get_schema_version(&conn).expect("Failed to get schema version");
        assert_eq!(version, SCHEMA_VERSION);
        
        // Verify tables exist
        let table_count: i32 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
            [],
            |row| row.get(0)
        ).expect("Failed to count tables");
        
        assert!(table_count >= 6, "Expected at least 6 tables, got {}", table_count);
    }
}
