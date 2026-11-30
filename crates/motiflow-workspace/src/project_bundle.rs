//! 单文件工程容器：zip + 二进制元数据 + MIDI chunk + VST3 state。
//!
//! 工程数据全部在这一个文件里，音频素材仍按相对路径引用外部文件。
//! 这里不写 JSON、不写 base64：MIDI/state 都是原始字节。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use motiflow_audio::ipc::{StateDirs, StateTarget};
use motiflow_audio::state_store::StateStore;
use motiflow_core::performance::{PerformanceEvent, PerformanceKind};
use motiflow_core::project::{ClipId, Instrument, Note, Project, TrackId};
use motiflow_core::time::Tick;

use crate::audio_client::RemoteEngine;

/// v1：Project 尚未包含 next_clip_id；v2：当前完整布局。
/// 旧程序必须拒绝 v2，避免忽略游标后重新保存并复用 ClipId。
const BUNDLE_VERSION: &str = "2";
const LEGACY_BUNDLE_VERSION: &str = "1";
const PROJECT_ENTRY: &str = "project.bin";
const MIDI_MAGIC: &[u8; 4] = b"MFMD";
const MIDI_VERSION: u16 = 1;

/// 一份 VST3 state（宿主导出的完整信封，含插件身份）。
#[derive(Clone, Debug)]
pub struct StateBlob {
    pub track_uid: u64,
    pub track_id: TrackId,
    pub plugin_path: PathBuf,
    pub bytes: Vec<u8>,
}

pub struct LoadedBundle {
    pub project: Project,
    pub states: Vec<StateBlob>,
    /// 打开的是旧 JSON 工程；下次保存会转成单文件 zip。
    pub legacy_json: bool,
}

/// `.mtfl` v1 在加入 next_clip_id 之前的 bincode 布局。
/// 只用于加载边界的显式兼容回退；新保存永远写当前 Project。
#[derive(serde::Deserialize, serde::Serialize)]
struct ProjectBeforeClipCursor {
    next_track_uid: u64,
    audio_state_txn: Option<String>,
    project_id: String,
    tempo: motiflow_core::time::TempoMap,
    meter: motiflow_core::time::MeterMap,
    length: Tick,
    loop_range: Option<(Tick, Tick)>,
    tracks: Vec<motiflow_core::project::Track>,
    sections: Vec<motiflow_core::project::Section>,
    chords: Vec<motiflow_core::project::Chord>,
    key: String,
}

impl From<ProjectBeforeClipCursor> for Project {
    fn from(old: ProjectBeforeClipCursor) -> Self {
        Self {
            next_track_uid: old.next_track_uid,
            next_clip_id: 0,
            audio_state_txn: old.audio_state_txn,
            project_id: old.project_id,
            tempo: old.tempo,
            meter: old.meter,
            length: old.length,
            loop_range: old.loop_range,
            tracks: old.tracks,
            sections: old.sections,
            chords: old.chords,
            key: old.key,
        }
    }
}

/// 临时目录：离开作用域即删除。
pub struct TempStateDir {
    pub dirs: StateDirs,
    root: PathBuf,
}

impl Drop for TempStateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn handoff_root() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("motiflow-handoff-{}-{seq}", std::process::id()))
}

/// 把 state 写进临时目录，交给新宿主恢复；不碰工程目录。
pub fn write_handoff(states: &[StateBlob]) -> Result<Option<TempStateDir>, String> {
    if states.is_empty() {
        return Ok(None);
    }
    let root = handoff_root();
    let dirs = StateDirs {
        committed: root.join("committed"),
        autosave: root.join("autosave"),
    };
    fs::create_dir_all(&dirs.autosave)
        .map_err(|error| format!("创建临时 state 目录失败：{error}"))?;
    let mut store = StateStore::open(&dirs.autosave);
    store.begin(format!("handoff-{}", std::process::id()));
    for state in states {
        store
            .write(
                state.track_uid,
                state.track_id.0,
                &state.plugin_path,
                &state.bytes,
            )
            .map_err(|error| format!("写临时 state 失败：{error}"))?;
    }
    store.finish()?;
    Ok(Some(TempStateDir { dirs, root }))
}

