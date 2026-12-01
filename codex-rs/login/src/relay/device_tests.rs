use super::*;
use crate::auth::load_auth_dot_json;
use crate::relay::api::RELAY_CLIENT_ID;
use http::StatusCode;
use pretty_assertions::assert_eq;
use serial_test::serial;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn rejected(code: &str) -> RelayTokenError {
    RelayTokenError::Rejected {
        code: code.to_string(),
        description: String::new(),
    }
}

#[test]
fn slow_down_adds_five_seconds_and_network_errors_keep_polling() {
    let mut poll = DevicePoll {
        interval: Duration::from_secs(5),
    };

    let waits = [
        rejected("authorization_pending"),
        rejected("slow_down"),
        rejected("authorization_pending"),
        rejected("slow_down"),
        RelayTokenError::NotSent("dns error".to_string()),
        RelayTokenError::Interrupted("connection reset".to_string()),
        RelayTokenError::Http {
            status: StatusCode::BAD_GATEWAY,
        },
        rejected("authorization_pending"),
    ]
    .into_iter()
    .map(|error| poll.next_wait(error))
    .collect::<Vec<_>>();

    assert_eq!(
        waits,
        [5, 10, 10, 15, 15, 15, 15, 15]
            .into_iter()
            .map(|secs| Ok(Duration::from_secs(secs)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn terminal_poll_errors_end_the_login() {
    let outcomes = [
        rejected("expired_token"),
        rejected("access_denied"),
        RelayTokenError::Rejected {
            code: "invalid_grant".to_string(),
            description: "设备码已使用".to_string(),
        },
        RelayTokenError::RateLimited {
            retry_after: Duration::from_secs(600),
        },
    ]
    .into_iter()
    .map(|error| {
        DevicePoll {
            interval: Duration::from_secs(5),
        }
        .next_wait(error)
    })
    .collect::<Vec<_>>();

    assert_eq!(
        outcomes,
        vec![
            Err(RelayOAuthError::DeviceCodeExpired),
            Err(RelayOAuthError::Denied("你拒绝了这次设备登录".to_string())),
            Err(RelayOAuthError::Exchange("设备码已使用".to_string())),
            Err(RelayOAuthError::RateLimited {
                retry_after_secs: 600
            }),
        ]
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn device_login_polls_until_approved_and_persists_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/device_authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_code": "nai_dc_1",
            "user_code": "BCDF-GHJK",
            "verification_uri": format!("{}/cli-auth?mode=device", server.uri()),
            "verification_uri_complete": format!("{}/cli-auth?mode=device&user_code=BCDF-GHJK", server.uri()),
            "expires_in": 600,
            "interval": 0,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "authorization_pending",
            "error_description": "等待用户授权",
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "nai_at_device",
            "token_type": "Bearer",
            "expires_in": 900,
            "refresh_token": "nai_rt_device",
            "session_id": "sess-device",
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = create_client();

    let device = request_device_code_at(&client, &server.uri(), "dev-box")
        .await
        .expect("device code");
    let token = poll_device_token(
        &client,
        &format!("{}/api/cli/oauth/token", server.uri()),
        &device,
    )
    .await
    .expect("token");
    let codex_home = tempfile::tempdir().expect("tempdir");
    persist_relay_login(
        codex_home.path(),
        token,
        "dev-box".to_string(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
        String::new(),
        String::new(),
    )
    .await
    .expect("persist");

    let requests = server.received_requests().await.unwrap_or_default();
    let forms = requests
        .iter()
        .map(|request| {
            url::form_urlencoded::parse(&request.body)
                .into_owned()
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let pair = |key: &str, value: &str| (key.to_string(), value.to_string());
    let device_poll = vec![
        pair("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        pair("client_id", RELAY_CLIENT_ID),
        pair("device_code", "nai_dc_1"),
    ];
    assert_eq!(
        forms,
        vec![
            vec![
                pair("client_id", RELAY_CLIENT_ID),
                pair("device_name", "dev-box")
            ],
            device_poll.clone(),
            device_poll,
        ]
    );
    let stored = load_auth_dot_json(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .expect("load auth")
    .and_then(|auth| auth.relay_oauth)
    .expect("relay tokens");
    assert_eq!(
        (
            device.user_code,
            stored.access_token,
            stored.refresh_token,
            stored.session_id,
            stored.device_name,
        ),
        (
            "BCDF-GHJK".to_string(),
            "nai_at_device".to_string(),
            "nai_rt_device".to_string(),
            "sess-device".to_string(),
            Some("dev-box".to_string()),
        )
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn device_authorization_uses_client_id_override() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/device_authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_code": "nai_dc_2",
            "user_code": "BCDF-GHJK",
            "verification_uri": "https://example.invalid/cli-auth?mode=device",
            "expires_in": 600,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let previous = std::env::var_os(crate::auth::CLIENT_ID_OVERRIDE_ENV_VAR);
    // SAFETY: serialized with every other test that reads this variable.
    unsafe { std::env::set_var(crate::auth::CLIENT_ID_OVERRIDE_ENV_VAR, "naicode-desktop") };

    let device = request_device_code_at(&create_client(), &server.uri(), "desk").await;

    match previous {
        // SAFETY: as above.
        Some(value) => unsafe { std::env::set_var(crate::auth::CLIENT_ID_OVERRIDE_ENV_VAR, value) },
        // SAFETY: as above.
        None => unsafe { std::env::remove_var(crate::auth::CLIENT_ID_OVERRIDE_ENV_VAR) },
    }
    let device = device.expect("device code");
    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        (
            url::form_urlencoded::parse(&requests[0].body)
                .into_owned()
                .collect::<Vec<_>>(),
            device.verification_uri_complete,
            device.interval,
        ),
        (
            vec![
                ("client_id".to_string(), "naicode-desktop".to_string()),
                ("device_name".to_string(), "desk".to_string()),
            ],
            "https://example.invalid/cli-auth?mode=device".to_string(),
            Duration::from_secs(5),
        )
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn relogin_revokes_the_previous_session_after_saving_new_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/revoke"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let codex_home = tempfile::tempdir().expect("tempdir");
    let token = |access: &str, refresh: &str, session: &str| RelayTokenResponse {
        access_token: access.to_string(),
        refresh_token: refresh.to_string(),
        expires_in: 900,
        session_id: session.to_string(),
    };
    persist_relay_login(
        codex_home.path(),
        token("nai_at_old", "nai_rt_old", "sess-old"),
        "dev-box".to_string(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
        String::new(),
        String::new(),
    )
    .await
    .expect("first login");
    let previous = std::env::var_os(crate::relay::api::RELAY_BASE_URL_OVERRIDE_ENV_VAR);
    // SAFETY: serialized with every other test that reads this variable.
    unsafe {
        std::env::set_var(
            crate::relay::api::RELAY_BASE_URL_OVERRIDE_ENV_VAR,
            server.uri(),
        )
    };

    let relogin = persist_relay_login(
        codex_home.path(),
        token("nai_at_new", "nai_rt_new", "sess-new"),
        "dev-box".to_string(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
        String::new(),
        String::new(),
    )
    .await;

    match previous {
        // SAFETY: as above.
        Some(value) => unsafe {
            std::env::set_var(crate::relay::api::RELAY_BASE_URL_OVERRIDE_ENV_VAR, value)
        },
        // SAFETY: as above.
        None => unsafe { std::env::remove_var(crate::relay::api::RELAY_BASE_URL_OVERRIDE_ENV_VAR) },
    }
    relogin.expect("relogin");
    let requests = server.received_requests().await.unwrap_or_default();
    let stored = load_auth_dot_json(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::Direct,
    )
    .expect("load auth")
    .and_then(|auth| auth.relay_oauth)
    .map(|tokens| tokens.refresh_token);
    assert_eq!(
        (
            url::form_urlencoded::parse(&requests[0].body)
                .into_owned()
                .collect::<Vec<_>>(),
            stored,
        ),
        (
            vec![
                ("client_id".to_string(), RELAY_CLIENT_ID.to_string()),
                ("token".to_string(), "nai_rt_old".to_string()),
                ("token_type_hint".to_string(), "refresh_token".to_string()),
            ],
            Some("nai_rt_new".to_string()),
        )
    );
    server.verify().await;
}
