//! 面向 Agent 的应用服务。此模块树不得依赖 rmcp、egui 或 tokio。

pub mod coordinates;
pub mod document;
pub mod dto;
pub mod error;
pub mod queries;
pub mod revision;

use std::borrow::Cow;
use std::io::Write;

use serde::de::DeserializeOwned;
use serde_json::Value;

use document::Document;
use dto::{ApiRequest, ApiResponse, MAX_REQUEST_BYTES, PROTOCOL};
use error::ApiError;

const PROJECT_GET_FIELDS: &[&str] = &["protocol", "include_path", "include_recent_runs"];
const ARRANGEMENT_GET_FIELDS: &[&str] = &["protocol", "from", "to", "track_ids"];
const CLIP_GET_FIELDS: &[&str] = &["protocol", "clip_id", "limit", "cursor"];
const INSTRUMENTS_LIST_FIELDS: &[&str] = &["protocol", "limit", "cursor"];
const PROJECT_CHECK_FIELDS: &[&str] = &["protocol", "range", "track_ids", "limit", "cursor"];

/// 唯一业务入口。MCP、未来 CLI 和 GUI attach 都走这里，不在传输层复制领域规则。
pub fn execute(request: &ApiRequest, document: &dyn Document) -> ApiResponse {
    let rev = document.revision();
    match execute_inner(request, document) {
        Ok(data) => ApiResponse::success(rev, data),
        Err(error) => ApiResponse::failure(rev, error),
    }
}

fn execute_inner(
    request: &ApiRequest,
    document: &dyn Document,
) -> Result<serde_json::Value, ApiError> {
    let arguments = normalize_arguments(&request.arguments);
    check_protocol(arguments.as_ref())?;
    check_request_size(arguments.as_ref())?;

    match request.tool.as_str() {
        "project_get" => {
            let input = decode(arguments.as_ref(), PROJECT_GET_FIELDS)?;
            to_value(queries::project::project_get(document, input))
        }
        "arrangement_get" => {
            let input = decode(arguments.as_ref(), ARRANGEMENT_GET_FIELDS)?;
            to_value(queries::arrangement::arrangement_get(document, input)?)
        }
        "clip_get" => {
            let input = decode(arguments.as_ref(), CLIP_GET_FIELDS)?;
            to_value(queries::clip::clip_get(document, input)?)
        }
        "instruments_list" => {
            let input = decode(arguments.as_ref(), INSTRUMENTS_LIST_FIELDS)?;
            to_value(queries::project::instruments_list(document, input)?)
        }
        "project_check" => {
            let input = decode(arguments.as_ref(), PROJECT_CHECK_FIELDS)?;
            to_value(queries::check::project_check(document, input)?)
        }
        other => Err(ApiError::not_supported(format!(
            "未知或当前模式未开放工具 `{other}`；请用 tools/list 查询实际能力"
        ))),
    }
}

fn normalize_arguments(arguments: &Value) -> Cow<'_, Value> {
    if arguments.is_null() {
        Cow::Owned(Value::Object(serde_json::Map::new()))
    } else {
        Cow::Borrowed(arguments)
    }
}

/// 只计数、不分配完整序列化缓冲区；超过限制时让 serializer 尽早停止。
struct RequestSizeWriter {
    bytes: usize,
}

impl Write for RequestSizeWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.bytes = self.bytes.saturating_add(buffer.len());
        if self.bytes > MAX_REQUEST_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "MCP 工具参数超过大小上限",
            ));
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn check_request_size(arguments: &Value) -> Result<(), ApiError> {
    let mut writer = RequestSizeWriter { bytes: 0 };
    match serde_json::to_writer(&mut writer, arguments) {
        Ok(()) => Ok(()),
        Err(_) if writer.bytes > MAX_REQUEST_BYTES => Err(ApiError::too_large(format!(
            "工具参数超过单次上限 {MAX_REQUEST_BYTES} 字节"
        ))),
        Err(error) => Err(ApiError::internal(format!("读取请求体失败：{error}"))),
    }
}

fn check_protocol(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Err(ApiError::invalid_arg("工具参数必须是 JSON object"));
    };
    if let Some(protocol) = object.get("protocol") {
        let Some(protocol) = protocol.as_str() else {
            return Err(ApiError::invalid_field("protocol", "protocol 必须是字符串"));
        };
        if protocol != PROTOCOL {
            return Err(ApiError::unsupported_protocol(protocol));
        }
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(arguments: &Value, allowed: &[&str]) -> Result<T, ApiError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ApiError::invalid_arg("工具参数必须是 JSON object"))?;
    if let Some(field) = object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        return Err(ApiError::unknown_field(field, allowed));
    }
    serde_path_to_error::deserialize(arguments).map_err(|error| {
        let path = error.path().to_string();
        let message = error.into_inner().to_string();
        if let Some(field) = message
            .strip_prefix("unknown field `")
            .and_then(|rest| rest.split('`').next())
        {
            let field_suffix = format!(".{field}");
            let owner_path = path.strip_suffix(&field_suffix).unwrap_or(path.as_str());
            let nested_allowed: &[&str] = if owner_path == "range" {
                &["from", "to"]
            } else {
                &["tick"]
            };
            let mut nested = ApiError::unknown_field(field, nested_allowed);
            nested.field = Some(if path.is_empty() {
                field.to_owned()
            } else if path == field || path.ends_with(&format!(".{field}")) {
                path
            } else {
                format!("{path}.{field}")
            });
            return nested;
        }
        if path.is_empty() {
            ApiError::invalid_arg(message)
        } else {
            ApiError::invalid_field(path, message)
        }
    })
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|error| ApiError::internal(format!("序列化响应失败：{error}")))
}

#[cfg(test)]
mod tests;
