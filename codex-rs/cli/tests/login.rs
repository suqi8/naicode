use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use anyhow::Result;
use app_test_support::ChatGptAuthFixture;
use app_test_support::write_chatgpt_auth;
use codex_config::types::AuthCredentialsStoreMode;
use codex_login::AuthKeyringBackendKind;
use codex_login::CODEX_ACCESS_TOKEN_ENV_VAR;
use codex_login::RELAY_BASE_URL_OVERRIDE_ENV_VAR;
use codex_login::REVOKE_TOKEN_URL_OVERRIDE_ENV_VAR;
use codex_login::login_with_bedrock_access_keys;
use codex_protocol::shell_environment::OPENAI_FEDERATION_RULE_ID_ENV_VAR;
use codex_protocol::shell_environment::OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR;
use predicates::str::contains;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn codex_command(codex_home: &Path) -> Result<assert_cmd::Command> {
    let mut cmd = assert_cmd::Command::new(codex_utils_cargo_bin::cargo_bin("codex")?);
    cmd.env("CODEX_HOME", codex_home);
    Ok(cmd)
}

fn write_file_auth_config(codex_home: &Path) -> Result<()> {
    std::fs::write(
        codex_home.join("config.toml"),
        "cli_auth_credentials_store = \"file\"\n",
    )?;
    Ok(())
}

fn read_auth_json(codex_home: &Path) -> Result<Value> {
    let auth_json = std::fs::read_to_string(codex_home.join("auth.json"))?;
    Ok(serde_json::from_str(&auth_json)?)
}

const SITES_GIT_REQUEST: &str = "capability[]=authtype\nprotocol=https\nhost=chatgpt.com\npath=backend-api/codex/sites/git/fixture.git\n\n";

#[test]
fn git_credential_advertises_authtype_before_login() -> Result<()> {
    let codex_home = TempDir::new()?;
    codex_command(codex_home.path())?
        .args(["git-credential", "capability"])
        .assert()
        .success()
        .stdout(contains("capability authtype\n"));
    Ok(())
}

#[test]
fn git_credential_reads_only_the_first_record() -> Result<()> {
    let home = TempDir::new()?;
    codex_command(home.path())?
        .args(["git-credential", "get"])
        .write_stdin(format!(
            "protocol=https\nhost=chatgpt.com\n\n{SITES_GIT_REQUEST}"
        ))
        .assert()
        .success()
        .stdout("");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_credential_declines_personal_access_tokens_without_a_lookup() -> Result<()> {
    let home = TempDir::new()?;
    write_file_auth_config(home.path())?;
    let auth_api = MockServer::start().await;
    codex_command(home.path())?
        .env_remove(OPENAI_FEDERATION_RULE_ID_ENV_VAR)
        .env_remove(OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR)
        .env(CODEX_ACCESS_TOKEN_ENV_VAR, "at-fixture")
        .env("CODEX_AUTHAPI_BASE_URL", auth_api.uri())
        .args(["git-credential", "get"])
        .write_stdin(SITES_GIT_REQUEST)
        .assert()
        .success()
        .stdout("quit=true\n\n");
    assert!(auth_api.received_requests().await.unwrap().is_empty());
    Ok(())
}

#[test]
fn login_with_api_key_reads_stdin_and_writes_auth_json() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_file_auth_config(codex_home.path())?;

    let mut cmd = codex_command(codex_home.path())?;
    let login = cmd
        .args([
            "-c",
            "forced_login_method=\"api\"",
            "login",
            "--with-api-key",
        ])
        .write_stdin("sk-test\n")
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&login.get_output().stderr), @r"
    正在从标准输入读取 API Key...
    API Key 已保存。鉴权会在发送请求时进行校验。
    ");

    let auth = read_auth_json(codex_home.path())?;
    assert_eq!(auth["OPENAI_API_KEY"], "sk-test");
    assert!(auth.get("tokens").is_none());
    assert!(auth.get("agent_identity").is_none());

    let status = codex_command(codex_home.path())?
        .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
        .env_remove(OPENAI_FEDERATION_RULE_ID_ENV_VAR)
        .env_remove(OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR)
        .args(["login", "status"])
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&status.get_output().stderr), @r"
    已配置 API Key：***
    鉴权会在发送请求时进行校验。
    ");

    Ok(())
}

