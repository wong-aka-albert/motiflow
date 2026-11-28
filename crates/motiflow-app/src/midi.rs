//! 真实 MIDI 输入。
//!
//! MIDI 回调运行在系统 MIDI 线程，**不经过 UI 轮询**：解析出的 Note On/Off
//! 直接写进音频引擎的无锁实时队列，保证按下到发声的延迟只有音频块大小。
//! 同时把一份轻量通知发给 UI，用于键盘按下反馈和状态栏。
//!
//! 连接/断连在 UI 线程；回调线程只做解析和 send，不碰 UI。
//!
//! **扫描只更新设备列表，不建立连接**：启动、手动「重新扫描」和后台热插拔
//! 发现设备都只把名字放进列表，只有用户显式选择设备（[`MidiState::select`]）
//! 才连上并开始接收/转发演奏事件。
//!
//! 热插拔由一条独立的扫描线程盯着：它只在设备列表**真的变了**的时候
//! 请求重绘。所以空闲时 UI 一帧都不用画，CPU 归零，插拔仍然秒级响应。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use midir::{MidiInput, MidiInputConnection};
use motiflow_audio::{LiveEvent, LiveSender};

/// MIDI 事件到达时唤醒 UI。MIDI 线程不能直接碰 UI，只能通过这个回调
/// 请求重绘；否则空闲时没有帧循环，虚拟键盘不会跟着高亮。
type Repaint = Arc<dyn Fn() + Send + Sync>;

/// MIDI 回调可持有的一份“当前引擎发送端”。换引擎时只替换里面那一格，
/// 回调线程不需要重连。
///
/// 除了转发事件，它还数**引擎看不见的彻底失败**：没有 sender（无声卡启动、
/// 引擎重建中）和锁中毒——这两类事件没送到任何地方，UI 必须能说清楚。
///
/// **计数口径是互斥的**：有 sender 时 FIFO 饱和丢掉的事件已经由引擎的
/// `Queue::count_drop` 计数（`Engine::take_live_dropped`），这里绝不再数一遍，
/// 否则同一条事件会被报两次（录满时「丢了几个」直接翻倍）。
#[derive(Clone)]
pub struct LiveRelay {
    slot: Arc<Mutex<Option<LiveSender>>>,
    dropped: Arc<AtomicU64>,
}

impl LiveRelay {
    pub fn new(sender: Option<LiveSender>) -> Self {
        Self {
            slot: Arc::new(Mutex::new(sender)),
            dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn set_sender(&self, sender: Option<LiveSender>) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = sender;
        }
    }

