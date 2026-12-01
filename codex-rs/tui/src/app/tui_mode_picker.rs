//! Persist the next launch's renderer preference without touching terminal ownership.

use super::App;
use crate::config_update::format_config_error;
use crate::legacy_core::config::edit::ConfigEdit;
use crate::legacy_core::config::edit::ConfigEditsBuilder;

impl App {
    pub(super) async fn save_fullscreen_transcript(&mut self, enabled: bool) {
        let result =
            ConfigEditsBuilder::for_config_path(self.local_settings.user_config_path.as_path())
                .with_edits([ConfigEdit::SetPath {
                    segments: vec!["tui".into(), "fullscreen_transcript".into()],
                    value: toml_edit::value(enabled),
                }])
                .apply()
                .await;
        match result {
            Ok(()) => {
                self.local_settings.tui.fullscreen_transcript = enabled;
                self.chat_widget.local_settings.tui.fullscreen_transcript = enabled;
                let mode = if enabled { "全屏" } else { "终端滚动" };
                self.chat_widget.add_info_message(
                    format!("已保存 TUI 模式：{mode}。重启 NaiCode 后生效；启动参数中的覆盖设置仍然优先。"),
                    /*hint*/ None,
                );
            }
            Err(error) => self.chat_widget.add_error_message(format!(
                "保存 TUI 模式失败：{}",
                format_config_error(&error),
            )),
        }
    }
}

#[cfg(test)]
#[path = "tui_mode_picker_tests.rs"]
mod tests;
