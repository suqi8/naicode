use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Parser)]
pub struct AppCommand {
    /// 要在桌面应用中打开的工作区路径。
    #[arg(value_name = "PATH", default_value = ".")]
    pub path: PathBuf,

    /// 覆盖桌面应用安装包的下载地址（高级）。
    #[arg(long = "download-url")]
    pub download_url_override: Option<String>,
}

pub async fn run_app(cmd: AppCommand) -> anyhow::Result<()> {
    let workspace = std::fs::canonicalize(&cmd.path).unwrap_or(cmd.path);
    #[cfg(target_os = "macos")]
    {
        crate::desktop_app::run_app_open_or_install(workspace, cmd.download_url_override).await
    }
    #[cfg(target_os = "windows")]
    {
        crate::desktop_app::run_app_open_or_install(workspace, cmd.download_url_override).await
    }
}
