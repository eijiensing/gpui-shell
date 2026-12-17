//! Power/session menu: lock, suspend, reboot, shut down.

use std::io;
use std::process::{Command, Stdio};

use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, div, prelude::*, px};

use crate::appearance::Appearance;

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, PanelMessage, panel_footer};

/// An action offered by the power panel.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PowerAction {
    Lock,
    Suspend,
    Reboot,
    Shutdown,
}

impl PowerAction {
    const ALL: [PowerAction; 4] = [
        PowerAction::Lock,
        PowerAction::Suspend,
        PowerAction::Reboot,
        PowerAction::Shutdown,
    ];

    fn label(self) -> &'static str {
        match self {
            PowerAction::Lock => "Lock",
            PowerAction::Suspend => "Suspend",
            PowerAction::Reboot => "Reboot",
            PowerAction::Shutdown => "Shut down",
        }
    }

    /// Whether this action needs a second Enter to confirm before it runs.
    /// Locking is always reversible (just typing the password), so it runs
    /// immediately.
    fn destructive(self) -> bool {
        !matches!(self, PowerAction::Lock)
    }

    /// Argv spawned for this action. `Lock` must stay in sync with the
    /// flake's lock keybind (`Super+Escape`) and swayidle's timeout/
    /// before-sleep commands — all three invoke plain `swaylock`.
    fn command(self) -> &'static [&'static str] {
        match self {
            PowerAction::Lock => &["swaylock"],
            PowerAction::Suspend => &["systemctl", "suspend"],
            PowerAction::Reboot => &["systemctl", "reboot"],
            PowerAction::Shutdown => &["systemctl", "poweroff"],
        }
    }
}

/// Power-panel interaction state, owned per overlay window.
pub(super) struct PowerPanel {
    pub(super) focus: FocusHandle,
    list: SearchState,
    /// The destructive action currently armed, waiting for a confirming
    /// second Enter.
    armed: Option<PowerAction>,
    message: Option<PanelMessage>,
}

impl PowerPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        let mut list = SearchState::new();
        list.refilter((0..PowerAction::ALL.len()).collect());
        Self {
            focus,
            list,
            armed: None,
            message: None,
        }
    }

    pub(super) fn reset_transient(&mut self) {
        self.list.selected = 0;
        self.armed = None;
        self.message = None;
    }
}

impl Island {
    pub fn prepare_power(&mut self, cx: &mut Context<Self>) {
        self.power.list.refilter((0..PowerAction::ALL.len()).collect());
        self.power.armed = None;
        self.power.message = None;
        cx.notify();
    }

    pub(super) fn on_power_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;

        match keystroke.key.as_str() {
            "escape" => {
                // Escape cancels an armed action before it closes the panel.
                if self.power.armed.take().is_some() {
                    self.power.message = None;
                    cx.notify();
                    return;
                }
                return self.request_close(cx);
            }
            "tab" => return,
            "up" => {
                self.power.list.move_selection(-1);
                self.power.armed = None;
                cx.notify();
                return;
            }
            "down" => {
                self.power.list.move_selection(1);
                self.power.armed = None;
                cx.notify();
                return;
            }
            "enter" | "space" => return self.activate_selected_power_action(cx),
            _ => {}
        }
    }

    fn activate_selected_power_action(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.power.list.selected_index() else {
            return;
        };
        let action = PowerAction::ALL[index];

        if action.destructive() && self.power.armed != Some(action) {
            self.power.armed = Some(action);
            self.power.message = None;
            cx.notify();
            return;
        }

        self.power.armed = None;
        match spawn_detached(action.command()) {
            Ok(()) => self.request_close(cx),
            Err(err) => {
                eprintln!("gpui-shell: failed to run {:?}: {err}", action.command());
                self.power.message = Some(PanelMessage {
                    text: format!("Couldn't {}: {err}", action.label().to_lowercase()),
                    error: true,
                });
                cx.notify();
            }
        }
    }

    pub(super) fn render_power(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        let rows = PowerAction::ALL.iter().enumerate().map(|(row, action)| {
            power_row(
                action.label(),
                row == self.power.list.selected,
                self.power.armed == Some(*action),
                colors,
            )
        });

        let hint = if self.power.armed.is_some() {
            "Press enter again to confirm · esc cancels"
        } else {
            "Enter select/confirm · esc close"
        };
        let footer = panel_footer(self.power.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.power.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(div().text_sm().text_color(colors.text).child("Power"))
            .child(
                div()
                    .id("power-list")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.power.list.scroll)
                    .children(rows),
            )
            .child(footer)
            .into_any_element()
    }
}

fn power_row(label: &str, selected: bool, armed: bool, colors: Palette) -> AnyElement {
    let label_color = if armed { colors.danger } else { colors.text };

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
        .when(armed, |row| row.border_1().border_color(colors.danger))
        .child(
            div()
                .text_sm()
                .text_color(label_color)
                .child(label.to_string()),
        )
        .when(armed, |row| {
            row.child(
                div()
                    .text_xs()
                    .text_color(colors.danger)
                    .child("Confirm?"),
            )
        })
        .into_any_element()
}

/// Spawns `argv` detached from the shell with no inherited stdio, reaping it
/// on a throwaway thread so it doesn't become a zombie. Mirrors
/// `launcher::AppEntry::launch`'s detach idiom; these are short-lived system
/// actions so no process-group/systemd-scope escaping is needed.
fn spawn_detached(argv: &[&str]) -> io::Result<()> {
    let Some((program, args)) = argv.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    };

    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    std::thread::spawn(move || {
        let _ = child.wait();
    });

    Ok(())
}
