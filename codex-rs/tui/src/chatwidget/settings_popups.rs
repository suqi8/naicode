//! Settings-adjacent popup surfaces for `ChatWidget`.
//!
//! This keeps theme, experimental-feature, and Relay routing UI out of the main
//! orchestration module without changing their event wiring.

use super::*;
use crate::render::renderable::ColumnRenderable;
use codex_login::RelayRouting;
use codex_login::RoutingUpdate;

/// `/relay` 弹窗在视图栈上的 ID；异步结果到达时据此替换仍打开的弹窗。
const RELAY_ROUTING_VIEW_ID: &str = "relay-routing";

/// `/relay` 弹窗的显示状态。路由状态以服务端为准：打开时 GET，切换后直接用
/// PUT 的返回值刷新，本地不保存。
#[derive(Debug)]
enum RelayRoutingView {
    /// 正在获取路由状态。
    Loading,
    /// 获取路由状态失败。
    LoadFailed(String),
    /// 已拿到路由状态。
    Ready(RelayRouting),
    /// 切换请求进行中，开关暂不可用。
    Updating(RelayRouting),
    /// 切换失败，继续展示切换前的状态。
    UpdateFailed {
        routing: RelayRouting,
        error: String,
    },
}

/// 构造 `/relay` 弹窗：自动分组开关、当前分组、自动分组依次尝试的分组，
/// 以及进入模型与分组选择器的入口。
fn relay_routing_popup_params(view: &RelayRoutingView) -> SelectionViewParams {
    let (routing, status): (Option<&RelayRouting>, Option<Line<'static>>) = match view {
        RelayRoutingView::Loading => (None, Some("正在获取路由状态…".dim().into())),
        RelayRoutingView::LoadFailed(error) => (
            None,
            Some(format!("获取路由状态失败：{error}").red().into()),
        ),
        RelayRoutingView::Ready(routing) => (Some(routing), None),
        RelayRoutingView::Updating(routing) => {
            (Some(routing), Some("正在切换自动分组…".dim().into()))
        }
        RelayRoutingView::UpdateFailed { routing, error } => (
            Some(routing),
            Some(format!("切换失败：{error}").red().into()),
        ),
    };

    let mut header = ColumnRenderable::new();
    header.push(Line::from("酸奶中转站分组路由".bold()));
    if let Some(routing) = routing {
        let current = if routing.auto {
            "自动分组".to_string()
        } else if routing.group.is_empty() {
            "账户默认分组".to_string()
        } else {
            routing.group.clone()
        };
        header.push(Line::from(vec!["当前分组：".dim(), current.into()]));
        let auto_groups = if routing.auto_groups.is_empty() {
            "无".to_string()
        } else {
            routing.auto_groups.join(" → ")
        };
        header.push(
            Paragraph::new(Line::from(vec![
                "自动分组依次尝试：".dim(),
                auto_groups.into(),
            ]))
            .wrap(Wrap { trim: false }),
        );
    }
    if let Some(status) = status {
        header.push(Paragraph::new(status).wrap(Wrap { trim: false }));
    }
    header.push(
        Paragraph::new(Line::from(
            "/setting（即 /config）是通用设置，不含中转站选项；模型与分组请用 /model。".dim(),
        ))
        .wrap(Wrap { trim: false }),
    );

    let mut items = Vec::new();
    if let Some(routing) = routing {
        let auto = routing.auto;
        let mut toggle = SelectionItem {
            name: format!("[{}] 自动分组", if auto { "x" } else { " " }),
            description: Some(if auto {
                "由中转站按上面的顺序依次尝试分组；关闭后回到账户分组".to_string()
            } else {
                "开启后由中转站按上面的顺序依次尝试分组".to_string()
            }),
            ..Default::default()
        };
        if !auto && !routing.available {
            toggle.description = None;
            toggle.disabled_reason = Some("当前账户不能使用自动分组".to_string());
        } else if matches!(view, RelayRoutingView::Updating(_)) {
            toggle.disabled_reason = Some("正在切换".to_string());
        } else {
            let current = routing.clone();
            toggle.actions = vec![Box::new(move |tx| {
                tx.send(AppEvent::UpdateRelayRouting {
                    update: RoutingUpdate {
                        auto: !current.auto,
                        group: None,
                    },
                    current: current.clone(),
                });
            })];
        }
        items.push(toggle);
        items.push(SelectionItem {
            name: "模型与分组".to_string(),
            description: Some(if auto {
                "选择默认模型并查看价格；分组由自动分组决定".to_string()
            } else {
                "选择分组与默认模型，查看各分组倍率与价格".to_string()
            }),
            actions: vec![Box::new(|tx| tx.send(AppEvent::OpenRelayModelPicker))],
            dismiss_on_select: true,
            ..Default::default()
        });
    }

    SelectionViewParams {
        view_id: Some(RELAY_ROUTING_VIEW_ID),
        header: Box::new(header),
        items,
        footer_hint: Some(standard_popup_hint_line()),
        ..SelectionViewParams::picker()
    }
}

