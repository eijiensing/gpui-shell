//! Persistent shell settings.
//!
//! The file at [`settings_path`] is the single source of truth at runtime.
//! Nix's job (see the flake's `programs.gpuiShell` module) is to seed it once,
//! on first activation, with the schema's declared defaults; after that the
//! file is the shell's own, and the settings panel edits it directly. A later
//! `home-manager switch` never overwrites it, the same way niri's own
//! `config.kdl` is seeded rather than managed, so a declarative default and a
//! live, GUI-editable setting don't fight over the same file.

use std::fs;
use std::path::PathBuf;

use gpui::Global;
use serde::{Deserialize, Serialize};

use crate::theme::ThemeDef;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShellConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub clock_seconds: bool,
    /// Extra themes merged into the built-in catalog; see
    /// [`crate::theme::ThemeCatalog::build`].
    #[serde(default)]
    pub themes: Vec<ThemeDef>,
}

impl Global for ShellConfig {}

fn default_theme() -> String {
    "Tokyo Night".to_string()
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            clock_seconds: false,
            themes: Vec::new(),
        }
    }
}

fn config_dir() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"),
    }
    .join("gpui-shell")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Loads the settings file, falling back to in-process defaults (not writing
/// anything) when it is missing or unparsable. A bare `cargo run` with no
/// flake involved should still start up with sane settings.
pub fn load() -> ShellConfig {
    fs::read_to_string(settings_path())
        .ok()
        .and_then(|text| match serde_json::from_str(&text) {
            Ok(config) => Some(config),
            Err(err) => {
                eprintln!("gpui-shell: ignoring unparsable settings.json: {err}");
                None
            }
        })
        .unwrap_or_default()
}

/// Atomically writes `config` to [`settings_path`].
pub fn save(config: &ShellConfig) -> std::io::Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;

    let text = serde_json::to_string_pretty(config)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let tmp = dir.join("settings.json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, settings_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let config: ShellConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.theme, default_theme());
        assert!(!config.clock_seconds);
        assert!(config.themes.is_empty());
    }
}
