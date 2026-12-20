//! `⌘K` 操作面板、回贴/复制动作、条目固定/删除与文件另存为流程。

use std::path::PathBuf;
use std::time::Duration;

#[cfg(not(target_os = "macos"))]
use base64::Engine as _;
#[cfg(not(target_os = "macos"))]
use base64::engine::general_purpose::STANDARD as BASE64;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use nsh_base::input;
use nsh_core::element::{ClipboardItem, open_url, set_clipboard_item};
use nsh_core::prelude::*;
use podnook_core::db::Store;
use podnook_core::{
    Clip, ClipKind, SETTING_AUTO_PASTE, SETTING_PLAIN_PASTE, hash_text, now_secs,
};

use crate::theme;

use super::markdown::{absolute_image_paths, cleanup_snippet_images};
use super::preview::{start_clip_editor, start_snippet_editor};
use super::query::{
    default_selection, reload, selected_clip, selected_snippet, selection_after_delete,
};
use super::{
    ActionItem, ActionKind, ActionMode, Source, State, flash, reveal_row, scroll_sidebar_to_top,
    select_and_reveal, set_selected,
};

/// 删除最近…里可选的时间范围。
fn delete_ranges() -> Vec<(i64, String)> {
    vec![
        (5 * 60, t!("range.m5")),
        (15 * 60, t!("range.m15")),
        (30 * 60, t!("range.m30")),
        (60 * 60, t!("range.h1")),
        (24 * 60 * 60, t!("range.h24")),
    ]
}

fn range_label(seconds: i64) -> String {
    match seconds {
        300 => t!("range.m5"),
        900 => t!("range.m15"),
        1800 => t!("range.m30"),
        3600 => t!("range.h1"),
        86400 => t!("range.h24"),
        _ => t!("range.any"),
    }
}

pub(super) fn enter_action_mode(state: &State, mode: ActionMode) {
    state.actions_mode.set(mode);
    state.actions_query.set(String::new());
    state.actions_selected.set(0);
    if !state.actions_open.get() {
        state.actions_open.set(true);
    }
    let search = state.actions_search;
    set_timeout(Duration::from_millis(30), move || search.focus());
}

pub(super) fn enter_save_mode(state: &State) {
    let Some(clip) = selected_clip(state) else {
        return;
    };
    let Some((name, _)) = save_target(&clip) else {
        return;
    };
    state.save_path.set(default_save_path(&name));
    state.actions_mode.set(ActionMode::SaveFile);
    state.actions_query.set(String::new());
    state.actions_selected.set(0);
    if !state.actions_open.get() {
        state.actions_open.set(true);
    }
    let input = state.save_input;
    set_timeout(Duration::from_millis(30), move || input.focus());
}

pub(super) fn close_actions(state: &State) {
    state.actions_open.set(false);
    // 等内容淡出后再重置模式并把焦点还给主搜索，避免关闭动画里内容跳变。
    let state = state.clone();
    set_timeout(Duration::from_millis(240), move || {
        if state.actions_open.get() {
            return;
        }
        state.actions_mode.set(ActionMode::Main);
        state.actions_query.set(String::new());
        state.actions_selected.set(0);
        state.search.focus();
    });
}

pub(super) fn move_action(state: &State, delta: isize) {
    let len = action_items(state).len();
    if len == 0 {
        return;
    }
    let current = state.actions_selected.get().min(len - 1) as isize;
    let next = (current + delta).clamp(0, len as isize - 1) as usize;
    state.actions_selected.set(next);
}

