use chrono::FixedOffset;
use codex_login::RelaySession;

use super::format_sessions;

#[test]
fn sessions_list_marks_current_session_and_uses_given_time_zone() {
    let sessions = vec![
        RelaySession {
            id: "sess-current".to_string(),
            client_id: "naicode-cli".to_string(),
            client_name: "NaiCode CLI".to_string(),
            client_kind: "cli".to_string(),
            device_name: "MY-PC".to_string(),
            // 2026-11-18 11:06 UTC
            last_used_at: 1_795_000_000,
            last_ip: "203.0.113.9".to_string(),
            created_at: 1_794_000_000,
            current: true,
        },
        RelaySession {
            id: "sess-other".to_string(),
            client_id: "naicode-desktop".to_string(),
            device_name: "\u{1b}[31mlaptop\u{7}".to_string(),
            ..RelaySession::default()
        },
    ];
    let utc_plus_8 = FixedOffset::east_opt(8 * 3600).expect("valid offset");
    insta::assert_snapshot!(format_sessions(&sessions, &utc_plus_8), @r"
    共 2 个登录会话：

    ID sess-current（当前会话）
      客户端：NaiCode CLI
      设备：MY-PC
      最后使用：2026-11-18 19:06

    ID sess-other
      客户端：naicode-desktop
      设备：[31mlaptop
      最后使用：—

    撤销会话：naicode login revoke <ID>
    ");
}

#[test]
fn empty_sessions_list_says_so() {
    let utc = FixedOffset::east_opt(0).expect("valid offset");
    insta::assert_snapshot!(format_sessions(&[], &utc), @"没有登录会话。");
}
