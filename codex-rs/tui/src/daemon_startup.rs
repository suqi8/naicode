//! Local daemon launch policy. Explicit embedded launches never discover or start a daemon;
//! optional attachment may fall back to embedded mode, while automatic launches
//! require a compatible shared server and a successful connection, except when
//! the Windows launcher forbids detaching a missing server. Elevated local
//! Windows sessions use explicit embedded behavior before discovery or startup.
//! Explicit feature overrides are compared with the daemon's reported
//! configuration; removed features are inert, and unreported features are assumed disabled.

use super::*;
use crate::app_server_session::is_method_not_found;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ConfigRequirementsReadResponse;
use codex_app_server_protocol::ExperimentalFeatureStage;
use codex_app_server_protocol::RequestId;
use std::collections::BTreeMap;

pub(super) const FAILURE_HINT: &str = "如需不使用后台服务器，请加上 --no-daemon 重新运行同一条命令（resume、fork 及其参数保持不变）。";
pub(super) const WSL_DRVFS_EXCLUSION: &str = "位于 Windows 挂载盘上的 WSL CODEX_HOME（DrvFS/9p）";
pub(super) const GATEWAY_SIGN_IN_EXCLUSION: &str = "自定义模型提供方或网关登录";

/// Why a launch keeps the app server embedded instead of using the shared background server.
/// Telemetry classifies the variant itself; only `label` is shown to users.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DaemonExclusion {
    NoDaemon,
    Oss,
    WorkloadIdentity,
    ExecServerUrl,
    Profile,
    ConfigOverride,
    CustomConfigLoader,
    StrictConfig,
    BypassHookTrust,
    GcpSignIn,
    GatewaySignIn,
    WslDrvfs,
    WindowsDetachRestricted,
    DaemonCompatibility,
}

impl DaemonExclusion {
    /// User-facing description of the option or environment that requires embedded mode.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NoDaemon => "--no-daemon",
            Self::Oss => "--oss",
            Self::WorkloadIdentity => "工作负载身份",
            Self::ExecServerUrl => "指定执行器（CODEX_EXEC_SERVER_URL）",
            Self::Profile => "--profile",
            Self::ConfigOverride => "命令行配置覆盖（-c、--enable、--disable 或 --search）",
            Self::CustomConfigLoader => "自定义配置加载器",
            Self::StrictConfig => "--strict-config",
            Self::BypassHookTrust => "--dangerously-bypass-hook-trust",
            Self::GcpSignIn => "GCP 登录",
            Self::GatewaySignIn => GATEWAY_SIGN_IN_EXCLUSION,
            Self::WslDrvfs => WSL_DRVFS_EXCLUSION,
            Self::WindowsDetachRestricted => "当前 Windows 启动器",
            Self::DaemonCompatibility => "后台服务器功能设置",
        }
    }
}

/// 启动时「未使用共享后台服务器」的警告文案。命令行参数等以 ASCII 结尾的说明与「需要」之间
/// 留一个空格，中文说明直接相连，避免出现「当前 Windows 启动器 需要嵌入模式」。
pub(super) fn exclusion_warning(label: &str) -> String {
    let separator = if label.chars().last().is_some_and(|c| c.is_ascii()) {
        " "
    } else {
        ""
    };
    format!("未使用共享后台服务器运行：{label}{separator}需要嵌入模式。")
}

/// Returns whether `codex_home` is on a Windows-mounted WSL filesystem.
pub fn uses_wsl_drvfs(codex_home: &std::path::Path) -> bool {
    // The managed daemon writes an executable and Unix-style state beneath CODEX_HOME.
    // DrvFS does not reliably support the required permission semantics, so starting it
    // there can fail before the TUI opens.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        if !codex_utils_path::is_wsl() && std::env::var_os("WSL_INTEROP").is_none() {
            return false;
        }
        let Some(directory) = codex_home
            .ancestors()
            .find_map(|path| std::fs::File::open(path).ok())
        else {
            return false;
        };
        let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
        if unsafe { libc::fstatfs(directory.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
            return false;
        }
        unsafe { stats.assume_init() }.f_type == 0x0102_1997
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = codex_home;
        false
    }
}

#[cfg(any(windows, test))]
pub(super) const ELEVATED_LAUNCH_WARNING: &str = "正以管理员身份运行：已停用共享后台服务器。如需启用，请在没有管理员权限的终端中重新启动 NaiCode。";

#[derive(Debug, thiserror::Error)]
#[error("无法使用共享后台服务器：{reason}。\n{FAILURE_HINT}")]
pub(super) struct CompatibilityError {
    pub reason: String,
    pub restart_features: Option<BTreeMap<String, bool>>,
}

pub(super) fn exclusion(
    cli: &Cli,
    cli_kv_overrides: &[(String, toml::Value)],
    loader_overrides: &LoaderOverrides,
    workload_identity_selected: bool,
    exec_server_url: Option<&std::ffi::OsStr>,
) -> Option<DaemonExclusion> {
    if cli.no_daemon {
        Some(DaemonExclusion::NoDaemon)
    } else if cli.oss {
        Some(DaemonExclusion::Oss)
    } else if workload_identity_selected {
        Some(DaemonExclusion::WorkloadIdentity)
    } else if exec_server_url.is_some() {
        Some(DaemonExclusion::ExecServerUrl)
    } else if cli.config_profile_v2.is_some() {
        Some(DaemonExclusion::Profile)
    } else {
        config_exclusion(
            cli_kv_overrides,
            loader_overrides,
            cli.strict_config,
            cli.bypass_hook_trust,
        )
    }
}

