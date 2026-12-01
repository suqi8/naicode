//! 中转站非敏感偏好缓存 `<CODEX_HOME>/relay.json`。
//!
//! 只记当前分组与选中的模型，供零配置默认与界面展示；不存任何凭据
//! （OAuth token 在 auth.json 或系统凭据库里）。旧版本写入的 session cookie、
//! user_id、token_id 等字段读取时忽略，下次保存即被清除。

use serde::Deserialize;
use serde::Serialize;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

const RELAY_STATE_FILE: &str = "relay.json";

/// relay.json 的持久化结构。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RelayState {
    #[serde(default)]
    pub version: u32,
    /// 当前分组。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 当前选中的模型（TUI 选择器写入，供零配置默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl RelayState {
    fn path(codex_home: &Path) -> PathBuf {
        codex_home.join(RELAY_STATE_FILE)
    }

    /// 从磁盘加载；文件不存在返回默认。
    pub fn load(codex_home: &Path) -> std::io::Result<Self> {
        let path = Self::path(codex_home);
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(&path)?;
        serde_json::from_str(&content)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
    }

    /// 原子写入（unix 下 0600）。
    pub fn save(&self, codex_home: &Path) -> std::io::Result<()> {
        fs::create_dir_all(codex_home)?;
        let path = Self::path(codex_home);
        let content = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = codex_home.join(format!("{RELAY_STATE_FILE}.tmp.{ts}"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            use std::os::unix::fs::PermissionsExt;
            let mut f = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.flush()?;
            fs::rename(&tmp, &path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }

        #[cfg(windows)]
        {
            let mut f = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.flush()?;
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            fs::rename(&tmp, &path)?;
        }

        Ok(())
    }
}
