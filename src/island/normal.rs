use gpui::{AnyElement, Context, Hsla, div, prelude::*, px};

use crate::appearance::Settings;
use crate::audio::Volume;
use crate::brightness::Brightness;
use crate::severity::{self, Severity};

use super::Island;

/// Normal-mode content: the clock, or a transient volume/brightness
/// indicator.
pub(super) enum NormalIndicator {
    Clock,
    Volume(Volume),
    Brightness(Brightness),
}

impl Island {
    /// The compact clock/volume view, with the status dot to its right.
    ///
    /// The clock is centered in whatever room the dot leaves, so the island
    /// grows to the right when a severity is active. The dot is only part of
    /// the clock/volume state; a notification summary replaces both, so it is
    /// hidden while a toast is on screen.
    pub(super) fn render_normal(&self, cx: &Context<Self>) -> AnyElement {
        let (severity, text_color, toast) = {
            let settings = cx.global::<Settings>();
            (
                settings.severity,
                settings.current.text_color,
                settings.toast.as_ref().map(|toast| toast.summary.clone()),
            )
        };
        // Audio is transient feedback the user is actively producing, so it
        // wins over a toast just like it wins over the clock.
        let showing_toast = toast.is_some();
        let text = match &self.indicator {
            NormalIndicator::Clock => toast.unwrap_or_else(|| self.time.clone()),
            NormalIndicator::Volume(Volume::Muted) => "muted".to_string(),
            NormalIndicator::Volume(Volume::Percent(percent)) => format!("{percent}%"),
            // `Brightness::Absent` never reaches here: `watch_brightness` only
            // sets this variant from a `Present` reading.
            NormalIndicator::Brightness(Brightness::Present { percent }) => {
                format!("{percent}%")
            }
            NormalIndicator::Brightness(Brightness::Absent) => String::new(),
        };

        let center = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(text),
            );

        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h_full()
            .child(center);

        if !showing_toast && let Some(icon) = severity.icon() {
            row = row.child(status_dot(icon, text_color));
        }

        row.into_any_element()
    }
}

/// The single severity dot drawn to the right of the clock.
///
/// The slot is narrow and fully occupied by the icon so the clock keeps its
/// visual weight; `severity.slot_width()` reserves exactly this much room. The
/// dot uses the Nerd Font family so the private-use codepoint resolves even
/// when the body face is a plain monospace build.
fn status_dot(icon: &'static str, color: Hsla) -> AnyElement {
    div()
        .w(px(Severity::SLOT_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .font_family(severity::FONT_FAMILY)
        .text_size(px(10.0))
        .line_height(px(10.0))
        .text_color(color)
        .child(icon)
        .into_any_element()
}
