//! 面向 Agent 的应用服务。此模块树不得依赖 rmcp、egui 或 tokio。

pub mod commands;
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
use dto::{
    ApiRequest, ApiResponse, MAX_REQUEST_BYTES, MutationReport, PROTOCOL, UndoView, WriteWarning,
};
use error::ApiError;

const PROJECT_GET_FIELDS: &[&str] = &["protocol", "include_path", "include_recent_runs"];
const ARRANGEMENT_GET_FIELDS: &[&str] = &["protocol", "from", "to", "track_ids"];
const CLIP_GET_FIELDS: &[&str] = &["protocol", "clip_id", "limit", "cursor"];
const INSTRUMENTS_LIST_FIELDS: &[&str] = &["protocol", "limit", "cursor"];
const PROJECT_CHECK_FIELDS: &[&str] = &["protocol", "range", "track_ids", "limit", "cursor"];
const CLIP_CREATE_FIELDS: &[&str] = &[
    "protocol",
    "track_id",
    "name",
    "at",
    "length_bars",
    "length",
    "notes",
    "if_rev",
    "dry_run",
    "label",
];
const CLIP_WRITE_FIELDS: &[&str] = &[
    "protocol",
    "clip_id",
    "if_content_rev",
    "if_placement_rev",
    "performance",
    "notes",
    "dry_run",
    "label",
];
const CLIP_UPDATE_FIELDS: &[&str] = &[
    "protocol",
    "clip_id",
    "name",
    "at",
    "length_bars",
    "length",
    "target_track_id",
    "if_rev",
    "if_placement_rev",
    "dry_run",
    "label",
];
const TRACK_REORDER_FIELDS: &[&str] = &[
    "protocol", "track_id", "to_index", "if_rev", "dry_run", "label",
];
const TRACK_ADD_FIELDS: &[&str] = &[
    "protocol",
    "name",
    "kind",
    "instrument_id",
    "if_rev",
    "dry_run",
    "label",
];
const TRACK_UPDATE_FIELDS: &[&str] = &[
    "protocol",
    "track_id",
    "name",
    "muted",
    "solo",
    "armed",
    "volume",
    "pan",
    "color",
    "instrument_id",
    "if_rev",
    "dry_run",
    "label",
];
const TRACK_DELETE_FIELDS: &[&str] = &["protocol", "track_id", "if_rev", "dry_run", "label"];
const CLIP_DELETE_FIELDS: &[&str] = &["protocol", "clip_id", "if_rev", "dry_run", "label"];
const NOTES_ADD_FIELDS: &[&str] = &[
    "protocol",
    "clip_id",
    "if_content_rev",
    "if_placement_rev",
    "notes",
    "dry_run",
    "label",
];
const NOTES_UPDATE_FIELDS: &[&str] = &[
    "protocol",
    "clip_id",
    "if_content_rev",
    "if_placement_rev",
    "selection",
    "set",
    "dry_run",
    "label",
];
const NOTES_DELETE_FIELDS: &[&str] = &[
    "protocol",
    "clip_id",
    "if_content_rev",
    "if_placement_rev",
    "selection",
    "dry_run",
    "label",
];
const PROJECT_SAVE_FIELDS: &[&str] = &["protocol", "path", "overwrite", "dry_run"];
const PROJECT_OPEN_FIELDS: &[&str] = &["protocol", "path", "discard_changes"];
const PROJECT_UPDATE_FIELDS: &[&str] = &[
    "protocol",
    "tempo",
    "meter",
    "key",
    "length_bars",
    "loop_range",
    "if_rev",
    "dry_run",
    "label",
];
const PROJECT_CREATE_FIELDS: &[&str] = &[
    "protocol",
    "bpm",
    "meter",
    "key",
    "length_bars",
    "discard_changes",
    "dry_run",
];
const INSTRUMENT_ADD_FIELDS: &[&str] = &["protocol", "path", "dry_run"];

/// 全部已开放工具名，顺序即 `tools/list` 的顺序。
///
/// 这是**唯一一份**工具名清单：MCP 注册表（`motiflow-app` 的 `mcp::registry`）
/// 引用它来给每个工具挂 schema，`project_get.features` 也必须覆盖它们
/// （见 `tests::project_features_cover_every_registered_tool`）。
pub const TOOL_NAMES: [&str; 21] = [
    "project_get",
    "arrangement_get",
    "clip_get",
    "instruments_list",
    "project_check",
    "clip_create",
    "clip_write",
    "clip_update",
    "clip_delete",
    "track_reorder",
    "track_add",
    "track_update",
    "track_delete",
    "notes_add",
    "notes_update",
    "notes_delete",
    "project_save",
    "project_open",
    "instrument_add",
    "project_update",
    "project_create",
];

pub(crate) struct WriteExecution {
    pub data: Value,
    pub changed: bool,
    pub dry_run: bool,
    pub report: MutationReport,
    pub undo: UndoView,
    pub warnings: Vec<WriteWarning>,
}

enum Execution {
    Read(Value),
    Write(Box<WriteExecution>),
}

/// 唯一业务入口。MCP、未来 CLI 和 GUI attach 都走这里，不在传输层复制领域规则。
pub fn execute(request: &ApiRequest, document: &mut dyn Document) -> ApiResponse {
    let result = execute_inner(request, document);
    // 写命令成功后的 rev 必须读提交后的 Session；失败的工作副本不会推进它。
    let rev = document.revision();
    match result {
        Ok(Execution::Read(data)) => ApiResponse::success(rev, data),
        Ok(Execution::Write(write)) => ApiResponse::write_success(
            rev,
            write.data,
            write.changed,
            write.dry_run,
            write.report,
            write.undo,
            write.warnings,
        ),
        Err(error) => ApiResponse::failure(rev, error),
    }
}

