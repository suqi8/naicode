//! Managed checkout creation and handoff from blocking Git work to the TUI event loop.
//!
//! Source-only blockers are checked before allocation. The completion event rechecks the
//! original session and reports a recovery path for every retained checkout.

use super::*;
use crate::app_event::ManagedWorktreeCreated;
use crate::app_event::ManagedWorktreeTransition;
use crate::history_cell::McpInventoryLoadingCell as LoadingCell;
use codex_app_server_protocol::ThreadBackgroundTerminalsListParams;
use codex_app_server_protocol::ThreadBackgroundTerminalsListResponse as ListResponse;

pub(super) fn background_terminals_blocker(
    result: Result<ListResponse, TypedRequestError>,
    target: &AppServerTarget,
    features: &codex_features::Features,
) -> Option<&'static str> {
    match result {
        Ok(response) if response.data.is_empty() => None,
        Err(TypedRequestError::Server { source, .. })
            if matches!(target, AppServerTarget::LocalDaemon { .. })
                && (source.code == -32601
                    || source.code == -32600
                        && source.message.contains("thread/backgroundTerminals/list")
                        && (source.message.contains("unknown variant")
                            || source.message.contains("unknown method"))) =>
        {
            Some(if features.enabled(Feature::DaemonUpdates) {
                "本地 NaiCode 服务无法检查后台终端。请运行 `naicode app-server daemon update`，然后重启 NaiCode。"
            } else {
                "本地 NaiCode 服务无法检查后台终端。请联系管理员进行更新。"
            })
        }
        _ => Some("存在活动的后台终端，无法执行 /cd。"),
    }
}

pub(super) async fn check_background_terminals(
    app_server: &mut AppServerSession,
    target: &AppServerTarget,
    features: &codex_features::Features,
    thread_ids: impl IntoIterator<Item = ThreadId>,
) -> Option<&'static str> {
    for thread_id in thread_ids {
        let request = ClientRequest::ThreadBackgroundTerminalsList {
            request_id: app_server.next_request_id(),
            params: ThreadBackgroundTerminalsListParams {
                thread_id: thread_id.to_string(),
                cursor: None,
                limit: Some(1),
            },
        };
        let result = app_server
            .request_handle()
            .request_typed::<ListResponse>(request)
            .await;
        if let Some(message) = background_terminals_blocker(result, target, features) {
            return Some(message);
        }
    }
    None
}

