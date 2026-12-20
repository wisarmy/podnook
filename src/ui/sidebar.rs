//! 左侧虚拟化分组列表与微缩略图标渲染。

use std::sync::Arc;

use nsh_core::PressEvent;
use nsh_core::element::{ListLayout, ViewableItems, list};
use nsh_core::prelude::*;
use podnook_core::{Clip, ClipKind, preview_for_text};

use crate::theme;

use super::actions::{activate_selected, close_actions, enter_action_mode, prefer_plain};
use super::query::clip_title;
use super::{ActionMode, Row, State, record_sidebar, record_sidebar_viewable, set_selected};

#[derive(Clone, PartialEq, Eq, Hash)]
enum RowKey {
    Section(String),
    Clip(i64),
    Snippet(i64),
}

fn row_key(row: &Row) -> RowKey {
    match row {
        Row::Section(label) => RowKey::Section(label.clone()),
        Row::Clip(clip) => RowKey::Clip(clip.id),
        Row::Snippet(snippet) => RowKey::Snippet(snippet.id),
    }
}

pub(super) fn sidebar(state: State) -> impl IntoElement {
    let rows = state.rows;
    let scroll_ref = element_ref();
    record_sidebar(scroll_ref);
    view()
        .w(px(theme::SIDEBAR_WIDTH))
        .flex_col()
        .bg(theme::glass_surface())
        .border_r(px(1.0))
        .border_r_color(theme::border())
        .child(
            list(
                move || rows.with(|r| r.len()),
                move |at| {
                    let row_state = state.clone();
                    dynamic(move || {
                        let current = rows.with(|r| r.get(at.index()).cloned());
                        match current {
                            Some(row) => render_sidebar_row(&row_state, row),
                            None => view().into_element(),
                        }
                    })
                },
            )
            .element_ref(&scroll_ref)
            .flex_1()
            .content_padding_y(px(8.0))
            .estimated_item_size(px(42.0))
            .key_at(move |index| rows.with(|r| r.get(index).map(row_key)))
            .on_viewable_items_change(|items: &ViewableItems| {
                record_sidebar_viewable(items.viewable);
            }),
        )
}

fn render_sidebar_row(state: &State, row: Row) -> AnyElement {
    let selected = state.selected;
    match row {
        Row::Section(label) => view()
            .px_4()
            .pt_4()
            .pb_2()
            .child(
                text(label)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted_fg()),
            )
            .into_element(),
        Row::Clip(clip) => {
            let id = clip.id;
            let row_state = state.clone();
            let menu_state = state.clone();
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .mx_2()
                .px_2()
                .py_2()
                .rounded(px(8.0))
                .bg(move || {
                    if selected.get() == Some(id) {
                        theme::glass_accent()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .on_press(move |event: &PressEvent| {
                    set_selected(&row_state, Some(id));
                    if event.clicks >= 2 {
                        if let Some(store) = crate::history::init() {
                            let plain = prefer_plain(Some(store.as_ref()));
                            activate_selected(&row_state, Some(store.as_ref()), true, plain);
                        }
                    }
                })
                .on_context_menu(move |_event: &nsh_core::ContextMenuEvent| {
                    if menu_state.actions_open.get() {
                        close_actions(&menu_state);
                    } else {
                        set_selected(&menu_state, Some(id));
                        enter_action_mode(&menu_state, ActionMode::Main);
                    }
                })
                .child(icon_box(&clip))
                .child(
                    view().flex_1().child(
                        text({
                            let clip = Arc::clone(&clip);
                            move || clip_title(&clip)
                        })
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(move || {
                            if selected.get() == Some(id) {
                                theme::accent_fg()
                            } else {
                                theme::fg()
                            }
                        }),
                    ),
                )
                .into_element()
        }
        Row::Snippet(snippet) => {
            let id = snippet.id;
            let row_state = state.clone();
            let menu_state = state.clone();
            let keyword = snippet.keyword.clone();
            let name = snippet.name.clone();
            let summary = preview_for_text(&snippet.content);
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .mx_2()
                .px_2()
                .py_2()
                .rounded(px(8.0))
                .bg(move || {
                    if selected.get() == Some(id) {
                        theme::glass_accent()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .on_press(move |event: &PressEvent| {
                    set_selected(&row_state, Some(id));
                    if event.clicks >= 2 {
                        if let Some(store) = crate::history::init() {
                            let plain = prefer_plain(Some(store.as_ref()));
                            activate_selected(&row_state, Some(store.as_ref()), true, plain);
                        }
                    }
                })
                .on_context_menu(move |_event: &nsh_core::ContextMenuEvent| {
                    if menu_state.actions_open.get() {
                        close_actions(&menu_state);
                    } else {
                        set_selected(&menu_state, Some(id));
                        enter_action_mode(&menu_state, ActionMode::Main);
                    }
                })
                .child(
                    view()
                        .size(px(26.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .bg(theme::card())
                        .border_1()
                        .border_color(theme::border())
                        .child(
                            text("¶")
                                .text_size(px(12.0))
                                .text_color(theme::muted_fg()),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .flex_col()
                        .gap_1()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    text(name)
                                        .truncate()
                                        .text_size(px(13.0))
                                        .text_color(move || {
                                            if selected.get() == Some(id) {
                                                theme::accent_fg()
                                            } else {
                                                theme::fg()
                                            }
                                        }),
                                )
                                .when(!keyword.is_empty(), |v| {
                                    v.child(
                                        view()
                                            .px_1()
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(theme::glass_card())
                                            .border_1()
                                            .border_color(theme::border())
                                            .child(
                                                text(keyword)
                                                    .text_size(px(10.0))
                                                    .text_color(theme::muted_fg()),
                                            ),
                                    )
                                }),
                        )
                        .child(
                            text(summary)
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme::muted_fg()),
                        ),
                )
                .into_element()
        }
    }
}

fn icon_box(clip: &Clip) -> impl IntoElement {
    let base = view()
        .size(px(26.0))
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(theme::card())
        .border_1()
        .border_color(theme::border());

    if clip.kind == ClipKind::Image {
        if let Some(path) = &clip.image_path {
            let thumb = podnook_core::thumb_path_for(path);
            let display_path = if std::path::Path::new(&thumb).exists() {
                thumb
            } else {
                path.clone()
            };
            return base.overflow_hidden().child(
                image(display_path)
                    .w(px(26.0))
                    .h(px(26.0))
                    .object_fit(ResizeMode::Cover),
            );
        }
    }

    let glyph = match clip.kind {
        ClipKind::Text => "T",
        ClipKind::Link => "↗",
        ClipKind::Image => "◫",
        ClipKind::File => "▤",
    };
    base.child(
        text(glyph)
            .text_size(px(12.0))
            .text_color(theme::muted_fg()),
    )
}
