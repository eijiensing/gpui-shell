use std::time::Duration;

use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, ScrollHandle, div, prelude::*, px, relative};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::audio::{self, AudioNode, Volume};

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, PanelMessage, panel_footer, status_message};

/// How often the open screen re-polls PipeWire for a fresh device list.
const REFRESH_INTERVAL: Duration = Duration::from_secs(4);

/// How much Left/Right steps the highlighted device's volume.
const VOLUME_STEP: i32 = 5;

/// Which list the mixer is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MixerTab {
    Sinks,
    Sources,
}

/// Mixer-panel interaction state, owned per overlay window.
pub(super) struct MixerPanel {
    pub(super) focus: FocusHandle,
    tab: MixerTab,
    sinks: Vec<AudioNode>,
    sources: Vec<AudioNode>,
    /// Selection and scroll position into the current tab's list. Like the
    /// Wi-Fi/Bluetooth screens, there is nothing to filter, so `query` stays
    /// empty and `results` always spans the whole list.
    list: SearchState,
    message: Option<PanelMessage>,
    /// Bumped on every prepare or close, so replies from a superseded session
    /// cannot update the current one.
    generation: u64,
}

impl MixerPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            tab: MixerTab::Sinks,
            sinks: Vec::new(),
            sources: Vec::new(),
            list: SearchState::new(),
            message: None,
            generation: 0,
        }
    }

    pub(super) fn reset_transient(&mut self) {
        self.tab = MixerTab::Sinks;
        self.message = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// One-line status for the overview hub's Volume card: the default
    /// output's level and name.
    pub(super) fn overview_subtitle(&self) -> String {
        match self.sinks.iter().find(|node| node.is_default) {
            Some(node) => {
                let value = match node.volume {
                    Volume::Muted => "Muted".to_string(),
                    Volume::Percent(percent) => format!("{percent}%"),
                };
                format!("{value} · {}", node.description)
            }
            None => "No output".to_string(),
        }
    }

    fn current_list(&self) -> &[AudioNode] {
        match self.tab {
            MixerTab::Sinks => &self.sinks,
            MixerTab::Sources => &self.sources,
        }
    }

    fn selected_node(&self) -> Option<&AudioNode> {
        self.list
            .selected_index()
            .and_then(|index| self.current_list().get(index))
    }

    /// Replaces both lists while keeping the highlighted device stable.
    fn apply(&mut self, snapshot: audio::MixerSnapshot) {
        let selected_name = self.selected_node().map(|node| node.name.clone());
        let selected_row = self.list.selected;

        self.sinks = snapshot.sinks;
        self.sources = snapshot.sources;

        let len = self.current_list().len();
        self.list.results = (0..len).collect();
        self.list.selected = selected_name
            .and_then(|name| {
                self.current_list()
                    .iter()
                    .position(|node| node.name == name)
            })
            .unwrap_or(selected_row);
        if self.list.selected >= self.list.results.len() {
            self.list.selected = self.list.results.len().saturating_sub(1);
        }
    }
}

impl Island {
    /// Resets the mixer for a fresh look at PipeWire. Called on the transient
    /// overlay surface when the Mixer mode is requested.
    pub fn prepare_mixer(&mut self, cx: &mut Context<Self>) {
        self.mixer.message = None;
        self.mixer.generation = self.mixer.generation.wrapping_add(1);
        self.mixer.list.selected = 0;
        self.mixer.list.scroll = ScrollHandle::new();
        cx.notify();

        self.refresh_mixer(cx);
    }

    /// Keeps the mixer live while the overlay surface exists.
    pub(super) fn start_mixer_refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |island, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;

                let Ok(active) = island.read_with(cx, |_island, cx| {
                    cx.global::<Settings>().mode == IslandMode::Mixer
                }) else {
                    break;
                };
                if !active {
                    continue;
                }

