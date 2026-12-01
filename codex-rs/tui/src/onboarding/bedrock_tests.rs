use super::*;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use unicode_width::UnicodeWidthStr;

#[test]
fn gov_cloud_guidance_requires_acknowledgement() {
    let mut state = BedrockState::guidance();
    insta::assert_snapshot!("gov_cloud_warning", render_visible(&state));
    assert!(!state.handle_guidance_key_event(&KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )));
    assert!(state.handle_guidance_key_event(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));

    let area = Rect::new(0, 0, 72, 24);
    let mut buffer = Buffer::empty(area);
    state.render(area, &mut buffer, /*error*/ None);
    assert!(
        buffer
            .content
            .iter()
            .any(|cell| cell.symbol().contains(GOV_CLOUD_GUIDANCE_URL))
    );
}

#[test]
fn gov_cloud_guidance_scrolls_in_short_panes() {
    let mut state = BedrockState::guidance();
    let area = Rect::new(0, 0, 24, 6);
    let full = render_visible_at(&state, Rect::new(0, 0, 24, 40));
    let initial = render_visible_at(&state, area);
    insta::assert_snapshot!("gov_cloud_warning_short", initial);

    // Even a one-row disclosure viewport must expose every line and the link.
    for height in [6, 2] {
        let area = Rect::new(0, 0, 24, height);
        let mut seen = String::new();
        let mut seen_text = String::new();
        for _ in 0..20 {
            let mut buffer = Buffer::empty(area);
            state.render(area, &mut buffer, /*error*/ None);
            seen.extend(buffer.content.iter().map(ratatui::buffer::Cell::symbol));
            seen_text.push_str(&visible_text(&buffer, area));
            seen_text.push('\n');
            assert!(render_visible_at(&state, area).contains("我已知晓"));
            assert!(
                !state.handle_guidance_key_event(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            );
        }
        for line in full.lines().take_while(|line| !line.starts_with("> ")) {
            assert!(seen_text.contains(line), "missing guidance line: {line}");
        }
        assert!(seen.contains(GOV_CLOUD_GUIDANCE_URL));
        for _ in 0..20 {
            state.handle_guidance_key_event(&KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
            render_visible_at(&state, area);
        }
        assert!(render_visible_at(&state, area).starts_with("在 AWS GovCloud"));
    }
    assert_eq!(render_visible_at(&state, area), initial);
    state.handle_guidance_key_event(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    render_visible(&state);
    assert_eq!(render_visible_at(&state, area), initial);
}

fn render_visible(state: &BedrockState) -> String {
    render_visible_at(state, Rect::new(0, 0, 72, 24))
}

fn render_visible_at(state: &BedrockState, area: Rect) -> String {
    let mut buffer = Buffer::empty(area);
    state.render(area, &mut buffer, /*error*/ None);
    visible_text(&buffer, area)
}

fn visible_text(buffer: &Buffer, area: Rect) -> String {
    let mut rows = (area.top()..area.bottom())
        .map(|row| {
            let mut text = String::new();
            let mut column = area.left();
            while column < area.right() {
                let symbol = crate::terminal_hyperlinks::strip_osc8(buffer[(column, row)].symbol());
                // A wide grapheme also covers the next cell, which only holds a blank placeholder.
                let width = u16::try_from(symbol.width()).unwrap_or(1).max(1);
                text.push_str(&symbol);
                column = column.saturating_add(width);
            }
            text.trim_end().to_string()
        })
        .collect::<Vec<_>>();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows.join("\n")
}

#[test]
fn discovery_prioritizes_profiles_and_groups_other_sign_in_methods() {
    let discovering = BedrockState::discovering(RequestId::Integer(1));
    insta::assert_snapshot!(render_visible(&discovering), @r###"
    > 设置 Amazon Bedrock

      正在检查现有的 AWS 凭据...
    "###);

    let mut configuring = discovering;
    configuring.view = BedrockView::Configuring(RequestId::Integer(2));
    insta::assert_snapshot!(render_visible(&configuring), @r###"
    > 设置 Amazon Bedrock

      正在设置 Amazon Bedrock...

      按 esc 返回
    "###);
    assert!(
        configuring
            .handle_key_event(&KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .is_none()
    );
    assert!(matches!(
        configuring.view,
        BedrockView::Methods(BedrockMethodList::Detected)
    ));

    let profile = BedrockAwsProfile {
        name: "engineering".to_string(),
        region: Some("us-east-2".to_string()),
    };
    let environment = BedrockEnvironmentCredential {
        credential_type: AwsCredentialType::AccessKeys,
        region: Some("us-west-2".to_string()),
    };
    for (profiles, environment_credentials, expected) in [
        (
            vec![profile.clone()],
            vec![environment.clone()],
            vec![
                BedrockMethod::Profile(0),
                BedrockMethod::Environment,
                BedrockMethod::OtherMethods,
            ],
        ),
        (
            vec![
                profile.clone(),
                BedrockAwsProfile {
                    name: "production".to_string(),
                    region: Some("us-west-2".to_string()),
                },
            ],
            vec![environment.clone()],
            vec![
                BedrockMethod::Profile(0),
                BedrockMethod::Profile(1),
                BedrockMethod::Environment,
                BedrockMethod::OtherMethods,
            ],
        ),
        (
            Vec::new(),
            vec![environment],
            vec![BedrockMethod::Environment, BedrockMethod::OtherMethods],
        ),
        (
            Vec::new(),
            Vec::new(),
            vec![
                BedrockMethod::ManualProfile,
                BedrockMethod::AccessKeys,
                BedrockMethod::EnvironmentInstructions,
                BedrockMethod::ApiKey,
            ],
        ),
    ] {
        let state = BedrockState::discovered(BedrockDiscoverResponse {
            profiles,
            environment_credentials,
        });
        assert_eq!(state.methods(), expected);
    }

    let mut profile_and_bearer = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: vec![profile.clone()],
        environment_credentials: vec![BedrockEnvironmentCredential {
            credential_type: AwsCredentialType::BedrockApiKey,
            region: Some("us-east-2".to_string()),
        }],
    });
    assert_eq!(
        profile_and_bearer.methods(),
        vec![
            BedrockMethod::Profile(0),
            BedrockMethod::Environment,
            BedrockMethod::OtherMethods,
        ]
    );
    insta::assert_snapshot!(render_visible(&profile_and_bearer), @r###"
    > 设置 Amazon Bedrock

      检测到 AWS 配置文件：engineering
      区域：us-east-2

    > 1. 使用 engineering 继续
         使用你现有的 AWS 凭据

      2. 使用检测到的凭据继续
         使用服务器环境中的 Bedrock API 密钥

      3. 其他 AWS 登录方式
         使用其他配置文件、访问密钥、环境变量或 Bedrock API 密钥


      按 enter 继续
      按 esc 返回
    "###);
    profile_and_bearer.select_method(BedrockMethod::OtherMethods);
    assert_eq!(
        profile_and_bearer.methods(),
        vec![
            BedrockMethod::ManualProfile,
            BedrockMethod::AccessKeys,
            BedrockMethod::EnvironmentInstructions,
            BedrockMethod::ApiKey,
        ]
    );
    insta::assert_snapshot!(render_visible(&profile_and_bearer), @r"
    > 设置 Amazon Bedrock

      请选择 AWS 认证方式。

    > 1. AWS 配置文件
         使用 AWS SSO 或具名配置文件

      2. AWS 访问密钥
         输入访问密钥 ID 和秘密访问密钥

      3. 环境变量
         使用 shell 中已导出的 AWS 凭据

      4. Bedrock API 密钥
         输入 Bedrock API 密钥


      按 enter 继续
      按 esc 返回
    ");

    let profile_state = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: vec![profile],
        environment_credentials: Vec::new(),
    });
    insta::assert_snapshot!(render_visible(&profile_state), @r###"
    > 设置 Amazon Bedrock

      检测到 AWS 配置文件：engineering
      区域：us-east-2

    > 1. 使用 engineering 继续
         使用你现有的 AWS 凭据

      2. 其他 AWS 登录方式
         使用其他配置文件、访问密钥、环境变量或 Bedrock API 密钥


      按 enter 继续
      按 esc 返回
    "###);

    let multiple_profiles = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: vec![
            BedrockAwsProfile {
                name: "engineering".to_string(),
                region: Some("us-east-2".to_string()),
            },
            BedrockAwsProfile {
                name: "production".to_string(),
                region: Some("us-west-2".to_string()),
            },
        ],
        environment_credentials: Vec::new(),
    });
    insta::assert_snapshot!(render_visible(&multiple_profiles), @r###"
    > 设置 Amazon Bedrock

      请选择一个 AWS 配置文件。

    > 1. engineering
         us-east-2

      2. production
         us-west-2

      3. 其他 AWS 登录方式
         使用其他配置文件、访问密钥、环境变量或 Bedrock API 密钥


      按 enter 继续
      按 esc 返回
    "###);

    let environment_state = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: Vec::new(),
        environment_credentials: vec![BedrockEnvironmentCredential {
            credential_type: AwsCredentialType::AccessKeys,
            region: Some("us-west-2".to_string()),
        }],
    });
    insta::assert_snapshot!(render_visible(&environment_state), @r###"
    > 设置 Amazon Bedrock

      在服务器环境中检测到了 AWS 凭据。

    > 1. 使用检测到的凭据继续

      2. 其他 AWS 登录方式


      按 enter 继续
      按 esc 返回
    "###);

    let empty_state = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: Vec::new(),
        environment_credentials: Vec::new(),
    });
    insta::assert_snapshot!(render_visible(&empty_state), @r"
    > 设置 Amazon Bedrock

      未找到 AWS 凭据。
      请选择 AWS 认证方式。

    > 1. AWS 配置文件
         使用 AWS SSO 或具名配置文件

      2. AWS 访问密钥
         输入访问密钥 ID 和秘密访问密钥

      3. 环境变量
         使用 shell 中已导出的 AWS 凭据

      4. Bedrock API 密钥
         输入 Bedrock API 密钥


      按 enter 继续
      按 esc 返回
    ");

    let mut many_profiles = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: (0..12)
            .map(|index| BedrockAwsProfile {
                name: format!("engineering-{index}"),
                region: Some("us-east-2".to_string()),
            })
            .collect(),
        environment_credentials: Vec::new(),
    });
    many_profiles.highlighted = many_profiles.methods().len() - 1;
    let area = Rect::new(0, 0, 72, 10);
    let mut buffer = Buffer::empty(area);
    many_profiles.render(area, &mut buffer, /*error*/ None);
    let visible = visible_text(&buffer, area);
    assert!(visible.contains("其他 AWS 登录方式"));
    assert!(visible.contains("按 enter 继续"));
    assert!(visible.contains("按 esc 返回"));

    let narrow_area = Rect::new(0, 0, 24, 12);
    let mut narrow_buffer = Buffer::empty(narrow_area);
    empty_state.render(
        narrow_area,
        &mut narrow_buffer,
        Some("AWS credentials unavailable in this terminal".to_string()),
    );
    let narrow_visible = visible_text(&narrow_buffer, narrow_area);
    assert!(narrow_visible.contains("按 enter 继续"));
    assert!(narrow_visible.contains("按 esc 返回"));
    assert!(narrow_visible.contains("AWS credentials"));
    assert!(narrow_visible.contains("unavailable"));
}

