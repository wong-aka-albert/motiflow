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

fn midi_project(with_performance: bool) -> Project {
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
    project
}

fn midi_document(with_performance: bool) -> FileDocument {
    FileDocument::new(midi_project(with_performance), None, Registry::default())
}

fn with_temp_dir(name: &str, test: impl FnOnce(&std::path::Path)) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "motiflow-api-{name}-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&dir)));
    let _ = std::fs::remove_dir_all(&dir);
    result.unwrap();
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
fn clip_update_previews_commits_and_undoes_one_atomic_placement_change() {
    let mut document = midi_document(true);
    let rev = document.revision();
    let (content, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let arguments = |dry_run| {
        json!({
            "clip_id":"c12", "name":"Chorus", "at":"4.1.0", "length_bars":1,
            "if_rev":rev, "if_placement_rev":placement, "dry_run":dry_run,
            "label":"AI: 移动副歌"
        })
    };

    let preview = call(&mut document, "clip_update", arguments(true));
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.rev, rev);
    assert_eq!(preview.changed, Some(false));
    let data = preview.data.as_ref().unwrap();
    assert_eq!(data["name"], "Chorus");
    assert_eq!(data["start"]["tick"], 11_520);
    assert_eq!(data["length_ticks"], 3840);
    assert_eq!(data["content_rev"], content);
    assert_eq!(data["placement_rev"], placement);
    assert_eq!(data["would_change"], true);
    assert_eq!(preview.report.as_ref().unwrap().updated.clips, 1);
    assert_eq!(preview.undo.as_ref().unwrap().layers, 0);
    assert_eq!(document.project(), &before);

    let updated = call(&mut document, "clip_update", arguments(false));
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(updated.rev, rev + 1);
    assert_eq!(updated.changed, Some(true));
    assert_eq!(updated.undo.as_ref().unwrap().layers, 1);
    assert_eq!(
        updated.undo.as_ref().unwrap().label.as_deref(),
        Some("AI: 移动副歌")
    );
    let data = updated.data.as_ref().unwrap();
    assert_eq!(data["content_rev"], content, "摆放不推进内容 token");
    assert_ne!(data["placement_rev"], placement);
    let clip = &document.project().tracks[0].clips[0];
    assert_eq!(clip.name, "Chorus");
    assert_eq!(clip.start, Tick(11_520));
    assert_eq!(clip.length, Tick(3840));
    assert_eq!(clip.notes, before.tracks[0].clips[0].notes);
    assert_eq!(clip.performance, before.tracks[0].clips[0].performance);

    assert!(document.undo_for_test());
    assert_eq!(document.project().tracks, before.tracks);
}

#[test]
fn clip_update_rename_only_needs_no_placement_token_and_noop_stays_clean() {
    let mut document = midi_document(false);
    let rev = document.revision();
    let (content, placement) = clip_revisions(&mut document, "c12");
    let renamed = call(
        &mut document,
        "clip_update",
        json!({"clip_id":"c12", "name":"Verse 2", "label":"AI: 改名"}),
    );
    assert!(renamed.ok, "{:?}", renamed.error);
    assert_eq!(renamed.rev, rev + 1);
    assert_eq!(renamed.changed, Some(true));
    assert_eq!(renamed.data.as_ref().unwrap()["content_rev"], content);
    assert_eq!(renamed.data.as_ref().unwrap()["placement_rev"], placement);
    let after = document.project().clone();

    let noop = call(
        &mut document,
        "clip_update",
        json!({"clip_id":"c12", "name":"Verse 2"}),
    );
    assert!(noop.ok, "{:?}", noop.error);
    assert_eq!(noop.rev, rev + 1);
    assert_eq!(noop.changed, Some(false));
    assert_eq!(noop.data.as_ref().unwrap()["would_change"], false);
    assert_eq!(noop.undo.as_ref().unwrap().layers, 0);
    assert_eq!(document.project(), &after);
}

