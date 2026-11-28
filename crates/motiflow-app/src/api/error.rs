//! 稳定的机器错误码与恢复提示。

use schemars::JsonSchema;
use serde::Serialize;

use super::dto::PROTOCOL;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArg,
    UnsupportedProtocol,
    TrackMissing,
    ClipMissing,
    StaleRevision,
    TimelineBadMeter,
    TooLarge,
    NotSupported,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArg => "invalid_arg",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::TrackMissing => "track.missing",
            Self::ClipMissing => "clip.missing",
            Self::StaleRevision => "stale_revision",
            Self::TimelineBadMeter => "timeline.bad_meter",
            Self::TooLarge => "too_large",
            Self::NotSupported => "not_supported",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    ChangeArguments,
    Reread,
    QueryFeatures,
    ContactUser,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct ErrorLocation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct ApiErrorDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#where: Option<ErrorLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_rev: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_content_rev: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_placement_rev: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_values: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ApiError {
    /// 字符串形式与 `code` 枚举一一对应；使用字符串是为同一主版本可以新增错误码。
    pub code: String,
    pub message: String,
    pub retry_safe: bool,
    pub recovery: Recovery,
    /// 可选诊断集中装箱，避免每个查询的 Result::Err 都携带 288 字节。
    /// flatten 保证这只是内部布局优化，线上错误 JSON 不变。
    #[serde(flatten)]
    details: Box<ApiErrorDetails>,
}

impl std::ops::Deref for ApiError {
    type Target = ApiErrorDetails;

    fn deref(&self) -> &Self::Target {
        &self.details
    }
}

impl std::ops::DerefMut for ApiError {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.details
    }
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>, recovery: Recovery) -> Self {
        Self {
            code: code.as_str().to_owned(),
            message: message.into(),
            retry_safe: false,
            recovery,
            details: Box::new(ApiErrorDetails::default()),
        }
    }

    pub fn invalid_arg(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArg, message, Recovery::ChangeArguments)
    }

    pub fn invalid_field(field: impl Into<String>, message: impl Into<String>) -> Self {
        let mut error = Self::invalid_arg(message);
        error.field = Some(field.into());
        error
    }

    pub fn unknown_field(field: &str, allowed: &[&str]) -> Self {
        let mut error = Self::invalid_field(field, format!("未知字段 `{field}`"));
        error.allowed_fields = Some(allowed.iter().map(|field| (*field).to_owned()).collect());
        error.hint = Some("删除未知字段；字段兼容性由 protocol 显式协商".to_owned());
        error
    }

    pub fn unsupported_protocol(actual: &str) -> Self {
        let mut error = Self::new(
            ErrorCode::UnsupportedProtocol,
            format!("不支持业务协议 `{actual}`"),
            Recovery::ChangeArguments,
        );
        error.field = Some("protocol".to_owned());
        error.supported = Some(vec![PROTOCOL.to_owned()]);
        error.hint = Some(format!("改用 `{PROTOCOL}`；省略 protocol 等价于该版本"));
        error
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::TooLarge, message, Recovery::ChangeArguments)
    }

    pub fn invalid_meter_map() -> Self {
        let mut error = Self::new(
            ErrorCode::TimelineBadMeter,
            "工程拍号表无效，无法安全解析检查范围或输出音乐坐标",
            Recovery::ContactUser,
        );
        error.field = Some("meter".to_owned());
        error.hint =
            Some("修复或重新加载工程拍号表后再检查；服务不会用非法拍号猜测小节".to_owned());
        error
    }

    pub fn not_supported(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotSupported, message, Recovery::QueryFeatures)
    }

    pub fn missing_track(track_id: &str) -> Self {
        let mut error = Self::new(
            ErrorCode::TrackMissing,
            format!("轨道 `{track_id}` 不存在"),
            Recovery::Reread,
        );
        error.field = Some("track_ids".to_owned());
        error.r#where = Some(ErrorLocation {
            track_id: Some(track_id.to_owned()),
            clip_id: None,
        });
        error.hint = Some("重新调用 project_get 获取当前轨道".to_owned());
        error
    }

    pub fn missing_clip(clip_id: &str) -> Self {
        let mut error = Self::new(
            ErrorCode::ClipMissing,
            format!("片段 `{clip_id}` 不存在"),
            Recovery::Reread,
        );
        error.field = Some("clip_id".to_owned());
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("重新调用 arrangement_get 获取当前片段".to_owned());
        error
    }

    pub fn internal(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorCode::Internal, message, Recovery::ContactUser);
        error.hint = Some("查看服务端 stderr；不要根据内部错误反复重试".to_owned());
        error
    }
}
