//! 工程级写入（project_update / project_create）与输入形态的契约测试。
//!
//! 单独成模块是因为这里验证的是「一个命令改整份工程属性」的语义：原子失败、
//! 一层撤销、dry-run、非破坏缩短、文档身份切换。片段/音符级写入仍在
//! `write_tests.rs`。

use motiflow_core::project::{Chord, Clip, ClipId, Instrument, Note, Project, Track, TrackId};
use motiflow_core::time::{Curve, Tick, TimeSignature};
use serde_json::{Value, json};

use super::document::{Document, FileDocument};
use super::dto::{ApiRequest, ApiResponse};
use super::execute;
use crate::storage::Registry;

fn note(at: i64, key: u8) -> Note {
    Note {
        at: Tick(at),
        key,
        velocity: 90,
        length: Tick(240),
    }
}

fn midi_project() -> Project {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(12), "Verse", Tick(3840), Tick(7680));
    clip.notes = vec![note(0, 36), note(960, 40)];
    track.clips.push(clip);
    project.tracks.push(track);
    project
}

fn midi_document() -> FileDocument {
    FileDocument::new(midi_project(), None, Registry::default())
}

fn call(document: &mut FileDocument, tool: &str, arguments: Value) -> ApiResponse {
    execute(
        &ApiRequest {
            tool: tool.to_owned(),
            arguments,
        },
        document,
    )
}

fn data(document: &mut FileDocument, tool: &str, arguments: Value) -> Value {
    let response = call(document, tool, arguments);
    assert!(response.ok, "{:?}", response.error);
    response.data.unwrap()
}

fn assert_invalid_field(response: &ApiResponse, expected: &str) {
    let error = response
        .error
        .as_ref()
        .unwrap_or_else(|| panic!("应失败并指向 {expected}"));
    assert_eq!(error.code, "invalid_arg", "{}", error.message);
    assert_eq!(error.field.as_deref(), Some(expected), "{}", error.message);
}

// ------------------------------------------------------------ project_update

#[test]
fn project_update_commits_all_fields_in_one_labelled_layer_and_undo_restores_them() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();

    let response = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "tempo":[
                {"at":"1.1.0", "bpm":100.0},
                {"at":"3.1.0", "bpm":80.0, "curve":"ramp"},
                {"at":"5.1.0", "bpm":90.0}
            ],
            "meter":[
                {"at":"1.1.0", "time_signature":"4/4"},
                {"at":"3.1.0", "time_signature":"3/4"}
            ],
            "key":"D 大调",
            "length_bars":6,
            "loop_range":{"start":"1.1.0", "end":"5.1.0"},
            "label":"AI: 工程属性"
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.changed, Some(true));
    assert_eq!(response.rev, rev + 1);
    assert_eq!(response.undo.as_ref().unwrap().layers, 1);
    assert_eq!(document.last_undo_label_for_test(), Some("AI: 工程属性"));

    let data = response.data.as_ref().unwrap();
    assert_eq!(
        data["updated"],
        json!(["meter", "tempo", "length_bars", "loop_range", "key"])
    );
    // 4/4 前两小节 + 3/4 之后：第 6 小节落在 7680 + 4 * 2880。
    assert_eq!(data["length_bars"], 6);
    assert_eq!(data["length_ticks"], 19_200);
    assert_eq!(data["key"], "D 大调");
    assert_eq!(data["tempo"][1]["bpm"], 80.0);
    assert_eq!(data["tempo"][1]["curve"], "ramp");
    assert_eq!(data["meter"][1]["time_signature"], "3/4");
    assert_eq!(data["loop_range"]["start"]["tick"], 0);
    assert_eq!(data["loop_range"]["end"]["tick"], 13_440);

    let project = document.project();
    assert_eq!(project.length, Tick(19_200));
    assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(13_440))));
    assert_eq!(project.key, "D 大调");
    assert_eq!(project.tempo.bpm_at(Tick(7680)), 80.0);
    assert_eq!(project.meter.ts_at(Tick(7680)), TimeSignature::new(3, 4));

    assert!(document.undo_for_test());
    assert_eq!(document.project(), &before, "一层 undo 恢复所有字段");
}