pub(super) fn action_items(state: &State) -> Vec<ActionItem> {
    if state.source.get() == Source::Snippets {
        let pinned = selected_snippet(state).is_some_and(|snippet| snippet.pinned);
        let mut items = vec![
            ActionItem {
                kind: ActionKind::Paste,
                label: t!("action.paste"),
                shortcut: "enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Copy,
                label: t!("action.copy"),
                shortcut: "mod+enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::PinSnippet,
                label: if pinned {
                    t!("action.unpin")
                } else {
                    t!("action.pin")
                },
                shortcut: "shift+mod+p",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Edit,
                label: t!("action.edit_snippet"),
                shortcut: "mod+e",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::DuplicateSnippet,
                label: t!("action.duplicate_snippet"),
                shortcut: "mod+d",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::NewSnippet,
                label: t!("action.new_snippet"),
                shortcut: "mod+n",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Delete,
                label: t!("action.delete"),
                shortcut: "ctrl+x",
                destructive: true,
            },
        ];
        let query = state.actions_query.get().trim().to_lowercase();
        if !query.is_empty() {
            items.retain(|item| item.label.to_lowercase().contains(&query));
        }
        return items;
    }

    let pin_label = match selected_clip(state) {
        Some(clip) if clip.pinned => t!("action.unpin"),
        _ => t!("action.pin"),
    };

    let editable = matches!(
        selected_clip(state).map(|clip| clip.kind),
        Some(ClipKind::Text) | Some(ClipKind::Link)
    );

    let mut items = match state.actions_mode.get() {
        ActionMode::Range => delete_ranges()
            .into_iter()
            .map(|(seconds, label)| ActionItem {
                kind: ActionKind::DeleteRange(seconds),
                label,
                shortcut: "",
                destructive: true,
            })
            .collect::<Vec<_>>(),
        ActionMode::ConfirmAll => vec![
            ActionItem {
                kind: ActionKind::ConfirmDeleteAll,
                label: t!("action.clear_all_confirm"),
                shortcut: "enter",
                destructive: true,
            },
            ActionItem {
                kind: ActionKind::Back,
                label: t!("editor.cancel"),
                shortcut: "escape",
                destructive: false,
            },
        ],
        ActionMode::SaveFile => vec![
            ActionItem {
                kind: ActionKind::SaveNow,
                label: t!("editor.save"),
                shortcut: "enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Back,
                label: t!("editor.cancel"),
                shortcut: "escape",
                destructive: false,
            },
        ],
        ActionMode::Main => vec![
            ActionItem {
                kind: ActionKind::Paste,
                label: t!("action.paste"),
                shortcut: "enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Copy,
                label: t!("action.copy"),
                shortcut: "mod+enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::PastePlain,
                label: t!("action.paste_plain"),
                shortcut: "shift+enter",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Edit,
                label: t!("action.edit"),
                shortcut: "mod+e",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Pin,
                label: pin_label.into(),
                shortcut: "shift+mod+p",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::SaveFile,
                label: t!("action.save_file"),
                shortcut: "alt+shift+mod+s",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::SaveSnippet,
                label: t!("action.save_snippet"),
                shortcut: "mod+s",
                destructive: false,
            },
            ActionItem {
                kind: ActionKind::Delete,
                label: t!("action.delete"),
                shortcut: "ctrl+x",
                destructive: true,
            },
            ActionItem {
                kind: ActionKind::DeleteEntries,
                label: t!("action.delete_recent"),
                shortcut: "shift+mod+x",
                destructive: true,
            },
            ActionItem {
                kind: ActionKind::DeleteAll,
                label: t!("action.clear_all"),
                shortcut: "ctrl+shift+x",
                destructive: true,
            },
        ],
    };

    if state.actions_mode.get() == ActionMode::Range {
        items.push(ActionItem {
            kind: ActionKind::Back,
            label: t!("action.back"),
            shortcut: "escape",
            destructive: false,
        });
    }

    if !editable {
        items.retain(|item| item.kind != ActionKind::Edit);
    }

    if state.actions_mode.get() == ActionMode::Main {
        let kind = selected_clip(state).map(|clip| clip.kind);
        if matches!(kind, Some(ClipKind::Link) | Some(ClipKind::File)) {
            items.insert(
                2,
                ActionItem {
                    kind: ActionKind::Open,
                    label: if kind == Some(ClipKind::Link) {
                        t!("action.open_link")
                    } else {
                        t!("action.open_file")
                    },
                    shortcut: "mod+o",
                    destructive: false,
                },
            );
        }
        if kind == Some(ClipKind::File) {
            items.insert(
                3,
                ActionItem {
                    kind: ActionKind::Reveal,
                    label: t!("action.reveal"),
                    shortcut: "mod+shift+o",
                    destructive: false,
                },
            );
        }
    }

    let query = state.actions_query.get().trim().to_lowercase();
    if !query.is_empty() {
        items.retain(|item| item.label.to_lowercase().contains(&query));
    }
    items
}

