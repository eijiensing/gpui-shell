use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode};
use crate::config::{self, ShellConfig};

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, panel_footer};

/// One row in the settings list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsItem {
    Theme,
    ClockSeconds,
    /// Wireless keyboard/mouse battery levels. A pure readout — unlike the
    /// other rows, its value comes from `peripheral_battery::snapshot()`
    /// rather than `ShellConfig`, so it's special-cased in `render_settings`
    /// instead of going through `value`.
    Peripherals,
}

impl SettingsItem {
    const ALL: [SettingsItem; 3] = [
        SettingsItem::Theme,
        SettingsItem::ClockSeconds,
        SettingsItem::Peripherals,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsItem::Theme => "Theme",
            SettingsItem::ClockSeconds => "Clock seconds",
            SettingsItem::Peripherals => "Peripherals",
        }
    }

    fn value(self, config: &ShellConfig) -> String {
        match self {
            SettingsItem::Theme => config.theme.clone(),
            SettingsItem::ClockSeconds => {
                if config.clock_seconds { "On".to_string() } else { "Off".to_string() }
            }
            SettingsItem::Peripherals => peripherals_value(),
        }
    }
}

/// Current peripheral battery readings, formatted for the settings row.
fn peripherals_value() -> String {
    let peripherals = crate::peripheral_battery::snapshot();
    if peripherals.is_empty() {
        return "—".to_string();
    }

    peripherals
        .iter()
        .map(|peripheral| match peripheral.percent {
            Some(percent) => format!("{} {percent}%", peripheral.label),
            None => format!("{} —", peripheral.label),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Settings-panel interaction state, owned per overlay window.
pub(super) struct SettingsPanel {
    pub(super) focus: FocusHandle,
    list: SearchState,
}

impl SettingsPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        let mut list = SearchState::new();
        list.refilter((0..SettingsItem::ALL.len()).collect());
        Self { focus, list }
    }

    pub(super) fn reset_transient(&mut self) {
        self.list.selected = 0;
    }
}

impl Island {
    pub fn prepare_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.list.refilter((0..SettingsItem::ALL.len()).collect());
        cx.notify();
    }

    pub(super) fn on_settings_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => return,
            "up" => {
                self.settings.list.move_selection(-1);
                cx.notify();
                return;
            }
            "down" => {
                self.settings.list.move_selection(1);
                cx.notify();
                return;
            }
            "enter" | "space" => return self.activate_selected_setting(cx),
            _ => {}
        }
    }

    fn activate_selected_setting(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.settings.list.selected_index() else {
            return;
        };

        match SettingsItem::ALL[index] {
            SettingsItem::Theme => {
                cx.defer(move |cx| crate::server::open_panel(cx, IslandMode::ThemePicker));
            }
            SettingsItem::ClockSeconds => {
                let mut config = cx.global::<ShellConfig>().clone();
                config.clock_seconds = !config.clock_seconds;
                if let Err(err) = config::save(&config) {
                    eprintln!("gpui-shell: couldn't save settings: {err}");
                }
                cx.set_global(config);
                cx.notify();
            }
            // A pure readout; nothing to open or toggle.
            SettingsItem::Peripherals => {}
        }
    }

    pub(super) fn render_settings(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let config = cx.global::<ShellConfig>();

        let rows = SettingsItem::ALL.iter().enumerate().map(|(row, item)| {
            settings_row(item.label(), &item.value(config), row == self.settings.list.selected, colors)
        });

        let hint = "Enter open/toggle · esc close";

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.settings.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(div().text_sm().text_color(colors.text).child("Settings"))
            .child(
                div()
                    .id("settings-list")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings.list.scroll)
                    .children(rows),
            )
            .child(panel_footer(None, hint, colors))
            .into_any_element()
    }
}

fn settings_row(label: &str, value: &str, selected: bool, colors: Palette) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .flex_shrink_0()
        .rounded_md()
        .when(selected, |row| row.bg(colors.selection))
        .child(div().text_sm().text_color(colors.text).child(label.to_string()))
        .child(div().text_xs().text_color(colors.muted).child(value.to_string()))
        .into_any_element()
}
