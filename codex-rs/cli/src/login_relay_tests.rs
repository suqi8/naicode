use std::time::Duration;

use codex_login::PricingDisplay;
use codex_login::RelayAccount;
use pretty_assertions::assert_eq;

use super::DeviceCodePrompt;
use super::Emphasis;
use super::format_balance;
use super::relay_account_summary;

fn cny_display() -> PricingDisplay {
    PricingDisplay {
        kind: "currency".to_string(),
        currency_code: Some("CNY".to_string()),
        currency_symbol: "¥".to_string(),
        ..PricingDisplay::default()
    }
}

#[test]
fn device_code_prompt_shows_code_and_prefilled_link() {
    let prompt = DeviceCodePrompt {
        user_code: "BCDF-GHJK",
        verification_uri: "https://relay.example/cli-auth?mode=device",
        verification_uri_complete: "https://relay.example/cli-auth?mode=device&user_code=BCDF-GHJK",
        expires_in: Duration::from_secs(900),
    };
    insta::assert_snapshot!(prompt.render(Emphasis::Plain), @r"
    使用设备码登录酸奶中转站

    1. 在已登录酸奶中转站的浏览器里打开下面的链接（已尝试自动打开）：
       https://relay.example/cli-auth?mode=device&user_code=BCDF-GHJK

    2. 核对页面上显示的代码与下面一致，然后点击确认：
       BCDF-GHJK

    链接打不开时，可访问 https://relay.example/cli-auth?mode=device 手动输入代码。
    代码 15 分钟内有效。只确认你自己发起的登录；如果代码是网站或他人发给你的，请不要确认。

    等待浏览器确认中，按 Ctrl-C 取消……
    ");
}

#[test]
fn device_code_prompt_asks_for_manual_entry_without_prefilled_link() {
    let prompt = DeviceCodePrompt {
        user_code: "BCDF-GHJK",
        verification_uri: "https://relay.example/cli-auth?mode=device",
        verification_uri_complete: "https://relay.example/cli-auth?mode=device",
        expires_in: Duration::from_secs(90),
    };
    insta::assert_snapshot!(prompt.render(Emphasis::Plain), @r"
    使用设备码登录酸奶中转站

    1. 在已登录酸奶中转站的浏览器里打开下面的链接（已尝试自动打开）：
       https://relay.example/cli-auth?mode=device

    2. 在页面中输入下面的代码并确认：
       BCDF-GHJK

    代码 2 分钟内有效。只确认你自己发起的登录；如果代码是网站或他人发给你的，请不要确认。

    等待浏览器确认中，按 Ctrl-C 取消……
    ");
}

#[test]
fn account_summary_shows_name_group_and_balance() {
    let account = RelayAccount {
        username: "alice".to_string(),
        display_name: "Alice".to_string(),
        group: "vip".to_string(),
        balance: 12.5,
        display: cny_display(),
        ..RelayAccount::default()
    };
    insta::assert_snapshot!(relay_account_summary(&account), @r"
    已登录酸奶中转站
      账户：Alice（alice）
      分组：vip
      余额：¥12.50
    ");
}

#[test]
fn account_summary_omits_missing_name_and_group() {
    let account = RelayAccount {
        display: cny_display(),
        ..RelayAccount::default()
    };
    insta::assert_snapshot!(relay_account_summary(&account), @r"
    已登录酸奶中转站
      余额：¥0.00
    ");
}

#[test]
fn balance_keeps_small_amounts_and_sign_visible() {
    let code_only = PricingDisplay {
        currency_code: Some("USD".to_string()),
        ..PricingDisplay::default()
    };
    assert_eq!(
        vec![
            format_balance(&cny_display(), 3.456),
            format_balance(&cny_display(), 0.00123),
            format_balance(&cny_display(), -1.5),
            format_balance(&code_only, 7.0),
            format_balance(&PricingDisplay::default(), 7.0),
        ],
        vec![
            "¥3.46".to_string(),
            "¥0.0012".to_string(),
            "-¥1.50".to_string(),
            "7.00 USD".to_string(),
            "7.00".to_string(),
        ]
    );
}
