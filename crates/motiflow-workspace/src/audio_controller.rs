//! 音频侧如何理解一次编辑。
//!
//! 编辑函数只报**事实**（`ChangeSet`），「要不要重建引擎」由这里回答——
//! 这个判断不能写在 `edit/*` 里，否则编辑函数就开始描述策略了。
//!
//! 现在的映射（`docs/BASELINE_PLAN.md` B.7）：
//!
//! | 事实 | 动作 |
//! |---|---|
//! | 音符 / 片段 / 表情 | 只热更新调度表，不重载音源 |
//! | 整份工程换了 / 轨道增删 / 工程长度 | 重建 |
//! | 速度 / 拍号 / 循环区间 / 轨道改名 / 混音自动化 | 实时字段，不重建 |
//! | 调性 | 音频侧不关心 |
//!
//! 重建由调用方攒到帧末再执行一次：同一帧里连做几次结构编辑只重建一次。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use motiflow_audio::{AudioPeaks, Engine, EngineError, EngineOptions, InstrumentGains};
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::schedule::flatten_track;
use motiflow_core::time::Tick;

use crate::audio_client::RemoteEngine;
use crate::edit::{ChangeSet, TrackChange};

/// 引擎 + **它实际加载了什么**。
///
/// 快照只读：UI 改了它等于对引擎撒谎（下一帧就分不清「工程里有、引擎里没有」）。
/// 换引擎只走 [`AudioController::open`]；改快照只走 [`AudioController::apply_realtime`]
/// 或 [`AudioController::sync_arrangement`]。
pub struct AudioController {
    /// 远程音频宿主命令入口（播放、定位、下发混音）。
    pub engine: RemoteEngine,
    snapshot: Project,
    /// 音频片段路径 → 波形峰值。建引擎的 worker 上解码，UI 只读。
    peaks: HashMap<PathBuf, Arc<AudioPeaks>>,
    /// 相对音频路径的解析基准（打开工程时的目录）。
    project_dir: Option<PathBuf>,
}

impl AudioController {
    /// 按工程建一整套「引擎 + 快照」。
    ///
    /// **这是 UI 侧唯一创建引擎的地方**：`App::new` 和帧末重建都走这里，
    /// 保证 `Engine::new` 只有 [`open_engine`] 一个调用点。
    pub fn open(
        project: &Project,
        options: &EngineOptions,
        gains: &InstrumentGains,
        state_dirs: &motiflow_audio::ipc::StateDirs,
        state_preference: motiflow_audio::ipc::StatePreference,
        state_txn: Option<&str>,
        carried_states: &[crate::project_bundle::StateBlob],
    ) -> Result<Self, EngineError> {
        // 安全模式绝不能因为 bundle 里带了 state 就偷偷恢复；这会绕过
        // 「跳过可疑插件状态」的启动路径。
        let handoff = if state_preference == motiflow_audio::ipc::StatePreference::Skip {
            None
        } else {
            crate::project_bundle::write_handoff(carried_states)
                .map_err(EngineError::UnsupportedConfig)?
        };
        let (state_dirs, state_preference) = match &handoff {
            Some(handoff) => (&handoff.dirs, motiflow_audio::ipc::StatePreference::Latest),
            // bundle 没有 state 时绝不能再回退去读旧 `.motiflow-data`。
            None => (state_dirs, motiflow_audio::ipc::StatePreference::Skip),
        };
        let engine = RemoteEngine::open(
            project,
            options,
            gains,
            state_dirs,
            state_preference,
            state_txn,
        )?;
        drop(handoff);
        Ok(Self {
            engine,
            peaks: load_peaks(project, options.project_dir.as_deref()),
            project_dir: options.project_dir.clone(),
            snapshot: project.clone(),
        })
    }

    /// 只换采样率：宿主原地改插件/流，不重新加载工程和波形峰值。
    pub fn reconfigure_sample_rate(
        &mut self,
        project: &Project,
        options: &EngineOptions,
        gains: &InstrumentGains,
    ) -> Result<(), EngineError> {
        self.engine
            .reconfigure_sample_rate(project, options, gains)?;
        self.snapshot = project.clone();
        self.project_dir = options.project_dir.clone();
        Ok(())
    }

    /// 结构热同步：轨道增删/重排、工程长度、音源变化都不重建音频流和未受影响
    /// 的插件实例。调用方必须在后台 worker 上执行（可能加载新插件）。
    pub fn sync_project(
        &mut self,
        project: &Project,
        gains: &InstrumentGains,
        project_dir: Option<&Path>,
    ) -> Result<(), String> {
        // 快照没变就不必让音频线程交接/静音一次。录音收尾、保存后重建等
        // 路径都可能带着同一份工程过来。
        if &self.snapshot == project && self.project_dir.as_deref() == project_dir {
            return Ok(());
        }
        self.engine
            .sync_project(project, gains, project_dir.map(Path::to_path_buf))?;
        self.snapshot = project.clone();
        self.project_dir = project_dir.map(Path::to_path_buf);
        self.peaks = load_peaks(project, project_dir);
        Ok(())
    }