#[test]
fn api_key_auth_commands_work_when_log_dir_is_unavailable() -> Result<()> {
    let codex_home = TempDir::new()?;
    let log_dir = codex_home.path().join("unavailable-logs");
    std::fs::write(&log_dir, "not a directory")?;
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!("cli_auth_credentials_store = \"file\"\nlog_dir = {log_dir:?}\n"),
    )?;

    codex_command(codex_home.path())?
        .args(["login", "--with-api-key"])
        .write_stdin("sk-test\n")
        .assert()
        .success()
        .stderr(contains("警告：无法创建登录日志目录"));
    assert_eq!(
        read_auth_json(codex_home.path())?["OPENAI_API_KEY"],
        "sk-test"
    );

    codex_command(codex_home.path())?
        .args(["login", "status"])
        .assert()
        .success()
        .stderr(contains("API Key"));

    codex_command(codex_home.path())?
        .arg("logout")
        .assert()
        .success()
        .stderr(contains("已退出登录"));
    assert!(!codex_home.path().join("auth.json").exists());

    Ok(())
}

#[test]
fn login_status_reports_auth_storage_errors() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_file_auth_config(codex_home.path())?;
    std::fs::write(codex_home.path().join("auth.json"), "{invalid json")?;

    codex_command(codex_home.path())?
        .args(["login", "status"])
        .assert()
        .failure()
        .stderr(contains("检查登录状态失败："));

    Ok(())
}

#[test]
fn login_status_validates_configured_workload_identity() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_file_auth_config(codex_home.path())?;
    let missing_assertion = codex_home.path().join("missing-identity-token");

    for login_method in ["chatgpt", "api"] {
        let mut command = codex_command(codex_home.path())?;
        command
            .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
            .env(OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR, &missing_assertion)
            .env(OPENAI_FEDERATION_RULE_ID_ENV_VAR, "rule-test")
            .args([
                "-c",
                &format!("forced_login_method=\"{login_method}\""),
                "login",
                "status",
            ]);
        command
            .assert()
            .failure()
            .stderr(contains("could not read workload identity assertion file"));
    }

    Ok(())
}

#[test]
fn logout_clears_only_the_selected_bedrock_provider() -> Result<()> {
    for (model_provider_id, managed_bedrock_auth, model) in [
        ("amazon-bedrock", true, "openai.gpt-5.6-sol"),
        ("amazon-bedrock-runtime", true, "global.openai.gpt-5.6-sol"),
        ("openai", true, "gpt-5.6-sol"),
        ("amazon-bedrock", false, "gpt-5.6-sol"),
        ("amazon-bedrock-runtime", false, "us.openai.gpt-5.6-sol"),
        ("openai", false, "gpt-5.6-sol"),
    ] {
        let codex_home = TempDir::new()?;
        let config_path = codex_home.path().join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                "cli_auth_credentials_store = \"file\"\n\
                 model_provider = \"{model_provider_id}\"\n\
                 model = \"{model}\"\n\
                 model_reasoning_effort = \"high\"\n\
                 [model_providers.amazon-bedrock]\n\
                 base_url = \"https://mantle.example.com/v1\"\n\
                 [model_providers.amazon-bedrock.aws]\n\
                 profile = \"mantle-profile\"\n\
                 region = \"us-west-2\"\n\
                 auth_refresh = {{ command = \"aws\", args = [\"sso\", \"login\"] }}\n\
                 [model_providers.amazon-bedrock-runtime]\n\
                 base_url = \"https://runtime.example.com/v1\"\n\
                 [model_providers.amazon-bedrock-runtime.aws]\n\
                 profile = \"runtime-profile\"\n\
                 region = \"us-east-1\"\n\
                 auth_refresh = {{ command = \"aws\", args = [\"login\"] }}\n"
            ),
        )?;
        if managed_bedrock_auth {
            login_with_bedrock_access_keys(
                codex_home.path(),
                "managed-access-key-id",
                "managed-secret-access-key",
                Some("managed-session-token"),
                AuthCredentialsStoreMode::File,
                AuthKeyringBackendKind::default(),
            )?;
        }
        let mut expected_config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&config_path)?)?;
        if model_provider_id != "openai" {
            let expected_root = expected_config
                .as_table_mut()
                .expect("config should be a table");
            expected_root.remove("model_provider");
            expected_root.remove("model");
            expected_root["model_providers"][model_provider_id]
                .as_table_mut()
                .expect("selected Bedrock provider should be a table")
                .remove("aws");
        }
        let expected_message = if managed_bedrock_auth || model_provider_id != "openai" {
            "已退出登录"
        } else {
            "未登录"
        };

        codex_command(codex_home.path())?
            .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
            .env("AWS_ACCESS_KEY_ID", "environment-access-key-id")
            .env("AWS_SECRET_ACCESS_KEY", "environment-secret-access-key")
            .args(["logout"])
            .assert()
            .success()
            .stderr(contains(expected_message));

        assert!(!codex_home.path().join("auth.json").exists());
        let actual_config: toml::Value = toml::from_str(&std::fs::read_to_string(&config_path)?)?;
        assert_eq!(actual_config, expected_config);
    }

    Ok(())
}

