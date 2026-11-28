use motiflow_core::performance::PerformanceEvent;
use motiflow_core::project::{AudioClip, Clip, ClipId, Instrument, Note, Project, Track, TrackId};
use motiflow_core::time::{Tick, TimeSignature};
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

fn midi_document(with_performance: bool) -> FileDocument {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(12), "Verse", Tick(3840), Tick(7680));
    clip.notes = vec![note(0, 36), note(960, 40)];
    if with_performance {
        clip.performance.push(
            PerformanceEvent::new(
                Tick::ZERO,
                motiflow_core::performance::PerformanceKind::control_change(64, 127).unwrap(),
            )
            .unwrap(),
        );
    }
    track.clips.push(clip);
    project.tracks.push(track);
    FileDocument::new(project, None, Registry::default())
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

fn clip_revisions(document: &mut FileDocument, clip_id: &str) -> (u64, u64) {
    let response = call(document, "clip_get", json!({"clip_id":clip_id}));
    assert!(response.ok, "{:?}", response.error);
    let data = response.data.unwrap();
    (
        data["content_rev"].as_u64().unwrap(),
        data["placement_rev"].as_u64().unwrap(),
    )
}

fn create_arguments(dry_run: bool) -> Value {
    json!({
        "track_id":"t1",
        "name":"AI Bass",
        "at":"1.1.0",
        "length_bars":1,
        "notes":[{
            "offset":"1.1.0", "pitch":"C2", "duration":"1/4", "velocity":80
        }],
        "dry_run":dry_run,
        "label":"AI: 测试创建"
    })
}

#[test]
fn clip_create_dry_run_commit_and_undo_share_one_atomic_command() {
    let mut document = midi_document(false);
    let before = document.project().clone();
    let rev = document.revision();

    let preview = call(&mut document, "clip_create", create_arguments(true));
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.rev, rev);
    assert_eq!(preview.changed, Some(false));
    assert_eq!(preview.data.as_ref().unwrap()["clip_id"], "c13");
    assert!(preview.data.as_ref().unwrap()["content_rev"].is_null());
    assert!(preview.data.as_ref().unwrap()["placement_rev"].is_null());
    assert_eq!(preview.data.as_ref().unwrap()["would_change"], true);
    assert_eq!(preview.report.as_ref().unwrap().added.notes, 1);
    assert_eq!(preview.undo.as_ref().unwrap().layers, 0);
    assert_eq!(document.project(), &before, "dry-run 连 ID 游标都不能消耗");

    let created = call(&mut document, "clip_create", create_arguments(false));
    assert!(created.ok, "{:?}", created.error);
    assert_eq!(created.rev, rev + 1);
    assert_eq!(created.changed, Some(true));
    assert_eq!(created.data.as_ref().unwrap()["clip_id"], "c13");
    assert_eq!(created.undo.as_ref().unwrap().layers, 1);
    assert_eq!(document.last_undo_label_for_test(), Some("AI: 测试创建"));
    let clip = document.project().tracks[0]
        .clips
        .iter()
        .find(|clip| clip.id == ClipId(13))
        .unwrap();
    assert_eq!(clip.start, Tick::ZERO);
    assert_eq!(clip.length, Tick(3840));
    assert_eq!(
        clip.notes,
        vec![Note {
            at: Tick::ZERO,
            key: 36,
            velocity: 80,
            length: Tick(960),
        }]
    );
    assert_eq!(document.project().next_clip_id, 14);

    assert!(document.undo_for_test());
    assert_eq!(document.project().tracks, before.tracks);
    assert_eq!(document.project().next_clip_id, 14, "undo 不回退 ID 游标");
    let recreated = call(&mut document, "clip_create", create_arguments(false));
    assert_eq!(recreated.data.as_ref().unwrap()["clip_id"], "c14");
}

#[test]
fn clip_create_reports_the_actual_out_of_bounds_field() {
    for (arguments, expected_field) in [
        (
            json!({"track_id":"t1", "name":"Outside", "at":"9.1.0", "length_bars":1}),
            "at",
        ),
        (
            json!({"track_id":"t1", "name":"Outside", "at":{"tick":i64::MAX}, "length_bars":1}),
            "at",
        ),
        (
            json!({"track_id":"t1", "name":"Too long", "at":"8.1.0", "length_bars":2}),
            "length_bars",
        ),
        (
            json!({"track_id":"t1", "name":"Too long", "at":"8.1.0", "length":"2/1"}),
            "length",
        ),
    ] {
        let mut document = midi_document(false);
        let before = document.project().clone();
        let response = call(&mut document, "clip_create", arguments);
        assert_eq!(response.error.as_ref().unwrap().code, "invalid_arg");
        assert_eq!(
            response.error.as_ref().unwrap().field.as_deref(),
            Some(expected_field)
        );
        assert_eq!(document.project(), &before);
    }
}

