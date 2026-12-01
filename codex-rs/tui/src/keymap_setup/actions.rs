//! Catalog and accessors for keymap actions shown by `/keymap`.
//!
//! The catalog declaration generates both the UI-facing descriptors and the
//! matching root-config accessors. Each entry ties together the config path,
//! user-facing context label, stable action name, short description, and
//! optional feature gate used by the picker and action menu.
//!
//! Runtime lookups reuse the inventory owned by [`crate::keymap`]. A catalog
//! action must remain both writable in `TuiKeymap` and readable from the shared
//! runtime inventory.

use std::collections::BTreeSet;

use codex_config::types::KeybindingsSpec;
use codex_config::types::TuiKeymap;
use crossterm::event::KeyEvent;

use crate::keymap::RuntimeKeymap;
use crate::keymap::bindings_for_action;

#[derive(Clone, Copy, Debug)]
pub(super) struct KeymapActionDescriptor {
    /// Config context segment, such as `composer` in `tui.keymap.composer.submit`.
    pub(super) context: &'static str,
    /// Human-readable group label shown in the picker.
    pub(super) context_label: &'static str,
    /// Config action segment, such as `submit` in `tui.keymap.composer.submit`.
    pub(super) action: &'static str,
    /// Short user-facing explanation of what the action does.
    pub(super) description: &'static str,
    /// Feature required before the action appears in `/keymap`.
    required_feature: Option<KeymapActionFeature>,
}

#[derive(Clone, Copy, Debug)]
enum KeymapActionFeature {
    FastMode,
    MultiBackend,
    Workspace,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeymapActionFilter {
    pub(crate) fast_mode_enabled: bool,
    pub(crate) multi_backend_enabled: bool,
    pub(crate) workspace_enabled: bool,
}

impl KeymapActionDescriptor {
    pub(super) fn is_visible(self, filter: KeymapActionFilter) -> bool {
        match self.required_feature {
            None => true,
            Some(KeymapActionFeature::FastMode) => filter.fast_mode_enabled,
            Some(KeymapActionFeature::MultiBackend) => filter.multi_backend_enabled,
            Some(KeymapActionFeature::Workspace) => filter.workspace_enabled,
        }
    }
}

macro_rules! required_feature {
    () => {
        None
    };
    ($feature:ident) => {
        Some(KeymapActionFeature::$feature)
    };
}

macro_rules! define_keymap_actions {
    (
        $(
            $context:ident $context_label:literal {
                $(
                    $action:ident $( [$required_feature:ident] )? => $description:literal,
                )*
            }
        )*
    ) => {
        pub(super) const KEYMAP_ACTIONS: &[KeymapActionDescriptor] = &[
            $(
                $(
                    KeymapActionDescriptor {
                        context: stringify!($context),
                        context_label: $context_label,
                        action: stringify!($action),
                        description: $description,
                        required_feature: required_feature!($($required_feature)?),
                    },
                )*
            )*
        ];

        /// Return the mutable root-config binding slot for one catalog action.
        ///
        /// The returned `Option<KeybindingsSpec>` distinguishes three states that the
        /// editor must preserve: absent means use fallback/default resolution, `Some`
        /// with one or more keys is a custom binding, and `Some(Many([]))` is an
        /// explicit unbind.
        pub(super) fn binding_slot<'a>(
            keymap: &'a mut TuiKeymap,
            context: &str,
            action: &str,
        ) -> Option<&'a mut Option<KeybindingsSpec>> {
            match (context, action) {
                $(
                    $(
                        (stringify!($context), stringify!($action)) => {
                            Some(&mut keymap.$context.$action)
                        }
                    )*
                )*
                _ => None,
            }
        }
    };
}

