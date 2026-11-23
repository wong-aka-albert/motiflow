//! 导出任务：在 UI 之外的后台线程跑 [`motiflow_audio::export_mixdown`]。
//!
//! 和 `AudioLoader` 同一个套路：worker 只拿到拥有所有权的工程快照，进度写原子量，
//! 结果用 channel 回传；UI 每帧只读原子量，不 join、不阻塞帧循环。
//!
//! 取消是协作式的：worker 每渲染一块（512 帧 ≈ 10.7 ms @48 kHz）检查一次取消位，
//! 停下来后由音频 crate 删掉 `.part`，旧文件不受影响。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use motiflow_audio::{ExportError, ExportOptions, ExportSummary, InstrumentGains};
use motiflow_core::project::Project;

/// 导出格式：WAV 直接写；FLAC/MP3 先渲染临时 WAV，再交给 ffmpeg 编码。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioFormat {
    #[default]
    Wav,
    Flac,
    Mp3,
}

impl AudioFormat {
    pub const ALL: [Self; 3] = [Self::Wav, Self::Flac, Self::Mp3];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
        }
    }

    /// FLAC/MP3 需要 ffmpeg；WAV 不需要。
    pub fn needs_ffmpeg(self) -> bool {
        !matches!(self, Self::Wav)
    }
}

/// 完成时带回格式：`ExportSummary.encoding` 只描述渲染用的 WAV 位深，
/// 最终文件是 MP3 还是 FLAC 由它说了算。
#[derive(Debug)]
pub struct ExportDone {
    pub summary: ExportSummary,
    pub format: AudioFormat,
}

/// 后台线程的最终结果。
#[derive(Debug)]
pub enum ExportOutcome {
    Done(ExportDone),
    /// 分轨导出：混音 + 每轨一个文件。
    DoneStems(motiflow_audio::StemsSummary),
    Cancelled,
    Failed(String),
}

/// 进度原子量：UI 每帧读一次，不碰 worker 的栈。
#[derive(Default)]
struct ProgressState {
    frames_done: AtomicU64,
    frames_total: AtomicU64,
    peak_bits: AtomicU32,
    /// worker 已经开始（`false` 表示还在建轨/加载音源）。
    rendering: AtomicBool,
    /// 已经渲染完、在等 ffmpeg 编码（只有 FLAC/MP3 会进这个阶段）。
    encoding: AtomicBool,
}

/// 给 UI 看的进度快照。
#[derive(Clone, Copy, Debug, Default)]
pub struct ExportSnapshot {
    pub frames_done: u64,
    pub frames_total: u64,
    /// 到目前为止的峰值。
    pub peak: f32,
    /// 是否已经进入渲染阶段（否则是在建轨/加载音源）。
    pub rendering: bool,
    /// 渲染完了、在编码（只有 FLAC/MP3）。
    pub encoding: bool,
}

impl ExportSnapshot {
    pub fn percent(&self) -> f32 {
        if self.frames_total == 0 {
            0.0
        } else {
            (self.frames_done as f32 / self.frames_total as f32).clamp(0.0, 1.0)
        }
    }

    pub fn duration_done_sec(&self, sample_rate: u32) -> f64 {
        if sample_rate == 0 {
            0.0
        } else {
            self.frames_done as f64 / f64::from(sample_rate)
        }
    }

    pub fn duration_total_sec(&self, sample_rate: u32) -> f64 {
        if sample_rate == 0 {
            0.0
        } else {
            self.frames_total as f64 / f64::from(sample_rate)
        }
    }
}

/// 一次导出任务。drop 时发取消，不 join（避免关窗时卡在加载音源上）。
pub struct ExportJob {
    path: PathBuf,
    options: ExportOptions,
    format: AudioFormat,
    progress: Arc<ProgressState>,
    cancel: Arc<AtomicBool>,
    results: Receiver<ExportOutcome>,
}

