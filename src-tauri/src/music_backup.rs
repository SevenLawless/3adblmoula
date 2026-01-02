use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::path::{Path, PathBuf};
use std::fs;
use std::fs::File;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL, engine::general_purpose::STANDARD as BASE64};
use sha2::{Sha256, Digest};
use rand::Rng;
use chrono::{DateTime, Utc};
use uuid::Uuid;

// ============================================================================
// Spotify OAuth Configuration
// ============================================================================

const SPOTIFY_CLIENT_ID: &str = "fb15137f526f4baaa7e2b7d9c4750daf";
const SPOTIFY_REDIRECT_URI: &str = "http://127.0.0.1:8888/callback";
const SPOTIFY_SCOPES: &str = "user-read-private user-read-email playlist-read-private playlist-read-collaborative";

// ============================================================================
// Data Structures
// ============================================================================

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
    pub expires_at: u64,  // Unix timestamp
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
    pub album: Option<String>,
    pub duration: String,
    pub file_path: String,
    pub cover_url: Option<String>,
    pub downloaded_at: String, // ISO 8601 timestamp
    pub file_size: u64, // bytes
    pub quality: String, // "high" or "lossless"
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub track_ids: Vec<String>, // References to DownloadedTrack IDs
    #[serde(default)]
    pub imported_tracks: Vec<SearchResult>, // Tracks imported but not downloaded yet
    pub created_at: String,
    pub updated_at: String,
    pub cover_url: Option<String>,
    #[serde(default)]
    pub is_spotify_import: bool, // True if this was imported from Spotify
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

#[derive(Debug, Serialize, Deserialize, Clone)]
struct CachedSearch {
    results: Vec<SearchResult>,
    timestamp: u64,
}

// ============================================================================
// Tidal Lossless Data Structures
// ============================================================================

#[derive(Debug, Deserialize)]
struct TidalAuthResponse {
    access_token: String,
}

#[derive(Debug, Deserialize)]
struct TidalTrack {
    id: i64,
    title: String,
    #[serde(default)]
    isrc: String,
    artist: TidalArtist,
    album: TidalAlbum,
    #[serde(rename = "audioQuality", default)]
    audio_quality: String,
}

#[derive(Debug, Deserialize)]
struct TidalArtist {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TidalAlbum {
    title: String,
    #[serde(default)]
    cover: String,
}

#[derive(Debug, Deserialize)]
struct TidalProxyResponse {
    data: TidalProxyData,
}

#[derive(Debug, Deserialize)]
struct TidalProxyData {
    #[serde(default)]
    manifest: String,
    #[serde(rename = "originalTrackUrl", default)]
    original_track_url: String,
}

#[derive(Debug, Deserialize)]
struct BTSManifest {
    #[serde(rename = "mimeType", default)]
    mime_type: String,
    #[serde(default)]
    codecs: String,
    #[serde(default)]
    urls: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SongLinkResponse {
    #[serde(rename = "linksByPlatform", default)]
    links_by_platform: HashMap<String, SongLinkPlatform>,
}

#[derive(Debug, Deserialize)]
struct SongLinkPlatform {
    url: String,
}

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
    pub quality: String, // "high" or "lossless"
    #[serde(default)]
    pub downloaded_tracks: Vec<DownloadedTrack>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub status: String,  // "pending", "downloading", "success", "error"
    pub message: String,
    pub progress: f32,   // 0.0 to 1.0
}

// ============================================================================
// Helper Functions
// ============================================================================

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

fn generate_code_verifier() -> String {
    generate_random_string(128)
}

fn generate_code_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let result = hasher.finalize();
    BASE64_URL.encode(&result)
}

fn get_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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

// ============================================================================
// Spotify OAuth Functions
// ============================================================================

pub fn spotify_oauth_login() -> Result<SpotifyToken, String> {
    let state = generate_random_string(16);
    let code_verifier = generate_code_verifier();
    let code_challenge = generate_code_challenge(&code_verifier);
    
    // Build authorization URL
    let auth_url = format!(
        "https://accounts.spotify.com/authorize?client_id={}&response_type=code&redirect_uri={}&scope={}&state={}&code_challenge_method=S256&code_challenge={}",
        SPOTIFY_CLIENT_ID,
        urlencoding::encode(SPOTIFY_REDIRECT_URI),
        urlencoding::encode(SPOTIFY_SCOPES),
        state,
        code_challenge
    );
    
    // Open browser
    if let Err(e) = opener::open(&auth_url) {
        return Err(format!("Failed to open browser: {}", e));
    }
    
    // Start local server to receive callback
    let server = tiny_http::Server::http("127.0.0.1:8888")
        .map_err(|e| format!("Failed to start local server: {}", e))?;
    
    // Wait for callback
    let request = server.recv()
        .map_err(|e| format!("Failed to receive callback: {}", e))?;
    
    let url = request.url().to_string();
    
    // Send response to browser
    let response = tiny_http::Response::from_string(
        "<!DOCTYPE html><html><head><title>Authentication Successful</title></head><body style='font-family: Arial; text-align: center; padding: 50px;'><h1>✅ Authentication Successful!</h1><p>You can close this window now.</p></body></html>"
    );
    let _ = request.respond(response);
    
    // Parse callback URL
    if let Some(query) = url.split('?').nth(1) {
        let params: HashMap<_, _> = query
            .split('&')
            .filter_map(|p| {
                let mut parts = p.split('=');
                Some((parts.next()?, parts.next()?))
            })
            .collect();
        
        if let (Some(&code), Some(&returned_state)) = (params.get("code"), params.get("state")) {
            if returned_state != state {
                return Err("State mismatch - possible CSRF attack".to_string());
            }
            
            // Exchange code for tokens
            let client = reqwest::blocking::Client::new();
            let token_response = client.post("https://accounts.spotify.com/api/token")
                .form(&[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", SPOTIFY_REDIRECT_URI),
                    ("client_id", SPOTIFY_CLIENT_ID),
                    ("code_verifier", &code_verifier),
                ])
                .send()
                .map_err(|e| format!("Failed to exchange code: {}", e))?;
            
            let json: serde_json::Value = token_response.json()
                .map_err(|e| format!("Failed to parse token response: {}", e))?;
            
            let access_token = json.get("access_token")
                .and_then(|v| v.as_str())
                .ok_or("No access token in response")?;
            
            let refresh_token = json.get("refresh_token")
                .and_then(|v| v.as_str())
                .ok_or("No refresh token in response")?;
            
            let expires_in = json.get("expires_in")
                .and_then(|v| v.as_u64())
                .unwrap_or(3600);
            
            let expires_at = get_timestamp() + expires_in;
            
            return Ok(SpotifyToken {
                access_token: access_token.to_string(),
                refresh_token: refresh_token.to_string(),
                expires_at,
            });
        }
    }
    
    Err("Failed to get authorization code from callback".to_string())
}