#[test]
fn clip_update_requires_and_verifies_both_placement_preconditions() {
    let mut document = midi_document(false);
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    for (arguments, field) in [
        (
            json!({"clip_id":"c12", "at":"4.1.0", "if_placement_rev":placement}),
            "if_rev",
        ),
        (
            json!({"clip_id":"c12", "at":"4.1.0", "if_rev":rev}),
            "if_placement_rev",
        ),
    ] {
        let response = call(&mut document, "clip_update", arguments);
        assert_eq!(response.error.as_ref().unwrap().code, "invalid_arg");
        assert_eq!(
            response.error.as_ref().unwrap().field.as_deref(),
            Some(field)
        );
        assert_eq!(document.project(), &before);
    }

    let stale_rev = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "at":"4.1.0", "if_rev":rev + 1,
            "if_placement_rev":placement
        }),
    );
    assert_eq!(stale_rev.error.as_ref().unwrap().code, "stale_revision");
    assert_eq!(stale_rev.error.as_ref().unwrap().actual_rev, Some(rev));

    let stale_placement = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "at":"4.1.0", "if_rev":rev,
            "if_placement_rev":placement ^ 1
        }),
    );
    assert_eq!(
        stale_placement.error.as_ref().unwrap().actual_placement_rev,
        Some(placement)
    );
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_update_rejects_overlap_shortening_and_kind_mismatch_atomically() {
    let mut project = midi_project(false);
    project.tracks[0]
        .clips
        .push(Clip::new(ClipId(13), "Intro", Tick::ZERO, Tick(3840)));
    project.tracks.push(Track::new_audio(TrackId(2), "Audio"));
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();

    let overlap = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "at":"1.1.0", "length_bars":1,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    let error = overlap.error.as_ref().unwrap();
    assert_eq!(error.code, "clip.overlap");
    assert_eq!(error.blocking.as_ref().unwrap().clip_id, "c13");
    assert_eq!(error.blocking.as_ref().unwrap().range.from.tick, 0);
    assert_eq!(error.blocking.as_ref().unwrap().range.to.tick, 3840);
    assert_eq!(
        error.r#where.as_ref().unwrap().track_id.as_deref(),
        Some("t1")
    );
    assert_eq!(document.project(), &before);

    let shortened = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "length":480,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    assert_eq!(shortened.error.as_ref().unwrap().code, "note.outside_clip");
    assert_eq!(
        shortened.error.as_ref().unwrap().field.as_deref(),
        Some("length")
    );
    assert_eq!(document.project(), &before);

    let malformed_track = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "target_track_id":"not-a-track",
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    assert_eq!(
        malformed_track.error.as_ref().unwrap().field.as_deref(),
        Some("target_track_id")
    );
    assert_eq!(document.project(), &before);

    let mismatch = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "target_track_id":"t2",
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    let error = mismatch.error.unwrap();
    assert_eq!(error.code, "clip.kind_mismatch");
    assert_eq!(
        error.r#where.as_ref().unwrap().track_id.as_deref(),
        Some("t2")
    );
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_update_cross_track_preserves_clip_and_content() {
    let mut project = midi_project(true);
    project
        .tracks
        .push(Track::new(TrackId(2), "Second", Instrument::Unloaded));
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let (content, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let response = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "target_track_id":"t2",
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.data.as_ref().unwrap()["track_id"], "t2");
    assert_eq!(response.data.as_ref().unwrap()["content_rev"], content);
    assert_eq!(response.data.as_ref().unwrap()["placement_rev"], placement);
    assert!(document.project().tracks[0].clips.is_empty());
    let clip = &document.project().tracks[1].clips[0];
    assert_eq!(clip.id, ClipId(12));
    assert_eq!(clip.notes, before.tracks[0].clips[0].notes);
    assert_eq!(clip.performance, before.tracks[0].clips[0].performance);

    assert!(document.undo_for_test());
    assert_eq!(document.project().tracks, before.tracks);
}

#[test]
fn clip_update_real_audio_move_keeps_frames_and_rejects_source_overrun() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    project.tempo.insert(Tick(3840), 60.0);
    let audio = AudioClip {
        path: "take.wav".into(),
        source_frame: 0,
        frames: 48_000,
        file_frames: 48_000,
        sample_rate: 48_000,
        channels: 1,
        gain_db: 0.0,
        fade_in: Tick::ZERO,
        fade_out: Tick::ZERO,
    };
    let length = project.audio_length_ticks(Tick::ZERO, &audio);
    let mut track = Track::new_audio(TrackId(1), "Audio");
    track.clips.push(Clip::new_audio(
        ClipId(1),
        "Take",
        Tick::ZERO,
        length,
        audio.clone(),
    ));
    project.tracks.push(track);
    let expected_length = project.audio_length_ticks(Tick(3840), &audio);
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let (content, placement) = clip_revisions(&mut document, "c1");
    let moved = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c1", "at":"2.1.0", "if_rev":rev, "if_placement_rev":placement
        }),
    );
    assert!(moved.ok, "{:?}", moved.error);
    assert_eq!(
        moved.data.as_ref().unwrap()["length_ticks"],
        expected_length.0
    );
    assert_eq!(moved.data.as_ref().unwrap()["content_rev"], content);
    let clip = &document.project().tracks[0].clips[0];
    assert_eq!(clip.audio.as_ref().unwrap().source_frame, 0);
    assert_eq!(clip.audio.as_ref().unwrap().frames, 48_000);

    let current_rev = document.revision();
    let (_, current_placement) = clip_revisions(&mut document, "c1");
    let before = document.project().clone();
    let overrun = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c1", "length":3840,
            "if_rev":current_rev, "if_placement_rev":current_placement
        }),
    );
    assert_eq!(overrun.error.as_ref().unwrap().code, "invalid_arg");
    assert_eq!(
        overrun.error.as_ref().unwrap().field.as_deref(),
        Some("length")
    );
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_update_outside_start_is_attributed_to_at_with_either_length() {
    let mut document = midi_document(false);
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();

    for arguments in [
        json!({
            "clip_id":"c12", "at":"9.1.0", "length_bars":1,
            "if_rev":rev, "if_placement_rev":placement
        }),
        json!({
            "clip_id":"c12", "at":"9.1.0", "length":3840,
            "if_rev":rev, "if_placement_rev":placement
        }),
    ] {
        let response = call(&mut document, "clip_update", arguments);
        let error = response.error.as_ref().unwrap();
        assert_eq!(error.code, "invalid_arg");
        assert_eq!(error.field.as_deref(), Some("at"));
        assert_eq!(document.project(), &before);
    }
}

#[test]
fn clip_update_rename_only_still_checks_explicit_stale_tokens() {
    let mut document = midi_document(false);
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();

    let stale_rev = call(
        &mut document,
        "clip_update",
        json!({"clip_id":"c12", "name":"Never", "if_rev":rev + 1}),
    );
    let error = stale_rev.error.as_ref().unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_rev, Some(rev));
    assert_eq!(document.project(), &before);

    let stale_placement = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "name":"Never", "if_placement_rev":placement ^ 1
        }),
    );
    let error = stale_placement.error.as_ref().unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_placement_rev, Some(placement));
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_update_rejects_conflicting_lengths_and_off_bar_length_bars() {
    let mut document = midi_document(false);
    let before = document.project().clone();
    let conflict = call(
        &mut document,
        "clip_update",
        json!({"clip_id":"c12", "length_bars":1, "length":3840}),
    );
    let error = conflict.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("length"));
    assert_eq!(document.project(), &before);

    let mut project = midi_project(false);
    project.tracks[0].clips[0].start = Tick(100);
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let off_bar = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c12", "length_bars":1,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    let error = off_bar.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("length_bars"));
    assert_eq!(document.project(), &before);
}

