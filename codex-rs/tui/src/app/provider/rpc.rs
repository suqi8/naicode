//! Provider catalog and config writes used by the settings panel and sign-in wizard.

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ConfigWriteResponse;
use codex_app_server_protocol::ModelProviderConfigWriteParams;
use codex_app_server_protocol::ModelProviderConfigWriteResponse;
use codex_app_server_protocol::ModelProviderDefaultSetParams;
use codex_app_server_protocol::ModelProviderListParams;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_app_server_protocol::ModelProviderSummary;
use codex_app_server_protocol::ProviderSettingsPatch;
use codex_app_server_protocol::RequestId;
use uuid::Uuid;

pub(crate) const UNCONFIRMED_CREATE: &str =
    "无法确认是否已保存。请先检查提供方列表，再决定是否重新添加。";

pub(crate) enum ProviderWrite {
    Saved(ModelProviderSummary),
    UnconfirmedCreate,
}

pub(crate) async fn list_providers(
    handle: &AppServerRequestHandle,
) -> Result<ModelProviderListResponse, String> {
    handle
        .request_typed(ClientRequest::ModelProviderList {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: ModelProviderListParams {},
        })
        .await
        .map_err(request_error)
}

pub(crate) async fn write_provider(
    handle: &AppServerRequestHandle,
    params: ModelProviderConfigWriteParams,
) -> Result<ProviderWrite, String> {
    let create = matches!(&params.settings, ProviderSettingsPatch::CustomGateway(gateway) if gateway.provider_id.is_none());
    match handle
        .request_typed::<ModelProviderConfigWriteResponse>(
            ClientRequest::ModelProviderConfigWrite {
                request_id: RequestId::String(Uuid::new_v4().to_string()),
                params,
            },
        )
        .await
    {
        Ok(response) => Ok(ProviderWrite::Saved(response.provider)),
        // A lost reply or a failed read-back can follow a committed write.
        Err(err)
            if create
                && match &err {
                    TypedRequestError::Server { source, .. } => source.code == -32603,
                    TypedRequestError::Transport { .. } | TypedRequestError::Deserialize { .. } => {
                        true
                    }
                } =>
        {
            Ok(ProviderWrite::UnconfirmedCreate)
        }
        Err(TypedRequestError::Server { source, .. }) => Err(source.message),
        Err(err) => Err(err.to_string()),
    }
}

pub(crate) async fn set_default_provider(
    handle: &AppServerRequestHandle,
    id: &str,
) -> Result<ConfigWriteResponse, TypedRequestError> {
    handle
        .request_typed(ClientRequest::ModelProviderDefaultSet {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: ModelProviderDefaultSetParams {
                provider_id: id.into(),
            },
        })
        .await
}

pub(crate) fn override_reason(response: ConfigWriteResponse) -> String {
    response
        .overridden_metadata
        .map(|metadata| metadata.message)
        .unwrap_or_else(|| "该选择被优先级更高的设置覆盖。".into())
}

pub(super) fn request_error(err: TypedRequestError) -> String {
    if unsupported_method(&err) {
        return "请更新所连接的应用服务器以浏览模型提供方。".into();
    }
    format!("无法加载模型提供方：{err}")
}

pub(super) fn unsupported_method(err: &TypedRequestError) -> bool {
    matches!(err, TypedRequestError::Server { method, source }
        if source.code == -32601
            || (source.code == -32600
                && source
                    .message
                    .starts_with(&format!("Invalid request: unknown variant `{method}`"))))
}