fn refresh_spotify_token(refresh_token: &str) -> Result<SpotifyToken, String> {
    let client = reqwest::blocking::Client::new();
    let response = client.post("https://accounts.spotify.com/api/token")
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", SPOTIFY_CLIENT_ID),
        ])
        .send()
        .map_err(|e| format!("Failed to refresh token: {}", e))?;
    
    let json: serde_json::Value = response.json()
        .map_err(|e| format!("Failed to parse refresh response: {}", e))?;
    
    let access_token = json.get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("No access token in refresh response")?;
    
    let expires_in = json.get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    
    let expires_at = get_timestamp() + expires_in;
    
    Ok(SpotifyToken {
        access_token: access_token.to_string(),
        refresh_token: refresh_token.to_string(),
        expires_at,
    })
}

pub fn get_valid_spotify_token(config: &mut MusicConfig) -> Result<String, String> {
    let now = get_timestamp();
    
    if let Some(token) = &config.spotify_token {
        // Check if token is still valid (with 5 min buffer)
        if token.expires_at > now + 300 {
            return Ok(token.access_token.clone());
        }
        
        // Try to refresh
        match refresh_spotify_token(&token.refresh_token) {
            Ok(new_token) => {
                let access_token = new_token.access_token.clone();
                config.spotify_token = Some(new_token);
                return Ok(access_token);
            }
            Err(_) => {
                // Refresh failed, need to re-authenticate
            }
        }
    }
    
    // Need new authentication
    let token = spotify_oauth_login()?;
    let access_token = token.access_token.clone();
    config.spotify_token = Some(token);
    Ok(access_token)
}

// ============================================================================
// Search Functions
// ============================================================================

