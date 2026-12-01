//! CLI login commands and their direct-user observability surfaces.
//!
//! naicode: the default `naicode login`, `--device-auth`, and the relay branch of `login status`
//! live in `login_relay.rs`; session management lives in `login_sessions.rs`.
//!
//! The TUI path already installs a broader tracing stack with feedback, OpenTelemetry, and other
//! interactive-session layers. Direct `naicode login` intentionally does less: it preserves the
//! existing stderr/browser UX and adds only a small file-backed tracing layer for login-specific
//! targets. Keeping that setup local avoids pulling the TUI's session-oriented logging machinery
//! into a one-shot CLI command while still producing a durable `codex-login.log` artifact that
//! support can request from users.

use codex_cloud_config::ConfigServerLoginMethod;
use codex_config::types::AuthCredentialsStoreMode;
use codex_core::config::Config;
use codex_core::config::edit::ConfigEdit;
use codex_core::config::edit::ConfigEditsBuilder;
use codex_login::AuthKeyringBackendKind;
use codex_login::AuthManager;
use codex_login::AuthRouteConfig;
use codex_login::CLIENT_ID;
use codex_login::OAuthDeviceCodePrompt;
use codex_login::ServerOptions;
use codex_login::is_workload_identity_selected;
use codex_login::login_with_access_token;
use codex_login::login_with_api_key;
use codex_login::logout_with_revoke;
use codex_login::run_device_code_login;
use codex_login::run_login_server;
use codex_mcp::ema_auth_scope;
use codex_protocol::auth::AuthMode;
use codex_protocol::config_types::ForcedLoginMethod;
use codex_rmcp_client::EnterpriseOAuthCredentialGuard;
use codex_utils_cli::CliConfigOverrides;
use std::fs::OpenOptions;
use std::io::IsTerminal;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use tracing_appender::non_blocking;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const CHATGPT_LOGIN_DISABLED_MESSAGE: &str = "已禁用 ChatGPT 登录，请改用 API Key 登录。";
const API_KEY_LOGIN_DISABLED_MESSAGE: &str = "已禁用 API Key 登录，请改用 `naicode login` 登录。";
const ACCESS_TOKEN_LOGIN_DISABLED_MESSAGE: &str = "已禁用访问令牌登录，请改用 API Key 登录。";
pub(crate) const LOGIN_SUCCESS_MESSAGE: &str = "登录成功";
const API_KEY_AUTHENTICATION_NOTICE: &str = "鉴权会在发送请求时进行校验。";
const DEFAULT_LOGIN_LOG_FILTER: &str =
    "codex_cli=info,codex_core=info,codex_login=info,codex_otel::auth_storage=warn";

/// Installs a small file-backed tracing layer for direct `naicode login` flows.
///
/// This deliberately duplicates a narrow slice of the TUI logging setup instead of reusing it
/// wholesale. The TUI stack includes session-oriented layers that are valuable for interactive
/// runs but unnecessary for a one-shot login command. Keeping the direct CLI path local lets this
/// command produce a durable `codex-login.log` artifact without coupling it to the TUI's broader
/// telemetry and feedback initialization.
pub(crate) fn init_login_file_logging(config: &Config) -> Option<WorkerGuard> {
    let log_dir = match codex_core::config::log_dir(config) {
        Ok(log_dir) => log_dir,
        Err(err) => {
            eprintln!("警告：无法确定登录日志目录：{err}");
            return None;
        }
    };

    if let Err(err) = std::fs::create_dir_all(&log_dir) {
        eprintln!(
            "警告：无法创建登录日志目录 {}：{err}",
            log_dir.display()
        );
        return None;
    }

    let mut log_file_opts = OpenOptions::new();
    log_file_opts.create(true).append(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        log_file_opts.mode(0o600);
    }

    let log_path = log_dir.join("codex-login.log");
    let log_file = match log_file_opts.open(&log_path) {
        Ok(log_file) => log_file,
        Err(err) => {
            eprintln!(
                "警告：无法打开登录日志文件 {}：{err}",
                log_path.display()
            );
            return None;
        }
    };

    let (non_blocking, guard) = non_blocking(log_file);
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOGIN_LOG_FILTER));
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(non_blocking)
        .with_target(true)
        .with_ansi(false)
        .with_filter(env_filter);

    // Direct `naicode login` otherwise relies on ephemeral stderr and browser output.
    // Persist the same login targets to a file so support can inspect auth failures
    // without reproducing them through TUI or app-server.
    if let Err(err) = tracing_subscriber::registry().with(file_layer).try_init() {
        eprintln!(
            "警告：无法初始化登录日志文件 {}：{err}",
            log_path.display()
        );
        return None;
    }

    Some(guard)
}

