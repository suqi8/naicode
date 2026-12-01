//! naicode：`naicode login sessions` 与 `naicode login revoke <ID>`，
//! 查看、撤销本账户在各客户端上的酸奶中转站登录会话。
//!
//! 撤销的若是本机当前会话，服务端已经作废了这份凭据，随即删除本地凭据，
//! 免得等到下次请求才报出容易误解的「登录已失效」。

use std::fmt::Display;
use std::sync::Arc;

use chrono::DateTime;
use chrono::TimeZone;
use codex_login::AuthManager;
use codex_login::RelayApiError;
use codex_login::RelaySession;
use codex_login::list_relay_sessions;
use codex_login::relay_auth_manager;
use codex_login::revoke_relay_session;
use codex_protocol::auth::AuthMode;
use codex_utils_cli::CliConfigOverrides;

use crate::login::load_config_or_exit;

/// 列出本账户的全部登录会话，时间按本地时区显示。
pub async fn run_login_sessions(cli_config_overrides: CliConfigOverrides) -> ! {
    let auth_manager = relay_auth_manager_or_exit(cli_config_overrides).await;
    match list_relay_sessions(&auth_manager).await {
        Ok(sessions) => {
            println!("{}", format_sessions(&sessions, &chrono::Local));
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("获取登录会话失败：{err}");
            std::process::exit(1);
        }
    }
}

/// 撤销指定会话；撤销的是本机当前会话时同时退出本地登录。
pub async fn run_login_revoke(cli_config_overrides: CliConfigOverrides, session_id: String) -> ! {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        eprintln!("会话 ID 不能为空，可用 `naicode login sessions` 查看。");
        std::process::exit(1);
    }
    let auth_manager = relay_auth_manager_or_exit(cli_config_overrides).await;

    // 先确认要撤销的是不是本机会话：撤销后本机凭据立即失效，需要随即清理。
    let is_current = match list_relay_sessions(&auth_manager).await {
        Ok(sessions) => sessions
            .iter()
            .any(|session| session.current && session.id == session_id),
        Err(err) => {
            eprintln!("获取登录会话失败：{err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = revoke_relay_session(&auth_manager, session_id).await {
        // 不存在或不属于本账户的 ID 由服务端以 400 拒绝，直接显示它给的说明。
        let reason = match err {
            RelayApiError::Rejected { message, .. } => message,
            err => err.to_string(),
        };
        eprintln!("撤销会话失败：{reason}");
        std::process::exit(1);
    }
    if !is_current {
        eprintln!("已撤销会话 {session_id}。");
        std::process::exit(0);
    }

    match auth_manager.logout().await {
        Ok(_) => {
            eprintln!("已撤销当前会话并退出登录，请重新运行 `naicode login`。");
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("已撤销当前会话，但删除本地凭据失败：{err}。请运行 `naicode logout`。");
            std::process::exit(1);
        }
    }
}

/// 加载本地凭据并确认是酸奶中转站登录；会话管理只对这种登录有意义。
async fn relay_auth_manager_or_exit(cli_config_overrides: CliConfigOverrides) -> Arc<AuthManager> {
    let config = load_config_or_exit(cli_config_overrides).await;
    let auth_manager = relay_auth_manager(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
    )
    .await;
    if auth_manager.get_api_auth_mode() != Some(AuthMode::RelayOAuthTokens) {
        eprintln!("尚未登录酸奶中转站，请先运行 `naicode login`。");
        std::process::exit(1);
    }
    auth_manager
}

/// 每个会话一段，本机会话带「当前会话」标记；时间按 `tz` 显示（运行时是本地时区）。
fn format_sessions<Tz>(sessions: &[RelaySession], tz: &Tz) -> String
where
    Tz: TimeZone,
    Tz::Offset: Display,
{
    if sessions.is_empty() {
        return "没有登录会话。".to_string();
    }

    let count = sessions.len();
    let mut lines = vec![format!("共 {count} 个登录会话：")];
    for session in sessions {
        let id = printable(&session.id);
        let current = if session.current {
            "（当前会话）"
        } else {
            ""
        };
        let client = [session.client_name.as_str(), session.client_id.as_str()]
            .into_iter()
            .map(printable)
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| "未知客户端".to_string());
        let device = printable(&session.device_name);
        let device = if device.is_empty() {
            "未知设备".to_string()
        } else {
            device
        };
        let last_used = DateTime::from_timestamp(session.last_used_at, 0)
            .filter(|_| session.last_used_at > 0)
            .map_or_else(
                || "—".to_string(),
                |time| time.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string(),
            );
        lines.push(String::new());
        lines.push(format!("ID {id}{current}"));
        lines.push(format!("  客户端：{client}"));
        lines.push(format!("  设备：{device}"));
        lines.push(format!("  最后使用：{last_used}"));
    }
    lines.push(String::new());
    lines.push("撤销会话：naicode login revoke <ID>".to_string());
    lines.join("\n")
}

/// 名称来自其他客户端上报，去掉控制字符，防止终端转义序列被原样输出。
fn printable(text: &str) -> String {
    text.trim().chars().filter(|ch| !ch.is_control()).collect()
}

#[cfg(test)]
#[path = "login_sessions_tests.rs"]
mod tests;
