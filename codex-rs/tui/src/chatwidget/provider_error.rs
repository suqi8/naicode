//! Provider admission failures keep history readable and drafts recoverable.

use super::*;
use codex_app_server_protocol::ModelProviderError;

impl ChatWidget {
    pub(super) fn provider_error_message(&self, error: &ModelProviderError) -> String {
        let provider_name = |id: &str| {
            self.config
                .model_providers
                .get(id)
                .filter(|provider| !provider.name.trim().is_empty())
                .map(|provider| provider.name.clone())
                .unwrap_or_else(|| id.to_string())
        };
        match error {
            ModelProviderError::ModelProviderMismatch {
                model_provider,
                current_model_provider,
            } => {
                let provider = provider_name(model_provider);
                let current = provider_name(current_model_provider);
                format!(
                    "此对话使用 {provider}，但 Codex 现在使用 {current}，因此此对话为只读。"
                )
            }
            ModelProviderError::ModelProviderNotConfigured { model_provider } => {
                let provider = provider_name(model_provider);
                format!(
                    "此对话使用的模型提供方“{provider}”已不再配置。请恢复该提供方的配置后继续。"
                )
            }
            ModelProviderError::ModelProviderPolicyConflict {
                model_provider,
                required_model_provider,
            } if model_provider != required_model_provider => {
                let provider = provider_name(model_provider);
                let required = provider_name(required_model_provider);
                format!(
                    "此对话使用模型提供方“{provider}”，但你的组织要求使用“{required}”。请联系管理员，或使用指定的提供方开始新对话。"
                )
            }
            ModelProviderError::ModelProviderPolicyConflict { .. } => error.to_string(),
        }
    }

    pub(crate) fn has_provider_error(&self) -> bool {
        self.provider_error.is_some()
    }

    pub(crate) fn show_provider_error(
        &mut self,
        error: ModelProviderError,
        rejected_message_id: Option<&str>,
    ) {
        self.provider_error = Some(error);
        self.blocks_direct_input = true;
        self.input_queue.suppress_queue_autosend = true;
        self.input_queue.recovered_queue = true;
        if let Some(client_id) = rejected_message_id {
            if self.input_queue.user_turn_pending_start
                && self.input_queue.pending_user_message_client_id.as_deref() == Some(client_id)
            {
                self.input_queue.user_turn_pending_start = false;
                if let Some(prompt) = self.safety_buffering_prompt.take() {
                    self.input_queue
                        .queued_user_messages
                        .push_front(QueuedUserMessage {
                            source: self.safety_buffering_source,
                            ..QueuedUserMessage::from(prompt)
                        });
                    self.input_queue
                        .queued_user_message_history_records
                        .push_front(UserMessageHistoryRecord::UserMessageText);
                }
            } else if let Some(index) = self
                .input_queue
                .pending_steers
                .iter()
                .position(|steer| steer.client_id == client_id)
                && let Some(steer) = self.input_queue.pending_steers.remove(index)
            {
                self.input_queue
                    .rejected_steers_queue
                    .push_back(steer.user_message);
                self.input_queue
                    .rejected_steer_sources
                    .push_back(steer.source);
                self.input_queue
                    .rejected_steer_history_records
                    .push_back(steer.history_record);
            }
            self.update_task_running_state();
        }
        self.bottom_pane
            .set_composer_input_enabled(/*enabled*/ false, /*placeholder*/ None);
        self.refresh_pending_input_preview();
        self.request_redraw();
    }
}
