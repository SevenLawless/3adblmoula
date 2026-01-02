use std::fs::File;
use std::io::{Write, Read};
use std::path::PathBuf;
use std::time::Duration;
use std::thread;
use serde::{Deserialize, Serialize};
use reqwest::blocking::Client;
use rand::Rng;

#[derive(Debug, Deserialize)]
struct DoubleDoubleSubmitResponse {
    success: bool,
    id: String,
}

#[derive(Debug, Deserialize)]
struct DoubleDoubleStatusResponse {
    status: String,
    #[serde(rename = "friendlyStatus")]
    friendly_status: Option<String>,
    url: Option<String>,
    current: Option<CurrentTrack>,
}

#[derive(Debug, Deserialize)]
struct CurrentTrack {
    name: String,
    artist: String,
}

pub struct AmazonDownloader {
    client: Client,
    regions: Vec<String>,
}

impl AmazonDownloader {
    pub fn new() -> Result<Self, String> {
        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| format!("Failed to create HTTP client: {}", e))?;
        
        Ok(AmazonDownloader {
            client,
            regions: vec!["us".to_string(), "eu".to_string()],
        })
    }
    
    fn get_random_user_agent(&self) -> String {
        let mut rng = rand::thread_rng();
        format!(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_{}_{}) AppleWebKit/{}.{} (KHTML, like Gecko) Chrome/{}.0.{}.{} Safari/{}.{}",
            rng.gen_range(11..15),
            rng.gen_range(4..9),
            rng.gen_range(530..537),
            rng.gen_range(30..37),
            rng.gen_range(80..105),
            rng.gen_range(3000..4500),
            rng.gen_range(60..125),
            rng.gen_range(530..537),
            rng.gen_range(30..36)
        )
    }
    
    fn download_from_service(&self, amazon_url: &str, output_dir: &PathBuf) -> Result<PathBuf, String> {
        let mut last_error = String::new();
        
        for region in &self.regions {
            println!("\nTrying region: {}...", region);
            let base_url = format!("https://{}.doubledouble.top", region);
            
            // Step 1: Submit download request
            let encoded_url = urlencoding::encode(amazon_url);
            let submit_url = format!("{}/dl?url={}", base_url, encoded_url);
            
            let req = self.client.get(&submit_url)
                .header("User-Agent", self.get_random_user_agent())
                .build()
                .map_err(|e| format!("Failed to create request: {}", e))?;
            
            println!("Submitting download request...");
            let resp = match self.client.execute(req) {
                Ok(r) => r,
                Err(e) => {
                    last_error = format!("Failed to submit request: {}", e);
                    continue;
                }
            };
            
            if resp.status() != 200 {
                last_error = format!("Submit failed with status {}", resp.status());
                continue;
            }
            
            let submit_resp: DoubleDoubleSubmitResponse = match resp.json() {
                Ok(r) => r,
                Err(e) => {
                    last_error = format!("Failed to decode submit response: {}", e);
                    continue;
                }
            };
            
            if !submit_resp.success || submit_resp.id.is_empty() {
                last_error = "Submit request failed".to_string();
                continue;
            }
            
            let download_id = submit_resp.id;
            println!("Download ID: {}", download_id);
            
            // Step 2: Poll for completion
            let status_url = format!("{}/dl/{}", base_url, download_id);
            println!("Waiting for download to complete...");
            
            let max_wait = Duration::from_secs(300);
            let poll_interval = Duration::from_secs(3);
            let mut elapsed = Duration::from_secs(0);
            
            while elapsed < max_wait {
                thread::sleep(poll_interval);
                elapsed += poll_interval;
                
                let status_req = match self.client.get(&status_url)
                    .header("User-Agent", self.get_random_user_agent())
                    .build() {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                
                let status_resp = match self.client.execute(status_req) {
                    Ok(r) => r,
                    Err(_) => {
                        print!("\rStatus check failed, retrying...");
                        continue;
                    }
                };
                
                if status_resp.status() != 200 {
                    print!("\rStatus check failed (status {}), retrying...", status_resp.status());
                    continue;
                }
                
                let status: DoubleDoubleStatusResponse = match status_resp.json() {
                    Ok(s) => s,
                    Err(_) => {
                        print!("\rInvalid JSON response, retrying...");
                        continue;
                    }
                };
                
                if status.status == "done" {
                    println!("\nDownload ready!");
                    
                    let file_url = status.url.ok_or("No download URL in response")?;
                    let file_url = if file_url.starts_with("./") {
                        format!("{}/{}", base_url, &file_url[2..])
                    } else if file_url.starts_with('/') {
                        format!("{}{}", base_url, file_url)
                    } else {
                        file_url
                    };
                    
                    let current = status.current.ok_or("No track info in response")?;
                    let track_name = current.name;
                    let artist = current.artist;
                    
                    println!("Downloading: {} - {}", artist, track_name);
                    
                    // Download file
                    let download_req = self.client.get(&file_url)
                        .header("User-Agent", self.get_random_user_agent())
                        .build()
                        .map_err(|e| format!("Failed to create download request: {}", e))?;
                    
                    let mut file_resp = self.client.execute(download_req)
                        .map_err(|e| format!("Failed to download file: {}", e))?;
                    
                    if file_resp.status() != 200 {
                        return Err(format!("Download failed with status {}", file_resp.status()));
                    }
                    
                    // Generate filename
                    let mut file_name = format!("{} - {}.flac", artist, track_name);
                    for c in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
                        file_name = file_name.replace(c, "");
                    }
                    file_name = file_name.trim().to_string();
                    
                    let file_path = output_dir.join(&file_name);
                    
                    // Save file
                    let mut out = File::create(&file_path)
                        .map_err(|e| format!("Failed to create file: {}", e))?;
                    
                    println!("Downloading...");
                    let mut downloaded: u64 = 0;
                    let mut buffer = [0; 8192];
                    
                    loop {
                        match file_resp.read(&mut buffer) {
                            Ok(0) => break,
                            Ok(n) => {
                                out.write_all(&buffer[..n])
                                    .map_err(|e| format!("Failed to write file: {}", e))?;
                                downloaded += n as u64;
                                print!("\rDownloaded: {:.2} MB", downloaded as f64 / (1024.0 * 1024.0));
                            }
                            Err(e) => return Err(format!("Failed to read response: {}", e)),
                        }
                    }
                    
                    println!("\nDownload complete!");
                    return Ok(file_path);
                    
                } else if status.status == "error" {
                    let error_msg = status.friendly_status.unwrap_or_else(|| "Unknown error".to_string());
                    last_error = format!("Processing failed: {}", error_msg);
                    break;
                } else {
                    // Still processing
                    let friendly_status = status.friendly_status.unwrap_or(status.status);
                    print!("\r{}...", friendly_status);
                }
            }
            
            if elapsed >= max_wait {
                last_error = "Download timeout".to_string();
            }
            
            if !last_error.is_empty() {
                println!("\nError with {} region: {}", region, last_error);
            }
        }
        
        Err(format!("All regions failed. Last error: {}", last_error))
    }
    
    pub fn download_by_url(&self, amazon_url: &str, output_dir: &PathBuf, spotify_title: Option<&str>, spotify_artist: Option<&str>) -> Result<PathBuf, String> {
        std::fs::create_dir_all(output_dir)
            .map_err(|e| format!("Failed to create output directory: {}", e))?;
        
        println!("Using Amazon URL: {}", amazon_url);
        
        // Convert album URL to track URL if needed
        let amazon_url = if amazon_url.contains("trackAsin=") {
            let parts: Vec<&str> = amazon_url.split("trackAsin=").collect();
            if parts.len() > 1 {
                let track_asin = parts[1].split('&').next().unwrap_or("");
                format!("https://music.amazon.com/tracks/{}?musicTerritory=US", track_asin)
            } else {
                amazon_url.to_string()
            }
        } else {
            amazon_url.to_string()
        };
        
        let downloaded_path = self.download_from_service(&amazon_url, output_dir)?;
        
        // Rename file to use Spotify metadata if provided
        if let (Some(title), Some(artist)) = (spotify_title, spotify_artist) {
            let mut file_name = format!("{} - {}.flac", artist, title);
            for c in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
                file_name = file_name.replace(c, "");
            }
            file_name = file_name.trim().to_string();
            
            let new_path = output_dir.join(&file_name);
            
            // Only rename if the new filename is different
            if downloaded_path != new_path {
                if let Err(e) = std::fs::rename(&downloaded_path, &new_path) {
                    println!("Warning: Failed to rename file: {}", e);
                    Ok(downloaded_path)
                } else {
                    println!("Renamed to: {}", file_name);
                    Ok(new_path)
                }
            } else {
                Ok(downloaded_path)
            }
        } else {
            Ok(downloaded_path)
        }
    }
}
