//! naicode：`/status` 卡片里酸奶中转站账户的「余额」与「分组」行。
//!
//! 卡片先按已知信息渲染；中转站 OAuth 登录时由 [`super::StatusHistoryHandle`] 在后台拉取
//! `GET /api/cli/oauth/account`，到达后写入这里并请求重绘。拉取失败或字段为空时不显示
//! 对应的行，卡片其余部分不受影响。

use super::format::FieldFormatter;
use super::format::push_label;
use crate::legacy_core::config::Config;
use codex_login::RelayAccount;
use codex_login::fetch_relay_account;
use codex_login::format_price_value;
use codex_login::relay_auth_manager;
use ratatui::prelude::Line;
use ratatui::prelude::Span;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::PoisonError;
use std::sync::RwLock;

const BALANCE_LABEL: &str = "余额";
const GROUP_LABEL: &str = "分组";

/// 卡片与后台拉取任务共享的账户行。
#[derive(Debug, Default)]
pub(crate) struct StatusRelayAccount {
    rows: RwLock<RelayAccountRows>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct RelayAccountRows {
    balance: Option<String>,
    group: Option<String>,
}

impl StatusRelayAccount {
    pub(crate) fn set_account(&self, account: &RelayAccount) {
        let group = account.group.trim();
        let rows = RelayAccountRows {
            balance: format_relay_balance(account),
            group: (!group.is_empty()).then(|| group.to_string()),
        };
        *self.rows.write().unwrap_or_else(PoisonError::into_inner) = rows;
    }

    pub(crate) fn push_labels(&self, labels: &mut Vec<String>, seen: &mut BTreeSet<String>) {
        let rows = self.rows.read().unwrap_or_else(PoisonError::into_inner);
        if rows.balance.is_some() {
            push_label(labels, seen, BALANCE_LABEL);
        }
        if rows.group.is_some() {
            push_label(labels, seen, GROUP_LABEL);
        }
    }

    pub(crate) fn lines(&self, formatter: &FieldFormatter) -> Vec<Line<'static>> {
        let rows = self.rows.read().unwrap_or_else(PoisonError::into_inner);
        let mut lines = Vec::new();
        if let Some(balance) = &rows.balance {
            lines.push(formatter.line(BALANCE_LABEL, vec![Span::from(balance.clone())]));
        }
        if let Some(group) = &rows.group {
            lines.push(formatter.line(GROUP_LABEL, vec![Span::from(group.clone())]));
        }
        lines
    }
}

/// 用本机中转站凭据拉取账户信息（access token 将过期时由 AuthManager 先刷新）。
/// 失败只记日志并返回 `None`，卡片不显示对应的行。
pub(crate) fn fetch_relay_account_for_status(
    config: &Config,
) -> impl Future<Output = Option<RelayAccount>> + Send + 'static {
    let codex_home = config.codex_home.to_path_buf();
    let store_mode = config.cli_auth_credentials_store_mode;
    let keyring = config.auth_keyring_backend_kind();
    async move {
        let auth_manager = relay_auth_manager(&codex_home, store_mode, keyring).await;
        fetch_relay_account(&auth_manager)
            .await
            .inspect_err(|err| tracing::debug!(error = %err, "failed to fetch relay account"))
            .ok()
    }
}

/// `balance` 已按站点展示货币换算，配上 `display.currency_symbol`（缺省时退回币种代码）。
/// 不足 1 分的余额保留有效位，避免显示成 0.00。
fn format_relay_balance(account: &RelayAccount) -> Option<String> {
    let balance = account.balance;
    if !balance.is_finite() {
        return None;
    }
    let symbol = account.display.currency_symbol.trim();
    let symbol = if symbol.is_empty() {
        account
            .display
            .currency_code
            .as_deref()
            .map(str::trim)
            .filter(|code| !code.is_empty())
            .map(|code| format!("{code} "))
            .unwrap_or_default()
    } else {
        symbol.to_string()
    };
    let sign = if balance < 0.0 { "-" } else { "" };
    let magnitude = balance.abs();
    let amount = if magnitude == 0.0 || magnitude >= 0.01 {
        format!("{magnitude:.2}")
    } else {
        format_price_value(Some(magnitude))
    };
    Some(format!("{sign}{symbol}{amount}"))
}
