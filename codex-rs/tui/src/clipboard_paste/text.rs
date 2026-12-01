//! Local clipboard text reads, executed only by the shared clipboard worker.
//! WSL reads the Windows clipboard; it never falls back to a separate Linux clipboard.

use codex_protocol::user_input::MAX_USER_INPUT_TEXT_CHARS;
use std::time::Instant;

/// Constructed on the clipboard worker, never on the UI thread.
pub(crate) fn reader() -> impl FnMut(Instant) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    let windows =
        (super::is_probably_wsl() && !crate::clipboard_copy::is_ssh_session()).then(|| {
            use std::sync::mpsc;

            let (requests, reads) = mpsc::sync_channel::<(
                Instant,
                mpsc::Sender<Result<String, String>>,
            )>(/*bound*/ 1);
            // WSL process creation itself can hang. Never do it on the shared copy worker,
            // including on retries; at most one Windows reader can be starting or running.
            std::thread::Builder::new()
                .name("wsl-clipboard-reader".into())
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    let mut child = runtime
                        .as_ref()
                        .ok()
                        .and_then(|runtime| start_windows_reader(runtime).ok());
                    while let Ok((deadline, response)) = reads.recv() {
                        if Instant::now() >= deadline {
                            continue;
                        }
                        let result = match &runtime {
                            Ok(runtime) => {
                                if child.is_none() {
                                    child = start_windows_reader(runtime).ok();
                                }
                                match child.as_mut() {
                                    Some(child) => runtime.block_on(read_command(child, deadline)),
                                    None => Err("Windows 剪贴板读取程序不可用".into()),
                                }
                            }
                            Err(_) => Err("无法启动剪贴板读取程序".into()),
                        };
                        // Never mistake a partial response for the next paste.
                        if result.is_err() {
                            child.take();
                        }
                        let _ = response.send(result);
                    }
                })
                .map(|_| requests)
                .map_err(|_| "无法启动剪贴板读取程序".to_string())
        });
    move |deadline| {
        if crate::clipboard_copy::is_ssh_session() {
            return Err("SSH 会话中无法读取剪贴板文本".into());
        }
        #[cfg(target_os = "linux")]
        if let Some(windows) = &windows {
            let (response, result) = std::sync::mpsc::channel();
            windows
                .as_ref()
                .map_err(Clone::clone)?
                .try_send((deadline, response))
                .map_err(|_| "Windows 剪贴板读取程序繁忙或不可用")?;
            return result
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "读取剪贴板超时")?;
        }
        #[cfg(not(target_os = "android"))]
        {
            native_result(
                arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()),
                deadline,
            )
        }
        #[cfg(target_os = "android")]
        {
            validate(String::new(), deadline)
        }
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn native_result(
    result: Result<String, arboard::Error>,
    deadline: Instant,
) -> Result<String, String> {
    let text = match result {
        Ok(text) => text,
        Err(arboard::Error::ContentNotAvailable) => String::new(),
        Err(_) => return Err("无法读取剪贴板文本".into()),
    };
    validate(text, deadline)
}

fn validate(text: String, deadline: Instant) -> Result<String, String> {
    if Instant::now() >= deadline {
        Err("读取剪贴板超时".into())
    } else if text.chars().count() > MAX_USER_INPUT_TEXT_CHARS {
        Err("剪贴板文本超过消息长度上限".into())
    } else {
        Ok(text)
    }
}

#[cfg(target_os = "linux")]
fn start_windows_reader(
    runtime: &tokio::runtime::Runtime,
) -> Result<tokio::process::Child, String> {
    use std::process::Stdio;

    let _guard = runtime.enter();
    let executable = codex_utils_path::system_executable("powershell.exe")
        .ok_or("Windows 剪贴板读取程序不可用")?;
    let mut command = tokio::process::Command::new(executable);
    // Length-framed UTF-8 preserves every newline and whitespace, including empty text.
    // Neither the prompt nor clipboard contents are ever evaluated as PowerShell.
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        r#"
$ErrorActionPreference = 'Stop'
$out = [Console]::OpenStandardOutput()
$utf8 = [System.Text.UTF8Encoding]::new($false)
while ($null -ne [Console]::ReadLine()) {
    $bytes = $utf8.GetBytes([string](Get-Clipboard -Raw))
    $header = [BitConverter]::GetBytes([uint32]$bytes.Length)
    $out.Write($header, 0, $header.Length)
    $out.Write($bytes, 0, $bytes.Length)
    $out.Flush()
}
"#,
    ]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(/*kill_on_drop*/ true)
        .spawn()
        .map_err(|_| "无法启动 Windows 剪贴板读取程序".into())
}

#[cfg(any(target_os = "linux", all(test, unix)))]
async fn read_command(
    child: &mut tokio::process::Child,
    deadline: Instant,
) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let result = tokio::time::timeout_at(deadline.into(), async {
        let stdin = child.stdin.as_mut().ok_or("剪贴板读取程序没有输入管道")?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|_| "无法开始读取剪贴板")?;
        stdin.flush().await.map_err(|_| "无法开始读取剪贴板")?;
        let stdout = child.stdout.as_mut().ok_or("剪贴板读取程序没有输出管道")?;
        let size = stdout
            .read_u32_le()
            .await
            .map_err(|_| "读取剪贴板文本失败")? as usize;
        if size > MAX_USER_INPUT_TEXT_CHARS * 4 {
            return Err("剪贴板文本超过消息长度上限");
        }
        let mut bytes = vec![0; size];
        stdout
            .read_exact(&mut bytes)
            .await
            .map_err(|_| "读取剪贴板文本失败")?;
        String::from_utf8(bytes).map_err(|_| "剪贴板文本不是 UTF-8 编码")
    })
    .await
    .unwrap_or(Err("读取剪贴板超时"));
    validate(result.map_err(str::to_owned)?, deadline)
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