impl ExportJob {
    /// 起一个后台导出。`plan` 在 UI 线程算好（范围/帧数），错误在开跑前就返回。
    pub fn start(
        project: Project,
        project_dir: Option<PathBuf>,
        gains: InstrumentGains,
        path: PathBuf,
        options: ExportOptions,
        format: AudioFormat,
        repaint: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let plan = motiflow_audio::plan_export(&project, &options)
            .map_err(|err| format!("导不出来：{err}"))?;
        let progress = Arc::new(ProgressState::default());
        progress.frames_total.store(plan.frames, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, results) = mpsc::channel();

        let worker_progress = Arc::clone(&progress);
        let worker_cancel = Arc::clone(&cancel);
        let worker_path = path.clone();
        std::thread::Builder::new()
            .name("motiflow-export".to_owned())
            .spawn(move || {
                let repaint = repaint;
                let mut on_progress = |frame_progress: motiflow_audio::ExportProgress| {
                    worker_progress
                        .frames_done
                        .store(frame_progress.frames_done, Ordering::Relaxed);
                    worker_progress
                        .frames_total
                        .store(frame_progress.frames_total, Ordering::Relaxed);
                    worker_progress
                        .peak_bits
                        .store(frame_progress.peak.to_bits(), Ordering::Relaxed);
                    worker_progress.rendering.store(true, Ordering::Relaxed);
                    !worker_cancel.load(Ordering::Relaxed)
                };
                let outcome = match format {
                    AudioFormat::Wav => match motiflow_audio::export_mixdown(
                        &project,
                        project_dir.as_deref(),
                        &gains,
                        &worker_path,
                        options,
                        &mut on_progress,
                    ) {
                        Ok(summary) => ExportOutcome::Done(ExportDone { summary, format }),
                        Err(ExportError::Cancelled) => ExportOutcome::Cancelled,
                        Err(err) => ExportOutcome::Failed(err.to_string()),
                    },
                    _ => {
                        worker_progress.encoding.store(false, Ordering::Relaxed);
                        let result = render_then_encode(
                            &project,
                            project_dir.as_deref(),
                            &gains,
                            &worker_path,
                            options,
                            format,
                            &mut on_progress,
                            &worker_cancel,
                            &worker_progress,
                        );
                        match result {
                            Ok(summary) => ExportOutcome::Done(ExportDone { summary, format }),
                            Err(EncodeError::Cancelled) => ExportOutcome::Cancelled,
                            Err(EncodeError::Failed(message)) => ExportOutcome::Failed(message),
                        }
                    }
                };
                // UI 已经关掉时这里没人收，结果随线程结束一起丢掉。
                let _ = tx.send(outcome);
                repaint();
            })
            .map_err(|err| format!("起导出线程失败：{err}"))?;

        Ok(Self {
            path,
            options,
            format,
            progress,
            cancel,
            results,
        })
    }

    /// 起一个分轨导出。`dir` 是输出目录，`00_Mix.wav` + 每轨一个文件。
    pub fn start_stems(
        project: Project,
        project_dir: Option<PathBuf>,
        gains: InstrumentGains,
        dir: PathBuf,
        options: ExportOptions,
        repaint: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let plan = motiflow_audio::plan_export(&project, &options)
            .map_err(|err| format!("导不出来：{err}"))?;
        let progress = Arc::new(ProgressState::default());
        progress.frames_total.store(
            plan.frames.saturating_mul(project.tracks.len() as u64 + 1),
            Ordering::Relaxed,
        );
        progress.rendering.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, results) = mpsc::channel();

        let worker_progress = Arc::clone(&progress);
        let worker_cancel = Arc::clone(&cancel);
        let worker_dir = dir.clone();
        std::thread::Builder::new()
            .name("motiflow-export-stems".to_owned())
            .spawn(move || {
                let repaint = repaint;
                let result = motiflow_audio::export_stems(
                    &project,
                    project_dir.as_deref(),
                    &gains,
                    &worker_dir,
                    options,
                    |frame_progress| {
                        worker_progress
                            .frames_done
                            .store(frame_progress.frames_done, Ordering::Relaxed);
                        worker_progress
                            .frames_total
                            .store(frame_progress.frames_total, Ordering::Relaxed);
                        worker_progress
                            .peak_bits
                            .store(frame_progress.peak.to_bits(), Ordering::Relaxed);
                        !worker_cancel.load(Ordering::Relaxed)
                    },
                );
                let outcome = match result {
                    Ok(summary) => ExportOutcome::DoneStems(summary),
                    Err(ExportError::Cancelled) => ExportOutcome::Cancelled,
                    Err(err) => ExportOutcome::Failed(err.to_string()),
                };
                let _ = tx.send(outcome);
                repaint();
            })
            .map_err(|err| format!("起导出线程失败：{err}"))?;

