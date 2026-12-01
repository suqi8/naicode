//! Authentication step UI and state transitions used by onboarding.
//!
//! This module owns the auth-step state machine (ChatGPT login/device-code/API
//! key), renders the corresponding UI, and handles auth-scoped keyboard input.
//! It intentionally does not decide onboarding flow completion; the enclosing
//! onboarding screen coordinates step progression.

#![allow(clippy::unwrap_used)]

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::AccountLoginCompletedNotification;
use codex_app_server_protocol::AccountUpdatedNotification;
use codex_app_server_protocol::AuthMode as ApiAuthMode;
use codex_app_server_protocol::CancelLoginAccountParams;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::LoginAccountParams;
use codex_app_server_protocol::LoginAccountResponse;
use codex_login::AuthConfig;
use codex_login::read_openai_api_key_from_env;
use codex_login::run_relay_oauth_login;
use codex_protocol::auth::AuthMode;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Constraint;
use ratatui::layout::Layout;
use ratatui::layout::Rect;
use ratatui::prelude::Widget;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::BorderType;
use ratatui::widgets::Borders;
use ratatui::widgets::Paragraph;
use ratatui::widgets::WidgetRef;
use ratatui::widgets::Wrap;

use codex_protocol::config_types::ForcedLoginMethod;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Instant;
use uuid::Uuid;

use crate::LoginStatus;
use crate::activation_key_guard::ActivationKeyGuard;
use crate::key_hint::KeyBinding;
use crate::key_hint::KeyBindingListExt;
use crate::motion::MotionMode;
use crate::motion::shimmer_text;
use crate::onboarding::bedrock::BedrockState;
use crate::onboarding::gateway::GatewayStep;
use crate::onboarding::gateway::USE_CUSTOM_PROVIDER;
use crate::onboarding::gcp::GcpState;
use crate::onboarding::keys;
use crate::onboarding::onboarding_screen::KeyboardHandler;
use crate::onboarding::onboarding_screen::StepStateProvider;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::mark_buffer_hyperlinks;
use crate::terminal_hyperlinks::visible_lines;
use crate::tui::FrameRequester;

/// Marks buffer cells that have cyan+underlined style as an OSC 8 hyperlink.
///
/// Terminal emulators recognise the OSC 8 escape sequence and treat the entire
/// marked region as a single clickable link, regardless of row wrapping.  This
/// is necessary because ratatui's cell-based rendering emits `MoveTo` at every
/// row boundary, which breaks normal terminal URL detection for long URLs that
/// wrap across multiple rows.
pub(crate) fn mark_url_hyperlink(buf: &mut Buffer, area: Rect, url: &str) {
    crate::terminal_hyperlinks::mark_url_hyperlink(buf, area, url);
}

use super::onboarding_screen::StepState;

mod headless_chatgpt_login;
pub(super) use headless_chatgpt_login::render_device_code_prompt;
mod relay_device_login;
use relay_device_login::RelayDeviceCodeState;
pub(crate) use relay_device_login::copyable_login_link;
pub(crate) use relay_device_login::prefers_device_code_login;

#[derive(Clone)]
pub(crate) enum SignInState {
    PickMode,
    ChatGptContinueInBrowser(ContinueInBrowserState),
    #[allow(dead_code)]
    ChatGptDeviceCode(ContinueWithDeviceCodeState),
    /// naicode：酸奶中转站设备码登录（申请中 / 等待授权 / 失败可重试）。
    RelayDeviceCode(RelayDeviceCodeState),
    ChatGptSuccessMessage,
    ChatGptSuccess,
    ApiKeyEntry(ApiKeyInputState),
    ApiKeyConfigured,
    Bedrock(BedrockState),
    BedrockConfigured,
    Gcp(GcpState),
    GcpConfigured,
    GatewaySelected(String),
    GatewayOAuth {
        provider_id: String,
        url: Option<String>,
    },
    GatewayOAuthFailed {
        provider_id: String,
        message: String,
    },
    GatewayConfigured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignInOption {
    ChatGpt,
    /// naicode：上游的 ChatGPT 设备码登录，登录页不展示；中转站设备码见 `RelayDeviceCode`。
    #[allow(dead_code)]
    DeviceCode,
    /// naicode：酸奶中转站设备码登录，给远程或无界面的机器用。
    RelayDeviceCode,
    OtherMethods,
    ApiKey,
    Bedrock,
    Gcp,
    Gateway,
}

impl SignInOption {
    fn is_alternative(self) -> bool {
        !matches!(
            self,
            Self::ChatGpt | Self::DeviceCode | Self::RelayDeviceCode | Self::OtherMethods
        )
    }
}

const API_KEY_DISABLED_MESSAGE: &str = "API 密钥登录已被禁用。";
pub(super) fn onboarding_request_id() -> codex_app_server_protocol::RequestId {
    codex_app_server_protocol::RequestId::String(Uuid::new_v4().to_string())
}

pub(super) async fn cancel_login_attempt(
    request_handle: &AppServerRequestHandle,
    login_id: String,
) {
    let _ = request_handle
        .request_typed::<codex_app_server_protocol::CancelLoginAccountResponse>(
            ClientRequest::CancelLoginAccount {
                request_id: onboarding_request_id(),
                params: CancelLoginAccountParams { login_id },
            },
        )
        .await;
}

#[derive(Clone, Default)]
pub(crate) struct ApiKeyInputState {
    value: String,
    prepopulated_from_env: bool,
}

#[derive(Clone)]
/// Used to manage the lifecycle of SpawnedLogin and ensure it gets cleaned up.
pub(crate) struct ContinueInBrowserState {
    pub(super) login_id: String,
    pub(super) auth_url: String,
}

#[derive(Clone)]
pub(crate) struct ContinueWithDeviceCodeState {
    request_id: String,
    login_id: Option<String>,
    verification_url: Option<String>,
    user_code: Option<String>,
}

impl ContinueWithDeviceCodeState {
    pub(crate) fn pending(request_id: String) -> Self {
        Self {
            request_id,
            login_id: None,
            verification_url: None,
            user_code: None,
        }
    }

    pub(crate) fn ready(
        request_id: String,
        login_id: String,
        verification_url: String,
        user_code: String,
    ) -> Self {
        Self {
            request_id,
            login_id: Some(login_id),
            verification_url: Some(verification_url),
            user_code: Some(user_code),
        }
    }

    pub(crate) fn login_id(&self) -> Option<&str> {
        self.login_id.as_deref()
    }

    pub(crate) fn is_showing_copyable_auth(&self) -> bool {
        self.verification_url
            .as_deref()
            .is_some_and(|url| !url.is_empty())
            && self
                .user_code
                .as_deref()
                .is_some_and(|user_code| !user_code.is_empty())
    }
}

impl KeyboardHandler for AuthModeWidget {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        if self
            .activation_key_guard
            .as_mut()
            .is_some_and(|guard| guard.consume(KeyBinding::from_event(key_event), key_event.kind))
            || key_event.kind == KeyEventKind::Release
        {
            return;
        }
        if self.handle_gcp_key_event(&key_event)
            || self.handle_bedrock_key_event(&key_event)
            || self.handle_gateway_key_event(key_event)
        {
            return;
        }
        if self.handle_api_key_entry_key_event(&key_event) {
            return;
        }

