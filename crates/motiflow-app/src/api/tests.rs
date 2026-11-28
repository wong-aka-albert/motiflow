use motiflow_core::project::{Clip, ClipId, Instrument, Note, Project, Track, TrackId};
use motiflow_core::time::{Tick, TimeSignature};
use serde_json::{Value, json};

use super::document::FileDocument;
use super::dto::ApiRequest;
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

fn fixture() -> FileDocument {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(12), "Verse", Tick(3840), Tick(7680));
    // 故意不按时间插入：输出可排序，但 ref 必须仍能解析回原始音符。
    clip.notes = vec![note(960, 36), note(0, 40), note(3840, 43)];
    track.clips.push(clip);
    project.tracks.push(track);
    project.key = "C 大调".to_owned();
    FileDocument::new(project, None, Registry::default())
}

fn call(document: &mut FileDocument, tool: &str, arguments: Value) -> super::dto::ApiResponse {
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
    assert!(response.ok, "{}", response.error.unwrap().message);
    response.data.unwrap()
}

#[test]
fn protocol_is_checked_before_unknown_fields() {
    let response = call(
        &mut fixture(),
        "project_get",
        json!({"protocol": "motiflow/2", "future_field": true}),
    );
    let error = response.error.unwrap();
    assert_eq!(error.code, "unsupported_protocol");
    assert_eq!(error.supported, Some(vec!["motiflow/1".to_owned()]));
    assert_eq!(error.field.as_deref(), Some("protocol"));
}

#[test]
fn unknown_fields_are_strict_and_list_the_contract() {
    let response = call(
        &mut fixture(),
        "clip_get",
        json!({"clip_id": "c12", "clpi": "c12"}),
    );
    let error = response.error.unwrap();
    assert_eq!(error.code, "invalid_arg");
    assert_eq!(error.field.as_deref(), Some("clpi"));
    assert!(
        error
            .allowed_fields
            .as_ref()
            .unwrap()
            .contains(&"clip_id".to_owned())
    );
}

#[test]
fn project_is_an_aggregate_not_a_serialized_project() {
    let value = data(&mut fixture(), "project_get", json!({}));
    assert_eq!(value["protocol"], "motiflow/1");
    assert_eq!(value["tracks"][0]["track_id"], "t1");
    assert_eq!(value["tracks"][0]["note_count"], 3);
    assert!(value["tracks"][0].get("clips").is_none());
    assert_eq!(value["ppq"], 960);
}

#[test]
fn project_features_cover_every_registered_tool() {
    let value = data(&mut fixture(), "project_get", json!({}));
    let features = value["features"].as_array().unwrap();
    for tool in crate::mcp::registry::TOOL_NAMES {
        assert!(
            features
                .iter()
                .any(|feature| feature.as_str() == Some(tool)),
            "project_get.features 缺少已注册工具 {tool}"
        );
    }
}

#[test]
fn arrangement_returns_blocks_and_explicit_gaps() {
    let value = data(
        &mut fixture(),
        "arrangement_get",
        json!({"from": "1.1.0", "to": "5.1.0"}),
    );
    assert_eq!(value["tracks"][0]["clips"][0]["clip_id"], "c12");
    assert_eq!(value["tracks"][0]["clips"][0]["note_count"], 3);
    let gaps = value["tracks"][0]["gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 2);
    assert_eq!(gaps[0]["from"]["tick"], 0);
    assert_eq!(gaps[0]["to"]["tick"], 3840);
}

#[test]
fn clip_notes_are_sorted_without_losing_refs_and_page_stably() {
    let mut document = fixture();
    let first = data(
        &mut document,
        "clip_get",
        json!({"clip_id": "c12", "limit": 1}),
    );
    assert_eq!(first["note_count"], 3);
    assert_eq!(first["notes"][0]["offset_tick"], 0);
    assert!(
        first["notes"][0]["note_ref"]
            .as_str()
            .unwrap()
            .ends_with("_1")
    );
    assert_eq!(first["notes"][0]["offset"], "1.1.0");
    assert_eq!(first["notes"][0]["absolute_tick"], 3840);

    let second = data(
        &mut document,
        "clip_get",
        json!({"clip_id": "c12", "limit": 1, "cursor": first["next_cursor"]}),
    );
    assert_eq!(second["notes"][0]["offset_tick"], 960);
    assert!(
        second["notes"][0]["note_ref"]
            .as_str()
            .unwrap()
            .ends_with("_0")
    );
}

#[test]
fn bad_ranges_and_oversized_arrangements_are_explicit() {
    let mut document = fixture();
    let reversed = call(
        &mut document,
        "arrangement_get",
        json!({"from": "5.1.0", "to": "5.1.0"}),
    );
    assert_eq!(reversed.error.unwrap().code, "invalid_arg");

    let huge = call(
        &mut document,
        "arrangement_get",
        json!({"from": "1.1.0", "to": "514.1.0"}),
    );
    assert_eq!(huge.error.unwrap().code, "too_large");
}

#[test]
fn project_check_collects_independent_object_errors() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Broken", Instrument::Unloaded);
    let mut first = Clip::new(ClipId(1), "A", Tick::ZERO, Tick(3840));
    first.notes.push(note(3800, 60));
    let second = Clip::new(ClipId(2), "B", Tick(1920), Tick(3840));
    track.clips.extend([first, second]);
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());

    let value = data(&mut document, "project_check", json!({}));
    let codes: Vec<&str> = value["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["code"].as_str().unwrap())
        .collect();
    for expected in [
        "clip.overlap",
        "note.outside_clip",
        "clip.empty",
        "track.no_instrument",
    ] {
        assert!(codes.contains(&expected), "缺少 {expected}: {codes:?}");
    }
    assert!(value["error_count"].as_u64().unwrap() >= 2);
}

