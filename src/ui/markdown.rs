//! Snippets Markdown 编辑器与 Markdown 预览组件。
//!
//! 编辑态主模式为基于 `nsh_base::rich_editor` 的所见即所得（WYSIWYG），
//! 支持 `⌘/` 切换到带 Markdown 语法高亮的 `nsh_base::editor` 源码模式；
//! 两者通过 `MarkdownFormat` 双向同步，底层始终持久化纯 Markdown。
//! 预览态基于 `nsh_base::text_view`，展开并高亮 `{date}` / `{time}` 等占位符。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use nsh_base::editor::{
    Editor, EditorApi, EditorCommand, EditorSearch, EditorSearchResult, EditorStyles, editor,
};
use nsh_base::input;
use nsh_base::rich_editor::commands::CommandRegistry;
use nsh_base::rich_editor::extensions::{ExtensionManager, kit, markdown as rich_md};
use nsh_base::rich_editor::formats::{DocFormat, MarkdownFormat};
use nsh_base::rich_editor::model::{Attrs, Node, Schema};
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig};
use nsh_base::rich_editor::view::{
    EditorSession, NodeView, NodeViewCx, NodeViews, RichEditor, RichEditorApi, RichEditorChange,
    RichEditorClasses, RichEditorPastedFiles, RichEditorSelection, rich_editor,
};
use nsh_base::text_view::{
    CustomNode, Image, MarkdownExtension, MarkdownOptions, PartStyle, TextViewCodeAction,
    TextViewImageContext, TextViewLinkPressEvent, TextViewLinks, TextViewStyles, text_view,
};
use nsh_core::element::{InContext, Style, StyleRefinement, open_url};
use nsh_core::prelude::*;
use podnook_core::Snippet;
use podnook_core::db::Store;
use serde_json::{Value, json};

use crate::theme;

/// 共享的编辑器扩展环境（Schema + 命令表），整个进程只初始化一次。
struct RichEnv {
    manager: ExtensionManager,
}

fn rich_env() -> &'static RichEnv {
    static ENV: OnceLock<RichEnv> = OnceLock::new();
    ENV.get_or_init(|| {
        let manager = ExtensionManager::with_core(vec![
            kit::starter_kit().configure(json!({
                "link": { "openOnClick": false },
                "taskItem": { "nested": true },
                "codeBlock": { "enableTabIndentation": true, "tabSize": 2 },
                "typography": false,
            })),
            kit::table_kit(),
        ])
        .expect("builtin rich_editor extensions must resolve");
        RichEnv { manager }
    })
}

fn schema() -> &'static Schema {
    rich_env().manager.schema()
}

fn commands() -> &'static Arc<CommandRegistry> {
    rich_env().manager.commands()
}

/// 从 Markdown 文本构造一个全新的 `EditorSession`（附带本地图片 NodeView）。
fn build_session(markdown_src: &str) -> EditorSession {
    let env = rich_env();
    let schema = env.manager.schema().clone();
    let mut plugins = env.manager.plugins();
    plugins.extend(rich_md::markdown(rich_md::MarkdownOptions::default()));

    let mut config = EditorStateConfig::new(schema.clone()).plugins(plugins);
    if !markdown_src.trim().is_empty() {
        match MarkdownFormat::default().parse(&schema, markdown_src) {
            Ok(doc) => config = config.doc(doc),
            Err(err) => log::warn!("parse snippet markdown failed: {err}"),
        }
    }
    let state = EditorState::create(config).expect("valid initial editor state");
    let node_views = NodeViews::new().with("image", Arc::new(LocalImageNodeView));
    EditorSession::new(state, node_views)
}

fn serialize_doc(doc: &Node) -> String {
    MarkdownFormat::default()
        .serialize(doc)
        .unwrap_or_default()
}

/// 一个可插入的时间/日期占位符。
#[derive(Clone)]
pub struct PlaceholderItem {
    pub token: String,
    pub label: String,
    pub sample: String,
}

pub fn placeholder_items() -> Vec<PlaceholderItem> {
    vec![
        PlaceholderItem {
            token: "{time}".into(),
            label: t!("snippet.time"),
            sample: crate::snippet_text::expand("{time}"),
        },
        PlaceholderItem {
            token: "{date}".into(),
            label: t!("snippet.date"),
            sample: crate::snippet_text::expand("{date}"),
        },
        PlaceholderItem {
            token: "{datetime}".into(),
            label: t!("snippet.datetime"),
            sample: crate::snippet_text::expand("{datetime}"),
        },
        PlaceholderItem {
            token: "{weekday}".into(),
            label: t!("snippet.weekday"),
            sample: crate::snippet_text::expand("{weekday}"),
        },
        PlaceholderItem {
            token: "{date format=\"yyyy-MM-dd\"}".into(),
            label: t!("snippet.custom_format"),
            sample: "{date format=\"yyyy-MM-dd\"}".into(),
        },
    ]
}

/// `{` 之后还没闭合的那段就是筛选词；没有就返回 `None`。
pub fn placeholder_query_in(text: &str) -> Option<String> {
    let at = text.rfind('{')?;
    let tail = &text[at + 1..];
    if tail.contains('}') || tail.contains('\n') || tail.chars().count() > 24 {
        return None;
    }
    Some(tail.to_string())
}

pub fn filtered_placeholders(query: &str) -> Vec<PlaceholderItem> {
    let q = query.to_lowercase();
    placeholder_items()
        .into_iter()
        .filter(|item| {
            q.is_empty()
                || item.label.to_lowercase().contains(&q)
                || item.token.to_lowercase().contains(&q)
        })
        .collect()
}

/// 片段 Markdown 编辑器的完整 UI 状态。
#[derive(Clone)]
pub struct SnippetEditorState {
    pub open: Signal<bool>,
    pub snippet_id: Signal<Option<i64>>,
    pub name: Signal<String>,
    pub initial_name: Signal<String>,
    pub keyword: Signal<String>,
    pub initial_keyword: Signal<String>,
    pub initial_markdown: Signal<String>,
    pub markdown_text: Signal<String>,
    pub source_mode: Signal<bool>,
    pub session: Signal<Option<EditorSession>>,
    pub session_key: Signal<u64>,
    pub source_key: Signal<u64>,
    pub focus_gen: Signal<u64>,
    pub revision: Signal<u64>,
    pub selection_empty: Signal<bool>,
    pub link_open: Signal<bool>,
    pub link_url: Signal<String>,
    pub link_input: ElementRef,
    pub find_open: Signal<bool>,
    pub find_query: Signal<String>,
    pub find_result: Signal<EditorSearchResult>,
    pub find_input: ElementRef,
    pub placeholder_menu: Signal<bool>,
    pub placeholder_query: Signal<String>,
    pub placeholder_selected: Signal<usize>,
    pub confirm_discard: Signal<bool>,
    pub name_input: ElementRef,
    pub rich_ref: ComponentRef<RichEditor>,
    pub source_ref: ComponentRef<Editor>,
}