        if keys::MOVE_UP.is_pressed(key_event) {
            self.move_highlight(/*delta*/ -1);
            return;
        }
        if keys::MOVE_DOWN.is_pressed(key_event) {
            self.move_highlight(/*delta*/ 1);
            return;
        }
        if key_event.kind != KeyEventKind::Press {
            return;
        }
        if keys::SELECT_FIRST.is_pressed(key_event) {
            self.select_option_by_index(/*index*/ 0, key_event);
            return;
        }
        if keys::SELECT_SECOND.is_pressed(key_event) {
            self.select_option_by_index(/*index*/ 1, key_event);
            return;
        }
        if keys::SELECT_THIRD.is_pressed(key_event) {
            self.select_option_by_index(/*index*/ 2, key_event);
            return;
        }
        if keys::SELECT_FOURTH.is_pressed(key_event) {
            self.select_option_by_index(/*index*/ 3, key_event);
            return;
        }
        if keys::CONFIRM.is_pressed(key_event) {
            let sign_in_state = { (*self.sign_in_state.read().unwrap()).clone() };
            match sign_in_state {
                SignInState::GatewayOAuthFailed { provider_id, .. } => {
                    self.start_gateway_oauth(provider_id)
                }
                SignInState::PickMode => {
                    self.activate_highlighted_mode(key_event);
                }
                SignInState::ChatGptSuccessMessage => {
                    *self.sign_in_state.write().unwrap() = SignInState::ChatGptSuccess;
                }
                SignInState::RelayDeviceCode(state) if state.is_failed() => {
                    self.start_relay_device_login();
                }
                _ => {}
            }
            return;
        }
        if keys::CANCEL.is_pressed(key_event) {
            if matches!(*self.sign_in_state.read().unwrap(), SignInState::PickMode)
                && self.highlighted_mode.is_alternative()
            {
                self.highlighted_mode = SignInOption::OtherMethods;
                self.set_error(/*message*/ None);
            } else {
                self.cancel_active_attempt();
            }
        }
    }

    fn handle_paste(&mut self, pasted: String) {
        if let Some(wizard) = &mut self.gateway {
            if let Some(input) = wizard.active_input_mut() {
                input.paste(&pasted);
                self.request_frame.schedule_frame();
            }
            return;
        }
        let mut state = self.sign_in_state.write().unwrap();
        let input = match &mut *state {
            SignInState::Bedrock(state) => state.active_input_mut(),
            SignInState::Gcp(state) => state.active_input_mut(),
            SignInState::ApiKeyEntry(_) => {
                drop(state);
                let _ = self.handle_api_key_entry_paste(pasted);
                return;
            }
            _ => None,
        };
        if let Some(input) = input {
            input.paste(&pasted);
            self.set_error(/*message*/ None);
            drop(state);
            self.request_frame.schedule_frame();
        }
    }
}

#[allow(dead_code)]
pub(crate) struct AuthModeWidget {
    pub request_frame: FrameRequester,
    pub highlighted_mode: SignInOption,
    pub(super) activation_key_guard: Option<ActivationKeyGuard>,
    pub error: Arc<RwLock<Option<String>>>,
    pub sign_in_state: Arc<RwLock<SignInState>>,
    pub login_status: LoginStatus,
    pub app_server_target: crate::AppServerTarget,
    pub app_server_request_handle: AppServerRequestHandle,
    pub auth_config: AuthConfig,
    pub bedrock_setup_enabled: bool,
    pub gcp_setup_enabled: bool,
    pub gateway_setup_enabled: bool,
    pub(super) gateway: Option<GatewayStep>,
    pub animations_enabled: bool,
    pub animations_suppressed: Cell<bool>,
}

impl AuthModeWidget {
    pub(crate) fn set_animations_suppressed(&self, suppressed: bool) {
        self.animations_suppressed.set(suppressed);
    }

    pub(crate) fn should_suppress_animations(&self) -> bool {
        matches!(
            &*self.sign_in_state.read().unwrap(),
            SignInState::ChatGptContinueInBrowser(_)
                | SignInState::ChatGptDeviceCode(_)
                | SignInState::RelayDeviceCode(_)
        )
    }

    pub(crate) fn cancel_active_attempt(&self) {
        let mut sign_in_state = self.sign_in_state.write().unwrap();
        match &*sign_in_state {
            SignInState::ChatGptContinueInBrowser(state) => {
                // naicode：中转站浏览器登录在本进程内完成，没有 app-server 登录可取消。
                if !state.login_id.is_empty() {
                    let request_handle = self.app_server_request_handle.clone();
                    let login_id = state.login_id.clone();
                    tokio::spawn(async move {
                        cancel_login_attempt(&request_handle, login_id).await;
                    });
                }
            }
            SignInState::ChatGptDeviceCode(state) => {
                if let Some(login_id) = state.login_id().map(str::to_owned) {
                    let request_handle = self.app_server_request_handle.clone();
                    tokio::spawn(async move {
                        cancel_login_attempt(&request_handle, login_id).await;
                    });
                }
            }
            SignInState::RelayDeviceCode(state) => state.abort(),
            _ => return,
        }
        *sign_in_state = SignInState::PickMode;
        drop(sign_in_state);
        self.set_error(/*message*/ None);
        self.request_frame.schedule_frame();
    }

    pub(super) fn set_error(&self, message: Option<String>) {
        *self.error.write().unwrap() = message;
    }

    fn error_message(&self) -> Option<String> {
        self.error.read().unwrap().clone()
    }

    /// Returns whether the auth flow is currently accepting text input.
    pub(crate) fn is_text_entry_active(&self) -> bool {
        if let Some(wizard) = &self.gateway {
            return wizard.is_text_entry_active();
        }
        self.sign_in_state.read().is_ok_and(|guard| match &*guard {
            SignInState::ApiKeyEntry(_) => true,
            SignInState::Bedrock(state) => state.is_text_entry_active(),
            SignInState::Gcp(state) => state.is_text_entry_active(),
            _ => false,
        })
    }

    /// Returns whether printable quit shortcuts must be treated as text input.
    ///
    /// OpenAI API-key entry keeps its existing empty-field quit behavior, while
    /// Cloud setup fields accept printable input from their first character.
    pub(crate) fn should_suppress_printable_quit(&self) -> bool {
        if let Some(wizard) = &self.gateway {
            return wizard.is_text_entry_active();
        }
        self.sign_in_state.read().is_ok_and(|guard| match &*guard {
            SignInState::ApiKeyEntry(state) => !state.value.is_empty(),
            SignInState::Bedrock(state) => state.is_text_entry_active(),
            SignInState::Gcp(state) => state.is_text_entry_active(),
            _ => false,
        })
    }

    fn confirm_binding(&self) -> KeyBinding {
        keys::CONFIRM[0]
    }

    fn cancel_binding(&self) -> KeyBinding {
        keys::CANCEL[0]
    }

    fn is_api_login_allowed(&self) -> bool {
        self.auth_config
            .is_login_method_allowed(ForcedLoginMethod::Api)
    }

    fn is_chatgpt_login_allowed(&self) -> bool {
        self.auth_config
            .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
    }

    /// Whether the "other methods" entry needs a submenu beyond the relay API key.
    fn has_alternative_providers(&self) -> bool {
        self.bedrock_setup_enabled || self.gcp_setup_enabled || self.gateway_setup_enabled
    }

    fn displayed_sign_in_options(&self) -> Vec<SignInOption> {
        if self.highlighted_mode.is_alternative() {
            let mut options = vec![SignInOption::ApiKey];
            if self.bedrock_setup_enabled {
                options.push(SignInOption::Bedrock);
            }
            if self.gcp_setup_enabled {
                options.push(SignInOption::Gcp);
            }
            if self.gateway_setup_enabled {
                options.push(SignInOption::Gateway);
            }
            return options;
        }
        // naicode：主列表为「浏览器登录中转站」「中转站设备码」「其他方式（中转站 API 密钥等）」；
        // 上游的 ChatGPT 设备码与中转站无关，不展示。
        let mut options = vec![SignInOption::ChatGpt];
        if self.is_chatgpt_login_allowed() {
            options.push(SignInOption::RelayDeviceCode);
        }
        if self.is_api_login_allowed() {
            options.push(SignInOption::OtherMethods);
        }
        options
    }