fn print_login_server_start(actual_port: u16, auth_url: &str) {
    eprintln!(
        "本地登录服务已启动：http://localhost:{actual_port}。\n如果浏览器没有自动打开，请访问以下地址完成登录：\n\n{auth_url}\n\n远程或无界面环境请改用 `naicode login --device-auth`。"
    );
}

async fn clear_existing_auth_before_login(
    codex_home: &Path,
    auth_credentials_store_mode: AuthCredentialsStoreMode,
    auth_keyring_backend_kind: AuthKeyringBackendKind,
    auth_route_config: &AuthRouteConfig,
) {
    if let Err(err) = logout_with_revoke(
        codex_home,
        auth_credentials_store_mode,
        auth_keyring_backend_kind,
        auth_route_config,
    )
    .await
    {
        tracing::warn!("failed to clear existing auth before login: {err}");
    }
}

pub async fn login_with_chatgpt(
    codex_home: PathBuf,
    forced_chatgpt_workspace_id: Option<Vec<String>>,
    cli_auth_credentials_store_mode: AuthCredentialsStoreMode,
    auth_keyring_backend_kind: AuthKeyringBackendKind,
    auth_route_config: AuthRouteConfig,
) -> std::io::Result<()> {
    clear_existing_auth_before_login(
        &codex_home,
        cli_auth_credentials_store_mode,
        auth_keyring_backend_kind,
        &auth_route_config,
    )
    .await;

    let opts = ServerOptions::new(
        codex_home,
        CLIENT_ID.to_string(),
        forced_chatgpt_workspace_id,
        cli_auth_credentials_store_mode,
        auth_keyring_backend_kind,
        auth_route_config,
    );
    let server = run_login_server(opts)?;

    print_login_server_start(server.actual_port, &server.auth_url);

    server.block_until_done().await
}

/// Signs into the config server if needed, then reloads configuration.
async fn sign_in_to_config_server_and_reload_config(
    config: &mut Config,
    cli_config_overrides: &CliConfigOverrides,
    method: ConfigServerLoginMethod,
) -> std::io::Result<()> {
    let requirements = config.config_layer_stack.requirements_toml();
    let network = codex_app_server::in_process::EmbeddedNetworkPolicy::load(
        &codex_config::LoaderOverrides::default(),
    )
    .await;
    let bootstrap_auth = network.bind_bootstrap_auth(config.auth_config());
    let auth_route_config = bootstrap_auth.auth_route_config.clone();
    codex_cloud_config::ensure_config_server_login(bootstrap_auth, requirements, method).await?;
    *config = crate::cloud_config::load_config(cli_config_overrides, Default::default())
        .await
        .map_err(|error| std::io::Error::other(format!("{error:#}")))?;
    network.activate(config);
    config.application_auth_route_config = Some(auth_route_config);
    Ok(())
}

fn finish_login(result: std::io::Result<()>) -> ! {
    match result {
        Ok(_) => {
            eprintln!("{LOGIN_SUCCESS_MESSAGE}");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("登录失败：{e}");
            std::process::exit(1);
        }
    }
}

async fn run_interactive_login<F>(
    cli_config_overrides: CliConfigOverrides,
    config_server_login_method: ConfigServerLoginMethod,
    chatgpt_login: impl FnOnce(Config) -> F,
) -> !
where
    F: std::future::Future<Output = std::io::Result<()>>,
{
    let mut config = load_config_or_exit(cli_config_overrides.clone()).await;
    if !config
        .config_layer_stack
        .requirements_toml()
        .requires_remote_config()
    {
        let _login_log_guard = init_login_file_logging(&config);
        finish_login(chatgpt_login(config).await);
    }

    let result = sign_in_to_config_server_and_reload_config(
        &mut config,
        &cli_config_overrides,
        config_server_login_method,
    )
    .await;
    let _login_log_guard = init_login_file_logging(&config);
    finish_login(result)
}