#[test]
fn credential_entries_share_region_and_keep_aws_secrets_hidden() {
    for (profiles, environment_credentials, method) in [
        (
            vec![BedrockAwsProfile {
                name: "engineering".to_string(),
                region: None,
            }],
            Vec::new(),
            BedrockMethod::Profile(0),
        ),
        (
            Vec::new(),
            vec![BedrockEnvironmentCredential {
                credential_type: AwsCredentialType::AccessKeys,
                region: None,
            }],
            BedrockMethod::Environment,
        ),
    ] {
        let mut state = BedrockState::discovered(BedrockDiscoverResponse {
            profiles,
            environment_credentials,
        });
        state.select_method(method);
        assert!(matches!(&state.view, BedrockView::RegionEntry { .. }));
        assert!(state.is_text_entry_active());
    }

    let mut access_keys = BedrockState::discovered(BedrockDiscoverResponse {
        profiles: Vec::new(),
        environment_credentials: Vec::new(),
    });
    access_keys.view = BedrockView::AccessKeyEntry {
        values: [
            "AKIAEXAMPLE".into(),
            "secret-value".into(),
            "session-value".into(),
        ],
        selected_field: 1,
    };
    let visible = render_visible(&access_keys);
    insta::assert_snapshot!(visible, @r###"
    > 设置 Amazon Bedrock

      输入你的 AWS 访问密钥。

      AWS 访问密钥 ID：AKIAEXAMPLE
    > AWS 秘密访问密钥：•••••••••••e
      AWS 会话令牌（可选）：•••••••••••••

      按 enter 继续
      按 esc 返回
    "###);
    assert!(visible.contains("AKIAEXAMPLE"));
    assert!(visible.contains("AWS 秘密访问密钥：•••••••••••e"));
    assert!(!visible.contains("secret-value"));
    assert!(!visible.contains("session-value"));

    access_keys.handle_key_event(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(render_visible(&access_keys).contains("AWS 秘密访问密钥：••••••••••••x"));

    access_keys.handle_key_event(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let visible = render_visible(&access_keys);
    insta::assert_snapshot!(visible, @r###"
    > 设置 Amazon Bedrock

      输入你的 AWS 访问密钥。

      AWS 访问密钥 ID：AKIAEXAMPLE
      AWS 秘密访问密钥：•••••••••••••
    > AWS 会话令牌（可选）：••••••••••••e

      按 enter 继续
      按 esc 返回
    "###);
    assert!(!visible.contains("secret-value"));
    assert!(!visible.contains("session-value"));

    access_keys.view = BedrockView::ApiKeyEntry("old-key".into());
    access_keys.handle_key_event(&KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    for _ in 0..3 {
        access_keys.handle_key_event(&KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    }
    access_keys.handle_key_event(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    access_keys.active_input_mut().unwrap().paste("bedrock-api");
    assert_eq!(
        access_keys.active_input_mut().unwrap().value().as_deref(),
        Some("bedrock-api-key")
    );
    access_keys.handle_key_event(&KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let visible = render_visible(&access_keys);
    insta::assert_snapshot!(visible, @r###"
    > 设置 Amazon Bedrock

      输入你的 Amazon Bedrock API 密钥。

      Bedrock API 密钥：••••••••••••••y

      按 enter 继续
      按 esc 返回
    "###);
    assert!(!visible.contains("bedrock-api-key"));
    access_keys.handle_key_event(&KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
    assert!(render_visible(&access_keys).contains("Bedrock API 密钥：•••••••••••••••z"));

    access_keys.view = BedrockView::ProfileEntry("engineering".into());
    insta::assert_snapshot!(render_visible(&access_keys), @r###"
    > 设置 Amazon Bedrock

      输入你的 AWS 配置文件名称。

      AWS 配置文件：engineering

      按 enter 继续
      按 esc 返回
    "###);

    access_keys.enter_region(BedrockCredential::Environment, "us-west-1");
    insta::assert_snapshot!(render_visible(&access_keys), @r###"
    > 设置 Amazon Bedrock

      输入 Amazon Bedrock 要使用的 AWS 区域。

      AWS 区域：us-west-1

      按 enter 继续
      按 esc 返回
    "###);

    access_keys.view = BedrockView::EnvironmentInstructions;
    insta::assert_snapshot!(render_visible(&access_keys), @r###"
    > 设置 Amazon Bedrock

      导出 AWS 凭据后，在同一个 shell 中运行 `naicode --no-daemon`。

      设置指南：https://learn.chatgpt.com/docs/amazon-bedrock

    > 1. 选择其他登录方式


      按 enter 继续
      按 esc 返回
    "###);

    for view in [
        BedrockView::ProfileEntry(ProviderInput::default()),
        BedrockView::ApiKeyEntry(ProviderInput::default()),
        BedrockView::RegionEntry {
            credential: BedrockCredential::Environment,
            value: ProviderInput::default(),
        },
        BedrockView::AccessKeyEntry {
            values: Default::default(),
            selected_field: 0,
        },
    ] {
        access_keys.view = view;
        assert!(access_keys.is_text_entry_active());
    }

    for credential in [
        BedrockCredential::Profile("engineering".to_string()),
        BedrockCredential::Environment,
        BedrockCredential::AccessKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "secret-value".to_string(),
            session_token: None,
        },
        BedrockCredential::ApiKey("bedrock-api-key".to_string()),
    ] {
        access_keys.enter_region(credential, "us-west-1");
        assert!(matches!(
            &access_keys.view,
            BedrockView::RegionEntry { value, .. } if value.value().as_deref() == Some("us-west-1")
        ));
    }
}