#[test]
fn clip_update_real_audio_crop_reports_rounding_fades_and_old_range() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    let audio = AudioClip {
        path: "take.wav".into(),
        source_frame: 0,
        frames: 1000,
        file_frames: 1000,
        sample_rate: 1000,
        channels: 1,
        gain_db: 0.0,
        fade_in: Tick(500),
        fade_out: Tick(500),
    };
    let old_length = project.audio_length_ticks(Tick::ZERO, &audio);
    assert_eq!(old_length, Tick(1920));
    let mut track = Track::new_audio(TrackId(1), "Audio");
    track.clips.push(Clip::new_audio(
        ClipId(1),
        "Take",
        Tick::ZERO,
        old_length,
        audio,
    ));
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let (_, placement) = clip_revisions(&mut document, "c1");

    // 1 tick @120 BPM = 0.520833 源帧，合法取整为 1 帧；1 帧再换回
    // 时间线是 2 tick。两个 500 tick 的淡化也都必须夹到新长度的一半。
    let response = call(
        &mut document,
        "clip_update",
        json!({
            "clip_id":"c1", "length":1,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.data.as_ref().unwrap()["length_ticks"], 2);
    let clip = &document.project().tracks[0].clips[0];
    let audio = clip.audio.as_ref().unwrap();
    assert_eq!(audio.frames, 1);
    assert_eq!(audio.fade_in, Tick(1));
    assert_eq!(audio.fade_out, Tick(1));

    let report = response.report.as_ref().unwrap();
    let range = report.affected_range.as_ref().unwrap();
    assert_eq!(range.from.tick, 0);
    assert_eq!(range.to.tick, old_length.0, "缩短也影响原区间");
    assert_eq!(report.adjustments.len(), 3);
    assert!(report.adjustments[0].contains("2 tick（请求 1 tick）"));
    assert!(
        report
            .adjustments
            .iter()
            .any(|item| item.contains("淡入") && item.contains("1 tick（原 500 tick）"))
    );
    assert!(
        report
            .adjustments
            .iter()
            .any(|item| item.contains("淡出") && item.contains("1 tick（原 500 tick）"))
    );
}

#[test]
fn clip_update_rejects_invalid_audio_metadata_and_tempo_without_mutation() {
    fn real_audio_project(sample_rate: u32) -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "Take",
            Tick::ZERO,
            Tick(1920),
            AudioClip {
                path: "take.wav".into(),
                source_frame: 0,
                frames: 1000,
                file_frames: 1000,
                sample_rate,
                channels: 1,
                gain_db: 0.0,
                fade_in: Tick::ZERO,
                fade_out: Tick::ZERO,
            },
        ));
        project.tracks.push(track);
        project
    }

    let mut zero_rate = FileDocument::new(real_audio_project(0), None, Registry::default());
    let rev = zero_rate.revision();
    let (_, placement) = clip_revisions(&mut zero_rate, "c1");
    let before = zero_rate.project().clone();
    let response = call(
        &mut zero_rate,
        "clip_update",
        json!({
            "clip_id":"c1", "length":480,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    let error = response.error.as_ref().unwrap();
    assert_eq!(error.code, "internal");
    assert_eq!(
        error.r#where.as_ref().unwrap().clip_id.as_deref(),
        Some("c1")
    );
    assert_eq!(zero_rate.project(), &before);

    let mut project = real_audio_project(1000);
    project.tempo = serde_json::from_value(json!({"segs":[]})).unwrap();
    let mut invalid_tempo = FileDocument::new(project, None, Registry::default());
    let rev = invalid_tempo.revision();
    let (_, placement) = clip_revisions(&mut invalid_tempo, "c1");
    let before = invalid_tempo.project().clone();
    let response = call(
        &mut invalid_tempo,
        "clip_update",
        json!({
            "clip_id":"c1", "length":480,
            "if_rev":rev, "if_placement_rev":placement
        }),
    );
    let error = response.error.as_ref().unwrap();
    assert_eq!(error.code, "timeline.bad_tempo");
    assert_eq!(error.field.as_deref(), Some("tempo"));
    assert_eq!(invalid_tempo.project(), &before);
}

#[test]
fn notes_add_update_and_delete_share_selection_and_revision_rules() {
    let mut document = midi_document(false);
    let (content, placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let missing_token = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c12", "if_content_rev":content,
            "notes":[{"offset":"1.1.0", "pitch":60, "duration":240, "velocity":90}]
        }),
    );
    assert_eq!(
        missing_token.error.unwrap().field.as_deref(),
        Some("if_placement_rev")
    );
    assert_eq!(document.project(), &before);

    let stale = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c12", "if_content_rev":content + 1,
            "notes":[{"offset":{"tick":0}, "pitch":60, "duration":240, "velocity":90}]
        }),
    );
    assert_eq!(stale.error.unwrap().code, "stale_revision");
    assert_eq!(document.project(), &before);

    let added = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "notes":[{"offset":"1.1.0", "pitch":60, "duration":240, "velocity":90}],
            "label":"AI: 添加音符"
        }),
    );
    assert!(added.ok, "{:?}", added.error);
    assert_eq!(added.changed, Some(true));
    assert_eq!(added.data.as_ref().unwrap()["note_count"], 3);
    assert_eq!(added.data.as_ref().unwrap()["matched"], 1);
    assert_eq!(added.report.as_ref().unwrap().added.notes, 1);
    assert_eq!(added.undo.as_ref().unwrap().layers, 1);
    let new_content = added.data.as_ref().unwrap()["content_rev"]
        .as_u64()
        .unwrap();
    assert_ne!(new_content, content);
    assert_eq!(added.data.as_ref().unwrap()["placement_rev"], placement);
    assert!(
        added.data.as_ref().unwrap()["note_refs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|reference| reference.as_str().unwrap().ends_with("_2"))
    );

    let (_, current_placement) = clip_revisions(&mut document, "c12");
    let multi_offset = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":"c12", "if_content_rev":new_content, "if_placement_rev":current_placement,
            "selection":{"all":{}}, "set":{"offset":{"tick":0}}
        }),
    );
    let error = multi_offset.error.as_ref().unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("set.offset"));

    let updated = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":"c12", "if_content_rev":new_content, "if_placement_rev":current_placement,
            "selection":{"all":{}}, "set":{"velocity":85},
            "label":"AI: 更新力度"
        }),
    );
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(updated.data.as_ref().unwrap()["matched"], 3);
    assert_eq!(updated.data.as_ref().unwrap()["note_count"], 3);
    assert_eq!(updated.report.as_ref().unwrap().updated.notes, 3);
    let update_content = updated.data.as_ref().unwrap()["content_rev"]
        .as_u64()
        .unwrap();

    let (_, latest_placement) = clip_revisions(&mut document, "c12");
    let empty = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":update_content, "if_placement_rev":latest_placement,
            "selection":{"refs":[]}
        }),
    );
    assert!(empty.ok, "{:?}", empty.error);
    assert_eq!(empty.changed, Some(false));
    assert_eq!(empty.data.as_ref().unwrap()["matched"], 0);
    let warnings = serde_json::to_value(empty.warnings.as_ref().unwrap()).unwrap();
    assert_eq!(warnings[0]["code"], "selection.empty");
    assert_eq!(empty.undo.as_ref().unwrap().layers, 0);

    let stale_ref = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":update_content,
            "selection":{"refs":["n0000000000000000_0"]}
        }),
    );
    let error = stale_ref.error.as_ref().unwrap();
    assert_eq!(error.code, "stale_ref");
    assert_eq!(error.actual_content_rev, Some(update_content));

    let deleted = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":update_content,
            "selection":{"all":{}},
            "label":"AI: 清空音符"
        }),
    );
    assert!(deleted.ok, "{:?}", deleted.error);
    assert_eq!(deleted.data.as_ref().unwrap()["note_count"], 0);
    assert_eq!(deleted.report.as_ref().unwrap().removed.notes, 3);
    assert!(document.project().tracks[0].clips[0].notes.is_empty());
}

