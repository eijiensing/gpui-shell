//! Named color themes: a 16-color ANSI palette plus a few role colors, shared
//! by the island and extended to other services through [`targets`].
//!
//! A [`ThemeDef`] is the wire format (hex strings; what a settings file or a
//! Nix module declares). [`Theme`] is the resolved, render-ready form the rest
//! of the shell works with.

pub mod targets;

use std::path::{Path, PathBuf};

use gpui::{Global, Hsla, Rgba};
use serde::{Deserialize, Serialize};

/// The 16 ANSI terminal colors, named the way terminal emulators and `neovim`
/// colorschemes expect them.
#[derive(Clone, Copy, Debug)]
pub struct Ansi {
    pub black: Hsla,
    pub red: Hsla,
    pub green: Hsla,
    pub yellow: Hsla,
    pub blue: Hsla,
    pub magenta: Hsla,
    pub cyan: Hsla,
    pub white: Hsla,
    pub bright_black: Hsla,
    pub bright_red: Hsla,
    pub bright_green: Hsla,
    pub bright_yellow: Hsla,
    pub bright_blue: Hsla,
    pub bright_magenta: Hsla,
    pub bright_cyan: Hsla,
    pub bright_white: Hsla,
}

impl Ansi {
    /// The 16 colors in terminal order, for the swatch grid.
    pub fn as_array(&self) -> [Hsla; 16] {
        [
            self.black,
            self.red,
            self.green,
            self.yellow,
            self.blue,
            self.magenta,
            self.cyan,
            self.white,
            self.bright_black,
            self.bright_red,
            self.bright_green,
            self.bright_yellow,
            self.bright_blue,
            self.bright_magenta,
            self.bright_cyan,
            self.bright_white,
        ]
    }
}

/// A fully resolved theme, ready to apply to the shell and to every
/// [`targets::ThemeTarget`].
#[derive(Clone)]
pub struct Theme {
    pub name: String,
    pub background: Hsla,
    pub foreground: Hsla,
    /// Highlight color used for selections and borders outside the island's
    /// own animated appearance (e.g. niri's focus ring).
    pub accent: Hsla,
    pub ansi: Ansi,
    /// Image shown as the theme's preview and set as the desktop background.
    pub wallpaper: Option<PathBuf>,
}

/// Wire format for a theme: every color as a hex string, the shape a settings
/// file (and therefore a Nix module) declares one in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeDef {
    pub name: String,
    pub background: String,
    pub foreground: String,
    pub accent: String,
    /// The 16 ANSI colors in terminal order (black, red, ..., bright white).
    ///
    /// A `Vec` rather than `[String; 16]` so a custom theme with the wrong
    /// count (e.g. a Nix module typo) fails to resolve on its own, in
    /// [`ThemeDef::resolve`], instead of making the whole settings file
    /// unparsable.
    pub colors: Vec<String>,
    #[serde(default)]
    pub wallpaper: Option<String>,
}

impl ThemeDef {
    pub fn resolve(&self) -> Result<Theme, String> {
        if self.colors.len() != 16 {
            return Err(format!(
                "expected 16 ansi colors, got {}",
                self.colors.len()
            ));
        }

        let mut c = self.colors.iter().map(|hex| parse_hex(hex));
        let mut next = || c.next().expect("colors has exactly 16 entries");

        Ok(Theme {
            name: self.name.clone(),
            background: parse_hex(&self.background)?,
            foreground: parse_hex(&self.foreground)?,
            accent: parse_hex(&self.accent)?,
            ansi: Ansi {
                black: next()?,
                red: next()?,
                green: next()?,
                yellow: next()?,
                blue: next()?,
                magenta: next()?,
                cyan: next()?,
                white: next()?,
                bright_black: next()?,
                bright_red: next()?,
                bright_green: next()?,
                bright_yellow: next()?,
                bright_blue: next()?,
                bright_magenta: next()?,
                bright_cyan: next()?,
                bright_white: next()?,
            },
            wallpaper: self.wallpaper.as_deref().map(expand_home),
        })
    }
}

