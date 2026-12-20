//! 右侧内容预览、元信息栏与剪贴板/片段内联编辑壳层。

use std::time::Duration;

use nsh_base::input;
use nsh_core::PressEvent;
use nsh_core::prelude::*;
use podnook_core::{
    Clip, ClipKind, Snippet, UpdateTextError, now_secs, preview_for_text,
};

use crate::theme;

use super::markdown::{self, cleanup_snippet_images};
use super::query::{
    format_time, human_size, kind_label, reload, selected_clip, selected_snippet, word_count,
};
use super::{Source, State, flash};

/// 片段编辑态：所见即所得 Markdown 编辑器，支持 `⌘/` 切换源码与 `{` 占位符。
pub(super) fn snippet_form_view(state: State) -> impl IntoElement {
    let back_state = state.clone();
    let discard_state = state.clone();
    let save_state = state.clone();
    markdown::snippet_editor_view(
        state.snippet_editor.clone(),
        move || request_cancel_snippet_editor(&back_state),
        move || force_discard_snippet_editor(&discard_state),
        move || save_snippet_editor(&save_state),
    )
}

/// 进入剪贴板条目的编辑态：正文使用 `edit_content`。
pub(super) fn start_clip_editor(state: &State, clip: &Clip) {
    state.snippet_editor.close();
    state.edit_clip.set(Some(clip.id));
    state
        .edit_content
        .set(clip.content.clone().unwrap_or_default());
    state.actions_open.set(false);
}

pub(super) fn cancel_clip_editor(state: &State) {
    state.edit_clip.set(None);
}

pub(super) fn save_clip_editor(state: &State) {
    let Some(id) = state.edit_clip.get() else {
        return;
    };
    let Some(store) = crate::history::init() else {
        return;
    };
    match store.update_text(id, &state.edit_content.get()) {
        Ok(()) => {
            state.edit_clip.set(None);
            crate::history::bump();
            reload(state, store.as_ref());
        }
        Err(UpdateTextError::Empty | UpdateTextError::Duplicate(_)) => {
            flash(state, t!("editor.duplicate"));
        }
        Err(UpdateTextError::Db(e)) => {
            log::error!("update clip: {e}");
            flash(state, t!("flash.save_failed"));
        }
    }
}

pub(super) fn clip_form(state: State) -> impl IntoElement {
    let content = state.edit_content;
    let back_state = state.clone();
    let cancel_state = state.clone();
    let save_state = state.clone();
    view()
        .flex_1()
        .flex_col()
        .p_6()
        .gap_4()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .on_press(move |_event: &PressEvent| cancel_clip_editor(&back_state))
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
                    text(t!("editor.title"))
                        .text_size(px(11.0))
                        .text_color(theme::muted_fg()),
                ),
        )
        .child(
            view()
                .flex_1()
                .flex_col()
                .rounded(px(8.0))
                .bg(theme::glass_card())
                .border_1()
                .border_color(theme::border())
                .p_3()
                .child(
                    input()
                        .test_id("clip-body")
                        .multiline(true)
                        .flex_1()
                        .value(content)
                        .auto_correct(false)
                        .on_change(move |value: &str| content.set(value.to_string()))
                        .text_size(px(13.0))
                        .text_color(theme::fg())
                        .auto_focus(true),
                ),
        )
        .child(
            text(t!("editor.hint"))
                .text_size(px(11.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(editor_button(t!("editor.cancel"), false, move || {
                    cancel_clip_editor(&cancel_state)
                }))
                .child(editor_button(t!("editor.save"), true, move || {
                    save_clip_editor(&save_state)
                })),
        )
}

/// 进入片段编辑态：`existing` 为 `Some` 时编辑它，`content` 为预填正文。
pub(super) fn start_snippet_editor(
    state: &State,
    existing: Option<Snippet>,
    content: Option<String>,
) {
    state.edit_clip.set(None);
    state.actions_open.set(false);
    state.snippet_editor.open_with(existing, content);
}

pub(super) fn request_cancel_snippet_editor(state: &State) {
    if state.snippet_editor.handle_escape_or_back() {
        force_discard_snippet_editor(state);
    }
}

pub(super) fn force_discard_snippet_editor(state: &State) {
    if let Some(store) = crate::history::init() {
        let original = state.snippet_editor.initial_markdown.get();
        let current = state.snippet_editor.current_markdown();
        cleanup_snippet_images(store.as_ref(), &current, &original);
    }
    state.snippet_editor.close();
    let search = state.search;
    set_timeout(Duration::from_millis(10), move || search.focus());
}

pub(super) fn save_snippet_editor(state: &State) {
    let Some(store) = crate::history::init() else {
        return;
    };
    let body = state.snippet_editor.current_markdown();
    if body.trim().is_empty() {
        flash(state, t!("snippet.empty"));
        return;
    }
    let name = state.snippet_editor.name.get();
    let name = if name.trim().is_empty() {
        preview_for_text(&body)
    } else {
        name.trim().to_string()
    };
    let keyword = state.snippet_editor.keyword.get();
    let id = state.snippet_editor.snippet_id.get();
    let previous = id
        .and_then(|id| {
            store
                .list_snippets()
                .ok()?
                .into_iter()
                .find(|snippet| snippet.id == id)
        })
        .map(|snippet| snippet.content);
    let now = now_secs();
    let result = match id {
        Some(id) => store.update_snippet(id, &name, body.trim(), &keyword, now),
        None => store
            .create_snippet(&name, body.trim(), &keyword, now)
            .map(|_| ()),
    };
    match result {
        Ok(()) => {
            if let Some(previous) = previous {
                cleanup_snippet_images(store.as_ref(), &previous, &body);
            }
            state.snippet_editor.close();
            crate::history::bump();
            reload(state, store.as_ref());
            let search = state.search;
            set_timeout(Duration::from_millis(10), move || search.focus());
        }
        Err(e) => {
            log::error!("save snippet: {e}");
            flash(state, t!("snippet.failed"));
        }
    }
}

fn editor_button(
    label: String,
    primary: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .on_press(on_press)
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .bg(if primary {
            theme::primary()
        } else {
            theme::card()
        })
        .border_1()
        .border_color(theme::border())
        .child(
            text(label)
                .text_size(px(12.0))
                .text_color(if primary {
                    theme::on_primary()
                } else {
                    theme::fg()
                }),
        )
}

pub(super) fn preview_pane(state: State) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .child(dynamic(move || preview_content(state.clone())))
}

