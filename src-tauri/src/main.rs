// ============================================================================
// STEP 1 & 2: Headless Music Downloader (Terminal UI)
// - NO GUI (Tauri removed)
// - NO Streaming (VLC/mpv removed)
// - song.link is the resolver backbone
// - Local playback only (after full download)
// ============================================================================

mod music;
mod amazon;
mod db;

use colored::*;
use dialoguer::{Input, theme::ColorfulTheme};
use std::io::{self, Write};

fn main() {
    // Initialize database
    if let Err(e) = db::init_db() {
        println!("{}", "⚠ Database Initialization Failed".red().bold());
        println!("{}", e.to_string().yellow());
        println!("\nPress Enter to exit...");
        let mut _pause = String::new();
        std::io::stdin().read_line(&mut _pause).unwrap();
        return;
    }
    
    // Check dependencies on startup
    if let Err(e) = music::check_dependencies() {
        println!("{}", "⚠ Dependency Check Failed".red().bold());
        println!("{}", e.yellow());
        println!("\nPress Enter to exit...");
        let mut _pause = String::new();
        std::io::stdin().read_line(&mut _pause).unwrap();
        return;
    }
    
    run_menu();
}

// ============================================================================
// Main Menu System
// ============================================================================

fn run_menu() {
    let config = music::load_config();
    
    loop {
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Music Downloader - Local Playback Only".bold().cyan());
        println!("{}", "=".repeat(60));
        println!("Library: {}", config.last_directory.display().to_string().bright_black());
        println!();
        println!("{}", "Main Menu:".bold());
        println!("  [{}] Download (save to disk)", "1".green());
        println!("  [{}] Play Downloaded (play saved files)", "2".green());
        println!("  [{}] Manage Playlists", "3".green());
        println!("  [{}] Settings", "4".green());
        println!("  [{}] Exit", "0".red());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        match choice {
            "1" => download_menu(),
            "2" => play_downloaded_menu(),
            "3" => playlist_menu(),
            "4" => settings_menu(),
            "0" => {
                println!("\n{}", "Goodbye!".green());
                break;
            }
            _ => println!("{}", "Invalid option. Try again.".red()),
        }
    }
}

// ============================================================================
// Download Menu
// ============================================================================

fn download_menu() {
    loop {
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Download Menu".bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        println!("{}", "Source Selection:".bold());
        println!("  [{}] URL or Search", "1".green());
        println!("  [{}] My Playlists", "2".green());
        println!("  [{}] Back to main menu", "0".yellow());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        match choice {
            "1" => download_from_url(),
            "2" => download_from_playlists(),
            "0" => break,
            _ => println!("{}", "Invalid option. Try again.".red()),
        }
    }
}