    fn move_highlight(&mut self, delta: isize) {
        if !matches!(*self.sign_in_state.read().unwrap(), SignInState::PickMode) {
            return;
        }
        let mut options = self.displayed_sign_in_options();
        if !self.is_chatgpt_login_allowed() {
            options.retain(|option| *option != SignInOption::ChatGpt);
        }
        if options.is_empty() {
            return;
        }

        let current_index = options
            .iter()
            .position(|option| *option == self.highlighted_mode)
            .unwrap_or(0);
        let next_index =
            (current_index as isize + delta).rem_euclid(options.len() as isize) as usize;
        self.highlighted_mode = options[next_index];
    }

    fn select_option_by_index(&mut self, index: usize, key_event: KeyEvent) {
        if !matches!(*self.sign_in_state.read().unwrap(), SignInState::PickMode) {
            return;
        }
        let options = self.displayed_sign_in_options();
        if let Some(option) = options.get(index).copied()
            && (option != SignInOption::ChatGpt || self.is_chatgpt_login_allowed())
        {
            self.highlighted_mode = option;
            self.activate_highlighted_mode(key_event);
        }
    }

    fn activate_highlighted_mode(&mut self, key_event: KeyEvent) {
        let option = self.highlighted_mode;
        if option == SignInOption::OtherMethods || option.is_alternative() {
            self.guard_activation(key_event);
        }
        self.handle_sign_in_option(option);
    }

    pub(super) fn guard_activation(&mut self, key_event: KeyEvent) {
        // Enter and printable shortcuts can repeat as plain presses without a release.
        self.activation_key_guard = Some(ActivationKeyGuard::new_at(
            KeyBinding::from_event(key_event),
            Instant::now(),
            /*reported_repeats_only*/ false,
        ));
    }

    fn handle_sign_in_option(&mut self, option: SignInOption) {
        match option {
            SignInOption::OtherMethods => {
                if self.has_alternative_providers() {
                    self.highlighted_mode = SignInOption::ApiKey;
                    self.set_error(/*message*/ None);
                } else {
                    // naicode：没有其他提供方时，直接进入中转站 API 密钥输入。
                    self.start_api_key_entry();
                }
            }
            SignInOption::ChatGpt => {
                if self.is_chatgpt_login_allowed() {
                    self.start_chatgpt_login();
                }
            }
            SignInOption::DeviceCode => {
                if self.is_chatgpt_login_allowed() {
                    self.start_device_code_login();
                }
            }
            SignInOption::RelayDeviceCode => {
                if self.is_chatgpt_login_allowed() {
                    self.start_relay_device_login();
                }
            }
            SignInOption::ApiKey => {
                if self.is_api_login_allowed() {
                    self.start_api_key_entry();
                } else {
                    self.disallow_api_login();
                }
            }
            SignInOption::Bedrock => {
                if self.bedrock_setup_enabled && self.is_api_login_allowed() {
                    self.start_bedrock_discovery();
                } else if !self.is_api_login_allowed() {
                    self.disallow_api_login();
                }
            }
            SignInOption::Gcp => {
                if self.gcp_setup_enabled && self.is_api_login_allowed() {
                    *self.sign_in_state.write().unwrap() = SignInState::Gcp(GcpState::default());
                    self.set_error(/*message*/ None);
                    self.request_frame.schedule_frame();
                } else if !self.is_api_login_allowed() {
                    self.disallow_api_login();
                }
            }
            SignInOption::Gateway => {
                if self.gateway_setup_enabled && self.is_api_login_allowed() {
                    self.start_gateway_picker();
                } else if !self.is_api_login_allowed() {
                    self.disallow_api_login();
                }
            }
        }
    }

    fn disallow_api_login(&mut self) {
        self.highlighted_mode = SignInOption::ChatGpt;
        self.set_error(Some(API_KEY_DISABLED_MESSAGE.to_string()));
        *self.sign_in_state.write().unwrap() = SignInState::PickMode;
        self.request_frame.schedule_frame();
    }

    fn render_pick_mode(&self, area: Rect, buf: &mut Buffer) {
        let mut lines: Vec<Line> = if self.highlighted_mode.is_alternative() {
            vec!["  其他登录方式".into(), "".into()]
        } else if self.has_alternative_providers() {
            vec!["  选择你想如何使用 NaiCode。".into(), "".into()]
        } else {
            vec![
                Line::from(vec![
                    "  ".into(),
                    "通过浏览器登录酸奶中转站即可开始使用 NaiCode".into(),
                ]),
                Line::from(vec![
                    "  ".into(),
                    "也可直接填入中转站的 API 密钥（sk-）".into(),
                ]),
                "".into(),
            ]
        };

        let options_start = lines.len();
        let mut compact_options = Vec::new();
        let mut create_mode_item = |idx: usize,
                                    selected_mode: SignInOption,
                                    text: &str,
                                    description: &str|
         -> Vec<Line<'static>> {
            let is_selected = self.highlighted_mode == selected_mode;
            let caret = if is_selected { ">" } else { " " };

            let line1 = if is_selected {
                Line::from(vec![
                    format!("{caret} {index}. ", index = idx + 1).cyan().dim(),
                    text.to_string().cyan(),
                ])
            } else {
                format!("  {index}. {text}", index = idx + 1).into()
            };

            let line2 = if is_selected {
                Line::from(format!("     {description}"))
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::DIM)
            } else {
                Line::from(format!("     {description}"))
                    .style(Style::default().add_modifier(Modifier::DIM))
            };