pub fn search_spotify(query: &str, num_results: usize, config: &mut MusicConfig) -> Result<Vec<SearchResult>, String> {
    // Minimum query length check
    if query.trim().len() < 2 {
        return Err("Query too short (minimum 2 characters)".to_string());
    }
    
    let query_lower = query.to_lowercase().trim().to_string();
    let cache_key = format!("spotify:{}:{}", query_lower, num_results);
    let now = get_timestamp();
    
    // Check cache first (valid for 1 hour)
    if let Some(cached) = config.search_cache.get(&cache_key) {
        if now - cached.timestamp < 3600 {
            return Ok(cached.results.clone());
        }
    }
    
    // Get valid token
    let token = get_valid_spotify_token(config)?;
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let encoded_query = urlencoding::encode(query);
    let search_url = format!(
        "https://api.spotify.com/v1/search?q={}&type=track&limit={}",
        encoded_query, num_results
    );

    let response = client.get(&search_url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/json")
        .send()
        .map_err(|e| format!("Failed to search: {}", e))?;
    
    if !response.status().is_success() {
        return Err(format!("Spotify API error: {}", response.status()));
    }
    
    let json: serde_json::Value = response.json()
        .map_err(|e| format!("Failed to parse response: {}", e))?;
    
    let mut results = Vec::new();
    
    if let Some(items) = json.get("tracks")
        .and_then(|t| t.get("items"))
        .and_then(|i| i.as_array()) 
    {
        for track in items.iter().take(num_results) {
            let title = track.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown");
            
            let artists: Vec<&str> = track.get("artists")
                .and_then(|a| a.as_array())
                .map(|arr| arr.iter()
                    .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                    .collect())
                .unwrap_or_default();
            let artist = artists.join(", ");
            
            let duration_ms = track.get("duration_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let duration_secs = duration_ms / 1000;
            let duration = format!("{}:{:02}", duration_secs / 60, duration_secs % 60);
            
            let id = track.get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            
            // Get album cover
            let cover_url = track.get("album")
                .and_then(|a| a.get("images"))
                .and_then(|imgs| imgs.as_array())
                .and_then(|arr| arr.get(0))
                .and_then(|img| img.get("url"))
                .and_then(|u| u.as_str())
                .map(|s| s.to_string());
            
            if !id.is_empty() {
                results.push(SearchResult {
                    title: title.to_string(),
                    artist: if artist.is_empty() { "Unknown".to_string() } else { artist },
                    duration,
                    url: format!("https://open.spotify.com/track/{}", id),
                    source: "spotify".to_string(),
                    cover_url,
                });
            }
        }
    }
    
    // Cache the results
    if !results.is_empty() {
        config.search_cache.insert(cache_key, CachedSearch {
            results: results.clone(),
            timestamp: now,
        });
    }
    
    Ok(results)
}

/// Search YouTube using yt-dlp
pub fn search_youtube(query: &str, num_results: usize) -> Result<Vec<SearchResult>, String> {
    // Minimum query length check
    if query.trim().len() < 2 {
        return Err("Query too short (minimum 2 characters)".to_string());
    }
    
    let ytdlp_path = find_executable("yt-dlp")
        .ok_or_else(|| "yt-dlp not found. Please install: pip install yt-dlp".to_string())?;
    
    let search_query = format!("ytsearch{}:{}", num_results, query);
    
    // Get JSON output with video info
    let output = Command::new(&ytdlp_path)
        .arg("--dump-json")
        .arg("--flat-playlist")
        .arg("--no-warnings")
        .arg(&search_query)
        .output()
        .map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp search failed: {}", stderr));
    }
    
    let mut results = Vec::new();
    let stdout = String::from_utf8_lossy(&output.stdout);
    
    for line in stdout.lines() {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(line) {
            let title = json.get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .to_string();
            
            let artist = json.get("channel")
                .or_else(|| json.get("uploader"))
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .to_string();
            
            let duration_secs = json.get("duration")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as u64;
            
            let duration = format!("{}:{:02}", duration_secs / 60, duration_secs % 60);
            
            let url = json.get("url")
                .or_else(|| json.get("webpage_url"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    if let Some(id) = json.get("id").and_then(|v| v.as_str()) {
                        format!("https://www.youtube.com/watch?v={}", id)
                    } else {
                        String::new()
                    }
                });
            
            // Get thumbnail
            let cover_url = json.get("thumbnail")
                .or_else(|| json.get("thumbnails").and_then(|t| t.as_array()).and_then(|arr| arr.first()))
                .and_then(|v| {
                    if v.is_string() {
                        v.as_str().map(|s| s.to_string())
                    } else {
                        v.get("url").and_then(|u| u.as_str()).map(|s| s.to_string())
                    }
                });
            
            if !url.is_empty() {
                results.push(SearchResult {
                    title,
                    artist,
                    duration,
                    url,
                    source: "youtube".to_string(),
                    cover_url,
                });
            }
        }
    }
    
    Ok(results)
}

// ============================================================================
// User Profile Functions
// ============================================================================

pub fn get_user_profile(config: &mut MusicConfig) -> Result<UserProfile, String> {
    // Check if profile is cached
    if let Some(profile) = &config.user_profile {
        return Ok(profile.clone());
    }
    
    // Get valid token
    let token = get_valid_spotify_token(config)?;
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let response = client.get("https://api.spotify.com/v1/me")
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/json")
        .send()
        .map_err(|e| format!("Failed to fetch profile: {}", e))?;
    
    if !response.status().is_success() {
        return Err(format!("Spotify API error: {}", response.status()));
    }
    
    let json: serde_json::Value = response.json()
        .map_err(|e| format!("Failed to parse response: {}", e))?;
    
    let display_name = json.get("display_name")
        .and_then(|v| v.as_str())
        .unwrap_or("Music Lover")
        .to_string();
    
    let email = json.get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    
    let image_url = json.get("images")
        .and_then(|imgs| imgs.as_array())
        .and_then(|arr| arr.get(0))
        .and_then(|img| img.get("url"))
        .and_then(|u| u.as_str())
        .map(|s| s.to_string());
    
    let spotify_url = json.get("external_urls")
        .and_then(|urls| urls.get("spotify"))
        .and_then(|url| url.as_str())
        .map(|s| s.to_string());
    
    let profile = UserProfile {
        display_name,
        email,
        image_url,
        spotify_url,
    };
    
    // Cache the profile
    config.user_profile = Some(profile.clone());
    
    Ok(profile)
}

// ============================================================================
// Library Management
// ============================================================================

/// Get all downloaded tracks
pub fn get_downloaded_tracks(config: &MusicConfig) -> Vec<DownloadedTrack> {
    config.downloaded_tracks.clone()
}

/// Add a track to the library (called after download completes)
pub fn add_downloaded_track(config: &mut MusicConfig, track: DownloadedTrack) -> Result<(), String> {
    // Check if track already exists
    if config.downloaded_tracks.iter().any(|t| t.id == track.id) {
        return Err("Track already in library".to_string());
    }
    
    config.downloaded_tracks.push(track);
    Ok(())
}

/// Remove a track from the library
pub fn remove_downloaded_track(config: &mut MusicConfig, track_id: &str) -> Result<(), String> {
    let initial_len = config.downloaded_tracks.len();
    config.downloaded_tracks.retain(|t| t.id != track_id);
    
    if config.downloaded_tracks.len() == initial_len {
        return Err("Track not found in library".to_string());
    }
    
    // Also remove from all playlists
    for playlist in &mut config.playlists {
        playlist.track_ids.retain(|id| id != track_id);
    }
    
    Ok(())
}

/// Download a track using spotdl and add to library
pub fn download_track_to_library(
    config: &mut MusicConfig,
    search_result: &SearchResult,
    download_dir: &str,
) -> Result<DownloadedTrack, String> {
    // Generate unique ID
    let track_id = Uuid::new_v4().to_string();
    
    // Get quality setting
    let quality = if config.quality.is_empty() {
        "high".to_string()
    } else {
        config.quality.clone()
    };
    
    // Prepare file path
    let extension = if quality == "lossless" { "flac" } else { "mp3" };
    let safe_filename = format!("{} - {}.{}", 
        search_result.artist.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"),
        search_result.title.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"),
        extension
    );
    let file_path = Path::new(download_dir).join(&safe_filename);
    let file_path_str = file_path.to_string_lossy().to_string();
    
    // Actually download the track based on source and quality
    let download_result: Result<Option<String>, String> = if quality == "lossless" && search_result.source == "spotify" {
        // Try Tidal lossless first for Spotify tracks
        match download_lossless_from_tidal(&search_result.url, download_dir) {
            Ok(path) => Ok(Some(path)),
            Err(_) => {
                // Fallback to spotdl with FLAC if Tidal fails
                download_with_spotdl(&search_result.url, download_dir, &quality)?;
                Ok(None)
            }
        }
    } else if search_result.source == "spotify" {
        download_with_spotdl(&search_result.url, download_dir, &quality)?;
        Ok(None)
    } else {
        download_with_ytdlp(&search_result.url, download_dir, &quality)?;
        Ok(None)
    };
    
    // Check if Tidal returned a direct path
    let tidal_path = download_result?;
    
    // Find the downloaded file (spotdl/yt-dlp use their own naming, Tidal gives direct path)
    let dir_path = Path::new(download_dir);
    let mut actual_file_path = file_path_str.clone();
    let mut file_size = 0u64;
    
    // If Tidal returned a direct path, use that
    if let Some(tidal_file_path) = tidal_path {
        actual_file_path = tidal_file_path.clone();
        file_size = fs::metadata(&tidal_file_path).map(|m| m.len()).unwrap_or(0);
    }
    // First check if our expected path exists
    else if file_path.exists() {
        file_size = fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
    } else {
        // Find the downloaded file by matching artist and title
        if let Ok(entries) = fs::read_dir(dir_path) {
            let now = std::time::SystemTime::now();
            let mut best_match: Option<(std::path::PathBuf, u64)> = None;
            
            // Create lowercase versions that will live long enough
            let title_lower = search_result.title.to_lowercase();
            let artist_lower = search_result.artist.to_lowercase();
            let title_words: Vec<&str> = title_lower.split_whitespace().collect();
            let artist_words: Vec<&str> = artist_lower.split_whitespace().collect();
            
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata() {
                    // Check if file was modified in last 60 seconds
                    if let Ok(modified) = metadata.modified() {
                        if let Ok(duration) = now.duration_since(modified) {
                            if duration.as_secs() < 60 {
                                if let Some(filename) = entry.file_name().to_str() {
                                    let filename_lower = filename.to_lowercase();
                                    
                                    // Check if filename contains key words from both artist and title
                                    let has_artist = artist_words.iter().any(|word| filename_lower.contains(word) && word.len() > 2);
                                    let has_title = title_words.iter().any(|word| filename_lower.contains(word) && word.len() > 2);
                                    
                                    if has_artist && has_title {
                                        let size = metadata.len();
                                        if size > 100_000 { // At least 100KB
                                            best_match = Some((entry.path(), size));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            
            if let Some((path, size)) = best_match {
                actual_file_path = path.to_string_lossy().to_string();
                file_size = size;
            } else {
                return Err(format!("Downloaded file not found in {}. The download may have failed.", download_dir));
            }
        } else {
            return Err("Cannot access download directory".to_string());
        }
    }
    
    let track = DownloadedTrack {
        id: track_id,
        title: search_result.title.clone(),
        artist: search_result.artist.clone(),
        album: None,
        duration: search_result.duration.clone(),
        file_path: actual_file_path,
        cover_url: search_result.cover_url.clone(),
        downloaded_at: Utc::now().to_rfc3339(),
        file_size,
        quality,
    };
    
    // Add to library
    config.downloaded_tracks.push(track.clone());
    
    Ok(track)
}

// ============================================================================
// Download Functions
// ============================================================================

/// Find executable in common paths
fn find_executable(name: &str) -> Option<String> {
    // Check common installation paths for Windows
    let common_paths = vec![
        format!("C:\\Python313\\Scripts\\{}.exe", name),
        format!("C:\\Python312\\Scripts\\{}.exe", name),
        format!("C:\\Python311\\Scripts\\{}.exe", name),
        format!("C:\\Python310\\Scripts\\{}.exe", name),
        format!("{}\\AppData\\Local\\Programs\\Python\\Python313\\Scripts\\{}.exe", 
            std::env::var("USERPROFILE").unwrap_or_default(), name),
        format!("{}\\AppData\\Roaming\\Python\\Python313\\Scripts\\{}.exe", 
            std::env::var("USERPROFILE").unwrap_or_default(), name),
    ];
    
    for path in common_paths {
        if Path::new(&path).exists() {
            return Some(path);
        }
    }
    
    // Try using which/where command
    #[cfg(target_os = "windows")]
    {
        if let Ok(output) = Command::new("where").arg(name).output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout);
                let first_line = path.lines().next().unwrap_or("").trim();
                if !first_line.is_empty() && Path::new(first_line).exists() {
                    return Some(first_line.to_string());
                }
            }
        }
    }
    
    // Try just the name (in PATH)
    Some(format!("{}.exe", name))
}

/// Download with spotdl
fn download_with_spotdl(url: &str, output_dir: &str, quality: &str) -> Result<bool, String> {
    let spotdl_path = find_executable("spotdl")
        .ok_or_else(|| "spotdl not found. Please install: pip install spotdl".to_string())?;
    
    // Determine format and bitrate based on quality
    let (format, bitrate) = if quality == "lossless" {
        ("flac", "320k") // FLAC for lossless
    } else if quality == "high" {
        ("mp3", "320k")
    } else {
        ("mp3", "192k")
    };
    
    let extension = if quality == "lossless" { "flac" } else { "mp3" };
    let output_template = Path::new(output_dir).join(format!("{{artist}} - {{title}}.{}", extension));
    
    let mut cmd = Command::new(&spotdl_path);
    cmd.arg("download")
        .arg(url)
        .arg("--output")
        .arg(output_template.to_str().unwrap())
        .arg("--bitrate")
        .arg(bitrate)
        .arg("--format")
        .arg(format)
        .arg("--overwrite")  // Overwrite existing files
        .arg("skip");        // Skip duplicates check (download anyway)
    
    // Check for ffmpeg
    if Path::new("C:\\ffmpeg\\bin\\ffmpeg.exe").exists() {
        cmd.arg("--ffmpeg").arg("C:\\ffmpeg\\bin\\ffmpeg.exe");
    }
    
    match cmd.status() {
        Ok(status) => Ok(status.success()),
        Err(e) => Err(format!("Failed to execute spotdl: {}", e)),
    }
}

/// Download with yt-dlp
fn download_with_ytdlp(url: &str, output_dir: &str, quality: &str) -> Result<bool, String> {
    let ytdlp_path = find_executable("yt-dlp")
        .ok_or_else(|| "yt-dlp not found. Please install yt-dlp".to_string())?;
    
    let output_template = Path::new(output_dir).join("%(uploader)s - %(title)s.%(ext)s");
    
    let mut cmd = Command::new(&ytdlp_path);
    cmd.arg("-f").arg("bestaudio")
        .arg("-o").arg(output_template.to_str().unwrap())
        .arg("--no-playlist")
        .arg("--add-metadata")
        .arg("--embed-thumbnail")
        .arg("-x"); // Extract audio
    
    // Set output format based on quality
    if quality == "lossless" {
        cmd.arg("--audio-format").arg("flac");
        cmd.arg("--audio-quality").arg("0");
    } else if quality == "high" {
        cmd.arg("--audio-format").arg("mp3");
        cmd.arg("--audio-quality").arg("0"); // Best quality MP3 (320k equivalent)
    } else {
        cmd.arg("--audio-format").arg("mp3");
        cmd.arg("--audio-quality").arg("5"); // Medium quality
    }
    
    cmd.arg(url);
    
    // Check for ffmpeg
    if Path::new("C:\\ffmpeg\\bin\\ffmpeg.exe").exists() {
        cmd.arg("--ffmpeg-location").arg("C:\\ffmpeg\\bin");
    }
    
    match cmd.status() {
        Ok(status) => Ok(status.success()),
        Err(e) => Err(format!("Failed to execute yt-dlp: {}", e)),
    }
}

// ============================================================================
// Streaming Functions
// ============================================================================

/// Stream a track using VLC
pub fn stream_track(url: &str, source: &str) -> Result<(), String> {
    // Find VLC
    let vlc_paths = vec![
        "C:\\Program Files\\VideoLAN\\VLC\\vlc.exe",
        "C:\\Program Files (x86)\\VideoLAN\\VLC\\vlc.exe",
    ];
    
    let vlc_path = vlc_paths.iter()
        .find(|p| Path::new(p).exists())
        .ok_or_else(|| "VLC not found. Please install VLC Media Player".to_string())?;
    
    // For Spotify URLs, we need to resolve to actual stream URL first
    let stream_url = if source == "spotify" {
        // Try to get stream URL via yt-dlp
        let ytdlp_path = find_executable("yt-dlp")
            .ok_or_else(|| "yt-dlp not found".to_string())?;
        
        let output = Command::new(&ytdlp_path)
            .arg("-g")
            .arg("-f")
            .arg("bestaudio[ext=m4a]/bestaudio")
            .arg("--no-playlist")
            .arg(url)
            .output()
            .map_err(|e| format!("Failed to resolve stream URL: {}", e))?;
        
        if output.status.success() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            return Err("Failed to resolve stream URL".to_string());
        }
    } else {
        url.to_string()
    };
    
    // Launch VLC
    Command::new(vlc_path)
        .arg(&stream_url)
        .arg("--play-and-exit")
        .spawn()
        .map_err(|e| format!("Failed to launch VLC: {}", e))?;
    
    Ok(())
}

/// Stream a downloaded track from library
pub fn stream_downloaded_track(track: &DownloadedTrack) -> Result<(), String> {
    let file_path = &track.file_path;
    
    if !Path::new(file_path).exists() {
        return Err(format!("File not found: {}", file_path));
    }
    
    // Find VLC
    let vlc_paths = vec![
        "C:\\Program Files\\VideoLAN\\VLC\\vlc.exe",
        "C:\\Program Files (x86)\\VideoLAN\\VLC\\vlc.exe",
    ];
    
    let vlc_path = vlc_paths.iter()
        .find(|p| Path::new(p).exists())
        .ok_or_else(|| "VLC not found. Please install VLC Media Player".to_string())?;
    
    // Launch VLC
    Command::new(vlc_path)
        .arg(file_path)
        .spawn()
        .map_err(|e| format!("Failed to launch VLC: {}", e))?;
    
    Ok(())
}

// ============================================================================
// Playlist Management
// ============================================================================

/// Get all playlists
pub fn get_playlists(config: &MusicConfig) -> Vec<Playlist> {
    config.playlists.clone()
}

/// Get a specific playlist by ID
pub fn get_playlist(config: &MusicConfig, playlist_id: &str) -> Result<Playlist, String> {
    config.playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .cloned()
        .ok_or_else(|| "Playlist not found".to_string())
}

/// Get tracks in a playlist
pub fn get_playlist_tracks(config: &MusicConfig, playlist_id: &str) -> Result<Vec<DownloadedTrack>, String> {
    let playlist = get_playlist(config, playlist_id)?;
    
    let mut tracks = Vec::new();
    for track_id in &playlist.track_ids {
        if let Some(track) = config.downloaded_tracks.iter().find(|t| &t.id == track_id) {
            tracks.push(track.clone());
        }
    }
    
    Ok(tracks)
}

/// Create a new playlist
pub fn create_playlist(config: &mut MusicConfig, name: String) -> Result<Playlist, String> {
    if name.trim().is_empty() {
        return Err("Playlist name cannot be empty".to_string());
    }
    
    let now = Utc::now().to_rfc3339();
    let playlist = Playlist {
        id: Uuid::new_v4().to_string(),
        name: name.trim().to_string(),
        track_ids: Vec::new(),
        imported_tracks: Vec::new(),
        created_at: now.clone(),
        updated_at: now,
        cover_url: None,
        is_spotify_import: false,
    };
    
    config.playlists.push(playlist.clone());
    Ok(playlist)
}

/// Import a Spotify playlist (saves tracks as metadata without downloading)
pub fn import_spotify_playlist(
    config: &mut MusicConfig, 
    playlist_name: &str, 
    tracks: Vec<SearchResult>,
    cover_url: Option<String>
) -> Result<(), String> {
    // Check if playlist already exists
    if let Some(existing) = config.playlists.iter_mut().find(|p| p.name == playlist_name) {
        // Update existing playlist
        existing.imported_tracks = tracks;
        existing.cover_url = cover_url;
        existing.is_spotify_import = true;
        existing.updated_at = Utc::now().to_rfc3339();
    } else {
        // Create new playlist with imported tracks
        let now = Utc::now().to_rfc3339();
        let playlist = Playlist {
            id: Uuid::new_v4().to_string(),
            name: playlist_name.to_string(),
            track_ids: Vec::new(),
            imported_tracks: tracks,
            created_at: now.clone(),
            updated_at: now,
            cover_url,
            is_spotify_import: true,
        };
        config.playlists.push(playlist);
    }
    
    // Save config
    let _ = save_config(config);
    
    Ok(())
}

/// Rename a playlist
pub fn rename_playlist(config: &mut MusicConfig, playlist_id: &str, new_name: String) -> Result<(), String> {
    if new_name.trim().is_empty() {
        return Err("Playlist name cannot be empty".to_string());
    }
    
    let playlist = config.playlists
        .iter_mut()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "Playlist not found".to_string())?;
    
    playlist.name = new_name.trim().to_string();
    playlist.updated_at = Utc::now().to_rfc3339();
    
    Ok(())
}

/// Delete a playlist
pub fn delete_playlist(config: &mut MusicConfig, playlist_id: &str) -> Result<(), String> {
    let initial_len = config.playlists.len();
    config.playlists.retain(|p| p.id != playlist_id);
    
    if config.playlists.len() == initial_len {
        return Err("Playlist not found".to_string());
    }
    
    Ok(())
}

/// Remove an imported track from a playlist by index
pub fn remove_imported_track_from_playlist(config: &mut MusicConfig, playlist_id: &str, track_index: usize) -> Result<(), String> {
    let playlist = config.playlists
        .iter_mut()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "Playlist not found".to_string())?;
    
    if track_index >= playlist.imported_tracks.len() {
        return Err("Track index out of range".to_string());
    }
    
    playlist.imported_tracks.remove(track_index);
    playlist.updated_at = Utc::now().to_rfc3339();
    
    // Save config
    let _ = save_config(config);
    
    Ok(())
}

/// Add a track to a playlist
pub fn add_track_to_playlist(config: &mut MusicConfig, playlist_id: &str, track_id: &str) -> Result<(), String> {
    // Check if track exists in library
    if !config.downloaded_tracks.iter().any(|t| t.id == track_id) {
        return Err("Track not found in library".to_string());
    }
    
    let playlist = config.playlists
        .iter_mut()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "Playlist not found".to_string())?;
    
    // Check if track already in playlist
    if playlist.track_ids.contains(&track_id.to_string()) {
        return Err("Track already in playlist".to_string());
    }
    
    playlist.track_ids.push(track_id.to_string());
    playlist.updated_at = Utc::now().to_rfc3339();
    
    Ok(())
}

/// Remove a track from a playlist
pub fn remove_track_from_playlist(config: &mut MusicConfig, playlist_id: &str, track_id: &str) -> Result<(), String> {
    let playlist = config.playlists
        .iter_mut()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "Playlist not found".to_string())?;
    
    let initial_len = playlist.track_ids.len();
    playlist.track_ids.retain(|id| id != track_id);
    
    if playlist.track_ids.len() == initial_len {
        return Err("Track not in playlist".to_string());
    }
    
    playlist.updated_at = Utc::now().to_rfc3339();
    
    Ok(())
}