    /// 引擎里现在装着的工程。只读。
    pub fn snapshot(&self) -> &Project {
        &self.snapshot
    }

    /// 某个音频片段路径的峰值缓存。同时认工程相对路径和绝对路径。
    pub fn peaks(&self, path: &Path) -> Option<Arc<AudioPeaks>> {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else if let Some(dir) = &self.project_dir {
            dir.join(path)
        } else {
            path.to_path_buf()
        };
        self.peaks.get(&path).cloned()
    }

    /// 只换一条轨的音源：引擎里的其它实例和编辑器保持不动，快照只改这一轨。
    pub fn replace_instrument(
        &mut self,
        track: TrackId,
        instrument: Instrument,
        gain: f32,
    ) -> Result<(), String> {
        self.engine
            .replace_instrument(track, instrument.clone(), gain)?;
        if let Some(slot) = self.snapshot.track_mut(track) {
            slot.instrument = instrument;
        }
        Ok(())
    }

    /// 只把片段内容热更新进引擎，音源实例保持不动。
    ///
    /// 轨道集合、顺序、音源或工程长度变了就返回 `false`，调用方必须走整引擎重建。
    /// 返回 `true` 时引擎里所有轨的调度表都与当前工程一致；没有变化的轨不发送。
    pub fn sync_arrangement(&mut self, project: &Project) -> bool {
        if self.snapshot.length != project.length
            || self.snapshot.tracks.len() != project.tracks.len()
            || self
                .snapshot
                .tracks
                .iter()
                .zip(&project.tracks)
                .any(|(current, next)| {
                    current.id != next.id
                        || current.instrument != next.instrument
                        || current.kind != next.kind
                        || current.input != next.input
                })
        {
            return false;
        }

        for track in &project.tracks {
            let Some(current) = self.snapshot.track(track.id) else {
                return false;
            };
            if current.clips == track.clips {
                continue;
            }
            // 音频片段要重新解码/建节点；v1 先退到整引擎重建。MIDI 片段仍走
            // 调度表热更新，不碰 Kontakt。
            if track.kind == motiflow_core::project::TrackKind::Audio {
                return false;
            }
            self.engine
                .set_track_timeline(track.id, flatten_track(track, project.length));
            if let Some(current) = self.snapshot.track_mut(track.id) {
                current.clips = track.clips.clone();
            }
        }
        true
    }

    /// 改循环区间：快照和引擎一起动，别让两边分叉。
    pub fn set_loop_range(&mut self, range: Option<(Tick, Tick)>) {
        self.snapshot.loop_range = range;
        self.engine.set_loop_range(range);
    }

    /// 改一条轨的音量/声像（含音源校准增益）：快照和引擎一起改。
    pub fn set_track_mix(
        &mut self,
        index: usize,
        id: motiflow_core::project::TrackId,
        volume: f32,
        gain: f32,
        pan: f32,
    ) {
        if let Some(track) = self.snapshot.tracks.get_mut(index) {
            track.volume = volume;
            track.pan = pan;
        }
        self.engine.set_track_mix(id, volume, gain, pan);
    }

    /// 改一条轨的静音：快照和引擎一起改。
    pub fn set_track_muted(&mut self, index: usize, muted: bool) {
        if let Some(track) = self.snapshot.tracks.get_mut(index) {
            track.muted = muted;
            self.engine.set_track_muted(track.id, muted);
        }
    }

    /// 改一条轨的独奏。
    pub fn set_track_solo(&mut self, index: usize, solo: bool) {
        if let Some(track) = self.snapshot.tracks.get_mut(index) {
            track.solo = solo;
            self.engine.set_track_solo(track.id, solo);
        }
    }

    /// 改一条轨的混音自动化：快照和引擎一起改；不重载采样器。
    pub fn set_track_automation(
        &mut self,
        id: motiflow_core::project::TrackId,
        lanes: &[motiflow_core::performance::TrackAutomationLane],
    ) {
        if let Some(track) = self.snapshot.tracks.iter_mut().find(|track| track.id == id) {
            track.automation = lanes.to_vec();
        }
        self.engine.set_track_automation(id, lanes);
    }