impl ChatWidget {
    /// naicode：`/relay` 打开酸奶中转站分组路由设置。先显示加载中，再向中转站
    /// 获取当前会话的路由状态。
    pub(crate) fn open_relay_routing_popup(&mut self) {
        self.bottom_pane
            .show_selection_view(relay_routing_popup_params(&RelayRoutingView::Loading));
        self.request_redraw();
        let tx = self.app_event_tx.clone();
        let codex_home = self.config.codex_home.clone();
        tokio::spawn(async move {
            let auth_manager = codex_login::relay_auth_manager(
                &codex_home,
                codex_login::AuthCredentialsStoreMode::Auto,
                codex_login::AuthKeyringBackendKind::default(),
            )
            .await;
            let result = if auth_manager.get_api_auth_mode()
                == Some(codex_protocol::auth::AuthMode::RelayOAuthTokens)
            {
                codex_login::fetch_relay_routing(&auth_manager)
                    .await
                    .map_err(|error| error.to_string())
            } else {
                Err(codex_login::RelayLoginError::NotLoggedIn.to_string())
            };
            tx.send(AppEvent::RelayRoutingLoaded { result });
        });
    }

    /// `/relay` 的 GET 结果到达：刷新仍打开的弹窗。
    pub(crate) fn on_relay_routing_loaded(&mut self, result: Result<RelayRouting, String>) {
        let view = match result {
            Ok(routing) => RelayRoutingView::Ready(routing),
            Err(error) => RelayRoutingView::LoadFailed(error),
        };
        self.show_relay_routing(&view);
    }

    /// 用户切换自动分组：开关先置为「正在切换」，再 `PUT /api/cli/oauth/routing`。
    pub(crate) fn update_relay_routing(&mut self, update: RoutingUpdate, current: RelayRouting) {
        self.show_relay_routing(&RelayRoutingView::Updating(current.clone()));
        let tx = self.app_event_tx.clone();
        let codex_home = self.config.codex_home.clone();
        tokio::spawn(async move {
            let result = codex_login::relay_update_routing(&codex_home, &update)
                .await
                .map_err(|error| error.to_string());
            tx.send(AppEvent::RelayRoutingUpdated {
                result,
                previous: current,
            });
        });
    }

    /// PUT 完成：成功时用返回值刷新弹窗并在会话里记一条；失败时恢复切换前的状态
    /// 并说明原因（弹窗已关闭则写进会话）。
    pub(crate) fn on_relay_routing_updated(
        &mut self,
        result: Result<RelayRouting, String>,
        previous: RelayRouting,
    ) {
        match result {
            Ok(routing) => {
                let message = if routing.auto {
                    "已开启自动分组".to_string()
                } else if routing.group.is_empty() {
                    "已关闭自动分组".to_string()
                } else {
                    format!("已关闭自动分组，当前分组「{}」", routing.group)
                };
                self.show_relay_routing(&RelayRoutingView::Ready(routing));
                self.add_info_message(message, /*hint*/ None);
            }
            Err(error) => {
                let message = format!("切换自动分组失败：{error}");
                let view = RelayRoutingView::UpdateFailed {
                    routing: previous,
                    error,
                };
                if !self.show_relay_routing(&view) {
                    self.add_error_message(message);
                }
            }
        }
    }

    /// 用新状态替换仍打开的 `/relay` 弹窗；弹窗已关闭（或被别的弹窗盖住）时返回 false。
    fn show_relay_routing(&mut self, view: &RelayRoutingView) -> bool {
        let replaced = self.bottom_pane.replace_active_views_with_selection_view(
            &[RELAY_ROUTING_VIEW_ID],
            relay_routing_popup_params(view),
        );
        if replaced {
            self.request_redraw();
        }
        replaced
    }

    pub(crate) fn open_theme_picker(&mut self) {
        let codex_home = codex_utils_home_dir::find_codex_home().ok();
        let params = crate::theme_picker::build_theme_picker_params(
            self.local_settings.tui.theme.as_deref(),
            codex_home.as_deref(),
            self.last_rendered_width.get(),
        );
        self.bottom_pane.show_selection_view(params);
    }

    pub(crate) fn open_experimental_popup(&mut self) {
        let Some(thread_id) = self.thread_id() else {
            self.add_info_message(
                "实验性功能在启动完成前不可用。".to_string(),
                /*hint*/ None,
            );
            return;
        };
        let (response_tx, response_rx) = tokio::sync::oneshot::channel();
        self.app_event_tx.send(AppEvent::FetchExperimentalFeatures {
            thread_id,
            response_tx,
        });
        let view = ExperimentalFeaturesView::new(
            Vec::new(),
            thread_id,
            Some(response_rx),
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        );
        self.bottom_pane.show_view(Box::new(view));
    }
}

#[cfg(test)]
#[path = "settings_popups_tests.rs"]
mod tests;