// ============================================================================
// Spotify Playlist Import
// ============================================================================

/// Get user's Spotify playlists
pub fn get_spotify_playlists(config: &mut MusicConfig) -> Result<Vec<SpotifyPlaylistInfo>, String> {
    let token = get_valid_spotify_token(config)?;
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let response = client.get("https://api.spotify.com/v1/me/playlists")
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/json")
        .query(&[("limit", "50")])
        .send()
        .map_err(|e| format!("Failed to fetch playlists: {}", e))?;
    
    if !response.status().is_success() {
        return Err(format!("Spotify API error: {}", response.status()));
    }
    
    let json: serde_json::Value = response.json()
        .map_err(|e| format!("Failed to parse response: {}", e))?;
    
    let items = json["items"].as_array()
        .ok_or_else(|| "Invalid response format".to_string())?;
    
    let mut playlists = Vec::new();
    for item in items {
        let id = item["id"].as_str().unwrap_or("").to_string();
        let name = item["name"].as_str().unwrap_or("Unnamed").to_string();
        let owner = item["owner"]["display_name"].as_str().unwrap_or("Unknown").to_string();
        let track_count = item["tracks"]["total"].as_u64().unwrap_or(0) as u32;
        
        let cover_url = item["images"].as_array()
            .and_then(|images| images.first())
            .and_then(|img| img["url"].as_str())
            .map(|s| s.to_string());
        
        let spotify_url = item["external_urls"]["spotify"].as_str()
            .unwrap_or("")
            .to_string();
        
        playlists.push(SpotifyPlaylistInfo {
            id,
            name,
            owner,
            track_count,
            cover_url,
            spotify_url,
        });
    }
    
    Ok(playlists)
}

