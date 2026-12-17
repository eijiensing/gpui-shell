//! Status indicators for the compact dot and the overview screen.
//!
//! The compact island shows a single [`Severity`] dot to the right of the
//! clock. Detailed conditions ([`Glyph`]) are listed as small icons on the
//! overview screen, where there is enough room to render them legibly.
//!
//! Several detailed conditions can be active at once; [`GlyphSet::active`]
//! exposes all of them for the overview.

use clap::ValueEnum;

/// Font carrying the island's text and the Nerd Font private-use glyphs.
///
/// Only the Nerd Font patched build of Caskaydia Mono is installed; asking for
/// the plain `CaskaydiaMono` family silently falls back to a proportional face
/// (DejaVu Sans), which breaks the bar's even character spacing. The "Mono"
/// variant keeps text and icons on a single advance width, so it is also the
/// right choice for the clock, notification summaries, and icons.
pub const FONT_FAMILY: &str = "CaskaydiaMono Nerd Font Mono";

/// Coarse machine health, drawn as one dot to the right of the clock.
///
/// The stages are ordered from calm to urgent so the highest one can be picked
/// with a simple maximum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Severity {
    /// No dot is drawn.
    #[default]
    None,
    /// Something worth knowing, but not a problem yet.
    Info,
    /// Something needs attention.
    Warn,
    /// Something is broken or dangerous.
    Critical,
}

impl Severity {
    /// Horizontal room the dot claims on the right of the clock, including its
    /// gap. The clock is centered in the remaining width, so the island only
    /// grows when this is non-zero.
    pub const SLOT_WIDTH: f32 = 12.0;

    /// Nerd Font private-use codepoint for the dot, or `None` when hidden.
    pub fn icon(self) -> Option<&'static str> {
        match self {
            Severity::None => None,
            Severity::Info => Some("\u{eb8a}"), // nf-cod-circle_small_filled
            Severity::Warn => Some("\u{eabc}"), // nf-cod-circle
            Severity::Critical => Some("\u{ea71}"), // nf-cod-circle_filled
        }
    }

    /// Width this stage adds to the compact island.
    pub fn slot_width(self) -> f32 {
        if self.icon().is_some() {
            Self::SLOT_WIDTH
        } else {
            0.0
        }
    }
}

/// A detailed condition listed on the overview screen.
///
/// The declaration names are also the CLI values (`battery-low`, `wifi-down`,
/// ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Glyph {
    /// Battery is low.
    #[value(name = "battery-low")]
    BatteryLow,
    /// Wifi is unavailable.
    #[value(name = "wifi-down")]
    WifiDown,
    /// Bluetooth is off or unavailable.
    #[value(name = "bluetooth-off")]
    BluetoothOff,
    /// There are unread notifications.
    #[value(name = "unread")]
    Unread,
    /// Do not disturb is enabled.
    #[value(name = "dnd")]
    Dnd,
    /// The wireless mouse's battery is low.
    #[value(name = "mouse-battery-low")]
    MouseBatteryLow,
    /// The wireless keyboard's battery is low.
    #[value(name = "keyboard-battery-low")]
    KeyboardBatteryLow,
}

impl Glyph {
    /// Every glyph, in declaration order.
    pub const ALL: [Glyph; 7] = [
        Glyph::BatteryLow,
        Glyph::WifiDown,
        Glyph::BluetoothOff,
        Glyph::Unread,
        Glyph::Dnd,
        Glyph::MouseBatteryLow,
        Glyph::KeyboardBatteryLow,
    ];

    /// Nerd Font private-use codepoint for the glyph. The two peripheral
    /// glyphs use the device's own shape rather than a generic battery icon,
    /// so which device is low is legible directly from the overview instead
    /// of needing a trip to Settings.
    pub fn icon(self) -> &'static str {
        match self {
            Glyph::BatteryLow => "\u{f242}",
            Glyph::WifiDown => "\u{f05aa}",
            Glyph::BluetoothOff => "\u{f294}",
            Glyph::Unread => "\u{f111}",
            Glyph::Dnd => "\u{f1f7}",
            Glyph::MouseBatteryLow => "\u{f8cc}",
            Glyph::KeyboardBatteryLow => "\u{f11c}",
        }
    }

    fn index(self) -> u16 {
        match self {
            Glyph::BatteryLow => 0,
            Glyph::WifiDown => 1,
            Glyph::BluetoothOff => 2,
            Glyph::Unread => 3,
            Glyph::Dnd => 4,
            Glyph::MouseBatteryLow => 5,
            Glyph::KeyboardBatteryLow => 6,
        }
    }

    fn bit(self) -> u16 {
        1 << self.index()
    }
}

/// The set of active detailed glyphs, stored as a bitmask so `Settings` stays
/// cheap to copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphSet {
    active: u16,
}

impl GlyphSet {
    /// Activates `glyph` without touching the other glyphs.
    pub fn set(&mut self, glyph: Glyph) {
        self.active |= glyph.bit();
    }

    /// Deactivates `glyph`.
    pub fn clear(&mut self, glyph: Glyph) {
        self.active &= !glyph.bit();
    }

    /// Deactivates every glyph.
    pub fn clear_all(&mut self) {
        self.active = 0;
    }

    pub fn is_active(self, glyph: Glyph) -> bool {
        self.active & glyph.bit() != 0
    }

    /// Every active glyph, in overview order.
    pub fn active(self) -> impl Iterator<Item = Glyph> {
        Glyph::ALL
            .into_iter()
            .filter(move |glyph| self.is_active(*glyph))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_lists_every_set_glyph() {
        let mut set = GlyphSet::default();
        assert_eq!(set.active().count(), 0);

        set.set(Glyph::BluetoothOff);
        set.set(Glyph::Unread);
        assert_eq!(
            set.active().collect::<Vec<_>>(),
            vec![Glyph::BluetoothOff, Glyph::Unread]
        );

        set.clear(Glyph::BluetoothOff);
        assert_eq!(set.active().collect::<Vec<_>>(), vec![Glyph::Unread]);
    }

    #[test]
    fn clear_all_removes_every_glyph() {
        let mut set = GlyphSet::default();
        set.set(Glyph::BatteryLow);
        set.set(Glyph::Dnd);

        set.clear_all();
        assert_eq!(set.active().count(), 0);
    }

    #[test]
    fn clearing_an_inactive_glyph_changes_nothing() {
        let mut set = GlyphSet::default();
        set.set(Glyph::Unread);
        set.clear(Glyph::Dnd);
        assert_eq!(set.active().collect::<Vec<_>>(), vec![Glyph::Unread]);
    }

    #[test]
    fn severity_runs_from_none_to_critical() {
        assert!(Severity::None < Severity::Info);
        assert!(Severity::Info < Severity::Warn);
        assert!(Severity::Warn < Severity::Critical);
    }

    #[test]
    fn only_a_visible_severity_claims_width() {
        assert_eq!(Severity::None.slot_width(), 0.0);
        assert_eq!(Severity::Info.slot_width(), Severity::SLOT_WIDTH);
        assert_eq!(Severity::Warn.slot_width(), Severity::SLOT_WIDTH);
        assert_eq!(Severity::Critical.slot_width(), Severity::SLOT_WIDTH);

        assert!(Severity::None.icon().is_none());
        assert!(Severity::Info.icon().is_some());
        assert!(Severity::Warn.icon().is_some());
        assert!(Severity::Critical.icon().is_some());
    }
}
