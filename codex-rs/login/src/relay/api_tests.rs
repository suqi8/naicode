use super::*;
use crate::default_client::create_client;
use pretty_assertions::assert_eq;
use serial_test::serial;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

async fn token_error(response: ResponseTemplate) -> RelayTokenError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/token"))
        .respond_with(response)
        .expect(1)
        .mount(&server)
        .await;
    let result = request_relay_token(
        &create_client(),
        &format!("{}/api/cli/oauth/token", server.uri()),
        RelayTokenGrant::RefreshToken("nai_rt_old"),
    )
    .await;
    match result {
        Ok(_) => panic!("token request should fail"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn rate_limit_reads_retry_after_seconds() {
    let error = token_error(ResponseTemplate::new(429).insert_header("Retry-After", "42")).await;

    let RelayTokenError::RateLimited { retry_after } = error else {
        panic!("expected rate limit, got {error:?}");
    };
    assert!(
        retry_after > Duration::from_secs(40) && retry_after <= Duration::from_secs(42),
        "unexpected retry_after {retry_after:?}"
    );
}

#[tokio::test]
async fn rate_limit_without_retry_after_uses_default_cooldown() {
    let error = token_error(ResponseTemplate::new(429)).await;

    assert_eq!(
        error,
        RelayTokenError::RateLimited {
            retry_after: DEFAULT_RATE_LIMIT_COOLDOWN
        }
    );
}

#[tokio::test]
async fn client_errors_keep_the_oauth_code_and_server_errors_stay_transient() {
    let rejected = token_error(ResponseTemplate::new(400).set_body_json(serde_json::json!({
        "error": "invalid_grant",
        "error_description": "刷新令牌无效或已被撤销",
    })))
    .await;
    let server_error = token_error(ResponseTemplate::new(500).set_body_json(serde_json::json!({
        "error": "server_error",
        "error_description": "服务器错误",
    })))
    .await;

    assert_eq!(
        (rejected, server_error),
        (
            RelayTokenError::Rejected {
                code: "invalid_grant".to_string(),
                description: "刷新令牌无效或已被撤销".to_string(),
            },
            RelayTokenError::Http {
                status: StatusCode::INTERNAL_SERVER_ERROR
            },
        )
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn authorization_code_grant_posts_contract_form() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "nai_at_new",
            "token_type": "Bearer",
            "expires_in": 900,
            "refresh_token": "nai_rt_new",
            "session_id": "sess-1",
        })))
        .expect(1)
        .mount(&server)
        .await;

    let token = request_relay_token(
        &create_client(),
        &format!("{}/api/cli/oauth/token", server.uri()),
        RelayTokenGrant::AuthorizationCode {
            code: "nai_ac_1",
            redirect_uri: "http://127.0.0.1:1455/callback",
            code_verifier: "verifier",
        },
    )
    .await
    .expect("token");

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        (
            requests[0]
                .headers
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            form_pairs(&requests[0].body),
            token.access_token,
            token.session_id,
        ),
        (
            Some("application/x-www-form-urlencoded"),
            vec![
                ("grant_type".to_string(), "authorization_code".to_string()),
                ("client_id".to_string(), RELAY_CLIENT_ID.to_string()),
                ("code".to_string(), "nai_ac_1".to_string()),
                (
                    "redirect_uri".to_string(),
                    "http://127.0.0.1:1455/callback".to_string()
                ),
                ("code_verifier".to_string(), "verifier".to_string()),
            ],
            "nai_at_new".to_string(),
            "sess-1".to_string(),
        )
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn revoke_posts_refresh_token_with_type_hint() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/oauth/revoke"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
        )
        .expect(1)
        .mount(&server)
        .await;

    revoke_relay_refresh_token(
        &create_client(),
        &format!("{}/api/cli/oauth/revoke", server.uri()),
        "nai_rt_current",
    )
    .await
    .expect("revoke");

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        form_pairs(&requests[0].body),
        vec![
            ("client_id".to_string(), RELAY_CLIENT_ID.to_string()),
            ("token".to_string(), "nai_rt_current".to_string()),
            ("token_type_hint".to_string(), "refresh_token".to_string()),
        ]
    );
}

#[test]
fn api_errors_map_both_error_body_shapes() {
    let cases = [
        (
            StatusCode::UNAUTHORIZED,
            r#"{"error":{"code":"session_revoked","message":"会话已被撤销","type":"cli_oauth"}}"#,
        ),
        (
            StatusCode::FORBIDDEN,
            r#"{"error":{"code":"group_not_allowed","message":"分组 vip 已被弃用","type":"cli_oauth"}}"#,
        ),
        (
            StatusCode::FORBIDDEN,
            r#"{"error":"auto_routing_unavailable","error_description":"当前账户不能使用自动分组"}"#,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":"invalid_request","error_description":"缺少 auto"}"#,
        ),
        (StatusCode::BAD_GATEWAY, "upstream down"),
    ];

    let mapped = cases
        .iter()
        .map(|(status, body)| RelayApiError::from_response_body(*status, body))
        .collect::<Vec<_>>();

    assert_eq!(
        mapped,
        vec![
            RelayApiError::SessionRevoked,
            RelayApiError::GroupNotAllowed,
            RelayApiError::AutoRoutingUnavailable,
            RelayApiError::Rejected {
                status: 400,
                code: "invalid_request".to_string(),
                message: "缺少 auto".to_string(),
            },
            RelayApiError::Rejected {
                status: 502,
                code: String::new(),
                message: "Bad Gateway".to_string(),
            },
        ]
    );
}

/// 刷新 future 会被 `tokio::spawn` 和模型请求链路持有，必须是 Send；
/// 曾因表单序列化器活过 await 而失效，导致 codex-model-provider 编译不过。
#[test]
fn token_and_revoke_futures_are_send() {
    fn assert_send<T: Send>(_: &T) {}
    let client = create_client();
    let token = request_relay_token(
        &client,
        "http://127.0.0.1:9/api/cli/oauth/token",
        RelayTokenGrant::RefreshToken("nai_rt_old"),
    );
    assert_send(&token);
    let revoke =
        revoke_relay_refresh_token(&client, "http://127.0.0.1:9/api/cli/oauth/revoke", "nai_rt");
    assert_send(&revoke);
}
