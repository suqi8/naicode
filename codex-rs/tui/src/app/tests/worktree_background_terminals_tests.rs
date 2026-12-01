use super::*;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ThreadBackgroundTerminalsListResponse;
use pretty_assertions::assert_eq;

#[test]
fn old_local_daemon_worktree_error_suggests_update() -> Result<()> {
    let target = AppServerTarget::LocalDaemon {
        allow_embedded_fallback: true,
        endpoint: crate::RemoteAppServerEndpoint::UnixSocket {
            socket_path: AbsolutePathBuf::relative_to_current_dir("codex.sock")?,
        },
    };
    let missing_method = |code, message: &str| {
        Err(TypedRequestError::Server {
            method: "thread/backgroundTerminals/list".to_string(),
            source: JSONRPCErrorError {
                code,
                message: message.to_string(),
                data: None,
            },
        })
    };
    let mut features = codex_features::Features::with_defaults();
    let message = managed_worktree_creation::background_terminals_blocker(
        missing_method(-32601, "method not found"),
        &target,
        &features,
    )
    .expect("unsupported daemon must block worktree creation");
    let cell = crate::history_cell::new_error_event(message.to_string());
    insta::assert_snapshot!(
        lines_to_single_string(&cell.display_lines(/*width*/ 120)),
        @"■ 本地 NaiCode 服务无法检查后台终端。请运行 `naicode app-server daemon update`，然后重启 NaiCode。"
    );
    assert_eq!(
        managed_worktree_creation::background_terminals_blocker(
            missing_method(
                -32600,
                "Invalid request: unknown variant `thread/backgroundTerminals/list`"
            ),
            &target,
            &features,
        ),
        Some(message),
    );
    assert_eq!(
        managed_worktree_creation::background_terminals_blocker(
            missing_method(-32600, "Invalid request: unknown variant `another/method`"),
            &target,
            &features,
        ),
        Some("存在活动的后台终端，无法执行 /cd。"),
    );
    assert_eq!(
        managed_worktree_creation::background_terminals_blocker(
            missing_method(-32601, "method not found"),
            &AppServerTarget::Embedded,
            &features,
        ),
        Some("存在活动的后台终端，无法执行 /cd。"),
    );
    assert_eq!(
        managed_worktree_creation::background_terminals_blocker(
            Ok(ThreadBackgroundTerminalsListResponse {
                data: Vec::new(),
                next_cursor: None,
            }),
            &target,
            &features,
        ),
        None,
    );
    features.disable(Feature::DaemonUpdates);
    let message = managed_worktree_creation::background_terminals_blocker(
        missing_method(-32601, "method not found"),
        &target,
        &features,
    )
    .expect("unsupported daemon must block worktree creation");
    let cell = crate::history_cell::new_error_event(message.to_string());
    insta::assert_snapshot!(
        lines_to_single_string(&cell.display_lines(/*width*/ 120)),
        @"■ 本地 NaiCode 服务无法检查后台终端。请联系管理员进行更新。"
    );
    Ok(())
}