fn is_filtered_view(state: &State) -> bool {
    !state.query.get().trim().is_empty()
        || (state.source.get() == Source::History && state.filter.get().is_some())
}

fn preview_content(state: State) -> impl IntoElement {
    let root = view().flex_1().flex_col();
    if state.source.get() == Source::Snippets {
        return root.child(snippet_preview(state.clone()));
    }
    match selected_clip(&state) {
        None => {
            let empty_text = if is_filtered_view(&state) {
                t!("panel.no_results")
            } else {
                t!("panel.empty")
            };
            root.items_center().justify_center().child(
                text(empty_text)
                    .text_size(px(13.0))
                    .text_color(theme::muted_fg()),
            )
        }
        Some(clip) => root
            .child(view().flex_1().p_6().child(preview_body(&clip)))
            .child(information(&clip)),
    }
}

fn snippet_preview(state: State) -> impl IntoElement {
    let mut root = view().flex_1().flex_col();
    match selected_snippet(&state) {
        None => {
            let empty_text = if is_filtered_view(&state) {
                t!("panel.no_results")
            } else {
                t!("panel.empty_snippets")
            };
            root = root.items_center().justify_center().child(
                text(empty_text)
                    .text_size(px(13.0))
                    .text_color(theme::muted_fg()),
            );
        }
        Some(snippet) => {
            root = root
                .gap_4()
                .child(
                    view().px_6().pt_6().child(
                        text(snippet.name.clone())
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::fg()),
                    ),
                )
                .child(
                    scroll().flex_1().child(
                        view()
                            .px_6()
                            .py_2()
                            .child(markdown::snippet_markdown_preview(snippet.content.clone())),
                    ),
                );
        }
    }
    root
}

fn preview_body(clip: &Clip) -> impl IntoElement {
    let mut body = view().flex_1().w_full();
    match clip.kind {
        ClipKind::Text | ClipKind::Link => {
            let text_value = clip.content.clone().unwrap_or_default();
            let truncated = clip.truncated;
            body = body.child(
                scroll().flex_1().child(
                    view()
                        .p_2()
                        .gap_2()
                        .child(
                            text(text_value)
                                .text_size(px(14.0))
                                .text_color(theme::fg())
                                .selectable(true),
                        )
                        .when(truncated, |v| {
                            v.child(
                                text(t!(
                                    "panel.truncated_note",
                                    size = human_size(
                                        clip.content.as_ref().map_or(0, |c| c.len() as i64)
                                    )
                                ))
                                .text_size(px(12.0))
                                .text_color(theme::muted_fg()),
                            )
                        }),
                ),
            );
        }
        ClipKind::Image => {
            if let Some(path) = &clip.image_path {
                body = body.child(
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(
                            image(path.clone())
                                .object_fit(ResizeMode::Contain)
                                .w_full()
                                .h_full(),
                        ),
                );
            }
        }
        ClipKind::File => {
            body = body.child(
                view()
                    .flex_1()
                    .gap_2()
                    .child(
                        text(if clip.file_uris.len() > 1 {
                            t!("preview.file_many", count = clip.file_uris.len())
                        } else {
                            t!("preview.file_one")
                        })
                        .text_size(px(13.0))
                        .text_color(theme::muted_fg()),
                    )
                    .children(clip.file_uris.iter().map(|path| {
                        text(path.clone())
                            .text_size(px(14.0))
                            .text_color(theme::fg())
                    })),
            );
        }
    }
    body
}

