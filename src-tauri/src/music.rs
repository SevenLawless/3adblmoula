use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::path::{Path, PathBuf};
use std::fs;
use std::fs::File;
use std::io::Write;
use std::process::Command;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use sha2::{Sha256, Digest};
use rand::Rng;
use chrono::Utc;
use uuid::Uuid;
use std::sync::{Mutex, OnceLock};
use rand::seq::SliceRandom;
use colored::*;
use rodio::{Decoder, OutputStream, Sink};
use crate::db;

// Spotify Token Cache (global, thread-safe) - now includes credential info
static SPOTIFY_TOKEN_CACHE: OnceLock<Mutex<Option<CachedSpotifyToken>>> = OnceLock::new();
static CUSTOM_SPOTIFY_CREDENTIALS: OnceLock<Mutex<Option<(String, String)>>> = OnceLock::new();
static CURRENT_CREDENTIAL_INDEX: OnceLock<Mutex<usize>> = OnceLock::new();

#[derive(Clone)]
struct CachedSpotifyToken {
    access_token: String,
    expires_at: SystemTime,
    client_id: String, // Track which credential was used
}

// Multiple Spotify credential pairs for rate limit mitigation
// 4 verified working credentials for rotation
const SPOTIFY_CREDENTIALS: &[(&str, &str)] = &[
    ("5f573c9620494bae87890c0f08a60293", "212476d9b0f3472eaa762d90b19b0ba8"), // SpotiFLAC
    ("58cc456cc59e410c8dd0ef3e27d6cb7e", "59e3f2abd65d4f7eba85a0248c0b0773"), // Music Library Manager
    ("92717a9a32af44179707c172222499c7", "dbde010797dd4914af74fbd9401e0182"), // Track Finder Pro
    ("fb15137f526f4baaa7e2b7d9c4750daf", "73336226f25c459f91c9df3d588bea90"), // Playlist Sync Utility
];

// Get credentials (custom or sticky from pool)
fn get_spotify_credentials() -> (String, String) {
    // First check for custom credentials
    if let Some(cache) = CUSTOM_SPOTIFY_CREDENTIALS.get() {
        if let Some((id, secret)) = cache.lock().unwrap().clone() {
            if !id.is_empty() && !secret.is_empty() {
                return (id, secret);
            }
        }
    }
    
    // Use sticky credential from current index (doesn't change randomly)
    let index_cache = CURRENT_CREDENTIAL_INDEX.get_or_init(|| Mutex::new(0));
    let index = *index_cache.lock().unwrap();
    let creds = SPOTIFY_CREDENTIALS[index % SPOTIFY_CREDENTIALS.len()];
    (creds.0.to_string(), creds.1.to_string())
}

// Rotate to next credential in pool
fn rotate_spotify_credential() {
    let index_cache = CURRENT_CREDENTIAL_INDEX.get_or_init(|| Mutex::new(0));
    let mut index = index_cache.lock().unwrap();
    *index = (*index + 1) % SPOTIFY_CREDENTIALS.len();
}

// Set custom credentials
pub fn set_custom_spotify_credentials(client_id: String, client_secret: String) {
    let cache = CUSTOM_SPOTIFY_CREDENTIALS.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap();
    if client_id.is_empty() || client_secret.is_empty() {
        *guard = None;
        println!("Custom Spotify credentials cleared");
    } else {
        *guard = Some((client_id.clone(), client_secret));
        println!("Custom Spotify credentials set (ID: {}...)", &client_id[..8.min(client_id.len())]);
    }
    // Clear token cache to force re-auth with new credentials
    clear_spotify_token_cache();
}

const SPOTIFY_REDIRECT_URI: &str = "http://127.0.0.1:8888/callback";
const SPOTIFY_SCOPES: &str = "user-read-private user-read-email playlist-read-private playlist-read-collaborative";

const TIDAL_CLIENT_ID_B64: &str = "NkJEU1JkcEs5aHFFQlRnVQ==";
const TIDAL_CLIENT_SECRET_B64: &str = "eGV1UG1ZN25icFo5SUliTEFjUTkzc2hrYTFWTmhlVUFxTjZJY3N6alRHOD0=";

const TIDAL_API_URLS: &[&str] = &[
    "dm9nZWwucXFkbC5zaXRl",
    "bWF1cy5xcWRsLnNpdGU=",
    "aHVuZC5xcWRsLnNpdGU=",
    "a2F0emUucXFkbC5zaXRl",
    "d29sZi5xcWRsLnNpdGU=",
    "dGlkYWwua2lub3BsdXMub25saW5l",
    "dGlkYWwtYXBpLmJpbmltdW0ub3Jn",
    "dHJpdG9uLnNxdWlkLnd0Zg==",
];

const QOBUZ_APP_ID: &str = "798273057";
const AMAZON_REGIONS: &[&str] = &["us", "eu"];

// ============================================================================
// STEP 10: Runtime Tool Detection (Do NOT bundle binaries)
// ============================================================================

fn check_tool_available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub fn check_dependencies() -> Result<(), String> {
    let mut missing = Vec::new();
    let mut optional_missing = Vec::new();
    
    // Required: yt-dlp for YouTube downloads
    if !check_tool_available("yt-dlp") {
        missing.push("yt-dlp");
    }
    
    // Optional: ffmpeg for M4A->FLAC conversion and album art embedding
    if !check_tool_available("ffmpeg") {
        optional_missing.push("ffmpeg");
    }
    
    if !missing.is_empty() {
        return Err(format!(
            "Missing required tools: {}\n\nPlease install:\n  - yt-dlp: https://github.com/yt-dlp/yt-dlp#installation",
            missing.join(", ")
        ));
    }
    
    if !optional_missing.is_empty() {
        println!("{}", "? Optional tools not found:".yellow());
        println!("  - ffmpeg (for format conversion and album art)");
        println!("  Download: https://ffmpeg.org/download.html");
        println!("  Note: Downloads will work, but some features will be limited.\n");
    }
    
    Ok(())
}

// ============================================================================
// STEP 14: Retry Logic with Exponential Backoff
// ============================================================================

fn retry_with_backoff<F, T>(mut operation: F, max_attempts: u32, operation_name: &str) -> Result<T, String>
where
    F: FnMut() -> Result<T, String>,
{
    let mut attempt = 1;
    loop {
        match operation() {
            Ok(result) => return Ok(result),
            Err(e) => {
                if attempt >= max_attempts {
                    return Err(format!("{} failed after {} attempts: {}", operation_name, max_attempts, e));
                }
                
                let backoff_secs = 2u64.pow(attempt - 1).min(60); // 1, 2, 4, 8, 16, 32, 60, 60...
                println!("? {} attempt {}/{} failed: {}", operation_name, attempt, max_attempts, e);
                println!("  Retrying in {} seconds...", backoff_secs);
                std::thread::sleep(Duration::from_secs(backoff_secs));
                attempt += 1;
            }
        }
    }
}

// ============================================================================
// STEP 15: Structured Logging & Diagnostics
// ============================================================================

#[derive(Debug, Serialize)]
struct LogEntry {
    timestamp: String,
    level: String,
    event: String,
    details: HashMap<String, String>,
}

fn log_event(level: &str, event: &str, details: HashMap<String, String>) {
    let entry = LogEntry {
        timestamp: Utc::now().to_rfc3339(),
        level: level.to_string(),
        event: event.to_string(),
        details,
    };
    
    // For now, print to console. Later: write to file
    if level == "ERROR" || level == "WARN" {
        println!("[{}] {} - {:?}", entry.level, entry.event, entry.details);
    }
}

// ============================================================================
// STEP 12: Local Library Manager with Verification
// ============================================================================

pub fn verify_library() -> Result<(usize, usize), String> {
    let mut config = load_config();
    let mut verified = 0;
    let mut removed = 0;
    
    println!("Verifying library...");
    
    config.downloaded_tracks.retain_mut(|track| {
        let path = Path::new(&track.file_path);
        if path.exists() {
            // Update verification status
            track.verified = true;
            track.last_verified = Some(Utc::now().to_rfc3339());
            verified += 1;
            true
        } else {
            println!("  ? Missing: {} - {}", track.artist, track.title);
            removed += 1;
            false
        }
    });
    
    save_config(&config)?;
    Ok((verified, removed))
}

pub fn find_duplicates() -> Vec<(String, Vec<DownloadedTrack>)> {
    let config = load_config();
    let mut track_map: HashMap<String, Vec<DownloadedTrack>> = HashMap::new();
    
    for track in &config.downloaded_tracks {
        let key = format!("{}-{}", 
            track.artist.to_lowercase().trim(), 
            track.title.to_lowercase().trim()
        );
        track_map.entry(key).or_insert_with(Vec::new).push(track.clone());
    }
    
    track_map.into_iter()
        .filter(|(_, tracks)| tracks.len() > 1)
        .collect()
}

pub fn get_track_by_id(track_id: &str) -> Result<DownloadedTrack, String> {
    let config = load_config();
    config.downloaded_tracks
        .iter()
        .find(|t| t.id == track_id)
        .cloned()
        .ok_or_else(|| "Track not found in library".to_string())
}

pub fn upgrade_track_quality(old_track_id: &str, new_file_path: PathBuf, new_quality: &str, new_source: &str) -> Result<(), String> {
    let mut config = load_config();
    
    if let Some(track) = config.downloaded_tracks.iter_mut().find(|t| t.id == old_track_id) {
        // Remove old file if it exists
        if Path::new(&track.file_path).exists() {
            fs::remove_file(&track.file_path).ok();
        }
        
        // Update track info
        track.file_path = new_file_path.display().to_string();
        track.quality = new_quality.to_string();
        track.source_platform = new_source.to_string();
        track.file_size = fs::metadata(&new_file_path)
            .map(|m| m.len())
            .unwrap_or(0);
        track.verified = true;
        track.last_verified = Some(Utc::now().to_rfc3339());
        
        save_config(&config)?;
        println!("? Upgraded track quality: {} ? {}", old_track_id, new_quality);
        Ok(())
    } else {
        Err("Track not found".to_string())
    }
}

// ============================================================================
// STEP 13: Local Playback with Rodio (Offline-Only)
// ============================================================================

pub struct MusicPlayer {
    _stream: OutputStream,
    sink: Sink,
}

impl MusicPlayer {
    pub fn new() -> Result<Self, String> {
        let (_stream, stream_handle) = OutputStream::try_default()
            .map_err(|e| format!("Failed to open audio output: {}", e))?;
        
        let sink = Sink::try_new(&stream_handle)
            .map_err(|e| format!("Failed to create audio sink: {}", e))?;
        
        Ok(MusicPlayer { _stream, sink })
    }
    
    pub fn play_from_library(& self, track_id: &str) -> Result<(), String> {
        // STEP 12: Access only through library
        let track = get_track_by_id(track_id)?;
        
        // Verify file exists
        if !track.verified {
            return Err("Track not verified - run library verification first".to_string());
        }
        
        let path = Path::new(&track.file_path);
        if !path.exists() {
            return Err(format!("File not found: {}", track.file_path));
        }
        
        self.play_file(path)
    }
    
    pub fn play_file(&self, path: &Path) -> Result<(), String> {
        println!("Loading: {}...", path.display());
        
        let file = fs::File::open(path)
            .map_err(|e| format!("Failed to open file: {}", e))?;
        
        let source = Decoder::new(file)
            .map_err(|e| format!("Failed to decode audio: {}", e))?;
        
        self.sink.append(source);
        
        log_event("INFO", "playback_started", {
            let mut details = HashMap::new();
            details.insert("file".to_string(), path.display().to_string());
            details
        });
        
        Ok(())
    }
    
    pub fn pause(&self) {
        self.sink.pause();
        println!("? Paused");
    }
    
    pub fn resume(&self) {
        self.sink.play();
        println!("? Playing");
    }
    
    pub fn stop(&self) {
        self.sink.stop();
        println!("? Stopped");
    }
    
    pub fn set_volume(&self, volume: f32) {
        let clamped = volume.max(0.0).min(1.0);
        self.sink.set_volume(clamped);
        println!("?? Volume: {}%", (clamped * 100.0) as u32);
    }
    
    pub fn is_playing(&self) -> bool {
        !self.sink.is_paused() && !self.sink.empty()
    }
    
    pub fn wait_until_end(&self) {
        self.sink.sleep_until_end();
    }
}