#[test]
fn clip_create_overlap_and_stale_rev_leave_the_whole_document_untouched() {
    let mut document = midi_document(false);
    let before = document.project().clone();
    let rev = document.revision();
    let overlap = call(
        &mut document,
        "clip_create",
        json!({"track_id":"t1", "name":"Overlap", "at":"2.1.0", "length_bars":1}),
    );
    let error = overlap.error.unwrap();
    assert_eq!(error.code, "clip.overlap");
    assert_eq!(error.blocking.as_ref().unwrap().clip_id, "c12");
    assert_eq!(overlap.rev, rev);
    assert_eq!(document.project(), &before);

    let stale = call(
        &mut document,
        "clip_create",
        json!({
            "track_id":"t1", "name":"Stale", "at":"1.1.0", "length_bars":1,
            "if_rev":rev.saturating_add(1)
        }),
    );
    let error = stale.error.unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_rev, Some(rev));
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_write_previews_replaces_and_explicitly_keeps_or_clears_performance() {
    let mut document = midi_document(true);
    let (content, placement) = clip_revisions(&mut document, "c12");
    let original_length = document.project().tracks[0].clips[0].length;
    let before = document.project().clone();
    let notes = json!([{
        "offset":"1.2.0", "pitch":"D4", "duration":"1/8.", "velocity":80
    }]);

    let preview = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "performance":"clear", "notes":notes, "dry_run":true
        }),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.changed, Some(false));
    assert_eq!(preview.data.as_ref().unwrap()["would_change"], true);
    assert_eq!(
        preview.data.as_ref().unwrap()["content_rev"]
            .as_u64()
            .unwrap(),
        content,
        "dry-run 必须返回真实文档 token，不能发放预览指纹"
    );
    assert_eq!(
        preview.data.as_ref().unwrap()["placement_rev"]
            .as_u64()
            .unwrap(),
        placement
    );
    assert_eq!(
        preview.report.as_ref().unwrap().performance_events_cleared,
        Some(1)
    );
    assert_eq!(document.project(), &before);

    let kept = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "performance":"keep", "notes":notes, "label":"AI: 保留 CC"
        }),
    );
    assert!(kept.ok, "{:?}", kept.error);
    assert_eq!(kept.changed, Some(true));
    assert_eq!(
        kept.undo.as_ref().unwrap().label.as_deref(),
        Some("AI: 保留 CC")
    );
    let new_content = kept.data.as_ref().unwrap()["content_rev"].as_u64().unwrap();
    assert_ne!(new_content, content);
    assert_eq!(
        kept.data.as_ref().unwrap()["placement_rev"]
            .as_u64()
            .unwrap(),
        placement,
        "纯内容写入不推进 placement_rev"
    );
    let clip = &document.project().tracks[0].clips[0];
    assert_eq!(clip.length, original_length);
    assert_eq!(clip.notes.len(), 1);
    assert_eq!(clip.notes[0].at, Tick(960));
    assert_eq!(clip.notes[0].key, 62);
    assert_eq!(clip.notes[0].length, Tick(720));
    assert_eq!(clip.performance.len(), 1);

    let stale = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content,
            "performance":"keep", "notes":[]
        }),
    );
    let error = stale.error.unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_content_rev, Some(new_content));

    let cleared = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":new_content, "if_placement_rev":placement,
            "performance":"clear", "notes":notes
        }),
    );
    assert!(cleared.ok, "{:?}", cleared.error);
    assert!(document.project().tracks[0].clips[0].performance.is_empty());
    assert_eq!(
        document.project().tracks[0].clips[0].length,
        original_length
    );
}

#[test]
fn clip_write_rejects_out_of_bounds_notes_and_audio_without_partial_mutation() {
    let mut document = midi_document(false);
    let (content, _) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let outside = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content, "performance":"keep",
            "notes":[{"offset":{"tick":7600}, "pitch":60, "duration":240, "velocity":80}]
        }),
    );
    assert_eq!(outside.error.as_ref().unwrap().code, "note.outside_clip");
    assert_eq!(
        outside.error.as_ref().unwrap().field.as_deref(),
        Some("notes[0].duration")
    );
    assert_eq!(document.project(), &before);

    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new_audio(TrackId(1), "Audio");
    track.clips.push(Clip::new_audio(
        ClipId(1),
        "Take",
        Tick::ZERO,
        Tick(3840),
        AudioClip::empty(),
    ));
    project.tracks.push(track);
    let mut audio = FileDocument::new(project, None, Registry::default());
    let (audio_content, _) = clip_revisions(&mut audio, "c1");
    let before = audio.project().clone();
    let rejected = call(
        &mut audio,
        "clip_write",
        json!({
            "clip_id":"c1", "if_content_rev":audio_content,
            "performance":"clear", "notes":[]
        }),
    );
    assert_eq!(rejected.error.unwrap().code, "clip.kind_mismatch");
    assert_eq!(audio.project(), &before);
}