pub(super) fn config_exclusion(
    cli_kv_overrides: &[(String, toml::Value)],
    loader_overrides: &LoaderOverrides,
    strict_config: bool,
    bypass_hook_trust: bool,
) -> Option<DaemonExclusion> {
    if !cli_kv_overrides
        .iter()
        .all(|(key, value)| match key.as_str() {
            "suppress_unstable_features_warning" | "tui.fullscreen_transcript" => value.is_bool(),
            "tui" => value.as_table().is_some_and(|tui| {
                tui.len() == 1
                    && tui
                        .get("fullscreen_transcript")
                        .is_some_and(toml::Value::is_bool)
            }),
            "features" => value.as_table().is_some_and(|features| {
                !features.is_empty() && features.values().all(toml::Value::is_bool)
            }),
            _ => {
                key.strip_prefix("features.")
                    .is_some_and(|name| !name.contains('.'))
                    && value.is_bool()
            }
        })
    {
        Some(DaemonExclusion::ConfigOverride)
    } else if !loader_overrides_are_default(loader_overrides) {
        Some(DaemonExclusion::CustomConfigLoader)
    } else if strict_config {
        Some(DaemonExclusion::StrictConfig)
    } else if bypass_hook_trust {
        Some(DaemonExclusion::BypassHookTrust)
    } else {
        None
    }
}

/// Best-effort configured readback, not a guarantee about startup-captured service state.
pub(super) async fn compatibility_warning(
    target: &AppServerTarget,
    config: &Config,
    cli_kv_overrides: &[(String, toml::Value)],
) -> Result<Option<String>, CompatibilityError> {
    let AppServerTarget::LocalDaemon {
        allow_embedded_fallback,
        ..
    } = target
    else {
        return Ok(None);
    };
    // File settings and defaults belong to the daemon until it restarts.
    // Only explicit invocation flags can request a shared-service restart.
    let mut requested: BTreeMap<_, _> = codex_config::build_cli_overrides_layer(cli_kv_overrides)
        .get("features")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let name = match codex_features::feature_for_key(name) {
                Some(feature) if feature.stage() == codex_features::Stage::Removed => return None,
                Some(feature) => feature.key(),
                None => name,
            };
            Some((name.to_string(), value.as_bool()?))
        })
        .collect();
    let mut restart_features = None;
    let check = async {
        // Connect even without overrides so startup can recover from an unreachable daemon.
        let client = app_server_connection::connect(target)
            .await
            .map_err(|_| "无法连接后台服务器以检查功能设置".to_string())?;
        if requested.is_empty() {
            let _ = client.shutdown().await;
            return Ok(());
        }
        // Both legacy managed config and current requirements override CLI flags.
        let layers = crate::config_update::read_effective_config_if_supported(
            client.request_handle(),
            config.cwd.as_path(),
        )
        .await
        .map_err(|_| "无法读取后台服务器配置".to_string())?
        .and_then(|config| config.layers)
        .unwrap_or_default();
        for layer in layers.iter().filter(|layer| {
            layer["disabledReason"].is_null()
                && matches!(
                    layer["name"]["type"].as_str(),
                    Some("legacyManagedConfigTomlFromFile" | "legacyManagedConfigTomlFromMdm")
                )
        }) {
            requested.retain(|name, _| layer["config"]["features"].get(name).is_none());
        }
        match client
            .request_handle()
            .request_typed::<ConfigRequirementsReadResponse>(
                ClientRequest::ConfigRequirementsRead {
                    request_id: RequestId::String("tui-daemon-requirements".to_string()),
                    params: None,
                },
            )
            .await
        {
            Ok(response) => {
                if let Some(required) = response.requirements.and_then(|r| r.feature_requirements) {
                    requested.retain(|name, _| !required.contains_key(name));
                }
            }
            Err(err) if is_method_not_found(&err) => {}
            Err(_) => return Err("无法检查后台服务器的配置要求".to_string()),
        }
        if requested.is_empty() {
            let _ = client.shutdown().await;
            return Ok(());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        crate::experimental_features::fetch(
            client.request_handle(),
            /*thread_id*/ None,
            "tui-daemon-features",
            tx,
        );
        let result = rx.await;
        let _ = client.shutdown().await;
        let features = result.map_err(|_| "后台服务器功能检查被中断".to_string())??;
        requested.retain(|name, enabled| {
            match features.iter().find(|feature| feature.name == *name) {
                Some(feature) => {
                    feature.stage != ExperimentalFeatureStage::Removed
                        && feature.enabled != *enabled
                }
                None => *enabled,
            }
        });
        if let Some((name, enabled)) = requested.first_key_value() {
            let state = if *enabled { "启用" } else { "禁用" };
            let reason = format!("本会话要求{state} {name}");
            restart_features = Some(requested);
            return Err(reason);
        }
        Ok::<(), String>(())
    }
    .await;
    match check {
        Ok(()) => Ok(None),
        Err(reason) if *allow_embedded_fallback && restart_features.is_none() => {
            Ok(Some(format!("未使用共享后台服务器运行：{reason}。")))
        }
        Err(reason) => Err(CompatibilityError {
            reason,
            restart_features,
        }),
    }
}
