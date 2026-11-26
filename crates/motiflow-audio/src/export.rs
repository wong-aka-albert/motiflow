//! 音频导出：离线渲染 → WAV 文件。
//!
//! 渲染本身复用 [`crate::engine::OfflineSession`]，和实时播放走同一条建轨/调度/
//! 混音/主总线路径，所以「导出听起来和播放不一样」不会成为需要另查的问题。
//!
//! 三个约束：
//! - **可取消**：每渲染一块调用一次进度回调，回调返回 `false` 就停止；
//! - **不覆盖旧文件**：先写 `<目标>.part`，完整写成功后删除旧目标并改名；
//!   取消/失败只会删掉 `.part`，原来的目标文件一个字节都不动；
//! - **不隐藏过载**：定点格式按惯例硬削顶，浮点原样保留；是否压限由
//!   [`ExportOptions::limiter`] 决定（和播放时主总线开关一致）。

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use motiflow_core::project::Project;
use motiflow_core::time::Tick;

use crate::engine::{EngineError, InstrumentGains, OfflineSession, TrackStatus};
use crate::wav::{self, WavEncoding, WavWriter};

/// 导出范围。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportRange {
    /// 整首：tick 0 到工程长度。
    #[default]
    Project,
    /// 工程里设置的循环区间。
    Loop,
    /// 显式 tick 区间（半开：`start..end`）。
    Ticks { start: Tick, end: Tick },
}

impl ExportRange {
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "整首",
            Self::Loop => "循环区",
            Self::Ticks { .. } => "自定义范围",
        }
    }
}

/// 一次导出的全部参数。
#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub sample_rate: u32,
    pub encoding: WavEncoding,
    pub range: ExportRange,
    /// 收尾余量（秒）：给最后一段音符的释放尾巴留时间。循环区导出一般设 0。
    pub tail_seconds: f32,
    /// 主输出增益（线性），和播放时的主推子一致。
    pub master_gain: f32,
    /// 主总线限幅，和播放时的开关一致。
    pub limiter: bool,
    /// VST3 状态目录。离线导出不是实时引擎，插件实例是新加载的；不恢复
    /// state 会直接拿默认音色渲染。`None` 表示不恢复（CLI 没有工程路径时）。
    pub state_dirs: Option<crate::ipc::StateDirs>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            encoding: WavEncoding::Pcm24,
            range: ExportRange::Project,
            tail_seconds: 0.0,
            master_gain: crate::engine::DEFAULT_MASTER_GAIN,
            limiter: false,
            state_dirs: None,
        }
    }
}

/// 渲染进度。`frames_total` 在开渲染前就算好了，UI 可以直接做百分比。
#[derive(Clone, Copy, Debug)]
pub struct ExportProgress {
    pub frames_done: u64,
    pub frames_total: u64,
    /// 到目前为止的峰值（给状态栏一个「真的有声音」的凭据）。
    pub peak: f32,
}

/// 导出的结果。
#[derive(Clone, Debug)]
pub struct ExportSummary {
    pub path: PathBuf,
    pub frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub encoding: WavEncoding,
    pub duration_sec: f64,
    pub peak: f32,
    pub rms: f32,
    /// 每条轨的最终状态：`Offline` 说明音源没加载成功，导出里那条轨是哑的。
    pub statuses: Vec<TrackStatus>,
}

#[derive(Debug)]
pub enum ExportError {
    /// 用户取消：`.part` 已经删掉，旧文件没动。
    Cancelled,
    /// 范围不合法（空区间、没有循环区、工程量程为 0 等）。
    Range(String),
    Engine(EngineError),
    /// 文件读写/改名失败。
    Io(String),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "已取消导出"),
            Self::Range(reason) => write!(f, "{reason}"),
            Self::Engine(err) => write!(f, "{err}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<EngineError> for ExportError {
    fn from(err: EngineError) -> Self {
        Self::Engine(err)
    }
}