#[test]
fn bar_offsets_require_placement_revision_but_exact_ticks_do_not() {
    let mut document = midi_document(false);
    let (content, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let note = json!([{"offset":"1.2.0", "pitch":60, "duration":"1/16", "velocity":80}]);
    let missing = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content,
            "performance":"keep", "notes":note
        }),
    );
    assert_eq!(missing.error.as_ref().unwrap().code, "invalid_arg");
    assert_eq!(
        missing.error.as_ref().unwrap().field.as_deref(),
        Some("if_placement_rev")
    );
    assert_eq!(document.project(), &before);

    let stale = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement ^ 1,
            "performance":"keep", "notes":note
        }),
    );
    assert_eq!(stale.error.as_ref().unwrap().code, "stale_revision");
    assert_eq!(
        stale.error.as_ref().unwrap().actual_placement_rev,
        Some(placement)
    );
    assert_eq!(document.project(), &before);

    for exact_notes in [
        json!([{"offset":"4:120", "pitch":60, "duration":"1/16", "velocity":80}]),
        json!([]),
    ] {
        let stale_exact = call(
            &mut document,
            "clip_write",
            json!({
                "clip_id":"c12", "if_content_rev":content,
                "if_placement_rev":placement ^ 1,
                "performance":"keep", "notes":exact_notes
            }),
        );
        assert_eq!(
            stale_exact.error.as_ref().unwrap().code,
            "stale_revision",
            "只要显式传入 placement token，纯 tick/beat 或空音符也必须校验"
        );
        assert_eq!(
            stale_exact.error.as_ref().unwrap().actual_placement_rev,
            Some(placement)
        );
        assert_eq!(document.project(), &before);
    }

    let exact = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c12", "if_content_rev":content, "performance":"keep",
            "notes":[{"offset":"4:120", "pitch":60, "duration":"1/16", "velocity":80}]
        }),
    );
    assert!(exact.ok, "{:?}", exact.error);
    assert_eq!(
        document.project().tracks[0].clips[0].notes[0].at,
        Tick(3960)
    );
}

#[test]
fn noop_clip_write_does_not_advance_any_revision_or_undo() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Empty", Instrument::Unloaded);
    track
        .clips
        .push(Clip::new(ClipId(1), "Empty", Tick::ZERO, Tick(3840)));
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let (content, _) = clip_revisions(&mut document, "c1");
    let rev = document.revision();
    let before = document.project().clone();
    let response = call(
        &mut document,
        "clip_write",
        json!({
            "clip_id":"c1", "if_content_rev":content, "performance":"keep", "notes":[]
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.rev, rev);
    assert_eq!(response.changed, Some(false));
    assert_eq!(response.data.as_ref().unwrap()["would_change"], false);
    assert_eq!(response.data.as_ref().unwrap()["content_rev"], content);
    assert_eq!(response.undo.as_ref().unwrap().layers, 0);
    assert_eq!(document.last_undo_label_for_test(), None);
    assert_eq!(document.project(), &before);
}

#[test]
fn busy_rejects_even_dry_run_but_reads_remain_available() {
    let mut document = midi_document(false);
    document.begin_busy_for_test();
    let response = call(&mut document, "clip_create", create_arguments(true));
    let error = response.error.unwrap();
    assert_eq!(error.code, "busy");
    assert!(error.retry_safe);
    assert_eq!(error.retry_after_ms, Some(100));
    let read = call(&mut document, "project_get", json!({}));
    assert!(read.ok);
}

#[test]
fn write_validation_has_precise_nested_fields_and_never_clamps_velocity() {
    let mut document = midi_document(false);
    let unknown = call(
        &mut document,
        "clip_create",
        json!({
            "track_id":"t1", "name":"Bad", "at":"1.1.0", "length_bars":1,
            "notes":[{"offset":{"tick":0}, "pitch":60, "duration":240, "velocty":90}]
        }),
    );
    let error = unknown.error.unwrap();
    assert_eq!(error.field.as_deref(), Some("notes[0].velocty"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(
            &[
                "offset".to_owned(),
                "pitch".to_owned(),
                "duration".to_owned(),
                "velocity".to_owned()
            ][..]
        )
    );

    for velocity in [0, 128] {
        let response = call(
            &mut document,
            "clip_create",
            json!({
                "track_id":"t1", "name":"Bad", "at":"1.1.0", "length_bars":1,
                "notes":[{
                    "offset":{"tick":0}, "pitch":60, "duration":240, "velocity":velocity
                }]
            }),
        );
        assert_eq!(response.error.as_ref().unwrap().code, "invalid_arg");
        assert_eq!(
            response.error.as_ref().unwrap().field.as_deref(),
            Some("notes[0].velocity")
        );
    }
}