/// 让宿主把当前所有 VST3 state 写到临时目录，再读成内存 blob。
///
/// 这是跨进程交接，不是工程保存；调用方负责把 blob 写进 bundle 或交给新宿主。
pub fn capture_states(engine: &RemoteEngine, project: &Project) -> Result<Vec<StateBlob>, String> {
    if !project
        .tracks
        .iter()
        .any(|track| matches!(track.instrument, Instrument::Vst3 { .. }))
    {
        return Ok(Vec::new());
    }
    let root = handoff_root();
    let dirs = StateDirs {
        committed: root.join("committed"),
        autosave: root.join("autosave"),
    };
    fs::create_dir_all(&dirs.autosave)
        .map_err(|error| format!("创建临时 state 目录失败：{error}"))?;
    let _ = engine.save_vst3_states_blocking(StateTarget::Autosave, "handoff", Some(&dirs))?;
    let store = StateStore::open(&dirs.autosave);
    let mut states = Vec::new();
    for track in &project.tracks {
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        match store.read(track.uid, plugin_path) {
            Ok(Some(bytes)) => states.push(StateBlob {
                track_uid: track.uid,
                track_id: track.id,
                plugin_path: plugin_path.clone(),
                bytes,
            }),
            Ok(None) => {}
            Err(error) => eprintln!("[bundle] 读取轨道 {} state 失败：{error}", track.id.0),
        }
    }
    let _ = fs::remove_dir_all(&root);
    Ok(states)
}

/// 保存前把音频片段引用的素材复制到目标工程同目录的 `audio/`，并把快照里的
/// 路径改成相对路径。源文件缺失时保留原路径，不让「素材被手动删掉」阻止存工程。
/// Agent 与 GUI 共用这一套规则，避免保存到另一个目录后音频脱链。
pub fn materialize_audio_assets(
    project: &mut Project,
    old_dir: Option<&Path>,
    project_path: &Path,
) -> Result<(), String> {
    let Some(target_dir) = project_path.parent() else {
        return Ok(());
    };
    let asset_dir = target_dir.join("audio");
    for track in &mut project.tracks {
        if track.kind != motiflow_core::project::TrackKind::Audio {
            continue;
        }
        for clip in &mut track.clips {
            let Some(audio) = &mut clip.audio else {
                continue;
            };
            if audio.is_empty() {
                continue;
            }
            let source = if audio.path.is_absolute() {
                audio.path.clone()
            } else if let Some(dir) = old_dir {
                dir.join(&audio.path)
            } else {
                continue;
            };
            if !source.is_file() {
                continue;
            }
            if source.starts_with(&asset_dir) {
                audio.path = source
                    .strip_prefix(target_dir)
                    .map(Path::to_path_buf)
                    .unwrap_or(source);
                continue;
            }
            let stem = source
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "audio".to_owned());
            let target = unique_asset_path(&asset_dir, &stem, clip.id);
            if source != target {
                fs::create_dir_all(&asset_dir)
                    .map_err(|error| format!("创建音频目录失败：{error}"))?;
                fs::copy(&source, &target).map_err(|error| format!("复制音频素材失败：{error}"))?;
            }
            audio.path = target
                .strip_prefix(target_dir)
                .map(Path::to_path_buf)
                .unwrap_or(target);
        }
    }
    Ok(())
}

/// 给音频素材挑一个不覆盖已有文件的路径；重名时带片段 ID/序号。
pub fn unique_asset_path(dir: &Path, stem: &str, clip_id: ClipId) -> PathBuf {
    let mut target = dir.join(format!("{stem}-{}.wav", clip_id.0));
    let mut suffix = 2;
    while target.exists() {
        target = dir.join(format!("{stem}-{}-{suffix}.wav", clip_id.0));
        suffix += 1;
    }
    target
}