impl SnippetEditorState {
    pub fn new() -> Self {
        Self {
            open: signal(false),
            snippet_id: signal(None),
            name: signal(String::new()),
            initial_name: signal(String::new()),
            keyword: signal(String::new()),
            initial_keyword: signal(String::new()),
            initial_markdown: signal(String::new()),
            markdown_text: signal(String::new()),
            source_mode: signal(false),
            session: signal(None),
            session_key: signal(0),
            source_key: signal(0),
            focus_gen: signal(0),
            revision: signal(0),
            selection_empty: signal(true),
            link_open: signal(false),
            link_url: signal(String::new()),
            link_input: element_ref(),
            find_open: signal(false),
            find_query: signal(String::new()),
            find_result: signal(EditorSearchResult::default()),
            find_input: element_ref(),
            placeholder_menu: signal(false),
            placeholder_query: signal(String::new()),
            placeholder_selected: signal(0),
            confirm_discard: signal(false),
            name_input: element_ref(),
            rich_ref: component_ref(),
            source_ref: component_ref(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// 打开编辑器：新建（`existing = None`）或编辑已有片段；`content` 为预填正文。
    pub fn open_with(&self, existing: Option<Snippet>, content: Option<String>) {
        let id = existing.as_ref().map(|s| s.id);
        let name = existing
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let keyword = existing
            .as_ref()
            .map(|s| s.keyword.clone())
            .unwrap_or_default();
        let body = content
            .or_else(|| existing.map(|s| s.content))
            .unwrap_or_default();

        self.snippet_id.set(id);
        self.name.set(name.clone());
        self.initial_name.set(name.clone());
        self.keyword.set(keyword.clone());
        self.initial_keyword.set(keyword);
        self.initial_markdown.set(body.clone());
        self.markdown_text.set(body.clone());
        self.source_mode.set(false);
        self.link_open.set(false);
        self.link_url.set(String::new());
        self.find_open.set(false);
        self.find_query.set(String::new());
        self.placeholder_menu.set(false);
        self.placeholder_query.set(String::new());
        self.placeholder_selected.set(0);
        self.confirm_discard.set(false);
        self.selection_empty.set(true);
        self.install_session(&body);
        self.open.set(true);

        if name.is_empty() {
            let name_ref = self.name_input;
            set_timeout(Duration::from_millis(20), move || name_ref.focus());
        } else {
            self.focus_editor();
        }
    }

    fn install_session(&self, md: &str) {
        let session = build_session(md);
        self.session.set(Some(session));
        self.session_key
            .set(self.session_key.get_untracked().wrapping_add(1));
        self.revision
            .set(self.revision.get_untracked().wrapping_add(1));
    }

    /// 当前最新的 Markdown 正文（若在排版态，从实时文档序列化）。
    pub fn current_markdown(&self) -> String {
        if !self.source_mode.get() {
            if let Some(session) = self.session.get() {
                return serialize_doc(session.state().doc());
            }
        }
        self.markdown_text.get()
    }

    pub fn is_dirty(&self) -> bool {
        if self.name.get().trim() != self.initial_name.get().trim() {
            return true;
        }
        if self.keyword.get().trim() != self.initial_keyword.get().trim() {
            return true;
        }
        let current = self.current_markdown();
        let initial = self.initial_markdown.get();
        if current.trim() == initial.trim() {
            return false;
        }
        // RichEditor 解析再序列化可能规范化空白/列表符号；和解析后的初始基线比对，避免未编辑也误报脏状态。
        let normalized_initial = MarkdownFormat::default()
            .parse(schema(), &initial)
            .ok()
            .map(|doc| serialize_doc(&doc))
            .unwrap_or(initial);
        current.trim() != normalized_initial.trim()
    }

    pub fn close(&self) {
        self.open.set(false);
        self.link_open.set(false);
        self.find_open.set(false);
        self.placeholder_menu.set(false);
        self.confirm_discard.set(false);
        self.session.set(None);
    }

    /// 切换排版态 / 源码态（`⌘/`）。
    pub fn toggle_source_mode(&self) {
        if !self.open.get() {
            return;
        }
        self.link_open.set(false);
        self.find_open.set(false);
        self.placeholder_menu.set(false);
        self.confirm_discard.set(false);
        if self.source_mode.get() {
            let md = self.markdown_text.get();
            self.install_session(&md);
            self.source_mode.set(false);
        } else {
            let md = self.current_markdown();
            self.markdown_text.set(md);
            self.source_key
                .set(self.source_key.get_untracked().wrapping_add(1));
            self.source_mode.set(true);
        }
        self.focus_editor();
    }

    pub fn bump_focus_gen(&self) {
        let focus_gen = self.focus_gen;
        // 延后到编辑器自身的 focus effect 注册完按键表之后，再置顶编辑页外层快捷键。
        set_timeout(Duration::from_millis(0), move || {
            focus_gen.set(focus_gen.get_untracked().wrapping_add(1));
        });
    }

    pub fn focus_editor(&self) {
        let source_mode = self.source_mode;
        let rich_ref = self.rich_ref;
        let source_ref = self.source_ref;
        let session = self.session;
        set_timeout(Duration::from_millis(20), move || {
            if source_mode.get() {
                if let Some(api) = source_ref.api::<EditorApi>() {
                    api.focus();
                }
            } else if let Some(api) = rich_ref.api::<RichEditorApi>() {
                api.focus();
            } else if let Some(sess) = session.get() {
                sess.focus();
            }
        });
    }

    /// 打开或聚焦链接输入栏（`⌘K`）。
    pub fn open_link_bar(&self) {
        if !self.open.get() || self.source_mode.get() {
            return;
        }
        self.placeholder_menu.set(false);
        let existing = self
            .session
            .get()
            .and_then(|s| {
                s.get_attributes("link")
                    .get("href")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        self.link_url.set(existing);
        self.link_open.set(true);
        let input_ref = self.link_input;
        set_timeout(Duration::from_millis(10), move || input_ref.focus());
    }

    pub fn close_link_bar(&self) {
        self.link_open.set(false);
        self.focus_editor();
    }

    pub fn apply_link(&self) {
        let raw = self.link_url.get();
        let url = raw.trim();
        if url.is_empty() {
            self.run_rich_command("unsetLink", json!({}));
            self.close_link_bar();
            return;
        }
        let Some(session) = self.session.get() else {
            self.close_link_bar();
            return;
        };
        let selection = session.state().selection().clone();
        if selection.empty() {
            // 光标未选中文本时，直接插入带链接标记的 URL 文本。
            let state = session.state();
            if let Some(link_mark) = schema().mark_type("link") {
                let mut attrs = Attrs::new();
                attrs.insert("href".into(), Value::String(url.to_string()));
                if let Ok(mark) = link_mark.create(Some(attrs)) {
                    let text_node = schema().text(url, vec![mark]);
                    let mut tr = state.tr();
                    let pos = selection.from();
                    if tr.replace_with(pos, pos, vec![text_node].into()).is_ok() {
                        let _ = session.dispatch(tr);
                    }
                }
            }
        } else {
            self.run_rich_command("setLink", json!({ "href": url }));
        }
        self.sync_from_session();
        self.close_link_bar();
    }

    pub fn remove_link(&self) {
        self.run_rich_command("unsetLink", json!({}));
        self.sync_from_session();
        self.close_link_bar();
    }

    /// 源码模式下切换查找栏（`⌘F`）。
    pub fn toggle_source_find(&self) {
        if !self.open.get() || !self.source_mode.get() {
            return;
        }
        if self.find_open.get() {
            self.find_open.set(false);
            self.find_query.set(String::new());
            self.focus_editor();
        } else {
            self.find_open.set(true);
            let input_ref = self.find_input;
            set_timeout(Duration::from_millis(10), move || input_ref.focus());
        }
    }

    /// 执行一条 Tiptap 命令并刷新工具栏状态。
    pub fn run_rich_command(&self, name: &str, args: Value) {
        let Some(session) = self.session.get() else {
            return;
        };
        match commands().make(name, &args, schema()) {
            Ok(cmd) => {
                session.run(&cmd);
                session.focus();
                self.sync_from_session();
            }
            Err(err) => log::warn!("rich command `{name}` failed: {err}"),
        }
    }

    fn sync_from_session(&self) {
        if let Some(session) = self.session.get() {
            let state = session.state();
            let md = serialize_doc(state.doc());
            self.markdown_text.set(md);
            let sel = state.selection();
            self.selection_empty.set(sel.empty());
            self.confirm_discard.set(false);
            self.revision
                .set(self.revision.get_untracked().wrapping_add(1));

            if sel.empty() {
                let pos = sel.from();
                let start = pos.saturating_sub(32);
                let tail = state.doc().text_between(start, pos, Some("\n"), None);
                self.update_placeholder_from_tail(&tail);
            } else {
                self.placeholder_menu.set(false);
            }
        }
    }

    fn update_placeholder_from_tail(&self, tail: &str) {
        if let Some(query) = placeholder_query_in(tail) {
            if tail.ends_with('{') || self.placeholder_menu.get() {
                self.placeholder_query.set(query);
                self.placeholder_selected.set(0);
                self.placeholder_menu.set(true);
                return;
            }
        }
        if self.placeholder_menu.get() {
            self.placeholder_menu.set(false);
        }
    }

    pub fn move_placeholder(&self, delta: isize) {
        let len = filtered_placeholders(&self.placeholder_query.get()).len();
        if len == 0 {
            return;
        }
        let current = self.placeholder_selected.get().min(len - 1) as isize;
        let next = (current + delta).clamp(0, len as isize - 1) as usize;
        self.placeholder_selected.set(next);
    }

    pub fn insert_selected_placeholder(&self, index: Option<usize>) {
        let query = self.placeholder_query.get();
        let items = filtered_placeholders(&query);
        if items.is_empty() {
            self.placeholder_menu.set(false);
            return;
        }
        let idx = index
            .unwrap_or_else(|| self.placeholder_selected.get())
            .min(items.len() - 1);
        let token = items[idx].token.clone();

        if self.source_mode.get() {
            let content = self.markdown_text.get();
            let head = match content.rfind('{') {
                Some(at) => &content[..at],
                None => content.as_str(),
            };
            let updated = format!("{head}{token}");
            self.markdown_text.set(updated);
            self.source_key
                .set(self.source_key.get_untracked().wrapping_add(1));
            self.placeholder_menu.set(false);
            self.focus_editor();
            return;
        }

        if let Some(session) = self.session.get() {
            let state = session.state();
            let pos = state.selection().from();
            let from = pos.saturating_sub(1 + query.chars().count());
            let mut tr = state.tr();
            tr.insert_text(&token, Some(from), Some(pos));
            let _ = session.dispatch(tr);
            self.placeholder_menu.set(false);
            self.sync_from_session();
            self.focus_editor();
        } else {
            self.placeholder_menu.set(false);
        }
    }

    fn is_active(&self, name: &str, attrs: Option<Attrs>) -> bool {
        let _ = self.revision.get();
        self.session
            .get()
            .is_some_and(|s| s.is_active(Some(name), attrs))
    }

    /// 在排版态光标处插入已保存的本地图片节点。
    pub fn insert_pasted_images_rich(&self, files: &RichEditorPastedFiles) {
        let Some(data_dir) = crate::history::data_directory() else {
            return;
        };
        let mut inserted = false;
        for file in &files.files {
            if !file.mime.starts_with("image/") {
                continue;
            }
            if let Some(rel_path) = save_snippet_image_bytes(&data_dir, &file.mime, &file.data) {
                self.run_rich_command("setImage", json!({ "src": rel_path }));
                inserted = true;
            }
        }
        if inserted {
            self.sync_from_session();
        }
    }

    /// 源码模式下按 `⌘V` 时，若剪贴板只有图片则存盘并在光标处插入 Markdown 图片语法。
    pub fn try_paste_image_in_source(&self) -> bool {
        if !self.open.get() || !self.source_mode.get() {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            let Some(snap) = crate::clipboard::read_snapshot() else {
                return false;
            };
            if snap.text.is_some() {
                return false;
            }
            let Some(png) = snap.image_png else {
                return false;
            };
            let Some(data_dir) = crate::history::data_directory() else {
                return false;
            };
            let Some(rel_path) = save_snippet_image_bytes(&data_dir, "image/png", &png) else {
                return false;
            };
            let snippet = format!("![]({rel_path})\n");
            if let Some(api) = self.source_ref.api::<EditorApi>() {
                api.insert(snippet);
                self.markdown_text.set(api.value());
            } else {
                let mut body = self.markdown_text.get();
                body.push('\n');
                body.push_str(&snippet);
                self.markdown_text.set(body);
            }
            self.confirm_discard.set(false);
            return true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Esc / 返回的分层防误触：先关内联弹条，有改动时二次确认，无改动或已确认时返回 `true` 通知关闭。
    pub fn handle_escape_or_back(&self) -> bool {
        if self.placeholder_menu.get() {
            self.placeholder_menu.set(false);
            self.focus_editor();
            return false;
        }
        if self.link_open.get() {
            self.close_link_bar();
            return false;
        }
        if self.find_open.get() {
            self.find_open.set(false);
            self.find_query.set(String::new());
            self.focus_editor();
            return false;
        }
        if self.is_dirty() && !self.confirm_discard.get() {
            self.confirm_discard.set(true);
            return false;
        }
        true
    }
}

/// 编辑器里自定义渲染 `image` 节点：仅解析 `snippet-images/` 本地文件，拦截远程图片。
struct LocalImageNodeView;

impl NodeView for LocalImageNodeView {
    fn create(&self, _cx: &NodeViewCx, node: &Node) -> AnyElement {
        let src = node
            .attrs()
            .get("src")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        render_local_image_box(&src)
    }
}

fn render_local_image_box(src: &str) -> AnyElement {
    if let Some(abs_path) = resolve_local_image(src) {
        view()
            .w_full()
            .py_1()
            .child(
                image(abs_path)
                    .object_fit(ResizeMode::Contain)
                    .w_full()
                    .h(px(220.0))
                    .rounded(px(6.0)),
            )
            .into_element()
    } else {
        view()
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .bg(theme::glass_surface())
            .border_1()
            .border_color(theme::border())
            .child(
                text(t!("snippet.local_image_only"))
                    .text_size(px(12.0))
                    .text_color(theme::muted_fg()),
            )
            .into_element()
    }
}

/// 完整的片段 Markdown 编辑页。
pub fn snippet_editor_view(
    editor_state: SnippetEditorState,
    on_back: impl Fn() + Clone + 'static,
    on_force_discard: impl Fn() + Clone + 'static,
    on_save: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    let back_cb = on_back.clone();
    let meta_back_cb = on_back.clone();
    let cancel_cb = on_back;
    let discard_cb = on_force_discard;
    let save_cb = on_save;

    view()
        .flex_1()
        .flex_col()
        .px_5()
        .py_4()
        .gap_3()
        .child(editor_header(editor_state.clone(), back_cb))
        .child(metadata_row(editor_state.clone(), meta_back_cb))
        .child(
            view()
                .relative()
                .flex_1()
                .flex_col()
                .rounded(px(10.0))
                .bg(theme::glass_card())
                .border_1()
                .border_color(theme::border())
                .overflow_hidden()
                .child(formatting_toolbar(editor_state.clone()))
                .child(dynamic({
                    let st = editor_state.clone();
                    move || {
                        if st.link_open.get() && !st.source_mode.get() {
                            link_bar(st.clone()).into_element()
                        } else if st.find_open.get() && st.source_mode.get() {
                            source_find_bar(st.clone()).into_element()
                        } else {
                            view().into_element()
                        }
                    }
                }))
                .child(editor_canvas(editor_state.clone()))
                .child(placeholder_menu_view(editor_state.clone())),
        )
        .child(editor_footer(
            editor_state,
            cancel_cb,
            discard_cb,
            save_cb,
        ))
}

fn editor_header(
    editor_state: SnippetEditorState,
    on_back: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .child(
                    view()
                        .on_press(move |_event: &PressEvent| on_back())
                        .px_2()
                        .py_1()
                        .rounded(px(7.0))
                        .bg(theme::card())
                        .border_1()
                        .border_color(theme::border())
                        .cursor_pointer()
                        .child(
                            text("←")
                                .text_size(px(13.0))
                                .text_color(theme::fg()),
                        ),
                )
                .child(
                    text(t!("snippet.title"))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::fg()),
                ),
        )
        .child(dynamic(move || {
            let hint = if editor_state.source_mode.get() {
                t!("snippet.source_hint")
            } else {
                t!("snippet.hint")
            };
            text(hint)
                .text_size(px(11.0))
                .text_color(theme::muted_fg())
        }))
}

/// 片段名称与关键字输入行，紧凑排在编辑器上方。
fn metadata_row(
    editor_state: SnippetEditorState,
    on_escape: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    let name = editor_state.name;
    let keyword = editor_state.keyword;
    let discard_name = editor_state.confirm_discard;
    let discard_kw = editor_state.confirm_discard;
    let esc_name = on_escape.clone();
    let esc_kw = on_escape;

    view()
        .flex_row()
        .items_center()
        .gap_3()
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap_1()
                .child(
                    text(t!("snippet.name"))
                        .text_size(px(11.0))
                        .text_color(theme::muted_fg()),
                )
                .child(
                    input()
                        .test_id("snippet-name")
                        .element_ref(&editor_state.name_input)
                        .value(name)
                        .auto_correct(false)
                        .on_change(move |value: &str| {
                            name.set(value.to_string());
                            discard_name.set(false);
                        })
                        .on_key_press(move |key: &str| {
                            if key == "Escape" {
                                esc_name();
                            }
                        })
                        .placeholder(t!("snippet.name"))
                        .text_size(px(13.0))
                        .px_3()
                        .py_2()
                        .rounded(px(8.0))
                        .bg(theme::glass_card())
                        .border_1()
                        .border_color(theme::border()),
                ),
        )
        .child(
            view()
                .w(px(220.0))
                .flex_col()
                .gap_1()
                .child(
                    text(t!("snippet.keyword"))
                        .text_size(px(11.0))
                        .text_color(theme::muted_fg()),
                )
                .child(
                    input()
                        .test_id("snippet-keyword")
                        .value(keyword)
                        .auto_correct(false)
                        .on_change(move |value: &str| {
                            keyword.set(value.to_string());
                            discard_kw.set(false);
                        })
                        .on_key_press(move |key: &str| {
                            if key == "Escape" {
                                esc_kw();
                            }
                        })
                        .placeholder(t!("snippet.keyword_placeholder"))
                        .text_size(px(13.0))
                        .px_3()
                        .py_2()
                        .rounded(px(8.0))
                        .bg(theme::glass_card())
                        .border_1()
                        .border_color(theme::border()),
                ),
        )
}

/// 输入 `{` 时弹出：时间类占位符 + 自定义格式；输入文字筛选，方向键选择。
fn placeholder_menu_view(editor_state: SnippetEditorState) -> impl IntoElement {
    dynamic(move || {
        if !editor_state.placeholder_menu.get() {
            return view().into_element();
        }
        let items = filtered_placeholders(&editor_state.placeholder_query.get());
        if items.is_empty() {
            return view().into_element();
        }
        let selected = editor_state.placeholder_selected.get().min(items.len() - 1);

        let mut list = view()
            .absolute()
            .top(px(46.0))
            .left(px(12.0))
            .w(px(320.0))
            .z_index(30)
            .flex_col()
            .p_2()
            .rounded(px(10.0))
            .bg(theme::card())
            .border_1()
            .border_color(theme::border())
            .shadow_md();

        for (index, item) in items.into_iter().enumerate() {
            let click_st = editor_state.clone();
            let active = index == selected;
            list = list.child(
                view()
                    .on_press(move |_event: &PressEvent| {
                        click_st.insert_selected_placeholder(Some(index));
                    })
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .bg(if active {
                        theme::glass_accent()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    })
                    .child(
                        text(item.label.clone())
                            .text_size(px(12.0))
                            .text_color(if active {
                                theme::accent_fg()
                            } else {
                                theme::fg()
                            }),
                    )
                    .child(
                        text(item.sample.clone())
                            .text_size(px(11.0))
                            .text_color(theme::muted_fg()),
                    ),
            );
        }
        list.into_element()
    })
}

/// 顶部精简工具栏：常用块/行内排版 + 右侧「排版 / 源码 (`⌘/`)」切换。
fn formatting_toolbar(editor_state: SnippetEditorState) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .bg(theme::glass_surface())
        .border_b(px(1.0))
        .border_b_color(theme::border())
        .child(dynamic({
            let st = editor_state.clone();
            move || {
                if st.source_mode.get() {
                    let find_st = st.clone();
                    let find_active = st.find_open.get();
                    return view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text(t!("snippet.source"))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::muted_fg()),
                        )
                        .child(toolbar_btn(
                            "⌘F",
                            t!("snippet.find_placeholder"),
                            find_active,
                            move || find_st.toggle_source_find(),
                        ))
                        .into_element();
                }

                let h1_attrs = heading_attrs(1);
                let h2_attrs = heading_attrs(2);
                let h3_attrs = heading_attrs(3);

                let st_h1 = st.clone();
                let st_h2 = st.clone();
                let st_h3 = st.clone();
                let st_b = st.clone();
                let st_i = st.clone();
                let st_s = st.clone();
                let st_code = st.clone();
                let st_link = st.clone();
                let st_ul = st.clone();
                let st_ol = st.clone();
                let st_task = st.clone();
                let st_quote = st.clone();
                let st_cb = st.clone();
                let st_tbl = st.clone();
                let st_hr = st.clone();

                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .child(toolbar_btn(
                        "H1",
                        t!("snippet.tb_h1"),
                        st.is_active("heading", Some(h1_attrs)),
                        move || st_h1.run_rich_command("toggleHeading", json!({ "level": 1 })),
                    ))
                    .child(toolbar_btn(
                        "H2",
                        t!("snippet.tb_h2"),
                        st.is_active("heading", Some(h2_attrs)),
                        move || st_h2.run_rich_command("toggleHeading", json!({ "level": 2 })),
                    ))
                    .child(toolbar_btn(
                        "H3",
                        t!("snippet.tb_h3"),
                        st.is_active("heading", Some(h3_attrs)),
                        move || st_h3.run_rich_command("toggleHeading", json!({ "level": 3 })),
                    ))
                    .child(toolbar_sep())
                    .child(toolbar_btn(
                        "B",
                        t!("snippet.tb_bold"),
                        st.is_active("bold", None),
                        move || st_b.run_rich_command("toggleBold", json!({})),
                    ))
                    .child(toolbar_btn(
                        "I",
                        t!("snippet.tb_italic"),
                        st.is_active("italic", None),
                        move || st_i.run_rich_command("toggleItalic", json!({})),
                    ))
                    .child(toolbar_btn(
                        "S",
                        t!("snippet.tb_strike"),
                        st.is_active("strike", None),
                        move || st_s.run_rich_command("toggleStrike", json!({})),
                    ))
                    .child(toolbar_btn(
                        "</>",
                        t!("snippet.tb_code"),
                        st.is_active("code", None),
                        move || st_code.run_rich_command("toggleCode", json!({})),
                    ))
                    .child(toolbar_btn(
                        "↗",
                        t!("snippet.tb_link"),
                        st.is_active("link", None) || st.link_open.get(),
                        move || st_link.open_link_bar(),
                    ))
                    .child(toolbar_sep())
                    .child(toolbar_btn(
                        "•",
                        t!("snippet.tb_bullet"),
                        st.is_active("bulletList", None),
                        move || st_ul.run_rich_command("toggleBulletList", json!({})),
                    ))
                    .child(toolbar_btn(
                        "1.",
                        t!("snippet.tb_ordered"),
                        st.is_active("orderedList", None),
                        move || st_ol.run_rich_command("toggleOrderedList", json!({})),
                    ))
                    .child(toolbar_btn(
                        "☑",
                        t!("snippet.tb_task"),
                        st.is_active("taskList", None),
                        move || st_task.run_rich_command("toggleTaskList", json!({})),
                    ))
                    .child(toolbar_btn(
                        "❝",
                        t!("snippet.tb_quote"),
                        st.is_active("blockquote", None),
                        move || st_quote.run_rich_command("toggleBlockquote", json!({})),
                    ))
                    .child(toolbar_btn(
                        "{}",
                        t!("snippet.tb_codeblock"),
                        st.is_active("codeBlock", None),
                        move || st_cb.run_rich_command("toggleCodeBlock", json!({})),
                    ))
                    .child(toolbar_btn(
                        "⊞",
                        t!("snippet.tb_table"),
                        st.is_active("table", None),
                        move || {
                            st_tbl.run_rich_command(
                                "insertTable",
                                json!({ "rows": 3, "cols": 3, "withHeaderRow": true }),
                            )
                        },
                    ))
                    .child(toolbar_btn(
                        "—",
                        t!("snippet.tb_rule"),
                        false,
                        move || st_hr.run_rich_command("setHorizontalRule", json!({})),
                    ))
                    .into_element()
            }
        }))
        .child(dynamic(move || {
            let is_source = editor_state.source_mode.get();
            let toggle_st = editor_state.clone();
            let label = if is_source {
                format!("{}  ⌘/", t!("snippet.rich"))
            } else {
                format!("{}  ⌘/", t!("snippet.source"))
            };
            view()
                .test_id("snippet-mode-toggle")
                .on_press(move |_event: &PressEvent| toggle_st.toggle_source_mode())
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(if is_source {
                    theme::accent()
                } else {
                    theme::card()
                })
                .border_1()
                .border_color(if is_source {
                    theme::primary()
                } else {
                    theme::border()
                })
                .cursor_pointer()
                .child(
                    text(label)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_source {
                            theme::primary()
                        } else {
                            theme::fg()
                        }),
                )
        }))
}