#[test]
fn notes_commands_reject_audio_and_bad_filters_atomically() {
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
    let mut document = FileDocument::new(project, None, Registry::default());
    let (content, placement) = clip_revisions(&mut document, "c1");
    let before = document.project().clone();
    let response = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c1", "if_content_rev":content, "if_placement_rev":placement, "notes":[]
        }),
    );
    assert_eq!(response.error.unwrap().code, "clip.kind_mismatch");
    assert_eq!(document.project(), &before);

    let mut document = midi_document(false);
    let (content, midi_placement) = clip_revisions(&mut document, "c12");
    let before = document.project().clone();
    let bad_filter = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":midi_placement,
            "selection":{"filter":{"from":"2.1.0", "to":"1.1.0"}}
        }),
    );
    assert_eq!(
        bad_filter.error.unwrap().field.as_deref(),
        Some("selection.filter.to")
    );
    assert_eq!(document.project(), &before);
}

#[test]
fn notes_dry_run_returns_real_tokens_and_filters_select_only_matches() {
    let mut project = midi_project(false);
    project.tracks[0].clips[0].notes[0].velocity = 40;
    project.tracks[0].clips[0].notes[1].velocity = 100;
    let mut document = FileDocument::new(project, None, Registry::default());
    let (content, placement) = clip_revisions(&mut document, "c12");
    let rev = document.revision();
    let before = document.project().clone();

    let added = call(
        &mut document,
        "notes_add",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "notes":[{"offset":{"tick":1920}, "pitch":60, "duration":240, "velocity":90}],
            "dry_run":true
        }),
    );
    assert!(added.ok, "{:?}", added.error);
    assert_eq!(added.rev, rev);
    assert_eq!(added.changed, Some(false));
    assert_eq!(added.data.as_ref().unwrap()["content_rev"], content);
    assert_eq!(added.data.as_ref().unwrap()["would_change"], true);
    assert!(added.data.as_ref().unwrap()["note_refs"].is_null());

    let updated = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "selection":{"filter":{"pitches":[36]}}, "set":{"velocity":90},
            "dry_run":true
        }),
    );
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(updated.data.as_ref().unwrap()["matched"], 1);
    assert_eq!(updated.data.as_ref().unwrap()["content_rev"], content);
    assert!(updated.data.as_ref().unwrap()["note_refs"].is_null());

    let deleted = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "selection":{"filter":{
                "from":{"tick":0}, "to":{"tick":1920}, "pitch_range":[40, 40],
                "velocity_min":90, "velocity_max":100
            }},
            "dry_run":true
        }),
    );
    assert!(deleted.ok, "{:?}", deleted.error);
    assert_eq!(deleted.data.as_ref().unwrap()["matched"], 1);
    assert_eq!(deleted.data.as_ref().unwrap()["content_rev"], content);
    assert!(deleted.data.as_ref().unwrap()["note_refs"].is_null());
    assert_eq!(document.project(), &before, "所有 dry-run 都不能改工程");
    assert_eq!(document.revision(), rev);

    let missing_placement = call(
        &mut document,
        "notes_delete",
        json!({
            "clip_id":"c12", "if_content_rev":content,
            "selection":{"filter":{"from":"1.1.0", "to":"2.1.0"}},
            "dry_run":true
        }),
    );
    assert_eq!(
        missing_placement.error.as_ref().unwrap().field.as_deref(),
        Some("if_placement_rev")
    );
}

#[test]
fn notes_update_allows_velocity_on_legacy_outside_note_and_attributes_geometry_errors() {
    let mut project = midi_project(false);
    // 模拟旧版本/GUI 非破坏缩短后留下的越界音符：7600 + 240 > 7680。
    project.tracks[0].clips[0].notes[0].at = Tick(7600);
    let mut document = FileDocument::new(project, None, Registry::default());
    let (content, placement) = clip_revisions(&mut document, "c12");

    let updated = call(
        &mut document,
        "notes_update",
        json!({
            "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
            "selection":{"filter":{"pitches":[36]}}, "set":{"velocity":100}
        }),
    );
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(updated.data.as_ref().unwrap()["matched"], 1);
    assert_eq!(document.project().tracks[0].clips[0].notes[0].velocity, 100);
    let content = updated.data.as_ref().unwrap()["content_rev"]
        .as_u64()
        .unwrap();

    for (set, expected_field) in [
        (
            json!({"offset":{"tick":0}, "duration":7681}),
            "set.duration",
        ),
        (json!({"offset":{"tick":7680}, "duration":1}), "set.offset"),
    ] {
        let rejected = call(
            &mut document,
            "notes_update",
            json!({
                "clip_id":"c12", "if_content_rev":content, "if_placement_rev":placement,
                "selection":{"filter":{"pitches":[36]}}, "set":set
            }),
        );
        let error = rejected.error.as_ref().unwrap();
        assert_eq!(error.field.as_deref(), Some(expected_field));
        assert!(!error.message.contains("Tick("));
    }
}

#[test]
fn track_reorder_preserves_identity_and_rejects_explicit_out_of_range_index() {
    let mut project = midi_project(false);
    project
        .tracks
        .push(Track::new(TrackId(2), "Second", Instrument::Unloaded));
    let mut document = FileDocument::new(project, None, Registry::default());
    let rev = document.revision();
    let before = document.project().clone();

    let preview = call(
        &mut document,
        "track_reorder",
        json!({"track_id":"t1", "to_index":1, "if_rev":rev, "dry_run":true}),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.changed, Some(false));
    assert_eq!(
        preview.data.as_ref().unwrap()["track_order"],
        json!(["t2", "t1"])
    );
    assert_eq!(document.project(), &before);

    let noop = call(
        &mut document,
        "track_reorder",
        json!({"track_id":"t1", "to_index":0, "if_rev":rev}),
    );
    assert!(noop.ok, "{:?}", noop.error);
    assert_eq!(noop.rev, rev);
    assert_eq!(noop.changed, Some(false));
    assert_eq!(noop.data.as_ref().unwrap()["would_change"], false);
    assert_eq!(noop.undo.as_ref().unwrap().layers, 0);
    assert_eq!(document.project(), &before);

    let stale = call(
        &mut document,
        "track_reorder",
        json!({"track_id":"t1", "to_index":1, "if_rev":rev + 1}),
    );
    assert_eq!(stale.error.unwrap().code, "stale_revision");
    let out_of_range = call(
        &mut document,
        "track_reorder",
        json!({"track_id":"t1", "to_index":2, "if_rev":rev}),
    );
    assert_eq!(
        out_of_range.error.unwrap().field.as_deref(),
        Some("to_index")
    );
    assert_eq!(document.project(), &before);

    let moved = call(
        &mut document,
        "track_reorder",
        json!({
            "track_id":"t1", "to_index":1, "if_rev":rev,
            "label":"AI: 重排轨道"
        }),
    );
    assert!(moved.ok, "{:?}", moved.error);
    assert_eq!(moved.changed, Some(true));
    assert_eq!(moved.data.as_ref().unwrap()["from_index"], 0);
    assert_eq!(moved.data.as_ref().unwrap()["to_index"], 1);
    assert_eq!(
        moved.data.as_ref().unwrap()["track_order"],
        json!(["t2", "t1"])
    );
    assert_eq!(
        moved.undo.as_ref().unwrap().label.as_deref(),
        Some("AI: 重排轨道")
    );
    assert_eq!(document.project().tracks[1].id, TrackId(1));
    assert!(document.undo_for_test());
    assert_eq!(document.project().tracks, before.tracks);
}

