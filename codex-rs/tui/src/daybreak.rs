//! Account-scoped Daybreak eligibility and per-turn program selection.
//! Pending or failed discovery never implies access.

use codex_protocol::openai_models::ModelAccessPrograms;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::turn_input::CyberAccessProgram;

pub(crate) fn program_for_turn(
    models: &[ModelPreset],
    model: &str,
    eligible_account: bool,
    enabled: bool,
) -> Result<Option<CyberAccessProgram>, String> {
    if !eligible_account {
        return if enabled {
            Err("Daybreak 需要使用 OpenAI 提供方，并通过 ChatGPT 登录或使用已开通 Daybreak 支持的 API key。请先关闭 Daybreak 再继续。".into())
        } else {
            Ok(None)
        };
    }
    let programs = models
        .iter()
        .find(|entry| entry.model == model)
        .and_then(|entry| entry.available_access_programs.as_ref())
        .filter(|programs| !programs.cyber.is_empty());
    let Some(programs) = programs else {
        // Missing discovery metadata preserves the server's automatic treatment.
        return Ok(None);
    };
    if enabled {
        programs
            .daybreak()
            .map(Some)
            .ok_or_else(|| format!("所连接的服务器无法确认模型 {model} 支持 Daybreak。请用 /daybreak 将其关闭，或选择兼容的模型和服务器。"))
    } else {
        Ok(programs.standard())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Apply,
    Astra,
    Disabled,
    Enabled,
}

pub(crate) fn notice_for_setting(
    models: &[ModelPreset],
    model: &str,
    enabled: bool,
    can_enable_daybreak: bool,
) -> Notice {
    if enabled {
        return Notice::Enabled;
    }
    if can_enable_daybreak {
        let programs = models
            .iter()
            .find(|entry| entry.model == model)
            .and_then(|entry| entry.available_access_programs.as_ref());
        if matches!(model, "gpt-6-astra" | "gpt-6-astra-wm")
            && programs.is_some_and(|programs| {
                programs.cyber.contains(&CyberAccessProgram::Standard)
                    && programs.daybreak().is_none()
            })
        {
            return Notice::Astra;
        }
        if programs.and_then(ModelAccessPrograms::daybreak).is_some() {
            return Notice::Disabled;
        }
    }
    Notice::Apply
}

pub(crate) fn available(models: &[ModelPreset]) -> bool {
    models.iter().any(|model| {
        model
            .available_access_programs
            .as_ref()
            .and_then(codex_protocol::openai_models::ModelAccessPrograms::daybreak)
            .is_some()
    })
}

/// Missing or empty program lists do not establish that the account lacks access.
pub(crate) fn availability(models: &[ModelPreset]) -> Option<bool> {
    if available(models) {
        return Some(true);
    }
    if models.is_empty() {
        return None;
    }
    models
        .iter()
        .all(|model| {
            model
                .available_access_programs
                .as_ref()
                .is_some_and(|programs| !programs.cyber.is_empty())
        })
        .then_some(false)
}

#[cfg(test)]
#[path = "daybreak_tests.rs"]
mod tests;
