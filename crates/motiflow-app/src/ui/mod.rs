//! egui 版 UI 演示。
//!
//! 目标不是做完整产品，而是拿同一套设计稿（design/autodemo.html）验证：
//! egui 能不能把 DAW 这一类「重自绘」界面做到肉眼接近浏览器渲染。
//! 所以这里几乎不用 egui 的现成控件：布局、文字、按钮、滑杆、滚动区、
//! 钢琴卷帘全部是 `Painter` 自绘，字体直接读 Windows 的 Segoe UI / 微软雅黑。

#![allow(dead_code)] // 演示层保留了一套完整的设计 token / 图标，不完全用到
#![allow(deprecated)] // Id::new 在这里是稳定的动画 ID，不能改成每帧变化的 Id::unique

mod arrange;
mod automation;

use crate::project_bundle;

/// 能导入的音频扩展名。全部由程序内的 symphonia 解码，不调用任何外部工具。
/// Opus/WMA 这类 symphonia 不支持的格式不在列表里。
fn is_supported_audio_extension(ext: &str) -> bool {
    matches!(
        ext,
        "wav" | "mp3" | "flac" | "m4a" | "aac" | "aif" | "aiff" | "ogg" | "caf"
    )
}

/// 把任意常见音频转成工程内部统一的 PCM24 WAV。
///
/// 全部在程序内解码（symphonia），不依赖任何外部工具。认不出的容器/编码直接报错，
/// 不做静默降级。
fn convert_audio_to_wav(source: &std::path::Path, target: &std::path::Path) -> Result<(), String> {
    use motiflow_audio::decode::{DecodeError, decode_to_pcm24_wav};
    match decode_to_pcm24_wav(source, target) {
        Ok(()) => Ok(()),
        Err(DecodeError::Unsupported(reason)) => Err(format!(
            "这种格式目前不支持：{reason}（支持 WAV / MP3 / FLAC / M4A / AAC / AIFF / OGG / CAF）"
        )),
        Err(DecodeError::Failed(reason)) => Err(reason),
    }
}

/// 保存前把音频片段引用的素材复制到目标工程同目录的 `audio/`，并把快照里的
/// 路径改成相对路径。源文件缺失时保留原路径，不让「素材被手动删掉」阻止存工程。
fn materialize_audio_assets(
    project: &mut core::Project,
    old_dir: Option<&Path>,
    project_path: &Path,
) -> Result<(), String> {
    let Some(target_dir) = project_path.parent() else {
        return Ok(());
    };
    let asset_dir = target_dir.join("audio");
    for track in &mut project.tracks {
        if track.kind != core::TrackKind::Audio {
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
                std::fs::create_dir_all(&asset_dir)
                    .map_err(|err| format!("创建音频目录失败：{err}"))?;
                std::fs::copy(&source, &target)
                    .map_err(|err| format!("复制音频素材失败：{err}"))?;
            }
            audio.path = target
                .strip_prefix(target_dir)
                .map(Path::to_path_buf)
                .unwrap_or(target);
        }
    }
    Ok(())
}

/// 一个工程的 VST3 状态放在 `<工程>.motiflow-data/vst3/`（旧版 sidecar 兼容路径）：
/// `committed/` 只由用户显式保存写，`autosave/` 由宿主周期/退出写。
///
/// 未命名工程放在配置目录的 `staging/<会话 id>/vst3/`，同一个 UI 会话里
/// 音频宿主崩溃重启仍能找到自动保存的状态。
/// 未命名工程的会话 id。新建工程必须换一个，否则新工程会读到上一个
/// 未命名工程留在同一个 staging 目录里的 state。
fn fresh_staging_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default()
    )
}

// 旧 `.motiflow-data` 状态目录的兼容计算。新工程的 state 已存在 `.mtfl`
// bundle 里；这里只服务旧工程、导出和内部临时 handoff 的路径构造。
fn state_dirs_from_base(base: PathBuf) -> motiflow_audio::ipc::StateDirs {
    motiflow_audio::ipc::StateDirs {
        committed: base.join("committed"),
        autosave: base.join("autosave"),
    }
}

fn audio_state_dirs_for(
    project_path: Option<&Path>,
    staging_id: &str,
) -> motiflow_audio::ipc::StateDirs {
    let base = match project_path {
        Some(path) => path.with_extension("motiflow-data").join("vst3"),
        None => storage::config_dir()
            .join("staging")
            .join(staging_id)
            .join("vst3"),
    };
    state_dirs_from_base(base)
}

/// 有工程文件时的状态目录：优先新路径自己的 `.motiflow-data`；没有的话
/// 按 `project_id` 找回旧目录（工程改名/移动但没搬数据目录）。找到旧目录
/// 后不立即改登记，等下一次保存把 state 迁到新路径。
fn audio_state_dirs_for_project(
    project_path: Option<&Path>,
    project_id: &str,
    staging_id: &str,
) -> motiflow_audio::ipc::StateDirs {
    let Some(path) = project_path else {
        return audio_state_dirs_for(None, staging_id);
    };
    let data_dir = path.with_extension("motiflow-data");
    let path_base = data_dir.join("vst3");
    if data_dir.is_dir() {
        if !project_id.is_empty() {
            let _ = storage::register_project_state_dir(project_id, &path_base);
        }
        return state_dirs_from_base(path_base);
    }
    if !project_id.is_empty()
        && let Some(base) = storage::project_state_dir(project_id)
        && base.is_dir()
    {
        return state_dirs_from_base(base);
    }
    if !project_id.is_empty() {
        let _ = storage::register_project_state_dir(project_id, &path_base);
    }
    state_dirs_from_base(path_base)
}

/// 递归复制状态目录。用于未命名 → 首次保存、另存为：插件状态跟着工程走。
/// 源目录不存在算成功（这份工程本来就没有插件状态）。
fn copy_state_dir(from: &Path, to: &Path) -> Result<(), String> {
    if from == to || from.as_os_str().is_empty() {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok(());
    };
    std::fs::create_dir_all(to).map_err(|err| format!("创建状态目录失败：{err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("读取状态目录失败：{err}"))?;
        let name = entry.file_name();
        // 锁和暂存 manifest 是运行期临时文件：复制过去会让新目录一上来就
        // “被锁住”，或者把旧 txn 的半截保存带进新工程。
        if name == "state.lock" || name == "staging" {
            continue;
        }
        let source = entry.path();
        let target = to.join(&name);
        if source.is_dir() {
            copy_state_dir(&source, &target)?;
        } else {
            std::fs::copy(&source, &target).map_err(|err| {
                format!(
                    "复制插件状态失败（{} → {}）：{err}",
                    source.display(),
                    target.display()
                )
            })?;
        }
    }
    Ok(())
}

fn migrate_state_dirs(
    from: &motiflow_audio::ipc::StateDirs,
    to: &motiflow_audio::ipc::StateDirs,
) -> Result<(), String> {
    if from == to {
        return Ok(());
    }
    // 另存为到一个已有工程：目标目录里可能躺着旧工程的孤儿 state。先清掉，
    // 只保留这次真的从源工程带过来的。
    let _ = std::fs::remove_dir_all(&to.committed);
    let _ = std::fs::remove_dir_all(&to.autosave);
    copy_state_dir(&from.committed, &to.committed)?;
    copy_state_dir(&from.autosave, &to.autosave)?;
    Ok(())
}

#[cfg(test)]
mod vst3_state_tests {
    use super::*;

    #[test]
    fn state_dirs_live_next_to_the_project_file() {
        let dirs = audio_state_dirs_for(Some(Path::new(r"C:\music\song.motiflow")), "unused");
        assert_eq!(
            dirs.committed,
            PathBuf::from(r"C:\music\song.motiflow-data\vst3\committed")
        );
        assert_eq!(
            dirs.autosave,
            PathBuf::from(r"C:\music\song.motiflow-data\vst3\autosave")
        );
    }

    #[test]
    fn migrate_state_dirs_copies_committed_and_autosave() {
        let root = std::env::temp_dir().join(format!(
            "motiflow-state-migrate-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let old = motiflow_audio::ipc::StateDirs {
            committed: root.join("old/committed"),
            autosave: root.join("old/autosave"),
        };
        let new = motiflow_audio::ipc::StateDirs {
            committed: root.join("new/committed"),
            autosave: root.join("new/autosave"),
        };
        std::fs::create_dir_all(&old.committed).unwrap();
        std::fs::create_dir_all(&old.autosave).unwrap();
        std::fs::write(old.committed.join("1-abc.state"), b"committed").unwrap();
        std::fs::write(old.autosave.join("1-abc.state"), b"autosave").unwrap();

        migrate_state_dirs(&old, &new).unwrap();

        assert_eq!(
            std::fs::read(new.committed.join("1-abc.state")).unwrap(),
            b"committed"
        );
        assert_eq!(
            std::fs::read(new.autosave.join("1-abc.state")).unwrap(),
            b"autosave"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_migration_source_is_not_an_error() {
        let root = std::env::temp_dir().join(format!(
            "motiflow-state-empty-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let old = motiflow_audio::ipc::StateDirs {
            committed: root.join("missing/committed"),
            autosave: root.join("missing/autosave"),
        };
        let new = motiflow_audio::ipc::StateDirs {
            committed: root.join("new/committed"),
            autosave: root.join("new/autosave"),
        };
        assert!(migrate_state_dirs(&old, &new).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// 给音频素材挑一个不覆盖已有文件的路径；重名时带片段 ID/序号。
fn unique_asset_path(dir: &std::path::Path, stem: &str, clip_id: core::ClipId) -> PathBuf {
    let mut target = dir.join(format!("{stem}-{}.wav", clip_id.0));
    let mut suffix = 2;
    while target.exists() {
        target = dir.join(format!("{stem}-{}-{suffix}.wav", clip_id.0));
        suffix += 1;
    }
    target
}

#[cfg(test)]
pub(crate) mod bench;
mod chrome;
pub(crate) mod data;
mod icons;
mod instrument_kind;
mod lanes;
mod menu;
#[cfg(test)]
pub(crate) mod probe;
mod theme;
mod trace;
mod widgets;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio_controller::{AudioController, AudioSync};
use crate::audio_loader::{AudioLoader, BuildRequest, InstrumentReplace};
use crate::edit;
use crate::export_job::{ExportJob, ExportOutcome};
use crate::refs::EditorRefs;
use crate::session::{Session, Txn};
use crate::settings_controller::SettingsController;
use crate::storage;
use automation::AutomationDrag;
use lanes::{ExpressionLane, LaneDrag, LaneMarquee, LaneValueEdit};

use eframe::egui::{self, Frame, Ui};
use motiflow_audio::ipc::{PluginStateStatus, StatePreference, StateTarget, TrackStateReport};
use motiflow_audio::{
    Capture, CaptureProgress, DecodedAudio, Engine, EngineOptions, ExportOptions, ExportRange,
    InputDeviceInfo, LiveDropStats, LiveSender, OutputDeviceInfo, RecordedEvent, RecordedKind,
    SourceStatus, WavEncoding,
};
use motiflow_core::performance::AutomationTarget;
use motiflow_core::project::{self as core, ClipRef, TrackId};
use motiflow_core::time::{Curve, MeterMap, Tick, TimeSignature, parse_bpm};

use crate::midi::{LiveRelay, MidiState};

/// 已加载的音频会话。工程和引擎一起保存，UI 只通过这里的原子量读播放头。
/// 钢琴卷帘里正在拖的音符。拖动开始只压一次 undo，松开时才重建音频。
#[derive(Clone, Debug)]
pub struct NoteDrag {
    pub track: usize,
    pub clip: usize,
    pub note: usize,
    pub mode: NoteDragMode,
    pub start_pointer: egui::Pos2,
    /// 拖动开始时被拖音符的原值。多选整体拖动时，每只都按自己的原值
    /// 加**同一个**位移；只存主音符的话，重复累积会越拖越快。
    pub group: Vec<NoteSnapshot>,
    pub changed: bool,
}

/// 拖动开始时某只音符的原值（tick 是片段内坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteSnapshot {
    pub index: usize,
    pub at_ticks: i64,
    pub key: i32,
    pub length_ticks: i64,
}

/// 卷帘里正在拉的框选矩形。选中不是工程状态，所以不压 undo。
#[derive(Clone, Debug)]
pub struct NoteMarquee {
    pub track: usize,
    pub clip: usize,
    pub start: egui::Pos2,
    pub current: egui::Pos2,
    /// Ctrl 加选：并到原有选中上，而不是替换。
    pub additive: bool,
}

/// 拖横条（音符 / 片段）时抓的是哪儿。
///
/// 两端都是改长：右端拖尾巴，左端拖起点、尾巴钉在原处。
/// 早先只有右端能改长，而且判定用的是「拖起来那一刻的指针位置」——
/// 从右端往左一拉就跨过阈值变成整条拖动，于是「想缩短反而把整条拖走了」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteDragMode {
    /// 抓的是中间：整条挪位置。
    Move,
    /// 抓的是左端：改起点，有尾的那一头不动。
    ResizeStart,
    /// 抓的是右端：改长度，起点不动。
    ResizeEnd,
}

/// 在卷帘空白处用鼠标画的新音符。拖动只改长度，松开时才重建音频。
#[derive(Clone, Debug)]
pub struct NoteDraw {
    pub track: usize,
    pub clip: usize,
    pub note: usize,
    /// 新音符在片段内的起点；拖画笔时用它钉住左沿。
    pub start_tick: Tick,
}

/// 正在拖的循环括号：整体平移、改左端、改右端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopDragMode {
    Move,
    Start,
    End,
}

/// 标尺上的循环括号拖动状态。
///
/// 记的是按下时的小节位置而不是每帧增量：按小节吸附的增量拖动会累积漂移，
/// 而「锚点 + 取整位移」每帧都从同一个基准算，松手就是想要的位置。
#[derive(Clone, Copy, Debug)]
pub struct LoopDrag {
    pub mode: LoopDragMode,
    pub anchor_bar: f32,
    pub start: Tick,
    pub end: Tick,
}

/// 编排区正在拖的片段。
///
/// 存的是 **`ClipId` + 当前所在轨的 `TrackId`**，不是行/列下标：跨轨拖动会
/// 把片段挪进另一个 `Vec`，存下标的话松手那一帧就找不回自己了。
///
/// 手势起点和长度是**精确 tick**，不是整小节：P3 拆出来的片段可以是半小节甚至
/// 1/16。按整数小节存的话，一次纯垂直的跨轨拖动会把 `[1920, 3840)` 挪成
/// `[0, 3840)`——位置和长度一起变，音符的绝对播放时间也跟着变（review 2.1）。
#[derive(Clone, Debug)]
pub struct ClipDrag {
    pub id: core::ClipId,
    /// 片段现在在哪条轨。跨轨落地之后跟着更新，下一帧按它解析位置。
    pub track: TrackId,
    /// 拖动开始时它在哪条轨。松手时靠它说「移到了哪」。
    pub origin: TrackId,
    pub mode: NoteDragMode,
    pub start_pointer: egui::Pos2,
    /// 按下时片段的起点（精确 tick）。
    pub start_tick: Tick,
    /// 按下时的长度（精确 tick）。只有两端缩放会改它。
    pub len_tick: Tick,
    pub changed: bool,
    /// 这一帧的候选位置跟目标轨上别的片段叠上了：没写入，片段停在最后合法位置。
    /// 绘制用它把描边画红（P2 的「挡住」反馈）。
    pub conflict: bool,
}

/// 正在拖轨道头重排顺序。
///
/// 拖动中**只画插入线、不动工程**：顺序在松手时一次落地，撤销就是一层，
/// 也不会出现「拖到一半每帧都在重排、`Vec` 顺序抖个不停」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackDrag {
    pub id: TrackId,
    /// 按下时它在第几行。
    pub from: usize,
    /// 现在指针在第几行（松手后插到这个位置）。
    pub target: usize,
}

/// 会丢弃当前未保存改动的操作。执行前先问「保存 / 放弃 / 取消」。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingAction {
    NewProject,
    Open(PathBuf),
    Quit,
}

impl PendingAction {
    /// 确认弹窗里的动作描述（工程名而不是整条路径，太长了放不下）。
    pub fn label(&self) -> String {
        match self {
            Self::NewProject => "新建工程".to_owned(),
            Self::Open(path) => {
                let name = path
                    .file_stem()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                format!("打开「{name}」")
            }
            Self::Quit => "退出 Motiflow".to_owned(),
        }
    }
}

/// 就地文本编辑的目标：段落名、和弦符号、轨道名都走同一套叠层输入框，
/// 以后再加新的重命名时不用再写一遍焦点/提交逻辑。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InlineTarget {
    Track(usize),
    Section(usize),
    Chord(usize),
    /// 标尺上的速度点：提交时写 `project.tempo`。
    Tempo(Tick),
}

/// 盖在原位上的内联输入框状态。
#[derive(Clone, Debug)]
pub struct InlineEdit {
    pub target: InlineTarget,
    pub text: String,
    /// 被盖住那块区域在屏幕上的矩形，输入框直接盖在这里。
    pub rect: egui::Rect,
    /// 第一帧无条件抢一次焦点。只检查「当前没人有焦点」是不够的：
    /// 编排区/轨道头本身都是可点击控件，点完焦点可能停在别处，
    /// 输入就全跑到全局快捷键上了（实测按 Delete 会删片段）。
    pub focused: bool,
}

/// 编排区里可横向拖动的标记。段落和和弦共用一套拖动逻辑。
///
/// `Track` 只是复用「双击判定」的那套状态（`marker_click` / `marker_press`），
/// 不参与横向拖动。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Marker {
    Section(usize),
    Chord(usize),
    Track(usize),
}

/// 段落/和弦的横向拖动状态（按小节吸附）。
#[derive(Clone, Debug)]
pub struct MarkerDrag {
    pub marker: Marker,
    /// 按下时指针的 x（屏幕坐标）。
    pub start_pointer_x: f32,
    /// 按下时标记所在的小节。
    pub start_bar: i64,
}

/// 顶栏就地输入框现在编辑哪一个值。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ValueField {
    Bpm,
    Bars,
}

/// 顶栏数值的内联编辑器状态（BPM / 工程长度）。
///
/// 只有连续量或自由整数用「就地输入」；拍号是「分子 × 分母」两个有限维度
/// （见 [`crate::ui::chrome::time_signature_menu`]），调性是 12 根音 × 大小调，
/// 两者都做成弹层选择，不让人手打格式。
#[derive(Clone, Debug)]
pub struct ValueEdit {
    pub kind: ValueField,
    pub text: String,
    /// 字段在屏幕上的矩形：输入框直接盖在原位。
    pub rect: egui::Rect,
    /// 第一帧无条件抢一次焦点。只有「当前没人有焦点」才抢是不够的：
    /// 从编排区/卷帘点过来时，焦点还留在那边，输入就全跑到快捷键上了
    /// （实测按 Delete 会删片段）。
    pub focused: bool,
}

/// 找出所有正在用某个音源的轨道下标。
///
/// 增益只存登记表一处；这些轨道只是「需要重新下发增益」的对象。
pub fn tracks_using(tracks: &[core::Track], path: &Path) -> Vec<usize> {
    tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| match &track.instrument {
            core::Instrument::Sfizz { sfz_path } => sfz_path == path,
            // VST3 的增益同样挂在音源路径上；漏掉它会让 Kontakt 推子完全没反应。
            core::Instrument::Vst3 { plugin_path } => plugin_path == path,
            core::Instrument::Unloaded => false,
        })
        .map(|(index, _)| index)
        .collect()
}

/// 音源路径 → 工程里该挂哪种乐器。
///
/// `.vst3` / `.vst3plugin`（文件或 bundle 目录）走 VST3，其余照旧走 Sfizz：
/// 登记表里没有类型字段，浏览器里双击、拖放、导入都只能从路径判断，
/// 判断分散在多处就会出现「列表里是 VST3、拖上去变 SFZ」这种事。
pub fn instrument_for_path(path: &Path) -> core::Instrument {
    if storage::is_vst3_path(path) {
        core::Instrument::Vst3 {
            plugin_path: path.to_path_buf(),
        }
    } else {
        core::Instrument::Sfizz {
            sfz_path: path.to_path_buf(),
        }
    }
}

/// 音源路径的显示名：去掉扩展名的文件名（bundle 目录同理）。
fn patch_name(path: &Path) -> String {
    path.file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputRecovery {
    Original,
    Fallback,
}

/// 优先按名字找回原输出；设备确实消失时才回退到系统默认或第一可用设备。
/// 设备下标只在当次枚举里有效，不能拿断连前的旧下标猜。
fn output_recovery<'a>(
    devices: &'a [OutputDeviceInfo],
    failed_name: &str,
) -> Option<(&'a OutputDeviceInfo, OutputRecovery)> {
    if let Some(device) = devices.iter().find(|device| device.name == failed_name) {
        return Some((device, OutputRecovery::Original));
    }
    devices
        .iter()
        .find(|device| device.is_default)
        .or_else(|| devices.first())
        .map(|device| (device, OutputRecovery::Fallback))
}

#[derive(Clone, Copy, Debug, Default)]
struct ResumeIntent {
    playing: bool,
    position: Tick,
}

/// 一个后台构建完成以后要做什么。设备类操作必须在这里回退/落盘，
/// 不能像同步实现那样在 `restart_audio()` 返回时立刻判断结果。
#[derive(Clone, Debug)]
enum AudioOperation {
    Startup {
        allow_rate_fallback: bool,
        missing_device: Option<String>,
        used_default_rate: bool,
    },
    /// 普通结构编辑的整引擎重建（没有现成引擎时才会走到）。
    Rebuild,
    /// 打开/新建工程：读 committed 的插件状态，而不是当前会话的 autosave。
    OpenProject,
    ManualRestart,
    Instrument {
        name: String,
        track: TrackId,
        track_name: String,
    },
    Output {
        device: OutputDeviceInfo,
        previous_device: Option<String>,
        previous_index: Option<usize>,
    },
    Buffer {
        size: Option<u32>,
        previous: Option<u32>,
    },
    SampleRate {
        rate: Option<u32>,
        previous: Option<u32>,
    },
    Restore {
        failure: String,
        restored: String,
    },
    Recovery {
        failure: String,
        device: OutputDeviceInfo,
        kind: OutputRecovery,
    },
}

#[derive(Clone, Debug)]
struct AudioJob {
    generation: u64,
    operation: AudioOperation,
}

/// 正在拖的速度点。
///
/// 和 [`automation::AutomationDrag`] 一个路子：按下时拍一张整表快照，
/// 每帧从快照 + 指针重算，而不是在当前工程上累加。
#[derive(Clone, Debug)]
pub struct TempoDrag {
    /// 被拖的点在下标（拖动期间只有它在变，表结构不动）。
    pub index: usize,
    /// 按下那一刻指针的 y。
    pub anchor_y: f32,
    /// 按下那一刻这个点的 BPM。
    pub anchor_bpm: f64,
    /// 每像素多少 BPM。
    ///
    /// 拖动按这个固定比例算，**不**按车道当前高度夹取：夹在可视高度里的话，
    /// 指针拖到车道底边就「拖不动了」——那是值撞到映射下限，不是没收到事件。
    pub bpm_per_px: f64,
    /// 拖动期间冻结的纵向绘制范围。
    ///
    /// 不冻结的话，值一变范围就跟着重新自适应，点看起来又被「吸」回边界。
    pub band_lo: f64,
    pub band_hi: f64,
}

/// 正在录的一段音频。采在后台线程里跑，UI 每帧只读进度峰值。
pub struct AudioRecording {
    pub track: TrackId,
    pub track_name: String,
    pub start_tick: Tick,
    /// 播放头落在已有片段内时，收尾更新这个 ClipRef；否则新建片段。
    pub target: Option<ClipRef>,
    pub input: core::AudioInputSource,
    pub device: Option<usize>,
    pub offset_ms: i32,
    /// 本次采集最多录多少秒（补录目标右缘或同轨后一块片段之前）。
    pub max_seconds: f32,
    /// 预备拍结束的墙钟时间；`Some` 表示还没开始采集。
    pub count_in_end: Option<Instant>,
    pub count_in_bars: u32,
    pub stop: Arc<AtomicBool>,
    pub progress: Arc<CaptureProgress>,
    /// 后台录音线程；停止时 join，拿回已经写好的 WAV 元数据。
    pub join: Option<JoinHandle<Result<Capture, String>>>,
    /// 收尾时写 WAV 的目标路径。
    pub path: PathBuf,
    /// UI 侧的峰值历史（实时波形）。每帧追加一个块峰值。
    pub peaks: Vec<f32>,
}

/// 起一个采集线程。预备拍结束时和「无预备拍」路径共用，避免两套参数走偏。
fn spawn_audio_capture(
    input: core::AudioInputSource,
    device: Option<usize>,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
    max_seconds: f32,
) -> std::io::Result<JoinHandle<Result<Capture, String>>> {
    std::thread::Builder::new()
        .name("motiflow-audio-record".to_owned())
        .spawn(move || {
            let source = match input {
                core::AudioInputSource::Mic => motiflow_audio::capture::RecordSource::Mic(device),
                core::AudioInputSource::Loopback => motiflow_audio::capture::RecordSource::Loopback,
            };
            motiflow_audio::capture::record(source, max_seconds, stop, progress)
        })
}
/// 录音延迟补偿：正数丢掉开头（录音比实际晚），负数在开头补静音。
/// 纯函数，停止录音时在 UI 线程上跑，输入是已经采集完的单声道 PCM。
fn apply_record_offset(
    samples: &mut Vec<f32>,
    offset_ms: i32,
    sample_rate: u32,
) -> Result<(), String> {
    if offset_ms == 0 || sample_rate == 0 {
        return Ok(());
    }
    let frames =
        ((i64::from(offset_ms).abs() as f64 / 1000.0) * f64::from(sample_rate)).round() as usize;
    if frames == 0 {
        return Ok(());
    }
    if offset_ms > 0 {
        if frames >= samples.len() {
            return Err(format!(
                "延迟补偿 {offset_ms} ms 超过了录音长度，没有可保留的音频"
            ));
        }
        samples.drain(..frames);
    } else {
        samples.splice(0..0, std::iter::repeat_n(0.0, frames));
    }
    Ok(())
}

/// 读取补录目标实际使用的源范围，并重采样到本次采集率。空白区域返回 `None`，
/// 由 `punch_in_mono` 以等长静音为底；这里只处理控制线程的文件 IO。
fn decode_clip_for_punch(
    project_dir: Option<&Path>,
    clip: &core::Clip,
    sample_rate: u32,
) -> Result<Option<motiflow_audio::DecodedAudio>, String> {
    let audio = clip
        .audio
        .as_ref()
        .ok_or_else(|| "补录目标不是音频片段".to_owned())?;
    if audio.is_empty() {
        return Ok(None);
    }
    let path = if audio.path.is_absolute() {
        audio.path.clone()
    } else if let Some(dir) = project_dir {
        dir.join(&audio.path)
    } else {
        audio.path.clone()
    };
    let decoded = motiflow_audio::wav::read(&path)?;
    let channels = usize::from(decoded.channels);
    let start =
        usize::try_from(audio.source_frame).map_err(|_| "补录源起点超出当前平台范围".to_owned())?;
    let frames =
        usize::try_from(audio.frames).map_err(|_| "补录源长度超出当前平台范围".to_owned())?;
    let end = start
        .checked_add(frames)
        .ok_or_else(|| "补录源范围溢出".to_owned())?;
    if end > decoded.frames() {
        return Err(format!(
            "原片段超出 WAV 实际长度（需要 {end} 帧，文件只有 {} 帧）",
            decoded.frames()
        ));
    }
    let segment = motiflow_audio::DecodedAudio {
        sample_rate: decoded.sample_rate,
        channels: decoded.channels,
        samples: decoded.samples[start * channels..end * channels].to_vec(),
    };
    Ok(Some(motiflow_audio::resample(&segment, sample_rate)))
}

/// 检查器里显示的插件状态徽标。`short` 只占一行，完整原因/字节数在 tooltip。
#[derive(Clone, Debug)]
pub struct PluginStateBadge {
    pub short: String,
    pub detail: String,
    pub color: egui::Color32,
}

impl Default for PluginStateBadge {
    fn default() -> Self {
        Self {
            short: "未保存".to_owned(),
            detail: "还没有保存或恢复记录；Ctrl+S 后这里会显示结果".to_owned(),
            color: theme::TEXT_FAINT,
        }
    }
}

pub struct App {
    /// `None` 表示音频设备/引擎没起来或正在后台构建；UI 仍然可编辑。
    pub audio: Option<AudioController>,
    pub audio_error: Option<String>,
    /// 当前工程的 VST3 状态目录（committed / autosave）。
    audio_state_dirs: motiflow_audio::ipc::StateDirs,
    /// 打开工程时从 bundle 取出的插件 state，等下一次建引擎时交给宿主。
    carried_plugin_states: Vec<project_bundle::StateBlob>,
    /// 未命名工程的状态暂存目录 id。同一个 UI 会话内宿主重启也用它，
    /// 这样崩溃恢复还能找到自动保存的插件状态。
    audio_staging_id: String,
    /// 保存工程时音频引擎正在后台构建：装好之后补一次显式 state 抓取。
    audio_state_save_pending: bool,
    /// 补抓时使用的 txn（和工程 JSON 里的是同一个）。
    audio_state_save_pending_txn: Option<String>,
    /// 补抓写入的目录（首次保存/另存为时和宿主当前目录不同）。
    audio_state_save_pending_dirs: Option<motiflow_audio::ipc::StateDirs>,
    /// 插件 GUI 改过参数/音色：工程需要提示保存。
    plugin_state_dirty: bool,
    /// 当前工程里无法保存/恢复的插件轨，关窗时要再提醒一次。
    plugin_state_issues: Vec<String>,
    /// 每轨（按稳定 uid）最近一次保存/恢复结果，检查器用。
    pub plugin_state_badges: HashMap<u64, PluginStateBadge>,
    /// 用户当前打开着原生编辑器的 VST3 轨。采样率整引擎重建（Kontakt 必须
    /// 重启）后据此把窗口重新打开；手工关窗的窗口不会被感知，重开一次可接受。
    open_vst3_tracks: HashSet<TrackId>,
    /// 关窗被插件状态警告拦下：正在等用户确认。
    plugin_state_close_prompt: bool,
    /// 音频流错误和 MIDI 回调共用的 UI 唤醒器；audio crate 不依赖 egui。
    repaint: Arc<dyn Fn() + Send + Sync>,
    /// 单 worker：在途最多一份，pending 只保留最新一份，避免连续编辑堆积大 SFZ。
    audio_loader: Option<AudioLoader>,
    audio_next_generation: u64,
    audio_pending_job: Option<AudioJob>,
    audio_in_flight: Option<AudioJob>,
    /// 旧引擎已经交出后，播放/停止/定位继续修改这份意图，完成时一次性应用。
    audio_resume: ResumeIntent,
    audio_closing: bool,
    /// 连续宿主崩溃计数：避免 Kontakt 每次加载都崩时无限拉起新进程。
    host_crash_streak: u32,
    last_host_crash: Option<Instant>,
    /// 崩溃熔断后下一次重建跳过插件状态，避免坏 state 把宿主反复带崩。
    audio_safe_mode: bool,

    /// 当前工程文件；`None` 表示还没保存过。
    pub project_path: Option<PathBuf>,
    /// 顶栏正打开着的那个菜单（下标同 `MENU_*`）；`None` = 全部收起。
    pub menu_open: Option<usize>,
    /// 编排区每帧写入的轨道头矩形（屏幕坐标），内联改名用。
    pub track_heads: Vec<egui::Rect>,
    /// 每轨波形视觉增益（Audacity/Ardour 同类只读显示缩放），不改音频/工程。
    pub waveform_zooms: HashMap<TrackId, f32>,
    /// 编排区每帧写入的段落块/和弦块矩形（屏幕坐标），就地编辑用。
    pub section_rects: Vec<egui::Rect>,
    pub chord_rects: Vec<egui::Rect>,
    /// 编排区里「时间轴那一块」的屏幕矩形（不含左侧轨道表头）。
    /// 内联输入框靠它夹回可视范围，历史版本里输入框跑到窗口外就是这么来的。
    pub arrange_lane: Option<egui::Rect>,
    /// 最近打开/保存的工程，保存在配置目录里。
    pub recent: Vec<PathBuf>,
    /// 等待确认「未保存改动」的操作。
    pub pending: Option<PendingAction>,
    /// 「保存并继续」时暂存的动作，等另存为对话框确认后执行。
    pub save_then: Option<PendingAction>,
    /// 用户已经确认关窗，不再拦第二次。
    pub allow_close: bool,
    /// 「导出音频…」弹窗里的选项；`None` = 关着。只存 UI，不写工程、不占撤销。
    pub export_dialog: Option<ExportDialog>,
    /// 点「导出」时目标已存在：先问一次覆盖/另存为。
    pub export_confirm: Option<ExportConfirm>,
    /// 最近一次成功导出的文件（文件菜单里「打开导出文件夹」用）。
    pub last_export_path: Option<PathBuf>,
    /// 正在跑的导出任务。同一时间最多一个。
    pub export_job: Option<ExportJob>,
    /// 确认后要主动发 `ViewportCommand::Close`（`perform_action` 里没有 ctx）。
    pub close_now: bool,
    /// 盖在原位上的内联输入框（轨道名/段落名/和弦符号）。
    pub inline_edit: Option<InlineEdit>,
    /// 段落/和弦的横向拖动。
    pub marker_drag: Option<MarkerDrag>,
    /// 上一次单击落在哪个段落/和弦上（标记 + 时刻）。
    ///
    /// egui 自己的双击窗口是 0.3 s，比 Windows 默认双击速度还快一截；
    /// 慢一点的双击会被拆成两次单击，表现就是「双击改名没反应」（实机报过）。
    /// 所以自己记一次点击，窗口放宽到 [`MARKER_DOUBLE_CLICK_WINDOW`]。
    pub marker_click: Option<(Marker, f64)>,
    /// 视图状态：三条固定行（速度 / 段落 / 和弦）是否显示。不进工程、不占撤销。
    pub show_tempo_lane: bool,
    pub show_section_lane: bool,
    pub show_chord_lane: bool,
    /// 选中的速度点（选中后 ↑/↓ 微调、Del 删除）。
    pub tempo_selected: Option<Tick>,
    /// 速度段上的双击（切换阶梯 / 渐变）。
    ///
    /// 和 [`Self::marker_click`] 同样的理由自己记一份：egui 的 0.3 s 窗口比
    /// Windows 默认双击速度还快，慢一点的双击在速度段上就完全没反应。
    pub tempo_seg_click: Option<(Tick, f64)>,
    /// 指针按下时命中的块和位置。
    ///
    /// 段落/和弦/轨道头都是可拖动控件，指针抖一两个像素
    /// `Response::clicked()` 就不触发——实机「双击改名没反应」的根子在这里。
    /// 所以自己看指针：**按下只记录、不做任何事**，松开时位移够小才算一次点击。
    pub marker_press: Option<(Marker, egui::Pos2)>,

    pub bar_w: f32,
    pub scroll_x: f32,
    /// 编排区轨道的纵向偏移。标尺/段落/和弦固定，轨道区单独滚动。
    pub scroll_y: f32,

    pub sidebar_open: bool,
    pub inspector_open: bool,
    /// 浏览器列表的纵向滚动（音源很多时用）。
    pub browser_scroll: f32,
    /// 音源增益拖动：正在拖哪一条音源。
    ///
    /// 只用来判断“拖动中不落盘”（`set_instrument_gain` 每帧写 3 KB JSON
    /// 会让拖动发抖）；数值本身用 `drag_delta()` 的**帧间位移**累加。
    pub gain_drag: Option<PathBuf>,
    /// 左右面板宽度；拖动中栏两侧的把手调整。
    pub sidebar_w: f32,
    pub inspector_w: f32,

    /// 卷帘面板开不开。**这是用户意图**（X 按钮 / 视图 → 钢琴卷帘），不是
    /// 「当前片段能不能编」的派生值：音频片段只让卷帘显示占位，绝不在这里写 false
    /// （写了就再也打不开——实机 bug「卷帘在音频轨自动消失」）。
    pub editor_open: bool,
    pub editor_h: f32,
    pub editor_zoom_x: f32,
    pub editor_zoom_y: f32,
    /// 跨帧引用（选中轨 / 编辑片段 / 录音目标 / 音符选择）。**存 ID，不存下标**。
    pub refs: EditorRefs,
    /// 钢琴卷帘的水平/垂直视口偏移（水平单位像素，垂直单位半音）。
    pub editor_scroll_x: f32,
    pub editor_pitch_offset: f32,
    /// `editor_pitch_offset == 0` 时卷帘视口中心对应的音高。
    ///
    /// **只在换片段时按该片段的音域重算一次**，之后只由用户手势（滚轮 / 中键 /
    /// 拖键列）改。早先每帧按 `(最低音 + 最高音) / 2` 现算，画一个音域外的音符
    /// 就把整片网格推走一段，指针底下的音高跟着跑 —— 输入时视口必须钉死。
    pub editor_pitch_anchor: i32,
    /// 上面那个基准是按哪个片段算的（`ClipId`）。对不上就说明换片段了。
    pub editor_pitch_anchor_clip: Option<u64>,

    /// 卷帘下方的表情车道（视图状态，不进工程/不占撤销）。
    ///
    /// 力度默认常开；其余车道按固定顺序 延音 → 调制 → 表情 → 弯音 展开。
    pub expression_lanes: BTreeSet<ExpressionLane>,
    /// 每条车道的高度（像素）。拖车道头底边改，属于视图状态。
    pub lane_heights: [f32; ExpressionLane::COUNT],
    /// CC / 弯音车道的选中事件（`clip.performance` 全局下标）。
    ///
    /// 与音符选区**互斥**：选中一边会清掉另一边，Delete 的目标永远确定；
    /// 这不会删除另一边的数据，只是不让两个选区同时指着两批东西。
    pub lane_selection: BTreeSet<usize>,
    pub lane_selection_lane: Option<ExpressionLane>,
    /// 车道里正在进行的拖动（画笔 / 拖点 / 力度）。
    pub lane_drag: Option<LaneDrag>,
    /// Shift+拖空白 = 车道框选。
    pub lane_marquee: Option<LaneMarquee>,
    /// 正在拖车道头底边：车道 + 起点指针 y + 起始高度。
    pub lane_resize: Option<(ExpressionLane, f32, f32)>,
    /// 双击事件点/力度柱弹出的精确数值输入框。
    pub lane_value_edit: Option<LaneValueEdit>,

    /// 编排区已展开的轨道自动化车道（视图状态，不进工程/不占撤销）。
    pub automation_open: BTreeSet<(TrackId, AutomationTarget)>,
    /// 正在拖的自动化断点。
    pub automation_drag: Option<AutomationDrag>,
    /// 正在拖的速度点：`base` 是按下那一刻的整张速度表。
    ///
    /// 每帧从 `base` 重算，不从当前工程累加：拖过好几个小节再拖回来，
    /// 累积误差会把点甩到别处。
    pub tempo_drag: Option<TempoDrag>,
    /// 上一次单击的自动化断点：双击删除用它做手工判定（和段落/和弦标记一致），
    /// 不依赖 egui 在拖动之后对 click count 的重置。
    pub automation_click: Option<(TrackId, AutomationTarget, usize, f64)>,

    /// 浏览器光标（组下标, 项下标）。「这一轨现在用哪个音色」不存这里，
    /// 直接从 `project.tracks[..].instrument` 推导，撤销/打开工程后不会错位。
    pub selected_browser: Option<(usize, usize)>,
    /// 浏览器搜索词。空 = 不过滤。
    pub browser_query: String,
    /// 浏览器只显示「最近用过」的音源（和搜索叠加）。
    pub browser_recent_only: bool,
    /// Ctrl+F：下一帧把焦点给搜索框（按键层拿不到那个 `Id`，只能这样传）。
    pub focus_browser_search: bool,
    /// 浏览器里正在被拖的音源（拖动中的高亮和落点都用它）。
    pub browser_drag: Option<PathBuf>,
    /// 这个 App 要不要开声卡。测试台是 false：连重建都不该去碰设备。
    pub audio_enabled: bool,
    /// 设置要不要落盘。测试台是 false：不去改用户配置目录里的 `settings.json`。
    pub settings_persist: bool,
    /// 音源登记表要不要落盘。测试台是 false：导入/移除都不写 `instruments.json`。
    pub registry_persist: bool,
    /// 检查器「音色」那一行的矩形（拖音源进来的落点之一）。
    pub instrument_slot: Option<egui::Rect>,
    /// 编排区选中的片段（多选）；空 = 只有 `refs.editor_clip`（当前编辑片段）。
    pub clip_selection: BTreeSet<core::ClipRef>,
    /// Shift+拖空白处框选中的屏幕矩形（起点、当前点）。
    pub clip_marquee: Option<(egui::Pos2, egui::Pos2)>,
    /// 框选手势开始时的基准选区：Ctrl+Shift 是并集，普通框选是空集。
    pub clip_marquee_base: BTreeSet<core::ClipRef>,
    /// 选区被显式清空（框选没碰到任何片段 / 刚删完）：
    /// 此时 `selected_clip_refs()` **不能**回退成当前编辑片段，否则 Delete 会删框外的主片段。
    pub clip_selection_cleared: bool,
    /// 标尺右键菜单打开的那一小节（0 起）。只在菜单打开期间有意义。
    pub tempo_menu_bar: Option<i64>,
    /// 创建模式：编排区空白单击加片段，卷帘里空白单击/拖动画音符。
    ///
    /// 一个开关管两个编辑区，和指针模式（选择/框选）互斥；创建与定位/选择分流，
    /// 不占双击或右键。视图状态，不进工程、不占撤销。
    pub clip_insert_mode: bool,
    /// 上一帧搜索框有没有焦点。
    ///
    /// 不能现问：egui 在 `begin_pass` 里就把 Esc 的焦点收走了，等到快捷键层
    /// 再看 `memory().focused()` 已经是 None——所以自己记一帧。
    pub browser_search_focused: bool,
    /// 已导入的音源登记表（配置目录里的 `instruments.json`）。
    pub instruments: storage::Registry,

    pub playing: bool,
    /// 挂音哨兵的计时起点（松手之后还在响的那一刻）。
    pub stuck_since: Option<f64>,
    pub playhead: f32, // 单位：小节（0..bars）
    pub loop_on: bool,
    pub metro_on: bool,

    pub status_hint: String,
    /// 本帧的提示是「拒绝/失败」这类话：拖动反馈不许把它盖掉。
    /// 每帧开头清一次（见 `App::tick`），所以它只保护被拒绝的那一帧。
    hint_locked: bool,
    pub pressed_key: Option<(u8, f64)>,
    pub midi: MidiState,
    pub midi_popup: bool,
    pub midi_popup_pos: egui::Pos2,
    /// 左下角齿轮打开的设置面板。
    pub settings_open: bool,
    /// 应用级设置（输出设备 / 缓冲 / 主输出 / 限幅），存在配置目录里。
    pub settings: SettingsController,
    /// 最近一次枚举到的输出设备，设置面板直接用。
    pub out_devices: Vec<OutputDeviceInfo>,
    /// 录音输入设备；首次打开设置/开始录音时枚举，避免启动时碰声卡。
    pub in_devices: Vec<InputDeviceInfo>,
    in_devices_loaded: bool,
    /// 设置面板里设备列表的滚动偏移（设备多到放不下时用滚轮）。
    pub settings_scroll: f32,
    /// 设置面板里 MIDI 设备列表的滚动偏移（同上，上限 4 行）。
    pub settings_midi_scroll: f32,
    /// 顶栏 BPM 的内联编辑器。
    pub value_edit: Option<ValueEdit>,
    /// 调性下拉的锚点矩形（`None` = 没打开）。
    pub key_popup: Option<egui::Rect>,
    /// 拍号弹层的锚点矩形；`time_sig_text` 是分子输入框的草稿。
    pub time_sig_popup: Option<egui::Rect>,
    /// 弹层编辑的变化点。tick 0 = 顶栏的起始拍号。
    pub time_sig_tick: Tick,
    pub time_sig_text: String,
    /// 只在打开弹层的第一帧全选原分子，随后把选区控制权还给用户。
    time_sig_select_all: bool,
    /// 录音期间改了工程结构：UI 已经是新样子，音频引擎还停在旧快照上。
    pub audio_stale: bool,
    /// 本帧有待重建的音频（同一帧多次结构编辑只重建一次，帧末执行）。
    audio_pending_rebuild: bool,
    /// 当前用户手势的事务句柄。`None` = 没有手势在跑。
    /// 只有它匹配 Session 里那次事务时，控件的写入才会生效。
    gesture_txn: Option<Txn>,
    /// 当前手势属于哪一类：结构类提交/取消要重建，实时类只把参数推回引擎，
    /// 标记类什么也不用做。`None` = 没有用户手势在跑（录音事务不算手势）。
    gesture_kind: Option<GestureKind>,
    /// 这次手势是哪个控件开的（egui `Id`）。推子/滑杆用它判断「主键还按着，
    /// 我就还在被拖」——egui 在任何按键松手时都会清 `dragged`，只靠 `Response` 认不出。
    gesture_owner: Option<egui::Id>,
    /// 录音事务的句柄。录音和手势各自持有自己的句柄，谁也写不进对方那段。
    record_txn: Option<Txn>,
    /// 正在进行的一整段音频录音（MIDI 录音不走这里）。
    pub audio_recording: Option<AudioRecording>,
    /// 上次发给窗口的标题。`send_viewport_cmd` 本身会请求重绘，
    /// 每帧无条件发就等于让界面永不停帧，所以只在标题真的变了才发。
    pub window_title_sent: Option<String>,

    /// 实时演奏落点与各输入源当前按住的键。
    pub live: Option<LiveSender>,
    pub held_notes: HashSet<u8>,
    pub mouse_notes: HashSet<u8>,
    /// 电脑键盘：物理键 → 正在响的音符。
    ///
    /// **必须按物理键记**，不能按「当前八度算出来的音符」记：按着 A 的时候按 X
    /// 换八度，松键时若用新八度重算就会得到另一个音，从表里移不掉，那个音永远
    /// 收不到 Note Off——「一边弹一边爬八度」最典型的挂音就是这么来的。
    pub pc_notes: PcKeys,
    pub midi_notes: HashSet<u8>,
    /// 电脑键盘演奏开关。默认关闭，避免编曲时和快捷键/文字输入抢键。
    pub computer_keyboard: bool,
    pub octave: i32,
    pub note_velocity: u8,

    /// 录音：目标轨由 `Track::armed` 决定（工程数据是唯一事实，见 `armed_track_id`）。
    pub recording: bool,
    pub record_start: Tick,
    pub recorded_events: Vec<RecordedEvent>,
    /// MIDI 补录开始时的原片段。预览和停止都以它为底合并，不能丢旧音符。
    pub record_base_clip: Option<core::Clip>,
    /// 这一段录音里有多少事件**没进录音**。三类来源集中在这个小结构里，
    /// 不在 App 上摊开四五个计数（见 [`RecordDrops`]）。
    pub record_drops: RecordDrops,
    /// 录音时先放进工程里的临时 clip；不重建引擎，所以它不会回放，
    /// 只用于编排区/钢琴卷帘实时显示。停止时原地收尾，不重复创建。
    /// 引用存在 `refs.record_clip`。

    /// 工程、撤销栈、保存点全是它的。UI 只通过 `project()` 读、
    /// 通过 `Session::apply` 写（过渡期还有 `project_mut`，C 阶段收口）。
    pub session: Session,
    /// 卷帘里选中的音符（片段内下标，升序）。多选是常态：画鼓、改和弦力度、
    /// 整段挪动都要一次动一批，所以从一开始就用集合而不是 `Option<usize>`。
    pub selected_notes: BTreeSet<usize>,
    /// 上一次在卷帘空白处的单击（屏幕坐标 + 时刻），双击建音符用它。
    ///
    /// egui 自己的双击窗口 0.3 s 比 Windows 默认还快，慢一点的双击会被拆成
    /// 两次单击（段落/和弦改名踩过同样的坑，见 `marker_click`）。所以这里
    /// 自己记一份，窗口用 [`MARKER_DOUBLE_CLICK_WINDOW`]。
    pub note_click: Option<(egui::Pos2, f64)>,
    /// 上一次在编排区空白轨道上的单击（屏幕坐标 + 时刻）：双击建空白片段。
    /// 和 `note_click` 同一套窗口/容差，理由也一样。
    pub lane_click: Option<(egui::Pos2, f64)>,
    pub note_drag: Option<NoteDrag>,
    pub note_draw: Option<NoteDraw>,
    pub note_marquee: Option<NoteMarquee>,
    pub clip_drag: Option<ClipDrag>,
    /// 正在拖轨道头重排顺序（拖动中只画插入线，松手才改工程）。
    pub track_drag: Option<TrackDrag>,
    pub loop_drag: Option<LoopDrag>,
    pub clip_clipboard: Option<core::Clip>,
    /// 音符剪贴板。和 `clip_clipboard` 互斥：同一时刻只有一个剪贴板，
    /// 否则 Ctrl+V 该粘谁全靠猜。
    pub note_clipboard: Vec<core::Note>,
    /// 编辑时是否吸到网格；网格档位独立保存，关闭后再开不会丢。
    pub snap_enabled: bool,
    pub snap_beats: f32,
    /// 录音停止/预览时把音符量化到吸附网格。播放菜单里的开关，默认关
    /// （不改动用户实际弹出来的东西，想要对齐才自己打开）。
    pub record_quantize: bool,

    /// 重建音频引擎需要保留的配置/音色路径。
    pub audio_options: EngineOptions,
    monitor_track: Option<TrackId>,
    /// 电平表显示值（峰值保持 + 回落都在 UI 侧算）。
    pub meters: Meters,
}

/// 「导出音频…」弹窗里选的选项。只存在 UI 里：不写工程、不占撤销。
#[derive(Clone, Debug, PartialEq)]
pub struct ExportDialog {
    pub range: ExportRange,
    pub sample_rate: u32,
    pub encoding: WavEncoding,
    /// 输出格式：WAV 直接写；MP3 走程序内的 LAME。
    pub format: crate::export_job::AudioFormat,
    /// 分轨导出：混音 + 每轨一个文件（只支持 WAV）。
    pub stems: bool,
    /// 输出文件名（不带扩展名）。为空时用工程名。
    pub file_name: String,
    /// 输出目录。`None` = 工程目录（没有再退回默认目录）。
    pub folder: Option<PathBuf>,
    /// 收尾余量（秒）：给最后一段音符的释放尾巴留时间。
    pub tail_seconds: f32,
}

impl ExportDialog {
    /// 采样率候选。48 kHz 是默认——和工程内部/录音保持同一档。
    pub const SAMPLE_RATES: [u32; 3] = [44_100, 48_000, 96_000];
    /// 收尾余量候选（秒）。
    pub const TAILS: [f32; 4] = [0.0, 0.5, 1.0, 2.0];

    fn new(sample_rate: u32) -> Self {
        Self {
            range: ExportRange::Project,
            sample_rate,
            encoding: WavEncoding::Pcm24,
            format: crate::export_job::AudioFormat::Wav,
            stems: false,
            file_name: String::new(),
            folder: None,
            tail_seconds: 2.0,
        }
    }

    /// 用上次导出的设置开头；采样率跟当前引擎走。
    fn from_prefs(engine_rate: u32, bits: u16, format: &str, stems: bool, tail: f32) -> Self {
        let mut dialog = Self::new(engine_rate);
        dialog.encoding = match bits {
            16 => WavEncoding::Pcm16,
            32 => WavEncoding::Float32,
            _ => WavEncoding::Pcm24,
        };
        dialog.format = match format {
            "mp3" => crate::export_job::AudioFormat::Mp3,
            _ => crate::export_job::AudioFormat::Wav,
        };
        dialog.stems = stems;
        dialog.tail_seconds = tail;
        dialog
    }
}

/// 文件名里不能出现的字符统一换成 `_`。
fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.').to_owned();
    if trimmed.is_empty() {
        "未命名工程".to_owned()
    } else {
        trimmed
    }
}

/// 导出目标是否已经存在。分轨看 `00_Mix.wav`——它就是「这个目录被导出过」的标志。
fn target_exists(dialog: &ExportDialog, target: &Path) -> bool {
    if dialog.stems {
        target.join("00_Mix.wav").exists()
    } else {
        target.exists()
    }
}

/// 点「导出」时目标已存在：这次导出想写哪、用户还没决定覆盖还是另存。
#[derive(Clone, Debug, PartialEq)]
pub struct ExportConfirm {
    pub dialog: ExportDialog,
    pub target: PathBuf,
}

/// 目标已存在就加 `-001`、`-002`……（最多找到 999，之后照旧覆盖）。
fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_default();
    for index in 1..1000 {
        let candidate = if extension.is_empty() {
            path.with_file_name(format!("{stem}-{index:03}"))
        } else {
            path.with_file_name(format!("{stem}-{index:03}.{extension}"))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    path
}

/// 手势收尾时音频侧该做多大的动作。
///
/// 这个分类**只对手势**成立：一次性编辑由 `ChangeSet` 决定（见
/// `audio_controller::plan`），拖动没有 `ChangeSet` 可看，只能由发起方声明。
/// 声明错了的代价是「什么都没改也要重装全部采样器」，所以宁可就低不就高。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureKind {
    /// 改了结构（片段/音符位置）：要重建引擎。
    Structure,
    /// 只动实时参数（推子、声像、循环括号）：把参数推回引擎就够，别重载采样器。
    Realtime,
    /// 音频侧完全不用动（段落/和弦标记：只影响显示和存盘）。
    ProjectOnly,
}

/// 电平表的显示状态。音频线程只发布峰值，时间常数全在这里。
#[derive(Default)]
pub struct Meters {
    pub master_l: f32,
    pub master_r: f32,
    pub tracks: Vec<TrackMeter>,
    /// 主输出过载（峰值 > 0 dBFS，设备端会被钳成方波）。
    pub clip: bool,
    clip_until: f64,
    last: f64,
}

#[derive(Clone, Copy, Default)]
pub struct TrackMeter {
    pub level: f32,
    pub clip: bool,
    clip_until: f64,
}

/// 回落的指数时间常数（秒）：约 120ms 掉到 37%，看着是"跟手地掉下去"。
///
/// 之前用的是"峰值保持 0.9s + 匀速回落"，结果峰值一旦单调下降，
/// 条子先僵一秒再掉一格——看着像一秒才刷新一次，其实是弹道太钝。
const METER_RELEASE: f32 = 0.12;

/// 过载灯锁存的时长（秒）。瞬态削顶只有一帧，不锁存根本看不见。
const CLIP_HOLD: f64 = 1.2;

/// 上一次记进轨迹日志的声部数（只在变化时写，避免刷满日志）。
static LAST_TRACED_VOICES: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(u32::MAX);

/// 段落/和弦上判定「双击」的时间窗口（秒）。
///
/// egui 的 `MAX_DOUBLE_CLICK_DELAY` 是 0.3 s，比 Windows 默认的双击速度
/// （500 ms 上下）还快；细一点的双击会被拆成两次单击，用户看到的就是
/// 「双击改名没反应，右键改名好使」。这里放宽到 0.6 s。
pub const MARKER_DOUBLE_CLICK_WINDOW: f64 = 0.6;

/// 卷帘「双击建音符」的两下允许偏多少像素（屏幕坐标）。
///
/// Windows 默认的双击判定框是 4px 见方；手在触摸板上第二下抖一点很常见，
/// 给到 6px。超过这个距离就是两次独立的单击（第一下取消选中），不能建音符。
pub const NOTE_DOUBLE_CLICK_SLOP: f32 = 6.0;

impl Meters {
    /// 读一次音频线程的峰值并推进显示值。返回 true = 还在动，需要继续排帧。
    fn update(&mut self, audio: Option<&AudioController>, now: f64) -> bool {
        let dt = if self.last > 0.0 {
            ((now - self.last) as f32).clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.last = now;
        let (pl, pr) = audio
            .map(|audio| audio.engine.master_peaks())
            .unwrap_or((0.0, 0.0));
        let mut busy = false;
        self.clip = step_clip(&mut self.clip_until, now, pl.max(pr));
        busy |= self.clip;
        busy |= step_meter(&mut self.master_l, pl, dt);
        busy |= step_meter(&mut self.master_r, pr, dt);
        let count = audio
            .map(|audio| audio.snapshot().tracks.len())
            .unwrap_or(0);
        self.tracks.resize(count, TrackMeter::default());
        self.tracks.truncate(count);
        for (index, meter) in self.tracks.iter_mut().enumerate() {
            let peak = audio
                .map(|audio| audio.engine.track_peak(index))
                .unwrap_or(0.0);
            meter.clip = step_clip(&mut meter.clip_until, now, peak);
            busy |= meter.clip;
            busy |= step_meter(&mut meter.level, peak, dt);
        }
        busy
    }

    /// 轨道头的显示值。
    pub fn track_level(&self, index: usize) -> f32 {
        self.tracks
            .get(index)
            .map(|meter| meter.level)
            .unwrap_or(0.0)
    }

    /// 这条轨刚才有没有削顶。
    pub fn track_clipped(&self, index: usize) -> bool {
        self.tracks.get(index).is_some_and(|meter| meter.clip)
    }

    /// 轨道重排：电平表跟着换位置。
    ///
    /// `tracks` 和工程里的轨道按同一个下标对齐（`update` 每帧按快照长度对齐），
    /// 所以重排必须用同一个置换，否则重排后的那一两帧里电平条会挂到邻居身上。
    pub fn reorder(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tracks.len() {
            return;
        }
        let meter = self.tracks.remove(from);
        let to = to.min(self.tracks.len());
        self.tracks.insert(to, meter);
    }
}

/// 过载锁存：峰值超过 0 dBFS 就点亮，并保持 [`CLIP_HOLD`] 秒。
///
/// 削顶经常只有一两个样本，不锁存的话灯根本来不及看见。
/// 返回灯现在是不是亮的。
fn step_clip(until: &mut f64, now: f64, peak: f32) -> bool {
    if peak.is_finite() && peak > 1.0 {
        *until = now + CLIP_HOLD;
    }
    now < *until
}

/// 单条电平的弹道：起音立刻跟满（不漏瞬态），回落用指数。
fn step_meter(level: &mut f32, peak: f32, dt: f32) -> bool {
    let peak = if peak.is_finite() { peak } else { 0.0 };
    if peak >= *level {
        *level = peak;
    } else if dt > 0.0 {
        *level += (peak - *level) * (1.0 - (-dt / METER_RELEASE).exp());
    }
    // 低于显示下限（-48 dB ≈ 0.004）直接归零：条子已经看不见了，
    // 再挂着一个正数只会让 request_repaint_after 无限排下去。
    if *level < widgets::METER_FLOOR {
        *level = 0.0;
    }
    *level > 0.0
}

/// 构造参数：正式启动和测试台只差这几项。
///
/// 测试台要一个**纯内存**的 App——不读配置目录、不写音源注册表、不开声卡。
/// 三者都在 `App::create` 里，靠这个结构体分流，免得两套构造各走各的。
#[derive(Clone, Copy)]
struct Boot {
    /// 读 `instruments.json` / `settings.json`（正式启动要，测试不要）。
    disk: bool,
    /// 打开声卡（测试不要：并行跑的测试会抢设备）。
    audio: bool,
    /// 启动工程用 4 轨 demo。只有测试台要它铺满编排区/卷帘；
    /// 正式启动是空工程，和「文件 → 新建」一致。
    demo: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        Self::create(
            cc.egui_ctx.clone(),
            Boot {
                disk: true,
                audio: true,
                demo: false,
            },
        )
    }

    /// 测试台用：不碰磁盘、不开声卡，用 demo 工程铺满布局。
    #[cfg(test)]
    pub(crate) fn for_test(ctx: egui::Context) -> Self {
        theme::install(&ctx);
        Self::create(
            ctx,
            Boot {
                disk: false,
                audio: false,
                demo: true,
            },
        )
    }

    fn create(ctx: egui::Context, boot: Boot) -> Self {
        trace::trace("app: start（MOTIFLOW_UI_TRACE 已生效）");
        let mut instruments = if boot.disk {
            // 崩溃/强退留下的未命名工程 staging 目录不会自己消失。
            let _ = storage::cleanup_old_staging(std::time::Duration::from_secs(7 * 24 * 3600));
            storage::Registry::load()
        } else {
            storage::Registry::default()
        };
        if boot.disk {
            // 首次启动把随程序自带的 pad 登记进来；以后自带的音源都加到这个列表。
            // +6 dB 是它的出厂校准（warm_pad 比内置音源低 4~5 dB，实测过）。
            if instruments.seed(&[(crate::demo::default_pad_sfz_path(), 6.0)]) {
                let _ = instruments.save();
            }
        }
        let pad_sfz = crate::demo::default_pad_sfz_path();
        // 正式启动不装 demo：空工程 + 一条待挂音源的轨道，和「文件 → 新建」一致。
        // 测试台保留 demo，让编排区/卷帘/检查器都有真实内容可断言。
        let project = if boot.demo {
            let sfz_available = boot.disk && pad_sfz.is_file();
            data::demo_project(sfz_available.then_some(pad_sfz.as_path()))
        } else {
            data::new_project()
        };
        let session = Session::new(project.clone());
        let loop_on = project.is_looping();

        // 设置从配置目录读。输出设备存名字，启动时按名字找回下标：
        // 设备列表的顺序在插拔/换驱动后会变，存下标下次可能开到另一个设备。
        let settings = if boot.disk {
            SettingsController::load()
        } else {
            SettingsController::defaults()
        };
        let out_devices = Engine::output_devices().unwrap_or_default();
        let resolved = settings
            .device()
            .and_then(|wanted| out_devices.iter().find(|device| device.name == wanted));
        let missing_device = settings
            .device()
            .filter(|_| resolved.is_none())
            .map(str::to_owned);
        let audio_options = EngineOptions {
            device_index: resolved.map(|device| device.index),
            // 采样率也跟设置：`None` = 让设备自己挑。
            sample_rate: settings.sample_rate(),
            buffer_size: settings.buffer_size(),
            project_dir: None,
        };
        // 启动也不能同步加载：大 SFZ 在 App::new 里卡住同样会表现为窗口假死。
        let audio: Option<AudioController> = None;
        let live = None;
        // 未命名工程的状态放在本次会话的 staging 目录；同一个 UI 会话里音频宿主
        // 崩溃重启也用它，自动保存的插件状态不会因为重启换了一个 pid 就找不到。
        let audio_staging_id = fresh_staging_id();
        let audio_state_dirs = audio_state_dirs_for(None, &audio_staging_id);
        let repaint: Arc<dyn Fn() + Send + Sync> = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let (audio_loader, loader_error) = if boot.audio {
            match AudioLoader::new({
                let repaint = Arc::clone(&repaint);
                move || repaint()
            }) {
                Ok(loader) => (Some(loader), None),
                Err(err) => (None, Some(err)),
            }
        } else {
            (None, None)
        };
        let audio_error = if boot.audio {
            loader_error
        } else {
            Some("测试环境：不接声卡".to_owned())
        };
        let midi = MidiState::new(LiveRelay::new(live.clone()), {
            let repaint = Arc::clone(&repaint);
            move || repaint()
        });
        // 默认选中带音源的那条轨（demo 里是 Pad）：一进来检查器就有东西可看、可弹。
        let selected_track = project
            .tracks
            .iter()
            .find(|track| track.instrument.is_loaded())
            .or_else(|| project.tracks.first())
            .map(|track| track.id);
        let monitor_track = selected_track;
        if let Some(audio) = &audio {
            audio.engine.set_monitor_track(monitor_track);
        }
        // 没有片段（空工程）就不展开卷帘，等用户新建/录第一块再打开。
        let editor_open = project.tracks.iter().any(|track| !track.clips.is_empty());

        // 跨帧引用一次性立起来：选中轨 + 编辑目标（demo 的第 3 轨第 1 块）。
        let mut refs =
            EditorRefs::with_editor_clip(project.clip_ref(2, 0).or_else(|| project.clip_ref(0, 0)));
        refs.selected_track = selected_track;
        refs.refresh(&project);

        let mut status_hint = match (&audio_error, boot.audio) {
            (Some(err), _) => format!("音频未启动：{err}"),
            (None, true) => "正在后台加载音频与音源…".to_owned(),
            (None, false) => "音频未就绪".to_owned(),
        };
        // 没挂音源的轨道照常显示，但不会出声：启动时直接把下一步告诉用户。
        let unloaded = project
            .tracks
            .iter()
            .filter(|track| !track.instrument.is_loaded())
            .count();
        if unloaded > 0 && !boot.audio {
            status_hint = if instruments.is_empty() {
                format!(
                    "{unloaded} 轨没有音源 · 文件 → 导入音源…（找不到 warm_pad：{}）",
                    pad_sfz.display()
                )
            } else {
                format!("{unloaded} 轨没有音源 · 在浏览器里双击一个已导入音色挂上")
            };
        }
        if let Some(name) = &missing_device {
            status_hint = format!("{status_hint} · 找不到上次的输出设备「{name}」，已用系统默认");
        }

        let mut app = Self {
            session,
            audio,
            audio_error,
            audio_state_dirs,
            carried_plugin_states: Vec::new(),
            audio_staging_id,
            audio_state_save_pending: false,
            audio_state_save_pending_txn: None,
            audio_state_save_pending_dirs: None,
            plugin_state_dirty: false,
            plugin_state_issues: Vec::new(),
            plugin_state_badges: HashMap::new(),
            open_vst3_tracks: HashSet::new(),
            plugin_state_close_prompt: false,
            repaint,
            audio_loader,
            audio_next_generation: 0,
            audio_pending_job: None,
            audio_in_flight: None,
            audio_resume: ResumeIntent::default(),
            audio_closing: false,
            host_crash_streak: 0,
            last_host_crash: None,
            audio_safe_mode: false,
            project_path: None,
            menu_open: None,
            track_heads: Vec::new(),
            waveform_zooms: HashMap::new(),
            section_rects: Vec::new(),
            chord_rects: Vec::new(),
            arrange_lane: None,
            recent: if boot.disk {
                storage::load_recent()
            } else {
                Vec::new()
            },
            pending: None,
            save_then: None,
            allow_close: false,
            export_dialog: None,
            export_confirm: None,
            last_export_path: None,
            export_job: None,
            close_now: false,
            inline_edit: None,
            marker_drag: None,
            marker_click: None,
            tempo_seg_click: None,
            // 编排区默认只铺段落轨；速度/和弦轨道按需从「视图」菜单打勾打开。
            show_tempo_lane: false,
            show_section_lane: true,
            show_chord_lane: false,
            tempo_selected: None,
            marker_press: None,
            bar_w: 88.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            sidebar_open: true,
            inspector_open: true,
            browser_scroll: 0.0,
            gain_drag: None,
            sidebar_w: theme::SIDEBAR_W,
            inspector_w: theme::INSPECTOR_W,
            editor_open,
            editor_h: theme::EDITOR_H,
            editor_zoom_x: 30.0,
            editor_zoom_y: 10.0,
            refs,
            editor_scroll_x: 0.0,
            editor_pitch_offset: 0.0,
            editor_pitch_anchor: 48,
            editor_pitch_anchor_clip: None,
            expression_lanes: BTreeSet::from([ExpressionLane::Velocity, ExpressionLane::Sustain]),
            lane_heights: [ExpressionLane::DEFAULT_HEIGHT; ExpressionLane::COUNT],
            lane_selection: BTreeSet::new(),
            lane_selection_lane: None,
            lane_drag: None,
            lane_marquee: None,
            lane_resize: None,
            lane_value_edit: None,
            automation_open: BTreeSet::new(),
            automation_drag: None,
            tempo_drag: None,
            automation_click: None,
            selected_browser: None,
            instruments,
            playing: false,
            stuck_since: None,
            playhead: 0.0,
            loop_on,
            metro_on: false,
            recording: false,
            record_drops: RecordDrops::default(),
            status_hint,
            hint_locked: false,
            pressed_key: None,
            midi,
            midi_popup: false,
            midi_popup_pos: egui::Pos2::ZERO,
            settings_open: false,
            settings,
            out_devices,
            in_devices: Vec::new(),
            in_devices_loaded: false,
            settings_scroll: 0.0,
            settings_midi_scroll: 0.0,
            value_edit: None,
            key_popup: None,
            time_sig_popup: None,
            time_sig_tick: Tick::ZERO,
            time_sig_text: String::new(),
            time_sig_select_all: false,
            audio_stale: false,
            audio_pending_rebuild: false,
            gesture_txn: None,
            gesture_kind: None,
            gesture_owner: None,
            record_txn: None,
            audio_recording: None,
            window_title_sent: None,
            live,
            held_notes: HashSet::new(),
            mouse_notes: HashSet::new(),
            pc_notes: PcKeys::default(),
            midi_notes: HashSet::new(),
            computer_keyboard: false,
            octave: 4,
            note_velocity: 100,
            record_start: Tick::ZERO,
            recorded_events: Vec::new(),
            record_base_clip: None,
            browser_query: String::new(),
            browser_recent_only: false,
            focus_browser_search: false,
            browser_search_focused: false,
            browser_drag: None,
            instrument_slot: None,
            clip_selection: BTreeSet::new(),
            clip_marquee: None,
            clip_marquee_base: BTreeSet::new(),
            clip_selection_cleared: false,
            tempo_menu_bar: None,
            clip_insert_mode: false,
            audio_enabled: boot.audio,
            settings_persist: boot.disk,
            registry_persist: boot.disk,
            selected_notes: BTreeSet::new(),
            note_click: None,
            lane_click: None,
            note_drag: None,
            note_draw: None,
            note_marquee: None,
            clip_drag: None,
            track_drag: None,
            loop_drag: None,
            clip_clipboard: None,
            note_clipboard: Vec::new(),
            snap_enabled: true,
            snap_beats: 0.25,
            record_quantize: false,
            audio_options,
            monitor_track,
            meters: Meters::default(),
        };
        if boot.audio && app.audio_loader.is_some() {
            app.restart_audio_with(AudioOperation::Startup {
                allow_rate_fallback: true,
                missing_device,
                used_default_rate: false,
            });
        }
        app
    }

    fn tick(&mut self, ctx: &egui::Context) {
        // 上一帧的「拒绝提示」只保护它自己那一帧。
        self.hint_locked = false;
        // 大 SFZ 在后台 worker 加载；这里只接收已经完成的拥有权，不做 I/O。
        self.poll_audio_loader();
        // 插件状态保存/恢复是宿主异步上报的，不阻塞保存动作。
        self.pump_audio_state_reports();
        // 导出也在后台线程；这里只读进度/结果，不阻塞帧循环。
        self.poll_export(ctx);
        // 流错误回调只负责唤醒；停止、清音和设备恢复都在 UI/控制线程执行。
        self.poll_stream_error();
        // 播放头归音频线程所有；UI 只读原子量，绝不再用 stable_dt 推进。
        if let Some(audio) = &self.audio {
            self.playing = audio.engine.is_playing();
            let tick = audio.engine.position();
            self.playhead = data::tick_to_bars(self.project(), tick);
            // 验收用：声部数只在变化时记一行，用来判断「没声音」到底是引擎没发声，
            // 还是引擎在发声而耳朵听不到（设备/路由问题）。
            let voices = audio.engine.active_voices();
            if voices != LAST_TRACED_VOICES.swap(voices, std::sync::atomic::Ordering::Relaxed) {
                trace::trace(format!("voices={voices}"));
            }
            if self.playing {
                ctx.request_repaint();
            }
        }

        // 电平表：音频线程只给峰值，这里推进起音/回落。归零后就不再排帧，
        // 空闲时仍然一帧不画。
        let now = ctx.input(|i| i.time);
        if self.meters.update(self.audio.as_ref(), now) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.sync_monitor_track();
        self.handle_clip_shortcuts(ctx);
        self.handle_instrument_drop(ctx);
        if self.computer_keyboard {
            self.handle_computer_keyboard(ctx);
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.release_mouse_notes();
        }
        // 电脑/鼠标按住时失焦要收音；MIDI 是外部设备，失焦后仍允许继续演奏，
        // 由键盘自己发 Note Off。
        if !ctx.input(|i| i.focused) && (!self.mouse_notes.is_empty() || !self.pc_notes.is_empty())
        {
            self.panic_live_notes();
        }
        let midi_events = self.midi.poll();
        if !midi_events.is_empty() {
            let now = ctx.input(|i| i.time);
            for monitor in midi_events {
                if monitor.on {
                    self.midi_notes.insert(monitor.key);
                    self.held_notes.insert(monitor.key);
                    self.pressed_key = Some((monitor.key, now));
                    self.status_hint = format!(
                        "MIDI 按下 {} · 力度 {} · {} 个声部",
                        note_name(monitor.key),
                        monitor.velocity,
                        self.audio
                            .as_ref()
                            .map(|audio| audio.engine.active_voices())
                            .unwrap_or(0)
                    );
                } else {
                    self.midi_notes.remove(&monitor.key);
                    self.held_notes.remove(&monitor.key);
                }
            }
            ctx.request_repaint();
        }
        // 设备断开后再也收不到 key-up，挂着的 MIDI 音会永远留在 held_notes 里，
        // 界面就会一直保持"有音按住"的状态。这里主动收掉，并让音频侧一起清音。
        if !self.midi.is_connected() && !self.midi_notes.is_empty() {
            self.panic_live_notes();
            self.status_hint = "MIDI 已断开，挂起的音符已释放".to_owned();
        }
        self.watch_stuck_notes(ctx);
        self.drain_recorded_events();
        if self.recording {
            self.update_recording_clip();
        }

        if self.held_notes.is_empty()
            && let Some((_, t)) = self.pressed_key
        {
            let elapsed = ctx.input(|i| i.time) - t;
            if elapsed > 0.18 {
                self.pressed_key = None;
                ctx.request_repaint();
            } else {
                // 到点还要把按下高亮收起来，排一次就够——不能挂在这里每帧轮询。
                ctx.request_repaint_after(Duration::from_secs_f32((0.18 - elapsed) as f32));
            }
        }
        // 按住音只在高亮上体现，松键时 MIDI/鼠标事件本身会请求重绘，
        // 所以这里不需要任何周期性重绘。
        if self.recording {
            ctx.request_repaint();
        }
        // 空闲时故意不排任何重绘：MIDI 热插拔由 midi.rs 的扫描线程在
        // 设备真的变化时唤醒 UI，播放/录音各自在自己开始的时候请求重绘。
        // 早先这里每 500ms request_repaint_after 轮询热插拔，代价是
        // 空闲也一直 1~2% CPU——2 fps 的全量重绘并不便宜。
    }

    fn sync_monitor_track(&mut self) {
        // 录音时监听必须锁定在 armed 轨，点其它轨不能把输入带走。
        let id = if self.recording {
            self.armed_track_id()
        } else {
            self.selected_track_id()
        };
        if id != self.monitor_track {
            // 切轨/换监听前把正在按住的实时音在旧轨上松掉，否则旧轨会挂音。
            // 这里不能依赖普通 FIFO：MIDI/CC 风暴塞满队列时，逐键 Note Off 会被丢弃。
            // 引擎的按轨 128 键位图独立于事件队列，且只释放指定实时键。
            if let Some(old) = self.monitor_track {
                for key in &self.held_notes {
                    let released = self
                        .audio
                        .as_ref()
                        .is_some_and(|audio| audio.engine.release_live_note(old, *key));
                    if !released && let Some(live) = &self.live {
                        // 引擎已不存在时保留旧兜底；正常切轨必须走上面的可靠位图。
                        live.note_off(Some(old), *key);
                    }
                }
            }
            // 保留 mouse_notes：鼠标仍按着时下一帧不能重新触发 Note On。
            // 电脑键盘/MIDI 的 key-up 可能已经丢失，清掉它们的物理状态。
            self.pc_notes.clear();
            self.midi_notes.clear();
            self.held_notes.clear();
            self.pressed_key = None;
            self.monitor_track = id;
            if let Some(audio) = &self.audio {
                audio.engine.set_monitor_track(id);
            }
        }
    }

    /// 浏览器里的音源拖到轨头 / 检查器音色行上松手 → 装到那条轨。
    ///
    /// 在 `tick` 里做，用的还是**上一帧**记下的矩形：那一帧画完就没动过，
    /// 放在画之前处理，就不用管「谁先画」这种顺序问题。
    fn handle_instrument_drop(&mut self, ctx: &egui::Context) {
        let Some(path) = self.browser_drag.clone() else {
            return;
        };
        // 窗口失焦就再也收不到 release：留着这条状态，之后随便点一下都会落点。
        if !ctx.input(|i| i.focused) {
            self.browser_drag = None;
            return;
        }
        // 只认主键松开。`any_released()` 连中键/右键都算，松一下中键就装上了。
        let released = ctx.input(|i| i.pointer.button_released(egui::PointerButton::Primary));
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        if let Some(pos) = pointer {
            let over = self
                .track_heads
                .iter()
                .position(|rect| rect.contains(pos))
                .or_else(|| {
                    // 检查器收起时 `instrument_slot` 已经是 None（每帧重记）；
                    // 这里再挡一道：收起状态下它不可能是落点。
                    self.instrument_slot
                        .filter(|rect| self.inspector_open && rect.contains(pos))
                        .and_then(|_| self.selected_track_index())
                });
            if let Some(index) = over {
                ctx.set_cursor_icon(egui::CursorIcon::Copy);
                if released {
                    self.drop_instrument(index, &path);
                }
            }
        }
        if released {
            self.browser_drag = None;
        }
    }

    fn handle_clip_shortcuts(&mut self, ctx: &egui::Context) {
        // 拖动中按 Esc / Ctrl+Z：取消这次拖动，回起点、不占历史。
        // 这一条必须排在最前面：拖动期间按撤销如果去动历史，工程会在拖动状态底下被换掉。
        if self.in_gesture()
            && ctx.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.modifiers.command && i.key_pressed(egui::Key::Z))
            })
        {
            self.cancel_gesture();
            self.drop_gesture_ui();
            self.status_hint = "已取消拖动".to_owned();
            ctx.request_repaint();
            return;
        }
        // 浏览器拖音源没有事务，所以不能像上面那样 `return`——但 Esc / Ctrl+Z/O/N
        // 也得先把这次拖动取消掉：否则松手会装到「刚换过去的」新工程上。
        if self.browser_drag.is_some()
            && ctx.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.modifiers.command
                        && (i.key_pressed(egui::Key::Z)
                            || i.key_pressed(egui::Key::O)
                            || i.key_pressed(egui::Key::N)))
            })
        {
            self.browser_drag = None;
            self.status_hint = "已取消拖动音源".to_owned();
            ctx.request_repaint();
        }
        // 导出是模态的：只响应 Esc，其它快捷键一律不穿透。
        // 覆盖确认在最上层，Esc 先关它，回到导出面板。
        if self.export_confirm.is_some() {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.cancel_export_confirm();
            }
            return;
        }
        if self.export_dialog.is_some() {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.export_dialog = None;
                self.status_hint = "已取消导出设置".to_owned();
            }
            return;
        }
        // 确认弹窗/内联输入打开时只响应 Esc，避免空格/Delete 等穿透到工程。
        if self.pending.is_some() || self.inline_edit.is_some() {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.pending = None;
                self.cancel_inline_edit();
            }
            return;
        }
        // 拖动期间只认 Esc/Ctrl+Z（上面那条已经处理掉），其余一次性命令一律不派发。
        // 底层 `Session::apply` 还会再拒一次（`EditError::Busy`），这里挡在前面是
        // 为了让命令根本没有开始执行——不会留下「改了一半」的中间状态。
        if self.in_gesture() {
            let touched = ctx.input(|i| {
                [
                    egui::Key::Delete,
                    egui::Key::Backspace,
                    egui::Key::R,
                    egui::Key::F2,
                    egui::Key::C,
                    egui::Key::V,
                    egui::Key::D,
                    egui::Key::E,
                    egui::Key::N,
                    egui::Key::O,
                    egui::Key::S,
                ]
                .iter()
                .any(|key| i.key_pressed(*key))
            });
            if touched {
                self.refuse("正在拖动，先松开鼠标再操作".to_owned());
            }
            return;
        }
        // 轨道重排**不开事务**（松手才改工程），所以 `in_gesture()` 是 false。
        // 但它照样是「手上有活」：这时候删轨/新建/打开会把拖动的前提换掉，
        // 松手就会按旧行号去挪一条已经换人的轨（review 2.3）。
        if self.track_drag.is_some() {
            let (cancel, touched) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::Escape)
                        || (i.modifiers.command && i.key_pressed(egui::Key::Z)),
                    [
                        egui::Key::Delete,
                        egui::Key::Backspace,
                        egui::Key::F2,
                        egui::Key::N,
                        egui::Key::O,
                        egui::Key::S,
                    ]
                    .iter()
                    .any(|key| i.key_pressed(*key)),
                )
            });
            if cancel {
                self.track_drag = None;
                self.status_hint = "已取消轨道拖动".to_owned();
                ctx.request_repaint();
            } else if touched {
                self.refuse("正在拖动轨道，先松开鼠标再操作".to_owned());
            }
            return;
        }
        if self.clip_insert_mode && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.clip_insert_mode = false;
            self.note_click = None;
            self.status_hint = "已退出创建模式".to_owned();
            ctx.request_repaint();
            return;
        }
        let (
            copy,
            paste,
            duplicate,
            split,
            undo,
            redo,
            cancel,
            play,
            record,
            delete,
            select_all,
            quantize,
            focus_search,
        ) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::C),
                i.modifiers.command && i.key_pressed(egui::Key::V),
                i.modifiers.command && i.key_pressed(egui::Key::D),
                i.modifiers.command && i.key_pressed(egui::Key::E),
                i.modifiers.command && i.key_pressed(egui::Key::Z),
                i.modifiers.command && i.key_pressed(egui::Key::Y),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Space),
                !i.modifiers.command
                    && !i.modifiers.ctrl
                    && !i.modifiers.alt
                    && i.key_pressed(egui::Key::R),
                i.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Delete | egui::Key::Backspace,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                }),
                i.modifiers.command && i.key_pressed(egui::Key::A),
                // 量化用**裸 Q**：Ctrl+Q 在几乎所有软件里都是「退出」，
                // 手会先于脑子按下去。Q 不在电脑键盘演奏的 A–; 范围里。
                !i.modifiers.command
                    && !i.modifiers.ctrl
                    && !i.modifiers.alt
                    && i.key_pressed(egui::Key::Q),
                i.modifiers.command && i.key_pressed(egui::Key::F),
            )
        });
        // 工程文件快捷键：保存 / 另存为 / 打开 / 新建。
        let (save, save_as, open, new) = ctx.input(|i| {
            (
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::S),
                i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::S),
                i.modifiers.command && i.key_pressed(egui::Key::O),
                i.modifiers.command && i.key_pressed(egui::Key::N),
            )
        });
        if !ctx.text_edit_focused() {
            if save_as {
                self.save_as_dialog();
            } else if save {
                self.save_project();
            }
            if open {
                self.open_dialog();
            }
            if new {
                self.new_project();
            }
        }
        if cancel {
            // 搜索框里的 Esc：先清关键词（TextEdit 自己会失焦，不用我们管）。
            // 用**上一帧**的焦点状态判断：egui 在 begin_pass 就把 Esc 的焦点收走了。
            if self.browser_search_focused {
                self.browser_query.clear();
            }
            self.midi_popup = false;
            self.settings_open = false;
            self.value_edit = None;
            self.key_popup = None;
            self.time_sig_popup = None;
            self.note_drag = None;
            self.note_draw = None;
            self.note_marquee = None;
            self.lane_drag = None;
            self.lane_marquee = None;
            self.lane_resize = None;
            self.lane_value_edit = None;
            self.automation_drag = None;
            self.automation_click = None;
            self.clip_marquee = None;
            self.clip_drag = None;
            self.track_drag = None;
            self.browser_drag = None;
            self.clear_note_selection();
            self.note_click = None;
            self.lane_click = None;
        }
        if play {
            self.toggle_play();
        }
        if record {
            self.toggle_recording();
        }
        if undo && !self.recording {
            self.undo();
        }
        if redo && !self.recording {
            self.redo();
        }
        // Delete 删除当前选中的片段；卷帘开着且有音符选中时交给卷帘处理，
        // 避免一次按键同时删掉音符和整个片段。
        if delete
            && !self.recording
            && !ctx.text_edit_focused()
            && !self.note_selected_in_editor()
            && !self.lane_selected_in_editor()
        {
            self.delete_selected_clips();
        }
        // F2 改选中轨道的名字（轨道菜单里也挂了同一个入口）。
        if !self.recording
            && !ctx.text_edit_focused()
            && ctx.input(|i| i.key_pressed(egui::Key::F2))
            && let Some(index) = self.selected_track_index()
        {
            self.begin_track_rename(index);
        }
        // Ctrl+C / Ctrl+V：卷帘里有选中音符时归音符，否则归片段。
        // 两个剪贴板互斥（复制时清掉另一个），所以粘贴只看哪个有货。
        if copy && !self.recording && !ctx.text_edit_focused() {
            if self.note_selected_in_editor() {
                self.copy_notes();
            } else if self.lane_selected_in_editor() {
                self.refuse("表情事件暂不支持复制；先取消车道选区".to_owned());
            } else {
                self.copy_clip();
            }
        }
        if paste && !self.recording && !ctx.text_edit_focused() {
            if self.note_clipboard.is_empty() {
                self.paste_clip();
            } else {
                self.paste_notes();
            }
        }
        if duplicate && !self.recording && !ctx.text_edit_focused() {
            self.duplicate_clip();
        }
        // Ctrl+E：在播放头处拆分当前片段（避开电脑键盘演奏的 A–; 与录音 R）。
        if split && !self.recording && !ctx.text_edit_focused() {
            self.split_editor_clip();
        }
        // Ctrl+A 全选音符 / Ctrl+Q 量化：和 Ctrl+C/V 同一套判据——
        // 卷帘开着（且没有文本焦点）才归音符，否则不动。
        if select_all && !self.recording && !ctx.text_edit_focused() {
            self.select_all_notes();
        }
        if quantize && !self.recording && !ctx.text_edit_focused() {
            self.quantize_selected_notes();
        }
        // Ctrl+F：打开侧栏并把焦点给搜索框（焦点要靠下一帧的侧栏去申请）。
        if focus_search && !ctx.text_edit_focused() {
            self.sidebar_open = true;
            self.focus_browser_search = true;
            self.status_hint = "搜索音源：名字或路径".to_owned();
        }
    }

    // ------------------------------------------------------- 音符选择 / 剪贴板

    /// 浏览器里命中当前搜索词的音源数（侧栏的「N」和测试共用）。
    pub fn browser_match_count(&self) -> usize {
        self.instruments
            .entries
            .iter()
            .filter(|entry| entry.matches_query(&self.browser_query))
            .count()
    }

    /// 测试台用：拿到「当前编辑片段里有多少个音符」。
    #[cfg(test)]
    pub(crate) fn editor_note_count_for_test(&self) -> usize {
        self.editor_note_count()
    }

    /// 当前编辑片段里的音符数（没有片段时为 0）。
    fn editor_note_count(&self) -> usize {
        self.project()
            .tracks
            .get(self.editor_index().0)
            .and_then(|track| track.clips.get(self.editor_index().1))
            .map_or(0, |clip| clip.notes.len())
    }

    /// 当前片段里仍然存在的选中音符下标（升序，越界的丢掉）。
    ///
    /// 下标是「片段内位置」，删/粘之后会整体平移，所以每次用之前都按当前
    /// 音符数过一遍，不假设集合里的值还有效。
    pub fn selected_note_indices(&self) -> Vec<usize> {
        let count = self.editor_note_count();
        self.selected_notes
            .iter()
            .copied()
            .filter(|index| *index < count)
            .collect()
    }

    pub fn clear_note_selection(&mut self) {
        self.selected_notes.clear();
    }

    /// 创建模式开关（工具栏「+」）。
    ///
    /// **一个开关管两个编辑区**：编排区空白单击加空白片段，卷帘里空白单击/拖动
    /// 画音符。关掉就是指针模式：两边的空白拖动都归框选，卷帘双击空白建音符。
    /// 视图状态：不占撤销、不改工程。
    pub fn toggle_create_mode(&mut self) {
        self.clip_insert_mode = !self.clip_insert_mode;
        // 刚点过空白就切模式时，别让上一次单击把光标下的第一下变成双击。
        self.note_click = None;
        self.lane_click = None;
        self.status_hint = if self.clip_insert_mode {
            "创建模式：编排区空白单击加片段，卷帘里空白单击/拖动画音符 · Esc 或再点「+」退出"
                .to_owned()
        } else {
            "指针模式：拖空白框选，卷帘双击空白建音符".to_owned()
        };
    }

    /// 单选一只：清掉其它，只留它。
    pub fn select_note(&mut self, index: usize) {
        self.clear_lane_selection();
        self.selected_notes.clear();
        self.selected_notes.insert(index);
    }

    /// Ctrl+点击音符：有就取消、没有就加进来。
    pub fn toggle_note_selection(&mut self, index: usize) {
        self.clear_lane_selection();
        if !self.selected_notes.remove(&index) {
            self.selected_notes.insert(index);
        }
    }

    pub fn note_is_selected(&self, index: usize) -> bool {
        self.selected_notes.contains(&index)
    }

    /// 卷帘开着、并且有音符选中时，Delete / Ctrl+C 归音符。
    ///
    /// 音符自己的复制/删除在卷帘里做；这里只是别让片段抢走键——
    /// 用户看着选中的音符按 Ctrl+C，结果复制了整个片段，是最容易出的事故。
    fn note_selected_in_editor(&self) -> bool {
        self.editor_open && !self.selected_note_indices().is_empty()
    }

    /// 复制选中的音符。返回是否真的复制了。
    ///
    /// 复制音符会把片段剪贴板清空：两个剪贴板同时有内容时，Ctrl+V 粘哪个
    /// 只能靠猜，不如让「最后一次复制」说了算。
    pub fn copy_notes(&mut self) -> bool {
        let (track_index, clip_index) = self.editor_index();
        let indices = self.selected_note_indices();
        if indices.is_empty() {
            self.status_hint = "没有选中音符".to_owned();
            return false;
        }
        let Some(clip) = self
            .project()
            .tracks
            .get(track_index)
            .and_then(|track| track.clips.get(clip_index))
        else {
            self.status_hint = "没有可复制的音符".to_owned();
            return false;
        };
        let notes: Vec<core::Note> = indices
            .iter()
            .filter_map(|index| clip.notes.get(*index).cloned())
            .collect();
        if notes.is_empty() {
            self.status_hint = "没有选中音符".to_owned();
            return false;
        }
        self.status_hint = format!("已复制 {} 个音符", notes.len());
        self.note_clipboard = notes;
        self.clip_clipboard = None;
        true
    }

    /// 磁铁只开关编辑吸附；档位由旁边的 1/16、1/8、1/4 控件独立调整。
    pub fn toggle_snap(&mut self) {
        self.snap_enabled = !self.snap_enabled;
        self.status_hint = format!(
            "吸附：{} · {}",
            if self.snap_enabled { "开" } else { "关" },
            data::snap_label(self.snap_beats)
        );
    }

    pub fn cycle_snap_grid(&mut self) {
        self.snap_beats = match self.snap_beats {
            value if value <= 0.25 => 0.5,
            value if value <= 0.5 => 1.0,
            _ => 0.25,
        };
        self.status_hint = format!(
            "吸附网格：{}{}",
            data::snap_label(self.snap_beats),
            if self.snap_enabled {
                ""
            } else {
                "（当前已关闭）"
            }
        );
    }

    /// 交互编辑使用的网格。关闭时返回 1 tick，保留精确落点；显式量化和
    /// 录音后量化是用户单独发出的命令，仍使用 `snap_beats`，不受这个开关影响。
    pub fn edit_snap_grid(&self) -> Tick {
        if self.snap_enabled {
            data::beats_to_ticks(self.snap_beats).max(Tick(1))
        } else {
            Tick(1)
        }
    }

    /// 把剪贴板里的音符粘到播放头位置（保持它们之间的相对间距）。
    ///
    /// 吸附开启时落点对齐到网格，和画音符是同一套规矩；超出片段右边界的位置钳在
    /// 最后一 tick，宁可挤在边上也不生成看不见的音符。
    pub fn paste_notes(&mut self) -> bool {
        if self.recording {
            self.status_hint = "录音中不能编辑音符".to_owned();
            return false;
        }
        if self.note_clipboard.is_empty() {
            self.status_hint = "剪贴板是空的".to_owned();
            return false;
        }
        let (track_index, clip_index) = self.editor_index();
        let playhead_ticks = data::bars_to_ticks(self.project(), self.playhead).0;
        let Some(clip) = self
            .project()
            .tracks
            .get(track_index)
            .and_then(|track| track.clips.get(clip_index))
        else {
            self.status_hint = "没有可粘贴到的片段".to_owned();
            return false;
        };
        let clip_len = clip.length.0.max(1);
        let clip_start = clip.start.0;
        let grid = self.edit_snap_grid();
        let anchor = motiflow_core::quantize::quantize_tick(
            Tick((playhead_ticks - clip_start).max(0)),
            grid,
        )
        .0;
        let base = self
            .note_clipboard
            .iter()
            .map(|note| note.at.0)
            .min()
            .unwrap_or(0);
        let pasted: Vec<core::Note> = self
            .note_clipboard
            .iter()
            .map(|note| {
                let mut copy = *note;
                copy.at = Tick((anchor + (note.at.0 - base)).clamp(0, (clip_len - 1).max(0)));
                copy
            })
            .collect();

        let Some(at) = self.project().clip_ref(track_index, clip_index) else {
            self.status_hint = "没有可粘贴到的片段".to_owned();
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::notes::insert_notes(project, at, &pasted)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            self.status_hint = "没有粘贴到新位置".to_owned();
            return false;
        }
        let range = commit.value;
        let count = range.len();
        self.selected_notes = range.collect();
        self.clear_lane_selection();
        self.after_edit(&commit.changes);
        self.status_hint = format!("已粘贴 {count} 个音符");
        true
    }

    /// 删除选中的音符，返回删掉几个。
    ///
    /// 不在这里重建音频：卷帘调它的时候正处在画帧中间，重建统一放到帧末。
    pub fn delete_selected_notes(&mut self) -> usize {
        let indices = self.selected_note_indices();
        if indices.is_empty() {
            return 0;
        }
        let Some(at) = self.refs.editor_clip else {
            return 0;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::notes::delete_notes(project, at, &indices)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return 0;
            }
        };
        // `apply` 保证失败时工程没动、也不会占历史，所以这里不需要再自己判一次。
        if !commit.changed {
            return 0;
        }
        let removed = commit.value;
        self.clear_note_selection();
        self.note_drag = None;
        self.note_draw = None;
        // 和其他编辑入口一样把事实交给音频侧：删除音符要重装调度表。
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除 {removed} 个音符（Ctrl+Z 可撤销）");
        removed
    }

    /// 打开/收起一条表情车道。属于视图状态：不占撤销、不改工程。
    pub fn toggle_expression_lane(&mut self, lane: ExpressionLane) {
        if self.expression_lanes.remove(&lane) {
            self.status_hint = format!("已收起{}车道", lane.label());
            self.clear_lane_selection();
            if self
                .lane_drag
                .as_ref()
                .is_some_and(|drag| drag.lane == lane)
            {
                // 正常点开关片时不可能正拖着；真撞上了就取消，别把事务挂住。
                self.cancel_gesture();
                self.lane_drag = None;
            }
            if self
                .lane_marquee
                .as_ref()
                .is_some_and(|marquee| marquee.lane == lane)
            {
                self.lane_marquee = None;
            }
            if self
                .lane_value_edit
                .as_ref()
                .is_some_and(|edit| edit.lane == lane)
            {
                self.lane_value_edit = None;
            }
            if self.lane_resize.is_some_and(|resize| resize.0 == lane) {
                self.lane_resize = None;
            }
            return;
        }
        self.expression_lanes.insert(lane);
        // 新车道要有地方放：默认把卷帘一并抬高，上限和拖手柄一致。
        self.editor_h = (self.editor_h + self.lane_heights[lane.index()]).clamp(150.0, 620.0);
        self.status_hint = match lane {
            ExpressionLane::Sustain | ExpressionLane::Modulation | ExpressionLane::Expression => {
                format!(
                    "已展开{}车道（CC 是否出声取决于音源映射；A/P 轨道音量/声像一定生效）",
                    lane.head_label()
                )
            }
            _ => format!("已展开{}车道", lane.head_label()),
        };
    }

    /// 打开/收起某轨的混音自动化车道。属于视图状态：不占撤销、不改工程。
    pub fn toggle_track_automation(&mut self, track: TrackId, target: AutomationTarget) {
        let key = (track, target);
        if self.automation_open.remove(&key) {
            self.status_hint = format!("已收起轨道{}自动化", target.label());
            if self
                .automation_drag
                .as_ref()
                .is_some_and(|drag| drag.track == track && drag.target == target)
            {
                self.commit_gesture();
                self.automation_drag = None;
            }
            return;
        }
        self.automation_open.insert(key);
        self.status_hint = format!(
            "已展开轨道{}自动化（点空白加断点，拖点移动，双击删除）",
            target.label()
        );
    }

    /// 清掉 CC / 弯音选区（不含音符选区）。
    pub fn clear_lane_selection(&mut self) {
        self.lane_selection.clear();
        self.lane_selection_lane = None;
    }

    /// 有没有 CC 选区在等着 Delete。
    pub fn lane_selected_in_editor(&self) -> bool {
        self.editor_open && !self.lane_selected_indices().is_empty()
    }

    /// 当前选中、并且仍然存在于工程里的 CC / 弯音事件下标（升序）。
    ///
    /// 和音符选区一样：下标是 `clip.performance` 里的位置，指针停在一组旧下标上
    /// 时不要拿它去删东西——先按当前车道过一遍。
    pub fn lane_selected_indices(&self) -> Vec<usize> {
        let (Some(lane), Some(at)) = (self.lane_selection_lane, self.refs.editor_clip) else {
            return Vec::new();
        };
        let Some(target) = lane.target() else {
            return Vec::new();
        };
        let Some(clip) = self.project().clip(at) else {
            return Vec::new();
        };
        self.lane_selection
            .iter()
            .copied()
            .filter(|index| {
                clip.performance
                    .get(*index)
                    .is_some_and(|event| target.matches(&event.kind))
            })
            .collect()
    }

    /// 删除选中的 CC / 弯音事件，返回删掉几条。
    pub fn delete_selected_lane_events(&mut self) -> usize {
        let (Some(lane), Some(at)) = (self.lane_selection_lane, self.refs.editor_clip) else {
            return 0;
        };
        let Some(target) = lane.target() else {
            return 0;
        };
        let indices = self.lane_selected_indices();
        if indices.is_empty() {
            return 0;
        }
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::performance::delete_events(project, at, target, &indices)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return 0;
            }
        };
        if !commit.changed {
            return 0;
        }
        let removed = commit.value;
        self.clear_lane_selection();
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除 {removed} 条{}事件（Ctrl+Z 可撤销）", lane.label());
        removed
    }

    /// 试听一个音：卷帘里点音符、点左侧键列、画完一个音都走这里。
    ///
    /// 时长取 `min(音符自己的长度, 0.5 秒)`：长音符全响会盖住下一次点击，
    /// 短音符按自己的长度走，听感才和谱面一致。换算成秒要用**音符所在位置**
    /// 的速度（P6 之后可以有速度变化点）。
    pub fn audition_note(&self, track: core::TrackId, key: u8, velocity: u8, length: Tick) {
        let Some(audio) = &self.audio else {
            return;
        };
        let tick = self
            .project()
            .track(track)
            .and_then(|track| track.clips.first())
            .map_or(Tick::ZERO, |clip| clip.start);
        let secs = self.project().tempo.secs_per_tick_at(tick) * length.0.max(1) as f64;
        let secs = secs.clamp(0.02, 0.5);
        // 轨迹里留一行：试听是「听得见、看不见」的东西，验收时只靠耳朵不够。
        trace::trace(format!(
            "audition: track={track:?} key={key} vel={velocity} ticks={} → {secs:.3}s",
            length.0.max(1)
        ));
        audio.engine.audition(
            track,
            key,
            velocity,
            std::time::Duration::from_secs_f64(secs),
        );
    }

    /// Ctrl+A：把当前片段的音符全选上，返回选中的个数。
    ///
    /// 只对「卷帘开着」有意义；没有音符时明说，不静默什么都不做。
    pub fn select_all_notes(&mut self) -> usize {
        let count = self.editor_note_count();
        if count == 0 {
            self.refuse("这个片段还没有音符".to_owned());
            return 0;
        }
        self.selected_notes = (0..count).collect();
        self.clear_lane_selection();
        self.status_hint = format!("已全选 {count} 个音符");
        count
    }

    /// 量化音符：有选中就只量化选中的，没选中就整块。返回真被改动的个数。
    ///
    /// 下标不重排，所以量化完选择还在（可以接着拖动微调）。
    pub fn quantize_selected_notes(&mut self) -> usize {
        let Some(at) = self.refs.editor_clip else {
            self.refuse("没有打开的片段".to_owned());
            return 0;
        };
        let mut indices = self.selected_note_indices();
        let whole = indices.is_empty();
        if whole {
            indices = (0..self.editor_note_count()).collect();
        }
        if indices.is_empty() {
            self.refuse("这个片段还没有音符".to_owned());
            return 0;
        }
        let grid = data::beats_to_ticks(self.snap_beats);
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::notes::quantize(project, at, &indices, grid)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return 0;
            }
        };
        if !commit.changed {
            self.status_hint = format!("已经在 {} 网格上了", data::snap_label(self.snap_beats));
            return 0;
        }
        let changed = commit.value;
        self.after_edit(&commit.changes);
        let scope = if whole { "整块" } else { "选中" };
        self.status_hint = format!(
            "已量化{scope} {changed} 个音符到 {}（Ctrl+Z 可撤销）",
            data::snap_label(self.snap_beats)
        );
        changed
    }

    /// 复制当前编辑的片段。返回是否真的复制了。
    pub fn copy_clip(&mut self) -> bool {
        let (track_index, clip_index) = self.editor_index();
        let Some(original) = self
            .project()
            .tracks
            .get(track_index)
            .and_then(|track| track.clips.get(clip_index))
            .cloned()
        else {
            self.status_hint = "没有可复制的片段".to_owned();
            return false;
        };
        self.clip_clipboard = Some(original);
        // 和音符剪贴板互斥：最后一次复制说了算。
        self.note_clipboard.clear();
        self.status_hint = "已复制片段".to_owned();
        true
    }

    /// 粘贴剪贴板里的片段：落在播放头位置（吸附开启时对齐网格）。返回是否真的粘了。
    pub fn paste_clip(&mut self) -> bool {
        let Some(source) = self.clip_clipboard.clone() else {
            self.status_hint = "剪贴板是空的".to_owned();
            return false;
        };
        let at = data::snap_tick(
            data::bars_to_ticks(self.project(), self.playhead),
            self.edit_snap_grid(),
        );
        let last_bar = data::project_bars(self.project()).saturating_sub(1) as i64;
        let max_start = self
            .project()
            .meter
            .bar_start(last_bar)
            .unwrap_or(Tick::ZERO);
        let at = paste_target(at, max_start);
        self.place_clip(source, at, "粘贴")
    }

    /// 再制当前片段：紧挨着它往后排，位置被占就跳到占位者末尾继续找。
    pub fn duplicate_clip(&mut self) -> bool {
        let (track_index, clip_index) = self.editor_index();
        let Some(track) = self.project().tracks.get(track_index) else {
            self.status_hint = "没有可再制的片段".to_owned();
            return false;
        };
        let Some(source) = track.clips.get(clip_index).cloned() else {
            self.status_hint = "没有可再制的片段".to_owned();
            return false;
        };
        let Some(at) = duplicate_target(&track.clips, clip_index, source.length) else {
            self.status_hint = "没有可再制的片段".to_owned();
            return false;
        };
        self.place_clip(source, at, "再制")
    }

    /// 复制/粘贴/再制共用的落位逻辑。
    ///
    /// `at` 是**精确 tick**（调用方已经算好落点），长度原样保留：拆分出来的
    /// 半小节/1/16 块粘回去还是那么大（review 2.2）。放不下就明说——
    /// 不截长度、不挪起点。
    fn place_clip(&mut self, mut clip: core::Clip, at: Tick, verb: &str) -> bool {
        if self.recording {
            self.status_hint = "录音中不能编辑片段".to_owned();
            return false;
        }
        if self.project().tracks.is_empty() {
            self.status_hint = "没有轨道".to_owned();
            return false;
        }
        let start = Tick(at.0.max(0));
        let length = Tick(clip.length.0.max(1));
        if !clip_fits_at(start, length, self.project().length) {
            let bars = data::project_bars(self.project());
            self.refuse(format!("{verb}不了：工程只有 {bars} 小节，末尾没有空位"));
            return false;
        }
        let track_index = self
            .editor_index()
            .0
            .min(self.project().tracks.len().saturating_sub(1));
        // 片段 ID 必须重新生成，复制/粘贴不能出现重复 ID。
        clip.id = data::next_clip_id(self.project());
        clip.start = start;
        clip.length = length;
        let Some(track_id) = self.project().tracks.get(track_index).map(|track| track.id) else {
            self.status_hint = "没有轨道".to_owned();
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::clips::add_clip(project, track_id, clip)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        let at = commit.value;
        let Some((track_index, index)) = self.project().clip_index(at) else {
            return false;
        };
        self.set_editor_clip(track_index, index);
        self.set_selected_track(track_index);
        self.after_edit(&commit.changes);
        self.status_hint = format!("已{verb}片段");
        true
    }

    /// 删除片段。右键菜单和 Delete 键共用。返回是否真的删掉了。
    ///
    /// 编辑目标 / 录音目标都是稳定引用，删完只跑一次 `repair_refs()`：
    /// 删的正是编辑目标时，回退规则统一给「同轨下一条，没有就上一条」。
    pub fn delete_clip_at(&mut self, track: usize, clip: usize) -> bool {
        let Some(at) = self.project().clip_ref(track, clip) else {
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::clips::delete_clip(project, at).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            return false;
        }
        self.repair_refs();
        // 右键删掉当前这一块：选中集合里那条引用已经作废，得换成卷帘退到的那块，
        // 否则编排区没有任何一块是「选中」的（只剩轨头亮着）。
        self.sync_clip_selection_to_editor();
        self.clip_drag = None;
        self.after_edit(&commit.changes);
        self.status_hint = "已删除片段（Ctrl+Z 可撤销）".to_owned();
        true
    }

    /// 在播放头处把当前编辑片段拆成两块。返回是否真的拆了。
    ///
    /// 切点按吸附档位取整（`snapped_cut`），且必须严格落在片段内部：播放头停在
    /// 片段外面时什么都不写，只把原因说出来。
    ///
    /// 拆完编辑目标切到**右块**：用户通常在播放头处切、接着编后半段。
    pub fn split_editor_clip(&mut self) -> bool {
        let (track_index, clip_index) = self.editor_index();
        let Some(at) = self.project().clip_ref(track_index, clip_index) else {
            self.status_hint = "没有可拆分的片段".to_owned();
            return false;
        };
        let desired = data::bars_to_ticks(self.project(), self.playhead);
        let grid = self.edit_snap_grid();
        let Some(clip) = self.project().clip(at) else {
            self.status_hint = "没有可拆分的片段".to_owned();
            return false;
        };
        // 吸附之后还切在边上/外面：跟「按 Ctrl+E 时播放头在哪儿」说清楚。
        let Some(cut) = edit::clips::snapped_cut(clip, desired, grid) else {
            trace::trace(format!(
                "split: 拒绝——播放头 {} tick 吸附后不在片段 {} 内",
                desired.0, at.clip.0
            ));
            self.note_edit_error(&edit::EditError::SplitOutsideClip { at, cut: desired });
            return false;
        };
        let right_id = data::next_clip_id(self.project());
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::clips::split_clip(project, at, cut, right_id).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            return false;
        }
        trace::trace(format!(
            "split: 片段 {} 在第 {} tick 拆成 {} + {}",
            at.clip.0, cut.0, at.clip.0, right_id.0
        ));
        // 两块的内容都变了：旧选择的下标对哪一块都不成立。
        self.clear_note_selection();
        self.note_draw = None;
        if let Some((ti, ci)) = self.project().clip_index(core::ClipRef {
            track: at.track,
            clip: right_id,
        }) {
            self.set_editor_clip(ti, ci);
            self.set_selected_track(ti);
        }
        self.after_edit(&commit.changes);
        self.status_hint = format!(
            "已在第 {} 小节拆分片段（Ctrl+Z 可撤销）",
            self.project().meter.bar_index_at(cut) + 1
        );
        true
    }

    /// 跨轨拖动落地之后：编辑目标和选中轨都跟到片段的新位置上。
    ///
    /// 不跟着走的话，下一次 `repair_refs` 会认为编辑目标失效，按「同轨相邻块」
    /// 回退——用户刚把一块拖到别的轨，卷帘里却换成了另一块。
    pub fn retarget_after_clip_move(&mut self, at: core::ClipRef) {
        let Some((ti, ci)) = self.project().clip_index(at) else {
            return;
        };
        self.set_editor_clip(ti, ci);
        self.set_selected_track(ti);
    }

    fn handle_computer_keyboard(&mut self, ctx: &egui::Context) {
        if self.midi_popup {
            return;
        }
        // 正在输入文字（工程路径、轨道名）时，字母键归输入框，不当琴键。
        if ctx.text_edit_focused() {
            let notes = self.pc_notes.drain();
            for key in notes {
                self.note_off(key);
            }
            return;
        }
        let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
        for event in events {
            let egui::Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if repeat || modifiers.command || modifiers.ctrl || modifiers.alt {
                continue;
            }
            if pressed {
                match key {
                    egui::Key::Z => {
                        self.shift_octave(-1);
                        ctx.request_repaint();
                        continue;
                    }
                    egui::Key::X => {
                        self.shift_octave(1);
                        ctx.request_repaint();
                        continue;
                    }
                    _ => {}
                }
            }
            let Some(offset) = computer_key_offset(key) else {
                continue;
            };
            let note = (self.octave + 1) * 12 + offset;
            if !(0..=127).contains(&note) {
                continue;
            }
            if pressed {
                if self.pc_notes.press(key, note as u8) {
                    self.note_on(note as u8, self.note_velocity);
                    self.pressed_key = Some((note as u8, now));
                }
            } else if let Some(sounding) = self.pc_notes.release(key) {
                // 松的是**当时按下的那个音**，不是用当前八度重算出来的音。
                self.note_off(sounding);
            }
        }
    }

    /// 切换演奏八度。电脑键盘 Z/X 和左下角的 −/+ 共用。
    pub fn shift_octave(&mut self, delta: i32) {
        self.octave = (self.octave + delta).clamp(0, 8);
        self.status_hint = format!("键盘八度：C{}", self.octave);
    }

    /// 开关电脑键盘演奏。关闭时把按住的电脑键盘音符松掉，避免挂音。
    pub fn set_computer_keyboard(&mut self, enabled: bool) {
        if self.computer_keyboard == enabled {
            return;
        }
        self.computer_keyboard = enabled;
        if enabled {
            self.status_hint = "电脑键盘演奏已开启（A–; 演奏，Z/X 切八度）".to_owned();
        } else {
            let notes = self.pc_notes.drain();
            for key in notes {
                self.note_off(key);
            }
            self.status_hint = "电脑键盘演奏已关闭（不再占用字母键）".to_owned();
        }
    }

    fn release_mouse_notes(&mut self) {
        let notes: Vec<u8> = self.mouse_notes.drain().collect();
        for key in notes {
            self.note_off(key);
        }
    }

    fn release_held_notes(&mut self) {
        let held: Vec<u8> = self.held_notes.iter().copied().collect();
        for key in held {
            self.note_off(key);
        }
        // 保留 mouse_notes：鼠标还按着时不能重新触发，必须真的松开再按。
        // 电脑键盘/MIDI 的 key-up 可能已经丢失，清掉它们的物理状态。
        self.pc_notes.clear();
        self.midi_notes.clear();
    }

    fn panic_live_notes(&mut self) {
        if let Some(live) = &self.live {
            live.all_sound_off(None);
        }
        // 同上：鼠标物理状态保留到松开，键盘/MIDI 状态清掉避免丢 key-up。
        self.pc_notes.clear();
        self.midi_notes.clear();
        self.held_notes.clear();
        self.pressed_key = None;
    }

    /// 挂音哨兵：所有键都松开之后还在响，就把**是哪一层**直接说出来。
    ///
    /// 光看「有声音」分不清责任方，所以同时看引擎的两个数：
    /// - `held > 0`：音频线程仍认为键是按着的 → Note Off 没到音频线程；
    /// - `held == 0 && voices > 0`：Note Off 到了，音源/音色自己没停。
    ///
    /// 松开后 3 秒内不算：长 release 的尾巴是正常的。
    fn watch_stuck_notes(&mut self, ctx: &egui::Context) {
        let idle = self.midi_notes.is_empty()
            && self.pc_notes.is_empty()
            && self.mouse_notes.is_empty()
            && !self.playing;
        let Some((voices, held)) = self
            .audio
            .as_ref()
            .map(|audio| (audio.engine.active_voices(), audio.engine.held_keys()))
        else {
            return;
        };
        if !idle || (voices == 0 && held == 0) {
            self.stuck_since = None;
            return;
        }
        let now = ctx.input(|i| i.time);
        let since = *self.stuck_since.get_or_insert(now);
        if now - since < 3.0 {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.status_hint = if held > 0 {
            format!("挂音：{held} 个键没收到 Note Off（音频线程仍认为按着）")
        } else {
            format!("挂音：音源还有 {voices} 个声部没结束（Note Off 已送达，音色自己没停）")
        };
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn note_on(&mut self, key: u8, velocity: u8) {
        if !self.held_notes.insert(key) {
            return;
        }
        if let Some(live) = &self.live {
            live.note_on(None, key, velocity);
        }
        self.status_hint = format!(
            "演奏 {} · 力度 {} · {}",
            note_name(key),
            velocity,
            self.monitor_name()
        );
    }

    fn note_off(&mut self, key: u8) {
        if !self.held_notes.remove(&key) {
            return;
        }
        if let Some(live) = &self.live {
            live.note_off(None, key);
        }
    }

    fn monitor_name(&self) -> String {
        self.selected_track()
            .map(|track| {
                format!(
                    "{} · {}",
                    track.name,
                    data::instrument_label(&track.instrument)
                )
            })
            .unwrap_or_else(|| "未选择轨道".to_owned())
    }

    fn drain_recorded_events(&mut self) {
        // 三类「没进录音」的来源一次取齐：take 语义的当场清零，累计值只取增量
        // （基线在起录时记下）。只要取回来就必须消费掉，不能留在原地——
        // 留着就会被下一帧/下一段录音再算一遍。
        let (events, live, queue_now) = match &self.audio {
            Some(audio) => (
                audio.engine.drain_recorded(),
                audio.engine.take_live_dropped(),
                audio.engine.recorded_dropped(),
            ),
            None => (Vec::new(), LiveDropStats::default(), 0),
        };
        let midi_failures = self.midi.take_send_failures();
        if !events.is_empty() && self.recording {
            self.recorded_events.extend(events);
        }
        self.absorb_record_drops(live, midi_failures, queue_now);
    }

    /// 把这一帧取回来的丢弃计数并进本段录音的统计（非录音期间直接丢掉）。
    ///
    /// 三个来源互斥（见 [`RecordDrops`]），所以这里精确相加，不再取 max：
    /// 「实时 FIFO 丢了 3 条」和「MIDI 线程另有 2 条彻底没送出去」是两批不同
    /// 的事件，合计就是 5。
    ///
    /// 返回合并后的总数，0 表示这一段到目前为止一条都没少。
    fn absorb_record_drops(
        &mut self,
        live: LiveDropStats,
        midi_failures: u64,
        queue_now: usize,
    ) -> u64 {
        // 非录音期间的丢弃不属于任何一段录音：take 语义已经把它们清零了，
        // 这里什么都不记，免得下一次录音的提示里出现「丢了 N 个」这种假数字。
        if !self.recording {
            return self.record_drops.total();
        }
        self.record_drops.absorb(live, midi_failures, queue_now);
        self.record_drops.total()
    }

    /// 录音期间「有事件没进录音」的状态栏文本；一条没少时返回 `None`。
    ///
    /// 不写进 `status_hint`：录音时 MIDI/键盘每次按下都会改写提示，
    /// 真正要让人一直看见的丢失计数必须挂在状态栏自己的位置上。
    pub fn record_loss_text(&self) -> Option<String> {
        let drops = self.record_drops;
        (!drops.is_empty()).then(|| format!("录音丢事件 {}", drops.total()))
    }

    /// 丢失事件的来源分解，给「录音完成 / 录音停止」这类一次性提示用。
    ///
    /// 三项互斥，加起来正好是本段录音少掉的事件数。
    fn record_loss_note(&self) -> String {
        let drops = self.record_drops;
        if drops.is_empty() {
            return String::new();
        }
        format!(
            " · ⚠ 有 {} 个事件没进录音（实时 FIFO {} · MIDI 未送出 {} · 录音队列 {}）",
            drops.total(),
            drops.fifo(),
            drops.midi(),
            drops.queued()
        )
    }

    /// 录音量化的网格：开关关着返回 `None`（不做任何改动）。
    /// 网格直接取吸附档位，避免出现「吸附 1/8、量化 1/16」这种两套设定。
    fn record_quantize_grid(&self) -> Option<Tick> {
        self.record_quantize
            .then(|| data::beats_to_ticks(self.snap_beats))
    }

    /// 录音中把已收到的事件实时写进临时 clip；只改 UI 工程，不重建音频，
    /// 所以不会打断正在录的播放。停止时才把它变成正式 clip。
    fn update_recording_clip(&mut self) {
        let Some((ti, ci)) = self
            .refs
            .record_clip
            .and_then(|at| self.project().clip_index(at))
        else {
            // 目标片段没了（撤销/删除）：录制继续，停止时按「新建一块」收尾。
            self.refs.record_clip = None;
            return;
        };
        let (end_at, meter) = match &self.audio {
            Some(audio) => (audio.engine.position(), &audio.snapshot().meter),
            None => (self.record_start, &self.project().meter),
        };
        let Some(id) = self
            .project()
            .tracks
            .get(ti)
            .and_then(|track| track.clips.get(ci))
            .map(|clip| clip.id)
        else {
            self.refs.record_clip = None;
            return;
        };
        let preview =
            if let Some(base) = self.record_base_clip.as_ref().filter(|base| base.id == id) {
                overdub_clip_from_events(
                    base,
                    &self.recorded_events,
                    end_at,
                    self.record_quantize_grid(),
                )
                .0
            } else {
                recording_clip_from_events(
                    &self.recorded_events,
                    self.record_start,
                    end_at,
                    meter,
                    data::project_bars(self.project()),
                    id,
                    self.record_quantize_grid(),
                )
            };
        // 越录越长时可能撞上后面那块：长度夹住，不制造重叠。
        let preview = clamp_to_next_clip(self.project(), ti, preview);
        let written = self
            .write_recording(|project| {
                let Some(clip) = project
                    .tracks
                    .get_mut(ti)
                    .and_then(|track| track.clips.get_mut(ci))
                else {
                    return false;
                };
                *clip = preview;
                true
            })
            .unwrap_or(false);
        if !written {
            self.refs.record_clip = None;
        }
    }

    pub fn position_text(&self) -> String {
        if let Some(audio) = &self.audio {
            return audio
                .snapshot()
                .meter
                .position(audio.engine.position())
                .to_string();
        }
        let p = self
            .playhead
            .clamp(0.0, data::project_bars(self.project()) as f32);
        let tick = data::bars_to_ticks(self.project(), p);
        self.project().meter.position(tick).to_string()
    }

    pub fn toggle_play(&mut self) {
        if self.recording {
            self.stop_recording();
            return;
        }
        if self.audio.is_none() && self.audio_is_loading() {
            self.audio_resume.playing = !self.audio_resume.playing;
            self.playing = self.audio_resume.playing;
            self.status_hint = if self.playing {
                "将在后台加载完成后播放".to_owned()
            } else {
                "已取消加载后的播放".to_owned()
            };
            return;
        }
        let Some(audio) = &self.audio else {
            trace::trace(format!(
                "play: 被拒 · audio=None · error={:?}",
                self.audio_error
            ));
            if let Some(err) = &self.audio_error {
                self.status_hint = format!("无法播放：{err}");
            }
            return;
        };
        if audio.engine.is_playing() {
            audio.engine.pause();
            self.release_held_notes();
            self.playing = false;
        } else {
            audio.engine.play();
            self.playing = true;
        }
    }

    pub fn stop(&mut self) {
        if self.recording {
            self.stop_recording();
            return;
        }
        let stopped_at = if let Some(audio) = &self.audio {
            audio.engine.stop();
            // stop() 会立即发布目标位置；UI 与引擎一起落到当前循环起点，
            // 不先写一个可能被下一帧旧采样覆盖的临时 0。
            audio.engine.position()
        } else if self.audio_is_loading() {
            let start = self.project().loop_bounds().0;
            self.audio_resume = ResumeIntent {
                playing: false,
                position: start,
            };
            start
        } else {
            // 没有引擎时也要和引擎同语义：停止 = 回到循环起点。
            self.project().loop_bounds().0
        };
        self.panic_live_notes();
        self.playing = false;
        // 停止也是一次明确的走带意图：下次重建引擎必须从这里续上，不能回到 0。
        self.audio_resume.playing = false;
        self.audio_resume.position = stopped_at;
        self.playhead = data::tick_to_bars(self.project(), stopped_at);
    }

    pub fn seek_bars(&mut self, bars: f32) {
        if self.recording {
            self.stop_recording();
        }
        let bars = bars.max(0.0);
        let ticks = data::bars_to_ticks(self.project(), bars);
        // **无论有没有引擎都记下来**：音频初始化失败/重建期间，UI 的播放头是唯一事实；
        // 少记这一笔，下一次重建（画个音符就会触发）会把游标按 0 安回去。
        self.audio_resume.position = ticks;
        if let Some(audio) = &self.audio {
            audio.engine.seek(ticks);
        }
        self.playhead = bars;
    }

    pub fn seek_end(&mut self) {
        if self.recording {
            self.stop_recording();
        }
        self.audio_resume.playing = false;
        self.audio_resume.position = self.project().length;
        if let Some(audio) = &self.audio {
            audio.engine.pause();
            audio.engine.seek_unwrapped(audio.snapshot().length);
        }
        self.playing = false;
        self.playhead = data::tick_to_bars(self.project(), self.project().length);
    }

    /// 循环开关。开关本身是用户偏好（不进工程、不占撤销），但**区间**在工程里：
    /// 没有区间时先补一个整首循环——引擎的 `has_loop` 来自区间，缺了它，
    /// 按钮亮着却什么也不循环（旧版本缩小长度会把区间清成 `None` 并存盘）。
    pub fn toggle_loop(&mut self) {
        if !self.session.project().is_looping() {
            let commit = match self.session.apply(&mut self.refs, |project| {
                edit::project::ensure_loop_range(project).map(|changes| ((), changes))
            }) {
                Ok(commit) => commit,
                Err(err) => {
                    self.note_edit_error(&err);
                    return;
                }
            };
            if commit.changed {
                self.after_edit(&commit.changes);
            }
        }
        self.loop_on = !self.loop_on;
        if let Some(audio) = &self.audio {
            audio.engine.set_loop_enabled(self.loop_on);
        }
    }

    /// 改循环区间。`start`/`end` 已经由调用方吸附到小节，这里再夹进工程范围；
    /// 夹完 `end <= start` 就保持原区间，绝不把空段或工程外循环写进工程。
    ///
    /// 不重建引擎：`Engine::set_loop_range` 写原子量、音频线程在块边界生效，
    /// 所以拖循环括号时每帧调用也不会卡。撤销由调用方在拖动开始时压一次快照。
    pub fn set_loop_range(&mut self, start: Tick, end: Tick) {
        let meter = &self.project().meter;
        let floor_bar = |tick: Tick| {
            let tick = tick.max(Tick::ZERO);
            meter
                .bar_start(meter.bar_index_at(tick))
                .unwrap_or(Tick::ZERO)
        };
        let length = self.project().length;
        // 先夹输入再取小节线：超出 MeterMap 可表达范围时不能靠哨兵回到 tick 0。
        let start = floor_bar(start.max(Tick::ZERO).min(length)).min(length);
        let min_end = start + Tick(meter.ticks_per_bar_at(start));
        let end = floor_bar(end.max(min_end)).min(length);
        let (a, b) = (meter.bar_index_at(start) + 1, meter.bar_index_at(end));
        if end <= start || self.project().loop_range == Some((start, end)) {
            return;
        }
        // 只在循环括号拖动的事务里写；没有事务就什么也不改（见 `write_project`）。
        if self
            .write_project(|project| project.loop_range = Some((start, end)))
            .is_none()
        {
            return;
        }
        if let Some(audio) = &mut self.audio {
            audio.set_loop_range(Some((start, end)));
        }
        self.status_hint = format!("循环区间：第 {a}–{b} 小节");
    }

    pub fn toggle_metronome(&mut self) {
        self.metro_on = !self.metro_on;
        if let Some(audio) = &self.audio {
            audio.engine.set_metronome(self.metro_on);
        }
    }

    pub fn select_track(&mut self, index: usize) {
        if index >= self.project().tracks.len() {
            return;
        }
        self.set_selected_track(index);
        self.sync_monitor_track();
    }

    /// 录音准备：同一时间只有一轨 armed。再次点同一轨取消。
    ///
    /// `armed` 存在工程里（跟着文件走），所以它是一次真编辑：走 `apply`，
    /// 占一层撤销、会标脏。
    pub fn toggle_track_arm(&mut self, index: usize) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let (id, new_state, name) = (track.id, !track.armed, track.name.clone());
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_armed(project, id, new_state).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if commit.changed {
            self.after_edit(&commit.changes);
        }
        self.status_hint = if new_state {
            format!("录音准备：{name}")
        } else {
            format!("取消录音准备：{name}")
        };
    }

    pub fn toggle_recording(&mut self) {
        if self.recording {
            self.stop_recording();
        } else {
            self.start_recording();
        }
    }

    pub fn start_recording(&mut self) {
        self.record_base_clip = None;
        let Some(index) = self
            .armed_track_index()
            .or_else(|| self.selected_track_index())
        else {
            self.status_hint = "录音前先选中一条轨道".to_owned();
            trace::trace("record: start 被拒（没有选中轨）");
            return;
        };
        if index >= self.project().tracks.len() {
            return;
        }
        if self.project().tracks[index].is_audio() {
            self.start_audio_recording(index);
            return;
        }
        let (track_id, position, clip_start_tick, bar_ticks) = {
            let Some(audio) = &self.audio else {
                let reason = if self.audio_is_loading() {
                    "音频与音源仍在后台加载，完成后才能录音".to_owned()
                } else {
                    self.audio_error
                        .clone()
                        .map(|err| format!("无法录音：{err}"))
                        .unwrap_or_else(|| "无法录音：音频未就绪".to_owned())
                };
                trace::trace(format!("record: start 被拒（{reason}）"));
                self.status_hint = reason;
                return;
            };
            let position = audio.engine.position();
            let meter = &audio.snapshot().meter;
            let clip_start = meter
                .bar_start(meter.bar_index_at(position))
                .unwrap_or(position);
            (
                audio.snapshot().tracks[index].id,
                position,
                clip_start,
                meter.ticks_per_bar_at(clip_start).max(1),
            )
        };
        // 播放头在已有 MIDI 片段内 = 续录进同一片段；只有新建片段才需要检查落点。
        let target = self.project().tracks[index]
            .clips
            .iter()
            .find(|clip| clip.start <= position && position < clip.end())
            .map(|clip| {
                (
                    ClipRef {
                        track: track_id,
                        clip: clip.id,
                    },
                    clip.clone(),
                )
            });
        // 新片段仍从所在小节开始；该小节被别的片段占了才拒绝。
        if target.is_none() {
            let start = clip_start_tick;
            if let Some(track) = self.project().tracks.get(index)
                && let Some(other) = track.clip_overlapping(start, start + Tick(bar_ticks), None)
            {
                let bar = self.project().meter.bar_index_at(start) + 1;
                let name = track
                    .clip(other)
                    .map(|clip| clip.name.clone())
                    .unwrap_or_default();
                self.status_hint = format!("第 {bar} 小节已有「{name}」，先删掉它或换一轨");
                trace::trace(format!(
                    "record: start 被拒（第 {bar} 小节被「{name}」占用）"
                ));
                return;
            }
        }
        // 录音从按下到停止是一整个事务：中途不压撤销，停止时才有结论。
        // 空录音直接在停止时取消掉——工程回到原点，标题里的星号也不会闪。
        let Some(txn) = self.session.begin(&self.refs) else {
            self.status_hint = "上一段拖动还没收尾，稍后再录".to_owned();
            trace::trace("record: start 被拒（已有事务开着）");
            return;
        };
        self.record_txn = Some(txn);
        // 起录前先把旧账清掉：非录音期间（上一次演奏、上一次录音）积下来的实时
        // 丢弃不属于这一段，不清就会被算进本次的「丢了几个事件」里。
        // `recorded_dropped` 是累计值，只能记下当前值当基线，之后取差。
        {
            let queue_now = self.audio.as_ref().map(|audio| {
                // take 语义：读走即清零。
                let _ = audio.engine.take_live_dropped();
                audio.engine.recorded_dropped()
            });
            self.record_drops.begin(queue_now.unwrap_or(0));
        }
        let _ = self.midi.take_send_failures();
        // 自动 arm 也算这段录音的一部分：不然一次空录音会留下「轨道被 armed 了」
        // 这一层撤销和一颗星号。arm 是工程字段（跟着文件走），必须一起进事务。
        if !self.project().tracks[index].armed {
            let _ =
                self.write_recording(|project| edit::tracks::set_armed(project, track_id, true));
        }
        let clip_ref = if let Some((at, base)) = target {
            // 已有片段直接成为预览目标；原内容保存在 base，后续只合并新事件。
            self.record_base_clip = Some(base);
            at
        } else {
            // 空白处先放空 clip（事务内的写，不进历史），让预览立即可见。
            let clip_id = data::next_clip_id(self.project());
            let clip = core::Clip {
                id: clip_id,
                name: "录音".to_owned(),
                start: clip_start_tick,
                length: Tick(bar_ticks),
                notes: Vec::new(),
                performance: Vec::new(),
                audio: None,
            };
            let placed = self.write_recording(move |project| {
                edit::clips::add_clip(project, track_id, clip).map(|(at, _)| at)
            });
            match placed {
                Some(Ok(clip_ref)) => clip_ref,
                // 目标轨在 armed 之后消失 / 位置被占：整段事务作废，别留下半套状态。
                Some(Err(err)) => {
                    self.finish_recording_txn(false);
                    self.status_hint = err.to_string();
                    return;
                }
                None => {
                    self.finish_recording_txn(false);
                    self.status_hint = "录音目标轨已不存在".to_owned();
                    return;
                }
            }
        };
        let clip_index = self
            .project()
            .clip_index(clip_ref)
            .map(|(_, clip)| clip)
            .unwrap_or(0);
        self.refs.record_clip = Some(clip_ref);
        self.set_editor_clip(index, clip_index);
        self.editor_open = true;
        self.editor_scroll_x = 0.0;
        self.editor_pitch_offset = 0.0;
        self.clear_note_selection();
        self.note_draw = None;
        self.set_selected_track(index);
        self.recorded_events.clear();
        self.record_start = position;
        self.recording = true;
        self.playing = true;
        self.loop_on = false;
        if let Some(audio) = &self.audio {
            audio.engine.set_loop_enabled(false);
            audio.engine.set_monitor_track(Some(track_id));
            audio.engine.set_recording(Some(track_id));
            audio.engine.play();
        }
        let action = if self.record_base_clip.is_some() {
            "补录中"
        } else {
            "录音中"
        };
        self.status_hint = format!(
            "{action} → {} · 再按录音停止",
            self.project().tracks[index].name
        );
    }

    /// 音频轨录音：开事务、起后台采集、走播放；停止时才把片段落进工程。
    ///
    /// 有预备拍时先只敲节拍器、按住 transport，倒计时结束后才真正开采集；
    /// 这样预备拍不会录进片段，播放头也不会提前走。
    fn start_audio_recording(&mut self, index: usize) {
        let (device, device_warning) = self.selected_input_device();
        let offset_ms = self.settings.record_offset_ms();
        let count_in_bars = self.settings.count_in_bars();
        let Some(audio) = &self.audio else {
            self.status_hint = if self.audio_is_loading() {
                "音频仍在后台加载，完成后才能录音".to_owned()
            } else {
                "音频未就绪，无法录音".to_owned()
            };
            return;
        };
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        if track.kind != core::TrackKind::Audio {
            return;
        }
        let track_id = track.id;
        let track_name = track.name.clone();
        let input = track.input;
        let position = audio.engine.position();
        // 播放头在片段内 = 补录这个片段，而不是因为落点被占就拒绝。
        // 片段右缘是半开区间，停在 end 仍然是在空白处开始一段新录音。
        let target = track
            .clips
            .iter()
            .find(|clip| clip.start <= position && position < clip.end())
            .map(|clip| ClipRef {
                track: track_id,
                clip: clip.id,
            });
        let bar_ticks = self.project().meter.ts_at(position).ticks_per_bar();
        let count_in_end_tick = Tick(position.0 + bar_ticks * i64::from(count_in_bars));
        let count_in_duration = if count_in_bars > 0 {
            let seconds = (self.project().tempo.tick_to_sec(count_in_end_tick)
                - self.project().tempo.tick_to_sec(position))
            .max(0.0);
            (seconds > 0.0).then(|| Duration::from_secs_f64(seconds))
        } else {
            None
        };
        // 补录最多到目标片段右缘；新录音最多到下一片段起点。
        let recording_end = target
            .and_then(|at| self.project().clip(at).map(|clip| clip.end()))
            .or_else(|| {
                self.project().track(track_id).and_then(|track| {
                    track
                        .clips
                        .iter()
                        .filter(|clip| clip.start > position)
                        .map(|clip| clip.start)
                        .min()
                })
            });
        let max_seconds = match recording_end {
            Some(end) => {
                let seconds = self.project().tempo.tick_to_sec(end)
                    - self.project().tempo.tick_to_sec(position);
                if seconds <= 0.05 {
                    self.status_hint = "录音起点离片段边界太近，没有可录范围".to_owned();
                    return;
                }
                (seconds as f32).min(600.0)
            }
            None => 600.0,
        };
        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let asset_dir = project_dir
            .as_ref()
            .map(|dir| dir.join("audio"))
            .unwrap_or_else(|| std::env::temp_dir().join("motiflow-recordings"));
        if let Err(err) = std::fs::create_dir_all(&asset_dir) {
            self.status_hint = format!("创建录音目录失败：{err}");
            return;
        }
        let path = asset_dir.join(format!(
            "take-{}-{}.wav",
            data::next_clip_id(self.project()).0,
            std::process::id()
        ));
        let Some(txn) = self.session.begin(&self.refs) else {
            self.status_hint = "上一段拖动还没收尾，稍后再录".to_owned();
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(CaptureProgress::default());
        let (join, count_in_end) = if let Some(duration) = count_in_duration {
            if let Some(audio) = &self.audio {
                audio.engine.start_count_in(position, count_in_end_tick);
            }
            (None, Some(Instant::now() + duration))
        } else {
            match spawn_audio_capture(
                input,
                device,
                Arc::clone(&stop),
                Arc::clone(&progress),
                max_seconds,
            ) {
                Ok(join) => (Some(join), None),
                Err(err) => {
                    self.finish_recording_txn(false);
                    self.status_hint = format!("启动录音线程失败：{err}");
                    return;
                }
            }
        };
        self.record_txn = Some(txn);
        self.record_start = position;
        self.refs.record_clip = None;
        self.recorded_events.clear();
        self.recording = true;
        self.playing = count_in_end.is_none();
        self.loop_on = false;
        self.panic_live_notes();
        if let Some(audio) = &self.audio {
            audio.engine.set_loop_enabled(false);
            if count_in_end.is_none() {
                // 录音时工程回放必须静音：否则 loopback 会把工程自己的声音
                // 录回去，麦克风也会从音箱收到一层“杂音”。
                audio.engine.set_record_mute(true);
                audio.engine.play();
            }
        }
        trace::trace(format!(
            "audio record: start track={} input={input:?} at={position:?} target={target:?} count_in={count_in_bars} path={}",
            track_id.0,
            path.display()
        ));
        self.audio_recording = Some(AudioRecording {
            track: track_id,
            track_name: track_name.clone(),
            start_tick: position,
            target,
            input,
            device,
            offset_ms,
            max_seconds,
            count_in_end,
            count_in_bars,
            stop,
            progress,
            join,
            path,
            peaks: Vec::new(),
        });
        let input_label = if input == core::AudioInputSource::Loopback {
            "系统内录"
        } else {
            "麦克风"
        };
        let offset_text = if offset_ms == 0 {
            String::new()
        } else {
            format!(" · 补偿 {offset_ms:+} ms")
        };
        let warning_text = device_warning
            .map(|warning| format!(" · {warning}"))
            .unwrap_or_default();
        let action = if target.is_some() {
            "补录中"
        } else {
            "录音中"
        };
        self.status_hint = if let Some(end) = count_in_end {
            let remaining = end.saturating_duration_since(Instant::now()).as_secs_f32();
            format!("预备拍 {count_in_bars} 小节（{remaining:.1} 秒）→ {track_name} · 再按录音取消")
        } else {
            format!(
                "{action} → {track_name}（{input_label}）· 再按录音停止{offset_text}{warning_text}"
            )
        };
    }

    /// 停止音频轨录音：join 采集线程、写 WAV、把整段作为一个片段提交。
    fn stop_audio_recording(&mut self) {
        let Some(mut rec) = self.audio_recording.take() else {
            return;
        };
        rec.stop.store(true, Ordering::Relaxed);
        // 先停 transport 再等采集线程收尾。无论写盘/插入片段成功还是失败，
        // 本次停止都不能被后续状态上报或引擎重建解释成续播。
        self.recording = false;
        self.playing = false;
        let stopped_at = if let Some(audio) = &self.audio {
            audio.engine.set_record_mute(false);
            audio.engine.cancel_count_in();
            audio.engine.stop();
            audio.engine.position()
        } else {
            self.project().loop_bounds().0
        };
        self.audio_resume = ResumeIntent {
            playing: false,
            position: stopped_at,
        };
        self.playhead = data::tick_to_bars(self.project(), stopped_at);
        if rec.count_in_end.is_some() {
            // 预备拍期间停：没有采集线程，也没有文件，只要取消事务和节拍器。
            self.finish_recording_txn(false);
            self.status_hint = "已取消录音（预备拍）".to_owned();
            return;
        }
        let captured = rec
            .join
            .take()
            .map(|join| join.join())
            .transpose()
            .ok()
            .flatten();
        trace::trace(match &captured {
            Some(Ok(capture)) => format!(
                "audio record: stop captured {} frames @ {} Hz",
                capture.samples.len(),
                capture.sample_rate
            ),
            Some(Err(err)) => format!("audio record: stop failed: {err}"),
            None => "audio record: stop without result".to_owned(),
        });
        let capture = match captured {
            Some(Ok(capture)) if !capture.samples.is_empty() => capture,
            Some(Ok(_)) => {
                self.finish_recording_txn(false);
                self.status_hint = "录音停止：没有收到音频".to_owned();
                return;
            }
            Some(Err(err)) => {
                self.finish_recording_txn(false);
                self.status_hint = format!("录音失败：{err}");
                return;
            }
            None => {
                self.finish_recording_txn(false);
                self.status_hint = "录音线程没有返回结果".to_owned();
                return;
            }
        };
        let capture_rate = capture.sample_rate;
        let clipped = capture.clipped;
        let mut samples = capture.samples;
        if let Err(err) = apply_record_offset(&mut samples, rec.offset_ms, capture_rate) {
            self.finish_recording_txn(false);
            self.status_hint = format!("录音失败：{err}");
            return;
        }
        let mut frames = samples.len() as u64;
        if frames == 0 {
            self.finish_recording_txn(false);
            self.status_hint = "录音停止：补偿后没有剩下音频".to_owned();
            return;
        }
        let target = match rec.target {
            Some(at) => match self.project().clip(at) {
                Some(clip) => Some((at, clip.clone())),
                None => {
                    self.finish_recording_txn(false);
                    self.status_hint = "补录失败：目标片段已不存在".to_owned();
                    return;
                }
            },
            None => None,
        };
        // 补录夹到目标右缘；普通录音夹到下一片段起点，仍不制造重叠。
        let recording_end = target.as_ref().map(|(_, clip)| clip.end()).or_else(|| {
            self.project().track(rec.track).and_then(|track| {
                track
                    .clips
                    .iter()
                    .filter(|clip| clip.start > rec.start_tick)
                    .map(|clip| clip.start)
                    .min()
            })
        });
        if let Some(end) = recording_end {
            let available = self.project().tempo.tick_to_sec(end)
                - self.project().tempo.tick_to_sec(rec.start_tick);
            let max_frames = (available.max(0.0) * f64::from(capture_rate)).floor() as u64;
            if max_frames < 1 {
                self.finish_recording_txn(false);
                self.status_hint = "录音停止：片段边界太近，没有可录范围".to_owned();
                return;
            }
            frames = frames.min(max_frames);
        }
        samples.truncate(frames as usize);
        let mut recorded_frames = samples.len();

        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let (start_tick, mut audio, output_samples) = if let Some((_, clip)) = &target {
            let old = clip.audio.as_ref().expect("音频轨目标必带音频");
            let base = match decode_clip_for_punch(project_dir.as_deref(), clip, capture_rate) {
                Ok(base) => base,
                Err(err) => {
                    self.finish_recording_txn(false);
                    self.status_hint = format!("补录失败：{err}");
                    return;
                }
            };
            let prefix_sec = (self.project().tempo.tick_to_sec(rec.start_tick)
                - self.project().tempo.tick_to_sec(clip.start))
            .max(0.0);
            let prefix = (prefix_sec * f64::from(capture_rate)).round() as usize;
            let empty_frames = ((self.project().tempo.tick_to_sec(clip.end())
                - self.project().tempo.tick_to_sec(clip.start))
                * f64::from(capture_rate))
            .ceil() as usize;
            let target_frames = base.as_ref().map_or(empty_frames, DecodedAudio::frames);
            let available = target_frames.saturating_sub(prefix);
            let replacement = &samples[..samples.len().min(available)];
            recorded_frames = replacement.len();
            if replacement.is_empty() {
                self.finish_recording_txn(false);
                self.status_hint = "补录失败：目标片段内没有可写范围".to_owned();
                return;
            }
            let merged = match motiflow_audio::wav::punch_in_mono(
                base.as_ref(),
                empty_frames,
                replacement,
                prefix,
                capture_rate,
            ) {
                Ok(merged) => merged,
                Err(err) => {
                    self.finish_recording_txn(false);
                    self.status_hint = format!("补录失败：{err}");
                    return;
                }
            };
            let frames = merged.frames() as u64;
            (
                clip.start,
                core::AudioClip {
                    path: PathBuf::new(),
                    source_frame: 0,
                    frames,
                    file_frames: frames,
                    sample_rate: capture_rate,
                    channels: merged.channels,
                    gain_db: old.gain_db,
                    fade_in: old.fade_in,
                    fade_out: old.fade_out,
                },
                merged.samples,
            )
        } else {
            (
                rec.start_tick,
                core::AudioClip {
                    path: PathBuf::new(),
                    source_frame: 0,
                    frames,
                    file_frames: frames,
                    sample_rate: capture_rate,
                    channels: 1,
                    gain_db: 0.0,
                    fade_in: Tick::ZERO,
                    fade_out: Tick::ZERO,
                },
                samples,
            )
        };
        if let Err(err) = motiflow_audio::capture::write_pcm24(
            &rec.path,
            &output_samples,
            audio.channels,
            capture_rate,
        ) {
            let _ = std::fs::remove_file(&rec.path);
            self.finish_recording_txn(false);
            self.status_hint = format!("保存录音失败：{err}");
            return;
        }
        audio.path = project_dir
            .as_ref()
            .and_then(|dir| rec.path.strip_prefix(dir).ok())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| rec.path.clone());
        let length = self.project().audio_length_ticks(start_tick, &audio);
        let placed = if let Some((at, _)) = target {
            self.write_recording(|project| {
                edit::clips::replace_audio(project, at, audio, length).map(|_| at)
            })
            .and_then(|result| result.ok())
        } else {
            let clip_id = data::next_clip_id(self.project());
            let name = format!("录音 {}", clip_id.0);
            let clip = core::Clip::new_audio(clip_id, name, start_tick, length, audio);
            let end = clip.end();
            self.write_recording(|project| {
                if let Some(length) = project
                    .meter
                    .bar_start(data::tick_to_bars(project, end).ceil().max(1.0) as i64)
                    && length > project.length
                {
                    project.set_length(length);
                }
                edit::clips::add_clip(project, rec.track, clip).map(|(at, _)| at)
            })
            .and_then(|result| result.ok())
        };
        let Some(at) = placed else {
            let _ = std::fs::remove_file(&rec.path);
            self.finish_recording_txn(false);
            self.status_hint = "录音没有落进工程：目标轨已删除或被占用".to_owned();
            return;
        };
        self.finish_recording_txn(true);
        self.repair_refs();
        if let Some((ti, _)) = self.project().clip_index(at) {
            self.set_selected_track(ti);
        }
        self.request_audio_rebuild();
        let action = if rec.target.is_some() {
            "补录完成"
        } else {
            "录音完成"
        };
        self.status_hint = format!(
            "{action}：{:.2} 秒{}{}（Ctrl+Z 可撤销）",
            recorded_frames as f64 / f64::from(capture_rate.max(1)),
            if rec.offset_ms == 0 {
                String::new()
            } else {
                format!("，补偿 {:+} ms", rec.offset_ms)
            },
            if clipped > 0 {
                format!("，削顶 {clipped} 个采样")
            } else {
                String::new()
            }
        );
    }

    pub fn stop_recording(&mut self) {
        if self.audio_recording.is_some() {
            self.stop_audio_recording();
            return;
        }
        if !self.recording {
            return;
        }
        let stop_at = self
            .audio
            .as_ref()
            .map(|audio| audio.engine.position())
            .unwrap_or(self.record_start);
        // 先把音频线程已排队的事件取干净，再关闭录音，避免漏掉最后的 note-off。
        self.drain_recorded_events();
        if let Some(audio) = &self.audio {
            audio.engine.set_recording(None);
            audio.engine.stop();
        }
        self.panic_live_notes();
        self.recording = false;
        self.playing = false;
        let events = std::mem::take(&mut self.recorded_events);
        let record_base = self.record_base_clip.take();
        // 录音目标按引用解析：录的过程中删过别的片段也不会错位（下标版本要手工 -1）。
        let preview_clip = self.refs.record_clip.take();
        let preview_index = preview_clip.and_then(|at| self.project().clip_index(at));
        let Some(index) = preview_index
            .map(|(ti, _)| ti)
            .or_else(|| self.armed_track_index())
            .or_else(|| self.selected_track_index())
        else {
            self.finish_recording_txn(false);
            self.repair_refs();
            self.status_hint = "录音停止：没有录音目标轨".to_owned();
            // 录音期间被压住的改动要在这里补回音频，否则引擎永远停在旧快照。
            self.request_audio_rebuild();
            return;
        };
        if index >= self.project().tracks.len() {
            self.finish_recording_txn(false);
            self.repair_refs();
            self.request_audio_rebuild();
            return;
        }
        let meter = self
            .audio
            .as_ref()
            .map(|audio| &audio.snapshot().meter)
            .unwrap_or(&self.project().meter);
        let clip_id = preview_index
            .and_then(|(ti, ci)| {
                self.project()
                    .tracks
                    .get(ti)
                    .and_then(|track| track.clips.get(ci))
            })
            .map(|clip| clip.id)
            .unwrap_or_else(|| data::next_clip_id(self.project()));
        let (clip, note_count, event_count) = if let Some(base) =
            record_base.filter(|base| preview_index.is_some() && base.id == clip_id)
        {
            overdub_clip_from_events(&base, &events, stop_at, self.record_quantize_grid())
        } else {
            let clip = recording_clip_from_events(
                &events,
                self.record_start,
                stop_at,
                meter,
                data::project_bars(self.project()),
                clip_id,
                self.record_quantize_grid(),
            );
            let counts = (clip.notes.len(), clip.performance.len());
            (clip, counts.0, counts.1)
        };
        // 同一轨后面还有一块：录音长度夹到它的起点，别叠上去。
        let clip = clamp_to_next_clip(self.project(), index, clip);
        trace::trace(format!(
            "record: stop · events={} · notes={} · preview={preview_index:?} · start={:?} · stop_at={stop_at:?}",
            events.len(),
            clip.notes.len(),
            self.record_start
        ));
        if note_count == 0 && event_count == 0 {
            // 空录音/补录：整段事务作废。已有片段的旧内容不算本次新录内容。
            // 标题也不会因为「录了个寂寞」出现星号。
            self.finish_recording_txn(false);
            self.repair_refs();
            // 一条没收到，但如果有事件在途中丢了，就得说清「为什么什么都没录到」——
            // 光说「没有收到」会让用户以为设备没插好。
            self.status_hint = if self.record_drops.is_empty() {
                "录音停止：没有收到音符或表情事件".to_owned()
            } else {
                format!(
                    "录音停止：没有收到音符或表情事件{}",
                    self.record_loss_note()
                )
            };
            if self.audio_stale {
                self.request_audio_rebuild();
            }
            return;
        }
        let len_bars = data::tick_span_to_bars(self.project(), clip.start, clip.length)
            .round()
            .max(1.0) as i64;
        // 录音期间已经有一根临时 clip；原地收尾，避免停止时突然多出一根重复的。
        let existing_at = preview_index.and_then(|(ti, ci)| self.project().clip_ref(ti, ci));
        let placed = self
            .write_recording(move |project| match existing_at {
                Some(at) if clip.performance.is_empty() => {
                    // 没有新 CC 时保留旧演奏车道，但录音仍可能改变片段长度；
                    // 这正是 recorded 专用入口与普通 clip_write 的区别。
                    let performance = project.clip(at)?.performance.clone();
                    edit::performance::set_recorded_clip_content(
                        project,
                        at,
                        clip.notes.clone(),
                        performance,
                        clip.length,
                    )
                    .ok()
                    .map(|_| at)
                }
                Some(at) => edit::performance::set_recorded_clip_content(
                    project,
                    at,
                    clip.notes.clone(),
                    clip.performance.clone(),
                    clip.length,
                )
                .ok()
                .map(|_| at),
                None => {
                    let track_id = project.tracks.get(index)?.id;
                    edit::clips::add_clip(project, track_id, clip)
                        .ok()
                        .map(|(at, _)| at)
                }
            })
            .flatten();
        let Some(at) = placed else {
            self.finish_recording_txn(false);
            self.repair_refs();
            self.status_hint = "录音停止：目标轨不见了，这段录音没留下".to_owned();
            return;
        };
        // 刚写进去的引用还没提交，先解析成下标；解析不到就整段回滚。
        let Some((ti, ci)) = self.project().clip_index(at) else {
            self.finish_recording_txn(false);
            self.repair_refs();
            self.status_hint = "录音停止：片段落盘后找不到了".to_owned();
            return;
        };
        // 一段录音 = 一层撤销（预览里的空 clip 和录进来的音符一起进、一起出）。
        self.finish_recording_txn(true);
        self.set_selected_track(ti);
        self.set_editor_clip(ti, ci);
        self.editor_open = true;
        self.clear_note_selection();
        self.note_draw = None;
        // 只热更新这一轨的调度表：录音落盘不能整引擎重建，否则 Kontakt 实例
        // 会被销毁，用户已经选好的音色退回默认。只有在轨道集合/长度已经变了
        // 才退回完整重建。
        if !self.sync_audio_arrangement() {
            self.request_audio_rebuild();
        }
        // 丢了事件就不能只说「录音完成」：用户得知道这段录音少了东西，
        // 否则他会以为听到的就是全部（撤销也找不回没进录音的事件）。
        self.status_hint = format!(
            "录音完成：{note_count} 个音符 · {event_count} 条表情事件 · {len_bars} 小节{}{}",
            if self.record_quantize {
                format!(" · 已量化到 {} 拍", self.snap_beats)
            } else {
                String::new()
            },
            self.record_loss_note()
        );
    }

    /// 编辑落地之后：把事实交给音频侧，由它决定做多大动作。
    ///
    /// 重建只排队、不立刻做——同一帧里连做几次结构编辑，帧末只重建一次。
    fn after_edit(&mut self, changes: &edit::ChangeSet) {
        match crate::audio_controller::plan(changes) {
            AudioSync::Nothing => {}
            AudioSync::Realtime => self.sync_audio_realtime(changes),
            AudioSync::Timeline => {
                // 同一次提交可能同时带实时字段（例如改名 + 片段内容），先落实时
                // 部分，再换调度表；否则 Timeline 分支会把它们静默漏掉。
                self.sync_audio_realtime(changes);
                if !self.sync_audio_arrangement() {
                    self.request_audio_rebuild();
                }
            }
            AudioSync::Rebuild => self.request_audio_rebuild(),
        }
    }

    /// 只改实时字段：速度/拍号/循环区间/轨道名。不重载音源。
    fn sync_audio_realtime(&mut self, changes: &edit::ChangeSet) {
        let Some(audio) = &mut self.audio else {
            return;
        };
        audio.apply_realtime(changes, self.session.project());
    }

    /// 只把片段/音符调度表热更新进现有引擎。返回 `false` 表示轨道集合或长度
    /// 已经变了，必须退回整引擎重建。
    fn sync_audio_arrangement(&mut self) -> bool {
        if self.audio_closing {
            return true;
        }
        let Some(audio) = self.audio.as_mut() else {
            // 测试台/关闭音频时没有引擎；其它情况交给调用方排队重建。
            return !self.audio_enabled;
        };
        let synced = audio.sync_arrangement(self.session.project());
        if synced && self.audio_pending_job.is_none() && self.audio_in_flight.is_none() {
            // 引擎已经和当前工程一致，后续状态栏不再报「音频陈旧」。
            self.audio_stale = false;
        }
        synced
    }

    /// 开始一次手势（拖动）：只在这里拍一份工程快照，并拿到这次事务的句柄。
    ///
    /// 已经有事务开着（前一次拖动没收尾、正在录音）就**不生效**：起点只能有一份，
    /// 后开的那个必须让路，否则撤销会回不到真正的起点。调用方因此也不会拿到
    /// 句柄，后续 `write_project` 一律落空——那只控件的拖动就此作废。
    pub fn begin_gesture(&mut self, kind: GestureKind) {
        if self.gesture_txn.is_some() {
            return;
        }
        if let Some(txn) = self.session.begin(&self.refs) {
            self.gesture_txn = Some(txn);
            self.gesture_kind = Some(kind);
        }
    }

    /// 记下「这次手势是哪个控件开的」。推子/滑杆在 `drag_started` 时顺手记一下，
    /// 之后 egui 因为别的按键松手把 `dragged` 清掉，也还能认出「我还按着」。
    pub fn claim_gesture(&mut self, owner: egui::Id) {
        if self.gesture_txn.is_some() {
            self.gesture_owner = Some(owner);
        }
    }

    /// 这个控件是不是当前这次手势的主人。
    pub fn owns_gesture(&self, owner: egui::Id) -> bool {
        self.gesture_owner == Some(owner)
    }

    /// 有没有用户手势在跑（录音不算）。
    pub fn in_gesture(&self) -> bool {
        self.gesture_kind.is_some()
    }

    /// 手势收尾：真改了才记一层，没改什么都不留。返回是否产生了历史层。
    pub fn commit_gesture(&mut self) -> bool {
        self.gesture_owner = None;
        let (Some(txn), Some(kind)) = (self.gesture_txn.take(), self.gesture_kind.take()) else {
            self.gesture_txn = None;
            self.gesture_kind = None;
            return false;
        };
        let commit = self.session.commit_with_changes(txn);
        if commit.changed {
            // 这里已有完整工程同步路径；placement diff 供事实/revision 消费，
            // 不能拿局部 diff 替换 notes/performance 手势的音频同步。
            self.sync_after_gesture(kind);
        }
        commit.changed
    }

    /// 手势取消（Esc / 拖动中按撤销）：工程和编辑目标回起点，不占历史。
    pub fn cancel_gesture(&mut self) -> bool {
        self.gesture_owner = None;
        let (Some(txn), Some(kind)) = (self.gesture_txn.take(), self.gesture_kind.take()) else {
            self.gesture_txn = None;
            self.gesture_kind = None;
            return false;
        };
        if !self.session.cancel(txn, &mut self.refs) {
            return false;
        }
        self.repair_refs();
        self.clear_note_selection();
        self.sync_after_gesture(kind);
        true
    }

    /// 手势落地/回退之后同步音频：结构类重建；实时类只把参数推回引擎
    /// （推子撤销不能重载采样器，否则会「界面回原位、声音卡一下」）。
    fn sync_after_gesture(&mut self, kind: GestureKind) {
        match kind {
            GestureKind::Structure => {
                if !self.sync_audio_arrangement() {
                    self.request_audio_rebuild();
                }
            }
            GestureKind::Realtime => self.push_realtime_params(),
            GestureKind::ProjectOnly => {}
        }
    }

    /// 把工程里的实时参数（音量/声像/静音/独奏/循环）重新推给引擎。
    fn push_realtime_params(&mut self) {
        if self.audio.is_none() {
            return;
        }
        for index in 0..self.session.project().tracks.len() {
            self.sync_track_mix(index);
        }
        let ids: Vec<_> = self
            .session
            .project()
            .tracks
            .iter()
            .map(|track| track.id)
            .collect();
        for id in ids {
            self.sync_track_automation(id);
        }
        let loop_range = self.session.project().loop_range;
        if let Some(audio) = &mut self.audio {
            audio.set_loop_range(loop_range);
        }
    }

    /// 把所有进行中的手势状态清掉（取消时用）。
    fn drop_gesture_ui(&mut self) {
        self.clip_drag = None;
        self.track_drag = None;
        self.note_drag = None;
        self.note_draw = None;
        self.marker_drag = None;
        self.loop_drag = None;
        self.lane_drag = None;
        self.lane_marquee = None;
        self.lane_value_edit = None;
        self.automation_drag = None;
        self.automation_click = None;
        // 速度点拖动也是事务：取消手势之后必须一起丢掉，否则下一帧还会
        // 拿旧快照继续写，并把状态栏的「已取消拖动」覆盖成「松手落地」。
        self.tempo_drag = None;
    }

    /// 丢掉手势句柄**但不回退工程**。
    ///
    /// 只在工程已经被 `Session::reset` 换掉之后用：`cancel_gesture()` 会把事务
    /// 起点那份**旧工程快照**恢复回来，换工程之后再调等于把新工程又换回去。
    fn discard_gesture_handle(&mut self) {
        self.gesture_txn = None;
        self.gesture_kind = None;
        self.gesture_owner = None;
    }

    /// 清掉与「当前编辑片段」绑定的表情车道选区与手势。
    ///
    /// 片段换了（或整份工程换了）之后 `lane_selection` 里的下标指的是旧片段的
    /// `clip.performance`，`lane_drag` / `lane_marquee` / `lane_value_edit` 握着
    /// 旧片段的坐标和事务起点：留着它们，Delete 会删新数据、松手会把旧手势
    /// 提交到新片段上。`lane_resize` 不属于片段（只是车道高度），不在这里清。
    fn clear_lane_interaction(&mut self) {
        self.clear_lane_selection();
        self.lane_drag = None;
        self.lane_marquee = None;
        self.lane_value_edit = None;
    }

    /// 帧末兜底：指针一松，还开着的手势必须收尾。
    ///
    /// 各控件的 `drag_stopped` 分支只覆盖「控件这一帧还画得出来」的情况。
    /// 拖到视口外、滚动走、拖的过程中那个控件被删掉，`Response` 就不存在了，
    /// 那些分支永远不会执行——事务会一直挂着，下一次编辑撞上 `Busy`，
    /// 而用户看到的是「点啥都没反应」。这里只看指针，不看控件，收得住。
    fn settle_open_transaction(&mut self, ctx: &egui::Context) {
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        if !settle_due(self.recording, self.session.is_open(), primary_down) {
            return;
        }
        if self.gesture_kind.is_none() {
            // 开着事务却没有手势类型：只可能是某处漏了 begin。
            // 按取消处理，别让工程卡在「谁也改不动」的状态里。
            if let Some(txn) = self.gesture_txn.take() {
                self.session.cancel(txn, &mut self.refs);
            }
            return;
        }
        self.drop_gesture_ui();
        self.commit_gesture();
    }

    /// 排队一次音频重建；真正派发在帧末的 [`App::flush_audio`]。
    /// 在途构建期间只保留最新 pending，不并行加载多份大 SFZ。
    fn request_audio_rebuild(&mut self) {
        if self.audio_closing {
            return;
        }
        self.audio_pending_rebuild = true;
        self.audio_stale = true;
        if self.audio_pending_job.is_none() {
            // 如果这次编辑发生在设备切换的在途阶段，最终构建仍要承担那次
            // 设置操作的成功落盘/失败回退，不能把上下文降成普通 Rebuild。
            let operation = self
                .audio_in_flight
                .as_ref()
                .map(|job| job.operation.clone())
                .unwrap_or(AudioOperation::Rebuild);
            self.audio_next_generation += 1;
            self.audio_pending_job = Some(AudioJob {
                generation: self.audio_next_generation,
                operation,
            });
        }
    }

    /// 帧末统一派发。同一帧多次结构编辑只生成一个任务；录音期间继续守住
    /// 旧行为，只记 `audio_stale`，停止后按最终快照构建。
    fn flush_audio(&mut self) {
        if self.audio_closing || !self.audio_pending_rebuild {
            return;
        }
        if self.recording {
            self.audio_stale = true;
            return;
        }
        self.audio_pending_rebuild = false;
        if self.audio_in_flight.is_some() {
            return;
        }
        if let Some(job) = self.audio_pending_job.take() {
            self.dispatch_audio_build(job);
        }
    }

    pub fn restart_audio(&mut self) {
        self.restart_audio_with(AudioOperation::Rebuild);
    }

    fn restart_audio_with(&mut self, operation: AudioOperation) {
        if !self.audio_enabled || self.audio_closing {
            self.audio_pending_rebuild = false;
            self.audio_pending_job = None;
            return;
        }
        if matches!(operation, AudioOperation::ManualRestart) {
            self.host_crash_streak = 0;
            self.last_host_crash = None;
            self.audio_safe_mode = false;
        }
        self.audio_next_generation += 1;
        self.audio_pending_job = Some(AudioJob {
            generation: self.audio_next_generation,
            operation,
        });
        self.audio_pending_rebuild = true;
        self.audio_stale = true;
        self.flush_audio();
    }

    pub fn audio_is_loading(&self) -> bool {
        self.audio_pending_rebuild
            || self.audio_pending_job.is_some()
            || self.audio_in_flight.is_some()
    }

    pub fn undo(&mut self) {
        if self.recording {
            self.status_hint = "录音中不能撤销，先停止录音".to_owned();
            return;
        }
        if self.in_gesture() {
            self.cancel_gesture();
            self.drop_gesture_ui();
            self.status_hint = "已取消拖动".to_owned();
            return;
        }
        let Some(changes) = self.session.undo(&mut self.refs) else {
            self.status_hint = "没有可撤销的操作".to_owned();
            return;
        };
        self.after_project_change(&changes);
        self.status_hint = "已撤销".to_owned();
    }

    pub fn redo(&mut self) {
        if self.recording || self.in_gesture() {
            return;
        }
        let Some(changes) = self.session.redo(&mut self.refs) else {
            self.status_hint = "没有可重做的操作".to_owned();
            return;
        };
        self.after_project_change(&changes);
        self.status_hint = "已重做".to_owned();
    }

    /// 撤销 / 重做之后：整份快照换进来了，片段内下标一律作废。
    fn after_project_change(&mut self, changes: &edit::ChangeSet) {
        // 整份快照换进来了：音符下标一律不可信，选择无条件清掉。
        self.clear_note_selection();
        self.clear_lane_interaction();
        self.automation_drag = None;
        self.automation_click = None;
        self.note_drag = None;
        self.note_draw = None;
        // 撤销/重做换进来的引用可能是旧快照里的：解析不到就按统一规则回退，
        // 保证选中轨和编辑目标都不悬空。
        self.repair_refs();
        // 撤销之后卷帘常会回到「撤销前那块」（比如撤销一次删除），选中集合却还停在
        // 退过去的那块上——白描边与正在编的片段对不上。这里把集合对齐到编辑目标。
        self.sync_clip_selection_to_editor();
        self.prune_automation_open();
        self.after_edit(changes);
    }

    // ---------------------------------------------------------------- 工程视图

    /// 工程只读视图：UI 里所有读都走这里。
    ///
    /// 写只有两条路，都在 `Session` 里：一次性编辑走 `session.apply`（`edit::*`
    /// 纯函数），连续改动走 [`App::write_project`]。**没有** `&mut Project` 出口。
    pub fn project(&self) -> &core::Project {
        self.session.project()
    }

    /// 事务里改工程：拖动、录音的每一帧都从这里写。
    ///
    /// 只认**当前用户手势**那次事务的句柄。没手势（或手势已被 Esc 取消、
    /// 或当前开着的是录音事务）就返回 `None`、什么也不改：
    /// - Esc 取消之后指针还按着，后续帧 `dragged()` 仍然成立 → 写不进去；
    /// - 取消之后按 R 开始录音，那只旧推子同样写不进录音。
    pub fn write_project<R>(&mut self, f: impl FnOnce(&mut core::Project) -> R) -> Option<R> {
        let txn = self.gesture_txn?;
        self.session.write(txn, f)
    }

    /// 录音事务里的写：只有录音自己（预览片段更新、收尾落盘）能用。
    ///
    /// 和 `write_project` 分开是关键——手势和录音各有各的句柄，
    /// 谁也写不进对方那段。
    fn write_recording<R>(&mut self, f: impl FnOnce(&mut core::Project) -> R) -> Option<R> {
        let txn = self.record_txn?;
        self.session.write(txn, f)
    }

    /// 收掉录音事务：`keep` 为真时记一层，否则回滚。句柄一起清。
    ///
    /// 返回是否真的动了工程（回滚时 = 是否真的退回去过）。
    fn finish_recording_txn(&mut self, keep: bool) -> bool {
        self.record_base_clip = None;
        let Some(txn) = self.record_txn.take() else {
            return false;
        };
        if keep {
            self.session.commit(txn)
        } else {
            self.session.cancel(txn, &mut self.refs)
        }
    }

    // ---------------------------------------------------------------- 工程存盘

    pub fn is_dirty(&self) -> bool {
        // 插件 GUI 改参数不算工程编辑（不进 undo），但状态需要写盘，所以也
        // 参与「该不该提示保存」。
        self.session.is_dirty() || self.plugin_state_dirty
    }

    pub fn project_name(&self) -> String {
        self.project_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名工程".to_owned())
    }

    pub fn window_title(&self) -> String {
        let dirty = if self.is_dirty() { " *" } else { "" };
        format!("Motiflow — {}{dirty}", self.project_name())
    }

    /// 新建工程。有未保存改动时先弹确认。
    pub fn new_project(&mut self) {
        self.request_action(PendingAction::NewProject);
    }

    /// 事务没收尾时，文件类操作一律拒绝，并把原因写进状态栏。
    ///
    /// 为什么不是「先提交再存」：按下 Ctrl+S 那一刻工程是拖到一半的中间态，
    /// 用户要的多半不是它。为什么三个入口都要查：`save_project` 在没有路径时
    /// 会转去 `save_as_dialog`，只守住 `save_project_to` 的话，没存过的工程
    /// 照样会弹出系统另存为对话框——看起来就是「根本没拒绝」。
    /// 打开/导入也是同一类：系统对话框会把帧循环停住，松手事件可能收不到。
    fn file_action_blocked(&mut self) -> bool {
        if !self.session.is_open() {
            return false;
        }
        let text = if self.recording {
            "正在录音，先停止录音再保存/打开".to_owned()
        } else {
            "正在拖动，先松开鼠标再保存/打开".to_owned()
        };
        self.refuse(text);
        trace::trace("file: 被拒（事务未收尾）");
        true
    }

    /// 拒绝类提示：说出来，并且这一帧不许被拖动反馈盖掉
    /// （推子/声像/段落拖动每帧都在改状态栏，不锁住就等于没说）。
    fn refuse(&mut self, text: String) {
        self.status_hint = text;
        self.hint_locked = true;
    }

    /// 编辑失败：状态栏那句话就是用户看到的全部，同样不许被拖动反馈盖掉。
    /// 最典型的是 `EditError::Busy`——拖动中按 Delete，得让人看见为什么没反应。
    fn note_edit_error(&mut self, err: &edit::EditError) {
        self.refuse(err.to_string());
    }

    /// 拖动反馈（音量百分比、声像、标记挪到第几小节）：每帧都在刷。
    /// 被拒绝的那一帧让路，否则用户根本看不到「为什么没反应」。
    pub fn transient_hint(&mut self, text: String) {
        if !self.hint_locked {
            self.status_hint = text;
        }
    }

    /// 「导入音源…」：系统对话框选 `.sfz` 音色或 `.vst3` 插件文件，
    /// 登记后直接挂到选中轨（挂成哪种由扩展名决定，见 [`crate::storage::is_vst3_path`]）。
    pub fn open_import_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(path) = crate::dialogs::pick_instrument(self.settings.instrument_dir()) {
            self.import_instrument(&path);
        }
    }

    /// 「导入音源目录…」：选一个目录，把里面的 `.sfz` 全部登记。
    pub fn open_import_dir_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(dir) = crate::dialogs::pick_instrument_dir(self.settings.instrument_dir()) {
            self.import_instrument(&dir);
        }
    }

    /// 「导入 VST3 插件…」：系统对话框选 `.vst3` / `.vst3plugin` 文件，登记后挂到选中轨。
    ///
    /// Windows 上插件就是一个文件（`Kontakt 8.vst3`），这也是最常见的用法。
    pub fn open_import_vst3_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(path) = crate::dialogs::pick_vst3_plugin(self.settings.instrument_dir()) {
            self.import_instrument(&path);
        }
    }

    /// 「导入 VST3 插件目录…」：选一个 `.vst3` bundle 目录，整体登记成一条。
    ///
    /// macOS 的 `.vst3` 都是 bundle 目录；Windows 也有按目录分发的安装包。
    pub fn open_import_vst3_bundle_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(dir) = crate::dialogs::pick_vst3_bundle(self.settings.instrument_dir()) {
            if !storage::is_vst3_path(&dir) {
                // 选了个普通目录：里面是采样库就按音色扫，不是就明确说一句，
                // 免得用户以为「导入成功但列表里没有」。
                self.status_hint = format!(
                    "{} 不是 .vst3 插件目录；导入音色请用 文件 → 导入音源目录…",
                    dir.display()
                );
                return;
            }
            self.import_instrument(&dir);
        }
    }

    /// 打开选中轨 VST3 插件的界面窗口（插件自己的编辑器，不是我们画的）。
    ///
    /// 引擎在音频侧持有插件实例，所以这事只能交给它做：UI 侧只负责找到轨 ID、
    /// 确认这一轨确实是 VST3，然后把结果说给状态栏。三种失败各有各的话：
    /// 没选中轨 / 不是 VST3 / 引擎还没起来或插件没加载。
    pub fn open_selected_vst3_editor(&mut self) {
        let Some(index) = self.selected_track_index() else {
            self.status_hint = "先选一条轨道，再打开插件界面".to_owned();
            return;
        };
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let track_id = track.id;
        let track_name = track.name.clone();
        if !matches!(&track.instrument, core::Instrument::Vst3 { .. }) {
            self.status_hint = format!("{track_name} 上不是 VST3 插件，没有插件界面");
            return;
        }
        self.status_hint = match self.open_vst3_editor_for_track(track_id, &track_name) {
            Ok(()) => format!("已打开插件界面：{track_name}"),
            Err(err) => format!("打不开「{track_name}」的插件界面：{err}"),
        };
    }

    /// 只负责向音频侧请求打开某一轨的 VST3 编辑器；状态栏由调用方决定。
    fn open_vst3_editor_for_track(
        &mut self,
        track_id: TrackId,
        track_name: &str,
    ) -> Result<(), String> {
        #[cfg(feature = "vst3")]
        {
            let Some(audio) = self.audio.as_mut() else {
                return Err("音频引擎还没就绪".to_owned());
            };
            audio
                .engine
                .open_vst3_editor(track_id, track_name)
                .map_err(|err| format!("{track_name}: {err}"))?;
            self.open_vst3_tracks.insert(track_id);
            Ok(())
        }
        #[cfg(not(feature = "vst3"))]
        {
            let _ = (track_id, track_name);
            Err("这个构建没有启用 VST3".to_owned())
        }
    }

    /// 「打开工程…」：系统对话框选文件，有未保存改动时先过确认弹窗。
    pub fn open_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(path) = crate::dialogs::pick_project() {
            self.request_action(PendingAction::Open(path));
        }
    }

    /// 「另存为…」：系统对话框选路径后直接写盘。
    pub fn save_as_dialog(&mut self) {
        let name = self.project_name();
        self.save_as_with_picker(|| crate::dialogs::pick_save_path(&name));
    }

    /// 把原生对话框结果接入保存；测试注入 `None`，走真实的取消分支。
    fn save_as_with_picker(&mut self, pick: impl FnOnce() -> Option<PathBuf>) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(path) = pick() {
            self.save_project_to(&path);
        } else if self.save_then.take().is_some() {
            // 取消的是「保存并继续」整件事，不能把旧 Quit/Open 留到下一次普通保存。
            self.status_hint = "已取消保存，后续操作未执行".to_owned();
        }
    }

    /// 「导出音频…」：打开选项弹窗。录音/拖动/已有导出时拒绝。
    pub fn open_export_dialog(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if self.export_job.is_some() {
            self.refuse("已经在导出了，等它结束或先取消".to_owned());
            return;
        }
        let sample_rate = self.default_export_sample_rate();
        let mut dialog = ExportDialog::from_prefs(
            sample_rate,
            self.settings.export_bits(),
            self.settings.export_format(),
            self.settings.export_stems(),
            self.settings.export_tail(),
        );
        dialog.file_name = self.export_default_name();
        dialog.folder = self.export_default_folder();
        self.export_dialog = Some(dialog);
        self.menu_open = None;
        trace::trace("export: 打开导出弹窗");
    }

    /// 默认采样率跟当前引擎走；不在候选里就用 48 kHz，不造一档奇怪的数字。
    fn default_export_sample_rate(&self) -> u32 {
        let rate = self
            .audio
            .as_ref()
            .map(|audio| audio.engine.sample_rate())
            .or_else(|| self.settings.sample_rate());
        rate.filter(|rate| ExportDialog::SAMPLE_RATES.contains(rate))
            .unwrap_or(48_000)
    }

    /// 文件 →「打开导出文件夹」：打开最近一次导出所在目录。
    pub fn reveal_last_export(&mut self) {
        let Some(path) = self.last_export_path.clone() else {
            self.status_hint = "还没有导出过文件".to_owned();
            return;
        };
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        };
        if !crate::dialogs::reveal_in_file_manager(&dir) {
            self.status_hint = format!("打不开文件管理器：{}", dir.display());
        }
    }

    /// 文件 →「导出 MIDI…」：直接写 type 1 的 .mid（速度/拍号/段落/和弦标记都在里面）。
    pub fn export_midi(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        let dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
        let Some(path) = crate::dialogs::pick_midi_path(&self.project_name(), dir.as_deref())
        else {
            self.status_hint = "已取消导出 MIDI".to_owned();
            return;
        };
        let (bytes, report) = motiflow_core::midi::smf(self.project());
        match std::fs::write(&path, &bytes) {
            Ok(()) => {
                self.status_hint = format!(
                    "已导出 MIDI：{}（{} 条轨 / {:.1} KB）{}",
                    path.display(),
                    report.tracks,
                    bytes.len() as f64 / 1024.0,
                    if report.audio_tracks > 0 {
                        format!(
                            " · {} 条音频轨（{} 个波形片段）没有写进 MIDI",
                            report.audio_tracks, report.audio_clips
                        )
                    } else {
                        String::new()
                    }
                );
                trace::trace("export: MIDI 完成");
            }
            Err(err) => self.refuse(format!("写 MIDI 失败：{}（{err}）", path.display())),
        }
    }

    /// 默认文件名：工程名去掉不能进文件名的字符。
    fn export_default_name(&self) -> String {
        let name = self.project_name();
        sanitize_file_name(if name.trim().is_empty() {
            "未命名工程"
        } else {
            &name
        })
    }

    /// 默认输出目录：工程目录 → 默认工程目录。
    fn export_default_folder(&self) -> Option<PathBuf> {
        self.project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .or_else(|| Some(crate::storage::default_dir()))
    }

    /// 对话框当前要写的目录。
    pub fn export_folder(&self, dialog: &ExportDialog) -> PathBuf {
        dialog
            .folder
            .clone()
            .or_else(|| self.export_default_folder())
            .unwrap_or_else(crate::storage::default_dir)
    }

    /// 面板上的「更改…」：只换目录，不启动导出。
    pub fn choose_export_folder(&mut self) {
        let Some(dialog) = self.export_dialog.clone() else {
            return;
        };
        let start = self.export_folder(&dialog);
        self.choose_export_folder_with(|| crate::dialogs::pick_export_dir(Some(&start)));
    }

    fn choose_export_folder_with(&mut self, pick: impl FnOnce() -> Option<PathBuf>) {
        let Some(dir) = pick() else {
            return;
        };
        if let Some(dialog) = self.export_dialog.as_mut() {
            dialog.folder = Some(dir);
        }
    }

    /// 面板上的「导出」：路径由面板里的文件名 + 目录算出来，直接开跑。
    pub fn start_export_now(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if self.export_job.is_some() {
            self.refuse("已经在导出了，等它结束或先取消".to_owned());
            return;
        }
        let Some(dialog) = self.export_dialog.clone() else {
            return;
        };
        let target = self.export_target(&dialog);
        if target_exists(&dialog, &target) {
            // 不自动改名、也不默默覆盖：先问一次（和系统「另存为」同一个语义）。
            self.export_confirm = Some(ExportConfirm { dialog, target });
            return;
        }
        self.start_export(dialog, target);
    }

    /// 面板填出来的最终路径：分轨是目录，单文件是 `目录/文件名.扩展名`。
    fn export_target(&self, dialog: &ExportDialog) -> PathBuf {
        let folder = self.export_folder(dialog);
        if dialog.stems {
            return folder;
        }
        let name = if dialog.file_name.trim().is_empty() {
            self.export_default_name()
        } else {
            sanitize_file_name(dialog.file_name.trim())
        };
        folder.join(format!("{name}.{}", dialog.format.extension()))
    }

    /// 覆盖确认里选「覆盖」：原路径直接开跑（导出仍是原子替换）。
    pub fn confirm_export_overwrite(&mut self) {
        let Some(confirm) = self.export_confirm.take() else {
            return;
        };
        self.start_export(confirm.dialog, confirm.target);
    }

    /// 覆盖确认里选「另存为」：单文件加 `-001`；分轨没有「换名」这个概念。
    pub fn confirm_export_rename(&mut self) {
        let Some(confirm) = self.export_confirm.take() else {
            return;
        };
        let target = if confirm.dialog.stems {
            confirm.target
        } else {
            unique_path(confirm.target)
        };
        self.start_export(confirm.dialog, target);
    }

    /// 覆盖确认里选「取消」：回到导出面板，选项原样保留。
    pub fn cancel_export_confirm(&mut self) {
        if let Some(confirm) = self.export_confirm.take() {
            self.export_dialog = Some(confirm.dialog);
        }
    }

    fn start_export(&mut self, dialog: ExportDialog, path: PathBuf) {
        self.settings.set_export_prefs(
            dialog.sample_rate,
            dialog.encoding.bits(),
            dialog.format.extension(),
            dialog.tail_seconds,
            dialog.stems,
        );
        self.save_settings();
        let project = self.project().clone();
        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
        let gains = self.instruments.engine_gains();
        let options = ExportOptions {
            sample_rate: dialog.sample_rate,
            // 压缩格式统一渲染 24 位 WAV 再编码；
            encoding: if dialog.format == crate::export_job::AudioFormat::Wav {
                dialog.encoding
            } else {
                WavEncoding::Pcm24
            },
            range: dialog.range,
            tail_seconds: dialog.tail_seconds,
            // 和播放一致：主推子 + 限幅开关都取当前设置。
            master_gain: self.settings.master_gain(),
            limiter: self.settings.limiter(),
            state_dirs: Some(self.audio_state_dirs.clone()),
        };
        let repaint = Arc::clone(&self.repaint);
        if dialog.stems {
            self.start_export_stems(path, options);
            return;
        }
        match ExportJob::start(
            project,
            project_dir,
            gains,
            path.clone(),
            options,
            dialog.format,
            move || repaint(),
        ) {
            Ok(job) => {
                self.status_hint = format!("正在导出：{}", path.display());
                self.export_job = Some(job);
                self.export_dialog = None;
                trace::trace("export: 开始");
            }
            Err(err) => {
                self.refuse(format!("导不出来：{err}"));
            }
        }
    }

    /// 分轨导出：和混音导出同一套进度/取消，只是 worker 换成分轨。
    fn start_export_stems(&mut self, dir: PathBuf, options: ExportOptions) {
        let project = self.project().clone();
        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
        let gains = self.instruments.engine_gains();
        let repaint = Arc::clone(&self.repaint);
        match ExportJob::start_stems(
            project,
            project_dir,
            gains,
            dir.clone(),
            options,
            move || repaint(),
        ) {
            Ok(job) => {
                self.status_hint = format!("正在导出分轨：{}", dir.display());
                self.export_job = Some(job);
                self.export_dialog = None;
                trace::trace("export: 分轨开始");
            }
            Err(err) => {
                self.refuse(format!("导不出来：{err}"));
            }
        }
    }

    /// 每帧 poll 一次：完成/失败/取消都落到状态栏，任务随即释放。
    fn poll_export(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.export_job.as_ref().and_then(ExportJob::poll) else {
            if self.export_job.is_some() {
                // 后台线程不会自己刷帧：导出期间保持 ~20 fps 的进度刷新。
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            return;
        };
        let Some(job) = self.export_job.take() else {
            return;
        };
        match outcome {
            ExportOutcome::Done(done) => {
                let summary = done.summary;
                let format = done.format.label();
                let offline = summary
                    .statuses
                    .iter()
                    .filter(|status| matches!(status.source, SourceStatus::Offline { .. }))
                    .count();
                let peak = if summary.peak <= 1e-6 {
                    "静音".to_owned()
                } else {
                    data::db_text(summary.peak)
                };
                self.status_hint = format!(
                    "导出完成：{}（{:.1}s / {format} / {} Hz / 峰值 {peak}）{}",
                    summary.path.display(),
                    summary.duration_sec,
                    summary.sample_rate,
                    if offline > 0 {
                        format!("，{offline} 轨离线未进文件")
                    } else {
                        String::new()
                    }
                );
                self.last_export_path = Some(summary.path.clone());
                trace::trace("export: 完成");
            }
            ExportOutcome::DoneStems(stems) => {
                self.status_hint = format!(
                    "分轨导出完成：{} 个文件 → {}（峰值 {}）",
                    stems.stems.len() + 1,
                    stems.mix.path.parent().unwrap_or(&stems.mix.path).display(),
                    if stems.mix.peak <= 1e-6 {
                        "静音".to_owned()
                    } else {
                        data::db_text(stems.mix.peak)
                    }
                );
                self.last_export_path = Some(stems.mix.path.clone());
                trace::trace("export: 分轨完成");
            }
            ExportOutcome::Cancelled => {
                self.status_hint = "已取消导出（没有写文件）".to_owned();
                trace::trace("export: 取消");
            }
            ExportOutcome::Failed(err) => {
                self.status_hint = format!("导出失败：{err}");
                trace::trace("export: 失败");
            }
        }
        drop(job);
        ctx.request_repaint();
    }

    /// 取消正在跑的导出。`.part` 由音频 crate 收尾删除，旧文件不受影响。
    pub fn cancel_export(&mut self) {
        let Some(job) = &self.export_job else {
            return;
        };
        if job.cancel_requested() {
            return;
        }
        job.cancel();
        self.status_hint = "正在取消导出…".to_owned();
        trace::trace("export: 请求取消");
    }

    pub fn save_project(&mut self) {
        if self.file_action_blocked() {
            return;
        }
        if let Some(path) = self.project_path.clone() {
            self.save_project_to(&path);
        } else {
            self.save_as_dialog();
        }
    }

    /// 会丢改动的操作先问一句；工程没改就直接做。
    pub fn request_action(&mut self, action: PendingAction) {
        if self.is_dirty() {
            self.pending = Some(action);
        } else {
            self.perform_action(action);
        }
    }

    /// 确认弹窗的「保存并继续」：有路径直接存，没路径就先弹另存为。
    pub fn save_pending_and_continue(&mut self) {
        let Some(action) = self.pending.take() else {
            return;
        };
        match self.project_path.clone() {
            Some(path) => {
                if !self.save_project_to(&path) {
                    // 保存失败：把确认弹窗放回去，让用户改路径或放弃。
                    self.pending = Some(action);
                } else {
                    self.perform_action(action);
                }
            }
            None => {
                self.save_then = Some(action);
                self.save_as_dialog();
            }
        }
    }

    /// 确认弹窗的「放弃修改」。
    pub fn discard_pending(&mut self) {
        if let Some(action) = self.pending.take() {
            self.perform_action(action);
        }
    }

    pub fn cancel_pending(&mut self) {
        self.pending = None;
        self.status_hint = "已取消".to_owned();
    }

    /// 插件状态警告里点「仍然退出」：再走未保存改动那层（如果有）。
    pub fn confirm_plugin_state_close(&mut self) {
        self.plugin_state_close_prompt = false;
        if self.is_dirty() || self.recording || self.audio_recording.is_some() {
            self.pending = Some(PendingAction::Quit);
        } else {
            self.perform_action(PendingAction::Quit);
        }
    }

    pub fn cancel_plugin_state_close(&mut self) {
        self.plugin_state_close_prompt = false;
        self.status_hint = "已取消退出".to_owned();
    }

    fn perform_action(&mut self, action: PendingAction) {
        // 录音先收尾（它会提交自己那份事务），再收手势——顺序反了会把
        // 录音的预览片段当成「拖到一半」取消掉。
        if self.recording {
            self.stop_recording();
        }
        // 手势没结束就换工程，base 和当前工程的关系会说不清。
        self.cancel_gesture();
        self.drop_gesture_ui();
        match action {
            PendingAction::NewProject => {
                // 上面已经收掉了录音和手势，这里拒绝只可能是内部漏了收尾；
                // 宁可什么都不做，也不能把「事务起点指向旧工程」留着。
                if !self.session.reset(data::new_project()) {
                    self.status_hint = "还有操作没收尾，没有新建".to_owned();
                    return;
                }
                self.carried_plugin_states.clear();
                self.replace_project(None);
                // rebuild 失败时 status_hint 里是「音频重建失败：…」，别用这句把它盖掉——
                // 盖掉的后果是用户看到一切正常、却怎么按都没声音。
                if self.audio.is_some() {
                    self.status_hint = "新建工程（未保存）".to_owned();
                }
                trace::trace(format!(
                    "new_project: tracks={} audio={} hint={}",
                    self.project().tracks.len(),
                    self.audio.is_some(),
                    self.status_hint
                ));
            }
            PendingAction::Open(path) => {
                self.open_project(&path);
            }
            PendingAction::Quit => {
                self.prepare_to_close();
                // 真正关窗在 `ui()` 里发 Close，这里只放行下一次 close_requested。
                self.allow_close = true;
                self.close_now = true;
            }
        }
    }

    fn prepare_to_close(&mut self) {
        // 导出先停：取消位每块检查一次，等一小会儿让 worker 删掉 `.part`。
        if let Some(job) = self.export_job.take() {
            crate::export_job::wait_for_shutdown(job, Duration::from_secs(2));
        }
        self.audio_closing = true;
        if let Some(mut audio) = self.audio.take() {
            audio.engine.pause();
            audio.engine.stop();
            audio.engine.close_vst3_editors();
            // 先把实例、cpal 流和插件模块在 UI 线程上顺序释放，再停 VST3 UI 线程；
            // 反过来会让 ExitDll 后的泵线程访问已卸载的插件窗口。
            drop(audio);
        }
        if let Some(mut loader) = self.audio_loader.take() {
            loader.shutdown();
        }
        motiflow_audio::shutdown_vst3_host();
        self.playing = false;
        self.audio_resume.playing = false;
        self.audio_pending_rebuild = false;
        self.audio_pending_job = None;
        self.panic_live_notes();
        // 主动断开 MIDI，既结束系统回调，也再发一次可靠的全局清音。
        self.midi.disconnect();
    }

    /// 关窗前拦一次：有未保存改动就先弹确认，用户确认后才真正退出。
    pub fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.allow_close {
            self.prepare_to_close();
            return;
        }
        // 录音事务本身没有改工程数据，`is_dirty()` 可能还是 false；但关窗会
        // 直接拆音频宿主，必须先把录音收尾/让用户决定保存，不能留半截 take。
        if self.recording || self.audio_recording.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.pending != Some(PendingAction::Quit) {
                self.pending = Some(PendingAction::Quit);
            }
            return;
        }
        // 插件状态无法保存/恢复时，先让用户看到具体哪几轨；确认后再走
        // 「未保存改动」那层。顺序反过来，保存/放弃会直接退出，警告就没了。
        if !self.plugin_state_issues.is_empty() && !self.plugin_state_close_prompt {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.plugin_state_close_prompt = true;
            return;
        }
        if !self.is_dirty() {
            // 没改动就直接关，不必再弹一层；输出和 MIDI 仍要显式收尾。
            self.prepare_to_close();
            self.allow_close = true;
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if self.pending != Some(PendingAction::Quit) {
            self.pending = Some(PendingAction::Quit);
        }
    }

    pub fn save_project_to(&mut self, path: &std::path::Path) -> bool {
        self.save_project_to_with_recent(path, &storage::recent_file())
    }

    /// 保存的完整实现；recent 路径可注入，测试不必碰开发者配置目录。
    fn save_project_to_with_recent(
        &mut self,
        path: &std::path::Path,
        recent_file: &std::path::Path,
    ) -> bool {
        // 事务没收尾就存，会把「拖动到一半的内容」写进文件，然后把保存点记在
        // 拖动前那个状态号上——之后松手提交、撤销，星号全对不上。
        if self.file_action_blocked() {
            return false;
        }
        // 另存为换目录时把音频素材一起搬过去，工程里仍写新目录下的相对路径。
        let mut snapshot = self.project().clone();
        if let Err(err) = materialize_audio_assets(
            &mut snapshot,
            self.project_path.as_deref().and_then(Path::parent),
            path,
        ) {
            self.status_hint = format!("保存失败：{err}");
            return false;
        }
        snapshot.ensure_ids();
        snapshot.ensure_project_id();
        let saved_path = storage::absolute(&storage::with_extension(path));
        // 插件 state 和工程数据进同一个 zip；抓取失败就明确报错，不写半份。
        let states = match &self.audio {
            Some(audio) => match project_bundle::capture_states(&audio.engine, &snapshot) {
                Ok(states) => states,
                Err(error) => {
                    self.status_hint = format!("保存失败：抓取插件状态失败：{error}");
                    return false;
                }
            },
            None => Vec::new(),
        };
        match project_bundle::save(path, &snapshot, &states) {
            Ok(()) => {
                let path = saved_path;
                self.project_path = Some(path.clone());
                self.sync_audio_project_dir();
                self.session.replace_paths_after_save(snapshot);
                self.session.mark_saved();
                self.plugin_state_dirty = false;
                self.recent = storage::remember_in(recent_file, &path);
                // 音频素材路径可能刚被规范化到新目录；让引擎按新基准重载一次，
                // 否则波形缓存还会按旧路径找文件。
                if self
                    .project()
                    .tracks
                    .iter()
                    .any(|track| track.is_audio() && !track.clips.is_empty())
                {
                    self.request_audio_rebuild();
                }
                self.status_hint = format!("已保存：{}", path.display());
                if let Some(action) = self.save_then.take() {
                    self.perform_action(action);
                }
                true
            }
            Err(err) => {
                self.status_hint = format!("保存失败：{err}");
                false
            }
        }
    }

    /// 读取工程文件。调用方负责处理「当前有未保存改动」这件事。
    pub fn open_project(&mut self, path: &std::path::Path) -> bool {
        self.open_project_with_recent(path, &storage::recent_file())
    }

    /// 打开的完整实现；recent 路径可注入，集成测试也走这里的真实清理与失败分支。
    fn open_project_with_recent(
        &mut self,
        path: &std::path::Path,
        recent_file: &std::path::Path,
    ) -> bool {
        self.cancel_gesture();
        self.drop_gesture_ui();
        match project_bundle::load_any(path) {
            Ok(loaded) => {
                let project_bundle::LoadedBundle {
                    project,
                    states,
                    legacy_json,
                } = loaded;
                self.carried_plugin_states = states;
                if self.recording {
                    self.stop_recording();
                }
                if !self.session.reset(project) {
                    self.status_hint = "还有操作没收尾，没有打开".to_owned();
                    return false;
                }
                let path = storage::absolute(path);
                self.replace_project(Some(path.clone()));
                self.recent = storage::remember_in(recent_file, &path);
                // 「打开成功」只说明工程数据读到了，不能盖住音源/设备故障。
                let overlaps = data::overlapping_clip_pairs(self.project());
                let mut notices = Vec::new();
                if legacy_json {
                    notices.push(
                        "旧 JSON 工程：插件音色不在文件里，可能需要重选；Ctrl+S 后转为单文件"
                            .to_owned(),
                    );
                }
                if overlaps > 0 {
                    notices.push(format!("有 {overlaps} 处片段重叠，会同时发声"));
                }
                let mut offline: Vec<String> = self
                    .audio
                    .as_ref()
                    .map(|audio| {
                        audio
                            .engine
                            .track_statuses()
                            .iter()
                            .filter_map(|status| match &status.source {
                                SourceStatus::Offline { error } => {
                                    Some(format!("{}: {error}", status.name))
                                }
                                SourceStatus::Audio { missing, .. } if *missing > 0 => {
                                    Some(format!("{}: {missing} 个音频文件缺失", status.name))
                                }
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                // 无设备/测试台拿不到引擎状态时，至少把不存在的文件说清楚。
                if offline.is_empty() {
                    offline = self
                        .project()
                        .tracks
                        .iter()
                        .filter_map(|track| match &track.instrument {
                            core::Instrument::Sfizz { sfz_path } if !sfz_path.is_file() => Some(
                                format!("{}: 文件缺失（{}）", track.name, sfz_path.display()),
                            ),
                            // `.vst3` 可能是 bundle 目录：is_file() 对它永远为假。
                            core::Instrument::Vst3 { plugin_path } if !plugin_path.exists() => {
                                Some(format!(
                                    "{}: 插件缺失（{}）",
                                    track.name,
                                    plugin_path.display()
                                ))
                            }
                            _ => None,
                        })
                        .collect();
                }
                if !offline.is_empty() {
                    notices.push(format!("音色离线：{}", offline.join("；")));
                }
                if let Some(err) = &self.audio_error {
                    notices.push(format!("音频未启动：{err}"));
                }
                self.status_hint = if notices.is_empty() {
                    format!("已打开：{}", path.display())
                } else {
                    format!("已打开：{} · {}", path.display(), notices.join(" · "))
                };
                true
            }
            Err(err) => {
                self.status_hint = format!("打开失败：{err}");
                false
            }
        }
    }

    /// 预备拍倒计时到点后，才真正开采集并让 transport 走。
    /// 放在每帧开头；采集线程起来的那一帧就开始显示实时波形。
    fn advance_audio_count_in(&mut self) {
        let due = self.audio_recording.as_ref().is_some_and(|rec| {
            rec.join.is_none() && rec.count_in_end.is_some_and(|end| Instant::now() >= end)
        });
        if !due {
            return;
        }
        let Some(mut rec) = self.audio_recording.take() else {
            return;
        };
        rec.count_in_end = None;
        match spawn_audio_capture(
            rec.input,
            rec.device,
            Arc::clone(&rec.stop),
            Arc::clone(&rec.progress),
            rec.max_seconds,
        ) {
            Ok(join) => {
                rec.join = Some(join);
                trace::trace(format!(
                    "audio record: count-in done, capture start track={} at={:?}",
                    rec.track.0, rec.start_tick
                ));
                let punching = rec.target.is_some();
                self.audio_recording = Some(rec);
                self.recording = true;
                self.playing = true;
                if let Some(audio) = &self.audio {
                    audio.engine.set_record_mute(true);
                    audio.engine.play();
                }
                let action = if punching { "补录" } else { "录音" };
                self.status_hint =
                    format!("预备拍结束，{action}中（工程回放已静音）… · 再按录音停止");
            }
            Err(err) => {
                if let Some(audio) = &self.audio {
                    audio.engine.set_record_mute(false);
                    audio.engine.cancel_count_in();
                    audio.engine.stop();
                }
                self.recording = false;
                self.playing = false;
                self.finish_recording_txn(false);
                self.status_hint = format!("启动录音线程失败：{err}");
            }
        }
    }

    /// 每帧把采集线程的块峰值追加到实时波形历史。只在 UI 侧加锁/分配。
    fn update_audio_recording_peaks(&mut self) {
        self.advance_audio_count_in();
        let Some(rec) = &mut self.audio_recording else {
            return;
        };
        if let Some(end) = rec.count_in_end {
            let remaining = end.saturating_duration_since(Instant::now()).as_secs_f32();
            let bars = rec.count_in_bars;
            let name = rec.track_name.clone();
            self.status_hint = format!("预备拍 {bars} 小节（{remaining:.1} 秒）→ {name}");
            return;
        }
        if rec.join.is_none() {
            return;
        }
        rec.peaks.push(rec.progress.peak());
        if rec.peaks.len() > 8192 {
            rec.peaks.drain(..4096);
        }
    }

    /// 把窗口拖进来的 WAV 导入到松手位置的音频轨；单帧处理一次。
    ///
    /// 落点用上一帧的轨头矩形和当前缩放换算，不依赖 arrange 内部变量。
    fn handle_dropped_audio(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let mut row = None;
        if let Some(pos) = pointer
            && let Some((index, head)) = self
                .track_heads
                .iter()
                .copied()
                .enumerate()
                .find(|(_, rect)| rect.contains(pos))
        {
            row = Some((index, head));
        }
        if let Some((index, _)) = row
            && self
                .project()
                .tracks
                .get(index)
                .is_some_and(|track| track.kind == core::TrackKind::Audio)
        {
            self.set_selected_track(index);
        }
        let at = row.and_then(|(_, head)| {
            let pos = pointer?;
            let lane_left = head.left() + theme::HEADER_W;
            let bars = ((pos.x - lane_left + self.scroll_x) / self.bar_w.max(1.0)).max(0.0);
            Some(data::bars_to_ticks(self.project(), bars))
        });
        for path in dropped {
            let ext = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !is_supported_audio_extension(&ext) {
                self.status_hint = format!(
                    "不支持的音频格式：{}（支持 WAV / MP3 / FLAC / M4A / OGG）",
                    path.display()
                );
                continue;
            }
            self.import_audio_file_at(&path, at);
        }
    }

    /// 替换工程并重置所有与旧工程绑定的选择/录音/撤销状态。
    fn replace_project(&mut self, path: Option<PathBuf>) {
        // 拖动音源增益时换工程：先把最后一次改动落盘，再丢掉拖动句柄
        // （拖动中为了不卡，每次改值都没写盘）。
        if self.gain_drag.take().is_some()
            && self.registry_persist
            && let Err(err) = self.instruments.save()
        {
            self.status_hint = format!("增益已生效，但写配置失败：{err}");
        }
        self.session.mark_saved();
        self.project_path = path;
        self.sync_audio_project_dir();
        // 状态目录先不切：旧引擎还要按**旧目录**保存一次 autosave。切早了会把
        // 上一个工程的插件状态写进新工程的 .motiflow-data。
        // 上一个工程按下 Ctrl+S 时引擎还在构建的补抓请求，不能带到新工程。
        self.audio_state_save_pending = false;
        self.audio_state_save_pending_txn = None;
        self.audio_state_save_pending_dirs = None;
        self.plugin_state_dirty = false;
        self.plugin_state_issues.clear();
        self.plugin_state_badges.clear();
        self.open_vst3_tracks.clear();
        self.plugin_state_close_prompt = false;

        self.clear_note_selection();
        self.note_drag = None;
        self.note_draw = None;
        // 音符框选里存着旧工程的 (轨, 片段) 下标，换工程之后指的东西完全变了。
        self.note_marquee = None;
        self.clip_drag = None;
        // 多选/框选都是按旧工程的 TrackId / ClipId 记的；新工程很容易复用同一批 ID。
        self.clip_selection.clear();
        self.clip_selection_cleared = false;
        self.clip_marquee = None;
        self.clip_marquee_base.clear();
        self.tempo_menu_bar = None;
        self.clip_insert_mode = false;
        self.time_sig_popup = None;
        self.time_sig_tick = Tick::ZERO;
        self.time_sig_text.clear();
        self.time_sig_select_all = false;
        // 轨道重排没有事务（松手才改工程），换工程时必须显式丢掉这只手：
        // 新工程通常会复用同一批 TrackId，靠「源位置还是同一个 ID」是区分不出来的。
        self.track_drag = None;
        // 表情车道的选区/手势全都按**旧片段的 `clip.performance` 下标**记的。
        // 新工程复用同一批下标是常态（第一轨第一块、同一个 CC 车道），留着它
        // 就会让 Delete 删掉新工程的数据，旧画笔/框选也会往新片段里提交。
        // `lane_resize` 只是车道高度的拖手，但一样是「按在旧界面上的那只手」。
        self.clear_lane_interaction();
        self.lane_resize = None;
        // 会话已经换掉了：这里**不能**调 `cancel_gesture()`——它会把旧工程快照
        // 恢复回来（事务起点属于上一个工程）。只丢掉句柄，工程不动。
        self.discard_gesture_handle();
        self.clip_clipboard = None;
        self.inline_edit = None;
        self.marker_drag = None;
        self.marker_click = None;
        self.tempo_seg_click = None;
        self.tempo_selected = None;
        self.marker_press = None;
        // 换工程：自动化车道按旧 TrackId 记的，不能带进新工程。
        self.automation_open.clear();
        self.automation_drag = None;
        self.automation_click = None;
        // 拖音源拖到一半换了工程：旧拖动必须作废，否则松手装到新工程上。
        self.browser_drag = None;
        self.instrument_slot = None;
        self.track_heads.clear();
        self.waveform_zooms.clear();
        self.section_rects.clear();
        self.chord_rects.clear();
        self.recording = false;
        self.recorded_events.clear();
        self.record_base_clip = None;
        // 旧录音的丢弃统计不能留给新工程：下一次「录音完成」里不能冒出
        // 上一次的「丢了 N 个事件」。
        self.record_drops = RecordDrops::default();
        self.playhead = 0.0;
        // 换了工程：所有引用都从新工程重新起算，别让它们指向上一个工程的 ID。
        // 编辑目标优先落在一条 **MIDI** 片段上：音频片段只给占位，开工程就看见
        // 「卷帘里没有 MIDI 内容」等于什么都没给。没有 MIDI 片段才退回第一块。
        let first_midi = self.project().tracks.iter().find_map(|track| {
            track
                .clips
                .iter()
                .find(|clip| clip.audio.is_none())
                .map(|clip| core::ClipRef {
                    track: track.id,
                    clip: clip.id,
                })
        });
        self.refs =
            EditorRefs::with_editor_clip(first_midi.or_else(|| self.project().clip_ref(0, 0)));
        self.refs.selected_track = self.project().tracks.first().map(|track| track.id);
        self.refs.refresh(self.session.project());
        self.editor_open = self
            .project()
            .tracks
            .iter()
            .any(|track| !track.clips.is_empty());
        self.loop_on = self.project().is_looping();
        // 新工程不能继承旧工程的播放位置/续播状态。旧引擎交给后台退休，
        // 新构建从停止的 tick 0 开始；不要对尚未安装的新引擎立即 seek。
        if let Some(audio) = &self.audio {
            audio.engine.stop();
        }
        self.panic_live_notes();
        if let Some(mut old) = self.audio.take()
            && let Some(loader) = &self.audio_loader
        {
            old.engine.close_vst3_editors();
            loader.retire(old);
        }
        self.live = None;
        self.midi.set_sender(None);
        self.playing = false;
        self.audio_resume = ResumeIntent::default();
        // 旧引擎已经交出去（它会在宿主里按旧目录保存 autosave）；现在才把
        // 状态目录切到新工程，下一次 Load 用新目录。
        if self.project_path.is_none() {
            // 新建的未命名工程必须换 staging 目录，不能读到上一个工程的 state。
            self.audio_staging_id = fresh_staging_id();
        }
        self.audio_state_dirs = self.audio_state_dirs();
        // 打开工程读 committed，不能把当前会话的 autosave 当成新工程的状态。
        self.restart_audio_with(AudioOperation::OpenProject);
    }

    /// 把一份拥有所有权的工程快照交给唯一后台 worker。旧引擎先停止/清音，
    /// 再随请求交给 worker 销毁；UI 线程不执行 SFZ 加载、建流或等待释放。
    /// 音频片段的相对路径以工程文件所在目录为基准；换文件/换目录后必须同步。
    fn sync_audio_project_dir(&mut self) {
        self.audio_options.project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
    }

    /// 当前工程该用的 VST3 状态目录。
    fn audio_state_dirs(&self) -> motiflow_audio::ipc::StateDirs {
        audio_state_dirs_for_project(
            self.project_path.as_deref(),
            &self.project().project_id,
            &self.audio_staging_id,
        )
    }

    /// 工程路径变了以后把状态目录切过去。旧目录的内容必须由调用方先复制，
    /// 这里只负责告诉宿主新位置。
    fn switch_audio_state_dirs(&mut self, dirs: motiflow_audio::ipc::StateDirs) {
        self.audio_state_dirs = dirs.clone();
        if let Some(audio) = &self.audio {
            audio.engine.set_state_dirs(dirs);
        }
    }

    fn dispatch_audio_build(&mut self, job: AudioJob) {
        // 测试台不碰设备：只消费队列，保持既有纯内存交互测试。
        if !self.audio_enabled {
            self.audio_stale = false;
            self.audio = None;
            return;
        }
        if self.audio_loader.is_none() {
            let err = "音频后台加载线程不可用".to_owned();
            self.audio_error = Some(err.clone());
            self.status_hint = err;
            self.playing = false;
            return;
        }

        // 换单轨音源不销毁引擎：音频宿主只替换目标轨的实例，其它 Kontakt
        // 和它们已经打开的窗口必须继续存在。只有完整重建才停播/关窗。
        let replace = match &job.operation {
            AudioOperation::Instrument { track, .. } => {
                self.project().track(*track).map(|slot| InstrumentReplace {
                    track: *track,
                    instrument: slot.instrument.clone(),
                    gain: self.instruments.gain_of_track(slot),
                })
            }
            _ => None,
        };
        // 普通结构编辑（加/删/重排轨、改长度、撤销/重做）只对账轨道图：
        // 音频流和未受影响的插件实例都不重建。OpenProject 真正执行时通常已经没有
        // 旧引擎；但打开工程构建期间又改工程会带着它排队，此时按热同步处理。
        let sync = matches!(
            &job.operation,
            AudioOperation::Rebuild | AudioOperation::OpenProject
        ) && self.audio.is_some();
        // 换采样率复用同一个宿主/引擎：插件实例和窗口不销毁。
        // Kontakt 明确要求采样率变化后重启插件，所以它走既有整引擎重建；
        // 先把窗口按常规路径关掉，避免让 Kontakt 在活实例上改 rate。
        let has_kontakt = self.project_has_kontakt();
        let reconfigure_sample_rate =
            matches!(&job.operation, AudioOperation::SampleRate { .. }) && !has_kontakt;
        let keep_engine =
            (replace.is_some() || sync || reconfigure_sample_rate) && self.audio.is_some();

        let mut old = self.audio.take();
        let had_engine = old.is_some();
        if let Some(audio) = &mut old {
            // 必须先于 stop 捕获位置。播放/停止意图以 UI 的明确操作为准：
            // 远程 Status 可能滞后，录音停止后不能再把缓存里的 true 续播出去。
            self.audio_resume = ResumeIntent {
                playing: self.playing,
                position: audio.engine.position(),
            };
            if !keep_engine {
                audio.engine.stop();
                // 原生 view 属于当前 UI 线程；不能等 loader 退休引擎时才关。
                audio.engine.close_vst3_editors();
            }
        }
        if !keep_engine {
            self.panic_live_notes();
            self.live = None;
            self.midi.set_sender(None);
            self.playing = false;
            if had_engine {
                self.playhead = data::tick_to_bars(self.project(), self.audio_resume.position);
            } else {
                // 本来就没有引擎（初始化失败/正在重试）：UI 的播放头才是事实。
                // 这里绝不能拿 `audio_resume`（可能是 0）把它按回去——实机症状就是
                // 「没在播放，画个音符播放头跳到开头」。
                self.audio_resume.position = data::bars_to_ticks(self.project(), self.playhead);
            }
        }
        let plain_rebuild = matches!(&job.operation, AudioOperation::Rebuild);
        let had_error = self.audio_error.is_some();
        self.audio_error = None;
        // 普通编辑/录音完成已经有更有用的业务提示；加载状态由状态栏尾部承担。
        // 只有明确操作或从旧错误重试时才改写 status_hint。
        if !plain_rebuild || had_error {
            self.status_hint = Self::audio_loading_hint(&job.operation);
        }

        // 打开工程/冷启动读「已保存」的 committed；换设备/重启/崩溃恢复读
        // 当前会话最新的 autosave，用户刚调过的音色不能因为换声卡退回旧版本。
        let state_preference = if self.audio_safe_mode
            && matches!(
                job.operation,
                AudioOperation::Recovery { .. }
                    | AudioOperation::Startup { .. }
                    | AudioOperation::Output { .. }
                    | AudioOperation::Buffer { .. }
                    | AudioOperation::SampleRate { .. }
                    | AudioOperation::Restore { .. }
            ) {
            StatePreference::Skip
        } else {
            match &job.operation {
                AudioOperation::Startup { .. } | AudioOperation::OpenProject => {
                    StatePreference::Committed
                }
                _ => StatePreference::Latest,
            }
        };
        let request = BuildRequest {
            generation: job.generation,
            project: self.project().clone(),
            options: self.audio_options.clone(),
            gains: self.instruments.engine_gains(),
            state_dirs: self.audio_state_dirs.clone(),
            state_preference,
            state_txn: self.project().audio_state_txn.clone(),
            old,
            replace,
            sync,
            reconfigure_sample_rate,
            carried_states: std::mem::take(&mut self.carried_plugin_states),
        };
        let sent = self
            .audio_loader
            .as_ref()
            .expect("上面已经检查 loader")
            .build(request);
        if let Err(err) = sent {
            self.fail_audio_build(job, err);
        } else {
            self.audio_in_flight = Some(job);
            trace::trace(format!(
                "audio load: 派发 generation={} · {:?}",
                self.audio_next_generation,
                self.audio_in_flight.as_ref().map(|job| &job.operation)
            ));
        }
    }

    fn audio_loading_hint(operation: &AudioOperation) -> String {
        match operation {
            AudioOperation::Startup { .. } => "正在后台加载音频与音源…".to_owned(),
            AudioOperation::Rebuild => "正在后台同步音频与音源…".to_owned(),
            AudioOperation::OpenProject => "正在后台加载工程音源…".to_owned(),
            AudioOperation::ManualRestart => "正在后台重启音频引擎…".to_owned(),
            AudioOperation::Instrument {
                name, track_name, ..
            } => format!("正在后台加载「{name}」→ {track_name}…"),
            AudioOperation::Output { device, .. } => {
                format!("正在后台切换到输出「{}」…", device.name)
            }
            AudioOperation::Buffer { .. } => "正在后台切换音频缓冲…".to_owned(),
            AudioOperation::SampleRate { .. } => "正在后台切换采样率…".to_owned(),
            AudioOperation::Restore { restored, .. } => format!("正在恢复{restored}…"),
            AudioOperation::Recovery { .. } => "正在后台恢复输出设备…".to_owned(),
        }
    }

    fn retire_audio_result(&self, result: Result<AudioController, motiflow_audio::EngineError>) {
        if let Ok(mut audio) = result
            && let Some(loader) = &self.audio_loader
        {
            audio.engine.close_vst3_editors();
            loader.retire(audio);
        }
    }

    /// 后台完成后由 UI 线程接收。若有更新 pending，当前结果直接退休并立即派发
    /// 最新快照；旧成功/失败都不能覆盖新一代的工程和设置。
    /// 取走宿主异步上报的插件状态结果，并把它变成用户看得见的一句话。
    ///
    /// `request == 0` 是打开工程时的恢复结果；其余是显式保存的结果。周期保存
    /// 不产生事件，避免每 15 秒刷一次状态栏。
    fn pump_audio_state_reports(&mut self) {
        if self
            .audio
            .as_ref()
            .is_some_and(|audio| audio.engine.take_plugin_edited())
        {
            self.plugin_state_dirty = true;
        }
        let reports = self
            .audio
            .as_ref()
            .map(|audio| audio.engine.take_state_reports())
            .unwrap_or_default();
        for (request, target, reports) in reports {
            if request == 0 {
                self.note_restore_report(&reports);
            } else if target == StateTarget::Committed {
                self.note_save_report(&reports);
            }
        }
    }

    fn update_plugin_badges(&mut self, reports: &[TrackStateReport]) {
        let mut badges = HashMap::new();
        for report in reports {
            let (short, color) = match &report.status {
                PluginStateStatus::Saved { .. } => ("已保存", theme::ACCENT),
                PluginStateStatus::Restored { .. } => ("已恢复", theme::ACCENT),
                PluginStateStatus::Empty => ("未导出", theme::ACCENT),
                PluginStateStatus::Unsupported => ("不支持", theme::TEXT_DIM),
                PluginStateStatus::NotApplicable => ("不需要", theme::TEXT_FAINT),
                PluginStateStatus::Skipped => ("安全模式", theme::TEXT_DIM),
                PluginStateStatus::Error(_) => ("失败", theme::REC),
                PluginStateStatus::Quarantined(_) => ("已隔离", theme::REC),
            };
            let detail = match &report.status {
                PluginStateStatus::Saved { bytes } | PluginStateStatus::Restored { bytes } => {
                    format!("{}：{} 字节", report.name, bytes)
                }
                PluginStateStatus::Empty => {
                    format!("{}：插件没有导出状态，重开可能需重新选音色", report.name)
                }
                PluginStateStatus::Unsupported => {
                    format!("{}：插件不支持状态导出/恢复", report.name)
                }
                PluginStateStatus::NotApplicable => {
                    format!("{}：当前音源不需要插件状态", report.name)
                }
                PluginStateStatus::Skipped => {
                    format!("{}：安全模式跳过了插件状态", report.name)
                }
                PluginStateStatus::Error(error) | PluginStateStatus::Quarantined(error) => {
                    format!("{}：{error}", report.name)
                }
            };
            badges.insert(
                report.track_uid,
                PluginStateBadge {
                    short: short.to_owned(),
                    detail,
                    color,
                },
            );
        }
        self.plugin_state_badges = badges;
    }

    fn note_restore_report(&mut self, reports: &[TrackStateReport]) {
        self.update_plugin_badges(reports);
        let restored = reports
            .iter()
            .filter(|report| matches!(report.status, PluginStateStatus::Restored { .. }))
            .count();
        let skipped = reports
            .iter()
            .filter(|report| matches!(report.status, PluginStateStatus::Skipped))
            .count();
        let unsupported: Vec<&str> = reports
            .iter()
            .filter(|report| {
                matches!(
                    report.status,
                    PluginStateStatus::Empty
                        | PluginStateStatus::Unsupported
                        | PluginStateStatus::NotApplicable
                )
            })
            .map(|report| report.name.as_str())
            .collect();
        let errors: Vec<String> = reports
            .iter()
            .filter_map(|report| match &report.status {
                PluginStateStatus::Error(error) | PluginStateStatus::Quarantined(error) => {
                    Some(format!("{}：{error}", report.name))
                }
                _ => None,
            })
            .collect();
        // 关窗提醒只收「重开一定丢/可能丢」的轨；Skipped 是用户主动安全模式，
        // 单独在状态栏说一句，不堆进问题列表。
        self.plugin_state_issues = reports
            .iter()
            .filter_map(|report| match &report.status {
                PluginStateStatus::Empty => Some(format!("{}：插件未导出状态", report.name)),
                PluginStateStatus::Error(error) | PluginStateStatus::Quarantined(error) => {
                    Some(format!("{}：{error}", report.name))
                }
                _ => None,
            })
            .collect();
        if !errors.is_empty() {
            self.status_hint = format!("插件状态恢复失败：{}", errors.join("；"));
        } else if restored > 0 {
            self.status_hint = format!("已恢复 {restored} 轨插件状态");
        } else if skipped > 0 {
            self.status_hint = format!("安全模式：已跳过 {skipped} 轨插件状态");
        } else if !unsupported.is_empty() {
            self.status_hint = format!(
                "{} 轨没有可恢复的插件状态（重开工程后可能需重新选择音色）",
                unsupported.len()
            );
        }
    }

    fn note_save_report(&mut self, reports: &[TrackStateReport]) {
        self.update_plugin_badges(reports);
        let saved = reports
            .iter()
            .filter(|report| matches!(report.status, PluginStateStatus::Saved { .. }))
            .count();
        let empty = reports
            .iter()
            .filter(|report| matches!(report.status, PluginStateStatus::Empty))
            .count();
        let errors: Vec<String> = reports
            .iter()
            .filter_map(|report| match &report.status {
                PluginStateStatus::Error(error) | PluginStateStatus::Quarantined(error) => {
                    Some(format!("{}：{error}", report.name))
                }
                _ => None,
            })
            .collect();
        self.plugin_state_issues = reports
            .iter()
            .filter_map(|report| match &report.status {
                PluginStateStatus::Empty => Some(format!("{}：插件未导出状态", report.name)),
                PluginStateStatus::Error(error) | PluginStateStatus::Quarantined(error) => {
                    Some(format!("{}：{error}", report.name))
                }
                _ => None,
            })
            .collect();
        let mut parts = Vec::new();
        if saved > 0 {
            parts.push(format!("{saved} 轨插件状态已保存"));
        }
        if empty > 0 {
            parts.push(format!("{empty} 轨插件未导出状态（重开可能需重新选音色）"));
        }
        if !errors.is_empty() {
            parts.push(format!("保存失败：{}", errors.join("；")));
            // 没写成功就继续算脏：下一次 Ctrl+S 再试，不能假装已经存好。
            self.plugin_state_dirty = true;
        }
        if !parts.is_empty() {
            self.status_hint = parts.join(" · ");
        }
    }

    fn poll_audio_loader(&mut self) {
        if self.audio_closing {
            return;
        }
        let received = self.audio_loader.as_ref().map(|loader| loader.try_recv());
        let Some(received) = received else {
            return;
        };
        let result = match received {
            Ok(Some(result)) => result,
            Ok(None) => return,
            Err(err) => {
                if let Some(job) = self.audio_in_flight.take() {
                    self.fail_audio_build(job, err);
                }
                return;
            }
        };
        let Some(job) = self.audio_in_flight.clone() else {
            self.retire_audio_result(result.result);
            return;
        };
        if job.generation != result.generation {
            self.retire_audio_result(result.result);
            return;
        }
        if self.audio_pending_job.is_some() {
            self.audio_in_flight = None;
            self.retire_audio_result(result.result);
            self.audio_pending_rebuild = true;
            self.flush_audio();
            return;
        }

        self.audio_in_flight = None;
        match result.result {
            Ok(audio) => {
                self.install_audio(job, audio, result.notice, result.hot_swap);
            }
            Err(err) => self.fail_audio_build(job, err.to_string()),
        }
    }

    /// 只安装最新一代成功结果。所有应用级设置仍由 SettingsController 一次下发。
    ///
    /// `hot_swap` 表示宿主里还是同一个引擎：播放/定位没有被拆掉，绝不能再按
    /// 派发时的旧位置 seek，否则换音源会把正在走的播放头拽回去。
    fn install_audio(
        &mut self,
        job: AudioJob,
        audio: AudioController,
        notice: Option<String>,
        hot_swap: bool,
    ) {
        let resume = self.audio_resume;
        let monitor = self.selected_track_id();
        let repaint = Arc::clone(&self.repaint);
        audio.engine.set_stream_error_wakeup(move || repaint());
        audio.engine.set_loop_enabled(self.loop_on);
        audio.engine.set_metronome(self.metro_on);
        // 宿主可能刚重启：把当前工程的插件状态目录再钉一次，后续自动保存
        // 不能写回旧工程/旧会话。
        audio.engine.set_state_dirs(self.audio_state_dirs.clone());
        self.settings.apply_to(&audio.engine);
        audio.engine.set_monitor_track(monitor);
        if !hot_swap {
            audio.engine.seek(resume.position);
            if resume.playing {
                audio.engine.play();
            }
        }
        self.live = Some(audio.engine.live_sender());
        self.midi.set_sender(self.live.clone());
        self.monitor_track = monitor;
        trace::trace(format!(
            "audio load: 完成 generation={} · monitor={monitor:?} · {:?}",
            job.generation,
            audio.engine.track_statuses()
        ));
        self.audio = Some(audio);
        // 采样率整引擎重建时 Kontakt 必须关窗重启；用户之前开着的 VST3
        // 编辑器在装好新引擎后重新打开，别让窗口“凭空消失”。
        if !hot_swap && matches!(&job.operation, AudioOperation::SampleRate { .. }) {
            let reopen: Vec<(TrackId, String)> = self
                .project()
                .tracks
                .iter()
                .filter(|track| {
                    self.open_vst3_tracks.contains(&track.id)
                        && matches!(&track.instrument, core::Instrument::Vst3 { .. })
                })
                .map(|track| (track.id, track.name.clone()))
                .collect();
            for (track, name) in reopen {
                let _ = self.open_vst3_editor_for_track(track, &name);
            }
        }
        // 保存时引擎正在构建：现在装好了，补一次显式 state 抓取。
        if self.audio_state_save_pending {
            let txn = self
                .audio_state_save_pending_txn
                .take()
                .unwrap_or_else(motiflow_audio::ipc::new_state_txn);
            let dirs = self.audio_state_save_pending_dirs.take();
            // 保存之后用户又改过工程，就不能拿现在的实例冒充那次保存的
            // state；宁可保留旧 committed/空 manifest，让打开时按 txn 报警。
            let still_same =
                !self.is_dirty() && self.project().audio_state_txn.as_deref() == Some(txn.as_str());
            if still_same {
                if let Some(audio) = &self.audio {
                    audio
                        .engine
                        .save_vst3_states(StateTarget::Committed, &txn, dirs.as_ref());
                    // staged 写完立刻 commit；这条路径下 JSON 早就在盘上了。
                    audio.engine.commit_vst3_states(&txn, dirs.as_ref());
                }
            } else {
                self.status_hint =
                    "工程在音频引擎就绪前又改过，这次保存的插件状态未写入".to_owned();
            }
            self.audio_state_save_pending = false;
        }
        // 构建期间用户还可能改过推子/自动化；新引擎装好后按当前工程再推一遍，
        // 避免用到派发那一刻的旧快照。
        self.push_realtime_params();
        self.audio_error = None;
        self.audio_stale = false;
        if hot_swap {
            let (position, playing) = self
                .audio
                .as_ref()
                .map_or((resume.position, resume.playing), |audio| {
                    (audio.engine.position(), audio.engine.is_playing())
                });
            self.audio_resume = ResumeIntent { playing, position };
            self.playing = playing;
            self.playhead = data::tick_to_bars(self.project(), position);
        } else {
            self.playing = resume.playing;
            self.playhead = data::tick_to_bars(self.project(), resume.position);
        }

        let loading_hint = Self::audio_loading_hint(&job.operation);
        match job.operation {
            AudioOperation::Startup {
                missing_device,
                used_default_rate,
                ..
            } => {
                self.status_hint = self.audio_ready_hint(missing_device, used_default_rate);
            }
            AudioOperation::Rebuild | AudioOperation::OpenProject => {
                if self.status_hint == loading_hint {
                    self.status_hint = "音频与音源后台加载完成".to_owned();
                }
            }
            AudioOperation::ManualRestart => {
                self.status_hint = "音频引擎已重启".to_owned();
            }
            AudioOperation::Instrument {
                name,
                track,
                track_name,
            } => {
                let source = self.audio.as_ref().and_then(|audio| {
                    audio
                        .engine
                        .track_statuses()
                        .iter()
                        .find(|status| status.id == track)
                        .map(|status| status.source.clone())
                });
                let is_vst3 = matches!(&source, Some(SourceStatus::Vst3 { .. }));
                self.status_hint = match source {
                    Some(SourceStatus::Sfizz { regions }) => {
                        format!("「{name}」→ {track_name}（{regions} regions）")
                    }
                    Some(SourceStatus::Vst3 { name, latency }) => {
                        format!("「{name}」→ {track_name}（VST3，latency {latency}）")
                    }
                    Some(SourceStatus::Offline { error }) => {
                        format!("「{name}」加载失败：{error}")
                    }
                    Some(SourceStatus::Unloaded) => {
                        format!("{track_name}：未加载音源（不发声）")
                    }
                    Some(SourceStatus::Audio { clips, missing }) => {
                        if missing == 0 {
                            format!("{track_name}：音频轨，{clips} 个片段")
                        } else {
                            format!("{track_name}：音频轨，{clips} 个片段，{missing} 个缺失")
                        }
                    }
                    None => format!("「{name}」→ {track_name}"),
                };
                // 导入/拖入 VST3 后直接显示插件界面。Kontakt 这类音源没有自己的
                // 轨道内 UI，用户看不到任何反馈会以为导入没成功。
                if is_vst3 && notice.is_none() {
                    match self.open_vst3_editor_for_track(track, &track_name) {
                        Ok(()) => {
                            self.status_hint = format!("「{name}」→ {track_name}，已打开插件界面");
                        }
                        Err(err) => {
                            self.status_hint =
                                format!("「{name}」→ {track_name}；插件界面打开失败：{err}");
                        }
                    }
                }
            }
            AudioOperation::Output { device, .. } => {
                self.save_settings();
                self.status_hint = format!("输出设备：{}", device.name);
            }
            AudioOperation::Buffer { size, .. } => {
                self.save_settings();
                self.status_hint = match size {
                    Some(frames) => format!("缓冲：{frames} 帧"),
                    None => "缓冲：设备默认".to_owned(),
                };
            }
            AudioOperation::SampleRate { rate, .. } => {
                self.save_settings();
                self.status_hint = match rate {
                    Some(rate) => format!("采样率：{} kHz", rate as f32 / 1000.0),
                    None => "采样率：设备默认".to_owned(),
                };
            }
            AudioOperation::Restore { failure, restored } => {
                self.save_settings();
                self.status_hint = format!("{failure}；已恢复{restored}");
            }
            AudioOperation::Recovery {
                failure,
                device,
                kind,
            } => {
                self.save_settings();
                self.status_hint = match kind {
                    OutputRecovery::Original => {
                        format!("{failure}；已恢复原输出，播放保持停止")
                    }
                    OutputRecovery::Fallback => format!(
                        "{failure}；已切换到可用输出「{}」，播放保持停止",
                        device.name
                    ),
                };
            }
        }
        if let Some(notice) = notice {
            self.status_hint = notice;
        }
    }

    fn audio_ready_hint(&self, missing_device: Option<String>, used_default_rate: bool) -> String {
        let offline: Vec<String> = self
            .audio
            .as_ref()
            .into_iter()
            .flat_map(|audio| audio.engine.track_statuses())
            .filter_map(|status| match &status.source {
                SourceStatus::Offline { error } => Some(format!("{}: {error}", status.name)),
                _ => None,
            })
            .collect();
        let mut hint = if offline.is_empty() {
            "接 MIDI / 点虚拟键盘演奏 · 电脑键盘开关在左下角 · 空白处拖动画音符".to_owned()
        } else {
            format!("音色离线：{}", offline.join("；"))
        };
        let unloaded = self
            .project()
            .tracks
            .iter()
            .filter(|track| !track.instrument.is_loaded())
            .count();
        if unloaded > 0 {
            hint = if self.instruments.is_empty() {
                format!(
                    "{unloaded} 轨没有音源 · 文件 → 导入音源…（找不到 warm_pad：{}）",
                    crate::demo::default_pad_sfz_path().display()
                )
            } else {
                format!("{unloaded} 轨没有音源 · 在浏览器里双击一个已导入音色挂上")
            };
        }
        if let Some(name) = missing_device {
            hint = format!("{hint} · 找不到上次的输出设备「{name}」，已用系统默认");
        }
        if used_default_rate {
            hint = format!("{hint} · 上次选的采样率打不开，已退回设备默认");
        }
        hint
    }

    fn fail_audio_build(&mut self, job: AudioJob, err: String) {
        trace::trace(format!(
            "audio load: 失败 generation={} · {err}",
            job.generation
        ));
        self.audio = None;
        self.live = None;
        self.midi.set_sender(None);
        self.playing = false;
        self.audio_stale = true;
        self.audio_resume.playing = false;

        match job.operation {
            AudioOperation::Startup {
                allow_rate_fallback,
                missing_device,
                ..
            } if allow_rate_fallback && self.audio_options.sample_rate.is_some() => {
                self.audio_options.sample_rate = None;
                self.settings.set_sample_rate(None);
                self.save_settings();
                self.audio_error = None;
                self.restart_audio_with(AudioOperation::Startup {
                    allow_rate_fallback: false,
                    missing_device,
                    used_default_rate: true,
                });
            }
            AudioOperation::Output {
                device,
                previous_device,
                previous_index,
            } => {
                self.settings.set_device(previous_device);
                self.audio_options.device_index = previous_index;
                let failure = format!("切到「{}」失败：{err}", device.name);
                self.restart_audio_with(AudioOperation::Restore {
                    failure,
                    restored: "原设备".to_owned(),
                });
            }
            AudioOperation::Buffer { previous, .. } => {
                self.settings.set_buffer_size(previous);
                self.audio_options.buffer_size = previous;
                self.restart_audio_with(AudioOperation::Restore {
                    failure: format!("切缓冲失败：{err}"),
                    restored: "原缓冲配置".to_owned(),
                });
            }
            AudioOperation::SampleRate { previous, .. } => {
                self.settings.set_sample_rate(previous);
                self.audio_options.sample_rate = previous;
                self.restart_audio_with(AudioOperation::Restore {
                    failure: format!("切采样率失败：{err}"),
                    restored: "原采样率".to_owned(),
                });
            }
            operation => {
                let hint = match &operation {
                    AudioOperation::Startup { .. } => {
                        format!("音频后台启动失败：{err}")
                    }
                    AudioOperation::Rebuild => format!("音频后台重建失败：{err}"),
                    AudioOperation::OpenProject => format!("工程音频后台加载失败：{err}"),
                    AudioOperation::ManualRestart => format!("音频重启失败：{err}"),
                    AudioOperation::Instrument { name, .. } => {
                        format!("「{name}」已写入工程，但后台加载失败：{err}")
                    }
                    AudioOperation::Restore { failure, restored } => {
                        format!("{failure}；恢复{restored}失败：{err}")
                    }
                    AudioOperation::Recovery { failure, .. } => {
                        format!("{failure}；自动恢复失败：{err}。请在设置中选择其他输出")
                    }
                    AudioOperation::Output { .. }
                    | AudioOperation::Buffer { .. }
                    | AudioOperation::SampleRate { .. } => unreachable!("上面已经处理回退"),
                };
                self.audio_error = Some(err);
                self.status_hint = hint;
            }
        }
    }

    // ---------------------------------------------------------------- 音色库

    // ---------------------------------------------------------------- 已导入音源

    /// 导入音源：`.sfz` 文件直接登记，目录则把里面所有 `.sfz` 都扫出来登记。
    /// 路径是 `.vst3` / `.vst3plugin`（文件或 bundle 目录）时只登记这一个插件。
    ///
    /// 只登记路径、不复制采样。导入成功后立刻挂到选中轨（没有选中轨就只入列表），
    /// 所以「导入 → 能听到」是一步。
    pub fn import_instrument(&mut self, path: &Path) -> bool {
        let Some((files, added)) = self.register_instruments(path) else {
            return false;
        };
        // 目录导入时挂排在最前面的那个（`sfz_files_in` 已排序）。
        match (added, files.first()) {
            (0, _) => {
                self.status_hint = format!("已经在列表里：{}", path.display());
            }
            (_, Some(file)) => {
                if self.selected_track_id().is_some() {
                    self.load_patch(file);
                } else {
                    self.status_hint = format!("已导入 {added} 个音源（选一条轨道再双击挂上）");
                }
            }
            (_, None) => {}
        }
        true
    }

    /// 只把目录里的 `.sfz` 登记进库，**不碰任何轨道的音源**。
    ///
    /// 设置面板的「扫描」用它：那里的语义是「建库」，不是「换当前音色」。
    /// 文件菜单的 [`Self::import_instrument`] 仍然保留「导入并挂到选中轨」。
    /// 传一个 `.vst3` bundle 目录时只登记这个插件（不往里扫 `.sfz`）。
    pub fn scan_instrument_dir(&mut self, dir: &Path) -> usize {
        let Some((_files, added)) = self.register_instruments(dir) else {
            return 0;
        };
        self.status_hint = if added == 0 {
            format!("目录里没有新音源：{}", dir.display())
        } else {
            format!("已登记 {added} 个音源（不会更换当前轨道的音源）")
        };
        added
    }

    /// 属性面板「从文件导入…」：**先登记进音源库，再装到这条轨**。
    ///
    /// 和 [`Self::drop_instrument`] 的区别：那边的路径来自库、早就登记过；
    /// 这里的路径是用户随手挑的文件。只装不登记的话，轨道确实能发声，但浏览器里
    /// 没有它、`instruments.json` 里也没有——重启就找不回来了。
    pub fn import_instrument_at(&mut self, index: usize, path: &Path) {
        let Some((files, _)) = self.register_instruments(path) else {
            return;
        };
        let Some(file) = files.first() else {
            return;
        };
        self.drop_instrument(index, file);
    }

    /// 把文件（或目录下所有 `.sfz`）登记进音源库并落盘。
    ///
    /// `.vst3` / `.vst3plugin` 路径（文件或 bundle 目录）**整体**当一条插件登记：
    /// bundle 里面的东西是插件自己的，绝不能当音色库扫（里面偶尔会有 `.sfz`）。
    ///
    /// `None` = 没有可登记的音源，或写配置失败——两种都已在状态栏提示过。
    /// `registry_persist` 为 false（测试台）时仍然登记到内存表，只是不写盘。
    fn register_instruments(&mut self, path: &Path) -> Option<(Vec<PathBuf>, usize)> {
        let files = if storage::is_vst3_path(path) {
            vec![path.to_path_buf()]
        } else if path.is_dir() {
            crate::library::sfz_files_in(path)
        } else {
            vec![path.to_path_buf()]
        };
        if files.is_empty() {
            self.status_hint = format!(
                "{} 里没有 .sfz（VST3 插件请用 文件 → 导入 VST3 插件…）",
                path.display()
            );
            return None;
        }

        let mut added = 0usize;
        for file in &files {
            if self.instruments.insert(file) {
                added += 1;
            }
        }
        if self.registry_persist
            && let Err(err) = self.instruments.save()
        {
            self.status_hint = format!("音源已登记，但写配置失败：{err}");
            return None;
        }
        Some((files, added))
    }

    /// 从列表里取消登记。工程里已经挂着的轨道不变——那只跟工程文件有关。
    pub fn remove_instrument(&mut self, path: &Path) {
        if !self.instruments.remove(path) {
            return;
        }
        self.selected_browser = None;
        let saved = if self.registry_persist {
            self.instruments.save()
        } else {
            Ok(())
        };
        self.status_hint = match saved {
            Ok(()) => format!("已从列表移除：{}（文件没动）", path.display()),
            Err(err) => format!("已移除，但写配置失败：{err}"),
        };
    }

    /// 卸载选中轨的音源：轨道留在工程里，但不再发声。
    pub fn unload_instrument(&mut self) {
        self.install_instrument(core::Instrument::Unloaded, "未加载音源");
    }

    /// 把音源装到指定轨道，只改工程数据、不动音频。已经是同一音源时返回 `false`。
    pub fn assign_instrument(&mut self, index: usize, instrument: core::Instrument) -> bool {
        let Some(id) = self.project().tracks.get(index).map(|track| track.id) else {
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_instrument(project, id, instrument).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            return false;
        }
        self.after_edit(&commit.changes);
        true
    }

    /// 双击浏览器里的音色：装到选中轨，帧末重建，再按引擎回报写状态栏。
    ///
    /// 换音源要重新 `sfizz_load_file`，现在没有热替换，会停一下再回到原位置。
    /// 加载失败也保留在工程里（离线轨），不静默回滚。
    pub fn load_patch(&mut self, path: &Path) {
        let name = patch_name(path);
        let instrument = instrument_for_path(path);
        self.install_instrument(instrument, &name);
    }

    /// 换音源 + 重建引擎 + 回报结果。浏览器双击的两种音源共用这一段。
    fn install_instrument(&mut self, instrument: core::Instrument, name: &str) {
        let Some(index) = self.selected_track_index() else {
            self.status_hint = format!("先选一条轨道，再双击「{name}」");
            return;
        };
        self.install_instrument_at(index, instrument, name);
    }

    /// 浏览器里的音源被拖到某条轨上：落到**那条轨**，不管当前选中谁。
    pub fn drop_instrument(&mut self, index: usize, path: &std::path::Path) {
        let name = patch_name(path);
        self.install_instrument_at(index, instrument_for_path(path), &name);
    }

    /// 换音源到指定行 + 重建 + 回报。双击（选中轨）和拖放（目标轨）都走这里。
    fn install_instrument_at(&mut self, index: usize, instrument: core::Instrument, name: &str) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let (track_id, track_name) = (track.id, track.name.clone());
        let recent = match &instrument {
            core::Instrument::Sfizz { sfz_path } => Some(sfz_path.clone()),
            core::Instrument::Vst3 { .. } => None,
            core::Instrument::Unloaded => None,
        };
        if !self.assign_instrument(index, instrument) {
            self.status_hint = format!("{track_name} 已经在用「{name}」");
            return;
        }
        // 记进「最近使用」：重启后浏览器里先看到常用的。写盘失败不挡换音源。
        if let Some(path) = recent {
            self.settings.remember_instrument(&path);
            if self.settings_persist {
                let _ = self.settings.save();
            }
        }
        // 完成后的 regions / 离线原因由对应 generation 的安装路径回报；
        // 这里只派发后台任务，绝不在 UI 线程等待 sfizz_load_file。
        self.restart_audio_with(AudioOperation::Instrument {
            name: name.to_owned(),
            track: track_id,
            track_name: track_name.clone(),
        });
        trace::trace(format!(
            "instrument: {name} → #{index} {track_name} · 后台加载"
        ));
    }

    pub fn toggle_track_mute(&mut self, index: usize) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let (id, name, muted) = (track.id, track.name.clone(), !track.muted);
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_muted(project, id, muted).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if commit.changed
            && let Some(audio) = &mut self.audio
        {
            audio.set_track_muted(index, muted);
        }
        self.status_hint = if muted {
            format!("已静音：{name}")
        } else {
            format!("取消静音：{name}")
        };
    }

    pub fn toggle_track_solo(&mut self, index: usize) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let (id, name, solo) = (track.id, track.name.clone(), !track.solo);
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_solo(project, id, solo).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if commit.changed
            && let Some(audio) = &mut self.audio
        {
            audio.set_track_solo(index, solo);
        }
        self.status_hint = if solo {
            format!("独奏：{name}")
        } else {
            format!("取消独奏：{name}")
        };
    }

    /// 开始内联改轨道名。输入框盖在轨道头上；轨道头还没画过时用默认位置。
    pub fn begin_track_rename(&mut self, index: usize) {
        let Some(name) = self
            .project()
            .tracks
            .get(index)
            .map(|track| track.name.clone())
        else {
            return;
        };
        let raw = self
            .track_heads
            .get(index)
            .copied()
            .filter(|rect| rect.width() > 1.0 && rect.height() > 1.0)
            .unwrap_or_else(|| {
                egui::Rect::from_min_size(egui::pos2(120.0, 120.0), egui::vec2(180.0, 28.0))
            });
        self.inline_edit = Some(InlineEdit {
            target: InlineTarget::Track(index),
            text: name.clone(),
            rect: raw,
            focused: false,
        });
        self.status_hint = format!("重命名轨道：{name}");
    }

    /// 开始就地改段落名。输入框盖在段落块上。
    pub fn begin_section_rename(&mut self, index: usize) {
        self.begin_section_rename_at(index, None);
    }

    /// 同上，但允许调用方直接指定矩形（新建段落时块还没画过）。
    pub fn begin_section_rename_at(&mut self, index: usize, fallback: Option<egui::Rect>) {
        let Some(section) = self.project().sections.get(index) else {
            return;
        };
        let name = section.name.clone();
        // 调用方给了位置就用它：新建段落时 `section_rects` 还是上一帧的，
        // 里面同一个下标是**别的**段落——查它会把输入框甩到相邻段落上。
        let raw = fallback
            .or_else(|| {
                self.section_rects
                    .get(index)
                    .copied()
                    .filter(|rect| rect.width() > 1.0 && rect.height() > 1.0)
            })
            .unwrap_or_else(|| self.default_marker_rect());
        self.inline_edit = Some(InlineEdit {
            target: InlineTarget::Section(index),
            text: name.clone(),
            rect: self.inline_rect(raw, 96.0),
            focused: false,
        });
        self.status_hint = format!("重命名段落：{name}");
    }

    /// 开始就地改和弦符号。输入框盖在和弦块上。
    pub fn begin_chord_edit(&mut self, index: usize) {
        self.begin_chord_edit_at(index, None);
    }

    /// 同上，但允许调用方直接指定矩形。
    ///
    /// 新建和弦时 `chord_rects` 还是上一帧的（新块这一帧才进工程），查不到
    /// 就会落到 `default_marker_rect()`，输入框出现在编排区左上角 —— 看着就是
    /// 「刚加的和弦，名字定位不对」。
    pub fn begin_chord_edit_at(&mut self, index: usize, fallback: Option<egui::Rect>) {
        let Some(chord) = self.project().chords.get(index) else {
            return;
        };
        let symbol = chord.symbol.clone();
        // 同 `begin_section_rename_at`：新建时 `chord_rects` 里的同下标是别的和弦。
        let raw = fallback
            .or_else(|| {
                self.chord_rects
                    .get(index)
                    .copied()
                    .filter(|rect| rect.width() > 1.0 && rect.height() > 1.0)
            })
            .unwrap_or_else(|| self.default_marker_rect());
        self.inline_edit = Some(InlineEdit {
            target: InlineTarget::Chord(index),
            text: symbol.clone(),
            rect: self.inline_rect(raw, 96.0),
            focused: false,
        });
        self.status_hint = format!("编辑和弦：{symbol}");
    }

    /// 编排区还没画过时的兜底矩形（正常情况用不到）。
    fn default_marker_rect(&self) -> egui::Rect {
        let min = self
            .arrange_lane
            .map_or_else(|| egui::pos2(120.0, 120.0), |lane| lane.left_top());
        egui::Rect::from_min_size(min, egui::vec2(120.0, 20.0))
    }

    /// 把输入框摆进编排区：高度固定 20、**左边界对齐目标块**。
    ///
    /// 宽度至少 `min_w`（太窄没法打字），多了就向右延伸；只有右边真的会
    /// 越出编排区时才**截短宽度**。之前是「先定宽度、再把整体左移塞进可视区」，
    /// 块靠近右边界时输入框会跟目标块错开——实机看着就是「和声的编辑框没对齐」。
    fn inline_rect(&self, raw: egui::Rect, min_w: f32) -> egui::Rect {
        let Some(lane) = self.arrange_lane else {
            return egui::Rect::from_min_size(raw.min, egui::vec2(min_w.max(raw.width()), 20.0));
        };
        // 40 px 是「还能看清自己在打什么」的下限，比它再窄不如让框伸到可视区外。
        const NARROWEST: f32 = 40.0;
        let left_edge = lane.left() + 3.0;
        let right_edge = lane.right() - 3.0;
        let left = raw
            .left()
            .clamp(left_edge, (right_edge - NARROWEST).max(left_edge));
        // 上限 260：改个名字不需要跟整块一样宽，块很长时框跟着拉长只会更难读。
        let width = raw
            .width()
            .clamp(min_w, 260.0)
            .min((right_edge - left).max(NARROWEST));
        egui::Rect::from_min_size(
            egui::pos2(left, raw.center().y - 10.0),
            egui::vec2(width, 20.0),
        )
    }

    /// 取消就地编辑（Esc）。不改工程。
    pub fn cancel_inline_edit(&mut self) {
        if let Some(edit) = self.inline_edit.take() {
            trace::trace(format!(
                "inline: cancel target={:?} text={:?}",
                edit.target, edit.text
            ));
            self.status_hint = "已取消编辑".to_owned();
        }
    }

    /// 提交就地编辑。空文本 / 没改动视为取消。
    pub fn commit_inline_edit(&mut self) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        let text = edit.text.trim().to_owned();
        trace::trace(format!(
            "inline: commit target={:?} text={text:?}",
            edit.target
        ));
        if text.is_empty() {
            return;
        }
        match edit.target {
            InlineTarget::Track(index) => {
                let Some(id) = self.project().tracks.get(index).map(|track| track.id) else {
                    return;
                };
                let commit = match self.session.apply(&mut self.refs, |project| {
                    edit::tracks::rename_track(project, id, &text).map(|changes| ((), changes))
                }) {
                    Ok(commit) => commit,
                    Err(err) => {
                        self.note_edit_error(&err);
                        return;
                    }
                };
                // 名字没变：不占历史、也不提示「已改名」。
                if !commit.changed {
                    return;
                }
                self.after_edit(&commit.changes);
                self.status_hint = format!("轨道已改名：{text}");
            }
            InlineTarget::Section(index) => {
                let commit = match self.session.apply(&mut self.refs, |project| {
                    edit::markers::rename_section(project, index, &text)
                        .map(|changes| ((), changes))
                }) {
                    Ok(commit) => commit,
                    Err(err) => {
                        self.note_edit_error(&err);
                        return;
                    }
                };
                if !commit.changed {
                    return;
                }
                self.after_edit(&commit.changes);
                self.status_hint = format!("段落已改名：{text}");
            }
            InlineTarget::Chord(index) => {
                let commit = match self.session.apply(&mut self.refs, |project| {
                    edit::markers::rename_chord(project, index, &text).map(|changes| ((), changes))
                }) {
                    Ok(commit) => commit,
                    Err(err) => {
                        self.note_edit_error(&err);
                        return;
                    }
                };
                if !commit.changed {
                    return;
                }
                self.after_edit(&commit.changes);
                self.status_hint = format!("和弦已改为：{text}");
            }
            InlineTarget::Tempo(tick) => {
                let Ok(bpm) = text.parse::<f64>() else {
                    self.status_hint = format!("速度得是一个数字：{text}");
                    return;
                };
                let commit = match self.session.apply(&mut self.refs, |project| {
                    edit::project::set_tempo_at(project, tick, bpm).map(|changes| ((), changes))
                }) {
                    Ok(commit) => commit,
                    Err(err) => {
                        self.note_edit_error(&err);
                        return;
                    }
                };
                if !commit.changed {
                    return;
                }
                self.after_edit(&commit.changes);
                let bar = self.project().meter.position(tick).bar;
                self.status_hint = format!("第 {} 小节速度：{:.1} BPM", bar + 1, bpm);
            }
        }
    }

    // ---------------------------------------------------------------- 段落 / 和弦

    /// 打开标尺速度点的内联输入框。`rect` 是输入框要盖住的位置。
    pub fn begin_tempo_edit(&mut self, tick: Tick, rect: egui::Rect) {
        let bpm = self.project().tempo.bpm_at(tick);
        let text = format!("{bpm:.1}").trim_end_matches(".0").to_owned();
        self.inline_edit = Some(InlineEdit {
            target: InlineTarget::Tempo(tick),
            text,
            rect,
            focused: false,
        });
        self.value_edit = None;
        self.menu_open = None;
    }

    /// 在 `tick` 处设一个速度点（给右键菜单/测试用；校验与提交都走 [`edit::project`]）。
    pub fn set_tempo_at_tick(&mut self, tick: Tick, bpm: f64) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_tempo_at(project, tick, bpm).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        let bar = self.project().meter.position(tick).bar;
        self.status_hint = format!("第 {} 小节速度：{bpm:.1} BPM", bar + 1);
    }

    /// 改 `tick` 到下一个速度点之间的过渡形状（阶梯 ↔ 渐变）。
    ///
    /// 渐变就是乐谱上的 `rit.` / `accel.`：BPM 在两个点之间线性过渡，
    /// 时长按积分算（`TempoMap::tick_to_sec`），不是两端点平均。
    pub fn set_tempo_curve_at(&mut self, tick: Tick, curve: Curve) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_tempo_curve(project, tick, curve).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            self.status_hint = "这里没有速度点，或它已经是最后一个点".to_owned();
            return;
        }
        self.after_edit(&commit.changes);
        let bar = self.project().meter.position(tick).bar;
        self.status_hint = match curve {
            Curve::Ramp => format!("第 {} 小节：到下一个速度点渐快/渐慢", bar + 1),
            Curve::Step => format!("第 {} 小节：到下一个速度点突变", bar + 1),
        };
    }

    /// 一次性整表替换速度点（车道里加点 / 删点 / 切形状）。
    pub fn apply_tempo_points(&mut self, points: &[(Tick, f64, Curve)]) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_tempo_points(project, points).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        let bpm = self.project().tempo.bpm_at(Tick::ZERO);
        self.status_hint = format!("速度：{bpm:.1} BPM（Ctrl+Z 可撤销）");
    }

    /// 手势里每帧改一个速度点：只推进当前这一层撤销，不额外压栈。
    ///
    /// 不整表替换：拖动每帧克隆/重建整张速度表是 `AGENTS.md` 明令禁止的写法。
    /// 写不进去时必须说话——否则工程被手改坏时，拖动会变成「每帧静默失败、
    /// 点不动、没有任何提示」。
    pub fn write_tempo_point(&mut self, index: usize, at: Tick, bpm: f64) {
        match self.write_project(|project| {
            edit::project::set_tempo_point_at(project, index, at, bpm).ok()
        }) {
            Some(Some(changes)) if !changes.is_empty() => self.after_edit(&changes),
            Some(_) => {}
            None => {
                self.status_hint = "速度点没写进去（拖动已失效，松手重试）".to_owned();
            }
        }
    }

    /// 删掉 `tick` 处的速度点。tick 0 删不掉（那是整首的起始速度）。
    pub fn remove_tempo_point(&mut self, tick: Tick) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::remove_tempo_at(project, tick).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            self.status_hint = "这一小节没有速度点（或它是整首的起始速度）".to_owned();
            return;
        }
        self.after_edit(&commit.changes);
        self.status_hint = "已删除速度点".to_owned();
    }

    /// 在 `at` 处切一刀新建段落，返回新下标（内联输入框要用它定位）。
    pub fn add_section_at(&mut self, at: Tick, name: &str) -> Option<usize> {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::markers::add_section(project, at, name)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return None;
            }
        };
        self.after_edit(&commit.changes);
        Some(commit.value)
    }

    /// 删掉一个段落标记，返回它的名字（状态栏要用）。
    pub fn delete_section_at(&mut self, index: usize) -> Option<String> {
        let name = self.project().sections.get(index)?.name.clone();
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::markers::remove_section(project, index).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return None;
            }
        };
        if !commit.changed {
            return None;
        }
        self.inline_edit = None;
        self.marker_drag = None;
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除段落：{name}（Ctrl+Z 可撤销）");
        Some(name)
    }

    /// 在 `at` 处放一个和弦块，返回新下标。
    pub fn add_chord_at(&mut self, at: Tick, length: Tick, symbol: &str) -> Option<usize> {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::markers::add_chord(project, at, length, symbol)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return None;
            }
        };
        self.after_edit(&commit.changes);
        Some(commit.value)
    }

    /// 删掉一个和弦标记，返回它的符号。
    pub fn delete_chord_at(&mut self, index: usize) -> Option<String> {
        let symbol = self.project().chords.get(index)?.symbol.clone();
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::markers::remove_chord(project, index).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return None;
            }
        };
        if !commit.changed {
            return None;
        }
        self.inline_edit = None;
        self.marker_drag = None;
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除和弦：{symbol}（Ctrl+Z 可撤销）");
        Some(symbol)
    }

    /// 添加一条内置音源轨道并选中它。菜单和「添加轨道」按钮共用。
    pub fn add_track(&mut self) {
        let index = self.project().tracks.len();
        let id = data::next_track_id(self.project());
        // 新轨道默认不带音源：从浏览器双击一个已导入音色才会有声音。
        let mut track = core::Track::new(
            id,
            format!("轨道 {}", index + 1),
            core::Instrument::Unloaded,
        );
        // 自动配色：优先挑工程里没用过的，避免「新建几条全一个颜色」。
        track.color = data::color_u32(data::next_track_color(self.project()));
        track.volume = 0.75;
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::add_track(project, track)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        self.set_selected_track(index);
        // 不要碰 `editor_clip`：新轨没有片段，把它指过去只会让钢琴卷帘空掉
        // （实机：点「添加轨道」之后编辑器里正在编的片段凭空消失）。
        self.after_edit(&commit.changes);
        self.status_hint = format!("已添加轨道 {}", index + 1);
    }

    /// 新建一条音频轨并选中它。音频轨不挂音源，只放采样片段。
    pub fn add_audio_track(&mut self) {
        let index = self.project().tracks.len();
        let id = data::next_track_id(self.project());
        let mut track = core::Track::new_audio(id, format!("音频轨 {}", index + 1));
        track.color = data::color_u32(data::next_track_color(self.project()));
        track.volume = 1.0;
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::add_track(project, track)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        self.set_selected_track(index);
        self.after_edit(&commit.changes);
        self.status_hint = format!(
            "已添加音频轨 {} · 拖 WAV 或按 R 录音；右键轨头可选择麦克风/系统内录",
            index + 1
        );
    }

    /// 在任意轨道手动建立一小节空白片段：音频轨没有 WAV，MIDI 轨没有音符。
    /// 两者共用同一个 Session/add_clip 入口、类型检查和重叠规则。
    pub fn add_empty_clip(&mut self, index: usize, desired_start: Tick) -> bool {
        if self.recording {
            self.status_hint = "录音中不能添加片段".to_owned();
            return false;
        }
        let Some(track) = self.project().tracks.get(index) else {
            return false;
        };
        let track_id = track.id;
        let is_audio = track.is_audio();
        // 鼠标落点就是创建位置；只应用当前编辑网格，不强制跳回小节线或播放头。
        let start = data::snap_tick(desired_start.max(Tick::ZERO), self.edit_snap_grid());
        let length = Tick(self.project().meter.ticks_per_bar_at(start).max(1));
        let clip_id = data::next_clip_id(self.project());
        let clip = if is_audio {
            core::Clip::new_audio(clip_id, "", start, length, core::AudioClip::empty())
        } else {
            core::Clip::new(clip_id, "", start, length)
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            let end = clip.end();
            let mut changes = edit::ChangeSet::default();
            if end > project.length
                && let Some(end) = project
                    .meter
                    .bar_start(data::tick_to_bars(project, end).ceil().max(1.0) as i64)
                && end > project.length
            {
                project.set_length(end);
                changes.project_length = true;
            }
            let (_, added) = edit::clips::add_clip(project, track_id, clip)?;
            changes.clips = added.clips;
            Ok(((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        self.set_selected_track(index);
        // 按稳定 ID 找回下标，不把 Vec 的位置存成后续编辑状态。
        if let Some(ci) = self.project().tracks[index]
            .clips
            .iter()
            .position(|clip| clip.id == clip_id)
        {
            self.set_editor_clip(index, ci);
        }
        // 新片段就是新的编辑目标，卷帘跟着它走（音频片段显示占位）。
        // 这里**不能**写 `editor_open = false`：卷帘开不开是用户意图。
        self.after_edit(&commit.changes);
        self.status_hint = if is_audio {
            "已添加空白音频片段"
        } else {
            "已添加空白 MIDI 片段"
        }
        .to_owned();
        true
    }

    /// 导入一个 WAV。文件会复制到工程的 `audio/` 目录（工程已保存时），
    /// 片段落在当前播放头所在小节；当前选中的是音频轨就直接用它。
    pub fn import_audio_file(&mut self, source: &std::path::Path) -> bool {
        self.import_audio_file_at(source, None)
    }

    /// 导入 WAV；`at = Some(tick)` 用于拖放落点，`None` 落在播放头所在小节。
    fn import_audio_file_at(&mut self, source: &std::path::Path, at: Option<Tick>) -> bool {
        if self.recording {
            self.status_hint = "录音中不能导入音频".to_owned();
            return false;
        }
        if !source.is_file() {
            self.status_hint = format!("找不到音频文件：{}", source.display());
            return false;
        }
        let stem = source
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "音频".to_owned());
        let extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !is_supported_audio_extension(&extension) {
            self.status_hint = format!(
                "不支持的音频格式 .{extension}：支持 WAV / MP3 / FLAC / M4A / AAC / AIFF / OGG / CAF"
            );
            return false;
        }

        // 已保存的工程：素材放进工程目录下的 audio/，工程里存相对路径。
        // 未保存的工程：WAV 先存绝对路径；需要转码的格式放临时目录。
        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let clip_id = data::next_clip_id(self.project());
        let asset_dir = project_dir
            .as_ref()
            .map(|dir| dir.join("audio"))
            .unwrap_or_else(|| std::env::temp_dir().join("motiflow-imports"));
        let convert = extension != "wav";
        let (target, stored_path, copied, info) = if convert {
            if let Err(err) = std::fs::create_dir_all(&asset_dir) {
                self.status_hint = format!("创建音频目录失败：{err}");
                return false;
            }
            let target = unique_asset_path(&asset_dir, &stem, clip_id);
            if let Err(err) = convert_audio_to_wav(source, &target) {
                let _ = std::fs::remove_file(&target);
                self.status_hint = format!("转码失败：{err}");
                return false;
            }
            let info = match motiflow_audio::wav::probe(&target) {
                Ok(info) => info,
                Err(err) => {
                    let _ = std::fs::remove_file(&target);
                    self.status_hint = format!("转码结果不可读：{err}");
                    return false;
                }
            };
            let stored = project_dir
                .as_ref()
                .and_then(|dir| target.strip_prefix(dir).ok())
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| target.clone());
            (target, stored, true, info)
        } else {
            let info = match motiflow_audio::wav::probe(source) {
                Ok(info) => info,
                Err(err) => {
                    self.status_hint = format!("导入失败：{err}");
                    return false;
                }
            };
            if let Some(dir) = project_dir {
                if let Err(err) = std::fs::create_dir_all(&asset_dir) {
                    self.status_hint = format!("创建音频目录失败：{err}");
                    return false;
                }
                let target = unique_asset_path(&asset_dir, &stem, clip_id);
                if let Err(err) = std::fs::copy(source, &target) {
                    self.status_hint = format!("复制音频到工程目录失败：{err}");
                    return false;
                }
                let relative = target
                    .strip_prefix(&dir)
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or_else(|_| target.clone());
                (target, relative, true, info)
            } else {
                (source.to_path_buf(), source.to_path_buf(), false, info)
            }
        };
        if info.frames == 0 {
            if copied {
                let _ = std::fs::remove_file(&target);
            }
            self.status_hint = "导入失败：音频文件是空的".to_owned();
            return false;
        }

        let audio = core::AudioClip {
            path: stored_path,
            source_frame: 0,
            frames: info.frames,
            file_frames: info.frames,
            sample_rate: info.sample_rate,
            channels: info.channels,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let start = at
            .unwrap_or_else(|| data::bars_to_ticks(self.project(), self.playhead.floor().max(0.0)));
        let length = self.project().audio_length_ticks(start, &audio);
        let clip = core::Clip::new_audio(clip_id, stem.clone(), start, length, audio);
        let selected = self
            .selected_track_index()
            .filter(|index| self.project().tracks[*index].kind == core::TrackKind::Audio);
        let existing_audio = selected.is_some();
        let track_id = selected
            .and_then(|index| self.project().tracks.get(index))
            .map(|track| track.id)
            .unwrap_or_else(|| data::next_track_id(self.project()));
        let track_index = selected.unwrap_or(self.project().tracks.len());
        let track_name = if existing_audio {
            self.project().tracks[track_index].name.clone()
        } else {
            format!("音频轨 {}", track_index + 1)
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            let mut changes = edit::ChangeSet::default();
            if !existing_audio {
                let mut track = core::Track::new_audio(track_id, track_name.clone());
                track.color = data::color_u32(data::next_track_color(project));
                let (_, added) = edit::tracks::add_track(project, track)?;
                changes.tracks = added.tracks;
            }
            // 片段落在工程末尾之外时，把工程长度撑到完整小节。
            let end = clip.end();
            if end > project.length {
                let end_bars = data::tick_to_bars(project, end).ceil().max(1.0) as i64;
                if let Some(length) = project.meter.bar_start(end_bars)
                    && length > project.length
                {
                    project.set_length(length);
                    changes.project_length = true;
                }
            }
            let (at, clip_changes) = edit::clips::add_clip(project, track_id, clip)?;
            changes.clips = clip_changes.clips;
            Ok((at, changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                if copied {
                    let _ = std::fs::remove_file(&target);
                }
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            if copied {
                let _ = std::fs::remove_file(&target);
            }
            return false;
        }
        let at = commit.value;
        let placed = self.project().clip_index(at);
        self.set_selected_track(track_index);
        if let Some((ti, ci)) = placed {
            self.set_editor_clip(ti, ci);
        }
        // 导入的音频片段成为编辑目标，卷帘原地变成占位；不关卷帘（见 `editor_open`）。
        self.after_edit(&commit.changes);
        self.status_hint = format!(
            "已导入「{stem}」到{t} · {:.2} 秒（Ctrl+Z 可撤销）",
            info.frames as f64 / f64::from(info.sample_rate.max(1)),
            t = if existing_audio {
                "当前音频轨"
            } else {
                "新音频轨"
            },
        );
        true
    }

    /// 从系统对话框选一个 WAV 导入。
    pub fn import_audio_dialog(&mut self) {
        if let Some(path) = crate::dialogs::pick_audio() {
            self.import_audio_file(&path);
        }
    }

    /// 明确选择音频轨输入。只影响下一次录音，不做点击轮转。
    pub fn set_audio_input(&mut self, index: usize, input: core::AudioInputSource) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        if !track.is_audio() || track.input == input {
            return;
        }
        let id = track.id;
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_audio_input(project, id, input).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if commit.changed {
            self.after_edit(&commit.changes);
        }
        self.status_hint = format!(
            "音频输入：{}",
            if input == core::AudioInputSource::Mic {
                "麦克风（系统默认输入）"
            } else {
                "系统内录（WASAPI loopback）"
            }
        );
    }

    /// 只读波形视觉缩放；默认与 Audacity/Ardour 一样是 ×1。
    pub fn waveform_zoom(&self, track: TrackId) -> f32 {
        self.waveform_zooms.get(&track).copied().unwrap_or(1.0)
    }

    /// 设置每轨视觉缩放。只改绘制，不写工程、不进撤销、不重建音频。
    pub fn set_waveform_zoom(&mut self, index: usize, zoom: f32) {
        if !zoom.is_finite() {
            return;
        }
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        if !track.is_audio() {
            return;
        }
        let zoom = zoom.clamp(1.0, 32.0);
        self.waveform_zooms.insert(track.id, zoom);
        self.status_hint = format!("波形视觉缩放 ×{zoom}（不影响音量）");
    }

    /// 改轨道颜色（属性面板的色块）。只影响 UI/存盘，不碰音频。
    pub fn set_track_color(&mut self, id: TrackId, color: u32) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::set_track_color(project, id, color).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        self.status_hint = "轨道颜色已更新".to_owned();
    }

    /// 删除一轨。选中/编辑/录音目标都是稳定引用，删完只跑一次 `repair_refs()`。
    pub fn delete_track(&mut self, index: usize) -> bool {
        let Some(id) = self.project().tracks.get(index).map(|track| track.id) else {
            return false;
        };
        if self.recording {
            self.stop_recording();
        }
        // 删之前把名字取出来：状态栏那句提示说的就是这一轨。
        let Some(name) = self.project().track(id).map(|track| track.name.clone()) else {
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::delete_track(project, id).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        let len = self.project().tracks.len();
        self.track_heads.truncate(len);
        // 引用都还在工程里解析：选中轨落到同位置的下一条，编辑目标同轨相邻/第一块，
        // 录音目标指不到就清空——不再有「删一条轨、手工搬三处下标」这一步。
        self.repair_refs();
        // 删掉的轨连同「当前片段」一起没了：白描边要跟到新的编辑目标上，
        // 否则选中集合指着一块已经不存在的片段，编排区一片死寂。
        self.sync_clip_selection_to_editor();
        self.editor_open = self
            .project()
            .tracks
            .iter()
            .any(|track| !track.clips.is_empty());
        self.inline_edit = None;
        self.marker_drag = None;
        self.clip_drag = None;
        self.note_drag = None;
        self.note_draw = None;
        self.clear_note_selection();
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除轨道：{name}（Ctrl+Z 可撤销）");
        true
    }

    /// 轨道重排：`from` / `to` 都是**当前顺序**下的行号。返回是否真的挪了。
    ///
    /// 拖动中不写工程（只画插入线），松手时调这里——所以它就是一层撤销。
    /// 引用层不用改：选中轨、编辑片段、录音目标、arm 全是 ID。
    pub fn move_track(&mut self, from: usize, to: usize) -> bool {
        let Some(id) = self.project().tracks.get(from).map(|track| track.id) else {
            return false;
        };
        let Some(name) = self.project().track(id).map(|track| track.name.clone()) else {
            return false;
        };
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::tracks::move_track(project, id, to).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return false;
            }
        };
        if !commit.changed {
            return false;
        }
        let Some(now) = self.project().track_index(id) else {
            return false;
        };
        // 电平表按同一个置换换位置，否则重排后的那一帧条子会挂到邻居身上。
        self.meters.reorder(from, now);
        self.repair_refs();
        self.after_edit(&commit.changes);
        self.status_hint = format!("「{name}」挪到第 {} 轨（Ctrl+Z 可撤销）", now + 1);
        true
    }

    /// 改一轨音量（0..=1）。直接写引擎的运行时增益，不重建音源。
    ///
    /// 只在事务里写（拖动推子 / 双击复位都会先开一次），所以它占一层撤销；
    /// 事务外调用什么也不做。
    pub fn set_track_volume(&mut self, index: usize, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        if track.volume == volume {
            return;
        }
        let name = track.name.clone();
        if self
            .write_project(|project| {
                if let Some(track) = project.tracks.get_mut(index) {
                    track.volume = volume;
                }
            })
            .is_none()
        {
            return;
        }
        self.sync_track_mix(index);
        let text = format!("{name} 音量：{}%", data::volume_percent(volume));
        self.transient_hint(text);
    }

    /// 改**当前音源**的校准增益（dB）。
    ///
    /// 增益是音源的属性：同一个 `.sfz` 不管挂在哪条轨，天生的电平都一样，
    /// 所以这里只改登记表一处，然后按路径把新增益实时下发给正在用它的轨道；
    /// 工程文件里**没有**增益字段，不存在"每条轨各存一份"。
    pub fn set_instrument_gain(&mut self, path: &Path, gain_db: f32) {
        if !self.instruments.set_gain(path, gain_db) {
            self.status_hint = format!("{} 不在登记表里", path.display());
            return;
        }
        let gain = self.instruments.gain_of(path);
        // 只重新下发受影响的那几条轨；工程里没有增益字段，不存在"每条轨存一份"。
        for index in tracks_using(&self.project().tracks, path) {
            self.sync_track_mix(index);
        }
        // 拖动中不落盘：每帧写 3 KB JSON 会让拖动发抖；松手时由
        // `panels::browser` 统一保存一次。
        if self.gain_drag.is_none()
            && self.registry_persist
            && let Err(err) = self.instruments.save()
        {
            self.status_hint = format!("增益已生效，但写配置失败：{err}");
            return;
        }
        self.status_hint = format!(
            "音源增益：{} → {}",
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            data::gain_text(gain)
        );
    }

    /// 改一轨声像（-1 = 全左，0 = 居中，1 = 全右）。只在事务里写。
    pub fn set_track_pan(&mut self, index: usize, pan: f32) {
        let pan = pan.clamp(-1.0, 1.0);
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        if track.pan == pan {
            return;
        }
        let name = track.name.clone();
        if self
            .write_project(|project| {
                if let Some(track) = project.tracks.get_mut(index) {
                    track.pan = pan;
                }
            })
            .is_none()
        {
            return;
        }
        self.sync_track_mix(index);
        let text = format!("{name} 声像：{}", data::pan_text(pan));
        self.transient_hint(text);
    }

    /// 把音量/声像和**音源增益**同步到音频线程和 `audio.snapshot()`。
    fn sync_track_mix(&mut self, index: usize) {
        let Some(track) = self.project().tracks.get(index) else {
            return;
        };
        let (id, volume, pan) = (track.id, track.volume, track.pan);
        let gain = self.instruments.gain_of_track(track);
        if let Some(audio) = &mut self.audio {
            audio.set_track_mix(index, id, volume, gain, pan);
        }
    }

    /// 把某轨当前的自动化车道推给已开着的引擎。编辑时每帧调用，
    /// 不重建采样器；引擎下一块就能读到新曲线。
    pub fn sync_track_automation(&mut self, id: TrackId) {
        let Some(lanes) = self
            .project()
            .track(id)
            .map(|track| track.automation.clone())
        else {
            return;
        };
        if let Some(audio) = &mut self.audio {
            audio.set_track_automation(id, &lanes);
        }
    }

    pub fn audio_status_text(&self) -> String {
        if self.audio_is_loading() {
            return "后台加载中".to_owned();
        }
        match &self.audio {
            Some(audio) => format!(
                "{} kHz / {} ch",
                audio.engine.sample_rate() as f32 / 1000.0,
                audio.engine.channels()
            ),
            None => "音频未就绪".to_owned(),
        }
    }

    // ---------------------------------------------------------------- 设置

    /// 重新枚举输出设备。设备插拔后设置面板能看到最新列表。
    pub fn refresh_output_devices(&mut self) -> bool {
        match Engine::output_devices() {
            Ok(devices) => {
                self.out_devices = devices;
                true
            }
            Err(err) => {
                self.status_hint = format!("枚举输出设备失败：{err}");
                false
            }
        }
    }

    fn poll_stream_error(&mut self) {
        let fault = self.audio.as_ref().and_then(|audio| {
            audio
                .engine
                .take_stream_error()
                .map(|error| (audio.engine.device_name().to_owned(), error))
        });
        if let Some((device, error)) = fault {
            self.handle_stream_error(&device, &error);
        }
    }

    /// 运行时输出流失败：先停止和清音，再按设备名恢复原输出；原设备已消失才
    /// 回退到系统默认/第一可用输出。恢复后不自动继续播放，避免声音突然换到
    /// 另一个设备上。真正的设备重建只在 UI/控制线程做，绝不在 CPAL 错误回调里做。
    fn handle_stream_error(&mut self, failed_device: &str, error: &str) {
        let host_crashed = error.contains("音频宿主进程已退出");
        let failure = if host_crashed {
            format!("音频宿主进程异常退出（插件可能崩溃）：{error}")
        } else {
            format!("输出设备「{failed_device}」的音频流中断：{error}")
        };
        if host_crashed {
            let now = Instant::now();
            if self
                .last_host_crash
                .is_none_or(|last| now.duration_since(last) > Duration::from_secs(60))
            {
                self.host_crash_streak = 0;
            }
            self.host_crash_streak += 1;
            self.last_host_crash = Some(now);
            if self.host_crash_streak >= 2 {
                // 上一次恢复可能又被同一个 state 带崩；下一次先用 safe mode
                // 打开（只加载插件路径，不喂 state），至少能进工程。
                self.audio_safe_mode = true;
            }
            if self.host_crash_streak > 3 {
                self.audio = None;
                self.live = None;
                self.midi.set_sender(None);
                self.playing = false;
                self.audio_pending_rebuild = false;
                self.audio_error = Some(format!("{failure}；连续 3 次启动后崩溃，已停止自动重启"));
                self.status_hint =
                    "插件连续崩溃，已停止自动重启；请检查插件或在设置中手动重启音频".to_owned();
                return;
            }
        }
        if let Some(audio) = &self.audio {
            audio.engine.pause();
        }
        self.playing = false;
        self.panic_live_notes();
        if self.recording {
            // 保住已经收到的音符并结束录音事务；重建请求由下面的恢复统一消费。
            self.stop_recording();
        }

        if !self.audio_enabled {
            self.audio_pending_rebuild = false;
            self.audio_error = Some(failure.clone());
            self.status_hint = failure;
            return;
        }
        if !self.refresh_output_devices() {
            let detail = self.status_hint.clone();
            self.audio = None;
            self.live = None;
            self.midi.set_sender(None);
            self.audio_pending_rebuild = false;
            self.audio_error = Some(format!("{failure}；{detail}"));
            self.status_hint = format!("{failure}；{detail}。请重新连接输出后重启音频");
            return;
        }
        let recovery = output_recovery(&self.out_devices, failed_device)
            .map(|(device, kind)| (device.clone(), kind));
        let Some((device, kind)) = recovery else {
            self.audio = None;
            self.live = None;
            self.midi.set_sender(None);
            self.audio_pending_rebuild = false;
            self.audio_error = Some(failure.clone());
            self.status_hint = format!("{failure}；没有可用输出，请重新连接后在设置中重启音频");
            return;
        };

        self.audio_options.device_index = Some(device.index);
        self.settings.set_device(Some(device.name.clone()));
        self.restart_audio_with(AudioOperation::Recovery {
            failure,
            device,
            kind,
        });
    }

    /// 主输出推子。拖动时每帧都会调，下发原子量很便宜；落盘由调用方在松手时做。
    pub fn set_master_gain(&mut self, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        let gain = gain.clamp(storage::MASTER_MIN, storage::MASTER_MAX);
        self.settings.set_master_gain(gain);
        if let Some(audio) = &self.audio {
            audio.engine.set_master_gain(gain);
        }
    }

    /// 开关主总线限幅。调用方负责落盘。
    pub fn set_limiter(&mut self, on: bool) {
        self.settings.set_limiter(on);
        if let Some(audio) = &self.audio {
            audio.engine.set_limiter(on);
        }
        self.status_hint = if on {
            "限幅器：开".to_owned()
        } else {
            "限幅器：关".to_owned()
        };
    }

    /// 设置面板每次打开都重新枚举一次，插拔麦克风后不用重启。
    pub fn refresh_input_devices(&mut self) {
        self.in_devices_loaded = false;
        self.ensure_input_devices();
    }

    /// 枚举录音输入设备。设置面板和开始录音都会调用，只成功枚举一次。
    pub fn ensure_input_devices(&mut self) {
        if self.in_devices_loaded {
            return;
        }
        match motiflow_audio::capture::input_devices() {
            Ok(devices) => self.in_devices = devices,
            Err(err) => {
                self.in_devices.clear();
                trace::trace(format!("input devices: 枚举失败：{err}"));
            }
        }
        self.in_devices_loaded = true;
    }

    /// 设置里保存的设备名 → 本次录音使用的设备下标。
    /// 设备被拔掉时退回系统默认，并把原因交给状态栏，不悄悄换设备。
    pub fn selected_input_device(&mut self) -> (Option<usize>, Option<String>) {
        self.ensure_input_devices();
        let Some(wanted) = self.settings.input_device().map(str::to_owned) else {
            return (None, None);
        };
        match self.in_devices.iter().find(|device| device.name == wanted) {
            Some(device) => (Some(device.index), None),
            None => (
                None,
                Some(format!("找不到输入设备「{wanted}」，本次用系统默认")),
            ),
        }
    }

    /// 设置写回配置目录。失败只提示，不影响当前会话。
    pub fn save_settings(&mut self) {
        if !self.settings_persist {
            return;
        }
        if let Err(err) = self.settings.save() {
            self.status_hint = format!("设置没能写盘：{err}");
        }
    }

    /// 切换输出设备。失败时回退到原来的选择，不让坏设置留在配置里。
    pub fn select_output_device(&mut self, device: &OutputDeviceInfo) {
        if self
            .audio
            .as_ref()
            .is_some_and(|audio| audio.engine.device_name() == device.name)
        {
            return;
        }
        let previous_device = self.settings.device().map(str::to_owned);
        let previous_index = self.audio_options.device_index;
        self.settings.set_device(Some(device.name.clone()));
        self.audio_options.device_index = Some(device.index);
        self.restart_audio_with(AudioOperation::Output {
            device: device.clone(),
            previous_device,
            previous_index,
        });
    }

    /// 切缓冲。`None` = 设备默认。
    pub fn select_buffer_size(&mut self, size: Option<u32>) {
        if self.settings.buffer_size() == size {
            return;
        }
        let previous = self.settings.buffer_size();
        self.settings.set_buffer_size(size);
        self.audio_options.buffer_size = size;
        self.restart_audio_with(AudioOperation::Buffer { size, previous });
    }

    /// 工程里有没有 Kontakt。Kontakt 不允许在活实例上改采样率，必须整引擎
    /// 重建并从 autosave 恢复音色；这里只用来选择重建路径，不阻止切换。
    fn project_has_kontakt(&self) -> bool {
        if self.project().tracks.iter().any(|track| {
            let core::Instrument::Vst3 { plugin_path } = &track.instrument else {
                return false;
            };
            plugin_path
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("kontakt")
                })
                .unwrap_or(false)
        }) {
            return true;
        }
        self.audio.as_ref().is_some_and(|audio| {
            audio.engine.track_statuses().iter().any(|status| {
                matches!(
                    &status.source,
                    SourceStatus::Vst3 { name, .. }
                        if name.to_ascii_lowercase().contains("kontakt")
                )
            })
        })
    }

    /// 切采样率。失败（`UnsupportedConfig` 之类）**回退到上一个能用的值**。
    ///
    /// 采样率不在工程里，所以这一路不产生撤销层——这也是它必须独立于工程事务的原因。
    pub fn select_sample_rate(&mut self, rate: Option<u32>) {
        if self.settings.sample_rate() == rate {
            return;
        }
        let previous = self.settings.sample_rate();
        self.settings.set_sample_rate(rate);
        self.audio_options.sample_rate = rate;
        self.restart_audio_with(AudioOperation::SampleRate { rate, previous });
    }

    /// 节拍器音量（0..=1）。和应用级设置一样：不进撤销层。
    pub fn set_metronome_gain(&mut self, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        let gain = gain.clamp(0.0, 1.0);
        self.settings.set_metro_gain(gain);
        if let Some(audio) = &self.audio {
            audio.engine.set_metronome_gain(gain);
        }
    }

    // ---------------------------------------------------------------- 顶栏数值

    /// 改工程长度（小节）。**非破坏**：越界内容原样保留，只在状态栏报数量。
    pub fn set_project_length(&mut self, bars: i64) {
        // 这是唯一能显式给长度的路：别的路径（拖动）只增不减。
        let loop_before = self.project().loop_range;
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_length(project, bars)
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            self.status_hint = format!("工程长度：{} 小节", data::project_bars(self.project()));
            return;
        }
        let report = commit.value;
        self.after_edit(&commit.changes);
        let mut hint = format!("工程长度 → {bars} 小节");
        if report.out_of_range_clips > 0 {
            hint.push_str(&format!(
                " · {} 块片段在范围外，不参与走带",
                report.out_of_range_clips
            ));
        }
        if report.out_of_range_chords > 0 {
            hint.push_str(&format!(" · {} 个和弦在范围外", report.out_of_range_chords));
        }
        if self.project().loop_range != loop_before {
            // 循环不再被删（见 `Project::set_length`），只会被夹到新长度。
            hint.push_str(" · 循环区间跟到新长度");
        }
        self.status_hint = hint;
    }

    /// 改速度。工程只改第一段（MVP 没有速度轨），播放中的引擎下一块生效。
    pub fn set_tempo(&mut self, bpm: f64) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_tempo(project, bpm).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        let bpm = self.project().tempo.bpm_at(Tick::ZERO);
        self.after_edit(&commit.changes);
        self.status_hint = format!("速度：{bpm:.1} BPM");
    }

    /// 改拍号。编排区的行高/吸附都从 `project.meter` 推导，改完立刻生效。
    pub fn set_time_signature(&mut self, ts: TimeSignature) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_time_signature(project, ts).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        self.status_hint = format!("拍号：{ts}");
    }

    /// 设置标尺上的拍号变化点。校验、撤销与实时同步都走同一个编辑入口。
    pub fn set_time_signature_at_tick(&mut self, tick: Tick, ts: TimeSignature) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_time_signature_at(project, tick, ts).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        let bar = self.project().meter.bar_index_at(tick);
        self.status_hint = format!("第 {} 小节拍号：{ts}", bar + 1);
    }

    /// 删除标尺上的拍号变化点；tick 0 由顶栏修改，不能删除。
    pub fn remove_time_signature_point(&mut self, tick: Tick) {
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::remove_time_signature_at(project, tick).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            self.status_hint = "这一小节没有拍号点（或它是整首的起始拍号）".to_owned();
            return;
        }
        self.after_edit(&commit.changes);
        self.status_hint = "已删除拍号点".to_owned();
    }

    /// 改调性（下拉选的完整值）。工程里存的是显示文本，结构化值见
    /// [`motiflow_core::project::Key`]；`None` = 清除。
    pub fn set_key_value(&mut self, key: Option<core::Key>) {
        let text = key.map(|key| key.label()).unwrap_or_default();
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::project::set_key(project, &text).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return;
            }
        };
        if !commit.changed {
            return;
        }
        self.after_edit(&commit.changes);
        self.status_hint = if text.is_empty() {
            "调性：未设置".to_owned()
        } else {
            format!("调性：{text}")
        };
    }

    /// BPM 输入框提交。解析失败保留原值并提示，不往工程里写坏数据。
    pub fn commit_bpm_edit(&mut self) {
        let Some(edit) = self.value_edit.take() else {
            return;
        };
        match parse_bpm(&edit.text) {
            Some(bpm) => self.set_tempo(bpm),
            None => {
                self.status_hint = format!("BPM 输入无效：{}（20–400，可带小数）", edit.text.trim())
            }
        }
    }

    /// 工程长度输入框提交。解析失败只提示，不往工程里写坏数据。
    pub fn commit_length_edit(&mut self) {
        let Some(edit) = self.value_edit.take() else {
            return;
        };
        match data::parse_bars(&edit.text) {
            Some(bars) => self.set_project_length(bars),
            None => {
                self.status_hint = format!("工程长度输入无效：{}（1–2048 小节）", edit.text.trim())
            }
        }
    }

    /// 打开顶栏的起始拍号弹层（分子输入 + 分母六选一）。
    pub fn open_time_signature_popup(&mut self, anchor: egui::Rect) {
        if self.time_sig_popup.is_some() && self.time_sig_tick == Tick::ZERO {
            self.time_sig_popup = None;
            return;
        }
        self.open_time_signature_popup_at(Tick::ZERO, anchor);
    }

    /// 打开某个小节线上的拍号弹层。标尺标记与右键菜单共用。
    pub fn open_time_signature_popup_at(&mut self, tick: Tick, anchor: egui::Rect) {
        self.menu_open = None;
        self.value_edit = None;
        self.key_popup = None;
        self.inline_edit = None;
        let ts = self.project().meter.ts_at(tick);
        self.time_sig_tick = tick;
        self.time_sig_text = ts.numerator.to_string();
        self.time_sig_select_all = true;
        self.time_sig_popup = Some(anchor);
    }

    pub fn editor_clip(&self) -> Option<&core::Clip> {
        let (ti, ci) = self.editor_index();
        self.project().tracks.get(ti)?.clips.get(ci)
    }

    /// 当前编辑片段的 `(轨, 片段)` 下标。
    ///
    /// **只在当帧用**：命中测试、绘制、读音符。跨帧保存的是 `refs.editor_clip`。
    /// 没有可编辑片段时返回 `(0, 0)`（旧行为），调用方必须再用 `.get()` 兜底。
    pub fn editor_index(&self) -> (usize, usize) {
        self.refs
            .editor_clip
            .and_then(|at| self.project().clip_index(at))
            .unwrap_or((0, 0))
    }

    /// 设置编辑目标：传当帧拿到的下标，内部转成稳定引用。
    pub fn set_editor_clip(&mut self, track: usize, clip: usize) {
        self.refs.editor_clip = self.project().clip_ref(track, clip);
        self.clear_lane_interaction();
        // 程序性切换编辑目标 = 单选：多选是鼠标手势的结果，不该悄悄挂在新片段上。
        self.clip_selection.clear();
        self.clip_selection_cleared = false;
        if let Some(at) = self.refs.editor_clip {
            self.clip_selection.insert(at);
        }
        self.refs.refresh(self.session.project());
    }

    /// 只换「主片段」，不动多选集合。框选收尾 / Ctrl 加选时用。
    pub(crate) fn set_editor_primary(&mut self, track: usize, clip: usize) {
        self.refs.editor_clip = self.project().clip_ref(track, clip);
        self.clear_lane_interaction();
        self.refs.refresh(self.session.project());
    }

    /// 选中的片段（过滤掉已经删掉/挪走的旧引用）。空选择回退到当前编辑片段。
    pub fn selected_clip_refs(&self) -> Vec<core::ClipRef> {
        let mut refs: Vec<core::ClipRef> = self
            .clip_selection
            .iter()
            .copied()
            .filter(|at| self.project().clip(*at).is_some())
            .collect();
        if refs.is_empty()
            && !self.clip_selection_cleared
            && let Some(at) = self
                .refs
                .editor_clip
                .filter(|at| self.project().clip(*at).is_some())
        {
            refs.push(at);
        }
        refs
    }

    /// 这一块片段在不在选中集合里（空集合时，当前编辑片段算选中）。
    pub fn clip_is_selected(&self, at: core::ClipRef) -> bool {
        self.clip_selection.contains(&at)
            || (!self.clip_selection_cleared
                && self.clip_selection.is_empty()
                && self.refs.editor_clip == Some(at))
    }

    /// Ctrl+点击：有就取消、没有就加进来。取消主片段时把主片段挪到剩下的第一块。
    pub fn toggle_clip_selection(&mut self, track: usize, clip: usize) {
        let Some(at) = self.project().clip_ref(track, clip) else {
            return;
        };
        if !self.clip_selection.remove(&at) {
            self.clip_selection.insert(at);
            self.set_editor_primary(track, clip);
        } else if self.refs.editor_clip == Some(at)
            && let Some(next) = self.clip_selection.iter().next().copied()
            && let Some((ti, ci)) = self.project().clip_index(next)
        {
            self.set_editor_primary(ti, ci);
        }
        // Ctrl+点掉最后一块 = 显式空选区，不要让 Delete 又回退到主片段。
        self.clip_selection_cleared = self.clip_selection.is_empty();
    }

    /// Shift+点击：只加不减。
    pub fn add_clip_selection(&mut self, track: usize, clip: usize) {
        if let Some(at) = self.project().clip_ref(track, clip) {
            self.clip_selection_cleared = false;
            self.clip_selection.insert(at);
            if self.refs.editor_clip.is_none() {
                self.set_editor_primary(track, clip);
            }
        }
    }

    /// 删掉所有选中的片段（Delete 键 / 右键菜单）。返回删掉的块数。
    pub fn delete_selected_clips(&mut self) -> usize {
        let refs = self.selected_clip_refs();
        if refs.is_empty() {
            self.status_hint = "没有选中的片段".to_owned();
            return 0;
        }
        let commit = match self.session.apply(&mut self.refs, |project| {
            edit::clips::delete_clips(project, &refs).map(|changes| ((), changes))
        }) {
            Ok(commit) => commit,
            Err(err) => {
                self.note_edit_error(&err);
                return 0;
            }
        };
        if !commit.changed {
            return 0;
        }
        let removed = commit.changes.clips.len();
        self.clip_drag = None;
        self.repair_refs();
        // 删完卷帘会退到一块还活着的片段上（`repair_refs`）。那**就是**新的当前片段，
        // 选中集合要跟着它，不然编排区一块白描边都没有，只剩轨头亮着——看着像
        // 「什么都没选中」，而卷帘里明明在编一块（实机反馈）。
        self.sync_clip_selection_to_editor();
        self.after_edit(&commit.changes);
        self.status_hint = format!("已删除 {removed} 个片段（Ctrl+Z 可撤销）");
        removed
    }

    /// 程序性换了编辑目标之后（删片段 / 撤销 / 重做）：让选中集合里**有**
    /// 「卷帘正在编的那块」。
    ///
    /// 不做这件事的两种实机症状：删完片段卷帘退到另一块，编排区却一块白描边都
    /// 没有，只剩轨头亮着；撤销回来卷帘回到被删的那块，白描边还留在退过去的那块
    /// 上。两种都让人以为「选中的不是正在编的」。
    ///
    /// 做法：先扔掉已经不存在的引用（多选里删掉一块时，剩下那些是用户真的选着的，
    /// 不能连带清掉），再看集合里有没有编辑目标——有就不动（多选是用户的意图），
    /// 没有就把集合收成它一个，等于走一次 `set_editor_clip`。
    ///
    /// 只在**程序性**换目标时调，别塞进每帧的 `repair_refs()`：那样会把 Ctrl+点击
    /// 出来的显式空选区又填回去（`clip_selection_cleared` 存在的意义就是它）。
    fn sync_clip_selection_to_editor(&mut self) {
        let dead: Vec<core::ClipRef> = self
            .clip_selection
            .iter()
            .copied()
            .filter(|at| self.project().clip(*at).is_none())
            .collect();
        for at in dead {
            self.clip_selection.remove(&at);
        }
        match self
            .refs
            .editor_clip
            .filter(|at| self.project().clip(*at).is_some())
        {
            Some(at) if self.clip_selection.contains(&at) => {}
            Some(at) => {
                self.clip_selection.clear();
                self.clip_selection.insert(at);
                self.clip_selection_cleared = false;
            }
            // 全删光了 / 撤销到空工程：保持「显式空选区」，别让下一次 Delete
            // 回头去删主片段。
            None => {
                self.clip_selection.clear();
                self.clip_selection_cleared = true;
            }
        }
    }

    /// 修一次跨帧引用：删片段 / 删轨 / 撤销之后调用，每帧开头也顺手修一次。
    ///
    /// 编辑目标换了对象就清掉音符选择和手势状态——片段内下标对新片段没有意义。
    /// 轨道删掉/换工程后，清掉视图状态里已经不存在的自动化车道。
    fn prune_automation_open(&mut self) {
        let live: BTreeSet<TrackId> = self.project().tracks.iter().map(|track| track.id).collect();
        self.automation_open.retain(|(id, _)| live.contains(id));
    }

    fn repair_refs(&mut self) {
        let before = self.refs.editor_clip;
        self.refs.repair(self.session.project());
        self.prune_automation_open();
        if self
            .automation_drag
            .as_ref()
            .is_some_and(|drag| self.project().track(drag.track).is_none())
        {
            self.automation_drag = None;
        }
        if self.refs.editor_clip != before {
            self.clear_note_selection();
            self.clear_lane_interaction();
            self.note_drag = None;
            self.note_draw = None;
        }
        self.refs.refresh(self.session.project());
    }

    pub fn editor_track(&self) -> Option<&core::Track> {
        self.project().tracks.get(self.editor_index().0)
    }

    // ---------------------------------------------------------------- 选中轨

    /// 选中轨的稳定 ID。跨帧判断一律用它。
    pub fn selected_track_id(&self) -> Option<TrackId> {
        self.refs.selected_track
    }

    /// 选中轨的当帧下标（绘制、命中、需要 `Vec` 位置的地方用）。
    pub fn selected_track_index(&self) -> Option<usize> {
        self.refs
            .selected_track
            .and_then(|id| self.project().track_index(id))
    }

    pub fn selected_track(&self) -> Option<&core::Track> {
        self.refs
            .selected_track
            .and_then(|id| self.project().track(id))
    }

    /// 这一轨是不是选中轨：按下标问，内部比 ID（删轨/排序之后不会认错）。
    pub fn is_selected_track(&self, index: usize) -> bool {
        matches!(
            (self.project().tracks.get(index), self.refs.selected_track),
            (Some(track), Some(id)) if track.id == id
        )
    }

    /// 选中一轨：传当帧下标，存的是 ID。只改选中，监听由每帧的
    /// `sync_monitor_track` 自己跟。
    pub fn set_selected_track(&mut self, index: usize) {
        self.refs.selected_track = self.project().tracks.get(index).map(|track| track.id);
        self.refs.refresh(self.session.project());
    }

    /// 录音准备轨。`Track::armed` 是唯一事实，这里不缓存副本，所以不会不同步。
    pub fn armed_track_id(&self) -> Option<TrackId> {
        self.project()
            .tracks
            .iter()
            .find(|track| track.armed)
            .map(|track| track.id)
    }

    pub fn armed_track_index(&self) -> Option<usize> {
        self.project().tracks.iter().position(|track| track.armed)
    }

    /// 这一块是不是正在录的那块预览片段（录音期间它换个颜色、不许拖动）。
    pub fn is_recording_clip(&self, track: usize, clip: usize) -> bool {
        self.recording
            && self
                .refs
                .record_clip
                .and_then(|at| self.project().clip_index(at))
                == Some((track, clip))
    }

    fn window_resize(&self, ctx: &egui::Context) {
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let r = ctx.input(|i| i.content_rect());
        let e = 4.0;
        let l = p.x <= r.left() + e;
        let rr = p.x >= r.right() - e;
        let t = p.y <= r.top() + e;
        let b = p.y >= r.bottom() - e;
        let dir = match (l, rr, t, b) {
            (true, _, true, _) => Some(egui::ResizeDirection::NorthWest),
            (_, true, true, _) => Some(egui::ResizeDirection::NorthEast),
            (true, _, _, true) => Some(egui::ResizeDirection::SouthWest),
            (_, true, _, true) => Some(egui::ResizeDirection::SouthEast),
            (true, _, _, _) => Some(egui::ResizeDirection::West),
            (_, true, _, _) => Some(egui::ResizeDirection::East),
            (_, _, true, _) => Some(egui::ResizeDirection::North),
            (_, _, _, true) => Some(egui::ResizeDirection::South),
            _ => None,
        };
        if let Some(dir) = dir {
            ctx.set_cursor_icon(match dir {
                egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => {
                    egui::CursorIcon::ResizeNwSe
                }
                egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => {
                    egui::CursorIcon::ResizeNeSw
                }
                egui::ResizeDirection::North | egui::ResizeDirection::South => {
                    egui::CursorIcon::ResizeVertical
                }
                egui::ResizeDirection::East | egui::ResizeDirection::West => {
                    egui::CursorIcon::ResizeHorizontal
                }
            });
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }
}

/// 一段录音里「事件没进录音」的统计。
///
/// 三个来源**两两互斥**，所以总数就是精确求和：
///
/// - [`Self::fifo`]：引擎实时 FIFO 饱和丢掉的事件（`Engine::take_live_dropped`，
///   **take 语义**，取走即清零）。含 UI 键盘/试听/MIDI 的 CC 与弯音——它们的
///   最终状态走原子量、听感不受影响，但录音只读 FIFO，少了就是少了。
/// - [`Self::midi`]：MIDI 线程**彻底**送不出去的事件（`MidiState::take_send_failures`，
///   同样是 take 语义）：没有 sender（无声卡启动/引擎重建中）、锁中毒。有
///   sender 时 FIFO 入队失败只由引擎计数（`LiveRelay` 不重复计），所以这一项
///   和 `fifo` 一定没交集。
/// - [`Self::queued`]：录音队列（`RecordSender`）的累计丢弃数
///   （`Engine::recorded_dropped`，**累计值**）。累计值只能记基线取差，
///   每帧直接加会把同一批数一遍又一遍。
///
/// 早期版本用 `max(fifo, midi)` 去重，前提是「两边数的是同一批事件」。改成互斥
/// 口径后这个前提不再成立：同一批里既有 3 条 FIFO 丢弃、又有 2 条独立的
/// 「没送出去」时，`max` 只会报 3（少报 2）。现在是 `fifo + midi + queued`，
/// 既不会漏报，也不会把队列满时的同一条 MIDI 音符数两遍。
///
/// 所有计数只在**本段录音**内累加：起录时 [`Self::begin`] 会把上一段和
/// 非录音期间积下的旧溢出清干净，停止后保留数字供最终提示使用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordDrops {
    fifo: u64,
    midi: u64,
    /// 录音队列累计值的基线；`None` = 还没起录（这时来的数一律不算）。
    queue_base: Option<usize>,
    queued: u64,
    /// 本段录音里「没进录音」的 take 语义部分（= `fifo + midi` 的逐批累加）。
    missed: u64,
}

impl RecordDrops {
    /// 起录：清掉上一段的数字，并把录音队列累计值钉在当前值上当基线。
    pub fn begin(&mut self, queue_now: usize) {
        *self = Self {
            queue_base: Some(queue_now),
            ..Self::default()
        };
    }

    /// 合并**一批**取回来的计数（take 语义的两项 + 累计值的一项）。
    ///
    /// 只在录音期间调用：非录音期间的丢弃不属于任何一段录音，
    /// 混进来只会让「录音丢了几个」变成假数字。
    pub fn absorb(&mut self, live: LiveDropStats, midi_failures: u64, queue_now: usize) {
        let Some(base) = self.queue_base else {
            return;
        };
        self.fifo += live.total();
        self.midi += midi_failures;
        // 两个 take 语义来源互斥（见类型注释），精确相加，不取 max。
        self.missed += live.total() + midi_failures;
        // 累计值只增不减；引擎在录音中途被换掉会从 0 重新数，那时取差是 0，
        // `max` 保证已经记下的那部分不会缩水。
        self.queued = self.queued.max(queue_now.saturating_sub(base) as u64);
    }

    /// 本段录音「没进录音」的事件总数。
    pub fn total(&self) -> u64 {
        self.missed + self.queued
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// 实时 FIFO 少掉的事件数（含 MIDI 设备进来、但被引擎队列丢掉的那些）。
    pub fn fifo(&self) -> u64 {
        self.fifo
    }

    /// MIDI 线程彻底没送出去的事件数（引擎队列看不见的那部分）。
    pub fn midi(&self) -> u64 {
        self.midi
    }

    /// 录音队列这一段里新增的丢弃数。
    pub fn queued(&self) -> u64 {
        self.queued
    }
}

/// 录音事件配对后的绝对音符。用于把音频线程的时间戳落成 clip。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecordedNote {
    at: Tick,
    key: u8,
    velocity: u8,
    length: Tick,
}

/// 把本次 MIDI 事件合并到已有片段。原音符、表情、名称和起点保持不变；
/// 返回值附带本次新增的音符/表情数，空补录仍可回滚而不是误提交旧内容。
fn overdub_clip_from_events(
    base: &core::Clip,
    events: &[RecordedEvent],
    stop_at: Tick,
    quantize: Option<Tick>,
) -> (core::Clip, usize, usize) {
    let mut clip = base.clone();
    let mut new_notes: Vec<core::Note> = pair_recorded_notes(events, stop_at)
        .into_iter()
        .filter(|note| note.at >= base.start)
        .map(|note| core::Note {
            at: note.at - base.start,
            key: note.key,
            velocity: note.velocity,
            length: note.length.max(Tick(1)),
        })
        .collect();
    if let Some(grid) = quantize {
        motiflow_core::quantize::quantize_notes(&mut new_notes, grid);
    }
    let new_performance = recorded_performance(events, base.start, stop_at);
    let note_count = new_notes.len();
    let event_count = new_performance.len();
    if note_count > 0 || event_count > 0 {
        let mut end = base.end().max(stop_at);
        for note in &new_notes {
            end = end.max(base.start + note.at + note.length);
        }
        clip.length = (end - base.start).max(Tick(1));
    }
    clip.notes.extend(new_notes);
    clip.notes.sort_by_key(|note| (note.at, note.key));
    clip.performance.extend(new_performance);
    motiflow_core::performance::sort_by_at(&mut clip.performance);
    (clip, note_count, event_count)
}

/// 把录音事件压成一根 UI clip。录音预览和停止收尾共用同一套转换，
/// 避免“预览里有、停止后少一拍”的两套逻辑。
fn recording_clip_from_events(
    events: &[RecordedEvent],
    record_start: Tick,
    end_at: Tick,
    meter: &MeterMap,
    project_bars: usize,
    id: core::ClipId,
    quantize: Option<Tick>,
) -> core::Clip {
    let start_bar =
        (meter.bar_index_at(record_start).max(0) as usize).min(project_bars.saturating_sub(1));
    let clip_start = meter.bar_start(start_bar as i64).unwrap_or(Tick::ZERO);
    let first_bar_ticks = meter.ticks_per_bar_at(clip_start).max(1);
    let notes = pair_recorded_notes(events, end_at);
    let performance = recorded_performance(events, clip_start, end_at);
    let mut end_tick = end_at.0.max(clip_start.0 + first_bar_ticks);
    let mut clip_notes = Vec::with_capacity(notes.len());
    for note in &notes {
        let at = (note.at.0 - clip_start.0).max(0);
        end_tick = end_tick.max(note.at.0 + note.length.0);
        clip_notes.push(core::Note {
            at: Tick(at),
            key: note.key,
            velocity: note.velocity,
            length: note.length.max(Tick(1)),
        });
    }
    // 量化在 clip 内坐标里做：clip 起点对齐小节线，所以网格也是小节对齐的。
    // 量化后音符可能变长/变短，clip 长度要按量化后的终止位置重算一遍。
    if let Some(grid) = quantize {
        motiflow_core::quantize::quantize_notes(&mut clip_notes, grid);
        if let Some(last) = clip_notes
            .iter()
            .map(|note| note.at.0 + note.length.0)
            .max()
        {
            end_tick = end_tick.max(clip_start.0 + last);
        }
    }
    let end = Tick(end_tick);
    let end_position = meter.position(end);
    let end_bar = end_position.bar + i64::from(meter.bar_start(end_position.bar) != Some(end));
    let bars = (end_bar - start_bar as i64).max(1) as usize;
    let len_bars = bars.min(project_bars.saturating_sub(start_bar).max(1));
    let clip_end = meter
        .bar_start(start_bar as i64 + len_bars as i64)
        .unwrap_or(end);
    core::Clip {
        id,
        name: format!("录音 {}", id.0),
        start: clip_start,
        length: (clip_end - clip_start).max(Tick(1)),
        notes: clip_notes,
        performance,
        audio: None,
    }
}

/// 把录音里的 CC / 弯音转成片段内演奏事件。
///
/// - 只收首版开放的四条车道（CC64 / CC1 / CC11 / Pitch Bend）；
/// - **只记变化**：和上一条相同（或与默认值相同）的值不落盘，按住踏板不会
///   每块堆一个点；
/// - 时间戳由音频线程给出，减去片段起点；量化只作用于音符，这里一个 tick
///   都不动；
/// - 开始录音前已经踩下的踏板不伪造：没有收到事件就不写初始状态点。
fn recorded_performance(
    events: &[RecordedEvent],
    clip_start: Tick,
    stop_at: Tick,
) -> Vec<motiflow_core::performance::PerformanceEvent> {
    use motiflow_core::performance::{ExpressionTarget, PerformanceKind};

    let mut last: [i16; 4] =
        std::array::from_fn(|index| ExpressionTarget::ALL[index].default_value());
    let mut result = Vec::new();
    for event in events {
        if event.at < clip_start || event.at > stop_at {
            continue;
        }
        let (target, value) = match event.kind {
            RecordedKind::ControlChange { controller, value } => {
                let Some(target) = ExpressionTarget::ALL
                    .into_iter()
                    .find(|target| target.controller() == Some(controller))
                else {
                    continue;
                };
                (target, i16::from(value))
            }
            RecordedKind::PitchBend { value } => (ExpressionTarget::PitchBend, value),
            RecordedKind::NoteOn { .. } | RecordedKind::NoteOff { .. } => continue,
        };
        let index = ExpressionTarget::ALL
            .iter()
            .position(|candidate| *candidate == target)
            .unwrap_or(0);
        if last[index] == value {
            continue;
        }
        last[index] = value;
        // 合法性由构造器兜底：非法值宁可不写，也不把坏数据放进工程。
        let kind = match target {
            ExpressionTarget::PitchBend => PerformanceKind::pitch_bend(value),
            _ => target
                .controller()
                .and_then(|controller| PerformanceKind::control_change(controller, value as u8)),
        };
        if let Some(kind) = kind
            && let Some(event) =
                motiflow_core::performance::PerformanceEvent::new(event.at - clip_start, kind)
        {
            result.push(event);
        }
    }
    motiflow_core::performance::sort_by_at(&mut result);
    result
}

/// 录音片段不能盖住同一轨后面的那块：长度夹到它的起点（P2：同轨禁止重叠）。
///
/// 被夹掉的音符留在数据里（卷帘里 40% 淡显、不发声），把片段拖长就回来——
/// 和「音符越出片段边界」是同一条规则，不是另一种裁剪。
fn clamp_to_next_clip(
    project: &core::Project,
    track_index: usize,
    mut clip: core::Clip,
) -> core::Clip {
    let next_start = project.tracks.get(track_index).and_then(|track| {
        track
            .clips
            .iter()
            .filter(|other| other.id != clip.id && other.start > clip.start)
            .map(|other| other.start)
            .min()
    });
    if let Some(next_start) = next_start
        && next_start < clip.start + clip.length
    {
        clip.length = (next_start - clip.start).max(Tick(1));
    }
    clip
}

fn pair_recorded_notes(events: &[RecordedEvent], stop_at: Tick) -> Vec<RecordedNote> {
    use std::collections::BTreeMap;

    let mut open: BTreeMap<u8, (Tick, u8)> = BTreeMap::new();
    let mut notes = Vec::new();
    for event in events {
        match event.kind {
            RecordedKind::NoteOn { key, velocity } => {
                if let Some((at, velocity)) = open.insert(key, (event.at, velocity)) {
                    // 同音重复 note-on：把前一个音在当前位置收掉，避免丢音。
                    notes.push(RecordedNote {
                        at,
                        key,
                        velocity,
                        length: (event.at - at).max(Tick(1)),
                    });
                }
            }
            RecordedKind::NoteOff { key } => {
                if let Some((at, velocity)) = open.remove(&key) {
                    notes.push(RecordedNote {
                        at,
                        key,
                        velocity,
                        length: (event.at - at).max(Tick(1)),
                    });
                }
            }
            RecordedKind::ControlChange { .. } | RecordedKind::PitchBend { .. } => {}
        }
    }
    for (key, (at, velocity)) in open {
        notes.push(RecordedNote {
            at,
            key,
            velocity,
            length: (stop_at - at).max(Tick(1)),
        });
    }
    notes.sort_by_key(|note| (note.at.0, note.key));
    notes
}

/// 段落/和弦的「双击」判定：同一个标记、两次单击间隔不超过
/// [`MARKER_DOUBLE_CLICK_WINDOW`]。
///
/// 返回 `true` 时顺手把记录清掉，别让第三次单击又算一次双击。
/// 拖动开始时调用方要把记录清掉（见 `arrange.rs`），否则「拖完马上点一下」
/// 会被误判成双击。
pub fn note_marker_click(app: &mut App, marker: Marker, now: f64) -> bool {
    let double = is_marker_double_click(app.marker_click, marker, now);
    app.marker_click = if double { None } else { Some((marker, now)) };
    double
}

/// 两次单击是否算「同一个标记上的双击」。纯判定，方便单测。
fn is_marker_double_click(last: Option<(Marker, f64)>, marker: Marker, now: f64) -> bool {
    matches!(
        last,
        Some((prev, at)) if prev == marker && (now - at) <= MARKER_DOUBLE_CLICK_WINDOW
    )
}

/// 帧末该不该把一个还开着的事务收尾。纯判定，方便单测。
///
/// 三条：录音不看指针（它由「停止录音」收尾）、没有事务就没事可做、
/// 指针还按着就说明这次拖动还在继续。
fn settle_due(recording: bool, open: bool, primary_down: bool) -> bool {
    !recording && open && !primary_down
}

/// 这个控件是不是还在被主键拖着。
///
/// 为什么不能只看 `dragged_by(Primary)`：egui 的 `interaction.rs` 在**任何**按键的
/// `Released` 上都会清掉 `dragged`（中键点一下就中招），之后推子会停在那一刻，
/// 可人手还按着主键。兜底条件用**自己的**记录：这次手势是这个控件开的（`claim_gesture`）、
/// 主键还按着 → 继续算拖动。
///
/// Esc 取消之后手势已经关了，`owns_gesture` 自然为 false，兜底不会把工程重新改回去；
/// 这里也**不**重新 begin 事务，提交仍交给帧末的 `settle_open_transaction`。
fn still_dragging_by_primary(ui: &egui::Ui, app: &App, resp: &egui::Response) -> bool {
    resp.dragged_by(egui::PointerButton::Primary)
        || (app.owns_gesture(resp.id) && ui.input(|i| i.pointer.primary_down()))
}

/// 再制的落点：从源块末尾起，找第一个放得下它的空位。
///
/// 早先是「下一块的起点」，没有下一块才落到源块末尾。拆分出来的两半首尾相接，
/// 「下一块的起点」上正站着右半块，再制必然被 `add_clip` 以重叠拒绝
/// （review 第五轮 2.2）。规则现在一句话说得清：**紧挨着源块，被占就跳到
/// 占位者末尾继续找**，也就是排到同一轨上这串相邻片段的后面。
///
/// 返回的落点可能已经超出工程末尾，由调用方按「放不下」处理（`clip_fits_at`）。
fn duplicate_target(clips: &[core::Clip], index: usize, length: Tick) -> Option<Tick> {
    let source = clips.get(index)?;
    let len = length.0.max(1);
    let mut at = source.end();
    // 每被挡一次就把 `at` 推到那块末尾：严格单调，最多推进片段数那么多轮。
    for _ in 0..=clips.len() {
        let blocker = clips
            .iter()
            .filter(|clip| clip.id != source.id)
            .find(|clip| clip.start < at + Tick(len) && at < clip.end());
        match blocker {
            Some(clip) => at = clip.end(),
            None => return Some(at),
        }
    }
    None
}

/// 粘贴的落点：吸到网格之后**拉回工程里**（起点最远到最后一小节开头）。
///
/// 只有粘贴用这条：落点是用户自己指的（播放头），拉回工程里比「粘到范围外、
/// 一点声音都没有」好懂。再制不用它——再制的落点已经按空位算过，
/// 往回拉只会正好压到邻居身上。
fn paste_target(at: Tick, max_start: Tick) -> Tick {
    at.clamp(Tick::ZERO, max_start.max(Tick::ZERO))
}

/// 落位前的校验：起点不早于 0、长度至少 1 tick、整块落在工程里。
///
/// 放不下就直说，不截长度、也不偷偷挪起点：那两种都会让人以为「弄好了」，
/// 事后才发现少了半块。
fn clip_fits_at(start: Tick, length: Tick, project_length: Tick) -> bool {
    start.0 >= 0 && length.0 >= 1 && start.0 + length.0 <= project_length.0
}

fn note_name(midi: u8) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(midi % 12) as usize], midi as i32 / 12 - 1)
}

/// 电脑键盘 → 相对 C 的半音偏移。A/W/S/E/D/F/T/G/Y/H/U/J/K/O/L/P/;。
/// 电脑键盘按住的音，按**物理键**索引。
///
/// 理由见 `App::pc_notes` 的注释：八度一变，同一个物理键对应的音符就换了，
/// 收尾必须回到「按下时那个音」，否则就是挂音。
#[derive(Default, Debug)]
pub struct PcKeys {
    notes: HashMap<egui::Key, u8>,
}

impl PcKeys {
    /// 记下这个物理键正在响的音；已经按着（键重复）时返回 `false`。
    #[must_use]
    pub fn press(&mut self, key: egui::Key, note: u8) -> bool {
        self.notes.insert(key, note).is_none()
    }

    /// 松开这个物理键，返回**它当时按响的那个音**。
    pub fn release(&mut self, key: egui::Key) -> Option<u8> {
        self.notes.remove(&key)
    }

    /// 取走全部正在响的音（关键盘/清音时逐个收尾）。
    pub fn drain(&mut self) -> Vec<u8> {
        self.notes.drain().map(|(_, note)| note).collect()
    }

    pub fn clear(&mut self) {
        self.notes.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
}

#[cfg(test)]
mod pc_keys_tests {
    use super::{PcKeys, computer_key_offset};
    use eframe::egui;

    /// 按着键换八度再松手，收尾必须回到**按下时那个音**。
    ///
    /// 老实现按「当前八度算出来的音符」记，换八度后松键算出来是另一个音，
    /// 表里移不掉 → 那个音永远收不到 Note Off（实机：一边弹一边按 Z/X 爬八度，
    /// 最后总有个音挂着）。
    #[test]
    fn octave_shift_still_releases_the_note_that_was_pressed() {
        let octave = 3;
        let pressed = (octave + 1) * 12 + computer_key_offset(egui::Key::A).unwrap();
        let mut keys = PcKeys::default();
        assert!(keys.press(egui::Key::A, pressed as u8));

        // 八度往上爬两格：同一个物理键现在会算出另一个音。
        let shifted = (octave + 2) * 12 + computer_key_offset(egui::Key::A).unwrap();
        assert_ne!(shifted, pressed, "夹具必须让新旧八度算出不同的音");

        assert_eq!(keys.release(egui::Key::A), Some(pressed as u8));
        assert!(keys.is_empty());
    }

    /// 同一个物理键重复按下（键盘自重复）只算一次。
    #[test]
    fn repeated_press_is_ignored() {
        let mut keys = PcKeys::default();
        assert!(keys.press(egui::Key::A, 60));
        assert!(!keys.press(egui::Key::A, 60));
        assert_eq!(keys.release(egui::Key::A), Some(60));
        assert_eq!(keys.release(egui::Key::A), None);
    }
}

fn computer_key_offset(key: egui::Key) -> Option<i32> {
    Some(match key {
        egui::Key::A => 0,
        egui::Key::W => 1,
        egui::Key::S => 2,
        egui::Key::E => 3,
        egui::Key::D => 4,
        egui::Key::F => 5,
        egui::Key::T => 6,
        egui::Key::G => 7,
        egui::Key::Y => 8,
        egui::Key::H => 9,
        egui::Key::U => 10,
        egui::Key::J => 11,
        egui::Key::K => 12,
        egui::Key::O => 13,
        egui::Key::L => 14,
        egui::Key::P => 15,
        egui::Key::Semicolon => 16,
        _ => return None,
    })
}

fn paint_panel(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.set_clip_rect(ui.max_rect());
    add(ui);
}

impl eframe::App for App {
    /// 关窗请求在 `logic` 里处理：窗口最小化/被遮挡时 `ui` 不会被调用，
    /// 但关窗事件照样会来，不能在那里丢改动。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_close_request(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame_ui(ui);
    }
}

impl App {
    /// 画一整帧。**不碰 `eframe::Frame`**：交互测试台直接喂一个 Ui 就能跑，
    /// 不用造窗口、不用开声卡。
    pub(crate) fn frame_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.tick(&ctx);
        self.update_audio_recording_peaks();
        if self.audio_recording.is_some() {
            ctx.request_repaint();
        }
        self.handle_dropped_audio(&ctx);
        // 撤销被裁剪过：提示一次就够，别每帧刷。
        if self.session.take_trimmed_notice() {
            self.status_hint = "撤销历史已达上限，最早的一步已丢弃".to_owned();
        }
        // 跨帧引用每帧修一次：删片段/删轨/撤销之后，编辑目标自动落到相邻块。
        self.repair_refs();
        // 标题只在变化时发：send_viewport_cmd 内部会 request_repaint，
        // 每帧发一次就等于界面永远不停帧（空闲 CPU 就是这么烧起来的）。
        let title = self.window_title();
        if self.window_title_sent.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title_sent = Some(title);
        }

        // 1. 顶部：菜单栏、工具栏
        egui::Panel::top("menubar")
            .exact_size(theme::MENUBAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::menubar(self, ui)));
        egui::Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::toolbar(self, ui)));

        // 2. 底部：状态栏、MIDI 键盘（顺序不能反：先加的在外侧）
        egui::Panel::bottom("statusbar")
            .exact_size(theme::STATUS_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::statusbar(self, ui)));
        egui::Panel::bottom("keyboard")
            .exact_size(theme::KEYBOARD_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::keyboard(self, ui)));

        // 3. 左侧活动栏 + 浏览器
        egui::Panel::left("activitybar")
            .exact_size(theme::ACTIVITY_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| {
                paint_panel(ui, |ui| chrome::activity_bar(self, ui))
            });
        let st = ctx.animate_bool_with_time(egui::Id::new("sidebar_anim"), self.sidebar_open, 0.18);
        let sw = self.sidebar_w.clamp(140.0, 380.0) * st;
        let mut sidebar_rect = None;
        if sw > 0.5 {
            let panel = egui::Panel::left("sidebar")
                .exact_size(sw)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::NONE)
                .show(ui, |ui| paint_panel(ui, |ui| chrome::sidebar(self, ui)));
            sidebar_rect = Some(panel.response.rect);
        }

        // 4. 右侧检查器
        let it =
            ctx.animate_bool_with_time(egui::Id::new("inspector_anim"), self.inspector_open, 0.18);
        let iw = theme::INSPECTOR_RAIL_W
            + (self.inspector_w.clamp(180.0, 380.0) - theme::INSPECTOR_RAIL_W) * it;
        let inspector_rect = egui::Panel::right("inspector")
            .exact_size(iw)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::inspector(self, ui)))
            .response
            .rect;

        // 5. 中间：钢琴卷帘在编排区下方、键盘上方，宽度只覆盖中栏
        if self.editor_open {
            egui::Panel::bottom("clip_editor")
                .exact_size(self.editor_h)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::NONE)
                .show(ui, |ui| paint_panel(ui, |ui| arrange::piano_roll(self, ui)));
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                paint_panel(ui, |ui| arrange::arrangement(self, ui))
            });

        // 6. 侧栏 / 检查器的拖动分隔条。
        //
        // 必须是**最后**注册的控件：命中区左右各跨 4px，正好压在两侧面板的边上，
        // egui 的命中测试按注册顺序取最上面那个，早注册就被下面那些控件抢走。
        // 也不能做成一条独立的 `Panel`：`Panel` 自带一条会吃掉指针的 resize 边，
        // 而且条宽会把真正的边界挤开，用户瞄着那条 1px 边框反而抓不到。
        let divider = |ui: &mut egui::Ui, id: &str, edge_x: f32, rect: egui::Rect| {
            let rect = egui::Rect::from_min_max(
                egui::pos2(edge_x - 4.0, rect.top()),
                egui::pos2(edge_x + 4.0, rect.bottom()),
            );
            #[cfg(test)]
            match id {
                "sidebar_resize_handle" => crate::ui::probe::record_sidebar_divider(rect),
                _ => crate::ui::probe::record_inspector_divider(rect),
            }
            widgets::divider(ui, rect, id, edge_x - 0.5)
        };
        if let Some(rect) = sidebar_rect
            && self.sidebar_open
            && st > 0.99
            && let Some(dx) = divider(ui, "sidebar_resize_handle", rect.right(), rect)
        {
            self.sidebar_w = (self.sidebar_w + dx).clamp(140.0, 380.0);
        }
        if self.inspector_open
            && it > 0.99
            && let Some(dx) = divider(
                ui,
                "inspector_resize_handle",
                inspector_rect.left(),
                inspector_rect,
            )
        {
            // 检查器在右边：往右拖是变窄，所以位移取反。
            self.inspector_w = (self.inspector_w - dx).clamp(180.0, 380.0);
        }

        chrome::export_audio(self, &ctx);
        chrome::export_overwrite_confirm(self, &ctx);
        chrome::confirm_plugin_state(self, &ctx);
        chrome::confirm_unsaved(self, &ctx);
        chrome::inline_editor(self, &ctx);
        chrome::value_editor(self, &ctx);
        chrome::key_menu(self, &ctx);
        chrome::time_signature_menu(self, &ctx);
        if self.close_now {
            self.close_now = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.window_resize(&ctx);
        // 指针已松手却没控件来收尾（拖出视口/控件被删）的兜底。
        self.settle_open_transaction(&ctx);
        // 帧末统一处理这一帧攒下的结构编辑：引擎只重装一次。
        self.flush_audio();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::time::PPQ;

    /// 导出对话框用上次的设置开头：位深/格式/分轨/余量都要还原。
    #[test]
    fn export_dialog_restores_last_prefs() {
        let dialog = ExportDialog::from_prefs(96_000, 16, "mp3", true, 0.5);
        assert_eq!(dialog.sample_rate, 96_000);
        assert_eq!(dialog.encoding, WavEncoding::Pcm16);
        assert_eq!(dialog.format, crate::export_job::AudioFormat::Mp3);
        assert!(dialog.stems);
        assert!((dialog.tail_seconds - 0.5).abs() < 1e-6);
    }

    /// 松手时该挪到哪一行：前提变了就放弃（review 2.3 的兜底那一层）。
    #[test]
    fn track_drop_target_gives_up_when_the_premise_changed() {
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 8);
        for id in 1..=3 {
            project.tracks.push(core::Track::new(
                core::TrackId(id),
                "T",
                core::Instrument::Unloaded,
            ));
        }
        let drag = |from: usize, target: usize| TrackDrag {
            id: core::TrackId(from as u64 + 1),
            from,
            target,
        };

        assert_eq!(
            arrange::track_drop_target(&project, drag(0, 2)),
            Some(2),
            "正常拖动"
        );
        assert_eq!(
            arrange::track_drop_target(&project, drag(1, 1)),
            None,
            "位置没变，不用挪"
        );
        assert_eq!(
            arrange::track_drop_target(&project, drag(0, 9)),
            None,
            "目标行不存在（拖动期间工程变短了）"
        );

        // 拖动期间这条轨被删掉：`from` 这一行已经换人了，按 ID 认不出来就放弃。
        project.tracks.remove(0);
        assert_eq!(arrange::track_drop_target(&project, drag(0, 2)), None);
    }

    /// 再制落点：从源块末尾往后找第一个空位，占着的邻居要跳过去。
    ///
    /// 早先取「下一块的起点」，拆分出来的两半首尾相接时那个点上正站着右半块，
    /// 再制必然被拒绝（review 第五轮 2.2）。
    #[test]
    fn duplicate_target_skips_occupied_neighbours() {
        // 拆分后首尾相接的两半。
        let halves = vec![
            core::Clip::new(core::ClipId(1), "left", Tick::ZERO, Tick(1920)),
            core::Clip::new(core::ClipId(2), "right", Tick(1920), Tick(1920)),
        ];
        assert_eq!(
            duplicate_target(&halves, 0, Tick(1920)),
            Some(Tick(3840)),
            "右半挡着，得排到它后面"
        );
        assert_eq!(
            duplicate_target(&halves, 1, Tick(1920)),
            Some(Tick(3840)),
            "最后一块后面没有东西"
        );
        assert_eq!(
            duplicate_target(&halves, 9, Tick(1920)),
            None,
            "下标越界就是没有可再制的"
        );

        // 中间有缝：左边那块后面就放得下，不用往后跳。
        let gapped = vec![
            core::Clip::new(core::ClipId(1), "a", Tick::ZERO, Tick(1920)),
            core::Clip::new(core::ClipId(2), "b", Tick(4800), Tick(1920)),
        ];
        assert_eq!(duplicate_target(&gapped, 0, Tick(1920)), Some(Tick(1920)));

        // 一串首尾相接：跳过整串。
        let run = vec![
            core::Clip::new(core::ClipId(1), "a", Tick::ZERO, Tick(1920)),
            core::Clip::new(core::ClipId(2), "b", Tick(1920), Tick(1920)),
            core::Clip::new(core::ClipId(3), "c", Tick(3840), Tick(240)),
        ];
        assert_eq!(duplicate_target(&run, 0, Tick(1920)), Some(Tick(4080)));
    }

    /// 全路径：相邻半块再制 → 找落点 → 真的进得去工程。
    /// 这是 review 第五轮 2.2 的复现路径，只断言落点数值是抓不到问题的。
    #[test]
    fn duplicating_a_neighbouring_half_actually_lands() {
        let bar = 4 * PPQ;
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 8);
        let track = core::Track::new(core::TrackId(1), "T", core::Instrument::Unloaded);
        project.tracks.push(track);
        for (id, start, len) in [(1, 0, 1920), (2, 1920, 1920)] {
            edit::clips::add_clip(
                &mut project,
                core::TrackId(1),
                core::Clip::new(core::ClipId(id), "c", Tick(start), Tick(len)),
            )
            .expect("两半互不重叠");
        }

        let clips = project.track(core::TrackId(1)).unwrap().clips.clone();
        let source = clips[0].clone();
        let at = duplicate_target(&clips, 0, source.length).expect("有落点");
        assert!(
            clip_fits_at(at, source.length, project.length),
            "落点 {at:?} 得在工程里"
        );

        let mut copy = source;
        copy.id = core::ClipId(9);
        copy.start = at;
        edit::clips::add_clip(&mut project, core::TrackId(1), copy)
            .expect("左半块的再制必须真的落得下");

        let starts: Vec<i64> = project
            .track(core::TrackId(1))
            .unwrap()
            .clips
            .iter()
            .map(|clip| clip.start.0)
            .collect();
        assert_eq!(starts, vec![0, 1920, 3840]);
        assert!(bar > 0);
    }

    /// 落位前的校验：整块必须落在工程里，不截长度也不挪起点。
    #[test]
    fn clip_fits_at_is_strict_about_the_project_end() {
        let bar = 4 * PPQ;
        let project_length = Tick(8 * bar);

        assert!(clip_fits_at(Tick(1920), Tick(1920), project_length));
        assert!(
            clip_fits_at(Tick(7 * bar), Tick(bar), project_length),
            "正好顶到末尾也算放得下"
        );
        assert!(
            !clip_fits_at(Tick(7 * bar), Tick(bar + 1), project_length),
            "多一个 tick 也不行"
        );
        assert!(
            !clip_fits_at(Tick(-1), Tick(240), project_length),
            "起点不能为负"
        );
        assert!(
            !clip_fits_at(Tick(0), Tick(0), project_length),
            "长度至少 1 tick"
        );
    }

    /// 粘贴落点才会被拉回工程里：播放头跑到末尾之外也粘得进去。
    #[test]
    fn paste_target_pulls_the_playhead_back_inside() {
        let bar = 4 * PPQ;
        let last_bar = Tick(7 * bar);
        assert_eq!(paste_target(Tick(1920), last_bar), Tick(1920));
        assert_eq!(
            paste_target(Tick(99 * bar), last_bar),
            Tick(7 * bar),
            "最多挪到最后一小节开头"
        );
        assert_eq!(paste_target(Tick(-500), last_bar), Tick::ZERO);
    }

    /// 双击窗口要能容忍 Windows 默认的双击速度（500 ms 上下）。
    /// 这里锁的是「0.45 s 的两次单击算双击、0.7 s 不算」，防止以后
    /// 有人把窗口改回 egui 的 0.3 s —— 那正是实机「双击改名没反应」的原因。
    #[test]
    fn marker_double_click_allows_slow_double_clicks() {
        let section = Marker::Section(0);
        assert!(
            is_marker_double_click(Some((section, 1.0)), section, 1.45),
            "0.45 s 的两次单击必须算双击"
        );
        assert!(
            !is_marker_double_click(Some((section, 1.0)), section, 1.7),
            "0.7 s 已经很明确是两次独立单击"
        );
        assert!(
            !is_marker_double_click(Some((section, 1.0)), Marker::Chord(0), 1.1),
            "落在不同标记上不算双击"
        );
        assert!(
            !is_marker_double_click(None, section, 1.0),
            "第一次单击没有历史"
        );
    }

    /// 帧末兜底的判定：只有「不是录音 + 事务开着 + 指针已松」才收尾。
    ///
    /// 只断言布尔值不够——真出事的是「该收尾时没提交」或「提交了两次」。
    /// 这里把帧末真正做的事走一遍：按下 → 写 → 还按着不收 → 松开才 commit，
    /// 整段拖动只占一层历史，撤销能回到拖动之前。
    #[test]
    fn a_transaction_is_settled_only_after_the_pointer_is_released() {
        assert!(!settle_due(false, false, false), "没有事务就没事可做");
        assert!(!settle_due(false, true, true), "指针还按着，拖动没结束");
        assert!(settle_due(false, true, false), "松手就该收尾");
        assert!(!settle_due(true, true, false), "录音由停止录音收尾");

        let mut session = Session::new(data::new_project());
        let mut refs = EditorRefs::default();
        let before = session.project().tracks[0].volume;
        let txn = session.begin(&refs).expect("事务应当能打开");

        // 拖动中的两帧：每帧都在写，事务一直开着。
        session.write(txn, |p| p.tracks[0].volume = 0.3).unwrap();
        assert!(
            !settle_due(false, session.is_open(), true),
            "手指还按着，不收尾"
        );
        session.write(txn, |p| p.tracks[0].volume = 0.45).unwrap();
        assert!(session.is_open(), "拖动中事务必须开着");

        // 帧末：primary 松开，判定成立就走 commit。
        if settle_due(false, session.is_open(), false) {
            assert!(session.commit(txn), "整段拖动落地一层");
        }
        assert!(!session.is_open(), "收尾之后事务不在了");
        assert_eq!(session.undo_depth(), 1, "一次拖动只占一层历史");
        assert!(session.is_dirty(), "改过就不是保存点了");

        session.undo(&mut refs).expect("撤销这一步");
        assert_eq!(
            session.project().tracks[0].volume,
            before,
            "撤销回到拖动之前"
        );
    }

    /// 过载灯必须锁存：削顶常常只有一两个样本，不锁存根本看不见。
    /// 反过来，峰值回到正常后要自己灭掉，不能一直亮着吓人。
    #[test]
    fn clip_light_latches_then_clears() {
        let mut until = 0.0;
        assert!(!step_clip(&mut until, 1.0, 0.9), "没超过 0 dBFS 不该亮");
        assert!(step_clip(&mut until, 1.0, 1.02), "超过 0 dBFS 必须亮");
        // 峰值早就掉回 0.2 了，灯还得亮着——这就是锁存的意义。
        assert!(step_clip(&mut until, 1.5, 0.2));
        assert!(step_clip(&mut until, 2.1, 0.0));
        assert!(!step_clip(&mut until, 2.3, 0.0), "1.2 秒后必须灭");
    }

    /// 电平表必须**彻底**归零：只要残留一个 1e-5 级的正数，
    /// tick 里就会一直 request_repaint_after，空闲 CPU 又烧回去了。
    #[test]
    fn meter_decays_to_exact_zero() {
        let mut level = 0.5;
        let mut busy = true;
        for _ in 0..80 {
            busy = step_meter(&mut level, 0.0, 0.05);
        }
        assert!(!busy, "静音 4 秒后还要求继续重绘");
        assert_eq!(level, 0.0);
    }

    /// 起音立刻跟满（不许漏瞬态）；回落要**每帧都在动**，
    /// 不能像之前的"峰值保持 0.9s"那样先僵住再掉一格。
    #[test]
    fn meter_rises_instantly_and_falls_every_frame() {
        let mut level = 0.0;
        assert!(step_meter(&mut level, 0.4, 0.016));
        assert_eq!(level, 0.4);

        let mut prev = level;
        let mut steps = 0;
        while level > 0.0 && steps < 100 {
            step_meter(&mut level, 0.0, 0.016);
            assert!(level < prev, "回落时每一帧都必须有变化");
            prev = level;
            steps += 1;
        }
        // 120ms 时间常数 + -48dB 的显示下限，大约 35 帧（≈0.55s）掉干净。
        assert!(steps < 45, "回落太慢：{steps} 帧");
        assert_eq!(level, 0.0);
    }

    /// dB 刻度：-48 dB 在底、0 dB 在顶，超过 0 dB 也不再往上顶。
    #[test]
    fn meter_fraction_is_db_scaled() {
        assert_eq!(widgets::meter_fraction(0.0), 0.0);
        assert!((widgets::meter_fraction(1.0) - 1.0).abs() < 1e-6);
        // -24 dB（振幅 0.0631）正好在条子正中：线性映射在这里只有 6%。
        assert!((widgets::meter_fraction(0.0631) - 0.5).abs() < 0.01);
        assert_eq!(widgets::meter_fraction(4.0), 1.0);
    }

    /// 音源增益是音源维度的：只有用同一 `.sfz` 的轨道会被重新下发；
    /// 用别的音源、或者没挂音源的轨道不许被动到。
    #[test]
    fn tracks_using_matches_only_that_instrument() {
        let sfz = Path::new("a/piano.sfz");
        let other = Path::new("a/pad.sfz");
        let tracks = vec![
            core::Track::new(
                TrackId(1),
                "P1",
                core::Instrument::Sfizz {
                    sfz_path: sfz.to_path_buf(),
                },
            ),
            core::Track::new(
                TrackId(2),
                "P2",
                core::Instrument::Sfizz {
                    sfz_path: sfz.to_path_buf(),
                },
            ),
            core::Track::new(
                TrackId(3),
                "Pad",
                core::Instrument::Sfizz {
                    sfz_path: other.to_path_buf(),
                },
            ),
            core::Track::new(
                TrackId(4),
                "Kontakt",
                core::Instrument::Vst3 {
                    plugin_path: PathBuf::from("Plugins/Kontakt 8.vst3"),
                },
            ),
            core::Track::new(TrackId(5), "Empty", core::Instrument::Unloaded),
        ];

        assert_eq!(tracks_using(&tracks, sfz), vec![0, 1]);
        assert!(tracks_using(&tracks, other).eq(&[2]));
        assert!(
            tracks_using(&tracks, Path::new("Plugins/Kontakt 8.vst3")).eq(&[3]),
            "VST3 音源的增益也要能实时下发给正在用它的轨道"
        );
        assert!(tracks_using(&tracks, Path::new("a/none.sfz")).is_empty());
    }

    /// 同批的 fifo=3 与独立的 midi=2 是两批不同事件：合计必须是 5（旧实现取
    /// max 只报 3，少报 2）。
    #[test]
    fn record_drops_add_up_across_independent_sources() {
        let live = LiveDropStats {
            note_events: 0,
            control_events: 3,
            other_events: 0,
        };
        let mut drops = RecordDrops::default();
        drops.begin(0);
        drops.absorb(live, 2, 0);

        assert_eq!(drops.fifo(), 3);
        assert_eq!(drops.midi(), 2);
        assert_eq!(drops.total(), 5, "两个互斥来源必须精确相加");
        assert!(!drops.is_empty());

        // take 语义：下一批干净就是 0，不会把同一批再算一遍。
        drops.absorb(LiveDropStats::default(), 0, 0);
        assert_eq!(drops.total(), 5, "已经记下的不能缩水");

        // 录音队列是累计值：这里只取基线之后的增量。
        drops.absorb(LiveDropStats::default(), 0, 4);
        assert_eq!(drops.queued(), 4);
        assert_eq!(drops.total(), 9);
    }

    /// 队列满时丢掉的一条 MIDI 音符：引擎 FIFO 计数 +1、MIDI 彻底失败 +0，
    /// 合计必须还是 1（不能因为「MIDI 也丢过」就双计）。
    #[test]
    fn a_full_fifo_midi_drop_is_counted_once() {
        let (sender, _receiver) = motiflow_audio::live::channel();
        for index in 0..1024 {
            assert!(sender.note_on(None, (index % 128) as u8, 100));
        }
        assert!(!sender.note_on(None, 60, 100), "第 1025 条进不去");

        let engine = sender.take_dropped();
        let relay_failures = 0; // 有 sender：LiveRelay 不再重复计（见 midi.rs 的测试）
        let mut drops = RecordDrops::default();
        drops.begin(0);
        drops.absorb(engine, relay_failures, 0);

        assert_eq!(engine.total(), 1, "引擎队列必须数到这一条");
        assert_eq!(drops.fifo(), 1);
        assert_eq!(drops.midi(), 0);
        assert_eq!(drops.total(), 1, "同一条事件不能被数两遍");
    }

    /// 非录音期间的丢弃不进统计；起录清零；停止后数字留着给最终提示。
    #[test]
    fn record_drops_only_count_inside_the_recording() {
        let mut app = App::for_test(egui::Context::default());
        let live = LiveDropStats {
            note_events: 1,
            control_events: 2,
            other_events: 0,
        };

        // 还没起录（queue_base 是 None）：无论取回什么都不能记。
        assert_eq!(app.absorb_record_drops(live, 5, 0), 0);
        assert!(app.record_drops.is_empty());

        // 录音中：起录先把旧账清零。
        app.recording = true;
        app.record_drops.begin(0);
        assert_eq!(app.absorb_record_drops(live, 5, 0), 8);
        assert_eq!(app.record_loss_text().as_deref(), Some("录音丢事件 8"));
        let note = app.record_loss_note();
        assert!(note.contains('8') && note.contains("实时 FIFO 3"), "{note}");

        // 停止后计数留着：停止提示要能说清这一段丢了多少。
        app.recording = false;
        assert_eq!(app.record_drops.total(), 8);
        assert_eq!(app.record_loss_text().as_deref(), Some("录音丢事件 8"));

        // 下一段录音起录即清零，非录音期间积下的旧溢出不算进来。
        app.recorded_events.clear();
        app.record_drops.begin(3);
        assert!(app.record_drops.is_empty(), "起录必须清掉上一段的数字");
        app.recording = true;
        assert_eq!(app.absorb_record_drops(LiveDropStats::default(), 0, 3), 0);
    }

    fn note_on(at: i64, key: u8) -> RecordedEvent {
        RecordedEvent {
            at: Tick(at),
            kind: RecordedKind::NoteOn { key, velocity: 100 },
        }
    }

    fn note_off(at: i64, key: u8) -> RecordedEvent {
        RecordedEvent {
            at: Tick(at),
            kind: RecordedKind::NoteOff { key },
        }
    }

    #[test]
    fn pairs_note_on_and_off_with_audio_timestamps() {
        let events = [note_on(120, 60), note_off(480, 60), note_on(240, 64)];
        let notes = pair_recorded_notes(&events, Tick(960));
        assert_eq!(
            notes,
            vec![
                RecordedNote {
                    at: Tick(120),
                    key: 60,
                    velocity: 100,
                    length: Tick(360)
                },
                RecordedNote {
                    at: Tick(240),
                    key: 64,
                    velocity: 100,
                    length: Tick(720)
                }
            ]
        );
    }

    #[test]
    fn note_held_at_stop_is_closed_at_stop_tick() {
        let events = [note_on(100, 67)];
        let notes = pair_recorded_notes(&events, Tick(500));
        assert_eq!(notes[0].at, Tick(100));
        assert_eq!(notes[0].length, Tick(400));
    }

    #[test]
    fn snap_switch_does_not_disable_the_explicit_record_quantize_command() {
        let mut app = App::for_test(egui::Context::default());
        app.record_quantize = true;
        app.snap_beats = 0.5;

        app.toggle_snap();

        assert_eq!(app.edit_snap_grid(), Tick(1), "自由编辑保留精确 tick");
        assert_eq!(
            app.record_quantize_grid(),
            Some(Tick(480)),
            "录音后量化是独立开关，仍使用用户选好的 1/8 网格"
        );
    }

    #[test]
    fn recording_clip_keeps_raw_timestamps_when_quantize_is_off() {
        let events = [note_on(100, 60), note_off(500, 60)];
        let meter = MeterMap::constant(TimeSignature::new(4, 4));
        let clip = recording_clip_from_events(
            &events,
            Tick(0),
            Tick(1_920),
            &meter,
            4,
            core::ClipId(1),
            None,
        );
        assert_eq!(clip.notes.len(), 1);
        assert_eq!(clip.notes[0].at, Tick(100));
        assert_eq!(clip.notes[0].length, Tick(400));
        assert_eq!(clip.length, Tick(3_840));
    }

    #[test]
    fn recording_clip_snaps_notes_onto_the_quantize_grid() {
        let events = [
            note_on(100, 60),
            note_off(500, 60),
            note_on(1_000, 64),
            note_off(1_300, 64),
        ];
        let meter = MeterMap::constant(TimeSignature::new(4, 4));
        let clip = recording_clip_from_events(
            &events,
            Tick(0),
            Tick(1_920),
            &meter,
            4,
            core::ClipId(1),
            Some(Tick(240)),
        );
        // 100 → 0，终点 500 → 480（长度 480）；1000 → 960，终点 1300 → 1200（长度 240）。
        assert_eq!(
            clip.notes
                .iter()
                .map(|note| (note.at.0, note.length.0))
                .collect::<Vec<_>>(),
            vec![(0, 480), (960, 240)]
        );
    }

    #[test]
    fn recording_clip_is_visible_while_note_is_still_held() {
        // 录音预览：note 还没松开时，也要以当前播放头为结尾出现在 clip 里。
        let events = [note_on(120, 60)];
        let meter = MeterMap::constant(TimeSignature::new(4, 4));
        let clip = recording_clip_from_events(
            &events,
            Tick::ZERO,
            Tick(960),
            &meter,
            8,
            core::ClipId(1),
            None,
        );
        assert_eq!(clip.start, Tick::ZERO);
        assert_eq!(clip.length, Tick(3840));
        assert_eq!(clip.notes.len(), 1);
        assert_eq!(clip.notes[0].key, 60);
        assert_eq!(clip.notes[0].at, Tick(120));
        assert_eq!(clip.notes[0].length, Tick(840));
    }

    #[test]
    fn recording_clip_starts_at_the_bar_of_record_start() {
        let events = [note_on(3840 + 240, 62), note_off(3840 + 480, 62)];
        let meter = MeterMap::constant(TimeSignature::new(4, 4));
        let clip = recording_clip_from_events(
            &events,
            Tick(3840 + 100),
            Tick(7680),
            &meter,
            8,
            core::ClipId(2),
            None,
        );
        assert_eq!(clip.start, Tick(3840));
        assert_eq!(clip.length, Tick(3840));
        assert_eq!(clip.notes[0].at, Tick(240));
        assert_eq!(clip.notes[0].length, Tick(240));
    }

    #[test]
    fn midi_overdub_preserves_the_base_and_offsets_new_notes_from_its_start() {
        let mut base = core::Clip::new(core::ClipId(7), "保留原名", Tick(3_840), Tick(3_840));
        base.notes.push(core::Note {
            at: Tick(120),
            key: 60,
            velocity: 90,
            length: Tick(240),
        });
        let events = [note_on(3_840 + 960, 64), note_off(3_840 + 1_200, 64)];

        let (clip, notes, performance) =
            overdub_clip_from_events(&base, &events, Tick(3_840 + 1_920), None);

        assert_eq!((notes, performance), (1, 0));
        assert_eq!(clip.id, base.id);
        assert_eq!(clip.name, "保留原名");
        assert_eq!(clip.start, base.start);
        assert_eq!(clip.length, base.length);
        assert_eq!(clip.notes.len(), 2);
        assert_eq!(clip.notes[0], base.notes[0]);
        assert_eq!(clip.notes[1].at, Tick(960));
        assert_eq!(clip.notes[1].key, 64);
        assert_eq!(clip.notes[1].length, Tick(240));
    }

    #[test]
    fn empty_midi_overdub_reports_no_new_content_and_leaves_the_base_unchanged() {
        let mut base = core::Clip::new(core::ClipId(8), "原片段", Tick::ZERO, Tick(3_840));
        base.notes.push(core::Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(480),
        });

        let (clip, notes, performance) = overdub_clip_from_events(&base, &[], Tick(1_920), None);

        assert_eq!((notes, performance), (0, 0));
        assert_eq!(clip, base);
    }

    #[test]
    fn recording_clip_uses_the_meter_map_after_a_meter_change() {
        let change = Tick(4 * 3840);
        let mut meter = MeterMap::constant(TimeSignature::new(4, 4));
        meter.insert(change, TimeSignature::new(6, 8));
        let bar5 = change + Tick(6 * 480);
        let events = [note_on(bar5.0 + 240, 62), note_off(bar5.0 + 480, 62)];

        let clip = recording_clip_from_events(
            &events,
            Tick(bar5.0 + 100),
            bar5 + Tick(2 * 6 * 480),
            &meter,
            8,
            core::ClipId(2),
            None,
        );

        assert_eq!(clip.start, bar5);
        assert_eq!(clip.length, Tick(2 * 6 * 480));
        assert_eq!(clip.notes[0].at, Tick(240));
        assert_eq!(clip.notes[0].length, Tick(240));
    }

    #[test]
    fn computer_keyboard_maps_to_semitones() {
        assert_eq!(computer_key_offset(egui::Key::A), Some(0));
        assert_eq!(computer_key_offset(egui::Key::J), Some(11));
        assert_eq!(computer_key_offset(egui::Key::Semicolon), Some(16));
        assert_eq!(computer_key_offset(egui::Key::Z), None);
    }

    /// 正式启动是空工程：和「文件 → 新建」一致，不预装 demo 的轨道/片段/段落。
    #[test]
    fn fresh_start_is_an_empty_project() {
        let app = App::create(
            egui::Context::default(),
            Boot {
                disk: false,
                audio: false,
                demo: false,
            },
        );
        assert_eq!(app.project().tracks.len(), 1, "只留一条待录音的轨道");
        assert!(
            app.project()
                .tracks
                .iter()
                .all(|track| track.clips.is_empty()),
            "启动不该带任何片段"
        );
        assert!(app.project().sections.is_empty(), "启动不该带段落");
        assert!(app.project().chords.is_empty(), "启动不该带和弦");
        assert!(app.project_path.is_none());
        assert!(!app.editor_open, "没有片段时不该展开卷帘");
        assert!(!app.show_tempo_lane, "速度轨默认隐藏");
        assert!(app.show_section_lane, "默认只显示段落轨");
        assert!(!app.show_chord_lane, "和弦轨默认隐藏");
        assert_eq!(app.refs.editor_clip, None);
        assert_eq!(
            app.refs.selected_track,
            Some(app.project().tracks[0].id),
            "空工程默认选中那一条轨道"
        );
    }

    #[test]
    fn pending_actions_describe_themselves() {
        assert_eq!(PendingAction::NewProject.label(), "新建工程");
        assert_eq!(PendingAction::Quit.label(), "退出 Motiflow");
        let label = PendingAction::Open(PathBuf::from("projects/demo.mtfl")).label();
        assert_eq!(label, "打开「demo」");
    }

    /// 电平表按行号和工程里的轨道对齐：重排必须用同一个置换，
    /// 否则重排后的那一两帧里条子会挂到邻居身上。
    #[test]
    fn meters_follow_a_track_reorder() {
        let mut meters = Meters::default();
        for level in [0.1, 0.2, 0.3] {
            meters.tracks.push(TrackMeter {
                level,
                ..Default::default()
            });
        }

        meters.reorder(0, 2);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.2, 0.3, 0.1]
        );

        meters.reorder(2, 0);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.1, 0.2, 0.3]
        );

        // 位置没变 / 越界都不该 panic，也不该动顺序。
        meters.reorder(1, 1);
        meters.reorder(9, 0);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.1, 0.2, 0.3]
        );
    }

    fn output(index: usize, name: &str, is_default: bool) -> OutputDeviceInfo {
        OutputDeviceInfo {
            index,
            name: name.to_owned(),
            is_default,
        }
    }

    #[test]
    fn stream_recovery_restores_the_original_or_falls_back_to_a_real_device() {
        let devices = vec![output(0, "Speakers", true), output(1, "HDMI", false)];
        let (device, kind) = output_recovery(&devices, "HDMI").expect("原设备还在");
        assert_eq!(device.name, "HDMI");
        assert_eq!(kind, OutputRecovery::Original);

        let (device, kind) = output_recovery(&devices, "Unplugged USB").expect("回退默认输出");
        assert_eq!(device.name, "Speakers");
        assert_eq!(kind, OutputRecovery::Fallback);

        let without_default = vec![output(4, "Only USB", false)];
        let (device, kind) = output_recovery(&without_default, "Missing").expect("唯一输出");
        assert_eq!(device.index, 4);
        assert_eq!(kind, OutputRecovery::Fallback);
        assert!(output_recovery(&[], "Missing").is_none());
    }

    #[test]
    fn confirmed_quit_releases_live_notes_before_closing() {
        let mut app = App::for_test(egui::Context::default());
        app.playing = true;
        app.held_notes.insert(60);
        assert!(app.pc_notes.press(egui::Key::A, 60));
        app.midi_notes.insert(60);
        app.audio_pending_rebuild = true;
        app.audio_pending_job = Some(AudioJob {
            generation: 1,
            operation: AudioOperation::Rebuild,
        });

        app.perform_action(PendingAction::Quit);

        assert!(app.allow_close && app.close_now);
        assert!(app.audio_closing);
        assert!(!app.playing);
        assert!(!app.audio_pending_rebuild, "退出前不能再把引擎重建起来");
        assert!(app.audio_pending_job.is_none(), "退出必须丢弃待建快照");
        app.audio_enabled = true;
        app.restart_audio();
        assert!(
            !app.audio_pending_rebuild,
            "closing 后 restart 也不能重新派发"
        );
        assert!(app.held_notes.is_empty());
        assert!(app.pc_notes.is_empty());
        assert!(app.midi_notes.is_empty());
    }

    #[test]
    fn audio_builds_keep_only_the_latest_pending_operation() {
        let mut app = App::for_test(egui::Context::default());
        app.audio_next_generation = 7;
        app.audio_in_flight = Some(AudioJob {
            generation: 7,
            operation: AudioOperation::Buffer {
                size: Some(128),
                previous: Some(64),
            },
        });

        app.request_audio_rebuild();
        let generation = app
            .audio_pending_job
            .as_ref()
            .map(|job| job.generation)
            .expect("在途时应留下一个 pending");
        app.request_audio_rebuild();
        app.request_audio_rebuild();

        let pending = app.audio_pending_job.as_ref().expect("最新 pending");
        assert_eq!(pending.generation, generation, "连续编辑应合并，不堆积任务");
        assert_eq!(generation, 8);
        assert!(
            matches!(&pending.operation, AudioOperation::Buffer { .. }),
            "最终任务仍需承担在途设备操作的成功/失败处理"
        );
        assert_eq!(app.audio_next_generation, 8);
    }

    #[test]
    fn loading_transport_intent_obeys_seek_stop_and_play() {
        let mut app = App::for_test(egui::Context::default());
        app.audio_pending_rebuild = true;
        app.audio_pending_job = Some(AudioJob {
            generation: 1,
            operation: AudioOperation::Rebuild,
        });
        app.audio_resume.playing = true;

        app.seek_bars(2.0);
        assert_eq!(
            app.audio_resume.position,
            data::bars_to_ticks(app.project(), 2.0),
            "加载期 seek 不能被旧的恢复位置覆盖"
        );
        app.stop();
        assert!(!app.audio_resume.playing);
        assert_eq!(app.audio_resume.position, app.project().loop_bounds().0);
        assert!(!app.playing);

        app.toggle_play();
        assert!(app.audio_resume.playing, "用户明确按播放后，完成时才应恢复");
        assert!(app.status_hint.contains("加载完成后播放"));
    }

    /// 没有引擎（初始化失败/关闭音频）时定位，也必须记进 resume：
    /// 下一次重建——画个音符、加个片段都会触发——不能把播放头按回 0。
    /// 实机 bug：没在播放，双击画一个音符，播放头跳到时间轴开头。
    #[test]
    fn seek_without_an_engine_is_remembered_for_the_next_rebuild() {
        let mut app = App::for_test(egui::Context::default());
        assert!(app.audio.is_none(), "测试台不接声卡");
        assert!(!app.audio_is_loading(), "这里测的是「没有在加载」的那条路");

        app.seek_bars(3.0);
        assert_eq!(app.playhead, 3.0);
        assert_eq!(
            app.audio_resume.position,
            data::bars_to_ticks(app.project(), 3.0),
            "没有引擎时也要记下定位意图"
        );

        app.stop();
        assert!(!app.audio_resume.playing);
        assert_eq!(
            app.audio_resume.position,
            app.project().loop_bounds().0,
            "停止也要落进 resume，下次重建才有正确的起点"
        );
    }

    #[test]
    fn stream_error_is_explicit_and_releases_input_state_without_hardware() {
        let mut app = App::for_test(egui::Context::default());
        app.playing = true;
        app.held_notes.insert(60);
        assert!(app.pc_notes.press(egui::Key::A, 60));
        app.midi_notes.insert(60);

        app.handle_stream_error("HDMI", "设备已断开");

        assert!(!app.playing);
        assert!(app.held_notes.is_empty());
        assert!(app.pc_notes.is_empty());
        assert!(app.midi_notes.is_empty());
        let error = app.audio_error.as_deref().unwrap_or_default();
        assert!(error.contains("HDMI") && error.contains("设备已断开"));
        assert!(app.status_hint.contains("音频流中断"));
        assert!(!app.audio_pending_rebuild, "测试台不能借机碰声卡");
    }
}

#[cfg(test)]
mod audio_import_tests {
    use super::*;

    fn begin_fake_audio_recording(
        app: &mut App,
        target: Option<ClipRef>,
        start_tick: Tick,
        samples: Vec<f32>,
        sample_rate: u32,
        path: PathBuf,
    ) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        app.record_txn = Some(app.session.begin(&app.refs).unwrap());
        app.recording = true;
        app.playing = true;
        app.audio_recording = Some(AudioRecording {
            track: target.map_or_else(|| app.project().tracks.last().unwrap().id, |at| at.track),
            track_name: "Audio".to_owned(),
            start_tick,
            target,
            input: core::AudioInputSource::Mic,
            device: None,
            offset_ms: 0,
            max_seconds: 10.0,
            count_in_end: None,
            count_in_bars: 0,
            stop: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(CaptureProgress::default()),
            join: Some(std::thread::spawn(move || {
                Ok(Capture {
                    samples,
                    sample_rate,
                    device_name: "fake".to_owned(),
                    clipped: 0,
                    dropped: 0,
                    xruns: 0,
                    warning: None,
                })
            })),
            path,
            peaks: Vec::new(),
        });
    }

    #[test]
    fn mp3_import_decodes_with_the_builtin_decoder() {
        let dir = std::env::temp_dir().join(format!("motiflow-mp3-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("source.wav");
        let mp3 = dir.join("source.mp3");
        let out = dir.join("converted.wav");
        let mut writer = motiflow_audio::Pcm24Writer::create(&wav, 1, 48_000).unwrap();
        writer.write(&vec![0.1; 4_800]).unwrap();
        writer.finish().unwrap();
        // 用程序内的 MP3 编码器造样本：导入测试不依赖外部工具。
        motiflow_audio::mp3::encode_wav_to_mp3(&wav, &mp3).unwrap();

        convert_audio_to_wav(&mp3, &out).unwrap();
        let info = motiflow_audio::wav::probe(&out).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(info.sample_rate, 48_000);
        assert!(info.frames > 0);
    }

    #[test]
    fn record_offset_trims_late_audio_and_pads_early_audio() {
        let mut samples: Vec<f32> = (0..1_000).map(|i| i as f32).collect();
        apply_record_offset(&mut samples, 10, 48_000).unwrap();
        assert_eq!(samples.len(), 520);
        assert_eq!(samples[0], 480.0);

        let mut padded = vec![1.0f32; 1_000];
        apply_record_offset(&mut padded, -10, 48_000).unwrap();
        assert_eq!(padded.len(), 1_480);
        assert!(padded[..480].iter().all(|s| *s == 0.0));
        assert_eq!(padded[480], 1.0);

        let mut too_short = vec![0.0f32; 100];
        assert!(apply_record_offset(&mut too_short, 10, 48_000).is_err());
        let mut untouched = vec![0.5f32; 100];
        apply_record_offset(&mut untouched, 0, 48_000).unwrap();
        assert_eq!(untouched.len(), 100);
    }

    #[test]
    fn audio_input_is_chosen_explicitly_and_new_tracks_start_at_unity() {
        let mut app = App::for_test(egui::Context::default());
        app.add_audio_track();
        let index = app.project().tracks.len() - 1;
        assert_eq!(app.project().tracks[index].volume, 1.0);

        app.set_audio_input(index, core::AudioInputSource::Loopback);
        assert_eq!(
            app.project().tracks[index].input,
            core::AudioInputSource::Loopback
        );
        app.set_audio_input(index, core::AudioInputSource::Mic);
        assert_eq!(
            app.project().tracks[index].input,
            core::AudioInputSource::Mic
        );
    }

    #[test]
    fn stopping_audio_recording_clears_resume_intent_even_when_finalization_fails() {
        let mut app = App::for_test(egui::Context::default());
        app.add_audio_track();
        let track = app.project().tracks.last().unwrap().id;
        app.recording = true;
        app.playing = true;
        app.audio_resume.playing = true;
        app.audio_recording = Some(AudioRecording {
            track,
            track_name: "Audio".to_owned(),
            start_tick: Tick::ZERO,
            target: None,
            input: core::AudioInputSource::Loopback,
            device: None,
            offset_ms: 0,
            max_seconds: 10.0,
            count_in_end: None,
            count_in_bars: 0,
            stop: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(CaptureProgress::default()),
            join: Some(std::thread::spawn(|| {
                Err::<Capture, String>("模拟收尾失败".to_owned())
            })),
            path: std::env::temp_dir().join("unused-take.wav"),
            peaks: Vec::new(),
        });

        app.stop_audio_recording();

        assert!(!app.recording);
        assert!(!app.playing);
        assert!(!app.audio_resume.playing, "失败后也不能留下续播意图");
        assert!(app.audio_recording.is_none());
        assert_eq!(app.audio_resume.position, app.project().loop_bounds().0);
    }

    #[test]
    fn empty_audio_region_can_be_filled_and_undone_as_one_recording() {
        let dir = std::env::temp_dir().join(format!("motiflow-empty-punch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::for_test(egui::Context::default());
        app.project_path = Some(dir.join("song.mtfl"));
        app.add_audio_track();
        let index = app.project().tracks.len() - 1;
        assert!(app.add_empty_clip(index, Tick(100)));
        let track = &app.project().tracks[index];
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].start, Tick::ZERO);
        assert!(track.clips[0].audio.as_ref().unwrap().is_empty());
        let at = ClipRef {
            track: track.id,
            clip: track.clips[0].id,
        };
        let clip_start = track.clips[0].start;
        let clip_end = track.clips[0].end();
        app.project().validate().unwrap();
        assert!(app.save_project_to(&dir.join("song.mtfl")));
        let loaded = crate::project_bundle::load(&dir.join("song.mtfl"))
            .unwrap()
            .project;
        loaded.validate().unwrap();
        assert!(
            !loaded.project_id.is_empty(),
            "保存时必须补上跨文件名的 project_id"
        );
        assert_eq!(loaded.project_id, app.project().project_id);
        assert!(
            loaded.tracks[index].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .is_empty()
        );
        assert_eq!(loaded.tracks[index].clips[0].length, Tick(3840));
        let expected_frames = ((app.project().tempo.tick_to_sec(clip_end)
            - app.project().tempo.tick_to_sec(clip_start))
            * 48_000.0)
            .ceil() as usize;
        let prefix_frames =
            (app.project().tempo.tick_to_sec(Tick(1920)) * 48_000.0).round() as usize;

        begin_fake_audio_recording(
            &mut app,
            Some(at),
            Tick(1920),
            vec![0.5; 480],
            48_000,
            dir.join("audio/fill.wav"),
        );
        app.stop_audio_recording();

        let track = &app.project().tracks[index];
        assert_eq!(track.clips.len(), 1, "补录必须更新原片段，不能再叠一块");
        assert_eq!(track.clips[0].id, at.clip);
        let audio = track.clips[0].audio.as_ref().unwrap();
        assert!(!audio.is_empty());
        assert_eq!(audio.frames, expected_frames as u64);
        let decoded = motiflow_audio::wav::read(&dir.join(&audio.path)).unwrap();
        assert_eq!(decoded.samples[0], 0.0);
        assert!((decoded.samples[prefix_frames] - 0.5).abs() < 1e-5);
        assert!((decoded.samples[prefix_frames + 479] - 0.5).abs() < 1e-5);
        assert_eq!(decoded.samples[prefix_frames + 480], 0.0);
        assert_eq!(decoded.samples[expected_frames - 1], 0.0);

        app.undo();
        assert!(
            app.project().tracks[index].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .is_empty()
        );
        app.redo();
        assert_eq!(app.project().tracks[index].clips[0].id, at.clip);
        assert!(
            !app.project().tracks[index].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punch_in_replaces_only_the_recorded_range_and_keeps_the_old_wav() {
        let dir =
            std::env::temp_dir().join(format!("motiflow-existing-punch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.wav");
        let old_samples: Vec<f32> = (0..96_000).flat_map(|_| [0.1, -0.1]).collect();
        motiflow_audio::capture::write_pcm24(&source, &old_samples, 2, 48_000).unwrap();

        let mut app = App::for_test(egui::Context::default());
        app.project_path = Some(dir.join("song.mtfl"));
        app.add_audio_track();
        let index = app.project().tracks.len() - 1;
        assert!(app.import_audio_file(&source));
        let track = &app.project().tracks[index];
        let at = ClipRef {
            track: track.id,
            clip: track.clips[0].id,
        };
        let old_path = track.clips[0].audio.as_ref().unwrap().path.clone();
        let old_absolute = dir.join(&old_path);
        let prefix_frames =
            (app.project().tempo.tick_to_sec(Tick(1920)) * 48_000.0).round() as usize;

        begin_fake_audio_recording(
            &mut app,
            Some(at),
            Tick(1920),
            vec![-0.5; 480],
            48_000,
            dir.join("audio/punch.wav"),
        );
        app.stop_audio_recording();

        let track = &app.project().tracks[index];
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].id, at.clip);
        let audio = track.clips[0].audio.as_ref().unwrap();
        assert_ne!(audio.path, old_path, "补录不能覆盖原 WAV");
        assert_eq!(audio.channels, 2);
        assert!(old_absolute.is_file());
        let decoded = motiflow_audio::wav::read(&dir.join(&audio.path)).unwrap();
        assert_eq!(decoded.frames(), 96_000);
        assert!((decoded.samples[0] - 0.1).abs() < 1e-5);
        assert!((decoded.samples[1] + 0.1).abs() < 1e-5);
        let punch_sample = prefix_frames * 2;
        for sample in &decoded.samples[punch_sample..punch_sample + 960] {
            assert!((*sample + 0.5).abs() < 1e-5);
        }
        assert!((decoded.samples[punch_sample + 960] - 0.1).abs() < 1e-5);
        assert!((decoded.samples[punch_sample + 961] + 0.1).abs() < 1e-5);
        let unchanged = motiflow_audio::wav::read(&old_absolute).unwrap();
        assert!((unchanged.samples[punch_sample] - 0.1).abs() < 1e-5);

        app.undo();
        assert_eq!(
            app.project().tracks[index].clips[0]
                .audio
                .as_ref()
                .unwrap()
                .path,
            old_path
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waveform_zoom_changes_only_visual_state() {
        let mut app = App::for_test(egui::Context::default());
        app.add_audio_track();
        let index = app.project().tracks.len() - 1;
        let id = app.project().tracks[index].id;
        assert_eq!(app.waveform_zoom(id), 1.0, "开源 DAW 的默认范围也是 ×1");

        let before = app.project().clone();
        app.audio_pending_rebuild = false;
        app.set_waveform_zoom(index, 16.0);

        assert_eq!(app.waveform_zoom(id), 16.0);
        assert_eq!(app.project(), &before, "视觉缩放不能写工程或音频数据");
        assert!(!app.audio_pending_rebuild, "视觉缩放不能重建引擎");
        assert!((0.055_418 * app.waveform_zoom(id) - 0.886_688).abs() < 1e-5);
    }

    #[test]
    fn importing_a_wav_creates_an_audio_track_clip_and_survives_save_load() {
        use crate::ui::bench::Bench;

        let dir = std::env::temp_dir().join(format!("motiflow-import-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("take.wav");
        let mut writer = motiflow_audio::Pcm24Writer::create(&wav, 1, 48_000).unwrap();
        let sine: Vec<f32> = (0..4_800)
            .map(|i| (i as f32 / 48_000.0 * 440.0 * std::f32::consts::TAU).sin() * 0.4)
            .collect();
        writer.write(&sine).unwrap();
        writer.finish().unwrap();

        let mut bench = Bench::new();
        let project_file = dir.join("test.mtfl");
        bench.app.project_path = Some(project_file.clone());
        bench.app.sync_audio_project_dir();
        assert!(bench.app.import_audio_file(&wav));
        let track = bench.app.project().tracks.last().unwrap();
        assert!(track.is_audio(), "导入应新建音频轨（或落进已选中的音频轨）");
        assert_eq!(track.volume, 1.0, "新音频轨默认推子应为 0 dB");
        assert!(track.clips[0].audio.is_some());

        assert!(bench.app.save_project_to(&project_file));
        let loaded = crate::project_bundle::load(&project_file).unwrap().project;
        loaded.validate().unwrap();
        let audio = loaded.tracks.last().unwrap().clips[0]
            .audio
            .as_ref()
            .unwrap();
        assert_eq!(audio.frames, 4_800);
        assert!(audio.path.is_relative(), "工程内应存相对路径");

        // 另存到子目录：素材要跟着搬，工程里仍指向新目录下的相对路径。
        let moved_dir = dir.join("moved");
        let moved = moved_dir.join("copy.mtfl");
        assert!(bench.app.save_project_to(&moved));
        let loaded_moved = crate::project_bundle::load(&moved).unwrap().project;
        loaded_moved.validate().unwrap();
        assert!(
            moved_dir.join("audio").is_dir(),
            "另存为没有把音频素材搬过去"
        );
        let moved_audio = loaded_moved.tracks.last().unwrap().clips[0]
            .audio
            .as_ref()
            .unwrap();
        assert!(moved_audio.path.is_relative());

        let render = motiflow_audio::Engine::render_offline_with_dir(
            &loaded_moved,
            Some(&moved_dir),
            48_000,
            0.05,
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            render.peak > 0.1,
            "导入的音频没有进离线混音：{}",
            render.peak
        );
    }
}
