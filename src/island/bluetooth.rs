use std::time::Duration;

use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, ScrollHandle, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::bluetooth::{self, Device};

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, PanelMessage, panel_footer, status_message};

/// How often the open screen re-polls BlueZ for a fresh device list.
const REFRESH_INTERVAL: Duration = Duration::from_secs(4);

/// Bluetooth screen interaction state, owned per overlay window.
pub(super) struct BluetoothPanel {
    pub(super) focus: FocusHandle,
    devices: Vec<Device>,
    /// Selection and scroll position into `devices`. Like the Wi-Fi screen,
    /// there is nothing to filter, so `query` stays empty and `results`
    /// always spans the whole list.
    list: SearchState,
    powered: bool,
    adapter_present: bool,
    error: Option<String>,
    message: Option<PanelMessage>,
    /// Bumped on every prepare or close, so replies from a superseded session
    /// cannot update the current one.
    generation: u64,
}

impl BluetoothPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            devices: Vec::new(),
            list: SearchState::new(),
            powered: true,
            adapter_present: true,
            error: None,
            message: None,
            generation: 0,
        }
    }

    pub(super) fn reset_transient(&mut self) {
        self.message = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// One-line status for the overview hub's Bluetooth card: how many
    /// devices are connected, or why there aren't any.
    pub(super) fn overview_subtitle(&self) -> String {
        if !self.adapter_present {
            return "No adapter".to_string();
        }
        if !self.powered {
            return "Off".to_string();
        }
        match self.devices.iter().filter(|device| device.connected).count() {
            0 => "Not connected".to_string(),
            1 => "1 connected".to_string(),
            n => format!("{n} connected"),
        }
    }

    fn selected_device(&self) -> Option<&Device> {
        self.list
            .selected_index()
            .and_then(|index| self.devices.get(index))
    }

    /// Replaces the device list while keeping the highlighted device stable.
    fn apply(&mut self, snapshot: bluetooth::Snapshot) {
        let selected_address = self.selected_device().map(|device| device.address.clone());
        let selected_row = self.list.selected;

        self.powered = snapshot.powered;
        self.adapter_present = snapshot.adapter_present;
        self.error = snapshot.error;
        self.devices = snapshot.devices;

        self.list.results = (0..self.devices.len()).collect();
        self.list.selected = selected_address
            .and_then(|address| {
                self.devices
                    .iter()
                    .position(|device| device.address == address)
            })
            .unwrap_or(selected_row);
        if self.list.selected >= self.list.results.len() {
            self.list.selected = self.list.results.len().saturating_sub(1);
        }
    }
}

impl Island {
    /// Resets the Bluetooth screen for a fresh look at BlueZ. Called on the
    /// transient overlay surface when the Bluetooth mode is requested.
    pub fn prepare_bluetooth(&mut self, cx: &mut Context<Self>) {
        bluetooth::start();

        self.bluetooth.message = None;
        self.bluetooth.error = None;
        self.bluetooth.generation = self.bluetooth.generation.wrapping_add(1);
        self.bluetooth.list.selected = 0;
        self.bluetooth.list.scroll = ScrollHandle::new();
        cx.notify();

        self.refresh_bluetooth(cx);
    }

    /// Keeps the Bluetooth screen live while the overlay surface exists.
    pub(super) fn start_bluetooth_refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |island, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;

                let Ok(active) = island.read_with(cx, |_island, cx| {
                    cx.global::<Settings>().mode == IslandMode::Bluetooth
                }) else {
                    break;
                };
                if !active {
                    continue;
                }

