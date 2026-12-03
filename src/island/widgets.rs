use gpui::{AnyElement, App, Context, DisplayId, Hsla, div, prelude::*, px};
use uuid::Uuid;

use crate::appearance::{Appearance, Settings};

use super::Island;
use super::search::SearchState;

/// One-line feedback shown under an overlay panel's list, replacing the key
/// hints until the next action.
pub(super) struct PanelMessage {
    pub(super) text: String,
    pub(super) error: bool,
}

/// Colours derived from the island appearance at a given reveal progress.
///
/// Shared by every expanded panel so they fade in and out together.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub text: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub danger: Hsla,
}

impl Palette {
    pub(super) fn new(progress: f32, island: Appearance) -> Self {
        let alpha = progress.clamp(0.0, 1.0);
        Self {
            text: island.text_color.opacity(alpha),
            muted: island.text_color.opacity(alpha * 0.5),
            border: island.text_color.opacity(alpha * 0.25),
            selection: island.text_color.opacity(alpha * 0.15),
            danger: gpui::red().opacity(alpha),
        }
    }
}

impl Island {
    /// Search field shared by every overlay panel.
    pub(super) fn render_search_field(
        &self,
        id: &'static str,
        focus: &gpui::FocusHandle,
        search: &SearchState,
        placeholder: &str,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_query = !search.query.is_empty();

        let query = div()
            .text_sm()
            .whitespace_nowrap()
            .text_color(if has_query { colors.text } else { colors.muted })
            .min_w_0()
            .overflow_hidden()
            .when(has_query && search.select_all, |query| {
                query.bg(colors.selection).rounded_xs()
            })
            .child(if has_query {
                search.query.clone()
            } else {
                placeholder.to_string()
            });

        let caret = div().flex_shrink_0().w(px(1.5)).h(px(16.0)).bg(colors.text);

        // With a placeholder, put the caret before the text so it sits at the
        // start of the field instead of being pushed to the end of the hint.
        let field = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .min_w_0()
            .overflow_hidden();
        let field = if has_query {
            field.child(query).child(caret.ml(px(1.0)))
        } else {
            field.child(caret).child(query)
        };

        div()
            .id(id)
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
            .track_focus(focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(field)
            .into_any_element()
    }
}

/// Footer that shows a panel message, or the key hints when there is none.
pub(super) fn panel_footer(
    message: Option<&PanelMessage>,
    hint: &str,
    colors: Palette,
) -> AnyElement {
    let (text, error) = match message {
        Some(message) => (message.text.clone(), message.error),
        None => (hint.to_string(), false),
    };

    div()
        .flex_shrink_0()
        .w_full()
        .text_xs()
        .text_color(if error { colors.danger } else { colors.muted })
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
        .into_any_element()
}

/// Centered one-off message shown instead of a list.
pub(super) fn status_message(message: String, color: Hsla) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_1()
        .w_full()
        .text_sm()
        .text_color(color)
        .child(message)
        .into_any_element()
}

/// How far the island has travelled from the normal size towards the expanded
/// overlay size, in `0..=1`.
pub(super) fn overlay_progress(settings: &Settings) -> f32 {
    let normal = f32::from(settings.normal_size_with_status().height);
    let expanded = f32::from(settings.overlay_size.height);
    let current = f32::from(settings.current.size.height);

    if expanded <= normal {
        return 0.0;
    }

    ((current - normal) / (expanded - normal)).clamp(0.0, 1.0)
}

/// Whether this surface belongs to the output niri reports as fullscreen.
///
/// niri names outputs by their connector name, which the Wayland backend also
/// uses as the basis of [`gpui::PlatformDisplay::uuid`].
pub(super) fn display_matches_output(
    cx: &App,
    display_id: Option<DisplayId>,
    output: &str,
) -> bool {
    let Some(display_id) = display_id else {
        return false;
    };

    let expected = Uuid::new_v5(&Uuid::NAMESPACE_DNS, output.as_bytes());
    cx.displays().into_iter().any(|display| {
        display.id() == display_id && display.uuid().is_ok_and(|uuid| uuid == expected)
    })
}
