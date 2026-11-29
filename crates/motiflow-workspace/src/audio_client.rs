//! 主进程侧的远程音频引擎。
//!
//! 真实 Engine、cpal 流和 VST3 都在 `motiflow.exe --audio-host` 子进程里。这里的
//! 方法只发控制命令并读取宿主周期上报的状态，UI 代码仍通过 `AudioController.engine`
//! 调用同一组方法。插件崩溃时本进程不会崩，只会收到一个宿主退出错误。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use motiflow_audio::ipc::{
    Command, Event, LoadedInfo, StateDirs, StatePreference, StateTarget, Status, TrackStateReport,
};
use motiflow_audio::live::{self, LiveReceiver, LiveSender};
use motiflow_audio::{
    EngineError, EngineOptions, InstrumentGains, LiveDropStats, LiveEvent, RecordedEvent,
    TrackStatus,
};
use motiflow_core::performance::TrackAutomationLane;
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::time::{MeterMap, TempoMap, Tick};

const LOAD_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg_attr(not(feature = "vst3"), allow(dead_code))]
const EDITOR_TIMEOUT: Duration = Duration::from_secs(20);
const INSTRUMENT_TIMEOUT: Duration = Duration::from_secs(120);
type EditorReply = (u64, SyncSender<Result<(), String>>);
type InstrumentReply = (u64, SyncSender<Result<TrackStatus, String>>);
type SyncReply = (u64, SyncSender<Result<Vec<TrackStatus>, String>>);

pub struct RemoteEngine {
    commands: Sender<Command>,
    live: LiveSender,
    state: Arc<SharedState>,
    child: Arc<Mutex<Child>>,
    forward_stop: Arc<AtomicBool>,
    forward_join: Option<std::thread::JoinHandle<()>>,
}

struct SharedState {
    position: AtomicI64,
    loop_start: AtomicI64,
    playing: AtomicBool,
    /// 已发 Stop、还没等到宿主确认；期间到达的 playing=true 是旧上报。
    stop_pending: AtomicBool,
    master_l: AtomicU32,
    master_r: AtomicU32,
    active_voices: AtomicU32,
    held_keys: AtomicU32,
    limiter_reduction: AtomicU32,
    track_peaks: Mutex<Vec<f32>>,
    statuses: Mutex<Vec<TrackStatus>>,
    recorded: Mutex<Vec<RecordedEvent>>,
    recorded_dropped: AtomicUsize,
    live_dropped: Mutex<LiveDropStats>,
    stream_errors: Mutex<VecDeque<String>>,
    device_name: Mutex<String>,
    sample_rate: AtomicU32,
    channels: AtomicU32,
    wakeup: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    load_reply: Mutex<Option<SyncSender<Result<LoadedInfo, String>>>>,
    editor_reply: Mutex<Option<EditorReply>>,
    #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
    editor_seq: AtomicU64,
    instrument_reply: Mutex<Option<InstrumentReply>>,
    instrument_seq: AtomicU64,
    sync_reply: Mutex<Option<SyncReply>>,
    sync_seq: AtomicU64,
    state_save_seq: AtomicU64,
    state_reports: Mutex<VecDeque<(u64, StateTarget, Vec<TrackStateReport>)>>,
    plugin_edited: AtomicBool,
    shutting_down: AtomicBool,
}

impl SharedState {
    fn new() -> Self {
        Self {
            position: AtomicI64::new(0),
            loop_start: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            stop_pending: AtomicBool::new(false),
            master_l: AtomicU32::new(0.0f32.to_bits()),
            master_r: AtomicU32::new(0.0f32.to_bits()),
            active_voices: AtomicU32::new(0),
            held_keys: AtomicU32::new(0),
            limiter_reduction: AtomicU32::new(0.0f32.to_bits()),
            track_peaks: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
            recorded: Mutex::new(Vec::new()),
            recorded_dropped: AtomicUsize::new(0),
            live_dropped: Mutex::new(LiveDropStats::default()),
            stream_errors: Mutex::new(VecDeque::new()),
            device_name: Mutex::new(String::new()),
            sample_rate: AtomicU32::new(0),
            channels: AtomicU32::new(0),
            wakeup: Mutex::new(None),
            load_reply: Mutex::new(None),
            editor_reply: Mutex::new(None),
            editor_seq: AtomicU64::new(1),
            instrument_reply: Mutex::new(None),
            instrument_seq: AtomicU64::new(1),
            sync_reply: Mutex::new(None),
            sync_seq: AtomicU64::new(1),
            state_save_seq: AtomicU64::new(1),
            state_reports: Mutex::new(VecDeque::new()),
            plugin_edited: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        }
    }

