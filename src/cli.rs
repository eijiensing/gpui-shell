use clap::{Parser, Subcommand};
use gpui::Hsla;

use crate::glyphs::{Glyph, Severity};

/// A layer-shell island whose appearance can be driven from the command line.
///
/// Running with no command starts the server; running with a command sends it
/// to the already-running server.
#[derive(Parser, Debug)]
#[command(name = "gpui-shell", about, version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Resize the island; it eases to the new size.
    Resize { width: f32, height: f32 },

    /// Set the background color, e.g. `#00ff88`.
    Color {
        #[arg(value_parser = parse_color)]
        color: Hsla,
    },

    /// Set the text color, e.g. `#ffffff`.
    TextColor {
        #[arg(value_parser = parse_color)]
        color: Hsla,
    },

    /// Expand the island into the overview hub.
    ///
    /// Shows the clock, date, active conditions, and command buttons for the
    /// other panels. Press `l`, `t`, or `n` to open the launcher, tray, or
    /// notifications directly. Escape closes the hub. Invoking this while the
    /// overview is already open does nothing.
    Overview,

    /// Expand the island into an application launcher.
    ///
    /// Invoking this while the launcher is already open does nothing.
    Launcher,

    /// Expand the island into a StatusNotifierItem system tray.
    ///
    /// Enter activates an item, Right opens its DBusMenu, and Delete quits the
    /// selected application (through its own Quit/Exit menu entry when it has
    /// one, otherwise with SIGTERM). Tab switches to a fallback process list
    /// for applications without a tray item. Invoking this while the tray is
    /// already open does nothing.
    Tray,

    /// Expand the island into the notification center.
    ///
    /// Lists stored desktop notifications. Enter dismisses the selected one,
    /// Ctrl+D dismisses all, and Escape closes the panel. Invoking this while
    /// the center is already open does nothing. The shell receives
    /// notifications only when it owns the
    /// `org.freedesktop.Notifications` session-bus name; if another daemon
    /// owns it, the panel reports that.
    Notifications,

    /// Expand the island into the Wi-Fi screen.
    ///
    /// Lists access points the Wi-Fi device currently sees, strongest first,
    /// with the active network (if any) pinned to the top. Enter joins the
    /// highlighted network, prompting for a password if it is secured and has
    /// no saved profile; Enter on the active network disconnects it instead.
    /// `f` forgets a saved network's profile, `r` asks NetworkManager to scan
    /// again, and `w` turns the radio on or off. Invoking this while the
    /// screen is already open does nothing. Machines with no Wi-Fi hardware
    /// get a screen that says so.
    Wifi,

    /// Expand the island into the Bluetooth screen.
    ///
    /// Lists devices BlueZ currently knows about (paired or freshly
    /// discovered), connected first. Enter joins a paired device, or
    /// disconnects it if already connected; a device that isn't paired yet
    /// needs pairing by some other means first (e.g. `bluetoothctl`) since
    /// this screen doesn't implement BlueZ's pairing agent. `f` forgets
    /// (unpairs) the highlighted device, `r` scans for nearby devices again,
    /// and `p` turns the radio on or off. Invoking this while the screen is
    /// already open does nothing. Machines with no Bluetooth adapter get a
    /// screen that says so.
    Bluetooth,

    /// Expand the island into the volume/output mixer.
    ///
    /// Lists output devices (press Tab for input devices instead), the
    /// default marked with a checkmark. Enter switches the default device;
    /// Left/Right steps the highlighted device's volume. Invoking this while
    /// the mixer is already open does nothing.
    Mixer,

    /// Set the compact status dot drawn to the right of the clock.
    ///
    /// The dot has four stages: `none`, `info`, `warn`, and `critical`. It is
    /// visible whenever the bar shows the clock or the volume indicator, and
    /// hidden while a notification summary or an overlay is on screen.
    ///
    /// Examples:
    ///   gpui-shell status info
    ///   gpui-shell status critical
    ///   gpui-shell status none
    Status {
        /// Stage to show; `none` removes the dot.
        severity: Severity,
    },

    /// Expand the island into the settings panel.
    ///
    /// Lists shell preferences, including the active theme. Enter opens the
    /// highlighted setting; the theme entry opens the theme picker. Escape
    /// closes the panel. Invoking this while the panel is already open does
    /// nothing.
    Settings,

    /// Expand the island into the theme picker.
    ///
    /// Shows every available theme as a card with its wallpaper and color
    /// palette. Arrow keys move the selection, Enter applies the highlighted
    /// theme (recoloring the shell, setting the desktop background, and
    /// updating alacritty/niri/neovim), and Escape closes the picker without
    /// changing anything. Invoking this while the picker is already open does
    /// nothing.
    Theme,

    /// Apply a theme by name without opening the picker, e.g. from a script.
    ///
    /// The shell's IPC transport splits each request on whitespace, so a
    /// display name with spaces (as shown in the picker) won't survive the
    /// trip; use the slug instead (lowercase, spaces replaced with `-`).
    ///
    /// Examples:
    ///   gpui-shell theme-set tokyo-night
    ThemeSet {
        /// Theme name or slug, e.g. `tokyo-night` for "Tokyo Night".
        name: String,
    },

    /// Expand the island into the power/session menu.
    ///
    /// Lists Lock, Suspend, Reboot, and Shut down. Enter runs Lock
    /// immediately; the other three arm on the first Enter and run on a
    /// second press on the same row (shown as "Confirm?"), so a stray Enter
    /// can't suspend/reboot/power off the machine. Escape cancels an armed
    /// action, or closes the panel if none is armed. Invoking this while the
    /// panel is already open does nothing.
    Power,

    /// Manage the detailed conditions listed on the overview screen.
    ///
    /// The compact bar only shows the severity dot. Open the overview to see
    /// every active condition as a small grey icon.
    ///
    /// Examples:
    ///   gpui-shell glyph set battery-low
    ///   gpui-shell glyph set unread
    ///   gpui-shell glyph clear battery-low
    ///   gpui-shell glyph clear
    Glyph {
        #[command(subcommand)]
        action: GlyphAction,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum GlyphAction {
    /// Activate a glyph.
    Set {
        /// Glyph to activate.
        glyph: Glyph,
    },

    /// Deactivate a glyph, or every glyph when omitted.
    Clear {
        /// Glyph to deactivate; omit to clear all glyphs.
        glyph: Option<Glyph>,
    },
}

impl Command {
    /// Rejects commands that cannot be applied.
    pub fn validate(&self) -> Result<(), String> {
        if let Command::Resize { width, height } = self
            && (!width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0)
        {
            return Err(format!(
                "invalid size {width}x{height}; width and height must be positive finite numbers"
            ));
        }

        Ok(())
    }
}

/// Parses `#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa` into a color.
fn parse_color(value: &str) -> Result<Hsla, String> {
    gpui::Rgba::try_from(value)
        .map(Hsla::from)
        .map_err(|err| err.to_string())
}
