use super::*;
use crate::auth::AuthDotJson;
use crate::auth::AuthKeyringBackendKind;
use crate::auth::manager::tests::EnvVarGuard;
use crate::auth::manager::tests::relay_auth;
use crate::auth::save_auth;
use codex_config::types::AuthCredentialsStoreMode;
use pretty_assertions::assert_eq;
use serial_test::serial;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

async fn manager_with(auth: &AuthDotJson) -> (TempDir, Arc<AuthManager>) {
    let codex_home = tempfile::tempdir().expect("tempdir");
    save_auth(
        codex_home.path(),
        auth,
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .expect("save auth");
    let manager = AuthManager::shared(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
        AuthCredentialsStoreMode::File,
        /*forced_chatgpt_workspace_id*/ None,
        /*chatgpt_base_url*/ None,
        AuthKeyringBackendKind::Direct,
        crate::test_support::transport_default_auth_route_config(),
    )
    .await;
    (codex_home, manager)
}

async fn mount_refresh(server: &MockServer, response: ResponseTemplate, expected_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(response)
        .expect(expected_calls)
        .mount(server)
        .await;
}

fn fresh_tokens() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "access_token": "fresh-access",
        "refresh_token": "fresh-refresh",
        "expires_in": 900,
        "session_id": "relay-session",
    }))
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn rate_limited_refresh_cools_down_without_requiring_login() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    mount_refresh(
        &server,
        ResponseTemplate::new(429).insert_header("Retry-After", "120"),
        /*expected_calls*/ 1,
    )
    .await;
    let (_home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;
    let client = crate::default_client::create_client();
    let url = format!("{}/resource", server.uri());

    let first = manager
        .execute_relay_request(|token| client.get(&url).bearer_auth(token))
        .await;
    // 冷却期内不再请求 token 端点（expect(1) 校验）。
    let second = manager
        .execute_relay_request(|token| client.get(&url).bearer_auth(token))
        .await;

    for result in [&first, &second] {
        assert!(
            matches!(result, Err(RelayRequestError::RateLimited { retry_after_secs }) if (115..=120).contains(retry_after_secs)),
            "unexpected result: {result:?}"
        );
    }
    let cached = manager.auth_cached().expect("still logged in");
    assert_eq!(
        (
            manager.refresh_failure_for_auth(&cached),
            cached.get_token().ok()
        ),
        (None, Some("expired-access".to_string()))
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn invalid_grant_is_permanent_and_not_retried() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    mount_refresh(
        &server,
        ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_grant",
            "error_description": "刷新令牌无效",
        })),
        /*expected_calls*/ 1,
    )
    .await;
    let (_home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;

    let first = manager.refresh_token().await;
    let second = manager.refresh_token().await;

    let reasons = [first, second]
        .into_iter()
        .map(|result| match result {
            Err(RefreshTokenError::Permanent(error)) => Some(error.reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        vec![
            Some(RefreshTokenFailedReason::Revoked),
            Some(RefreshTokenFailedReason::Revoked)
        ]
    );
    assert_eq!(
        RelayRequestError::from(
            manager
                .refresh_token()
                .await
                .expect_err("permanent failure is remembered")
        ),
        RelayRequestError::ReauthenticationRequired
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn unauthorized_recovery_refreshes_relay_auth_without_account_id() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    mount_refresh(&server, fresh_tokens(), /*expected_calls*/ 1).await;
    let mut auth = relay_auth("live-access", "old-refresh", "relay-session", 4_000_000_000);
    if let Some(tokens) = auth.relay_oauth.as_mut() {
        tokens.account_id = None;
    }
    let (_home, manager) = manager_with(&auth).await;

    let mut recovery = manager.unauthorized_recovery();
    let step = recovery.step_name();
    let result = recovery.next().await.expect("relay recovery");

    assert_eq!(
        (
            step,
            result.auth_state_changed(),
            recovery.has_next(),
            manager.auth_cached().and_then(|auth| auth.get_token().ok()),
        ),
        (
            "relay_refresh",
            Some(true),
            false,
            Some("fresh-access".to_string()),
        )
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn refresh_waits_for_other_process_and_reuses_its_tokens() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    mount_refresh(&server, fresh_tokens(), /*expected_calls*/ 0).await;
    let (home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;
    // 模拟另一个进程正持有刷新锁。
    let other_process = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.path().join(REFRESH_LOCK_FILE))
        .expect("open lock file");
    other_process.lock().expect("lock");

    let refresh = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.refresh_token().await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waited = !refresh.is_finished();
    save_auth(
        home.path(),
        &relay_auth(
            "other-access",
            "other-refresh",
            "relay-session",
            4_000_000_000,
        ),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .expect("other process writes rotated tokens");
    drop(other_process);
    let result = refresh.await.expect("join");

    assert_eq!(
        (
            waited,
            result.is_ok(),
            manager.auth_cached().and_then(|auth| auth.get_token().ok()),
        ),
        (true, true, Some("other-access".to_string()))
    );
    server.verify().await;
}

async fn sent_refresh_tokens(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path() == "/oauth/token")
        .filter_map(|request| {
            url::form_urlencoded::parse(&request.body)
                .find(|(key, _)| key == "refresh_token")
                .map(|(_, value)| value.into_owned())
        })
        .collect()
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn possibly_delivered_refresh_is_resent_with_the_same_refresh_token() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>gateway</html>"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount_refresh(&server, fresh_tokens(), /*expected_calls*/ 1).await;
    let (_home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;

    let result = manager.refresh_token().await;

    assert_eq!(
        (
            result.is_ok(),
            sent_refresh_tokens(&server).await,
            manager.auth_cached().and_then(|auth| auth.get_token().ok()),
        ),
        (
            true,
            vec!["old-refresh".to_string(); 3],
            Some("fresh-access".to_string()),
        )
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn timed_out_refresh_is_resent_with_the_same_refresh_token() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(fresh_tokens().set_delay(TOKEN_REQUEST_TIMEOUT + Duration::from_secs(5)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount_refresh(&server, fresh_tokens(), /*expected_calls*/ 1).await;
    let (_home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;

    let result = manager.refresh_token().await;

    assert_eq!(
        (
            result.is_ok(),
            sent_refresh_tokens(&server).await,
            manager.auth_cached().and_then(|auth| auth.get_token().ok()),
        ),
        (
            true,
            vec!["old-refresh".to_string(); 2],
            Some("fresh-access".to_string()),
        )
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn server_error_is_left_for_the_next_refresh() {
    let server = MockServer::start().await;
    let _refresh_url = EnvVarGuard::set(
        RELAY_REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR,
        &format!("{}/oauth/token", server.uri()),
    );
    mount_refresh(
        &server,
        ResponseTemplate::new(500).set_body_json(serde_json::json!({
            "error": "server_error",
            "error_description": "服务器错误",
        })),
        /*expected_calls*/ 1,
    )
    .await;
    let (_home, manager) = manager_with(&relay_auth(
        "expired-access",
        "old-refresh",
        "relay-session",
        1,
    ))
    .await;

    let result = manager.refresh_token().await;

    let cached = manager.auth_cached().expect("still logged in");
    assert_eq!(
        (
            matches!(result, Err(RefreshTokenError::Transient(_))),
            manager.refresh_failure_for_auth(&cached),
        ),
        (true, None)
    );
    server.verify().await;
}