/// 保存完整工程容器。`path` 可以带/不带 `.mtfl` 后缀。
pub fn save(path: &Path, project: &Project, states: &[StateBlob]) -> Result<(), String> {
    let path = crate::storage::with_extension(path);
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir)
            .map_err(|error| format!("创建目录 {} 失败：{error}", dir.display()))?;
    }

    let mut metadata = project.clone();
    metadata.ensure_ids();
    metadata.ensure_project_id();
    let mut midi = Vec::new();
    for track in &mut metadata.tracks {
        for clip in &mut track.clips {
            if clip.notes.is_empty() && clip.performance.is_empty() {
                continue;
            }
            let bytes = encode_midi(&clip.notes, &clip.performance);
            midi.push((clip.id, bytes));
            clip.notes.clear();
            clip.performance.clear();
        }
    }
    let project_bytes =
        bincode::serialize(&metadata).map_err(|error| format!("序列化工程失败：{error}"))?;

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project.mtfl".to_owned());
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let file =
        fs::File::create(&tmp).map_err(|error| format!("创建 {} 失败：{error}", tmp.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    write_entry(
        &mut zip,
        "bundle.version",
        BUNDLE_VERSION.as_bytes(),
        stored,
    )?;
    write_entry(&mut zip, PROJECT_ENTRY, &project_bytes, deflated)?;
    for (clip, bytes) in midi {
        write_entry(&mut zip, &format!("midi/{}.bin", clip.0), &bytes, stored)?;
    }
    for state in states {
        write_entry(
            &mut zip,
            &format!("vst3/{}.state", state.track_uid),
            &state.bytes,
            stored,
        )?;
    }
    let file = zip
        .finish()
        .map_err(|error| format!("收尾工程容器失败：{error}"))?;
    file.sync_all()
        .map_err(|error| format!("刷新工程文件失败：{error}"))?;
    drop(file);
    fs::rename(&tmp, &path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("替换 {} 失败：{error}", path.display())
    })
}

/// 打开工程：新单文件优先；旧 JSON 工程只读兼容，下次保存自动转成 zip。
///
/// 先看用户点开的原文件是不是 JSON，避免打开旧 `.arranger` / `.motiflow` 时被同名
/// `.mtfl` 抢走；新格式则是 zip，继续走 [`load`]。
pub fn load_any(path: &Path) -> Result<LoadedBundle, String> {
    if looks_like_json(path) {
        let project = crate::storage::load(path)?;
        return Ok(LoadedBundle {
            project,
            states: Vec::new(),
            legacy_json: true,
        });
    }
    load(path)
}

/// 只看文件开头，别为了判断格式把整个工程读进内存。
fn looks_like_json(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 64];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    head[..read]
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{')
}

