//! 音源登记：把本机 .sfz / .vst3 文件导入音色表，供 track_add/track_update 使用。

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::WriteExecution;
use crate::api::document::{Document, RegisteredInstrument};
use crate::api::dto::{MutationReport, UndoView};
use crate::api::error::ApiError;
use crate::api::queries::{instrument_id, same_file_path};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstrumentAddRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 本机 .sfz 文件或 .vst3 插件/bundle 的路径（建议绝对路径）。
    pub path: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstrumentAddView {
    pub instrument_id: String,
    pub name: String,
    pub path: String,
    /// 同一路径重复导入是幂等的，不报错。
    pub already_registered: bool,
    pub dry_run: bool,
}

pub(crate) fn instrument_add(
    document: &mut dyn Document,
    request: InstrumentAddRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.path.trim().is_empty() {
        return Err(ApiError::invalid_field("path", "音源路径不能为空"));
    }
    let path = crate::storage::absolute(Path::new(&request.path));
    let is_vst3 = crate::storage::is_vst3_path(&path);
    let is_sfz = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sfz"));
    if !is_vst3 && !is_sfz {
        return Err(ApiError::invalid_field(
            "path",
            "只支持 .sfz 文件或 .vst3 插件/bundle",
        ));
    }
    // 显式导入要求文件真的在：路径打错要立即失败，不能登记一个永远离线的条目。
    // .vst3 可以是 bundle 目录；.sfz 必须是文件，不能拿同名目录充数。
    if !path.exists() {
        return Err(ApiError::invalid_field(
            "path",
            format!("路径 {} 不存在", path.display()),
        ));
    }
    if is_sfz && !path.is_file() {
        return Err(ApiError::invalid_field(
            "path",
            format!("{} 是目录；.sfz 必须是文件", path.display()),
        ));
    }

    // dry-run 与正式执行必须产出同一个 instrument_id：路径规范化后先查已有条目，
    // 命中就复用原条目的路径与显示名，不另算指纹。
    let existing = document
        .instruments()
        .into_iter()
        .find(|entry| same_file_path(&entry.path, &path));
    let already_registered = existing.is_some();
    let registered = if let Some(entry) = existing {
        entry
    } else if request.dry_run {
        // dry-run 只预检：不写登记表、不持久化。名字规则与 Registry 一致（文件名去扩展名）。
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        RegisteredInstrument {
            name,
            path,
            gain_db: 0.0,
        }
    } else {
        document.register_instrument(&path)?.0
    };
    let data = serde_json::to_value(InstrumentAddView {
        instrument_id: instrument_id(&registered.path),
        name: registered.name,
        path: registered.path.to_string_lossy().into_owned(),
        already_registered,
        dry_run: request.dry_run,
    })
    .map_err(|error| ApiError::internal(format!("序列化导入音源结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 登记表是本机配置，不是工程内容：不推进 rev、不占撤销。
        changed: false,
        dry_run: request.dry_run,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}