fn toolbar_btn(
    symbol: &'static str,
    a11y_label: String,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .label(a11y_label)
        .on_press(move |_event: &PressEvent| on_press())
        .px_2()
        .py_1()
        .rounded(px(5.0))
        .bg(if active {
            theme::accent()
        } else {
            theme::card().opacity(0.0)
        })
        .cursor_pointer()
        .child(
            text(symbol)
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme::primary()
                } else {
                    theme::fg()
                }),
        )
}

fn toolbar_sep() -> impl IntoElement {
    view().w(px(1.0)).h(px(14.0)).mx_1().bg(theme::border())
}

fn heading_attrs(level: i64) -> Attrs {
    let mut attrs = Attrs::new();
    attrs.insert("level".into(), json!(level));
    attrs
}

/// 选中文本时浮在选区上方的精简工具栏（Bubble Menu）。
fn bubble_menu_view(editor_state: SnippetEditorState) -> impl IntoElement {
    dynamic(move || {
        let _ = editor_state.revision.get();
        if editor_state.selection_empty.get() || editor_state.link_open.get() {
            return view().into_element();
        }
        let st_b = editor_state.clone();
        let st_i = editor_state.clone();
        let st_s = editor_state.clone();
        let st_code = editor_state.clone();
        let st_link = editor_state.clone();
        let st_h2 = editor_state.clone();
        let h2_attrs = heading_attrs(2);

        view()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(px(8.0))
            .bg(theme::card())
            .border_1()
            .border_color(theme::border())
            .child(toolbar_btn(
                "B",
                t!("snippet.tb_bold"),
                editor_state.is_active("bold", None),
                move || st_b.run_rich_command("toggleBold", json!({})),
            ))
            .child(toolbar_btn(
                "I",
                t!("snippet.tb_italic"),
                editor_state.is_active("italic", None),
                move || st_i.run_rich_command("toggleItalic", json!({})),
            ))
            .child(toolbar_btn(
                "S",
                t!("snippet.tb_strike"),
                editor_state.is_active("strike", None),
                move || st_s.run_rich_command("toggleStrike", json!({})),
            ))
            .child(toolbar_btn(
                "</>",
                t!("snippet.tb_code"),
                editor_state.is_active("code", None),
                move || st_code.run_rich_command("toggleCode", json!({})),
            ))
            .child(toolbar_btn(
                "H2",
                t!("snippet.tb_h2"),
                editor_state.is_active("heading", Some(h2_attrs)),
                move || st_h2.run_rich_command("toggleHeading", json!({ "level": 2 })),
            ))
            .child(toolbar_sep())
            .child(toolbar_btn(
                "↗",
                t!("snippet.tb_link"),
                editor_state.is_active("link", None),
                move || st_link.open_link_bar(),
            ))
            .into_element()
    })
}

