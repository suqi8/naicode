//! naicode 浏览器 OAuth 登录（Authorization Code + PKCE S256 + 本地回环）。
//!
//! naicode 起本地回环 → 生成 state + code_verifier/challenge → 打开酸奶中转站
//! consent 页面 → 用户同意 → 短期授权码回调 → CLI 用 code + verifier 换取
//! 15 分钟 access token 与可轮换 refresh token → 以 RelayOAuthTokens 模式持久化。
//! 整个流程不创建、不返回、不保存长期 sk-；手动 API key 仍是独立备用入口。
//!
//! 回环等待是同步的（tiny_http），调用方在 `spawn_blocking` 里运行；换码请求走
//! codex_http_client，与其他请求共用代理与证书配置。设备码登录见 [`super::device`]，
//! 两条路径共用 [`persist_relay_login`]。

use crate::auth::AuthDotJson;
use crate::auth::AuthKeyringBackendKind;
use crate::auth::RelayOAuthTokens;
use crate::auth::load_auth_dot_json;
use crate::auth::save_auth;
use crate::default_client::create_client;
use crate::relay::api::RelayTokenGrant;
use crate::relay::api::RelayTokenResponse;
use crate::relay::api::relay_base_url;
use crate::relay::api::relay_oauth_client_id;
use crate::relay::api::request_relay_token;
use crate::relay::api::revoke_relay_refresh_token;
use crate::relay::state::RelayState;
use base64::Engine;
use chrono::Utc;
use codex_config::types::AuthCredentialsStoreMode;
use codex_protocol::auth::AuthMode;
use sha2::Digest;
use std::path::Path;
use std::time::Duration;
use std::time::Instant;

/// 等待用户在浏览器完成授权的最长时间。
const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CALLBACK_URL_BYTES: usize = 4096;
/// 中转站对 device_name 的上限（字节）。
const MAX_DEVICE_NAME_BYTES: usize = 80;

/// OAuth 登录错误（浏览器与设备码两条路径共用）。
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RelayOAuthError {
    #[error("启动本地回环失败: {0}")]
    Bind(String),
    #[error("打开浏览器失败: {0}")]
    Browser(String),
    #[error("授权超时或被取消")]
    Timeout,
    #[error("state 校验失败（可能遭遇 CSRF）")]
    StateMismatch,
    #[error("授权失败: {0}")]
    Denied(String),
    #[error("换取凭据失败: {0}")]
    Exchange(String),
    #[error("写入本地凭据失败: {0}")]
    Persist(String),
    #[error("设备码已过期，请重新发起登录")]
    DeviceCodeExpired,
    #[error("酸奶中转站请求过于频繁，请稍后（约 {retry_after_secs} 秒）重新登录")]
    RateLimited { retry_after_secs: u64 },
}

/// 登录结果摘要（不含明文 token）。
#[derive(Debug, Clone)]
pub struct RelayOAuthSummary {
    pub group: String,
    pub model: String,
}

fn random_state() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 32]; // 256 bit state
    rand::rng().fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn generate_pkce() -> (String, String) {
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf);
    let digest = sha2::Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// 本机名作为 device_name：剔除控制字符，按字符边界截到 80 字节（与服务端一致）。
pub(crate) fn relay_device_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    let name = sanitize_device_name(&raw);
    if name.is_empty() {
        "NaiCode CLI".to_string()
    } else {
        name
    }
}

