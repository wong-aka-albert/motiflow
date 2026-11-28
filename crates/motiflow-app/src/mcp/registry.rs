//! 唯一 MCP 工具注册表。独立 stdio 与未来 attach 代理共用这一份 schema 和顺序。

use rmcp::handler::server::common::{schema_for_input, schema_for_output};
use rmcp::model::{Tool, ToolAnnotations};

use crate::api::dto::ApiResponseSchema;
use crate::api::queries::arrangement::{ArrangementGetRequest, ArrangementView};
use crate::api::queries::check::{ProjectCheckRequest, ProjectCheckView};
use crate::api::queries::clip::{ClipGetRequest, ClipView};
use crate::api::queries::project::{
    InstrumentsListRequest, InstrumentsView, ProjectGetRequest, ProjectView,
};

pub const TOOL_NAMES: [&str; 5] = [
    "project_get",
    "arrangement_get",
    "clip_get",
    "instruments_list",
    "project_check",
];

pub fn tools() -> Vec<Tool> {
    vec![
        tool::<ProjectGetRequest, ProjectView>(
            TOOL_NAMES[0],
            "Read the project-level view: timeline, tempo/meter, track and instrument summaries. Use this first; clips and notes are intentionally not expanded.",
        ),
        tool::<ArrangementGetRequest, ArrangementView>(
            TOOL_NAMES[1],
            "Read clips, gaps, sections and chords in a bounded arrangement range. Use this for orchestration context; use clip_get for complete notes.",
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
            assert_eq!(
                tool.annotations
                    .as_ref()
                    .and_then(|annotations| annotations.read_only_hint),
                Some(true),
                "{} 必须声明只读 annotation",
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
                "arrangement_get" => &["from", "to"],
                "clip_get" => &["clip_id"],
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

        use crate::api::document::FileDocument;
        use crate::api::dto::ApiRequest;
        use crate::api::execute;
        use crate::storage::Registry;

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(1), "C", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);
        let document = FileDocument::new(project, None, Registry::default());
        let arguments = [
            serde_json::json!({}),
            serde_json::json!({"from":"1.1.0", "to":"2.1.0"}),
            serde_json::json!({"clip_id":"c1"}),
            serde_json::json!({}),
            serde_json::json!({}),
        ];
        for (tool, arguments) in tools().into_iter().zip(arguments) {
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
                &document,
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
    }

    #[test]
    fn every_structured_error_validates_against_its_output_schema() {
        use crate::api::document::FileDocument;
        use crate::api::dto::ApiRequest;
        use crate::api::execute;
        use crate::storage::Registry;
        use motiflow_core::project::Project;
        use motiflow_core::time::TimeSignature;

        let document = FileDocument::new(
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
                &document,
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