#[test]
fn empty_projects_are_checkable_without_inventing_a_zero_length_range() {
    let project = Project::new(120.0, TimeSignature::new(4, 4), 0);
    let mut document = FileDocument::new(project, None, Registry::default());
    let value = data(&mut document, "project_check", json!({}));
    assert_eq!(value["range"]["from"]["tick"], 0);
    assert_eq!(value["range"]["to"]["tick"], 3840);
}

#[test]
fn negative_note_offsets_are_not_lost_from_the_default_check() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Broken", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(1), "A", Tick::ZERO, Tick(3840));
    clip.notes.push(note(-1, 60));
    track.clips.push(clip);
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let value = data(&mut document, "project_check", json!({}));
    assert!(value["issues"].as_array().unwrap().iter().any(|issue| {
        issue["code"] == "note.outside_clip" && issue["where"]["note_ref"].is_string()
    }));
}

#[test]
fn non_bar_aligned_clips_do_not_get_partial_bar_offsets() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(9), "Offbeat", Tick(960), Tick(3840));
    clip.notes.push(note(0, 60));
    track.clips.push(clip);
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let value = data(&mut document, "clip_get", json!({"clip_id":"c9"}));
    assert_eq!(value["notes"][0]["offset_tick"], 0);
    assert!(value["notes"][0].get("offset").is_none());
    assert_eq!(value["notes"][0]["absolute"]["text"], "1.2.0");
}

#[test]
fn stale_clip_cursors_return_both_actual_revisions() {
    let mut document = fixture();
    let first = data(
        &mut document,
        "clip_get",
        json!({"clip_id":"c12", "limit":1}),
    );
    let content = first["content_rev"].as_u64().unwrap();
    let placement = first["placement_rev"].as_u64().unwrap();
    let cursor = format!("c1.{:016x}.{:016x}.1", content ^ 1, placement);
    let response = call(
        &mut document,
        "clip_get",
        json!({"clip_id":"c12", "cursor":cursor}),
    );
    let error = response.error.unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_content_rev, Some(content));
    assert_eq!(error.actual_placement_rev, Some(placement));
}

#[test]
fn instruments_are_opaque_and_do_not_leak_paths() {
    let mut registry = Registry::default();
    registry.entries.push(crate::storage::Entry {
        name: "Missing Bass".to_owned(),
        path: std::path::PathBuf::from("definitely-not-present/bass.sfz"),
        gain_db: 1.5,
    });
    let project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut document = FileDocument::new(project, None, registry);
    let value = data(&mut document, "instruments_list", json!({}));
    let instrument = &value["instruments"][0];
    assert!(
        instrument["instrument_id"]
            .as_str()
            .unwrap()
            .starts_with("sfz:")
    );
    assert_eq!(instrument["path_status"], "missing");
    assert!(instrument.get("path").is_none());
}

#[test]
fn request_size_limit_is_an_explicit_error() {
    let mut document = fixture();
    let response = call(
        &mut document,
        "project_get",
        json!({"padding": "x".repeat(super::dto::MAX_REQUEST_BYTES + 1)}),
    );
    assert_eq!(response.error.unwrap().code, "too_large");
}

