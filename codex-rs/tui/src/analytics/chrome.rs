//! Report navigation and bounded keyboard/mouse help for the full-screen usage view.
//! Each report retains its own reading position; help never replaces its selection or draft.

use super::AnalyticsView;
use super::controls::Control;
use super::sections::Section;
use crate::keymap::ListAction;
use ratatui::text::Line;

impl AnalyticsView {
    pub(super) fn tab_label(&self, section: Section) -> &'static str {
        match section {
            Section::Summary => "概览",
            Section::Usage if self.business() => "Token",
            Section::Usage => "用量",
            Section::Credits => "积分",
            Section::Activity => "消息",
            Section::Plugins => "插件",
            Section::Skills => "技能",
            Section::Chats => "会话",
            Section::Plan => "限额",
        }
    }

    /// Each surface owns its reading position; switching surfaces never copies it.
    pub(super) fn scroll_offset(&self) -> usize {
        if self.show_help {
            self.help_scroll
        } else if self.zoomed {
            self.sections[self.section].scroll_offset
        } else {
            self.dashboard_scroll
        }
    }

    pub(super) fn scroll_offset_mut(&mut self) -> &mut usize {
        if self.show_help {
            &mut self.help_scroll
        } else if self.zoomed {
            &mut self.sections[self.section].scroll_offset
        } else {
            &mut self.dashboard_scroll
        }
    }

    pub(super) fn toggle_dashboard(&mut self) {
        self.zoomed = !self.zoomed;
        self.follow_selection = !self.zoomed;
    }

    pub(super) fn select_section(&mut self, section: Section) {
        if section != self.section {
            self.section = section;
            self.follow_selection = !self.zoomed;
            self.show_help = false;
        }
    }

    pub(super) fn chat_has_details(&self) -> bool {
        let cursor = self.sections[Section::Chats].cursor;
        if self.business() {
            self.chats
                .ready()
                .and_then(|chats| chats.rows.get(cursor))
                .and_then(|chat| chat.usage.as_ref())
                .is_some()
        } else {
            self.task_rows()
                .get(cursor)
                .and_then(|chat| super::task_panel::available(chat))
                .is_some()
        }
    }

    pub(super) fn hint(&self, action: ListAction) -> String {
        self.keymap
            .primary_hint(action)
            .map(crate::key_hint::ShortcutHint::display_label)
            .unwrap_or_default()
    }

    pub(super) fn help_shortcut_available(&self) -> bool {
        [
            crossterm::event::KeyModifiers::NONE,
            crossterm::event::KeyModifiers::SHIFT,
        ]
        .into_iter()
        .all(|modifiers| {
            self.keymap
                .action_for(crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('?'),
                    modifiers,
                ))
                .is_none()
        })
    }

    pub(super) fn help_lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut controls = vec![
            format!(
                "Tab / {} · 下一个 / 上一个报告",
                crate::key_hint::shift(crossterm::event::KeyCode::Tab).display_label()
            ),
            format!(
                "1–{} · 直接打开对应报告",
                self.visible_sections().len()
            ),
            format!(
                "{} / {} · 选择图表日期或限额窗口",
                self.hint(ListAction::MoveLeft),
                self.hint(ListAction::MoveRight)
            ),
            format!(
                "{} / {} · 选择会话或限额周期；在概览中滚动",
                self.hint(ListAction::MoveUp),
                self.hint(ListAction::MoveDown)
            ),
            format!(
                "{} · 展开或收起详情",
                self.hint(ListAction::Accept)
            ),
            format!(
                "{} / {} · 滚动报告",
                self.hint(ListAction::PageUp),
                self.hint(ListAction::PageDown)
            ),
            "全屏模式下：鼠标滚轮 · 滚动；可点击标签页或报告控件".into(),
        ];
        if self.control_available(Control::Range) {
            controls.push("r · 在 7 天和 30 天之间切换".into());
        }
        if self.control_available(Control::Group) {
            controls.push("g · 切换分组 / 概览统计方式".into());
        }
        if self.control_available(Control::Model) {
            controls.push("m · 切换模型筛选".into());
        }
        if self.control_available(Control::TaskMetric) {
            controls.push("s · 切换会话排序指标".into());
        }
        if self.control_available(Control::ZeroCreditGroups) {
            controls.push("a · 在展开的详情中显示零积分分组".into());
        }
        controls.extend([
            "R · 刷新全部报告".into(),
            format!(
                "z · 仪表盘 / 单个报告；{} · 聚焦仪表盘卡片",
                self.hint(ListAction::Accept)
            ),
            format!(
                "{} · 返回；q / {} · 关闭用量页",
                self.hint(ListAction::Cancel),
                crate::key_hint::ctrl(crossterm::event::KeyCode::Char('c')).display_label()
            ),
        ]);
        if self.help_shortcut_available() {
            controls.insert(controls.len() - 1, "? · 显示 / 隐藏此帮助".into());
        }
        if let Some(updated) = self.sections[self.section]
            .history
            .ready()
            .and_then(|report| report.updated_at)
            .and_then(|timestamp| chrono::DateTime::from_timestamp(timestamp, /*nsecs*/ 0))
        {
            controls.push(format!(
                "报告更新于 {} UTC",
                updated.format(self.clock_format.date_time_format())
            ));
        }
        controls
            .into_iter()
            .flat_map(|line| {
                textwrap::wrap(&line, width)
                    .into_iter()
                    .map(|line| Line::from(line.into_owned()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}
