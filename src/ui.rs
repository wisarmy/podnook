//! 主浮动面板的状态组装、顶栏搜索筛选与底栏入口。
//!
//! 信息架构沿用 Raycast Clipboard History：顶部搜索 + 类型筛选，左侧
//! Pinned / Today / 更早 分组虚拟列表，右侧预览与元信息，底部操作栏。

use std::sync::Arc;
use std::time::Duration;

use nsh_base::input;
use nsh_core::element::{LinkedSignal, Percentage, linked_signal};
use nsh_core::prelude::*;
use nsh_core::{MacOsBackdrop, MacOsBackdropBlending, PressEvent};
use podnook_core::{Clip, ClipKind, Snippet};

use crate::theme;

mod actions;
mod keys;
mod markdown;
mod preview;
mod query;
mod settings;
mod sidebar;

pub use settings::{set_settings_visible, settings};

use self::actions::{actions_overlay, close_actions, enter_action_mode};
use self::keys::{bind_keys, bind_snippet_editor_keys};
use self::markdown::SnippetEditorState;
use self::preview::{clip_form, preview_pane, snippet_form_view};
use self::query::{
    build_rows, default_selection, load_clips, load_snippets, row_index_of, sync_if_stale,
    visible_ids,
};
use self::sidebar::sidebar;