#[test]
fn nested_unknown_fields_have_precise_paths_and_allowed_fields() {
    let mut document = fixture();
    let range = call(
        &mut document,
        "project_check",
        json!({"range":{"from":"1.1.0", "to":"2.1.0", "form":"1.1.0"}}),
    );
    let error = range.error.unwrap();
    assert_eq!(error.field.as_deref(), Some("range.form"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(&["from".to_owned(), "to".to_owned()][..])
    );

    let tick = call(
        &mut document,
        "arrangement_get",
        json!({"from":{"tick":0, "ticks":0}, "to":{"tick":3840}}),
    );
    let error = tick.error.unwrap();
    assert_eq!(error.field.as_deref(), Some("from.ticks"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(&["tick".to_owned()][..])
    );

    let nested_tick = call(
        &mut document,
        "project_check",
        json!({"range":{"from":{"tick":0,"bad":1},"to":"2.1.0"}}),
    );
    let error = nested_tick.error.unwrap();
    assert_eq!(error.field.as_deref(), Some("range.from.bad"));
    assert_eq!(
        error.allowed_fields.as_deref(),
        Some(&["tick".to_owned()][..])
    );
}

#[test]
fn nonpositive_clips_are_checked_even_without_a_real_intersection() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Broken", Instrument::Unloaded);
    track
        .clips
        .push(Clip::new(ClipId(1), "Empty", Tick::ZERO, Tick::ZERO));
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let value = data(&mut document, "project_check", json!({}));
    assert!(value["issues"].as_array().unwrap().iter().any(|issue| {
        issue["code"] == "clip.invalid_length" && issue["where"]["clip_id"] == "c1"
    }));
}

#[test]
fn chords_are_not_note_overlaps_but_repeated_pitch_overlap_is_counted() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
    let mut track = Track::new(TrackId(1), "Keys", Instrument::Unloaded);
    let mut chord = Clip::new(ClipId(1), "Chord", Tick::ZERO, Tick(3840));
    chord.notes = vec![note(0, 60), note(0, 64), note(0, 67)];
    track.clips.push(chord);
    let mut repeated = Clip::new(ClipId(2), "Repeated", Tick(3840), Tick(3840));
    repeated.notes = vec![note(0, 60), note(120, 60)];
    track.clips.push(repeated);
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());

    let chord = data(&mut document, "clip_get", json!({"clip_id":"c1"}));
    assert_eq!(chord["overlap_count"], 0);
    let repeated = data(&mut document, "clip_get", json!({"clip_id":"c2"}));
    assert_eq!(repeated["overlap_count"], 1);
}

#[test]
fn default_check_includes_clips_wholly_outside_the_project() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Broken", Instrument::Unloaded);
    let mut after = Clip::new(ClipId(1), "After", Tick(8 * 3840), Tick(3840));
    after.notes.push(note(3800, 60));
    track.clips.push(after);
    track
        .clips
        .push(Clip::new(ClipId(2), "Before", Tick(-2 * 3840), Tick(3840)));
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());

    let value = data(&mut document, "project_check", json!({}));
    let issues = value["issues"].as_array().unwrap();
    for clip_id in ["c1", "c2"] {
        assert!(issues.iter().any(|issue| {
            issue["code"] == "clip.outside_project" && issue["where"]["clip_id"] == clip_id
        }));
    }
    assert!(issues.iter().any(|issue| {
        issue["code"] == "note.outside_clip" && issue["where"]["clip_id"] == "c1"
    }));

    let bounded = data(
        &mut document,
        "project_check",
        json!({"range":{"from":"1.1.0","to":"2.1.0"}}),
    );
    assert!(
        !bounded["issues"].as_array().unwrap().iter().any(|issue| {
            issue["where"]["clip_id"] == "c1" || issue["where"]["clip_id"] == "c2"
        })
    );
}

#[test]
fn arrangement_aggregates_dense_note_warnings_without_hiding_the_count() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Dense", Instrument::Unloaded);
    let mut clip = Clip::new(ClipId(1), "Shortened", Tick::ZERO, Tick(480));
    clip.notes = (0..300).map(|_| note(480, 60)).collect();
    track.clips.push(clip);
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());

    let value = data(
        &mut document,
        "arrangement_get",
        json!({"from":"1.1.0","to":"2.1.0"}),
    );
    let warning = value["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["code"] == "note.outside_clip")
        .expect("聚合后的越界音符 warning");
    assert_eq!(warning["count"], 300);
    assert_eq!(warning["where"]["clip_id"], "c1");
    assert!(warning["where"].get("note_ref").is_none());

    let detailed = data(&mut document, "project_check", json!({"limit":1024}));
    assert_eq!(detailed["total"], 301);
}