/// 内联链接输入栏（`⌘K` 或点工具栏链接按钮时显示）。
fn link_bar(editor_state: SnippetEditorState) -> impl IntoElement {
    let url = editor_state.link_url;
    let apply_st = editor_state.clone();
    let submit_st = editor_state.clone();
    let remove_st = editor_state.clone();
    let cancel_st = editor_state.clone();
    let has_link = editor_state.is_active("link", None);

    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .bg(theme::surface())
        .border_b(px(1.0))
        .border_b_color(theme::border())
        .child(
            input()
                .element_ref(&editor_state.link_input)
                .flex_1()
                .value(url)
                .placeholder(t!("snippet.link_placeholder"))
                .auto_correct(false)
                .on_change(move |value: &str| url.set(value.to_string()))
                .on_submit(move |_: &str| submit_st.apply_link())
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .text_size(px(12.0))
                .text_color(theme::fg()),
        )
        .child(small_pill_button(
            t!("snippet.link_apply"),
            true,
            move || apply_st.apply_link(),
        ))
        .when(has_link, |row| {
            row.child(small_pill_button(
                t!("snippet.link_remove"),
                false,
                move || remove_st.remove_link(),
            ))
        })
        .child(small_pill_button(
            t!("editor.cancel"),
            false,
            move || cancel_st.close_link_bar(),
        ))
}