/// 导出计划：范围换算成采样帧之后的结果。
///
/// UI 在开跑之前先用它显示「多久、多少帧」；[`export_mixdown`] 用的是同一份换算，
/// 不会出现「对话框说 2:00、文件里 1:58」。
#[derive(Clone, Copy, Debug)]
pub struct ExportPlan {
    pub start: Tick,
    pub end: Tick,
    pub frames: u64,
    pub duration_sec: f64,
    /// 时间线终点：范围终点 + 尾音，让 transport 在尾音里继续推进。
    pub transport_end: Tick,
}

/// 算出这次导出会写多少帧、时间线到哪。
pub fn plan(project: &Project, options: &ExportOptions) -> Result<ExportPlan, ExportError> {
    if options.sample_rate == 0 {
        return Err(ExportError::Range("采样率不能是 0".to_owned()));
    }
    if !options.tail_seconds.is_finite() || options.tail_seconds < 0.0 {
        return Err(ExportError::Range("收尾余量必须是非负数".to_owned()));
    }
    if options.tail_seconds > 30.0 {
        return Err(ExportError::Range("收尾余量最多 30 秒".to_owned()));
    }
    let (start, end) = match options.range {
        ExportRange::Project => (Tick::ZERO, project.length),
        ExportRange::Loop => project.loop_range.ok_or_else(|| {
            ExportError::Range("工程没有设置循环区间，改成「整首」再导出".to_owned())
        })?,
        ExportRange::Ticks { start, end } => (start.max(Tick::ZERO), end),
    };
    if end <= start {
        return Err(ExportError::Range(format!(
            "导出范围为空：第 {} tick 到第 {} tick",
            start.0, end.0
        )));
    }
    if project.length <= Tick::ZERO {
        return Err(ExportError::Range(
            "工程长度是 0，没有可导出的内容".to_owned(),
        ));
    }
    let tempo = &project.tempo;
    let start_sec = tempo.tick_to_sec_f(start.0 as f64);
    let end_sec = tempo.tick_to_sec_f(end.0 as f64);
    if !start_sec.is_finite() || !end_sec.is_finite() || end_sec <= start_sec {
        return Err(ExportError::Range("速度表把导出范围算成了 0 秒".to_owned()));
    }
    let tail = f64::from(options.tail_seconds);
    let duration_sec = (end_sec - start_sec) + tail;
    let frames = (duration_sec * f64::from(options.sample_rate)).round() as u64;
    if frames == 0 {
        return Err(ExportError::Range("导出范围不足一帧".to_owned()));
    }
    let tail_ticks = tempo.sec_to_tick_f(tail).ceil().max(0.0) as i64;
    Ok(ExportPlan {
        start,
        end,
        frames,
        duration_sec,
        transport_end: Tick(end.0 + tail_ticks + 1),
    })
}

/// 只算帧数，给 UI 预显示用。
pub fn planned_frames(project: &Project, options: &ExportOptions) -> Result<u64, ExportError> {
    plan(project, options).map(|plan| plan.frames)
}

/// 渲染一段并写成 WAV。
///
/// `on_progress` 每渲染一块（512 帧）调用一次；返回 `false` = 取消。
/// 取消或失败都不会留下目标文件，也不会破坏已存在的同名文件。
pub fn export_mixdown(
    project: &Project,
    project_dir: Option<&Path>,
    gains: &InstrumentGains,
    path: &Path,
    options: ExportOptions,
    mut on_progress: impl FnMut(ExportProgress) -> bool,
) -> Result<ExportSummary, ExportError> {
    let plan = plan(project, &options)?;
    let part = part_path(path);
    if part.exists() {
        fs::remove_file(&part).map_err(|err| {
            ExportError::Io(format!("清理旧临时文件 {} 失败：{err}", part.display()))
        })?;
    }

    let rendered = render_to_part(
        project,
        project_dir,
        gains,
        &part,
        &options,
        &plan,
        &mut on_progress,
    );
    let (frames_done, peak, rms, statuses) = match rendered {
        Ok(result) => result,
        Err(err) => {
            // 取消/失败：只清自己的临时文件。目标文件此时还没被碰过。
            let _ = fs::remove_file(&part);
            return Err(err);
        }
    };

    // 写完才替换旧文件：中途出错时用户原来的文件仍然完整。
    if path.exists() {
        fs::remove_file(path)
            .map_err(|err| ExportError::Io(format!("覆盖 {} 失败：{err}", path.display())))?;
    }
    fs::rename(&part, path).map_err(|err| {
        let _ = fs::remove_file(&part);
        ExportError::Io(format!(
            "把 {} 改名为 {} 失败：{err}",
            part.display(),
            path.display()
        ))
    })?;

    Ok(ExportSummary {
        path: path.to_path_buf(),
        frames: frames_done,
        sample_rate: options.sample_rate,
        channels: 2,
        encoding: options.encoding,
        duration_sec: plan.duration_sec,
        peak,
        rms,
        statuses,
    })
}

