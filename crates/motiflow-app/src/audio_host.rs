//! 独立音频宿主进程。
//!
//! 由主程序以 `motiflow.exe --audio-host` 启动。cpal、SFZ 和所有 VST3 都在这里；
//! 插件崩溃只会终止本进程，UI 进程通过 TCP 控制连接感知并重启音频。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use motiflow_audio::ipc::{
    Command, Event, LoadedInfo, PluginStateStatus, StateDirs, StatePreference, StateTarget, Status,
    TrackStateReport,
};
use motiflow_audio::state_store::StateStore;
use motiflow_audio::{Engine, LiveEventKind};
use motiflow_core::project::{Instrument, Project, TrackId};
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
    let mut state_dirs = StateDirs::default();
    let mut last_status = Instant::now() - STATUS_INTERVAL;
    let mut last_plugin_check = Instant::now();
    loop {
        match commands_rx.recv_timeout(Duration::from_millis(5)) {
            Ok(Command::Load {
                generation,
                project,
                options,
                gains,
                state_dirs: next_dirs,
                state_preference,
                state_txn,
            }) => {
                drop(engine.take());
                prepare_plugin_working_directory(&project);
                let loaded =
                    motiflow_workspace::audio_controller::open_engine(&project, &options, &gains);
                match loaded {
                    Ok(new_engine) => {
                        let mut new_engine = new_engine;
                        state_dirs = next_dirs;
                        let reports = restore_vst3_states(
                            &mut new_engine,
                            &project,
                            &state_dirs,
                            state_preference,
                            state_txn.as_deref(),
                        );
                        // 加载/恢复过程中插件可能调 restartComponent/setDirty；
                        // 这不是用户编辑，不能把刚打开工程标脏。
                        clear_plugin_edited();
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
                        send_event(
                            &writer,
                            &Event::Loaded {
                                generation,
                                result: Ok(info),
                            },
                        )?;
                        if !reports.is_empty() {
                            send_event(
                                &writer,
                                &Event::StateReport {
                                    request: 0,
                                    target: StateTarget::Committed,
                                    reports,
                                },
                            )?;
                        }
                    }
                    Err(error) => {
                        current_project = None;
                        state_dirs = StateDirs::default();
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
            Ok(Command::ReconfigureSampleRate {
                project,
                options,
                gains: _,
            }) => {
                let Some(current) = engine.as_mut() else {
                    send_event(
                        &writer,
                        &Event::Loaded {
                            generation: 0,
                            result: Err("音频引擎还没加载".to_owned()),
                        },
                    )?;
                    continue;
                };
                match current.reconfigure_sample_rate(&project, &options) {
                    Ok(()) => {
                        clear_plugin_edited();
                        current_project = Some(*project);
                        let info = LoadedInfo {
                            sample_rate: current.sample_rate(),
                            channels: current.channels(),
                            device_name: current.device_name().to_owned(),
                            statuses: current.track_statuses().to_vec(),
                        };
                        send_event(
                            &writer,
                            &Event::Loaded {
                                generation: 0,
                                result: Ok(info),
                            },
                        )?;
                    }
                    Err(error) => {
                        // Engine 可能已经没有输出流；交给 UI 侧整引擎重建。
                        engine = None;
                        current_project = None;
                        send_event(
                            &writer,
                            &Event::Loaded {
                                generation: 0,
                                result: Err(format!("换采样率失败：{error}")),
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
                // 新插件自己的状态在读盘阶段准备好，交给 `replace_track_instrument`
                // 在实例进音频图之前恢复；换完之后再 setState 会和 process 抢状态。
                let track_uid = current_project
                    .as_ref()
                    .and_then(|project| project.track(track))
                    .map(|slot| slot.uid)
                    .unwrap_or(0);
                let state = match &instrument {
                    Instrument::Vst3 { .. } => read_instrument_state(
                        &state_dirs,
                        track,
                        track_uid,
                        &instrument,
                        StatePreference::Latest,
                        None,
                    )
                    .unwrap_or_else(|error| {
                        eprintln!("[audio-host] 换源读取状态失败: {error}");
                        None
                    }),
                    _ => None,
                };
                let result = match (engine.as_mut(), track_name) {
                    (Some(engine), Some(track_name)) => engine.replace_track_instrument(
                        track,
                        &track_name,
                        &instrument,
                        gain,
                        state.as_deref(),
                    ),
                    (None, _) => Err("音频引擎尚未加载".to_owned()),
                    (_, None) => Err("目标轨道不在音频宿主的工程快照里".to_owned()),
                };
                if result.is_ok() {
                    // 换源时插件自己可能 setDirty；这不是用户改参数。
                    clear_plugin_edited();
                    if let Some(project) = current_project.as_mut()
                        && let Some(slot) = project.track_mut(track)
                    {
                        slot.instrument = instrument;
                    }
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
            Ok(Command::SyncProject {
                request,
                project,
                gains,
                project_dir,
            }) => {
                let next = *project;
                let result = match engine.as_mut() {
                    Some(engine) => engine
                        .sync_project(&next, &gains, project_dir.as_deref(), Some(&state_dirs))
                        .map_err(|error| format!("结构热同步失败：{error}")),
                    None => Err("音频引擎尚未加载".to_owned()),
                };
                if result.is_ok() {
                    clear_plugin_edited();
                    current_project = Some(next);
                }
                send_event(&writer, &Event::SyncApplied { request, result })?;
            }
            Ok(Command::SetStateDirs { dirs }) => {
                state_dirs = dirs;
            }
            Ok(Command::SaveVst3States {
                request,
                target,
                txn,
                dirs,
            }) => {
                let save_dirs = dirs.as_ref().unwrap_or(&state_dirs);
                // 显式保存先写 staging，等工程 JSON 落盘后由 Commit 提升。
                let staged = target == StateTarget::Committed;
                let reports = match (engine.as_mut(), current_project.as_ref()) {
                    (Some(engine), Some(project)) => {
                        save_vst3_states(engine, project, save_dirs, target, Some(&txn), staged)
                    }
                    _ => Vec::new(),
                };
                send_event(
                    &writer,
                    &Event::StateReport {
                        request,
                        target,
                        reports,
                    },
                )?;
            }
            Ok(Command::CommitVst3States { txn, dirs }) => {
                let commit_dirs = dirs.as_ref().unwrap_or(&state_dirs);
                let lock = motiflow_audio::state_store::StateLock::acquire(
                    &commit_dirs.committed,
                    std::time::Duration::from_secs(2),
                );
                match lock {
                    Err(error) => {
                        eprintln!("[audio-host] 提交插件状态拿不到锁（txn {txn}）：{error}");
                    }
                    Ok(_lock) => {
                        match motiflow_audio::state_store::promote_staged(
                            &commit_dirs.committed,
                            &txn,
                        ) {
                            Ok(true) => {
                                // JSON 已经落盘、committed 也提升了；这时清
                                // autosave 才是安全的。之前有任何 Empty/Error，
                                // staged 不会提升，autosave 继续保留。
                                let store = StateStore::open(&commit_dirs.committed);
                                let _ = store.prune_orphan_files();
                                let _ = motiflow_audio::state_store::cleanup_staged(
                                    &commit_dirs.committed,
                                    None,
                                    std::time::Duration::from_secs(7 * 24 * 3600),
                                );
                                let _ = fs::remove_dir_all(&commit_dirs.autosave);
                            }
                            Ok(false) => {
                                // 没提升通常意味着这次保存有 Empty/Error，
                                // staged manifest 不完整；报告已经让 UI 标脏。
                                eprintln!("[audio-host] 插件状态暂存未提升（txn {txn}）");
                            }
                            Err(error) => {
                                eprintln!("[audio-host] 提升插件状态失败（txn {txn}）：{error}");
                            }
                        }
                    }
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
                if result.is_ok() {
                    // 创建原生 view 时插件可能顺手 setDirty；窗口刚打开不算改参数。
                    clear_plugin_edited();
                }
                send_event(&writer, &Event::EditorResult { request, result })?;
            }
            Ok(Command::CloseEditors) => {
                if let Some(engine) = &mut engine {
                    engine.close_vst3_editors();
                }
            }
            Ok(Command::Shutdown) => {
                // 关程序不是保存：不写 autosave，避免把用户没确认的音色
                // 悄悄留在磁盘上。工程保存只走 Ctrl+S 的 committed 两阶段提交。
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        // 音频线程交回的旧插件实例必须在控制线程释放（destroy 可能阻塞）。
        if let Some(engine) = &engine {
            engine.collect_retired_sources();
        }

        // 插件 GUI 改参数/音色：合并成一条通知，别每 5 ms 发一次。
        if last_plugin_check.elapsed() >= Duration::from_millis(250) {
            if take_plugin_edited() {
                send_event(&writer, &Event::PluginEdited)?;
            }
            last_plugin_check = Instant::now();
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
    // 宿主进程即将退出，state 已经在 Shutdown 分支写完。不要把 Kontakt 拖进
    // 析构：它卸载采样时会对未锁定页调 VirtualUnlock，刷 errno 158；这不是
    // 我们的 state/音频错误，但也没必要在进程收尾时触发。直接退出，内存由
    // 操作系统回收。
    std::mem::forget(engine.take());
    std::process::exit(0);
}

/// 取走「插件 GUI 改过状态」标志。没有 vst3 feature 时恒为 false。
fn take_plugin_edited() -> bool {
    #[cfg(feature = "vst3")]
    {
        motiflow_audio::take_plugin_edited()
    }
    #[cfg(not(feature = "vst3"))]
    {
        false
    }
}

/// 清掉插件在加载/恢复/换源过程中自己触发的 dirty 标记。
fn clear_plugin_edited() {
    let _ = take_plugin_edited();
}

/// 抓取并写盘。`target` 决定写 committed 还是 autosave：
/// 周期保存/退出永远是 autosave，只有用户显式保存才写 committed。
fn save_vst3_states(
    engine: &mut Engine,
    project: &Project,
    dirs: &StateDirs,
    target: StateTarget,
    txn: Option<&str>,
    staged: bool,
) -> Vec<TrackStateReport> {
    let dir = target.dir(dirs);
    if dir.as_os_str().is_empty() {
        return Vec::new();
    }
    // 两个实例同时写同一个工程时，后写的 manifest 会覆盖先写的。拿不到锁
    // 就明确报错，不假装保存成功。
    let _lock = match motiflow_audio::state_store::StateLock::acquire(
        dir,
        std::time::Duration::from_secs(2),
    ) {
        Ok(lock) => lock,
        Err(error) => {
            return project
                .tracks
                .iter()
                .filter(|track| matches!(track.instrument, Instrument::Vst3 { .. }))
                .map(|track| TrackStateReport {
                    track: track.id,
                    track_uid: track.uid,
                    name: track.name.clone(),
                    status: PluginStateStatus::Error(error.clone()),
                })
                .collect();
        }
    };
    let txn = txn
        .map(str::to_owned)
        .unwrap_or_else(motiflow_audio::ipc::new_state_txn);
    let staged = staged && !txn.is_empty();
    let mut store = if staged {
        let mut staged = StateStore::open_staged(dir, &txn);
        // 没写成功的轨保留上一份 committed state；不能因为这次是暂存就把
        // 整个 index 清空。
        staged.seed_manifest(StateStore::open(dir).manifest().clone());
        staged
    } else {
        StateStore::open(dir)
    };
    store.begin(txn);
    let mut reports = Vec::new();
    let mut failed = false;
    for track in &project.tracks {
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        let status = match engine.save_vst3_state(track.id) {
            None => PluginStateStatus::NotApplicable,
            Some(Err(error)) => {
                eprintln!("[audio-host] 读取 {} 状态失败: {error}", track.name);
                PluginStateStatus::Error(error)
            }
            Some(Ok(bytes)) if bytes.is_empty() => {
                // 插件返回 0 字节：绝不能拿空内容覆盖已有文件。保留上次成功
                // 保存的状态，并在报告里明确写 Empty，由 UI 提示「重开需重选音色」。
                PluginStateStatus::Empty
            }
            Some(Ok(bytes)) => match store.write(track.uid, track.id.0, plugin_path, &bytes) {
                Ok(written) => {
                    eprintln!(
                        "[audio-host] saved VST3 state {} ({written} bytes) → {}",
                        track.name,
                        dir.display()
                    );
                    PluginStateStatus::Saved { bytes: written }
                }
                Err(error) => PluginStateStatus::Error(format!("写 state 失败：{error}")),
            },
        };
        if matches!(status, PluginStateStatus::Error(_)) {
            failed = true;
        }
        reports.push(TrackStateReport {
            track: track.id,
            track_uid: track.uid,
            name: track.name.clone(),
            status,
        });
    }
    // 全部轨都处理完且没有失败才标记 complete；中途失败/超时留下 false，
    // 下次打开会拒绝把半份 state 当成完整快照。
    if !failed && let Err(error) = store.finish() {
        eprintln!("[audio-host] 写 state manifest 完成标记失败：{error}");
    }
    // 暂存保存的文件还没被 committed manifest 引用，不能在 Commit 前删。
    if !staged && let Err(error) = store.prune_orphan_files() {
        eprintln!("[audio-host] 清理旧 state 文件失败：{error}");
    }
    reports
}

/// `Load` 后恢复：按 [`StatePreference`] 决定先读 committed 还是 autosave。
fn restore_vst3_states(
    engine: &mut Engine,
    project: &Project,
    dirs: &StateDirs,
    preference: StatePreference,
    expected_txn: Option<&str>,
) -> Vec<TrackStateReport> {
    if preference == StatePreference::Skip {
        return project
            .tracks
            .iter()
            .filter(|track| matches!(track.instrument, Instrument::Vst3 { .. }))
            .map(|track| TrackStateReport {
                track: track.id,
                track_uid: track.uid,
                name: track.name.clone(),
                status: PluginStateStatus::Skipped,
            })
            .collect();
    }
    // 两阶段提交的恢复：工程 JSON 已经带 txn，但宿主在 Commit 前崩了。
    // 只要 staging/<txn>.json 完整，就把它提升成 committed 再读。
    if preference == StatePreference::Committed
        && let Some(txn) = expected_txn
    {
        let current = StateStore::open(&dirs.committed);
        let already_committed = current.manifest().complete && current.manifest().txn == txn;
        if !already_committed
            && let Err(error) = motiflow_audio::state_store::promote_staged(&dirs.committed, txn)
        {
            eprintln!("[audio-host] 提升暂存 state 失败（txn {txn}）：{error}");
        }
        // 当前 txn 之外、超过 7 天的暂存文件是放弃/崩溃的保存，清掉。
        let _ = motiflow_audio::state_store::cleanup_staged(
            &dirs.committed,
            Some(txn),
            std::time::Duration::from_secs(7 * 24 * 3600),
        );
        // 没被最终 manifest 引用的内容文件（放弃的暂存保存）也顺手收掉。
        let store = StateStore::open(&dirs.committed);
        let _ = store.prune_orphan_files();
    }
    let mut reports = Vec::new();
    let mut pending: Vec<(TrackId, Vec<u8>)> = Vec::new();
    for track in &project.tracks {
        if !matches!(track.instrument, Instrument::Vst3 { .. }) {
            continue;
        }
        match read_instrument_state(
            dirs,
            track.id,
            track.uid,
            &track.instrument,
            preference,
            expected_txn,
        ) {
            Ok(Some(bytes)) => pending.push((track.id, bytes)),
            Ok(None) => reports.push(TrackStateReport {
                track: track.id,
                track_uid: track.uid,
                name: track.name.clone(),
                status: PluginStateStatus::Empty,
            }),
            Err(error) => {
                eprintln!("[audio-host] 读取 {} 状态失败: {error}", track.name);
                reports.push(TrackStateReport {
                    track: track.id,
                    track_uid: track.uid,
                    name: track.name.clone(),
                    status: PluginStateStatus::Quarantined(error),
                });
            }
        }
    }
    // 一次性交接 Renderer，逐轨 setState 期间回调不跑 process()。
    let results = engine.restore_vst3_states_batch(&pending);
    for ((id, bytes), result) in pending.iter().zip(results) {
        let name = project
            .track(*id)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        let status = match result {
            Ok(()) => {
                eprintln!(
                    "[audio-host] restored VST3 state {name} ({} bytes)",
                    bytes.len()
                );
                PluginStateStatus::Restored {
                    bytes: bytes.len() as u64,
                }
            }
            Err(error) => {
                eprintln!("[audio-host] 恢复 {name} 状态失败: {error}");
                // 插件拒绝恢复的 state 不能再在下次打开时重试；移进 quarantine。
                let track = project.track(*id);
                if let Some(track) = track
                    && quarantine_state(dirs, track.id, track.uid, &track.instrument, preference)
                {
                    PluginStateStatus::Quarantined(error)
                } else {
                    PluginStateStatus::Error(error)
                }
            }
        };
        reports.push(TrackStateReport {
            track: *id,
            track_uid: project.track(*id).map_or(0, |track| track.uid),
            name,
            status,
        });
    }
    // 新建/从未保存过插件状态的工程不要弹一句「0 轨已恢复」；只有确实存在
    // 状态文件（或有恢复错误/隔离）时才把结果交给 UI。
    let worth_showing = reports.iter().any(|report| {
        matches!(
            report.status,
            PluginStateStatus::Restored { .. }
                | PluginStateStatus::Error(_)
                | PluginStateStatus::Quarantined(_)
                | PluginStateStatus::Skipped
        )
    });
    if worth_showing { reports } else { Vec::new() }
}

/// 一条轨的存档字节：按偏好顺序找第一份能通过 sha 校验的文件。
///
/// 坏文件就地隔离，然后继续试另一份目录（autosave 坏了还有 committed）。
fn read_instrument_state(
    dirs: &StateDirs,
    track_id: TrackId,
    track_uid: u64,
    instrument: &Instrument,
    preference: StatePreference,
    expected_txn: Option<&str>,
) -> Result<Option<Vec<u8>>, String> {
    let Instrument::Vst3 { plugin_path } = instrument else {
        return Ok(None);
    };
    let mut last_error = None;
    for dir in preference.candidates(dirs) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let mut store = StateStore::open(dir);
        // 只有 committed 是「工程保存的那一份」；autosave/设备恢复不校验 txn。
        if preference == StatePreference::Committed
            && *dir == dirs.committed
            && store.entry(track_uid).is_some()
        {
            if !store.manifest().complete {
                return Err("上一次插件状态没有保存完整，已跳过".to_owned());
            }
            if let Some(expected) = expected_txn
                && !store.manifest().txn.is_empty()
                && store.manifest().txn != expected
            {
                return Err(format!(
                    "插件状态和工程保存不是同一次（state {}，工程 {expected}）",
                    store.manifest().txn
                ));
            }
        }
        match store.read(track_uid, plugin_path) {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => {
                if let Ok(Some(bytes)) = store.migrate_legacy(track_uid, track_id.0, plugin_path) {
                    return Ok(Some(bytes));
                }
            }
            Err(error) => {
                eprintln!(
                    "[audio-host] 轨道 {track_id:?} 状态校验失败（{}）：{error}",
                    dir.display()
                );
                store.quarantine(track_uid, track_id.0, plugin_path);
                last_error = Some(error);
            }
        }
    }
    match last_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// 把该轨所有候选目录里的状态移进 quarantine；返回是否真的移了文件。
fn quarantine_state(
    dirs: &StateDirs,
    track_id: TrackId,
    track_uid: u64,
    instrument: &Instrument,
    preference: StatePreference,
) -> bool {
    let Instrument::Vst3 { plugin_path } = instrument else {
        return false;
    };
    let mut moved = false;
    for dir in preference.candidates(dirs) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let mut store = StateStore::open(dir);
        moved |= store.quarantine(track_uid, track_id.0, plugin_path);
    }
    moved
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("motiflow-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn committed_state_with_a_different_txn_is_rejected() {
        let committed = temp("txn-committed");
        let autosave = committed.join("autosave");
        let dirs = StateDirs {
            committed: committed.clone(),
            autosave,
        };
        let plugin = PathBuf::from("C:/Plugins/Test.vst3");
        let instrument = Instrument::Vst3 {
            plugin_path: plugin.clone(),
        };
        let mut store = StateStore::open(&committed);
        store.begin("txn-a");
        store.write(1, 1, &plugin, b"state-bytes").unwrap();
        store.finish().unwrap();

        let mismatch = read_instrument_state(
            &dirs,
            TrackId(1),
            1,
            &instrument,
            StatePreference::Committed,
            Some("txn-b"),
        );
        assert!(mismatch.is_err(), "txn 对不上必须拒绝，不能静默恢复旧状态");

        let matched = read_instrument_state(
            &dirs,
            TrackId(1),
            1,
            &instrument,
            StatePreference::Committed,
            Some("txn-a"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(matched, b"state-bytes");

        // 设备切换/崩溃恢复读 latest，不校验工程 txn。
        let latest = read_instrument_state(
            &dirs,
            TrackId(1),
            1,
            &instrument,
            StatePreference::Latest,
            Some("txn-b"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(latest, b"state-bytes");

        let _ = std::fs::remove_dir_all(&committed);
    }
}
