//! Local daemon maintenance confirms restarts and updates before acting.
//! Restarts use normal TUI reconnection; updates run after restoring the terminal.

use super::*;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::update_action::DaemonUpdateSource;
use crate::wrapping::word_wrap_lines;
use ratatui::buffer::Buffer;
use ratatui::widgets::Paragraph;

struct DaemonMenuHeader(Vec<Line<'static>>);

impl Renderable for DaemonMenuHeader {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        Renderable::render(
            &Paragraph::new(word_wrap_lines(&self.0, usize::from(area.width))),
            area,
            buf,
        );
    }

    fn desired_height(&self, width: u16) -> u16 {
        word_wrap_lines(&self.0, usize::from(width)).len() as u16
    }
}

impl App {
    pub(super) async fn verify_managed_daemon(&mut self) {
        // A discovered socket alone does not prove it belongs to a managed daemon.
        // Probe only when the user opens a view that offers restart, never during startup.
        if !self.reconnect.offline
            && let Some(connection) = &mut self.chat_widget.remote_connection
            && connection.is_local_daemon
            && !connection.is_managed_daemon
        {
            connection.is_managed_daemon =
                codex_app_server_daemon::run(codex_app_server_daemon::LifecycleCommand::Version)
                    .await
                    .is_ok_and(|output| output.backend.is_some());
        }
    }

    pub(super) fn open_daemon_menu(&mut self, policy_error: Option<&str>) {
        let status = self
            .chat_widget
            .remote_connection
            .as_ref()
            .filter(|_| matches!(self.app_server_target, AppServerTarget::LocalDaemon { .. }))
            .map(|connection| {
                format!(
                    "运行中的后台服务：{}",
                    connection.version.as_deref().unwrap_or("未知")
                )
            })
            .unwrap_or_else(|| "未连接到本地后台服务。".to_string());
        let mut header = vec![Line::from("后台服务".bold()), Line::from(status.dim())];
        let unavailable = if matches!(
            self.app_server_target,
            AppServerTarget::Remote { .. } | AppServerTarget::Cloud
        ) {
            Some("请在该服务所在的主机上管理它。远程连接无法使用本地后台服务更新。")
        } else if self.daemon_cli_executable.is_none() {
            Some("请运行 NaiCode CLI，才能在此菜单中管理后台服务。")
        } else {
            None
        };
        let updates_allowed = policy_error.is_none();
        if let Some(error) = policy_error {
            header.push(Line::from(error.to_owned().dim()));
        }
        if let Some(guidance) = unavailable {
            header.push(Line::from(guidance.dim()));
        }
        let has_package = self.daemon_cli_executable.as_ref().is_some_and(|path| {
            codex_install_context::InstallContext::from_exe(
                cfg!(target_os = "macos"),
                Some(path.as_path()),
                /*method_override*/ None,
            )
            .package_layout
            .is_some()
        });
        let mut items: Vec<SelectionItem> = [
            (DaemonUpdateSource::PublicStable, "安装最新公开稳定版"),
            (DaemonUpdateSource::ThisCli, "使用当前 CLI 构建"),
        ]
        .into_iter()
        .filter(|_| updates_allowed)
        .map(|(source, name)| SelectionItem {
            name: name.to_string(),
            is_disabled: unavailable.is_some(),
            disabled_reason: (unavailable.is_none()
                && source == DaemonUpdateSource::ThisCli
                && !has_package)
                .then(|| "当前 CLI 没有可复制的本地安装包".to_string()),
            actions: vec![Box::new(move |tx| {
                tx.send(AppEvent::ConfirmDaemonUpdate(source));
            })],
            dismiss_on_select: true,
            ..Default::default()
        })
        .collect();
        items.push(SelectionItem {
            name: "重启后台服务".to_string(),
            is_disabled: !self
                .chat_widget
                .remote_connection
                .as_ref()
                .is_some_and(|connection| connection.is_managed_daemon)
                || self.reconnect.offline
                || self.daemon_restart.is_some(),
            disabled_reason: self
                .chat_widget
                .remote_connection
                .as_ref()
                .filter(|connection| connection.is_local_daemon && !connection.is_managed_daemon)
                .map(|_| "NaiCode 尚未确认由其管理此服务。请在启动它的位置重启。".to_string()),
            actions: vec![Box::new(|tx| tx.send(AppEvent::ConfirmDaemonRestart))],
            dismiss_on_select: true,
            ..Default::default()
        });
        self.chat_widget.show_selection_view(SelectionViewParams {
            header: Box::new(DaemonMenuHeader(header)),
            items,
            ..SelectionViewParams::picker()
        });
    }

    pub(super) fn confirm_daemon_restart(&mut self) {
        if !self
            .chat_widget
            .remote_connection
            .as_ref()
            .is_some_and(|connection| connection.is_managed_daemon)
            || self.daemon_restart.is_some()
        {
            return;
        }
        self.chat_widget.show_selection_view(SelectionViewParams {
            header: Box::new(DaemonMenuHeader(vec![
                Line::from("重启后台服务？".bold()),
                Line::from("其他对话中正在进行或排队的工作可能会被中断。"),
                Line::from("NaiCode 会自动重新连接。"),
            ])),
            items: vec![
                SelectionItem {
                    name: "取消".to_string(),
                    dismiss_on_select: true,
                    ..Default::default()
                },
                SelectionItem {
                    name: "重启".to_string(),
                    actions: vec![Box::new(|tx| tx.send(AppEvent::RunDaemonRestart))],
                    require_explicit_confirmation: true,
                    dismiss_on_select: true,
                    ..Default::default()
                },
            ],
            ..SelectionViewParams::confirmation()
        });
    }

    pub(super) fn confirm_daemon_update(&mut self, source: DaemonUpdateSource) {
        let Some(executable) = &self.daemon_cli_executable else {
            return;
        };
        if matches!(
            self.app_server_target,
            AppServerTarget::Remote { .. } | AppServerTarget::Cloud
        ) {
            return;
        }
        let mut explanation = match source {
            DaemonUpdateSource::PublicStable => {
                "安装最新的公开稳定版。恢复正式版更新，并保留你的自动更新设置。".to_string()
            }
            DaemonUpdateSource::ThisCli => {
                let version = codex_install_context::InstallContext::current()
                    .package_manifest()
                    .map_or_else(
                        || CODEX_CLI_VERSION.to_string(),
                        |manifest| manifest.version.to_string(),
                    );
                format!(
                    "使用来自 {} 的当前 CLI 安装包 v{version}。将复制完整安装包，并固定版本以免被自动更新。",
                    executable.display()
                )
            }
        };
        explanation.push_str("\n这可能会重启后台服务，并中断正在进行或排队的工作。\nNaiCode 将退出并在此终端中执行更新，完成后请重新启动。");
        let mut header = vec![Line::from("更新后台服务并退出 NaiCode？".bold())];
        header.extend(explanation.lines().map(|line| Line::from(line.to_owned())));
        self.chat_widget.show_selection_view(SelectionViewParams {
            header: Box::new(DaemonMenuHeader(header)),
            items: vec![
                SelectionItem {
                    name: "取消".to_string(),
                    dismiss_on_select: true,
                    ..Default::default()
                },
                SelectionItem {
                    name: "更新并退出".to_string(),
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::RunDaemonUpdate(source))
                    })],
                    require_explicit_confirmation: true,
                    dismiss_on_select: true,
                    ..Default::default()
                },
            ],
            ..SelectionViewParams::confirmation()
        });
    }
}

#[cfg(test)]
#[path = "daemon_menu_tests.rs"]
mod tests;
