//! 真实 MIDI 输入。
//!
//! MIDI 回调运行在系统 MIDI 线程，**不经过 UI 轮询**：解析出的 Note On/Off
//! 直接写进音频引擎的无锁实时队列，保证按下到发声的延迟只有音频块大小。
//! 同时把一份轻量通知发给 UI，用于键盘按下反馈和状态栏。
//!
//! 连接/断连在 UI 线程；回调线程只做解析和 send，不碰 UI。
//!
//! 热插拔由一条独立的扫描线程盯着：它只在设备列表**真的变了**的时候
//! 请求重绘。所以空闲时 UI 一帧都不用画，CPU 归零，插拔仍然秒级响应。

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
#[derive(Clone)]
pub struct LiveRelay {
    slot: Arc<Mutex<Option<LiveSender>>>,
}

impl LiveRelay {
    pub fn new(sender: Option<LiveSender>) -> Self {
        Self {
            slot: Arc::new(Mutex::new(sender)),
        }
    }

    pub fn set_sender(&self, sender: Option<LiveSender>) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = sender;
        }
    }

    fn send(&self, event: LiveEvent) {
        if let Ok(slot) = self.slot.lock()
            && let Some(sender) = slot.as_ref()
        {
            sender.send(event);
        }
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
        // refresh() 会重新枚举并自动连上唯一的输入设备，
        // 省得用户每次开工程都要点一下。
        state.refresh();
        state
    }

    /// 立刻重新枚举设备（手点「刷新」时用）。扫描线程每 2 s 也会走同一条路。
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

    /// 按一份新的设备列表调整连接。选中的设备消失时主动断开，
    /// 避免 UI 误以为还连着；出现新设备时自动接上第一个。
    fn apply_ports(&mut self, names: Vec<String>) {
        self.devices = names;
        if let Some(selected) = self.selected.clone() {
            if !self.devices.iter().any(|name| name == &selected) {
                self.disconnect();
                self.selected = None;
                self.error = Some(format!("MIDI 设备已断开：{selected}"));
            }
        } else if self.connection.is_none()
            && let Some(first) = self.devices.first().cloned()
        {
            // 热插拔后自动连接新出现的第一个设备。
            self.connect(&first);
        }
    }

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
        // 连着插拔两次也只按最后那份列表重连。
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
}
