use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, ObjectFit, SharedString, div, img, prelude::*,
    px,
};

use crate::appearance::Appearance;
use crate::config::ShellConfig;
use crate::theme::ThemeCatalog;

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, PanelMessage, panel_footer};

/// Cards per row in the grid; also the stride `up`/`down` move the selection
/// by.
const COLUMNS: isize = 2;

/// Theme-picker interaction state, owned per overlay window.
pub(super) struct ThemePickerPanel {
    pub(super) focus: FocusHandle,
    list: SearchState,
    message: Option<PanelMessage>,
}

impl ThemePickerPanel {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            list: SearchState::new(),
            message: None,
        }
    }

    pub(super) fn reset_transient(&mut self) {
        self.message = None;
    }
}

impl Island {
    /// Selects the active theme and refreshes the catalog when the picker is
    /// (re)opened, so a theme added to settings since the last open shows up.
    pub fn prepare_theme_picker(&mut self, cx: &mut Context<Self>) {
        let names: Vec<String> =
            cx.global::<ThemeCatalog>().themes().iter().map(|theme| theme.name.clone()).collect();
        let active = cx.global::<ShellConfig>().theme.clone();

        self.theme_picker.list.refilter((0..names.len()).collect());
        self.theme_picker.list.selected =
            names.iter().position(|name| *name == active).unwrap_or(0);
        self.theme_picker.message = None;
        cx.notify();
    }

    pub(super) fn on_theme_picker_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => return,
            "left" => self.theme_picker.list.move_selection(-1),
            "right" => self.theme_picker.list.move_selection(1),
            "up" => self.theme_picker.list.move_selection(-COLUMNS),
            "down" => self.theme_picker.list.move_selection(COLUMNS),
            "enter" => return self.apply_selected_theme(cx),
            _ => return,
        }
        cx.notify();
    }

    fn apply_selected_theme(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.theme_picker.list.selected_index() else {
            return;
        };
        let Some(name) = cx.global::<ThemeCatalog>().themes().get(index).map(|theme| theme.name.clone())
        else {
            return;
        };

        self.theme_picker.message = Some(PanelMessage { text: format!("Applied {name}"), error: false });
        cx.notify();
        cx.defer(move |cx| crate::server::apply_theme(cx, &name));
    }

    pub(super) fn render_theme_picker(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let themes = cx.global::<ThemeCatalog>().themes();

        let cards = themes.iter().enumerate().map(|(index, theme)| {
            theme_card(theme, index == self.theme_picker.list.selected, colors)
        });

        let hint = "Arrows move · enter apply · esc close";
        let footer = panel_footer(self.theme_picker.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .track_focus(&self.theme_picker.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(div().text_sm().text_color(colors.text).child("Theme"))
            .child(
                div()
                    .id("theme-cards")
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .w_full()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.theme_picker.list.scroll)
                    .children(cards),
            )
            .child(footer)
            .into_any_element()
    }
}

/// Width of one card. Two sit side by side in [`appearance::theme_picker_size`]
/// with the panel's padding and the grid's gap between them.
const CARD_WIDTH: f32 = 234.0;
const WALLPAPER_HEIGHT: f32 = 108.0;

fn theme_card(theme: &crate::theme::Theme, selected: bool, colors: Palette) -> AnyElement {
    let swatches = theme.ansi.as_array().into_iter().map(|color| {
        div().flex_1().h(px(10.0)).bg(color).into_any_element()
    });

    let preview: AnyElement = match &theme.wallpaper {
        // Each card's wallpaper needs its own stable id: without one, GPUI's
        // image cache can key sibling `img()` elements together and show the
        // wrong theme's wallpaper on a card.
        Some(path) => img(path.clone())
            .id(SharedString::from(format!("theme-wallpaper-{}", theme.name)))
            .w(px(CARD_WIDTH))
            .h(px(WALLPAPER_HEIGHT))
            .rounded_sm()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div()
            .w(px(CARD_WIDTH))
            .h(px(WALLPAPER_HEIGHT))
            .rounded_sm()
            .bg(theme.background)
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .gap_1()
        .w(px(CARD_WIDTH))
        .flex_shrink_0()
        .p(px(6.0))
        .rounded_md()
        .when(selected, |card| card.bg(colors.selection))
        .child(preview)
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(2.0))
                .w(px(CARD_WIDTH))
                .rounded_xs()
                .overflow_hidden()
                .children(swatches),
        )
        .child(div().text_xs().text_color(colors.text).child(theme.name.clone()))
        .into_any_element()
}