fn download_from_url() {
    println!("\n{}", "Download from URL".bold());
    print!("Enter URL or search query: ");
    io::stdout().flush().unwrap();
    
    let mut input = String::new();
    io::stdin().read_line(&mut input).unwrap();
    let input = input.trim();
    
    if input.is_empty() {
        println!("{}", "No input provided.".yellow());
        return;
    }
    
    // Check if input is a URL or search query
    let url = if is_url(input) {
        // It's a URL, use directly
        input.to_string()
    } else {
        // It's a search query, show search results
        println!("\n{}", "Searching for tracks...".cyan());
        
        // Search both Spotify and YouTube
        let spotify_results = match music::search_spotify(input, 15) {
            Ok(results) => results,
            Err(e) => {
                println!("{}", format!("Spotify search failed: {}", e).yellow());
                Vec::new()
            }
        };
        
        let youtube_results = match music::search_youtube(input, 15) {
            Ok(results) => results,
            Err(e) => {
                println!("{}", format!("YouTube search failed: {}", e).yellow());
                Vec::new()
            }
        };
        
        if spotify_results.is_empty() && youtube_results.is_empty() {
            println!("{}", "No results found.".red());
            println!("\nPress Enter to continue...");
            let mut _pause = String::new();
            io::stdin().read_line(&mut _pause).unwrap();
            return;
        }
        
        // Display search results
        println!("\n{}", "Search Results:".bold());
        println!();
        
        if !spotify_results.is_empty() {
            println!("{}", "From Spotify:".bold().green());
            for (i, result) in spotify_results.iter().enumerate() {
                println!("  [{}] {} - {} ({})", 
                    format!("{}", i + 1).green(), 
                    result.title, 
                    result.artist, 
                    result.duration
                );
            }
            println!();
        }
        
        let spotify_count = spotify_results.len();
        if !youtube_results.is_empty() {
            println!("{}", "From YouTube:".bold().red());
            for (i, result) in youtube_results.iter().enumerate() {
                println!("  [{}] {} - {} ({})", 
                    format!("{}", spotify_count + i + 1).red(), 
                    result.title, 
                    result.artist, 
                    result.duration
                );
            }
            println!();
        }
        
        println!("  [{}] Cancel", "0".yellow());
        println!();
        print!("Select a track: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        let selected_idx: usize = match choice.parse() {
            Ok(0) => return,
            Ok(n) if n > 0 && n <= spotify_count + youtube_results.len() => n - 1,
            _ => {
                println!("{}", "Invalid selection.".red());
                println!("\nPress Enter to continue...");
                let mut _pause = String::new();
                io::stdin().read_line(&mut _pause).unwrap();
                return;
            }
        };
        
        // Get the selected track URL
        let selected_url = if selected_idx < spotify_count {
            spotify_results[selected_idx].url.clone()
        } else {
            youtube_results[selected_idx - spotify_count].url.clone()
        };
        
        selected_url
    };
    
    println!("\n{}", "Checking platform availability...".cyan());
    
    // First, resolve URL and get platform availability
    let (metadata, availability, _, lossless_url) = match music::resolve_url_with_availability(&url) {
        Ok(result) => result,
        Err(e) => {
            println!("{}", format!("✗ Failed to resolve URL: {}", e).red());
            println!("\nPress Enter to continue...");
            let mut _pause = String::new();
            io::stdin().read_line(&mut _pause).unwrap();
            return;
        }
    };

    // Check if true lossless is available
    let has_lossless = music::has_true_lossless(&availability);

    // Show platform availability
    println!("\n{}", "Platform Availability:".bold());
    if availability.spotify.is_some() {
        println!("  {} Spotify", "✓".green());
    }
    if availability.youtube.is_some() {
        println!("  {} YouTube", "✓".green());
    }
    if availability.tidal.is_some() {
        println!("  {} Tidal (Lossless)", "✓".green().bold());
    }
    if availability.amazon_music.is_some() {
        println!("  {} Amazon Music (Lossless)", "✓".green().bold());
    }
    
    // Quality selection with conditional lossless option
    let quality = select_quality_with_availability(has_lossless);
    
    println!("\n{}", format!("Downloading: {}", url).cyan());
    println!("Quality: {}", quality);
    
    // Route to appropriate downloader
    let result = if quality == "lossless" && has_lossless {
        // Use Tidal/Amazon URL from song.link for true lossless
        if let Some(lossless_platform_url) = lossless_url {
            println!("{}", "Using Tidal/Amazon for lossless download...".cyan());
            music::download_lossless_from_url(&metadata, &lossless_platform_url, None)
        } else {
            println!("{}", "Warning: No lossless platform URL available, falling back to YouTube FLAC (lossy)".yellow());
            music::download_track(&metadata, quality, None)
        }
    } else {
        // Use yt-dlp for normal/high quality
        music::download_track(&metadata, quality, None)
    };
    
    match result {
        Ok(path) => {
            println!("{}", format!("✓ Downloaded: {}", path.display()).green());
        }
        Err(e) => println!("{}", format!("✗ Download failed: {}", e).red()),
    }
    
    println!("\nPress Enter to continue...");
    let mut _pause = String::new();
    io::stdin().read_line(&mut _pause).unwrap();
}

