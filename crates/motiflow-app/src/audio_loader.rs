//! UI 之外的单线程音频构建队列。
//!
//! `sfizz_load_file` 和 CPAL 流创建都可能耗时；它们只能在这个 worker 上执行。
//! App 只发送拥有所有权的快照，不在闭包里捕获 UI 状态。旧引擎也交给 worker
//! 销毁，避免流/SFZ 的释放成本重新落回 UI 线程。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use motiflow_audio::ipc::{StateDirs, StatePreference};
use motiflow_audio::{EngineError, EngineOptions, InstrumentGains};
use motiflow_core::project::{Instrument, Project, TrackId};

use crate::audio_controller::AudioController;

/// 一次只改一条轨的音源。走它时 worker 不会拆掉现有引擎。
pub struct InstrumentReplace {
    pub track: TrackId,
    pub instrument: Instrument,
    pub gain: f32,
}

pub struct BuildRequest {
    pub generation: u64,
    pub project: Project,
    pub options: EngineOptions,
    pub gains: InstrumentGains,
    /// 旧 sidecar/导出兼容目录；bundle 自带 state 时走 `carried_states` 临时 handoff。
    pub state_dirs: StateDirs,
    /// `Skip` 是安全模式：不要交接/恢复 bundle 里的插件 state。
    pub state_preference: StatePreference,
    /// 旧 sidecar 恢复用的 txn；bundle 临时 handoff 不依赖它。
    pub state_txn: Option<String>,
    /// 必须先于新流销毁，避免设备占用和双倍 SFZ 内存峰值。
    pub old: Option<AudioController>,
    /// 只换一轨音源：音频宿主里其它 VST3 实例和窗口都保留。
    pub replace: Option<InstrumentReplace>,
    /// 结构热同步：复用同一个音频宿主/流/插件实例，只对账轨道图。
    /// 失败时 worker 自动退回整引擎重建，UI 不需要再判断。
    pub sync: bool,
    /// 只换采样率：复用同一个宿主/插件实例，成功时 `hot_swap = true`。
    /// 失败时 worker 自动退回整引擎重建。
    pub reconfigure_sample_rate: bool,
    /// 打开工程时从 bundle 取出的插件 state；跨进程重建也用它。
    pub carried_states: Vec<crate::project_bundle::StateBlob>,
}

pub struct BuildResult {
    pub generation: u64,
    pub result: Result<AudioController, EngineError>,
    /// 热替换失败但旧引擎仍可用时，把原因带回 UI，不能当成整次构建失败。
    pub notice: Option<String>,
    /// 这次结果沿用旧引擎（单轨热替换），UI 不能 seek/重播。
    pub hot_swap: bool,
}

enum Command {
    Build(Box<BuildRequest>),
    Retire(Box<AudioController>),
    Shutdown,
}

pub struct AudioLoader {
    commands: Sender<Command>,
    results: Receiver<BuildResult>,
    join: Option<JoinHandle<()>>,
}

