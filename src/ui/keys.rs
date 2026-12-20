//! 面板键盘快捷键与列表/筛选导航。

use std::sync::Arc;

use nsh_core::keymap::When;
use nsh_core::prelude::*;
use podnook_core::ClipKind;
use podnook_core::db::Store;

use super::actions::{
    action_items, activate_selected, close_actions, delete_selected, duplicate_snippet,
    enter_action_mode, enter_save_mode, move_action, prefer_plain, run_action, save_now,
    toggle_pin, toggle_snippet_pin,
};
use super::preview::{
    cancel_clip_editor, request_cancel_snippet_editor, save_clip_editor, save_snippet_editor,
    start_clip_editor, start_snippet_editor,
};
use super::query::{selected_clip, selected_snippet, visible_ids};
use super::{
    ActionMode, Source, State, next_source, reset_on_next_show, select_and_reveal, set_selected,
    switch_source,
};

/// 片段编辑页打开时的专属快捷键：仅截获保存、退出、模式切换、链接、查找与占位符选择，
/// 其余按键（方向键、Tab/⇧Tab、⌘B/⌘I/⌘E/⌘Z 等）完整留给编辑器。
pub(super) fn bind_snippet_editor_keys(state: &State) {
    let always = || KeyOptions {
        when: When::Always,
        ..KeyOptions::default()
    };
    let pass = || KeyOptions {
        when: When::Always,
        pass_through: true,
        ..KeyOptions::default()
    };

    let s = state.clone();
    on_key_with("mod+s", always(), move |_| save_snippet_editor(&s));

    let s = state.clone();
    on_key_with("mod+enter", always(), move |_| {
        if s.snippet_editor.placeholder_menu.get() {
            s.snippet_editor.insert_selected_placeholder(None);
            return;
        }
        save_snippet_editor(&s);
    });

    let s = state.clone();
    on_key_with("escape", always(), move |_| request_cancel_snippet_editor(&s));

    let s = state.clone();
    on_key_with("mod+/", always(), move |_| {
        s.snippet_editor.toggle_source_mode();
    });

    let s = state.clone();
    on_key_with("mod+k", always(), move |_| {
        s.snippet_editor.open_link_bar();
    });

    let s = state.clone();
    on_key_with("mod+f", always(), move |_| {
        s.snippet_editor.toggle_source_find();
    });

    let s = state.clone();
    on_key_with("mod+v", pass(), move |_| {
        let _ = s.snippet_editor.try_paste_image_in_source();
    });

    if state.snippet_editor.placeholder_menu.get() {
        let s = state.clone();
        on_key_with("down", always(), move |_| {
            s.snippet_editor.move_placeholder(1);
        });
        let s = state.clone();
        on_key_with("up", always(), move |_| {
            s.snippet_editor.move_placeholder(-1);
        });
        let s = state.clone();
        on_key_with("enter", always(), move |_| {
            s.snippet_editor.insert_selected_placeholder(None);
        });
    }
}

