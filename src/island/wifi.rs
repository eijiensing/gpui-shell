use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, ScrollHandle, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::network::{self, Network};

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, PanelMessage, panel_footer, status_message};

/// How often the open screen re-polls NetworkManager for a fresh network
/// list. Access points and the radio switch don't change quickly enough to
/// need anything faster.
const REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);

/// Password entry shown after Enter is pressed on a secured network with no
/// saved profile.
struct PasswordPrompt {
    ssid: String,
    password: String,
}

/// Wi-Fi screen interaction state, owned per overlay window.
pub(super) struct WifiPanel {
    /// Focus target for key handling; shared by the network list and the
    /// password prompt.
    pub(super) focus: FocusHandle,
    networks: Vec<Network>,
    /// Selection and scroll position into `networks`. The screen has nothing
    /// to filter, so `query` stays empty and `results` always spans the whole
    /// list; reused anyway for the clamped selection and scroll-into-view
    /// behaviour every other panel already gets from it.
    list: SearchState,
    wifi_enabled: bool,
    device_present: bool,
    error: Option<String>,
    message: Option<PanelMessage>,
    prompt: Option<PasswordPrompt>,
    /// Bumped on every prepare or close, so replies from a superseded session
    /// cannot update the current one.
    generation: u64,
}

impl WifiPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            networks: Vec::new(),
            list: SearchState::new(),
            wifi_enabled: true,
            device_present: true,
            error: None,
            message: None,
            prompt: None,
            generation: 0,
        }
    }

    /// Clears per-session state when the overlay closes and invalidates any
    /// async replies still in flight.
    pub(super) fn reset_transient(&mut self) {
        self.prompt = None;
        self.message = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// One-line status for the overview hub's Wi-Fi card: the connected
    /// SSID, or why there isn't one.
    pub(super) fn overview_subtitle(&self) -> String {
        if !self.device_present {
            return "No adapter".to_string();
        }
        if !self.wifi_enabled {
            return "Off".to_string();
        }
        match self.networks.iter().find(|network| network.connected) {
            Some(network) => network.ssid.clone(),
            None => "Not connected".to_string(),
        }
    }

    fn selected_network(&self) -> Option<&Network> {
        self.list
            .selected_index()
            .and_then(|index| self.networks.get(index))
    }

    /// Replaces the network list while keeping the highlighted network
    /// stable.
    fn apply(&mut self, snapshot: network::Snapshot) {
        let selected_ssid = self.selected_network().map(|network| network.ssid.clone());
        let selected_row = self.list.selected;

        self.wifi_enabled = snapshot.wifi_enabled;
        self.device_present = snapshot.device_present;
        self.error = snapshot.error;
        self.networks = snapshot.networks;

        self.list.results = (0..self.networks.len()).collect();
        self.list.selected = selected_ssid
            .and_then(|ssid| {
                self.networks
                    .iter()
                    .position(|network| network.ssid == ssid)
            })
            .unwrap_or(selected_row);
        if self.list.selected >= self.list.results.len() {
            self.list.selected = self.list.results.len().saturating_sub(1);
        }
    }
}

impl Island {
    /// Resets the Wi-Fi screen for a fresh look at NetworkManager. Called on
    /// the transient overlay surface when the Wi-Fi mode is requested.
    pub fn prepare_wifi(&mut self, cx: &mut Context<Self>) {
        network::start();

        self.wifi.prompt = None;
        self.wifi.message = None;
        self.wifi.error = None;
        self.wifi.generation = self.wifi.generation.wrapping_add(1);
        self.wifi.list.selected = 0;
        self.wifi.list.scroll = ScrollHandle::new();
        cx.notify();

        self.refresh_wifi(cx);
    }

    /// Keeps the Wi-Fi screen live while the overlay surface exists.
    pub(super) fn start_wifi_refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |island, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;

                // The window is reused for the other panels, so only refresh
                // while the Wi-Fi screen is actually showing.
                let Ok(active) = island.read_with(cx, |_island, cx| {
                    cx.global::<Settings>().mode == IslandMode::Wifi
                }) else {
                    break;
                };
                if !active {
                    continue;
                }

