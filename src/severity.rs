//! The coarse health dot drawn to the right of the clock.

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

#[cfg(test)]
mod tests {
    use super::*;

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
