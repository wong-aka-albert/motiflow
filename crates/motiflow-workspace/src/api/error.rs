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
    ClipOverlap,
    ClipKindMismatch,
    NoteOutOfRange,
    NoteOutsideClip,
    StaleRevision,
    StaleRef,
    Busy,
    TimelineBadTempo,
    TimelineBadMeter,
    TooLarge,
    NotSupported,
    ProjectUnsaved,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArg => "invalid_arg",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::TrackMissing => "track.missing",
            Self::ClipMissing => "clip.missing",
            Self::ClipOverlap => "clip.overlap",
            Self::ClipKindMismatch => "clip.kind_mismatch",
            Self::NoteOutOfRange => "note.out_of_range",
            Self::NoteOutsideClip => "note.outside_clip",
            Self::StaleRevision => "stale_revision",
            Self::StaleRef => "stale_ref",
            Self::Busy => "busy",
            Self::TimelineBadTempo => "timeline.bad_tempo",
            Self::TimelineBadMeter => "timeline.bad_meter",
            Self::TooLarge => "too_large",
            Self::NotSupported => "not_supported",
            Self::ProjectUnsaved => "project.unsaved",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    ChangeArguments,
    Reread,
    RetryLater,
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

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct BlockingClip {
    pub clip_id: String,
    pub range: super::dto::RangeView,
}

#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct ApiErrorDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#where: Option<ErrorLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocking: Option<BlockingClip>,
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

    pub fn invalid_tempo_map() -> Self {
        let mut error = Self::new(
            ErrorCode::TimelineBadTempo,
            "工程速度表无效，无法安全换算音频时间",
            Recovery::ContactUser,
        );
        error.field = Some("tempo".to_owned());
        error.hint = Some("修复或重新加载工程速度表；服务不会索引空表或猜测非法速度".to_owned());
        error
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

    /// 切换工程时当前工程仍有未保存修改：默认拒绝，避免静默丢数据。
    pub fn project_unsaved() -> Self {
        let mut error = Self::new(
            ErrorCode::ProjectUnsaved,
            "当前工程有未保存修改，切换工程会丢弃它们",
            Recovery::ChangeArguments,
        );
        error.field = Some("discard_changes".to_owned());
        error.hint = Some("先 project_save 保存，或确认放弃后传 discard_changes:true".to_owned());
        error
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
        error.hint = Some(
            "重新调用 project_get 获取当前轨道；工程还没有轨道时先用 track_add 创建".to_owned(),
        );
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

    pub fn stale_revision(actual_rev: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::StaleRevision,
            "工程结构已在读取后变化",
            Recovery::Reread,
        );
        error.field = Some("if_rev".to_owned());
        error.actual_rev = Some(actual_rev);
        error.hint = Some("重新读取工程并核对结构后再试；不要自动重放创建命令".to_owned());
        error
    }

    pub fn stale_content_revision(clip_id: &str, actual_content_rev: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::StaleRevision,
            format!("片段 `{clip_id}` 的内容已在读取后变化"),
            Recovery::Reread,
        );
        error.field = Some("if_content_rev".to_owned());
        error.actual_content_rev = Some(actual_content_rev);
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("重新调用 clip_get，使用新的 content_rev 和 note_ref".to_owned());
        error
    }

    pub fn stale_note_ref(field: &str, clip_id: &str, actual_content_rev: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::StaleRef,
            format!("片段 `{clip_id}` 的 note_ref 已过期或不属于当前内容"),
            Recovery::Reread,
        );
        error.field = Some(field.to_owned());
        error.actual_content_rev = Some(actual_content_rev);
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("重新调用 clip_get，使用当前 content_rev 和完整 note_ref".to_owned());
        error
    }

    pub fn note_ref_out_of_range(field: &str, clip_id: &str, actual_content_rev: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::NoteOutOfRange,
            format!("片段 `{clip_id}` 的 note_ref 指向不存在的音符"),
            Recovery::Reread,
        );
        error.field = Some(field.to_owned());
        error.actual_content_rev = Some(actual_content_rev);
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("重新调用 clip_get；不要从数组位置自行构造 note_ref".to_owned());
        error
    }

    pub fn stale_placement_revision(clip_id: &str, actual_placement_rev: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::StaleRevision,
            format!("片段 `{clip_id}` 的摆放或相关拍号已在读取后变化"),
            Recovery::Reread,
        );
        error.field = Some("if_placement_rev".to_owned());
        error.actual_placement_rev = Some(actual_placement_rev);
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("重新调用 clip_get；纯 tick 或 beat:tick 坐标不依赖此 token".to_owned());
        error
    }

    pub fn clip_overlap(
        track_id: String,
        blocking: BlockingClip,
        message: impl Into<String>,
    ) -> Self {
        let mut error = Self::new(ErrorCode::ClipOverlap, message, Recovery::ChangeArguments);
        error.field = Some("at".to_owned());
        error.r#where = Some(ErrorLocation {
            track_id: Some(track_id),
            clip_id: None,
        });
        error.blocking = Some(blocking);
        error.hint = Some("移到 blocking.range 之后，或选择另一条同类型空轨".to_owned());
        error
    }

    pub fn clip_kind_mismatch(
        track_id: Option<String>,
        clip_id: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        let mut error = Self::new(
            ErrorCode::ClipKindMismatch,
            message,
            Recovery::ChangeArguments,
        );
        error.r#where = Some(ErrorLocation { track_id, clip_id });
        error.hint = Some("音频片段不能写 MIDI notes/performance；请改选 MIDI 片段".to_owned());
        error
    }

    pub fn note_outside_clip(
        field: impl Into<String>,
        clip_id: &str,
        message: impl Into<String>,
    ) -> Self {
        let mut error = Self::new(
            ErrorCode::NoteOutsideClip,
            message,
            Recovery::ChangeArguments,
        );
        error.field = Some(field.into());
        error.r#where = Some(ErrorLocation {
            track_id: None,
            clip_id: Some(clip_id.to_owned()),
        });
        error.hint = Some("修改 offset/duration；延长片段应另走 clip_update".to_owned());
        error
    }

    pub fn busy() -> Self {
        let mut error = Self::new(
            ErrorCode::Busy,
            "正在拖动或录音，先收尾再写入",
            Recovery::RetryLater,
        );
        error.retry_safe = true;
        error.retry_after_ms = Some(100);
        error.hint = Some("等待当前手势结束；读取工具仍可使用，不要紧密重试".to_owned());
        error
    }

    pub fn internal(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorCode::Internal, message, Recovery::ContactUser);
        error.hint = Some("查看服务端 stderr；不要根据内部错误反复重试".to_owned());
        error
    }
}