            compact_options.push(line1.clone());
            vec![line1, line2]
        };

        let chatgpt_description = if !self.is_chatgpt_login_allowed() {
            "浏览器登录已被禁用"
        } else {
            "在已登录的浏览器里点「同意」即可授权"
        };
        let device_code_description = "使用一次性代码从另一台设备登录";

        for (idx, option) in self.displayed_sign_in_options().into_iter().enumerate() {
            match option {
                SignInOption::OtherMethods => {
                    let (text, description) = if self.has_alternative_providers() {
                        ("其他登录方式", "填入中转站 API 密钥，或使用其他模型提供方")
                    } else {
                        (
                            "填入中转站 API 密钥",
                            "使用酸奶中转站的 API 密钥（sk-）登录",
                        )
                    };
                    lines.extend(create_mode_item(idx, option, text, description));
                }
                SignInOption::ChatGpt => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "通过浏览器登录酸奶中转站",
                        chatgpt_description,
                    ));
                }
                SignInOption::DeviceCode => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "使用设备代码登录",
                        device_code_description,
                    ));
                }
                SignInOption::RelayDeviceCode => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "使用设备码登录",
                        "适合远程或无界面的机器：在另一台设备上打开链接授权",
                    ));
                }
                SignInOption::ApiKey => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "填入中转站 API 密钥",
                        "使用酸奶中转站的 API 密钥（sk-），按实际用量计费",
                    ));
                }
                SignInOption::Bedrock => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "使用 Amazon Bedrock",
                        "使用你的 AWS 凭据连接",
                    ));
                }
                SignInOption::Gcp => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        "使用 Google Cloud Vertex AI",
                        "使用你的 Google Cloud 凭据连接",
                    ));
                }
                SignInOption::Gateway => {
                    lines.extend(create_mode_item(
                        idx,
                        option,
                        USE_CUSTOM_PROVIDER,
                        "选择已保存的配置，或新建一个",
                    ));
                }
            }
            lines.push("".into());
        }

        let options_end = lines.len();
        if !self.is_api_login_allowed() {
            lines.push(
                "  此工作区已禁用 API 密钥登录。请通过浏览器登录酸奶中转站以继续。"
                    .dim()
                    .into(),
            );
            lines.push("".into());
        }
        lines.push(Line::from(vec![
            "  按 ".dim(),
            self.confirm_binding().into(),
            " 继续".dim(),
        ]));
        if self.highlighted_mode.is_alternative() {
            lines.push(Line::from(vec![
                "  按 ".dim(),
                self.cancel_binding().into(),
                " 返回".dim(),
            ]));
        }
        if let Some(err) = self.error_message() {
            lines.push("".into());
            lines.push(err.red().into());
        }

        // Keep the options and confirmation hint visible in short terminals.
        if Paragraph::new(lines.clone())
            .wrap(Wrap { trim: false })
            .line_count(area.width)
            > usize::from(area.height)
        {
            lines.splice(options_start..options_end, compact_options);
        }
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(area, buf);
    }

    fn render_continue_in_browser(
        &self,
        area: Rect,
        buf: &mut Buffer,
        state: &ContinueInBrowserState,
    ) {
        let mut spans = vec!["  ".into()];
        if self.animations_enabled && !self.animations_suppressed.get() {
            // Schedule a follow-up frame to keep the shimmer animation going.
            self.request_frame
                .schedule_frame_in(std::time::Duration::from_millis(100));
            spans.extend(shimmer_text("请在浏览器中完成登录", MotionMode::Animated));
        } else {
            spans.push("请在浏览器中完成登录".into());
        }
        let mut lines = vec![spans.into(), "".into()];

        let auth_url = if !state.auth_url.is_empty() {
            lines.push(Line::from(vec![
                "  如果链接没有自动打开，请按 ".into(),
                keys::COPY_LINK[0].into(),
                " 复制：".into(),
            ]));
            if let Some(message) = self.error_message() {
                lines.push(format!("  {message}").dim().into());
            }
            lines.push("".into());
            lines.push(Line::from(vec![
                "  ".into(),
                state.auth_url.as_str().cyan().underlined(),
            ]));
            lines.push("".into());
            // The relay callback listens on this machine's loopback, so remote shells use a device code.
            lines.push(Line::from(vec![
                "  在远程或无界面的机器上？请按 ".into(),
                self.cancel_binding().into(),
                " 返回，改用".into(),
                "设备码登录".cyan(),
                "。".into(),
            ]));
            lines.push("".into());
            Some(state.auth_url.clone())
        } else {
            None
        };

        lines.push(Line::from(vec![
            "  按 ".dim(),
            self.cancel_binding().into(),
            " 取消".dim(),
        ]));
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(area, buf);

        // Wrap cyan+underlined URL cells with OSC 8 so the terminal treats
        // the entire region as a single clickable hyperlink.
        if let Some(url) = &auth_url {
            mark_url_hyperlink(buf, area, url);
        }
    }

    fn render_chatgpt_success_message(&self, area: Rect, buf: &mut Buffer) {
        let mut docs_line = HyperlinkLine::new(Line::from("  权限与审批说明请参阅 ").dim());
        docs_line.push_span(
            "NaiCode 文档".underlined(),
            Some("https://developers.openai.com/codex/security"),
        );

        let lines = vec![
            HyperlinkLine::new("✓ 已登录酸奶中转站".fg(Color::Green).into()),
            "".into(),
            "  由你掌控".into(),
            docs_line,
            "".into(),
            "  NaiCode 可能会出错".into(),
            HyperlinkLine::new("  请检查它编写的代码和运行的命令".dim().into()),
            "".into(),
            "  由酸奶中转站提供模型服务".into(),
            "".into(),
            HyperlinkLine::new(Line::from(vec![
                "  按 ".fg(Color::Cyan),
                self.confirm_binding().into(),
                " 继续".fg(Color::Cyan),
            ])),
        ];

        Paragraph::new(visible_lines(lines.clone()))
            .wrap(Wrap { trim: false })
            .render(area, buf);
        mark_buffer_hyperlinks(buf, area, &lines, /*scroll_rows*/ 0);
    }

    fn render_chatgpt_success(&self, area: Rect, buf: &mut Buffer) {
        let lines = vec!["✓ 已登录酸奶中转站".fg(Color::Green).into()];

        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(area, buf);
    }

    fn render_api_key_configured(&self, area: Rect, buf: &mut Buffer) {
        let lines = vec![
            "✓ API 密钥已配置".fg(Color::Green).into(),
            "".into(),
            "  NaiCode 将使用你的中转站 API 密钥，按实际用量计费。".into(),
        ];

        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(area, buf);
    }

    fn render_api_key_entry(&self, area: Rect, buf: &mut Buffer, state: &ApiKeyInputState) {
        let [intro_area, input_area, footer_area] = Layout::vertical([
            Constraint::Min(4),
            Constraint::Length(3),
            Constraint::Min(2),
        ])
        .areas(area);

        let mut intro_lines: Vec<Line> = vec![
            Line::from(vec!["> ".into(), "填入酸奶中转站的 API 密钥（sk-）".bold()]),
            "".into(),
            "  在下方粘贴或输入你的中转站 API 密钥。".into(),
            "".into(),
        ];
        if state.prepopulated_from_env {
            intro_lines.push("  检测到 OPENAI_API_KEY 环境变量。".into());
            intro_lines.push("  如果你想使用其他账户，请粘贴另一个密钥。".dim().into());
            intro_lines.push("".into());
        }
        Paragraph::new(intro_lines)
            .wrap(Wrap { trim: false })
            .render(intro_area, buf);

        let content_line: Line = if state.value.is_empty() {
            vec!["粘贴或输入你的 API 密钥".dim()].into()
        } else {
            Line::from(state.value.clone())
        };
        Paragraph::new(content_line)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title("API 密钥")
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(Color::Cyan)),
            )
            .render(input_area, buf);

        let mut footer_lines: Vec<Line> = vec![
            Line::from(vec![
                "  按 ".dim(),
                self.confirm_binding().into(),
                " 保存".dim(),
            ]),
            Line::from(vec![
                "  按 ".dim(),
                self.cancel_binding().into(),
                " 返回".dim(),
            ]),
        ];
        if let Some(error) = self.error_message() {
            footer_lines.push("".into());
            footer_lines.push(error.red().into());
        }
        Paragraph::new(footer_lines)
            .wrap(Wrap { trim: false })
            .render(footer_area, buf);
    }

    fn handle_api_key_entry_key_event(&mut self, key_event: &KeyEvent) -> bool {
        let mut should_save: Option<String> = None;
        let mut should_request_frame = false;

        {
            let mut guard = self.sign_in_state.write().unwrap();
            if let SignInState::ApiKeyEntry(state) = &mut *guard {
                if keys::CANCEL.is_pressed(*key_event) {
                    *guard = SignInState::PickMode;
                    self.set_error(/*message*/ None);
                    should_request_frame = true;
                } else if key_event.kind == KeyEventKind::Press
                    && keys::CONFIRM.is_pressed(*key_event)
                {
                    let trimmed = state.value.trim().to_string();
                    if trimmed.is_empty() {
                        self.set_error(Some("API 密钥不能为空".to_string()));
                        should_request_frame = true;
                    } else {
                        should_save = Some(trimmed);
                    }
                } else {
                    match key_event.code {
                        KeyCode::Backspace => {
                            if state.prepopulated_from_env {
                                state.value.clear();
                                state.prepopulated_from_env = false;
                            } else {
                                state.value.pop();
                            }
                            self.set_error(/*message*/ None);
                            should_request_frame = true;
                        }
                        KeyCode::Char(c)
                            if key_event.kind == KeyEventKind::Press
                                && !key_event.modifiers.contains(KeyModifiers::SUPER)
                                && !key_event.modifiers.contains(KeyModifiers::CONTROL)
                                && !key_event.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            if state.prepopulated_from_env {
                                state.value.clear();
                                state.prepopulated_from_env = false;
                            }
                            state.value.push(c);
                            self.set_error(/*message*/ None);
                            should_request_frame = true;
                        }
                        _ => {}
                    }
                }
                // handled; let guard drop before potential save
            } else {
                return false;
            }
        }

        if let Some(api_key) = should_save {
            self.save_api_key(api_key);
        } else if should_request_frame {
            self.request_frame.schedule_frame();
        }
        true
    }

    fn handle_api_key_entry_paste(&mut self, pasted: String) -> bool {
        let trimmed = pasted.trim();
        if trimmed.is_empty() {
            return false;
        }

        let mut guard = self.sign_in_state.write().unwrap();
        if let SignInState::ApiKeyEntry(state) = &mut *guard {
            if state.prepopulated_from_env {
                state.value = trimmed.to_string();
                state.prepopulated_from_env = false;
            } else {
                state.value.push_str(trimmed);
            }
            self.set_error(/*message*/ None);
        } else {
            return false;
        }

        drop(guard);
        self.request_frame.schedule_frame();
        true
    }

    pub(super) fn start_api_key_entry(&mut self) {
        if !self.is_api_login_allowed() {
            self.disallow_api_login();
            return;
        }
        self.set_error(/*message*/ None);
        let prefill_from_env = read_openai_api_key_from_env();
        let mut guard = self.sign_in_state.write().unwrap();
        match &mut *guard {
            SignInState::ApiKeyEntry(state) => {
                if state.value.is_empty() {
                    if let Some(prefill) = prefill_from_env {
                        state.value = prefill;
                        state.prepopulated_from_env = true;
                    } else {
                        state.prepopulated_from_env = false;
                    }
                }
            }
            _ => {
                *guard = SignInState::ApiKeyEntry(ApiKeyInputState {
                    value: prefill_from_env.clone().unwrap_or_default(),
                    prepopulated_from_env: prefill_from_env.is_some(),
                });
            }
        }
        drop(guard);
        self.request_frame.schedule_frame();
    }

    fn save_api_key(&mut self, api_key: String) {
        if !self.is_api_login_allowed() {
            self.disallow_api_login();
            return;
        }
        self.set_error(/*message*/ None);
        let request_handle = self.app_server_request_handle.clone();
        let sign_in_state = self.sign_in_state.clone();
        let error = self.error.clone();
        let request_frame = self.request_frame.clone();
        tokio::spawn(async move {
            match request_handle
                .request_typed::<LoginAccountResponse>(ClientRequest::LoginAccount {
                    request_id: onboarding_request_id(),
                    params: LoginAccountParams::ApiKey {
                        api_key: api_key.clone(),
                    },
                })
                .await
            {
                Ok(LoginAccountResponse::ApiKey {}) => {
                    *error.write().unwrap() = None;
                    *sign_in_state.write().unwrap() = SignInState::ApiKeyConfigured;
                }
                Ok(other) => {
                    *error.write().unwrap() =
                        Some(format!("意外的 account/login/start 响应：{other:?}"));
                    *sign_in_state.write().unwrap() = SignInState::ApiKeyEntry(ApiKeyInputState {
                        value: api_key,
                        prepopulated_from_env: false,
                    });
                }
                Err(err) => {
                    *error.write().unwrap() = Some(format!("保存 API 密钥失败：{err}"));
                    *sign_in_state.write().unwrap() = SignInState::ApiKeyEntry(ApiKeyInputState {
                        value: api_key,
                        prepopulated_from_env: false,
                    });
                }
            }
            request_frame.schedule_frame();
        });
        self.request_frame.schedule_frame();
    }

    fn handle_existing_chatgpt_login(&mut self) -> bool {
        if matches!(
            self.login_status,
            LoginStatus::AuthMode(auth_mode) if auth_mode.has_chatgpt_account()
        ) {
            *self.sign_in_state.write().unwrap() = SignInState::ChatGptSuccess;
            self.request_frame.schedule_frame();
            true
        } else {
            false
        }
    }

    /// naicode：发起酸奶中转站的浏览器 OAuth 登录，并保持 UI 状态与流程一致。
    ///
    /// 走的是与 `naicode login` 子命令相同的 relay OAuth：起本地回环 → 打开
    /// 中转站授权页（用户在已登录的浏览器里点「同意」）→ 换取凭据并写入
    /// auth.json。登录成功后，onboarding 之后会重载配置，凭据即刻生效。
    pub(super) fn start_chatgpt_login(&mut self) {
        // 已经登录则直接进入成功态，不重复发起。
        if self.handle_existing_chatgpt_login() {
            return;
        }

        self.set_error(/*message*/ None);
        let sign_in_state = self.sign_in_state.clone();
        let error = self.error.clone();
        let request_frame = self.request_frame.clone();
        let codex_home = self.auth_config.codex_home.clone();
        let store_mode = self.auth_config.auth_credentials_store_mode;
        let keyring = self.auth_config.keyring_backend_kind;

        tokio::task::spawn_blocking(move || {
            // on_url 在阻塞等待回调之前同步触发：拿到授权 URL 就切到
            // 「在浏览器里继续」态，让用户看到可点击、可复制的链接。
            let mut attempt_url = None;
            let result = run_relay_oauth_login(&codex_home, store_mode, keyring, |url: &str| {
                attempt_url = Some(url.to_string());
                *sign_in_state.write().unwrap() =
                    SignInState::ChatGptContinueInBrowser(ContinueInBrowserState {
                        login_id: String::new(),
                        auth_url: url.to_string(),
                    });
                request_frame.schedule_frame();
            });

            // 用户取消或重新发起后，过期的尝试不能覆盖当前界面。
            let mut state = sign_in_state.write().unwrap();
            let is_current_attempt = match attempt_url.as_deref() {
                Some(url) => matches!(
                    &*state,
                    SignInState::ChatGptContinueInBrowser(current) if current.auth_url == url
                ),
                None => matches!(&*state, SignInState::PickMode),
            };
            if !is_current_attempt {
                return;
            }
            let message = match result {
                Ok(_summary) => {
                    *state = SignInState::ChatGptSuccess;
                    None
                }
                Err(err) => {
                    *state = SignInState::PickMode;
                    Some(format!("登录失败：{err}"))
                }
            };
            drop(state);
            *error.write().unwrap() = message;
            request_frame.schedule_frame();
        });
    }

    fn start_device_code_login(&mut self) {
        if self.handle_existing_chatgpt_login() {
            return;
        }

        self.set_error(/*message*/ None);
        headless_chatgpt_login::start_headless_chatgpt_login(self);
    }

    pub(crate) fn on_account_login_completed(
        &mut self,
        notification: AccountLoginCompletedNotification,
    ) {
        let Some(login_id) = notification.login_id else {
            return;
        };
        let guard = self.sign_in_state.read().unwrap();
        let is_matching_login = matches!(
            &*guard,
            SignInState::ChatGptContinueInBrowser(state) if state.login_id == login_id
        ) || matches!(
            &*guard,
            SignInState::ChatGptDeviceCode(state) if state.login_id() == Some(login_id.as_str())
        );
        drop(guard);
        if !is_matching_login {
            return;
        }

        if notification.success {
            self.set_error(/*message*/ None);
            *self.sign_in_state.write().unwrap() = SignInState::ChatGptSuccessMessage;
        } else {
            self.set_error(notification.error);
            *self.sign_in_state.write().unwrap() = SignInState::PickMode;
        }
        self.request_frame.schedule_frame();
    }

    pub(crate) fn on_account_updated(&mut self, notification: AccountUpdatedNotification) {
        self.login_status = notification
            .auth_mode
            .map(|auth_mode| {
                LoginStatus::AuthMode(match auth_mode {
                    ApiAuthMode::ApiKey => AuthMode::ApiKey,
                    ApiAuthMode::Chatgpt => AuthMode::Chatgpt,
                    ApiAuthMode::ChatgptAuthTokens => AuthMode::ChatgptAuthTokens,
                    ApiAuthMode::Headers => AuthMode::Headers,
                    ApiAuthMode::AgentIdentity => AuthMode::AgentIdentity,
                    ApiAuthMode::PersonalAccessToken => AuthMode::PersonalAccessToken,
                    ApiAuthMode::BedrockApiKey => AuthMode::BedrockApiKey,
                    ApiAuthMode::BedrockAccessKeys => AuthMode::BedrockAccessKeys,
                    ApiAuthMode::RelayOAuthTokens => AuthMode::RelayOAuthTokens,
                })
            })
            .unwrap_or(LoginStatus::NotAuthenticated);
    }
}