/// 源码模式下的轻量查找栏（`⌘F`）。
fn source_find_bar(editor_state: SnippetEditorState) -> impl IntoElement {
    let query = editor_state.find_query;
    let result = editor_state.find_result;
    let prev_ref = editor_state.source_ref;
    let next_ref = editor_state.source_ref;
    let submit_ref = editor_state.source_ref;
    let close_st = editor_state.clone();

    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .bg(theme::surface())
        .border_b(px(1.0))
        .border_b_color(theme::border())
        .child(
            input()
                .element_ref(&editor_state.find_input)
                .flex_1()
                .value(query)
                .placeholder(t!("snippet.find_placeholder"))
                .auto_correct(false)
                .on_change(move |value: &str| query.set(value.to_string()))
                .on_submit(move |_: &str| {
                    if let Some(api) = submit_ref.api::<EditorApi>() {
                        api.run(EditorCommand::FindNext);
                    }
                })
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .text_size(px(12.0))
                .text_color(theme::fg()),
        )
        .child(dynamic(move || {
            let res = result.get();
            let q = query.get();
            let label = if q.is_empty() {
                String::new()
            } else if res.count == 0 {
                t!("snippet.find_none")
            } else {
                t!(
                    "snippet.find_matches",
                    current = res.current.map_or(1, |c| c + 1),
                    total = res.count
                )
            };
            text(label)
                .text_size(px(11.0))
                .text_color(theme::muted_fg())
        }))
        .child(small_pill_button("↑".to_string(), false, move || {
            if let Some(api) = prev_ref.api::<EditorApi>() {
                api.run(EditorCommand::FindPrevious);
            }
        }))
        .child(small_pill_button("↓".to_string(), false, move || {
            if let Some(api) = next_ref.api::<EditorApi>() {
                api.run(EditorCommand::FindNext);
            }
        }))
        .child(small_pill_button("×".to_string(), false, move || {
            close_st.toggle_source_find()
        }))
}

