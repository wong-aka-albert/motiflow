//! `motiflow/1` 的公共数据类型。
//!
//! 这里的类型是对外契约，不复用工程的 serde/bincode 表示。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::time::Tick;

pub const PROTOCOL: &str = "motiflow/1";
pub const PPQ: i64 = motiflow_core::time::PPQ;
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// 工程绝对位置。文本使用 1-based 的 `bar.beat.tick`。
#[derive(Clone, Debug, JsonSchema)]
#[serde(untagged)]
pub enum PositionInput {
    Text(String),
    Ticks(TickInput),
}

impl<'de> Deserialize<'de> for PositionInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(text) => Ok(Self::Text(text)),
            value @ serde_json::Value::Object(_) => serde_json::from_value(value)
                .map(Self::Ticks)
                .map_err(serde::de::Error::custom),
            _ => Err(serde::de::Error::custom(
                "位置应为 bar.beat.tick 字符串或 {tick} 对象",
            )),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TickInput {
    pub tick: i64,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct Position {
    pub tick: i64,
    pub text: String,
}

impl Position {
    pub fn new(tick: Tick, text: String) -> Self {
        Self { tick: tick.0, text }
    }
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct RangeView {
    pub from: Position,
    pub to: Position,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct ValueRange {
    pub min: i64,
    pub max: i64,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct LoopView {
    pub start: Position,
    pub end: Position,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct ChangeCounts {
    pub clips: usize,
    pub notes: usize,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct MutationReport {
    pub added: ChangeCounts,
    pub updated: ChangeCounts,
    pub removed: ChangeCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected_range: Option<RangeView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjustments: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance_events_kept: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance_events_cleared: Option<usize>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct WriteWarning {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct WriteEffects {
    pub project: String,
    pub audio_sync: String,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct UndoView {
    pub layers: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// MCP/内部 attach 共用的业务请求。`arguments` 保持原始 JSON，以便协议检查
/// 先于具体 DTO 的未知字段检查。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    pub tool: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ApiResponse {
    pub ok: bool,
    pub protocol: String,
    pub rev: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::api::error::ApiError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<MutationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<WriteWarning>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<WriteEffects>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo: Option<UndoView>,
}

/// 只用于给每个工具生成精确的 outputSchema；线上响应统一由 `ApiResponse` 擦除 data
/// 类型，避免 transport 反向影响业务返回类型。
#[allow(dead_code)]
#[derive(JsonSchema)]
pub struct ApiResponseSchema<T> {
    pub ok: bool,
    pub protocol: String,
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::api::error::ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<MutationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<WriteWarning>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<WriteEffects>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<UndoView>,
}

impl ApiResponse {
    pub fn success<T: Serialize>(rev: u64, data: T) -> Self {
        match serde_json::to_value(data) {
            Ok(data) => Self {
                ok: true,
                protocol: PROTOCOL.to_owned(),
                rev,
                data: Some(data),
                error: None,
                changed: None,
                report: None,
                warnings: None,
                effects: None,
                undo: None,
            },
            Err(error) => Self::failure(
                rev,
                crate::api::error::ApiError::internal(format!("序列化响应失败：{error}")),
            ),
        }
    }

    pub fn write_success(
        rev: u64,
        data: serde_json::Value,
        changed: bool,
        dry_run: bool,
        report: MutationReport,
        undo: UndoView,
        warnings: Vec<WriteWarning>,
    ) -> Self {
        Self {
            ok: true,
            protocol: PROTOCOL.to_owned(),
            rev,
            data: Some(data),
            error: None,
            changed: Some(changed),
            report: Some(report),
            warnings: Some(warnings),
            effects: Some(WriteEffects {
                project: if dry_run {
                    "preview_only"
                } else if changed {
                    "applied_and_verified"
                } else {
                    "unchanged"
                }
                .to_owned(),
                // 独立 stdio 没有音频宿主；不能把内存提交冒充成声音已同步。
                audio_sync: "not_applicable".to_owned(),
            }),
            undo: Some(undo),
        }
    }

    pub fn failure(rev: u64, error: crate::api::error::ApiError) -> Self {
        Self {
            ok: false,
            protocol: PROTOCOL.to_owned(),
            rev,
            data: None,
            error: Some(error),
            changed: None,
            report: None,
            warnings: None,
            effects: None,
            undo: None,
        }
    }
}
