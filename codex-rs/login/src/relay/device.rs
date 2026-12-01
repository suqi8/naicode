//! 设备码登录（RFC 8628），给远程或无浏览器的机器用。
//!
//! `POST /api/cli/oauth/device_authorization` 拿到 user_code → 用户在任意设备打开
//! `verification_uri_complete` 并同意 → 本机按 `interval` 轮询 token 端点。
//! 轮询规则：`authorization_pending` 继续；`slow_down` 间隔 +5 秒并一直保持；
//! 网络错误与 5xx 按间隔重试；429、`expired_token` / `access_denied` / `invalid_grant`
//! 结束。成功后与浏览器登录走同一个 [`persist_relay_login`]。
//!
//! 全程是普通 async：调用方 drop future 即取消，不留后台线程。

use std::path::Path;
use std::time::Duration;

use codex_config::types::AuthCredentialsStoreMode;
use codex_http_client::HttpClient;
use serde::Deserialize;
use tokio::time::Instant;

use super::api::RelayTokenError;
use super::api::RelayTokenGrant;
use super::api::RelayTokenResponse;
use super::api::post_form;
use super::api::relay_base_url;
use super::api::relay_oauth_client_id;
use super::api::request_relay_token;
use super::oauth::RelayOAuthError;
use super::oauth::RelayOAuthSummary;
use super::oauth::persist_relay_login;
use super::oauth::relay_device_name;
use crate::auth::AuthKeyringBackendKind;
use crate::default_client::create_client;

/// 收到 `slow_down` 后间隔增加的量（RFC 8628 §3.5）。
const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
const DEFAULT_POLL_INTERVAL_SECS: u64 = 5;

/// 一次设备码授权。`device_code` 是轮询凭据，不对外暴露、不进 Debug。
#[derive(Clone)]
pub struct RelayDeviceCode {
    device_code: String,
    /// 形如 `BCDF-GHJK`，用户输入时大小写和连字符都可忽略。
    pub user_code: String,
    /// `/cli-auth?mode=device`，需要用户手动输入 user_code。
    pub verification_uri: String,
    /// 已带上 user_code 的链接，优先展示这个。
    pub verification_uri_complete: String,
    /// 设备码有效期。
    pub expires_in: Duration,
    /// 服务端要求的最小轮询间隔。
    pub interval: Duration,
}

impl std::fmt::Debug for RelayDeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayDeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_uri_complete", &self.verification_uri_complete)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct DeviceAuthorizationResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: String,
    expires_in: u64,
    #[serde(default)]
    interval: Option<u64>,
}

/// 设备码登录：申请设备码 → `on_code` 展示 → 尝试打开浏览器（失败不致命）→ 轮询并保存凭据。
pub async fn run_relay_device_login(
    codex_home: &Path,
    store_mode: AuthCredentialsStoreMode,
    keyring: AuthKeyringBackendKind,
    on_code: impl FnOnce(&RelayDeviceCode),
) -> Result<RelayOAuthSummary, RelayOAuthError> {
    let device = request_relay_device_code().await?;
    on_code(&device);
    if let Err(error) = webbrowser::open(&device.verification_uri_complete) {
        tracing::warn!("自动打开浏览器失败: {error}");
    }
    complete_relay_device_login(codex_home, store_mode, keyring, &device).await
}

/// 申请设备码（`POST /api/cli/oauth/device_authorization`）。
pub async fn request_relay_device_code() -> Result<RelayDeviceCode, RelayOAuthError> {
    request_device_code_at(&create_client(), &relay_base_url(), &relay_device_name()).await
}

/// 轮询直到用户同意、拒绝或设备码过期，成功后写入本地凭据。
pub async fn complete_relay_device_login(
    codex_home: &Path,
    store_mode: AuthCredentialsStoreMode,
    keyring: AuthKeyringBackendKind,
    device: &RelayDeviceCode,
) -> Result<RelayOAuthSummary, RelayOAuthError> {
    let token_url = format!("{}/api/cli/oauth/token", relay_base_url());
    let token = poll_device_token(&create_client(), &token_url, device).await?;
    persist_relay_login(
        codex_home,
        token,
        relay_device_name(),
        store_mode,
        keyring,
        String::new(),
        String::new(),
    )
    .await
}

