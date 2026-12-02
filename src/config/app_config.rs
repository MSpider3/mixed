use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Application configuration persisted to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Path to the music library directory.
    pub music_dir: Option<String>,
    /// Default volume (0-100).
    pub volume: u8,
    /// Whether the visualizer is enabled by default.
    pub visualizer_enabled: bool,
    /// Visualizer height in rows.
    pub visualizer_height: u16,
    /// Whether cover art display is enabled.
    pub cover_enabled: bool,
    /// Color scheme index.
    pub color_scheme: usize,
    /// Whether to strip track numbers from display titles.
    pub strip_track_numbers: bool,
    /// Whether desktop notifications are enabled on song change.
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    /// Spotify Personal Client ID (if configured).
    #[serde(default)]
    pub spotify_client_id: Option<String>,
    /// Custom path to yt-dlp binary (if not on PATH).
    #[serde(default)]
    pub yt_dlp_path: Option<String>,
    /// Extra arguments passed to yt-dlp on every download, e.g. to enable a
    /// JavaScript runtime other than its default.
    #[serde(default)]
    pub yt_dlp_args: Vec<String>,
    /// Maximum size of the YouTube audio cache in MB (default 512).
    #[serde(default = "default_yt_cache_mb")]
    pub yt_cache_mb: usize,
    /// Preferred YouTube audio quality format (default "bestaudio").
    #[serde(default = "default_yt_audio_quality")]
    pub yt_audio_quality: String,
    /// Whether lyrics found online for a local track are saved as a `.lrc` file
    /// next to it. When off they are kept in the cache directory.
    #[serde(default = "default_true")]
    pub save_lyrics_next_to_songs: bool,
    /// Browser for the YouTube Music sign-in window (a name on PATH or a path).
    /// Unset: the first of Brave, Chrome, Chromium, Vivaldi and Firefox found.
    #[serde(default)]
    pub youtube_browser: Option<String>,
    /// Set by `load` when config.json was unreadable and moved aside (never saved).
    #[serde(skip)]
    pub recovered_from_bad_file: bool,
}

fn default_true() -> bool {
    true
}

fn default_yt_cache_mb() -> usize {
    512
}

fn default_yt_audio_quality() -> String {
    "bestaudio".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            music_dir: None,
            volume: 80,
            visualizer_enabled: true,
            visualizer_height: 5,
            cover_enabled: true,
            color_scheme: 0,
            strip_track_numbers: true,
            desktop_notifications: true,
            spotify_client_id: None,
            yt_dlp_path: None,
            yt_dlp_args: Vec::new(),
            yt_cache_mb: 512,
            yt_audio_quality: "bestaudio".to_string(),
            save_lyrics_next_to_songs: true,
            youtube_browser: None,
            recovered_from_bad_file: false,
        }
    }
}

/// Returns the path to the config file.
pub fn config_path() -> PathBuf {
    let is_test = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .map(|name| name.contains("test") || name.contains("mpris"))
        .unwrap_or(false);

    if is_test {
        let mut path = std::env::temp_dir();
        path.push("mixed_test_config.json");
        path
    } else if let Some(dir) = directories::ProjectDirs::from("", "", "mixed") {
        let mut path = dir.config_dir().to_path_buf();
        let _ = fs::create_dir_all(&path);
        path.push("config.json");
        path
    } else {
        let user = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
        let fallback_dir = std::env::temp_dir().join(format!("mixed-{}", user));
        let _ = fs::create_dir_all(&fallback_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&fallback_dir, fs::Permissions::from_mode(0o700));
        }
        fallback_dir.join("config.json")
    }
}

impl AppConfig {
    /// Load config from disk or create default.
    pub fn load() -> Self {
        Self::load_from(&config_path())
    }

    /// Load the config at `path`. A file that cannot be read as a config is moved
    /// to `<path>.bad`, so that the next save does not destroy it.
    fn load_from(path: &std::path::Path) -> Self {
        let Ok(data) = fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str(&data) {
            Ok(config) => config,
            Err(e) => {
                let bad = path.with_extension("json.bad");
                log::warn!(
                    "{} is not a valid config ({}); keeping it as {} and using defaults",
                    path.display(),
                    e,
                    bad.display()
                );
                let _ = fs::rename(path, bad);
                Self {
                    recovered_from_bad_file: true,
                    ..Self::default()
                }
            }
        }
    }

    /// Save config to disk.
    pub fn save(&self) {
        let path = config_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_missing_fields_takes_their_defaults() {
        let dir = tempfile_dir("partial");
        let path = dir.join("config.json");
        fs::write(&path, r#"{"volume": 33}"#).unwrap();
        let config = AppConfig::load_from(&path);
        assert_eq!(config.volume, 33);
        assert!(config.visualizer_enabled);
        assert!(path.exists());
    }

    #[test]
    fn a_broken_config_is_kept_aside_not_overwritten() {
        let dir = tempfile_dir("broken");
        let path = dir.join("config.json");
        fs::write(&path, "{ not json").unwrap();
        let config = AppConfig::load_from(&path);
        assert_eq!(config.volume, AppConfig::default().volume);
        assert!(!path.exists());
        assert!(config.recovered_from_bad_file);
        assert_eq!(
            fs::read_to_string(dir.join("config.json.bad")).unwrap(),
            "{ not json"
        );
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mixed_cfg_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
