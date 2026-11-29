//! 唯一 MCP 工具注册表。独立 stdio 与未来 attach 代理共用这一份 schema 和顺序。

use rmcp::handler::server::common::{schema_for_input, schema_for_output};
use rmcp::model::{Tool, ToolAnnotations};

use motiflow_workspace::api::TOOL_NAMES;
use motiflow_workspace::api::commands::clips::{
    ClipCreateRequest, ClipDeleteRequest, ClipDeleteView, ClipMutationView, ClipUpdateRequest,
    ClipUpdateView, ClipWriteRequest,
};
use motiflow_workspace::api::commands::instruments::{InstrumentAddRequest, InstrumentAddView};
use motiflow_workspace::api::commands::notes::{
    NotesAddRequest, NotesDeleteRequest, NotesMutationView, NotesUpdateRequest,
};
use motiflow_workspace::api::commands::project::{
    ProjectCreateRequest, ProjectCreateView, ProjectOpenRequest, ProjectOpenView,
    ProjectSaveRequest, ProjectSaveView, ProjectUpdateRequest, ProjectUpdateView,
};
use motiflow_workspace::api::commands::tracks::{
    TrackAddRequest, TrackAddView, TrackDeleteRequest, TrackDeleteView, TrackReorderRequest,
    TrackReorderView, TrackUpdateRequest, TrackUpdateView,
};
use motiflow_workspace::api::dto::ApiResponseSchema;
use motiflow_workspace::api::queries::arrangement::{ArrangementGetRequest, ArrangementView};
use motiflow_workspace::api::queries::check::{ProjectCheckRequest, ProjectCheckView};
use motiflow_workspace::api::queries::clip::{ClipGetRequest, ClipView};
use motiflow_workspace::api::queries::project::{
    InstrumentsListRequest, InstrumentsView, ProjectGetRequest, ProjectView,
};

