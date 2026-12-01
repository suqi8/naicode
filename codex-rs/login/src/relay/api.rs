//! 酸奶中转站（closedai，基于 new-api）CLI OAuth 的端点契约。
//!
//! 这里只放与线上接口形态绑定的东西：根地址与 client_id、token 端点的三种 grant、
//! 登出 revoke、两种错误体的解析。凭据持久化、刷新串行化与 401 重放在
//! [`crate::auth::AuthManager`]，附属端点在 [`super::account`]。
//!
//! - `/api/cli/oauth/token`、`/api/cli/oauth/device_authorization`、
//!   `/api/cli/oauth/revoke` 只收 `application/x-www-form-urlencoded`。
//! - token 端点失败一律 HTTP 400 `{"error","error_description"}`；
//!   限流为 429 空 body + `Retry-After`。
//! - 附属端点鉴权失败为 401/403 `{"error":{"code","message","type":"cli_oauth"}}`，
//!   业务拒绝（如 `auto_routing_unavailable`）沿用 token 端点的形态。

use std::time::Duration;

use codex_http_client::HttpClient;
use codex_http_client::HttpError;
use codex_http_client::HttpResponse;
use codex_http_client::RetryAfter;
use http::StatusCode;
use http::header::CONTENT_TYPE;
use serde::Deserialize;

use crate::auth::CLIENT_ID_OVERRIDE_ENV_VAR;
use crate::auth::RelayRequestError;

/// 中转站控制台根地址。provider 的 base_url 另带 `/v1`，这里是 `/api/*` 的根。
pub const RELAY_BASE_URL: &str = "https://closedai.kylenqaq.com";
/// 覆盖中转站根地址（测试或预发环境用）。
pub const RELAY_BASE_URL_OVERRIDE_ENV_VAR: &str = "NAICODE_RELAY_BASE_URL_OVERRIDE";
/// 只覆盖刷新所用的 token 端点完整 URL（测试用）。
pub const RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR: &str =
    "NAICODE_RELAY_REFRESH_TOKEN_URL_OVERRIDE";
/// NaiCode CLI 在中转站登记的 public client。嵌入 NaiCode 内核的客户端通过
/// [`CLIENT_ID_OVERRIDE_ENV_VAR`] 换成自己的 client_id（如 `naicode-desktop`）。
pub const RELAY_CLIENT_ID: &str = "naicode-cli";

pub(crate) const DEVICE_CODE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// 429 未带 `Retry-After` 时的冷却时间。
pub(crate) const DEFAULT_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(30);
/// 单次 form 请求超时。刷新失败后要在服务端 30 秒幂等窗口内重发，所以不能太长。
pub(crate) const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const FORM_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

/// 当前进程使用的中转站根地址（不带结尾 `/`）。
pub fn relay_base_url() -> String {
    std::env::var(RELAY_BASE_URL_OVERRIDE_ENV_VAR)
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| RELAY_BASE_URL.to_string())
}

/// 中转站 OAuth 的 client_id：授权 URL、换码、设备码、刷新、revoke 全部用它。
///
/// 中转站把 refresh token 绑定到签发它的 client，换 client 刷新会得到
/// `invalid_grant`；所以嵌入方用自己的 client_id 登录后，刷新也必须沿用同一个。
pub fn relay_oauth_client_id() -> String {
    std::env::var(CLIENT_ID_OVERRIDE_ENV_VAR)
        .ok()
        .map(|client_id| client_id.trim().to_string())
        .filter(|client_id| !client_id.is_empty())
        .unwrap_or_else(|| RELAY_CLIENT_ID.to_string())
}