#[test]
fn project_save_preflight_atomic_writes_and_verifies_by_reread() {
    let dir = std::env::temp_dir().join(format!(
        "motiflow-project-save-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("saved.mtfl");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut document = midi_document(false);
        let (content, _) = clip_revisions(&mut document, "c12");
        let preview = call(
            &mut document,
            "project_save",
            json!({"path":path.to_string_lossy(), "dry_run":true}),
        );
        assert!(preview.ok, "{:?}", preview.error);
        assert_eq!(preview.data.as_ref().unwrap()["saved"], false);
        assert_eq!(preview.data.as_ref().unwrap()["verified"], false);
        assert_eq!(preview.changed, Some(false));
        assert!(!path.exists(), "dry-run 不能写文件");

        let other = dir.join("existing.mtfl");
        std::fs::write(&other, b"not a project").unwrap();
        let protected = call(
            &mut document,
            "project_save",
            json!({"path":other.to_string_lossy()}),
        );
        assert_eq!(protected.error.unwrap().field.as_deref(), Some("overwrite"));
        assert_eq!(std::fs::read(&other).unwrap(), b"not a project");

        let updated = call(
            &mut document,
            "notes_update",
            json!({
                "clip_id":"c12", "if_content_rev":content,
                "selection":{"refs":[]}, "set":{"velocity":100}
            }),
        );
        assert!(updated.ok, "{:?}", updated.error);

        let saved = call(
            &mut document,
            "project_save",
            json!({"path":path.to_string_lossy()}),
        );
        assert!(saved.ok, "{:?}", saved.error);
        assert_eq!(saved.changed, Some(false));
        assert_eq!(saved.data.as_ref().unwrap()["saved"], true);
        assert_eq!(saved.data.as_ref().unwrap()["verified"], true);
        assert!(saved.data.as_ref().unwrap()["bytes"].as_u64().unwrap() > 0);
        assert_eq!(saved.undo.as_ref().unwrap().layers, 0);
        assert!(!document.is_dirty());

        let mut reopened = FileDocument::open_for_test(&path).unwrap();
        let (_, placement) = clip_revisions(&mut reopened, "c12");
        let response = call(
            &mut reopened,
            "notes_delete",
            json!({
                "clip_id":"c12", "if_content_rev":content,
                "if_placement_rev":placement,
                "selection":{"all":{}}
            }),
        );
        assert!(response.ok, "{:?}", response.error);
        let saved_again = call(&mut reopened, "project_save", json!({}));
        assert!(saved_again.ok, "{:?}", saved_again.error);
        assert_eq!(saved_again.data.as_ref().unwrap()["verified"], true);
    }));
    let _ = std::fs::remove_dir_all(&dir);
    result.unwrap();
}

#[test]
fn extensionless_open_records_the_actual_bundle_path_for_both_open_entrypoints() {
    with_temp_dir("extensionless-open", |dir| {
        let first = dir.join("first.mtfl");
        let second = dir.join("second.mtfl");
        crate::project_bundle::save(&first, &midi_project(false), &[]).unwrap();
        crate::project_bundle::save(&second, &midi_project(true), &[]).unwrap();

        // FileDocument::open_for_test("first") 实际读取 first.mtfl；省略 path 保存的就是它。
        let mut document = FileDocument::open_for_test(&first.with_extension("")).unwrap();
        assert_eq!(document.project_path(), Some(first.as_path()));
        let saved = call(&mut document, "project_save", json!({}));
        assert!(saved.ok, "{:?}", saved.error);
        assert_eq!(saved.data.as_ref().unwrap()["verified"], true);

        // 运行期切换走同一规则，也不能把 second 记成另一个无后缀文件。
        let opened = call(
            &mut document,
            "project_open",
            json!({"path": second.with_extension("").to_string_lossy()}),
        );
        assert!(opened.ok, "{:?}", opened.error);
        assert_eq!(
            opened.data.as_ref().unwrap()["path"].as_str(),
            second.to_str()
        );
        assert_eq!(document.project_path(), Some(second.as_path()));
        let saved = call(&mut document, "project_save", json!({}));
        assert!(saved.ok, "{:?}", saved.error);
        assert_eq!(saved.data.as_ref().unwrap()["verified"], true);
    });
}

#[test]
fn project_save_legacy_migration_and_path_preflight_are_fail_closed() {
    with_temp_dir("legacy-save-guard", |dir| {
        let legacy = dir.join("old.motiflow");
        let converted = dir.join("old.mtfl");
        let legacy_project = midi_project(false);
        let legacy_json = serde_json::json!({
            "format": crate::storage::FORMAT,
            "version": crate::storage::VERSION,
            "project": legacy_project,
        });
        std::fs::write(&legacy, legacy_json.to_string()).unwrap();
        crate::project_bundle::save(&converted, &midi_project(true), &[]).unwrap();
        let legacy_before = std::fs::read(&legacy).unwrap();
        let converted_before = std::fs::read(&converted).unwrap();

        let mut document = FileDocument::open_for_test(&legacy).unwrap();
        assert_eq!(document.project_path(), Some(legacy.as_path()));
        let protected = call(&mut document, "project_save", json!({}));
        assert_eq!(
            protected.error.as_ref().unwrap().field.as_deref(),
            Some("overwrite"),
            "旧格式迁移不能静默覆盖同名 .mtfl"
        );
        assert_eq!(std::fs::read(&legacy).unwrap(), legacy_before);
        assert_eq!(std::fs::read(&converted).unwrap(), converted_before);

        let migrated = call(&mut document, "project_save", json!({"overwrite":true}));
        assert!(migrated.ok, "{:?}", migrated.error);
        assert_eq!(migrated.data.as_ref().unwrap()["verified"], true);
        assert_eq!(document.project_path(), Some(converted.as_path()));
        assert_eq!(std::fs::read(&legacy).unwrap(), legacy_before);
        assert_ne!(std::fs::read(&converted).unwrap(), converted_before);

        let missing_name = call(
            &mut document,
            "project_save",
            json!({"path":".", "dry_run":true}),
        );
        assert_eq!(
            missing_name.error.as_ref().unwrap().field.as_deref(),
            Some("path")
        );
        let directory = dir.join("already-a-directory.mtfl");
        std::fs::create_dir(&directory).unwrap();
        let rejected = call(
            &mut document,
            "project_save",
            json!({"path":directory.to_string_lossy(), "overwrite":true, "dry_run":true}),
        );
        assert_eq!(
            rejected.error.as_ref().unwrap().field.as_deref(),
            Some("path"),
            "dry-run 也必须拒绝已存在目录"
        );
    });
}