    fn wakeup(&self) {
        let callback = self
            .wakeup
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(Arc::clone));
        if let Some(callback) = callback {
            callback();
        }
    }

    fn push_error(&self, error: String) {
        if let Ok(mut errors) = self.stream_errors.lock() {
            errors.push_back(error);
        }
        self.wakeup();
    }
}

impl RemoteEngine {
    pub fn open(
        project: &Project,
        options: &EngineOptions,
        gains: &InstrumentGains,
        state_dirs: &StateDirs,
        state_preference: StatePreference,
        state_txn: Option<&str>,
    ) -> Result<Self, EngineError> {
        let exe = std::env::current_exe().map_err(|err| {
            EngineError::UnsupportedConfig(format!("找不到音频宿主可执行文件：{err}"))
        })?;
        let child = ProcessCommand::new(&exe)
            .arg("--audio-host")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|err| EngineError::UnsupportedConfig(format!("启动音频宿主失败：{err}")))?;
        let child = Arc::new(Mutex::new(child));
        let port = match read_ready_port(&child) {
            Ok(port) => port,
            Err(error) => {
                let _ = child.lock().map(|mut child| child.kill());
                return Err(EngineError::UnsupportedConfig(error));
            }
        };
        let stream = TcpStream::connect(("127.0.0.1", port))
            .map_err(|err| EngineError::UnsupportedConfig(format!("连接音频宿主失败：{err}")))?;
        stream
            .set_nodelay(true)
            .map_err(|err| EngineError::UnsupportedConfig(format!("设置控制连接失败：{err}")))?;
        let reader_stream = stream
            .try_clone()
            .map_err(|err| EngineError::UnsupportedConfig(format!("复制控制连接失败：{err}")))?;
        let mut writer_stream = stream;

        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let write_commands = command_rx;
        std::thread::Builder::new()
            .name("motiflow-audio-client-write".to_owned())
            .spawn(move || {
                for command in write_commands {
                    if serde_json::to_writer(&mut writer_stream, &command).is_err()
                        || writer_stream.write_all(b"\n").is_err()
                        || writer_stream.flush().is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|err| EngineError::UnsupportedConfig(format!("启动控制写线程失败：{err}")))?;

        let state = Arc::new(SharedState::new());
        let reader_state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("motiflow-audio-client-read".to_owned())
            .spawn(move || read_events(reader_stream, reader_state))
            .map_err(|err| EngineError::UnsupportedConfig(format!("启动控制读线程失败：{err}")))?;

        let (live, live_receiver) = live::channel();
        let forward_stop = Arc::new(AtomicBool::new(false));
        let forward_join =
            spawn_live_forwarder(command_tx.clone(), live_receiver, Arc::clone(&forward_stop))?;

        let engine = Self {
            commands: command_tx,
            live,
            state,
            child,
            forward_stop,
            forward_join: Some(forward_join),
        };
        engine.load(
            project,
            options,
            gains,
            state_dirs,
            state_preference,
            state_txn,
        )?;
        Ok(engine)
    }

    /// 只换采样率：复用同一个宿主进程，让宿主原地改插件/流。
    pub(crate) fn reconfigure_sample_rate(
        &self,
        project: &Project,
        options: &EngineOptions,
        gains: &InstrumentGains,
    ) -> Result<(), EngineError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        *self
            .state
            .load_reply
            .lock()
            .map_err(|_| EngineError::UnsupportedConfig("音频宿主状态锁损坏".to_owned()))? =
            Some(reply_tx);
        self.commands
            .send(Command::ReconfigureSampleRate {
                project: Box::new(project.clone()),
                options: options.clone(),
                gains: gains.clone(),
            })
            .map_err(|_| EngineError::UnsupportedConfig("音频宿主控制连接已断开".to_owned()))?;
        match reply_rx.recv_timeout(LOAD_TIMEOUT) {
            Ok(Ok(info)) => {
                self.store_loaded(&info);
                Ok(())
            }
            Ok(Err(error)) => Err(EngineError::UnsupportedConfig(error)),
            Err(_) => Err(EngineError::UnsupportedConfig(
                "音频宿主切采样率超时（插件可能阻塞在状态切换）".to_owned(),
            )),
        }
    }