                let Ok(snapshot) = audio::mixer_snapshot().recv().await else {
                    continue;
                };
                if island
                    .update(cx, |island, cx| {
                        island.mixer.apply(snapshot);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Fetches a fresh snapshot and applies it once it arrives, ignoring the
    /// reply if the screen has since been re-prepared or closed.
    fn refresh_mixer(&self, cx: &mut Context<Self>) {
        let generation = self.mixer.generation;
        let reply = audio::mixer_snapshot();

        cx.spawn(async move |island, cx| {
            let Ok(snapshot) = reply.recv().await else {
                return;
            };
            island
                .update(cx, |island, cx| {
                    if island.mixer.generation != generation {
                        return;
                    }
                    island.mixer.apply(snapshot);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn on_mixer_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => return self.switch_mixer_tab(cx),
            "up" => {
                self.mixer.list.move_selection(-1);
                cx.notify();
                return;
            }
            "down" => {
                self.mixer.list.move_selection(1);
                cx.notify();
                return;
            }
            "left" => return self.adjust_selected_volume(-VOLUME_STEP, cx),
            "right" => return self.adjust_selected_volume(VOLUME_STEP, cx),
            "enter" => return self.set_selected_as_default(cx),
            _ => {}
        }
    }

    fn switch_mixer_tab(&mut self, cx: &mut Context<Self>) {
        self.mixer.tab = match self.mixer.tab {
            MixerTab::Sinks => MixerTab::Sources,
            MixerTab::Sources => MixerTab::Sinks,
        };
        self.mixer.message = None;
        let len = self.mixer.current_list().len();
        self.mixer.list.refilter((0..len).collect());
        cx.notify();
    }

    fn set_selected_as_default(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.mixer.selected_node().cloned() else {
            return;
        };

        let generation = self.mixer.generation;
        self.mixer.message = Some(PanelMessage {
            text: format!("Switching to {}\u{2026}", node.description),
            error: false,
        });
        cx.notify();

        let reply = match self.mixer.tab {
            MixerTab::Sinks => audio::set_default_sink(node.name),
            MixerTab::Sources => audio::set_default_source(node.name),
        };
        self.watch_mixer_command(reply, "switch device", generation, cx);
    }

    fn adjust_selected_volume(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(node) = self.mixer.selected_node().cloned() else {
            return;
        };
        // Muted nodes have no meaningful percent to step from; leave
        // muting/unmuting to the system mixer for now.
        let Volume::Percent(current) = node.volume else {
            return;
        };
        let next = (i32::from(current) + delta).clamp(0, 100) as u8;

        let generation = self.mixer.generation;
        let reply = audio::set_volume(node.name, next);
        self.watch_mixer_command(reply, "set volume", generation, cx);
    }

    /// Reports a failed action in the footer and refreshes the device list,
    /// ignoring the reply if the screen has since been re-prepared or closed.
    fn watch_mixer_command(
        &self,
        reply: async_channel::Receiver<Result<(), String>>,
        action: &'static str,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |island, cx| {
            let result = reply.recv().await;
            island
                .update(cx, |island, cx| {
                    if island.mixer.generation != generation {
                        return;
                    }
                    island.mixer.message = match result {
                        Ok(Ok(())) => None,
                        Ok(Err(err)) => Some(PanelMessage {
                            text: format!("Couldn't {action}: {err}"),
                            error: true,
                        }),
                        Err(_) => Some(PanelMessage {
                            text: format!("{action} request was cancelled"),
                            error: true,
                        }),
                    };
                    island.refresh_mixer(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// The mixer screen: a tab header, the device list, and the footer.
    pub(super) fn render_mixer(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let header = mixer_header(self.mixer.tab, colors);

        let list = self.mixer.current_list();
        let body: AnyElement = if list.is_empty() {
            status_message("No devices found".to_string(), colors.muted)
        } else {
            let rows = self.mixer.list.results.iter().enumerate().map(|(row, &index)| {
                let Some(node) = list.get(index) else {
                    return div().into_any_element();
                };
                node_row(node, row == self.mixer.list.selected, colors)
            });

            div()
                .id("mixer-nodes")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.mixer.list.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = "Enter set default · \u{2190}/\u{2192} volume · tab outputs/inputs · esc close";
        let footer = panel_footer(self.mixer.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.mixer.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

fn mixer_header(tab: MixerTab, colors: Palette) -> AnyElement {
    let label = match tab {
        MixerTab::Sinks => "Outputs",
        MixerTab::Sources => "Inputs",
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .flex_shrink_0()
        .child(div().text_sm().text_color(colors.text).child("Mixer"))
        .child(div().text_xs().text_color(colors.muted).child(label))
        .into_any_element()
}

/// One row in the device list: name, default marker, volume readout, and a
/// filled bar below.
fn node_row(node: &AudioNode, selected: bool, colors: Palette) -> AnyElement {
    let value = match node.volume {
        Volume::Muted => "Muted".to_string(),
        Volume::Percent(percent) => format!("{percent}%"),
    };
    let name = if node.is_default {
        format!("{} \u{2713}", node.description)
    } else {
        node.description.clone()
    };

    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .flex_shrink_0()
        .rounded_md()
        .when(selected, |row| row.bg(colors.selection))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .flex_1()
                        .min_w_0()
                        .child(name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(colors.muted)
                        .child(value),
                ),
        )
        .child(volume_bar(node.volume, colors))
        .into_any_element()
}

/// A filled bar showing the node's volume, stepped with Left/Right — there is
/// no slider widget in this codebase, and every panel here is keyboard-driven
/// rather than mouse-driven.
fn volume_bar(volume: Volume, colors: Palette) -> AnyElement {
    let fraction = match volume {
        Volume::Muted => 0.0,
        Volume::Percent(percent) => f32::from(percent) / 100.0,
    };

    div()
        .w_full()
        .h(px(4.0))
        .rounded_sm()
        .bg(colors.border)
        .child(div().h_full().w(relative(fraction)).rounded_sm().bg(colors.text))
        .into_any_element()
}
