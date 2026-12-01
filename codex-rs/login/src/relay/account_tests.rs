use super::*;
use crate::auth::AuthDotJson;
use crate::auth::AuthKeyringBackendKind;
use crate::auth::RelayOAuthTokens;
use crate::auth::save_auth;
use crate::relay::api::RELAY_BASE_URL_OVERRIDE_ENV_VAR;
use crate::relay::api::RELAY_CLIENT_ID;
use codex_config::types::AuthCredentialsStoreMode;
use codex_protocol::auth::AuthMode;
use pretty_assertions::assert_eq;
use serial_test::serial;
use std::sync::Arc;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

/// 把中转站根地址指向 mock server；drop 时还原。调用方须 `#[serial(codex_auth_env)]`。
struct RelayBaseUrlGuard(Option<std::ffi::OsString>);

impl RelayBaseUrlGuard {
    fn set(base_url: &str) -> Self {
        let previous = std::env::var_os(RELAY_BASE_URL_OVERRIDE_ENV_VAR);
        // SAFETY: every test touching relay env vars runs under `serial(codex_auth_env)`.
        unsafe { std::env::set_var(RELAY_BASE_URL_OVERRIDE_ENV_VAR, base_url) };
        Self(previous)
    }
}

impl Drop for RelayBaseUrlGuard {
    fn drop(&mut self) {
        match self.0.take() {
            // SAFETY: see `set`.
            Some(value) => unsafe { std::env::set_var(RELAY_BASE_URL_OVERRIDE_ENV_VAR, value) },
            // SAFETY: see `set`.
            None => unsafe { std::env::remove_var(RELAY_BASE_URL_OVERRIDE_ENV_VAR) },
        }
    }
}

fn relay_auth_dot_json() -> AuthDotJson {
    AuthDotJson {
        auth_mode: Some(AuthMode::RelayOAuthTokens),
        openai_api_key: None,
        tokens: None,
        last_refresh: None,
        agent_identity: None,
        personal_access_token: None,
        bedrock_api_key: None,
        bedrock_access_keys: None,
        relay_oauth: Some(RelayOAuthTokens {
            access_token: "nai_at_live".to_string(),
            refresh_token: "nai_rt_live".to_string(),
            expires_at: 4_000_000_000,
            session_id: "sess-1".to_string(),
            account_id: None,
            account_name: None,
            device_name: Some("dev-box".to_string()),
        }),
    }
}

