//! Remote control configures the entire local daemon. Device pairing is a separate action,
//! and pairing codes are redacted from event diagnostics.

use super::App;
use super::backend_sessions::BackendSessions;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RemoteControlConnectionStatus;
use codex_app_server_protocol::RemoteControlPairingStartParams;
use codex_app_server_protocol::RemoteControlPairingStartResponse;
use codex_features::Feature;
use std::time::Duration;

const OPERATION_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 30);
const ADMIN_UPDATE_GUIDANCE: &str =
    "请联系管理员更新后台服务器，以使用持久远程控制。";

#[derive(Debug, Clone, Copy)]
pub(crate) enum Action {
    Menu,
    Enable,
    Disable,
    AddDevice,
}

pub(crate) enum Outcome {
    Menu(RemoteControlConnectionStatus, Option<bool>),
    Unavailable(String),
    Pairing(String),
    Info(String),
    Error(String),
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Menu(status, saved) => f.debug_tuple("Menu").field(status).field(saved).finish(),
            Self::Unavailable(reason) => f.debug_tuple("Unavailable").field(reason).finish(),
            Self::Pairing(_) => f.write_str("Pairing([redacted])"),
            Self::Info(_) => f.write_str("Info([redacted])"),
            Self::Error(_) => f.write_str("Error([redacted])"),
        }
    }
}

fn pairing(code: String) -> SelectionViewParams {
    SelectionViewParams {
        title: Some("添加设备".into()),
        subtitle: Some(format!(
            "请在另一台设备上输入此配对码：{code}。如已过期，请再次选择「添加设备」。"
        )),
        allow_input_when_disconnected: true,
        items: vec![SelectionItem {
            name: "完成".into(),
            dismiss_on_select: true,
            ..Default::default()
        }],
        ..SelectionViewParams::picker()
    }
}

fn menu(
    connection: Option<(BackendId, RemoteControlConnectionStatus, Option<bool>)>,
    unavailable: &str,
) -> SelectionViewParams {
    let status = connection.map(|(_, status, _)| status);
    let enabled = status.is_some_and(|status| status != RemoteControlConnectionStatus::Disabled);
    let retry_disable = !enabled && connection.is_some_and(|(_, _, saved)| saved != Some(false));
    let (name, action) = if enabled || retry_disable {
        ("停用", Action::Disable)
    } else if status.is_none() {
        ("启用（不可用）", Action::Enable)
    } else {
        ("启用", Action::Enable)
    };
    SelectionViewParams {
        title: Some("远程控制".into()),
        allow_input_when_disconnected: true,
        subtitle: Some(match status {
            None => unavailable.into(),
            Some(_) if retry_disable => "远程控制当前已关闭，但重启后可能恢复。请选择「停用」以保存该偏好。".into(),
            Some(_) => "仅作用于本地会话，不影响云端会话。".into(),
        }),
        items: [
            (name, action, None),
            (
                "添加设备",
                Action::AddDevice,
                (!enabled).then(|| "请先启用远程控制".into()),
            ),
        ]
        .into_iter()
        .take(if status.is_some() { 2 } else { 1 })
        .map(|(name, action, disabled_reason)| SelectionItem {
            name: name.into(),
            disabled_reason,
            is_disabled: status.is_none(),
            actions: vec![Box::new(move |tx| {
                if let Some((backend_id, _, _)) = connection {
                    tx.send(AppEvent::RemoteControlForBackend { backend_id, action });
                }
            })],
            dismiss_on_select: true,
            ..Default::default()
        })
        .collect(),
        ..SelectionViewParams::picker()
    }
}

fn local_daemon<'a>(
    app: &App,
    backends: &'a BackendSessions,
) -> Option<(&'a AppServerSession, std::path::PathBuf)> {
    let (owner, target) = match &app.app_server_target {
        target @ crate::AppServerTarget::LocalDaemon { .. } => (backends.displayed_owner(), target),
        crate::AppServerTarget::Cloud => {
            backends.settings.iter().find_map(|(&owner, settings)| {
                matches!(settings.target, crate::AppServerTarget::LocalDaemon { .. })
                    .then_some((owner, &settings.target))
            })?
        }
        _ => return None,
    };
    let crate::AppServerTarget::LocalDaemon {
        endpoint: crate::RemoteAppServerEndpoint::UnixSocket { socket_path },
        ..
    } = target
    else {
        return None;
    };
    backends
        .session(owner)
        .map(|session| (session, socket_path.to_path_buf()))
}