fn download_from_playlists() {
    let config = music::load_config();
    
    if config.playlists.is_empty() {
        println!("\n{}", "No playlists found. Import from Spotify first.".yellow());
        println!("Press Enter to continue...");
        let mut _pause = String::new();
        io::stdin().read_line(&mut _pause).unwrap();
        return;
    }
    
    println!("\n{}", "Your Playlists:".bold());
    for (i, playlist) in config.playlists.iter().enumerate() {
        println!("  [{}] {} ({} tracks)", i + 1, playlist.name, playlist.imported_tracks.len());
    }
    println!("  [{}] Back", "0".yellow());
    
    print!("\nSelect playlist: ");
    io::stdout().flush().unwrap();
    
    let mut choice = String::new();
    io::stdin().read_line(&mut choice).unwrap();
    
    if let Ok(idx) = choice.trim().parse::<usize>() {
        if idx == 0 {
            return;
        }
        if idx > 0 && idx <= config.playlists.len() {
            let playlist = &config.playlists[idx - 1];
            
            // Ask: download all or select songs?
            println!("\n{}", "Download Options:".bold());
            println!("  [{}] Download all {} tracks", "1".green(), playlist.imported_tracks.len());
            println!("  [{}] Select tracks to download", "2".green());
            println!("  [{}] Cancel", "0".yellow());
            
            print!("\nSelect option: ");
            io::stdout().flush().unwrap();
            
            let mut download_choice = String::new();
            io::stdin().read_line(&mut download_choice).unwrap();
            
            match download_choice.trim() {
                "1" => {
                    // Batch download all tracks
                    let quality = select_quality();
                    println!("\n{}", format!("Batch downloading: {}", playlist.name).cyan().bold());
                    
                    match music::batch_download_playlist(&playlist.imported_tracks, quality, None) {
                        Ok(progress) => {
                            println!("\n{}", "✓ Batch download complete!".green().bold());
                            println!("  Success: {}", progress.completed);
                            println!("  Failed: {}", progress.failed.len());
                        }
                        Err(e) => println!("{}", format!("✗ Batch download failed: {}", e).red()),
                    }
                    
                    println!("\nPress Enter to continue...");
                    let mut _pause = String::new();
                    io::stdin().read_line(&mut _pause).unwrap();
                }
                "2" => {
                    // Interactive track selection
                    loop {
                        println!("\n{}", format!("Playlist: {}", playlist.name).bold());
                        println!("{}", "=".repeat(60));
                        
                        for (i, track) in playlist.imported_tracks.iter().enumerate() {
                            println!("  [{}] {} - {}", i + 1, track.artist.bright_white(), track.title);
                        }
                        
                        println!();
                        println!("  [{}] Done selecting", "0".yellow());
                        println!();
                        
                        print!("Select track number to download: ");
                        io::stdout().flush().unwrap();
                        
                        let mut track_choice = String::new();
                        io::stdin().read_line(&mut track_choice).unwrap();
                        let track_choice = track_choice.trim();

                        if track_choice == "0" {
                            break;
                        } else if let Ok(track_idx) = track_choice.parse::<usize>() {
                            if track_idx > 0 && track_idx <= playlist.imported_tracks.len() {
                                let track = &playlist.imported_tracks[track_idx - 1];

                                println!("\n{}", format!("Preparing: {} - {}", track.artist, track.title).cyan());
                                println!("{}", "Checking platform availability...".dimmed());

                                // For local:search: tracks, use the original encoded search query
                                // For other tracks, construct from artist + title
                                let search_query = if track.url.starts_with("local:search:") {
                                    let encoded_query = track.url.strip_prefix("local:search:").unwrap_or("");
                                    urlencoding::decode(encoded_query)
                                        .unwrap_or_else(|_| encoded_query.into())
                                        .to_string()
                                } else {
                                    format!("{} {}", track.artist, track.title)
                                };

                                // Cache-only optimization:
                                // If song.link availability is cached, don't block on YouTube fallback.
                                let is_cached_songlink = track.url.contains("song.link")
                                    && music::has_cached_availability(&track.url);

                                // Spawn YouTube search only when we might need it.
                                let yt_handle: Option<std::thread::JoinHandle<Option<String>>> = if track.url.starts_with("local:search:") {
                                    let search_query = search_query.clone();
                                    Some(std::thread::spawn(move || {
                                        music::search_youtube(&search_query, 5).ok()
                                            .and_then(|r| r.first().map(|t| t.url.clone()))
                                    }))
                                } else if track.url.contains("song.link") {
                                    if is_cached_songlink {
                                        None
                                    } else {
                                        let search_query = search_query.clone();
                                        Some(std::thread::spawn(move || {
                                            music::search_youtube(&search_query, 5).ok()
                                                .and_then(|r| r.first().map(|t| t.url.clone()))
                                        }))
                                    }
                                } else {
                                    let search_query = search_query.clone();
                                    Some(std::thread::spawn(move || {
                                        music::search_youtube(&search_query, 5).ok()
                                            .and_then(|r| r.first().map(|t| t.url.clone()))
                                    }))
                                };

                                let (resolved, youtube_fallback) = if track.url.starts_with("local:search:") {
                                    // Local file - wait for YouTube search result, then resolve
                                    let yt_url = yt_handle.and_then(|h| h.join().ok().flatten());
                                    let fallback = yt_url.clone();
                                    let res = if let Some(url) = yt_url {
                                        music::resolve_url_with_availability(&url).ok()
                                    } else {
                                        None
                                    };
                                    (res, fallback)
                                } else if track.url.contains("song.link") {
                                    let res = music::resolve_url_with_availability(&track.url).ok();
                                    let fallback = if is_cached_songlink {
                                        None
                                    } else {
                                        yt_handle.and_then(|h| h.join().ok().flatten())
                                    };
                                    (res, fallback)
                                } else {
                                    let fallback = yt_handle.and_then(|h| h.join().ok().flatten());
                                    (None, fallback)
                                };
                                
                                // Determine lossless availability and select quality accordingly
                                let (has_lossless, metadata, mut availability, lossless_url) = match &resolved {
                                    Some((m, a, _, l)) => (music::has_true_lossless(a), Some(m.clone()), Some(a.clone()), l.clone()),
                                    None => (false, None, None, None)
                                };
                                
                                // Check if YouTube fallback found something and update availability
                                let has_youtube_fallback = youtube_fallback.is_some();
                                if has_youtube_fallback && availability.is_some() {
                                    let avail = availability.as_mut().unwrap();
                                    if avail.youtube.is_none() && avail.youtube_music.is_none() {
                                        // Add YouTube from fallback search to availability display
                                        avail.youtube = Some(music::PlatformEntity {
                                            url: youtube_fallback.clone().unwrap(),
                                            entity_id: None,
                                            native_id: None,
                                        });
                                    }
                                }
                                
                                // Show availability
                                if let Some(ref avail) = availability {
                                    println!("\n{}", "Platform Availability:".bold());
                                    if avail.spotify.is_some() { println!("  {} Spotify", "✓".green()); }
                                    if avail.youtube.is_some() || avail.youtube_music.is_some() { 
                                        println!("  {} YouTube", "✓".green()); 
                                    }
                                    if avail.tidal.is_some() { println!("  {} Tidal (Lossless)", "✓".green().bold()); }
                                    if avail.amazon_music.is_some() { println!("  {} Amazon Music (Lossless)", "✓".green().bold()); }
                                } else if has_youtube_fallback {
                                    // No availability but have YouTube fallback
                                    println!("\n{}", "Platform Availability:".bold());
                                    println!("  {} YouTube", "✓".green());
                                }
                                
                                // Select quality with availability info
                                let quality = select_quality_with_availability(has_lossless);
                                
                                // Check for duplicates before downloading
                                match music::check_duplicate_before_download(&track.artist, &track.title, quality) {
                                    Ok((should_download, existing_path, is_upgrade)) => {
                                        if !should_download {
                                            println!("{}", format!("✓ Already downloaded: {}", existing_path.unwrap_or_default()).yellow());
                                            println!("\nPress Enter to continue...");
                                            let mut _pause = String::new();
                                            io::stdin().read_line(&mut _pause).unwrap();
                                            continue;
                                        }
                                        
                                        if is_upgrade {
                                            println!("{}", format!("↑ Quality upgrade: {} → {}", "existing", quality).cyan());
                                            // Remove old file after successful download
                                        }
                                    }
                                    Err(e) => {
                                        println!("{}", format!("Warning: Duplicate check failed: {}", e).yellow());
                                    }
                                }
                                
                                println!("\n{}", format!("Downloading: {} - {}", track.artist, track.title).cyan());
                                
                                let download_result = if let Some(meta) = metadata {
                                    if quality == "lossless" && has_lossless && lossless_url.is_some() {
                                        let url = lossless_url.as_ref().unwrap();
                                        let is_tidal = url.contains("tidal.com");
                                        let is_amazon = url.contains("amazon");
                                        
                                        let platform = if is_tidal {
                                            "Tidal"
                                        } else if is_amazon {
                                            "Amazon Music"
                                        } else {
                                            "lossless platform"
                                        };
                                        
                                        println!("{}", format!("Using {} for lossless...", platform).cyan());
                                        let lossless_result = music::download_lossless_from_url(&meta, url, None);
                                        
                                        // If lossless fails (e.g., Amazon not implemented), fall back to YouTube high quality
                                        if lossless_result.is_err() && is_amazon {
                                            println!("{}", "Amazon not yet supported, falling back to YouTube high quality...".yellow());
                                            let youtube_url = availability.as_ref()
                                                .and_then(|a| a.youtube.as_ref().or(a.youtube_music.as_ref()))
                                                .map(|p| p.url.clone())
                                                .or(youtube_fallback.clone());
                                            
                                            if let Some(yt_url) = youtube_url {
                                                let yt_metadata = music::SearchResult {
                                                    url: yt_url,
                                                    title: track.title.clone(),
                                                    artist: track.artist.clone(),
                                                    ..meta
                                                };
                                                music::download_track(&yt_metadata, "high", None)
                                            } else {
                                                lossless_result // Return original error
                                            }
                                        } else {
                                            lossless_result
                                        }
                                    } else {
                                        // Get YouTube URL from availability, or use parallel search fallback
                                        let youtube_url = availability.as_ref()
                                            .and_then(|a| a.youtube.as_ref().or(a.youtube_music.as_ref()))
                                            .map(|p| p.url.clone());
                                        
                                        let final_yt_url = youtube_url.or(youtube_fallback.clone());
                                        
                                        if final_yt_url.is_none() {
                                            println!("{}", "YouTube not found, search completed in parallel".dimmed());
                                        }
                                        
                                        if let Some(yt_url) = final_yt_url {
                                            let yt_metadata = music::SearchResult {
                                                url: yt_url,
                                                title: track.title.clone(),
                                                artist: track.artist.clone(),
                                                ..meta
                                            };
                                            music::download_track(&yt_metadata, quality, None)
                                        } else {
                                            Err("No YouTube URL available".to_string())
                                        }
                                    }
                                } else {
                                    // Fallback for direct URLs or use parallel YouTube search
                                    // IMPORTANT: Never use track.url if it's a local:search: URL
                                    if let Some(yt_url) = youtube_fallback {
                                        let yt_metadata = music::SearchResult {
                                            url: yt_url,
                                            title: track.title.clone(),
                                            artist: track.artist.clone(),
                                            duration: track.duration.clone(),
                                            cover_url: track.cover_url.clone(),
                                            source: "YouTube".to_string(),
                                        };
                                        music::download_track(&yt_metadata, quality, None)
                                    } else if track.url.starts_with("local:search:") {
                                        // local:search: but no YouTube URL found - this is an error
                                        Err("Failed to find YouTube URL for local track".to_string())
                                    } else {
                                        // Regular URL, use it directly
                                        music::download_track(track, quality, None)
                                    }
                                };
                                
                                match download_result {
                                    Ok(_) => println!("{}", "✓ Download complete!".green()),
                                    Err(e) => println!("{}", format!("✗ Download failed: {}", e).red()),
                                }
                                
                                println!("\nPress Enter to continue...");
                                let mut _pause = String::new();
                                io::stdin().read_line(&mut _pause).unwrap();
                            } else {
                                println!("{}", "Invalid track number.".red());
                            }
                        } else {
                            println!("{}", "Invalid option.".red());
                        }
                    }
                }
                "0" => {}
                _ => println!("{}", "Invalid option.".red()),
            }
        }
    }
}