define_keymap_actions! {
    global "Global" {
        change_host [MultiBackend] => "更改新对话的运行位置。",
        focus_main_composer [Workspace] => "聚焦主对话输入框。在指挥中心里，匹配的 Agents 绑定优先生效。",
        focus_sidebar_tabs [Workspace] => "打开侧边栏标签选择器。",
        focus_sidebar_content [Workspace] => "聚焦侧边对话；若已聚焦则将其隐藏。",
        hide_pane [Workspace] => "隐藏当前聚焦的侧边栏窗格。",
        close_sidebar_tab [Workspace] => "关闭当前侧边栏标签。",
        sidebar_up [Workspace] => "切换到上一个侧边栏标签。",
        sidebar_down [Workspace] => "切换到下一个侧边栏标签。",
        focus_pane_left [Workspace] => "聚焦父对话。",
        focus_pane_right [Workspace] => "聚焦已打开的侧边对话。",
        minimize_pane_width [Workspace] => "将当前窗格宽度最小化。",
        maximize_pane_width [Workspace] => "将当前窗格宽度最大化。",
        equalize_pane_widths [Workspace] => "均分可见窗格的宽度。",
        resize_panes [Workspace] => "进入键盘调整模式以移动可见分隔线。",
        move_divider_left [Workspace] => "侧边窗格聚焦时向左移动分隔线。",
        move_divider_right [Workspace] => "侧边窗格聚焦时向右移动分隔线。",
        toggle_pane_zoom [Workspace] => "放大或还原当前窗格。",
        open_agents => "打开并聚焦指挥中心。在指挥中心里，匹配的 Agents 绑定优先生效。",
        open_transcript => "打开转录记录浮层。",
        find_transcript => "在完整转录记录中查找文本。",
        // Keep the new warnings action out of shared-config writes until older strict readers
        // accept it. Its built-in shortcuts remain available.
        focus_activity => "聚焦转录记录中的活动分组，以展开或折叠其详情。",
        open_external_editor => "在外部编辑器中打开当前草稿。",
        copy => "将最近一条智能体回复复制到剪贴板。",
        clear_terminal => "清空终端界面。",
        toggle_vim_mode => "开启或关闭 Vim 输入模式。",
        toggle_fast_mode [FastMode] => "开启或关闭快速模式。",
        toggle_raw_output => "切换原始回滚输出模式。",
        toggle_side_conversation => "在侧边对话与其父对话之间切换。",
        leader => "设置共享 leader 快捷键所用的前缀键。",
    }
    chat "Chat" {
        interrupt_turn => "中断当前回合。",
        decrease_reasoning_effort => "降低推理强度。",
        increase_reasoning_effort => "提高推理强度。",
        previous_permission_mode => "切换到上一个可用的权限模式。",
        next_permission_mode => "切换到下一个可用的权限模式。",
        edit_queued_message => "向前浏览问题，然后编辑最近排队的消息。",
        prompt_stack_back => "向后浏览问题，回到输入框。",
        skip_question => "跳过当前聚焦的问题。",
        toggle_voice => "开始或停止语音对话。",
        open_presets => "运行或保存可复用的输入。",
        toggle_voice_mute => "将语音麦克风静音或取消静音。",
    }
    composer "Composer" {
        submit => "提交当前输入框草稿。",
        queue => "在任务运行时将草稿加入队列。",
        toggle_shortcuts => "显示或隐藏输入框快捷键浮层。",
        history_search_previous => "打开历史搜索或跳到上一个匹配项。",
        history_search_next => "跳到下一个历史搜索匹配项。",
        undo => "撤销输入框的上一次编辑。",
        redo => "重做输入框的上一次编辑。",
    }
    editor "Editor" {
        insert_newline => "在编辑器中插入换行。",
        move_left => "向左移动光标。",
        move_right => "向右移动光标。",
        move_up => "向上移动光标。",
        move_down => "向下移动光标。",
        move_word_left => "移动到上一个词的开头。",
        move_word_right => "移动到下一个词的结尾。",
        move_line_start => "移动到行首。",
        move_line_end => "移动到行尾。",
        delete_backward => "向左删除一个字符。",
        delete_forward => "向右删除一个字符。",
        delete_backward_word => "删除上一个词。",
        delete_forward_word => "删除下一个词。",
        kill_line_start => "删除从光标到行首的内容。",
        kill_whole_line => "删除当前行。",
        kill_line_end => "删除从光标到行尾的内容。",
        yank => "粘贴删除缓冲区内容。",
    }
    vim_normal "Vim normal" {
        enter_insert => "在光标处进入插入模式。",
        append_after_cursor => "在光标之后进入插入模式。",
        append_line_end => "在行尾进入插入模式。",
        insert_line_start => "在第一个非空白字符处进入插入模式。",
        open_line_below => "在下方新开一行并进入插入模式。",
        open_line_above => "在上方新开一行并进入插入模式。",
        enter_replace_mode => "进入替换模式并覆盖字符。",
        move_left => "在 Vim 普通模式下向左移动。",
        move_right => "在 Vim 普通模式下向右移动。",
        move_up => "在 Vim 普通模式下向上移动或调出更早的历史。",
        move_down => "在 Vim 普通模式下向下移动或调出更新的历史。",
        move_word_forward => "移动到下一个词的开头。",
        move_word_backward => "移动到上一个词的开头。",
        move_word_end => "移动到当前或下一个词的结尾。",
        move_line_start => "移动到行首。",
        move_line_end => "移动到行尾。",
        find_forward => "在当前行向后查找字符。",
        find_backward => "在当前行向前查找字符。",
        till_forward => "在当前行向后移动到目标字符之前。",
        till_backward => "在当前行向前移动到目标字符之后。",
        jump_top => "跳到缓冲区第一行。",
        jump_bottom => "跳到缓冲区最后一行。",
        delete_char => "删除光标下的字符。",
        replace_char => "替换光标下的字符。",
        repeat_last_change => "重复上一次完整编辑。",
        substitute_char => "删除光标下的字符并进入插入模式。",
        delete_to_line_end => "删除从光标到行尾的内容。",
        change_to_line_end => "更改从光标到行尾的内容并进入插入模式。",
        yank_line => "复制整行。",
        paste_after => "在光标之后粘贴。",
        start_delete_operator => "开始删除操作符并等待一个动作。",
        start_yank_operator => "开始复制操作符并等待一个动作。",
        start_change_operator => "开始更改操作符并等待一个动作或文本对象。",
        undo => "撤销上一次完整编辑。",
        redo => "重做上一次撤销的编辑。",
        cancel_operator => "取消待定的 Vim 操作符。",
    }
    vim_search "Vim search" {
        forward => "在当前缓冲区中向后搜索。",
        backward => "在当前缓冲区中向前搜索。",
        next => "重复已确认的搜索。",
        previous => "按相反方向重复搜索。",
    }
    vim_operator "Vim operator" {
        delete_line => "重复删除操作符以删除整行。",
        yank_line => "重复复制操作符以复制整行。",
        motion_left => "操作符动作向左。",
        motion_right => "操作符动作向右。",
        motion_up => "操作符动作向上。",
        motion_down => "操作符动作向下。",
        motion_word_forward => "操作符动作到下一个词的开头。",
        motion_word_backward => "操作符动作到上一个词的开头。",
        motion_word_end => "操作符动作到词的结尾。",
        motion_line_start => "操作符动作到行首。",
        motion_line_end => "操作符动作到行尾。",
        motion_find_forward => "操作符动作到当前行的下一个目标字符。",
        motion_find_backward => "操作符动作到当前行的上一个目标字符。",
        motion_till_forward => "在当前行向后移动到目标字符之前。",
        motion_till_backward => "在当前行向前移动到目标字符之后。",
        motion_jump_top => "操作符动作到缓冲区第一行。",
        motion_jump_bottom => "操作符动作到缓冲区最后一行。",
        select_inner_text_object => "选择内部文本对象。",
        select_around_text_object => "选择外围文本对象。",
        cancel => "取消待定的操作符。",
    }
    vim_text_object "Vim text object" {
        word => "以当前词为目标。",
        big_word => "以当前 WORD 为目标。",
        parentheses => "以包围的圆括号为目标。",
        brackets => "以包围的方括号为目标。",
        braces => "以包围的花括号为目标。",
        double_quote => "以包围的双引号为目标。",
        single_quote => "以包围的单引号为目标。",
        backtick => "以包围的反引号为目标。",
        cancel => "取消待定的文本对象。",
    }
    pager "Pager" {
        scroll_up => "向上滚动一行。",
        scroll_down => "向下滚动一行。",
        page_up => "向上滚动一页。",
        page_down => "向下滚动一页。",
        half_page_up => "向上滚动半页。",
        half_page_down => "向下滚动半页。",
        jump_top => "跳到开头。",
        jump_bottom => "跳到末尾。",
        close => "关闭分页浮层。",
        close_transcript => "关闭转录记录浮层。",
        find => "在转录记录分页器中查找文本。",
        mark_markdown => "在转录记录选择模式下标记 Markdown 块。",
    }
    list "List" {
        move_up => "向上移动列表选择。",
        move_down => "向下移动列表选择。",
        move_left => "在列表选择器中向左横向移动。",
        move_right => "在列表选择器中向右横向移动。",
        page_up => "向上翻一页移动列表选择。",
        page_down => "向下翻一页移动列表选择。",
        jump_top => "跳到第一个列表项。",
        jump_bottom => "跳到最后一个列表项。",
        accept => "接受当前列表选择。",
        cancel => "取消并关闭选择视图。",
    }
    agents "Agents" {
        next_group => "选中下一组的第一个任务。",
        previous_group => "选中上一组的第一个任务。",
        resume => "打开会话恢复选择器。",
        search => "搜索可用的智能体任务。",
        new_task => "在所选检出目录中打开新会话。",
        new_worktree => "基于项目默认分支新建工作树并打开新会话。",
        fork => "分叉所选对话并打开新会话。",
        rename => "重命名所选任务。",
        stop => "停止所选的运行中任务。",
        archive => "归档所选任务及其子智能体。",
        delete => "永久删除所选任务及其子智能体。",
        hide => "隐藏所选任务，直到显式恢复。",
        toggle_grouping => "按项目、目录、状态或模型循环切换任务分组。",
    }
    approval "Approval" {
        open_fullscreen => "全屏打开审批详情。",
        open_thread => "在可用时打开审批来源线程。",
        approve => "批准首选选项。",
        approve_for_session => "在可用时按会话批准。",
        approve_for_prefix => "在可用时以执行策略前缀批准。",
        deny => "在可用时选择显式拒绝选项。",
        decline => "拒绝并提供纠正性指导。",
        cancel => "取消一个征询请求。",
    }
}