#[test]
fn project_update_dry_run_previews_on_a_copy_and_reports_only_real_changes() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();

    let preview = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "tempo":[{"at":"1.1.0", "bpm":60.0}],
            "length_bars":2,
            "dry_run":true
        }),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.changed, Some(false));
    assert_eq!(preview.rev, rev);
    assert_eq!(preview.undo.as_ref().unwrap().layers, 0);
    let data = preview.data.as_ref().unwrap();
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["would_change"], true);
    assert_eq!(data["length_bars"], 2);
    assert_eq!(data["length_ticks"], 7680);
    assert_eq!(
        data["updated"],
        json!(["tempo", "length_bars", "loop_range"]),
        "没显式请求 loop_range，但长度变化确实夹了循环，必须如实上报"
    );
    assert_eq!(data["out_of_range_clips"], 1, "越界片段只计数，不搬动");
    let report = preview.report.as_ref().unwrap();
    assert_eq!(report.adjustments.len(), 1);
    assert!(report.adjustments[0].contains("loop_range"));
    assert_eq!(report.affected_range.as_ref().unwrap().to.tick, 7680);
    let warnings = preview.warnings.as_ref().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "project.content_out_of_range");
    assert_eq!(document.project(), &before, "dry-run 不碰真实工程");
    assert_eq!(document.revision(), rev);
    assert!(document.last_undo_label_for_test().is_none());

    let committed = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "tempo":[{"at":"1.1.0", "bpm":60.0}],
            "length_bars":2
        }),
    );
    assert!(committed.ok, "{:?}", committed.error);
    assert_eq!(committed.changed, Some(true));
    assert_eq!(committed.rev, rev + 1);
    assert_eq!(
        committed.data.as_ref().unwrap()["updated"],
        data["updated"],
        "预览和提交必须给出同一份事实"
    );
    assert_eq!(document.project().length, Tick(7680));
    assert_eq!(
        document.project().tracks[0].clips[0].length,
        Tick(7680),
        "缩短长度不裁片段"
    );
}

#[test]
fn project_update_rejects_stale_rev_and_empty_or_noop_requests() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();

    let stale = call(
        &mut document,
        "project_update",
        json!({"if_rev": rev + 1, "tempo":[{"at":"1.1.0", "bpm":90.0}]}),
    );
    let error = stale.error.as_ref().unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.field.as_deref(), Some("if_rev"));
    assert_eq!(error.actual_rev, Some(rev));

    let empty = call(&mut document, "project_update", json!({"if_rev": rev}));
    assert_eq!(empty.error.as_ref().unwrap().code, "invalid_arg");

    let noop = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev, "key":"", "length_bars":8,
            "loop_range":{"start":"1.1.0", "end":"9.1.0"}
        }),
    );
    assert!(noop.ok, "{:?}", noop.error);
    assert_eq!(noop.changed, Some(false));
    assert_eq!(noop.rev, rev);
    assert_eq!(noop.undo.as_ref().unwrap().layers, 0);
    let data = noop.data.as_ref().unwrap();
    assert_eq!(data["updated"], json!([]), "no-op 不能虚报字段");
    assert_eq!(data["would_change"], false);
    assert_eq!(document.project(), &before);
    assert_eq!(document.revision(), rev);
}

#[test]
fn project_update_rejects_invalid_values_without_touching_the_project() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();
    let cases: &[(Value, &str)] = &[
        (json!({"tempo":[]}), "tempo"),
        (json!({"tempo":[{"at":"2.1.0", "bpm":90.0}]}), "tempo[0].at"),
        (
            json!({"tempo":[{"at":"1.1.0", "bpm":19.0}]}),
            "tempo[0].bpm",
        ),
        (
            json!({"tempo":[{"at":"1.1.0", "bpm":401.0}]}),
            "tempo[0].bpm",
        ),
        (
            json!({"tempo":[{"at":"1.1.0", "bpm":90.0}, {"at":"1.1.0", "bpm":100.0}]}),
            "tempo[1].at",
        ),
        (
            json!({"tempo":[{"at":"1.1.0", "bpm":90.0, "curve":"swoop"}]}),
            "tempo[0].curve",
        ),
        (json!({"meter":[]}), "meter"),
        (
            json!({"meter":[{"at":"1.1.0", "time_signature":"5/7"}]}),
            "meter[0].time_signature",
        ),
        (
            json!({"meter":[{"at":"2.1.0", "time_signature":"4/4"}]}),
            "meter[0].at",
        ),
        // 3/4 从 3.1.0 起后，旧表的 5.1.0（15360）落在新表小节中间。
        (
            json!({"meter":[
                {"at":"1.1.0", "time_signature":"4/4"},
                {"at":"3.1.0", "time_signature":"3/4"},
                {"at":"5.1.0", "time_signature":"4/4"}
            ]}),
            "meter[2].at",
        ),
        (json!({"key":"H 大调"}), "key"),
        (json!({"length_bars":0}), "length_bars"),
        (json!({"length_bars":2049}), "length_bars"),
        (
            json!({"loop_range":{"start":"1.1.0", "end":"1.1.0"}}),
            "loop_range.end",
        ),
        (
            json!({"loop_range":{"start":"1.1.0", "end":"10.1.0"}}),
            "loop_range.end",
        ),
        (
            json!({"loop_range":{"start":{"tick":-1}, "end":"2.1.0"}}),
            "loop_range.start",
        ),
    ];
    for (index, (fields, expected_field)) in cases.iter().enumerate() {
        let mut arguments = fields.clone();
        arguments["if_rev"] = json!(rev);
        let response = call(&mut document, "project_update", arguments);
        let error = response
            .error
            .as_ref()
            .unwrap_or_else(|| panic!("case {index} 应该失败"));
        assert_eq!(error.code, "invalid_arg", "case {index}：{}", error.message);
        assert_eq!(
            error.field.as_deref(),
            Some(*expected_field),
            "case {index}：{}",
            error.message
        );
        assert_eq!(document.project(), &before, "case {index} 不能改工程");
        assert_eq!(document.revision(), rev, "case {index} 不能推进 rev");
    }
}