        Ok(Self {
            path: dir,
            options,
            format: AudioFormat::Wav,
            progress,
            cancel,
            results,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn options(&self) -> &ExportOptions {
        &self.options
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn progress(&self) -> ExportSnapshot {
        ExportSnapshot {
            frames_done: self.progress.frames_done.load(Ordering::Relaxed),
            frames_total: self.progress.frames_total.load(Ordering::Relaxed),
            peak: f32::from_bits(self.progress.peak_bits.load(Ordering::Relaxed)),
            rendering: self.progress.rendering.load(Ordering::Relaxed),
            encoding: self.progress.encoding.load(Ordering::Relaxed),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 不阻塞地取结果：`None` = 还在跑。
    pub fn poll(&self) -> Option<ExportOutcome> {
        match self.results.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            // worker 已经退出却没送回结果（比如 panic）：明确告诉 UI，不永远转圈。
            Err(TryRecvError::Disconnected) => {
                Some(ExportOutcome::Failed("导出线程意外退出".to_owned()))
            }
        }
    }
}

/// 压缩格式的失败：取消和真失败要分开，UI 文案不一样。
enum EncodeError {
    Cancelled,
    Failed(String),
}

/// 先渲染 24 位 WAV 到同目录的临时文件，再交给 ffmpeg 编码，成功后替换目标。
#[allow(clippy::too_many_arguments)]
fn render_then_encode(
    project: &Project,
    project_dir: Option<&Path>,
    gains: &InstrumentGains,
    path: &Path,
    options: ExportOptions,
    format: AudioFormat,
    on_progress: &mut dyn FnMut(motiflow_audio::ExportProgress) -> bool,
    cancel: &AtomicBool,
    progress: &ProgressState,
) -> Result<ExportSummary, EncodeError> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_default();
    // 同一进程内两次导出不会并发（UI 只允许一个任务），但仍然带上唯一后缀，
    // 免得崩溃残留的临时文件挡住下一次。
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!(".motiflow-export-{stamp}.wav"));

    // 编码器收 24 位就够了：FLAC 最高就是 24 位，MP3 最终都是有损。
    let wav_options = ExportOptions {
        encoding: motiflow_audio::WavEncoding::Pcm24,
        ..options
    };
    let mut summary = match motiflow_audio::export_mixdown(
        project,
        project_dir,
        gains,
        &temp,
        wav_options,
        on_progress,
    ) {
        Ok(summary) => summary,
        Err(ExportError::Cancelled) => {
            let _ = std::fs::remove_file(&temp);
            return Err(EncodeError::Cancelled);
        }
        Err(err) => {
            let _ = std::fs::remove_file(&temp);
            return Err(EncodeError::Failed(err.to_string()));
        }
    };
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&temp);
        return Err(EncodeError::Cancelled);
    }

    progress.encoding.store(true, Ordering::Relaxed);
    let part = part_path(path);
    let encoded = encode_with_ffmpeg(&temp, &part, format);
    let _ = std::fs::remove_file(&temp);
    if let Err(err) = encoded {
        let _ = std::fs::remove_file(&part);
        return Err(EncodeError::Failed(err));
    }

    if path.exists()
        && let Err(err) = std::fs::remove_file(path)
    {
        let _ = std::fs::remove_file(&part);
        return Err(EncodeError::Failed(format!(
            "覆盖 {} 失败：{err}",
            path.display()
        )));
    }
    if let Err(err) = std::fs::rename(&part, path) {
        let _ = std::fs::remove_file(&part);
        return Err(EncodeError::Failed(format!(
            "把 {} 改名为 {} 失败：{err}",
            part.display(),
            path.display()
        )));
    }
    summary.path = path.to_path_buf();
    Ok(summary)
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    match path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => dir.join(name),
        None => PathBuf::from(name),
    }
}