pub fn tools() -> Vec<Tool> {
    vec![
        tool::<ProjectGetRequest, ProjectView>(
            TOOL_NAMES[0],
            "Read the project-level view: timeline, tempo/meter, track and instrument summaries. Use this first; clips and notes are intentionally not expanded.",
        ),
        tool::<ArrangementGetRequest, ArrangementView>(
            TOOL_NAMES[1],
            "Read clips, gaps, sections and chords in an effective range. from/to are optional; the effective range defaults to the whole project (one bar for an empty one) and must satisfy from<to plus the 512-bar maximum. Use this for orchestration context; use clip_get for complete notes.",
        ),
        tool::<ClipGetRequest, ClipView>(
            TOOL_NAMES[2],
            "Read one clip with clip-local and absolute note coordinates, opaque note_ref values and paginated revisions. Do not treat array positions as note identity.",
        ),
        tool::<InstrumentsListRequest, InstrumentsView>(
            TOOL_NAMES[3],
            "List only instruments actually present in the local registry, with opaque instrument_id and path availability. Never invent a file path as an instrument_id.",
        ),
        tool::<ProjectCheckRequest, ProjectCheckView>(
            TOOL_NAMES[4],
            "Collect bounded factual project issues: overlap, out-of-bounds notes, empty clips, missing/offline sources and invalid structure. This is not style advice.",
        ),
        write_tool::<ClipCreateRequest, ClipMutationView>(
            TOOL_NAMES[5],
            "Atomically create one MIDI clip with placement, length and optional complete notes. Provide exactly one of length_bars (whole bars; at must sit on a bar line) or length (integer ticks, {tick:N}, or 1/16, 1/8., 1/8T). Note offsets are clip-local. Use dry_run for a non-committing preview. This does not save the file.",
        ),
        write_tool::<ClipWriteRequest, ClipMutationView>(
            TOOL_NAMES[6],
            "Replace all notes in one MIDI clip without changing its length. if_content_rev is required; bar.beat.tick offsets also require if_placement_rev. Explicitly keep or clear performance events. This does not save the file.",
        ),
        write_tool::<ClipUpdateRequest, ClipUpdateView>(
            TOOL_NAMES[7],
            "Rename, move, resize or relocate one clip while preserving its ClipId and content. length accepts integer ticks, {tick:N} or note-value text such as 1/8. Placement and target-track changes require if_rev and if_placement_rev; target tracks must have the same kind and no overlap. This does not save the file.",
        ),
        write_tool::<ClipDeleteRequest, ClipDeleteView>(
            TOOL_NAMES[8],
            "Delete one clip and its notes. Requires if_rev; destructive and undoable as one labelled layer. Use dry_run to preview. This does not save the file.",
        ),
        write_tool::<TrackReorderRequest, TrackReorderView>(
            TOOL_NAMES[9],
            "Move one stable track_id to an explicit zero-based final to_index. Requires if_rev; rejects an out-of-range index instead of clamping. Returns the complete resulting track order.",
        ),
        write_tool::<TrackAddRequest, TrackAddView>(
            TOOL_NAMES[10],
            "Create one MIDI or audio track and return its new track_id. Empty projects need this before clip_create. MIDI tracks accept an optional instrument_id from instruments_list; audio tracks must omit it.",
        ),
        write_tool::<TrackUpdateRequest, TrackUpdateView>(
            TOOL_NAMES[11],
            "Update one track: name, muted, solo, armed, volume (0..1), pan (-1..1), color (0xRRGGBB) or instrument_id. Provide at least one field; changes merge into one undo layer. Out-of-range values are rejected, never clamped.",
        ),
        write_tool::<TrackDeleteRequest, TrackDeleteView>(
            TOOL_NAMES[12],
            "Delete one track including all its clips. Requires if_rev; destructive. Use dry_run to preview removed clip/note counts. This does not save the file.",
        ),
        write_tool::<NotesAddRequest, NotesMutationView>(
            TOOL_NAMES[13],
            "Append a bounded batch of MIDI notes atomically and return their new note_ref values. duration accepts integer ticks, {tick:N} or note-value text. Requires if_content_rev, plus if_placement_rev for bar.beat.tick offsets. Audio clips and out-of-clip notes are rejected.",
        ),
        write_tool::<NotesUpdateRequest, NotesMutationView>(
            TOOL_NAMES[14],
            "Set target offset/pitch/duration/velocity on selection all/refs/filter. Multi-note offset or pitch is rejected; use shift/transpose when available. Requires content and applicable placement revisions.",
        ),
        write_tool::<NotesDeleteRequest, NotesMutationView>(
            TOOL_NAMES[15],
            "Delete notes selected by all/refs/filter in one atomic command. Empty selections are explicit no-ops with selection.empty; stale or malformed refs require a fresh clip_get.",
        ),
        write_tool::<ProjectSaveRequest, ProjectSaveView>(
            TOOL_NAMES[16],
            "Explicitly save the current headless project to its current path or an optional new .mtfl path. Saving is not undoable and does not advance rev; write then reread verification is required. Existing alternate targets are not overwritten by default.",
        ),
        write_tool::<ProjectOpenRequest, ProjectOpenView>(
            TOOL_NAMES[17],
            "Switch the headless server to another .mtfl project file; use an absolute path. Unsaved changes in the current project are refused unless discard_changes=true. After opening, all previous revs, note_refs and undo layers are invalid; reread with project_get.",
        ),
        write_tool::<InstrumentAddRequest, InstrumentAddView>(
            TOOL_NAMES[18],
            "Register a local .sfz file or .vst3 plugin into the instrument registry and return its instrument_id for track_add/track_update. The path must exist; re-importing the same path is idempotent. Registry change only; does not modify the project or save anything.",
        ),
        write_tool::<ProjectUpdateRequest, ProjectUpdateView>(
            TOOL_NAMES[19],
            "Rewrite project-level tempo (full point list), meter (full time-signature list), key, length_bars and/or loop_range in one labelled undo layer. Provide at least one of tempo/meter/key/length_bars/loop_range and the current if_rev. tempo and meter bar.beat.tick points are parsed with the meter from before this request; length_bars and an explicit loop_range use the updated meter. Tempo points must start at tick 0 and increase strictly; the last point's curve is always step because no segment follows; meter changes must sit on bar lines of the new table. BPM, key and loop bounds are rejected rather than clamped. loop_range:null clears the loop; omitting it is not an absolute no-op: meter/length changes may auto-follow, clamp or clear the range. Shortening keeps out-of-range clips/chords and returns warnings. dry_run previews on a copy; only updated/would_change describe the preview. This does not save the file.",
        ),
        write_tool::<ProjectCreateRequest, ProjectCreateView>(
            TOOL_NAMES[20],
            "Create a new unnamed project with optional bpm (default 120), meter (default 4/4), key (empty = unset) and length_bars (default 64); the loop initially spans the whole project. There are no tracks, clips, sections or chords. This switches the document: path, undo layers, note_refs and plugin states are dropped, while the instrument registry is kept; rev advances so all older revs are stale. Unsaved current changes are refused unless discard_changes=true. dry_run returns the project that would be created without switching. This does not save the file; call project_save with an explicit path afterwards.",
        ),
    ]
}

