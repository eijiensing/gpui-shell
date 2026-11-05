use gpui::{AnyElement, Context, FocusHandle, Hsla, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::glyphs::{self, Glyph};

use super::Island;
use super::widgets::{Palette, panel_footer};

/// A panel reachable from the overview hub.
///
/// The declaration order is the order the rows are shown in, so the hub reads
/// top to bottom like the launcher list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverviewCommand {
    Launcher,
    Tray,
    Notifications,
}

impl OverviewCommand {
    const ALL: [OverviewCommand; 3] = [
        OverviewCommand::Launcher,
        OverviewCommand::Tray,
        OverviewCommand::Notifications,
    ];

    /// Caption shown next to the icon.
    fn label(self) -> &'static str {
        match self {
            OverviewCommand::Launcher => "Launcher",
            OverviewCommand::Tray => "Tray",
            OverviewCommand::Notifications => "Notifications",
        }
    }

    /// Nerd Font codepoint drawn at the start of the row.
    fn icon(self) -> &'static str {
        match self {
            OverviewCommand::Launcher => "\u{f009}",
            OverviewCommand::Tray => "\u{f0ca}",
            OverviewCommand::Notifications => "\u{f0f3}",
        }
    }

    /// Shortcut letter shown on the right of the row and handled as the hotkey.
    fn initial(self) -> char {
        match self {
            OverviewCommand::Launcher => 'l',
            OverviewCommand::Tray => 't',
            OverviewCommand::Notifications => 'n',
        }
    }

    /// Mode this command opens.
    fn mode(self) -> IslandMode {
        match self {
            OverviewCommand::Launcher => IslandMode::Launcher,
            OverviewCommand::Tray => IslandMode::Tray,
            OverviewCommand::Notifications => IslandMode::Notifications,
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
    /// Index into [`OverviewCommand::ALL`] of the highlighted row.
    selected: usize,
}

impl Overview {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self { focus, selected: 0 }
    }

    fn selected_command(&self) -> OverviewCommand {
        OverviewCommand::ALL[self.selected.min(OverviewCommand::ALL.len() - 1)]
    }

    fn move_selection(&mut self, delta: isize) {
        let last = OverviewCommand::ALL.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }
}

impl Island {
    /// Resets the overview hub to its first row. Called on the transient
    /// overlay surface when the overview is requested.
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
            "enter" => {
                let command = self.overview.selected_command();
                return self.open_overview_command(command, cx);
            }
            "left" | "up" => {
                self.overview.move_selection(-1);
                cx.notify();
                return;
            }
            "right" | "down" => {
                self.overview.move_selection(1);
                cx.notify();
                return;
            }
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

    /// The overview hub: every panel as a row in a vertical list.
    pub(super) fn render_overview(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        let rows = OverviewCommand::ALL
            .into_iter()
            .enumerate()
            .map(|(index, command)| {
                let selected = index == self.overview.selected;
                let label_color = if selected { colors.text } else { colors.muted };

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .flex_shrink_0()
                    .rounded_md()
                    .when(selected, |row| row.bg(colors.selection))
                    .child(
                        // Icon and name form the left group; the hotkey badge is
                        // pushed to the far right by `justify_between`.
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(glyphs::FONT_FAMILY)
                                    .text_size(px(18.0))
                                    .line_height(px(20.0))
                                    .text_color(colors.text)
                                    .child(command.icon()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(label_color)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .min_w_0()
                                    .child(command.label()),
                            ),
                    )
                    .child(
                        // Hotkey hint doubles as the shortcut, so the row needs
                        // no search field to be discoverable.
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .rounded_xs()
                            .bg(colors.border)
                            .text_xs()
                            .text_color(label_color)
                            .child(command.initial().to_ascii_uppercase().to_string()),
                    )
                    .into_any_element()
            });

        let hint = "↑/↓ select · Enter open · or press L / T / N · esc close";

        let active: Vec<Glyph> = cx.global::<Settings>().glyphs.active().collect();

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.overview.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(div().text_xs().text_color(colors.muted).child("Overview"))
            .child(overview_status(active, colors))
            .child(
                div()
                    .id("overview-list")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .flex_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(panel_footer(None, hint, colors))
            .into_any_element()
    }
}

/// The detailed conditions shown on the overview, or a calm note when none
/// are active.
///
/// This is the place to see *what* is wrong, while the compact dot only says
/// how urgent it is.
fn overview_status(active: Vec<Glyph>, colors: Palette) -> AnyElement {
    if active.is_empty() {
        return div()
            .flex_shrink_0()
            .text_xs()
            .text_color(colors.muted)
            .child("All clear")
            .into_any_element();
    }

    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.0))
        .gap_y(px(4.0))
        .flex_shrink_0()
        .children(active.into_iter().map(|glyph| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .font_family(glyphs::FONT_FAMILY)
                        .text_size(px(14.0))
                        .line_height(px(14.0))
                        .text_color(glyph_tint(glyph, colors))
                        .child(glyph.icon()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted)
                        .whitespace_nowrap()
                        .child(glyph.label()),
                )
                .into_any_element()
        }))
        .into_any_element()
}

/// Colours the detailed glyphs so urgent conditions stand out from informative
/// ones at a glance.
fn glyph_tint(glyph: Glyph, colors: Palette) -> Hsla {
    match glyph {
        Glyph::BatteryLow => colors.danger,
        Glyph::WifiDown => colors.warning,
        Glyph::BluetoothOff | Glyph::Unread | Glyph::Dnd => colors.text,
    }
}
