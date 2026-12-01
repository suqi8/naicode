//! Project transcript interactions and page-loading feedback into the existing footer.
//! Loading never inserts transcript rows; the owner schedules motion only while a page is pending.
//! Surface owners supply the latest shortcut because legacy pagers reserve Escape for editing.
//! Known navigation labels style keys separately from prose; transcript and query text stay untouched.

use super::*;
use crate::bottom_pane::TranscriptFooter;
use crate::footer_hint::first_fitting_line;
use crate::key_hint::key_label_spans;
use crate::motion::MotionMode;
use crate::motion::shimmer_text;
use crate::style::accent_color;
use crossterm::event::KeyCode;
use unicode_width::UnicodeWidthStr;

impl TranscriptView {
    pub(crate) fn footer_with_navigation(
        &self,
        width: u16,
        motion: MotionMode,
        latest_navigation: &str,
    ) -> Option<TranscriptFooter> {
        if let Some(mode) = &self.copy_mode {
            // Copy-mode labels double as target identifiers; translate only for display.
            let target = match mode.label {
                "Whole response" => "整条回复",
                "User message" => "用户消息",
                "Code block" => "代码块",
                "Blockquote" => "引用块",
                other => other,
            };
            return Some(TranscriptFooter {
                text: vec![
                    Line::from(format!("复制{target}")).bold(),
                    navigation_line("↑/↓/j/k 选择 · g/G 跳到首尾 · enter 复制 · esc 关闭"),
                ]
                .into(),
                cursor_column: None,
                is_interactive: true,
            });
        }
        // A mouse-down anchor owns the gesture, but has no text to copy yet. Compare
        // source positions so movement across wrapping or padding is not a selection.
        let has_selected_text = self.selection.as_ref().is_some_and(|selection| {
            (selection.start.key, selection.start.offset)
                != (selection.end.key, selection.end.offset)
        });
        if let Some((query, cursor)) = self.search_footer(width) {
            return Some(TranscriptFooter {
                text: vec![
                    query,
                    if has_selected_text {
                        selection_hint(width)
                    } else {
                        self.search.status_line(width, self.history)
                    },
                ]
                .into(),
                cursor_column: Some(cursor),
                is_interactive: true,
            });
        }
        if self.select_mode.is_some() {
            let hints = if let Some(hints) = self.block_mark_hints() {
                hints
            } else if let Some(mark) = self.table_mark() {
                let (full, short, minimal) =
                    if mark.kind == super::select_mode::table::TableMarkKind::Text {
                        (
                            "方向键/hjkl 单元格内移动 · o 交换 · y 复制 · v/esc 清除",
                            "方向键 移动 · y 复制 · esc 清除",
                            "y 复制 · esc 清除",
                        )
                    } else {
                        (
                            concat!(
                                "方向键/hjkl 扩展单元格 · tab 展开到表格",
                                " · v 标记文本 · o 交换 · y 复制 · esc 清除"
                            ),
                            "方向键 扩展 · v 标记文本 · y 复制",
                            "v 标记文本 · y 复制",
                        )
                    };
                [full, short, minimal, "esc 清除"].map(str::to_owned)
            } else if !has_selected_text
                && let Some(label) = self.block_hint()
                && let Some(mark) = self
                    .disclosure
                    .keymap
                    .primary_hint(crate::keymap::KeymapContext::Pager, "mark_markdown")
            {
                let mark = mark.display_label();
                [
                    format!(
                        "方向键/hjkl 移动 · v 标记文本 · V 标记行 · {mark} 标记 {label} · / 查找 · q 关闭"
                    ),
                    format!("方向键 移动 · {mark} 标记 {label} · v 标记文本"),
                    format!("{mark} 标记 {label} · q 关闭"),
                    format!("{mark} 标记 {label}"),
                ]
            } else if has_selected_text {
                let copy = crate::key_hint::ctrl(KeyCode::Char('c')).display_label();
                [
                    format!(
                        "方向键/hjkl/w/b/e/shift+方向键 移动 · home/end/0/$/g/G/⌃home/⌃end 跳到首尾 · pgup/pgdn/⌃b/⌃f/⌃u/⌃d 翻页 · v/space/V 标记 · o 交换 · / 查找 · y/{copy} 复制 · enter 复制并回到最新 · esc 清除 · q 关闭"
                    ),
                    format!(
                        "方向键/hjkl 移动 · o 交换 · y/{copy} 复制 · enter 复制并回到最新 · esc 清除 · q 关闭"
                    ),
                    format!("y/{copy} 复制 · enter 复制并回到最新 · esc 清除 · q 关闭"),
                    "enter 复制 · q 关闭".to_owned(),
                ]
            } else {
                [
                    "方向键/hjkl/w/b/e 移动 · home/end/0/$/g/G/⌃home/⌃end 跳到首尾 · pgup/pgdn/⌃b/⌃f/⌃u/⌃d 翻页 · v/space/V/shift+方向键 标记 · / 查找 · n/N 下一个 · enter/q/esc 关闭"
                        .to_owned(),
                    "方向键/hjkl/w/b/e 移动 · 0/$/g/G 跳到首尾 · v/space/V 标记 · / 查找 · enter/q/esc 关闭"
                        .to_owned(),
                    "方向键/hjkl 移动 · v/space/V 标记 · / 查找 · enter/q/esc 关闭".to_owned(),
                    "v 标记 · enter/q 关闭".to_owned(),
                ]
            };
            return Some(TranscriptFooter {
                text: first_fitting_line(
                    hints.iter().map(String::as_str).map(navigation_line),
                    width,
                )
                .into(),
                cursor_column: None,
                is_interactive: true,
            });
        }
        let pending = self.is_loading_history() || self.history == TranscriptHistoryState::Failed;
        if has_selected_text {
            return Some(TranscriptFooter {
                text: if self.tail_visible && !pending {
                    selection_hint(width)
                } else {
                    first_fitting_line(
                        [
                            self.status_line_with_navigation(
                                &format!(
                                    "{} 复制 · enter 复制并跟随 · esc 清除",
                                    crate::key_hint::ctrl(KeyCode::Char('c')).display_label()
                                ),
                                motion,
                            ),
                            selection_hint(width),
                        ],
                        width,
                    )
                }
                .into(),
                cursor_column: None,
                is_interactive: true,
            });
        }
        if self.search.is_reading() && !pending && !self.is_activity_focused() {
            return Some(TranscriptFooter {
                text: self.search.status_line(width, self.history).into(),
                cursor_column: None,
                is_interactive: false,
            });
        }
        if self.is_activity_focused() && !pending {
            return self.disclosure_footer(width);
        }
        // Selection can pause following without hiding the current final row.
        let can_return =
            self.selection.is_none() && self.can_return_to_latest() && !self.tail_visible;
        (pending || self.unseen_activity || can_return).then(|| {
            let navigation = if self.can_return_to_latest() {
                latest_navigation
            } else {
                ""
            };
            let mut status = self.status_line_with_navigation(navigation, motion);
            // Loading must not resize the composer or move its caret. Shorten secondary text
            // before clipping either shortcut; failed loads prioritize their retry action.
            if status.width() > usize::from(width) {
                status = if self.is_loading_history() {
                    let loading = if navigation.is_empty() {
                        if "↑ 加载中…".width() <= usize::from(width) {
                            "加载中…"
                        } else {
                            "…"
                        }
                    } else if "↑ 加载中… · ".width() + navigation.width() <= usize::from(width)
                    {
                        "加载中… · "
                    } else {
                        "… "
                    };
                    let mut spans = vec!["↑ ".fg(accent_color())];
                    spans.extend(shimmer_text(loading, motion));
                    spans.extend(navigation_line(navigation).spans);
                    Line::from(spans)
                } else if self.history == TranscriptHistoryState::Failed {
                    let mut spans = vec!["重试：".dim()];
                    spans.extend(key_label_spans(&JumpTarget::Beginning.hint_label()));
                    Line::from(spans)
                } else if navigation.is_empty() {
                    Line::from("有新动态").dim()
                } else if self.unseen_activity {
                    let mut spans = vec!["新 · ".dim()];
                    spans.extend(navigation_line(navigation).spans);
                    Line::from(spans)
                } else {
                    navigation_line(navigation)
                };
            }
            let retry = if self.history == TranscriptHistoryState::Failed {
                format!(
                    "{} 重试",
                    crate::key_hint::ctrl(KeyCode::Home).display_label()
                )
            } else {
                navigation.to_owned()
            };
            TranscriptFooter {
                text: first_fitting_line(
                    [status, navigation_line(&retry), navigation_line(navigation)],
                    width,
                )
                .into(),
                cursor_column: None,
                is_interactive: false,
            }
        })
    }

