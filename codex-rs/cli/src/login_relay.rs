//! naicode：酸奶中转站登录的命令行入口。
//!
//! - `naicode login`：浏览器授权码登录（本地回环 + PKCE）；
//! - `naicode login --device-auth`：设备码登录，给远程或无界面的机器用；
//! - `naicode login status` 在中转站登录下显示账户名、分组与余额。
//!
//! 协议细节都在 `codex_login::relay`，这里只负责终端交互与退出码。

use std::time::Duration;

use codex_core::config::Config;
use codex_login::PricingDisplay;
use codex_login::RelayAccount;
use codex_login::RelayOAuthError;
use codex_login::RelayOAuthSummary;
use codex_login::fetch_relay_account;
use codex_login::relay_auth_manager;
use codex_login::run_relay_device_login;
use codex_login::run_relay_oauth_login;
use codex_utils_cli::CliConfigOverrides;
use owo_colors::OwoColorize;
use supports_color::Stream;

use crate::login::LOGIN_SUCCESS_MESSAGE;
use crate::login::init_login_file_logging;
use crate::login::load_config_or_exit;

const RELAY_LOGGED_IN_MESSAGE: &str = "已登录酸奶中转站";
/// `login status` 查询账户信息的上限，网络卡住时不让命令一直挂着。
const ACCOUNT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// 浏览器授权登录：起本地回环 → 打开中转站授权页 → 用户同意 → 换取凭据写入本地。
/// 回环是同步阻塞的，放在 `spawn_blocking` 里跑。
pub async fn run_relay_login(cli_config_overrides: CliConfigOverrides) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting naicode relay oauth login flow");

    let codex_home = config.codex_home.clone();
    let store_mode = config.cli_auth_credentials_store_mode;
    let keyring = config.auth_keyring_backend_kind();
    let result = tokio::task::spawn_blocking(move || {
        run_relay_oauth_login(&codex_home, store_mode, keyring, |url| {
            eprintln!("请在浏览器中完成授权（若未自动打开，请手动访问）：");
            eprintln!("  {url}");
            eprintln!("远程或无界面环境请改用 `naicode login --device-auth`。");
        })
    })
    .await;

    match result {
        Ok(result) => finish_relay_login(result),
        Err(err) => {
            eprintln!("登录任务异常：{err}");
            std::process::exit(1);
        }
    }
}

/// 设备码登录：打印设备码与链接，等用户在已登录中转站的浏览器里确认。
/// 等待期间按 Ctrl-C 取消（丢弃轮询 future，不留后台任务）。
pub async fn run_relay_login_with_device_code(cli_config_overrides: CliConfigOverrides) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting naicode relay device code login flow");

    let emphasis = if supports_color::on(Stream::Stderr).is_some() {
        Emphasis::Ansi
    } else {
        Emphasis::Plain
    };
    let login = run_relay_device_login(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        |device| {
            let prompt = DeviceCodePrompt {
                user_code: &device.user_code,
                verification_uri: &device.verification_uri,
                verification_uri_complete: &device.verification_uri_complete,
                expires_in: device.expires_in,
            };
            eprintln!("{}", prompt.render(emphasis));
        },
    );
    let cancelled = async {
        // 装不上 Ctrl-C 监听时不打断登录，交给进程的默认处理。
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let result = tokio::select! {
        result = login => result,
        () = cancelled => {
            eprintln!("\n已取消设备码登录。");
            std::process::exit(130);
        }
    };
    finish_relay_login(result)
}

fn finish_relay_login(result: Result<RelayOAuthSummary, RelayOAuthError>) -> ! {
    match result {
        Ok(summary) => {
            eprintln!("{LOGIN_SUCCESS_MESSAGE}");
            if !summary.group.is_empty() {
                eprintln!("当前分组：{}", summary.group);
            }
            if !summary.model.is_empty() {
                eprintln!("默认模型：{}", summary.model);
            }
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("登录失败：{err}");
            std::process::exit(1);
        }
    }
}