impl StepStateProvider for AuthModeWidget {
    fn get_step_state(&self) -> StepState {
        let sign_in_state = self.sign_in_state.read().unwrap();
        match &*sign_in_state {
            SignInState::PickMode
            | SignInState::ApiKeyEntry(_)
            | SignInState::ChatGptContinueInBrowser(_)
            | SignInState::ChatGptDeviceCode(_)
            | SignInState::RelayDeviceCode(_)
            | SignInState::ChatGptSuccessMessage
            | SignInState::Bedrock(_)
            | SignInState::Gcp(_)
            | SignInState::GatewayOAuth { .. }
            | SignInState::GatewayOAuthFailed { .. } => StepState::InProgress,
            SignInState::ChatGptSuccess
            | SignInState::ApiKeyConfigured
            | SignInState::BedrockConfigured
            | SignInState::GcpConfigured
            | SignInState::GatewaySelected(_)
            | SignInState::GatewayConfigured => StepState::Complete,
        }
    }
}

impl WidgetRef for AuthModeWidget {
    fn render_ref(&self, area: Rect, buf: &mut Buffer) {
        if let Some(wizard) = &self.gateway {
            wizard.render(area, buf);
            return;
        }
        let sign_in_state = self.sign_in_state.read().unwrap();
        match &*sign_in_state {
            SignInState::PickMode => {
                self.render_pick_mode(area, buf);
            }
            SignInState::ChatGptContinueInBrowser(state) => {
                self.render_continue_in_browser(area, buf, state);
            }
            SignInState::ChatGptDeviceCode(state) => {
                headless_chatgpt_login::render_device_code_login(self, area, buf, state);
            }
            SignInState::RelayDeviceCode(state) => {
                relay_device_login::render_relay_device_login(self, area, buf, state);
            }
            SignInState::ChatGptSuccessMessage => {
                self.render_chatgpt_success_message(area, buf);
            }
            SignInState::ChatGptSuccess => {
                self.render_chatgpt_success(area, buf);
            }
            SignInState::ApiKeyEntry(state) => {
                self.render_api_key_entry(area, buf, state);
            }
            SignInState::ApiKeyConfigured => {
                self.render_api_key_configured(area, buf);
            }
            SignInState::Bedrock(state) => {
                state.render(area, buf, self.error_message());
            }
            SignInState::Gcp(state) => {
                state.render(area, buf, self.error_message());
            }
            SignInState::GatewayOAuth { url, .. } => {
                let title = if url.is_some() {
                    "请在浏览器中完成网关登录。"
                } else {
                    "正在启动网关登录…"
                };
                let mut lines = vec![Line::from(title.bold())];
                if let Some(url) = url {
                    lines.push(Line::from(url.clone().cyan().underlined()));
                }
                lines.push(Line::from("按 Ctrl+C 退出。".dim()));
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .render(area, buf);
                if let Some(url) = url {
                    mark_url_hyperlink(buf, area, url);
                }
            }
            SignInState::GatewayOAuthFailed { message, .. } => {
                Paragraph::new(vec![
                    Line::from(message.clone().red()),
                    Line::from("按 Enter 重试，或按 Ctrl+C 退出。".dim()),
                ])
                .wrap(Wrap { trim: false })
                .render(area, buf);
            }
            SignInState::GatewaySelected(_) | SignInState::GatewayConfigured => {
                Paragraph::new("✓ 已配置自定义提供方".green())
                    .wrap(Wrap { trim: false })
                    .render(area, buf);
            }
            SignInState::GcpConfigured => {
                Paragraph::new("✓ 已配置 Google Cloud Vertex AI".green())
                    .wrap(Wrap { trim: false })
                    .render(area, buf);
            }
            SignInState::BedrockConfigured => {
                Paragraph::new("✓ 已配置 Amazon Bedrock".green())
                    .wrap(Wrap { trim: false })
                    .render(area, buf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_core::config::ConfigBuilder;
    use codex_app_server_client::AppServerRequestHandle;
    use codex_app_server_client::DEFAULT_IN_PROCESS_CHANNEL_CAPACITY;
    use codex_app_server_client::InProcessAppServerClient;
    use codex_app_server_client::InProcessClientStartArgs;
    use codex_arg0::Arg0DispatchPaths;
    use codex_config::CloudConfigBundleLoader;
    use codex_config::LoaderOverrides;
    use codex_features::Feature;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use tempfile::TempDir;

    const PRODUCTION_LENGTH_AUTH_URL: &str = concat!(
        "https://auth.openai.com/oauth/authorize?",
        "response_type=code&",
        "client_id=app_EMoamEEZ73f0CkXaXp7hrann&",
        "redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&",
        "scope=openid%20profile%20email%20offline_access%20",
        "api.connectors.read%20api.connectors.invoke&",
        "code_challenge=1YM3Z8QbrLbdt9C3eX3j7UQ4GmFRmKz4OeVYwD6s5xA&",
        "code_challenge_method=S256&",
        "id_token_add_organizations=true&",
        "codex_cli_simplified_flow=true&",
        "state=8cHjQ4nVx2Yp7Lm9Rk3Wf6Ta1Bs5Du0Ei4Go7Nz2PqM&",
        "originator=codex_cli_rs"
    );

    pub(super) async fn widget_forced_chatgpt() -> (AuthModeWidget, TempDir) {
        let codex_home = TempDir::new().unwrap();
        let codex_home_path = codex_home.path().to_path_buf();
        // Embedded startup can refresh cloud config using the host's workload identity.
        let loader_overrides = LoaderOverrides {
            ignore_managed_requirements: true,
            managed_config_path: Some(codex_home_path.join("managed_config.toml")),
            ..LoaderOverrides::without_managed_config_for_tests()
        };
        let config = ConfigBuilder::default()
            .loader_overrides(loader_overrides.clone())
            .codex_home(codex_home_path)
            .build()
            .await
            .unwrap();
        let mut auth_config = config.auth_config();
        let client = InProcessAppServerClient::start(InProcessClientStartArgs {
            required_human_approval: true,
            arg0_paths: Arg0DispatchPaths::default(),
            config: Arc::new(config),
            cli_overrides: Vec::new(),
            loader_overrides,
            strict_config: false,
            cloud_config_bundle: CloudConfigBundleLoader::default(),
            embedded_network_policy: Default::default(),
            feedback: codex_feedback::CodexFeedback::new(),
            log_db: None,
            state_db: None,
            environment_manager: Arc::new(
                codex_app_server_client::EnvironmentManager::default_for_tests(),
            ),
            config_warnings: Vec::new(),
            session_source: serde_json::from_value(serde_json::json!("cli"))
                .expect("cli session source should deserialize"),
            enable_codex_api_key_env: false,
            client_name: "test".to_string(),
            client_version: "test".to_string(),
            experimental_api: true,
            mcp_server_openai_form_elicitation: false,
            opt_out_notification_methods: Vec::new(),
            channel_capacity: DEFAULT_IN_PROCESS_CHANNEL_CAPACITY,
        })
        .await
        .unwrap();
        auth_config.forced_login_method = Some(ForcedLoginMethod::Chatgpt);
        let widget = AuthModeWidget {
            request_frame: FrameRequester::test_dummy(),
            highlighted_mode: SignInOption::ChatGpt,
            activation_key_guard: None,
            error: Arc::new(RwLock::new(None)),
            sign_in_state: Arc::new(RwLock::new(SignInState::PickMode)),
            login_status: LoginStatus::NotAuthenticated,
            app_server_target: crate::AppServerTarget::Embedded,
            app_server_request_handle: AppServerRequestHandle::InProcess(client.request_handle()),
            auth_config,
            bedrock_setup_enabled: false,
            gcp_setup_enabled: false,
            gateway_setup_enabled: false,
            gateway: None,
            animations_enabled: true,
            animations_suppressed: std::cell::Cell::new(false),
        };
        (widget, codex_home)
    }

    #[tokio::test]
    async fn api_key_entry_snapshots() {
        let (mut widget, _tmp) = widget_forced_chatgpt().await;
        widget.auth_config.forced_login_method = None;
        *widget.sign_in_state.write().unwrap() =
            SignInState::ApiKeyEntry(ApiKeyInputState::default());

        for (name, width) in [("api_key_entry", 80), ("api_key_entry_narrow", 40)] {
            let height = 14;
            let area = Rect::new(/*x*/ 0, /*y*/ 0, width, height);
            let mut terminal = crate::custom_terminal::Terminal::with_options(
                crate::test_backend::VT100Backend::new(width, height),
            )
            .expect("terminal");
            terminal.set_viewport_area(area);
            terminal
                .draw(|frame| widget.render_ref(area, frame.buffer_mut()))
                .expect("draw");

            insta::assert_snapshot!(name, terminal.backend().to_string());
        }
    }

    #[tokio::test]
    async fn api_key_flow_disabled_when_chatgpt_forced() {
        let (mut widget, _tmp) = widget_forced_chatgpt().await;

        widget.start_api_key_entry();

        assert_eq!(
            widget.error_message().as_deref(),
            Some(API_KEY_DISABLED_MESSAGE)
        );
        assert!(matches!(
            &*widget.sign_in_state.read().unwrap(),
            SignInState::PickMode
        ));
    }

    #[tokio::test]
    async fn bedrock_option_requires_feature_and_api_login_permission() {
        let (mut widget, codex_home) = widget_forced_chatgpt().await;
        widget.auth_config.forced_login_method = None;
        assert_eq!(
            widget.displayed_sign_in_options(),
            vec![
                SignInOption::ChatGpt,
                SignInOption::RelayDeviceCode,
                SignInOption::OtherMethods
            ]
        );

        std::fs::write(
            codex_home.path().join("config.toml"),
            "model_provider = \"openai\"\n[features]\nbedrock_setup_wizard = true\n",
        )
        .unwrap();
        let config = ConfigBuilder::default()
            .codex_home(codex_home.path().to_path_buf())
            .build()
            .await
            .unwrap();
        widget.bedrock_setup_enabled = crate::should_show_provider_setup_wizard(
            widget.login_status,
            /*requires_openai_auth*/ true,
            &config,
            &widget.app_server_target,
            Feature::BedrockSetupWizard,
        );
        widget.handle_key_event(KeyCode::Char('3').into());
        assert_eq!(
            widget.displayed_sign_in_options(),
            vec![SignInOption::ApiKey, SignInOption::Bedrock]
        );
        widget.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        widget.move_highlight(/*delta*/ 1);

        let area = Rect::new(0, 0, 76, 19);
        let mut buffer = Buffer::empty(area);
        widget.render_pick_mode(area, &mut buffer);
        let mut rows = (area.top()..area.bottom())
            .map(|row| visible_row(&buffer, area, row))
            .collect::<Vec<_>>();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        insta::assert_snapshot!(rows.join("\n"), @r###"
          选择你想如何使用 NaiCode。

        > 1. 通过浏览器登录酸奶中转站
             在已登录的浏览器里点「同意」即可授权

          2. 使用设备码登录
             适合远程或无界面的机器：在另一台设备上打开链接授权

          3. 其他登录方式
             填入中转站 API 密钥，或使用其他模型提供方

          按 enter 继续
        "###);

        widget.auth_config.forced_login_method = Some(ForcedLoginMethod::Chatgpt);
        assert_eq!(
            widget.displayed_sign_in_options(),
            vec![SignInOption::ChatGpt, SignInOption::RelayDeviceCode]
        );
    }

    #[tokio::test]
    async fn saving_api_key_is_blocked_when_chatgpt_forced() {
        let (mut widget, _tmp) = widget_forced_chatgpt().await;

        widget.save_api_key("sk-test".to_string());

        assert_eq!(
            widget.error_message().as_deref(),
            Some(API_KEY_DISABLED_MESSAGE)
        );
        assert!(matches!(
            &*widget.sign_in_state.read().unwrap(),
            SignInState::PickMode
        ));
        assert_eq!(widget.login_status, LoginStatus::NotAuthenticated);
    }

    #[tokio::test]
    async fn existing_non_oauth_chatgpt_login_counts_as_signed_in() {
        for auth_mode in [AuthMode::ChatgptAuthTokens, AuthMode::PersonalAccessToken] {
            let (mut widget, _tmp) = widget_forced_chatgpt().await;
            widget.login_status = LoginStatus::AuthMode(auth_mode);

            let handled = widget.handle_existing_chatgpt_login();

            assert_eq!(handled, true);
            assert!(matches!(
                &*widget.sign_in_state.read().unwrap(),
                SignInState::ChatGptSuccess
            ));
        }
    }

    #[tokio::test]
    async fn cancel_active_attempt_resets_browser_login_state() {
        let (widget, _tmp) = widget_forced_chatgpt().await;
        *widget.error.write().unwrap() = Some("still logging in".to_string());
        *widget.sign_in_state.write().unwrap() =
            SignInState::ChatGptContinueInBrowser(ContinueInBrowserState {
                login_id: "login-1".to_string(),
                auth_url: "https://auth.example.com".to_string(),
            });

        widget.cancel_active_attempt();

        assert_eq!(widget.error_message(), None);
        assert!(matches!(
            &*widget.sign_in_state.read().unwrap(),
            SignInState::PickMode
        ));
    }

    #[tokio::test]
    async fn cancel_active_attempt_notifies_device_code_login() {
        let (widget, _tmp) = widget_forced_chatgpt().await;
        *widget.error.write().unwrap() = Some("still logging in".to_string());
        *widget.sign_in_state.write().unwrap() =
            SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
                "request-1".to_string(),
                "login-1".to_string(),
                "https://chatgpt.com/device".to_string(),
                "ABCD-EFGH".to_string(),
            ));

        widget.cancel_active_attempt();

        assert_eq!(widget.error_message(), None);
        assert!(matches!(
            &*widget.sign_in_state.read().unwrap(),
            SignInState::PickMode
        ));
    }

    /// Reads one buffer row as terminal text, skipping the cells covered by wide glyphs.
    fn visible_row(buf: &Buffer, area: Rect, y: u16) -> String {
        let mut row = String::new();
        let mut x = area.left();
        while x < area.right() {
            let symbol = crate::terminal_hyperlinks::strip_osc8(buf[(x, y)].symbol());
            let width = crate::width::display_width(&symbol).max(1);
            x = x.saturating_add(u16::try_from(width).unwrap_or(u16::MAX));
            row.push_str(&symbol);
        }
        row.trim_end().to_string()
    }

    /// Collects all buffer cell symbols that contain the OSC 8 open sequence
    /// for the given URL.  Returns the concatenated "inner" characters.
    fn collect_osc8_chars(buf: &Buffer, area: Rect, url: &str) -> String {
        let open = format!("\x1B]8;;{url}\x07");
        let close = "\x1B]8;;\x07";
        let mut chars = String::new();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let sym = buf[(x, y)].symbol();
                if let Some(rest) = sym.strip_prefix(open.as_str())
                    && let Some(ch) = rest.strip_suffix(close)
                {
                    chars.push_str(ch);
                }
            }
        }
        chars
    }

    #[test]
    fn continue_in_browser_preserves_long_link_and_footer_at_narrow_width() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
        widget.set_animations_suppressed(/*suppressed*/ true);
        *widget.sign_in_state.write().unwrap() =
            SignInState::ChatGptContinueInBrowser(ContinueInBrowserState {
                login_id: "login-1".to_string(),
                auth_url: PRODUCTION_LENGTH_AUTH_URL.to_string(),
            });

        let width = 44;
        let height = 30;
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        widget.render_ref(area, &mut buf);

        let found = collect_osc8_chars(&buf, area, PRODUCTION_LENGTH_AUTH_URL);
        assert_eq!(
            found, PRODUCTION_LENGTH_AUTH_URL,
            "OSC 8 hyperlink should cover the full URL"
        );

        let mut terminal = crate::custom_terminal::Terminal::with_options(
            crate::test_backend::VT100Backend::new(width, height),
        )
        .expect("terminal");
        terminal.set_viewport_area(area);

        terminal
            .draw(|frame| widget.render_ref(area, frame.buffer_mut()))
            .expect("draw");

        let contents = terminal.backend().to_string();
        insta::assert_snapshot!("continue_in_browser_narrow_long_url", contents);
        assert!(contents.contains("在远程或无界面的机器上？"));
        assert!(contents.contains("按 esc 取消"));
    }