    /// 只改实时字段（速度/拍号/循环/轨道名/混音/录音准备），不重载采样器。
    ///
    /// **快照必须跟着项目走**：README 里那条「快照 = 引擎实际加载了什么」的约定，
    /// 一旦漏掉某个字段，下一帧就分不清「工程里有、引擎里没有」。
    /// 混音和 `armed` 不进引擎命令（它们由 `set_track_mix` / `set_track_muted`
    /// 这些专用入口下发），但快照里那份得同步，否则它会停在旧值上。
    pub fn apply_realtime(&mut self, changes: &ChangeSet, project: &Project) {
        if changes.tempo_map {
            self.snapshot.tempo = project.tempo.clone();
            // 整张速度表下发：只传 tick 0 的 BPM 会把后续速度点静默抹掉
            // （`Engine::set_tempo` 的旧语义是「整首常量速度」）。
            self.engine.set_tempo_map(&project.tempo);
        }
        if changes.meter_map {
            self.snapshot.meter = project.meter.clone();
            self.engine.set_meter_map(&project.meter);
        }
        if changes.loop_range {
            self.snapshot.loop_range = project.loop_range;
            self.engine.set_loop_range(project.loop_range);
        }
        for change in &changes.tracks {
            let id = match change {
                TrackChange::Renamed { id }
                | TrackChange::MixChanged { id }
                | TrackChange::AutomationChanged { id }
                | TrackChange::AudioInputChanged { id }
                | TrackChange::ArmedChanged { id } => *id,
                _ => continue,
            };
            let Some(source) = project.track(id) else {
                continue;
            };
            let Some(track) = self.snapshot.track_mut(id) else {
                continue;
            };
            match change {
                TrackChange::Renamed { .. } => track.name = source.name.clone(),
                TrackChange::MixChanged { .. } => {
                    track.volume = source.volume;
                    track.pan = source.pan;
                    track.muted = source.muted;
                    track.solo = source.solo;
                }
                TrackChange::AutomationChanged { .. } => {
                    track.automation = source.automation.clone();
                    self.engine
                        .set_track_automation(source.id, &source.automation);
                }
                TrackChange::ArmedChanged { .. } => track.armed = source.armed,
                TrackChange::AudioInputChanged { .. } => track.input = source.input,
                _ => {}
            }
        }
    }
}

/// 在 worker 上读音频头/峰值。文件缺失只跳过：引擎会把它报成 missing。
fn load_peaks(project: &Project, project_dir: Option<&Path>) -> HashMap<PathBuf, Arc<AudioPeaks>> {
    let mut peaks = HashMap::new();
    for track in &project.tracks {
        for clip in &track.clips {
            let Some(audio) = &clip.audio else {
                continue;
            };
            if audio.is_empty() {
                continue;
            }
            let path = if audio.path.is_absolute() {
                audio.path.clone()
            } else if let Some(dir) = project_dir {
                dir.join(&audio.path)
            } else {
                continue;
            };
            if peaks.contains_key(&path) {
                continue;
            }
            if let Ok(decoded) = motiflow_audio::wav::read(&path) {
                peaks.insert(
                    path,
                    Arc::new(motiflow_audio::wav::compute_peaks(&decoded, 256)),
                );
            }
        }
    }
    peaks
}

/// 建引擎的唯一入口：`App` 和 headless CLI 都从这里进。
///
/// 放这里不是为了少写一行，而是让「谁在什么时候打开声卡」只有一个答案；
/// 测试会断言整个 crate 里 `Engine::new` 只出现一次。
pub fn open_engine(
    project: &Project,
    options: &EngineOptions,
    gains: &InstrumentGains,
) -> Result<Engine, EngineError> {
    Engine::new(project, options.clone(), gains)
}

/// 音频侧该做多大的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioSync {
    /// 音频侧不用动。
    Nothing,
    /// 只更新实时字段（速度/拍号/循环/名字），不重载音源。
    Realtime,
    /// 只热更新片段/音符调度表，不重载音源。
    Timeline,
    /// 整份工程重新装进引擎。
    Rebuild,
}