/// `naicode login status` 的中转站分支：显示账户名、分组与余额。
/// 账户接口失败时仍算已登录，只降级为一句「已登录」并附上原因。
pub(crate) async fn print_relay_login_status(config: &Config) -> ! {
    let auth_manager = relay_auth_manager(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
    )
    .await;
    match tokio::time::timeout(ACCOUNT_LOOKUP_TIMEOUT, fetch_relay_account(&auth_manager)).await {
        Ok(Ok(account)) => eprintln!("{}", relay_account_summary(&account)),
        Ok(Err(err)) => {
            eprintln!("{RELAY_LOGGED_IN_MESSAGE}");
            eprintln!("无法获取账户信息：{err}");
        }
        Err(_) => {
            eprintln!("{RELAY_LOGGED_IN_MESSAGE}");
            eprintln!("无法获取账户信息：连接酸奶中转站超时");
        }
    }
    std::process::exit(0);
}

fn relay_account_summary(account: &RelayAccount) -> String {
    let display_name = account.display_name.trim();
    let username = account.username.trim();
    let name = if display_name.is_empty() || display_name == username {
        username.to_string()
    } else if username.is_empty() {
        display_name.to_string()
    } else {
        format!("{display_name}（{username}）")
    };
    let group = account.group.trim();

    let mut lines = vec![RELAY_LOGGED_IN_MESSAGE.to_string()];
    if !name.is_empty() {
        lines.push(format!("  账户：{name}"));
    }
    if !group.is_empty() {
        lines.push(format!("  分组：{group}"));
    }
    let balance = format_balance(&account.display, account.balance);
    lines.push(format!("  余额：{balance}"));
    lines.join("\n")
}

/// 余额已按站点展示货币换算，配 `currency_symbol` 显示；没有符号时退回货币代码。
/// 一般保留两位小数，不足 0.01 的零头保留四位，避免显示成 0.00。
fn format_balance(display: &PricingDisplay, balance: f64) -> String {
    let magnitude = balance.abs();
    let precision = if magnitude > 0.0 && magnitude < 0.01 {
        4
    } else {
        2
    };
    let amount = format!("{magnitude:.precision$}");
    let sign = if balance < 0.0 { "-" } else { "" };
    let symbol = display.currency_symbol.trim();
    match display.currency_code.as_deref().map(str::trim) {
        Some(code) if symbol.is_empty() && !code.is_empty() => format!("{sign}{amount} {code}"),
        _ => format!("{sign}{symbol}{amount}"),
    }
}

/// 终端支持颜色时给设备码和链接加粗上色，方便在一屏输出里找到。
#[derive(Clone, Copy)]
enum Emphasis {
    Ansi,
    Plain,
}

impl Emphasis {
    fn highlight(self, text: &str) -> String {
        match self {
            Self::Ansi => text.bold().cyan().to_string(),
            Self::Plain => text.to_string(),
        }
    }
}

/// 设备码提示里展示给用户的部分；轮询用的 device_code 不出现在终端。
struct DeviceCodePrompt<'a> {
    user_code: &'a str,
    verification_uri: &'a str,
    verification_uri_complete: &'a str,
    expires_in: Duration,
}

impl DeviceCodePrompt<'_> {
    fn render(&self, emphasis: Emphasis) -> String {
        let minutes = self.expires_in.as_secs().div_ceil(60).max(1);
        let link = emphasis.highlight(self.verification_uri_complete);
        let code = emphasis.highlight(self.user_code);
        // 带 user_code 的链接打开后只需核对；没有时用户要自己输入代码。
        let prefilled = self.verification_uri_complete != self.verification_uri;
        let confirm_step = if prefilled {
            "核对页面上显示的代码与下面一致，然后点击确认："
        } else {
            "在页面中输入下面的代码并确认："
        };
        let fallback = if prefilled {
            let verification_uri = self.verification_uri;
            format!("链接打不开时，可访问 {verification_uri} 手动输入代码。\n")
        } else {
            String::new()
        };
        format!(
            "\n使用设备码登录酸奶中转站\n\
             \n1. 在已登录酸奶中转站的浏览器里打开下面的链接（已尝试自动打开）：\n   {link}\n\
             \n2. {confirm_step}\n   {code}\n\
             \n{fallback}代码 {minutes} 分钟内有效。只确认你自己发起的登录；如果代码是网站或他人发给你的，请不要确认。\n\
             \n等待浏览器确认中，按 Ctrl-C 取消……"
        )
    }
}

#[cfg(test)]
#[path = "login_relay_tests.rs"]
mod tests;