fn select_quality() -> &'static str {
    println!("\n{}", "Quality Selection:".bold());
    println!("  [{}] Normal (128-192 kbps)", "1".green());
    println!("  [{}] High (256-320 kbps)", "2".green());
    println!("  [{}] Lossless (FLAC)", "3".green());
    
    print!("Select quality [default: 2]: ");
    io::stdout().flush().unwrap();
    
    let mut choice = String::new();
    io::stdin().read_line(&mut choice).unwrap();
    
    match choice.trim() {
        "1" => "normal",
        "3" => "lossless",
        _ => "high",
    }
}

fn select_quality_with_availability(has_lossless: bool) -> &'static str {
    println!("\n{}", "Quality Selection:".bold());
    println!("  [{}] Normal (128-192 kbps)", "1".green());
    println!("  [{}] High (256-320 kbps)", "2".green());
    
    if has_lossless {
        println!("  [{}] Lossless (FLAC from Tidal/Qobuz/Amazon)", "3".green().bold());
    } else {
        println!("  [{}] {}", "3".dimmed(), "Lossless (Not available - would use lossy YouTube FLAC)".dimmed());
    }
    
    print!("Select quality [default: 2]: ");
    io::stdout().flush().unwrap();
    
    let mut choice = String::new();
    io::stdin().read_line(&mut choice).unwrap();
    
    match choice.trim() {
        "1" => "normal",
        "3" => if has_lossless { "lossless" } else { 
            println!("{}", "Warning: True lossless not available, using High quality instead".yellow());
            "high"
        },
        _ => "high",
    }
}

