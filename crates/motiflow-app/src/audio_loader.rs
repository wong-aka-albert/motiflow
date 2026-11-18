//! UI 之外的单线程音频构建队列。
//!
//! `sfizz_load_file` 和 CPAL 流创建都可能耗时；它们只能在这个 worker 上执行。
//! App 只发送拥有所有权的快照，不在闭包里捕获 UI 状态。旧引擎也交给 worker
//! 销毁，避免流/SFZ 的释放成本重新落回 UI 线程。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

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
    pub state_key: String,
    /// 必须先于新流销毁，避免设备占用和双倍 SFZ 内存峰值。
    pub old: Option<AudioController>,
    /// 只换一轨音源：音频宿主里其它 VST3 实例和窗口都保留。
    pub replace: Option<InstrumentReplace>,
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
                                state_key,
                                old,
                                replace,
                            } = *request;
                            let mut old = old;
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
                            // sfizz/cpal 的 drop 也可能等待，同样不许落在 UI 线程。
                            drop(old);
                            let result =
                                AudioController::open(&project, &options, &gains, &state_key);
                            // UI 已关闭时 SendError 会在这里持有结果，随后在 worker 上销毁。
                            if result_tx
                                .send(BuildResult {
                                    generation,
                                    result,
                                    notice: None,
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