fn execute_inner(request: &ApiRequest, document: &mut dyn Document) -> Result<Execution, ApiError> {
    let arguments = normalize_arguments(&request.arguments);
    check_protocol(arguments.as_ref())?;
    check_request_size(arguments.as_ref())?;

    match request.tool.as_str() {
        "project_get" => {
            let input = decode(arguments.as_ref(), PROJECT_GET_FIELDS)?;
            to_value(queries::project::project_get(document, input)).map(Execution::Read)
        }
        "arrangement_get" => {
            let input = decode(arguments.as_ref(), ARRANGEMENT_GET_FIELDS)?;
            to_value(queries::arrangement::arrangement_get(document, input)?).map(Execution::Read)
        }
        "clip_get" => {
            let input = decode(arguments.as_ref(), CLIP_GET_FIELDS)?;
            to_value(queries::clip::clip_get(document, input)?).map(Execution::Read)
        }
        "instruments_list" => {
            let input = decode(arguments.as_ref(), INSTRUMENTS_LIST_FIELDS)?;
            to_value(queries::project::instruments_list(document, input)?).map(Execution::Read)
        }
        "project_check" => {
            let input = decode(arguments.as_ref(), PROJECT_CHECK_FIELDS)?;
            to_value(queries::check::project_check(document, input)?).map(Execution::Read)
        }
        "clip_create" => {
            let input = decode(arguments.as_ref(), CLIP_CREATE_FIELDS)?;
            commands::clips::clip_create(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "clip_write" => {
            let input = decode(arguments.as_ref(), CLIP_WRITE_FIELDS)?;
            commands::clips::clip_write(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "clip_update" => {
            let input = decode(arguments.as_ref(), CLIP_UPDATE_FIELDS)?;
            commands::clips::clip_update(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "clip_delete" => {
            let input = decode(arguments.as_ref(), CLIP_DELETE_FIELDS)?;
            commands::clips::clip_delete(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "track_reorder" => {
            let input = decode(arguments.as_ref(), TRACK_REORDER_FIELDS)?;
            commands::tracks::track_reorder(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "track_add" => {
            let input = decode(arguments.as_ref(), TRACK_ADD_FIELDS)?;
            commands::tracks::track_add(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "track_update" => {
            let input = decode(arguments.as_ref(), TRACK_UPDATE_FIELDS)?;
            commands::tracks::track_update(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "track_delete" => {
            let input = decode(arguments.as_ref(), TRACK_DELETE_FIELDS)?;
            commands::tracks::track_delete(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "notes_add" => {
            let input = decode(arguments.as_ref(), NOTES_ADD_FIELDS)?;
            commands::notes::notes_add(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "notes_update" => {
            let input = decode(arguments.as_ref(), NOTES_UPDATE_FIELDS)?;
            commands::notes::notes_update(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "notes_delete" => {
            let input = decode(arguments.as_ref(), NOTES_DELETE_FIELDS)?;
            commands::notes::notes_delete(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "project_save" => {
            let input = decode(arguments.as_ref(), PROJECT_SAVE_FIELDS)?;
            commands::project::project_save(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "project_open" => {
            let input = decode(arguments.as_ref(), PROJECT_OPEN_FIELDS)?;
            commands::project::project_open(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "project_update" => {
            let input = decode(arguments.as_ref(), PROJECT_UPDATE_FIELDS)?;
            commands::project::project_update(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "project_create" => {
            let input = decode(arguments.as_ref(), PROJECT_CREATE_FIELDS)?;
            commands::project::project_create(document, input)
                .map(|write| Execution::Write(Box::new(write)))
        }
        "instrument_add" => {
            let input = decode(arguments.as_ref(), INSTRUMENT_ADD_FIELDS)?;
            commands::instruments::instrument_add(document, input)
                .map(|write| Execution::Write(Box::new(write)))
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
            } else if owner_path == "selection.filter" {
                &[
                    "from",
                    "to",
                    "pitches",
                    "pitch_range",
                    "velocity_min",
                    "velocity_max",
                ]
            } else if owner_path == "selection.all" {
                &[]
            } else if owner_path == "set"
                || (owner_path.starts_with("notes[") && owner_path.ends_with(']'))
            {
                &["offset", "pitch", "duration", "velocity"]
            } else if owner_path == "loop_range" {
                &["start", "end"]
            } else if owner_path.starts_with("tempo[") && owner_path.ends_with(']') {
                &["at", "bpm", "curve"]
            } else if owner_path.starts_with("meter[") && owner_path.ends_with(']') {
                &["at", "time_signature"]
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
        // serde 的 `missing field` 必须带上字段名，不能退化成没有 field 的
        // invalid_arg：根字段就是字段名，嵌套则保留 serde_path_to_error 的完整路径。
        if let Some(field) = message
            .strip_prefix("missing field `")
            .and_then(|rest| rest.split('`').next())
        {
            let is_root = path.is_empty() || path == ".";
            let field_path = if is_root {
                field.to_owned()
            } else if path.ends_with(&format!(".{field}")) {
                path.to_string()
            } else {
                format!("{path}.{field}")
            };
            return ApiError::invalid_field(field_path, format!("缺少必填字段 `{field}`"));
        }
        if path.is_empty() || path == "." {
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
mod project_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_tests;