// ============================================================================
// Play Downloaded Menu
// ============================================================================

fn play_downloaded_menu() {
    // Auto-scan library for new files first (silent if no new tracks)
    if let Ok(new_tracks) = music::scan_library() {
        if !new_tracks.is_empty() {
            println!("\n{}", format!("✓ Auto-scan: Found {} new track(s) in library", new_tracks.len()).bright_black());
        }
    }
    
    // Auto-verify library to ensure all tracks are playable
    println!("{}", "Verifying library...".bright_black());
    if let Err(e) = music::verify_library() {
        println!("{}", format!("Warning: Library verification failed: {}", e).yellow());
    }
    
    loop {
        let config = music::load_config();
        
        if config.downloaded_tracks.is_empty() {
            println!("\n{}", "No downloaded tracks. Download some first!".yellow());
            println!("Press Enter to continue...");
            let mut _pause = String::new();
            io::stdin().read_line(&mut _pause).unwrap();
            return;
        }
    
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Play Downloaded Tracks".bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        
        for (i, track) in config.downloaded_tracks.iter().enumerate() {
            println!("  [{}] {} - {}", i + 1, track.artist.bright_white(), track.title);
        }
        
        println!();
        println!("  [{}] Play all in sequence", "a".green());
        println!("  [{}] Back to main menu", "0".yellow());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        if choice == "0" {
            break;
        } else if choice == "a" {
            // STEP 13: Play all with Rodio
            println!("\n{}", "Playing all tracks...".cyan());
            match music::MusicPlayer::new() {
                Ok(player) => {
                    for (i, track) in config.downloaded_tracks.iter().enumerate() {
                        println!("\n[{}/{}] {} - {}", i + 1, config.downloaded_tracks.len(), 
                            track.artist.bright_white(), track.title);
                        
                        match player.play_from_library(&track.id) {
                            Ok(_) => {
                                println!("  ▶ Playing...");
                                println!("  Press Enter to skip to next track");
                                player.wait_until_end();
                            }
                            Err(e) => println!("  ✗ Error: {}", e.red()),
                        }
                    }
                    println!("\n{}", "✓ Playlist complete!".green());
                }
                Err(e) => println!("{}", format!("✗ Failed to initialize player: {}", e).red()),
            }
            
            println!("\nPress Enter to continue...");
            let mut _pause = String::new();
            io::stdin().read_line(&mut _pause).unwrap();
        } else if let Ok(idx) = choice.parse::<usize>() {
            if idx > 0 && idx <= config.downloaded_tracks.len() {
                let track = &config.downloaded_tracks[idx - 1];
                println!("\n{}", format!("Playing: {} - {}", track.artist, track.title).cyan());
                
                // STEP 13: Use Rodio for playback
                match music::MusicPlayer::new() {
                    Ok(player) => {
                        match player.play_from_library(&track.id) {
                            Ok(_) => {
                                println!("  ▶ Playing... (will auto-stop at end)");
                                player.wait_until_end();
                                println!("{}", "  ✓ Playback finished".green());
                            }
                            Err(e) => println!("  ✗ Error: {}", e.red()),
                        }
                    }
                    Err(e) => println!("{}", format!("✗ Failed to initialize player: {}", e).red()),
                }
                
                println!("\nPress Enter to continue...");
                let mut _pause = String::new();
                io::stdin().read_line(&mut _pause).unwrap();
            }
        } else {
            println!("{}", "Invalid option.".red());
        }
    }
}