    pub(crate) fn status_line_with_navigation(
        &self,
        navigation: &str,
        motion: MotionMode,
    ) -> Line<'static> {
        if self.is_loading_history() {
            let mut spans = vec!["↑ ".fg(accent_color())];
            spans.extend(shimmer_text("正在加载更早的消息…", motion));
            if self.unseen_activity {
                spans.push(" · 有新动态".dim());
            }
            if !navigation.is_empty() {
                spans.push(" · ".dim());
                spans.extend(navigation_line(navigation).spans);
            }
            return Line::from(spans);
        }
        if self.selection.is_some() && self.history == TranscriptHistoryState::Failed {
            let mut spans = navigation_line(navigation).spans;
            spans.push(" · 重试：".dim());
            spans.extend(key_label_spans(&JumpTarget::Beginning.hint_label()));
            return Line::from(spans);
        }
        let history = match self.history {
            TranscriptHistoryState::Failed => {
                let mut spans = vec!["重新加载历史：".dim()];
                spans.extend(key_label_spans(&JumpTarget::Beginning.hint_label()));
                spans.push("。 ".dim());
                spans
            }
            TranscriptHistoryState::Partial => vec!["有更早的消息可查看。 ".dim()],
            TranscriptHistoryState::LoadingOlder
            | TranscriptHistoryState::LoadingBeginning
            | TranscriptHistoryState::Complete
            | TranscriptHistoryState::Idle => Vec::new(),
        };
        let activity = if self.unseen_activity {
            if history.is_empty() && navigation.is_empty() {
                "有新动态"
            } else {
                "有新动态 · "
            }
        } else {
            ""
        };
        let mut spans = vec![activity.dim()];
        spans.extend(history);
        spans.extend(navigation_line(navigation).spans);
        Line::from(spans)
    }

    pub(crate) fn is_loading_history(&self) -> bool {
        matches!(
            self.history,
            TranscriptHistoryState::LoadingOlder | TranscriptHistoryState::LoadingBeginning
        )
    }
}