pub async fn run_login_with_browser(cli_config_overrides: CliConfigOverrides) -> ! {
    let chatgpt_login = |config: Config| async move {
        tracing::info!("starting browser login flow");

        if !config
            .auth_config()
            .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
        {
            eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
            std::process::exit(1);
        }

        let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
        login_with_chatgpt(
            config.codex_home.to_path_buf(),
            effective_chatgpt_workspaces,
            config.cli_auth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
            config.auth_route_config(),
        )
        .await
    };
    run_interactive_login(
        cli_config_overrides,
        ConfigServerLoginMethod::Browser,
        chatgpt_login,
    )
    .await
}

pub async fn run_login_with_api_key(
    cli_config_overrides: CliConfigOverrides,
    api_key: String,
) -> ! {
    let config = load_managed_login_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting api key login flow");

    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Api)
    {
        eprintln!("{API_KEY_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }

    match login_with_api_key(
        &config.codex_home,
        &api_key,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
    ) {
        Ok(_) => {
            eprintln!("API Key 已保存。{API_KEY_AUTHENTICATION_NOTICE}");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("登录失败：{e}");
            std::process::exit(1);
        }
    }
}

pub async fn run_login_with_access_token(
    cli_config_overrides: CliConfigOverrides,
    access_token: String,
) -> ! {
    let config = load_managed_login_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting access token login flow");

    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
    {
        eprintln!("{ACCESS_TOKEN_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }

    let auth_route_config = config.auth_route_config();
    let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
    match login_with_access_token(
        &config.codex_home,
        &access_token,
        config.cli_auth_credentials_store_mode,
        effective_chatgpt_workspaces.as_deref(),
        Some(&config.chatgpt_base_url),
        config.auth_keyring_backend_kind(),
        &auth_route_config,
    )
    .await
    {
        Ok(_) => {
            eprintln!("{LOGIN_SUCCESS_MESSAGE}");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("使用访问令牌登录失败：{e}");
            std::process::exit(1);
        }
    }
}

pub fn read_api_key_from_stdin() -> String {
    read_stdin_secret(
        "--with-api-key 需要从标准输入读取 API Key，例如：`printenv OPENAI_API_KEY | naicode login --with-api-key`。",
        "正在从标准输入读取 API Key...",
        "标准输入中没有 API Key。",
    )
}

pub fn read_access_token_from_stdin() -> String {
    read_stdin_secret(
        "--with-access-token 需要从标准输入读取访问令牌，例如：`printenv CODEX_ACCESS_TOKEN | naicode login --with-access-token`。",
        "正在从标准输入读取访问令牌...",
        "标准输入中没有访问令牌。",
    )
}

fn read_stdin_secret(terminal_message: &str, reading_message: &str, empty_message: &str) -> String {
    let mut stdin = std::io::stdin();

    if stdin.is_terminal() {
        eprintln!("{terminal_message}");
        std::process::exit(1);
    }

    eprintln!("{reading_message}");

    let mut buffer = String::new();
    if let Err(err) = stdin.read_to_string(&mut buffer) {
        eprintln!("读取标准输入失败：{err}");
        std::process::exit(1);
    }

    let secret = buffer.trim().to_string();
    if secret.is_empty() {
        eprintln!("{empty_message}");
        std::process::exit(1);
    }

    secret
}

/// Login using the OAuth device code flow.
pub async fn run_login_with_device_code(
    cli_config_overrides: CliConfigOverrides,
    issuer_base_url: Option<String>,
    client_id: Option<String>,
) -> ! {
    let chatgpt_login = |config: Config| async move {
        tracing::info!("starting device code login flow");
        if !config
            .auth_config()
            .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
        {
            eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
            std::process::exit(1);
        }
        let auth_route_config = config.auth_route_config();
        clear_existing_auth_before_login(
            &config.codex_home,
            config.cli_auth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
            &auth_route_config,
        )
        .await;
        let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
        let mut opts = ServerOptions::new(
            config.codex_home.to_path_buf(),
            client_id.unwrap_or(CLIENT_ID.to_string()),
            effective_chatgpt_workspaces,
            config.cli_auth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
            auth_route_config,
        );
        if let Some(iss) = issuer_base_url {
            opts.issuer = iss;
        }
        run_device_code_login(opts).await
    };
    run_interactive_login(
        cli_config_overrides,
        ConfigServerLoginMethod::DeviceCode {
            present: |prompt| eprintln!("{}", config_server_device_code_message(prompt)),
        },
        chatgpt_login,
    )
    .await
}

fn config_server_device_code_message(prompt: &OAuthDeviceCodePrompt) -> String {
    let OAuthDeviceCodePrompt {
        verification_uri,
        user_code,
    } = prompt;
    format!("要登录配置服务器，请打开 {verification_uri} 并输入代码 {user_code}。")
}

/// Prefers device-code login (with `open_browser = false`) when headless environment is detected, but keeps
/// `naicode login` working in environments where device-code may be disabled/feature-gated.
/// If `run_device_code_login` returns `ErrorKind::NotFound` ("device-code unsupported"), this
/// falls back to starting the local browser login server.
pub async fn run_login_with_device_code_fallback_to_browser(
    cli_config_overrides: CliConfigOverrides,
    issuer_base_url: Option<String>,
    client_id: Option<String>,
) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting login flow with device code fallback");
    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
    {
        eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }
    let auth_route_config = config.auth_route_config();
    clear_existing_auth_before_login(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        &auth_route_config,
    )
    .await;

    let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
    let mut opts = ServerOptions::new(
        config.codex_home.to_path_buf(),
        client_id.unwrap_or(CLIENT_ID.to_string()),
        effective_chatgpt_workspaces,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        auth_route_config,
    );
    if let Some(iss) = issuer_base_url {
        opts.issuer = iss;
    }
    opts.open_browser = false;

    match run_device_code_login(opts.clone()).await {
        Ok(()) => {
            eprintln!("{LOGIN_SUCCESS_MESSAGE}");
            std::process::exit(0);
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                eprintln!("设备码登录未启用，改用浏览器登录。");
                match run_login_server(opts) {
                    Ok(server) => {
                        print_login_server_start(server.actual_port, &server.auth_url);
                        match server.block_until_done().await {
                            Ok(()) => {
                                eprintln!("{LOGIN_SUCCESS_MESSAGE}");
                                std::process::exit(0);
                            }
                            Err(e) => {
                                eprintln!("登录失败：{e}");
                                std::process::exit(1);
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("登录失败：{e}");
                        std::process::exit(1);
                    }
                }
            } else {
                eprintln!("设备码登录失败：{e}");
                std::process::exit(1);
            }
        }
    }
}

pub async fn run_login_status(cli_config_overrides: CliConfigOverrides) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;

    if is_workload_identity_selected() {
        match AuthManager::shared_from_config(&config, /*enable_codex_api_key_env*/ false).await {
            Ok(_) => {
                eprintln!("已使用工作负载身份登录");
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("检查登录状态失败：{err}");
                std::process::exit(1);
            }
        }
    }

    let auth_config = config.auth_config();
    match auth_config
        .load_auth(/*enable_codex_api_key_env*/ false)
        .await
    {
        Ok(Some(auth)) => match auth.auth_mode() {
            AuthMode::ApiKey => match auth.get_token() {
                Ok(api_key) => {
                    eprintln!("已配置 API Key：{}", safe_format_key(&api_key));
                    eprintln!("{API_KEY_AUTHENTICATION_NOTICE}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("读取 API Key 失败：{e}");
                    std::process::exit(1);
                }
            },
            AuthMode::Chatgpt | AuthMode::ChatgptAuthTokens => {
                eprintln!("已使用 ChatGPT 登录");
                std::process::exit(0);
            }
            AuthMode::Headers => {
                unreachable!("header auth cannot be loaded from auth storage")
            }
            AuthMode::AgentIdentity => {
                eprintln!("已使用访问令牌登录");
                std::process::exit(0);
            }
            AuthMode::PersonalAccessToken => {
                eprintln!("已使用个人访问令牌登录");
                std::process::exit(0);
            }
            AuthMode::RelayOAuthTokens => {
                crate::login_relay::print_relay_login_status(&config).await
            }
            AuthMode::BedrockApiKey => {
                eprintln!("已使用 Amazon Bedrock API Key 登录");
                std::process::exit(0);
            }
            AuthMode::BedrockAccessKeys => {
                eprintln!("已使用 Amazon Bedrock AWS 访问密钥登录");
                std::process::exit(0);
            }
        },
        Ok(None) => {
            eprintln!("未登录");
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("检查登录状态失败：{err}");
            std::process::exit(1);
        }
    }
}

async fn logout_config_server(
    config: &Config,
    loader_overrides: &codex_config::LoaderOverrides,
) -> std::io::Result<bool> {
    let network = codex_app_server::in_process::EmbeddedNetworkPolicy::load(loader_overrides).await;
    match codex_cloud_config::managed_config_auth_manager(
        network.bind_bootstrap_auth(config.auth_config()),
        config.config_layer_stack.requirements_toml(),
    )
    .await?
    {
        Some(manager) => manager.logout().await,
        None => Ok(false),
    }
}

pub async fn run_logout(cli_config_overrides: CliConfigOverrides) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let auth_route_config = config.auth_route_config();
    let config_server_logout = if config
        .config_layer_stack
        .requirements_toml()
        .requires_remote_config()
    {
        logout_config_server(&config, &Default::default()).await
    } else {
        Ok(false)
    };

    // Cleanup is independent of the current feature gate. Retain the grant lock
    // through account removal so another process cannot commit a late login.
    let enterprise_guard = async {
        let Some(profile) = &config.mcp_enterprise_managed_auth else {
            return Ok::<_, anyhow::Error>(None);
        };
        let auth = config
            .auth_config()
            .load_auth(/*enable_codex_api_key_env*/ false)
            .await?;
        let Some(scope) = ema_auth_scope(auth.as_ref()) else {
            return Ok(None);
        };
        EnterpriseOAuthCredentialGuard::acquire(
            &profile.idp.credential_name(&scope),
            &profile.idp.issuer,
            config.auth_keyring_backend_kind(),
        )
        .await
        .map(Some)
    }
    .await;
    let cleanup_failed = match &enterprise_guard {
        Ok(Some(guard)) => guard.delete_tokens().is_err(),
        Ok(None) => false,
        Err(_) => true,
    };
    if cleanup_failed {
        eprintln!("警告：移除企业授权失败，继续退出账号登录");
    }

    let logged_out = match logout_with_revoke(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        &auth_route_config,
    )
    .await
    {
        Ok(logged_out) => logged_out,
        Err(err) => {
            eprintln!("退出登录失败：{err}");
            std::process::exit(1);
        }
    };
    drop(enterprise_guard);

    let cleared_bedrock_config =
        if let Some(paths) = ConfigEditsBuilder::bedrock_provider_config_paths_to_clear(&config) {
            let edits = paths
                .into_iter()
                .map(|segments| ConfigEdit::ClearPath { segments });
            if let Err(err) = ConfigEditsBuilder::for_config(&config)
                .with_edits(edits)
                .apply()
                .await
            {
                eprintln!("退出登录后清除 Amazon Bedrock 配置失败：{err}");
                std::process::exit(1);
            }
            true
        } else {
            false
        };

    let config_server_logged_out = match config_server_logout {
        Ok(removed) => removed,
        Err(error) => {
            eprintln!("退出登录失败：{error}");
            std::process::exit(1);
        }
    };
    if logged_out || config_server_logged_out || cleared_bedrock_config {
        eprintln!("已退出登录");
    } else {
        eprintln!("未登录");
    }
    std::process::exit(0);
}

async fn load_managed_login_config_or_exit(cli_config_overrides: CliConfigOverrides) -> Config {
    let mut config = load_config_or_exit(cli_config_overrides.clone()).await;
    if config
        .config_layer_stack
        .requirements_toml()
        .requires_remote_config()
        && let Err(error) = sign_in_to_config_server_and_reload_config(
            &mut config,
            &cli_config_overrides,
            ConfigServerLoginMethod::Browser,
        )
        .await
    {
        finish_login(Err(error));
    }
    config
}

pub(crate) async fn load_config_or_exit(cli_config_overrides: CliConfigOverrides) -> Config {
    let cli_overrides = match cli_config_overrides.parse_overrides() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("解析 -c 覆盖参数失败：{e}");
            std::process::exit(1);
        }
    };

    match Config::load_with_cli_overrides(cli_overrides).await {
        Ok(config) => match config.auth_config().validate() {
            Ok(()) => config,
            Err(e) => {
                eprintln!("加载配置失败：{e}");
                std::process::exit(1);
            }
        },
        Err(e) => {
            eprintln!("加载配置失败：{e}");
            std::process::exit(1);
        }
    }
}

