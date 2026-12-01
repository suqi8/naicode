//! Catalog of TUI configuration editors and directly editable preferences shown by `/config`.
//!
//! This module defines the stable grouping, copy, search terms, and displayed values. Rendering
//! and interaction live in later modules so they can consume one ordered catalog.

mod input;
mod render;
mod toggle;
pub(crate) use render::EFFECTS_VIEW_ID;
pub(crate) use render::copy_on_select;
pub(crate) use render::effects;
pub(crate) use render::effects_with_toggle_states;
pub(crate) use render::mouse_scroll_speed;
pub(crate) use render::notification_condition;
pub(crate) use render::reasoning_summary;
pub(crate) use render::resume_directory;
pub(crate) use render::right_click_paste;
pub(crate) use render::session_picker_layout;
pub(crate) use toggle::ConfigPreference;
pub(crate) use toggle::ConfigToggle;

#[cfg(test)]
#[path = "config_panel_tests.rs"]
mod tests;

use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::ListSelectionView;
use crate::key_hint::KeyBinding;
use crate::keymap::ListKeymap;
use codex_config::types::CopyOnSelect;
use codex_config::types::NotificationCondition;
use codex_config::types::Notifications;
use codex_config::types::RightClickPaste;
use codex_config::types::Tui;
use codex_protocol::config_types::ReasoningSummary;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

const RIGHT_CLICK_PASTE_DESCRIPTION: &str =
    "未选中内容时右键粘贴；「自动」跟随平台默认设置，「开」在 macOS 上也会启用";

pub(crate) struct ConfigPanelUpdate {
    pub(crate) tui: Tui,
    pub(crate) keymap: ListKeymap,
    pub(crate) status: ConfigPanelStatus,
    pub(crate) notice: Option<String>,
}

#[derive(Default)]
struct PickerState {
    tab: Option<String>,
    selected: Option<usize>,
    query: Option<String>,
    notice: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigEditor {
    Theme,
    Effects,
    StatusLine,
    TerminalTitle,
    Keyboard,
    ModelProviders,
    ReasoningSummary,
    MouseScrollSpeed,
    SessionPickerLayout,
    ResumeDirectory,
    CopyOnSelect,
    RightClickPaste,
    NotificationCondition,
}

#[derive(Clone, Copy)]
pub(crate) enum ResumeCurrentAvailability {
    Available,
    RequiresCwdOverride,
}

fn reasoning_summary_label(summary: Option<ReasoningSummary>) -> &'static str {
    match summary {
        None => "自动（默认）",
        Some(ReasoningSummary::Auto) => "自动",
        Some(ReasoningSummary::Concise) => "简洁",
        Some(ReasoningSummary::Detailed) => "详细",
        Some(ReasoningSummary::None) => "无",
    }
}

/// Effective state the panel cannot derive from the `Tui` preferences alone.
#[derive(Clone, Copy)]
pub(crate) struct ConfigPanelStatus {
    pub(crate) transcript_mode: crate::transcript_mode::TranscriptMode,
    pub(crate) copy_on_select: bool,
    pub(crate) right_click_paste: Result<bool, &'static str>,
    pub(crate) custom_notification_filters: bool,
    pub(crate) reasoning_summary: Result<Option<ReasoningSummary>, &'static str>,
}

/// State shared by the panel that queued an editor and the event that will open it.
#[derive(Clone, Debug)]
pub(crate) struct ConfigEditorHandoff {
    pub(crate) editor: ConfigEditor,
    pub(crate) activation_key: KeyBinding,
    activation: Arc<Mutex<ConfigEditorActivation>>,
}

#[derive(Debug)]
struct ConfigEditorActivation {
    active: bool,
    last_seen_at: Instant,
}

impl ConfigEditorHandoff {
    pub(crate) fn new(editor: ConfigEditor, activation_key: KeyBinding) -> Self {
        Self {
            editor,
            activation_key,
            activation: Arc::new(Mutex::new(ConfigEditorActivation {
                active: true,
                last_seen_at: Instant::now(),
            })),
        }
    }