fn information(clip: &Clip) -> impl IntoElement {
    let source = clip
        .source_app
        .clone()
        .unwrap_or_else(|| t!("meta.unknown"));
    let mut info = view()
        .flex_col()
        .gap_3()
        .px_6()
        .py_5()
        .border_t(px(1.0))
        .border_t_color(theme::border())
        .child(
            text(t!("meta.info"))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::muted_fg()),
        )
        .child(info_row(t!("meta.source"), source))
        .child(info_row(t!("meta.kind"), kind_label(clip.kind)))
        .child(info_row(t!("meta.copies"), clip.copy_count.to_string()));

    if clip.kind == ClipKind::Image {
        if let (Some(w), Some(h)) = (clip.image_w, clip.image_h) {
            info = info.child(info_row(t!("meta.dimensions"), format!("{w} × {h}")));
        }
    }
    if clip.kind == ClipKind::File {
        info = info.child(info_row(
            t!("meta.files"),
            clip.file_uris.len().to_string(),
        ));
    }
    if matches!(clip.kind, ClipKind::Text | ClipKind::Link) {
        if let Some(content) = &clip.content {
            info = info
                .child(info_row(
                    t!("meta.characters"),
                    content.chars().count().to_string(),
                ))
                .child(info_row(t!("meta.words"), word_count(content).to_string()));
        }
    }
    if !clip.file_uris.is_empty() {
        info = info.child(info_row(t!("meta.path"), clip.file_uris.join("\n")));
    }
    info.child(info_row(t!("meta.size"), human_size(clip.byte_size)))
        .child(info_row(
            t!("meta.copied_at"),
            format_time(clip.last_copied_at),
        ))
}

fn info_row(label: String, value: String) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            text(label)
                .text_size(px(13.0))
                .text_color(theme::muted_fg()),
        )
        .child(
            text(value)
                .truncate()
                .text_size(px(13.0))
                .text_color(theme::fg()),
        )
}

#[cfg(test)]
mod markdown_tests {
    #[test]
    fn snippets_convert_to_html() {
        let html = ::markdown::to_html("**bold** and [link](https://nsh.dev)");
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<a href=\"https://nsh.dev\">"));
    }

    #[test]
    fn snippet_image_refs_only_match_saved_images() {
        let body = "text\n![a](snippet-images/abc.png)\n![b](https://example.com/x.png)";
        assert_eq!(
            super::markdown::snippet_image_refs(body),
            vec!["snippet-images/abc.png"]
        );
        assert!(super::markdown::resolve_local_image("https://example.com/x.png").is_none());
    }

    #[test]
    fn pasted_images_save_under_the_data_directory() {
        let dir = std::env::temp_dir().join(format!("podnook-images-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = vec![0x89, b'P', b'N', b'G'];
        let path = super::markdown::save_snippet_image_bytes(&dir, "image/png", &bytes)
            .expect("image saved");
        assert!(path.starts_with("snippet-images/"));
        assert!(path.ends_with(".png"));
        assert_eq!(std::fs::read(dir.join(&path)).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_keeps_images_other_snippets_reference() {
        let dir = std::env::temp_dir().join(format!("podnook-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("snippet-images")).unwrap();
        let store = podnook_core::db::Store::open_in_memory(dir.clone()).unwrap();
        let keep = dir.join("snippet-images/keep.png");
        let drop = dir.join("snippet-images/drop.png");
        std::fs::write(&keep, [1]).unwrap();
        std::fs::write(&drop, [2]).unwrap();
        store
            .create_snippet("kept", "![a](snippet-images/keep.png)", "", 0)
            .unwrap();

        let old = "![a](snippet-images/keep.png)\n![b](snippet-images/drop.png)";
        super::markdown::cleanup_snippet_images_in(&dir, &store, old, "");

        assert!(keep.exists());
        assert!(!drop.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