#[test]
fn project_save_drops_deleted_and_reassigned_vst3_states_but_keeps_valid_state() {
    with_temp_dir("vst3-state-filter", |dir| {
        let plugin_a = dir.join("Plugin-A.vst3");
        let plugin_b = dir.join("Plugin-B.vst3");
        std::fs::write(&plugin_a, b"plugin a placeholder").unwrap();
        std::fs::write(&plugin_b, b"plugin b placeholder").unwrap();
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        for (id, name) in [(1, "Keep"), (2, "Delete"), (3, "Reassign")] {
            project.tracks.push(Track::new(
                TrackId(id),
                name,
                Instrument::Vst3 {
                    plugin_path: plugin_a.clone(),
                },
            ));
        }
        project.ensure_ids();
        let keep_uid = project.tracks[0].uid;
        let states: Vec<_> = project
            .tracks
            .iter()
            .map(|track| crate::project_bundle::StateBlob {
                track_uid: track.uid,
                track_id: track.id,
                plugin_path: plugin_a.clone(),
                bytes: vec![track.id.0 as u8, 10, 20],
            })
            .collect();
        let path = dir.join("states.mtfl");
        crate::project_bundle::save(&path, &project, &states).unwrap();
        assert_eq!(
            crate::project_bundle::load_any(&path).unwrap().states.len(),
            3
        );

        let mut document = FileDocument::open_for_test(&path).unwrap();
        let imported = call(
            &mut document,
            "instrument_add",
            json!({"path":plugin_b.to_string_lossy()}),
        );
        assert!(imported.ok, "{:?}", imported.error);
        let instrument_id = imported.data.as_ref().unwrap()["instrument_id"]
            .as_str()
            .unwrap();
        let switched = call(
            &mut document,
            "track_update",
            json!({"track_id":"t3", "instrument_id":instrument_id}),
        );
        assert!(switched.ok, "{:?}", switched.error);
        let rev = document.revision();
        let deleted = call(
            &mut document,
            "track_delete",
            json!({"track_id":"t2", "if_rev":rev}),
        );
        assert!(deleted.ok, "{:?}", deleted.error);
        let saved = call(&mut document, "project_save", json!({}));
        assert!(saved.ok, "{:?}", saved.error);
        assert_eq!(saved.data.as_ref().unwrap()["verified"], true);

        let loaded = crate::project_bundle::load_any(&path).unwrap();
        assert_eq!(loaded.states.len(), 1, "删轨和换插件的 state 都不能写出");
        assert_eq!(loaded.states[0].track_uid, keep_uid);
        assert_eq!(loaded.states[0].bytes, vec![1, 10, 20]);
        assert!(crate::api::queries::same_file_path(
            &loaded.states[0].plugin_path,
            &plugin_a
        ));
    });
}

#[test]
fn project_save_materializes_audio_assets_only_on_real_save() {
    with_temp_dir("save-audio-assets", |dir| {
        let source_dir = dir.join("source");
        let target_dir = dir.join("target");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        let source = source_dir.join("take.wav");
        let source_bytes = b"test audio bytes";
        std::fs::write(&source, source_bytes).unwrap();

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let audio = AudioClip {
            path: source.clone(),
            source_frame: 0,
            frames: 1000,
            file_frames: 1000,
            sample_rate: 1000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let length = project.audio_length_ticks(Tick::ZERO, &audio);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "Take",
            Tick::ZERO,
            length,
            audio,
        ));
        project.tracks.push(track);
        let mut document = FileDocument::new(project, None, Registry::default());
        let requested = target_dir.join("saved");
        let target = target_dir.join("saved.mtfl");
        let copied = target_dir.join("audio").join("take-1.wav");

        let preview = call(
            &mut document,
            "project_save",
            json!({"path":requested.to_string_lossy(), "dry_run":true}),
        );
        assert!(preview.ok, "{:?}", preview.error);
        assert!(!target.exists());
        assert!(!copied.exists(), "dry-run 不能复制音频素材");
        assert_eq!(
            document.project().tracks[0].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .path,
            source
        );

        let saved = call(
            &mut document,
            "project_save",
            json!({"path":requested.to_string_lossy()}),
        );
        assert!(saved.ok, "{:?}", saved.error);
        assert_eq!(saved.data.as_ref().unwrap()["verified"], true);
        assert_eq!(std::fs::read(&copied).unwrap(), source_bytes);
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        let relative = std::path::PathBuf::from("audio").join("take-1.wav");
        assert_eq!(
            document.project().tracks[0].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .path,
            relative
        );
        let loaded = crate::project_bundle::load_any(&target).unwrap();
        assert_eq!(
            loaded.project.tracks[0].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .path,
            relative
        );
    });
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

