//! `rustpal.config` — persistent player preferences (username, etc.).
//!
//! The config is a small JSON file stored next to the executable (or in the
//! user's home directory when no explicit path is given). Only the fields that
//! affect multiplayer identity live here; game save data stays in the engine's
//! own snapshot format.
//!
//! File layout (JSON):
//!
//! ```json
//! { "username": "lixiaoyao" }
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default username prefix when no config exists yet. A short random suffix is
/// appended so two local instances do not collide by default; users can still
/// set a unique name with `playserver config set <name>`.
pub const DEFAULT_USERNAME_PREFIX: &str = "player";

/// Persistent player configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PalConfig {
    /// Display name used when joining a multiplayer session.
    pub username: String,
}

/// Generate a default username with a short random suffix (e.g. `player-a3f`).
///
/// The suffix is 3 hex digits derived from the current nanosecond clock, enough
/// to separate a handful of local instances without being unwieldy. Users who
/// want a stable or memorable name should set one explicitly.
fn default_username() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{DEFAULT_USERNAME_PREFIX}-{:03x}", nanos & 0xfff)
}

impl PalConfig {
    /// Load the config from `path`, falling back to defaults when absent or
    /// malformed. A missing file is not an error — the caller can still join
    /// with the default username and save later.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .map(|mut config| {
                if config.username.trim().is_empty() {
                    config.username = default_username();
                }
                config
            })
            .unwrap_or_else(|| PalConfig {
                username: default_username(),
            })
    }

    /// Persist the config to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| e.to_string())
    }

    /// Default config path: `rustpal.config` in the current directory, unless
    /// `$HOME/.config/rustpal/rustpal.config` exists and the local one does not.
    pub fn default_path() -> PathBuf {
        let local = PathBuf::from("rustpal.config");
        if local.is_file() {
            return local;
        }
        if let Some(home) = home_dir() {
            let candidate = home.join(".config").join("rustpal").join("rustpal.config");
            if candidate.is_file() {
                return candidate;
            }
        }
        local
    }
}

impl Default for PalConfig {
    fn default() -> Self {
        Self {
            username: default_username(),
        }
    }
}

/// Best-effort home directory lookup (HOME on unix, USERPROFILE on windows).
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_username_through_save_and_load() {
        let dir = std::env::temp_dir().join("pal_server_config_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("rustpal.config");
        let config = PalConfig {
            username: "lixiaoyao".into(),
        };
        config.save(&path).unwrap();
        let loaded = PalConfig::load(&path);
        assert_eq!(loaded.username, "lixiaoyao");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_falls_back_to_default_username() {
        let path = std::env::temp_dir().join("pal_server_config_missing.rs");
        let _ = std::fs::remove_file(&path);
        let config = PalConfig::load(&path);
        // The default username carries a random suffix to avoid local collisions.
        assert!(
            config.username.starts_with(DEFAULT_USERNAME_PREFIX),
            "expected prefix {DEFAULT_USERNAME_PREFIX}, got {}",
            config.username
        );
        assert_ne!(config.username, DEFAULT_USERNAME_PREFIX);
    }

    #[test]
    fn empty_username_is_replaced_with_default() {
        let dir = std::env::temp_dir().join("pal_server_config_empty_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("rustpal.config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"username":""}"#).unwrap();
        let loaded = PalConfig::load(&path);
        assert!(loaded.username.starts_with(DEFAULT_USERNAME_PREFIX));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