fn selection_hint(width: u16) -> Line<'static> {
    first_fitting_line(
        [
            &format!(
                "{} 复制 · enter 复制并跟随 · esc 清除",
                crate::key_hint::ctrl(KeyCode::Char('c')).display_label()
            ),
            "enter 复制并跟随 · esc 清除",
            "enter 复制+↓ · esc",
            "esc 清除",
        ]
        .map(navigation_line),
        width,
    )
}

/// Style only the explicit key-label prefixes of trusted navigation hints.
///
/// Callers supply UI-authored hints, including runtime key chords followed by a known action.
/// Unknown segments remain dim prose; this must never be applied to transcript or query content.
pub(super) fn navigation_line(navigation: &str) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, hint) in navigation.split(" · ").enumerate() {
        if index > 0 {
            spans.push(" · ".dim());
        }
        let action = [
            " copy & follow",
            " copy & latest",
            " clear selection",
            " copy+↓",
            " extend cells",
            " extend",
            " expand",
            " shrink",
            " move in cell",
            " move",
            " ends",
            " page",
            " mark",
            " find",
            " swap",
            " previous",
            " accept",
            " cancel",
            " older",
            " newer",
            " latest",
            " retry",
            " select",
            " copy",
            " clear",
            " next",
            " close",
            // Localized hints (this module's own hints and surface owners such as the
            // sidebar's "Esc 关闭"). Longer suffixes come first.
            " 复制并跟随",
            " 复制并回到最新",
            " 复制+↓",
            " 扩展单元格",
            " 扩展",
            " 展开",
            " 收缩",
            " 单元格内移动",
            " 移动",
            " 跳到首尾",
            " 翻页",
            " 标记文本",
            " 标记行",
            " 标记",
            " 查找",
            " 交换",
            " 确认",
            " 取消",
            " 较早",
            " 较新",
            " 最新",
            " 重试",
            " 选择",
            " 复制",
            " 清除",
            " 下一个",
            " 关闭",
        ]
        .into_iter()
        .find(|action| hint.ends_with(*action));
        if let Some(action) = action {
            spans.extend(key_label_spans(&hint[..hint.len() - action.len()]));
            spans.push(action.dim());
        } else if let Some(at) = hint.rfind(" 标记").or_else(|| hint.rfind(" 展开到")) {
            // The Markdown target can be several words (e.g. "list item").
            let (key, action) = hint.split_at(at);
            spans.extend(key_label_spans(key));
            spans.push(action.to_owned().dim());
        } else if hint == "esc" {
            spans.extend(key_label_spans(hint));
        } else {
            spans.push(hint.to_owned().dim());
        }
    }
    Line::from(spans)
}

#[cfg(test)]
#[path = "footer_tests.rs"]
mod tests;
