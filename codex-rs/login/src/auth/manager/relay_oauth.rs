//! 酸奶中转站 OAuth 的刷新串行化与带鉴权请求的执行。
//!
//! refresh token 每次刷新都轮换；同一个旧 refresh token 超过 30 秒再用会被当成重放，
//! 整个会话被撤销。所以同一 codex_home 的刷新必须串行：进程内每个 home 一个信号量，
//! 跨进程用 `<codex_home>/relay-refresh.lock` 文件锁。拿到锁后先重读存储，别的进程
//! 已经刷新过就直接用新 token，不再拿旧 refresh token 去换。
//!
//! 失败分类：
//! - 可能已送达（读超时、发出后连接中断、502/503/504、2xx 但响应体坏）：持锁立即用同一个
//!   旧 refresh token 重发，最多 2 次、总共不超过 25 秒，赶在服务端 30 秒幂等窗口内；
//! - 确定没送达（连接/DNS 失败）与服务端 500（已回滚）：临时失败，下次请求再刷新；
//! - 429：按 `Retry-After`（缺省 30 秒）冷却，冷却期内不再请求 token 端点，不要求重新登录；
//! - `invalid_grant` 等 4xx 拒绝：永久失败，提示重新 `naicode login`，并按当前凭据快照记录，
//!   之后的请求不再重复撞 token 端点。

use std::collections::HashMap;
use std::fs::File;
use std::fs::OpenOptions;
use std::fs::TryLockError;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use http::StatusCode;
use once_cell::sync::Lazy;
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use super::AuthManager;
use super::CodexAuth;
use super::RefreshTokenError;
use crate::auth::storage::RelayOAuthTokens;
use crate::default_client::create_default_auth_client;
use crate::oauth::RefreshReason;
use crate::relay::api::RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR;
use crate::relay::api::RelayTokenError;
use crate::relay::api::RelayTokenGrant;
use crate::relay::api::TOKEN_REQUEST_TIMEOUT;
use crate::relay::api::relay_base_url;
use crate::relay::api::relay_oauth_client_id;
use crate::relay::api::request_relay_token;
use codex_protocol::auth::RefreshTokenFailedError;
use codex_protocol::auth::RefreshTokenFailedReason;

const REFRESH_LOCK_FILE: &str = "relay-refresh.lock";
/// 等其他进程刷新的上限：对方单次 token 请求 10 秒超时、重发总共不超过 25 秒，留出余量。
const REFRESH_LOCK_TIMEOUT: Duration = Duration::from_secs(45);
const REFRESH_LOCK_POLL: Duration = Duration::from_millis(50);
/// 可能已送达的刷新失败后，最多再用同一个旧 refresh token 重发几次。
const MAX_REFRESH_REDELIVERIES: u32 = 2;
/// 重发的总时长上限，留在服务端 30 秒幂等窗口之内。
const REFRESH_REDELIVERY_BUDGET: Duration = Duration::from_secs(25);
const REFRESH_REDELIVERY_DELAY: Duration = Duration::from_millis(500);

#[derive(Debug, PartialEq, Eq, Error)]
pub enum RelayRequestError {
    #[error("尚未登录酸奶中转站，请先运行 `naicode login`")]
    NotLoggedIn,
    #[error("酸奶中转站 OAuth 凭据不完整，请重新登录")]
    InvalidCredentials,
    #[error("酸奶中转站登录已失效，请重新运行 `naicode login`")]
    ReauthenticationRequired,
    #[error("酸奶中转站请求过于频繁，请 {retry_after_secs} 秒后重试")]
    RateLimited { retry_after_secs: u64 },
    #[error("连接酸奶中转站失败: {0}")]
    Network(String),
    #[error("酸奶中转站拒绝了请求（HTTP {status}）")]
    Http { status: StatusCode },
}

impl RelayRequestError {
    pub fn category(&self) -> &'static str {
        match self {
            Self::NotLoggedIn => "not_logged_in",
            Self::InvalidCredentials => "invalid_credentials",
            Self::ReauthenticationRequired => "reauthentication_required",
            Self::RateLimited { .. } => "rate_limited",
            Self::Network(_) => "network",
            Self::Http { .. } => "http",
        }
    }
}