impl Theme {
    /// A space-free, lowercase identifier derived from the name, e.g. `"Tokyo
    /// Night"` -> `"tokyo-night"`. Used wherever the pretty display name
    /// cannot survive the trip, such as the IPC line protocol (which splits
    /// commands on whitespace) or the neovim state file.
    pub fn slug(&self) -> String {
        self.name.to_lowercase().replace(' ', "-")
    }
}

fn parse_hex(value: &str) -> Result<Hsla, String> {
    Rgba::try_from(value).map(Hsla::from).map_err(|err| err.to_string())
}

/// Expands a leading `~` the way a shell would; Nix-supplied paths and
/// hand-edited settings both commonly use it.
fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|home| Path::new(&home).join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

/// Renders a color back to `#rrggbb` for a target that needs hex (alacritty,
/// niri, neovim).
pub fn to_hex(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgba.r * 255.0).round() as u8,
        (rgba.g * 255.0).round() as u8,
        (rgba.b * 255.0).round() as u8,
    )
}

/// Themes shipped with the shell, used whenever the user hasn't defined their
/// own. Each pairs a well-known palette with one of the wallpapers the flake's
/// `awww` module already ships, so the picker always has a real background to
/// preview and set, not a placeholder.
pub fn builtin_theme_defs() -> Vec<ThemeDef> {
    vec![
        ThemeDef {
            name: "Gruvbox Dark".to_string(),
            background: "#282828".to_string(),
            foreground: "#ebdbb2".to_string(),
            accent: "#fe8019".to_string(),
            colors: [
                "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a",
                "#a89984", "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b",
                "#8ec07c", "#ebdbb2",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/fixedimmortaltravel.webp".to_string()),
        },
        ThemeDef {
            name: "Tokyo Night".to_string(),
            background: "#1a1b26".to_string(),
            foreground: "#c0caf5".to_string(),
            accent: "#7aa2f7".to_string(),
            colors: [
                "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff",
                "#a9b1d6", "#414868", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7",
                "#7dcfff", "#c0caf5",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/derrickdoors.webp".to_string()),
        },
        ThemeDef {
            name: "Rose Pine".to_string(),
            background: "#191724".to_string(),
            foreground: "#e0def4".to_string(),
            accent: "#ebbcba".to_string(),
            colors: [
                "#26233a", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba",
                "#e0def4", "#6e6a86", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7",
                "#ebbcba", "#e0def4",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/fy_bnb.webp".to_string()),
        },
        ThemeDef {
            name: "Catppuccin Latte".to_string(),
            background: "#eff1f5".to_string(),
            foreground: "#4c4f69".to_string(),
            accent: "#04a5e5".to_string(),
            colors: [
                "#5c5f77", "#d20f39", "#40a02b", "#df8e1d", "#1e66f5", "#ea76cb", "#179299",
                "#acb0be", "#6c6f85", "#d20f39", "#40a02b", "#df8e1d", "#1e66f5", "#ea76cb",
                "#179299", "#bcc0cc",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/kleinsmile.webp".to_string()),
        },
        ThemeDef {
            name: "Nord".to_string(),
            background: "#2e3440".to_string(),
            foreground: "#d8dee9".to_string(),
            accent: "#88c0d0".to_string(),
            colors: [
                "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0",
                "#e5e9f0", "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead",
                "#8fbcbb", "#eceff4",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/fydragons.webp".to_string()),
        },
        ThemeDef {
            name: "Ayu Dark".to_string(),
            background: "#0f1419".to_string(),
            foreground: "#e6e1cf".to_string(),
            accent: "#e6b450".to_string(),
            colors: [
                "#01060e", "#ea6c73", "#91b362", "#f9af4f", "#53bdfa", "#fae994", "#90e1c6",
                "#c7c7c7", "#686868", "#f07178", "#c2d94c", "#ffb454", "#59c2ff", "#ffee99",
                "#95e6cb", "#ffffff",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/fymyriadself.webp".to_string()),
        },
        ThemeDef {
            name: "Everforest Dark".to_string(),
            background: "#2d353b".to_string(),
            foreground: "#d3c6aa".to_string(),
            accent: "#e69875".to_string(),
            colors: [
                "#343f44", "#e67e80", "#a7c080", "#dbbc7f", "#7fbbb3", "#d699b6", "#83c092",
                "#d3c6aa", "#475258", "#e67e80", "#a7c080", "#dbbc7f", "#7fbbb3", "#d699b6",
                "#83c092", "#d3c6aa",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/reverseflowrivervsdog.webp".to_string()),
        },
        ThemeDef {
            name: "Solarized Dark".to_string(),
            background: "#002b36".to_string(),
            foreground: "#839496".to_string(),
            accent: "#b58900".to_string(),
            colors: [
                "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198",
                "#eee8d5", "#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4",
                "#93a1a1", "#fdf6e3",
            ]
            .map(str::to_string)
            .to_vec(),
            wallpaper: Some("~/Pictures/Wallpapers/taibaiyunshen.webp".to_string()),
        },
    ]
}

/// Every theme the picker can show: the built-ins, overridden or extended by
/// whatever the settings file declares.
pub struct ThemeCatalog {
    themes: Vec<Theme>,
}

impl Global for ThemeCatalog {}

impl ThemeCatalog {
    /// Resolves the built-ins plus `custom`, in that order; a custom theme
    /// reusing a built-in's name replaces it in place so a Nix module can
    /// retint a shipped theme without losing its position in the picker.
    pub fn build(custom: &[ThemeDef]) -> Self {
        let mut defs = builtin_theme_defs();
        for def in custom {
            if let Some(existing) = defs.iter_mut().find(|existing| existing.name == def.name) {
                *existing = def.clone();
            } else {
                defs.push(def.clone());
            }
        }

        let themes = defs
            .iter()
            .filter_map(|def| match def.resolve() {
                Ok(theme) => Some(theme),
                Err(err) => {
                    eprintln!("gpui-shell: ignoring theme {:?}: {err}", def.name);
                    None
                }
            })
            .collect();

        Self { themes }
    }

    pub fn themes(&self) -> &[Theme] {
        &self.themes
    }

    /// Finds a theme by its exact display name or by its [`Theme::slug`]
    /// (case-insensitively), so both the UI's name and a CLI-friendly slug
    /// work as a lookup key.
    pub fn by_name(&self, needle: &str) -> Option<&Theme> {
        self.themes
            .iter()
            .find(|theme| theme.name == needle || theme.slug().eq_ignore_ascii_case(needle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_custom_theme_is_dropped_without_breaking_the_catalog() {
        let mut broken = builtin_theme_defs()[0].clone();
        broken.name = "Broken".to_string();
        broken.colors.pop();

        let catalog = ThemeCatalog::build(&[broken]);
        assert_eq!(catalog.themes().len(), builtin_theme_defs().len());
        assert!(catalog.by_name("Broken").is_none());
    }

    #[test]
    fn every_builtin_resolves() {
        for def in builtin_theme_defs() {
            def.resolve().unwrap_or_else(|err| panic!("{}: {err}", def.name));
        }
    }

    #[test]
    fn a_theme_is_reachable_by_name_or_slug() {
        let catalog = ThemeCatalog::build(&[]);
        assert_eq!(catalog.by_name("Tokyo Night").unwrap().name, "Tokyo Night");
        assert_eq!(catalog.by_name("tokyo-night").unwrap().name, "Tokyo Night");
        assert_eq!(catalog.by_name("Tokyo-Night").unwrap().name, "Tokyo Night");
        assert!(catalog.by_name("tokyonight").is_none());
    }

    #[test]
    fn hex_round_trips_through_hsla() {
        let color = parse_hex("#7aa2f7").unwrap();
        assert_eq!(to_hex(color), "#7aa2f7");
    }

    #[test]
    fn a_custom_theme_reusing_a_builtin_name_replaces_it() {
        let mut retint = builtin_theme_defs()[0].clone();
        retint.accent = "#ffffff".to_string();
        let catalog = ThemeCatalog::build(&[retint]);

        assert_eq!(catalog.themes().len(), builtin_theme_defs().len());
        assert_eq!(to_hex(catalog.themes()[0].accent), "#ffffff");
    }

    #[test]
    fn a_new_custom_theme_is_appended() {
        let mut def = builtin_theme_defs()[0].clone();
        def.name = "My Theme".to_string();
        let catalog = ThemeCatalog::build(&[def]);

        assert_eq!(catalog.themes().len(), builtin_theme_defs().len() + 1);
        assert!(catalog.by_name("My Theme").is_some());
    }
}