    fn load(
        &self,
        project: &Project,
        options: &EngineOptions,
        gains: &InstrumentGains,
        state_dirs: &StateDirs,
        state_preference: StatePreference,
        state_txn: Option<&str>,
    ) -> Result<(), EngineError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        *self
            .state
            .load_reply
            .lock()
            .map_err(|_| EngineError::UnsupportedConfig("音频宿主状态锁损坏".to_owned()))? =
            Some(reply_tx);
        self.commands
            .send(Command::Load {
                generation: 0,
                project: Box::new(project.clone()),
                options: options.clone(),
                gains: gains.clone(),
                state_dirs: state_dirs.clone(),
                state_preference,
                state_txn: state_txn.map(str::to_owned),
            })
            .map_err(|_| EngineError::UnsupportedConfig("音频宿主控制连接已断开".to_owned()))?;
        match reply_rx.recv_timeout(LOAD_TIMEOUT) {
            Ok(Ok(info)) => {
                self.store_loaded(&info);
                self.state
                    .loop_start
                    .store(project.loop_bounds().0.0, Ordering::Relaxed);
                Ok(())
            }
            Ok(Err(error)) => Err(EngineError::UnsupportedConfig(error)),
            Err(_) => Err(EngineError::UnsupportedConfig(
                "音频宿主加载超时（Kontakt 可能仍在启动）".to_owned(),
            )),
        }
    }

    fn store_loaded(&self, info: &LoadedInfo) {
        self.state
            .sample_rate
            .store(info.sample_rate, Ordering::Relaxed);
        self.state
            .channels
            .store(info.channels as u32, Ordering::Relaxed);
        if let Ok(mut name) = self.state.device_name.lock() {
            *name = info.device_name.clone();
        }
        if let Ok(mut statuses) = self.state.statuses.lock() {
            *statuses = info.statuses.clone();
        }
    }

    pub fn position(&self) -> Tick {
        Tick(self.state.position.load(Ordering::Relaxed))
    }

    pub fn device_name(&self) -> String {
        self.state
            .device_name
            .lock()
            .map(|name| name.clone())
            .unwrap_or_default()
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
        // 状态上报有周期延迟；停止必须像本地 Engine 一样立即可见。
        // 否则同一帧的重建会把旧 playing=true 当成续播意图。
        apply_local_stop(&self.state);
    }

    pub fn play(&self) {
        self.send(Command::Play);
        // 用户在停止确认前重新播放，是新的明确意图，不能继续压旧状态。
        self.state.stop_pending.store(false, Ordering::Release);
        self.state.playing.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn is_playing(&self) -> bool {
        self.state.playing.load(Ordering::Relaxed)
    }

    pub fn seek(&self, tick: Tick) {
        self.send(Command::Seek { tick });
    }

    pub fn seek_unwrapped(&self, tick: Tick) {
        self.send(Command::SeekUnwrapped { tick });
    }

    pub fn set_loop_enabled(&self, on: bool) {
        self.send(Command::SetLoopEnabled { on });
    }

    pub fn set_loop_range(&self, range: Option<(Tick, Tick)>) {
        let start = range.map_or(Tick::ZERO, |(start, _)| start.max(Tick::ZERO));
        self.state.loop_start.store(start.0, Ordering::Relaxed);
        self.send(Command::SetLoopRange { range });
    }

    pub fn set_tempo_map(&self, map: &TempoMap) {
        self.send(Command::SetTempoMap { map: map.clone() });
    }

    pub fn set_meter_map(&self, map: &MeterMap) {
        self.send(Command::SetMeterMap { map: map.clone() });
    }

    pub fn set_track_muted(&self, id: TrackId, muted: bool) {
        self.send(Command::SetTrackMuted { id, muted });
    }

    pub fn set_track_solo(&self, id: TrackId, solo: bool) {
        self.send(Command::SetTrackSolo { id, solo });
    }

    pub fn set_track_mix(&self, id: TrackId, volume: f32, gain: f32, pan: f32) {
        self.send(Command::SetTrackMix {
            id,
            volume,
            gain,
            pan,
        });
    }

    pub fn set_track_automation(&self, id: TrackId, lanes: &[TrackAutomationLane]) {
        self.send(Command::SetTrackAutomation {
            id,
            lanes: lanes.to_vec(),
        });
    }

    pub fn set_master_gain(&self, gain: f32) {
        self.send(Command::SetMasterGain { gain });
    }

    pub fn set_limiter(&self, on: bool) {
        self.send(Command::SetLimiter { on });
    }

    pub fn limiter_gain_reduction_db(&self) -> f32 {
        f32::from_bits(self.state.limiter_reduction.load(Ordering::Relaxed))
    }

    pub fn set_metronome(&self, on: bool) {
        self.send(Command::SetMetronome { on });
    }

    pub fn set_metronome_gain(&self, gain: f32) {
        self.send(Command::SetMetronomeGain { gain });
    }

    pub fn set_monitor_track(&self, id: Option<TrackId>) {
        self.send(Command::SetMonitorTrack { id });
    }

    pub fn set_recording(&self, id: Option<TrackId>) {
        self.send(Command::SetRecording { id });
    }

    pub fn set_record_mute(&self, on: bool) {
        self.send(Command::SetRecordMute { on });
    }

    pub fn start_count_in(&self, start: Tick, end: Tick) {
        self.send(Command::StartCountIn {
            start: start.0,
            end: end.0,
        });
    }

    pub fn cancel_count_in(&self) {
        self.send(Command::CancelCountIn);
    }

    /// 只换一条轨的调度表：录音收尾和片段/音符编辑走这里，不碰音源实例。
    pub fn set_track_timeline(
        &self,
        track: TrackId,
        events: Vec<motiflow_core::schedule::TimedEvent>,
    ) {
        self.send(Command::SetTrackTimeline { track, events });
    }

    pub fn master_peaks(&self) -> (f32, f32) {
        (
            f32::from_bits(self.state.master_l.load(Ordering::Relaxed)),
            f32::from_bits(self.state.master_r.load(Ordering::Relaxed)),
        )
    }

    pub fn track_peak(&self, index: usize) -> f32 {
        self.state
            .track_peaks
            .lock()
            .ok()
            .and_then(|peaks| peaks.get(index).copied())
            .unwrap_or(0.0)
    }

    pub fn active_voices(&self) -> u32 {
        self.state.active_voices.load(Ordering::Relaxed)
    }

    /// 音频线程认为还按着几个键（挂音判定用）。
    pub fn held_keys(&self) -> u32 {
        self.state.held_keys.load(Ordering::Relaxed)
    }

    pub fn live_sender(&self) -> LiveSender {
        self.live.clone()
    }

    pub fn audition(&self, track: TrackId, key: u8, velocity: u8, duration: Duration) {
        let sample_rate = self.sample_rate().max(1) as f64;
        let frames = (duration.as_secs_f64() * sample_rate)
            .round()
            .clamp(1.0, u32::MAX as f64) as u32;
        self.send(Command::Audition {
            track,
            key,
            velocity,
            frames,
        });
    }

    pub fn release_live_note(&self, track: TrackId, key: u8) -> bool {
        self.send(Command::ReleaseLiveNote { track, key });
        true
    }

    pub fn close_vst3_editors(&mut self) {
        self.send(Command::CloseEditors);
    }

    #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
    pub fn open_vst3_editor(&mut self, track: TrackId, track_name: &str) -> Result<(), String> {
        let request = self.state.editor_seq.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        {
            let mut slot = self
                .state
                .editor_reply
                .lock()
                .map_err(|_| "音频宿主状态锁损坏".to_owned())?;
            if slot.is_some() {
                return Err("上一个插件窗口请求仍在处理".to_owned());
            }
            *slot = Some((request, reply_tx));
        }
        self.commands
            .send(Command::OpenEditor {
                request,
                track,
                track_name: track_name.to_owned(),
            })
            .map_err(|_| "音频宿主控制连接已断开".to_owned())?;
        match reply_rx.recv_timeout(EDITOR_TIMEOUT) {
            Ok(result) => {
                if let Ok(mut slot) = self.state.editor_reply.lock() {
                    *slot = None;
                }
                result
            }
            Err(_) => {
                if let Ok(mut slot) = self.state.editor_reply.lock() {
                    *slot = None;
                }
                Err("打开插件窗口超时".to_owned())
            }
        }
    }

    /// 只换一条轨的音源；宿主里的引擎和其它轨道实例保持不动。
    #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
    pub fn replace_instrument(
        &mut self,
        track: TrackId,
        instrument: Instrument,
        gain: f32,
    ) -> Result<TrackStatus, String> {
        let request = self.state.instrument_seq.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        {
            let mut slot = self
                .state
                .instrument_reply
                .lock()
                .map_err(|_| "音频宿主状态锁损坏".to_owned())?;
            if slot.is_some() {
                return Err("上一个音源替换请求仍在处理".to_owned());
            }
            *slot = Some((request, reply_tx));
        }
        self.commands
            .send(Command::ReplaceInstrument {
                request,
                track,
                instrument,
                gain,
            })
            .map_err(|_| "音频宿主控制连接已断开".to_owned())?;
        match reply_rx.recv_timeout(INSTRUMENT_TIMEOUT) {
            Ok(result) => {
                if let Ok(mut slot) = self.state.instrument_reply.lock() {
                    *slot = None;
                }
                result
            }
            Err(_) => {
                if let Ok(mut slot) = self.state.instrument_reply.lock() {
                    *slot = None;
                }
                Err("替换音源超时（Kontakt 可能仍在启动）".to_owned())
            }
        }
    }

    /// 结构对账：轨道增删/重排/长度/换源，宿主复用未受影响的插件实例。
    ///
    /// 可能较慢（要加载新增插件），调用方必须在后台线程上调用。
    pub fn sync_project(
        &mut self,
        project: &Project,
        gains: &InstrumentGains,
        project_dir: Option<std::path::PathBuf>,
    ) -> Result<Vec<TrackStatus>, String> {
        let request = self.state.sync_seq.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        {
            let mut slot = self
                .state
                .sync_reply
                .lock()
                .map_err(|_| "音频宿主状态锁损坏".to_owned())?;
            if slot.is_some() {
                return Err("上一个结构同步请求仍在处理".to_owned());
            }
            *slot = Some((request, reply_tx));
        }
        self.commands
            .send(Command::SyncProject {
                request,
                project: Box::new(project.clone()),
                gains: gains.clone(),
                project_dir,
            })
            .map_err(|_| "音频宿主控制连接已断开".to_owned())?;
        let result = match reply_rx.recv_timeout(LOAD_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err("结构同步超时（插件可能仍在加载）".to_owned()),
        };
        if let Ok(mut slot) = self.state.sync_reply.lock() {
            *slot = None;
        }
        result
    }

    pub fn set_state_dirs(&self, dirs: StateDirs) {
        self.send(Command::SetStateDirs { dirs });
    }

    /// 请求宿主抓取并保存插件状态；结果异步从 [`Self::take_state_reports`] 取。
    pub fn save_vst3_states(
        &self,
        target: StateTarget,
        txn: &str,
        dirs: Option<&StateDirs>,
    ) -> u64 {
        let request = self.state.state_save_seq.fetch_add(1, Ordering::Relaxed);
        self.send(Command::SaveVst3States {
            request,
            target,
            txn: txn.to_owned(),
            dirs: dirs.cloned(),
        });
        request
    }

    /// 同步抓取 state，等宿主把这一批写完再返回。
    ///
    /// 只用于保存/重建交接；不能让 UI 在异步保存还没落盘时就去读目录。
    pub fn save_vst3_states_blocking(
        &self,
        target: StateTarget,
        txn: &str,
        dirs: Option<&StateDirs>,
    ) -> Result<Vec<TrackStateReport>, String> {
        let request = self.save_vst3_states(target, txn, dirs);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(mut reports) = self.state.state_reports.lock()
                && let Some(index) = reports.iter().position(|(id, _, _)| *id == request)
            {
                let Some((_, _, report)) = reports.remove(index) else {
                    continue;
                };
                return Ok(report);
            }
            if Instant::now() >= deadline {
                return Err("等待宿主保存插件状态超时".to_owned());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// 工程 JSON 已经落盘：把这次 txn 的 staged manifest 提升为 committed。
    pub fn commit_vst3_states(&self, txn: &str, dirs: Option<&StateDirs>) {
        self.send(Command::CommitVst3States {
            txn: txn.to_owned(),
            dirs: dirs.cloned(),
        });
    }

    pub fn take_state_reports(&self) -> Vec<(u64, StateTarget, Vec<TrackStateReport>)> {
        self.state
            .state_reports
            .lock()
            .map(|mut reports| reports.drain(..).collect())
            .unwrap_or_default()
    }

    /// 插件 GUI 改过参数/音色；取走即清零。
    pub fn take_plugin_edited(&self) -> bool {
        self.state.plugin_edited.swap(false, Ordering::AcqRel)
    }

    pub fn drain_recorded(&self) -> Vec<RecordedEvent> {
        self.state
            .recorded
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }

    pub fn recorded_dropped(&self) -> usize {
        self.state.recorded_dropped.load(Ordering::Relaxed)
    }

    pub fn take_live_dropped(&self) -> LiveDropStats {
        self.state
            .live_dropped
            .lock()
            .map(|mut stats| std::mem::take(&mut *stats))
            .unwrap_or_default()
    }

    pub fn sample_rate(&self) -> u32 {
        self.state.sample_rate.load(Ordering::Relaxed)
    }

    pub fn channels(&self) -> u16 {
        self.state
            .channels
            .load(Ordering::Relaxed)
            .min(u16::MAX as u32) as u16
    }

    pub fn take_stream_error(&self) -> Option<String> {
        self.state
            .stream_errors
            .lock()
            .ok()
            .and_then(|mut errors| errors.pop_front())
    }

    pub fn set_stream_error_wakeup(&self, wakeup: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.state.wakeup.lock() {
            *slot = Some(Arc::new(wakeup));
        }
    }

    pub fn track_statuses(&self) -> Vec<TrackStatus> {
        self.state
            .statuses
            .lock()
            .map(|statuses| statuses.clone())
            .unwrap_or_default()
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for RemoteEngine {
    fn drop(&mut self) {
        self.state.shutting_down.store(true, Ordering::Release);
        let _ = self.commands.send(Command::Shutdown);
        self.forward_stop.store(true, Ordering::Release);
        if let Some(join) = self.forward_join.take() {
            let _ = join.join();
        }
        if let Ok(mut child) = self.child.lock() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_live_forwarder(
    commands: Sender<Command>,
    receiver: LiveReceiver,
    stop: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>, EngineError> {
    std::thread::Builder::new()
        .name("motiflow-audio-client-live".to_owned())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let mut any = false;
                while let Some(event) = receiver.try_pop() {
                    any = true;
                    if commands.send(Command::Live { event }).is_err() {
                        return;
                    }
                }
                if receiver.take_all_sound_off() {
                    any = true;
                    if commands
                        .send(Command::Live {
                            event: LiveEvent::all_sound_off(None),
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                if !any {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        })
        .map_err(|err| EngineError::UnsupportedConfig(format!("启动实时事件线程失败：{err}")))
}

fn read_ready_port(child: &Arc<Mutex<Child>>) -> Result<u16, String> {
    let mut stdout = child
        .lock()
        .map_err(|_| "音频宿主进程锁损坏".to_owned())?
        .stdout
        .take()
        .ok_or_else(|| "无法读取音频宿主 stdout".to_owned())?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(&mut stdout)
            .read_line(&mut line)
            .map(|_| line);
        let _ = tx.send(result);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "音频宿主启动超时".to_owned())?
        .map_err(|err| format!("读取音频宿主启动信息失败：{err}"))?;
    let port = line
        .trim()
        .strip_prefix("READY ")
        .ok_or_else(|| format!("音频宿主启动信息无效：{line:?}"))?
        .parse::<u16>()
        .map_err(|err| format!("音频宿主端口无效：{err}"))?;
    Ok(port)
}

fn read_events(stream: TcpStream, state: Arc<SharedState>) {
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Event>(&line) {
            Ok(Event::Loaded {
                generation: _,
                result,
            }) => {
                if let Ok(info) = &result {
                    state.sample_rate.store(info.sample_rate, Ordering::Relaxed);
                    state
                        .channels
                        .store(info.channels as u32, Ordering::Relaxed);
                    if let Ok(mut device_name) = state.device_name.lock() {
                        *device_name = info.device_name.clone();
                    }
                    if let Ok(mut statuses) = state.statuses.lock() {
                        *statuses = info.statuses.clone();
                    }
                }
                if let Ok(mut slot) = state.load_reply.lock()
                    && let Some(reply) = slot.take()
                {
                    let _ = reply.send(result);
                }
            }
            Ok(Event::Status(status)) => apply_status(&state, status),
            Ok(Event::EditorResult { request, result }) => {
                if let Ok(mut slot) = state.editor_reply.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending == request)
                    && let Some((_, reply)) = slot.take()
                {
                    let _ = reply.send(result);
                }
            }
            Ok(Event::InstrumentResult { request, result }) => {
                if let Ok(status) = &result
                    && let Ok(mut statuses) = state.statuses.lock()
                    && let Some(slot) = statuses.iter_mut().find(|slot| slot.id == status.id)
                {
                    *slot = status.clone();
                }
                if let Ok(mut slot) = state.instrument_reply.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending == request)
                    && let Some((_, reply)) = slot.take()
                {
                    let _ = reply.send(result);
                }
            }
            Ok(Event::SyncApplied { request, result }) => {
                if let Ok(statuses) = &result
                    && let Ok(mut slot) = state.statuses.lock()
                {
                    *slot = statuses.clone();
                }
                if let Ok(mut slot) = state.sync_reply.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending == request)
                    && let Some((_, reply)) = slot.take()
                {
                    let _ = reply.send(result);
                }
            }
            Ok(Event::StateReport {
                request,
                target,
                reports,
            }) => {
                if let Ok(mut slot) = state.state_reports.lock() {
                    slot.push_back((request, target, reports));
                }
                state.wakeup();
            }
            Ok(Event::PluginEdited) => {
                state.plugin_edited.store(true, Ordering::Release);
                state.wakeup();
            }
            Err(err) => state.push_error(format!("解析音频宿主状态失败：{err}")),
        }
    }
    if state.shutting_down.load(Ordering::Acquire) {
        return;
    }
    let error = "音频宿主进程已退出（插件可能崩溃）".to_owned();
    state.push_error(error.clone());
    if let Ok(mut slot) = state.load_reply.lock()
        && let Some(reply) = slot.take()
    {
        let _ = reply.send(Err(error));
    }
    if let Ok(mut slot) = state.editor_reply.lock()
        && let Some((_, reply)) = slot.take()
    {
        let _ = reply.send(Err("音频宿主进程已退出".to_owned()));
    }
    if let Ok(mut slot) = state.instrument_reply.lock()
        && let Some((_, reply)) = slot.take()
    {
        let _ = reply.send(Err("音频宿主进程已退出".to_owned()));
    }
    if let Ok(mut slot) = state.sync_reply.lock()
        && let Some((_, reply)) = slot.take()
    {
        let _ = reply.send(Err("音频宿主进程已退出".to_owned()));
    }
}

fn apply_local_stop(state: &SharedState) {
    state.stop_pending.store(true, Ordering::Release);
    state.playing.store(false, Ordering::Release);
    let start = state.loop_start.load(Ordering::Relaxed);
    state.position.store(start, Ordering::Relaxed);
}

fn apply_status(state: &SharedState, status: Status) {
    if state.stop_pending.load(Ordering::Acquire) {
        if !status.playing {
            // 第一次宿主确认停止后才解除保护；播放位置继续停在本地循环起点。
            state.stop_pending.store(false, Ordering::Release);
            state.playing.store(false, Ordering::Release);
            let start = state.loop_start.load(Ordering::Relaxed);
            state.position.store(start, Ordering::Relaxed);
        }
        // playing=true 是 Stop 前已经在链路上的旧状态，绝不能把停止覆盖回去。
    } else {
        state.position.store(status.position.0, Ordering::Relaxed);
        state.playing.store(status.playing, Ordering::Relaxed);
    }
    state
        .master_l
        .store(status.master_peaks.0.to_bits(), Ordering::Relaxed);
    state
        .master_r
        .store(status.master_peaks.1.to_bits(), Ordering::Relaxed);
    state
        .active_voices
        .store(status.active_voices, Ordering::Relaxed);
    state.held_keys.store(status.held_keys, Ordering::Relaxed);
    state.limiter_reduction.store(
        status.limiter_gain_reduction_db.to_bits(),
        Ordering::Relaxed,
    );
    state
        .recorded_dropped
        .store(status.recorded_dropped, Ordering::Relaxed);
    if let Ok(mut peaks) = state.track_peaks.lock() {
        *peaks = status.track_peaks;
    }
    if let Ok(mut statuses) = state.statuses.lock() {
        *statuses = status.statuses;
    }
    if let Ok(mut recorded) = state.recorded.lock() {
        recorded.extend(status.recorded);
    }
    if let Ok(mut dropped) = state.live_dropped.lock() {
        dropped.note_events += status.live_dropped.note_events;
        dropped.control_events += status.live_dropped.control_events;
        dropped.other_events += status.live_dropped.other_events;
    }
    if let Some(error) = status.stream_error {
        state.push_error(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_is_visible_before_the_next_host_status() {
        let state = SharedState::new();
        state.playing.store(true, Ordering::Relaxed);
        state.position.store(98_765, Ordering::Relaxed);
        state.loop_start.store(4_800, Ordering::Relaxed);

        apply_local_stop(&state);

        assert!(!state.playing.load(Ordering::Relaxed));
        assert_eq!(state.position.load(Ordering::Relaxed), 4_800);
    }

    #[test]
    fn stale_host_status_cannot_undo_stop() {
        let state = SharedState::new();
        state.playing.store(true, Ordering::Relaxed);
        state.position.store(9_600, Ordering::Relaxed);
        state.loop_start.store(4_800, Ordering::Relaxed);
        apply_local_stop(&state);

        apply_status(
            &state,
            Status {
                position: Tick(12_000),
                playing: true,
                ..Status::default()
            },
        );
        assert!(!state.playing.load(Ordering::Relaxed), "旧上报不能撤销停止");
        assert_eq!(state.position.load(Ordering::Relaxed), 4_800);
        assert!(state.stop_pending.load(Ordering::Relaxed));

        apply_status(
            &state,
            Status {
                position: Tick(12_000),
                playing: false,
                ..Status::default()
            },
        );
        assert!(!state.stop_pending.load(Ordering::Relaxed));
        assert!(!state.playing.load(Ordering::Relaxed));
        assert_eq!(state.position.load(Ordering::Relaxed), 4_800);
    }
}
