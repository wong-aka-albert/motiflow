use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use motiflow_core::project::{Key, MAX_PROJECT_BARS, MIN_PROJECT_BARS, Project};
use motiflow_core::time::{BPM_MAX, BPM_MIN, Curve, Tick, TimeSignature};

use crate::api::WriteExecution;
use crate::api::commands::clips::{command_label, ensure_meter};
use crate::api::coordinates::{parse_position, position};
use crate::api::document::Document;
use crate::api::dto::{LoopView, MutationReport, PositionInput, RangeView, UndoView, WriteWarning};
use crate::api::error::ApiError;
use crate::api::queries::project::{
    MeterPoint, TempoPoint, length_bars, meter_points, tempo_points,
};
use crate::edit::project::{LoopRangeIssue, MeterPointsError, TempoPointsError};
use crate::edit::{self, ChangeSet, EditError};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSaveRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 省略时保存到当前工程路径；未命名工程必须提供。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 只保护“另存为已有文件”；保存当前工程本身就是显式覆盖当前保存点。
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectSaveView {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    pub saved: bool,
    pub verified: bool,
    pub dry_run: bool,
    pub would_write: bool,
}

pub(crate) fn project_save(
    document: &mut dyn Document,
    request: ProjectSaveRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request
        .path
        .as_deref()
        .is_some_and(|path| path.trim().is_empty())
    {
        return Err(ApiError::invalid_field("path", "保存路径不能为空"));
    }
    let dry_run = request.dry_run;
    let saved = document.save_project(
        request.path.as_deref().map(Path::new),
        request.overwrite,
        dry_run,
    )?;
    let data = serde_json::to_value(ProjectSaveView {
        path: saved.path.to_string_lossy().into_owned(),
        bytes: saved.bytes,
        saved: !dry_run,
        verified: saved.verified,
        dry_run,
        would_write: true,
    })
    .map_err(|error| ApiError::internal(format!("序列化保存结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 保存是文件副作用，不是 score 变更；rev 与 undo 均保持不变。
        changed: false,
        dry_run,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectOpenRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 要切换到的工程文件路径（.mtfl；建议绝对路径）。
    pub path: String,
    /// 当前工程有未保存修改时，显式 true 才允许放弃它们。
    #[serde(default)]
    pub discard_changes: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectOpenView {
    pub path: String,
    pub name: String,
    pub discarded_changes: bool,
}

pub(crate) fn project_open(
    document: &mut dyn Document,
    request: ProjectOpenRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.path.trim().is_empty() {
        return Err(ApiError::invalid_field("path", "工程路径不能为空"));
    }
    let discarded_changes = document.is_dirty();
    document.open_project(Path::new(&request.path), request.discard_changes)?;
    let data = serde_json::to_value(ProjectOpenView {
        path: document
            .project_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        name: document.project_name(),
        discarded_changes,
    })
    .map_err(|error| ApiError::internal(format!("序列化打开结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 切换的是文档身份，不是 score 变更；rev 已由 Session::reset 单调推进。
        changed: false,
        dry_run: false,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}

/// 速度过渡形状。缺省 `step`；最后一个点后面没有段，读出时固定为 `step`。
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TempoCurveInput {
    #[default]
    Step,
    Ramp,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TempoPointInput {
    /// 点的位置。bar.beat.tick 按**请求前**的拍号表解析。
    pub at: PositionInput,
    pub bpm: f64,
    /// 缺省 step；只影响本点到下一点之间的过渡。最后一个点没有下一段，
    /// 收到 ramp 也按 step 处理（与 core 的 `points_with_curve` 语义一致）。
    #[serde(default)]
    pub curve: TempoCurveInput,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeterPointInput {
    /// 点的位置。按**请求前**的拍号表解析；非零点还要落在**新表**的小节线上。
    pub at: PositionInput,
    /// `numerator/denominator`，例如 `4/4`、`6/8`。
    pub time_signature: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoopRangeInput {
    pub start: PositionInput,
    pub end: PositionInput,
}

/// 显式 `null` 与「字段缺失」是两种语义：null 清除循环，缺失不改。
/// `Option<T>` 会把两者都读成 `None`，所以这里再包一层。
fn deserialize_nullable_loop<'de, D>(
    deserializer: D,
) -> Result<Option<Option<LoopRangeInput>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<LoopRangeInput>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 完整速度点数组，整表替换；不能为空，第一点必须解析到 tick 0，严格递增，
    /// bpm 必须是 20..=400 的有限数值（越界拒绝，不静默夹取）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<Vec<TempoPointInput>>,
    /// 完整拍号点数组，整表替换；不能为空，第一点必须解析到 tick 0，严格递增，
    /// 非零点必须落在新表的小节线上。所有点都先按请求前的旧表解析位置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<Vec<MeterPointInput>>,
    /// 空串清除调性；非空必须被 Key::parse 接受，并按 Key::label 规范化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// 工程长度（小节）。非破坏：越界片段/和弦原样保留并计数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_bars: Option<i64>,
    /// 显式 `null` 清除循环；省略表示不改。区间按更新后的拍号表解析。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_nullable_loop"
    )]
    #[schemars(with = "Option<LoopRangeInput>")]
    pub loop_range: Option<Option<LoopRangeInput>>,
    /// 当前工程结构 rev；不匹配直接 stale_revision。
    pub if_rev: u64,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectUpdateView {
    /// 实际发生变化的字段（tempo/meter/length_bars/loop_range/key），no-op 为空。
    pub updated: Vec<String>,
    pub length_bars: i64,
    pub length_ticks: i64,
    pub tempo: Vec<TempoPoint>,
    pub meter: Vec<MeterPoint>,
    pub key: String,
    pub loop_range: Option<LoopView>,
    /// 更新后位于工程末尾之外的片段/和弦数（非破坏，内容未移动）。
    pub out_of_range_clips: usize,
    pub out_of_range_chords: usize,
    pub dry_run: bool,
    pub would_change: bool,
}

/// 请求解析后的确定性计划：位置全部换成 tick，重放和预览都不再依赖上下文。
struct UpdatePlan {
    meter: Option<Vec<(Tick, TimeSignature)>>,
    tempo: Option<Vec<(Tick, f64, Curve)>>,
    length_bars: Option<i64>,
    /// None = 不改；Some(None) = 清除；Some(Some(..)) = 设置。
    loop_range: Option<Option<(Tick, Tick)>>,
    key: Option<String>,
}

struct UpdateOutcome {
    updated: Vec<String>,
    out_of_range_clips: usize,
    out_of_range_chords: usize,
    adjustments: Vec<String>,
    warnings: Vec<WriteWarning>,
}

impl UpdateOutcome {
    fn view(&self, project: &Project, dry_run: bool, would_change: bool) -> ProjectUpdateView {
        ProjectUpdateView {
            updated: self.updated.clone(),
            length_bars: length_bars(project),
            length_ticks: project.length.0,
            tempo: tempo_points(project),
            meter: meter_points(project),
            key: project.key.clone(),
            loop_range: project.loop_range.map(|(start, end)| LoopView {
                start: position(&project.meter, start),
                end: position(&project.meter, end),
            }),
            out_of_range_clips: self.out_of_range_clips,
            out_of_range_chords: self.out_of_range_chords,
            dry_run,
            would_change,
        }
    }

    fn report(&self, project: &Project) -> MutationReport {
        MutationReport {
            affected_range: Some(RangeView {
                from: position(&project.meter, Tick::ZERO),
                to: position(&project.meter, project.length),
            }),
            adjustments: self.adjustments.clone(),
            ..Default::default()
        }
    }
}

pub(crate) fn project_update(
    document: &mut dyn Document,
    request: ProjectUpdateRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    // 拍号表坏了就无法安全解析 bar.beat.tick；此时只能先修复文件。
    ensure_meter(document.project())?;
    if request.tempo.is_none()
        && request.meter.is_none()
        && request.key.is_none()
        && request.length_bars.is_none()
        && request.loop_range.is_none()
    {
        return Err(ApiError::invalid_arg(
            "project_update 至少需要 tempo、meter、key、length_bars、loop_range 之一",
        ));
    }
    if request.if_rev != document.revision() {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let label = command_label(request.label.as_deref(), "AI: 更新工程")?;
    let dry_run = request.dry_run;
    // 先把整份请求换成 tick 计划：meter 换成新表后，再拿新表解析同一批点就是
    // 循环定义。所有解析都在这里做完，失败时工程一个字节都没动。
    let before = document.project().clone();
    let plan = UpdatePlan::parse(&before, &request)?;
    let mut outcome = None;
    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let (parsed, changes) = plan.apply(project, &before)?;
        outcome = Some(parsed);
        Ok(changes)
    };

    if dry_run {
        let mut work = before.clone();
        operation(&mut work)?;
        let outcome = outcome.expect("成功的 project_update 必须产出结果");
        let would_change = work != before;
        let data = serde_json::to_value(outcome.view(&work, true, would_change))
            .map_err(|error| ApiError::internal(format!("序列化工程更新预览失败：{error}")))?;
        Ok(WriteExecution {
            data,
            changed: false,
            dry_run: true,
            report: outcome.report(&work),
            undo: UndoView {
                layers: 0,
                label: None,
            },
            warnings: outcome.warnings.clone(),
        })
    } else {
        let commit = document.apply(&label, &mut operation)?;
        let outcome = outcome.expect("成功的 project_update 必须产出结果");
        let changed = commit.changed;
        let data = serde_json::to_value(outcome.view(document.project(), false, changed))
            .map_err(|error| ApiError::internal(format!("序列化工程更新结果失败：{error}")))?;
        Ok(WriteExecution {
            data,
            changed,
            dry_run: false,
            report: outcome.report(document.project()),
            undo: UndoView {
                layers: usize::from(changed),
                label: changed.then(|| label.clone()),
            },
            warnings: outcome.warnings.clone(),
        })
    }
}

impl UpdatePlan {
    fn parse(project: &Project, request: &ProjectUpdateRequest) -> Result<Self, ApiError> {
        // 拍号/速度点的位置一律按请求前的旧表解析；新表由领域构造函数生成，
        // 结构规则（空表/首点/顺序/非法拍号/小节线）只在 `edit::project` 里。
        let meter = request
            .meter
            .as_deref()
            .map(|points| parse_meter_points(project, points))
            .transpose()?;
        let new_meter = match &meter {
            Some(points) => {
                Some(edit::project::meter_map_from_points(points).map_err(meter_points_api_error)?)
            }
            None => None,
        };
        let tempo = request
            .tempo
            .as_deref()
            .map(|points| parse_tempo_points(project, points))
            .transpose()?;
        let length_bars = request.length_bars;
        if let Some(bars) = length_bars
            && !(MIN_PROJECT_BARS..=MAX_PROJECT_BARS).contains(&bars)
        {
            return Err(invalid_length_bars(bars));
        }
        // 显式循环按更新后的拍号表解析；范围合法性（start >= 0、end > start、
        // end <= 更新后的 length）由 `edit::project::set_loop_range` 在 apply 时防御。
        let meter_after = new_meter.as_ref().unwrap_or(&project.meter);
        let loop_range = match &request.loop_range {
            // 显式 null：清除循环。
            Some(None) => Some(None),
            Some(Some(input)) => {
                let start = parse_position(&input.start, meter_after, "loop_range.start")?;
                let end = parse_position(&input.end, meter_after, "loop_range.end")?;
                Some(Some((start, end)))
            }
            None => None,
        };
        let key = request.key.as_deref().map(normalize_key).transpose()?;
        Ok(Self {
            meter,
            tempo,
            length_bars,
            loop_range,
            key,
        })
    }

    /// 固定顺序：meter → tempo → length → 显式 loop_range → key。
    /// 后面的步骤必须看得见新拍号表；任何一步失败，调用方丢弃整份工作副本。
    fn apply(
        &self,
        project: &mut Project,
        before: &Project,
    ) -> Result<(UpdateOutcome, ChangeSet), ApiError> {
        let mut changes = ChangeSet::default();
        if let Some(points) = &self.meter {
            changes.merge(
                edit::project::set_time_signature_points(project, points)
                    .map_err(meter_points_edit_error)?,
            );
        }
        if let Some(points) = &self.tempo {
            changes.merge(
                edit::project::set_tempo_points(project, points)
                    .map_err(tempo_points_edit_error)?,
            );
        }
        if let Some(bars) = self.length_bars {
            let (_, length_changes) = edit::project::set_length(project, bars)?;
            changes.merge(length_changes);
        }
        let mut adjustments = Vec::new();
        match &self.loop_range {
            // 显式设置/清除都交给领域函数；同值是 no-op，非法时不改工程。
            Some(range) => {
                changes.merge(
                    edit::project::set_loop_range(project, *range)
                        .map_err(loop_range_edit_error)?,
                );
            }
            None => {
                // `Project::set_length` 会把整首/自定义循环夹进新长度；请求没有显式
                // loop_range 时这是自动行为，必须在 report 里说清，不能悄悄改。
                if before.loop_range != project.loop_range {
                    adjustments.push(describe_loop_adjustment(project, before));
                }
            }
        }
        if let Some(key) = &self.key {
            changes.merge(edit::project::set_key(project, key)?);
        }

        let mut updated = Vec::new();
        if self.meter.is_some() && before.meter != project.meter {
            updated.push("meter".to_owned());
        }
        if self.tempo.is_some()
            && before
                .tempo
                .points_with_curve()
                .ne(project.tempo.points_with_curve())
        {
            updated.push("tempo".to_owned());
        }
        if before.length != project.length {
            updated.push("length_bars".to_owned());
        }
        if before.loop_range != project.loop_range {
            updated.push("loop_range".to_owned());
        }
        if before.key != project.key {
            updated.push("key".to_owned());
        }

        let (out_of_range_clips, out_of_range_chords) = out_of_range_counts(project);
        let mut warnings = Vec::new();
        if project.length < before.length && out_of_range_clips + out_of_range_chords > 0 {
            warnings.push(WriteWarning {
                code: "project.content_out_of_range".to_owned(),
                message: format!(
                    "工程缩短到 {} 小节；{} 个片段、{} 个和弦落在末尾之外，内容原样保留未移动",
                    length_bars(project),
                    out_of_range_clips,
                    out_of_range_chords
                ),
            });
        }
        Ok((
            UpdateOutcome {
                updated,
                out_of_range_clips,
                out_of_range_chords,
                adjustments,
                warnings,
            },
            changes,
        ))
    }
}

/// 只做外部文本/坐标 → 领域值的转换。空表、首点、严格递增、BPM 范围与末点
/// curve 归一化这些结构规则都在 [`edit::project::normalize_tempo_points`] 里，
/// 这里只保留字段解析本身的错误（`tempo[i].at` / `tempo[i].bpm` 的取值由
/// 领域错误翻译而来）。
fn parse_tempo_points(
    project: &Project,
    points: &[TempoPointInput],
) -> Result<Vec<(Tick, f64, Curve)>, ApiError> {
    let mut parsed: Vec<(Tick, f64, Curve)> = Vec::with_capacity(points.len());
    for (index, point) in points.iter().enumerate() {
        let field = format!("tempo[{index}]");
        let at = parse_position(&point.at, &project.meter, &format!("{field}.at"))?;
        let curve = match point.curve {
            TempoCurveInput::Step => Curve::Step,
            TempoCurveInput::Ramp => Curve::Ramp,
        };
        parsed.push((at, point.bpm, curve));
    }
    edit::project::normalize_tempo_points(&parsed).map_err(tempo_points_api_error)
}

/// 把领域错误翻译成外部字段。校验规则本身只在 `edit::project` 里写一份。
fn tempo_points_api_error(error: TempoPointsError) -> ApiError {
    match error {
        TempoPointsError::Empty | TempoPointsError::InvalidTable => {
            ApiError::invalid_field("tempo", error.to_string())
        }
        TempoPointsError::FirstPointNotZero { index }
        | TempoPointsError::NotIncreasing { index } => {
            ApiError::invalid_field(format!("tempo[{index}].at"), error.to_string())
        }
        TempoPointsError::InvalidBpm { index } => {
            ApiError::invalid_field(format!("tempo[{index}].bpm"), error.to_string())
        }
    }
}

fn tempo_points_edit_error(error: EditError) -> ApiError {
    match error {
        EditError::InvalidTempoPoints(issue) => tempo_points_api_error(issue),
        other => ApiError::from(other),
    }
}

/// 只做外部文本/坐标 → 领域值的转换。空表、首点、严格递增、非法拍号、
/// 新表小节线这些结构规则都在 [`crate::edit::project::meter_map_from_points`] 里，
/// 这里保留字段解析本身的错误（`meter[i].at` / `meter[i].time_signature`）。
fn parse_meter_points(
    project: &Project,
    points: &[MeterPointInput],
) -> Result<Vec<(Tick, TimeSignature)>, ApiError> {
    let mut parsed: Vec<(Tick, TimeSignature)> = Vec::with_capacity(points.len());
    for (index, point) in points.iter().enumerate() {
        let field = format!("meter[{index}]");
        let at = parse_position(&point.at, &project.meter, &format!("{field}.at"))?;
        let time_signature = TimeSignature::parse(&point.time_signature).ok_or_else(|| {
            invalid_time_signature(format!("{field}.time_signature"), &point.time_signature)
        })?;
        parsed.push((at, time_signature));
    }
    Ok(parsed)
}

/// 把领域错误翻译成外部字段。校验规则本身只在 `edit::project` 里写一份。
fn meter_points_api_error(error: MeterPointsError) -> ApiError {
    match error {
        MeterPointsError::Empty | MeterPointsError::InvalidTable => {
            ApiError::invalid_field("meter", error.to_string())
        }
        MeterPointsError::FirstPointNotZero { index }
        | MeterPointsError::NotIncreasing { index }
        | MeterPointsError::OffBarLine { index, .. } => {
            ApiError::invalid_field(format!("meter[{index}].at"), error.to_string())
        }
        MeterPointsError::InvalidTimeSignature { index } => {
            ApiError::invalid_field(format!("meter[{index}].time_signature"), error.to_string())
        }
    }
}

fn meter_points_edit_error(error: EditError) -> ApiError {
    match error {
        EditError::InvalidMeterPoints(issue) => meter_points_api_error(issue),
        other => ApiError::from(other),
    }
}

fn loop_range_api_error(issue: LoopRangeIssue) -> ApiError {
    let field = match issue {
        LoopRangeIssue::NegativeStart { .. } => "loop_range.start",
        LoopRangeIssue::EndNotAfterStart { .. } | LoopRangeIssue::EndBeyondLength { .. } => {
            "loop_range.end"
        }
    };
    ApiError::invalid_field(field, issue.to_string())
}

fn loop_range_edit_error(error: EditError) -> ApiError {
    match error {
        EditError::InvalidLoopRange(issue) => loop_range_api_error(issue),
        other => ApiError::from(other),
    }
}

fn invalid_time_signature(field: impl Into<String>, text: &str) -> ApiError {
    let mut error = ApiError::invalid_field(
        field,
        format!("拍号 `{text}` 无效；应为 numerator/denominator，如 4/4、6/8"),
    );
    error.allowed_values = Some(vec!["4/4".to_owned(), "3/4".to_owned(), "6/8".to_owned()]);
    error
}

fn invalid_length_bars(bars: i64) -> ApiError {
    ApiError::invalid_field(
        "length_bars",
        format!("length_bars 必须在 {MIN_PROJECT_BARS}..={MAX_PROJECT_BARS}；收到 {bars}"),
    )
}

fn normalize_key(text: &str) -> Result<String, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    Key::parse(text).map(|key| key.label()).ok_or_else(|| {
        let mut error = ApiError::invalid_field(
            "key",
            format!("无法识别调性 `{text}`；应为根音 + 大调/小调，例如 `D 大调`；空串表示清除"),
        );
        error.allowed_values = Some(vec![
            "D 大调".to_owned(),
            "A 小调".to_owned(),
            String::new(),
        ]);
        error
    })
}

fn out_of_range_counts(project: &Project) -> (usize, usize) {
    let clips = project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter(|clip| clip.start.0.saturating_add(clip.length.0) > project.length.0)
        .count();
    let chords = project
        .chords
        .iter()
        .filter(|chord| chord.at.0.saturating_add(chord.length.0) > project.length.0)
        .count();
    (clips, chords)
}

/// 长度变化的说明。小节数相同但 tick 长度不同 = 拍号变化把每小节拉长/缩短了；
/// 那种情况绝不能写成「从 8 小节变为 8 小节」。
fn describe_length_change(before: &Project, project: &Project) -> String {
    let before_bars = length_bars(before);
    let after_bars = length_bars(project);
    if before_bars == after_bars {
        format!(
            "拍号变化使工程实际长度从 {} tick 变为 {} tick（仍 {after_bars} 小节）",
            before.length.0, project.length.0
        )
    } else {
        format!("工程长度从 {before_bars} 小节变为 {after_bars} 小节")
    }
}

fn describe_loop_adjustment(project: &Project, before: &Project) -> String {
    // 只有 tick 长度真的没变，才是「长度不变、仅夹旧越界循环」。
    // 小节数相等但 tick 长度变了（4/4 ↔ 3/4 且同样 8 小节）必须走下面的
    // 自动调整分支，否则会写出自相矛盾的「保持 8 小节」。
    let length_changed = before.length != project.length;
    match project.loop_range {
        Some((start, end)) => {
            let range = format!(
                "{} 到 {}",
                position(&project.meter, start).text,
                position(&project.meter, end).text
            );
            if !length_changed {
                format!(
                    "请求未显式设置 loop_range；工程长度保持 {} 小节，越界循环区间被夹为 {range}",
                    length_bars(project)
                )
            } else {
                format!(
                    "请求未显式设置 loop_range；{}，循环区间自动调整为 {range}",
                    describe_length_change(before, project)
                )
            }
        }
        None => {
            if !length_changed {
                "请求未显式设置 loop_range；循环区间被清除".to_owned()
            } else {
                format!(
                    "请求未显式设置 loop_range；{}，循环区间被清除",
                    describe_length_change(before, project)
                )
            }
        }
    }
}

/// 未命名工程的显示名。`project_create` 的预览和提交都必须用这个名字，
/// 不能被当前文档的旧文件名污染。
const UNNAMED_PROJECT_NAME: &str = "未命名工程";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectCreateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 起始速度（BPM）。默认 120；必须是 20..=400 的有限数值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    /// 起始拍号（`4/4`）。默认 4/4。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<String>,
    /// 调性；空串 = 未设置。非空必须被 Key::parse 接受，并按 Key::label 规范化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// 工程长度（小节）。默认 64。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_bars: Option<i64>,
    /// 当前工程有未保存修改时，显式 true 才允许放弃它们。
    #[serde(default)]
    pub discard_changes: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectCreateView {
    pub name: String,
    pub bpm: f64,
    pub meter: String,
    pub key: String,
    pub length_bars: i64,
    pub length_ticks: i64,
    pub loop_range: LoopView,
    /// 创建前当前文档是否有未保存修改（即本次是否真的丢弃了内容）。
    pub discarded_changes: bool,
    pub dry_run: bool,
    pub would_create: bool,
}

pub(crate) fn project_create(
    document: &mut dyn Document,
    request: ProjectCreateRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    let bpm = request.bpm.unwrap_or(120.0);
    if !bpm.is_finite() || !(BPM_MIN..=BPM_MAX).contains(&bpm) {
        return Err(ApiError::invalid_field(
            "bpm",
            format!("bpm 必须是 {BPM_MIN}..={BPM_MAX} 的有限数值；不会静默夹取（收到 {bpm}）"),
        ));
    }
    let meter_text = request.meter.as_deref().unwrap_or("4/4");
    let time_signature = TimeSignature::parse(meter_text)
        .ok_or_else(|| invalid_time_signature("meter", meter_text))?;
    let key = normalize_key(request.key.as_deref().unwrap_or(""))?;
    let bars = request.length_bars.unwrap_or(64);
    if !(MIN_PROJECT_BARS..=MAX_PROJECT_BARS).contains(&bars) {
        return Err(invalid_length_bars(bars));
    }
    let discarded_changes = document.is_dirty();
    let dry_run = request.dry_run;
    // 新工程没有任何轨道/片段/段落/和弦，也不继承旧工程的路径、project_id 或
    // VST3 state；Project::new 自带整首循环 (0, length)。
    let mut project = Project::new(bpm, time_signature, bars);
    project.key = key;
    let view = ProjectCreateView {
        name: UNNAMED_PROJECT_NAME.to_owned(),
        bpm,
        meter: time_signature.to_string(),
        key: project.key.clone(),
        length_bars: length_bars(&project),
        length_ticks: project.length.0,
        loop_range: LoopView {
            start: position(&project.meter, Tick::ZERO),
            end: position(&project.meter, project.length),
        },
        discarded_changes,
        dry_run,
        would_create: true,
    };
    // dry-run 也必须过同一道门：能力（not_supported）与未保存修改守卫都在
    // Document 实现里，预览不能绕过；文档身份只有正式执行才会切换。
    document.create_project(project, request.discard_changes, dry_run)?;
    if !dry_run {
        debug_assert_eq!(document.project_path(), None);
    }
    let data = serde_json::to_value(view)
        .map_err(|error| ApiError::internal(format!("序列化新建工程结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 切换的是文档身份，不是 score 变更：rev 已由 Session::reset 单调推进。
        changed: false,
        dry_run,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}