type Rendered = (u64, f32, f32, Vec<TrackStatus>);

#[allow(clippy::too_many_arguments)]
fn render_to_part(
    project: &Project,
    project_dir: Option<&Path>,
    gains: &InstrumentGains,
    part: &Path,
    options: &ExportOptions,
    plan: &ExportPlan,
    on_progress: &mut impl FnMut(ExportProgress) -> bool,
) -> Result<Rendered, ExportError> {
    let mut session = OfflineSession::new(
        project,
        project_dir,
        options.sample_rate,
        gains,
        plan.start,
        // 导出不做循环回绕：范围已经在 `plan` 里算成固定帧数，
        // 循环回绕会把尾巴接回开头，导出的就不是这一段了。
        None,
        plan.transport_end,
        options.master_gain,
        options.limiter,
        options.state_dirs.as_ref(),
    )?;

    let mut writer = WavWriter::create(part, 2, options.sample_rate, options.encoding)
        .map_err(ExportError::Io)?;
    let block = session.block_frames();
    let mut interleaved = vec![0.0f32; block * 2];
    let mut done = 0u64;
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f64;

    // 先报一次 0%，UI 立刻能从「正在准备」切到进度条。
    if !on_progress(ExportProgress {
        frames_done: 0,
        frames_total: plan.frames,
        peak: 0.0,
    }) {
        return Err(ExportError::Cancelled);
    }

    while done < plan.frames {
        let n = ((plan.frames - done) as usize).min(block);
        {
            let (left, right) = session.render_block(n);
            for i in 0..n {
                interleaved[i * 2] = left[i];
                interleaved[i * 2 + 1] = right[i];
                peak = peak.max(left[i].abs()).max(right[i].abs());
                sum_sq += (left[i] as f64).powi(2) + (right[i] as f64).powi(2);
            }
        }
        writer
            .write(&interleaved[..n * 2])
            .map_err(ExportError::Io)?;
        done += n as u64;
        if !on_progress(ExportProgress {
            frames_done: done,
            frames_total: plan.frames,
            peak,
        }) {
            return Err(ExportError::Cancelled);
        }
    }
    writer.finish().map_err(ExportError::Io)?;

    let rms = if done == 0 {
        0.0
    } else {
        (sum_sq / (done as f64 * 2.0)).sqrt() as f32
    };
    Ok((done, peak, rms, session.statuses().to_vec()))
}

/// `<目标>.part`：和真正要写的文件同目录，保证最后一步是同盘改名。
fn part_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    match path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => dir.join(name),
        None => PathBuf::from(name),
    }
}

/// 导出的 WAV 能被本 crate 的读取器读回来；方便调用方在导出后做一次校验。
pub fn probe_export(path: &Path) -> Result<wav::AudioInfo, ExportError> {
    wav::probe(path).map_err(ExportError::Io)
}

/// 分轨导出的结果。
#[derive(Clone, Debug)]
pub struct StemsSummary {
    /// 整轨混音：和普通导出同一套选项（主增益 + 限幅）。
    pub mix: ExportSummary,
    /// 每条轨道一份。**预主总线**：过轨道推子/声像，不套主增益、不套限幅。
    pub stems: Vec<ExportSummary>,
    /// 所有文件加起来的帧数（进度条的分母）。
    pub frames_total: u64,
}

