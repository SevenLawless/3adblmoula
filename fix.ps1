$p = "c:\Misc Projects\3abdlmoula\src-tauri\src\music.rs"
$c = [System.IO.File]::ReadAllText($p)

$old = "    pub playlists: Vec<Playlist>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DownloadProgress {"

$new = "    pub playlists: Vec<Playlist>,
}

fn default_library_directory() -> PathBuf {
    dirs::audio_dir().unwrap_or_else(|| PathBuf::from(`".`"))
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            spotify_token: None,
            search_cache: HashMap::new(),
            last_directory: default_library_directory(),
            user_profile: None,
            quality: `"high`".to_string(),
            downloaded_tracks: Vec::new(),
            playlists: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DownloadProgress {"

$c = $c.Replace($old, $new)
[System.IO.File]::WriteAllText($p, $c)
Write-Host "Done adding Default impl"
