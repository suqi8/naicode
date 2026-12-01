//! Present pending shortcuts with workspace-specific labels when pane controls are active.
//! Dispatch stays with the originating control, including before the reveal delay elapses.

use super::App;
use crate::bottom_pane::ShortcutHud;
use ratatui::layout::Rect;
use ratatui::style::Stylize;

impl App {
    pub(super) fn workspace_hud(&self, tui: &crate::tui::Tui, area: Rect) -> Option<ShortcutHud> {
        let workspace =
            self.conversation_focus_available(tui) && !self.conversation_frame.has_caller_inset();
        if workspace && self.chat_widget.quick_dial_menu_open() {
            return Some(self.chat_widget.quick_dial_hud());
        }
        let pending = self
            .key_chord_matcher
            .visible_pending(&tui.frame_requester())?;
        if !workspace
            || (self.key_chord_matcher.workspace_leader().is_none()
                && !pending
                    .completions(&self.keymap.chords)
                    .any(|binding| binding.action.is_side_pane()))
        {
            return pending.guide(&self.keymap.chords, |_| true);
        }
        let center = self.workspace_center_owns_input();
        let center_open = self.agents_overview.workspace.is_open();
        let side = !center && self.sidebar_has_focus();
        let can_switch = self.panel_focus().is_some() || self.switchable_side_child().is_some();
        let can_size = super::side_pane::split_layout(self, tui, area).is_some();
        let can_resize = can_size && side && self.zoomed_thread.is_none();
        let mut groups = [
            ("窗格", Vec::new()),
            ("移动", Vec::new()),
            ("当前窗格", Vec::new()),
        ];
        for (action, keys) in pending.actions(&self.keymap.chords) {
            let (group, label) = match action.action {
                "open_agents" => (0, "指挥中心"),
                "focus_main_composer" => (0, "主输入框"),
                "focus_sidebar_tabs" => (0, "在侧边栏中打开"),
                "focus_sidebar_content" if side => (0, "隐藏侧边栏"),
                "focus_sidebar_content" => (0, "侧边栏内容"),
                "resize_panes" if can_size => (2, "调整窗格大小"),
                "resize_panes" => continue,
                "minimize_pane_width" if can_size => (2, "最小宽度"),
                "maximize_pane_width" if can_size => (2, "最大宽度"),
                "equalize_pane_widths" if can_size => (2, "等宽"),
                "minimize_pane_width" | "maximize_pane_width" | "equalize_pane_widths" => continue,
                "move_divider_left" if can_resize => (2, "分隔线左移"),
                "move_divider_right" if can_resize => (2, "分隔线右移"),
                "toggle_pane_zoom" if self.zoomed_thread.is_some() => (2, "恢复布局"),
                "toggle_pane_zoom" => (2, "放大窗格"),
                "move_divider_left" | "move_divider_right" => continue,
                "close_sidebar_tab" if self.active_side_parent_thread_id().is_some() => {
                    (2, "关闭标签页")
                }
                "close_sidebar_tab" => continue,
                "sidebar_up" => (1, "上一个标签页"),
                "sidebar_down" => (1, "下一个标签页"),
                "hide_pane" if side => (2, "隐藏窗格"),
                "focus_pane_left" if (side && can_switch) || (!center && !side && center_open) => {
                    (1, "左侧窗格")
                }
                "focus_pane_right"
                    if center || (!side && can_switch && self.open_pane_focus().is_some()) =>
                {
                    (1, "右侧窗格")
                }
                "hide_pane" | "focus_pane_left" | "focus_pane_right" => continue,
                "choose_cloud_environment" => (2, "选择环境"),
                "open_presets" => (2, "预设 ›"),
                "find_transcript" => (2, "查找文本"),
                "select_transcript" => (2, "选择记录"),
                "mark_markdown" => (2, "标记 Markdown 块"),
                "focus_conversation_composer" => (2, "输入框"),
                other => (2, other),
            };
            let key = keys.join(" / ").fg(crate::style::accent_color());
            groups[group].1.push((key, label.replace('_', " ")));
        }
        let origin = if center {
            "指挥中心"
        } else if side {
            "侧边栏"
        } else {
            "对话"
        };
        Some(ShortcutHud::leader(
            format!("{} · {origin}", pending.prefix.display_label()),
            groups
                .into_iter()
                .filter_map(|(title, items)| {
                    let width = items.iter().map(|(key, _)| key.width()).max()?.max(7);
                    let lines = items
                        .into_iter()
                        .map(|(key, label)| {
                            let gap = " ".repeat(width - key.width() + 1);
                            vec![key, gap.into(), label.into()].into()
                        })
                        .collect();
                    Some((title, lines))
                })
                .collect(),
        ))
    }
}