/// Convert a stable action identifier into a display label.
///
/// This is intentionally presentation-only: the returned string must never be
/// parsed back into an action name, because underscores and casing are part of
/// the stable config contract.
pub(crate) fn action_label(action: &str) -> String {
    if action == "change_host" {
        return "Change Where to Run".to_string();
    }
    action
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            let Some(first) = chars.next() else {
                return String::new();
            };
            format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format an action's active single-key and chord alternatives in config order.
///
/// Duplicate runtime variants that normalize to the same config spec are shown
/// once so compatibility defaults do not appear as separate user choices.
pub(super) fn format_action_binding_summary(
    runtime_keymap: &RuntimeKeymap,
    context: &str,
    action: &str,
) -> String {
    let specs = super::active_binding_specs(runtime_keymap, context, action).unwrap_or_else(|_| {
        bindings_for_action(runtime_keymap, context, action)
            .unwrap_or_default()
            .iter()
            .filter_map(|binding| super::binding_to_config_key_spec(*binding).ok())
            .collect()
    });
    let mut seen = BTreeSet::new();
    let specs = specs
        .into_iter()
        .filter(|spec| seen.insert(spec.clone()))
        .map(|spec| {
            let Some(completion) = spec.strip_prefix("leader ") else {
                return spec;
            };
            let resolved = runtime_keymap
                .chords
                .leader
                .iter()
                .filter_map(|prefix| super::binding_to_config_key_spec(*prefix).ok())
                .map(|prefix| format!("{prefix} {completion}"))
                .collect::<Vec<_>>();
            if resolved.is_empty() {
                format!("{spec} (inactive)")
            } else {
                format!("{spec} ({})", resolved.join(", "))
            }
        })
        .collect::<Vec<_>>();
    if specs.is_empty() {
        "unbound".to_string()
    } else {
        specs.join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum KeymapDebugBindingSource {
    Custom,
    CustomGlobal,
    Default,
}

impl KeymapDebugBindingSource {
    pub(super) const fn label(&self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::CustomGlobal => "Custom global",
            Self::Default => "Default",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeymapDebugActionMatch {
    pub(super) context: &'static str,
    pub(super) action: &'static str,
    pub(super) label: String,
    pub(super) description: &'static str,
    pub(super) source: KeymapDebugBindingSource,
}

pub(super) fn matching_actions_for_key_event(
    runtime_keymap: &RuntimeKeymap,
    keymap_config: &TuiKeymap,
    event: KeyEvent,
) -> Vec<KeymapDebugActionMatch> {
    KEYMAP_ACTIONS
        .iter()
        .filter_map(|descriptor| {
            let bindings =
                bindings_for_action(runtime_keymap, descriptor.context, descriptor.action)?;
            bindings
                .iter()
                .any(|binding| binding.is_press(event))
                .then(|| KeymapDebugActionMatch {
                    context: descriptor.context,
                    action: descriptor.action,
                    label: action_label(descriptor.action),
                    description: descriptor.description,
                    source: debug_binding_source(keymap_config, descriptor),
                })
        })
        .collect()
}

fn debug_binding_source(
    keymap_config: &TuiKeymap,
    descriptor: &KeymapActionDescriptor,
) -> KeymapDebugBindingSource {
    let mut keymap_config = keymap_config.clone();
    let Some(slot) = binding_slot(&mut keymap_config, descriptor.context, descriptor.action) else {
        return KeymapDebugBindingSource::Default;
    };
    if slot.is_some() {
        return KeymapDebugBindingSource::Custom;
    }

    let Some(global_slot) = global_fallback_slot(&mut keymap_config, descriptor) else {
        return KeymapDebugBindingSource::Default;
    };
    if global_slot.is_some() {
        KeymapDebugBindingSource::CustomGlobal
    } else {
        KeymapDebugBindingSource::Default
    }
}

fn global_fallback_slot<'a>(
    keymap: &'a mut TuiKeymap,
    descriptor: &KeymapActionDescriptor,
) -> Option<&'a mut Option<KeybindingsSpec>> {
    if descriptor.context != "composer" {
        return None;
    }

    match descriptor.action {
        "submit" => Some(&mut keymap.global.submit),
        "queue" => Some(&mut keymap.global.queue),
        "toggle_shortcuts" => Some(&mut keymap.global.toggle_shortcuts),
        _ => None,
    }
}
