//! 历史与片段查询、零分配搜索匹配、时间分组与格式化辅助函数。

use std::sync::Arc;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use nsh_core::platform::HourCycle;
use nsh_core::prelude::*;
use podnook_core::db::Store;
use podnook_core::{Clip, ClipKind, Snippet};

use super::{Row, Source, State};

pub(super) fn load_clips(store: &Store) -> Vec<Arc<Clip>> {
    match store.list(i64::MAX) {
        Ok(clips) => clips.into_iter().map(Arc::new).collect(),
        Err(e) => {
            log::error!("list history: {e}");
            Vec::new()
        }
    }
}

pub(super) fn load_snippets(store: &Store) -> Vec<Arc<Snippet>> {
    match store.list_snippets() {
        Ok(snippets) => snippets.into_iter().map(Arc::new).collect(),
        Err(e) => {
            log::error!("list snippets: {e}");
            Vec::new()
        }
    }
}

pub(super) fn sync_if_stale(state: &State, store: &Store) {
    let now = crate::history::generation();
    if now != state.last_gen.get() {
        reload(state, store);
    }
}

pub(super) fn reload(state: &State, store: &Store) {
    let clips = load_clips(store);
    let snippets = load_snippets(store);
    state.last_gen.replace(crate::history::generation());
    batch(|| {
        state.clips.set(clips);
        state.snippets.set(snippets);
    });
}

pub(super) fn selected_clip(state: &State) -> Option<Arc<Clip>> {
    let id = state.selected.get()?;
    state
        .clips
        .with(|clips| clips.iter().find(|clip| clip.id == id).cloned())
}

pub(super) fn selected_snippet(state: &State) -> Option<Arc<Snippet>> {
    let id = state.selected.get()?;
    state
        .snippets
        .with(|snippets| snippets.iter().find(|snippet| snippet.id == id).cloned())
}

pub(super) fn visible_ids(rows: &[Row]) -> Vec<i64> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Clip(clip) => Some(clip.id),
            Row::Snippet(snippet) => Some(snippet.id),
            Row::Section(_) => None,
        })
        .collect()
}

pub(super) fn row_index_of(rows: &[Row], target_id: i64) -> Option<usize> {
    rows.iter().position(|row| match row {
        Row::Clip(clip) => clip.id == target_id,
        Row::Snippet(snippet) => snippet.id == target_id,
        Row::Section(_) => false,
    })
}

/// 呼出时默认选中的条目：第一条未固定的（最新的捕获）；全部固定时取第一条。
pub(super) fn default_selection(rows: &[Row]) -> Option<i64> {
    let mut first = None;
    for row in rows {
        let id = match row {
            Row::Clip(clip) => {
                first.get_or_insert(clip.id);
                if !clip.pinned {
                    return Some(clip.id);
                }
                clip.id
            }
            Row::Snippet(snippet) => snippet.id,
            Row::Section(_) => continue,
        };
        first.get_or_insert(id);
    }
    first
}

/// 删除后选中的条目，以及是否要滚回顶部。删最后一条时选中第一条并回到顶部；
/// 其余情况选中下一条，不动滚动位置。
pub(super) fn selection_after_delete(
    rows_before: &[Row],
    rows_after: &[Row],
    deleted: i64,
) -> (Option<i64>, bool) {
    let before = visible_ids(rows_before);
    let after = visible_ids(rows_after);
    let index = before.iter().position(|id| *id == deleted);
    if index.is_some_and(|index| index + 1 == before.len()) {
        return (after.first().copied(), true);
    }
    (index.and_then(|index| after.get(index).copied()), false)
}

/// 预处理后的大小写无关搜索词：纯 ASCII 与无大小写脚本（中文/数字）均走零分配快速路径。
pub(super) struct SearchNeedle {
    lower: String,
    is_ascii: bool,
    has_case: bool,
}