pub(super) fn run_action(state: &State, store: Option<&Store>, kind: ActionKind) {
    match kind {
        ActionKind::Paste => {
            state.actions_open.set(false);
            let plain = prefer_plain(store);
            activate_selected(state, store, true, plain);
        }
        ActionKind::PastePlain => {
            state.actions_open.set(false);
            activate_selected(state, store, true, true);
        }
        ActionKind::Copy => {
            state.actions_open.set(false);
            activate_selected(state, store, false, false);
        }
        ActionKind::Edit => {
            if state.source.get() == Source::Snippets {
                if let Some(snippet) = selected_snippet(state) {
                    state.actions_open.set(false);
                    start_snippet_editor(state, Some(snippet.as_ref().clone()), None);
                }
                return;
            }
            if let Some(clip) = selected_clip(state) {
                if matches!(clip.kind, ClipKind::Text | ClipKind::Link) {
                    state.actions_open.set(false);
                    start_clip_editor(state, &clip);
                }
            }
        }
        ActionKind::SaveFile => {
            if let Some(clip) = selected_clip(state) {
                if save_target(&clip).is_some() {
                    enter_save_mode(state);
                }
            }
        }
        ActionKind::SaveNow => save_now(state),
        ActionKind::Open => {
            open_selected(state);
            close_actions(state);
        }
        ActionKind::Reveal => {
            reveal_selected(state);
            close_actions(state);
        }
        ActionKind::Pin => {
            toggle_pin(state, store);
            close_actions(state);
        }
        ActionKind::Delete => {
            delete_selected(state, store);
            close_actions(state);
        }
        ActionKind::SaveSnippet => {
            let content = selected_clip(state)
                .and_then(|clip| clip.content.clone())
                .unwrap_or_default();
            close_actions(state);
            start_snippet_editor(state, None, Some(content));
        }
        ActionKind::NewSnippet => {
            close_actions(state);
            start_snippet_editor(state, None, None);
        }
        ActionKind::PinSnippet => {
            toggle_snippet_pin(state, store);
            close_actions(state);
        }
        ActionKind::DuplicateSnippet => {
            duplicate_snippet(state, store);
            close_actions(state);
        }
        ActionKind::DeleteEntries => enter_action_mode(state, ActionMode::Range),
        ActionKind::DeleteAll => enter_action_mode(state, ActionMode::ConfirmAll),
        ActionKind::Back => {
            if state.actions_mode.get() == ActionMode::SaveFile {
                close_actions(state);
            } else {
                enter_action_mode(state, ActionMode::Main);
            }
        }
        ActionKind::DeleteRange(seconds) => {
            let Some(store) = store else {
                return;
            };
            let cutoff = now_secs() - seconds;
            match store.delete_since(cutoff) {
                Ok(count) => {
                    crate::history::bump();
                    reload(state, store);
                    let next = state.rows.with(|rows| default_selection(rows));
                    select_and_reveal(state, next);
                    close_actions(state);
                    flash(
                        state,
                        t!(
                            "flash.deleted_recent",
                            range = range_label(seconds),
                            count = count
                        ),
                    );
                }
                Err(e) => log::error!("delete since: {e}"),
            }
        }
        ActionKind::ConfirmDeleteAll => {
            let Some(store) = store else {
                return;
            };
            match store.clear_history() {
                Ok(count) => {
                    crate::history::bump();
                    reload(state, store);
                    let next = state.rows.with(|rows| default_selection(rows));
                    select_and_reveal(state, next);
                    close_actions(state);
                    flash(state, t!("flash.cleared", count = count));
                }
                Err(e) => log::error!("clear history: {e}"),
            }
        }
    }
}