fn tool<I, O>(name: &'static str, description: &'static str) -> Tool
where
    I: schemars::JsonSchema + 'static,
    O: schemars::JsonSchema + 'static,
{
    let input = schema_for_input::<I>()
        .unwrap_or_else(|error| panic!("{name} inputSchema 不是 object：{error}"));
    Tool::new(name, description, input)
        .with_raw_output_schema(schema_for_output::<ApiResponseSchema<O>>())
        .with_annotations(ToolAnnotations::default().read_only(true))
}

fn write_tool<I, O>(name: &'static str, description: &'static str) -> Tool
where
    I: schemars::JsonSchema + 'static,
    O: schemars::JsonSchema + 'static,
{
    let input = schema_for_input::<I>()
        .unwrap_or_else(|error| panic!("{name} inputSchema 不是 object：{error}"));
    Tool::new(name, description, input)
        .with_raw_output_schema(schema_for_output::<ApiResponseSchema<O>>())
        .with_annotations(ToolAnnotations::default().read_only(false))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn registry_is_unique_ordered_and_fully_schemas() {
        let tools = tools();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(names, TOOL_NAMES);
        assert_eq!(
            names.iter().copied().collect::<HashSet<_>>().len(),
            names.len()
        );
        for tool in tools {
            let expected_read_only = !matches!(
                tool.name.as_ref(),
                "clip_create"
                    | "clip_write"
                    | "clip_update"
                    | "clip_delete"
                    | "track_reorder"
                    | "track_add"
                    | "track_update"
                    | "track_delete"
                    | "notes_add"
                    | "notes_update"
                    | "notes_delete"
                    | "project_save"
                    | "project_open"
                    | "instrument_add"
                    | "project_update"
                    | "project_create"
            );
            assert_eq!(
                tool.annotations
                    .as_ref()
                    .and_then(|annotations| annotations.read_only_hint),
                Some(expected_read_only),
                "{} 的 readOnlyHint 与实际能力不一致",
                tool.name
            );
            assert!(
                tool.input_schema
                    .get("type")
                    .is_some_and(|value| value == "object")
            );
            assert_eq!(
                tool.input_schema.get("additionalProperties"),
                Some(&serde_json::Value::Bool(false)),
                "{} 必须拒绝未知字段",
                tool.name
            );
            let expected_required: &[&str] = match tool.name.as_ref() {
                "arrangement_get" => &[],
                "clip_get" => &["clip_id"],
                "clip_create" => &["track_id", "name", "at"],
                "clip_write" => &["clip_id", "if_content_rev", "performance", "notes"],
                "clip_update" => &["clip_id"],
                "clip_delete" => &["clip_id", "if_rev"],
                "track_reorder" => &["track_id", "to_index", "if_rev"],
                "track_add" => &["name"],
                "track_update" => &["track_id"],
                "track_delete" => &["track_id", "if_rev"],
                "notes_add" => &["clip_id", "if_content_rev", "notes"],
                "notes_update" => &["clip_id", "if_content_rev", "selection", "set"],
                "notes_delete" => &["clip_id", "if_content_rev", "selection"],
                "project_open" => &["path"],
                "project_update" => &["if_rev"],
                "instrument_add" => &["path"],
                _ => &[],
            };
            let required: Vec<&str> = tool
                .input_schema
                .get("required")
                .and_then(serde_json::Value::as_array)
                .map(|fields| {
                    fields
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(
                required, expected_required,
                "{} 的可选/必填字段与协议不一致",
                tool.name
            );
            if tool.name == "project_update" {
                // loop_range 必须同时表达对象与显式 null：省略 = 不改，null = 清除。
                let loop_range = tool
                    .input_schema
                    .get("properties")
                    .and_then(|properties| properties.get("loop_range"))
                    .expect("project_update 必须有 loop_range");
                let any_of = loop_range
                    .get("anyOf")
                    .and_then(serde_json::Value::as_array)
                    .unwrap_or_else(|| panic!("loop_range 应为 anyOf：{loop_range}"));
                assert!(
                    any_of.iter().any(|schema| {
                        schema.get("type").and_then(serde_json::Value::as_str) == Some("null")
                    }),
                    "loop_range schema 必须允许 null：{loop_range}"
                );
                assert!(
                    any_of
                        .iter()
                        .any(|schema| schema.to_string().contains("LoopRangeInput")),
                    "loop_range schema 必须表达对象：{loop_range}"
                );
            }
            let output = tool.output_schema.expect("每个工具都要有 outputSchema");
            assert_eq!(
                output.get("type"),
                Some(&serde_json::Value::String("object".to_owned()))
            );
            assert!(output.contains_key("properties"));
        }
    }

    #[test]
    fn every_structured_response_validates_against_its_output_schema() {
        use motiflow_core::project::{Clip, ClipId, Instrument, Project, Track, TrackId};
        use motiflow_core::time::{Tick, TimeSignature};

        use motiflow_workspace::api::document::{Document, FileDocument};
        use motiflow_workspace::api::dto::ApiRequest;
        use motiflow_workspace::api::execute;
        use motiflow_workspace::storage::Registry;

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(1), "C", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);
        let content_rev = motiflow_workspace::api::revision::clip_revisions(
            &project,
            &project.tracks[0].clips[0],
        )
        .content;
        let mut document = FileDocument::new(project, None, Registry::default());
        let rev = document.revision();
        let save_path = std::env::temp_dir().join(format!(
            "motiflow-registry-save-{}.mtfl",
            std::process::id()
        ));
        // project_open 需要真实存在的工程文件：先真存一份供它切换。
        document
            .save_project(Some(&save_path), true, false)
            .expect("先保存一份工程供 project_open 切换");
        // instrument_add 只接受真实存在的音源路径；dry-run 不会写登记表。
        let sfz_path = std::env::temp_dir().join(format!(
            "motiflow-registry-instrument-{}.sfz",
            std::process::id()
        ));
        std::fs::write(&sfz_path, "// 测试占位").expect("写入临时 sfz");
        let arguments = [
            serde_json::json!({}),
            serde_json::json!({"from":"1.1.0", "to":"2.1.0"}),
            serde_json::json!({"clip_id":"c1"}),
            serde_json::json!({}),
            serde_json::json!({}),
            serde_json::json!({
                "track_id":"t1", "name":"Created", "at":"2.1.0", "length_bars":1,
                "dry_run":true,
                // 一条用文本时值、一条用 {tick:N} 对象：两种 inputSchema 形态都过校验。
                "notes":[
                    {"offset":{"tick":0}, "pitch":60, "duration":"3/8", "velocity":90},
                    {"offset":{"tick":960}, "pitch":64, "duration":{"tick":240}, "velocity":90}
                ]
            }),
            serde_json::json!({
                "clip_id":"c1", "if_content_rev":content_rev,
                "performance":"clear", "notes":[]
            }),
            serde_json::json!({
                "clip_id":"c1", "name":"Renamed", "dry_run":true
            }),
            serde_json::json!({
                "clip_id":"c1", "if_rev":rev, "dry_run":true
            }),
            serde_json::json!({
                "track_id":"t1", "to_index":0, "if_rev":rev, "dry_run":true
            }),
            serde_json::json!({
                "name":"New MIDI", "dry_run":true
            }),
            serde_json::json!({
                "track_id":"t1", "name":"Renamed Track", "dry_run":true
            }),
            serde_json::json!({
                "track_id":"t1", "if_rev":rev, "dry_run":true
            }),
            serde_json::json!({
                "clip_id":"c1", "if_content_rev":content_rev, "dry_run":true,
                "notes":[{"offset":{"tick":0}, "pitch":60, "duration":240, "velocity":90}]
            }),
            serde_json::json!({
                "clip_id":"c1", "if_content_rev":content_rev, "dry_run":true,
                "selection":{"all":{}}, "set":{"velocity":90}
            }),
            serde_json::json!({
                "clip_id":"c1", "if_content_rev":content_rev, "dry_run":true,
                "selection":{"filter":{"pitches":[]}}
            }),
            serde_json::json!({
                "path":save_path.to_string_lossy(), "dry_run":true
            }),
            serde_json::json!({
                "path":save_path.to_string_lossy()
            }),
            serde_json::json!({
                "path":sfz_path.to_string_lossy(), "dry_run":true
            }),
            // if_rev 是占位值：前面 clip_write / project_open 会推进 rev，
            // 循环里会用执行时的 document.revision() 覆盖它。
            serde_json::json!({
                "if_rev":0, "tempo":[{"at":"1.1.0", "bpm":90}], "dry_run":true
            }),
            serde_json::json!({
                "bpm":34.0, "meter":"4/4", "key":"D 大调", "length_bars":24, "dry_run":true
            }),
        ];
        for (tool, mut arguments) in tools().into_iter().zip(arguments) {
            if tool.name == "project_update" {
                arguments["if_rev"] = serde_json::json!(document.revision());
            }
            let input_schema = serde_json::Value::Object(tool.input_schema.as_ref().clone());
            let input_validator =
                jsonschema::validator_for(&input_schema).expect("合法 inputSchema");
            if let Err(error) = input_validator.validate(&arguments) {
                panic!("{} 的合法参数不符合 inputSchema：{error}", tool.name);
            }
            let response = execute(
                &ApiRequest {
                    tool: tool.name.to_string(),
                    arguments,
                },
                &mut document,
            );
            if tool.name == "clip_create" {
                assert!(response.ok, "{:?}", response.error);
                let data = response.data.as_ref().unwrap();
                assert_eq!(data["dry_run"], true);
                assert_eq!(data["note_count"], 2);
                assert!(data["content_rev"].is_null());
                assert!(data["placement_rev"].is_null());
            }
            if tool.name == "clip_update" {
                assert!(response.ok, "{:?}", response.error);
                assert_eq!(response.data.as_ref().unwrap()["name"], "Renamed");
                assert_eq!(response.data.as_ref().unwrap()["dry_run"], true);
            }
            if tool.name == "project_open" {
                assert!(response.ok, "{:?}", response.error);
                let data = response.data.as_ref().unwrap();
                assert_eq!(
                    data["name"].as_str().unwrap(),
                    save_path.file_stem().unwrap().to_string_lossy()
                );
                assert_eq!(data["discarded_changes"], false);
            }
            if tool.name == "project_update" {
                assert!(response.ok, "{:?}", response.error);
                let data = response.data.as_ref().unwrap();
                assert_eq!(data["dry_run"], true);
                assert_eq!(data["would_change"], true);
                assert_eq!(data["tempo"][0]["bpm"], 90.0);
            }
            if tool.name == "project_create" {
                assert!(response.ok, "{:?}", response.error);
                let data = response.data.as_ref().unwrap();
                assert_eq!(data["would_create"], true);
                assert_eq!(data["length_bars"], 24);
                assert_eq!(data["key"], "D 大调");
                assert_eq!(data["dry_run"], true);
            }
            // 所有合法参数都必须成功：错误响应同样符合 ApiResponseSchema，
            // 只验 schema 会让悄悄失败的工具蒙混过关。
            assert!(
                response.ok,
                "{} 的合法参数必须成功：{:?}",
                tool.name, response.error
            );
            let instance = serde_json::to_value(response).unwrap();
            let schema = serde_json::Value::Object(tool.output_schema.unwrap().as_ref().clone());
            let validator = jsonschema::validator_for(&schema).expect("合法 outputSchema");
            if let Err(error) = validator.validate(&instance) {
                panic!(
                    "{} 的 structuredContent 不符合 outputSchema：{error}",
                    tool.name
                );
            }
        }
        let _ = std::fs::remove_file(&save_path);
        let _ = std::fs::remove_file(&sfz_path);
    }

    #[test]
    fn every_structured_error_validates_against_its_output_schema() {
        use motiflow_core::project::Project;
        use motiflow_core::time::TimeSignature;
        use motiflow_workspace::api::document::FileDocument;
        use motiflow_workspace::api::dto::ApiRequest;
        use motiflow_workspace::api::execute;
        use motiflow_workspace::storage::Registry;

        let mut document = FileDocument::new(
            Project::new(120.0, TimeSignature::new(4, 4), 4),
            None,
            Registry::default(),
        );
        for tool in tools() {
            let response = execute(
                &ApiRequest {
                    tool: tool.name.to_string(),
                    arguments: serde_json::json!({"protocol":"motiflow/2"}),
                },
                &mut document,
            );
            assert!(!response.ok);
            let instance = serde_json::to_value(response).unwrap();
            let schema = serde_json::Value::Object(tool.output_schema.unwrap().as_ref().clone());
            let validator = jsonschema::validator_for(&schema).expect("合法 outputSchema");
            if let Err(error) = validator.validate(&instance) {
                panic!(
                    "{} 的错误 structuredContent 不符合 outputSchema：{error}",
                    tool.name
                );
            }
        }
    }
}
