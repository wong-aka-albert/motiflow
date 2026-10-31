//! 真实 MIDI 输入。
//!
//! MIDI 回调运行在系统 MIDI 线程，**不经过 UI 轮询**：解析出的 Note On/Off
//! 直接写进音频引擎的无锁实时队列，保证按下到发声的延迟只有音频块大小。
//! 同时把一份轻量通知发给 UI，用于键盘按下反馈和状态栏。
//!
//! 设备枚举/连接/断连都在 UI 线程；回调线程只做解析和 send，不碰 UI。

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arranger_audio::{LiveEvent, LiveSender};
use midir::{MidiInput, MidiInputConnection};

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

/// MIDI 输入管理。设备名是稳定标识；热插拔后端口下标会变，不能按 index 保存。
pub struct MidiState {
    pub devices: Vec<String>,
    pub selected: Option<String>,
    pub error: Option<String>,
    connection: Option<MidiInputConnection<()>>,
    monitor_tx: Sender<MidiMonitor>,
    monitor_rx: Receiver<MidiMonitor>,
    relay: LiveRelay,
    repaint: Repaint,
    last_scan: Instant,
}

impl MidiState {
    pub fn new(relay: LiveRelay, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let (monitor_tx, monitor_rx) = mpsc::channel();
        let mut state = Self {
            devices: Vec::new(),
            selected: None,
            error: None,
            connection: None,
            monitor_tx,
            monitor_rx,
            relay,
            repaint: Arc::new(repaint),
            last_scan: Instant::now(),
        };
        // refresh() 会枚举设备；只有一个输入设备时自动连上，
        // 省得用户每次开工程都要点一下。
        state.refresh();
        state
    }

    /// 重新枚举设备。选中的设备消失时主动断开，避免 UI 误以为还连着。
    pub fn refresh(&mut self) {
        self.last_scan = Instant::now();
        let names = match list_ports() {
            Ok(names) => names,
            Err(err) => {
                self.error = Some(err);
                self.devices.clear();
                self.disconnect();
                return;
            }
        };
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
        if self.last_scan.elapsed() >= Duration::from_secs(2) {
            self.refresh();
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
            let input = MidiInput::new("arranger-midi")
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
                    "arranger-in",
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

fn drain_monitors(rx: &Receiver<MidiMonitor>) -> Vec<MidiMonitor> {
    let mut events = Vec::new();
    while let Ok(monitor) = rx.try_recv() {
        events.push(monitor);
    }
    events
}

fn list_ports() -> Result<Vec<String>, String> {
    let input =
        MidiInput::new("arranger-midi-scan").map_err(|err| format!("创建 MIDI 输入失败：{err}"))?;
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
