use super::*;
use pretty_assertions::assert_eq;

#[test]
fn parses_positional_values_switches_and_quoted_arguments() {
    let parsed = parse(
        "'team review' item --reviewer user --speed=fast --clear --no-colors -- --literal",
        &["--reviewer", "--speed"],
        &["--clear"],
        &["colors"],
    )
    .expect("valid command arguments");

    assert_eq!(
        parsed,
        ParsedCommandArgs {
            positionals: vec!["team review".into(), "item".into(), "--literal".into()],
            named: vec![
                NamedArgument {
                    name: "--reviewer".into(),
                    value: NamedArgumentValue::Value("user".into()),
                },
                NamedArgument {
                    name: "--speed".into(),
                    value: NamedArgumentValue::Value("fast".into()),
                },
                NamedArgument {
                    name: "--clear".into(),
                    value: NamedArgumentValue::Switch,
                },
                NamedArgument {
                    name: "--colors".into(),
                    value: NamedArgumentValue::Boolean { value: false },
                },
            ],
        }
    );
    assert_eq!(parsed.value("--reviewer"), Some("user"));
    assert!(parsed.has_switch("--clear"));
    assert_eq!(parsed.boolean("colors"), Some(false));
}

#[test]
fn rejects_invalid_named_arguments() {
    for (args, expected) in [
        (
            "--reviewer",
            "命令设置 `--reviewer` 需要一个值。",
        ),
        (
            "--clear=yes",
            "命令设置 `--clear` 不接受值。",
        ),
        (
            "--clear --clear",
            "命令设置 `--clear` 被重复指定。",
        ),
        (
            "--colors --no-colors",
            "--colors 与 --no-colors 只能指定其一。",
        ),
        ("--unknown", "未知的命令设置 `--unknown`。"),
        (
            "'unfinished",
            "命令参数无效，请检查引号。",
        ),
    ] {
        assert_eq!(
            parse(args, &["--reviewer"], &["--clear"], &["colors"]),
            Err(expected.to_string())
        );
    }
}