impl From<RefreshTokenError> for RelayRequestError {
    fn from(error: RefreshTokenError) -> Self {
        match error {
            RefreshTokenError::Permanent(_) => Self::ReauthenticationRequired,
            RefreshTokenError::Transient(error) => match error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<RelayRefreshRateLimited>())
            {
                Some(limited) => Self::RateLimited {
                    retry_after_secs: limited.retry_after_secs,
                },
                None => Self::Network(error.to_string()),
            },
            RefreshTokenError::Policy(error) => Self::Network(error.to_string()),
        }
    }
}

/// 刷新被 429 限流；装在 `RefreshTokenError::Transient` 的 io::Error 里向上传。
#[derive(Debug, Error)]
#[error("酸奶中转站刷新登录过于频繁，请 {retry_after_secs} 秒后重试")]
pub(crate) struct RelayRefreshRateLimited {
    pub(crate) retry_after_secs: u64,
}

/// 同一 codex_home 在本进程内共享的刷新协调器。
#[derive(Debug)]
pub(super) struct RelayRefreshCoordinator {
    lock: Semaphore,
    cooldown_until: Mutex<Option<Instant>>,
}

impl RelayRefreshCoordinator {
    fn cooldown_remaining(&self) -> Option<Duration> {
        let cooldown_until = self
            .cooldown_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cooldown_until
            .map(|until| until.saturating_duration_since(Instant::now()))
            .filter(|remaining| !remaining.is_zero())
    }

    fn start_cooldown(&self, retry_after: Duration) {
        *self
            .cooldown_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Instant::now() + retry_after);
    }
}

static RELAY_REFRESH_COORDINATORS: Lazy<Mutex<HashMap<String, Arc<RelayRefreshCoordinator>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(super) fn relay_refresh_coordinator(codex_home: &Path) -> Arc<RelayRefreshCoordinator> {
    let normalized = codex_home
        .canonicalize()
        .unwrap_or_else(|_| codex_home.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let mut registry = RELAY_REFRESH_COORDINATORS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(registry.entry(normalized).or_insert_with(|| {
        Arc::new(RelayRefreshCoordinator {
            lock: Semaphore::new(1),
            cooldown_until: Mutex::new(None),
        })
    }))
}

fn transient(message: &str) -> RefreshTokenError {
    RefreshTokenError::Transient(io::Error::other(message.to_string()))
}

fn rate_limited(retry_after: Duration) -> RefreshTokenError {
    RefreshTokenError::Transient(io::Error::other(RelayRefreshRateLimited {
        retry_after_secs: retry_after.as_secs().max(1),
    }))
}

/// token 端点的 400 拒绝都需要重新登录；只有说明文字因原因而异。
fn permanent_refresh_failure(code: &str, description: &str) -> RefreshTokenFailedError {
    match code {
        "invalid_grant" => RefreshTokenFailedError::new(
            RefreshTokenFailedReason::Revoked,
            "酸奶中转站登录已失效（可能已过期或已被撤销），请重新运行 `naicode login`。"
                .to_string(),
        ),
        "invalid_client" => RefreshTokenFailedError::new(
            RefreshTokenFailedReason::Other,
            format!(
                "客户端标识「{}」未在酸奶中转站登记，请检查 CODEX_APP_SERVER_LOGIN_CLIENT_ID 后重新登录。",
                relay_oauth_client_id()
            ),
        ),
        _ => RefreshTokenFailedError::new(
            RefreshTokenFailedReason::Other,
            format!(
                "刷新酸奶中转站登录失败（{code}：{description}），请重新运行 `naicode login`。"
            ),
        ),
    }
}

/// 跨进程刷新锁。codex_home 不存在（纯内存凭据）时没有可共享的存储，不加锁。
async fn lock_refresh_file(codex_home: &Path) -> Result<Option<File>, RefreshTokenError> {
    if !codex_home.is_dir() {
        return Ok(None);
    }
    let path = codex_home.join(REFRESH_LOCK_FILE);
    let file = tokio::task::spawn_blocking(move || -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let deadline = std::time::Instant::now() + REFRESH_LOCK_TIMEOUT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(REFRESH_LOCK_POLL);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "等待其他 NaiCode 进程刷新酸奶中转站登录超时",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    })
    .await
    .map_err(|error| RefreshTokenError::Transient(io::Error::other(error)))?
    .map_err(RefreshTokenError::Transient)?;
    Ok(Some(file))
}