                let Ok(snapshot) = bluetooth::snapshot().recv().await else {
                    continue;
                };
                if island
                    .update(cx, |island, cx| {
                        island.bluetooth.apply(snapshot);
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
    fn refresh_bluetooth(&self, cx: &mut Context<Self>) {
        let generation = self.bluetooth.generation;
        let reply = bluetooth::snapshot();

        cx.spawn(async move |island, cx| {
            let Ok(snapshot) = reply.recv().await else {
                return;
            };
            island
                .update(cx, |island, cx| {
                    if island.bluetooth.generation != generation {
                        return;
                    }
                    island.bluetooth.apply(snapshot);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn on_bluetooth_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => return,
            "up" => return self.move_bluetooth_selection(-1, cx),
            "down" => return self.move_bluetooth_selection(1, cx),
            "enter" => return self.activate_selected_device(cx),
            _ => {}
        }

        if control {
            return;
        }
        match keystroke.key.as_str() {
            "f" => self.forget_selected_device(cx),
            "r" => self.rescan_bluetooth(cx),
            "p" => self.toggle_bluetooth_powered(cx),
            _ => {}
        }
    }

    fn move_bluetooth_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.bluetooth.list.move_selection(delta);
        cx.notify();
    }

    /// Enter on the highlighted device: disconnects if connected, connects if
    /// already paired, otherwise reports that pairing needs to happen
    /// elsewhere first (this screen does not implement the BlueZ pairing
    /// agent a brand-new device needs).
    fn activate_selected_device(&mut self, cx: &mut Context<Self>) {
        let Some(device) = self.bluetooth.selected_device().cloned() else {
            return;
        };

        if device.connected {
            return self.disconnect_bluetooth(device.address, cx);
        }
        if !device.paired {
            self.bluetooth.message = Some(PanelMessage {
                text: "Pair this device first, e.g. with bluetoothctl".to_string(),
                error: true,
            });
            cx.notify();
            return;
        }
        self.connect_bluetooth(device.address, cx);
    }

    fn connect_bluetooth(&mut self, address: String, cx: &mut Context<Self>) {
        let generation = self.bluetooth.generation;
        self.bluetooth.message = Some(PanelMessage {
            text: "Connecting\u{2026}".to_string(),
            error: false,
        });
        cx.notify();

        let reply = bluetooth::connect(address);
        self.watch_bluetooth_command(reply, "connect", generation, cx);
    }

    fn disconnect_bluetooth(&mut self, address: String, cx: &mut Context<Self>) {
        let generation = self.bluetooth.generation;
        self.bluetooth.message = Some(PanelMessage {
            text: "Disconnecting\u{2026}".to_string(),
            error: false,
        });
        cx.notify();

        let reply = bluetooth::disconnect(address);
        self.watch_bluetooth_command(reply, "disconnect", generation, cx);
    }

    fn forget_selected_device(&mut self, cx: &mut Context<Self>) {
        let Some(device) = self.bluetooth.selected_device().cloned() else {
            return;
        };

        let generation = self.bluetooth.generation;
        self.bluetooth.message = Some(PanelMessage {
            text: format!("Forgetting {}\u{2026}", device.name),
            error: false,
        });
        cx.notify();

        let reply = bluetooth::forget(device.address);
        self.watch_bluetooth_command(reply, "forget", generation, cx);
    }

    fn rescan_bluetooth(&mut self, cx: &mut Context<Self>) {
        if !self.bluetooth.adapter_present {
            return;
        }

        let generation = self.bluetooth.generation;
        self.bluetooth.message = Some(PanelMessage {
            text: "Scanning\u{2026}".to_string(),
            error: false,
        });
        cx.notify();

        let reply = bluetooth::rescan();
        self.watch_bluetooth_command(reply, "scan", generation, cx);
    }

    fn toggle_bluetooth_powered(&mut self, cx: &mut Context<Self>) {
        if !self.bluetooth.adapter_present {
            return;
        }

        let generation = self.bluetooth.generation;
        let enable = !self.bluetooth.powered;
        self.bluetooth.message = Some(PanelMessage {
            text: if enable {
                "Turning Bluetooth on\u{2026}".to_string()
            } else {
                "Turning Bluetooth off\u{2026}".to_string()
            },
            error: false,
        });
        cx.notify();

        let reply = bluetooth::set_powered(enable);
        self.watch_bluetooth_command(reply, "change Bluetooth power", generation, cx);
    }

    /// Reports a failed action in the footer and refreshes the device list,
    /// ignoring the reply if the screen has since been re-prepared or closed.
    fn watch_bluetooth_command(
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
                    if island.bluetooth.generation != generation {
                        return;
                    }
                    island.bluetooth.message = match result {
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
                    island.refresh_bluetooth(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// The Bluetooth screen: a status header, the device list, and the
    /// footer.
    pub(super) fn render_bluetooth(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        let header = bluetooth_header(self.bluetooth.powered, self.bluetooth.adapter_present, colors);

        let body: AnyElement = if !self.bluetooth.adapter_present {
            status_message("No Bluetooth adapter found".to_string(), colors.muted)
        } else if let Some(error) = &self.bluetooth.error {
            status_message(format!("Bluetooth unavailable: {error}"), colors.danger)
        } else if !self.bluetooth.powered {
            status_message("Bluetooth is off".to_string(), colors.muted)
        } else if self.bluetooth.devices.is_empty() {
            status_message("No devices found".to_string(), colors.muted)
        } else {
            let rows = self.bluetooth.list.results.iter().enumerate().map(|(row, &index)| {
                let Some(device) = self.bluetooth.devices.get(index) else {
                    return div().into_any_element();
                };
                device_row(device, row == self.bluetooth.list.selected, colors)
            });

            div()
                .id("bluetooth-devices")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.bluetooth.list.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = match self.bluetooth.selected_device() {
            Some(device) if device.connected => {
                "Enter disconnect · f forget · r scan · p power · esc close"
            }
            Some(device) if device.paired => {
                "Enter connect · f forget · r scan · p power · esc close"
            }
            Some(_) => "f forget · r scan · p power · esc close",
            None => "r scan · p power · esc close",
        };
        let footer = panel_footer(self.bluetooth.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.bluetooth.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

/// Status row at the top of the Bluetooth screen: a title and the radio's
/// state.
fn bluetooth_header(powered: bool, adapter_present: bool, colors: Palette) -> AnyElement {
    let status = if !adapter_present {
        "No adapter"
    } else if powered {
        "On"
    } else {
        "Off"
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .flex_shrink_0()
        .child(div().text_sm().text_color(colors.text).child("Bluetooth"))
        .child(div().text_xs().text_color(colors.muted).child(status))
        .into_any_element()
}

/// One row in the device list: the name and a trailing summary of its state.
fn device_row(device: &Device, selected: bool, colors: Palette) -> AnyElement {
    let mut tags = Vec::new();
    if device.connected {
        tags.push("Connected".to_string());
    } else if device.paired {
        tags.push("Paired".to_string());
    } else {
        tags.push("Unpaired".to_string());
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .flex_shrink_0()
        .rounded_md()
        .when(selected, |row| row.bg(colors.selection))
        .child(
            div()
                .text_sm()
                .text_color(colors.text)
                .whitespace_nowrap()
                .text_ellipsis()
                .flex_1()
                .min_w_0()
                .child(device.name.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(colors.muted)
                .child(tags.join(" · ")),
        )
        .into_any_element()
}