// ============================================================================
// Playlist Menu
// ============================================================================

fn playlist_menu() {
    loop {
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Playlist Management".bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        println!("{}", "Options:".bold());
        println!("  [{}] Import from Spotify", "1".green());
        println!("  [{}] View my playlists", "2".green());
        println!("  [{}] Back to main menu", "0".yellow());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        match choice {
            "1" => import_spotify_playlist(),
            "2" => view_playlists(),
            "0" => break,
            _ => println!("{}", "Invalid option. Try again.".red()),
        }
    }
}

fn import_spotify_playlist() {
    println!("\n{}", "Import from Spotify".bold());
    println!("{}", "Note: Uses Spotify API".bright_black());
    
    print!("Enter Spotify playlist URL: ");
    io::stdout().flush().unwrap();
    
    let mut url = String::new();
    io::stdin().read_line(&mut url).unwrap();
    let url = url.trim();
    
    if url.is_empty() {
        return;
    }
    
    println!("\n{}", "Fetching playlist from Spotify...".cyan());
    match music::import_spotify_playlist(url) {
        Ok(playlist) => {
            println!("{}", format!("✓ Imported: {} ({} tracks)", playlist.name, playlist.imported_tracks.len()).green());
            println!("\n{}", "You can now download tracks from this playlist in the Download menu.".bright_black());
        }
        Err(e) => println!("{}", format!("✗ Error: {}", e).red()),
    }
    
    println!("\nPress Enter to continue...");
    let mut _pause = String::new();
    io::stdin().read_line(&mut _pause).unwrap();
}