#[test]
fn project_update_parses_positions_with_the_old_meter_and_length_with_the_new_one() {
    let mut document = midi_document();
    let rev = document.revision();
    let response = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "meter":[
                {"at":"1.1.0", "time_signature":"4/4"},
                {"at":"5.1.0", "time_signature":"3/4"}
            ],
            "length_bars":10,
            "loop_range":{"start":"5.1.0", "end":"7.1.0"}
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    // 5.1.0 按旧 4/4 表解析 = 15360；3/4 从该 tick 起，10 小节 = 15360 + 6 * 2880。
    assert_eq!(document.project().length, Tick(32_640));
    assert_eq!(
        document.project().loop_range,
        Some((Tick(15_360), Tick(21_120)))
    );
    assert_eq!(
        document.project().meter.ts_at(Tick(15_360)),
        TimeSignature::new(3, 4)
    );
    let data = response.data.as_ref().unwrap();
    assert_eq!(data["length_bars"], 10);
    assert_eq!(data["loop_range"]["start"]["tick"], 15_360);

    // 显式 null 清除循环；再给一次 null 就是真正的 no-op。
    let cleared = call(
        &mut document,
        "project_update",
        json!({"if_rev": response.rev, "loop_range": null}),
    );
    assert!(cleared.ok, "{:?}", cleared.error);
    assert_eq!(cleared.changed, Some(true));
    assert_eq!(
        cleared.data.as_ref().unwrap()["updated"],
        json!(["loop_range"])
    );
    assert!(cleared.data.as_ref().unwrap()["loop_range"].is_null());
    assert_eq!(document.project().loop_range, None);

    let again = call(
        &mut document,
        "project_update",
        json!({"if_rev": cleared.rev, "loop_range": null}),
    );
    assert!(again.ok, "{:?}", again.error);
    assert_eq!(again.changed, Some(false));
    assert_eq!(again.data.as_ref().unwrap()["updated"], json!([]));
}

#[test]
fn project_update_shortening_reports_out_of_range_content_without_moving_it() {
    let mut project = midi_project();
    project.chords.push(Chord {
        at: Tick(6 * 3840),
        length: Tick(3840),
        symbol: "D".to_owned(),
    });
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let response = call(
        &mut document,
        "project_update",
        json!({"if_rev": rev, "length_bars":2}),
    );
    assert!(response.ok, "{:?}", response.error);
    let data = response.data.as_ref().unwrap();
    assert_eq!(data["out_of_range_clips"], 1);
    assert_eq!(data["out_of_range_chords"], 1);
    let warnings = response.warnings.as_ref().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "project.content_out_of_range");
    assert!(warnings[0].message.contains("片段"));

    let project = document.project();
    assert_eq!(project.length, Tick(7680));
    assert_eq!(project.tracks[0].clips[0].start, Tick(3840));
    assert_eq!(project.tracks[0].clips[0].length, Tick(7680));
    assert_eq!(project.chords[0].at, Tick(23_040));
}