/// 分轨导出：`00_Mix.wav` + 每轨 `NN_<轨名>.wav`。
///
/// 每条轨用「其他轨静音」的工程副本走同一条 [`export_mixdown`] 路径——
/// 不另写一套混音，分轨相加才可能和整轨逐采样对上（测试
/// `stems_sum_back_to_the_mix` 就锁这一条）。**不能**用「只保留这一轨」的
/// 工程副本：demo 上实测那样会让 Bass/Lead 的输出和混音里不一致（音源实例
/// 与轨道集合有关），而静音方案相加后残差只有 4e-8。
///
/// 代价是每条轨重建一次离线会话、所有音源都加载 N 遍（SFZ 可接受；
/// Kontakt 这类重量级音源的单遍分轨留作优化项）。
/// 静音/独奏开关不影响分轨：分轨导出的是「这条轨自己的声音」。
pub fn export_stems(
    project: &Project,
    project_dir: Option<&Path>,
    gains: &InstrumentGains,
    dir: &Path,
    options: ExportOptions,
    mut on_progress: impl FnMut(ExportProgress) -> bool,
) -> Result<StemsSummary, ExportError> {
    if dir.as_os_str().is_empty() {
        return Err(ExportError::Io("分轨目录不能为空".to_owned()));
    }
    let plan = plan(project, &options)?;
    let frames_total = plan.frames.saturating_mul(project.tracks.len() as u64 + 1);
    fs::create_dir_all(dir)
        .map_err(|err| ExportError::Io(format!("创建分轨目录 {} 失败：{err}", dir.display())))?;

    let mix = export_mixdown(
        project,
        project_dir,
        gains,
        &dir.join("00_Mix.wav"),
        options.clone(),
        |progress| {
            // 进度是跨文件的累计值：UI 只看到一条进度条，不跳来跳去。
            on_progress(ExportProgress {
                frames_done: progress.frames_done.min(plan.frames),
                frames_total,
                peak: progress.peak,
            })
        },
    )?;
    let mut done = plan.frames;

    let mut stems = Vec::with_capacity(project.tracks.len());
    for (index, track) in project.tracks.iter().enumerate() {
        // 分轨 = 混音里把其他轨静音。保留完整轨道集合，别删：删除会让
        // 某些音源/轨道的输出变样（见函数注释），相加就对不上混音了。
        let mut single = project.clone();
        for other in &mut single.tracks {
            other.muted = other.id != track.id;
            // 静音/独奏开关不该把这条轨自己变成哑轨。
            other.solo = false;
        }

        let file = format!(
            "{:02}_{}.wav",
            index + 1,
            safe_file_name(&track.name, index + 1)
        );
        let stem = export_mixdown(
            &single,
            project_dir,
            gains,
            &dir.join(file),
            ExportOptions {
                // 主增益和限幅只属于整轨混音，分轨是预主总线信号。
                master_gain: 1.0,
                limiter: false,
                ..options.clone()
            },
            |progress| {
                on_progress(ExportProgress {
                    frames_done: done + progress.frames_done.min(plan.frames),
                    frames_total,
                    peak: progress.peak,
                })
            },
        )?;
        done += plan.frames;
        stems.push(stem);
    }

    Ok(StemsSummary {
        mix,
        stems,
        frames_total,
    })
}