/// Get tracks from a Spotify playlist
pub fn get_spotify_playlist_tracks(config: &mut MusicConfig, playlist_id: &str) -> Result<Vec<SearchResult>, String> {
    let token = get_valid_spotify_token(config)?;
    
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let url = format!("https://api.spotify.com/v1/playlists/{}/tracks", playlist_id);
    let response = client.get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/json")
        .query(&[("limit", "100")])
        .send()
        .map_err(|e| format!("Failed to fetch playlist tracks: {}", e))?;
    
    // Handle rate limiting
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        // Get retry-after header if available
        let retry_after = response.headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(5);
        
        std::thread::sleep(Duration::from_secs(retry_after));
        
        // Retry once
        let response = client.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/json")
            .query(&[("limit", "100")])
            .send()
            .map_err(|e| format!("Failed to fetch playlist tracks: {}", e))?;
        
        if !response.status().is_success() {
            return Err(format!("Spotify API error after retry: {}", response.status()));
        }
        
        return parse_spotify_playlist_response(response);
    }
    
    if !response.status().is_success() {
        return Err(format!("Spotify API error: {}", response.status()));
    }
    
    parse_spotify_playlist_response(response)
}

fn parse_spotify_playlist_response(response: reqwest::blocking::Response) -> Result<Vec<SearchResult>, String> {
    let json: serde_json::Value = response.json()
        .map_err(|e| format!("Failed to parse response: {}", e))?;
    
    let items = json["items"].as_array()
        .ok_or_else(|| "Invalid response format".to_string())?;
    
    let mut tracks = Vec::new();
    for item in items {
        let track = &item["track"];
        if track.is_null() {
            continue;
        }
        
        let name = track["name"].as_str().unwrap_or("Unknown").to_string();
        let artists = track["artists"].as_array()
            .and_then(|arr| arr.first())
            .and_then(|artist| artist["name"].as_str())
            .unwrap_or("Unknown Artist");
        
        let duration_ms = track["duration_ms"].as_u64().unwrap_or(0);
        let duration_secs = duration_ms / 1000;
        let duration = format!("{}:{:02}", duration_secs / 60, duration_secs % 60);
        
        let cover_url = track["album"]["images"].as_array()
            .and_then(|images| images.first())
            .and_then(|img| img["url"].as_str())
            .map(|s| s.to_string());
        
        let url = track["external_urls"]["spotify"].as_str()
            .unwrap_or("")
            .to_string();
        
        tracks.push(SearchResult {
            title: name,
            artist: artists.to_string(),
            duration,
            url,
            source: "spotify".to_string(),
            cover_url,
        });
    }
    
    Ok(tracks)
}

