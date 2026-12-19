use chrono::{DateTime, Datelike, Local};
use gpui::{AnyElement, Context, FocusHandle, FontWeight, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode};
use crate::config::ShellConfig;
use crate::severity;

use super::Island;
use super::widgets::Palette;

/// Family used only for the large weekday kanji centerpiece; distinct from
/// [`severity::FONT_FAMILY`] because it needs real CJK coverage and a genuine
/// black weight, which the Nerd Font mono's CJK fallback does not have.
const KANJI_FONT_FAMILY: &str = "Zen Kaku Gothic New";

/// Columns in the command grid; also the stride `up`/`down` move the grid
/// selection by.
const GRID_COLUMNS: usize = 3;

/// A panel reachable from the overview hub.
///
/// The declaration order is also the row-major order of the cards in the
/// command grid.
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

    /// Title shown in bold on the command's card.
    fn title(self) -> &'static str {
        match self {
            OverviewCommand::Launcher => "Launcher",
            OverviewCommand::Tray => "Tray",
            OverviewCommand::Notifications => "Notifications",
            OverviewCommand::Wifi => "Wi-Fi",
            OverviewCommand::Bluetooth => "Bluetooth",
            OverviewCommand::Mixer => "Volume",
            OverviewCommand::Settings => "Settings",
            OverviewCommand::Theme => "Theme",
            OverviewCommand::Power => "Power",
        }
    }

    /// Nerd Font codepoint drawn beside the card's title.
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

    /// Shortcut letter shown on the card's keycap and handled as the hotkey.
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
    /// Highlighted card in the command grid, moved with the arrow keys and
    /// opened with Enter.
    selected: usize,
}

impl Overview {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self { focus, selected: 0 }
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

/// Formats the weekday/day/month row shown under the overview clock, e.g.
/// `Fri 6 Nov`.
pub(super) fn format_date_row(now: &DateTime<Local>) -> String {
    format!("{} {} {}", now.format("%a"), now.day(), now.format("%b"))
}

/// Formats the ISO week badge shown under the overview clock, e.g. `wk 45`.
pub(super) fn format_week(now: &DateTime<Local>) -> String {
    format!("wk {}", now.iso_week().week())
}

impl Island {
    /// Redraws the overview when the transient overlay surface is requested.
    pub fn prepare_overview(&mut self, cx: &mut Context<Self>) {
        self.overview.selected = 0;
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
            "left" => return self.move_overview_selection(-1, cx),
            "right" => return self.move_overview_selection(1, cx),
            "up" => return self.move_overview_selection(-(GRID_COLUMNS as isize), cx),
            "down" => return self.move_overview_selection(GRID_COLUMNS as isize, cx),
            "enter" => return self.activate_overview_selection(cx),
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

    /// Moves the highlighted card by `delta`, clamped to the grid.
    fn move_overview_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = OverviewCommand::ALL.len() as isize;
        let next = (self.overview.selected as isize + delta).clamp(0, len - 1);
        self.overview.selected = next as usize;
        cx.notify();
    }

    /// Opens the highlighted card, the Enter counterpart to a letter
    /// shortcut.
    fn activate_overview_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = OverviewCommand::ALL.get(self.overview.selected).copied() {
            self.open_overview_command(command, cx);
        }
    }

    /// Opens a command from the hub, reusing the overlay surface for that panel.
    /// Deferred because switching modes re-prepares the overlay content and
    /// must not run while this window is borrowed.
    fn open_overview_command(&mut self, command: OverviewCommand, cx: &mut Context<Self>) {
        cx.defer(move |cx| crate::server::open_panel(cx, command.mode()));
    }

    /// One line of live status shown under a card's title.
    fn overview_subtitle(&self, command: OverviewCommand, cx: &Context<Self>) -> String {
        match command {
            OverviewCommand::Launcher => "Search apps".to_string(),
            OverviewCommand::Tray => match self.tray.item_count() {
                0 => "No items".to_string(),
                1 => "1 item".to_string(),
                n => format!("{n} items"),
            },
            OverviewCommand::Notifications => match self.notifications.count() {
                0 => "No notifications".to_string(),
                1 => "1 unread".to_string(),
                n => format!("{n} unread"),
            },
            OverviewCommand::Wifi => self.wifi.overview_subtitle(),
            OverviewCommand::Bluetooth => self.bluetooth.overview_subtitle(),
            OverviewCommand::Mixer => self.mixer.overview_subtitle(),
            OverviewCommand::Settings => "Theme, clock, peripherals".to_string(),
            OverviewCommand::Theme => cx.global::<ShellConfig>().theme.clone(),
            OverviewCommand::Power => "Lock, suspend, shut down".to_string(),
        }
    }

