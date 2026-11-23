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

/// 后台线程的最终结果。
#[derive(Debug)]
pub enum ExportOutcome {
    Done(ExportSummary),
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
                let result = motiflow_audio::export_mixdown(
                    &project,
                    project_dir.as_deref(),
                    &gains,
                    &worker_path,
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
                        worker_progress.rendering.store(true, Ordering::Relaxed);
                        !worker_cancel.load(Ordering::Relaxed)
                    },
                );
                let outcome = match result {
                    Ok(summary) => ExportOutcome::Done(summary),
                    Err(ExportError::Cancelled) => ExportOutcome::Cancelled,
                    Err(err) => ExportOutcome::Failed(err.to_string()),
                };
                // UI 已经关掉时这里没人收，结果随线程结束一起丢掉。
                let _ = tx.send(outcome);
                repaint();
            })
            .map_err(|err| format!("起导出线程失败：{err}"))?;

        Ok(Self {
            path,
            options,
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

    pub fn progress(&self) -> ExportSnapshot {
        ExportSnapshot {
            frames_done: self.progress.frames_done.load(Ordering::Relaxed),
            frames_total: self.progress.frames_total.load(Ordering::Relaxed),
            peak: f32::from_bits(self.progress.peak_bits.load(Ordering::Relaxed)),
            rendering: self.progress.rendering.load(Ordering::Relaxed),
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
            || {},
        )
        .expect("启动导出");
        let outcome = wait(&job, Duration::from_secs(30));
        let ExportOutcome::Done(summary) = outcome else {
            panic!("导出没有完成：{outcome:?}");
        };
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

    #[test]
    fn invalid_range_fails_before_starting_a_thread() {
        let path = temp("bad.wav");
        let mut project = project(1);
        project.loop_range = None;
        let options = ExportOptions {
            range: motiflow_audio::ExportRange::Loop,
            ..ExportOptions::default()
        };
        let result = ExportJob::start(project, None, InstrumentGains::new(), path, options, || {});
        assert!(result.is_err());
    }
}