// Data Structures
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SearchResult {
    pub title: String,
    pub artist: String,
    pub duration: String,
    pub url: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SpotifyToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UserProfile {
    pub display_name: String,
    pub email: Option<String>,
    pub image_url: Option<String>,
    pub spotify_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DownloadedTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: String,
    pub file_path: String,
    pub cover_url: Option<String>,
    pub downloaded_at: String,
    pub file_size: u64,
    pub quality: String,
    // STEP 12: Enhanced library tracking
    #[serde(default)]
    pub source_platform: String, // "tidal", "qobuz", "youtube", "amazon"
    #[serde(default)]
    pub verified: bool, // File exists and is valid
    #[serde(default)]
    pub last_verified: Option<String>, // Last verification timestamp
    #[serde(default)]
    pub format: String, // "flac", "mp3", "m4a", etc.
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub track_ids: Vec<String>,
    pub imported_tracks: Vec<SearchResult>,
    pub created_at: String,
    pub updated_at: String,
    pub cover_url: Option<String>,
    pub is_spotify_import: bool,
    #[serde(default)]
    pub source_url: Option<String>,
}

// STEP 3: Canonical Track Model
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CanonicalTrack {
    pub canonical_id: String,
    pub spotify_id: Option<String>,
    pub isrc: Option<String>,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u64,
    pub duration_str: String,
    pub source_platform: String,
    pub source_url: String,
    pub youtube_url: Option<String>,
    pub spotify_url: Option<String>,
    pub country: Option<String>,
    pub cover_url: Option<String>,
    pub resolved: bool,
    pub resolved_at: Option<String>,
    pub downloaded: bool,
    pub local_file_path: Option<String>,
    pub downloaded_at: Option<String>,
    pub file_size: Option<u64>,
    pub quality: Option<String>,
}

impl CanonicalTrack {
    pub fn from_search_result(sr: &SearchResult) -> Self {
        let canonical_id = if sr.url.contains("spotify.com") {
            format!("spotify:{}", sr.url.split('/').last().unwrap_or("unknown"))
        } else if sr.url.contains("youtube.com") || sr.url.contains("youtu.be") {
            format!("youtube:{}", sr.url.split('=').last().unwrap_or("unknown"))
        } else {
            format!("hash:{}", Self::hash_string(&sr.url))
        };

        CanonicalTrack {
            canonical_id,
            spotify_id: None,
            isrc: None,
            title: sr.title.clone(),
            artist: sr.artist.clone(),
            artists: vec![sr.artist.clone()],
            album: String::new(),
            duration_ms: 0,
            duration_str: sr.duration.clone(),
            source_platform: sr.source.clone(),
            source_url: sr.url.clone(),
            youtube_url: if sr.source == "youtube" { Some(sr.url.clone()) } else { None },
            spotify_url: if sr.source == "spotify" { Some(sr.url.clone()) } else { None },
            country: None,
            cover_url: sr.cover_url.clone(),
            resolved: false,
            resolved_at: None,
            downloaded: false,
            local_file_path: None,
            downloaded_at: None,
            file_size: None,
            quality: None,
        }
    }

    pub fn to_search_result(&self) -> SearchResult {
        SearchResult {
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration: self.duration_str.clone(),
            url: self.source_url.clone(),
            source: self.source_platform.clone(),
            cover_url: self.cover_url.clone(),
        }
    }

    fn hash_string(s: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(s.as_bytes());
        format!("{:x}", hasher.finalize())
    }
}

// STEP 5: Platform Availability
#[derive(Debug, Clone)]
pub struct PlatformAvailability {
    pub spotify: Option<PlatformEntity>,
    pub youtube: Option<PlatformEntity>,
    pub youtube_music: Option<PlatformEntity>,
    pub apple_music: Option<PlatformEntity>,
    pub tidal: Option<PlatformEntity>,
    pub soundcloud: Option<PlatformEntity>,
    pub deezer: Option<PlatformEntity>,
    pub amazon_music: Option<PlatformEntity>,
}

#[derive(Debug, Clone)]
pub struct PlatformEntity {
    pub url: String,
    pub entity_id: Option<String>,
    pub native_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SongLinkResponse {
    #[serde(rename = "linksByPlatform", default)]
    links_by_platform: HashMap<String, SongLinkPlatform>,
    #[serde(rename = "entitiesByUniqueId", default)]
    entities_by_unique_id: HashMap<String, SongLinkEntity>,
}

#[derive(Debug, Deserialize)]
struct SongLinkPlatform {
    url: String,
    #[serde(rename = "entityUniqueId", default)]
    entity_unique_id: Option<String>,
    #[serde(rename = "nativeAppUriMobile", default)]
    native_app_uri_mobile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SongLinkEntity {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(rename = "artistName", default)]
    artist_name: String,
    #[serde(rename = "thumbnailUrl", default)]
    thumbnail_url: Option<String>,
    #[serde(default)]
    isrc: Option<String>,
}

// Config
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MusicConfig {
    #[serde(default)]
    pub spotify_token: Option<SpotifyToken>,
    #[serde(default)]
    pub search_cache: HashMap<String, CachedSearch>,
    #[serde(default = "default_library_directory")]
    pub last_directory: PathBuf,
    #[serde(default)]
    pub user_profile: Option<UserProfile>,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub downloaded_tracks: Vec<DownloadedTrack>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CachedSearch {
    pub results: Vec<SearchResult>,
    pub timestamp: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SpotifyPlaylistInfo {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub track_count: u32,
    pub cover_url: Option<String>,
    pub spotify_url: String,
}

fn default_library_directory() -> PathBuf {
    dirs::audio_dir().unwrap_or_else(|| PathBuf::from("."))
}

impl Default for MusicConfig {
    fn default() -> Self {
        MusicConfig {
            spotify_token: None,
            search_cache: HashMap::new(),
            last_directory: default_library_directory(),
            user_profile: None,
            quality: String::from("high"),
            downloaded_tracks: Vec::new(),
            playlists: Vec::new(),
        }
    }
}

fn get_config_path() -> PathBuf {
    let mut path = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    path.push("music-downloader");
    fs::create_dir_all(&path).ok();
    path.push("config.json");
    path
}

pub fn save_config(config: &MusicConfig) -> Result<(), String> {
    let path = get_config_path();
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| format!("Failed to serialize config: {}", e))?;
    fs::write(&path, json)
        .map_err(|e| format!("Failed to write config: {}", e))?;
    Ok(())
}

pub fn load_config() -> MusicConfig {
    let path = get_config_path();
    if path.exists() {
        if let Ok(contents) = fs::read_to_string(&path) {
            if let Ok(config) = serde_json::from_str(&contents) {
                return config;
            }
        }
    }
    MusicConfig::default()
}

// Platform Availability Resolution (STEP 5)
pub fn resolve_platform_availability(canonical_track: &CanonicalTrack) -> Result<PlatformAvailability, String> {
    let url = &canonical_track.source_url;
    let encoded = urlencoding::encode(url);
    let api_url = format!("https://api.song.link/v1-alpha.1/links?url={}", encoded);
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    let response = client.get(&api_url)
        .send()
        .map_err(|e| format!("song.link request failed: {}", e))?;
    
    if !response.status().is_success() {
        return Err(format!("song.link API error: {}", response.status()));
    }
    
    let song_link: SongLinkResponse = response.json()
        .map_err(|e| format!("Failed to parse song.link response: {}", e))?;
    
    Ok(PlatformAvailability {
        spotify: extract_platform_entity(&song_link, "spotify"),
        youtube: extract_platform_entity(&song_link, "youtube"),
        youtube_music: extract_platform_entity(&song_link, "youtubeMusic"),
        apple_music: extract_platform_entity(&song_link, "appleMusic"),
        tidal: extract_platform_entity(&song_link, "tidal"),
        soundcloud: extract_platform_entity(&song_link, "soundcloud"),
        deezer: extract_platform_entity(&song_link, "deezer"),
        amazon_music: extract_platform_entity(&song_link, "amazonMusic"),
    })
}

fn extract_platform_entity(song_link: &SongLinkResponse, platform: &str) -> Option<PlatformEntity> {
    song_link.links_by_platform.get(platform).map(|link| {
        PlatformEntity {
            url: link.url.clone(),
            entity_id: link.entity_unique_id.clone(),
            native_id: link.native_app_uri_mobile.clone(),
        }
    })
}

// Extract ISRC from song.link response
fn extract_isrc(song_link: &SongLinkResponse) -> Option<String> {
    // Try to get ISRC from any entity in the response
    for entity in song_link.entities_by_unique_id.values() {
        if let Some(isrc) = &entity.isrc {
            if !isrc.is_empty() {
                return Some(isrc.clone());
            }
        }
    }
    None
}

pub fn enrich_canonical_track(track: &mut CanonicalTrack) -> Result<(), String> {
    let availability = resolve_platform_availability(track)?;
    
    if let Some(spotify) = availability.spotify {
        let url_str = spotify.url.clone();
        track.spotify_url = Some(spotify.url);
        if track.spotify_id.is_none() {
            track.spotify_id = url_str.split('/').last()
                .and_then(|s| s.split('?').next())
                .map(String::from);
        }
    }
    
    if let Some(youtube) = availability.youtube {
        track.youtube_url = Some(youtube.url);
    }
    
    track.resolved = true;
    track.resolved_at = Some(Utc::now().to_rfc3339());
    
    Ok(())
}

// Helper function to check if true lossless is available
pub fn has_true_lossless(availability: &PlatformAvailability) -> bool {
    availability.tidal.is_some() || availability.amazon_music.is_some()
}

// Fast cache check for song.link URLs.
// Used by UI flows to avoid blocking on extra work when we already have cached availability.
pub fn has_cached_availability(url: &str) -> bool {
    if let Ok(Some(entity_id)) = db::get_cached_entity_id(url) {
        if let Ok(Some(_)) = db::get_track(&entity_id) {
            return true;
        }
    }
    false
}

/// Check for existing download and handle duplicates
/// Returns: (should_download, existing_path, is_upgrade)
pub fn check_duplicate_before_download(
    artist: &str,
    title: &str,
    requested_quality: &str,
) -> Result<(bool, Option<String>, bool), String> {
    match db::check_existing_download(artist, title, requested_quality) {
        Ok(Some(existing)) => {
            // Quality comparison
            let quality_rank = |q: &str| match q {
                "lossless" => 3,
                "high" => 2,
                "normal" => 1,
                _ => 0,
            };
            
            let existing_rank = quality_rank(&existing.quality);
            let requested_rank = quality_rank(requested_quality);
            
            if requested_rank > existing_rank {
                // Quality upgrade requested
                Ok((true, Some(existing.file_path), true))
            } else if requested_rank == existing_rank {
                // Same quality - skip
                Ok((false, Some(existing.file_path), false))
            } else {
                // Lower quality requested - skip
                Ok((false, Some(existing.file_path), false))
            }
        }
        Ok(None) => Ok((true, None, false)),
        Err(e) => Err(format!("Failed to check for duplicates: {}", e)),
    }
}

// Helper function to resolve URL and get platform availability with platform URLs
pub fn resolve_url_with_availability(url: &str) -> Result<(SearchResult, PlatformAvailability, Option<String>, Option<String>), String> {
    use crate::db;
    
    // STEP 1: Check cache first
    if let Ok(Some(entity_id)) = db::get_cached_entity_id(url) {
        if let Ok(Some(track)) = db::get_track(&entity_id) {
            println!("✓ Using cached data for: {}", url);
            let result = track_to_availability(track);
            return result;
        }
    }
    
    println!("→ Fetching from song.link: {}", url);
    
    // STEP 2: Call song.link API with retry logic
    let fetch_songlink = || {
        let encoded = urlencoding::encode(url);
        let api_url = format!("https://api.song.link/v1-alpha.1/links?url={}", encoded);
        
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("HTTP client error: {}", e))?;
        
        let response = client.get(&api_url)
            .send()
            .map_err(|e| format!("song.link request failed: {}", e))?;
        
        if !response.status().is_success() {
            return Err(format!("song.link API error: HTTP {}", response.status()));
        }
        
        response.json::<SongLinkResponse>()
            .map_err(|e| format!("Failed to parse song.link response: {}", e))
    };
    
    let song_link = retry_with_backoff(fetch_songlink, 3, "song.link API")?;
    
    // STEP 3: Extract primary entity ID (for primary key)
    let entity_id = extract_primary_entity_id(&song_link)
        .unwrap_or_else(|| url.to_string()); // Fallback to URL if no entity
    
    // STEP 4: Extract metadata from song.link response
    // Priority: Spotify > Tidal > Apple Music > YouTube > Any other
    let mut title = String::new();
    let mut artist = String::new();
    let mut thumbnail_url: Option<String> = None;
    
    // Try to get metadata from preferred sources in order
    let preferred_keys = vec!["SPOTIFY_SONG", "TIDAL_SONG", "ITUNES_SONG", "YOUTUBE_VIDEO", "AMAZON_SONG"];
    
    for prefix in preferred_keys {
        for (key, entity) in &song_link.entities_by_unique_id {
            if key.starts_with(prefix) && !entity.title.is_empty() {
                title = entity.title.clone();
                artist = entity.artist_name.clone();
                thumbnail_url = entity.thumbnail_url.clone();
                break;
            }
        }
        if !title.is_empty() {
            break;
        }
    }
    
    // Fallback: use any entity with title
    if title.is_empty() {
        for entity in song_link.entities_by_unique_id.values() {
            if !entity.title.is_empty() {
                title = entity.title.clone();
                artist = entity.artist_name.clone();
                thumbnail_url = entity.thumbnail_url.clone();
                break;
            }
        }
    }
    
    // This should never happen if song.link returned valid data
    if title.is_empty() {
        return Err("No metadata found in song.link response".to_string());
    }
    
    // STEP 5: Extract platform availability
    let availability = PlatformAvailability {
        spotify: extract_platform_entity(&song_link, "spotify"),
        youtube: extract_platform_entity(&song_link, "youtube"),
        youtube_music: extract_platform_entity(&song_link, "youtubeMusic"),
        apple_music: extract_platform_entity(&song_link, "appleMusic"),
        tidal: extract_platform_entity(&song_link, "tidal"),
        soundcloud: extract_platform_entity(&song_link, "soundcloud"),
        deezer: extract_platform_entity(&song_link, "deezer"),
        amazon_music: extract_platform_entity(&song_link, "amazonMusic"),
    };
    
    // STEP 6: Create track record
    let track = db::Track {
        songlink_entity_id: entity_id.clone(),
        title: title.clone(),
        artist: artist.clone(),
        spotify_url: availability.spotify.as_ref().map(|p| p.url.clone()),
        youtube_url: availability.youtube.as_ref().map(|p| p.url.clone()),
        tidal_url: availability.tidal.as_ref().map(|p| p.url.clone()),
        amazon_url: availability.amazon_music.as_ref().map(|p| p.url.clone()),
        apple_music_url: availability.apple_music.as_ref().map(|p| p.url.clone()),
        soundcloud_url: availability.soundcloud.as_ref().map(|p| p.url.clone()),
        deezer_url: availability.deezer.as_ref().map(|p| p.url.clone()),
        thumbnail_url: thumbnail_url.clone(),
        cached_at: chrono::Utc::now().to_rfc3339(),
        last_verified: None,
    };
    
    // STEP 7: Save to database
    if let Err(e) = db::save_track(&track) {
        eprintln!("Warning: Failed to save track to cache: {}", e);
    }
    if let Err(e) = db::save_url_mapping(url, &entity_id) {
        eprintln!("Warning: Failed to save URL mapping to cache: {}", e);
    }
    
    // STEP 8: Build metadata for return
    let metadata = SearchResult {
        title,
        artist,
        duration: String::new(), // We don't have duration from song.link
        url: url.to_string(),
        cover_url: thumbnail_url,
        source: "song.link".to_string(),
    };
    
    // Extract Tidal URL for lossless downloads
    let tidal_url = availability.tidal.as_ref().map(|p| p.url.clone());
    
    // Extract Amazon Music URL as fallback for lossless
    let amazon_url = availability.amazon_music.as_ref().map(|p| p.url.clone());
    
    // Use Tidal if available, otherwise Amazon
    let lossless_url = tidal_url.or(amazon_url);
    
    Ok((metadata, availability, None, lossless_url))
}

// Helper: Extract primary entity ID from song.link response
fn extract_primary_entity_id(song_link: &SongLinkResponse) -> Option<String> {
    // Priority: Spotify > YouTube > Any other
    let preferred_prefixes = vec!["SPOTIFY::SONG", "YOUTUBE::VIDEO", "TIDAL::SONG", "AMAZON::SONG"];
    
    for prefix in preferred_prefixes {
        for key in song_link.entities_by_unique_id.keys() {
            if key.starts_with(prefix) {
                return Some(key.clone());
            }
        }
    }
    
    // Fallback: use first entity
    song_link.entities_by_unique_id.keys().next().cloned()
}

// Helper: Convert Track from DB to availability response
fn track_to_availability(track: db::Track) -> Result<(SearchResult, PlatformAvailability, Option<String>, Option<String>), String> {
    let entity_id = Some(track.songlink_entity_id.clone());
    
    let metadata = SearchResult {
        title: track.title,
        artist: track.artist,
        duration: String::new(),
        url: String::new(),
        cover_url: track.thumbnail_url,
        source: "cache".to_string(),
    };
    
    let availability = PlatformAvailability {
        spotify: track.spotify_url.map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        youtube: track.youtube_url.clone().map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        youtube_music: None,
        apple_music: track.apple_music_url.map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        tidal: track.tidal_url.clone().map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        soundcloud: track.soundcloud_url.map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        deezer: track.deezer_url.map(|url| PlatformEntity {
            url,
            entity_id: entity_id.clone(),
            native_id: None,
        }),
        amazon_music: track.amazon_url.clone().map(|url| PlatformEntity {
            url,
            entity_id,
            native_id: None,
        }),
    };
    
    let lossless_url = track.tidal_url.or(track.amazon_url);
    
    Ok((metadata, availability, None, lossless_url))
}

// PHASE 1: Tidal Downloader
#[derive(Debug, Clone)]
pub struct TidalDownloader {
    client: reqwest::blocking::Client,
    client_id: String,
    client_secret: String,
    api_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TidalTokenResponse {
    access_token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct TidalAPIResponse {
    #[serde(rename = "OriginalTrackUrl")]
    original_track_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct TidalSearchResponse {
    items: Vec<TidalTrack>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TidalTrack {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub isrc: String,
    #[serde(rename = "audioQuality", default)]
    pub audio_quality: String,
    #[serde(default)]
    pub duration: i32,
    #[serde(default)]
    pub album: TidalAlbum,
    #[serde(default)]
    pub artist: TidalArtist,
    #[serde(default)]
    pub artists: Vec<TidalArtist>,
    #[serde(default, rename = "mediaMetadata")]
    pub media_metadata: TidalMediaMetadata,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct TidalAlbum {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cover: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct TidalArtist {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct TidalMediaMetadata {
    #[serde(default)]
    pub tags: Vec<String>,
}

impl TidalDownloader {
    pub fn new() -> Result<Self, String> {
        let client_id = BASE64.decode(TIDAL_CLIENT_ID_B64)
            .map_err(|e| format!("Failed to decode Tidal client ID: {}", e))?;
        let client_secret = BASE64.decode(TIDAL_CLIENT_SECRET_B64)
            .map_err(|e| format!("Failed to decode Tidal client secret: {}", e))?;
        
        let client_id = String::from_utf8(client_id)
            .map_err(|e| format!("Invalid Tidal client ID: {}", e))?;
        let client_secret = String::from_utf8(client_secret)
            .map_err(|e| format!("Invalid Tidal client secret: {}", e))?;
        
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("Failed to create HTTP client: {}", e))?;
        
        Ok(TidalDownloader {
            client,
            client_id,
            client_secret,
            api_url: None,
        })
    }
    
    fn get_available_apis(&self) -> Result<Vec<String>, String> {
        let mut apis = Vec::new();
        for encoded in TIDAL_API_URLS {
            if let Ok(decoded) = BASE64.decode(encoded) {
                if let Ok(url_part) = String::from_utf8(decoded) {
                    apis.push(format!("https://{}", url_part));
                }
            }
        }
        
        if apis.is_empty() {
            return Err("No Tidal API URLs available".to_string());
        }
        
        Ok(apis)
    }
    
    fn get_access_token(&self) -> Result<String, String> {
        let auth_url = "https://auth.tidal.com/v1/oauth2/token";
        let form_data = format!("client_id={}&grant_type=client_credentials", self.client_id);
        
        let response = self.client
            .post(auth_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .body(form_data)
            .send()
            .map_err(|e| format!("Failed to request Tidal token: {}", e))?;
        
        if !response.status().is_success() {
            return Err(format!("Tidal auth failed: HTTP {}", response.status()));
        }
        
        let token_resp: TidalTokenResponse = response.json()
            .map_err(|e| format!("Failed to parse Tidal token response: {}", e))?;
        
        Ok(token_resp.access_token)
    }
    
    pub fn search_by_isrc(&self, isrc: &str) -> Result<TidalTrack, String> {
        let token = self.get_access_token()?;
        
        let search_url = format!(
            "https://api.tidal.com/v1/search/tracks?query={}&limit=50&offset=0&countryCode=US",
            urlencoding::encode(isrc)
        );
        
        let response = self.client
            .get(&search_url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .map_err(|e| format!("Tidal search failed: {}", e))?;
        
        if !response.status().is_success() {
            return Err(format!("Tidal search failed: HTTP {}", response.status()));
        }
        
        let search_resp: TidalSearchResponse = response.json()
            .map_err(|e| format!("Failed to parse Tidal search response: {}", e))?;
        
        for track in search_resp.items {
            if track.isrc == isrc {
                println!("Found Tidal track by ISRC: {} - {} (Quality: {})", 
                    track.artist.name, track.title, track.audio_quality);
                return Ok(track);
            }
        }
        
        Err(format!("No Tidal track found with ISRC: {}", isrc))
    }
    
    pub fn get_track_info(&self, track_id: i64) -> Result<TidalTrack, String> {
        let token = self.get_access_token()?;
        
        let track_url = format!(
            "https://api.tidal.com/v1/tracks/{}?countryCode=US",
            track_id
        );
        
        let response = self.client
            .get(&track_url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .map_err(|e| format!("Failed to get track info: {}", e))?;
        
        if !response.status().is_success() {
            return Err(format!("Failed to get track info: HTTP {}", response.status()));
        }
        
        let track: TidalTrack = response.json()
            .map_err(|e| format!("Failed to parse track info: {}", e))?;
        
        println!("Track: {} - {} (Quality: {})", track.artist.name, track.title, track.audio_quality);
        Ok(track)
    }
    
    pub fn get_download_url(&mut self, track_id: i64, quality: &str) -> Result<String, String> {
        let apis = self.get_available_apis()?;
        
        println!("Requesting download URL from {} APIs in parallel...", apis.len());
        
        // Use parallel requests like SpotiFLAC does
        use std::sync::mpsc;
        use std::thread;
        
        let (tx, rx) = mpsc::channel();
        let api_count = apis.len();
        
        // Spawn a thread for each API
        for api_url in apis {
            let tx = tx.clone();
            let track_id = track_id;
            let quality = quality.to_string();
            
            thread::spawn(move || {
                let url = format!("{}/track/?id={}&quality={}", api_url, track_id, quality);
                
                let client = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .build();
                
                if let Ok(client) = client {
                    if let Ok(response) = client.get(&url).send() {
                        if response.status().is_success() {
                            if let Ok(body) = response.text() {
                                // Try v2 format (object with manifest)
                                if let Ok(v2_resp) = serde_json::from_str::<serde_json::Value>(&body) {
                                    if let Some(manifest) = v2_resp["data"]["manifest"].as_str() {
                                        if !manifest.is_empty() {
                                            tx.send(Ok((api_url, format!("MANIFEST:{}", manifest)))).ok();
                                            return;
                                        }
                                    }
                                }
                                
                                // Try v1 format (array with OriginalTrackUrl)
                                if let Ok(v1_resp) = serde_json::from_str::<Vec<TidalAPIResponse>>(&body) {
                                    for item in v1_resp {
                                        if !item.original_track_url.is_empty() {
                                            tx.send(Ok((api_url, item.original_track_url))).ok();
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                
                tx.send(Err(format!("API {} failed", api_url))).ok();
            });
        }
        
        drop(tx); // Close the sending side
        
        // Collect results - return first success
        let mut errors = Vec::new();
        for _ in 0..api_count {
            match rx.recv() {
                Ok(Ok((api_url, download_url))) => {
                    println!("? Got download URL from: {}", api_url);
                    return Ok(download_url);
                }
                Ok(Err(e)) => errors.push(e),
                Err(_) => break,
            }
        }
        
        Err(format!("All {} Tidal proxy APIs failed. Errors: {:?}", api_count, errors))
    }
    
    pub fn download_file(&self, url: &str, output_path: &Path) -> Result<(), String> {
        println!("Downloading from Tidal...");
        
        let response = self.client
            .get(url)
            .timeout(Duration::from_secs(300)) // 5 minute timeout for large files
            .send()
            .map_err(|e| format!("Download failed: {}", e))?;
        
        let status = response.status();
        
        // Check Content-Type header
        if let Some(content_type) = response.headers().get("content-type") {
        }
        
        // Check Content-Length header
        if let Some(content_length) = response.headers().get("content-length") {
        }
        
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            return Err(format!("Download failed: HTTP {}", status));
        }
        
        let mut file = File::create(output_path)
            .map_err(|e| format!("Failed to create file: {}", e))?;
        
        let content = response.bytes()
            .map_err(|e| format!("Failed to read response: {}", e))?;
        
        // Check if content looks like audio data
        let first_bytes = &content[..12.min(content.len())];
        
        // FLAC files start with "fLaC"
        // MP3 files start with 0xFF 0xFB or ID3
        // M4A files have ftyp near the start
        let is_flac = content.len() > 4 && &content[0..4] == b"fLaC";
        let is_id3 = content.len() > 3 && &content[0..3] == b"ID3";
        let is_ftyp = content.len() > 8 && String::from_utf8_lossy(&content[4..8]) == "ftyp";
        
        
        file.write_all(&content)
            .map_err(|e| format!("Failed to write file: {}", e))?;
        
        let size_mb = content.len() as f64 / (1024.0 * 1024.0);
        println!("Downloaded: {:.2} MB", size_mb);
        
        // Warn if file seems too small for FLAC
        if size_mb < 10.0 && output_path.extension().map_or(false, |e| e == "flac") {
            println!("? Warning: File is only {:.2} MB - typical FLAC files are 20-50 MB", size_mb);
        }
        
        Ok(())
    }
    
    pub fn download_from_manifest(&self, manifest_b64: &str, output_path: &Path) -> Result<PathBuf, String> {
        println!("Processing manifest...");
        
        // Decode base64 manifest
        let manifest_bytes = BASE64.decode(manifest_b64)
            .map_err(|e| format!("Failed to decode manifest: {}", e))?;
        
        let manifest_str = String::from_utf8(manifest_bytes)
            .map_err(|e| format!("Invalid UTF-8 in manifest: {}", e))?;
        
        // Check if it's BTS format (JSON) or DASH format (XML)
        if manifest_str.trim_start().starts_with('{') {
            // BTS format - JSON with direct URLs
            self.download_from_bts_manifest(&manifest_str, output_path)
        } else if manifest_str.trim_start().starts_with('<') {
            // DASH format - XML with segments
            self.download_from_dash_manifest(&manifest_str, output_path)
        } else {
            Err("Unknown manifest format".to_string())
        }
    }
    
    fn download_from_bts_manifest(&self, manifest_json: &str, output_path: &Path) -> Result<PathBuf, String> {
        println!("Manifest: BTS format");
        
        // Parse BTS JSON
        let manifest: serde_json::Value = serde_json::from_str(manifest_json)
            .map_err(|e| format!("Failed to parse BTS manifest: {}", e))?;
        
        // Log the full manifest structure
        let mime_type = manifest["mimeType"].as_str().unwrap_or("unknown");
        let codecs = manifest["codecs"].as_str().unwrap_or("unknown");
        
        // Extract URL from urls array
        let urls = manifest["urls"].as_array()
            .ok_or("No URLs in BTS manifest")?;
        
        if urls.is_empty() {
            return Err("Empty URLs in BTS manifest".to_string());
        }
        
        let download_url = urls[0].as_str()
            .ok_or("Invalid URL in BTS manifest")?;
        
        
        // Determine if we need to convert the file
        // If mimeType is audio/mp4 or audio/aac, we need to convert to FLAC
        let needs_conversion = mime_type.contains("mp4") || 
                               mime_type.contains("aac") || 
                               codecs.contains("mp4a") ||
                               codecs.contains("aac");
        
        if needs_conversion {
            // Check if ffmpeg is available
            if !check_tool_available("ffmpeg") {
                println!("? ffmpeg not available - downloading as M4A instead of FLAC");
                println!("  Install ffmpeg for automatic FLAC conversion");
                let m4a_path = output_path.with_extension("m4a");
                self.download_file(download_url, &m4a_path)?;
                return Ok(m4a_path);
            }
            
            // Download to temp file first, then convert with ffmpeg
            println!("Downloading audio file (will convert to FLAC)...");
            let temp_path = output_path.with_extension("m4a.tmp");
            self.download_file(download_url, &temp_path)?;
            
            // Convert to FLAC using ffmpeg
            println!("Converting to FLAC...");
            let status = Command::new("ffmpeg")
                .args(&[
                    "-y", // Overwrite output
                    "-i", temp_path.to_str().unwrap(),
                    "-vn", // No video
                    "-c:a", "flac", // FLAC codec
                    output_path.to_str().unwrap()
                ])
                .output()
                .map_err(|e| format!("Failed to run ffmpeg: {}", e))?;
            
            // Remove temp file
            fs::remove_file(&temp_path).ok();
            
            if !status.status.success() {
                let stderr = String::from_utf8_lossy(&status.stderr);
                return Err(format!("ffmpeg conversion failed: {}", stderr));
            }
            
            println!("? Converted to FLAC successfully");
        } else {
            // Direct FLAC download
            println!("Downloading FLAC file...");
            self.download_file(download_url, output_path)?;
        }
        
        // Verify the downloaded file
        if let Ok(metadata) = fs::metadata(output_path) {
            let size_mb = metadata.len() as f64 / (1024.0 * 1024.0);
            
            // Read first few bytes to check format
            if let Ok(mut file) = File::open(output_path) {
                let mut header = [0u8; 4];
                if std::io::Read::read(&mut file, &mut header).is_ok() {
                    if &header == b"fLaC" {
                    } else {
                    }
                }
            }
        }
        
        Ok(output_path.to_path_buf())
    }
    
    fn download_from_dash_manifest(&self, manifest_xml: &str, output_path: &Path) -> Result<PathBuf, String> {
        println!("Manifest: DASH format (segments)");
        
        // Extract initialization and media URLs using regex (simple XML parsing)
        let init_regex = regex::Regex::new(r#"initialization="([^"]+)""#)
            .map_err(|e| format!("Regex error: {}", e))?;
        let media_regex = regex::Regex::new(r#"media="([^"]+)""#)
            .map_err(|e| format!("Regex error: {}", e))?;
        
        let init_url = init_regex.captures(manifest_xml)
            .and_then(|cap| cap.get(1))
            .map(|m| m.as_str().replace("&amp;", "&"))
            .ok_or("No initialization URL in manifest")?;
        
        let media_template = media_regex.captures(manifest_xml)
            .and_then(|cap| cap.get(1))
            .map(|m| m.as_str().replace("&amp;", "&"))
            .ok_or("No media URL in manifest")?;
        
        // Extract segment count
        let segment_regex = regex::Regex::new(r#"<S[^>]*r="(\d+)""#)
            .map_err(|e| format!("Regex error: {}", e))?;
        
        let mut segment_count = 1; // At least 1 segment
        for cap in segment_regex.captures_iter(manifest_xml) {
            if let Some(repeat) = cap.get(1) {
                if let Ok(repeat_val) = repeat.as_str().parse::<usize>() {
                    segment_count += repeat_val;
                }
            }
        }
        
        println!("Downloading {} segments...", segment_count + 1);
        
        // Create temporary M4A file
        let temp_path = output_path.with_extension("m4a.tmp");
        let mut temp_file = File::create(&temp_path)
            .map_err(|e| format!("Failed to create temp file: {}", e))?;
        
        // Download initialization segment
        print!("Downloading init segment... ");
        let init_data = self.client.get(&init_url)
            .send()
            .map_err(|e| format!("Failed to download init segment: {}", e))?
            .bytes()
            .map_err(|e| format!("Failed to read init segment: {}", e))?;
        
        temp_file.write_all(&init_data)
            .map_err(|e| format!("Failed to write init segment: {}", e))?;
        println!("OK");
        
        // Download media segments
        let mut total_bytes = init_data.len() as f64;
        for i in 1..=segment_count {
            let media_url = media_template.replace("$Number$", &i.to_string());
            
            let segment_data = self.client.get(&media_url)
                .send()
                .map_err(|e| format!("Failed to download segment {}: {}", i, e))?
                .bytes()
                .map_err(|e| format!("Failed to read segment {}: {}", i, e))?;
            
            temp_file.write_all(&segment_data)
                .map_err(|e| format!("Failed to write segment {}: {}", i, e))?;
            
            total_bytes += segment_data.len() as f64;
            print!("\rDownloading: {:.2} MB ({}/{} segments)", 
                total_bytes / (1024.0 * 1024.0), i, segment_count);
        }
        println!("\nDownloaded: {:.2} MB (Complete)", total_bytes / (1024.0 * 1024.0));
        
        drop(temp_file); // Close file before remuxing
        
        // Remux M4A to FLAC using ffmpeg
        println!("Converting to FLAC...");
        let status = Command::new("ffmpeg")
            .args(&[
                "-y", // Overwrite output
                "-i", temp_path.to_str().unwrap(),
                "-vn", // No video
                "-c:a", "flac", // FLAC codec
                output_path.to_str().unwrap()
            ])
            .output()
            .map_err(|e| format!("Failed to run ffmpeg: {}", e))?;
        
        // Remove temp file
        fs::remove_file(&temp_path).ok();
        
        if !status.status.success() {
            let stderr = String::from_utf8_lossy(&status.stderr);
            return Err(format!("ffmpeg conversion failed: {}", stderr));
        }
        
        println!("Download complete");
        Ok(output_path.to_path_buf())
    }
    
    pub fn download_by_isrc(&mut self, isrc: &str, output_dir: &Path, quality: &str) -> Result<PathBuf, String> {
        let track = self.search_by_isrc(isrc)?;
        
        // Map quality to Tidal quality codes
        // LOSSLESS = FLAC (CD quality 16-bit/44.1kHz)
        // HI_RES = FLAC (24-bit/96kHz or higher)
        // HIGH = AAC (lossy, 320kbps)
        let quality_code = match quality {
            "lossless" => "LOSSLESS",
            "hires" => "HI_RES",
            _ => "LOSSLESS", // Default to lossless for FLAC
        };
        
        let is_hires = track.media_metadata.tags.contains(&"HIRES_LOSSLESS".to_string());
        if is_hires {
            println!("  Hi-Res FLAC available!");
        }
        
        let download_url = self.get_download_url(track.id, quality_code)?;
        
        let safe_artist = sanitize_filename(&track.artist.name);
        let safe_title = sanitize_filename(&track.title);
        let filename = format!("{} - {}.flac", safe_artist, safe_title);
        let output_path = output_dir.join(&filename);
        
        if output_path.exists() {
            println!("File already exists: {}", filename);
            return Ok(output_path);
        }
        
        if download_url.starts_with("MANIFEST:") {
            let manifest_b64 = &download_url[9..]; // Remove "MANIFEST:" prefix
            return self.download_from_manifest(manifest_b64, &output_path);
        }
        
        self.download_file(&download_url, &output_path)?;
        
        println!("Tidal download complete: {}", filename);
        Ok(output_path)
    }
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect()
}

// Filename Template Support
pub fn build_filename_from_template(
    template: &str,
    title: &str,
    artist: &str,
    album: &str,
    track_number: Option<u32>,
    disc_number: Option<u32>,
    year: Option<&str>,
) -> String {
    let mut filename = template.to_string();
    
    // Replace template variables
    filename = filename.replace("{title}", &sanitize_filename(title));
    filename = filename.replace("{artist}", &sanitize_filename(artist));
    filename = filename.replace("{album}", &sanitize_filename(album));
    
    if let Some(year) = year {
        filename = filename.replace("{year}", year);
    } else {
        filename = filename.replace("{year}", "");
    }
    
    if let Some(track) = track_number {
        filename = filename.replace("{track}", &format!("{:02}", track));
    } else {
        // Remove {track} and surrounding separators if no track number
        filename = filename.replace("{track}. ", "");
        filename = filename.replace("{track} - ", "");
        filename = filename.replace("{track}", "");
    }
    
    if let Some(disc) = disc_number {
        filename = filename.replace("{disc}", &format!("{}", disc));
    } else {
        filename = filename.replace("{disc}", "");
    }
    
    // Clean up any double spaces or separators
    filename = filename.replace("  ", " ");
    filename = filename.trim().to_string();
    
    filename
}

// Helper Functions
fn generate_random_string(length: usize) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..length)
        .map(|_| {
            let idx = rng.gen_range(0..CHARSET.len());
            CHARSET[idx] as char
        })
        .collect()
}

fn get_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// Core Functions
pub fn resolve_url(url: &str) -> Result<SearchResult, String> {
    let output = Command::new("yt-dlp")
        .args(&["--dump-json", "--no-playlist", url])
        .output();
    
    let (title, artist, duration, thumbnail) = if let Ok(output) = output {
        if output.status.success() {
            let json_str = String::from_utf8_lossy(&output.stdout);
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&json_str) {
                let title = json["title"].as_str().unwrap_or("Unknown Title");
                let artist = json["artist"].as_str()
                    .or_else(|| json["uploader"].as_str())
                    .or_else(|| json["channel"].as_str())
                    .unwrap_or("Unknown Artist");
                let duration_secs = json["duration"].as_u64().unwrap_or(0);
                let duration_str = if duration_secs > 0 {
                    format!("{}:{:02}", duration_secs / 60, duration_secs % 60)
                } else {
                    String::new()
                };
                let thumbnail = json["thumbnail"].as_str().map(|s| s.to_string());
                
                (title.to_string(), artist.to_string(), duration_str, thumbnail)
            } else {
                ("Unknown Title".to_string(), "Unknown Artist".to_string(), String::new(), None)
            }
        } else {
            ("Unknown Title".to_string(), "Unknown Artist".to_string(), String::new(), None)
        }
    } else {
        ("Unknown Title".to_string(), "Unknown Artist".to_string(), String::new(), None)
    };
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    let encoded = urlencoding::encode(url);
    let api_url = format!("https://api.song.link/v1-alpha.1/links?url={}", encoded);
    
    let response = client.get(&api_url)
        .send()
        .map_err(|e| format!("song.link request failed: {}", e))?;
    
    if !response.status().is_success() {
        return Err(format!("song.link API error: {}", response.status()));
    }
    
    let song_link: SongLinkResponse = response.json()
        .map_err(|e| format!("Failed to parse: {}", e))?;
    
    let platform_url = song_link.links_by_platform.get("youtube")
        .or_else(|| song_link.links_by_platform.get("youtubeMusic"))
        .or_else(|| song_link.links_by_platform.get("spotify"))
        .map(|p| p.url.clone())
        .unwrap_or_else(|| url.to_string());
    
    Ok(SearchResult {
        title,
        artist,
        duration,
        cover_url: thumbnail,
        source: detect_source(&platform_url),
        url: platform_url,
    })
}

pub fn download_track(metadata: &SearchResult, quality: &str, output: Option<PathBuf>) -> Result<PathBuf, String> {
    let mut config = load_config();
    let output_dir = output.unwrap_or_else(|| config.last_directory.clone());
    std::fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    
    config.quality = quality.to_string();
    
    let track = download_track_to_library(&mut config, metadata, &output_dir.to_string_lossy())?;
    Ok(PathBuf::from(&track.file_path))
}

pub fn download_track_to_library(config: &mut MusicConfig, metadata: &SearchResult, output_dir: &str) -> Result<DownloadedTrack, String> {
    let safe_title = metadata.title.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let safe_artist = metadata.artist.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    
    // Check if ffmpeg is available
    let has_ffmpeg = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    
    let base_name = format!("{} - {}", safe_artist, safe_title);
    
    // Build output path and args based on ffmpeg availability
    let output_template: String;
    let mut args: Vec<String>;
    
    if has_ffmpeg {
        // With ffmpeg: extract and convert audio to mp3/flac
        let extension = if config.quality == "lossless" { "flac" } else { "mp3" };
        let filename = format!("{}.{}", base_name, extension);
        let output_path = PathBuf::from(output_dir).join(&filename);
        
        if output_path.exists() {
            return Err(format!("File already exists: {}", filename));
        }
        
        output_template = output_path.to_string_lossy().to_string();
        args = vec!["-o".to_string(), output_template.clone()];
        
        let quality_args: Vec<&str> = match config.quality.as_str() {
            "normal" => vec!["-x", "--audio-format", "mp3", "--audio-quality", "5"],
            "high" => vec!["-x", "--audio-format", "mp3", "--audio-quality", "0"],
            "lossless" => vec!["-x", "--audio-format", "flac", "--audio-quality", "0"],
            _ => vec!["-x", "--audio-format", "mp3", "--audio-quality", "5"],
        };
        args.extend(quality_args.iter().map(|s| s.to_string()));
    } else {
        // Without ffmpeg: download best audio directly
        // Use %(ext)s so yt-dlp uses the native format (m4a, webm, opus, etc.)
        output_template = PathBuf::from(output_dir)
            .join(format!("{}.%(ext)s", base_name))
            .to_string_lossy()
            .to_string();
        args = vec![
            "-o".to_string(), output_template.clone(),
            "-f".to_string(), "bestaudio".to_string(),
            "--no-post-overwrites".to_string(),
        ];
    }
    
    args.push(metadata.url.clone());
    
    let cmd_output = Command::new("yt-dlp")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    
    if !cmd_output.status.success() {
        let stderr = String::from_utf8_lossy(&cmd_output.stderr);
        return Err(format!("yt-dlp failed: {}", stderr));
    }
    
    // Find the actual output file (yt-dlp may have used a different extension)
    let dir = PathBuf::from(output_dir);
    let mut found_path: Option<PathBuf> = None;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(&base_name) && !name.ends_with(".part") {
                found_path = Some(entry.path());
                break;
            }
        }
    }
    
    let final_path = found_path.ok_or_else(|| "Downloaded file not found".to_string())?;
    
    let file_size = fs::metadata(&final_path)
        .map(|m| m.len())
        .unwrap_or(0);
    
    let track = DownloadedTrack {
        id: Uuid::new_v4().to_string(),
        title: metadata.title.clone(),
        artist: metadata.artist.clone(),
        album: String::new(),
        duration: metadata.duration.clone(),
        file_path: final_path.to_string_lossy().to_string(),
        cover_url: metadata.cover_url.clone(),
        downloaded_at: Utc::now().to_rfc3339(),
        file_size,
        quality: config.quality.clone(),
        source_platform: metadata.source.clone(),
        verified: true,
        last_verified: Some(Utc::now().to_rfc3339()),
        format: final_path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string(),
    };
    
    config.downloaded_tracks.push(track.clone());
    save_config(config).ok();
    
    // Record in download history
    let entity_id = format!("yt:{}:{}", metadata.artist, metadata.title);
    db::save_download_record(
        &entity_id,
        &metadata.title,
        &metadata.artist,
        config.quality.as_str(),
        &metadata.source,
        final_path.to_str().unwrap(),
        file_size as i64,
    ).ok();
    
    Ok(track)
}

// Download lossless track from Tidal using ISRC
pub fn download_lossless_track(metadata: &SearchResult, isrc: &str, output: Option<PathBuf>) -> Result<PathBuf, String> {
    let mut config = load_config();
    let output_dir = output.unwrap_or_else(|| config.last_directory.clone());
    std::fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    
    println!("Downloading lossless from Tidal using ISRC: {}", isrc);
    
    // Create Tidal downloader
    let mut tidal_dl = TidalDownloader::new()?;
    
    // Download by ISRC
    let file_path = tidal_dl.download_by_isrc(isrc, &output_dir, "lossless")?;
    
    // Get file size
    let file_size = fs::metadata(&file_path)
        .map(|m| m.len())
        .unwrap_or(0);
    
    // Create downloaded track record
    let track = DownloadedTrack {
        id: Uuid::new_v4().to_string(),
        title: metadata.title.clone(),
        artist: metadata.artist.clone(),
        album: String::new(),
        duration: metadata.duration.clone(),
        file_path: file_path.to_string_lossy().to_string(),
        cover_url: metadata.cover_url.clone(),
        downloaded_at: Utc::now().to_rfc3339(),
        file_size,
        quality: "lossless".to_string(),
        source_platform: "tidal".to_string(),
        verified: true,
        last_verified: Some(Utc::now().to_rfc3339()),
        format: file_path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("flac")
            .to_string(),
    };
    
    // Save to config
    config.downloaded_tracks.push(track.clone());
    save_config(&config).ok();
    
    Ok(file_path)
}

// New function: Download lossless from Tidal/Amazon URL
pub fn download_lossless_from_url(metadata: &SearchResult, platform_url: &str, output: Option<PathBuf>) -> Result<PathBuf, String> {
    let mut config = load_config();
    let output_dir = output.unwrap_or_else(|| config.last_directory.clone());
    std::fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    
    // Detect platform from URL
    if platform_url.contains("tidal.com") || platform_url.contains("listen.tidal.com") {
        println!("Downloading lossless from Tidal...");
        
        // Extract track ID from Tidal URL
        // URL format: https://listen.tidal.com/track/79712263
        let track_id = platform_url.split('/').last()
            .and_then(|s| s.split('?').next())
            .ok_or("Failed to extract Tidal track ID")?
            .parse::<i64>()
            .map_err(|_| "Invalid Tidal track ID")?;
        
        // Create Tidal downloader
        let mut tidal_dl = TidalDownloader::new()?;
        
        // Get track info
        let track = tidal_dl.get_track_info(track_id)?;
        
        // Use LOSSLESS quality to get FLAC files (not HIGH which gives AAC/MP4)
        let quality_code = "LOSSLESS";
        let download_url = tidal_dl.get_download_url(track_id, quality_code)?;
        
        let safe_artist = sanitize_filename(&track.artist.name);
        let safe_title = sanitize_filename(&track.title);
        let filename = format!("{} - {}.flac", safe_artist, safe_title);
        let output_path = output_dir.join(&filename);
        
        if output_path.exists() {
            println!("File already exists: {}", filename);
            return Ok(output_path);
        }
        
        if download_url.starts_with("MANIFEST:") {
            let manifest_b64 = &download_url[9..]; // Remove "MANIFEST:" prefix
            return tidal_dl.download_from_manifest(manifest_b64, &output_path);
        }
        
        tidal_dl.download_file(&download_url, &output_path)?;
        
        println!("Tidal download complete: {}", filename);
        
        // Get file size
        let file_size = fs::metadata(&output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        
        // Create downloaded track record
        let track_record = DownloadedTrack {
            id: Uuid::new_v4().to_string(),
            title: metadata.title.clone(),
            artist: metadata.artist.clone(),
            album: String::new(),
            duration: metadata.duration.clone(),
            file_path: output_path.to_string_lossy().to_string(),
            cover_url: metadata.cover_url.clone(),
            downloaded_at: Utc::now().to_rfc3339(),
            file_size,
            quality: "lossless".to_string(),
            source_platform: "tidal".to_string(),
            verified: true,
            last_verified: Some(Utc::now().to_rfc3339()),
            format: output_path.extension()
                .and_then(|s| s.to_str())
                .unwrap_or("flac")
                .to_string(),
        };
        
        // Save to config
        config.downloaded_tracks.push(track_record);
        save_config(&config).ok();
        
        Ok(output_path)
    } else if platform_url.contains("amazon.com") || platform_url.contains("music.amazon") {
        println!("Downloading lossless from Amazon Music...");
        
        // Use Amazon downloader with Spotify metadata for filename
        let amazon_dl = crate::amazon::AmazonDownloader::new()?;
        let file_path = amazon_dl.download_by_url(
            platform_url, 
            &output_dir,
            Some(&metadata.title),
            Some(&metadata.artist)
        )?;
        
        println!("Amazon download complete!");
        
        // Get file size
        let file_size = fs::metadata(&file_path)
            .map(|m| m.len())
            .unwrap_or(0);
        
        // Create downloaded track record
        let track_record = DownloadedTrack {
            id: Uuid::new_v4().to_string(),
            title: metadata.title.clone(),
            artist: metadata.artist.clone(),
            album: String::new(),
            duration: metadata.duration.clone(),
            file_path: file_path.to_string_lossy().to_string(),
            cover_url: metadata.cover_url.clone(),
            downloaded_at: Utc::now().to_rfc3339(),
            file_size,
            quality: "lossless".to_string(),
            source_platform: "amazon".to_string(),
            verified: true,
            last_verified: Some(Utc::now().to_rfc3339()),
            format: file_path.extension()
                .and_then(|s| s.to_str())
                .unwrap_or("flac")
                .to_string(),
        };
        
        // Save to config
        config.downloaded_tracks.push(track_record);
        save_config(&config).ok();
        
        Ok(file_path)
    } else {
        Err(format!("Unsupported lossless platform URL: {}", platform_url))
    }
}

/// Result from fetching a Spotify playlist
pub struct SpotifyPlaylistResult {
    pub name: String,
    pub tracks: Vec<SearchResult>,
}

pub fn resolve_playlist(url: &str) -> Result<Vec<SearchResult>, String> {
    let source = detect_source(url);
    match source.as_str() {
        "youtube" => fetch_yt_playlist(url),
        "spotify" => {
            let result = fetch_spotify_playlist(url)?;
            Ok(result.tracks)
        },
        _ => Err(format!("Playlist not supported for: {}", source))
    }
}

fn fetch_spotify_playlist(url: &str) -> Result<SpotifyPlaylistResult, String> {
    // Extract playlist ID from URL
    let playlist_id = url
        .split("/playlist/")
        .nth(1)
        .and_then(|s| s.split('?').next())
        .ok_or("Invalid Spotify playlist URL")?;
    
    // Force fresh credentials by clearing cache
    {
        let cache = SPOTIFY_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
        let mut guard = cache.lock().unwrap();
        *guard = None;
    }
    
    let access_token = get_cached_spotify_token()?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    // Fetch playlist metadata with retry logic
    let playlist_url = format!("https://api.spotify.com/v1/playlists/{}", playlist_id);
    
    // Retry up to 3 times with exponential backoff
    let mut retry_count = 0;
    let mut current_token = access_token;
    
    let playlist_resp = loop {
        
        let request = client.get(&playlist_url)
            .header("Authorization", format!("Bearer {}", current_token))
            .header("Accept", "application/json");
        
        
        let resp = request.send()
            .map_err(|e| format!("Failed to fetch playlist: {}", e))?;
        
        
        if resp.status() == 429 {
            // Rate limited - check retry-after header
            let retry_after = resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(5);
            
            retry_count += 1;
            if retry_count > 3 {
                let status = resp.status();
                let error_body = resp.text().unwrap_or_default();
                return Err(format!("Spotify API rate limit exceeded after {} retries", retry_count));
            }
            
            std::thread::sleep(Duration::from_secs(retry_after + 1));
            
            // Rotate to next credential
            rotate_spotify_credential();
            let cache = SPOTIFY_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
            let mut guard = cache.lock().unwrap();
            *guard = None;
            drop(guard);
            
            // Get new token with new credential
            current_token = get_cached_spotify_token()?;
            continue;
        }
        
        break resp;
    };
    
    
    if !playlist_resp.status().is_success() {
        let status = playlist_resp.status();
        let error_body = playlist_resp.text().unwrap_or_default();
        return Err(format!("Spotify API error: {} - {}", status, error_body));
    }
    
    let playlist_data: serde_json::Value = playlist_resp.json()
        .map_err(|e| format!("Failed to parse playlist response: {}", e))?;
    
    let playlist_name = playlist_data["name"].as_str().unwrap_or("Unknown Playlist");
    let total_tracks = playlist_data["tracks"]["total"].as_u64().unwrap_or(0);
    
    println!("Fetching playlist '{}' ({} tracks)...", playlist_name, total_tracks);
    
    // Fetch all tracks (paginated) - rotate credentials every 10 requests
    let mut all_tracks = Vec::new();
    let mut skipped_null: Vec<String> = Vec::new();
    let mut next_url = Some(format!("https://api.spotify.com/v1/playlists/{}/tracks?limit=50", playlist_id));
    let mut request_count = 0;
    let mut raw_item_count = 0;
    
    while let Some(url) = next_url {
        // Rotate credentials every 10 requests to avoid rate limits
        if request_count > 0 && request_count % 10 == 0 {
            rotate_spotify_credential();
            // Clear cache to force using new credential
            let cache = SPOTIFY_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
            let mut guard = cache.lock().unwrap();
            *guard = None;
        }
        
        // Retry logic for track fetching
        let mut track_retry_count = 0;
        let tracks_data: serde_json::Value = loop {
            let current_token = get_cached_spotify_token()?;
            let tracks_resp = client.get(&url)
                .header("Authorization", format!("Bearer {}", current_token))
                .send()
                .map_err(|e| format!("Failed to fetch tracks: {}", e))?;
            
            if tracks_resp.status() == 429 {
                let retry_after = tracks_resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(5);
                
                track_retry_count += 1;
                if track_retry_count > 3 {
                    return Err(format!("Spotify API rate limit exceeded after {} retries", track_retry_count));
                }
                
                println!("Rate limited, waiting {}s and rotating credentials...", retry_after);
                std::thread::sleep(Duration::from_secs(retry_after + 1));
                
                rotate_spotify_credential();
                let cache = SPOTIFY_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
                let mut guard = cache.lock().unwrap();
                *guard = None;
                continue;
            }
            
            if !tracks_resp.status().is_success() {
                return Err(format!("Spotify API error: {}", tracks_resp.status()));
            }
            
            break tracks_resp.json()
                .map_err(|e| format!("Failed to parse tracks response: {}", e))?;
        };
        
        request_count += 1;
        if let Some(items) = tracks_data["items"].as_array() {
            for item in items {
                raw_item_count += 1;
                
                // Try to get track as object first
                let track_value = &item["track"];
                
                // If track is null, log the entire item to see what's there
                if track_value.is_null() {
                    // Log the raw JSON for debugging
                    let raw_json = serde_json::to_string_pretty(item).unwrap_or_default();
                    skipped_null.push(format!("Item #{}: track is null\nRaw JSON:\n{}\n", raw_item_count, raw_json));
                    continue;
                }
                
                let track = match track_value.as_object() {
                    Some(t) => t,
                    None => {
                        let raw_json = serde_json::to_string_pretty(item).unwrap_or_default();
                        skipped_null.push(format!("Item #{}: track is not an object\nRaw JSON:\n{}\n", raw_item_count, raw_json));
                        continue;
                    }
                };
                
                // Check if track is empty object (truly unavailable)
                if track.is_empty() {
                    skipped_null.push(format!("Item #{}: track is empty object", raw_item_count));
                    continue;
                }
                
                let title = track["name"].as_str().unwrap_or("Unknown Title").to_string();
                let artist = track["artists"][0]["name"].as_str()
                    .unwrap_or("Unknown Artist").to_string();
                let duration_ms = track["duration_ms"].as_u64().unwrap_or(0);
                let duration = format!("{}:{:02}", duration_ms / 60000, (duration_ms % 60000) / 1000);
                let cover_url = track["album"]["images"][0]["url"].as_str()
                    .map(|s| s.to_string());
                
                // Check if track is local file
                let is_local = track["is_local"].as_bool().unwrap_or(false);
                let spotify_url = track["external_urls"]["spotify"].as_str()
                    .unwrap_or("").to_string();
                
                // Determine URL and source based on track type
                let (search_url, track_source) = if is_local || spotify_url.is_empty() {
                    // Local file - mark for YouTube search, then use that URL with song.link
                    (format!("local:search:{} {}", 
                        urlencoding::encode(&artist),
                        urlencoding::encode(&title)),
                     "Local File".to_string())
                } else {
                    // Regular Spotify track - use song.link with Spotify track ID
                    (format!("https://song.link/s/{}", 
                        spotify_url.split("/track/").nth(1)
                            .and_then(|s| s.split('?').next())
                            .unwrap_or("")),
                     "Spotify".to_string())
                };
                
                all_tracks.push(SearchResult {
                    title,
                    artist,
                    duration,
                    url: search_url,
                    cover_url,
                    source: track_source,
                });
            }
        }
        
        next_url = tracks_data["next"].as_str().map(|s| s.to_string());
    }
    
    // Save debug log to file
    let log_path = std::env::current_dir().unwrap_or_default().join("playlist_debug.txt");
    let mut log_content = String::new();
    log_content.push_str(&format!("=== PLAYLIST DEBUG LOG ===\n\n"));
    log_content.push_str(&format!("Playlist Name: {}\n", playlist_name));
    log_content.push_str(&format!("Spotify reported total: {}\n", total_tracks));
    log_content.push_str(&format!("Raw items processed: {}\n", raw_item_count));
    log_content.push_str(&format!("Null/unavailable tracks: {}\n", skipped_null.len()));
    log_content.push_str(&format!("Final tracks fetched: {}\n", all_tracks.len()));
    log_content.push_str(&format!("\nExpected: {} | Got: {} | Difference: {}\n", 
        total_tracks, 
        all_tracks.len(),
        total_tracks as i64 - all_tracks.len() as i64
    ));
    
    if !skipped_null.is_empty() {
        log_content.push_str(&format!("\n=== SKIPPED (NULL/UNAVAILABLE) - {} items ===\n", skipped_null.len()));
        log_content.push_str("(These items have 'track: null' in the Spotify API response)\n\n");
        for item in &skipped_null {
            log_content.push_str(&format!("{}\n", item));
        }
    }
    
    log_content.push_str(&format!("\n=== ALL {} TRACKS ===\n\n", all_tracks.len()));
    
    for (i, track) in all_tracks.iter().enumerate() {
        log_content.push_str(&format!("{}. {} - {} [{}] ({})\n", 
            i + 1, 
            track.artist, 
            track.title, 
            track.duration,
            track.source
        ));
    }
    
    if let Err(e) = std::fs::write(&log_path, &log_content) {
        println!("Warning: Could not save debug log: {}", e);
    } else {
        println!("📄 Debug log saved to: {}", log_path.display());
    }
    
    let null_count = skipped_null.len();
    if null_count > 0 {
        println!("✓ Fetched {} tracks ({} null/unavailable items skipped)", 
            all_tracks.len(), null_count);
    } else {
        println!("✓ Fetched {} tracks", all_tracks.len());
    }
    Ok(SpotifyPlaylistResult {
        name: playlist_name.to_string(),
        tracks: all_tracks,
    })
}

pub fn play_local_track(track_id: &str) -> Result<PathBuf, String> {
    let config = load_config();
    
    let track = config.downloaded_tracks.iter()
        .find(|t| t.id == track_id)
        .ok_or_else(|| "Track not found".to_string())?;
    
    let path = PathBuf::from(&track.file_path);
    
    if !path.exists() {
        return Err("File not found".to_string());
    }
    
    opener::open(&path)
        .map_err(|e| format!("Failed to open file: {}", e))?;
    
    Ok(path)
}

pub fn scan_library() -> Result<Vec<DownloadedTrack>, String> {
    let mut config = load_config();
    let library_dir = &config.last_directory;
    
    if !library_dir.exists() {
        return Ok(Vec::new());
    }
    
    let entries = fs::read_dir(library_dir)
        .map_err(|e| format!("Failed to read directory: {}", e))?;
    
    let mut new_tracks = Vec::new();
    let existing_paths: Vec<String> = config.downloaded_tracks.iter()
        .map(|t| t.file_path.clone())
        .collect();
    
    for entry in entries {
        if let Ok(entry) = entry {
            let path = entry.path();
            let path_str = path.to_string_lossy().to_string();
            
            if existing_paths.contains(&path_str) {
                continue;
            }
            
            if let Some(ext) = path.extension() {
                let ext = ext.to_string_lossy().to_lowercase();
                if ext == "mp3" || ext == "flac" || ext == "m4a" || ext == "opus" || ext == "ogg" || ext == "wav" {
                    if let Some(filename) = path.file_stem() {
                        let filename_str = filename.to_string_lossy();
                        let parts: Vec<&str> = filename_str.split(" - ").collect();
                        
                        let (artist, title) = if parts.len() >= 2 {
                            (parts[0].to_string(), parts[1].to_string())
                        } else {
                            ("Unknown Artist".to_string(), filename_str.to_string())
                        };
                        
                        let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                        
                        let track = DownloadedTrack {
                            id: Uuid::new_v4().to_string(),
                            title,
                            artist,
                            album: String::new(),
                            duration: String::new(),
                            file_path: path_str,
                            cover_url: None,
                            downloaded_at: Utc::now().to_rfc3339(),
                            file_size,
                            quality: if ext == "flac" { "lossless" } else { "unknown" }.to_string(),
                            source_platform: "scanned".to_string(),
                            verified: true,
                            last_verified: Some(Utc::now().to_rfc3339()),
                            format: ext.to_string(),
                        };
                        
                        new_tracks.push(track);
                    }
                }
            }
        }
    }
    
    if !new_tracks.is_empty() {
        println!("Found {} new tracks", new_tracks.len());
        config.downloaded_tracks.extend(new_tracks.clone());
        save_config(&config).ok();
    }
    
    Ok(new_tracks)
}

pub fn detect_source(url: &str) -> String {
    if url.contains("spotify.com") {
        "spotify".to_string()
    } else if url.contains("youtube.com") || url.contains("youtu.be") {
        "youtube".to_string()
    } else {
        "unknown".to_string()
    }
}

fn fetch_yt_playlist(url: &str) -> Result<Vec<SearchResult>, String> {
    let output = Command::new("yt-dlp")
        .args(&["--flat-playlist", "--dump-json", url])
        .output()
        .map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp failed: {}", stderr));
    }
    
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut tracks = Vec::new();
    
    for line in stdout.lines() {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(line) {
            let title = json["title"].as_str().unwrap_or("Unknown Title").to_string();
            let video_id = json["id"].as_str().unwrap_or("");
            let duration_secs = json["duration"].as_u64().unwrap_or(0);
            let duration_str = if duration_secs > 0 {
                format!("{}:{:02}", duration_secs / 60, duration_secs % 60)
            } else {
                String::new()
            };
            
            tracks.push(SearchResult {
                title,
                artist: json["uploader"].as_str().unwrap_or("Unknown Artist").to_string(),
                duration: duration_str,
                url: format!("https://www.youtube.com/watch?v={}", video_id),
                source: "youtube".to_string(),
                cover_url: None,
            });
        }
    }
    
    Ok(tracks)
}

// Spotify Token Cache Functions
fn get_cached_spotify_token() -> Result<String, String> {
    let cache = SPOTIFY_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap();
    
    // Get current credentials (might be custom or from pool)
    let (client_id, client_secret) = get_spotify_credentials();
    
    // Check if we have a valid cached token with matching credentials
    if let Some(cached) = &*guard {
        let now = SystemTime::now();
        if now < cached.expires_at && cached.client_id == client_id {
            let remaining = cached.expires_at.duration_since(now).unwrap_or_default();
            return Ok(cached.access_token.clone());
        } else if cached.client_id != client_id {
        } else {
        }
    } else {
    }
    
    // Token expired or doesn't exist, fetch new one
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    let auth = format!("{}:{}", client_id, client_secret);
    let auth_b64 = BASE64.encode(auth.as_bytes());
    
    let token_response = client.post("https://accounts.spotify.com/api/token")
        .header("Authorization", format!("Basic {}", auth_b64))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("grant_type=client_credentials")
        .send()
        .map_err(|e| format!("Failed to get Spotify token: {}", e))?;
    
    
    if !token_response.status().is_success() {
        let status = token_response.status();
        let body = token_response.text().unwrap_or_default();
        return Err(format!("Spotify auth failed: {} - {}", status, body));
    }
    
    let token_data: serde_json::Value = token_response.json()
        .map_err(|e| format!("Failed to parse token response: {}", e))?;
    
    let access_token = token_data["access_token"].as_str()
        .ok_or("No access token in response")?
        .to_string();
    
    let expires_in = token_data["expires_in"].as_u64()
        .unwrap_or(3600); // Default 1 hour
    
    // Cache the token (expires 60 seconds before actual expiry for safety)
    let expires_at = SystemTime::now() + Duration::from_secs(expires_in.saturating_sub(60));
    
    *guard = Some(CachedSpotifyToken {
        access_token: access_token.clone(),
        expires_at,
        client_id: client_id.clone(),
    });
    
    Ok(access_token)
}

fn clear_spotify_token_cache() {
    if let Some(cache) = SPOTIFY_TOKEN_CACHE.get() {
        let mut guard = cache.lock().unwrap();
        *guard = None;
    }
}

// Search Functions
pub fn search_spotify(query: &str, limit: usize) -> Result<Vec<SearchResult>, String> {
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    // Search for tracks with retry and credential rotation
    let encoded_query = urlencoding::encode(query);
    let search_url = format!("https://api.spotify.com/v1/search?q={}&type=track&limit={}", 
        encoded_query, limit);
    
    let mut search_response = None;
    let mut access_token = get_cached_spotify_token()?;
    
    for attempt in 1..=5 {
        match client.get(&search_url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send() {
            Ok(resp) => {
                if resp.status().is_success() {
                    search_response = Some(resp);
                    break;
                } else if resp.status().as_u16() == 429 {
                    if attempt < 5 {
                        // Rate limited - try with a different credential
                        clear_spotify_token_cache(); // Force new credential on next token fetch
                        
                        // Check for Retry-After header
                        let retry_after = resp.headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(2); // Shorter wait since we're rotating credentials
                        
                        println!("Rate limited, trying new credentials in {} seconds... (attempt {}/5)", retry_after, attempt);
                        std::thread::sleep(Duration::from_secs(retry_after));
                        
                        // Get new token (will use different credentials from pool)
                        access_token = get_cached_spotify_token()?;
                        continue;
                    }
                    return Err(format!("Spotify search rate limited after 5 attempts (tried multiple credentials)"));
                } else if resp.status().as_u16() == 401 {
                    // Token expired, clear cache and retry
                    if attempt <= 2 {
                        println!("Token expired, refreshing...");
                        clear_spotify_token_cache();
                        access_token = get_cached_spotify_token()?;
                        continue;
                    }
                    return Err(format!("Spotify authentication failed"));
                } else {
                    return Err(format!("Spotify search error: {}", resp.status()));
                }
            }
            Err(e) => return Err(format!("Spotify search failed: {}", e)),
        }
    }
    
    let search_response = search_response
        .ok_or("Failed to search after retries")?;
    
    let search_data: serde_json::Value = search_response.json()
        .map_err(|e| format!("Failed to parse search response: {}", e))?;
    
    let mut results = Vec::new();
    if let Some(tracks) = search_data["tracks"]["items"].as_array() {
        for track in tracks {
            let title = track["name"].as_str().unwrap_or("Unknown Title").to_string();
            let artist = track["artists"][0]["name"].as_str()
                .unwrap_or("Unknown Artist").to_string();
            let duration_ms = track["duration_ms"].as_u64().unwrap_or(0);
            let duration = format!("{}:{:02}", duration_ms / 60000, (duration_ms % 60000) / 1000);
            let url = track["external_urls"]["spotify"].as_str()
                .unwrap_or("").to_string();
            let cover_url = track["album"]["images"][0]["url"].as_str()
                .map(|s| s.to_string());
            
            results.push(SearchResult {
                title,
                artist,
                duration,
                url,
                cover_url,
                source: "Spotify".to_string(),
            });
        }
    }
    
    Ok(results)
}

pub fn search_youtube(query: &str, limit: usize) -> Result<Vec<SearchResult>, String> {
    // Check cache first
    if let Ok(Some(cached_url)) = db::get_youtube_search_cache(query) {
        // Return cached result wrapped in SearchResult
        let result = SearchResult {
            title: query.to_string(),
            artist: "Cached".to_string(),
            duration: String::new(),
            url: cached_url,
            cover_url: None,
            source: "YouTube".to_string(),
        };
        return Ok(vec![result]);
    }
    
    // Try exact search first
    let result = try_youtube_search(query, limit);
    
    if result.is_ok() && !result.as_ref().unwrap().is_empty() {
        // Cache first result
        if let Ok(ref results) = result {
            if !results.is_empty() {
                db::save_youtube_search_cache(query, &results[0].url).ok();
            }
        }
        return result;
    }
    
    // Fallback: Try simplified query (remove special chars except spaces and dashes)
    let simplified = query
        .chars()
        .map(|c| match c {
            '/' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | '?' | '!' | '&' | '=' | '+' => ' ',
            _ => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    
    if simplified != query {
        println!("  Retrying with simplified query: {}", simplified);
        let fallback_result = try_youtube_search(&simplified, limit);
        if fallback_result.is_ok() && !fallback_result.as_ref().unwrap().is_empty() {
            if let Ok(ref results) = fallback_result {
                if !results.is_empty() {
                    db::save_youtube_search_cache(query, &results[0].url).ok();
                }
            }
            return fallback_result;
        }
    }
    
    // Return original error or empty result
    result
}

fn try_youtube_search(query: &str, limit: usize) -> Result<Vec<SearchResult>, String> {
    let output = Command::new("yt-dlp")
        .args(&[
            "--dump-json",
            "--skip-download",
            "--no-playlist",
            &format!("ytsearch{}:{}", limit, query)
        ])
        .output()
        .map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp search failed: {}", stderr));
    }
    
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut results = Vec::new();
    
    for line in stdout.lines() {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(line) {
            let title = json["title"].as_str().unwrap_or("Unknown Title").to_string();
            let artist = json["channel"].as_str()
                .or_else(|| json["uploader"].as_str())
                .unwrap_or("Unknown Artist").to_string();
            let duration_secs = json["duration"].as_u64().unwrap_or(0);
            let duration = if duration_secs > 0 {
                format!("{}:{:02}", duration_secs / 60, duration_secs % 60)
            } else {
                "Unknown".to_string() // Better than empty
            };
            let url = format!("https://www.youtube.com/watch?v={}", 
                json["id"].as_str().unwrap_or(""));
            let cover_url = json["thumbnail"].as_str().map(|s| s.to_string());
            
            results.push(SearchResult {
                title,
                artist,
                duration,
                url,
                cover_url,
                source: "YouTube".to_string(),
            });
        }
    }
    
    Ok(results)
}

// Amazon Music Downloader
pub fn download_from_amazon(amazon_url: &str, output_dir: &Path, metadata: &SearchResult) -> Result<PathBuf, String> {
    println!("Using Amazon Music URL: {}", amazon_url);
    
    // Try both regions
    for region in AMAZON_REGIONS {
        println!("\nTrying region: {}...", region);
        
        match download_from_amazon_region(amazon_url, output_dir, metadata, region) {
            Ok(path) => return Ok(path),
            Err(e) => {
                println!("? Region {} failed: {}", region, e);
                continue;
            }
        }
    }
    
    Err("All Amazon regions failed".to_string())
}

fn download_from_amazon_region(amazon_url: &str, output_dir: &Path, metadata: &SearchResult, region: &str) -> Result<PathBuf, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    // Submit download request
    let service_url = format!("https://{}.doubledouble.top", region);
    let encoded_url = urlencoding::encode(amazon_url);
    let submit_url = format!("{}/dl?url={}", service_url, encoded_url);
    
    println!("Submitting download request...");
    let submit_resp = client.get(&submit_url)
        .send()
        .map_err(|e| format!("Submit request failed: {}", e))?;
    
    if !submit_resp.status().is_success() {
        return Err(format!("Submit failed: HTTP {}", submit_resp.status()));
    }
    
    let submit_data: serde_json::Value = submit_resp.json()
        .map_err(|e| format!("Invalid submit response: {}", e))?;
    
    let success = submit_data["success"].as_bool().unwrap_or(false);
    if !success {
        return Err("Submit request failed".to_string());
    }
    
    let download_id = submit_data["id"].as_str()
        .ok_or("No download ID in response")?;
    
    println!("Download ID: {}", download_id);
    
    // Poll for completion
    let status_url = format!("{}/dl/{}", service_url, download_id);
    let max_wait = Duration::from_secs(300); // 5 minutes
    let poll_interval = Duration::from_secs(3);
    let start_time = SystemTime::now();
    
    println!("Waiting for download to complete...");
    
    loop {
        if start_time.elapsed().unwrap_or(Duration::ZERO) > max_wait {
            return Err("Download timeout".to_string());
        }
        
        std::thread::sleep(poll_interval);
        
        let status_resp = client.get(&status_url)
            .send()
            .map_err(|e| format!("Status check failed: {}", e))?;
        
        if !status_resp.status().is_success() {
            continue;
        }
        
        let status_data: serde_json::Value = status_resp.json()
            .map_err(|e| format!("Invalid status response: {}", e))?;
        
        let status = status_data["status"].as_str().unwrap_or("");
        let friendly_status = status_data["friendlyStatus"].as_str().unwrap_or(status);
        
        if status == "done" {
            println!("\nDownload ready!");
            
            // Build download URL
            let mut file_url = status_data["url"].as_str()
                .ok_or("No file URL in response")?
                .to_string();
            
            if file_url.starts_with("./") {
                file_url = format!("{}/{}", service_url, &file_url[2..]);
            } else if file_url.starts_with("/") {
                file_url = format!("{}{}", service_url, file_url);
            }
            
            // Download file
            println!("Downloading FLAC file...");
            let file_resp = client.get(&file_url)
                .send()
                .map_err(|e| format!("File download failed: {}", e))?;
            
            if !file_resp.status().is_success() {
                return Err(format!("File download failed: HTTP {}", file_resp.status()));
            }
            
            // Save file
            let safe_artist = sanitize_filename(&metadata.artist);
            let safe_title = sanitize_filename(&metadata.title);
            let filename = format!("{} - {}.flac", safe_artist, safe_title);
            let output_path = output_dir.join(&filename);
            
            let mut file = File::create(&output_path)
                .map_err(|e| format!("Failed to create file: {}", e))?;
            
            let content = file_resp.bytes()
                .map_err(|e| format!("Failed to read response: {}", e))?;
            
            file.write_all(&content)
                .map_err(|e| format!("Failed to write file: {}", e))?;
            
            let size_mb = content.len() as f64 / (1024.0 * 1024.0);
            println!("Downloaded: {:.2} MB", size_mb);
            
            return Ok(output_path);
            
        } else if status == "error" {
            return Err(format!("Processing failed: {}", friendly_status));
        } else {
            print!("\r{}...", friendly_status);
        }
    }
}

// Qobuz Downloader
pub fn download_from_qobuz(track_id: i64, output_dir: &Path, metadata: &SearchResult, quality: &str) -> Result<PathBuf, String> {
    println!("Downloading from Qobuz...");
    
    // Map quality
    let quality_code = match quality {
        "lossless" => "27", // Hi-Res
        "high" => "7",      // 24-bit FLAC
        _ => "6",           // 16-bit FLAC
    };
    
    println!("Quality code: {} (6=16-bit, 7=24-bit, 27=Hi-Res)", quality_code);
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    // Try primary API first
    let primary_url = format!(
        "https://dab.yeet.su/api/stream?trackId={}&quality={}",
        track_id, quality_code
    );
    
    let mut download_url = None;
    
    if let Ok(resp) = client.get(&primary_url).send() {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>() {
                if let Some(url) = json["url"].as_str() {
                    download_url = Some(url.to_string());
                    println!("? Got download URL from primary API");
                }
            }
        }
    }
    
    // Fallback to secondary API
    if download_url.is_none() {
        println!("Primary API failed, trying fallback...");
        let fallback_url = format!(
            "https://dabmusic.xyz/api/stream?trackId={}&quality={}",
            track_id, quality_code
        );
        
        let resp = client.get(&fallback_url)
            .send()
            .map_err(|e| format!("Fallback API failed: {}", e))?;
        
        if !resp.status().is_success() {
            return Err(format!("Fallback API failed: HTTP {}", resp.status()));
        }
        
        let json: serde_json::Value = resp.json()
            .map_err(|e| format!("Invalid response: {}", e))?;
        
        download_url = json["url"].as_str().map(|s| s.to_string());
        println!("? Got download URL from fallback API");
    }
    
    let url = download_url.ok_or("No download URL available")?;
    
    // Download file
    println!("Downloading FLAC file...");
    let download_client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(300)) // 5 minutes for large files
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    let file_resp = download_client.get(&url)
        .send()
        .map_err(|e| format!("Download failed: {}", e))?;
    
    if !file_resp.status().is_success() {
        return Err(format!("Download failed: HTTP {}", file_resp.status()));
    }
    
    // Save file
    let safe_artist = sanitize_filename(&metadata.artist);
    let safe_title = sanitize_filename(&metadata.title);
    let filename = format!("{} - {}.flac", safe_artist, safe_title);
    let output_path = output_dir.join(&filename);
    
    let mut file = File::create(&output_path)
        .map_err(|e| format!("Failed to create file: {}", e))?;
    
    let content = file_resp.bytes()
        .map_err(|e| format!("Failed to read response: {}", e))?;
    
    file.write_all(&content)
        .map_err(|e| format!("Failed to write file: {}", e))?;
    
    let size_mb = content.len() as f64 / (1024.0 * 1024.0);
    println!("Downloaded: {:.2} MB", size_mb);
    
    Ok(output_path)
}

// Album Art Embedding
pub fn embed_cover_art(audio_file: &Path, cover_url: &str) -> Result<(), String> {
    // Check if ffmpeg is available
    if !check_tool_available("ffmpeg") {
        println!("? ffmpeg not available - skipping album art embedding");
        println!("  Install ffmpeg to embed album artwork");
        return Ok(()); // Return success but skip embedding
    }
    
    println!("Embedding album art...");
    
    // Download cover image
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;
    
    let cover_resp = client.get(cover_url)
        .send()
        .map_err(|e| format!("Failed to download cover: {}", e))?;
    
    if !cover_resp.status().is_success() {
        return Err(format!("Cover download failed: HTTP {}", cover_resp.status()));
    }
    
    let cover_data = cover_resp.bytes()
        .map_err(|e| format!("Failed to read cover data: {}", e))?;
    
    // Save cover temporarily
    let cover_path = audio_file.with_extension("cover.jpg");
    let mut cover_file = File::create(&cover_path)
        .map_err(|e| format!("Failed to create cover file: {}", e))?;
    
    cover_file.write_all(&cover_data)
        .map_err(|e| format!("Failed to write cover file: {}", e))?;
    
    drop(cover_file);
    
    // Embed cover using ffmpeg
    let temp_output = audio_file.with_extension("tmp.flac");
    
    let status = Command::new("ffmpeg")
        .args(&[
            "-i", audio_file.to_str().unwrap(),
            "-i", cover_path.to_str().unwrap(),
            "-map", "0:a",
            "-map", "1:0",
            "-c", "copy",
            "-id3v2_version", "3",
            "-metadata:s:v", "title=Album cover",
            "-metadata:s:v", "comment=Cover (front)",
            "-y",
            temp_output.to_str().unwrap()
        ])
        .output()
        .map_err(|e| format!("Failed to run ffmpeg: {}", e))?;
    
    // Clean up cover file
    fs::remove_file(&cover_path).ok();
    
    if !status.status.success() {
        fs::remove_file(&temp_output).ok();
        let stderr = String::from_utf8_lossy(&status.stderr);
        return Err(format!("ffmpeg failed: {}", stderr));
    }
    
    // Replace original file
    fs::rename(&temp_output, audio_file)
        .map_err(|e| format!("Failed to replace file: {}", e))?;
    
    println!("? Album art embedded");
    Ok(())
}

// Spotify OAuth (Placeholder for CLI)
pub fn spotify_oauth_login() -> Result<SpotifyToken, String> {
    Err("Spotify OAuth not yet implemented in CLI mode".to_string())
}

pub fn import_spotify_playlist(playlist_url: &str) -> Result<Playlist, String> {
    // Fetch tracks from Spotify playlist
    let result = fetch_spotify_playlist(playlist_url)?;
    
    // Extract playlist ID and create playlist object
    let playlist_id = playlist_url
        .split("/playlist/")
        .nth(1)
        .and_then(|s| s.split('?').next())
        .unwrap_or("unknown")
        .to_string();
    
    // Use the actual playlist name from Spotify
    let playlist_name = result.name;
    
    let mut config = load_config();
    
    let playlist = Playlist {
        id: playlist_id.clone(),
        name: playlist_name.clone(),
        track_ids: result.tracks.iter().map(|t| t.url.clone()).collect(),
        imported_tracks: result.tracks.clone(),
        created_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
        cover_url: result.tracks.first().and_then(|t| t.cover_url.clone()),
        is_spotify_import: true,
        source_url: Some(playlist_url.to_string()),
    };
    
    // Add to config
    config.playlists.push(playlist.clone());
    save_config(&config)?;
    
    println!("✓ Imported playlist: {} ({} tracks)", playlist_name, result.tracks.len());
    Ok(playlist)
}

/// Refresh a playlist by deleting and re-importing from its source URL
pub fn refresh_playlist(playlist_id: &str) -> Result<Playlist, String> {
    let config = load_config();
    
    // Find the playlist
    let playlist_idx = config.playlists.iter()
        .position(|p| p.id == playlist_id)
        .ok_or("Playlist not found")?;
    
    let playlist = &config.playlists[playlist_idx];
    
    // Check if we have a source URL
    let source_url = playlist.source_url.clone()
        .ok_or("No source URL stored for this playlist. Cannot refresh.")?;
    
    if !playlist.is_spotify_import {
        return Err("Only Spotify playlists can be refreshed currently.".to_string());
    }
    
    let old_count = playlist.imported_tracks.len();
    let playlist_name = playlist.name.clone();
    
    println!("Refreshing playlist...");
    
    // Delete the old playlist first
    delete_playlist(playlist_id)?;
    
    // Re-import from source URL (this creates a fresh token/credential)
    println!("Re-importing from Spotify...");
    let new_playlist = import_spotify_playlist(&source_url)?;
    
    let new_count = new_playlist.imported_tracks.len();
    let diff = new_count as i64 - old_count as i64;
    let diff_str = if diff > 0 {
        format!("+{}", diff)
    } else if diff < 0 {
        format!("{}", diff)
    } else {
        "no change".to_string()
    };
    
    println!("✓ Playlist refreshed: {} tracks ({})", new_count, diff_str);
    Ok(new_playlist)
}

/// Delete a playlist by ID
pub fn delete_playlist(playlist_id: &str) -> Result<String, String> {
    let mut config = load_config();
    
    // Find the playlist
    let playlist_idx = config.playlists.iter()
        .position(|p| p.id == playlist_id)
        .ok_or("Playlist not found")?;
    
    let playlist_name = config.playlists[playlist_idx].name.clone();
    
    // Remove from config
    config.playlists.remove(playlist_idx);
    save_config(&config)?;
    
    println!("✓ Deleted playlist: {}", playlist_name);
    Ok(playlist_name)
}


// ============================================================================
// STEP 16: Batch & Playlist Download with Two-Phase Processing
// ============================================================================

#[derive(Debug, Serialize, Deserialize)]
pub struct BatchDownloadProgress {
    pub total: usize,
    pub completed: usize,
    pub failed: Vec<String>,
    pub success: Vec<String>,
}

pub fn batch_download_playlist(
    tracks: &[SearchResult],
    quality: &str,
    output_dir: Option<PathBuf>
) -> Result<BatchDownloadProgress, String> {
    let total = tracks.len();
    println!("\n{}", format!("=== Batch Download: {} tracks ===", total));
    
    // Clean BOM and special invisible characters from all tracks
    let cleaned_tracks: Vec<SearchResult> = tracks.iter().map(|track| {
        SearchResult {
            title: track.title.trim().trim_start_matches('\u{feff}').trim_end_matches('\u{feff}').to_string(),
            artist: track.artist.trim().trim_start_matches('\u{feff}').trim_end_matches('\u{feff}').to_string(),
            url: track.url.clone(),
            duration: track.duration.clone(),
            cover_url: track.cover_url.clone(),
            source: track.source.clone(),
        }
    }).collect();
    
    // Phase 1: Resolve all tracks through song.link (or YouTube search for local files) - PARALLEL
    println!("\nPhase 1/2: Resolving tracks (parallel, rate-limited)...");
    
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::io::{self, Write};
    
    let resolved = Arc::new(Mutex::new(Vec::new()));
    let batch_size = 3; // Conservative: only 3 concurrent requests to respect rate limits
    let batch_delay_ms = 500; // 500ms delay between batches
    
    for batch_start in (0..total).step_by(batch_size) {
        let batch_end = (batch_start + batch_size).min(total);
        let mut handles = vec![];
        
        for i in batch_start..batch_end {
            let track = cleaned_tracks[i].clone();
            let resolved_clone = Arc::clone(&resolved);
            let track_num = i + 1;
            
            // Stagger thread starts by 150ms to avoid simultaneous API hits
            thread::sleep(Duration::from_millis(150));
            
            let handle = thread::spawn(move || {
                print!("[{}/{}] Resolving: {} - {}... ", track_num, total, track.artist, track.title);
                io::stdout().flush().ok();
        
                // Handle different URL types
                let resolve_result = if track.url.starts_with("local:search:") {
                    // Local file - search YouTube first, then use song.link with the YouTube URL
                    let search_query = track.url.strip_prefix("local:search:").unwrap_or("");
                    let decoded_query = urlencoding::decode(search_query).unwrap_or_else(|_| search_query.into());
            
                    match search_youtube(&decoded_query, 5) {
                        Ok(results) if !results.is_empty() => {
                            let youtube_result = &results[0];
                            println!("found on YouTube");
                    
                            // Now use song.link with the YouTube URL to get full platform availability
                            match resolve_url_with_availability(&youtube_result.url) {
                                Ok((mut metadata, availability, isrc, lossless_url)) => {
                                    // Keep original artist/title from playlist, not YouTube's
                                    metadata.title = track.title.clone();
                                    metadata.artist = track.artist.clone();
                                    metadata.cover_url = track.cover_url.clone();
                                    Ok((metadata, availability, isrc, lossless_url))
                                }
                                Err(_) => {
                                    // song.link failed, but we have YouTube URL - use it directly
                                    let metadata = SearchResult {
                                        title: track.title.clone(),
                                        artist: track.artist.clone(),
                                        duration: youtube_result.duration.clone(),
                                        url: youtube_result.url.clone(),
                                        cover_url: track.cover_url.clone(),
                                        source: "YouTube".to_string(),
                                    };
                                    let availability = PlatformAvailability {
                                        spotify: None,
                                        youtube: Some(PlatformEntity {
                                            url: youtube_result.url.clone(),
                                            entity_id: None,
                                            native_id: None,
                                        }),
                                        youtube_music: None,
                                        apple_music: None,
                                        tidal: None,
                                        soundcloud: None,
                                        deezer: None,
                                        amazon_music: None,
                                    };
                                    Ok((metadata, availability, None, None))
                                }
                            }
                        }
                        Ok(_) => Err("No YouTube results found".to_string()),
                        Err(e) => Err(format!("YouTube search failed: {}", e)),
                    }
                } else if track.url.contains("song.link") {
                    // song.link URL - use full resolution
                    resolve_url_with_availability(&track.url)
                } else {
                    // Fallback for any other URL type
                    resolve_url(&track.url)
                        .map(|metadata| (metadata, PlatformAvailability {
                            spotify: None,
                            youtube: None,
                            youtube_music: None,
                            apple_music: None,
                            tidal: None,
                            soundcloud: None,
                            deezer: None,
                            amazon_music: None,
                        }, None, None))
                };
        
                match resolve_result {
                    Ok((metadata, availability, isrc, lossless_url)) => {
                        println!("?");
                        resolved_clone.lock().unwrap().push((track_num - 1, metadata, availability, isrc, lossless_url));
                    }
                    Err(e) => {
                        println!("? {}", e);
                        log_event("WARN", "track_resolve_failed", {
                            let mut details = HashMap::new();
                            details.insert("track".to_string(), format!("{} - {}", track.artist, track.title));
                            details.insert("error".to_string(), e);
                            details
                        });
                    }
                }
            });
            
            handles.push(handle);
        }
        
        // Wait for this batch to complete before starting next batch
        for handle in handles {
            handle.join().ok();
        }
        
        // Rate limiting: delay between batches to respect API limits
        if batch_end < total {
            thread::sleep(Duration::from_millis(batch_delay_ms));
        }
    }
    
    // Sort results by original track order and extract tuples
    let mut resolved_vec = resolved.lock().unwrap().clone();
    resolved_vec.sort_by_key(|(idx, _, _, _, _)| *idx);
    let resolved: Vec<(SearchResult, PlatformAvailability, Option<String>, Option<String>)> = 
        resolved_vec.into_iter().map(|(_, m, a, i, l)| (m, a, i, l)).collect();
    
    // Phase 2: Download using the proper flow (same as manual download)
    println!("\nPhase 2/2: Downloading {} resolved tracks...", resolved.len());
    let mut progress = BatchDownloadProgress {
        total,
        completed: 0,
        failed: Vec::new(),
        success: Vec::new(),
    };
    
    for (i, (metadata, availability, isrc, lossless_url)) in resolved.iter().enumerate() {
        print!("\n[{}/{}] {} - {}\n", i + 1, resolved.len(), metadata.artist, metadata.title);
        
        // Get YouTube URL for download (yt-dlp needs YouTube URL, not song.link)
        let youtube_url = availability.youtube.as_ref()
            .or(availability.youtube_music.as_ref())
            .map(|p| p.url.clone());
        
        // Create metadata with YouTube URL for download
        let download_metadata = if let Some(yt_url) = youtube_url.clone() {
            SearchResult {
                url: yt_url,
                ..metadata.clone()
            }
        } else {
            // No YouTube URL available - try searching YouTube directly
            println!("  {} No YouTube URL, searching...", "⚠".yellow());
            let search_query = format!("{} {}", metadata.artist, metadata.title);
            match search_youtube(&search_query, 5) {
                Ok(results) if !results.is_empty() => {
                    SearchResult {
                        url: results[0].url.clone(),
                        ..metadata.clone()
                    }
                }
                _ => metadata.clone() // Will likely fail, but worth trying
            }
        };
        
        // Use the same logic as manual download
        let download_result = if quality == "lossless" {
            if availability.tidal.is_some() && isrc.is_some() {
                println!("  Using Tidal (lossless)...");
                // Create TidalDownloader and download by ISRC
                match TidalDownloader::new() {
                    Ok(mut tidal) => {
                        let dir = output_dir.clone().unwrap_or_else(|| load_config().last_directory);
                        tidal.download_by_isrc(isrc.as_ref().unwrap(), &dir, "lossless")
                    }
                    Err(e) => Err(format!("Tidal init failed: {}", e))
                }
            } else if lossless_url.is_some() {
                // Use any available lossless URL (Qobuz, Amazon, etc.)
                println!("  Using lossless source...");
                download_lossless_from_url(metadata, lossless_url.as_ref().unwrap(), output_dir.clone())
            } else {
                println!("  {} Lossless not available, using YouTube...", "⚠".yellow());
                download_track(&download_metadata, "high", output_dir.clone())
            }
        } else {
            // High/Normal quality - use YouTube
            download_track(&download_metadata, quality, output_dir.clone())
        };
        
        match download_result {
            Ok(path) => {
                progress.completed += 1;
                progress.success.push(format!("{} - {}", metadata.artist, metadata.title));
                println!("  ? Saved to: {}", path.display());
                
                log_event("INFO", "track_downloaded", {
                    let mut details = HashMap::new();
                    details.insert("track".to_string(), format!("{} - {}", metadata.artist, metadata.title));
                    details.insert("path".to_string(), path.display().to_string());
                    details
                });
            }
            Err(e) => {
                progress.failed.push(format!("{} - {} ({})", metadata.artist, metadata.title, e));
                println!("  ? Failed: {}", e);
                
                log_event("ERROR", "track_download_failed", {
                    let mut details = HashMap::new();
                    details.insert("track".to_string(), format!("{} - {}", metadata.artist, metadata.title));
                    details.insert("error".to_string(), e);
                    details
                });
            }
        }
    }
    
    println!("\n{}", "=".repeat(60));
    println!("Batch Complete: {}/{} successful", progress.completed, total);
    if !progress.failed.is_empty() {
        println!("Failed: {}", progress.failed.len());
        for failure in &progress.failed {
            println!("  ? {}", failure);
        }
    }
    
    Ok(progress)
}