#[test]
fn project_update_explains_a_loop_trimmed_without_changing_the_length() {
    let mut project = midi_project();
    // 载入的旧工程允许循环越界（validate 只要求 end > start）。
    project.loop_range = Some((Tick(6 * 3840), Tick(10 * 3840)));
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let response = call(
        &mut document,
        "project_update",
        json!({"if_rev": rev, "length_bars": 8}),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.changed, Some(true));
    assert_eq!(
        response.data.as_ref().unwrap()["updated"],
        json!(["loop_range"]),
        "长度没变，不能虚报 length_bars"
    );
    assert_eq!(
        document.project().loop_range,
        Some((Tick(6 * 3840), Tick(8 * 3840)))
    );
    let report = response.report.as_ref().unwrap();
    assert_eq!(report.adjustments.len(), 1);
    assert!(
        report.adjustments[0].contains("保持 8 小节"),
        "{}",
        report.adjustments[0]
    );
}

/// 同小节数换拍（4/4 8 小节 ↔ 3/4 8 小节）时，实际 tick 长度变了：不能说
/// 「保持 8 小节」，必须说清是拍号导致长度改变、循环自动跟随。
#[test]
fn project_update_explains_a_loop_that_follows_a_meter_only_length_change() {
    let mut document = FileDocument::new(
        Project::new(120.0, TimeSignature::new(4, 4), 8),
        None,
        Registry::default(),
    );
    let rev = document.revision();

    let response = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "meter":[{"at":"1.1.0", "time_signature":"3/4"}],
            "length_bars": 8
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.changed, Some(true));
    let next_rev = response.rev;
    let data = response.data.as_ref().unwrap();
    assert_eq!(data["length_bars"], 8);
    assert_eq!(data["length_ticks"], 8 * 2880);
    assert_eq!(
        data["updated"],
        json!(["meter", "length_bars", "loop_range"])
    );
    assert_eq!(
        document.project().length,
        Tick(8 * 2880),
        "3/4 的 8 小节是 23040 tick"
    );
    assert_eq!(
        document.project().loop_range,
        Some((Tick::ZERO, Tick(8 * 2880))),
        "整首循环跟着新长度走"
    );
    let report = response.report.as_ref().unwrap();
    assert_eq!(report.adjustments.len(), 1);
    let text = &report.adjustments[0];
    assert!(
        !text.contains("保持 8 小节"),
        "同小节数换拍不能写成「保持 8 小节」：{text}"
    );
    assert!(text.contains("拍号"), "必须说明是拍号变化：{text}");
    assert!(
        text.contains("30720") && text.contains("23040"),
        "必须给出实际 tick 长度的变化：{text}"
    );

    // 反向：3/4 8 小节（23040）→ 4/4 8 小节（30720）。
    let reverse = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": next_rev,
            "meter":[{"at":"1.1.0", "time_signature":"4/4"}],
            "length_bars": 8
        }),
    );
    assert!(reverse.ok, "{:?}", reverse.error);
    assert_eq!(reverse.data.as_ref().unwrap()["length_ticks"], 8 * 3840);
    assert_eq!(document.project().length, Tick(8 * 3840));
    assert_eq!(
        document.project().loop_range,
        Some((Tick::ZERO, Tick(8 * 3840)))
    );
    let report = reverse.report.as_ref().unwrap();
    assert_eq!(report.adjustments.len(), 1);
    let text = &report.adjustments[0];
    assert!(!text.contains("保持 8 小节"), "{text}");
    assert!(text.contains("拍号"), "{text}");
    assert!(text.contains("23040") && text.contains("30720"), "{text}");
}

// ------------------------------------------------------------ project_create

/// `Document` 默认的 `create_project` 返回 not_supported。预览必须和正式执行
/// 走同一道门：不支持该能力的宿主不能靠 `dry_run:true` 谎报 `would_create`。
#[test]
fn project_create_reports_unsupported_hosts_for_both_preview_and_commit() {
    use std::path::Path;

    use super::document::{ProjectSaveResult, RegisteredInstrument};
    use super::error::ApiError;
    use crate::edit::ChangeSet;
    use crate::session::Commit;

    /// 只实现必填方法、不覆盖 `create_project` 的宿主包装。
    struct NoCreateDocument {
        inner: FileDocument,
    }

    impl Document for NoCreateDocument {
        fn project(&self) -> &Project {
            self.inner.project()
        }

        fn revision(&self) -> u64 {
            self.inner.revision()
        }

        fn is_dirty(&self) -> bool {
            self.inner.is_dirty()
        }

        fn project_path(&self) -> Option<&Path> {
            self.inner.project_path()
        }

        fn instruments(&self) -> Vec<RegisteredInstrument> {
            self.inner.instruments()
        }

        fn ensure_writable(&self) -> Result<(), ApiError> {
            self.inner.ensure_writable()
        }

        fn apply(
            &mut self,
            label: &str,
            operation: &mut dyn FnMut(&mut Project) -> Result<ChangeSet, ApiError>,
        ) -> Result<Commit<()>, ApiError> {
            self.inner.apply(label, operation)
        }

        fn save_project(
            &mut self,
            path: Option<&Path>,
            overwrite: bool,
            dry_run: bool,
        ) -> Result<ProjectSaveResult, ApiError> {
            self.inner.save_project(path, overwrite, dry_run)
        }
    }

    let mut document = NoCreateDocument {
        inner: midi_document(),
    };
    let before = document.project().clone();
    let rev = document.revision();

    for dry_run in [true, false] {
        let response = execute(
            &ApiRequest {
                tool: "project_create".to_owned(),
                arguments: json!({"bpm":34.0, "dry_run":dry_run}),
            },
            &mut document,
        );
        let error = response
            .error
            .as_ref()
            .unwrap_or_else(|| panic!("dry_run={dry_run} 必须报不支持"));
        assert_eq!(error.code, "not_supported", "dry_run={dry_run}");
        assert_eq!(document.project(), &before, "失败时工程不能变");
        assert_eq!(document.revision(), rev, "失败时 rev 不能变");
        assert_eq!(document.project_path(), None);
    }
}