/// 读取工程容器。MIDI 与 state 都回到内存。
pub fn load(path: &Path) -> Result<LoadedBundle, String> {
    let path = crate::storage::with_extension(path);
    let file =
        fs::File::open(&path).map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|error| format!("工程容器损坏：{error}"))?;
    let version = read_entry(&mut zip, "bundle.version")?;
    let legacy_layout = if version == LEGACY_BUNDLE_VERSION.as_bytes() {
        true
    } else if version == BUNDLE_VERSION.as_bytes() {
        false
    } else {
        return Err("工程容器版本不支持".to_owned());
    };
    let project_bytes = read_entry(&mut zip, PROJECT_ENTRY)?;
    let mut project = decode_project(&project_bytes, legacy_layout)?;
    // 旧文件里的段落长度可能是「延伸到下一个标记」的派生值；加载时只做
    // 排序/去重/重叠清理，保留每段已有的长度，之后不再自动重算。
    project.normalize_sections();

    let mut midi_entries = Vec::new();
    let mut state_entries = Vec::new();
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| format!("读工程条目失败：{error}"))?;
        let name = entry.name().to_owned();
        if let Some(id) = name
            .strip_prefix("midi/")
            .and_then(|name| name.strip_suffix(".bin"))
            .and_then(|id| id.parse::<u64>().ok())
        {
            let mut bytes = Vec::new();
            entry
                .read_to_end(&mut bytes)
                .map_err(|error| format!("读 MIDI {name} 失败：{error}"))?;
            midi_entries.push((ClipId(id), bytes));
        } else if let Some(uid) = name
            .strip_prefix("vst3/")
            .and_then(|name| name.strip_suffix(".state"))
            .and_then(|uid| uid.parse::<u64>().ok())
        {
            let mut bytes = Vec::new();
            entry
                .read_to_end(&mut bytes)
                .map_err(|error| format!("读 state {name} 失败：{error}"))?;
            state_entries.push((uid, bytes));
        }
    }

    for (clip_id, bytes) in midi_entries {
        let Some(clip) = project
            .tracks
            .iter_mut()
            .flat_map(|track| track.clips.iter_mut())
            .find(|clip| clip.id == clip_id)
        else {
            return Err(format!("MIDI 片段 {} 在工程里不存在", clip_id.0));
        };
        let (notes, performance) = decode_midi(&bytes)?;
        clip.notes = notes;
        clip.performance = performance;
    }

    let mut states = Vec::new();
    for (uid, bytes) in state_entries {
        let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
            continue;
        };
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        states.push(StateBlob {
            track_uid: uid,
            track_id: track.id,
            plugin_path: plugin_path.clone(),
            bytes,
        });
    }

    project.refresh_audio_lengths();
    project.ensure_ids();
    project.validate()?;
    Ok(LoadedBundle {
        project,
        states,
        legacy_json: false,
    })
}

fn decode_project(bytes: &[u8], legacy_layout: bool) -> Result<Project, String> {
    if legacy_layout {
        // bincode 不会因为 serde(default) 自动补缺失的尾部字段；v1 必须走
        // 明确的旧布局，后续 ensure_ids 再补游标。
        bincode::deserialize::<ProjectBeforeClipCursor>(bytes)
            .map(Project::from)
            .map_err(|error| format!("旧版工程数据损坏：{error}"))
    } else {
        bincode::deserialize(bytes).map_err(|error| format!("工程数据损坏：{error}"))
    }
}

fn write_entry(
    zip: &mut zip::ZipWriter<fs::File>,
    name: &str,
    bytes: &[u8],
    options: zip::write::SimpleFileOptions,
) -> Result<(), String> {
    zip.start_file(name, options)
        .map_err(|error| format!("写工程条目 {name} 失败：{error}"))?;
    zip.write_all(bytes)
        .map_err(|error| format!("写工程条目 {name} 失败：{error}"))
}

fn read_entry(zip: &mut zip::ZipArchive<fs::File>, name: &str) -> Result<Vec<u8>, String> {
    let mut entry = zip
        .by_name(name)
        .map_err(|error| format!("工程容器缺少 {name}：{error}"))?;
    let mut bytes = Vec::new();
    entry
        .read_to_end(&mut bytes)
        .map_err(|error| format!("读 {name} 失败：{error}"))?;
    Ok(bytes)
}