/// 按 `ChangeSet` 判断这次改动该同步到什么程度。
pub fn plan(changes: &ChangeSet) -> AudioSync {
    if changes.is_empty() {
        return AudioSync::Nothing;
    }
    if changes.project_replaced || changes.project_length {
        return AudioSync::Rebuild;
    }
    // 轨道的增删要重排调度表；改名只影响快照里的字符串。
    // 重排（`Reordered`）同样要重建：调度表按轨道顺序生成，混音顺序变了。
    if changes.tracks.iter().any(|change| {
        matches!(
            change,
            TrackChange::Added { .. }
                | TrackChange::Removed { .. }
                | TrackChange::InstrumentChanged { .. }
                | TrackChange::Reordered { .. }
        )
    }) {
        return AudioSync::Rebuild;
    }
    // 音符/片段/表情只改调度表：热更新，不销毁 Kontakt 实例。
    if !changes.notes.is_empty() || !changes.performance.is_empty() || !changes.clips.is_empty() {
        return AudioSync::Timeline;
    }
    // 只改了颜色：显示/存盘的事，别让音频线程白跑一趟。
    if !changes.tracks.is_empty()
        && changes
            .tracks
            .iter()
            .all(|change| matches!(change, TrackChange::ColorChanged { .. }))
    {
        return AudioSync::Nothing;
    }
    if changes.tempo_map || changes.meter_map || changes.loop_range || !changes.tracks.is_empty() {
        return AudioSync::Realtime;
    }
    // 调性只影响显示和存盘。
    AudioSync::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{ChangeSet, ClipChange, NoteChange, TrackChange};
    use motiflow_core::project::{ClipId, ClipRef, TrackId};

    fn clip() -> ClipRef {
        ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        }
    }

    #[test]
    fn an_empty_changeset_asks_for_nothing() {
        assert_eq!(plan(&ChangeSet::default()), AudioSync::Nothing);
    }

    #[test]
    fn color_changes_do_not_reach_the_engine() {
        let changes = ChangeSet {
            tracks: vec![TrackChange::ColorChanged { id: TrackId(1) }],
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Nothing);
    }

    #[test]
    fn clip_name_changes_do_not_reach_the_engine() {
        let changes = ChangeSet {
            clip_names: vec![ClipId(10)],
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Nothing);
    }

    #[test]
    fn key_changes_do_not_reach_the_engine() {
        let changes = ChangeSet {
            key: true,
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Nothing);
    }

    #[test]
    fn note_edits_update_the_timeline_without_reloading_instruments() {
        let changes = ChangeSet {
            notes: vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false,
            }],
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Timeline);
    }

    #[test]
    fn performance_edits_update_the_timeline_without_reloading_instruments() {
        let changes = ChangeSet::performance_changed(ClipId(10));
        assert_eq!(plan(&changes), AudioSync::Timeline);
    }

    #[test]
    fn clip_placement_changes_update_the_timeline_without_reloading_instruments() {
        for change in [
            ClipChange::Added { at: clip() },
            ClipChange::Removed { from: clip() },
            ClipChange::Moved { at: clip() },
            ClipChange::Resized { at: clip() },
        ] {
            let changes = ChangeSet {
                clips: vec![change],
                ..Default::default()
            };
            assert_eq!(plan(&changes), AudioSync::Timeline, "{change:?}");
        }
    }

    #[test]
    fn clip_move_with_project_growth_rebuilds_instead_of_only_replacing_timeline() {
        let changes = ChangeSet {
            clips: vec![ClipChange::Moved { at: clip() }],
            project_length: true,
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Rebuild);
    }

    #[test]
    fn track_add_and_remove_rebuild_but_rename_does_not() {
        let added = ChangeSet {
            tracks: vec![TrackChange::Added { id: TrackId(1) }],
            ..Default::default()
        };
        let removed = ChangeSet {
            tracks: vec![TrackChange::Removed { id: TrackId(1) }],
            ..Default::default()
        };
        let renamed = ChangeSet {
            tracks: vec![TrackChange::Renamed { id: TrackId(1) }],
            ..Default::default()
        };
        assert_eq!(plan(&added), AudioSync::Rebuild);
        assert_eq!(plan(&removed), AudioSync::Rebuild);
        assert_eq!(plan(&renamed), AudioSync::Realtime);
    }

    #[test]
    fn track_reorder_rebuilds() {
        // 重排不改任何片段，但调度表和混音顺序按轨道位置生成，必须重建。
        let changes = ChangeSet {
            tracks: vec![TrackChange::Reordered { id: TrackId(1) }],
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Rebuild);
    }

    #[test]
    fn automation_edits_apply_in_realtime_without_rebuilding() {
        let changes = ChangeSet::automation_changed(TrackId(1));
        assert_eq!(plan(&changes), AudioSync::Realtime);
    }

    #[test]
    fn tempo_meter_and_loop_are_realtime() {
        for changes in [
            ChangeSet {
                tempo_map: true,
                ..Default::default()
            },
            ChangeSet {
                meter_map: true,
                ..Default::default()
            },
            ChangeSet {
                loop_range: true,
                ..Default::default()
            },
        ] {
            assert_eq!(plan(&changes), AudioSync::Realtime);
        }
    }

    #[test]
    fn undo_rebuilds_because_the_whole_project_was_swapped() {
        let changes = ChangeSet::replaced_everything(Some(clip()));
        assert_eq!(plan(&changes), AudioSync::Rebuild);
    }
}