thread_local! {
    /// 搜索框的 ref：面板每次呼出时把键盘焦点放进去。
    static SEARCH: std::cell::RefCell<Option<ElementRef>> = const { std::cell::RefCell::new(None) };
    /// 面板的界面状态，用于呼出时重置搜索与选中项。
    static STATE: std::cell::RefCell<Option<State>> = const { std::cell::RefCell::new(None) };
    /// 面板当前是否可见：隐藏期间停掉后台轮询定时器。
    static PANEL_VISIBLE: std::cell::RefCell<Option<Signal<bool>>> = const { std::cell::RefCell::new(None) };
    /// 历史列表的虚拟列表容器：用于滚动回顶部或把选中索引滚入视野。
    static SIDEBAR: std::cell::RefCell<Option<ElementRef>> = const { std::cell::RefCell::new(None) };
    /// 虚拟列表当前可见的首尾行索引。
    static SIDEBAR_VIEWABLE: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
    /// 下次呼出是否回到默认选中：只有 Esc 收起时才重置，点别处消失则保留。
    static RESET_ON_SHOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 通知主面板可见性，隐藏后自动停止历史版本号轮询。
pub fn set_panel_visible(visible: bool) {
    PANEL_VISIBLE.with(|slot| {
        if let Some(sig) = *slot.borrow() {
            sig.try_set(visible);
        }
    });
}

pub(super) fn record_sidebar(scroll_ref: ElementRef) {
    SIDEBAR.with(|slot| *slot.borrow_mut() = Some(scroll_ref));
}

pub(super) fn record_sidebar_viewable(viewable: Option<(usize, usize)>) {
    SIDEBAR_VIEWABLE.with(|cell| cell.set(viewable));
}

pub(super) fn set_selected(state: &State, id: Option<i64>) {
    state.selected_hint.replace(id);
    let resolved = match id {
        Some(id) => Some(id),
        None => state.rows.with_untracked(|rows| default_selection(rows)),
    };
    state.selected_hint.replace(resolved);
    state.selected.set(resolved);
}

/// 选中某条并按虚拟列表索引把它滚进视野。
pub(super) fn select_and_reveal(state: &State, id: Option<i64>) {
    set_selected(state, id);
    if let Some(id) = state.selected.get_untracked() {
        reveal_row(state, id);
    }
}

/// 把列表滚到最顶部（分组标题也露出来），而不是只把首行对齐到可视区。
pub(super) fn scroll_sidebar_to_top() {
    set_timeout(Duration::from_millis(0), || {
        SIDEBAR.with(|slot| {
            if let Some(scroll) = slot.borrow().as_ref() {
                scroll.scroll_to_offset(px(0.0), true);
            }
        });
    });
}

/// 把目标条目所在虚拟列表行滚进视野：已在视野中间时不跳动，首条回到列表顶端露出分组头。
pub(super) fn reveal_row(state: &State, id: i64) {
    let (index, is_first_item) = state.rows.with_untracked(|rows| {
        let index = row_index_of(rows, id);
        let is_first = visible_ids(rows).first().copied() == Some(id);
        (index, is_first)
    });
    let Some(index) = index else {
        return;
    };
    set_timeout(Duration::from_millis(0), move || {
        SIDEBAR.with(|slot| {
            let Some(scroll) = slot.borrow().as_ref().copied() else {
                return;
            };
            if is_first_item && index <= 1 {
                scroll.scroll_to_offset(px(0.0), false);
                return;
            }
            match SIDEBAR_VIEWABLE.with(|cell| cell.get()) {
                Some((first, last)) => {
                    if index <= first {
                        scroll.scroll_to_index(index as u32, Percentage(0.0), px(8.0), false);
                    } else if index >= last {
                        scroll.scroll_to_index(index as u32, Percentage(1.0), px(-8.0), false);
                    }
                }
                None => {
                    scroll.scroll_to_index(index as u32, Percentage(0.5), px(0.0), false);
                }
            }
        });
    });
}

/// Esc 收起面板：下次呼出清空搜索并回到最新一条。
pub fn reset_on_next_show() {
    RESET_ON_SHOW.with(|flag| flag.set(true));
}

/// 面板每次呼出：Esc 收起时清空搜索、回到最新一条；点别处消失则保留上次的选择。
pub fn prepare_for_show() {
    let reset = RESET_ON_SHOW.with(|flag| flag.replace(false));
    let store = crate::history::init();
    STATE.with(|slot| {
        if let Some(state) = slot.borrow().as_ref() {
            if let Some(store) = store.as_deref() {
                sync_if_stale(state, store);
            }
            // ⌘⇧V 的语义是打开剪贴板历史：除非正在编辑片段，否则每次都回到历史。
            if !state.snippet_editor.is_open() && state.source.get_untracked() != Source::History {
                switch_source(state, Source::History);
            }
            if reset {
                state.query.set(String::new());
                select_and_reveal(state, None);
            }
            state.actions_open.set(false);
            state.actions_mode.set(ActionMode::Main);
            state.actions_query.set(String::new());
            state.actions_selected.set(0);
        }
    });
    SEARCH.with(|search| {
        if let Some(search) = search.borrow().as_ref() {
            search.focus();
        }
    });
}

#[derive(Clone)]
pub(super) struct State {
    pub(super) clips: Signal<Vec<Arc<Clip>>>,
    pub(super) snippets: Signal<Vec<Arc<Snippet>>>,
    pub(super) source: Signal<Source>,
    pub(super) edit_clip: Signal<Option<i64>>,
    pub(super) edit_content: Signal<String>,
    pub(super) snippet_editor: SnippetEditorState,
    pub(super) query: Signal<String>,
    pub(super) filter: Signal<Option<ClipKind>>,
    pub(super) selected: LinkedSignal<Option<i64>>,
    pub(super) selected_hint: Stored<Option<i64>>,
    pub(super) flash: Signal<Option<String>>,
    pub(super) flash_seq: Stored<u64>,
    pub(super) last_gen: Stored<u64>,
    pub(super) search: ElementRef,
    pub(super) rows: Memo<Vec<Row>>,
    pub(super) actions_open: Signal<bool>,
    pub(super) actions_mode: Signal<ActionMode>,
    pub(super) actions_query: Signal<String>,
    pub(super) actions_selected: Signal<usize>,
    pub(super) actions_search: ElementRef,
    pub(super) save_path: Signal<String>,
    pub(super) save_input: ElementRef,
}

#[derive(Clone, PartialEq)]
pub(super) enum Row {
    Section(String),
    Clip(Arc<Clip>),
    Snippet(Arc<Snippet>),
}

/// 面板当前浏览的来源。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    History,
    Snippets,
}

/// 来源的切换顺序：以后加新来源就加在这里。
const SOURCES: &[Source] = &[Source::History, Source::Snippets];

pub(super) fn next_source(current: Source) -> Source {
    let index = SOURCES
        .iter()
        .position(|source| *source == current)
        .unwrap_or(0);
    SOURCES[(index + 1) % SOURCES.len()]
}