fn view_playlists() {
    let config = music::load_config();
    
    if config.playlists.is_empty() {
        println!("\n{}", "No playlists found.".yellow());
        println!("\nPress Enter to continue...");
        let mut _pause = String::new();
        io::stdin().read_line(&mut _pause).unwrap();
        return;
    }
    
    loop {
        let config = music::load_config();
        
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Your Playlists".bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        
        for (i, playlist) in config.playlists.iter().enumerate() {
            println!("  [{}] {} ({} tracks)", i + 1, playlist.name.bright_white(), playlist.imported_tracks.len());
        }
        
        println!();
        println!("  [{}] Back", "0".yellow());
        println!();
        print!("Select playlist to view: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        if choice == "0" {
            break;
        }
        
        if let Ok(idx) = choice.parse::<usize>() {
            if idx > 0 && idx <= config.playlists.len() {
                let playlist_id = config.playlists[idx - 1].id.clone();
                view_playlist_details(&playlist_id);
            } else {
                println!("{}", "Invalid option.".red());
            }
        } else {
            println!("{}", "Invalid option.".red());
        }
    }
}

fn view_playlist_details(playlist_id: &str) {
    loop {
        // Reload playlist from config each iteration (for refresh to take effect)
        let config = music::load_config();
        let playlist = match config.playlists.iter().find(|p| p.id == playlist_id) {
            Some(p) => p,
            None => {
                println!("{}", "Playlist not found.".red());
                break;
            }
        };
        
        println!("\n{}", "=".repeat(60));
        println!("{}", format!("  Playlist: {}", playlist.name).bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        println!("{}", format!("Total Tracks: {}", playlist.imported_tracks.len()).bright_black());
        println!("{}", format!("ID: {}", playlist.id).bright_black());
        println!("{}", format!("Spotify Import: {}", if playlist.is_spotify_import { "Yes" } else { "No" }).bright_black());
        if let Some(ref url) = playlist.source_url {
            println!("{}", format!("Source: {}", url).bright_black());
        }
        println!();
        
        // Show ALL tracks
        for (i, track) in playlist.imported_tracks.iter().enumerate() {
            println!("  {}. {} - {}", i + 1, track.artist.bright_white(), track.title);
        }
        
        println!();
        println!("{}", "Options:".bold());
        println!("  [{}] Download all tracks from this playlist", "1".green());
        println!("  [{}] Refresh playlist (re-fetch from Spotify)", "2".green());
        println!("  [{}] Delete playlist", "3".red());
        println!("  [{}] Back to playlists", "0".yellow());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        match choice {
            "1" => {
                println!("\n{}", "Starting batch download...".cyan());
                println!("{}", "This will download all tracks from the playlist.".bright_black());
                
                let quality = select_quality();
                let config = music::load_config();
                
                match music::batch_download_playlist(&playlist.imported_tracks, quality, Some(config.last_directory)) {
                    Ok(progress) => {
                        println!("\n{}", "=".repeat(60));
                        println!("{}", format!("✓ Downloaded: {} tracks", progress.success.len()).green());
                        if !progress.failed.is_empty() {
                            println!("{}", format!("✗ Failed: {} tracks", progress.failed.len()).red());
                        }
                        println!("{}", "=".repeat(60));
                    }
                    Err(e) => println!("{}", format!("✗ Error: {}", e).red()),
                }
                
                println!("\nPress Enter to continue...");
                let mut _pause = String::new();
                io::stdin().read_line(&mut _pause).unwrap();
            }
            "2" => {
                println!("\n{}", "Refreshing playlist...".cyan());
                match music::refresh_playlist(playlist_id) {
                    Ok(_) => {
                        println!("{}", "Playlist updated successfully!".green());
                    }
                    Err(e) => {
                        println!("{}", format!("✗ Error: {}", e).red());
                    }
                }
                println!("\nPress Enter to continue...");
                let mut _pause = String::new();
                io::stdin().read_line(&mut _pause).unwrap();
                // Loop will re-read the updated playlist
            }
            "3" => {
                // Confirm deletion
                print!("{}", "Are you sure you want to delete this playlist? (y/N): ".red());
                io::stdout().flush().unwrap();
                
                let mut confirm = String::new();
                io::stdin().read_line(&mut confirm).unwrap();
                
                if confirm.trim().to_lowercase() == "y" {
                    match music::delete_playlist(playlist_id) {
                        Ok(name) => {
                            println!("{}", format!("✓ Playlist '{}' deleted.", name).green());
                        }
                        Err(e) => {
                            println!("{}", format!("✗ Error: {}", e).red());
                        }
                    }
                    println!("\nPress Enter to continue...");
                    let mut _pause = String::new();
                    io::stdin().read_line(&mut _pause).unwrap();
                    break; // Exit to playlist list since this playlist no longer exists
                } else {
                    println!("{}", "Deletion cancelled.".yellow());
                }
            }
            "0" => break,
            _ => println!("{}", "Invalid option.".red()),
        }
    }
}

// Helper Functions

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://") || s.starts_with("www.")
}