fn sanitize_device_name(raw: &str) -> String {
    let mut name = String::new();
    for ch in raw.trim().chars().filter(|ch| !ch.is_control()) {
        if name.len() + ch.len_utf8() > MAX_DEVICE_NAME_BYTES {
            break;
        }
        name.push(ch);
    }
    name
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedCallback {
    Authorized {
        code: String,
        group: String,
        model: String,
    },
    Denied(String),
}

#[derive(Debug, PartialEq, Eq)]
enum CallbackValidationError {
    NotCallback,
    Invalid,
    StateMismatch,
}

fn assign_unique(slot: &mut Option<String>, value: String) -> bool {
    if slot.is_some() {
        return false;
    }
    *slot = Some(value);
    true
}

/// 解析并验证浏览器回调。state 必须先通过，之后才接受 code 或 error。
fn parse_callback_url(
    url_raw: &str,
    expected_state: &str,
) -> Result<ParsedCallback, CallbackValidationError> {
    if url_raw.len() > MAX_CALLBACK_URL_BYTES {
        return Err(CallbackValidationError::Invalid);
    }
    let parsed = url::Url::parse(&format!("http://127.0.0.1{url_raw}"))
        .map_err(|_| CallbackValidationError::Invalid)?;
    if parsed.path() != "/callback" {
        return Err(CallbackValidationError::NotCallback);
    }

    let mut code = None;
    let mut error = None;
    let mut state = None;
    let mut group = None;
    let mut model = None;
    for (key, value) in parsed.query_pairs() {
        let slot = match key.as_ref() {
            "code" => &mut code,
            "error" => &mut error,
            "state" => &mut state,
            "group" => &mut group,
            "model" => &mut model,
            _ => continue,
        };
        if !assign_unique(slot, value.into_owned()) {
            return Err(CallbackValidationError::Invalid);
        }
    }

    if state.as_deref() != Some(expected_state) {
        return Err(CallbackValidationError::StateMismatch);
    }
    match (code, error) {
        (Some(code), None) if !code.is_empty() => Ok(ParsedCallback::Authorized {
            code,
            group: group.unwrap_or_default(),
            model: model.unwrap_or_default(),
        }),
        (None, Some(error)) if !error.is_empty() => Ok(ParsedCallback::Denied(error)),
        _ => Err(CallbackValidationError::Invalid),
    }
}

/// 运行一次浏览器 OAuth 登录，阻塞直到完成或超时。
///
/// 必须在异步执行上下文之外调用（CLI/TUI 用 `spawn_blocking`）。
/// `on_url` 回调用于向用户展示授权 URL（例如打印到终端）。
pub fn run_relay_oauth_login(
    codex_home: &Path,
    store_mode: AuthCredentialsStoreMode,
    keyring: AuthKeyringBackendKind,
    mut on_url: impl FnMut(&str),
) -> Result<RelayOAuthSummary, RelayOAuthError> {
    // 1) 起本地回环（随机端口）。中转站只接受精确的 127.0.0.1，不接受 localhost。
    let server =
        tiny_http::Server::http("127.0.0.1:0").map_err(|e| RelayOAuthError::Bind(e.to_string()))?;
    let port = match server.server_addr() {
        tiny_http::ListenAddr::IP(addr) => addr.port(),
        #[allow(unreachable_patterns)]
        _ => return Err(RelayOAuthError::Bind("无法确定回环端口".to_string())),
    };
    let state = random_state();
    let (code_verifier, code_challenge) = generate_pkce();
    let callback = format!("http://127.0.0.1:{port}/callback");
    let device_name = relay_device_name();
    let base_url = relay_base_url();

    // 2) 拼 OAuth Authorization Code + PKCE 授权页 URL 并打开浏览器。
    let auth_url = format!(
        "{base_url}/cli-auth?response_type=code&client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256&device_name={}",
        urlencoding::encode(&relay_oauth_client_id()),
        urlencoding::encode(&callback),
        urlencoding::encode(&state),
        urlencoding::encode(&code_challenge),
        urlencoding::encode(&device_name),
    );
    on_url(&auth_url);
    if let Err(e) = webbrowser::open(&auth_url) {
        // 打开失败不致命：用户可手动复制 URL。
        tracing::warn!("自动打开浏览器失败: {e}");
    }

    // 3) 等回调（带超时）。
    let (code, group_hint, model_hint) = wait_for_callback(&server, &state)?;

    // 4) 用授权码 + PKCE verifier 换短期 access / rotating refresh token。
    // 5) 以 RelayOAuthTokens 模式持久化，不再调用 login_with_api_key。
    let token_url = format!("{base_url}/api/cli/oauth/token");
    super::block_on(async {
        let token = request_relay_token(
            &create_client(),
            &token_url,
            RelayTokenGrant::AuthorizationCode {
                code: &code,
                redirect_uri: &callback,
                code_verifier: &code_verifier,
            },
        )
        .await
        .map_err(|e| RelayOAuthError::Exchange(e.description_or(&e.to_string())))?;
        persist_relay_login(
            codex_home,
            token,
            device_name,
            store_mode,
            keyring,
            group_hint,
            model_hint,
        )
        .await
    })
    .map_err(|e| RelayOAuthError::Exchange(e.to_string()))?
}

/// 浏览器与设备码登录共用的收尾：原子写入 auth.json（或凭据库），
/// relay.json 只记非敏感的 group/model 提示，不存 token。
///
/// 本地原有一份中转站登录时，新凭据写好后顺手撤销旧会话（结果忽略），
/// 免得每次重新登录都在服务端多留一个会话。
pub(crate) async fn persist_relay_login(
    codex_home: &Path,
    token: RelayTokenResponse,
    device_name: String,
    store_mode: AuthCredentialsStoreMode,
    keyring: AuthKeyringBackendKind,
    group: String,
    model: String,
) -> Result<RelayOAuthSummary, RelayOAuthError> {
    let auth = AuthDotJson {
        auth_mode: Some(AuthMode::RelayOAuthTokens),
        openai_api_key: None,
        tokens: None,
        last_refresh: None,
        agent_identity: None,
        personal_access_token: None,
        bedrock_api_key: None,
        bedrock_access_keys: None,
        relay_oauth: Some(RelayOAuthTokens {
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expires_at: Utc::now().timestamp() + token.expires_in,
            session_id: token.session_id,
            account_id: None,
            account_name: None,
            device_name: Some(device_name),
        }),
    };
    let previous = load_auth_dot_json(codex_home, store_mode, keyring)
        .ok()
        .flatten()
        .and_then(|previous| previous.relay_oauth)
        .filter(|previous| {
            auth.relay_oauth
                .as_ref()
                .is_some_and(|current| current.session_id != previous.session_id)
        });
    save_auth(codex_home, &auth, store_mode, keyring)
        .map_err(|e| RelayOAuthError::Persist(e.to_string()))?;
    if let Some(previous) = previous {
        let revoke_url = format!("{}/api/cli/oauth/revoke", relay_base_url());
        if let Err(error) =
            revoke_relay_refresh_token(&create_client(), &revoke_url, &previous.refresh_token).await
        {
            tracing::warn!("撤销旧的酸奶中转站会话失败: {error}");
        }
    }

    let mut st = RelayState::load(codex_home).unwrap_or_default();
    st.version = 1;
    if !group.is_empty() {
        st.group = Some(group.clone());
    }
    if !model.is_empty() {
        st.model = Some(model.clone());
    }
    if let Err(error) = st.save(codex_home) {
        tracing::warn!("写入 relay.json 失败: {error}");
    }

    Ok(RelayOAuthSummary { group, model })
}

/// 阻塞等待回环的 `/callback` 请求，校验 state，返回 (code, group, model)。
///
/// group/model 是授权页可能顺带回传的提示值（后端换码结果为准，这里作兜底）。
fn wait_for_callback(
    server: &tiny_http::Server,
    expected_state: &str,
) -> Result<(String, String, String), RelayOAuthError> {
    let deadline = Instant::now() + OAUTH_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RelayOAuthError::Timeout);
        }
        let request = match server.recv_timeout(remaining) {
            Ok(Some(req)) => req,
            Ok(None) => return Err(RelayOAuthError::Timeout),
            Err(e) => return Err(RelayOAuthError::Bind(e.to_string())),
        };
        if request.method() != &tiny_http::Method::Get {
            respond_html(request, "请求无效", "本地回调只接受 GET 请求。", 405);
            continue;
        }
        let url_raw = request.url().to_string();

        match parse_callback_url(&url_raw, expected_state) {
            Ok(ParsedCallback::Authorized { code, group, model }) => {
                respond_html(
                    request,
                    "登录成功",
                    "NaiCode 已连接到酸奶中转站，你可以关闭本页回到终端。",
                    200,
                );
                return Ok((code, group, model));
            }
            Ok(ParsedCallback::Denied(error)) => {
                respond_html(request, "授权失败", "你可以关闭本页并回到终端。", 200);
                return Err(RelayOAuthError::Denied(error));
            }
            Err(CallbackValidationError::NotCallback) => {
                let _ = request
                    .respond(tiny_http::Response::from_string("Not Found").with_status_code(404));
            }
            Err(CallbackValidationError::StateMismatch) => {
                respond_html(request, "校验失败", "state 不匹配，请重新发起授权。", 400);
            }
            Err(CallbackValidationError::Invalid) => {
                respond_html(request, "请求无效", "本地回调参数不完整或重复。", 400);
            }
        }
    }
}