// ============================================================================
// Tidal Lossless Download Functions
// ============================================================================

/// Download lossless FLAC from Tidal (converts Spotify URL to Tidal)
pub fn download_lossless_from_tidal(spotify_url: &str, output_dir: &str) -> Result<String, String> {
    // Extract Spotify track ID
    let track_id = extract_spotify_track_id(spotify_url)
        .ok_or_else(|| "Could not extract Spotify track ID".to_string())?;
    
    // Get Tidal URL from Spotify via song.link API
    let tidal_url = get_tidal_url_from_spotify(&track_id)?;
    
    // Extract Tidal track ID
    let tidal_track_id = extract_tidal_track_id(&tidal_url)
        .ok_or_else(|| "Could not extract Tidal track ID".to_string())?;
    
    // Get track info from Tidal
    let track_info = get_tidal_track_info(tidal_track_id)?;
    
    // Get FLAC download URL from Tidal proxies
    let download_url = get_tidal_download_url(tidal_track_id)?;
    
    // Sanitize filename
    let safe_artist = track_info.artist.name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let safe_title = track_info.title.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let filename = format!("{} - {}.flac", safe_artist, safe_title);
    let filepath = Path::new(output_dir).join(&filename);
    
    // Download the file
    download_file_from_url(&download_url, &filepath)?;
    
    Ok(filepath.to_string_lossy().to_string())
}