fn encode_midi(notes: &[Note], performance: &[PerformanceEvent]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + notes.len() * 18 + performance.len() * 11);
    out.extend_from_slice(MIDI_MAGIC);
    out.extend_from_slice(&MIDI_VERSION.to_le_bytes());
    out.extend_from_slice(&(notes.len() as u32).to_le_bytes());
    for note in notes {
        out.extend_from_slice(&note.at.0.to_le_bytes());
        out.push(note.key);
        out.push(note.velocity);
        out.extend_from_slice(&note.length.0.to_le_bytes());
    }
    out.extend_from_slice(&(performance.len() as u32).to_le_bytes());
    for event in performance {
        out.extend_from_slice(&event.at.0.to_le_bytes());
        match event.kind {
            PerformanceKind::ControlChange { controller, value } => {
                out.push(0);
                out.push(controller);
                out.push(value);
            }
            PerformanceKind::PitchBend { value } => {
                out.push(1);
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    out
}

fn decode_midi(bytes: &[u8]) -> Result<(Vec<Note>, Vec<PerformanceEvent>), String> {
    if bytes.len() < 10 || &bytes[..4] != MIDI_MAGIC {
        return Err("MIDI chunk 不是可识别的格式".to_owned());
    }
    let mut read = 4usize;
    let version = u16::from_le_bytes([bytes[read], bytes[read + 1]]);
    read += 2;
    if version != MIDI_VERSION {
        return Err(format!("MIDI chunk 版本 {version} 不支持"));
    }
    let note_count = u32::from_le_bytes(bytes[read..read + 4].try_into().unwrap()) as usize;
    read += 4;
    if bytes.len() < read + note_count * 18 + 4 {
        return Err("MIDI chunk 长度不匹配".to_owned());
    }
    let mut notes = Vec::with_capacity(note_count);
    for _ in 0..note_count {
        let at = i64::from_le_bytes(bytes[read..read + 8].try_into().unwrap());
        let key = bytes[read + 8];
        let velocity = bytes[read + 9];
        let length = i64::from_le_bytes(bytes[read + 10..read + 18].try_into().unwrap());
        notes.push(Note {
            at: Tick(at),
            key,
            velocity,
            length: Tick(length),
        });
        read += 18;
    }
    let perf_count = u32::from_le_bytes(bytes[read..read + 4].try_into().unwrap()) as usize;
    read += 4;
    let mut performance = Vec::with_capacity(perf_count);
    for _ in 0..perf_count {
        if bytes.len() < read + 11 {
            return Err("MIDI 演奏事件长度不匹配".to_owned());
        }
        let at = Tick(i64::from_le_bytes(
            bytes[read..read + 8].try_into().unwrap(),
        ));
        let kind = bytes[read + 8];
        let kind = match kind {
            0 => PerformanceKind::control_change(bytes[read + 9], bytes[read + 10])
                .ok_or_else(|| "MIDI CC 事件越界".to_owned())?,
            1 => {
                PerformanceKind::pitch_bend(i16::from_le_bytes([bytes[read + 9], bytes[read + 10]]))
                    .ok_or_else(|| "MIDI 弯音事件越界".to_owned())?
            }
            _ => return Err("未知 MIDI 演奏事件".to_owned()),
        };
        performance.push(PerformanceEvent { at, kind });
        read += 11;
    }
    Ok((notes, performance))
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{Clip, Track};
    use motiflow_core::time::TimeSignature;

    fn project() -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(
            TrackId(1),
            "T",
            Instrument::Vst3 {
                plugin_path: PathBuf::from("C:/Plugins/Test.vst3"),
            },
        );
        track.uid = 1;
        let mut clip = Clip::new(ClipId(1), "C", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick(960),
            key: 60,
            velocity: 100,
            length: Tick(240),
        });
        clip.performance.push(PerformanceEvent {
            at: Tick(480),
            kind: PerformanceKind::ControlChange {
                controller: 1,
                value: 64,
            },
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    #[test]
    fn bundle_roundtrips_midi_and_state() {
        let dir = std::env::temp_dir().join(format!("motiflow-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mtfl");
        let mut project = project();
        project.next_clip_id = 41;
        let states = vec![StateBlob {
            track_uid: 1,
            track_id: TrackId(1),
            plugin_path: PathBuf::from("C:/Plugins/Test.vst3"),
            bytes: b"state".to_vec(),
        }];
        save(&path, &project, &states).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.project.tracks[0].clips[0].notes.len(), 1);
        assert_eq!(loaded.project.tracks[0].clips[0].performance.len(), 1);
        assert_eq!(
            loaded.project.next_clip_id, 41,
            "ClipId 游标必须随 bundle 持久化"
        );
        assert_eq!(loaded.states[0].bytes, b"state");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_loads_v1_zip_and_rejects_unknown_versions() {
        let mut project = project();
        let midi = {
            let clip = &project.tracks[0].clips[0];
            encode_midi(&clip.notes, &clip.performance)
        };
        project.tracks[0].clips[0].notes.clear();
        project.tracks[0].clips[0].performance.clear();
        let old = ProjectBeforeClipCursor {
            next_track_uid: project.next_track_uid,
            audio_state_txn: project.audio_state_txn,
            project_id: project.project_id,
            tempo: project.tempo,
            meter: project.meter,
            length: project.length,
            loop_range: project.loop_range,
            tracks: project.tracks,
            sections: project.sections,
            chords: project.chords,
            key: project.key,
        };
        let bytes = bincode::serialize(&old).unwrap();
        let mut decoded =
            decode_project(&bytes, true).expect("v1 bundle 缺少尾部 next_clip_id 时仍应可读取");
        assert_eq!(decoded.next_clip_id, 0);
        assert_eq!(decoded.tracks[0].clips[0].id, ClipId(1));
        decoded.ensure_ids();
        assert_eq!(decoded.next_clip_id, 2);

        let dir = std::env::temp_dir().join(format!("motiflow-bundle-v1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.mtfl");
        let file = fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        write_entry(&mut zip, "bundle.version", b"1", options).unwrap();
        write_entry(&mut zip, PROJECT_ENTRY, &bytes, options).unwrap();
        write_entry(&mut zip, "midi/1.bin", &midi, options).unwrap();
        zip.finish().unwrap();

        let loaded = load(&path).expect("完整 v1 zip 必须经公开 load 路径读取");
        assert_eq!(loaded.project.next_clip_id, 2);
        assert_eq!(loaded.project.tracks[0].clips[0].notes.len(), 1);
        assert_eq!(loaded.project.tracks[0].clips[0].performance.len(), 1);

        let future = dir.join("future.mtfl");
        let file = fs::File::create(&future).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        write_entry(&mut zip, "bundle.version", b"3", options).unwrap();
        write_entry(&mut zip, PROJECT_ENTRY, &bytes, options).unwrap();
        zip.finish().unwrap();
        let error = load(&future).err().expect("未知容器版本必须拒绝");
        assert!(error.contains("版本不支持"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_json_opens_readonly_and_saves_as_bundle() {
        let dir = std::env::temp_dir().join(format!("motiflow-bundle-json-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 上一版 `.motiflow` 可以还是 JSON：手写夹具，不能走会迁移扩展名的 save。
        let path = dir.join("old.motiflow");
        let mut project = project();
        project.ensure_ids();
        let value = serde_json::json!({
            "format": crate::storage::FORMAT,
            "version": crate::storage::VERSION,
            "project": project,
        });
        fs::write(&path, value.to_string()).unwrap();
        assert!(looks_like_json(&path), "测试夹具必须是旧 JSON");

        let loaded = load_any(&path).unwrap();
        assert!(loaded.legacy_json);
        assert_eq!(loaded.project.tracks[0].clips[0].notes.len(), 1);

        save(&path, &loaded.project, &[]).unwrap();
        let converted = path.with_extension("mtfl");
        assert!(!looks_like_json(&converted), "保存后必须变成 zip");
        assert!(looks_like_json(&path), "旧 .motiflow 不能被原地覆盖");
        let reopened = load(&converted).unwrap();
        assert_eq!(reopened.project.tracks[0].clips[0].notes.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
