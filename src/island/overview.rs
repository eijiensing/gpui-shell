use chrono::{DateTime, Datelike, Local};
use gpui::{AnyElement, Context, FocusHandle, FontWeight, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::glyphs::{self, Glyph};

use super::Island;
use super::widgets::{Palette, panel_footer};

/// Family used only for the large weekday kanji centerpiece; distinct from
/// [`glyphs::FONT_FAMILY`] because it needs real CJK coverage and a genuine
/// black weight, which the Nerd Font mono's CJK fallback does not have.
const KANJI_FONT_FAMILY: &str = "Zen Kaku Gothic New";

/// A panel reachable from the overview hub.
///
/// The declaration order is also the left-to-right order of the command
/// buttons in the top-right corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverviewCommand {
    Launcher,
    Tray,
    Notifications,
    Wifi,
    Bluetooth,
    Mixer,
    Settings,
    Theme,
    Power,
}

impl OverviewCommand {
    const ALL: [OverviewCommand; 9] = [
        OverviewCommand::Launcher,
        OverviewCommand::Tray,
        OverviewCommand::Notifications,
        OverviewCommand::Wifi,
        OverviewCommand::Bluetooth,
        OverviewCommand::Mixer,
        OverviewCommand::Settings,
        OverviewCommand::Theme,
        OverviewCommand::Power,
    ];

    /// Nerd Font codepoint drawn inside the circular command button.
    fn icon(self) -> &'static str {
        match self {
            OverviewCommand::Launcher => "\u{f009}",
            OverviewCommand::Tray => "\u{f0ca}",
            OverviewCommand::Notifications => "\u{f0f3}",
            OverviewCommand::Wifi => "\u{f1eb}",
            OverviewCommand::Bluetooth => "\u{f294}",
            OverviewCommand::Mixer => "\u{f028}",
            OverviewCommand::Settings => "\u{f013}",
            OverviewCommand::Theme => "\u{f1fc}",
            OverviewCommand::Power => "\u{f011}",
        }
    }

    /// Shortcut letter shown on the square key below the circle and handled as
    /// the hotkey.
    fn initial(self) -> char {
        match self {
            OverviewCommand::Launcher => 'l',
            OverviewCommand::Tray => 't',
            OverviewCommand::Notifications => 'n',
            OverviewCommand::Wifi => 'w',
            OverviewCommand::Bluetooth => 'b',
            OverviewCommand::Mixer => 'v',
            OverviewCommand::Settings => 's',
            OverviewCommand::Theme => 'p',
            OverviewCommand::Power => 'x',
        }
    }

    /// Mode this command opens.
    fn mode(self) -> IslandMode {
        match self {
            OverviewCommand::Launcher => IslandMode::Launcher,
            OverviewCommand::Tray => IslandMode::Tray,
            OverviewCommand::Notifications => IslandMode::Notifications,
            OverviewCommand::Wifi => IslandMode::Wifi,
            OverviewCommand::Bluetooth => IslandMode::Bluetooth,
            OverviewCommand::Mixer => IslandMode::Mixer,
            OverviewCommand::Settings => IslandMode::Settings,
            OverviewCommand::Theme => IslandMode::ThemePicker,
            OverviewCommand::Power => IslandMode::Power,
        }
    }

    pub(super) fn from_initial(ch: char) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| command.initial().eq_ignore_ascii_case(&ch))
    }
}

/// Overview-hub interaction state, owned per overlay window.
pub(super) struct Overview {
    /// Focus target for key handling; the hub has no text field.
    pub(super) focus: FocusHandle,
}

impl Overview {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self { focus }
    }
}

/// Formats the overview date as e.g. `6 Nov 金`.
///
/// The day is not zero-padded and the month stays in its short English form;
/// only the weekday is localized to its single-character Japanese form.
pub(super) fn format_date(now: &DateTime<Local>) -> String {
    const WEEKDAYS: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];

    format!(
        "{} {} {}",
        now.day(),
        now.format("%b"),
        WEEKDAYS[now.weekday().num_days_from_monday() as usize]
    )
}

impl Island {
    /// Redraws the overview when the transient overlay surface is requested.
    pub fn prepare_overview(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub(super) fn on_overview_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            // Leave Tab to GPUI's focus navigation.
            "tab" => return,
            _ => {}
        }