async fn logged_in_manager() -> (TempDir, Arc<AuthManager>) {
    let codex_home = tempfile::tempdir().expect("tempdir");
    save_auth(
        codex_home.path(),
        &relay_auth_dot_json(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .expect("save auth");
    let manager = crate::relay::relay_auth_manager(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .await;
    (codex_home, manager)
}

fn routing_body(auto: bool, group: &str) -> serde_json::Value {
    serde_json::json!({
        "success": true,
        "data": {"auto": auto, "available": true, "group": group, "auto_groups": ["vip", "default"]},
    })
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn routing_update_sends_contract_json_shapes() {
    let server = MockServer::start().await;
    let _base = RelayBaseUrlGuard::set(&server.uri());
    let (_home, manager) = logged_in_manager().await;
    for (request, auto, group) in [
        (serde_json::json!({"auto": true}), true, "default"),
        (serde_json::json!({"auto": false}), false, "default"),
        (
            serde_json::json!({"auto": false, "group": "vip"}),
            false,
            "vip",
        ),
    ] {
        Mock::given(method("PUT"))
            .and(path("/api/cli/oauth/routing"))
            .and(header("authorization", "Bearer nai_at_live"))
            .and(body_json(request))
            .respond_with(ResponseTemplate::new(200).set_body_json(routing_body(auto, group)))
            .expect(1)
            .mount(&server)
            .await;
    }

    let mut results = Vec::new();
    for update in [
        RoutingUpdate {
            auto: true,
            group: None,
        },
        RoutingUpdate {
            auto: false,
            group: None,
        },
        RoutingUpdate {
            auto: false,
            group: Some("vip".to_string()),
        },
    ] {
        results.push(update_relay_routing(&manager, &update).await);
    }

    let routing = |auto: bool, group: &str| RelayRouting {
        auto,
        available: true,
        group: group.to_string(),
        auto_groups: vec!["vip".to_string(), "default".to_string()],
    };
    assert_eq!(
        results,
        vec![
            Ok(routing(true, "default")),
            Ok(routing(false, "default")),
            Ok(routing(false, "vip")),
        ]
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn routing_rejections_map_to_typed_errors() {
    let server = MockServer::start().await;
    let _base = RelayBaseUrlGuard::set(&server.uri());
    let (_home, manager) = logged_in_manager().await;
    Mock::given(method("PUT"))
        .and(path("/api/cli/oauth/routing"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "auto_routing_unavailable",
            "error_description": "当前账户不能使用自动分组",
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/routing"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "90"))
        .mount(&server)
        .await;

    let update = update_relay_routing(
        &manager,
        &RoutingUpdate {
            auto: true,
            group: None,
        },
    )
    .await;
    let fetch = fetch_relay_routing(&manager).await;

    assert_eq!(update, Err(RelayApiError::AutoRoutingUnavailable));
    assert!(
        matches!(fetch, Err(RelayApiError::RateLimited { retry_after_secs }) if (89..=90).contains(&retry_after_secs)),
        "unexpected routing result: {fetch:?}"
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn account_and_sessions_endpoints_round_trip() {
    let server = MockServer::start().await;
    let _base = RelayBaseUrlGuard::set(&server.uri());
    let (_home, manager) = logged_in_manager().await;
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/account"))
        .and(header("authorization", "Bearer nai_at_live"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": true,
            "data": {
                "username": "kylen", "display_name": "Kylen", "group": "default",
                "quota": 123, "used_quota": 45, "request_count": 6,
                "balance": 0.25, "used": 0.5,
                "display": {"kind": "currency", "currency_code": "CNY", "currency_symbol": "¥",
                            "token_unit": "1M tokens", "quota_display_type": "CNY", "pricing_mode": "billing"},
            },
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/sessions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": true,
            "data": [{
                "id": "sess-1", "client_id": "naicode-cli", "client_name": "NaiCode CLI",
                "client_kind": "terminal", "device_name": "dev-box", "last_used_at": 1_763_800_000,
                "last_ip": "203.0.113.7", "created_at": 1_763_700_000, "current": true,
            }],
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/cli/oauth/sessions/sess-2"))
        .and(header("authorization", "Bearer nai_at_live"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let account = fetch_relay_account(&manager).await;
    let sessions = list_relay_sessions(&manager).await;
    let revoked = revoke_relay_session(&manager, "sess-2").await;

    assert_eq!(
        (account, sessions, revoked),
        (
            Ok(RelayAccount {
                username: "kylen".to_string(),
                display_name: "Kylen".to_string(),
                group: "default".to_string(),
                quota: 123,
                used_quota: 45,
                request_count: 6,
                balance: 0.25,
                used: 0.5,
                display: PricingDisplay {
                    kind: "currency".to_string(),
                    currency_code: Some("CNY".to_string()),
                    currency_symbol: "¥".to_string(),
                    token_unit: "1M tokens".to_string(),
                    quota_display_type: "CNY".to_string(),
                    pricing_mode: "billing".to_string(),
                },
            }),
            Ok(vec![RelaySession {
                id: "sess-1".to_string(),
                client_id: "naicode-cli".to_string(),
                client_name: "NaiCode CLI".to_string(),
                client_kind: "terminal".to_string(),
                device_name: "dev-box".to_string(),
                last_used_at: 1_763_800_000,
                last_ip: "203.0.113.7".to_string(),
                created_at: 1_763_700_000,
                current: true,
            }]),
            Ok(RelaySessionRevocation::OtherSession),
        )
    );
    server.verify().await;
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn revoking_the_current_session_logs_out_through_revoke() {
    let server = MockServer::start().await;
    let _base = RelayBaseUrlGuard::set(&server.uri());
    let (home, manager) = logged_in_manager().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/revoke"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    let revoked = revoke_relay_session(&manager, "sess-1").await;

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        (
            revoked,
            url::form_urlencoded::parse(&requests[0].body)
                .into_owned()
                .collect::<Vec<_>>(),
            home.path().join("auth.json").exists(),
        ),
        (
            Ok(RelaySessionRevocation::LoggedOut),
            vec![
                ("client_id".to_string(), RELAY_CLIENT_ID.to_string()),
                ("token".to_string(), "nai_rt_live".to_string()),
                ("token_type_hint".to_string(), "refresh_token".to_string()),
            ],
            false,
        )
    );
    server.verify().await;
}