fn safe_format_key(key: &str) -> String {
    if key.len() <= 13 {
        return "***".to_string();
    }
    let prefix = &key[..8];
    let suffix = &key[key.len() - 5..];
    format!("{prefix}***{suffix}")
}

#[cfg(test)]
#[path = "login_storage_tests.rs"]
mod storage_tests;

#[cfg(test)]
mod tests {
    use codex_config::LoaderOverrides;
    use codex_config::types::AuthCredentialsStoreMode;
    use codex_core::config::ConfigBuilder;
    use codex_login::AuthKeyringBackendKind;
    use codex_login::OAuthDeviceCodePrompt;
    use codex_login::load_auth_dot_json;
    use codex_login::login_with_api_key;
    use pretty_assertions::assert_eq;
    use std::io::ErrorKind;
    use std::net::TcpListener;
    use tempfile::tempdir;

    use super::clear_existing_auth_before_login;
    use super::config_server_device_code_message;
    use super::logout_config_server;
    use super::safe_format_key;

    #[test]
    fn config_server_device_code_prompt_shows_verification_url_and_code() {
        let prompt = OAuthDeviceCodePrompt {
            verification_uri: "https://login.example/device"
                .parse()
                .expect("valid verification URL"),
            user_code: "ABCD-EFGH".into(),
        };
        insta::assert_snapshot!(config_server_device_code_message(&prompt), @"要登录配置服务器，请打开 https://login.example/device 并输入代码 ABCD-EFGH。");
    }