/// 轨名当文件名：去掉 Windows 不允许的字符；空名字退回序号。
fn safe_file_name(name: &str, index: usize) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.').to_owned();
    if trimmed.is_empty() {
        format!("Track{index}")
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{Clip, ClipId, Instrument, Note, Track, TrackId};
    use motiflow_core::time::{PPQ, TimeSignature};

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("motiflow-export-{}-{name}", std::process::id()))
    }

    fn sine_sfz() -> Option<PathBuf> {
        let sfz = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../motiflow-sfizz/tests/fixtures/sine.sfz");
        sfz.is_file().then_some(sfz)
    }

    /// 两小节 4/4、120 BPM 的工程：长度 7680 tick = 4 秒。
    fn project() -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let mut track = Track::new(TrackId(1), "Lead", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 110,
            length: Tick(480),
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    fn sounding_project() -> Option<Project> {
        let mut project = project();
        project.tracks[0].instrument = Instrument::Sfizz {
            sfz_path: sine_sfz()?,
        };
        Some(project)
    }

    fn options(range: ExportRange) -> ExportOptions {
        ExportOptions {
            range,
            ..ExportOptions::default()
        }
    }

    #[test]
    fn stems_write_mix_and_one_file_per_track() {
        // 全部用未加载音源的轨：这里只验文件布局、命名和累计进度，
        // 不把 sfizz 实例数再往上堆（并行测试时它们本身就不便宜）。
        let mut project = project();
        project.tracks.push(Track::new(
            TrackId(2),
            "No Sound/Test",
            Instrument::Unloaded,
        ));
        let dir = temp("stems");
        let _ = fs::remove_dir_all(&dir);

        let mut last = 0u64;
        let out = export_stems(
            &project,
            None,
            &InstrumentGains::new(),
            &dir,
            options(ExportRange::Project),
            |progress| {
                assert!(
                    progress.frames_done >= last,
                    "累计进度不能倒退：{} < {last}",
                    progress.frames_done
                );
                last = progress.frames_done;
                true
            },
        )
        .expect("分轨导出");

        assert_eq!(out.stems.len(), 2, "每条轨一个文件");
        assert_eq!(out.frames_total, out.mix.frames * 3);
        assert_eq!(last, out.frames_total, "进度要走到终点");
        assert!(out.mix.path.ends_with("00_Mix.wav"));
        let names: Vec<String> = out
            .stems
            .iter()
            .map(|stem| {
                stem.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["01_Lead.wav", "02_No Sound_Test.wav"]);
        assert!(out.stems.iter().all(|stem| stem.peak == 0.0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stems_keep_the_track_signal() {
        let Some(project) = sounding_project() else {
            return;
        };
        let dir = temp("stems-sound");
        let _ = fs::remove_dir_all(&dir);
        let out = export_stems(
            &project,
            None,
            &InstrumentGains::new(),
            &dir,
            options(ExportRange::Project),
            |_| true,
        )
        .expect("分轨导出");
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(out.stems.len(), 1);
        assert!(
            out.stems[0].peak > 0.0,
            "有音源的轨分轨不能是静音：{:?}",
            out.stems[0]
        );
        assert!(out.mix.peak > 0.0);
    }

    #[test]
    fn stems_sum_back_to_the_mix() {
        let Some(mut project) = sounding_project() else {
            return;
        };
        // 第二轨：同一音源的另一个音高，错开起音。
        let mut harmony = Track::new(TrackId(2), "Harmony", project.tracks[0].instrument.clone());
        let mut clip = Clip::new(ClipId(2), "Harmony", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick(480),
            key: 67,
            velocity: 90,
            length: Tick(960),
        });
        harmony.clips.push(clip);
        project.tracks.push(harmony);

        let dir = temp("stems-sum");
        let _ = fs::remove_dir_all(&dir);
        let options = ExportOptions {
            master_gain: 1.0,
            limiter: false,
            ..options(ExportRange::Project)
        };
        let out = export_stems(
            &project,
            None,
            &InstrumentGains::new(),
            &dir,
            options,
            |_| true,
        )
        .expect("分轨导出");

        let mix = wav::read(&out.mix.path).expect("读混音");
        let stems: Vec<wav::DecodedAudio> = out
            .stems
            .iter()
            .map(|stem| wav::read(&stem.path).expect("读分轨"))
            .collect();
        let mut worst = 0.0f32;
        for (index, sample) in mix.samples.iter().enumerate() {
            let sum: f32 = stems
                .iter()
                .map(|stem| stem.samples.get(index).copied().unwrap_or(0.0))
                .sum();
            worst = worst.max((sample - sum).abs());
        }
        let _ = fs::remove_dir_all(&dir);
        assert!(worst < 1e-3, "分轨相加应与混音逐采样一致，最大差 {worst}");
    }

    #[test]
    fn a_track_renders_the_same_alone_as_with_others_muted() {
        let Some(mut project) = sounding_project() else {
            return;
        };
        // 给这条轨一个非 1 的 TrackId：分轨会话里轨道下标和 TrackId 不再相等。
        let mut extra = Track::new(TrackId(2), "Extra", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(2), "Extra", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick(240),
            key: 72,
            velocity: 80,
            length: Tick(480),
        });
        extra.clips.push(clip);
        project.tracks.push(extra);
        project.tracks[1].instrument = project.tracks[0].instrument.clone();

        let dir = temp("single-vs-full");
        let _ = fs::remove_dir_all(&dir);
        let opts = ExportOptions {
            master_gain: 1.0,
            limiter: false,
            ..options(ExportRange::Project)
        };

        let mut single = project.clone();
        single.tracks = vec![project.tracks[1].clone()];
        let a = export_mixdown(
            &single,
            None,
            &InstrumentGains::new(),
            &dir.join("a.wav"),
            opts.clone(),
            |_| true,
        )
        .unwrap();
        let mut only_solo = project.clone();
        for track in &mut only_solo.tracks {
            track.muted = track.id != TrackId(2);
        }
        let b = export_mixdown(
            &only_solo,
            None,
            &InstrumentGains::new(),
            &dir.join("b.wav"),
            opts,
            |_| true,
        )
        .unwrap();

        let aa = wav::read(&a.path).unwrap();
        let bb = wav::read(&b.path).unwrap();
        let mut worst = 0.0f32;
        for (x, y) in aa.samples.iter().zip(&bb.samples) {
            worst = worst.max((x - y).abs());
        }
        let _ = fs::remove_dir_all(&dir);
        assert!(worst < 1e-4, "单独渲染和整工程渲染不一致：{worst}");
    }

    #[test]
    fn stems_cancel_leaves_no_files() {
        let Some(project) = sounding_project() else {
            return;
        };
        let dir = temp("stems-cancel");
        let _ = fs::remove_dir_all(&dir);

        let err = export_stems(
            &project,
            None,
            &InstrumentGains::new(),
            &dir,
            options(ExportRange::Project),
            |_| false,
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Cancelled));
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .map(|entries| entries.filter_map(|entry| entry.ok()).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "取消后不应留下文件：{leftovers:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_range_is_sample_accurate() {
        let path = temp("whole.wav");
        let project = project();
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Project),
            |_| true,
        )
        .expect("导出整首");
        let info = wav::probe(&path).unwrap();
        let _ = fs::remove_file(&path);

        // 两小节 4/4、120 BPM = 4 秒。
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.frames, 192_000);
        assert_eq!(summary.frames, 192_000);
        assert!((summary.duration_sec - 4.0).abs() < 1e-6);
        assert!(!summary.statuses.is_empty());
    }

    #[test]
    fn loop_range_exports_only_the_loop() {
        let path = temp("loop.wav");
        let mut project = project();
        project.loop_range = Some((Tick(3840), Tick(7680)));
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Loop),
            |_| true,
        )
        .expect("导出循环区");
        let info = wav::probe(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(info.frames, 96_000);
        assert_eq!(summary.frames, 96_000);
    }

    #[test]
    fn tail_extends_the_file_past_the_range_end() {
        let path = temp("tail.wav");
        let project = project();
        let mut options = options(ExportRange::Project);
        options.tail_seconds = 1.0;
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options,
            |_| true,
        )
        .expect("带尾音导出");
        let info = wav::probe(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(info.frames, 192_000 + 48_000);
        assert_eq!(summary.frames, 240_000);
    }

    #[test]
    fn tempo_changes_change_the_rendered_frame_count() {
        use motiflow_core::time::Curve;
        let path = temp("tempo.wav");
        let mut project = project();
        // 第 2 小节起速度减半：同样 2 小节，时间变成 6 秒。
        project.tempo.set_points(&[
            (Tick::ZERO, 120.0, Curve::Step),
            (Tick(3840), 60.0, Curve::Step),
        ]);
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Project),
            |_| true,
        )
        .expect("变速导出");
        let _ = fs::remove_file(&path);
        assert!(
            (summary.duration_sec - 6.0).abs() < 1e-6,
            "两小节 120→60 BPM 应是 6 秒：{}",
            summary.duration_sec
        );
        assert_eq!(summary.frames, 288_000);
    }

    #[test]
    fn cancel_leaves_no_file_and_keeps_the_old_one() {
        let path = temp("cancel.wav");
        let project = project();
        fs::write(&path, b"old").unwrap();
        let mut calls = 0;
        let result = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Project),
            |_| {
                calls += 1;
                // 第一次回调是 0%，第二次是渲染完第一块之后。
                calls < 2
            },
        );
        assert!(matches!(result, Err(ExportError::Cancelled)));
        assert_eq!(fs::read(&path).unwrap(), b"old", "取消不能碰旧文件");
        assert!(!part_path(&path).exists(), "取消要删掉 .part");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn successful_export_replaces_the_old_file() {
        let path = temp("replace.wav");
        let project = project();
        fs::write(&path, b"old").unwrap();
        export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Project),
            |_| true,
        )
        .expect("覆盖导出");
        let info = wav::probe(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(info.frames, 192_000);
        assert!(!part_path(&path).exists());
    }

    #[test]
    fn empty_or_missing_loop_ranges_are_rejected_before_opening_a_file() {
        let path = temp("bad-range.wav");
        let mut project = project();
        project.loop_range = None;
        let loop_err = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Loop),
            |_| true,
        )
        .unwrap_err();
        assert!(matches!(loop_err, ExportError::Range(_)), "{loop_err}");

        let ticks_err = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Ticks {
                start: Tick(3840),
                end: Tick(3840),
            }),
            |_| true,
        )
        .unwrap_err();
        assert!(matches!(ticks_err, ExportError::Range(_)), "{ticks_err}");
        assert!(!path.exists());
        assert!(!part_path(&path).exists());
    }

    #[test]
    fn a_sounding_project_really_writes_audio() {
        let Some(project) = sounding_project() else {
            return;
        };
        let path = temp("sounding.wav");
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options(ExportRange::Project),
            |_| true,
        )
        .expect("导出有声工程");
        let decoded = wav::read(&path).unwrap();
        let _ = fs::remove_file(&path);
        // 没有 sfizz.dll 时轨道是 Offline，这里就不假装「有声音」。
        if summary
            .statuses
            .iter()
            .all(|status| matches!(status.source, crate::engine::SourceStatus::Offline { .. }))
        {
            return;
        }
        assert!(summary.peak > 1e-4, "导出峰值应非零：{}", summary.peak);
        assert!(
            decoded.samples.iter().any(|sample| sample.abs() > 1e-4),
            "文件里应该有实际采样"
        );
    }

    #[test]
    fn encodings_write_the_expected_bit_depth() {
        let project = project();
        for encoding in WavEncoding::ALL {
            let path = temp(&format!("depth-{}.wav", encoding.bits()));
            let mut options = options(ExportRange::Project);
            options.encoding = encoding;
            export_mixdown(
                &project,
                None,
                &InstrumentGains::new(),
                &path,
                options,
                |_| true,
            )
            .expect("按位深导出");
            let bytes = fs::read(&path).unwrap();
            let _ = fs::remove_file(&path);
            let frame_bytes = u64::from(encoding.bits() / 8) * 2;
            assert_eq!(
                bytes.len() as u64,
                44 + 192_000 * frame_bytes,
                "{encoding:?} 的文件长度不对"
            );
        }
    }

    #[test]
    fn plan_matches_the_rendered_file() {
        let project = project();
        let path = temp("plan.wav");
        let mut options = options(ExportRange::Project);
        options.tail_seconds = 0.5;
        let plan = plan(&project, &options).unwrap();
        let summary = export_mixdown(
            &project,
            None,
            &InstrumentGains::new(),
            &path,
            options,
            |_| true,
        )
        .unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(plan.frames, summary.frames);
        assert_eq!(plan.frames, 216_000);
        assert_eq!(plan.start, Tick::ZERO);
        assert_eq!(plan.end, Tick(PPQ * 8));
    }
}