// ============================================================================
// Settings Menu
// ============================================================================

fn settings_menu() {
    loop {
        println!("\n{}", "=".repeat(60));
        println!("{}", "  Settings".bold().cyan());
        println!("{}", "=".repeat(60));
        println!();
        
        // Show cache statistics
        if let Ok(stats) = db::get_cache_stats() {
            println!("{}", "Cache Statistics:".bold());
            println!("  Cached Tracks: {}", stats.total_tracks);
            println!("  URL Mappings: {}", stats.total_url_mappings);
            println!("  YouTube Cache: {}", stats.total_youtube_cache);
            println!("  Cache Size: {:.2} MB", stats.cache_size_mb);
            println!();
        }
        
        // Show download statistics
        if let Ok((total, size_bytes, this_month)) = db::get_download_stats() {
            let size_mb = size_bytes as f64 / (1024.0 * 1024.0);
            let size_gb = size_mb / 1024.0;
            
            println!("{}", "Download Statistics:".bold());
            println!("  Total Downloads: {}", total);
            println!("  This Month: {}", this_month);
            if size_gb > 1.0 {
                println!("  Storage Used: {:.2} GB", size_gb);
            } else {
                println!("  Storage Used: {:.2} MB", size_mb);
            }
            println!();
        }
        
        println!("{}", "Options:".bold());
        println!("  [{}] Set Custom Spotify API Credentials", "1".green());
        println!("  [{}] Clear Custom Credentials (use defaults)", "2".green());
        println!("  [{}] Clear Old Cache Entries (90+ days, unused)", "3".yellow());
        println!("  [{}] Back to Main Menu", "0".yellow());
        println!();
        
        print!("Select option: ");
        io::stdout().flush().unwrap();
        
        let mut choice = String::new();
        io::stdin().read_line(&mut choice).unwrap();
        let choice = choice.trim();
        
        match choice {
            "1" => {
                println!("\n{}", "=".repeat(60));
                println!("{}", "  Spotify API Credentials".bold().cyan());
                println!("{}", "=".repeat(60));
                println!();
                println!("{}", "To reduce rate limiting, you can provide your own Spotify API credentials.".bright_black());
                println!("{}", "Get them from: https://developer.spotify.com/dashboard".bright_blue());
                println!();
                
                let client_id: String = Input::with_theme(&ColorfulTheme::default())
                    .with_prompt("Client ID")
                    .allow_empty(true)
                    .interact_text()
                    .unwrap();
                
                if client_id.is_empty() {
                    println!("{}", "Cancelled.".yellow());
                    continue;
                }
                
                let client_secret: String = Input::with_theme(&ColorfulTheme::default())
                    .with_prompt("Client Secret")
                    .allow_empty(true)
                    .interact_text()
                    .unwrap();
                
                if client_secret.is_empty() {
                    println!("{}", "Cancelled.".yellow());
                    continue;
                }
                
                music::set_custom_spotify_credentials(client_id, client_secret);
                println!("{}", "✓ Custom Spotify credentials set!".green());
            }
            "2" => {
                music::set_custom_spotify_credentials(String::new(), String::new());
                println!("{}", "✓ Cleared custom credentials. Using default credential pool.".green());
            }
            "3" => {
                println!("\nClearing cache entries older than 90 days with 0 hits...");
                match db::clear_old_cache(90) {
                    Ok((tracks, yt)) => {
                        println!("{}", format!("✓ Removed {} old track entries and {} YouTube cache entries", tracks, yt).green());
                    }
                    Err(e) => println!("{}", format!("✗ Failed to clear cache: {}", e).red()),
                }
                println!("\nPress Enter to continue...");
                let mut _pause = String::new();
                io::stdin().read_line(&mut _pause).unwrap();
            }
            "0" => break,
            _ => println!("{}", "Invalid option.".red()),
        }
    }
}