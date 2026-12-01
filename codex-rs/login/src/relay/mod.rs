//! 酸奶中转站（closedai）账号层。
//!
//! 登录只走 CLI OAuth：浏览器授权码 + PKCE（[`oauth`]）或设备码（[`device`]），
//! 拿到 15 分钟 access token 与可轮换 refresh token，以 `RelayOAuthTokens` 模式
//! 存进 auth.json；不创建、不保存长期 sk- key。已登录后的余额、路由、会话管理
//! 在 [`account`]，模型与价格目录在 [`pricing`]，端点契约与错误解析在 [`api`]。

pub mod account;
pub mod api;
pub mod device;
pub mod notice;
pub mod oauth;
pub mod pricing;
pub mod state;

use crate::AuthRouteConfig;
use crate::auth::AuthKeyringBackendKind;
use crate::auth::AuthManager;
use crate::auth::RelayRequestError;
use account::RelayRouting;
use account::RoutingUpdate;
use api::RelayApiError;
use codex_config::types::AuthCredentialsStoreMode;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use codex_protocol::auth::AuthMode;
use state::RelayState;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

/// 便捷入口（按 `codex_home` 自建 AuthManager）的错误。
#[derive(Debug, thiserror::Error)]
pub enum RelayLoginError {
    #[error("IO 错误: {0}")]
    Io(String),
    #[error("尚未登录酸奶中转站，请先运行 `naicode login`")]
    NotLoggedIn,
    #[error(transparent)]
    Api(#[from] RelayApiError),
    #[error(transparent)]
    OAuthRequest(#[from] RelayRequestError),
}

impl From<std::io::Error> for RelayLoginError {
    fn from(err: std::io::Error) -> Self {
        RelayLoginError::Io(err.to_string())
    }
}

/// 独立入口自建 AuthManager 时使用传输层默认代理行为（与外部 bearer 鉴权一致）。
pub(crate) fn transport_default_auth_route_config() -> AuthRouteConfig {
    AuthRouteConfig::from_http_client_factory(HttpClientFactory::new(
        OutboundProxyPolicy::ReqwestDefault,
    ))
}

/// 给没有现成 [`AuthManager`] 的调用方（CLI 子命令、TUI 后台任务）建一个，
/// 用来调用 [`account`] 里的附属端点。`store_mode`/`keyring` 取自用户配置。
pub async fn relay_auth_manager(
    codex_home: &Path,
    store_mode: AuthCredentialsStoreMode,
    keyring: AuthKeyringBackendKind,
) -> Arc<AuthManager> {
    AuthManager::shared(
        codex_home.to_path_buf(),
        /*enable_codex_api_key_env*/ false,
        store_mode,
        /*forced_chatgpt_workspace_id*/ None,
        /*chatgpt_base_url*/ None,
        keyring,
        transport_default_auth_route_config(),
    )
    .await
}

/// 按默认存储方式加载凭据，并确认当前是中转站 OAuth 登录。
async fn logged_in_relay_manager(codex_home: &Path) -> Result<Arc<AuthManager>, RelayLoginError> {
    let auth_manager = relay_auth_manager(
        codex_home,
        AuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::default(),
    )
    .await;
    if auth_manager.get_api_auth_mode() != Some(AuthMode::RelayOAuthTokens) {
        return Err(RelayLoginError::NotLoggedIn);
    }
    Ok(auth_manager)
}

/// 开关自动分组或固定分组；成功后返回服务端的最新路由状态。
pub async fn relay_update_routing(
    codex_home: &Path,
    update: &RoutingUpdate,
) -> Result<RelayRouting, RelayLoginError> {
    let auth_manager = logged_in_relay_manager(codex_home).await?;
    Ok(account::update_relay_routing(&auth_manager, update).await?)
}

/// 换分组：远端 `PUT /api/cli/oauth/group` 成功后再写 relay.json 缓存。
pub async fn relay_switch_group(codex_home: &Path, new_group: &str) -> Result<(), RelayLoginError> {
    let auth_manager = logged_in_relay_manager(codex_home).await?;
    account::relay_switch_group_with_manager(&auth_manager, new_group).await?;
    let mut state = RelayState::load(codex_home)?;
    state.group = Some(new_group.to_string());
    state.save(codex_home)?;
    Ok(())
}

/// 在同步代码（`spawn_blocking` 线程）里跑一个 future：优先复用所在的 tokio 运行时，
/// 没有运行时就临时建一个。不能在异步执行上下文里调用。
pub(crate) fn block_on<F: Future>(future: F) -> std::io::Result<F::Output> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(handle.block_on(future)),
        Err(_) => Ok(tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(future)),
    }
}