pub(super) fn bind_keys(state: &State, store: Option<Arc<Store>>) {
    // 搜索框一直有焦点，方向键、回车等必须仍然可用。
    let always = || KeyOptions {
        when: When::Always,
        ..KeyOptions::default()
    };

    let s = state.clone();
    on_key_with("down", always(), move |_| {
        if s.actions_open.get() {
            move_action(&s, 1);
        } else {
            move_selection(&s, 1);
        }
    });
    let s = state.clone();
    on_key_with("up", always(), move |_| {
        if s.actions_open.get() {
            move_action(&s, -1);
        } else {
            move_selection(&s, -1);
        }
    });
    let s = state.clone();
    let db = store.clone();
    let enter_options = || KeyOptions {
        when: When::Always,
        pass_through: true,
        ..KeyOptions::default()
    };
    on_key_with("enter", enter_options(), move |_| {
        if s.edit_clip.get().is_some() {
            return;
        }
        if s.actions_open.get() {
            if s.actions_mode.get() == ActionMode::SaveFile {
                save_now(&s);
            } else {
                let items = action_items(&s);
                let index = s.actions_selected.get().min(items.len().saturating_sub(1));
                if let Some(item) = items.get(index).cloned() {
                    let store = crate::history::init();
                    run_action(&s, store.as_deref(), item.kind);
                }
            }
        } else {
            let plain = prefer_plain(db.as_deref());
            activate_selected(&s, db.as_deref(), true, plain);
        }
    });
    let s = state.clone();
    let db = store.clone();
    on_key_with("mod+enter", always(), move |_| {
        if s.edit_clip.get().is_some() {
            save_clip_editor(&s);
            return;
        }
        activate_selected(&s, db.as_deref(), false, false)
    });
    let s = state.clone();
    on_key_with("mod+e", always(), move |_| {
        if s.source.get() == Source::Snippets {
            if let Some(snippet) = selected_snippet(&s) {
                s.actions_open.set(false);
                start_snippet_editor(&s, Some(snippet.as_ref().clone()), None);
            }
            return;
        }
        if let Some(clip) = selected_clip(&s) {
            if matches!(clip.kind, ClipKind::Text | ClipKind::Link) {
                s.actions_open.set(false);
                start_clip_editor(&s, &clip);
            }
        }
    });
    let s = state.clone();
    on_key_with("alt+shift+mod+s", always(), move |_| {
        if s.source.get() == Source::History && selected_clip(&s).is_some() {
            enter_save_mode(&s);
        }
    });
    let s = state.clone();
    let db = store.clone();
    on_key_with("shift+enter", always(), move |_| {
        activate_selected(&s, db.as_deref(), true, true);
    });
    // Raycast 对齐：固定是 ⇧⌘P；⌘. 留给 Append to Clipboard。
    let s = state.clone();
    let db = store.clone();
    on_key_with("shift+mod+p", always(), move |_| {
        if s.source.get() == Source::Snippets {
            toggle_snippet_pin(&s, db.as_deref());
        } else {
            toggle_pin(&s, db.as_deref());
        }
        if s.actions_open.get() {
            close_actions(&s);
        }
    });
    let duplicate = state.clone();
    let duplicate_db = store.clone();
    on_key_with("mod+d", always(), move |_| {
        if duplicate.source.get() == Source::Snippets {
            duplicate_snippet(&duplicate, duplicate_db.as_deref());
        }
    });
    let create = state.clone();
    on_key_with("mod+n", always(), move |_| {
        if create.source.get() == Source::Snippets {
            start_snippet_editor(&create, None, None);
        }
    });
    let s = state.clone();
    on_key_with("mod+p", always(), move |_| {
        if s.source.get() == Source::History {
            cycle_filter(&s);
        }
    });
    // Raycast 对齐：⌃X 删除当前条目。
    let s = state.clone();
    let db = store.clone();
    on_key_with("ctrl+x", always(), move |_| {
        delete_selected(&s, db.as_deref());
        if s.actions_open.get() {
            close_actions(&s);
        }
    });
    // ⇧⌘X 打开「删除最近…」，⌃⇧X 打开「清空全部」确认。
    let s = state.clone();
    on_key_with("shift+mod+x", always(), move |_| {
        if s.source.get() == Source::History {
            enter_action_mode(&s, ActionMode::Range);
        }
    });
    let s = state.clone();
    on_key_with("ctrl+shift+x", always(), move |_| {
        if s.source.get() == Source::History {
            enter_action_mode(&s, ActionMode::ConfirmAll);
        }
    });
    let s = state.clone();
    on_key_with("mod+k", always(), move |_| {
        if s.actions_open.get() {
            close_actions(&s);
        } else {
            enter_action_mode(&s, ActionMode::Main);
        }
    });
    let s = state.clone();
    on_key_with("escape", always(), move |_| {
        if s.edit_clip.get().is_some() {
            cancel_clip_editor(&s);
            return;
        }
        if s.actions_open.get() {
            close_actions(&s);
        } else {
            reset_on_next_show();
            crate::hide_panel();
        }
    });
    // 面板自己的那份：设置窗口没开、主窗口不是 key 时也能用。
    // ⌘S：历史里把选中条目存成片段。
    let save_state = state.clone();
    on_key_with("mod+s", always(), move |_| {
        if save_state.edit_clip.get().is_some() {
            save_clip_editor(&save_state);
        } else if save_state.source.get() == Source::History {
            let content = selected_clip(&save_state)
                .and_then(|clip| clip.content.clone())
                .unwrap_or_default();
            start_snippet_editor(&save_state, None, Some(content));
        }
    });

    let cycle = state.clone();
    on_key_with("shift+tab", always(), move |_| {
        if cycle.edit_clip.get().is_some() {
            return;
        }
        let next = next_source(cycle.source.get());
        switch_source(&cycle, next);
    });

    let source_1 = state.clone();
    on_key_with("mod+1", always(), move |_| {
        switch_source(&source_1, Source::History)
    });
    let source_2 = state.clone();
    on_key_with("mod+2", always(), move |_| {
        switch_source(&source_2, Source::Snippets)
    });
}

fn cycle_filter(state: &State) {
    let next = match state.filter.get() {
        None => Some(ClipKind::Text),
        Some(ClipKind::Text) => Some(ClipKind::Link),
        Some(ClipKind::Link) => Some(ClipKind::Image),
        Some(ClipKind::Image) => Some(ClipKind::File),
        Some(ClipKind::File) => None,
    };
    state.filter.set(next);
}

fn move_selection(state: &State, delta: isize) {
    let ids = state.rows.with(|rows| visible_ids(rows));
    if ids.is_empty() {
        set_selected(state, None);
        return;
    }
    let next = match state.selected.get().and_then(|id| ids.iter().position(|x| *x == id)) {
        Some(current) => (current as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
        None => 0,
    };
    select_and_reveal(state, Some(ids[next]));
}
