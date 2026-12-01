use super::*;
use crate::onboarding::auth::SignInOption;
use crate::onboarding::auth::tests::widget_forced_chatgpt;
use crate::onboarding::onboarding_screen::KeyboardHandler;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::widgets::WidgetRef;

const VERIFICATION_URI: &str = "https://closedai.kylenqaq.com/cli-auth?mode=device";
const VERIFICATION_URI_COMPLETE: &str =
    "https://closedai.kylenqaq.com/cli-auth?mode=device&user_code=BCDF-GHJK";

fn waiting_state(attempt_id: u64) -> RelayDeviceCodeState {
    RelayDeviceCodeState {
        attempt_id,
        phase: RelayDevicePhase::Waiting(RelayDeviceCodePrompt {
            user_code: "BCDF-GHJK".to_string(),
            verification_uri: VERIFICATION_URI.to_string(),
            verification_uri_complete: VERIFICATION_URI_COMPLETE.to_string(),
            expires_in: Duration::from_secs(900),
        }),
        task: None,
    }
}

fn render(widget: &AuthModeWidget, width: u16, height: u16) -> String {
    let area = Rect::new(/*x*/ 0, /*y*/ 0, width, height);
    let mut terminal = crate::custom_terminal::Terminal::with_options(
        crate::test_backend::VT100Backend::new(width, height),
    )
    .expect("terminal");
    terminal.set_viewport_area(area);
    terminal
        .draw(|frame| widget.render_ref(area, frame.buffer_mut()))
        .expect("draw");
    terminal.backend().to_string()
}

#[tokio::test]
async fn relay_device_code_screens_snapshot() {
    let (mut widget, _home) = widget_forced_chatgpt().await;
    widget.animations_enabled = false;

    *widget.sign_in_state.write().unwrap() =
        SignInState::RelayDeviceCode(RelayDeviceCodeState::requesting(/*attempt_id*/ 1));
    insta::assert_snapshot!(
        "relay_device_code_requesting",
        render(&widget, /*width*/ 80, /*height*/ 6)
    );

    *widget.sign_in_state.write().unwrap() = SignInState::RelayDeviceCode(waiting_state(2));
    insta::assert_snapshot!(
        "relay_device_code_waiting",
        render(&widget, /*width*/ 80, /*height*/ 18)
    );
    insta::assert_snapshot!(
        "relay_device_code_waiting_narrow",
        render(&widget, /*width*/ 44, /*height*/ 28)
    );

    *widget.sign_in_state.write().unwrap() = SignInState::RelayDeviceCode(RelayDeviceCodeState {
        attempt_id: 3,
        phase: RelayDevicePhase::Failed(failure_message(&RelayOAuthError::DeviceCodeExpired)),
        task: None,
    });
    insta::assert_snapshot!(
        "relay_device_code_expired",
        render(&widget, /*width*/ 80, /*height*/ 4)
    );
}

#[tokio::test]
async fn esc_aborts_the_device_login_task_and_returns_to_the_menu() {
    let (mut widget, _home) = widget_forced_chatgpt().await;
    let task = tokio::spawn(std::future::pending::<()>());
    let mut state = waiting_state(4);
    state.task = Some(task.abort_handle());
    *widget.sign_in_state.write().unwrap() = SignInState::RelayDeviceCode(state);
    widget.highlighted_mode = SignInOption::RelayDeviceCode;

    widget.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
    assert_eq!(widget.highlighted_mode, SignInOption::RelayDeviceCode);
    assert!(
        task.await
            .expect_err("device login task should be aborted")
            .is_cancelled()
    );
}

#[test]
fn only_the_current_attempt_updates_the_screen() {
    let sign_in_state = Arc::new(RwLock::new(SignInState::RelayDeviceCode(waiting_state(6))));
    let attempt = |attempt_id| RelayDeviceAttempt {
        attempt_id,
        sign_in_state: sign_in_state.clone(),
        request_frame: FrameRequester::test_dummy(),
    };

    let stale = attempt(5);
    stale.fail(&RelayOAuthError::DeviceCodeExpired);
    stale.succeed();
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::RelayDeviceCode(state) if state.phase == waiting_state(6).phase
    ));

    let current = attempt(6);
    current.fail(&RelayOAuthError::RateLimited {
        retry_after_secs: 30,
    });
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::RelayDeviceCode(state)
            if state.phase
                == RelayDevicePhase::Failed("酸奶中转站请求过于频繁，请 30 秒后重试。".to_string())
    ));

    current.succeed();
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::ChatGptSuccess
    ));
}

#[test]
fn copy_link_targets_the_complete_verification_uri_only_while_waiting() {
    assert_eq!(
        copyable_login_link(&SignInState::RelayDeviceCode(waiting_state(9))),
        Some((
            "relay-device-9".to_string(),
            Arc::<str>::from(VERIFICATION_URI_COMPLETE)
        ))
    );
    assert_eq!(
        copyable_login_link(&SignInState::RelayDeviceCode(
            RelayDeviceCodeState::requesting(/*attempt_id*/ 9)
        )),
        None
    );
}