#[tokio::test]
async fn logout_survives_enterprise_cleanup_failure_with_xaa_disabled() -> Result<()> {
    let server = MockServer::start().await;
    Mock::given(path("/backend-api/wham/config/bundle"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "config_toml": {"enterprise_managed": []},
            "requirements_toml": {"enterprise_managed": []},
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let home = TempDir::new()?;
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "cli_auth_credentials_store = \"file\"\nchatgpt_base_url = \"{}/backend-api\"\n[features]\nuse_xaa = false\n[mcp_enterprise_managed_auth.idp]\nissuer = \"https://idp.example\"\nclient_id = \"enterprise-client\"\n[mcp_servers.enterprise]\nurl = \"https://resource.example/mcp\"\nauth = \"ema_auth\"\nbearer_token_env_var = \"UNUSED_TOKEN\"\n",
            server.uri()
        ),
    )?;
    write_chatgpt_auth(
        home.path(),
        ChatGptAuthFixture::new("account-access")
            .account_id("workspace")
            .chatgpt_user_id("user"),
        AuthCredentialsStoreMode::File,
    )?;
    // Fail before touching the real keyring; the subprocess owns this isolated home.
    std::fs::write(home.path().join("mcp-oauth-locks"), "not a directory")?;
    for enabled in [false, true] {
        codex_command(home.path())?
            .current_dir(home.path())
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env_remove("CODEX_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
            .args([
                "-c",
                &format!("features.use_xaa={enabled}"),
                "mcp",
                "logout",
                "enterprise",
            ])
            .assert()
            .failure()
            .stderr(contains("failed to delete enterprise authorization"));
        assert!(home.path().join("auth.json").exists());
    }
    codex_command(home.path())?
        .current_dir(home.path())
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env(
            REVOKE_TOKEN_URL_OVERRIDE_ENV_VAR,
            format!("{}/oauth/revoke", server.uri()),
        )
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
        .args(["logout"])
        .assert()
        .success()
        .stderr(contains("继续退出账号登录"))
        .stderr(contains("已退出登录"));
    assert!(!home.path().join("auth.json").exists());
    Ok(())
}

#[test]
fn login_with_access_token_rejects_invalid_jwt() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_file_auth_config(codex_home.path())?;

    let mut cmd = codex_command(codex_home.path())?;
    cmd.args(["login", "--with-access-token"])
        .write_stdin("not-a-jwt\n")
        .assert()
        .failure()
        .stderr(contains("使用访问令牌登录失败"));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn debug_prompt_input_follows_authenticated_attribution_setting() -> Result<()> {
    let server = MockServer::start().await;
    let request_count = Arc::new(AtomicUsize::new(0));
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/settings/user"))
        .and(header("chatgpt-account-id", "workspace-123"))
        .respond_with(move |_request: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_json(json!({
                "commit_attribution_enabled": request_count.fetch_add(1, Ordering::SeqCst) == 0,
            }))
        })
        .expect(2)
        .mount(&server)
        .await;
    let codex_home = TempDir::new()?;
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "cli_auth_credentials_store = \"file\"\nchatgpt_base_url = \"{}/backend-api\"\n",
            server.uri()
        ),
    )?;
    write_chatgpt_auth(
        codex_home.path(),
        ChatGptAuthFixture::new("chatgpt-token")
            .account_id("workspace-123")
            .plan_type("enterprise"),
        AuthCredentialsStoreMode::File,
    )?;
    for enabled in [true, false] {
        let output = codex_command(codex_home.path())?
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env_remove("CODEX_ACCESS_TOKEN")
            .env_remove("OPENAI_API_KEY")
            .args(["debug", "prompt-input"])
            .output()?;
        assert!(output.status.success());
        let prompt = String::from_utf8(output.stdout)?;
        assert_eq!(
            prompt.contains("Co-authored-by: Codex <noreply@openai.com>"),
            enabled
        );
        assert!(!prompt.contains("attribution is disabled for the current workspace"));
    }
    server.verify().await;
    Ok(())
}