#[test]
fn project_create_applies_defaults_and_previews_without_switching_the_document() {
    let mut document = FileDocument::new(
        Project::new(120.0, TimeSignature::new(4, 4), 64),
        None,
        Registry::default(),
    );
    let before = document.project().clone();
    let rev = document.revision();

    let preview = call(&mut document, "project_create", json!({"dry_run":true}));
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.changed, Some(false));
    assert_eq!(preview.rev, rev);
    assert_eq!(preview.undo.as_ref().unwrap().layers, 0);
    let data = preview.data.as_ref().unwrap();
    assert_eq!(data["name"], "未命名工程");
    assert_eq!(data["bpm"], 120.0);
    assert_eq!(data["meter"], "4/4");
    assert_eq!(data["key"], "");
    assert_eq!(data["length_bars"], 64);
    assert_eq!(data["length_ticks"], 64 * 3840);
    assert_eq!(data["loop_range"]["end"]["tick"], 64 * 3840);
    assert_eq!(data["discarded_changes"], false);
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["would_create"], true);
    assert_eq!(document.project(), &before, "dry-run 不重置当前文档");
    assert_eq!(document.revision(), rev);

    let created = call(
        &mut document,
        "project_create",
        json!({"bpm":34.0, "meter":"4/4", "key":"D 大调", "length_bars":24}),
    );
    assert!(created.ok, "{:?}", created.error);
    assert_eq!(created.changed, Some(false), "文档身份切换不是 score 提交");
    assert!(created.rev > rev, "reset 后 rev 必须严格单调");
    assert_eq!(created.undo.as_ref().unwrap().layers, 0);
    let data = created.data.as_ref().unwrap();
    assert_eq!(data["bpm"], 34.0);
    assert_eq!(data["length_bars"], 24);
    assert_eq!(data["key"], "D 大调");
    assert_eq!(data["discarded_changes"], false);
    assert_eq!(data["would_create"], true);

    let project = document.project();
    assert_eq!(project.tempo.bpm_at(Tick::ZERO), 34.0);
    assert_eq!(project.length, Tick(24 * 3840));
    assert_eq!(
        project.loop_range,
        Some((Tick::ZERO, Tick(24 * 3840))),
        "新工程整首循环"
    );
    assert_eq!(project.key, "D 大调");
    assert!(project.tracks.is_empty());
    assert!(project.sections.is_empty());
    assert!(project.chords.is_empty());
    assert!(project.project_id.is_empty(), "新工程不能继承旧身份");
    assert_eq!(document.project_path(), None);
    assert!(!document.is_dirty(), "创建后是干净保存点，但没有自动写盘");

    // 无名工程保存仍要求显式 path。
    let unsaved = call(&mut document, "project_save", json!({}));
    let error = unsaved.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("path"));
    assert!(!document.is_dirty());
}