    /// The overview hub: a status column on the left, a 3x3 command grid on
    /// the right, and a key-hint footer spanning both.
    pub(super) fn render_overview(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let (_, weekday) = self.date.rsplit_once(' ').unwrap_or((&self.date, ""));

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
                    .gap_4()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(self.overview_status_column(weekday, colors))
                    .child(self.overview_grid(colors, cx)),
            )
            .child(overview_footer(colors))
            .into_any_element()
    }

    /// The left side of the overview: the weekday/clock centerpiece, the
    /// date/week row, and a notification-count summary.
    fn overview_status_column(&self, weekday: &str, colors: Palette) -> AnyElement {
        let count = self.notifications.count();
        let dot_color = if count > 0 { colors.text } else { colors.muted };
        let summary = match count {
            0 => "No notifications".to_string(),
            1 => "1 notification".to_string(),
            n => format!("{n} notifications"),
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(STATUS_COLUMN_WIDTH))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(weekday_centerpiece(weekday, colors))
                    .child(clock_text(&self.time, colors)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .text_xs()
                    .text_color(colors.muted)
                    .whitespace_nowrap()
                    .child(self.date_row.clone())
                    .child(self.week.clone()),
            )
            .child(div().w_full().h(px(1.0)).bg(colors.border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_shrink_0().w(px(6.0)).h(px(6.0)).rounded_full().bg(dot_color))
                    .child(div().text_xs().text_color(colors.muted).child(summary)),
            )
            .into_any_element()
    }

    /// The 3x3 grid of command cards.
    fn overview_grid(&self, colors: Palette, cx: &Context<Self>) -> AnyElement {
        let selected = self.overview.selected;

        let rows = (0..GRID_COLUMNS).map(|row| {
            let cards = (0..GRID_COLUMNS).map(|col| {
                let index = row * GRID_COLUMNS + col;
                let command = OverviewCommand::ALL[index];
                let subtitle = self.overview_subtitle(command, cx);
                overview_card(command, &subtitle, index == selected, colors)
            });

            div()
                .flex()
                .flex_row()
                .gap_2()
                .w_full()
                .flex_1()
                .min_w_0()
                .children(cards)
                .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(rows)
            .into_any_element()
    }
}

/// Width shared by the weekday/clock row and the date/week row below it.
const STATUS_COLUMN_WIDTH: f32 = 170.0;

/// The large single-kanji weekday glyph that anchors the overview's left
/// side, drawn in a genuine CJK font so bold weight actually renders bold.
fn weekday_centerpiece(weekday: &str, colors: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(44.0))
        .h(px(72.0))
        .font_family(KANJI_FONT_FAMILY)
        .font_weight(FontWeight::BLACK)
        .text_size(px(42.0))
        .line_height(px(42.0))
        .text_color(colors.text)
        .child(weekday.to_string())
        .into_any_element()
}

/// The large clock readout beside the weekday centerpiece.
fn clock_text(time: &str, colors: Palette) -> AnyElement {
    div()
        .text_size(px(38.0))
        .line_height(px(40.0))
        .font_weight(FontWeight::BOLD)
        .text_color(colors.text)
        .whitespace_nowrap()
        .child(time.to_string())
        .into_any_element()
}

/// One card in the command grid: an icon, a bold title with a live-status
/// subtitle, and a keycap showing the shortcut that opens it.
fn overview_card(command: OverviewCommand, subtitle: &str, selected: bool, colors: Palette) -> AnyElement {
    let icon = div()
        .flex_shrink_0()
        .w(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .font_family(severity::FONT_FAMILY)
        .text_size(px(18.0))
        .text_color(colors.text)
        .child(command.icon());

    let text = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(colors.text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(command.title()),
        )
        .child(
            div()
                .text_xs()
                .text_color(colors.muted)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(subtitle.to_string()),
        );

    let key = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.0))
        .h(px(22.0))
        .rounded_sm()
        .bg(colors.text.opacity(0.12))
        .text_xs()
        .text_color(colors.text)
        .child(command.initial().to_ascii_uppercase().to_string());

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_1()
        .min_w_0()
        .px(px(10.0))
        .rounded_md()
        .border_1()
        .bg(if selected { colors.selection } else { colors.text.opacity(0.06) })
        .border_color(if selected { colors.text } else { colors.text.opacity(0.0) })
        .child(icon)
        .child(text)
        .child(key)
        .into_any_element()
}

/// Footer spanning the overview: the letter-shortcut hint on the left, the
/// grid-navigation hint on the right.
fn overview_footer(colors: Palette) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .flex_shrink_0()
        .text_xs()
        .text_color(colors.muted)
        .child(div().whitespace_nowrap().child("Press a key to open · esc close"))
        .child(div().whitespace_nowrap().child(
            "\u{2190} \u{2192} \u{2191} \u{2193} move · enter open",
        ))
        .into_any_element()
}
