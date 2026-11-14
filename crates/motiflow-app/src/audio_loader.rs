//! UI 之外的单线程音频构建队列。
//!
//! `sfizz_load_file` 和 CPAL 流创建都可能耗时；它们只能在这个 worker 上执行。
//! App 只发送拥有所有权的快照，不在闭包里捕获 UI 状态。旧引擎也交给 worker
//! 销毁，避免流/SFZ 的释放成本重新落回 UI 线程。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use motiflow_audio::{EngineError, EngineOptions, InstrumentGains};
use motiflow_core::project::Project;

use crate::audio_controller::AudioController;

pub struct BuildRequest {
    pub generation: u64,
    pub project: Project,
    pub options: EngineOptions,
    pub gains: InstrumentGains,
    /// 必须先于新流销毁，避免设备占用和双倍 SFZ 内存峰值。
    pub old: Option<AudioController>,
}

pub struct BuildResult {
    pub generation: u64,
    pub result: Result<AudioController, EngineError>,
}

enum Command {
    Build(Box<BuildRequest>),
    Retire(Box<AudioController>),
}

pub struct AudioLoader {
    commands: Sender<Command>,
    results: Receiver<BuildResult>,
}

impl AudioLoader {
    pub fn new(repaint: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (result_tx, result_rx) = mpsc::channel::<BuildResult>();
        std::thread::Builder::new()
            .name("motiflow-audio-loader".to_owned())
            .spawn(move || {
                while let Ok(command) = command_rx.recv() {
                    match command {
                        Command::Retire(audio) => drop(audio),
                        Command::Build(request) => {
                            let BuildRequest {
                                generation,
                                project,
                                options,
                                gains,
                                old,
                            } = *request;
                            // sfizz/cpal 的 drop 也可能等待，同样不许落在 UI 线程。
                            drop(old);
                            let result = AudioController::open(&project, &options, &gains);
                            // UI 已关闭时 SendError 会在这里持有结果，随后在 worker 上销毁。
                            if result_tx.send(BuildResult { generation, result }).is_err() {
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
        })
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