pub(super) fn handle(app: &mut App, backends: &BackendSessions, event: AppEvent) {
    let daemon = local_daemon(app, backends);
    let (action, requested_owner) = match event {
        AppEvent::RemoteControl(action) => (action, None),
        AppEvent::RemoteControlForBackend { backend_id, action } => (action, Some(backend_id)),
        AppEvent::RemoteControlFinished { backend_id, result } => {
            app.remote_control_pending = false;
            if daemon
                .as_ref()
                .is_some_and(|(session, _)| session.backend_id() == backend_id)
            {
                match result {
                    Outcome::Menu(status, saved) => app
                        .chat_widget
                        .show_selection_view(menu(Some((backend_id, status, saved)), "")),
                    Outcome::Unavailable(reason) => {
                        app.chat_widget
                            .show_selection_view(menu(/*connection*/ None, &reason))
                    }
                    Outcome::Pairing(code) => app.chat_widget.show_selection_view(pairing(code)),
                    Outcome::Info(message) => {
                        app.chat_widget.add_info_message(message, /*hint*/ None)
                    }
                    Outcome::Error(message) => app.chat_widget.add_error_message(message),
                }
            }
            return;
        }
        _ => return,
    };
    let Some((daemon, endpoint)) = daemon
        .filter(|(session, _)| requested_owner.is_none_or(|owner| session.backend_id() == owner))
    else {
        if matches!(action, Action::Menu) {
            app.chat_widget.show_selection_view(menu(
                /*connection*/ None,
                "远程控制需要本地后台服务器",
            ));
        } else {
            app.chat_widget
                .add_error_message("远程控制需要本地后台服务器。".into());
        }
        return;
    };
    if app.remote_control_pending {
        app.chat_widget.add_error_message(
            "已有远程控制操作正在进行，请在其完成后重试。".into(),
        );
        return;
    }
    app.remote_control_pending = true;
    let backend_id = daemon.backend_id();
    let tx = app.app_event_tx.app_event_tx.clone();
    let updates_allowed = app.config.features.enabled(Feature::DaemonUpdates);
    tokio::spawn(async move {
        let operation = async {
            match verified_daemon_session(endpoint.as_path(), backend_id, updates_allowed).await {
                Ok((session, settings_file)) => {
                    let mut result = run(session, action).await;
                    let expected = match (&action, &result) {
                        (Action::Enable, Outcome::Menu(..)) => Some(true),
                        (Action::Disable, Outcome::Info(_)) => Some(false),
                        _ => None,
                    };
                    if expected.is_some() || matches!(result, Outcome::Menu(..)) {
                        let saved = match tokio::fs::read(&settings_file).await {
                            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
                                .ok()
                                .and_then(|value| {
                                    value
                                        .get("remoteControlEnabled")
                                        .map_or(Some(false), serde_json::Value::as_bool)
                                }),
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(false),
                            Err(_) => None,
                        };
                        if let Outcome::Menu(_, preference) = &mut result {
                            *preference = saved;
                        }
                        if let Some(expected) = expected
                            && saved != Some(expected)
                        {
                            return Outcome::Error("运行中的守护进程已更改远程控制状态，但未能保存该偏好，重启后可能恢复原状。".into());
                        }
                    }
                    result
                }
                Err(reason) if matches!(action, Action::Menu) => Outcome::Unavailable(reason),
                Err(reason) => Outcome::Error(reason),
            }
        };
        let result = bounded(action, operation).await;
        let _ = tx.send(AppEvent::RemoteControlFinished { backend_id, result });
    });
}

async fn bounded(action: Action, operation: impl std::future::Future<Output = Outcome>) -> Outcome {
    tokio::time::timeout(OPERATION_TIMEOUT, operation)
        .await
        .unwrap_or_else(|_| match action {
            Action::Menu => Outcome::Error("读取远程控制状态超时，请重试。".into()),
            Action::Enable | Action::Disable | Action::AddDevice => Outcome::Error(
                "远程控制操作超时，结果未知；请重新打开 /rc 查看状态。".into(),
            ),
        })
}