pub(super) fn actions_overlay(state: State) -> impl IntoElement {
    dynamic(move || {
        if state.actions_open.get() {
            actions_overlay_inner(state.clone()).into_element()
        } else {
            view().into_element()
        }
    })
}

fn actions_overlay_inner(state: State) -> View {
    let items = action_items(&state);
    let selected = state.actions_selected.get().min(items.len().saturating_sub(1));

    let mut list = view().flex_col().p_2().overflow_hidden();
    if items.is_empty() {
        list = list.child(
            text(t!("panel.no_actions"))
                .p_3()
                .text_size(px(12.0))
                .text_color(theme::muted_fg()),
        );
    }
    for (index, item) in items.into_iter().enumerate() {
        list = list.child(action_row(state.clone(), item, index == selected));
    }

    let save_mode = state.actions_mode.get() == ActionMode::SaveFile;
    let body = if save_mode {
        let path = state.save_path;
        let input_ref = state.save_input;
        let escape_state = state.clone();
        view()
            .flex_col()
            .p_3()
            .gap_2()
            .child(
                text(t!("panel.save_to"))
                    .text_size(px(11.0))
                    .text_color(theme::muted_fg()),
            )
            .child(
                input()
                    .element_ref(&input_ref)
                    .value(path)
                    .on_change(move |value: &str| path.set(value.to_string()))
                    .on_key_press(move |key: &str| {
                        if key == "Escape" {
                            close_actions(&escape_state);
                        }
                    })
                    .text_size(px(12.0))
                    .placeholder("~/Downloads/…")
                    .auto_focus(true),
            )
            .child(
                text(t!("panel.save_keys"))
                    .text_size(px(11.0))
                    .text_color(theme::muted_fg()),
            )
    } else {
        list
    };

    let backdrop_state = state.clone();
    let backdrop_menu_state = state.clone();
    let search_ref = state.actions_search;
    let query = state.actions_query;
    let change_state = state.clone();
    let escape_state = state.clone();

    view()
        .absolute()
        .inset(px(0.0))
        .z_index(40)
        .pointer_events(PointerEvents::BoxNone)
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(44.0))
                .bg(theme::bg().opacity(0.01))
                .on_press(move || close_actions(&backdrop_state))
                .on_context_menu(move |_event: &nsh_core::ContextMenuEvent| {
                    close_actions(&backdrop_menu_state)
                }),
        )
        .child(
            view()
                .absolute()
                .bottom(px(52.0))
                .right(px(16.0))
                .w(px(440.0))
                .max_h(px(520.0))
                .z_index(41)
                .flex_col()
                .rounded(px(12.0))
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .shadow_md()
                .overflow_hidden()
                .child(body)
                .child(if save_mode {
                    view()
                } else {
                    view()
                        .px_3()
                        .py_2()
                        .border_t(px(1.0))
                        .border_t_color(theme::border())
                        .child(
                            input()
                                .element_ref(&search_ref)
                                .value(query)
                                .on_change(move |value: &str| {
                                    change_state.actions_query.set(value.to_string());
                                    change_state.actions_selected.set(0);
                                })
                                .on_key_press(move |key: &str| {
                                    if key == "Escape" {
                                        close_actions(&escape_state);
                                    }
                                })
                                .placeholder(t!("panel.search_actions"))
                                .text_size(px(12.0)),
                        )
                }),
        )
}