impl App {
    pub(super) async fn start_managed_worktree(
        &mut self,
        app_server: &mut AppServerSession,
        mode: crate::app_event::ManagedWorktreeMode,
        name: Option<String>,
    ) {
        if self.config.active_project.is_untrusted() {
            self.chat_widget.add_error_message(
                "无法从明确标记为不受信任的来源创建工作树。".to_string(),
            );
        } else if crate::uses_remote_workspace_or_environment(
            &self.app_server_target,
            self.environment_manager.as_ref(),
        ) {
            self.chat_widget.add_error_message(
                "托管工作树仅支持本地会话。".to_string(),
            );
        } else if self
            .primary_thread_id
            .is_none_or(|thread_id| !self.chat_widget.can_change_working_directory(thread_id))
        {
            self.chat_widget.add_error_message(
                "创建工作树需要主会话处于空闲状态且没有排队的输入。"
                    .to_string(),
            );
        } else if self.pending_managed_worktree_creation {
            self.chat_widget
                .add_error_message("已有工作树正在创建中。".to_string());
        } else {
            // These source-only checks must precede allocation. The transition repeats them
            // after the background task, since the session can change while Git is running.
            if self
                .transcript_cells
                .iter()
                .any(|cell| cell.as_any().is::<LoadingCell>())
            {
                return self.working_directory_error("MCP 清单仍在加载中。");
            }
            let Some(thread_id) = self.primary_thread_id else {
                return self.working_directory_error(
                    "创建工作树需要主会话处于空闲状态且没有排队的输入。",
                );
            };
            let agents = self.agent_navigation.ordered_threads();
            let closed_agents: HashSet<_> = agents
                .iter()
                .filter_map(|(id, agent)| agent.is_closed.then_some(*id))
                .collect();
            let active = self.thread_event_channels.iter().any(|(id, channel)| {
                *id != thread_id
                    && !closed_agents.contains(id)
                    && !channel
                        .store
                        .try_lock()
                        .is_ok_and(|store| store.active_turn_id().is_none())
            });
            if active
                || agents
                    .iter()
                    .any(|(id, agent)| *id != thread_id && agent.is_running)
            {
                return self.working_directory_error("无法切换：另一个智能体正在运行。");
            }
            let rollout = self.chat_widget.rollout_path();
            let has_rollout = rollout.as_deref().is_some_and(rollout_path_is_resumable);
            if mode == crate::app_event::ManagedWorktreeMode::Fork
                && !has_rollout
                && (!self.chat_widget.token_usage().is_zero()
                    || self
                        .thread_event_channels
                        .get(&thread_id)
                        .is_some_and(|channel| {
                            channel.store.try_lock().map_or(/*default*/ true, |store| {
                                !store.turns.is_empty() || store.buffer.iter().any(|event| {
                                    matches!(event, ThreadBufferedEvent::Notification(notification)
                                        if matches!(notification.as_ref(),
                                            ServerNotification::TurnStarted(_)
                                            | ServerNotification::TurnCompleted(_)))
                                })
                            })
                        }))
            {
                return self.working_directory_error("对话历史未保存。");
            }
            let mut ids: HashSet<_> = self
                .thread_event_channels
                .keys()
                .copied()
                .filter(|id| !closed_agents.contains(id))
                .collect();
            ids.extend(
                agents
                    .iter()
                    .filter_map(|(id, agent)| (!agent.is_closed).then_some(*id)),
            );
            if let Some(message) = check_background_terminals(
                app_server,
                &self.app_server_target,
                &self.config.features,
                ids,
            )
            .await
            {
                return self.working_directory_error(message);
            }
            let setup = async {
                let source = self
                    .rebuild_config_for_cwd(self.config.cwd.to_path_buf())
                    .await
                    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
                anyhow::ensure!(
                    !source.active_project.is_untrusted(),
                    "无法从明确标记为不受信任的来源创建工作树。"
                );
                let host = crate::legacy_core::config::load_config_toml_with_layer_stack(
                    &self.config.codex_home,
                    /*cwd*/ None,
                    Vec::new(),
                    codex_config::ConfigLoadOptions::default(),
                )
                .await?;
                let settings = codex_worktree::WorktreeSettings::for_cli(
                    &self.config.codex_home,
                    host.config_toml.desktop.as_ref(),
                )?;
                let manager = codex_worktree::WorktreeManager::new(settings);
                anyhow::Ok(manager)
            }
            .await;
            match setup {
                Ok(manager) => {
                    self.pending_managed_worktree_creation = true;
                    let source_cwd = self.config.cwd.clone();
                    let sender = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let create_cwd = source_cwd.to_path_buf();
                        let result = tokio::task::spawn_blocking(move || {
                            manager
                                .create(&codex_worktree::CreateWorktree {
                                    source_cwd: create_cwd,
                                    base: None,
                                })
                                .map(|checkout| (manager, checkout))
                                .map_err(|error| error.to_string())
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("工作树创建任务失败：{error}"))
                        });
                        sender.send(AppEvent::ManagedWorktreeCreated(Box::new(
                            ManagedWorktreeCreated {
                                source_thread_id: thread_id,
                                source_cwd,
                                mode,
                                name,
                                result,
                            },
                        )));
                    });
                }
                Err(error) => self.chat_widget.add_error_message(error.to_string()),
            }
        }
    }

    pub(super) async fn finish_managed_worktree(&mut self, created: ManagedWorktreeCreated) {
        self.pending_managed_worktree_creation = false;
        let (manager, checkout) = match created.result {
            Ok(created) => created,
            Err(error) => return self.working_directory_error(error),
        };
        let can_continue = !self.reconnect.offline
            && !self.chat_widget.has_misalignment_policy_violation()
            && !crate::uses_remote_workspace_or_environment(
                &self.app_server_target,
                self.environment_manager.as_ref(),
            )
            && self.primary_thread_id == Some(created.source_thread_id)
            && !crate::session_resume::cwds_differ(
                self.config.cwd.as_path(),
                created.source_cwd.as_path(),
            )
            && self
                .chat_widget
                .can_change_working_directory(created.source_thread_id);
        if !can_continue {
            return self.retained_worktree_error(
                &checkout,
                "源会话已变化或不可用，无法进入新工作树继续。",
            );
        }
        match self
            .rebuild_config_for_cwd(created.source_cwd.to_path_buf())
            .await
        {
            Ok(config) if !config.active_project.is_untrusted() => {}
            Ok(_) | Err(_) => {
                return self.retained_worktree_error(
                    &checkout,
                    "源配置已变化，无法进入新工作树继续。",
                );
            }
        }
        let config = match self.rebuild_config_for_cwd(checkout.cwd.clone()).await {
            Ok(config) if config.active_project.trust_level.is_some() => config,
            Ok(_) => {
                return self.retained_worktree_error(
                    &checkout,
                    "新工作树未被信任；请在该目录中运行 NaiCode。",
                );
            }
            Err(error) => {
                return self.retained_worktree_error(
                    &checkout,
                    format!("无法加载新工作树的配置：{error}"),
                );
            }
        };
        self.pending_managed_worktree_transition = Some(Box::new(ManagedWorktreeTransition {
            source_thread_id: created.source_thread_id,
            source_cwd: created.source_cwd,
            manager,
            checkout,
            config: Box::new(config),
            mode: created.mode,
            name: created.name,
        }));
    }

    fn retained_worktree_error(
        &mut self,
        checkout: &codex_worktree::ManagedWorktree,
        reason: impl std::fmt::Display,
    ) {
        self.working_directory_error(format!(
            "{reason} 已在 {} 保留检出目录；如不再需要，请在源仓库中运行 `git worktree remove <checkout-path>` 将其移除。",
            checkout.root.display()
        ));
    }
}
