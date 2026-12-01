//! Choose the next launch's transcript renderer without changing this session.

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::bottom_pane::SelectionDescriptionLayout;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::popup_consts::picker_hint_line_for_keymap;

impl ChatWidget {
    pub(crate) fn show_tui_mode_picker(&mut self) {
        let items = [
            (
                false,
                "原生滚动",
                "使用终端原生的复制、粘贴和回滚",
            ),
            (true, "全屏", "在 NaiCode 的全屏视图内滚动"),
        ]
        .into_iter()
        .map(|(enabled, name, description)| SelectionItem {
            name: name.into(),
            description: Some(description.into()),
            is_current: enabled == self.local_settings.tui.fullscreen_transcript,
            actions: vec![Box::new(move |tx| {
                tx.send(AppEvent::FullscreenTranscriptSelected { enabled });
            })],
            dismiss_on_select: true,
            require_explicit_confirmation: true,
            ..Default::default()
        })
        .collect();
        self.show_selection_view(SelectionViewParams {
            title: Some("下次启动时的 TUI 模式".into()),
            description_layout: SelectionDescriptionLayout::Columns,
            footer_note: Some("重启后生效。启动时的覆盖参数仍会优先。".into()),
            footer_hint: Some(picker_hint_line_for_keymap(&self.bottom_pane.list_keymap())),
            items,
            ..SelectionViewParams::picker()
        });
    }
}