/// 向浏览器返回与酸奶中转站授权页一致的简洁结果页。
/// 保持白底、细边框、柔和暖色强调，不使用夸张插画/渐变或 AI 风格文案。
fn respond_html(request: tiny_http::Request, title: &str, body: &str, status_code: u16) {
    let success = title == "登录成功";
    let icon = if success { "✓" } else { "!" };
    let icon_class = if success { "success" } else { "error" };
    let html = format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} · naicode</title>
<style>
:root{{--bg:#fafafa;--card:#fff;--text:#18181b;--muted:#71717a;--border:#e4e4e7;--accent:#f59e0b;--success:#16a34a;--error:#dc2626}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;background:var(--bg);color:var(--text);font-family:ui-sans-serif,system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif;display:grid;place-items:center;padding:24px}}
.card{{width:min(100%,420px);background:var(--card);border:1px solid var(--border);border-radius:14px;padding:32px;box-shadow:0 1px 2px rgba(0,0,0,.04)}}
.brand{{display:flex;align-items:center;gap:10px;margin-bottom:28px;font-size:14px;font-weight:600}}
.mark{{display:grid;place-items:center;width:28px;height:28px;border-radius:8px;background:#fef3c7;color:#92400e;font-weight:700}}
.status{{display:grid;place-items:center;width:44px;height:44px;border-radius:50%;font-size:22px;font-weight:600;margin-bottom:18px;background:#f4f4f5}}
.status.success{{color:var(--success);background:#f0fdf4}}
.status.error{{color:var(--error);background:#fef2f2}}
h1{{font-size:21px;line-height:1.3;margin:0 0 10px;font-weight:650;letter-spacing:-.01em}}
p{{font-size:14px;line-height:1.65;color:var(--muted);margin:0}}
.hint{{margin-top:24px;padding-top:20px;border-top:1px solid var(--border);font-size:12px;color:#a1a1aa}}
</style>
</head>
<body>
<main class="card">
  <div class="brand"><span class="mark">N</span><span>naicode</span></div>
  <div class="status {icon_class}" aria-hidden="true">{icon}</div>
  <h1>{title}</h1>
  <p>{body}</p>
  <div class="hint">现在可以关闭此页面并返回终端。</div>
</main>
</body>
</html>"#
    );
    let mut resp = tiny_http::Response::from_string(html).with_status_code(status_code);
    if let Ok(h) =
        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..])
    {
        resp.add_header(h);
    }
    let _ = request.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_requires_exact_path_and_matching_state() {
        assert_eq!(
            parse_callback_url("/callback?code=abc&state=expected", "expected"),
            Ok(ParsedCallback::Authorized {
                code: "abc".to_string(),
                group: String::new(),
                model: String::new(),
            })
        );
        assert_eq!(
            parse_callback_url("/callback-extra?code=abc&state=expected", "expected"),
            Err(CallbackValidationError::NotCallback)
        );
        assert_eq!(
            parse_callback_url("/callback?code=abc&state=wrong", "expected"),
            Err(CallbackValidationError::StateMismatch)
        );
    }

    #[test]
    fn denial_is_only_accepted_after_state_validation() {
        assert_eq!(
            parse_callback_url("/callback?error=access_denied", "expected"),
            Err(CallbackValidationError::StateMismatch)
        );
        assert_eq!(
            parse_callback_url("/callback?error=access_denied&state=expected", "expected"),
            Ok(ParsedCallback::Denied("access_denied".to_string()))
        );
    }

    #[test]
    fn callback_rejects_duplicate_or_ambiguous_parameters() {
        for raw in [
            "/callback?code=a&code=b&state=expected",
            "/callback?code=a&error=access_denied&state=expected",
            "/callback?code=a&state=expected&state=expected",
        ] {
            assert_eq!(
                parse_callback_url(raw, "expected"),
                Err(CallbackValidationError::Invalid),
                "accepted invalid callback: {raw}"
            );
        }
    }

    #[test]
    fn device_name_drops_control_chars_and_fits_80_bytes_on_char_boundary() {
        let long = format!("{}{}", "a".repeat(79), "设备");
        assert_eq!(
            (
                sanitize_device_name("  dev\u{7}-box\n "),
                sanitize_device_name(&long),
            ),
            ("dev-box".to_string(), "a".repeat(79)),
        );
    }

    #[test]
    fn pkce_values_use_base64url_without_padding() {
        let (verifier, challenge) = generate_pkce();
        for value in [&verifier, &challenge] {
            assert_eq!(value.len(), 43);
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            );
        }
    }
}