impl Drop for AudioLoader {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AudioLoader {
    pub fn new(repaint: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (result_tx, result_rx) = mpsc::channel::<BuildResult>();
        let join = std::thread::Builder::new()
            .name("motiflow-audio-loader".to_owned())
            .spawn(move || {
                while let Ok(command) = command_rx.recv() {
                    match command {
                        Command::Retire(audio) => drop(audio),
                        Command::Shutdown => break,
                        Command::Build(request) => {
                            let BuildRequest {
                                generation,
                                project,
                                options,
                                gains,
                                state_dirs,
                                state_preference,
                                state_txn,
                                old,
                                replace,
                                sync,
                                reconfigure_sample_rate,
                                mut carried_states,
                            } = *request;
                            let mut old = old;
                            let had_replace = replace.is_some();
                            let mut reconfigure_notice = None;
                            if reconfigure_sample_rate && let Some(mut audio) = old.take() {
                                match audio.reconfigure_sample_rate(&project, &options, &gains) {
                                    Ok(()) => {
                                        if result_tx
                                            .send(BuildResult {
                                                generation,
                                                result: Ok(audio),
                                                notice: None,
                                                hot_swap: true,
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                        repaint();
                                        continue;
                                    }
                                    Err(error) => {
                                        // 宿主已经丢掉 Engine；退回整引擎重建，
                                        // 新进程按 autosave 恢复音色。
                                        old = Some(audio);
                                        reconfigure_notice = Some(format!(
                                            "采样率需要重启插件，已整引擎重建：{error}"
                                        ));
                                        eprintln!(
                                            "[audio-loader] 原位换采样率失败，整引擎重建：{error}"
                                        );
                                    }
                                }
                            }
                            if let Some(replace) = replace
                                && let Some(mut audio) = old.take()
                            {
                                let (result, notice) = match audio.replace_instrument(
                                    replace.track,
                                    replace.instrument,
                                    replace.gain,
                                ) {
                                    Ok(()) => (Ok(audio), None),
                                    Err(error) => (
                                        Ok(audio),
                                        Some(format!("替换音源失败，旧音源继续发声：{error}")),
                                    ),
                                };
                                if result_tx
                                    .send(BuildResult {
                                        generation,
                                        result,
                                        notice,
                                        hot_swap: true,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                repaint();
                                continue;
                            }
                            let mut sync_notice = None;
                            if sync && let Some(mut audio) = old.take() {
                                match audio.sync_project(
                                    &project,
                                    &gains,
                                    options.project_dir.as_deref(),
                                ) {
                                    Ok(()) => {
                                        if result_tx
                                            .send(BuildResult {
                                                generation,
                                                result: Ok(audio),
                                                notice: None,
                                                hot_swap: true,
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                        repaint();
                                        continue;
                                    }
                                    Err(error) => {
                                        // 旧引擎仍然完整：退回整引擎重建，用户至少能继续工作。
                                        sync_notice =
                                            Some(format!("结构热同步失败，已整引擎重建：{error}"));
                                        old = Some(audio);
                                    }
                                }
                            }
                            // 换设备/采样率/重建：旧实例还没销毁，先把 state 抓进内存。
                            if !had_replace
                                && let Some(audio) = &old
                                && let Ok(states) = crate::project_bundle::capture_states(
                                    &audio.engine,
                                    audio.snapshot(),
                                )
                            {
                                carried_states = states;
                            }
                            // sfizz/cpal 的 drop 也可能等待，同样不许落在 UI 线程。
                            drop(old);
                            let result = AudioController::open(
                                &project,
                                &options,
                                &gains,
                                &state_dirs,
                                state_preference,
                                state_txn.as_deref(),
                                &carried_states,
                            );
                            // UI 已关闭时 SendError 会在这里持有结果，随后在 worker 上销毁。
                            if result_tx
                                .send(BuildResult {
                                    generation,
                                    result,
                                    notice: sync_notice.or(reconfigure_notice),
                                    hot_swap: false,
                                })
                                .is_err()
                            {
                                break;
                            }
                            repaint();
                        }
                    }
                }
            })
            .map_err(|err| format!("无法启动音频后台加载线程：{err}"))?;
        Ok(Self {
            commands: command_tx,
            results: result_rx,
            join: Some(join),
        })
    }

    /// 停止 worker 并等待它完成手上的构建；退出前必须先于 VST3 UI 线程关停。
    pub fn shutdown(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    pub fn build(&self, request: BuildRequest) -> Result<(), String> {
        self.commands
            .send(Command::Build(Box::new(request)))
            .map_err(|_| "音频后台加载线程已退出".to_owned())
    }

    pub fn retire(&self, audio: AudioController) {
        // worker 已退出时只能在本线程释放；正常路径都在后台释放。
        let _ = self.commands.send(Command::Retire(Box::new(audio)));
    }

    /// `Ok(None)` = 尚未完成；`Err` = worker 异常断开，调用方必须结束加载状态。
    pub fn try_recv(&self) -> Result<Option<BuildResult>, String> {
        match self.results.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("音频后台加载线程已断开".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_controller_can_cross_the_loader_boundary() {
        fn assert_send<T: Send>() {}
        assert_send::<AudioController>();
        assert_send::<EngineError>();
    }
}