    /// 转一条事件，返回它是否进了实时 FIFO（`false` = 录音里不会有这一条）。
    ///
    /// 只有**引擎队列观察不到**的失败才计进本 relay：没有 sender、锁中毒。
    /// 有 sender 时 FIFO 入队失败由引擎的队列计数负责（`take_live_dropped`），
    /// 这里重复计数就会把同一条事件报两次。全局清音走独立标志，不算丢失。
    fn send(&self, event: LiveEvent) -> bool {
        let Ok(slot) = self.slot.lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        let Some(sender) = slot.as_ref() else {
            // 没有引擎（无声卡启动/引擎重建中）：这一条确实没送到任何地方。
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        // 队列饱和由 `Engine::take_live_dropped()` 数；CC/弯音的最终状态走原子量，
        // 听感上仍然正确，录音是否缺事件同样由队列计数负责。
        sender
            .send_timed(event, Some(std::time::Instant::now()))
            .queued
    }

    /// 取走「MIDI 线程彻底送不出去的事件数」（没有 sender / 锁中毒）并清零。
    ///
    /// 和 `Engine::take_live_dropped()` 互补且**互斥**：引擎侧数的是实时 FIFO
    /// 饱和丢掉的事件（含 CC/弯音，它们的状态送达了但录音会缺），这里只数连
    /// 引擎队列都没进去的彻底失败。两者相加不会把同一条事件数两遍。
    /// 录音开始时先清一次，就不会被非录音期间的旧溢出污染。
    pub fn take_send_failures(&self) -> u64 {
        self.dropped.swap(0, Ordering::AcqRel)
    }
}

/// 给 UI 的轻量反馈，不参与音频路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiMonitor {
    pub key: u8,
    pub velocity: u8,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parsed {
    NoteOn { key: u8, velocity: u8 },
    NoteOff { key: u8 },
    ControlChange { controller: u8, value: u8 },
    PitchBend { value: i16 },
    AllSoundOff,
}

fn parse(message: &[u8]) -> Option<Parsed> {
    let status = *message.first()? & 0xf0;
    let data1 = *message.get(1)?;
    let data2 = *message.get(2)?;
    match status {
        0x90 if data2 > 0 => Some(Parsed::NoteOn {
            key: data1 & 0x7f,
            velocity: data2 & 0x7f,
        }),
        0x80 | 0x90 => Some(Parsed::NoteOff { key: data1 & 0x7f }),
        0xb0 => match data1 & 0x7f {
            120 | 123 => Some(Parsed::AllSoundOff),
            controller => Some(Parsed::ControlChange {
                controller,
                value: data2 & 0x7f,
            }),
        },
        // 14-bit Pitch Bend：LSB 在前、MSB 在后，中心 8192 → 0。
        0xe0 => {
            let raw = (i32::from(data2 & 0x7f) << 7) | i32::from(data1 & 0x7f);
            Some(Parsed::PitchBend {
                value: (raw - 8192) as i16,
            })
        }
        _ => None,
    }
}

/// 请求重绘的间隔上限决定热插拔延迟；2 s 对插线/拔线足够快，
/// 而扫描在后台线程上，不占 UI 线程也不算忙轮询。
const PORT_SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// MIDI 输入管理。设备名是稳定标识；热插拔后端口下标会变，不能按 index 保存。
pub struct MidiState {
    pub devices: Vec<String>,
    pub selected: Option<String>,
    pub error: Option<String>,
    connection: Option<MidiInputConnection<()>>,
    monitor_tx: Sender<MidiMonitor>,
    monitor_rx: Receiver<MidiMonitor>,
    /// 扫描线程推来的新设备列表；只有列表变化时才可能收到东西。
    scan_rx: Receiver<Vec<String>>,
    relay: LiveRelay,
    repaint: Repaint,
}

/// 一份新设备列表该引起的连接动作。
///
/// **故意没有「连接某个设备」这一项**：连接只能由用户显式选择
/// （[`MidiState::select`]）建立。把这条决策提成纯函数，是为了让
/// 「扫描发现设备也不自动连」能在没有 MIDI 硬件的环境里回归。
#[derive(Debug, PartialEq, Eq)]
enum PortAction {
    /// 只更新列表；选择和连接都保持原样。
    Keep,
    /// 显式选中的设备已不在列表里：断开、清空选择并报错。
    SelectedGone(String),
}

/// 只看「显式选中的设备还在不在」：没有选择时永远返回 `Keep`，**不碰连接**。
fn decide_ports(selected: Option<&str>, devices: &[String]) -> PortAction {
    match selected {
        Some(selected) if !devices.iter().any(|device| device == selected) => {
            PortAction::SelectedGone(selected.to_owned())
        }
        _ => PortAction::Keep,
    }
}

impl MidiState {
    pub fn new(relay: LiveRelay, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let (monitor_tx, monitor_rx) = mpsc::channel();
        let repaint: Repaint = Arc::new(repaint);
        let initial = list_ports().unwrap_or_default();
        let scan_rx = spawn_port_watcher(Arc::clone(&repaint), initial.clone());
        let mut state = Self {
            devices: initial,
            selected: None,
            error: None,
            connection: None,
            monitor_tx,
            monitor_rx,
            scan_rx,
            relay,
            repaint,
        };
        // refresh() 只重新枚举设备填列表；不在这里建立连接——
        // 连接只由用户显式选择（select）建立。
        state.refresh();
        state
    }

    /// 立刻重新枚举设备（手点「刷新」时用）。扫描线程每 2 s 也会走同一条路。
    ///
    /// 刷新**只更新列表**：不会因为发现了设备就自动连上/自动选中。
    pub fn refresh(&mut self) {
        match list_ports() {
            Ok(names) => self.apply_ports(names),
            Err(err) => {
                self.error = Some(err);
                self.devices.clear();
                self.disconnect();
            }
        }
    }

