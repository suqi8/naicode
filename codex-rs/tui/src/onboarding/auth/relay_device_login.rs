//! naicode：酸奶中转站设备码登录（RFC 8628）在登录页上的状态、任务与渲染。
//!
//! 给远程或无图形界面的机器用：本机申请设备码 → 用户在任意设备打开链接并点「同意」→
//! 本机轮询换取凭据并写入 auth.json。申请与轮询在同一个 tokio 任务里完成，按 Esc
//! 取消时 abort 该任务（等价于 drop future），不留后台线程；凭据写入发生在最后一次
//! await 之后，不会被取消打断成半截。

use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use codex_login::RelayDeviceCode;
use codex_login::RelayOAuthError;
use codex_login::complete_relay_device_login;
use codex_login::request_relay_device_code;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::prelude::Widget;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Wrap;
use tokio::task::AbortHandle;

use crate::motion::MotionMode;
use crate::motion::shimmer_text;
use crate::onboarding::keys;
use crate::tui::FrameRequester;

use super::AuthModeWidget;
use super::SignInState;
use super::mark_url_hyperlink;

static NEXT_ATTEMPT_ID: AtomicU64 = AtomicU64::new(1);

/// 一次设备码登录尝试在登录页上的状态。
#[derive(Clone)]
pub(crate) struct RelayDeviceCodeState {
    /// 区分前后两次尝试，过期任务不能覆盖当前界面。
    attempt_id: u64,
    phase: RelayDevicePhase,
    /// 申请/轮询任务；取消时 abort。
    task: Option<AbortHandle>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RelayDevicePhase {
    /// 正在向中转站申请设备码。
    Requesting,
    /// 已拿到设备码，等待用户在浏览器里同意。
    Waiting(RelayDeviceCodePrompt),
    /// 申请或轮询失败（过期、拒绝、限流等），按 Enter 重新获取。
    Failed(String),
}

/// 展示给用户的设备码信息；轮询用的 device_code 留在登录任务里，不进界面状态。
#[derive(Clone, Debug, PartialEq, Eq)]
struct RelayDeviceCodePrompt {
    user_code: String,
    verification_uri: String,
    verification_uri_complete: String,
    expires_in: Duration,
}

impl From<&RelayDeviceCode> for RelayDeviceCodePrompt {
    fn from(device: &RelayDeviceCode) -> Self {
        Self {
            user_code: device.user_code.clone(),
            verification_uri: device.verification_uri.clone(),
            verification_uri_complete: device.verification_uri_complete.clone(),
            expires_in: device.expires_in,
        }
    }
}

impl RelayDeviceCodeState {
    fn requesting(attempt_id: u64) -> Self {
        Self {
            attempt_id,
            phase: RelayDevicePhase::Requesting,
            task: None,
        }
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self.phase, RelayDevicePhase::Failed(_))
    }