#[test]
fn project_open_switches_documents_and_guards_unsaved_changes() {
    let mut document = midi_document(false);
    let path =
        std::env::temp_dir().join(format!("motiflow-project-open-{}.mtfl", std::process::id()));
    document
        .save_project(Some(&path), true, false)
        .expect("先保存一份可切换的工程");

    let missing = call(
        &mut document,
        "project_open",
        json!({"path": path.with_file_name("definitely-missing.mtfl").to_string_lossy()}),
    );
    assert_eq!(missing.error.as_ref().unwrap().code, "invalid_arg");
    assert_eq!(
        missing.error.as_ref().unwrap().field.as_deref(),
        Some("path")
    );

    let empty = call(&mut document, "project_open", json!({"path":"  "}));
    assert_eq!(empty.error.as_ref().unwrap().field.as_deref(), Some("path"));

    // 未保存修改时 fail-closed，且拒绝本身不能清掉未保存状态。
    let created = call(&mut document, "clip_create", create_arguments(false));
    assert!(created.ok, "{:?}", created.error);
    assert!(document.is_dirty());
    let refused = call(
        &mut document,
        "project_open",
        json!({"path": path.to_string_lossy()}),
    );
    assert_eq!(refused.error.as_ref().unwrap().code, "project.unsaved");
    assert_eq!(
        refused.error.as_ref().unwrap().field.as_deref(),
        Some("discard_changes")
    );
    assert!(document.is_dirty());

    // 显式放弃后切换成功：新片段被丢弃，撤销栈重置。
    let rev_before = document.revision();
    let opened = call(
        &mut document,
        "project_open",
        json!({"path": path.to_string_lossy(), "discard_changes":true}),
    );
    assert!(opened.ok, "{:?}", opened.error);
    assert!(
        opened.rev > rev_before,
        "切换后 rev 必须单调递增，旧工程的 if_rev 不能撞上"
    );
    assert!(
        document.instruments().is_empty(),
        "切换工程不能读进宿主真实音色表（registry 隔离）"
    );
    let data = opened.data.unwrap();
    assert_eq!(data["discarded_changes"], true);
    assert_eq!(data["path"].as_str().unwrap(), path.to_string_lossy());
    assert!(!document.is_dirty());
    assert!(!document.undo_for_test(), "切换后撤销栈必须重置");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn track_add_unblocks_empty_projects_and_feeds_clip_create() {
    // 空工程 = 零轨道：agent 必须先 track_add，才有合法 track_id 给 clip_create。
    let mut document = FileDocument::new(
        Project::new(120.0, TimeSignature::new(4, 4), 8),
        None,
        Registry::default(),
    );
    let before_rev = document.revision();

    let preview = call(
        &mut document,
        "track_add",
        json!({"name":"钢琴", "dry_run":true}),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.data.as_ref().unwrap()["track_id"], "t1");
    assert!(document.project().tracks.is_empty(), "dry-run 不能提交");
    assert_eq!(document.revision(), before_rev, "dry-run 不能推进 rev");

    let added = call(
        &mut document,
        "track_add",
        json!({"name":"钢琴", "kind":"midi", "label":"AI: 测试建轨"}),
    );
    assert!(added.ok, "{:?}", added.error);
    let data = added.data.unwrap();
    assert_eq!(data["track_id"], "t1");
    assert_eq!(data["kind"], "midi");
    assert_eq!(data["track_count"], 1);
    assert_eq!(document.last_undo_label_for_test(), Some("AI: 测试建轨"));

    let created = call(&mut document, "clip_create", create_arguments(false));
    assert!(created.ok, "{:?}", created.error);

    for arguments in [
        json!({"name":"x", "kind":"audio", "instrument_id":"sfz:abc"}),
        json!({"name":"x", "instrument_id":"sfz:not-registered"}),
    ] {
        let rejected = call(&mut document, "track_add", arguments);
        assert_eq!(rejected.error.as_ref().unwrap().code, "invalid_arg");
        assert_eq!(
            rejected.error.as_ref().unwrap().field.as_deref(),
            Some("instrument_id")
        );
    }
    let unnamed = call(&mut document, "track_add", json!({"name":"  "}));
    assert_eq!(
        unnamed.error.as_ref().unwrap().field.as_deref(),
        Some("name")
    );

    let current_rev = document.revision();
    let stale = call(
        &mut document,
        "track_add",
        json!({"name":"x", "if_rev": current_rev + 100}),
    );
    assert_eq!(stale.error.as_ref().unwrap().code, "stale_revision");
}

#[test]
fn track_update_and_delete_close_the_track_crud_loop() {
    let mut document = midi_document(false);

    let empty = call(&mut document, "track_update", json!({"track_id":"t1"}));
    assert_eq!(empty.error.as_ref().unwrap().code, "invalid_arg");

    // 多字段一次命令合并成一层撤销。
    let updated = call(
        &mut document,
        "track_update",
        json!({
            "track_id":"t1", "name":"主音", "muted":true, "solo":true, "armed":true,
            "volume":0.5, "pan":-0.25, "color":0x12_34_56
        }),
    );
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(
        updated.data.as_ref().unwrap()["updated"],
        json!(["name", "muted", "solo", "armed", "volume", "pan", "color"])
    );
    let track = &document.project().tracks[0];
    assert_eq!(track.name, "主音");
    assert!(track.muted);
    assert!(track.solo);
    assert!(track.armed);
    assert_eq!(track.volume, 0.5);
    assert_eq!(track.pan, -0.25);
    assert_eq!(track.color, 0x12_34_56);

    // 同值再写 = no-op：updated 必须为空，不能虚报“已更新”。
    let noop = call(
        &mut document,
        "track_update",
        json!({
            "track_id":"t1", "name":"主音", "muted":true, "solo":true, "armed":true,
            "volume":0.5, "pan":-0.25, "color":0x12_34_56
        }),
    );
    assert_eq!(noop.data.as_ref().unwrap()["updated"], json!([]));
    assert_eq!(noop.data.as_ref().unwrap()["would_change"], false);

    // 颜色超界拒绝。
    let bad_color = call(
        &mut document,
        "track_update",
        json!({"track_id":"t1", "color":0x1_000_000}),
    );
    assert_eq!(
        bad_color.error.as_ref().unwrap().field.as_deref(),
        Some("color")
    );

    // 越界拒绝而不是夹取，且已有值不被污染。
    let out_of_range = call(
        &mut document,
        "track_update",
        json!({"track_id":"t1", "volume":1.5}),
    );
    assert_eq!(
        out_of_range.error.as_ref().unwrap().field.as_deref(),
        Some("volume")
    );
    assert_eq!(document.project().tracks[0].volume, 0.5);

    let rev = document.revision();
    let preview = call(
        &mut document,
        "track_delete",
        json!({"track_id":"t1", "if_rev":rev, "dry_run":true}),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(preview.data.as_ref().unwrap()["removed_clips"], 1);
    assert_eq!(document.project().tracks.len(), 1, "dry-run 不能真删");

    let deleted = call(
        &mut document,
        "track_delete",
        json!({"track_id":"t1", "if_rev":rev}),
    );
    assert!(deleted.ok, "{:?}", deleted.error);
    assert!(document.project().tracks.is_empty());
    assert!(document.undo_for_test(), "删除应能撤销");
    assert_eq!(document.project().tracks.len(), 1);
}

#[test]
fn clip_delete_closes_the_clip_crud_loop() {
    let mut document = midi_document(false);
    let rev = document.revision();

    let missing = call(
        &mut document,
        "clip_delete",
        json!({"clip_id":"c999", "if_rev":rev}),
    );
    assert_eq!(missing.error.as_ref().unwrap().code, "clip.missing");

    let stale = call(
        &mut document,
        "clip_delete",
        json!({"clip_id":"c12", "if_rev":rev + 100}),
    );
    assert_eq!(stale.error.as_ref().unwrap().code, "stale_revision");

    let preview = call(
        &mut document,
        "clip_delete",
        json!({"clip_id":"c12", "if_rev":rev, "dry_run":true}),
    );
    assert!(preview.ok, "{:?}", preview.error);
    assert_eq!(
        document.project().tracks[0].clips.len(),
        1,
        "dry-run 不能真删"
    );

    let deleted = call(
        &mut document,
        "clip_delete",
        json!({"clip_id":"c12", "if_rev":rev}),
    );
    assert!(deleted.ok, "{:?}", deleted.error);
    let deleted_json = serde_json::to_value(&deleted).unwrap();
    assert!(
        deleted_json["report"]["affected_range"].is_object(),
        "删除也要记录被删片段的范围"
    );
    assert!(document.project().tracks[0].clips.is_empty());
    let after = call(&mut document, "clip_get", json!({"clip_id":"c12"}));
    assert!(!after.ok);
    assert!(document.undo_for_test(), "删除应能撤销");
    assert_eq!(document.project().tracks[0].clips.len(), 1);
}

#[test]
fn instrument_add_registers_paths_and_feeds_track_add() {
    let mut document = midi_document(false);
    let path = std::env::temp_dir().join(format!(
        "motiflow-instrument-add-{}.sfz",
        std::process::id()
    ));
    std::fs::write(&path, "// 测试占位").expect("写入临时 sfz");

    let missing = call(
        &mut document,
        "instrument_add",
        json!({"path": path.with_file_name("not-here.sfz").to_string_lossy()}),
    );
    assert_eq!(
        missing.error.as_ref().unwrap().field.as_deref(),
        Some("path")
    );
    let bad_ext = call(&mut document, "instrument_add", json!({"path":"D:/x.txt"}));
    assert_eq!(
        bad_ext.error.as_ref().unwrap().field.as_deref(),
        Some("path")
    );

    let rev = document.revision();
    let added = call(
        &mut document,
        "instrument_add",
        json!({"path": path.to_string_lossy()}),
    );
    assert!(added.ok, "{:?}", added.error);
    let data = added.data.unwrap();
    let id = data["instrument_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("sfz:"));
    assert_eq!(data["already_registered"], false);
    assert_eq!(document.revision(), rev, "导入音源不是工程修改，不推进 rev");

    #[cfg(windows)]
    {
        // Windows 的大小写与 `/`/`\\` 差异仍是同一个文件，Document 内部也必须幂等。
        let alias = path.to_string_lossy().to_lowercase().replace('\\', "/");
        let (duplicate, added) = document
            .register_instrument(std::path::Path::new(&alias))
            .unwrap();
        assert!(!added);
        assert_eq!(duplicate.path, path);
        assert_eq!(document.instruments().len(), 1);
        let aliased = call(&mut document, "instrument_add", json!({"path":alias}));
        assert!(aliased.ok, "{:?}", aliased.error);
        assert_eq!(aliased.data.as_ref().unwrap()["instrument_id"], id);
        assert_eq!(aliased.data.as_ref().unwrap()["already_registered"], true);
    }

    // 重复导入幂等；导入后可以直接挂到新轨道上。
    let again = call(
        &mut document,
        "instrument_add",
        json!({"path": path.to_string_lossy()}),
    );
    assert_eq!(again.data.as_ref().unwrap()["already_registered"], true);
    let tracked = call(
        &mut document,
        "track_add",
        json!({"name":"弦乐", "instrument_id": id}),
    );
    assert!(tracked.ok, "{:?}", tracked.error);
    assert!(matches!(
        document.project().tracks[1].instrument,
        Instrument::Sfizz { .. }
    ));

    // 已登记条目的 dry-run 复用同一 instrument_id。
    let dry = call(
        &mut document,
        "instrument_add",
        json!({"path": path.to_string_lossy(), "dry_run":true}),
    );
    assert_eq!(
        dry.data.as_ref().unwrap()["instrument_id"]
            .as_str()
            .unwrap(),
        id
    );

    // 未登记路径的 dry-run 与真实导入也必须给出同一个 ID。
    let path2 = std::env::temp_dir().join(format!(
        "motiflow-instrument-add-b-{}.sfz",
        std::process::id()
    ));
    std::fs::write(&path2, "// 测试占位").expect("写入临时 sfz");
    let dry2 = call(
        &mut document,
        "instrument_add",
        json!({"path": path2.to_string_lossy(), "dry_run":true}),
    );
    let real2 = call(
        &mut document,
        "instrument_add",
        json!({"path": path2.to_string_lossy()}),
    );
    assert_eq!(
        dry2.data.as_ref().unwrap()["instrument_id"],
        real2.data.as_ref().unwrap()["instrument_id"]
    );

    // .sfz 同名目录不能充数。
    let dir = std::env::temp_dir().join(format!(
        "motiflow-instrument-dir-{}.sfz",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("建测试目录");
    let rejected = call(
        &mut document,
        "instrument_add",
        json!({"path": dir.to_string_lossy()}),
    );
    assert_eq!(
        rejected.error.as_ref().unwrap().field.as_deref(),
        Some("path")
    );

    // 与 .sfz 不同，.vst3 可以是 bundle 目录。
    let bundle = std::env::temp_dir().join(format!(
        "motiflow-instrument-bundle-{}.vst3",
        std::process::id()
    ));
    std::fs::create_dir_all(&bundle).expect("建 VST3 bundle 测试目录");
    let imported = call(
        &mut document,
        "instrument_add",
        json!({"path":bundle.to_string_lossy(), "dry_run":true}),
    );
    assert!(imported.ok, "{:?}", imported.error);
    assert!(
        imported.data.as_ref().unwrap()["instrument_id"]
            .as_str()
            .unwrap()
            .starts_with("vst3:")
    );

    // 音频轨挂音源：报错用稳定外部 track_id，不泄露内部 TrackId。
    let audio = call(
        &mut document,
        "track_add",
        json!({"name":"录音", "kind":"audio"}),
    );
    let audio_id = audio.data.as_ref().unwrap()["track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rejected = call(
        &mut document,
        "track_update",
        json!({"track_id": audio_id, "instrument_id": id}),
    );
    assert_eq!(rejected.error.as_ref().unwrap().code, "invalid_arg");
    assert_eq!(
        rejected.error.as_ref().unwrap().field.as_deref(),
        Some("instrument_id")
    );
    assert!(
        rejected.error.as_ref().unwrap().message.contains(&audio_id),
        "报错应使用外部稳定 ID"
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&bundle);
}