#[test]
fn project_create_refuses_unsaved_changes_unless_discarded_and_invalidates_old_revs() {
    let mut document = midi_document();
    let added = call(&mut document, "track_add", json!({"name":"Dirty"}));
    assert!(added.ok, "{:?}", added.error);
    assert!(document.is_dirty());
    let rev = document.revision();
    let before = document.project().clone();

    let refused = call(&mut document, "project_create", json!({"bpm":34.0}));
    let error = refused.error.as_ref().unwrap();
    assert_eq!(error.code, "project.unsaved");
    assert_eq!(error.field.as_deref(), Some("discard_changes"));
    assert_eq!(document.project(), &before, "拒绝时必须完全不变");
    assert_eq!(document.revision(), rev);

    // dry-run 与正式执行共用同一套 guard：预览不能谎称“正式执行会成功”。
    let preview_refused = call(
        &mut document,
        "project_create",
        json!({"bpm":34.0, "dry_run":true}),
    );
    let error = preview_refused.error.as_ref().unwrap();
    assert_eq!(error.code, "project.unsaved");
    assert_eq!(error.field.as_deref(), Some("discard_changes"));
    assert_eq!(document.project(), &before, "被拒的预览也不能改工程");
    assert_eq!(document.revision(), rev);

    let created = call(
        &mut document,
        "project_create",
        json!({"bpm":34.0, "discard_changes":true}),
    );
    assert!(created.ok, "{:?}", created.error);
    assert_eq!(
        created.data.as_ref().unwrap()["discarded_changes"],
        true,
        "必须如实报告丢弃了未保存修改"
    );
    assert!(created.rev > rev);
    assert!(document.project().tracks.is_empty());

    // 旧 if_rev 在切换后一律 stale。
    let stale = call(
        &mut document,
        "project_update",
        json!({"if_rev": rev, "key":"C 大调"}),
    );
    let error = stale.error.as_ref().unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_rev, Some(created.rev));

    // bpm 越界不夹取。
    let out_of_range = call(
        &mut document,
        "project_create",
        json!({"bpm":401.0, "discard_changes":true}),
    );
    let error = out_of_range.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("bpm"));
}

#[test]
fn project_create_rejects_invalid_initial_values() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();
    let cases: &[(Value, &str)] = &[
        (json!({"bpm":0.0}), "bpm"),
        (json!({"bpm":19.9}), "bpm"),
        (json!({"bpm":400.1}), "bpm"),
        (json!({"meter":"5/7"}), "meter"),
        (json!({"meter":"4/4/4"}), "meter"),
        (json!({"key":"H 大调"}), "key"),
        (json!({"length_bars":0}), "length_bars"),
        (json!({"length_bars":2049}), "length_bars"),
    ];
    for (index, (arguments, expected_field)) in cases.iter().enumerate() {
        let response = call(&mut document, "project_create", arguments.clone());
        let error = response
            .error
            .as_ref()
            .unwrap_or_else(|| panic!("case {index} 应该失败"));
        assert_eq!(error.code, "invalid_arg", "case {index}：{}", error.message);
        assert_eq!(
            error.field.as_deref(),
            Some(*expected_field),
            "case {index}：{}",
            error.message
        );
        assert_eq!(document.project(), &before, "case {index} 不能改工程");
        assert_eq!(document.revision(), rev, "case {index} 不能推进 rev");
    }
}

#[test]
fn project_update_normalizes_the_last_tempo_curve_without_hidden_changes() {
    let mut document = midi_document();
    let before = document.project().clone();
    let rev = document.revision();

    // 与当前速度完全相同，只是最后一个点带了 ramp：最后点没有下一段，
    // 必须按 step 归一化后成为 no-op，不能留下看不见的内部差异。
    let same = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": rev,
            "tempo":[{"at":"1.1.0", "bpm":120.0, "curve":"ramp"}]
        }),
    );
    assert!(same.ok, "{:?}", same.error);
    assert_eq!(same.changed, Some(false));
    assert_eq!(same.rev, rev);
    assert_eq!(same.undo.as_ref().unwrap().layers, 0);
    assert_eq!(same.data.as_ref().unwrap()["updated"], json!([]));
    assert_eq!(document.project(), &before);

    // 多点列表最后点 ramp：存进去的仍是 step，重复同一请求不能产生隐藏差异。
    let with_points = json!({
        "if_rev": rev,
        "tempo":[
            {"at":"1.1.0", "bpm":100.0},
            {"at":"3.1.0", "bpm":80.0, "curve":"ramp"}
        ]
    });
    let committed = call(&mut document, "project_update", with_points.clone());
    assert!(committed.ok, "{:?}", committed.error);
    assert_eq!(committed.changed, Some(true));
    assert_eq!(
        committed.data.as_ref().unwrap()["updated"],
        json!(["tempo"])
    );
    let points: Vec<_> = document.project().tempo.points_with_curve().collect();
    assert_eq!(
        points[1].2,
        Curve::Step,
        "最后一点必须归一化成 step，跟 points_with_curve 的公共语义一致"
    );

    let mut repeated = with_points;
    repeated["if_rev"] = json!(committed.rev);
    let repeat = call(&mut document, "project_update", repeated);
    assert!(repeat.ok, "{:?}", repeat.error);
    assert_eq!(repeat.changed, Some(false), "同一请求不能产生隐藏差异");
    assert_eq!(repeat.rev, committed.rev);
    assert_eq!(repeat.data.as_ref().unwrap()["updated"], json!([]));

    // 中间点 ramp 仍然正常工作；最后一点即使传 ramp 也读回 step。
    let middle = call(
        &mut document,
        "project_update",
        json!({
            "if_rev": committed.rev,
            "tempo":[
                {"at":"1.1.0", "bpm":100.0},
                {"at":"3.1.0", "bpm":80.0, "curve":"ramp"},
                {"at":"5.1.0", "bpm":90.0, "curve":"ramp"}
            ]
        }),
    );
    assert!(middle.ok, "{:?}", middle.error);
    let data = middle.data.as_ref().unwrap();
    assert_eq!(data["updated"], json!(["tempo"]));
    assert_eq!(data["tempo"][1]["curve"], "ramp");
    assert_eq!(data["tempo"][2]["curve"], "step");
}

