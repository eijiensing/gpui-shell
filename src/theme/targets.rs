//! How a theme change reaches things outside the shell's own window.
//!
//! Each target is independent and best-effort: one failing (e.g. niri's
//! marker line missing because the flake hasn't been rebuilt with it yet)
//! must not stop the others from applying. Add a new service by implementing
//! [`ThemeTarget`] and listing it in [`ALL`].

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Theme, to_hex};

pub trait ThemeTarget: Sync {
    /// Shown in logs when this target fails to apply.
    fn name(&self) -> &'static str;
    fn apply(&self, theme: &Theme) -> io::Result<()>;
}

/// Every target the picker applies a theme to, in a fixed order. `niri` runs
/// last since it is the one most likely to be a no-op (see
/// [`NiriTarget`]).
pub const ALL: &[&dyn ThemeTarget] = &[
    &WallpaperTarget,
    &AlacrittyTarget,
    &NeovimTarget,
    &GtkTarget,
    &NiriTarget,
];

/// Applies `theme` to every target, logging (not failing) on individual
/// errors so one broken integration never blocks the others or the shell's
/// own appearance.
pub fn apply_all(theme: &Theme) {
    for target in ALL {
        if let Err(err) = target.apply(theme) {
            eprintln!("gpui-shell: theme target {:?} failed: {err}", target.name());
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Writes `contents` to `path` via a same-directory temp file and rename, so
/// a watcher (alacritty, niri) never observes a half-written file.
fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(tmp, path)
}

/// Sets the desktop background via `awww`, the Wayland wallpaper daemon the
/// flake's niri config already starts at login.
///
/// `--all` (every running awww-daemon instance, regardless of namespace) is
/// used rather than targeting the `overview` namespace the flake names its
/// daemon: `awww img --namespace overview` reliably no-ops against that
/// daemon in practice (its socket doesn't match the way the flag suggests),
/// while `--all` reaches it. Harmless with exactly one daemon running, which
/// is the only configuration the flake sets up today.
pub struct WallpaperTarget;

impl ThemeTarget for WallpaperTarget {
    fn name(&self) -> &'static str {
        "wallpaper"
    }

    fn apply(&self, theme: &Theme) -> io::Result<()> {
        let Some(path) = &theme.wallpaper else {
            return Ok(());
        };

        Command::new("awww")
            .args(["img", "--all"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

/// Writes alacritty's colors to the mutable trigger file the flake's
/// alacritty module imports last. Alacritty live-reloads its config, so this
/// applies to every open terminal immediately.
pub struct AlacrittyTarget;

impl ThemeTarget for AlacrittyTarget {
    fn name(&self) -> &'static str {
        "alacritty"
    }

    fn apply(&self, theme: &Theme) -> io::Result<()> {
        let path = home().join(".config/alacritty/theme-trigger.toml");
        write_atomic(&path, &alacritty_toml(theme))
    }
}

fn alacritty_toml(theme: &Theme) -> String {
    let a = theme.ansi.as_array();
    let hex = |color: gpui::Hsla| to_hex(color);

    format!(
        "# Written by gpui-shell's theme picker; do not hand-edit, it is overwritten\n\
         # on every theme change.\n\
         [colors.primary]\n\
         background = \"{bg}\"\n\
         foreground = \"{fg}\"\n\
         \n\
         [colors.normal]\n\
         black = \"{a0}\"\n\
         red = \"{a1}\"\n\
         green = \"{a2}\"\n\
         yellow = \"{a3}\"\n\
         blue = \"{a4}\"\n\
         magenta = \"{a5}\"\n\
         cyan = \"{a6}\"\n\
         white = \"{a7}\"\n\
         \n\
         [colors.bright]\n\
         black = \"{a8}\"\n\
         red = \"{a9}\"\n\
         green = \"{a10}\"\n\
         yellow = \"{a11}\"\n\
         blue = \"{a12}\"\n\
         magenta = \"{a13}\"\n\
         cyan = \"{a14}\"\n\
         white = \"{a15}\"\n",
        bg = hex(theme.background),
        fg = hex(theme.foreground),
        a0 = hex(a[0]),
        a1 = hex(a[1]),
        a2 = hex(a[2]),
        a3 = hex(a[3]),
        a4 = hex(a[4]),
        a5 = hex(a[5]),
        a6 = hex(a[6]),
        a7 = hex(a[7]),
        a8 = hex(a[8]),
        a9 = hex(a[9]),
        a10 = hex(a[10]),
        a11 = hex(a[11]),
        a12 = hex(a[12]),
        a13 = hex(a[13]),
        a14 = hex(a[14]),
        a15 = hex(a[15]),
    )
}

/// Writes the theme name to a one-line state file the flake's neovim config
/// reads at startup and maps to one of the colorscheme plugins it already
/// installs. Neovim has no live-reload story here (same as pywal/base16-vim
/// workflows): this takes effect for sessions started after the change.
pub struct NeovimTarget;

impl ThemeTarget for NeovimTarget {
    fn name(&self) -> &'static str {
        "neovim"
    }

    fn apply(&self, theme: &Theme) -> io::Result<()> {
        let path = home().join(".local/state/gpui-shell/neovim-theme");
        write_atomic(&path, &format!("{}\n", theme.slug()))
    }
}

/// Switches GTK3/GTK4 apps (and, through the portal, Firefox) between light
/// and dark by writing the two keys they actually read: `gtk-theme` (GTK3's
/// own gsettings integration) and `color-scheme` (read directly by GTK4/
/// libadwaita apps, and republished as `org.freedesktop.appearance` by
/// `xdg-desktop-portal-gtk` for portal-aware apps like Firefox). Both live
/// under `org/gnome/desktop/interface` in the user's dconf database, which is
/// exactly what the flake's `xdg-desktop-portal-gtk` backend reads from.
///
/// Uses `adw-gtk3`/`adw-gtk3-dark`, the flake's installed GTK3 theme with
/// matching light/dark variants, rather than stock Adwaita (whose GTK3 port
/// has no real dark variant).
///
/// Whether `theme` counts as dark is decided by its background's lightness
/// rather than its name, so a custom theme from settings.json without "dark"
/// or "light" in its name still gets this right.
pub struct GtkTarget;

impl ThemeTarget for GtkTarget {
    fn name(&self) -> &'static str {
        "gtk"
    }

    fn apply(&self, theme: &Theme) -> io::Result<()> {
        let dark = theme.background.l < 0.5;
        let gtk_theme = if dark { "adw-gtk3-dark" } else { "adw-gtk3" };
        let scheme = if dark { "prefer-dark" } else { "default" };

        gsettings_set("gtk-theme", gtk_theme)?;
        gsettings_set("color-scheme", scheme)
    }
}

fn gsettings_set(key: &str, value: &str) -> io::Result<()> {
    Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", key, value])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?
        .wait()?;
    Ok(())
}

/// Patches niri's focus-ring/border accent color in place.
///
/// niri's config.kdl has no include directive, so there is nothing to append
/// a theme file to; instead this rewrites the single line carrying the
/// `/*gpui-shell:accent*/` marker the flake's niri module emits next to its
/// `active-color`, leaving everything else in the file untouched. niri
/// watches its config file and reloads it live.
///
/// A silent no-op (not an error) when the marker isn't found, so this is safe
/// to call against a config.kdl from before the flake grew the marker, or
/// against any hand-written config that never opted in.
pub struct NiriTarget;

const NIRI_MARKER: &str = "/*gpui-shell:accent*/";

impl ThemeTarget for NiriTarget {
    fn name(&self) -> &'static str {
        "niri"
    }

    fn apply(&self, theme: &Theme) -> io::Result<()> {
        let path = home().join(".config/niri/config.kdl");
        let Ok(original) = fs::read_to_string(&path) else {
            return Ok(());
        };

        match patch_accent_line(&original, &to_hex(theme.accent)) {
            Some(patched) if patched != original => write_atomic(&path, &patched),
            _ => Ok(()),
        }
    }
}

/// Replaces the first quoted hex color on the marked line with `hex`.
/// Returns `None` when the marker isn't present anywhere in `contents`.
fn patch_accent_line(contents: &str, hex: &str) -> Option<String> {
    if !contents.contains(NIRI_MARKER) {
        return None;
    }

    let mut out = String::with_capacity(contents.len());
    for line in contents.split_inclusive('\n') {
        if line.contains(NIRI_MARKER) {
            out.push_str(&replace_quoted(line, hex));
        } else {
            out.push_str(line);
        }
    }
    Some(out)
}

/// Replaces the contents of the first `"..."` span in `line` with `value`.
fn replace_quoted(line: &str, value: &str) -> String {
    let Some(start) = line.find('"') else {
        return line.to_string();
    };
    let Some(end_offset) = line[start + 1..].find('"') else {
        return line.to_string();
    };
    let end = start + 1 + end_offset;

    format!("{}\"{}\"{}", &line[..start], value, &line[end + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_the_marked_line_only() {
        let kdl = "border {\n    width 4\n    active-color \"#81A8DE\" /*gpui-shell:accent*/\n    inactive-color \"#00000000\"\n}\n";
        let patched = patch_accent_line(kdl, "#ff0000").unwrap();

        assert!(patched.contains("active-color \"#ff0000\" /*gpui-shell:accent*/"));
        assert!(patched.contains("inactive-color \"#00000000\""));
        assert_eq!(patched.lines().count(), kdl.lines().count());
    }

    #[test]
    fn is_a_no_op_without_the_marker() {
        let kdl = "border {\n    active-color \"#81A8DE\"\n}\n";
        assert!(patch_accent_line(kdl, "#ff0000").is_none());
    }
}