    /// 按一份新的设备列表调整状态。选中的设备消失时主动断开，
    /// 避免 UI 误以为还连着。
    ///
    /// 出现新设备时**什么都不做**：连接只走 [`Self::select`]，免得插上键盘
    /// 还没选就出声（回归：启动/热插拔自动连第一个设备）。
    fn apply_ports(&mut self, names: Vec<String>) {
        self.devices = names;
        match decide_ports(self.selected.as_deref(), &self.devices) {
            PortAction::Keep => {}
            PortAction::SelectedGone(selected) => {
                self.disconnect();
                self.selected = None;
                self.error = Some(format!("MIDI 设备已断开：{selected}"));
            }
        }
    }

    /// 用户显式选择设备：**唯一**会建立连接的入口。
    ///
    /// 启动、手动刷新和热插拔扫描都只更新设备列表，不会走到这里。
    /// 选的是同一个且已经连着时直接返回，不做无谓的断连再连。
    pub fn select(&mut self, name: &str) {
        if self.selected.as_deref() == Some(name) && self.connection.is_some() {
            return;
        }
        self.disconnect();
        self.selected = Some(name.to_owned());
        self.connect(name);
    }

    pub fn disconnect(&mut self) {
        // 断连/换设备前先让实时监听轨静音，避免 MIDI 键盘还按着时留下挂音。
        self.relay.send(LiveEvent::all_sound_off(None));
        // close() 等待系统回调退出；在 UI 线程调用，不在音频线程。
        if let Some(connection) = self.connection.take() {
            connection.close();
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    /// 取出这一帧之前到达的所有 MIDI 反馈。
    ///
    /// 不能只保留最后一个：和弦会在一帧内产生多个 Note On，
    /// 只处理最后一个会让其余按键永远不高亮；Note Off 被吞掉还会留下挂音。
    pub fn poll(&mut self) -> Vec<MidiMonitor> {
        // 扫描线程只在设备列表变化时推一份；中间态没有意义，
        // 连着插拔两次也只按最后那份列表更新状态（连接仍然只走显式选择）。
        let mut latest = None;
        while let Ok(names) = self.scan_rx.try_recv() {
            latest = Some(names);
        }
        if let Some(names) = latest {
            self.apply_ports(names);
        }
        drain_monitors(&self.monitor_rx)
    }

    pub fn set_sender(&self, sender: Option<LiveSender>) {
        self.relay.set_sender(sender);
    }

    /// 取走「MIDI 线程彻底送不出去的事件数」并清零。
    ///
    /// 状态栏提示可以把它和 `Engine::take_live_dropped()` 相加：两者互斥
    /// （有 sender 时 FIFO 饱和只由引擎计数，这里只数没有 sender/锁中毒），
    /// 所以相加不会把同一条事件报两次。
    pub fn take_send_failures(&self) -> u64 {
        self.relay.take_send_failures()
    }

    fn connect(&mut self, name: &str) {
        let relay = self.relay.clone();
        let monitor_tx = self.monitor_tx.clone();
        let repaint = self.repaint.clone();
        let result = (|| -> Result<MidiInputConnection<()>, String> {
            let input = MidiInput::new("motiflow-midi")
                .map_err(|err| format!("创建 MIDI 输入失败：{err}"))?;
            let ports = input.ports();
            let port = ports
                .iter()
                .find(|port| input.port_name(port).ok().as_deref() == Some(name))
                .cloned()
                .ok_or_else(|| format!("找不到 MIDI 设备：{name}"))?;
            input
                .connect(
                    &port,
                    "motiflow-in",
                    move |_stamp, message, _| {
                        let Some(parsed) = parse(message) else {
                            return;
                        };
                        match parsed {
                            Parsed::NoteOn { key, velocity } => {
                                relay.send(LiveEvent::note_on(None, key, velocity));
                                let _ = monitor_tx.send(MidiMonitor {
                                    key,
                                    velocity,
                                    on: true,
                                });
                                repaint();
                            }
                            Parsed::NoteOff { key } => {
                                relay.send(LiveEvent::note_off(None, key));
                                let _ = monitor_tx.send(MidiMonitor {
                                    key,
                                    velocity: 0,
                                    on: false,
                                });
                                repaint();
                            }
                            Parsed::ControlChange { controller, value } => {
                                relay.send(LiveEvent::control_change(None, controller, value));
                            }
                            Parsed::PitchBend { value } => {
                                relay.send(LiveEvent::pitch_bend(None, value));
                            }
                            Parsed::AllSoundOff => {
                                relay.send(LiveEvent::all_sound_off(None));
                            }
                        }
                    },
                    (),
                )
                .map_err(|err| format!("连接 MIDI 设备失败：{err}"))
        })();

        match result {
            Ok(connection) => {
                self.connection = Some(connection);
                self.error = None;
            }
            Err(err) => {
                self.connection = None;
                self.error = Some(err);
            }
        }
    }
}

/// 热插拔扫描线程：每 [`PORT_SCAN_INTERVAL`] 枚举一次端口，
/// 只有列表真的变了才推给 UI 并请求重绘。UI 线程因此不必为了轮询
/// 而空转重绘——空闲时一帧都没有。
fn spawn_port_watcher(repaint: Repaint, initial: Vec<String>) -> Receiver<Vec<String>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("midi-ports".to_owned())
        .spawn(move || {
            let mut last = initial;
            loop {
                std::thread::sleep(PORT_SCAN_INTERVAL);
                // 拔插瞬间枚举可能失败，那不算状态变化，下一轮再看。
                let Ok(ports) = list_ports() else {
                    continue;
                };
                if ports == last {
                    continue;
                }
                last = ports.clone();
                // UI 已经关掉（接收端没了）就退出线程。
                if tx.send(ports).is_err() {
                    break;
                }
                repaint();
            }
        });
    if spawned.is_err() {
        // 起不了线程只是没有热插拔自动检测，手动「刷新」照常可用。
    }
    rx
}

fn drain_monitors(rx: &Receiver<MidiMonitor>) -> Vec<MidiMonitor> {
    let mut events = Vec::new();
    while let Ok(monitor) = rx.try_recv() {
        events.push(monitor);
    }
    events
}

fn list_ports() -> Result<Vec<String>, String> {
    let input =
        MidiInput::new("motiflow-midi-scan").map_err(|err| format!("创建 MIDI 输入失败：{err}"))?;
    Ok(input
        .ports()
        .iter()
        .filter_map(|port| input.port_name(port).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_note_on_off_and_velocity_zero() {
        assert_eq!(
            parse(&[0x90, 60, 100]),
            Some(Parsed::NoteOn {
                key: 60,
                velocity: 100
            })
        );
        assert_eq!(parse(&[0x90, 60, 0]), Some(Parsed::NoteOff { key: 60 }));
        assert_eq!(parse(&[0x80, 60, 64]), Some(Parsed::NoteOff { key: 60 }));
        assert_eq!(
            parse(&[0xb0, 64, 127]),
            Some(Parsed::ControlChange {
                controller: 64,
                value: 127
            })
        );
        assert_eq!(parse(&[0xb0, 123, 0]), Some(Parsed::AllSoundOff));
        // 中心、最小、最大：LSB/MSB 组合不能按 7-bit 截断。
        assert_eq!(
            parse(&[0xe0, 0x00, 0x40]),
            Some(Parsed::PitchBend { value: 0 })
        );
        assert_eq!(
            parse(&[0xe0, 0x00, 0x00]),
            Some(Parsed::PitchBend { value: -8192 })
        );
        assert_eq!(
            parse(&[0xe0, 0x7f, 0x7f]),
            Some(Parsed::PitchBend { value: 8191 })
        );
    }

    #[test]
    fn ignores_short_or_non_channel_messages() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x90, 60]), None);
        assert_eq!(parse(&[0xf8]), None);
    }