// ------------------------------------------------------------ 读取默认窗口

#[test]
fn arrangement_get_defaults_to_the_whole_project_and_copes_with_an_empty_one() {
    let mut document = midi_document();
    let whole = data(&mut document, "arrangement_get", json!({}));
    assert_eq!(whole["range"]["from"]["tick"], 0);
    assert_eq!(whole["range"]["to"]["tick"], 8 * 3840);
    assert_eq!(whole["tracks"][0]["clips"][0]["clip_id"], "c12");

    // 只给 from 时 to 仍是工程末尾。
    let tail = data(&mut document, "arrangement_get", json!({"from":"2.1.0"}));
    assert_eq!(tail["range"]["from"]["tick"], 3840);
    assert_eq!(tail["range"]["to"]["tick"], 8 * 3840);

    // 零长度工程没有“末尾”可读：退回一小节安全窗口，不能因 to == from 报错。
    let mut empty = FileDocument::new(
        Project::new(120.0, TimeSignature::new(4, 4), 0),
        None,
        Registry::default(),
    );
    let window = data(&mut empty, "arrangement_get", json!({}));
    assert_eq!(window["range"]["from"]["tick"], 0);
    assert_eq!(window["range"]["to"]["tick"], 3840);
    assert!(window["tracks"].as_array().unwrap().is_empty());

    // 显式范围仍要求 from < to，且保留最大范围限制。
    let bad = call(
        &mut document,
        "arrangement_get",
        json!({"from":"5.1.0", "to":"5.1.0"}),
    );
    assert_eq!(bad.error.unwrap().code, "invalid_arg");
    let huge = call(
        &mut document,
        "arrangement_get",
        json!({"from":"1.1.0", "to":"514.1.0"}),
    );
    assert_eq!(huge.error.unwrap().code, "too_large");
}

// ------------------------------------------------------------ duration 输入