                let Ok(snapshot) = network::snapshot().recv().await else {
                    continue;
                };
                if island
                    .update(cx, |island, cx| {
                        island.wifi.apply(snapshot);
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
    fn refresh_wifi(&self, cx: &mut Context<Self>) {
        let generation = self.wifi.generation;
        let reply = network::snapshot();

        cx.spawn(async move |island, cx| {
            let Ok(snapshot) = reply.recv().await else {
                return;
            };
            island
                .update(cx, |island, cx| {
                    if island.wifi.generation != generation {
                        return;
                    }
                    island.wifi.apply(snapshot);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn on_wifi_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.wifi.prompt.is_some() {
            return self.on_wifi_password_key_down(event, cx);
        }

        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => return,
            "up" => return self.move_wifi_selection(-1, cx),
            "down" => return self.move_wifi_selection(1, cx),
            "enter" => return self.activate_selected_network(cx),
            _ => {}
        }

        if control {
            return;
        }
        match keystroke.key.as_str() {
            "f" => self.forget_selected_network(cx),
            "r" => self.rescan_wifi(cx),
            "w" => self.toggle_wifi_enabled(cx),
            _ => {}
        }
    }

    fn on_wifi_password_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        match keystroke.key.as_str() {
            "escape" => {
                self.wifi.prompt = None;
                self.wifi.message = None;
                cx.notify();
                return;
            }
            "enter" => return self.submit_wifi_password(cx),
            "backspace" => {
                if let Some(prompt) = &mut self.wifi.prompt {
                    prompt.password.pop();
                }
                cx.notify();
                return;
            }
            "tab" => return,
            _ => {}
        }

        if control {
            return;
        }
        if let Some(text) = keystroke.key_char.as_deref()
            && !text.is_empty()
            && !text.chars().any(char::is_control)
            && let Some(prompt) = &mut self.wifi.prompt
        {
            prompt.password.push_str(text);
            cx.notify();
        }
    }

    fn move_wifi_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.wifi.list.move_selection(delta);
        cx.notify();
    }

    /// Enter on the highlighted network: disconnects if it is the active
    /// network, opens a password prompt for an unknown secured network,
    /// otherwise joins it directly.
    fn activate_selected_network(&mut self, cx: &mut Context<Self>) {
        let Some(network) = self.wifi.selected_network().cloned() else {
            return;
        };

        if network.connected {
            return self.disconnect_wifi(cx);
        }
        if network.secured && !network.known {
            self.wifi.prompt = Some(PasswordPrompt {
                ssid: network.ssid,
                password: String::new(),
            });
            self.wifi.message = None;
            cx.notify();
            return;
        }
        self.connect_wifi(network.ssid, None, cx);
    }

    fn submit_wifi_password(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.wifi.prompt.take() else {
            return;
        };
        if prompt.password.is_empty() {
            self.wifi.message = Some(PanelMessage {
                text: "Enter a password first".to_string(),
                error: true,
            });
            self.wifi.prompt = Some(prompt);
            cx.notify();
            return;
        }
        self.connect_wifi(prompt.ssid, Some(prompt.password), cx);
    }

    fn connect_wifi(&mut self, ssid: String, password: Option<String>, cx: &mut Context<Self>) {
        let generation = self.wifi.generation;
        self.wifi.message = Some(PanelMessage {
            text: format!("Connecting to {ssid}\u{2026}"),
            error: false,
        });
        cx.notify();

        let reply = network::connect(ssid, password);
        self.watch_wifi_command(reply, "connect", generation, cx);
    }

    fn disconnect_wifi(&mut self, cx: &mut Context<Self>) {
        let generation = self.wifi.generation;
        self.wifi.message = Some(PanelMessage {
            text: "Disconnecting\u{2026}".to_string(),
            error: false,
        });
        cx.notify();

        let reply = network::disconnect();
        self.watch_wifi_command(reply, "disconnect", generation, cx);
    }

    fn forget_selected_network(&mut self, cx: &mut Context<Self>) {
        let Some(network) = self.wifi.selected_network().cloned() else {
            return;
        };
        if !network.known {
            self.wifi.message = Some(PanelMessage {
                text: "No saved profile for this network".to_string(),
                error: true,
            });
            cx.notify();
            return;
        }

        let generation = self.wifi.generation;
        self.wifi.message = Some(PanelMessage {
            text: format!("Forgetting {}\u{2026}", network.ssid),
            error: false,
        });
        cx.notify();

        let reply = network::forget(network.ssid);
        self.watch_wifi_command(reply, "forget", generation, cx);
    }

    fn rescan_wifi(&mut self, cx: &mut Context<Self>) {
        if !self.wifi.device_present {
            return;
        }

        let generation = self.wifi.generation;
        self.wifi.message = Some(PanelMessage {
            text: "Scanning\u{2026}".to_string(),
            error: false,
        });
        cx.notify();

        let reply = network::rescan();
        self.watch_wifi_command(reply, "scan", generation, cx);
    }

    fn toggle_wifi_enabled(&mut self, cx: &mut Context<Self>) {
        if !self.wifi.device_present {
            return;
        }

        let generation = self.wifi.generation;
        let enable = !self.wifi.wifi_enabled;
        self.wifi.message = Some(PanelMessage {
            text: if enable {
                "Turning Wi-Fi on\u{2026}".to_string()
            } else {
                "Turning Wi-Fi off\u{2026}".to_string()
            },
            error: false,
        });
        cx.notify();

        let reply = network::set_enabled(enable);
        self.watch_wifi_command(reply, "change Wi-Fi power", generation, cx);
    }

    /// Reports a failed action in the footer and refreshes the network list,
    /// ignoring the reply if the screen has since been re-prepared or closed.
    fn watch_wifi_command(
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
                    if island.wifi.generation != generation {
                        return;
                    }
                    island.wifi.message = match result {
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
                    island.refresh_wifi(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// The Wi-Fi screen: a status header, the network list (or the password
    /// prompt), and the footer.
    pub(super) fn render_wifi(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        if let Some(prompt) = &self.wifi.prompt {
            return self.render_wifi_password(prompt, colors, cx);
        }

        let header = wifi_header(self.wifi.wifi_enabled, self.wifi.device_present, colors);

        let body: AnyElement = if !self.wifi.device_present {
            status_message("No Wi-Fi device found".to_string(), colors.muted)
        } else if let Some(error) = &self.wifi.error {
            status_message(format!("Wi-Fi unavailable: {error}"), colors.danger)
        } else if !self.wifi.wifi_enabled {
            status_message("Wi-Fi is off".to_string(), colors.muted)
        } else if self.wifi.networks.is_empty() {
            status_message("No networks found".to_string(), colors.muted)
        } else {
            let rows = self.wifi.list.results.iter().enumerate().map(|(row, &index)| {
                let Some(network) = self.wifi.networks.get(index) else {
                    return div().into_any_element();
                };
                network_row(network, row == self.wifi.list.selected, colors)
            });

            div()
                .id("wifi-networks")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.wifi.list.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = match self.wifi.selected_network() {
            Some(network) if network.connected => "Enter disconnect · f forget · r scan · w power · esc close",
            Some(network) if network.known => "Enter connect · f forget · r scan · w power · esc close",
            Some(_) => "Enter connect · r scan · w power · esc close",
            None => "r scan · w power · esc close",
        };
        let footer = panel_footer(self.wifi.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.wifi.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    fn render_wifi_password(
        &self,
        prompt: &PasswordPrompt,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let masked = "\u{2022}".repeat(prompt.password.chars().count());

        let field_text = div()
            .text_sm()
            .text_color(colors.text)
            .min_w_0()
            .overflow_hidden()
            .child(masked);
        let caret = div().flex_shrink_0().w(px(1.5)).h(px(16.0)).bg(colors.text);

        let field = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(36.0))
            .px(px(10.0))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .track_focus(&self.wifi.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(field_text)
                    .child(caret.ml(px(1.0))),
            );

        let label = div()
            .text_sm()
            .text_color(colors.text)
            .child(format!("Password for {}", prompt.ssid));

        let hint = "Enter connect · esc cancel";
        let footer = panel_footer(self.wifi.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .child(label)
            .child(field)
            .child(footer)
            .into_any_element()
    }
}

/// Status row at the top of the Wi-Fi screen: a title and the radio's state.
fn wifi_header(enabled: bool, device_present: bool, colors: Palette) -> AnyElement {
    let status = if !device_present {
        "No adapter"
    } else if enabled {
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
        .child(div().text_sm().text_color(colors.text).child("Wi-Fi"))
        .child(div().text_xs().text_color(colors.muted).child(status))
        .into_any_element()
}

/// One row in the network list: the SSID and a trailing summary of its state.
fn network_row(network: &Network, selected: bool, colors: Palette) -> AnyElement {
    let mut tags = Vec::new();
    if network.connected {
        tags.push("Connected".to_string());
    } else if network.known {
        tags.push("Saved".to_string());
    }
    if network.secured {
        tags.push("Secured".to_string());
    }
    tags.push(format!("{}%", network.strength));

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
                .child(network.ssid.clone()),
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