    /// 停止申请/轮询；任务已结束时无副作用。
    pub(crate) fn abort(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// 远程（SSH）或没有图形界面的 Linux 上，浏览器回调到不了本机回环地址，
/// 登录页默认高亮设备码登录。
pub(crate) fn prefers_device_code_login() -> bool {
    if crate::terminal_capabilities::is_ssh_session() {
        return true;
    }
    cfg!(target_os = "linux")
        && ["DISPLAY", "WAYLAND_DISPLAY"]
            .into_iter()
            .all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
}

/// 登录页当前可按 `c` 复制的链接：`(尝试标识, 链接)`。
///
/// 尝试标识用来确认异步复制结果回来时界面仍是同一次登录尝试。
pub(crate) fn copyable_login_link(state: &SignInState) -> Option<(String, Arc<str>)> {
    match state {
        SignInState::ChatGptContinueInBrowser(state) if !state.auth_url.is_empty() => {
            Some((state.login_id.clone(), Arc::from(state.auth_url.as_str())))
        }
        SignInState::RelayDeviceCode(RelayDeviceCodeState {
            attempt_id,
            phase: RelayDevicePhase::Waiting(prompt),
            ..
        }) => Some((
            format!("relay-device-{attempt_id}"),
            Arc::from(prompt.verification_uri_complete.as_str()),
        )),
        _ => None,
    }
}

impl AuthModeWidget {
    /// naicode：发起酸奶中转站设备码登录；失败态下按 Enter 也走这里重新获取。
    pub(super) fn start_relay_device_login(&mut self) {
        if self.handle_existing_chatgpt_login() {
            return;
        }

        self.set_error(/*message*/ None);
        let attempt_id = NEXT_ATTEMPT_ID.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self.sign_in_state.write().unwrap();
            if let SignInState::RelayDeviceCode(previous) = &*guard {
                previous.abort();
            }
            *guard = SignInState::RelayDeviceCode(RelayDeviceCodeState::requesting(attempt_id));
        }

        let attempt = RelayDeviceAttempt {
            attempt_id,
            sign_in_state: self.sign_in_state.clone(),
            request_frame: self.request_frame.clone(),
        };
        let codex_home = self.auth_config.codex_home.clone();
        let store_mode = self.auth_config.auth_credentials_store_mode;
        let keyring = self.auth_config.keyring_backend_kind;
        let task = tokio::spawn(async move {
            let device = match request_relay_device_code().await {
                Ok(device) => device,
                Err(err) => {
                    attempt.fail(&err);
                    return;
                }
            };
            if !attempt.set_phase(RelayDevicePhase::Waiting(RelayDeviceCodePrompt::from(
                &device,
            ))) {
                return;
            }
            match complete_relay_device_login(&codex_home, store_mode, keyring, &device).await {
                Ok(_summary) => attempt.succeed(),
                Err(err) => attempt.fail(&err),
            }
        });

        if let SignInState::RelayDeviceCode(state) = &mut *self.sign_in_state.write().unwrap()
            && state.attempt_id == attempt_id
        {
            state.task = Some(task.abort_handle());
        }
        self.request_frame.schedule_frame();
    }
}

/// 登录任务回写界面用的句柄；只在本次尝试仍是当前界面时生效。
struct RelayDeviceAttempt {
    attempt_id: u64,
    sign_in_state: Arc<RwLock<SignInState>>,
    request_frame: FrameRequester,
}

impl RelayDeviceAttempt {
    /// 返回 false 表示用户已取消或重新发起，任务应直接结束。
    fn set_phase(&self, phase: RelayDevicePhase) -> bool {
        let mut guard = self.sign_in_state.write().unwrap();
        let SignInState::RelayDeviceCode(state) = &mut *guard else {
            return false;
        };
        if state.attempt_id != self.attempt_id {
            return false;
        }
        state.phase = phase;
        drop(guard);
        self.request_frame.schedule_frame();
        true
    }

    fn fail(&self, err: &RelayOAuthError) {
        let _updated = self.set_phase(RelayDevicePhase::Failed(failure_message(err)));
    }