    #[test]
    fn drains_all_pending_note_events_in_order() {
        let (tx, rx) = mpsc::channel();
        tx.send(MidiMonitor {
            key: 60,
            velocity: 100,
            on: true,
        })
        .unwrap();
        tx.send(MidiMonitor {
            key: 64,
            velocity: 90,
            on: true,
        })
        .unwrap();
        tx.send(MidiMonitor {
            key: 60,
            velocity: 0,
            on: false,
        })
        .unwrap();
        let events = drain_monitors(&rx);
        assert_eq!(events.len(), 3);
        assert_eq!(events[1].key, 64);
        assert!(events[1].on);
        assert!(!events[2].on);
        assert!(drain_monitors(&rx).is_empty());
    }

    /// FIFO 饱和丢掉一条 MIDI 音符：这条事件只算引擎队列的账，relay 不再重复数。
    ///
    /// 两边是**互补且互斥**的口径：引擎数「没进 FIFO」，relay 只数
    /// 「连引擎队列都没进去」（没有 sender / 锁中毒）。
    #[test]
    fn a_note_dropped_by_a_full_fifo_is_counted_only_by_the_engine_queue() {
        let (sender, _receiver) = motiflow_audio::live::channel();
        let relay = LiveRelay::new(Some(sender.clone()));
        // 1024 条塞满 FIFO。
        for index in 0..1024 {
            assert!(relay.send(LiveEvent::note_on(None, (index % 128) as u8, 100)));
        }
        // 第 1025 条进不去：`false` 让调用方知道录音里没有这一条。
        assert!(
            !relay.send(LiveEvent::note_on(None, 60, 100)),
            "满队列的 Note On 必须如实返回 false"
        );
        assert_eq!(
            relay.take_send_failures(),
            0,
            "有 sender 时 FIFO 入队失败只由引擎计数，relay 重复计就会翻倍"
        );
        let engine = sender.take_dropped();
        assert_eq!(engine.note_events, 1);
        assert_eq!(engine.total(), 1, "同一条事件只能被数一次");
        assert!(sender.take_dropped().is_empty(), "take 之后清零");
    }