#[test]
fn duration_input_accepts_tick_objects_and_reports_precise_fields() {
    let mut document = midi_document();
    let created = call(
        &mut document,
        "clip_create",
        json!({
            "track_id":"t1", "name":"Tick length", "at":"1.1.0",
            "length":{"tick":3840},
            "notes":[{
                "offset":{"tick":0}, "pitch":"C2", "duration":{"tick":240}, "velocity":80
            }]
        }),
    );
    assert!(created.ok, "{:?}", created.error);
    let clip_id = created.data.as_ref().unwrap()["clip_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = call(&mut document, "clip_get", json!({"clip_id":clip_id}));
    assert!(read.ok, "{:?}", read.error);
    let data = read.data.unwrap();
    assert_eq!(data["length_ticks"], 3840);
    assert_eq!(data["notes"][0]["duration"], 240);

    // notes_add / notes_update 的 duration 同样收 {tick:N}。
    let added = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":clip_id, "if_content_rev":data["content_rev"],
            "notes":[{"offset":{"tick":960}, "pitch":"E2", "duration":{"tick":480}, "velocity":80}]
        }),
    );
    assert!(added.ok, "{:?}", added.error);

    let reread = call(&mut document, "clip_get", json!({"clip_id":clip_id}));
    let reread = reread.data.unwrap();
    let updated = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":clip_id, "if_content_rev":reread["content_rev"],
            "selection":{"all":{}}, "set":{"duration":{"tick":240}}
        }),
    );
    assert!(updated.ok, "{:?}", updated.error);
    let reread = call(&mut document, "clip_get", json!({"clip_id":clip_id}));
    let reread = reread.data.unwrap();
    assert!(
        reread["notes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|note| note["duration"] == 240)
    );

    // clip_update.length 也收对象。
    let rev = document.revision();
    let resized = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":clip_id, "length":{"tick":1920},
            "if_rev":rev,
            "if_placement_rev":reread["placement_rev"]
        }),
    );
    assert!(resized.ok, "{:?}", resized.error);
    assert_eq!(resized.data.as_ref().unwrap()["length_ticks"], 1920);

    // 非法/非正值仍然精确指向字段。
    let zero_length = call(
        &mut document,
        "clip_create",
        json!({"track_id":"t1", "name":"Zero", "at":"6.1.0", "length":{"tick":0}}),
    );
    assert_invalid_field(&zero_length, "length");

    let zero_note = call(
        &mut document,
        "clip_create",
        json!({
            "track_id":"t1", "name":"Zero note", "at":"6.1.0", "length_bars":1,
            "notes":[{"offset":{"tick":0}, "pitch":60, "duration":{"tick":0}, "velocity":80}]
        }),
    );
    assert_invalid_field(&zero_note, "notes[0].duration");

    let bad_text = call(
        &mut document,
        "clip_create",
        json!({
            "track_id":"t1", "name":"Bad text", "at":"6.1.0", "length_bars":1,
            "notes":[{"offset":{"tick":0}, "pitch":60, "duration":"bogus", "velocity":80}]
        }),
    );
    assert_invalid_field(&bad_text, "notes[0].duration");
    assert!(
        bad_text
            .error
            .as_ref()
            .unwrap()
            .allowed_values
            .as_ref()
            .unwrap()
            .contains(&"{\"tick\":240}".to_owned())
    );

    // serde 层失败不再抛 “untagged enum” 噪音，而是说清可收什么。
    for duration in [json!(true), json!(1.5)] {
        let wrong_type = call(
            &mut document,
            "clip_create",
            json!({
                "track_id":"t1", "name":"Wrong", "at":"6.1.0", "length_bars":1,
                "notes":[{"offset":{"tick":0}, "pitch":60, "duration":duration, "velocity":80}]
            }),
        );
        let error = wrong_type.error.as_ref().unwrap();
        assert_eq!(error.field.as_deref(), Some("notes[0].duration"));
        assert!(error.message.contains("整数 tick"), "{}", error.message);
        assert!(
            !error.message.contains("did not match any variant"),
            "{}",
            error.message
        );
    }

    let unknown_tick = call(
        &mut document,
        "clip_create",
        json!({"track_id":"t1", "name":"Unknown", "at":"6.1.0", "length":{"ticks":240}}),
    );
    assert_invalid_field(&unknown_tick, "length.ticks");

    let set_negative = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":clip_id, "if_content_rev":reread["content_rev"],
            "selection":{"all":{}}, "set":{"duration":{"tick":-5}}
        }),
    );
    assert_invalid_field(&set_negative, "set.duration");
}

#[test]
fn missing_serde_fields_keep_their_exact_path() {
    let mut document = midi_document();

    // 根字段：不能退化成没有 field 的 invalid_arg，也不能是 "."。
    let root = call(&mut document, "clip_get", json!({}));
    let error = root.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("clip_id"));
    assert!(error.message.contains("clip_id"), "{}", error.message);

    // 嵌套字段：保留 serde_path_to_error 的完整路径。
    let nested = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c12", "if_content_rev":1,
            "notes":[{"offset":{"tick":0}, "pitch":60, "velocity":80}]
        }),
    );
    let error = nested.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("notes[0].duration"));

    // 新请求对象的未知字段也要给出该对象自己的字段表，而不是默认的 {tick}。
    let rev = document.revision();
    let tempo_unknown = call(
        &mut document,
        "project_update",
        json!({"if_rev":rev, "tempo":[{"at":"1.1.0", "bpm":90.0, "bps":1}]}),
    );
    let error = tempo_unknown.error.as_ref().unwrap();
    assert_eq!(error.field.as_deref(), Some("tempo[0].bps"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(&["at".to_owned(), "bpm".to_owned(), "curve".to_owned()][..])
    );

    let loop_unknown = call(
        &mut document,
        "project_update",
        json!({"if_rev":rev, "loop_range":{"start":"1.1.0", "end":"2.1.0", "extra":1}}),
    );
    let error = loop_unknown.error.as_ref().unwrap();
    assert_eq!(error.field.as_deref(), Some("loop_range.extra"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(&["start".to_owned(), "end".to_owned()][..])
    );
}