/// token 端点的三种 grant。
pub(crate) enum RelayTokenGrant<'a> {
    AuthorizationCode {
        code: &'a str,
        redirect_uri: &'a str,
        code_verifier: &'a str,
    },
    RefreshToken(&'a str),
    DeviceCode(&'a str),
}

/// token 端点成功响应。明文 token 不实现 Debug。
#[derive(Deserialize)]
pub(crate) struct RelayTokenResponse {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_in: i64,
    pub(crate) session_id: String,
}

/// token / revoke 端点的失败。
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RelayTokenError {
    /// HTTP 400 的标准 OAuth 错误；`code` 是机器可判定的 `error` 字段。
    #[error("{description}")]
    Rejected { code: String, description: String },
    #[error("酸奶中转站请求过于频繁，请 {} 秒后重试", .retry_after.as_secs().max(1))]
    RateLimited { retry_after: Duration },
    #[error("酸奶中转站返回 HTTP {status}")]
    Http { status: StatusCode },
    /// 连接没建立（DNS、TCP/TLS 握手、代理配置、网络策略），请求肯定没送达。
    #[error("连接酸奶中转站失败: {0}")]
    NotSent(String),
    /// 发出后超时或连接中断，服务端可能已经处理。
    #[error("与酸奶中转站的连接中断: {0}")]
    Interrupted(String),
    /// 2xx 但响应体读不全或解析失败，服务端已经处理。
    #[error("酸奶中转站返回的凭据无效")]
    InvalidResponse,
}

impl RelayTokenError {
    /// 请求可能已被服务端处理：refresh token 也许已经轮换，必须在 30 秒幂等窗口内
    /// 用同一个旧 refresh token 重发，才能拿回那对新 token。服务端自己回的 500
    /// `server_error` 已回滚，不在此列。
    pub(crate) fn may_have_reached_server(&self) -> bool {
        match self {
            Self::Interrupted(_) | Self::InvalidResponse => true,
            Self::Http { status } => matches!(
                *status,
                StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            ),
            Self::Rejected { .. } | Self::RateLimited { .. } | Self::NotSent(_) => false,
        }
    }

    /// 服务端的中文说明；空时用 `fallback`。
    pub(crate) fn description_or(&self, fallback: &str) -> String {
        match self {
            Self::Rejected { description, .. } if !description.trim().is_empty() => {
                description.clone()
            }
            Self::Rejected { .. }
            | Self::RateLimited { .. }
            | Self::Http { .. }
            | Self::NotSent(_)
            | Self::Interrupted(_)
            | Self::InvalidResponse => fallback.to_string(),
        }
    }
}

/// `POST /api/cli/oauth/token`。client_id 由 [`relay_oauth_client_id`] 决定。
pub(crate) async fn request_relay_token(
    client: &HttpClient,
    token_url: &str,
    grant: RelayTokenGrant<'_>,
) -> Result<RelayTokenResponse, RelayTokenError> {
    let client_id = relay_oauth_client_id();
    // Serializer 里有非 Sync 的字段，必须在 await 之前用完丢掉，否则整个刷新 future 不是 Send。
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        match grant {
            RelayTokenGrant::AuthorizationCode {
                code,
                redirect_uri,
                code_verifier,
            } => form
                .append_pair("grant_type", "authorization_code")
                .append_pair("client_id", &client_id)
                .append_pair("code", code)
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("code_verifier", code_verifier),
            RelayTokenGrant::RefreshToken(refresh_token) => form
                .append_pair("grant_type", "refresh_token")
                .append_pair("client_id", &client_id)
                .append_pair("refresh_token", refresh_token),
            RelayTokenGrant::DeviceCode(device_code) => form
                .append_pair("grant_type", DEVICE_CODE_GRANT_TYPE)
                .append_pair("client_id", &client_id)
                .append_pair("device_code", device_code),
        };
        form.finish()
    };
    let response = post_form(client, token_url, body).await?;
    let token = response
        .json::<RelayTokenResponse>()
        .await
        .map_err(|_| RelayTokenError::InvalidResponse)?;
    if token.access_token.trim().is_empty()
        || token.refresh_token.trim().is_empty()
        || token.session_id.trim().is_empty()
        || token.expires_in <= 0
    {
        return Err(RelayTokenError::InvalidResponse);
    }
    Ok(token)
}

/// 登出：`POST /api/cli/oauth/revoke`，撤销 refresh token 所在的会话。
/// 服务端幂等、总是成功；调用方忽略失败并照常删除本地凭据。
pub(crate) async fn revoke_relay_refresh_token(
    client: &HttpClient,
    revoke_url: &str,
    refresh_token: &str,
) -> Result<(), RelayTokenError> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &relay_oauth_client_id())
        .append_pair("token", refresh_token)
        .append_pair("token_type_hint", "refresh_token")
        .finish();
    post_form(client, revoke_url, body).await.map(drop)
}

