//! 已登录会话的附属端点：账户余额、自动分组路由、换组、会话列表与撤销。
//!
//! 全部经 [`AuthManager::execute_relay_request`] 带 `Authorization: Bearer nai_at_...`：
//! access token 到期前主动刷新，遇 401 刷新后重放一次。成功响应是
//! `{"success":true,"data":...}` 信封；失败按 [`RelayApiError`] 归类。

use http::Method;
use http::StatusCode;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::api::RelayApiError;
use super::api::relay_base_url;
use super::api::retry_after_delay;
use super::pricing::PricingDisplay;
use crate::auth::AuthManager;
use crate::default_client::create_client;

/// `GET /api/cli/oauth/account`。`balance`/`used` 已按站点展示货币换算，
/// 展示时配 `display.currency_symbol`；`quota` 是原始额度单位。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RelayAccount {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub quota: i64,
    #[serde(default)]
    pub used_quota: i64,
    #[serde(default)]
    pub request_count: i64,
    #[serde(default)]
    pub balance: f64,
    #[serde(default)]
    pub used: f64,
    #[serde(default)]
    pub display: PricingDisplay,
}

/// 当前会话的路由状态（GET 与 PUT `/api/cli/oauth/routing` 同结构）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RelayRouting {
    /// 是否按自动分组列表依次尝试。
    pub auto: bool,
    /// 账户能否开启自动分组；false 时开启会得到 [`RelayApiError::AutoRoutingUnavailable`]。
    pub available: bool,
    /// 关闭自动分组时实际使用的分组。
    #[serde(default)]
    pub group: String,
    /// 自动分组依次尝试的分组。
    #[serde(default)]
    pub auto_groups: Vec<String>,
}

/// `PUT /api/cli/oauth/routing` 的请求体：`{"auto":true}`、`{"auto":false}` 或
/// `{"auto":false,"group":"x"}`。`auto:false` 不带分组时，只有当前是自动分组才回到
/// 账户自身分组，否则不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutingUpdate {
    pub auto: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// `GET /api/cli/oauth/sessions` 的一项：本账户在所有客户端上的登录会话。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RelaySession {
    pub id: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub client_kind: String,
    #[serde(default)]
    pub device_name: String,
    /// Unix 秒。
    #[serde(default)]
    pub last_used_at: i64,
    #[serde(default)]
    pub last_ip: String,
    /// Unix 秒。
    #[serde(default)]
    pub created_at: i64,
    /// 是否是发起本次请求的会话。
    #[serde(default)]
    pub current: bool,
}

#[derive(Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

/// 账户名、分组与余额。
pub async fn fetch_relay_account(
    auth_manager: &AuthManager,
) -> Result<RelayAccount, RelayApiError> {
    relay_json(auth_manager, Method::GET, "/api/cli/oauth/account", None)
        .await?
        .ok_or_else(missing_data)
}

/// 当前会话的自动分组状态。
pub async fn fetch_relay_routing(
    auth_manager: &AuthManager,
) -> Result<RelayRouting, RelayApiError> {
    relay_json(auth_manager, Method::GET, "/api/cli/oauth/routing", None)
        .await?
        .ok_or_else(missing_data)
}

/// 开关自动分组或固定到某个分组；返回值与 GET 同结构，可直接刷新界面。
pub async fn update_relay_routing(
    auth_manager: &AuthManager,
    update: &RoutingUpdate,
) -> Result<RelayRouting, RelayApiError> {
    let body = serde_json::to_value(update)
        .map_err(|error| RelayApiError::InvalidResponse(error.to_string()))?;
    relay_json(
        auth_manager,
        Method::PUT,
        "/api/cli/oauth/routing",
        Some(&body),
    )
    .await?
    .ok_or_else(missing_data)
}

/// 把当前会话换到指定分组（`PUT /api/cli/oauth/group`），不新建凭据。
pub async fn relay_switch_group_with_manager(
    auth_manager: &AuthManager,
    group: &str,
) -> Result<(), RelayApiError> {
    let body = serde_json::json!({ "group": group });
    relay_json::<serde_json::Value>(
        auth_manager,
        Method::PUT,
        "/api/cli/oauth/group",
        Some(&body),
    )
    .await
    .map(drop)
}

/// 本账户所有客户端的登录会话，`current` 标出本机这一个。
pub async fn list_relay_sessions(
    auth_manager: &AuthManager,
) -> Result<Vec<RelaySession>, RelayApiError> {
    relay_json(auth_manager, Method::GET, "/api/cli/oauth/sessions", None)
        .await
        .map(Option::unwrap_or_default)
}

/// [`revoke_relay_session`] 撤销的是哪一个会话。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySessionRevocation {
    /// 其他设备或客户端的会话。
    OtherSession,
    /// 本机当前会话：已经登出并清除了本地凭据。
    LoggedOut,
}

/// 撤销本账户的某个会话（`DELETE /api/cli/oauth/sessions/{id}`）。
///
/// 如果 `session_id` 就是本机当前会话，改走完整登出（`/api/cli/oauth/revoke` + 清除本地
/// 凭据），避免留下一份已被服务端作废、下次请求才报 `session_revoked` 的凭据。
pub async fn revoke_relay_session(
    auth_manager: &AuthManager,
    session_id: &str,
) -> Result<RelaySessionRevocation, RelayApiError> {
    if auth_manager
        .cached_relay_tokens()
        .is_some_and(|tokens| tokens.session_id == session_id)
    {
        auth_manager
            .logout_with_revoke()
            .await
            .map_err(|error| RelayApiError::LocalCredentials(error.to_string()))?;
        return Ok(RelaySessionRevocation::LoggedOut);
    }
    let path = format!(
        "/api/cli/oauth/sessions/{}",
        urlencoding::encode(session_id)
    );
    relay_json::<serde_json::Value>(auth_manager, Method::DELETE, &path, None).await?;
    Ok(RelaySessionRevocation::OtherSession)
}

fn missing_data() -> RelayApiError {
    RelayApiError::InvalidResponse("缺少 data 字段".to_string())
}

async fn relay_json<T: DeserializeOwned>(
    auth_manager: &AuthManager,
    method: Method,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<Option<T>, RelayApiError> {
    let client = create_client();
    let url = format!("{}{path}", relay_base_url());
    let response = auth_manager
        .execute_relay_request(|token| {
            let request = client.request(method.clone(), &url).bearer_auth(token);
            match body {
                Some(body) => request.json(body),
                None => request,
            }
        })
        .await?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(RelayApiError::RateLimited {
            retry_after_secs: retry_after_delay(&response).as_secs().max(1),
        });
    }
    let text = response
        .text()
        .await
        .map_err(|error| RelayApiError::InvalidResponse(error.to_string()))?;
    if !status.is_success() {
        return Err(RelayApiError::from_response_body(status, &text));
    }
    let envelope = serde_json::from_str::<Envelope<T>>(&text)
        .map_err(|error| RelayApiError::InvalidResponse(error.to_string()))?;
    if !envelope.success {
        return Err(RelayApiError::Rejected {
            status: status.as_u16(),
            code: String::new(),
            message: if envelope.message.trim().is_empty() {
                "接口返回失败".to_string()
            } else {
                envelope.message
            },
        });
    }
    Ok(envelope.data)
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