async fn request_device_code_at(
    client: &HttpClient,
    base_url: &str,
    device_name: &str,
) -> Result<RelayDeviceCode, RelayOAuthError> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &relay_oauth_client_id())
        .append_pair("device_name", device_name)
        .finish();
    let url = format!("{base_url}/api/cli/oauth/device_authorization");
    let response = post_form(client, &url, body)
        .await
        .map_err(|error| match error {
            RelayTokenError::RateLimited { retry_after } => RelayOAuthError::RateLimited {
                retry_after_secs: retry_after.as_secs().max(1),
            },
            error => RelayOAuthError::Exchange(error.description_or(&error.to_string())),
        })?;
    let response = response
        .json::<DeviceAuthorizationResponse>()
        .await
        .map_err(|error| RelayOAuthError::Exchange(format!("设备码响应无效: {error}")))?;
    if response.device_code.trim().is_empty() || response.user_code.trim().is_empty() {
        return Err(RelayOAuthError::Exchange("设备码响应缺少字段".to_string()));
    }
    let verification_uri_complete = if response.verification_uri_complete.is_empty() {
        response.verification_uri.clone()
    } else {
        response.verification_uri_complete
    };
    Ok(RelayDeviceCode {
        device_code: response.device_code,
        user_code: response.user_code,
        verification_uri: response.verification_uri,
        verification_uri_complete,
        expires_in: Duration::from_secs(response.expires_in),
        interval: Duration::from_secs(response.interval.unwrap_or(DEFAULT_POLL_INTERVAL_SECS)),
    })
}

async fn poll_device_token(
    client: &HttpClient,
    token_url: &str,
    device: &RelayDeviceCode,
) -> Result<RelayTokenResponse, RelayOAuthError> {
    let deadline = Instant::now() + device.expires_in;
    let mut poll = DevicePoll {
        interval: device.interval,
    };
    let mut wait = poll.interval;
    loop {
        if Instant::now() + wait >= deadline {
            return Err(RelayOAuthError::DeviceCodeExpired);
        }
        tokio::time::sleep(wait).await;
        match request_relay_token(
            client,
            token_url,
            RelayTokenGrant::DeviceCode(&device.device_code),
        )
        .await
        {
            Ok(token) => return Ok(token),
            Err(error) => wait = poll.next_wait(error)?,
        }
    }
}

/// 轮询节奏：把一次失败的轮询结果换成下一次等待多久，或结束登录。
#[derive(Debug, PartialEq, Eq)]
struct DevicePoll {
    interval: Duration,
}

impl DevicePoll {
    fn next_wait(&mut self, error: RelayTokenError) -> Result<Duration, RelayOAuthError> {
        match error {
            RelayTokenError::Rejected { code, description } => match code.as_str() {
                "authorization_pending" => Ok(self.interval),
                "slow_down" => {
                    self.interval += SLOW_DOWN_STEP;
                    Ok(self.interval)
                }
                "expired_token" => Err(RelayOAuthError::DeviceCodeExpired),
                "access_denied" => Err(RelayOAuthError::Denied(if description.is_empty() {
                    "你拒绝了这次设备登录".to_string()
                } else {
                    description
                })),
                "invalid_grant" => Err(RelayOAuthError::Exchange(if description.is_empty() {
                    "设备码无效或已被使用，请重新发起登录".to_string()
                } else {
                    description
                })),
                _ => Err(RelayOAuthError::Exchange(if description.is_empty() {
                    code
                } else {
                    description
                })),
            },
            // closedai 的 Retry-After 是整个限流窗口（轮询桶 600 秒，约等于设备码有效期），
            // 等下去没有意义：直接结束，让用户稍后重新登录。
            RelayTokenError::RateLimited { retry_after } => Err(RelayOAuthError::RateLimited {
                retry_after_secs: retry_after.as_secs().max(1),
            }),
            // 网络抖动与 5xx 不结束登录，按当前间隔再试；过期由调用方的截止时间兜底。
            RelayTokenError::NotSent(_) | RelayTokenError::Interrupted(_) => Ok(self.interval),
            RelayTokenError::Http { status } if status.is_server_error() => Ok(self.interval),
            error @ (RelayTokenError::Http { .. } | RelayTokenError::InvalidResponse) => {
                Err(RelayOAuthError::Exchange(error.to_string()))
            }
        }
    }
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