fn extract_spotify_track_id(url: &str) -> Option<String> {
    if url.contains("/track/") {
        let parts: Vec<&str> = url.split("/track/").collect();
        if parts.len() >= 2 {
            let id = parts[1].split('?').next()?.to_string();
            return Some(id);
        }
    } else if url.contains("spotify:track:") {
        let parts: Vec<&str> = url.split("spotify:track:").collect();
        if parts.len() >= 2 {
            return Some(parts[1].to_string());
        }
    }
    None
}

fn get_tidal_url_from_spotify(spotify_track_id: &str) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let spotify_url = format!("https://open.spotify.com/track/{}", spotify_track_id);
    let api_url = format!("https://api.song.link/v1-alpha.1/links?url={}", urlencoding::encode(&spotify_url));

    // Try up to 3 times with exponential backoff for rate limits
    let mut retry_count = 0;
    let max_retries = 3;
    
    loop {
        let response = client.get(&api_url)
            .send()
            .map_err(|e| format!("Request failed: {}", e))?;

        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            retry_count += 1;
            if retry_count > max_retries {
                return Err("Rate limited by song.link API - try again later".to_string());
            }
            
            // Get retry-after header or use exponential backoff
            let wait_secs = response.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(3 * retry_count as u64);
            
            std::thread::sleep(Duration::from_secs(wait_secs));
            continue;
        }

        if !response.status().is_success() {
            return Err(format!("API error: {}", response.status()));
        }

        let songlink_resp: SongLinkResponse = response.json().map_err(|e| e.to_string())?;

        if let Some(tidal) = songlink_resp.links_by_platform.get("tidal") {
            return Ok(tidal.url.clone());
        } else {
            return Err("Tidal not available for this track".to_string());
        }
    }
}