    pub(crate) fn mark_activation_seen(&self) {
        self.mark_activation_seen_at(Instant::now());
    }

    fn mark_activation_seen_at(&self, seen_at: Instant) {
        let mut activation = self
            .activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if activation.active {
            activation.last_seen_at = activation.last_seen_at.max(seen_at);
        }
    }

    pub(crate) fn mark_activation_inactive(&self) {
        self.activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active = false;
    }

    pub(crate) fn active_at(&self) -> Option<Instant> {
        let activation = self
            .activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        activation.active.then_some(activation.last_seen_at)
    }
}

impl ConfigEditor {
    fn value(self, tui: &Tui, status: ConfigPanelStatus) -> ConfigSettingValue {
        let label = match self {
            Self::ModelProviders => "选择".to_string(),
            Self::ReasoningSummary => match status.reasoning_summary {
                Ok(summary) => reasoning_summary_label(summary).into(),
                Err(reason) => return ConfigSettingValue::Unavailable { reason },
            },
            Self::Theme => tui.theme.clone().unwrap_or_else(|| "自动".to_string()),
            Self::MouseScrollSpeed => format!("{}×", tui.mouse_scroll_speed.unwrap_or(1.0)),
            Self::SessionPickerLayout => match tui.session_picker_view.unwrap_or_default() {
                codex_config::types::SessionPickerViewMode::Comfortable => "宽松",
                codex_config::types::SessionPickerViewMode::Dense => "紧凑",
            }
            .to_string(),
            Self::ResumeDirectory => match tui.resume_cwd {
                None => "每次询问",
                Some(codex_config::types::ResumeCwdMode::Current) => "当前目录",
                Some(codex_config::types::ResumeCwdMode::Session) => "会话目录",
            }
            .to_string(),
            Self::CopyOnSelect => match tui.copy_on_select {
                CopyOnSelect::Auto => format!(
                    "自动 · {}",
                    if status.copy_on_select { "开" } else { "关" }
                ),
                CopyOnSelect::Always => "开".to_string(),
                CopyOnSelect::Never => "关".to_string(),
            },
            Self::RightClickPaste => {
                let preference = match tui.right_click_paste {
                    RightClickPaste::Auto => "自动",
                    RightClickPaste::On => "开",
                    RightClickPaste::Off => "关",
                };
                match status.right_click_paste {
                    Ok(enabled) if tui.right_click_paste == RightClickPaste::Auto => {
                        format!("自动 · {}", if enabled { "开" } else { "关" })
                    }
                    Ok(_) => preference.to_string(),
                    Err(_) => format!("{preference} · 不可用"),
                }
            }
            Self::NotificationCondition => match tui.notification_settings.condition {
                NotificationCondition::Unfocused => "未聚焦时",
                NotificationCondition::Always => "始终",
            }
            .to_string(),
            Self::Effects | Self::StatusLine | Self::TerminalTitle | Self::Keyboard => {
                "配置".to_string()
            }
        };
        ConfigSettingValue::Editor {
            label,
            editor: self,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigSection {
    Appearance,
    Notifications,
    Input,
    Sessions,
    TextSelection,
}

impl ConfigSection {
    const ALL: [Self; 5] = [
        Self::Appearance,
        Self::Notifications,
        Self::Input,
        Self::Sessions,
        Self::TextSelection,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::Notifications => "通知",
            Self::Input => "输入",
            Self::Sessions => "会话",
            Self::TextSelection => "文本选择",
        }
    }
}

struct ConfigSetting {
    section: ConfigSection,
    label: &'static str,
    description: &'static str,
    keywords: &'static str,
    value: ConfigSettingValue,
}

enum ConfigSettingValue {
    Toggle {
        setting: ConfigToggle,
        enabled: bool,
    },
    Editor {
        label: String,
        editor: ConfigEditor,
    },
    DependentToggle {
        setting: ConfigToggle,
        enabled: bool,
        dependency_met: bool,
        unavailable_reason: &'static str,
    },
    NotificationTest,
    Unavailable {
        reason: &'static str,
    },
}

impl ConfigSettingValue {
    fn label(&self) -> String {
        match self {
            Self::Toggle { enabled, .. }
            | Self::DependentToggle {
                enabled,
                dependency_met: true,
                ..
            } => if *enabled { "[x] 开" } else { "[ ] 关" }.to_string(),
            Self::Editor { label, .. } => format!("{label} ›"),
            Self::NotificationTest => "5 秒后发送".to_string(),
            Self::DependentToggle {
                dependency_met: false,
                ..
            }
            | Self::Unavailable { .. } => "不可用".to_string(),
        }
    }
}

fn settings(tui: &Tui, status: ConfigPanelStatus) -> Vec<ConfigSetting> {
    let notifications_enabled = !matches!(
        tui.notification_settings.notifications,
        Notifications::Enabled(false)
    );
    let mut settings = vec![
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "主题",
            description: "选择语法高亮配色，并实时预览",
            keywords: "theme colors dark light palette",
            value: ConfigEditor::Theme.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "特效",
            description: "配置动画和输入框特效",
            keywords: "effects animations motion accessibility spinner starfield stars composer stars",
            value: ConfigEditor::Effects.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "提示",
            description: "显示实用的快捷键和建议",
            keywords: "tips welcome hints tooltips",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::Tips,
                enabled: ConfigToggle::Tips.enabled(tui),
            },
        },
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "状态栏颜色",
            description: "为模型、分支等状态栏信息使用主题颜色",
            keywords: "status line colors statusline footer colour",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::StatusLineColors,
                enabled: ConfigToggle::StatusLineColors.enabled(tui),
            },
        },
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "状态栏显示",
            description: "选择输入框下方显示的信息并调整顺序",
            keywords: "status line display statusline footer model branch context",
            value: ConfigEditor::StatusLine.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Appearance,
            label: "终端标题显示",
            description: "选择终端标签页或窗口标题中显示的信息并调整顺序",
            keywords: "terminal title display tab window name",
            value: ConfigEditor::TerminalTitle.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Notifications,
            label: "通知",
            description: "在轮次结束或需要审批时，由终端通知你",
            keywords: "notifications alerts bell completion approval",
            value: if status.custom_notification_filters {
                ConfigSettingValue::Unavailable {
                    reason: "已在 config.toml 中按事件配置了通知",
                }
            } else {
                ConfigSettingValue::Toggle {
                    setting: ConfigToggle::Notifications,
                    enabled: notifications_enabled,
                }
            },
        },
        ConfigSetting {
            section: ConfigSection::Notifications,
            label: "通知时机",
            description: "仅在你离开时通知，或在终端处于焦点时也通知",
            keywords: "notify when focus alerts background always unfocused",
            value: if notifications_enabled {
                ConfigEditor::NotificationCondition.value(tui, status)
            } else {
                ConfigSettingValue::Unavailable {
                    reason: "开启通知后才能选择通知时机",
                }
            },
        },
        ConfigSetting {
            section: ConfigSection::Notifications,
            label: "测试通知",
            description: "5 秒后发送，方便你在通知出现前切换到其他应用",
            keywords: "test notification alerts bell sound",
            value: ConfigSettingValue::NotificationTest,
        },
        ConfigSetting {
            section: ConfigSection::Input,
            label: "键盘快捷键",
            description: "浏览各项操作并重新绑定按键",
            keywords: "keyboard shortcuts keymap bindings hotkeys",
            value: ConfigEditor::Keyboard.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Input,
            label: "以 Vim 模式启动",
            description: "新输入框以 Vim 模式启动；当前输入框可使用 /vim 切换",
            keywords: "start in vim mode editor modal normal",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::StartInVimMode,
                enabled: ConfigToggle::StartInVimMode.enabled(tui),
            },
        },
        ConfigSetting {
            section: ConfigSection::Input,
            label: "粘贴检测",
            description: "识别成段粘贴的文本，保持多行输入完整",
            keywords: "paste detection burst clipboard multiline",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::PasteDetection,
                enabled: ConfigToggle::PasteDetection.enabled(tui),
            },
        },
        ConfigSetting {
            section: ConfigSection::Input,
            label: "鼠标滚动速度",
            description: "调整全屏对话记录中鼠标滚轮每次滚动的距离",
            keywords: "mouse scroll speed wheel scrolling multiplier trackpad",
            value: ConfigEditor::MouseScrollSpeed.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Sessions,
            label: "自动回顾",
            description: "终端未聚焦时提前准备回顾摘要",
            keywords: "automatic recaps summary background",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::AutomaticRecaps,
                enabled: ConfigToggle::AutomaticRecaps.enabled(tui),
            },
        },
        ConfigSetting {
            section: ConfigSection::Sessions,
            label: "会话选择器布局",
            description: "恢复和分叉对话时，选择紧凑的行或宽松的列表",
            keywords: "session picker layout dense comfortable spacing resume fork",
            value: ConfigEditor::SessionPickerLayout.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Sessions,
            label: "恢复目录",
            description: "当前目录与已保存会话的目录不同时，选择使用哪个工作目录",
            keywords: "resume directory cwd folder path fork ask",
            value: ConfigEditor::ResumeDirectory.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Sessions,
            label: "模型提供方",
            description: "为所连服务器上的新对话选择默认提供方",
            keywords: "model providers gateway endpoint default",
            value: ConfigEditor::ModelProviders.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::Sessions,
            label: "推理摘要",
            description: "为所连服务器上的新对话选择推理摘要风格",
            keywords: "reasoning summary model thinking concise detailed none auto",
            value: ConfigEditor::ReasoningSummary.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::TextSelection,
            label: "选中即复制",
            description: "松开鼠标时复制对话记录、页脚和输入框中的选中内容；「自动」跟随终端默认设置",
            keywords: "copy on select clipboard mouse selection automatic drag",
            value: ConfigEditor::CopyOnSelect.value(tui, status),
        },
        ConfigSetting {
            section: ConfigSection::TextSelection,
            label: "复制后取消选中",
            description: "自动复制成功后，清除对话记录和页脚中的只读高亮",
            keywords: "deselect after copy clipboard clear highlight automatic mouse selection",
            value: ConfigSettingValue::DependentToggle {
                setting: ConfigToggle::CopyOnSelectClearSelection,
                enabled: ConfigToggle::CopyOnSelectClearSelection.enabled(tui),
                dependency_met: status.copy_on_select,
                unavailable_reason: "开启「选中即复制」后才能在复制后取消选中",
            },
        },
        ConfigSetting {
            section: ConfigSection::TextSelection,
            label: "右键粘贴",
            description: status
                .right_click_paste
                .err()
                .unwrap_or(RIGHT_CLICK_PASTE_DESCRIPTION),
            keywords: "right-click paste clipboard mouse automatic",
            value: ConfigEditor::RightClickPaste.value(tui, status),
        },
    ];
    if status.transcript_mode.is_owned() {
        settings.push(ConfigSetting {
            section: ConfigSection::Sessions,
            label: "折叠轮次详情",
            description: "在对话中汇总显示工具调用",
            keywords: "collapse turn details collapse_turn_details fullscreen transcript expand history",
            value: ConfigSettingValue::Toggle {
                setting: ConfigToggle::CollapseTurnDetails,
                enabled: ConfigToggle::CollapseTurnDetails.enabled(tui),
            },
        });
    }
    settings
}

pub(crate) struct ConfigPanel {
    settings: Vec<ConfigSetting>,
    picker: ListSelectionView,
    saving: bool,
    editor_opening: Option<ConfigEditorHandoff>,
    app_event_tx: AppEventSender,
}

impl ConfigPanel {
    pub(crate) fn new(
        tui: &Tui,
        app_event_tx: AppEventSender,
        keymap: ListKeymap,
        status: ConfigPanelStatus,
    ) -> Self {
        let settings = settings(tui, status);
        let picker = render::picker(
            &settings,
            app_event_tx.clone(),
            keymap,
            PickerState::default(),
        );
        Self {
            settings,
            picker,
            saving: false,
            editor_opening: None,
            app_event_tx,
        }
    }
}