pub(super) fn switch_source(state: &State, source: Source) {
    if state.source.get() == source {
        return;
    }
    if state.snippet_editor.is_open() || state.edit_clip.get().is_some() {
        return;
    }
    batch(|| {
        state.selected_hint.replace(None);
        state.actions_open.set(false);
        state.source.set(source);
        state.query.set(String::new());
        state.filter.set(None);
    });
}

pub(super) fn flash(state: &State, message: impl Into<String>) {
    let seq = state.flash_seq.with(|s| {
        *s += 1;
        *s
    });
    state.flash.set(Some(message.into()));
    let flash_sig = state.flash;
    let seq_store = state.flash_seq;
    set_timeout(Duration::from_millis(2000), move || {
        if seq_store.try_with(|s| *s == seq).unwrap_or(false) {
            flash_sig.try_set(None);
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionMode {
    Main,
    Range,
    ConfirmAll,
    SaveFile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionKind {
    Paste,
    Copy,
    Edit,
    Pin,
    SaveFile,
    SaveNow,
    Open,
    Reveal,
    Delete,
    DeleteEntries,
    DeleteAll,
    DeleteRange(i64),
    Back,
    ConfirmDeleteAll,
    SaveSnippet,
    NewSnippet,
    PinSnippet,
    DuplicateSnippet,
    PastePlain,
}

#[derive(Clone)]
pub(super) struct ActionItem {
    pub(super) kind: ActionKind,
    pub(super) label: String,
    pub(super) shortcut: &'static str,
    pub(super) destructive: bool,
}

/// 整个应用的骨架。
pub fn shell() -> impl IntoElement {
    let store = crate::history::init();
    let (initial_clips, initial_snippets) = match store.as_deref() {
        Some(store) => (load_clips(store), load_snippets(store)),
        None => (Vec::new(), Vec::new()),
    };
    let initial_gen = crate::history::generation();

    let clips = signal(initial_clips);
    let snippets = signal(initial_snippets);
    let source = signal(Source::History);
    let query = signal(String::new());
    let filter = signal(None::<ClipKind>);
    let flash = signal(None::<String>);
    let rows = computed(move || {
        let src = source.get();
        let q = query.get();
        let f = filter.get();
        clips.with(|c| snippets.with(|s| build_rows(c, s, src, &q, f)))
    });
    let selected_hint = stored(None::<i64>);
    // 随列表增删、搜索与筛选自动派生有效选中项，同时允许方向键或点击覆盖。
    let selected = linked_signal(move || {
        rows.with(|rows| {
            let ids = visible_ids(rows);
            let next = match selected_hint.get() {
                None => default_selection(rows),
                Some(id) if !ids.contains(&id) => ids.first().copied(),
                Some(id) => Some(id),
            };
            selected_hint.replace(next);
            next
        })
    });

    let panel_visible = signal(true);
    PANEL_VISIBLE.with(|slot| *slot.borrow_mut() = Some(panel_visible));

    let search = element_ref();
    let actions_search = element_ref();
    let save_input = element_ref();
    SEARCH.with(|slot| *slot.borrow_mut() = Some(search));
    let state = State {
        clips,
        snippets,
        source,
        edit_clip: signal(None::<i64>),
        edit_content: signal(String::new()),
        snippet_editor: SnippetEditorState::new(),
        query,
        filter,
        selected,
        selected_hint,
        flash,
        flash_seq: stored(0u64),
        last_gen: stored(initial_gen),
        search,
        rows,
        actions_open: signal(false),
        actions_mode: signal(ActionMode::Main),
        actions_query: signal(String::new()),
        actions_selected: signal(0usize),
        actions_search,
        save_path: signal(String::new()),
        save_input,
    };
    STATE.with(|slot| *slot.borrow_mut() = Some(state.clone()));

    // 仅在面板处于可见态时监听后台捕获线程的 generation 变化；面板收起后零定时器唤醒。
    let refresh = state.clone();
    let refresh_store = store.clone();
    effect(move || {
        if !panel_visible.get() {
            return;
        }
        let Some(store) = refresh_store.clone() else {
            return;
        };
        let state_now = refresh.clone();
        let store_now = store.clone();
        set_timeout(Duration::from_millis(0), move || {
            sync_if_stale(&state_now, store_now.as_ref());
        });
        let state_tick = refresh.clone();
        set_interval(Duration::from_millis(250), move || {
            sync_if_stale(&state_tick, store.as_ref());
        });
    });

    on_key("mod+,", |_| crate::open_settings());
    let key_state = state.clone();
    let key_store = store.clone();
    effect(move || {
        // 打开片段编辑器时卸载列表快捷键，把方向键与 Markdown 快捷键完整交还给编辑器。
        if key_state.snippet_editor.is_open() {
            let _ = key_state.snippet_editor.focus_gen.get();
            let _ = key_state.snippet_editor.placeholder_menu.get();
            bind_snippet_editor_keys(&key_state);
        } else {
            bind_keys(&key_state, key_store.clone());
        }
    });
    dynamic(move || shell_view(state.clone()))
}

pub fn glass_backdrop() -> MacOsBackdrop {
    let mut backdrop = MacOsBackdrop::default();
    backdrop.blending = MacOsBackdropBlending::BehindWindow;
    backdrop
}

fn shell_view(state: State) -> impl IntoElement {
    let root = view()
        .flex_1()
        .macos_backdrop(glass_backdrop())
        .bg(theme::glass_bg())
        .text_color(theme::fg())
        .rounded(px(14.0))
        .overflow_hidden();
    if state.snippet_editor.is_open() {
        return root.child(snippet_form_view(state.clone()));
    }
    if state.edit_clip.get().is_some() {
        return root.child(clip_form(state.clone()));
    }
    root.child(header(state.clone()))
        .child(
            view()
                .flex_row()
                .flex_1()
                .child(sidebar(state.clone()))
                .child(preview_pane(state.clone())),
        )
        .child(footer(state.clone()))
        .child(actions_overlay(state.clone()))
}

// ---------------------------------------------------------------- 顶栏

fn header(state: State) -> impl IntoElement {
    dynamic(move || header_inner(state.clone()))
}

fn header_inner(state: State) -> impl IntoElement {
    view()
        .window_drag(true)
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .border_b(px(1.0))
        .border_b_color(theme::border())
        .child(search_box(state.clone()))
        .child(dynamic({
            let state = state.clone();
            move || {
                if state.source.get() == Source::History {
                    filter_bar(state.clone()).into_element()
                } else {
                    view().into_element()
                }
            }
        }))
}

fn search_box(state: State) -> impl IntoElement {
    let query = state.query;
    let search = state.search;
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .rounded(px(8.0))
        .bg(theme::glass_card())
        .border_1()
        .border_color(theme::border())
        .child(
            text("⌕")
                .text_size(px(16.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            input()
                .test_id("main-search")
                .flex_1()
                .element_ref(&search)
                .value(query)
                .on_change(move |value: &str| query.set(value.to_string()))
                .auto_correct(false)
                .placeholder(move || match state.source.get() {
                    Source::History => t!("panel.search"),
                    Source::Snippets => t!("panel.search_snippets"),
                })
                .placeholder_color(rgb(0x8A8178))
                .text_color(theme::fg())
                .text_size(px(14.0))
                // 输入框聚焦时先吃掉 Esc 并失焦；在这里直接处理，
                // 避免要按两次。操作面板打开时 Esc 先关面板。
                .on_key_press({
                    let state = state.clone();
                    move |key: &str| {
                        if key == "Escape" {
                            if state.actions_open.get() {
                                close_actions(&state);
                            } else {
                                reset_on_next_show();
                                crate::hide_panel();
                            }
                        }
                    }
                })
                .auto_focus(true),
        )
}

fn filter_bar(state: State) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(filter_pill(state.clone(), None, t!("filter.all")))
        .child(filter_pill(state.clone(), Some(ClipKind::Text), t!("kind.text")))
        .child(filter_pill(state.clone(), Some(ClipKind::Link), t!("kind.link")))
        .child(filter_pill(state.clone(), Some(ClipKind::Image), t!("kind.image")))
        .child(filter_pill(state, Some(ClipKind::File), t!("kind.file")))
}

fn filter_pill(state: State, kind: Option<ClipKind>, label: String) -> impl IntoElement {
    let filter = state.filter;
    view()
        .on_press(move || filter.set(kind))
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(move || {
            if filter.get() == kind {
                theme::glass_accent()
            } else {
                theme::glass_card()
            }
        })
        .border_1()
        .border_color(theme::border())
        .child(text(label).text_size(px(12.0)).text_color(move || {
            if filter.get() == kind {
                theme::accent_fg()
            } else {
                theme::muted_fg()
            }
        }))
}

// ---------------------------------------------------------------- 底栏

/// 底栏的来源图标：剪贴板。
fn clipboard_icon() -> View {
    view().size(px(14.0)).items_center().justify_center().child(
        view()
            .relative()
            .w(px(11.0))
            .h(px(12.0))
            .rounded(px(2.5))
            .border_1()
            .border_color(theme::muted_fg())
            .child(
                view()
                    .absolute()
                    .top(px(-1.5))
                    .left(px(3.0))
                    .w(px(6.0))
                    .h(px(2.5))
                    .rounded(px(1.0))
                    .bg(theme::muted_fg()),
            ),
    )
}

/// 底栏的来源图标：片段（三条短线）。
fn snippet_icon() -> View {
    view()
        .size(px(14.0))
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .children([
            view()
                .w(px(10.0))
                .h(px(1.5))
                .rounded(px(0.75))
                .bg(theme::muted_fg()),
            view()
                .w(px(10.0))
                .h(px(1.5))
                .rounded(px(0.75))
                .bg(theme::muted_fg()),
            view()
                .w(px(6.0))
                .h(px(1.5))
                .rounded(px(0.75))
                .bg(theme::muted_fg()),
        ])
}

fn footer(state: State) -> impl IntoElement {
    let state = state.clone();
    dynamic(move || footer_inner(state.clone()))
}

fn footer_inner(state: State) -> impl IntoElement {
    let total = match state.source.get() {
        Source::History => state.clips.with(|c| c.len()),
        Source::Snippets => state.snippets.with(|s| s.len()),
    };
    let visible = state.rows.with(|rows| visible_ids(rows).len());
    let count = if visible == total {
        total.to_string()
    } else {
        format!("{visible} / {total}")
    };
    let mut right = view().flex_row().items_center().gap_4();
    if let Some(message) = state.flash.get() {
        right = right.child(
            text(message)
                .text_size(px(12.0))
                .text_color(theme::primary()),
        );
    }
    right = right.child(actions_button(state.clone()));

    view()
        .flex_row()
        .items_center()
        .justify_between()
        .px_4()
        .py_2()
        .border_t(px(1.0))
        .border_t_color(theme::border())
        .child(source_toggle(state.clone(), count))
        .child(right)
}

/// 底栏唯一的来源按钮：图标 + 当前来源 + 计数，点击循环切换。
fn source_toggle(state: State, count: String) -> impl IntoElement {
    let next_state = state.clone();
    let label = match state.source.get() {
        Source::History => t!("source.history"),
        Source::Snippets => t!("source.snippets"),
    };
    view()
        .test_id("source-toggle")
        .on_press(move |_event: &PressEvent| {
            switch_source(&next_state, next_source(next_state.source.get()))
        })
        .cursor_pointer()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .child(match state.source.get() {
            Source::History => clipboard_icon().into_element(),
            Source::Snippets => snippet_icon().into_element(),
        })
        .child(
            text(label)
                .text_size(px(12.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            text("·")
                .text_size(px(10.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            text(count)
                .text_size(px(11.0))
                .text_color(theme::muted_fg().opacity(0.7)),
        )
}

fn actions_button(state: State) -> impl IntoElement {
    view()
        .test_id("actions-button")
        .on_press(move || {
            if state.actions_open.get() {
                close_actions(&state);
            } else {
                enter_action_mode(&state, ActionMode::Main);
            }
        })
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .rounded(px(6.0))
        .bg(theme::glass_card())
        .border_1()
        .border_color(theme::border())
        .child(
            text(t!("panel.actions"))
                .text_size(px(12.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            text(key_label("mod+k"))
                .text_size(px(11.0))
                .text_color(theme::muted_fg()),
        )
}
