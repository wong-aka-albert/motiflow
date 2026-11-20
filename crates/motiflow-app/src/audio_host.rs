//! 独立音频宿主进程。
//!
//! 由主程序以 `motiflow.exe --audio-host` 启动。cpal、SFZ 和所有 VST3 都在这里；
//! 插件崩溃只会终止本进程，UI 进程通过 TCP 控制连接感知并重启音频。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use motiflow_audio::ipc::{Command, Event, LoadedInfo, Status};
use motiflow_audio::{Engine, LiveEventKind};
use motiflow_core::project::{Instrument, Project};
use motiflow_core::time::Tick;

const STATUS_INTERVAL: Duration = Duration::from_millis(16);

pub fn run() -> ! {
    match run_inner() {
        Ok(()) => std::process::exit(0),
        Err(err) => {
            eprintln!("[audio-host] {err}");
            std::process::exit(1);
        }
    }
}

fn run_inner() -> Result<(), String> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|err| format!("监听控制端口失败：{err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("读取控制端口失败：{err}"))?
        .port();
    println!("READY {port}");
    std::io::stdout()
        .flush()
        .map_err(|err| format!("刷新 stdout 失败：{err}"))?;

    let (stream, _) = listener
        .accept()
        .map_err(|err| format!("主程序没有连接：{err}"))?;
    stream
        .set_nodelay(true)
        .map_err(|err| format!("设置 TCP_NODELAY 失败：{err}"))?;
    let reader_stream = stream
        .try_clone()
        .map_err(|err| format!("复制控制连接失败：{err}"))?;
    let writer = stream;

    let (commands_tx, commands_rx) = mpsc::channel::<Command>();
    std::thread::Builder::new()
        .name("motiflow-audio-host-ipc".to_owned())
        .spawn(move || read_commands(reader_stream, commands_tx))
        .map_err(|err| format!("启动控制读线程失败：{err}"))?;

    let mut engine: Option<Engine> = None;
    let mut current_project: Option<Project> = None;
    let mut current_state_key = String::new();
    let mut last_status = Instant::now() - STATUS_INTERVAL;
    let mut last_state_save = Instant::now();
    loop {
        match commands_rx.recv_timeout(Duration::from_millis(5)) {
            Ok(Command::Load {
                generation,
                project,
                options,
                gains,
                state_key,
            }) => {
                if let (Some(engine), Some(previous)) = (engine.as_mut(), current_project.as_ref())
                {
                    save_vst3_states(engine, previous, &current_state_key);
                }
                drop(engine.take());
                prepare_plugin_working_directory(&project);
                let loaded = crate::audio_controller::open_engine(&project, &options, &gains);
                match loaded {
                    Ok(new_engine) => {
                        let mut new_engine = new_engine;
                        restore_vst3_states(&mut new_engine, &project, &state_key);
                        // UI 安装完成后会再次下发这些设置；这里先把工程自带的实时
                        // 状态对齐，避免加载响应之前的几十毫秒用旧默认值。
                        new_engine.set_loop_range(project.loop_range);
                        new_engine.set_loop_enabled(project.loop_range.is_some());
                        let info = LoadedInfo {
                            sample_rate: new_engine.sample_rate(),
                            channels: new_engine.channels(),
                            device_name: new_engine.device_name().to_owned(),
                            statuses: new_engine.track_statuses().to_vec(),
                        };
                        engine = Some(new_engine);
                        current_project = Some(*project);
                        current_state_key = state_key;
                        last_state_save = Instant::now();
                        send_event(
                            &writer,
                            &Event::Loaded {
                                generation,
                                result: Ok(info),
                            },
                        )?;
                    }
                    Err(error) => {
                        current_project = None;
                        current_state_key.clear();
                        send_event(
                            &writer,
                            &Event::Loaded {
                                generation,
                                result: Err(error.to_string()),
                            },
                        )?;
                    }
                }
            }
            Ok(Command::Play) => {
                if let Some(engine) = &engine {
                    engine.play();
                }
            }
            Ok(Command::Pause) => {
                if let Some(engine) = &engine {
                    engine.pause();
                }
            }
            Ok(Command::Stop) => {
                if let Some(engine) = &engine {
                    engine.stop();
                }
            }
            Ok(Command::Seek { tick }) => {
                if let Some(engine) = &engine {
                    engine.seek(tick);
                }
            }
            Ok(Command::SeekUnwrapped { tick }) => {
                if let Some(engine) = &engine {
                    engine.seek_unwrapped(tick);
                }
            }
            Ok(Command::SetLoopEnabled { on }) => {
                if let Some(engine) = &engine {
                    engine.set_loop_enabled(on);
                }
            }
            Ok(Command::SetLoopRange { range }) => {
                if let Some(engine) = &engine {
                    engine.set_loop_range(range);
                }
            }
            Ok(Command::SetTempoMap { map }) => {
                if let Some(engine) = &engine {
                    engine.set_tempo_map(&map);
                }
            }
            Ok(Command::SetMeterMap { map }) => {
                if let Some(engine) = &engine {
                    engine.set_meter_map(&map);
                }
            }
            Ok(Command::SetTrackMuted { id, muted }) => {
                if let Some(engine) = &engine {
                    engine.set_track_muted(id, muted);
                }
            }
            Ok(Command::SetTrackSolo { id, solo }) => {
                if let Some(engine) = &engine {
                    engine.set_track_solo(id, solo);
                }
            }
            Ok(Command::SetTrackMix {
                id,
                volume,
                gain,
                pan,
            }) => {
                if let Some(engine) = &engine {
                    engine.set_track_mix(id, volume, gain, pan);
                }
            }
            Ok(Command::SetTrackAutomation { id, lanes }) => {
                if let Some(engine) = &engine {
                    engine.set_track_automation(id, &lanes);
                }
            }
            Ok(Command::SetMasterGain { gain }) => {
                if let Some(engine) = &engine {
                    engine.set_master_gain(gain);
                }
            }
            Ok(Command::SetLimiter { on }) => {
                if let Some(engine) = &engine {
                    engine.set_limiter(on);
                }
            }
            Ok(Command::SetMetronome { on }) => {
                if let Some(engine) = &engine {
                    engine.set_metronome(on);
                }
            }
            Ok(Command::SetMetronomeGain { gain }) => {
                if let Some(engine) = &engine {
                    engine.set_metronome_gain(gain);
                }
            }
            Ok(Command::SetMonitorTrack { id }) => {
                if let Some(engine) = &engine {
                    engine.set_monitor_track(id);
                }
            }
            Ok(Command::SetRecording { id }) => {
                if let Some(engine) = &engine {
                    engine.set_recording(id);
                }
            }
            Ok(Command::SetRecordMute { on }) => {
                if let Some(engine) = &engine {
                    engine.set_record_mute(on);
                }
            }
            Ok(Command::StartCountIn { start, end }) => {
                if let Some(engine) = &engine {
                    engine.start_count_in(Tick(start), Tick(end));
                }
            }
            Ok(Command::CancelCountIn) => {
                if let Some(engine) = &engine {
                    engine.cancel_count_in();
                }
            }
            Ok(Command::Live { mut event }) => {
                if let Some(engine) = &engine {
                    if let LiveEventKind::Audition { .. } = event.kind {
                        // 试听命令单独走 Audition 分支；这里防御旧客户端。
                        event.kind = LiveEventKind::AllSoundOff;
                    }
                    engine.live_sender().send(event);
                }
            }
            Ok(Command::Audition {
                track,
                key,
                velocity,
                frames,
            }) => {
                if let Some(engine) = &engine {
                    let frames = frames.max(1) as f64;
                    let duration = Duration::from_secs_f64(frames / engine.sample_rate() as f64);
                    engine.audition(track, key, velocity, duration);
                }
            }
            Ok(Command::ReleaseLiveNote { track, key }) => {
                if let Some(engine) = &engine {
                    engine.release_live_note(track, key);
                }
            }
            Ok(Command::ReplaceInstrument {
                request,
                track,
                instrument,
                gain,
            }) => {
                let track_name = current_project
                    .as_ref()
                    .and_then(|project| project.track(track))
                    .map(|slot| slot.name.clone());
                let result = match (engine.as_mut(), track_name) {
                    (Some(engine), Some(track_name)) => {
                        // 旧编辑器还在：先把能导出的 state 存下来，再换实例。
                        if let Some(project) = current_project.as_ref() {
                            save_vst3_states(engine, project, &current_state_key);
                        }
                        engine.replace_track_instrument(track, &track_name, &instrument, gain)
                    }
                    (None, _) => Err("音频引擎尚未加载".to_owned()),
                    (_, None) => Err("目标轨道不在音频宿主的工程快照里".to_owned()),
                };
                if result.is_ok()
                    && let Some(project) = current_project.as_mut()
                    && let Some(slot) = project.track_mut(track)
                {
                    slot.instrument = instrument;
                }
                send_event(&writer, &Event::InstrumentResult { request, result })?;
            }
            Ok(Command::SetTrackTimeline { track, events }) => {
                if let Some(engine) = &mut engine
                    && let Err(error) = engine.replace_track_timeline(track, events)
                {
                    eprintln!("[audio-host] 时间线热更新失败：{error}");
                }
            }
            Ok(Command::OpenEditor {
                request,
                track,
                track_name,
            }) => {
                let result = match &mut engine {
                    Some(engine) => engine
                        .open_vst3_editor(track, &track_name)
                        .map_err(|err| err.to_string()),
                    None => Err("音频引擎尚未加载".to_owned()),
                };
                send_event(&writer, &Event::EditorResult { request, result })?;
            }
            Ok(Command::CloseEditors) => {
                if let (Some(engine), Some(project)) = (engine.as_mut(), current_project.as_ref()) {
                    save_vst3_states(engine, project, &current_state_key);
                }
                if let Some(engine) = &mut engine {
                    engine.close_vst3_editors();
                }
            }
            Ok(Command::Shutdown) => {
                if let (Some(engine), Some(project)) = (engine.as_mut(), current_project.as_ref()) {
                    save_vst3_states(engine, project, &current_state_key);
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        // 音频线程交回的旧插件实例必须在控制线程释放（destroy 可能阻塞）。
        if let Some(engine) = &engine {
            engine.collect_retired_sources();
        }

        if last_state_save.elapsed() >= Duration::from_secs(15) {
            if let (Some(engine), Some(project)) = (engine.as_mut(), current_project.as_ref()) {
                save_vst3_states(engine, project, &current_state_key);
            }
            last_state_save = Instant::now();
        }

        if last_status.elapsed() >= STATUS_INTERVAL {
            if let Some(engine) = &engine {
                let track_peaks = (0..engine.track_statuses().len())
                    .map(|index| engine.track_peak(index))
                    .collect();
                let status = Status {
                    position: engine.position(),
                    playing: engine.is_playing(),
                    master_peaks: engine.master_peaks(),
                    track_peaks,
                    active_voices: engine.active_voices(),
                    held_keys: engine.held_keys(),
                    limiter_gain_reduction_db: engine.limiter_gain_reduction_db(),
                    recorded_dropped: engine.recorded_dropped(),
                    live_dropped: engine.take_live_dropped(),
                    recorded: engine.drain_recorded(),
                    statuses: engine.track_statuses().to_vec(),
                    stream_error: engine.take_stream_error(),
                };
                send_event(&writer, &Event::Status(status))?;
            }
            last_status = Instant::now();
        }
    }
    drop(engine);
    // 先让队列里的 ReleaseInstrument 落完，再 join VST3 UI 线程；否则进程退出时
    // Kontakt 的 Qt 对象仍可能在工作线程外被析构。
    motiflow_audio::shutdown_vst3_host();
    Ok(())
}

fn state_file(
    state_key: &str,
    track: &motiflow_core::project::Track,
    plugin_path: &Path,
) -> PathBuf {
    let mut hash = DefaultHasher::new();
    state_key.hash(&mut hash);
    track.id.0.hash(&mut hash);
    plugin_path.hash(&mut hash);
    crate::storage::config_dir()
        .join("vst3-state")
        .join(format!("{:016x}.state", hash.finish()))
}

/// 把每个 VST3 轨的完整 component 状态写到 sidecar。音频宿主被编辑重建或
/// 正常退出前都会调用；崩溃时靠周期保存兜底。
fn save_vst3_states(engine: &mut Engine, project: &Project, state_key: &str) {
    for track in &project.tracks {
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        let Some(result) = engine.save_vst3_state(track.id) else {
            continue;
        };
        match result {
            Ok(bytes) if !bytes.is_empty() => {
                let path = state_file(state_key, track, plugin_path);
                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let temp = path.with_extension("state.tmp");
                if let Err(error) = fs::write(&temp, &bytes).and_then(|_| fs::rename(&temp, &path))
                {
                    eprintln!(
                        "[audio-host] 保存 VST3 状态失败 {}: {error}",
                        path.display()
                    );
                } else {
                    eprintln!(
                        "[audio-host] saved VST3 state {} ({} bytes)",
                        track.name,
                        bytes.len()
                    );
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!("[audio-host] 读取 {} 状态失败: {error}", track.name),
        }
    }
}

fn restore_vst3_states(engine: &mut Engine, project: &Project, state_key: &str) {
    for track in &project.tracks {
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        let path = state_file(state_key, track, plugin_path);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        match engine.restore_vst3_state(track.id, &bytes) {
            Ok(()) => eprintln!(
                "[audio-host] restored VST3 state {} ({} bytes)",
                track.name,
                bytes.len()
            ),
            Err(error) => eprintln!("[audio-host] 恢复 {} 状态失败: {error}", track.name),
        }
    }
}

fn prepare_plugin_working_directory(project: &Project) {
    let Some(plugin) = project
        .tracks
        .iter()
        .find_map(|track| match &track.instrument {
            Instrument::Vst3 { plugin_path } => Some(plugin_path),
            _ => None,
        })
    else {
        return;
    };
    let directory = if plugin.is_file() {
        plugin.parent()
    } else {
        // bundle：x86_64-win 里的模块目录通常就是插件期望的工作目录。
        Some(plugin.as_path())
    };
    let Some(directory) = directory else {
        return;
    };
    // Kontakt 的 createView 里会按相对路径加载平台模块；音频宿主是独立进程，
    // 把它的工作目录和 DLL 搜索路径钉在插件目录，避免主程序从任何目录启动都白屏。
    if let Ok(previous) = std::env::current_dir() {
        let _ = std::env::set_current_dir(directory);
        if let Some(path) = std::env::var_os("PATH") {
            let mut paths = vec![directory.to_path_buf()];
            paths.extend(std::env::split_paths(&path));
            if let Ok(joined) = std::env::join_paths(paths) {
                // SAFETY: 音频宿主进程启动早期、加载引擎之前设置；此后不再并发改 PATH。
                unsafe { std::env::set_var("PATH", joined) };
            }
        }
        eprintln!(
            "[audio-host] plugin cwd: {} (from {})",
            directory.display(),
            previous.display()
        );
    }
}

fn read_commands(stream: TcpStream, commands: mpsc::Sender<Command>) {
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Command>(&line) {
            Ok(command) => {
                let shutdown = matches!(command, Command::Shutdown);
                if commands.send(command).is_err() || shutdown {
                    break;
                }
            }
            Err(err) => eprintln!("[audio-host] 控制命令解析失败：{err}"),
        }
    }
}

fn send_event(stream: &TcpStream, event: &Event) -> Result<(), String> {
    let mut writer = stream;
    serde_json::to_writer(&mut writer, event).map_err(|err| format!("序列化状态失败：{err}"))?;
    writer
        .write_all(b"\n")
        .and_then(|_| writer.flush())
        .map_err(|err| format!("写控制连接失败：{err}"))
}