fn small_pill_button(
    label: String,
    primary: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .on_press(move |_event: &PressEvent| on_press())
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(if primary {
            theme::primary()
        } else {
            theme::card()
        })
        .border_1()
        .border_color(if primary {
            theme::primary()
        } else {
            theme::border()
        })
        .cursor_pointer()
        .child(
            text(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if primary {
                    theme::on_primary()
                } else {
                    theme::fg()
                }),
        )
}

/// 编辑主体：根据 `source_mode` 在 `RichEditor` 与 Markdown `Editor` 间切换。
fn editor_canvas(editor_state: SnippetEditorState) -> impl IntoElement {
    view()
        .test_id("snippet-body")
        .flex_1()
        .flex_col()
        .overflow_hidden()
        .child(dynamic(move || {
            if editor_state.source_mode.get() {
                let _skey = editor_state.source_key.get();
                let text_sig = editor_state.markdown_text;
                let dirty_sig = editor_state.confirm_discard;
                let find_query = editor_state.find_query;
                let find_open = editor_state.find_open;
                let find_result = editor_state.find_result;
                let change_st = editor_state.clone();
                let focus_st = editor_state.clone();

                return editor()
                    .component_ref(&editor_state.source_ref)
                    .language(Some(SharedString::from("markdown")))
                    .default_value(Some(SharedString::from(text_sig.get_untracked())))
                    .placeholder(Some(SharedString::from(t!("snippet.placeholder"))))
                    .soft_wrap(true)
                    .line_numbers(true)
                    .folding(false)
                    .auto_focus(false)
                    .font_size(px(13.0))
                    .line_height(px(21.0))
                    .search(move || {
                        let q = find_query.get();
                        if !find_open.get() || q.is_empty() {
                            return None;
                        }
                        let mut search = EditorSearch::default();
                        search.query = SharedString::from(q);
                        Some(search)
                    })
                    .styles(source_editor_styles())
                    .on_change(move |value: &SharedString| {
                        let s = value.to_string();
                        text_sig.set(s.clone());
                        dirty_sig.set(false);
                        change_st.update_placeholder_from_tail(&s);
                    })
                    .on_focus(move || focus_st.bump_focus_gen())
                    .on_search_change(move |res: &EditorSearchResult| {
                        find_result.set(res.clone());
                    })
                    .flex_1()
                    .into_element();
            }

            let _key = editor_state.session_key.get();
            let Some(session) = editor_state.session.get() else {
                return view().flex_1().into_element();
            };

            let change_st = editor_state.clone();
            let sel_st = editor_state.clone();
            let paste_st = editor_state.clone();
            let focus_st = editor_state.clone();

            rich_editor()
                .component_ref(&editor_state.rich_ref)
                .editor(Some(session))
                .placeholder(Some(SharedString::from(t!("snippet.placeholder"))))
                .auto_focus(false)
                .classes(rich_editor_classes())
                .bubble_menu(bubble_menu_view(editor_state.clone()))
                .on_change(move |_change: &RichEditorChange| {
                    change_st.sync_from_session();
                })
                .on_focus(move || focus_st.bump_focus_gen())
                .on_selection_change(move |sel: &RichEditorSelection| {
                    sel_st.selection_empty.set(sel.empty);
                    sel_st
                        .revision
                        .set(sel_st.revision.get_untracked().wrapping_add(1));
                })
                .on_paste_files(move |files: &RichEditorPastedFiles| {
                    paste_st.insert_pasted_images_rich(files);
                })
                .flex_1()
                .into_element()
        }))
}

fn editor_footer(
    editor_state: SnippetEditorState,
    on_cancel: impl Fn() + Clone + 'static,
    on_discard: impl Fn() + Clone + 'static,
    on_save: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    dynamic(move || {
        if editor_state.confirm_discard.get() {
            let keep_sig = editor_state.confirm_discard;
            let keep_st = editor_state.clone();
            let discard = on_discard.clone();
            return view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .rounded(px(8.0))
                .bg(theme::danger().opacity(0.12))
                .border_1()
                .border_color(theme::danger().opacity(0.35))
                .child(
                    text(t!("snippet.discard_prompt"))
                        .text_size(px(12.0))
                        .text_color(theme::danger()),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(footer_button(
                            t!("snippet.keep_editing"),
                            false,
                            false,
                            move || {
                                keep_sig.set(false);
                                keep_st.focus_editor();
                            },
                        ))
                        .child(footer_button(
                            t!("snippet.discard"),
                            false,
                            true,
                            move || {
                                discard();
                            },
                        )),
                )
                .into_element();
        }

        let cancel = on_cancel.clone();
        let save = on_save.clone();
        view()
            .flex_row()
            .justify_end()
            .gap_2()
            .child(footer_button(
                t!("editor.cancel"),
                false,
                false,
                move || cancel(),
            ))
            .child(footer_button(
                t!("snippet.save"),
                true,
                false,
                move || save(),
            ))
            .into_element()
    })
}