impl AuthManager {
    /// 带 relay access token 执行一次请求：到期前主动刷新；遇 401 刷新后最多重放一次。
    ///
    /// 刷新与模型请求共用同一把锁；锁内先从 file/keyring 重读凭据，已被换过就直接重放，
    /// 否则才去 token 端点刷新。
    pub async fn execute_relay_request<F>(
        &self,
        build_request: F,
    ) -> Result<codex_http_client::HttpResponse, RelayRequestError>
    where
        F: Fn(&str) -> codex_http_client::RequestBuilder,
    {
        let auth = self.auth_cached().ok_or(RelayRequestError::NotLoggedIn)?;
        let CodexAuth::RelayOAuth(relay_auth) = &auth else {
            return Err(RelayRequestError::InvalidCredentials);
        };
        let mut snapshot = relay_auth
            .tokens()
            .map_err(|_| RelayRequestError::InvalidCredentials)?;
        if let Some(reason) = Self::proactive_refresh_reason(&auth) {
            match self.refresh_relay_guarded(&snapshot, reason).await {
                Ok(()) => {}
                // 提前刷新遇到限流或网络问题，而 access token 其实还没过期：先照常用它。
                Err(RefreshTokenError::Transient(_))
                    if snapshot.expires_at > Utc::now().timestamp() => {}
                Err(error) => return Err(error.into()),
            }
            snapshot = self
                .cached_relay_tokens()
                .ok_or(RelayRequestError::ReauthenticationRequired)?;
        }
        if snapshot.access_token.trim().is_empty()
            || snapshot.refresh_token.trim().is_empty()
            || snapshot.session_id.trim().is_empty()
        {
            return Err(RelayRequestError::InvalidCredentials);
        }

        let response = build_request(&snapshot.access_token)
            .send()
            .await
            .map_err(|error| RelayRequestError::Network(error.to_string()))?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }

        self.refresh_relay_guarded(&snapshot, RefreshReason::UnauthorizedRecovery)
            .await?;
        let retry_tokens = self
            .cached_relay_tokens()
            .ok_or(RelayRequestError::ReauthenticationRequired)?;
        build_request(&retry_tokens.access_token)
            .send()
            .await
            .map_err(|error| RelayRequestError::Network(error.to_string()))
    }

    pub(crate) fn cached_relay_tokens(&self) -> Option<RelayOAuthTokens> {
        match self.auth_cached() {
            Some(CodexAuth::RelayOAuth(relay_auth)) => relay_auth.tokens().ok(),
            _ => None,
        }
    }

    /// 刷新 relay token。`stale` 是调用方用过（被拒绝或即将过期）的那组 token。
    pub(super) async fn refresh_relay_guarded(
        &self,
        stale: &RelayOAuthTokens,
        reason: RefreshReason,
    ) -> Result<(), RefreshTokenError> {
        let coordinator = Arc::clone(&self.relay_refresh_coordinator);
        let _guard = coordinator
            .lock
            .acquire()
            .await
            .map_err(|_| transient("relay refresh coordinator closed"))?;
        if self.reload_relay_auth(stale).await? {
            return Ok(());
        }
        if let Some(remaining) = coordinator.cooldown_remaining() {
            return Err(rate_limited(remaining));
        }
        let _file_lock = lock_refresh_file(&self.codex_home).await?;
        // 等文件锁期间，另一个进程可能刚刷新完。
        if self.reload_relay_auth(stale).await? {
            return Ok(());
        }
        let current = self
            .auth_cached()
            .ok_or_else(|| transient("relay OAuth 凭据缺失"))?;
        let CodexAuth::RelayOAuth(relay_auth) = &current else {
            return Err(transient("relay OAuth 凭据缺失"));
        };
        if let Some(error) = self.refresh_failure_for_auth(&current) {
            return Err(RefreshTokenError::Permanent(error));
        }
        let tokens = relay_auth.tokens().map_err(RefreshTokenError::Transient)?;
        let token_url = std::env::var(RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR)
            .unwrap_or_else(|_| format!("{}/api/cli/oauth/token", relay_base_url()));
        let client = create_default_auth_client(&token_url, &self.auth_route_config)
            .map_err(|error| RefreshTokenError::Transient(io::Error::other(error)))?;
        tracing::info!(?reason, "refreshing relay OAuth token");
        // 服务端一提交就作废旧 refresh token，只留 30 秒幂等窗口：可能已送达的失败
        // 必须趁还持有文件锁，立即用同一个旧 refresh token 重发，拿回同一对新 token。
        let started = Instant::now();
        let mut redeliveries = 0;
        let result = loop {
            match request_relay_token(
                &client,
                &token_url,
                RelayTokenGrant::RefreshToken(&tokens.refresh_token),
            )
            .await
            {
                Err(error)
                    if error.may_have_reached_server()
                        && redeliveries < MAX_REFRESH_REDELIVERIES
                        && started.elapsed() + REFRESH_REDELIVERY_DELAY + TOKEN_REQUEST_TIMEOUT
                            <= REFRESH_REDELIVERY_BUDGET =>
                {
                    redeliveries += 1;
                    tracing::warn!(
                        "relay refresh may have reached the server ({error}); resending the same refresh token"
                    );
                    tokio::time::sleep(REFRESH_REDELIVERY_DELAY).await;
                }
                result => break result,
            }
        };
        match result {
            Ok(refreshed) => relay_auth
                .persist_tokens(RelayOAuthTokens {
                    access_token: refreshed.access_token,
                    refresh_token: refreshed.refresh_token,
                    expires_at: Utc::now().timestamp() + refreshed.expires_in,
                    session_id: refreshed.session_id,
                    ..tokens
                })
                .map_err(RefreshTokenError::Transient),
            Err(RelayTokenError::RateLimited { retry_after }) => {
                coordinator.start_cooldown(retry_after);
                Err(rate_limited(retry_after))
            }
            Err(RelayTokenError::Rejected { code, description }) => {
                // 不守文件锁的旧版本进程可能刚用掉了这个 refresh token。
                if self.reload_relay_auth(&tokens).await? {
                    return Ok(());
                }
                let error = permanent_refresh_failure(&code, &description);
                self.record_permanent_refresh_failure_if_unchanged(&current, &error);
                Err(RefreshTokenError::Permanent(error))
            }
            Err(error) => Err(RefreshTokenError::Transient(io::Error::other(
                error.to_string(),
            ))),
        }
    }

    /// 从存储重读并发布凭据；存储里的 refresh token 已不是 `stale` 时返回 true。
    async fn reload_relay_auth(&self, stale: &RelayOAuthTokens) -> Result<bool, RefreshTokenError> {
        loop {
            let generation = self.auth_change_state_tx.borrow().generation;
            let loaded = self.load_auth(/*cached_auth*/ None).await?;
            let Some(CodexAuth::RelayOAuth(relay_auth)) = loaded.as_ref() else {
                return Err(transient("酸奶中转站认证状态已变化"));
            };
            let changed = relay_auth
                .tokens()
                .map_err(RefreshTokenError::Transient)?
                .refresh_token
                != stale.refresh_token;
            // 只在期间没有登出或策略变化时发布。
            if self.publish_reloaded_auth(generation, loaded).is_some() {
                return Ok(changed);
            }
            if self.inner.is_poisoned() {
                return Err(transient("credential cache is unavailable"));
            }
        }
    }
}

#[cfg(test)]
#[path = "relay_oauth_tests.rs"]
mod tests;