    #[test]
    fn chatgpt_success_message_renders_osc8_hyperlinks() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
        let area = Rect::new(0, 0, 80, 12);
        let mut buf = Buffer::empty(area);

        widget.render_chatgpt_success_message(area, &mut buf);

        assert_eq!(
            collect_osc8_chars(&buf, area, "https://developers.openai.com/codex/security"),
            "NaiCode 文档"
        );
        // "  权限与审批说明请参阅 " spans 23 columns; check the ASCII cells around the link.
        assert_eq!(buf[(0, 3)].modifier, Modifier::DIM);
        assert_eq!(
            (23..30).map(|x| buf[(x, 3)].modifier).collect::<Vec<_>>(),
            vec![Modifier::DIM | Modifier::UNDERLINED; 7]
        );

        let visible = (area.top()..area.bottom())
            .map(|y| visible_row(&buf, area, y))
            .collect::<Vec<_>>()
            .join("\n");
        insta::assert_snapshot!(visible, @r###"
        ✓ 已登录酸奶中转站

          由你掌控
          权限与审批说明请参阅 NaiCode 文档

          NaiCode 可能会出错
          请检查它编写的代码和运行的命令

          由酸奶中转站提供模型服务

          按 enter 继续
        "###);
    }

    #[test]
    fn auth_widget_suppresses_animations_when_device_code_is_visible() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
        *widget.sign_in_state.write().unwrap() =
            SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
                "request-1".to_string(),
                "login-1".to_string(),
                "https://chatgpt.com/device".to_string(),
                "ABCD-EFGH".to_string(),
            ));

        assert_eq!(widget.should_suppress_animations(), true);
    }

    #[test]
    fn auth_widget_suppresses_animations_while_requesting_device_code() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
        *widget.sign_in_state.write().unwrap() = SignInState::ChatGptDeviceCode(
            ContinueWithDeviceCodeState::pending("request-1".to_string()),
        );

        assert_eq!(widget.should_suppress_animations(), true);
    }

    #[tokio::test]
    async fn device_code_login_completion_advances_to_success_message() {
        let (mut widget, _tmp) = widget_forced_chatgpt().await;
        *widget.sign_in_state.write().unwrap() =
            SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
                "request-1".to_string(),
                "login-1".to_string(),
                "https://chatgpt.com/device".to_string(),
                "ABCD-EFGH".to_string(),
            ));

        widget.on_account_login_completed(AccountLoginCompletedNotification {
            login_id: Some("login-1".to_string()),
            success: true,
            error: None,
            onboarding_entrypoint: None,
        });

        assert!(matches!(
            &*widget.sign_in_state.read().unwrap(),
            SignInState::ChatGptSuccessMessage
        ));
    }

    #[test]
    fn mark_url_hyperlink_wraps_cyan_underlined_cells() {
        let url = "https://example.com";
        let area = Rect::new(0, 0, 20, 1);
        let mut buf = Buffer::empty(area);

        // Manually write some cyan+underlined characters to simulate a rendered URL.
        for (i, ch) in "example".chars().enumerate() {
            let cell = &mut buf[(i as u16, 0)];
            cell.set_symbol(&ch.to_string());
            cell.fg = Color::Cyan;
            cell.modifier = Modifier::UNDERLINED;
        }
        // Leave a plain cell that should NOT be marked.
        buf[(7, 0)].set_symbol("X");

        mark_url_hyperlink(&mut buf, area, url);

        // Each cyan+underlined cell should now carry the OSC 8 wrapper.
        let found = collect_osc8_chars(&buf, area, url);
        assert_eq!(found, "example");

        // The plain "X" cell should be untouched.
        assert_eq!(buf[(7, 0)].symbol(), "X");
    }

    #[test]
    fn mark_url_hyperlink_sanitizes_control_chars() {
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);

        // One cyan+underlined cell to mark.
        let cell = &mut buf[(0, 0)];
        cell.set_symbol("a");
        cell.fg = Color::Cyan;
        cell.modifier = Modifier::UNDERLINED;

        // URL contains ESC and BEL that could break the OSC 8 sequence.
        let malicious_url = "https://evil.com/\x1B]8;;\x07injected";
        mark_url_hyperlink(&mut buf, area, malicious_url);

        let sym = buf[(0, 0)].symbol().to_string();
        // The sanitized URL retains `]` (printable) but strips ESC and BEL.
        let sanitized = "https://evil.com/]8;;injected";
        assert!(
            sym.contains(sanitized),
            "symbol should contain sanitized URL, got: {sym:?}"
        );
        // The injected close-sequence must not survive: \x1B and \x07 are gone.
        assert!(
            !sym.contains("\x1B]8;;\x07injected"),
            "symbol must not contain raw control chars from URL"
        );
    }
}

#[cfg(test)]
mod activation_key_tests;

#[cfg(test)]
#[path = "gcp_tests.rs"]
mod gcp_tests;

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod gateway_tests;