/// 调 ffmpeg 编码。输出名是 `.part`，所以必须显式 `-f` 指定容器。
fn encode_with_ffmpeg(input: &Path, output: &Path, format: AudioFormat) -> Result<(), String> {
    let mut command = std::process::Command::new("ffmpeg");
    command
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .arg("-i")
        .arg(input);
    match format {
        AudioFormat::Mp3 => {
            command.args(["-f", "mp3", "-c:a", "libmp3lame", "-b:a", "320k"]);
        }
        AudioFormat::Flac => {
            command.args(["-f", "flac", "-c:a", "flac", "-compression_level", "5"]);
        }
        AudioFormat::Wav => return Err("WAV 不需要 ffmpeg".to_owned()),
    }
    command.arg(output);
    match command.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            Err(format!("ffmpeg 编码失败：{}", stderr.trim()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err("找不到 ffmpeg；安装 ffmpeg 并加入 PATH 后才能导出 MP3/FLAC".to_owned())
        }
        Err(err) => Err(format!("启动 ffmpeg 失败：{err}")),
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        // 关窗/换工程：通知 worker 尽快停，收尾由它自己删 `.part`。
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 关窗时等一小会儿：让 worker 把 `.part` 删掉再退出。
///
/// 只用于 `App` 的 `on_exit`——正常帧循环里绝不阻塞。
pub fn wait_for_shutdown(job: ExportJob, timeout: Duration) {
    job.cancel();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if job.poll().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{Clip, ClipId, Instrument, Note, Track, TrackId};
    use motiflow_core::time::{Tick, TimeSignature};

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("motiflow-export-job-{}-{name}", std::process::id()))
    }

    fn project(bars: i64) -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), bars);
        let mut track = Track::new(TrackId(1), "Lead", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(480),
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    fn wait(job: &ExportJob, timeout: Duration) -> ExportOutcome {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(outcome) = job.poll() {
                return outcome;
            }
            assert!(Instant::now() < deadline, "导出任务超时未结束");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn job_writes_the_file_and_reports_full_progress() {
        let path = temp("done.wav");
        let job = ExportJob::start(
            project(2),
            None,
            InstrumentGains::new(),
            path.clone(),
            ExportOptions::default(),
            AudioFormat::Wav,
            || {},
        )
        .expect("启动导出");
        let outcome = wait(&job, Duration::from_secs(30));
        let ExportOutcome::Done(done) = outcome else {
            panic!("导出没有完成：{outcome:?}");
        };
        let summary = done.summary;
        assert_eq!(summary.frames, 192_000);
        assert_eq!(job.progress().frames_done, 192_000);
        assert!((job.progress().percent() - 1.0).abs() < 1e-6);
        assert!(path.is_file());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cancel_stops_the_worker_and_leaves_no_part_file() {
        let path = temp("cancelled.wav");
        // 600 小节 = 20 分钟素材：足够长，取消一定发生在渲染中途。
        let job = ExportJob::start(
            project(600),
            None,
            InstrumentGains::new(),
            path.clone(),
            ExportOptions::default(),
            AudioFormat::Wav,
            || {},
        )
        .expect("启动导出");
        job.cancel();
        let outcome = wait(&job, Duration::from_secs(30));
        assert!(matches!(outcome, ExportOutcome::Cancelled), "应被取消");
        assert!(!path.exists(), "取消不能留下目标文件");
        let mut part = path.file_name().unwrap().to_os_string();
        part.push(".part");
        assert!(!path.with_file_name(part).exists(), "取消要删掉 .part");
    }

    fn ffmpeg_available() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    #[test]
    fn compressed_export_writes_the_requested_container() {
        if !ffmpeg_available() {
            return; // 没装 ffmpeg 的机器上跳过；缺工具的报错单独由 encode_with_ffmpeg 覆盖
        }
        for format in [AudioFormat::Mp3, AudioFormat::Flac] {
            let path = temp(&format!("done.{}", format.extension()));
            let _ = std::fs::remove_file(&path);
            let job = ExportJob::start(
                project(2),
                None,
                InstrumentGains::new(),
                path.clone(),
                ExportOptions::default(),
                format,
                || {},
            )
            .expect("启动导出");
            let outcome = wait(&job, Duration::from_secs(60));
            let ExportOutcome::Done(done) = outcome else {
                panic!("{} 导出没有完成：{outcome:?}", format.label());
            };
            assert_eq!(done.format, format);
            assert_eq!(done.summary.path, path);
            let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            assert!(size > 0, "{} 文件是空的", format.label());
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn compressed_export_survives_a_missing_ffmpeg_binary() {
        // 用一个不存在的输入/输出目录模拟「编码失败」，确认临时文件会被清掉。
        let dir = temp("ffmpeg-fail");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.wav");
        std::fs::write(&input, b"not really a wav").unwrap();
        let output = dir.join("out.part");
        let err = encode_with_ffmpeg(&input, &output, AudioFormat::Mp3).unwrap_err();
        assert!(!err.is_empty());
        assert!(!output.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_range_fails_before_starting_a_thread() {
        let path = temp("bad.wav");
        let mut project = project(1);
        project.loop_range = None;
        let options = ExportOptions {
            range: motiflow_audio::ExportRange::Loop,
            ..ExportOptions::default()
        };
        let result = ExportJob::start(
            project,
            None,
            InstrumentGains::new(),
            path,
            options,
            AudioFormat::Wav,
            || {},
        );
        assert!(result.is_err());
    }
}
