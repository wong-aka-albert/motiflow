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

        let mut reopened = FileDocument::open(&path).unwrap();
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
