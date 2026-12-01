//! Keeps safe display messages and bounded categories for local verification failures.

use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::UserVerificationCancellationReason;
use codex_app_server_protocol::UserVerificationErrorDetails;
use codex_app_server_protocol::UserVerificationFailureReason;
use codex_app_server_protocol::UserVerificationInvalidRequestReason;
use codex_app_server_protocol::UserVerificationUnavailableReason;

use crate::app_command::UserVerificationFailure;

pub(super) fn verification_failure(error: &TypedRequestError) -> UserVerificationFailure {
    let TypedRequestError::Server { source, .. } = error else {
        return UserVerificationFailure {
            message: "无法通过本地 NaiCode 程序完成用户验证。",
            details: UserVerificationErrorDetails::Failed {
                reason: UserVerificationFailureReason::ServiceError,
            },
        };
    };
    let details = source
        .data
        .clone()
        .and_then(|data| serde_json::from_value::<UserVerificationErrorDetails>(data).ok());
    let message = match details {
        Some(UserVerificationErrorDetails::InvalidRequest {
            reason: UserVerificationInvalidRequestReason::InvalidParams,
        }) => "本地 NaiCode 程序无法验证此请求。",
        Some(UserVerificationErrorDetails::Unavailable {
            reason: UserVerificationUnavailableReason::CredentialMissing,
        }) => "本地 NaiCode 程序中没有可用的用户验证凭据。",
        Some(UserVerificationErrorDetails::Unavailable {
            reason: UserVerificationUnavailableReason::BiometricsUnavailable,
        }) => "此设备当前无法使用生物识别验证。",
        Some(UserVerificationErrorDetails::Unavailable {
            reason: UserVerificationUnavailableReason::ProviderUnavailable,
        }) => "此请求无法进行用户验证。",
        Some(UserVerificationErrorDetails::Cancelled {
            reason: UserVerificationCancellationReason::UserCancelled,
        }) => "用户验证已取消。",
        Some(UserVerificationErrorDetails::Cancelled {
            reason: UserVerificationCancellationReason::Interrupted,
        }) => "用户验证已中断。",
        Some(UserVerificationErrorDetails::Failed {
            reason: UserVerificationFailureReason::AuthenticationFailed,
        }) => "生物识别验证未通过，请求已取消。",
        Some(UserVerificationErrorDetails::Failed {
            reason: UserVerificationFailureReason::Timeout,
        }) => "用户验证超时，请求已取消。",
        Some(UserVerificationErrorDetails::Failed {
            reason: UserVerificationFailureReason::ProviderError,
        })
        | Some(UserVerificationErrorDetails::Failed {
            reason: UserVerificationFailureReason::ServiceError,
        })
        | None => "本地 NaiCode 程序无法完成用户验证。",
    };
    UserVerificationFailure {
        message,
        details: details.unwrap_or(UserVerificationErrorDetails::Failed {
            reason: UserVerificationFailureReason::ServiceError,
        }),
    }
}

#[cfg(test)]
#[path = "user_verification_errors_tests.rs"]
mod tests;