        // Plain typing only; ignore shortcuts and control characters.
        if control {
            return;
        }
        if let Some(text) = keystroke.key_char.as_deref()
            && let Some(command) = text.chars().find_map(OverviewCommand::from_initial)
        {
            self.open_overview_command(command, cx);
        }
    }

    /// Opens a command from the hub, reusing the overlay surface for that panel.
    /// Deferred because switching modes re-prepares the overlay content and
    /// must not run while this window is borrowed.
    fn open_overview_command(&mut self, command: OverviewCommand, cx: &mut Context<Self>) {
        cx.defer(move |cx| crate::server::open_panel(cx, command.mode()));
    }

    /// The overview hub: a status block on the left and the command buttons on
    /// the right.
    pub(super) fn render_overview(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let active: Vec<Glyph> = cx.global::<Settings>().glyphs.active().collect();

        let hint = "Press L / T / N / W / B / V / S / P / X · esc close";
        let (date, weekday) = self.date.rsplit_once(' ').unwrap_or((&self.date, ""));

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(14.0))
            .track_focus(&self.overview.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap_4()
                    .w_full()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(weekday_centerpiece(weekday, colors))
                            .child(overview_status(&self.time, date, active, colors)),
                    )
                    .child(overview_commands(colors)),
            )
            .child(panel_footer(None, hint, colors))
            .into_any_element()
    }
}

/// The three circular command buttons with their square keycaps below.
///
/// Both rows use the same button size and gap, so each key sits directly
/// under its command. The keycaps show the shortcut that opens each panel.
fn overview_commands(colors: Palette) -> AnyElement {
    let circles = OverviewCommand::ALL.into_iter().map(|command| {
        div()
            .flex()
            .items_center()
            .justify_center()
            .w(px(40.0))
            .h(px(40.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(colors.text.opacity(0.2))
            .font_family(glyphs::FONT_FAMILY)
            .text_size(px(24.0))
            .line_height(px(16.0))
            .text_color(colors.text)
            .child(command.icon())
            .into_any_element()
    });

    let keys = OverviewCommand::ALL.into_iter().map(|command| {
        div()
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.0))
            .h(px(24.0))
            .mx(px(8.0))
            .my(px(6.0))
            .flex_shrink_0()
            .rounded_sm()
            .bg(colors.text.opacity(0.12))
            .text_size(px(12.0))
            .line_height(px(8.0))
            .text_color(colors.text)
            .child(command.initial().to_ascii_uppercase().to_string())
            .into_any_element()
    });

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .children(circles),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .children(keys),
        )
        .into_any_element()
}

/// Width shared by the clock and the date below it.
const STATUS_WIDTH: f32 = 100.0;

/// The large single-kanji weekday glyph that anchors the overview's left
/// side, drawn in a genuine CJK font so bold weight actually renders bold.
fn weekday_centerpiece(weekday: &str, colors: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(52.0))
        .h(px(84.0))
        .font_family(KANJI_FONT_FAMILY)
        .font_weight(FontWeight::BLACK)
        .text_size(px(52.0))
        .line_height(px(52.0))
        .text_color(colors.text)
        .child(weekday.to_string())
        .into_any_element()
}

/// The left side of the overview: the clock, the date below it, and the row of
/// active condition glyphs (or a calm note when none are active).
fn overview_status(time: &str, date: &str, active: Vec<Glyph>, colors: Palette) -> AnyElement {
    let glyphs: Vec<AnyElement> = if active.is_empty() {
        vec![
            div()
                .text_xs()
                .text_color(colors.muted)
                .child("All clear")
                .into_any_element(),
        ]
    } else {
        active
            .into_iter()
            .map(|glyph| {
                div()
                    .font_family(glyphs::FONT_FAMILY)
                    .text_size(px(16.0))
                    .line_height(px(16.0))
                    .text_color(colors.muted)
                    .child(glyph.icon())
                    .into_any_element()
            })
            .collect()
    };

    div()
        .flex()
        .flex_col()
        .items_start()
        .w(px(STATUS_WIDTH))
        .min_w_0()
        .flex_shrink_0()
        .child(
            div()
                .w_full()
                .text_center()
                .text_size(px(34.0))
                .line_height(px(36.0))
                .font_weight(FontWeight::BOLD)
                .text_color(colors.text)
                .whitespace_nowrap()
                .child(time.to_string()),
        )
        .child(
            // Spread the three date parts across the clock's width so the two
            // lines share the same left and right edges.
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(colors.muted)
                .whitespace_nowrap()
                .children(date.split(' ').map(|part| {
                    div()
                        .flex_shrink_0()
                        .child(part.to_string())
                        .into_any_element()
                })),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_x(px(8.0))
                .gap_y(px(2.0))
                .mt(px(8.0))
                .children(glyphs),
        )
        .into_any_element()
}