#[test]
fn duplicate_ids_are_checked_globally_before_track_filtering() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut first = Track::new(TrackId(7), "First", Instrument::Unloaded);
    first.uid = 1;
    first
        .clips
        .push(Clip::new(ClipId(9), "First clip", Tick::ZERO, Tick(3840)));
    let mut second = Track::new(TrackId(7), "Second", Instrument::Unloaded);
    second.uid = 2;
    second
        .clips
        .push(Clip::new(ClipId(9), "Second clip", Tick::ZERO, Tick(3840)));
    project.tracks.extend([first, second]);
    let mut document = FileDocument::new(project, None, Registry::default());

    let value = data(&mut document, "project_check", json!({"track_ids":["t1"]}));
    let issues = value["issues"].as_array().unwrap();
    assert!(
        issues
            .iter()
            .any(|issue| issue["code"] == "track.duplicate_id")
    );
    assert!(
        issues
            .iter()
            .any(|issue| issue["code"] == "clip.duplicate_id")
    );
    assert!(
        issues
            .iter()
            .all(|issue| issue["where"]["track_id"] != "t2")
    );

    let arrangement = data(
        &mut document,
        "arrangement_get",
        json!({"from":"1.1.0","to":"2.1.0","track_ids":["t1"]}),
    );
    assert_eq!(arrangement["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(arrangement["tracks"][0]["track_id"], "t1");

    let bad_id = call(
        &mut document,
        "project_check",
        json!({"track_ids":["not-a-track"]}),
    );
    assert_eq!(bad_id.error.unwrap().field.as_deref(), Some("track_ids"));
}

#[test]
fn stale_project_check_cursor_reports_actual_revision() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Empty", Instrument::Unloaded);
    track
        .clips
        .push(Clip::new(ClipId(1), "A", Tick::ZERO, Tick(3840)));
    track
        .clips
        .push(Clip::new(ClipId(2), "B", Tick(3840), Tick(3840)));
    project.tracks.push(track);
    let mut document = FileDocument::new(project, None, Registry::default());
    let first = call(&mut document, "project_check", json!({"limit":1}));
    let rev = first.rev;
    let cursor = first.data.unwrap()["next_cursor"].clone();
    assert!(cursor.is_string());

    let stale = call(
        &mut document,
        "project_check",
        json!({
            "limit":1,
            "cursor":cursor,
            "range":{"from":"1.1.0","to":"5.1.0"}
        }),
    );
    let error = stale.error.unwrap();
    assert_eq!(error.code, "stale_revision");
    assert_eq!(error.actual_rev, Some(rev));
}

#[test]
fn invalid_meter_returns_a_structural_error_instead_of_panicking() {
    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    project.meter = serde_json::from_value(json!({"segs":[]})).unwrap();
    let mut document = FileDocument::new(project, None, Registry::default());
    let response = call(&mut document, "project_check", json!({}));
    let error = response.error.unwrap();
    assert_eq!(error.code, "timeline.bad_meter");
    assert_eq!(error.field.as_deref(), Some("meter"));
}

#[test]
fn project_relative_instrument_paths_match_the_global_registry() {
    let root = std::env::temp_dir().join(format!("motiflow-api-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let instruments = root.join("instruments");
    std::fs::create_dir_all(&instruments).unwrap();
    let sfz = instruments.join("bass.sfz");
    std::fs::write(&sfz, "# test fixture").unwrap();

    let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
    let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
    track.instrument = Instrument::Sfizz {
        sfz_path: std::path::PathBuf::from("instruments/bass.sfz"),
    };
    project.tracks.push(track);
    let mut registry = Registry::default();
    registry.insert(&sfz);
    let mut document = FileDocument::new(project, Some(root.join("song.mtfl")), registry);

    let project_view = data(&mut document, "project_get", json!({}));
    let status = &project_view["tracks"][0]["instrument"];
    assert_eq!(status["status"], "ready");
    assert!(status["instrument_id"].is_string());
    let instruments = data(&mut document, "instruments_list", json!({}));
    assert_eq!(
        status["instrument_id"],
        instruments["instruments"][0]["instrument_id"]
    );

    std::fs::remove_dir_all(root).unwrap();
}