fn extract_tidal_track_id(url: &str) -> Option<i64> {
    if url.contains("/track/") {
        let parts: Vec<&str> = url.split("/track/").collect();
        if parts.len() >= 2 {
            let id_str = parts[1].split('?').next()?;
            return id_str.parse().ok();
        }
    }
    None
}

fn get_tidal_access_token() -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;

    let client_id = "6BDSRdpK9hqEBTgU";
    let client_secret = "xeuPmY7nbpZ9IIbLAcQ93shka1VNheUAqN6IcszjTG8=";

    let auth_url = "https://auth.tidal.com/v1/oauth2/token";
    let data = format!("client_id={}&grant_type=client_credentials", client_id);

    let response = client.post(auth_url)
        .basic_auth(client_id, Some(client_secret))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(data)
        .send()
        .map_err(|e| format!("Auth failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Auth failed: {}", response.status()));
    }

    let auth_resp: TidalAuthResponse = response.json().map_err(|e| e.to_string())?;
    Ok(auth_resp.access_token)
}

fn get_tidal_track_info(track_id: i64) -> Result<TidalTrack, String> {
    let token = get_tidal_access_token()?;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;

    let url = format!("https://api.tidal.com/v1/tracks/{}?countryCode=US", track_id);

    let response = client.get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Tidal API error: {}", response.status()));
    }

    response.json().map_err(|e| e.to_string())
}

fn get_tidal_download_url(track_id: i64) -> Result<String, String> {
    let proxy_apis = vec![
        "https://vogel.qqdl.site",
        "https://maus.qqdl.site",
        "https://hund.qqdl.site",
        "https://eu-maus.qqdl.site",
        "https://eu-katze.qqdl.site",
        "https://katze.qqdl.site",
        "https://wolf.qqdl.site",
        "https://tidal.kinoplus.online",
        "https://tidal-api.binimum.org",
        "https://tidal-api-2.binimum.org",
        "https://dev-api.squid.wtf",
        "https://triton.squid.wtf",
    ];

    for api_base in &proxy_apis {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .ok();
        
        let Some(client) = client else { continue };

        let url = format!("{}/track/?id={}&quality=LOSSLESS", api_base, track_id);

        if let Ok(response) = client.get(&url).send() {
            if response.status().is_success() {
                if let Ok(proxy_resp) = response.json::<TidalProxyResponse>() {
                    if !proxy_resp.data.original_track_url.is_empty() {
                        return Ok(proxy_resp.data.original_track_url);
                    }

                    if !proxy_resp.data.manifest.is_empty() {
                        if let Ok(decoded) = BASE64.decode(&proxy_resp.data.manifest) {
                            let manifest_str = String::from_utf8_lossy(&decoded);

                            if manifest_str.starts_with("{") {
                                if let Ok(bts) = serde_json::from_str::<BTSManifest>(&manifest_str) {
                                    if !bts.urls.is_empty() {
                                        return Ok(bts.urls[0].clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Err("All Tidal proxies failed - lossless not available".to_string())
}

fn download_file_from_url(url: &str, filepath: &PathBuf) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;

    let mut response = client.get(url)
        .send()
        .map_err(|e| format!("Download failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("HTTP error: {}", response.status()));
    }

    let mut file = File::create(filepath).map_err(|e| e.to_string())?;

    let mut buffer = [0u8; 8192];
    loop {
        let bytes_read = response.read(&mut buffer).map_err(|e| e.to_string())?;
        if bytes_read == 0 { break; }
        file.write_all(&buffer[..bytes_read]).map_err(|e| e.to_string())?;
    }

    Ok(())
}