    /// 与浏览器登录一样直接进入成功态。
    fn succeed(&self) {
        let mut guard = self.sign_in_state.write().unwrap();
        if matches!(&*guard, SignInState::RelayDeviceCode(state) if state.attempt_id == self.attempt_id)
        {
            *guard = SignInState::ChatGptSuccess;
            drop(guard);
            self.request_frame.schedule_frame();
        }
    }
}

fn failure_message(err: &RelayOAuthError) -> String {
    match err {
        RelayOAuthError::DeviceCodeExpired => "设备码已过期，请重新获取。".to_string(),
        RelayOAuthError::Denied(reason) => format!("授权被拒绝：{reason}"),
        RelayOAuthError::RateLimited { retry_after_secs } => {
            format!("酸奶中转站请求过于频繁，请 {retry_after_secs} 秒后重试。")
        }
        RelayOAuthError::Bind(_)
        | RelayOAuthError::Browser(_)
        | RelayOAuthError::Timeout
        | RelayOAuthError::StateMismatch
        | RelayOAuthError::Exchange(_)
        | RelayOAuthError::Persist(_) => format!("设备码登录失败：{err}"),
    }
}

pub(super) fn render_relay_device_login(
    widget: &AuthModeWidget,
    area: Rect,
    buf: &mut Buffer,
    state: &RelayDeviceCodeState,
) {
    match &state.phase {
        RelayDevicePhase::Requesting => {
            let lines = vec![
                waiting_heading(widget, "正在向酸奶中转站申请设备码"),
                "".into(),
                "  正在请求一次性代码……".dim().into(),
                "".into(),
                Line::from(vec![
                    "  按 ".dim(),
                    widget.cancel_binding().into(),
                    " 取消".dim(),
                ]),
            ];
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(area, buf);
        }
        RelayDevicePhase::Waiting(prompt) => render_waiting(widget, area, buf, prompt),
        RelayDevicePhase::Failed(message) => {
            let lines = vec![
                Line::from(vec!["  ".into(), message.clone().red()]),
                "".into(),
                Line::from(vec![
                    "  按 ".dim(),
                    widget.confirm_binding().into(),
                    " 重新获取设备码，按 ".dim(),
                    widget.cancel_binding().into(),
                    " 返回".dim(),
                ]),
            ];
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(area, buf);
        }
    }
}

fn render_waiting(
    widget: &AuthModeWidget,
    area: Rect,
    buf: &mut Buffer,
    prompt: &RelayDeviceCodePrompt,
) {
    let mut lines = vec![
        waiting_heading(widget, "正在等待你在浏览器中授权"),
        "".into(),
        "  1. 在任意设备（手机也可以）的浏览器中打开此链接".into(),
        "".into(),
        Line::from(vec![
            "  ".into(),
            prompt
                .verification_uri_complete
                .as_str()
                .cyan()
                .underlined(),
        ]),
    ];
    // 复制链接的结果（成功/失败）复用 error 字段显示在链接下方。
    if let Some(message) = widget.error_message() {
        lines.push(format!("  {message}").dim().into());
    }
    let confirm_step = if prompt.verification_uri_complete == prompt.verification_uri {
        "  2. 在页面中输入下方代码，然后点「同意」"
    } else {
        "  2. 核对页面上的代码与下方一致，然后点「同意」"
    };
    lines.extend([
        "".into(),
        confirm_step.into(),
        "".into(),
        Line::from(vec![
            "     ".into(),
            prompt.user_code.as_str().cyan().bold(),
        ]),
        "".into(),
    ]);
    let minutes = prompt.expires_in.as_secs().div_ceil(60);
    if minutes > 0 {
        lines.push(format!("  代码 {minutes} 分钟内有效。").dim().into());
    }
    lines.extend([
        // 分两行：整句超过 80 列时，按词换行会把中文长句甩到下一行行首。
        "  仅当你是在 NaiCode 中发起本次登录时才继续。".dim().into(),
        "  如果这个代码是某个网站或他人提供给你的，请取消。"
            .dim()
            .into(),
        "".into(),
        Line::from(vec![
            "  按 ".dim(),
            keys::COPY_LINK[0].into(),
            " 复制链接，按 ".dim(),
            widget.cancel_binding().into(),
            " 取消".dim(),
        ]),
    ]);
    Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .render(area, buf);

    // 链接可能折成多行，用 OSC 8 把整段标成一个可点击链接。
    mark_url_hyperlink(buf, area, &prompt.verification_uri_complete);
}

/// 等待中的标题行。设备码界面会让引导页冻结欢迎动画（便于选中复制），
/// 但这一行的微光动画只看用户的动画设置，作为「仍在等待」的提示。
fn waiting_heading(widget: &AuthModeWidget, text: &str) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec!["  ".into()];
    if widget.animations_enabled {
        widget
            .request_frame
            .schedule_frame_in(Duration::from_millis(100));
        spans.extend(shimmer_text(text, MotionMode::Animated));
    } else {
        spans.push(text.to_string().into());
    }
    spans.into()
}

#[cfg(test)]
#[path = "relay_device_login_tests.rs"]
mod tests;