    /// 没有引擎（无声卡/重建中）时，事件同样算「没送到」——这条引擎看不见。
    #[test]
    fn events_without_an_engine_are_counted() {
        let relay = LiveRelay::new(None);
        assert!(!relay.send(LiveEvent::note_on(None, 60, 100)));
        assert_eq!(relay.take_send_failures(), 1);
        assert_eq!(relay.take_send_failures(), 0, "take 之后清零");
    }

    /// 锁中毒同样是引擎看不见的彻底失败：必须计数，不能无声咽下去。
    #[test]
    fn a_poisoned_relay_lock_is_counted() {
        let relay = LiveRelay::new(None);
        let slot = Arc::clone(&relay.slot);
        let poisoned = std::thread::spawn(move || {
            let _guard = slot.lock().expect("第一次加锁");
            panic!("故意让互斥量中毒");
        });
        assert!(poisoned.join().is_err());

        assert!(!relay.send(LiveEvent::note_on(None, 60, 100)));
        assert_eq!(relay.take_send_failures(), 1);
    }

    /// 回归：启动、手动刷新、热插拔扫描发现设备，都不能自动连接或替用户选中。
    ///
    /// 决策里根本没有「连接」这一项（[`PortAction`] 只有 `Keep` / `SelectedGone`），
    /// `select` 才是唯一调用 `connect` 的地方。直接钉住纯决策，不需要 midir、
    /// 扫描线程或任何真实 MIDI 硬件。
    #[test]
    fn port_scans_never_decide_to_connect() {
        let nord = "Nord Piano 4 MIDI".to_owned();
        assert_eq!(decide_ports(None, &[]), PortAction::Keep, "空列表没有动作");
        assert_eq!(
            decide_ports(None, std::slice::from_ref(&nord)),
            PortAction::Keep,
            "扫描发现一个设备也不能自动连/自动选中"
        );
        assert_eq!(
            decide_ports(None, &[nord.clone(), "MPK mini".to_owned()]),
            PortAction::Keep,
            "热插拔新增设备同样只更新列表"
        );
    }

    /// 显式选中的设备还在列表里：扫描保持选择和连接，不产生断连。
    #[test]
    fn port_scans_keep_an_existing_selection() {
        let nord = "Nord Piano 4 MIDI".to_owned();
        assert_eq!(
            decide_ports(Some(&nord), &[nord.clone(), "MPK mini".to_owned()]),
            PortAction::Keep
        );
    }

    /// 显式选中的设备消失：唯一需要动作的情况，带上设备名让调用方断开并报错。
    #[test]
    fn port_scans_report_a_selected_device_that_vanished() {
        let nord = "Nord Piano 4 MIDI".to_owned();
        assert_eq!(
            decide_ports(Some(&nord), &["MPK mini".to_owned()]),
            PortAction::SelectedGone(nord.clone()),
            "选中设备不在新列表里必须报断开"
        );
        assert_eq!(
            decide_ports(Some(&nord), &[]),
            PortAction::SelectedGone(nord),
            "设备全部拔掉同样要报断开"
        );
    }
}