/// 发送 form 请求；429 与非 2xx 转成 [`RelayTokenError`]，成功时交回响应。
pub(crate) async fn post_form(
    client: &HttpClient,
    url: &str,
    body: String,
) -> Result<HttpResponse, RelayTokenError> {
    let response = client
        .post(url)
        .timeout(TOKEN_REQUEST_TIMEOUT)
        .header(CONTENT_TYPE, FORM_CONTENT_TYPE)
        .body(body)
        .send()
        .await
        .map_err(|error| {
            let unsent = !error.is_timeout()
                && (error.is_connect()
                    || matches!(
                        error,
                        HttpError::Policy(_) | HttpError::Route(_) | HttpError::Build(_)
                    ));
            if unsent {
                RelayTokenError::NotSent(error.to_string())
            } else {
                RelayTokenError::Interrupted(error.to_string())
            }
        })?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(RelayTokenError::RateLimited {
            retry_after: retry_after_delay(&response),
        });
    }
    if status.is_client_error() {
        let body = response.text().await.unwrap_or_default();
        return Err(match parse_relay_error_body(&body) {
            Some((code, description)) => RelayTokenError::Rejected { code, description },
            None => RelayTokenError::Http { status },
        });
    }
    if !status.is_success() {
        // 5xx（含 `server_error`）按临时故障处理，不当成凭据被拒。
        return Err(RelayTokenError::Http { status });
    }
    Ok(response)
}

/// 读 `Retry-After`（秒数或 HTTP 日期）；缺失时按 [`DEFAULT_RATE_LIMIT_COOLDOWN`]。
pub(crate) fn retry_after_delay(response: &HttpResponse) -> Duration {
    RetryAfter::from_headers(response.headers())
        .map_or(DEFAULT_RATE_LIMIT_COOLDOWN, RetryAfter::remaining_delay)
}

/// 解析两种错误体，返回 `(code, 说明)`：
/// `{"error":"<code>","error_description":"..."}` 或
/// `{"error":{"code":"<code>","message":"...","type":"cli_oauth"}}`。
pub(crate) fn parse_relay_error_body(body: &str) -> Option<(String, String)> {
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    match value.get("error")? {
        serde_json::Value::String(code) => Some((
            code.clone(),
            value
                .get("error_description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        )),
        serde_json::Value::Object(error) => Some((
            error.get("code")?.as_str()?.to_string(),
            error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        )),
        _ => None,
    }
}

/// 附属端点（account / routing / sessions / group）与 `/v1` OAuth 鉴权的失败。
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RelayApiError {
    /// 凭据缺失、刷新失败或网络错误。
    #[error(transparent)]
    Request(#[from] RelayRequestError),
    #[error("酸奶中转站登录已过期，请重新运行 `naicode login`")]
    AccessTokenExpired,
    #[error("当前登录会话已被撤销，请重新运行 `naicode login`")]
    SessionRevoked,
    #[error("酸奶中转站登录凭据无效，请重新运行 `naicode login`")]
    InvalidToken,
    #[error("酸奶中转站账户已被禁用")]
    AccountDisabled,
    #[error("当前分组已不可用，请用 /model 重新选择分组")]
    GroupNotAllowed,
    #[error("当前账户不能使用自动分组")]
    AutoRoutingUnavailable,
    #[error("酸奶中转站请求过于频繁，请 {retry_after_secs} 秒后重试")]
    RateLimited { retry_after_secs: u64 },
    #[error("酸奶中转站拒绝了请求（HTTP {status}）：{message}")]
    Rejected {
        status: u16,
        code: String,
        message: String,
    },
    #[error("酸奶中转站响应无效：{0}")]
    InvalidResponse(String),
    #[error("清除本地登录凭据失败：{0}")]
    LocalCredentials(String),
}

impl RelayApiError {
    /// 按状态码与错误体归类。`/v1/*` 的 OAuth 鉴权失败（含 403
    /// `group_not_allowed`）与附属端点同形态，调用方可直接复用。
    pub fn from_response_body(status: StatusCode, body: &str) -> Self {
        let Some((code, message)) = parse_relay_error_body(body) else {
            return Self::Rejected {
                status: status.as_u16(),
                code: String::new(),
                message: status.canonical_reason().unwrap_or("未知错误").to_string(),
            };
        };
        match code.as_str() {
            "access_token_expired" => Self::AccessTokenExpired,
            "session_revoked" => Self::SessionRevoked,
            "invalid_token" => Self::InvalidToken,
            "account_disabled" => Self::AccountDisabled,
            "group_not_allowed" => Self::GroupNotAllowed,
            "auto_routing_unavailable" => Self::AutoRoutingUnavailable,
            _ => Self::Rejected {
                status: status.as_u16(),
                message: if message.trim().is_empty() {
                    code.clone()
                } else {
                    message
                },
                code,
            },
        }
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
