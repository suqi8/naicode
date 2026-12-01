//! naicode：`/status` 卡片里酸奶中转站的余额/分组行，以及中转站登录时隐藏美元预估费用。

use super::*;
use crate::history_cell::CompositeHistoryCell;
use crate::status::StatusHistoryHandle;
use crate::status::format::FieldFormatter;
use crate::status::relay_account::StatusRelayAccount;
use codex_app_server_protocol::ThreadUsage;
use codex_login::PricingDisplay;
use codex_login::RelayAccount;
use codex_protocol::account::PlanType;
use pretty_assertions::assert_eq;

async fn status_card(
    temp_home: &TempDir,
    account_display: &StatusAccountDisplay,
) -> (CompositeHistoryCell, StatusHistoryHandle) {
    let mut config = test_config(temp_home).await;
    config.model = Some("gpt-5.1-codex-max".to_string());
    let usage = TokenUsage::default();
    let captured_at = chrono::Local
        .with_ymd_and_hms(2024, 1, 2, 3, 4, 5)
        .single()
        .expect("timestamp");
    let model_slug = get_model_offline_for_tests(config.model.as_deref());
    new_status_output_with_rate_limits_handle(
        &config,
        /*requires_openai_auth*/ true,
        /*model_provider_id*/ None,
        /*remote_connection*/ None,
        Some(account_display),
        /*token_info*/ None,
        &usage,
        &None,
        /*thread_name*/ None,
        /*forked_from*/ None,
        /*rate_limits*/ &[],
        /*_plan_type*/ None,
        captured_at,
        &model_slug,
        /*collaboration_mode*/ None,
        /*reasoning_effort_override*/ None,
        "<none>".to_string(),
        /*refreshing_rate_limits*/ false,
    )
}

fn render(composite: &CompositeHistoryCell) -> String {
    sanitize_directory(render_lines(&composite.display_lines(/*width*/ 80))).join("\n")
}

#[tokio::test]
async fn status_snapshot_shows_relay_balance_and_group_once_fetched() {
    let temp_home = TempDir::new().expect("temp home");
    let (composite, handle) = status_card(
        &temp_home,
        &StatusAccountDisplay::RelayOAuth { account_name: None },
    )
    .await;
    let before = render(&composite);
    assert!(!before.contains("余额:"), "{before}");

    handle.set_relay_account(&RelayAccount {
        group: "vip".to_string(),
        balance: 12.5,
        display: PricingDisplay {
            currency_symbol: "¥".to_string(),
            ..PricingDisplay::default()
        },
        ..RelayAccount::default()
    });
    assert_snapshot!(render(&composite));
}

#[tokio::test]
async fn relay_login_hides_estimated_usd_cost() {
    let estimate = ThreadUsage {
        thread_id: "thread-1".to_string(),
        estimated_usage_credits_micros: 2_000_000,
        estimated_usage_usd_micros: Some(120_000),
        native_usage_usd_micros: None,
        groups: Vec::new(),
    };
    let mut rendered = Vec::new();
    for account_display in [
        StatusAccountDisplay::RelayOAuth { account_name: None },
        StatusAccountDisplay::ApiKey,
    ] {
        let temp_home = TempDir::new().expect("temp home");
        let (composite, handle) = status_card(&temp_home, &account_display).await;
        handle.set_thread_usage(Some(estimate.clone()), Some(PlanType::Business));
        rendered.push(
            render(&composite)
                .lines()
                .find(|line| line.contains("Thread usage"))
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")),
        );
    }
    assert_eq!(
        rendered,
        vec![
            Some("Thread usage: 2 credits".to_string()),
            Some("Thread usage: 2 credits · ~$0.12".to_string()),
        ]
    );
}

#[test]
fn relay_balance_keeps_small_amounts_and_falls_back_to_currency_code() {
    let formatter = FieldFormatter::from_labels(["余额", "分组"]);
    let rendered = [
        (12.5, "¥", None),
        (0.000246, "$", None),
        (-3.0, "¥", None),
        (1.5, "", Some("CNY")),
        (f64::NAN, "¥", None),
    ]
    .map(|(balance, currency_symbol, currency_code)| {
        let rows = StatusRelayAccount::default();
        rows.set_account(&RelayAccount {
            balance,
            display: PricingDisplay {
                currency_symbol: currency_symbol.to_string(),
                currency_code: currency_code.map(str::to_string),
                ..PricingDisplay::default()
            },
            ..RelayAccount::default()
        });
        render_lines(&rows.lines(&formatter))
    });
    assert_eq!(
        rendered,
        [
            vec!["  余额:  ¥12.50".to_string()],
            vec!["  余额:  $0.000246".to_string()],
            vec!["  余额:  -¥3.00".to_string()],
            vec!["  余额:  CNY 1.50".to_string()],
            Vec::new(),
        ]
    );
}