impl From<crate::edit::EditError> for ApiError {
    fn from(error: crate::edit::EditError) -> Self {
        use crate::edit::EditError;

        match error {
            EditError::Busy => Self::busy(),
            EditError::InvalidMixValue(field) => Self::invalid_field(
                field,
                "音量需为 0.0..=1.0、声像需为 -1.0..=1.0 的有限值；不会隐式夹取",
            ),
            EditError::TrackMissing(_) => {
                // TrackId 是可复用的内部 Vec 身份，不能伪装成外部 Track.uid 的 t<id>。
                let mut error = Self::new(
                    ErrorCode::TrackMissing,
                    "目标轨道已不存在",
                    Recovery::Reread,
                );
                error.hint = Some("重新调用 project_get 获取当前轨道".to_owned());
                error
            }
            EditError::ClipMissing(at) => Self::missing_clip(&format!("c{}", at.clip.0)),
            EditError::ClipKindMismatch { audio, .. } => Self::clip_kind_mismatch(
                None,
                None,
                if audio {
                    "音频片段不能写 MIDI notes/performance"
                } else {
                    "MIDI 片段不能放进音频轨"
                },
            ),
            EditError::ClipOverlap { bar, name, .. } => {
                let mut error = Self::new(
                    ErrorCode::ClipOverlap,
                    format!("第 {bar} 小节已有「{name}」"),
                    Recovery::ChangeArguments,
                );
                error.field = Some("at".to_owned());
                error
            }
            EditError::NoteOutOfRange { index, .. } => {
                let mut error = Self::new(
                    ErrorCode::NoteOutOfRange,
                    "音符引用超出当前片段",
                    Recovery::Reread,
                );
                error.field = Some(format!("notes[{index}]"));
                error
            }
            EditError::InvalidClipLength(_) => Self::invalid_field("length", "片段长度必须大于 0"),
            EditError::InvalidTempoMap => Self::invalid_tempo_map(),
            EditError::InvalidAudioSampleRate(at) => {
                let clip_id = format!("c{}", at.clip.0);
                let mut error = Self::internal(format!(
                    "音频片段 `{clip_id}` 的采样率为 0；不会按 1 Hz 猜测或改写源帧"
                ));
                error.r#where = Some(ErrorLocation {
                    track_id: None,
                    clip_id: Some(clip_id),
                });
                error.hint = Some("修复或重新加载音频元数据后再更新片段".to_owned());
                error
            }
            EditError::InvalidPerformance(message) => Self::invalid_field("performance", message),
            EditError::DuplicateClipId(id) => {
                Self::internal(format!("分配的片段 ID c{} 意外冲突", id.0))
            }
            EditError::TrackUidExhausted => {
                Self::internal("TrackUid 空间已耗尽；不会回绕或复用历史轨道身份")
            }
            other => Self::invalid_arg(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use motiflow_core::project::TrackId;

    use super::*;
    use crate::edit::EditError;

    #[test]
    fn internal_track_ids_never_become_external_track_uids() {
        let missing = ApiError::from(EditError::TrackMissing(TrackId(41)));
        assert_eq!(missing.code, "track.missing");
        assert_eq!(missing.field.as_deref(), None);
        assert!(missing.r#where.is_none());
        assert!(!missing.message.contains("t41"));

        let mismatch = ApiError::from(EditError::ClipKindMismatch {
            track: TrackId(41),
            audio: true,
        });
        assert_eq!(mismatch.code, "clip.kind_mismatch");
        assert!(
            mismatch
                .r#where
                .as_ref()
                .is_none_or(|location| location.track_id.is_none())
        );
        assert!(!mismatch.message.contains("t41"));
    }
}