fn action_row(state: State, item: ActionItem, selected: bool) -> View {
    let store = crate::history::init();
    let kind = item.kind;
    let label = item.label;
    let shortcut = item.shortcut;
    let destructive = item.destructive;

    let mut row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(move || {
            if selected {
                theme::accent()
            } else {
                theme::card()
            }
        })
        .on_press(move || {
            let store = store.clone();
            run_action(&state, store.as_deref(), kind);
        })
        .child(
            text(label)
                .text_size(px(13.0))
                .text_color(if destructive {
                    theme::danger()
                } else {
                    theme::fg()
                }),
        );
    if !shortcut.is_empty() {
        row = row.child(
            text(key_label(shortcut))
                .text_size(px(11.0))
                .text_color(theme::muted_fg()),
        );
    }
    row
}

pub(super) fn prefer_plain(store: Option<&Store>) -> bool {
    store
        .map(|store| crate::settings::read_bool(store, SETTING_PLAIN_PASTE, false))
        .unwrap_or(false)
}

pub(super) fn activate_selected(
    state: &State,
    store: Option<&Store>,
    paste: bool,
    plain: bool,
) {
    if state.source.get() == Source::Snippets {
        activate_snippet(state, store, paste, plain);
        return;
    }
    let Some(clip) = selected_clip(state) else {
        return;
    };
    let ok = match clip.kind {
        ClipKind::Text | ClipKind::Link => match &clip.content {
            Some(text) => {
                #[cfg(target_os = "macos")]
                {
                    let formats = if plain {
                        Vec::new()
                    } else {
                        store
                            .and_then(|store| store.formats_for(clip.id).ok())
                            .unwrap_or_default()
                    };
                    if formats.is_empty() {
                        let _ = set_clipboard_text(text.clone());
                    } else {
                        crate::clipboard::write_text_formats(text, &formats);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = set_clipboard_text(text.clone());
                true
            }
            None => false,
        },
        ClipKind::Image => match &clip.image_path {
            Some(path) => {
                #[cfg(target_os = "macos")]
                {
                    crate::clipboard::write_image_file(path)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    match std::fs::read(path) {
                        Ok(bytes) => {
                            let data = format!("data:image/png;base64,{}", BASE64.encode(bytes));
                            set_clipboard_image(data);
                            true
                        }
                        Err(e) => {
                            log::error!("read image {path}: {e}");
                            false
                        }
                    }
                }
            }
            None => false,
        },
        ClipKind::File => {
            #[cfg(target_os = "macos")]
            {
                crate::clipboard::write_files(&clip.file_uris)
            }
            #[cfg(not(target_os = "macos"))]
            {
                false
            }
        }
    };
    if !ok {
        return;
    }

    // 设置里关掉「自动粘回」时，回车等同于仅复制。
    let auto_paste = store
        .map(|store| crate::settings::read_bool(store, SETTING_AUTO_PASTE, true))
        .unwrap_or(true);
    let paste = paste && auto_paste;

    // 写回剪贴板的可能是截断后的文本；自身写入的指纹要按写进去的内容算。
    let written_hash = match clip.kind {
        ClipKind::Text | ClipKind::Link => clip
            .content
            .as_deref()
            .map(hash_text)
            .unwrap_or_else(|| clip.hash.clone()),
        _ => clip.hash.clone(),
    };
    if let Some(store) = store {
        store.mark_self_write(written_hash);
        let _ = store.touch_usage(clip.id, now_secs());
        crate::history::bump();
    }

    if paste {
        #[cfg(target_os = "macos")]
        {
            if crate::paste::is_trusted() {
                crate::hide_panel();
                crate::paste::paste_after_hide();
            } else {
                crate::paste::prompt_trust_once();
                flash(state, t!("flash.copied_no_paste"));
            }
            return;
        }
    }

    crate::hide_panel();
    flash(state, t!("flash.copied"));
}

fn activate_snippet(state: &State, store: Option<&Store>, paste: bool, plain: bool) {
    let Some(snippet) = selected_snippet(state) else {
        return;
    };
    let text = crate::snippet_text::expand(&snippet.content);
    if plain {
        let _ = set_clipboard_text(text.clone());
    } else {
        // 片段按 Markdown 写：粘出富文本，⇧↵ 粘源码。
        let html = ::markdown::to_html(&absolute_image_paths(&text));
        let mut item = ClipboardItem::default();
        item.text = text.clone();
        item.html = Some(html);
        let _ = set_clipboard_item(item);
    }

    let auto_paste = store
        .map(|store| crate::settings::read_bool(store, SETTING_AUTO_PASTE, true))
        .unwrap_or(true);
    if let Some(store) = store {
        store.mark_self_write(hash_text(&text));
        let _ = store.touch_snippet(snippet.id, now_secs());
        crate::history::bump();
    }

    if paste && auto_paste {
        #[cfg(target_os = "macos")]
        {
            if crate::paste::is_trusted() {
                crate::hide_panel();
                crate::paste::paste_after_hide();
            } else {
                crate::paste::prompt_trust_once();
                flash(state, t!("flash.copied_no_paste"));
            }
            return;
        }
    }

    crate::hide_panel();
    flash(state, t!("flash.copied"));
}

pub(super) fn toggle_pin(state: &State, store: Option<&Store>) {
    let Some(clip) = selected_clip(state) else {
        return;
    };
    let Some(store) = store else { return };
    if let Err(e) = store.set_pinned(clip.id, !clip.pinned) {
        log::error!("pin {}: {e}", clip.id);
        return;
    }
    crate::history::bump();
    reload(state, store);
    flash(
        state,
        if clip.pinned {
            t!("flash.unpinned")
        } else {
            t!("flash.pinned")
        },
    );
}

pub(super) fn toggle_snippet_pin(state: &State, store: Option<&Store>) {
    let Some(snippet) = selected_snippet(state) else {
        return;
    };
    let Some(store) = store else { return };
    if let Err(e) = store.set_snippet_pinned(snippet.id, !snippet.pinned) {
        log::error!("pin snippet {}: {e}", snippet.id);
        return;
    }
    crate::history::bump();
    reload(state, store);
    flash(
        state,
        if snippet.pinned {
            t!("flash.unpinned")
        } else {
            t!("flash.pinned")
        },
    );
}

pub(super) fn duplicate_snippet(state: &State, store: Option<&Store>) {
    let Some(snippet) = selected_snippet(state) else {
        return;
    };
    let Some(store) = store else { return };
    let name = format!("{} {}", snippet.name, t!("snippet.copy_suffix"));
    let Ok(id) = store.create_snippet(&name, &snippet.content, &snippet.keyword, now_secs()) else {
        return;
    };
    crate::history::bump();
    reload(state, store);
    let copy = state
        .snippets
        .with(|list| list.iter().find(|item| item.id == id).cloned());
    if let Some(copy) = copy {
        start_snippet_editor(state, Some(copy.as_ref().clone()), None);
    }
}

pub(super) fn delete_selected(state: &State, store: Option<&Store>) {
    if state.source.get() == Source::Snippets {
        let Some(snippet) = selected_snippet(state) else {
            return;
        };
        let Some(store) = store else { return };
        let previous_rows = state.rows.get();
        if let Err(e) = store.delete_snippet(snippet.id) {
            log::error!("delete snippet {}: {e}", snippet.id);
            return;
        }
        cleanup_snippet_images(store, &snippet.content, "");
        crate::history::bump();
        reload(state, store);
        let (next, jump_to_top) =
            state.rows.with(|rows| selection_after_delete(&previous_rows, rows, snippet.id));
        set_selected(state, next);
        if jump_to_top {
            if let Some(id) = next {
                reveal_row(state, id);
            }
        }
        flash(state, t!("flash.deleted"));
        return;
    }
    let Some(clip) = selected_clip(state) else {
        return;
    };
    let Some(store) = store else { return };
    let previous_rows = state.rows.get();
    if let Err(e) = store.delete(clip.id) {
        log::error!("delete {}: {e}", clip.id);
        return;
    }
    crate::history::bump();
    reload(state, store);
    let (next, jump_to_top) =
        state.rows.with(|rows| selection_after_delete(&previous_rows, rows, clip.id));
    set_selected(state, next);
    // 只有删掉最后一条、选中项跳到列表另一端时才滚动；其余删除不动滚动位置。
    if jump_to_top {
        scroll_sidebar_to_top();
    }
    flash(state, t!("flash.deleted"));
}

fn safe_name(preview: &str) -> String {
    let cleaned: String = preview
        .chars()
        .map(|c| {
            if matches!(c, '/' | ':' | '\\' | '\n' | '\r' | '\t') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let mut name: String = cleaned.trim().chars().take(60).collect();
    if name.is_empty() {
        name = "clipboard".into();
    }
    name
}

enum SaveData {
    Bytes(Vec<u8>),
    Copy(PathBuf),
}

/// 语言无关的保存文件名时间戳。
fn stamp(secs: i64) -> String {
    Timestamp::from_second(secs)
        .map(|ts| {
            ts.to_zoned(TimeZone::system())
                .strftime("%Y%m%d-%H%M%S")
                .to_string()
        })
        .unwrap_or_else(|_| "clip".to_string())
}

fn default_save_path(name: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) => format!("{home}/Downloads/{name}"),
        Err(_) => name.to_string(),
    }
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        if let Some(rest) = path.strip_prefix("~/") {
            return PathBuf::from(home).join(rest);
        }
        if path == "~" {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(path)
}

fn open_selected(state: &State) {
    let Some(clip) = selected_clip(state) else {
        return;
    };
    match clip.kind {
        ClipKind::Link => {
            if let Some(url) = &clip.content {
                let _ = open_url(url.trim());
            }
        }
        ClipKind::File => {
            if let Some(path) = clip.file_uris.first() {
                let _ = nsh_core::element::open_path(path);
            }
        }
        _ => flash(state, t!("flash.cannot_open")),
    }
}

fn reveal_selected(state: &State) {
    let Some(clip) = selected_clip(state) else {
        return;
    };
    if clip.kind == ClipKind::File {
        if let Some(path) = clip.file_uris.first() {
            let _ = nsh_core::element::reveal_path(path);
        }
    } else {
        flash(state, t!("flash.reveal_files_only"));
    }
}

fn save_target(clip: &Clip) -> Option<(String, SaveData)> {
    match clip.kind {
        ClipKind::Text | ClipKind::Link => {
            let content = clip.content.clone().unwrap_or_default();
            Some((
                format!("{}.txt", safe_name(&clip.preview)),
                SaveData::Bytes(content.into_bytes()),
            ))
        }
        ClipKind::Image => {
            let path = clip.image_path.as_deref()?;
            let bytes = std::fs::read(path).ok()?;
            Some((
                format!("podnook-{}.png", stamp(clip.created_at)),
                SaveData::Bytes(bytes),
            ))
        }
        ClipKind::File => {
            let path = clip.file_uris.first()?;
            let source = PathBuf::from(path);
            let name = source
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| "file".to_string());
            Some((name, SaveData::Copy(source)))
        }
    }
}

pub(super) fn save_now(state: &State) {
    let Some(clip) = selected_clip(state) else {
        return;
    };
    let Some((_, data)) = save_target(&clip) else {
        flash(state, t!("flash.cannot_save"));
        return;
    };
    let raw = state.save_path.get();
    let path = expand_tilde(raw.trim());
    if path.as_os_str().is_empty() {
        flash(state, t!("flash.empty_path"));
        return;
    }
    let result = match data {
        SaveData::Bytes(bytes) => std::fs::write(&path, bytes),
        SaveData::Copy(source) => std::fs::copy(&source, &path).map(|_| ()),
    };
    match result {
        Ok(()) => {
            close_actions(state);
            flash(state, t!("flash.saved_to", path = path.display()));
        }
        Err(e) => {
            log::error!("save clip to {}: {e}", path.display());
            flash(state, t!("flash.save_failed"));
        }
    }
}