    #[tokio::test]
    async fn logout_config_server_respects_local_network_policy() -> anyhow::Result<()> {
        let home = tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let requirements_path = home.path().join("requirements.toml");
        std::fs::write(
            &requirements_path,
            format!(
                r#"
[config_server]
base_url = "https://{address}"

[application.network.domains]
"127.0.0.1" = "deny"
"#,
            ),
        )?;
        let overrides = LoaderOverrides {
            system_requirements_path: Some(requirements_path),
            ignore_project_config: true,
            ..LoaderOverrides::without_managed_config_for_tests()
        };
        let config = ConfigBuilder::default()
            .codex_home(home.path().to_path_buf())
            .loader_overrides(overrides.clone())
            .build()
            .await?;

        let error = logout_config_server(&config, &overrides)
            .await
            .expect_err("logout discovery should fail for a denied destination");
        assert_eq!(error.to_string(), "OAuth discovery failed");

        assert_eq!(
            listener
                .accept()
                .expect_err("logout discovery connected to a denied destination")
                .kind(),
            ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[tokio::test]
    async fn clears_existing_auth_before_login() {
        let codex_home = tempdir().expect("create temporary Codex home");
        login_with_api_key(
            codex_home.path(),
            "sk-existing",
            AuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::default(),
        )
        .expect("save existing auth");

        clear_existing_auth_before_login(
            codex_home.path(),
            AuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::default(),
            &codex_login::test_support::transport_default_auth_route_config(),
        )
        .await;

        let auth = load_auth_dot_json(
            codex_home.path(),
            AuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::default(),
        )
        .expect("load auth after cleanup");
        assert_eq!(auth, None);
    }

    #[test]
    fn formats_long_key() {
        let key = "sk-proj-1234567890ABCDE";
        assert_eq!(safe_format_key(key), "sk-proj-***ABCDE");
    }

    #[test]
    fn short_key_returns_stars() {
        let key = "sk-proj-12345";
        assert_eq!(safe_format_key(key), "***");
    }
}