fn footer_button(
    label: String,
    primary: bool,
    destructive: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let (bg, border, fg) = if destructive {
        (theme::danger(), theme::danger(), theme::on_primary())
    } else if primary {
        (theme::primary(), theme::primary(), theme::on_primary())
    } else {
        (theme::card(), theme::border(), theme::fg())
    };
    view()
        .on_press(move |_event: &PressEvent| on_press())
        .px_3()
        .py_2()
        .rounded(px(7.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

// ---------------------------------------------------------------------------
// Preview component (TextView)
// ---------------------------------------------------------------------------

/// Snippets 右侧预览区：完整 Markdown 渲染，同时展开并高亮 `{date}` / `{time}` 等占位符。
pub fn snippet_markdown_preview(content: String) -> impl IntoElement {
    let mut opts = MarkdownOptions::default();
    opts.math = false;
    opts.html = false;
    opts.alerts = true;

    let placeholder_ext = MarkdownExtension::pattern(
        "snippet_placeholder",
        r#"\{(?:date(?:\s+format=(?:"[^"]+"|'[^']+'))?|time|datetime|weekday)\}"#,
    );

    text_view()
        .markdown(Some(SharedString::from(content)))
        .options(opts)
        .extensions(vec![placeholder_ext])
        .selectable(true)
        .links(TextViewLinks::Report)
        .on_link_press(|ev: &TextViewLinkPressEvent| open_safe_url(ev.url.as_str()))
        .code_block_actions(vec![
            TextViewCodeAction::new("copy").with_label(t!("action.copy")),
        ])
        .render_image(|InContext(img, _): &InContext<Image, TextViewImageContext>| {
            render_local_image_box(img.src.as_str())
        })
        .render_custom(|node: &CustomNode| {
            let expanded: String = crate::snippet_text::render(node.text.as_str())
                .into_iter()
                .map(|p| match p {
                    crate::snippet_text::Piece::Value(v) | crate::snippet_text::Piece::Text(v) => v,
                })
                .collect();
            text(expanded)
                .text_color(theme::primary())
                .font_weight(FontWeight::MEDIUM)
        })
        .styles(preview_text_view_styles())
}

fn open_safe_url(url: &str) {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:")
    {
        let _ = open_url(url);
    }
}

// ---------------------------------------------------------------------------
// Podnook warm styling for RichEditor / TextView / Editor
// ---------------------------------------------------------------------------

fn part_style(f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> PartStyle {
    PartStyle(Style::from(f(StyleRefinement::default())))
}

/// `RichEditor` 的节点与标记样式必须通过 `RichEditorClasses` 提供（其内部 `parts::merge`
/// 仅合并声明式样式而丢弃 `StyleRefinement`）；色值与 `theme.rs` 保持一致并区分深浅色。
fn rich_editor_classes() -> RichEditorClasses {
    let mut nodes = BTreeMap::new();
    nodes.insert(
        "paragraph".to_string(),
        "text-[14px] leading-6 text-[#241F1A] dark:text-[#F0EBE4] mb-2".to_string(),
    );
    nodes.insert(
        "heading".to_string(),
        "text-[#241F1A] dark:text-[#F0EBE4] mt-3 mb-1.5".to_string(),
    );
    nodes.insert(
        "heading[level=1]".to_string(),
        "text-[22px] leading-8 font-bold".to_string(),
    );
    nodes.insert(
        "heading[level=2]".to_string(),
        "text-[18px] leading-7 font-semibold".to_string(),
    );
    nodes.insert(
        "heading[level=3]".to_string(),
        "text-[16px] leading-6 font-semibold".to_string(),
    );
    nodes.insert(
        "heading[level=4]".to_string(),
        "text-[14.5px] leading-6 font-semibold".to_string(),
    );
    nodes.insert(
        "heading[level=5]".to_string(),
        "text-[14px] leading-6 font-medium".to_string(),
    );
    nodes.insert(
        "heading[level=6]".to_string(),
        "text-[13.5px] leading-5 font-medium text-[#8A8178] dark:text-[#9B948A]".to_string(),
    );
    nodes.insert(
        "blockquote".to_string(),
        "pl-3 py-1 my-2 border-l-4 border-l-[#C4703A]/65 dark:border-l-[#D98A55]/65 bg-[#F6F1EA]/50 dark:bg-[#1F1E1C]/50 rounded-r text-[#8A8178] dark:text-[#9B948A]".to_string(),
    );
    nodes.insert(
        "codeBlock".to_string(),
        "p-3 my-2 rounded-lg bg-[#F6F1EA] dark:bg-[#1F1E1C] border border-[#E7E0D7] dark:border-[#322F2B] font-mono text-[12.5px] leading-5 text-[#241F1A] dark:text-[#F0EBE4]".to_string(),
    );
    nodes.insert(
        "horizontalRule".to_string(),
        "w-full h-[1px] my-3 bg-[#E7E0D7] dark:bg-[#322F2B]".to_string(),
    );
    nodes.insert("bulletList".to_string(), "pl-5 mb-2 gap-1".to_string());
    nodes.insert("orderedList".to_string(), "pl-5 mb-2 gap-1".to_string());
    nodes.insert("taskList".to_string(), "pl-1 mb-2 gap-1".to_string());
    nodes.insert(
        "listItem".to_string(),
        "text-[14px] leading-6 text-[#241F1A] dark:text-[#F0EBE4]".to_string(),
    );
    nodes.insert(
        "taskItem".to_string(),
        "gap-2 items-start text-[14px] leading-6 text-[#241F1A] dark:text-[#F0EBE4]".to_string(),
    );
    nodes.insert(
        "taskItem[checked=true]".to_string(),
        "line-through text-[#8A8178] dark:text-[#9B948A]".to_string(),
    );
    nodes.insert(
        "table".to_string(),
        "my-2 rounded-md border border-[#E7E0D7] dark:border-[#322F2B]".to_string(),
    );
    nodes.insert(
        "tableHeader".to_string(),
        "px-2 py-1.5 bg-[#F6F1EA] dark:bg-[#1F1E1C] border border-[#E7E0D7] dark:border-[#322F2B] font-semibold text-[13px] text-[#241F1A] dark:text-[#F0EBE4]".to_string(),
    );
    nodes.insert(
        "tableCell".to_string(),
        "px-2 py-1.5 border border-[#E7E0D7] dark:border-[#322F2B] text-[13px] text-[#241F1A] dark:text-[#F0EBE4]".to_string(),
    );

    let mut marks = BTreeMap::new();
    marks.insert("bold".to_string(), "font-bold".to_string());
    marks.insert("italic".to_string(), "italic".to_string());
    marks.insert("strike".to_string(), "line-through".to_string());
    marks.insert("underline".to_string(), "underline".to_string());
    marks.insert(
        "code".to_string(),
        "px-1 py-0.5 rounded bg-[#F6F1EA] dark:bg-[#1F1E1C] font-mono text-[12.5px] text-[#C4703A] dark:text-[#D98A55]".to_string(),
    );
    marks.insert(
        "link".to_string(),
        "text-[#C4703A] dark:text-[#D98A55] underline".to_string(),
    );
    marks.insert(
        "highlight".to_string(),
        "bg-[#C4703A]/20 dark:bg-[#D98A55]/25 rounded".to_string(),
    );

    let mut classes = RichEditorClasses::default();
    classes.root = Some(SharedString::from("flex-1"));
    classes.content = Some(SharedString::from(
        "p-4 text-[14px] leading-6 text-[#241F1A] dark:text-[#F0EBE4]",
    ));
    classes.caret = Some(SharedString::from("bg-[#C4703A] dark:bg-[#D98A55]"));
    classes.selection = Some(SharedString::from(
        "bg-[#C4703A]/20 dark:bg-[#D98A55]/25",
    ));
    classes.placeholder = Some(SharedString::from(
        "text-[#8A8178] dark:text-[#9B948A]",
    ));
    classes.bullet_marker = Some(SharedString::from(
        "text-[#8A8178] dark:text-[#9B948A]",
    ));
    classes.ordered_marker = Some(SharedString::from(
        "text-[#8A8178] dark:text-[#9B948A]",
    ));
    classes.task_checkbox = Some(SharedString::from(
        "mt-1 w-4 h-4 rounded border border-[#E7E0D7] dark:border-[#322F2B] bg-[#FFFFFF] dark:bg-[#242321] checked:bg-[#C4703A] checked:border-[#C4703A] dark:checked:bg-[#D98A55] dark:checked:border-[#D98A55]",
    ));
    classes.task_checkmark = Some(SharedString::from(
        "text-[#FFFFFF] dark:text-[#1A1512]",
    ));
    classes.selected_cell = Some(SharedString::from(
        "bg-[#C4703A]/15 dark:bg-[#D98A55]/20",
    ));
    classes.nodes = Some(nodes);
    classes.marks = Some(marks);
    classes
}

fn preview_text_view_styles() -> TextViewStyles {
    let mut styles = TextViewStyles::default();
    styles.root = Some(part_style(|s| {
        s.text_size(px(14.0)).text_color(theme::fg()).gap_2()
    }));
    styles.paragraph = Some(part_style(|s| s.text_size(px(14.0)).text_color(theme::fg())));
    styles.heading1 = Some(part_style(|s| {
        s.text_size(px(20.0))
            .font_weight(FontWeight::BOLD)
            .text_color(theme::fg())
    }));
    styles.heading2 = Some(part_style(|s| {
        s.text_size(px(17.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::fg())
    }));
    styles.heading3 = Some(part_style(|s| {
        s.text_size(px(15.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::fg())
    }));
    styles.heading4 = Some(part_style(|s| {
        s.text_size(px(14.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::fg())
    }));
    styles.heading5 = Some(part_style(|s| {
        s.text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::fg())
    }));
    styles.heading6 = Some(part_style(|s| {
        s.text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::muted_fg())
    }));
    styles.blockquote = Some(part_style(|s| {
        s.pl_3()
            .border_l(px(3.0))
            .border_l_color(theme::primary().opacity(0.65))
            .text_color(theme::muted_fg())
    }));
    styles.code = Some(part_style(|s| {
        s.px_1()
            .rounded(px(4.0))
            .bg(theme::card())
            .text_color(theme::primary())
            .text_size(px(12.5))
    }));
    styles.code_block = Some(part_style(|s| {
        s.rounded(px(8.0))
            .bg(theme::glass_card())
            .border_1()
            .border_color(theme::border())
    }));
    styles.code_block_code = Some(part_style(|s| s.text_size(px(12.5)).text_color(theme::fg())));
    styles.link = Some(part_style(|s| s.text_color(theme::primary()).underline()));
    styles.rule = Some(part_style(|s| s.border_t_color(theme::border())));
    styles.table_head = Some(part_style(|s| s.bg(theme::glass_surface())));
    styles.table_cell = Some(part_style(|s| {
        s.border_color(theme::border()).text_size(px(13.0))
    }));
    styles.table_header_cell = Some(part_style(|s| {
        s.font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::fg())
    }));
    styles.task_marker_checked = Some(part_style(|s| {
        s.bg(theme::primary())
            .border_color(theme::primary())
            .text_color(theme::on_primary())
    }));
    styles
}

fn source_editor_styles() -> EditorStyles {
    let mut styles = EditorStyles::default();
    styles.content = Some(part_style(|s| s.p_3().text_color(theme::fg())));
    styles.gutter = Some(part_style(|s| s.px_2().bg(theme::glass_surface())));
    styles.line_number = Some(part_style(|s| s.text_color(theme::muted_fg())));
    styles.active_line_number = Some(part_style(|s| s.text_color(theme::fg())));
    styles.active_line = Some(part_style(|s| s.bg(theme::accent().opacity(0.35))));
    styles.caret = Some(part_style(|s| s.bg(theme::primary())));
    styles.selection = Some(part_style(|s| s.bg(theme::primary().opacity(0.22))));
    styles.placeholder = Some(part_style(|s| s.text_color(theme::muted_fg())));
    styles
}

// ---------------------------------------------------------------------------
// Snippet local image helpers
// ---------------------------------------------------------------------------

/// 仅接受 `snippet-images/<filename>` 相对路径，防路径穿越且不加载任何远程图片。
pub fn resolve_local_image(src: &str) -> Option<String> {
    let filename = src.trim().strip_prefix("snippet-images/")?;
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
    {
        return None;
    }
    crate::history::data_directory().map(|dir| {
        dir.join("snippet-images")
            .join(filename)
            .to_string_lossy()
            .to_string()
    })
}

/// 把粘贴进来的图片存到数据目录，返回正文里引用的相对路径。
pub fn save_snippet_image_bytes(data: &Path, mime: &str, bytes: &[u8]) -> Option<String> {
    let dir = data.join("snippet-images");
    std::fs::create_dir_all(&dir).ok()?;
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let name = format!("{}.{ext}", podnook_core::hash_bytes(bytes));
    std::fs::write(dir.join(&name), bytes).ok()?;
    Some(format!("snippet-images/{name}"))
}

/// 正文里引用的本地图片（只认 `snippet-images/` 下的相对路径）。
pub fn snippet_image_refs(body: &str) -> Vec<String> {
    let mut refs = Vec::new();
    for line in body.lines() {
        let mut cursor = line;
        while let Some(start) = cursor.find("](") {
            let rest = &cursor[start + 2..];
            let Some(end) = rest.find(')') else {
                break;
            };
            let path = rest[..end].trim();
            if path.starts_with("snippet-images/") {
                refs.push(path.to_string());
            }
            cursor = &rest[end + 1..];
        }
    }
    refs
}

/// 富文本复制/粘贴时把图片的相对路径换成本地绝对路径，粘到别的应用里还能找到文件。
pub fn absolute_image_paths(body: &str) -> String {
    let Some(dir) = crate::history::data_directory() else {
        return body.to_string();
    };
    let base = format!("file://{}", dir.join("snippet-images").display()).replace(' ', "%20");
    body.replace("](snippet-images/", &format!("]({base}/"))
}

/// 删掉不再被正文引用的图片；内容相同的图片共用文件，其他片段还在用时保留。
pub fn cleanup_snippet_images(store: &Store, old: &str, new: &str) {
    let Some(dir) = crate::history::data_directory() else {
        return;
    };
    cleanup_snippet_images_in(&dir, store, old, new);
}

pub fn cleanup_snippet_images_in(data: &Path, store: &Store, old: &str, new: &str) {
    let mut keep = snippet_image_refs(new);
    keep.extend(
        store
            .list_snippets()
            .unwrap_or_default()
            .iter()
            .flat_map(|snippet| snippet_image_refs(&snippet.content)),
    );
    for path in snippet_image_refs(old) {
        if !keep.contains(&path) {
            let _ = std::fs::remove_file(data.join(&path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_local_image_rejects_remote_and_traversal() {
        assert!(resolve_local_image("https://example.com/a.png").is_none());
        assert!(resolve_local_image("http://example.com/a.png").is_none());
        assert!(resolve_local_image("snippet-images/../secret.png").is_none());
        assert!(resolve_local_image("snippet-images/sub/a.png").is_none());
        assert!(resolve_local_image("snippet-images/").is_none());
    }

    #[test]
    fn markdown_roundtrip_preserves_gfm_structures() {
        let md = "# H1\n\n#### H4\n\n- [ ] Task one\n- [x] Task two\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let doc = MarkdownFormat::default()
            .parse(schema(), md)
            .expect("parse GFM markdown");
        let out = serialize_doc(&doc);
        assert!(out.contains("# H1"), "got:\n{out}");
        assert!(out.contains("#### H4"), "got:\n{out}");
        assert!(out.contains("[ ]") && out.contains("[x]"), "got:\n{out}");
        assert!(out.contains("| A | B |"), "got:\n{out}");
    }

    #[test]
    fn snippet_image_refs_finds_multiple_refs_on_same_line() {
        let body =
            "![](snippet-images/a.png) and ![](snippet-images/b.jpg) and ![](https://x.com/c.png)";
        assert_eq!(
            snippet_image_refs(body),
            vec!["snippet-images/a.png", "snippet-images/b.jpg"]
        );
    }

    fn type_chars(session: &EditorSession, text: &str) {
        for ch in text.chars() {
            let s = ch.to_string();
            let state = session.state();
            let sel = state.selection().clone();
            let (from, to) = (sel.from(), sel.to());
            let mut handled = false;
            for plugin in state.plugins().to_vec() {
                if plugin.handle_text_input(&state, from, to, &s, &mut |tr| {
                    let _ = session.dispatch(tr);
                }) {
                    handled = true;
                    break;
                }
            }
            if !handled {
                let mut tr = state.tr();
                tr.insert_text(&s, Some(from), Some(to));
                let _ = session.dispatch(tr);
            }
        }
    }

    #[test]
    fn input_rules_convert_inline_code_bold_and_headings() {
        let session = build_session("");
        type_chars(&session, "`code`");
        let md = serialize_doc(session.state().doc());
        assert_eq!(
            md.trim(),
            "`code`",
            "inline code must serialize without escaping"
        );

        let session = build_session("");
        type_chars(&session, "**bold**");
        assert_eq!(serialize_doc(session.state().doc()).trim(), "**bold**");

        let session = build_session("");
        type_chars(&session, "#### H4");
        assert_eq!(serialize_doc(session.state().doc()).trim(), "#### H4");

        let session = build_session("");
        type_chars(&session, "---");
        assert_eq!(serialize_doc(session.state().doc()).trim(), "---");
    }
}