async fn verified_daemon_session(
    endpoint: &std::path::Path,
    backend_id: BackendId,
    updates_allowed: bool,
) -> Result<(AppServerSession, std::path::PathBuf), String> {
    let status = codex_app_server_daemon::run(codex_app_server_daemon::LifecycleCommand::Version)
        .await
        .map_err(|_| {
            "NaiCode 无法确认本地后台服务器由其管理。".to_string()
        })?;
    let Some(protected) =
        codex_app_server_client::verified_local_daemon_socket(&status.socket_path)
            .ok()
            .flatten()
    else {
        return Err("NaiCode 无法确认本地后台服务器由其管理。".into());
    };
    if status.backend.is_none() || endpoint != status.socket_path && endpoint != protected.as_path()
    {
        return Err("NaiCode 无法确认本地后台服务器由其管理。".into());
    }
    let target = crate::AppServerTarget::LocalDaemon {
        endpoint: crate::RemoteAppServerEndpoint::UnixSocket {
            socket_path: protected,
        },
        allow_embedded_fallback: false,
    };
    let client = crate::app_server_connection::connect(&target)
        .await
        .map_err(|err| {
            format!("无法连接已验证的本地后台服务器：{err}")
        })?;
    let session = AppServerSession::new(
        backend_id,
        client,
        crate::app_server_session::ThreadParamsMode::Embedded,
    );
    let supported = session
        .server_version()
        .and_then(|v| semver::Version::parse(v).ok())
        .is_some_and(|v| {
            v == semver::Version::new(0, 0, 0)
                || semver::Version::parse("0.163.0-alpha.2").is_ok_and(|minimum| v >= minimum)
        });
    if !supported {
        return Err(if updates_allowed {
            "请使用 /daemon 更新后台服务器，以使用持久远程控制。"
        } else {
            ADMIN_UPDATE_GUIDANCE
        }
        .into());
    }
    let home = status
        .socket_path
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| "找不到后台服务器设置。".to_string())?;
    Ok((session, home.join("app-server-daemon/settings.json")))
}

async fn run(mut session: AppServerSession, action: Action) -> Outcome {
    let request_id = session.next_request_id();
    let request = match action {
        Action::Menu => ClientRequest::RemoteControlStatusRead {
            request_id,
            params: None,
        },
        Action::Enable => ClientRequest::RemoteControlEnable {
            request_id,
            params: None,
        },
        Action::Disable => ClientRequest::RemoteControlDisable {
            request_id,
            params: None,
        },
        Action::AddDevice => ClientRequest::RemoteControlPairingStart {
            request_id,
            params: RemoteControlPairingStartParams { manual_code: true },
        },
    };
    let handle = session.request_handle();
    if matches!(action, Action::AddDevice) {
        return match handle
            .request_typed::<RemoteControlPairingStartResponse>(request)
            .await
        {
            Ok(response) => response.manual_pairing_code.map_or_else(
                || Outcome::Error("未返回手动配对码。".into()),
                Outcome::Pairing,
            ),
            Err(_) => Outcome::Error("无法添加设备，请重试。".into()),
        };
    }
    #[derive(serde::Deserialize)]
    struct Status {
        status: RemoteControlConnectionStatus,
    }
    let status = handle.request_typed::<Status>(request).await;
    match (action, status) {
        (Action::Menu | Action::Enable, Ok(response)) => Outcome::Menu(response.status, None),
        (Action::Disable, Ok(_)) => Outcome::Info(
            "已为本地会话停用远程控制，云端会话不受影响。".into(),
        ),
        (Action::Menu, Err(codex_app_server_client::TypedRequestError::Server { source, .. }))
            if source.message == "remote control is disabled by managed requirements" =>
        {
            Outcome::Unavailable("远程控制已被托管要求停用。".into())
        }
        (Action::Menu, Err(_)) => Outcome::Error("无法读取远程控制状态。".into()),
        (Action::Enable, Err(err)) => Outcome::Error(mutation_error("启用", err)),
        (Action::Disable, Err(err)) => Outcome::Error(mutation_error("停用", err)),
        (Action::AddDevice, _) => unreachable!(),
    }
}

fn mutation_error(operation: &str, err: codex_app_server_client::TypedRequestError) -> String {
    if let codex_app_server_client::TypedRequestError::Server { source, .. } = err {
        match source.message.as_str() {
            "remote control requires ChatGPT authentication"
            | "remote control requires ChatGPT authentication; API key auth is not supported" => {
                return "请使用 ChatGPT 登录以管理远程控制。".into();
            }
            "remote control is disabled by managed requirements" => {
                return "远程控制已被托管要求停用。".into();
            }
            _ => {}
        }
    }
    format!(
        "无法完成远程控制{operation}操作。运行中的守护进程可能已发生更改；请重新打开 /rc 查看其状态。"
    )
}

#[cfg(test)]
#[path = "remote_control_tests.rs"]
mod tests;
