use super::*;
use codex_app_server_protocol::JSONRPCErrorError;
use pretty_assertions::assert_eq;

#[test]
fn user_verification_errors_use_typed_reasons_without_raw_provider_diagnostics() {
    let error = TypedRequestError::Server {
        method: "userVerification/verify".to_string(),
        source: JSONRPCErrorError {
            code: -32603,
            message: "private native provider diagnostics".to_string(),
            data: Some(serde_json::json!({ "type": "unavailable", "reason": "credentialMissing" })),
        },
    };
    assert_eq!(
        verification_failure(&error).message,
        "本地 NaiCode 程序中没有可用的用户验证凭据。"
    );
    let malformed = TypedRequestError::Server {
        method: "userVerification/verify".to_string(),
        source: JSONRPCErrorError {
            code: -32603,
            message: "private native provider diagnostics".to_string(),
            data: Some(
                serde_json::json!({ "type": "unavailable", "reason": "secret native failure" }),
            ),
        },
    };
    assert_eq!(
        verification_failure(&malformed).message,
        "本地 NaiCode 程序无法完成用户验证。"
    );
}

#[test]
fn unavailable_reasons_use_device_and_session_neutral_copy() {
    for (reason, expected) in [
        (
            "biometricsUnavailable",
            "此设备当前无法使用生物识别验证。",
        ),
        (
            "providerUnavailable",
            "此请求无法进行用户验证。",
        ),
    ] {
        let error = TypedRequestError::Server {
            method: "userVerification/verify".to_string(),
            source: JSONRPCErrorError {
                code: -32603,
                message: "private native provider diagnostics".to_string(),
                data: Some(serde_json::json!({ "type": "unavailable", "reason": reason })),
            },
        };
        assert_eq!(verification_failure(&error).message, expected);
    }
}