impl SearchNeedle {
    pub(super) fn new(raw: &str) -> Self {
        let trimmed = raw.trim();
        let lower = trimmed.to_lowercase();
        let is_ascii = lower.is_ascii();
        let has_case = lower.chars().any(|c| c.is_lowercase() || c.is_uppercase());
        Self {
            lower,
            is_ascii,
            has_case,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }

    pub(super) fn matches(&self, haystack: &str) -> bool {
        if self.lower.is_empty() {
            return true;
        }
        if self.is_ascii {
            let needle = self.lower.as_bytes();
            let hay = haystack.as_bytes();
            if needle.len() > hay.len() {
                return false;
            }
            let first = needle[0];
            let upper = first.to_ascii_uppercase();
            let end = hay.len() - needle.len();
            let mut i = 0;
            while i <= end {
                let b = hay[i];
                if (b == first || b == upper) && hay[i..i + needle.len()].eq_ignore_ascii_case(needle)
                {
                    return true;
                }
                i += 1;
            }
            return false;
        }
        if !self.has_case {
            return haystack.contains(&self.lower);
        }
        if haystack.is_ascii() {
            return false;
        }
        haystack.to_lowercase().contains(&self.lower)
    }
}

pub(super) fn build_rows(
    clips: &[Arc<Clip>],
    snippets: &[Arc<Snippet>],
    source: Source,
    query: &str,
    filter: Option<ClipKind>,
) -> Vec<Row> {
    let needle = SearchNeedle::new(query);
    if source == Source::Snippets {
        let matched: Vec<Arc<Snippet>> = snippets
            .iter()
            .filter(|snippet| needle.is_empty() || snippet_matches(snippet, &needle))
            .cloned()
            .collect();
        let (pinned, rest): (Vec<Arc<Snippet>>, Vec<Arc<Snippet>>) =
            matched.into_iter().partition(|snippet| snippet.pinned);
        let mut rows = Vec::new();
        if !pinned.is_empty() {
            rows.push(Row::Section(t!("group.pinned")));
            rows.extend(pinned.into_iter().map(Row::Snippet));
        }
        if !rest.is_empty() {
            rows.push(Row::Section(t!("source.snippets")));
            rows.extend(rest.into_iter().map(Row::Snippet));
        }
        return rows;
    }
    let today = local_today();
    let mut pinned = Vec::new();
    let mut today_rows = Vec::new();
    let mut older = Vec::new();

    for clip in clips {
        if filter.is_some_and(|kind| kind != clip.kind) {
            continue;
        }
        if !needle.is_empty() && !matches_query(clip, &needle) {
            continue;
        }
        if clip.pinned {
            pinned.push(Arc::clone(clip));
        } else if local_date(clip.last_copied_at) == Some(today) {
            today_rows.push(Arc::clone(clip));
        } else {
            older.push(Arc::clone(clip));
        }
    }

    let mut rows = Vec::new();
    push_group(&mut rows, t!("group.pinned"), pinned);
    push_group(&mut rows, t!("group.today"), today_rows);
    push_group(&mut rows, t!("group.earlier"), older);
    rows
}

fn snippet_matches(snippet: &Snippet, needle: &SearchNeedle) -> bool {
    needle.matches(&snippet.name)
        || needle.matches(&snippet.keyword)
        || needle.matches(&snippet.content)
}

fn push_group(rows: &mut Vec<Row>, label: String, group: Vec<Arc<Clip>>) {
    if group.is_empty() {
        return;
    }
    rows.push(Row::Section(label));
    rows.extend(group.into_iter().map(Row::Clip));
}

fn matches_query(clip: &Clip, needle: &SearchNeedle) -> bool {
    if needle.matches(&clip.preview) {
        return true;
    }
    if clip.source_app.as_deref().is_some_and(|app| needle.matches(app)) {
        return true;
    }
    if needle.matches(&kind_label(clip.kind)) {
        return true;
    }
    if clip.file_uris.iter().any(|uri| needle.matches(uri)) {
        return true;
    }
    clip.content.as_deref().is_some_and(|body| needle.matches(body))
}

fn local_date(secs: i64) -> Option<jiff::civil::Date> {
    Timestamp::from_second(secs)
        .ok()
        .map(|ts| ts.to_zoned(TimeZone::system()).date())
}

fn local_today() -> jiff::civil::Date {
    Timestamp::now().to_zoned(TimeZone::system()).date()
}

pub(super) fn format_time(secs: i64) -> String {
    let Ok(ts) = Timestamp::from_second(secs) else {
        return String::new();
    };
    let zoned = ts.to_zoned(TimeZone::system());
    let h24 = uses_24_hour_clock();
    let time = if h24 {
        zoned.strftime("%H:%M").to_string()
    } else {
        zoned.strftime("%I:%M %p").to_string()
    };
    if zoned.date() == local_today() {
        return time;
    }
    if h24 {
        format!("{} {time}", zoned.strftime("%m-%d"))
    } else {
        format!("{} {time}", zoned.strftime("%b %d"))
    }
}

pub(super) fn word_count(text: &str) -> usize {
    let mut count = 0;
    let mut in_word = false;
    for c in text.chars() {
        let cjk = matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
        );
        if cjk {
            count += 1;
            in_word = false;
        } else if c.is_alphanumeric() || c == '_' {
            if !in_word {
                count += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    count
}

pub(super) fn human_size(bytes: i64) -> String {
    let bytes = bytes.max(0);
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(super) fn kind_label(kind: ClipKind) -> String {
    match kind {
        ClipKind::Text => t!("kind.text"),
        ClipKind::Link => t!("kind.link"),
        ClipKind::Image => t!("kind.image"),
        ClipKind::File => t!("kind.file"),
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// 列表里的单行标题：文本用入库时的预览，图片/文件按当前语言现算。
pub(super) fn clip_title(clip: &Clip) -> String {
    match clip.kind {
        ClipKind::Image => match (clip.image_w, clip.image_h) {
            (Some(w), Some(h)) => t!("preview.image_size", w = w, h = h),
            _ => t!("preview.image"),
        },
        ClipKind::File => match clip.file_uris.as_slice() {
            [] => t!("preview.file"),
            [one] => file_name(one),
            [first, rest @ ..] => {
                let others = rest.len();
                if others == 1 {
                    t!("preview.files_more_one", first = file_name(first))
                } else {
                    t!(
                        "preview.files_more",
                        first = file_name(first),
                        total = others + 1,
                        others = others
                    )
                }
            }
        },
        ClipKind::Text | ClipKind::Link => clip.preview.clone(),
    }
}

fn uses_24_hour_clock() -> bool {
    matches!(
        nsh_core::element::locale_settings().hour_cycle,
        HourCycle::H23 | HourCycle::H24
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: i64, pinned: bool) -> Arc<Clip> {
        Arc::new(Clip {
            id,
            kind: ClipKind::Text,
            content: Some("x".into()),
            preview: "x".into(),
            hash: String::new(),
            image_path: None,
            image_w: None,
            image_h: None,
            image_bytes: None,
            file_uris: Vec::new(),
            source_app: None,
            source_bundle: None,
            byte_size: 1,
            truncated: false,
            created_at: 0,
            last_copied_at: 0,
            pinned,
            copy_count: 1,
        })
    }

    fn rows(ids: &[(i64, bool)]) -> Vec<Row> {
        let mut rows = vec![Row::Section("Pinned".into())];
        for (id, pinned) in ids {
            if !pinned {
                rows.push(Row::Section("Today".into()));
                break;
            }
            rows.push(Row::Clip(clip(*id, *pinned)));
        }
        rows.extend(
            ids.iter()
                .filter(|(_, pinned)| !pinned)
                .map(|(id, pinned)| Row::Clip(clip(*id, *pinned))),
        );
        rows
    }

    #[test]
    fn default_selection_skips_pinned() {
        let rows = vec![
            Row::Section("Pinned".into()),
            Row::Clip(clip(1, true)),
            Row::Clip(clip(2, true)),
            Row::Section("Today".into()),
            Row::Clip(clip(3, false)),
            Row::Clip(clip(4, false)),
        ];
        assert_eq!(default_selection(&rows), Some(3));
    }

    #[test]
    fn default_selection_falls_back_to_the_first_pinned() {
        let rows = vec![
            Row::Section("Pinned".into()),
            Row::Clip(clip(1, true)),
            Row::Clip(clip(2, true)),
        ];
        assert_eq!(default_selection(&rows), Some(1));
    }

    #[test]
    fn default_selection_is_empty_without_clips() {
        assert_eq!(default_selection(&[]), None);
    }

    #[test]
    fn search_needle_matches_ascii_cjk_and_mixed_unicode() {
        let ascii = SearchNeedle::new("  PodNook  ");
        assert!(ascii.matches("welcome to podnook v0.4"));
        assert!(ascii.matches("\u{4e2d}\u{6587} PODNOOK \u{540e}\u{7f00}"));
        assert!(!ascii.matches("podnoo"));

        let cjk = SearchNeedle::new("\u{526a}\u{8d34}\u{677f}");
        assert!(cjk.matches("macOS \u{526a}\u{8d34}\u{677f} history"));
        assert!(!cjk.matches("clipboard history"));

        let mixed = SearchNeedle::new("Rust \u{7247}\u{6bb5}");
        assert!(mixed.matches("use RUST \u{7247}\u{6bb5} items"));
        assert!(!mixed.matches("only ascii text"));
    }

    #[test]
    fn deleting_selects_the_next_entry() {
        let before = rows(&[(1, true), (2, false), (3, false), (4, false)]);
        let after = rows(&[(1, true), (3, false), (4, false)]);
        assert_eq!(selection_after_delete(&before, &after, 2), (Some(3), false));
    }

    #[test]
    fn deleting_the_last_entry_selects_the_newest() {
        let before = rows(&[(1, true), (2, false), (3, false)]);
        let after = rows(&[(1, true), (2, false)]);
        assert_eq!(selection_after_delete(&before, &after, 3), (Some(1), true));
    }

    #[test]
    fn deleting_the_only_unpinned_entry_selects_the_first_pinned() {
        let before = rows(&[(1, true), (2, false)]);
        let after = rows(&[(1, true)]);
        assert_eq!(selection_after_delete(&before, &after, 2), (Some(1), true));
    }
}