const RELAY_BEARER: &str = "Bearer nai_at_fixture";

/// 写一份酸奶中转站 OAuth 登录凭据；access token 远未到期，不会触发主动刷新。
fn write_relay_auth(codex_home: &Path) -> Result<()> {
    write_file_auth_config(codex_home)?;
    std::fs::write(
        codex_home.join("auth.json"),
        serde_json::to_vec(&json!({
            "auth_mode": "relay_oauth_tokens",
            "OPENAI_API_KEY": null,
            "relay_oauth": {
                "access_token": "nai_at_fixture",
                "refresh_token": "nai_rt_fixture",
                "expires_at": 4_102_444_800_i64,
                "session_id": "sess-current",
            },
        }))?,
    )?;
    Ok(())
}

fn relay_command(codex_home: &Path, relay: &MockServer) -> Result<assert_cmd::Command> {
    let mut cmd = codex_command(codex_home)?;
    cmd.env(RELAY_BASE_URL_OVERRIDE_ENV_VAR, relay.uri())
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
        .env_remove("OPENAI_API_KEY")
        .env_remove(OPENAI_FEDERATION_RULE_ID_ENV_VAR)
        .env_remove(OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR);
    Ok(cmd)
}

async fn mount_relay_sessions(relay: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/sessions"))
        .and(header("authorization", RELAY_BEARER))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true,
            "message": "",
            "data": [
                {
                    "id": "sess-current",
                    "client_id": "naicode-cli",
                    "client_name": "NaiCode CLI",
                    "device_name": "MY-PC",
                    "last_used_at": 1_795_000_000_i64,
                    "current": true,
                },
                {
                    "id": "sess-other",
                    "client_id": "naicode-desktop",
                    "client_name": "NaiCode Desktop",
                    "device_name": "laptop",
                    "last_used_at": 0,
                    "current": false,
                },
            ],
        })))
        .mount(relay)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_status_shows_account_group_and_balance() -> Result<()> {
    let relay = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/account"))
        .and(header("authorization", RELAY_BEARER))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true,
            "message": "",
            "data": {
                "username": "alice",
                "display_name": "Alice",
                "group": "vip",
                "balance": 12.5,
                "display": {"kind": "currency", "currency_code": "CNY", "currency_symbol": "¥"},
            },
        })))
        .expect(1)
        .mount(&relay)
        .await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;

    let status = relay_command(codex_home.path(), &relay)?
        .args(["login", "status"])
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&status.get_output().stderr), @r"
    已登录酸奶中转站
      账户：Alice（alice）
      分组：vip
      余额：¥12.50
    ");
    relay.verify().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_status_degrades_when_account_lookup_fails() -> Result<()> {
    let relay = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/cli/oauth/account"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": {"code": "account_disabled", "message": "disabled", "type": "cli_oauth"},
        })))
        .mount(&relay)
        .await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;

    let status = relay_command(codex_home.path(), &relay)?
        .args(["login", "status"])
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&status.get_output().stderr), @r"
    已登录酸奶中转站
    无法获取账户信息：酸奶中转站账户已被禁用
    ");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_sessions_lists_sessions_and_marks_current() -> Result<()> {
    let relay = MockServer::start().await;
    mount_relay_sessions(&relay).await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;

    relay_command(codex_home.path(), &relay)?
        .args(["login", "sessions"])
        .assert()
        .success()
        .stdout(contains("共 2 个登录会话"))
        .stdout(contains("ID sess-current（当前会话）"))
        .stdout(contains(
            "ID sess-other\n  客户端：NaiCode Desktop\n  设备：laptop",
        ))
        .stdout(contains("naicode login revoke <ID>"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_revoke_other_session_keeps_local_login() -> Result<()> {
    let relay = MockServer::start().await;
    mount_relay_sessions(&relay).await;
    Mock::given(method("DELETE"))
        .and(path("/api/cli/oauth/sessions/sess-other"))
        .and(header("authorization", RELAY_BEARER))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&relay)
        .await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;
    let auth = read_auth_json(codex_home.path())?;

    let revoke = relay_command(codex_home.path(), &relay)?
        .args(["login", "revoke", "sess-other"])
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&revoke.get_output().stderr), @"已撤销会话 sess-other。");
    assert_eq!(read_auth_json(codex_home.path())?, auth);
    relay.verify().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_revoke_current_session_logs_out_locally() -> Result<()> {
    let relay = MockServer::start().await;
    mount_relay_sessions(&relay).await;
    Mock::given(method("DELETE"))
        .and(path("/api/cli/oauth/sessions/sess-current"))
        .and(header("authorization", RELAY_BEARER))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&relay)
        .await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;

    let revoke = relay_command(codex_home.path(), &relay)?
        .args(["login", "revoke", "sess-current"])
        .assert()
        .success();
    insta::assert_snapshot!(String::from_utf8_lossy(&revoke.get_output().stderr), @"已撤销当前会话并退出登录，请重新运行 `naicode login`。");
    assert!(!codex_home.path().join("auth.json").exists());

    // 只查会话、撤销会话；本地登出不再额外调用 revoke 端点。
    let requests = relay.received_requests().await.unwrap_or_default();
    let calls: Vec<(String, String)> = requests
        .iter()
        .map(|request| (request.method.to_string(), request.url.path().to_string()))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("GET".to_string(), "/api/cli/oauth/sessions".to_string()),
            (
                "DELETE".to_string(),
                "/api/cli/oauth/sessions/sess-current".to_string()
            ),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_login_revoke_reports_server_rejection() -> Result<()> {
    let relay = MockServer::start().await;
    mount_relay_sessions(&relay).await;
    Mock::given(method("DELETE"))
        .and(path("/api/cli/oauth/sessions/sess-unknown"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_request",
            "error_description": "会话不存在或不属于当前账户",
        })))
        .expect(1)
        .mount(&relay)
        .await;
    let codex_home = TempDir::new()?;
    write_relay_auth(codex_home.path())?;
    let auth = read_auth_json(codex_home.path())?;

    let revoke = relay_command(codex_home.path(), &relay)?
        .args(["login", "revoke", "sess-unknown"])
        .assert()
        .failure();
    insta::assert_snapshot!(String::from_utf8_lossy(&revoke.get_output().stderr), @"撤销会话失败：会话不存在或不属于当前账户");
    assert_eq!(read_auth_json(codex_home.path())?, auth);
    relay.verify().await;
    Ok(())
}

#[test]
fn relay_session_commands_require_relay_login() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_file_auth_config(codex_home.path())?;
    for args in [vec!["login", "sessions"], vec!["login", "revoke", "sess-1"]] {
        codex_command(codex_home.path())?
            .env_remove(CODEX_ACCESS_TOKEN_ENV_VAR)
            .env_remove("OPENAI_API_KEY")
            .args(args)
            .assert()
            .failure()
            .stderr(contains("尚未登录酸奶中转站"));
    }
    Ok(())
}
