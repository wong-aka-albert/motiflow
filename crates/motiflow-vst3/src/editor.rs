//! VST3 原生编辑器与专用宿主 UI 线程。
//!
//! Kontakt 这类插件要求 component/controller 初始化与 `IPlugView` 创建处于同一个
//! UI 线程语境。这里用一个进程内长期存在的 VST3 UI 线程完成加载、开窗和消息泵；
//! 调用方（通常是音频 worker）只同步等待加载结果，Motiflow 主 UI 线程不阻塞。

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use vst3::Steinberg::Vst::{IComponent, IComponentTrait, IEditController, IEditControllerTrait};
use vst3::Steinberg::{
    FIDString, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewTrait, ViewRect, kResultOk, tresult,
};
use vst3::{Class, ComPtr, ComWrapper};

use crate::host::HostContext;
use crate::instrument::{PluginModule, Vst3Error, Vst3Instrument};
use crate::stream::MemoryStream;

fn err(message: impl Into<String>) -> Vst3Error {
    Vst3Error(message.into())
}

/// 插件 GUI/状态调用不能无限等：Kontakt 卡住一个 getState，宿主控制线程
/// 就再也不能处理保存/关闭。超时返回错误，由宿主把该轨标成离线/隔离。
const UI_TIMEOUT: Duration = Duration::from_secs(10);
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
const STATE_TIMEOUT: Duration = Duration::from_secs(10);
const SET_STATE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Vst3EditorStatus {
    Closed,
    Opening,
    Open,
    Failed(String),
}

/// 引擎持有的编辑器句柄。真正的 controller/view 留在 VST3 UI 线程。
pub struct Vst3Editor {
    id: u64,
    name: String,
    commands: Sender<HostCommand>,
    status: Vst3EditorStatus,
    closed: bool,
}

impl Vst3Editor {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn status(&self) -> Vst3EditorStatus {
        self.status.clone()
    }

    /// 让 VST3 UI 线程显示窗口；重复点击只重新显示原窗口。
    pub fn open(&mut self) -> Result<(), Vst3Error> {
        self.open_with_title(None)
    }

    /// 显示窗口，并把标题改成宿主给的轨道名。同一个插件挂在多条轨上时，
    /// 原生窗口默认都叫插件名，用户无法从任务栏/标题栏分辨实例。
    pub fn open_with_title(&mut self, title: Option<&str>) -> Result<(), Vst3Error> {
        if self.closed {
            return Err(err("VST3 编辑器已关闭"));
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.commands
            .send(HostCommand::Open {
                id: self.id,
                title: title.map(str::to_owned),
                reply: reply_tx,
            })
            .map_err(|_| err("VST3 UI 线程已退出"))?;
        match reply_rx.recv_timeout(UI_TIMEOUT) {
            Ok(Ok(())) => {
                self.status = Vst3EditorStatus::Open;
                Ok(())
            }
            Ok(Err(error)) => {
                self.status = Vst3EditorStatus::Failed(error.clone());
                Err(err(error))
            }
            Err(RecvTimeoutError::Timeout) => Err(err("打开 VST3 窗口超时（插件无响应）")),
            Err(RecvTimeoutError::Disconnected) => Err(err("VST3 UI 线程没有返回打开结果")),
        }
    }

    /// 只关原生窗口，保留 component/controller 和句柄。
    ///
    /// 删轨/换源时实例要留到 undo 之后再销毁；直接 `close()` 会把 VST3 UI
    /// 线程里的 NativeEditor 也删掉，撤销回来只能重新加载。
    pub fn hide(&mut self) {
        if self.closed {
            return;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        if self
            .commands
            .send(HostCommand::Hide {
                id: self.id,
                reply: reply_tx,
            })
            .is_ok()
        {
            let _ = reply_rx.recv_timeout(UI_TIMEOUT);
        }
        self.status = Vst3EditorStatus::Closed;
    }

    /// 关闭原生窗口并释放 view；可重复调用。
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.status = Vst3EditorStatus::Closed;
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        if self
            .commands
            .send(HostCommand::Close {
                id: self.id,
                reply: reply_tx,
            })
            .is_ok()
        {
            let _ = reply_rx.recv_timeout(UI_TIMEOUT);
        }
    }

    /// 在 VST3 UI 线程读取 component 的完整状态（Kontakt 的已加载音色在这里）。
    pub fn state(&self) -> Result<Vec<u8>, Vst3Error> {
        if self.closed {
            return Err(err("VST3 编辑器已关闭"));
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.commands
            .send(HostCommand::GetState {
                id: self.id,
                reply: reply_tx,
            })
            .map_err(|_| err("VST3 UI 线程已退出"))?;
        match reply_rx.recv_timeout(STATE_TIMEOUT) {
            Ok(result) => result.map_err(err),
            Err(RecvTimeoutError::Timeout) => Err(err("读取 VST3 状态超时（插件无响应）")),
            Err(RecvTimeoutError::Disconnected) => Err(err("VST3 UI 线程没有返回状态")),
        }
    }

    /// 在 VST3 UI 线程把完整状态写回 component/controller。
    pub fn set_state(&self, bytes: &[u8]) -> Result<(), Vst3Error> {
        if self.closed {
            return Err(err("VST3 编辑器已关闭"));
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.commands
            .send(HostCommand::SetState {
                id: self.id,
                bytes: bytes.to_vec(),
                reply: reply_tx,
            })
            .map_err(|_| err("VST3 UI 线程已退出"))?;
        match reply_rx.recv_timeout(SET_STATE_TIMEOUT) {
            Ok(result) => result.map_err(err),
            Err(RecvTimeoutError::Timeout) => Err(err("恢复 VST3 状态超时（插件无响应）")),
            Err(RecvTimeoutError::Disconnected) => Err(err("VST3 UI 线程没有返回状态恢复结果")),
        }
    }
}

impl Drop for Vst3Editor {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) struct EditorParts {
    pub name: String,
    pub component: ComPtr<IComponent>,
    pub controller: ComPtr<IEditController>,
    pub host: ComWrapper<HostContext>,
    pub module: Arc<PluginModule>,
    /// 与 `Vst3Instrument` 共享的插件身份，用于 state 信封校验。
    pub identity: crate::state::StateIdentity,
}

enum HostCommand {
    Load {
        path: std::path::PathBuf,
        sample_rate: u32,
        max_block: usize,
        reply: SyncSender<Result<(Vst3Instrument, Vst3Editor), String>>,
    },
    CreateEditor {
        parts: EditorParts,
        reply: SyncSender<Result<Vst3Editor, String>>,
    },
    GetState {
        id: u64,
        reply: SyncSender<Result<Vec<u8>, String>>,
    },
    SetState {
        id: u64,
        bytes: Vec<u8>,
        reply: SyncSender<Result<(), String>>,
    },
    Open {
        id: u64,
        /// 带轨道名的窗口标题；`None` 用插件名。
        title: Option<String>,
        reply: SyncSender<Result<(), String>>,
    },
    /// 把已经不再被音频线程使用的实例送回创建它的 VST3 UI 线程销毁。
    /// Kontakt 的 controller 带 Qt 定时器，在别的线程 drop 会报
    /// “Timers cannot be stopped from another thread”。
    ReleaseInstrument(Box<Vst3Instrument>),
    Close {
        id: u64,
        reply: SyncSender<()>,
    },
    /// 只关窗口，不销毁 NativeEditor（保留池用）。
    Hide {
        id: u64,
        reply: SyncSender<()>,
    },
    Shutdown {
        reply: SyncSender<()>,
    },
}

fn host_commands() -> &'static Sender<HostCommand> {
    static HOST: OnceLock<Sender<HostCommand>> = OnceLock::new();
    HOST.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let thread_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("motiflow-vst3-ui".to_owned())
            .spawn(move || run_host(rx, thread_tx));
        if let Ok(join) = spawned {
            let _ = HOST_JOIN.set(Mutex::new(Some(join)));
        }
        tx
    })
}

static HOST_JOIN: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();

/// 进程退出前显式停掉 VST3 UI 线程，避免 `ExitDll` 之后仍在泵插件消息。
/// 必须在所有编辑器 close、实例销毁之后调用。
pub fn shutdown_host() {
    let sender = host_commands();
    let (reply_tx, reply_rx) = mpsc::sync_channel(0);
    if sender
        .send(HostCommand::Shutdown { reply: reply_tx })
        .is_ok()
    {
        let _ = reply_rx.recv_timeout(Duration::from_secs(5));
    }
    let Some(join) = HOST_JOIN.get() else {
        return;
    };
    let handle = join.lock().ok().and_then(|mut slot| slot.take());
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

/// 在 VST3 UI 线程加载插件，并立即准备好同一个实例的原生编辑器句柄。
/// 在创建实例的 VST3 UI 线程上销毁实例。
///
/// 音频线程/宿主控制线程不能直接 drop `Vst3Instrument`：Kontakt 的
/// controller 持有 Qt 定时器，跨线程析构会输出
/// “QObject::~QObject: Timers cannot be stopped from another thread”。
/// 如果 VST3 UI 线程已经退出，只能退回当前线程销毁。
pub fn release_instrument(instrument: Vst3Instrument) {
    let sender = host_commands();
    if sender
        .send(HostCommand::ReleaseInstrument(Box::new(instrument)))
        .is_err()
    {
        // 宿主 UI 线程已退出：进程也正在收尾，只能就地释放。
    }
}

pub fn load_with_editor(
    path: &std::path::Path,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Vst3Instrument, Vst3Editor), Vst3Error> {
    let (reply_tx, reply_rx) = mpsc::sync_channel(0);
    host_commands()
        .send(HostCommand::Load {
            path: path.to_path_buf(),
            sample_rate,
            max_block,
            reply: reply_tx,
        })
        .map_err(|_| err("VST3 UI 线程不可用"))?;
    match reply_rx.recv_timeout(LOAD_TIMEOUT) {
        Ok(result) => result.map_err(err),
        Err(RecvTimeoutError::Timeout) => Err(err("加载 VST3 插件超时（插件无响应）")),
        Err(RecvTimeoutError::Disconnected) => Err(err("VST3 UI 线程没有返回加载结果")),
    }
}

/// 为一个已经加载的实例补建原生编辑器句柄。
pub(crate) fn create_editor(parts: EditorParts) -> Result<Vst3Editor, Vst3Error> {
    let (reply_tx, reply_rx) = mpsc::sync_channel(0);
    host_commands()
        .send(HostCommand::CreateEditor {
            parts,
            reply: reply_tx,
        })
        .map_err(|_| err("VST3 UI 线程不可用"))?;
    match reply_rx.recv_timeout(UI_TIMEOUT) {
        Ok(result) => result.map_err(err),
        Err(RecvTimeoutError::Timeout) => Err(err("创建 VST3 编辑器超时（插件无响应）")),
        Err(RecvTimeoutError::Disconnected) => Err(err("VST3 UI 线程没有返回编辑器结果")),
    }
}

fn run_host(commands: Receiver<HostCommand>, sender: Sender<HostCommand>) {
    let mut editors: HashMap<u64, NativeEditor> = HashMap::new();
    let mut next_id = 1u64;
    loop {
        #[cfg(windows)]
        win32::pump_messages();

        match commands.recv_timeout(Duration::from_millis(5)) {
            Ok(HostCommand::Load {
                path,
                sample_rate,
                max_block,
                reply,
            }) => match Vst3Instrument::load(&path, sample_rate, max_block) {
                Ok(instrument) => {
                    let id = next_id;
                    next_id += 1;
                    let name = instrument.name().to_owned();
                    let parts = instrument.editor_parts();
                    editors.insert(id, NativeEditor::new(parts));
                    let handle = Vst3Editor {
                        id,
                        name,
                        commands: sender.clone(),
                        status: Vst3EditorStatus::Closed,
                        closed: false,
                    };
                    let _ = reply.send(Ok((instrument, handle)));
                }
                Err(error) => {
                    let _ = reply.send(Err(error.to_string()));
                }
            },
            Ok(HostCommand::CreateEditor { parts, reply }) => {
                let id = next_id;
                next_id += 1;
                let name = parts.name.clone();
                editors.insert(id, NativeEditor::new(parts));
                let handle = Vst3Editor {
                    id,
                    name,
                    commands: sender.clone(),
                    status: Vst3EditorStatus::Closed,
                    closed: false,
                };
                let _ = reply.send(Ok(handle));
            }
            Ok(HostCommand::Open { id, title, reply }) => {
                let result = editors
                    .get_mut(&id)
                    .ok_or_else(|| "VST3 实例已被卸载".to_owned())
                    .and_then(|editor| {
                        editor
                            .open(title.as_deref())
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            Ok(HostCommand::Close { id, reply }) => {
                if let Some(mut editor) = editors.remove(&id) {
                    editor.close();
                }
                let _ = reply.send(());
            }
            Ok(HostCommand::Hide { id, reply }) => {
                if let Some(editor) = editors.get_mut(&id) {
                    editor.close();
                }
                let _ = reply.send(());
            }
            Ok(HostCommand::ReleaseInstrument(instrument)) => {
                // 这里就是创建 component/controller 的线程；Drop 中的 terminate
                // 和 Qt 定时器清理必须落在这里。
                drop(instrument);
            }
            Ok(HostCommand::GetState { id, reply }) => {
                let result = editors
                    .get_mut(&id)
                    .ok_or_else(|| "VST3 实例已被卸载".to_owned())
                    .and_then(|editor| editor.state().map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            Ok(HostCommand::SetState { id, bytes, reply }) => {
                let result = editors
                    .get_mut(&id)
                    .ok_or_else(|| "VST3 实例已被卸载".to_owned())
                    .and_then(|editor| editor.set_state(&bytes).map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            Ok(HostCommand::Shutdown { reply }) => {
                // 先销毁所有 view/controller 引用，再让泵线程退出。
                for (_, mut editor) in editors.drain() {
                    editor.close();
                }
                let _ = reply.send(());
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // 通道断开时仍在 UI 线程销毁所有 view，再释放插件句柄。
    for (_, mut editor) in editors {
        editor.close();
    }
}

/// 编辑器真正实现：只能在 VST3 UI 线程上访问。
struct NativeEditor {
    name: String,
    component: ComPtr<IComponent>,
    controller: ComPtr<IEditController>,
    host: ComWrapper<HostContext>,
    _module: Arc<PluginModule>,
    identity: crate::state::StateIdentity,
    session: Option<EditorSession>,
}

impl NativeEditor {
    fn new(parts: EditorParts) -> Self {
        let EditorParts {
            name,
            component,
            controller,
            host,
            module,
            identity,
        } = parts;
        Self {
            name,
            component,
            controller,
            host,
            _module: module,
            identity,
            session: None,
        }
    }

    fn open(&mut self, title: Option<&str>) -> Result<(), Vst3Error> {
        #[cfg(windows)]
        {
            if let Some(session) = &self.session {
                win32::show_window(session.hwnd);
                if let Some(title) = title {
                    win32::set_window_title(session.hwnd, title);
                }
                return Ok(());
            }
            match open_native(&self.name, &self.controller, &self.host) {
                Ok(session) => {
                    if let Some(title) = title {
                        win32::set_window_title(session.hwnd, title);
                    }
                    self.session = Some(session);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = title;
            Err(err("当前只有 Windows 支持 VST3 HWND 编辑器"))
        }
    }

    fn close(&mut self) {
        #[cfg(windows)]
        if let Some(session) = self.session.take() {
            session.close();
        }
        #[cfg(not(windows))]
        {
            self.session = None;
        }
    }

    fn state(&mut self) -> Result<Vec<u8>, String> {
        let component = component_state(&self.component)?;
        let controller = controller_state(&self.controller)?;
        if component.is_empty() && controller.is_empty() {
            return Ok(Vec::new());
        }
        eprintln!(
            "[audio-host] plugin state: component={} bytes controller={} bytes",
            component.len(),
            controller.len()
        );
        Ok(crate::state::encode(
            &self.identity,
            &component,
            &controller,
        ))
    }

    /// 恢复顺序必须是 VST3 规范的三步：
    ///
    /// 1. `IComponent::setState(component 字节)` —— 先让 processor 恢复；
    /// 2. `IEditController::setComponentState(**同一份 component 字节**)` ——
    ///    controller 跟 processor 重新同步；
    /// 3. `IEditController::setState(controller 自己的字节)` —— 恢复 controller
    ///    自己的参数视图/界面状态。
    ///
    /// 过去第 2 步喂的是 controller 自己的字节、第 3 步整个缺失，所以
    /// 「保存成功、恢复没生效」是必然的，不是插件问题。
    fn set_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let parts =
            crate::state::decode(bytes, &self.identity).map_err(|error| error.to_string())?;

        if !parts.component.is_empty() {
            let input = ComWrapper::new(MemoryStream::from_bytes(parts.component.clone()));
            let stream = input
                .to_com_ptr::<vst3::Steinberg::IBStream>()
                .ok_or_else(|| "创建 VST3 状态流失败".to_owned())?;
            let result = unsafe { self.component.setState(stream.as_ptr()) };
            if result != kResultOk && result != vst3::Steinberg::kResultTrue {
                return Err(format!("IComponent::setState 失败: {result}"));
            }
        }

        if !parts.component.is_empty() {
            // 重新一份流：IBStream 的读位置是有状态的，复用上一份会从末尾开始。
            let input = ComWrapper::new(MemoryStream::from_bytes(parts.component.clone()));
            let stream = input
                .to_com_ptr::<vst3::Steinberg::IBStream>()
                .ok_or_else(|| "创建 VST3 controller 状态流失败".to_owned())?;
            let result = unsafe { self.controller.setComponentState(stream.as_ptr()) };
            if result != kResultOk && result != vst3::Steinberg::kResultTrue {
                // 部分插件允许 controller 不参与 processor 状态；声音已经恢复，
                // 只是界面参数可能不完整。记录但不判整次失败。
                eprintln!("[audio-host] IEditController::setComponentState 返回 {result}（继续）");
            }
        }

        if !parts.controller.is_empty() {
            let input = ComWrapper::new(MemoryStream::from_bytes(parts.controller));
            let stream = input
                .to_com_ptr::<vst3::Steinberg::IBStream>()
                .ok_or_else(|| "创建 VST3 controller 状态流失败".to_owned())?;
            let result = unsafe { self.controller.setState(stream.as_ptr()) };
            if result != kResultOk && result != vst3::Steinberg::kResultTrue {
                eprintln!("[audio-host] IEditController::setState 返回 {result}（继续）");
            }
        }
        Ok(())
    }
}

fn component_state(component: &ComPtr<IComponent>) -> Result<Vec<u8>, String> {
    let stream = ComWrapper::new(MemoryStream::new());
    let stream_ptr = stream
        .to_com_ptr::<vst3::Steinberg::IBStream>()
        .ok_or_else(|| "创建 VST3 状态流失败".to_owned())?;
    let result = unsafe { component.getState(stream_ptr.as_ptr()) };
    if result != kResultOk && result != vst3::Steinberg::kResultTrue {
        return Err(format!("IComponent::getState 失败: {result}"));
    }
    Ok(stream.bytes().to_vec())
}

fn controller_state(controller: &ComPtr<IEditController>) -> Result<Vec<u8>, String> {
    let stream = ComWrapper::new(MemoryStream::new());
    let stream_ptr = stream
        .to_com_ptr::<vst3::Steinberg::IBStream>()
        .ok_or_else(|| "创建 VST3 controller 状态流失败".to_owned())?;
    let result = unsafe { controller.getState(stream_ptr.as_ptr()) };
    if result != kResultOk && result != vst3::Steinberg::kResultTrue {
        return Err(format!("IEditController::getState 失败: {result}"));
    }
    Ok(stream.bytes().to_vec())
}

impl Drop for NativeEditor {
    fn drop(&mut self) {
        self.close();
    }
}

struct PlugFrame;

impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(&self, _view: *mut IPlugView, _new_size: *mut ViewRect) -> tresult {
        // 首版采用插件报告的固定尺寸；resize 请求不重建 view。
        kResultOk
    }
}

#[cfg(windows)]
struct EditorSession {
    hwnd: win32::Hwnd,
    view: ComPtr<IPlugView>,
    _frame: ComWrapper<PlugFrame>,
    _frame_ptr: ComPtr<IPlugFrame>,
    _ole: OleGuard,
}

#[cfg(windows)]
impl EditorSession {
    fn close(mut self) {
        unsafe {
            self.view.removed();
        }
        win32::destroy_window(self.hwnd);
        self.hwnd = std::ptr::null_mut();
    }
}

#[cfg(not(windows))]
struct EditorSession;

#[cfg(windows)]
fn open_native(
    name: &str,
    controller: &ComPtr<IEditController>,
    host: &ComWrapper<HostContext>,
) -> Result<EditorSession, Vst3Error> {
    use vst3::Steinberg::kPlatformTypeHWND;

    let ole = OleGuard::new();
    let _host = host.clone();
    let title = format!("{name} — Motiflow");
    let hwnd = win32::create_window(&title).ok_or_else(|| err("创建 VST3 宿主窗口失败"))?;
    let mut window = win32::WindowGuard(hwnd);

    let raw_view = unsafe { controller.createView(c"editor".as_ptr() as FIDString) };
    let view = unsafe { ComPtr::<IPlugView>::from_raw(raw_view) }
        .ok_or_else(|| err("插件没有返回 editor IPlugView"))?;
    if unsafe { view.isPlatformTypeSupported(kPlatformTypeHWND) } != kResultOk {
        return Err(err("插件不支持 Windows HWND 编辑器"));
    }

    let frame = ComWrapper::new(PlugFrame);
    let frame_ptr = frame
        .to_com_ptr::<IPlugFrame>()
        .ok_or_else(|| err("无法创建 IPlugFrame"))?;
    unsafe {
        view.setFrame(frame_ptr.as_ptr());
    }
    let attached = unsafe { view.attached(hwnd, c"HWND".as_ptr() as FIDString) };
    if attached != kResultOk {
        return Err(err(format!("IPlugView::attached(HWND) 失败：{attached}")));
    }

    let mut rect: ViewRect = unsafe { std::mem::zeroed() };
    if unsafe { view.getSize(&mut rect) } == kResultOk {
        let width = (rect.right - rect.left).clamp(320, 3840);
        let height = (rect.bottom - rect.top).clamp(200, 2160);
        win32::resize_window(hwnd, width, height);
    }
    win32::show_window(hwnd);
    window.disarm();
    Ok(EditorSession {
        hwnd,
        view,
        _frame: frame,
        _frame_ptr: frame_ptr,
        _ole: ole,
    })
}

#[cfg(windows)]
struct OleGuard;

#[cfg(windows)]
impl OleGuard {
    fn new() -> Self {
        unsafe {
            OleInitialize(std::ptr::null_mut());
        }
        Self
    }
}

#[cfg(windows)]
impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

#[cfg(windows)]
use std::ffi::c_void;

#[cfg(windows)]
#[link(name = "ole32")]
unsafe extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> i32;
    fn OleUninitialize();
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::ptr;

    pub type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type Hbrush = *mut c_void;
    type Hcursor = *mut c_void;
    type Hicon = *mut c_void;
    type Hmenu = *mut c_void;
    type Lpcwstr = *const u16;
    type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<WndProc>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hicon,
        h_cursor: Hcursor,
        hbr_background: Hbrush,
        lpsz_menu_name: Lpcwstr,
        lpsz_class_name: Lpcwstr,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        x: i32,
        y: i32,
        private: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: Lpcwstr,
            window_name: Lpcwstr,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: Hmenu,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn UpdateWindow(hwnd: Hwnd) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            insert_after: Hwnd,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
        fn LoadCursorW(instance: Hinstance, name: Lpcwstr) -> Hcursor;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn SetWindowTextW(hwnd: Hwnd, text: Lpcwstr) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: Lpcwstr) -> Hinstance;
    }

    unsafe extern "system" fn wndproc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        const WM_CLOSE: u32 = 0x0010;
        if msg == WM_CLOSE {
            // 关闭插件窗口只是隐藏；VST3 UI 线程没有自己的退出语义。
            ShowWindow(hwnd, 0); // SW_HIDE
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub struct WindowGuard(pub Hwnd);

    impl WindowGuard {
        pub fn disarm(&mut self) {
            self.0 = ptr::null_mut();
        }
    }

    impl Drop for WindowGuard {
        fn drop(&mut self) {
            destroy_window(self.0);
        }
    }

    pub fn pump_messages() {
        unsafe {
            let mut msg: Msg = std::mem::zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn create_window(title: &str) -> Option<Hwnd> {
        let class_name: Vec<u16> = "MotiflowVst3Editor\0".encode_utf16().collect();
        let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let instance = unsafe { GetModuleHandleW(ptr::null()) };
        let class = WndClassW {
            style: 0,
            lpfn_wnd_proc: Some(wndproc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: instance,
            h_icon: ptr::null_mut(),
            h_cursor: unsafe { LoadCursorW(ptr::null_mut(), 32512 as Lpcwstr) },
            hbr_background: 6 as Hbrush,
            lpsz_menu_name: ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
        };
        unsafe {
            RegisterClassW(&class);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0x10CF0000, // WS_OVERLAPPEDWINDOW | WS_VISIBLE
                120,
                100,
                1010,
                647,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        show_window(hwnd);
        Some(hwnd)
    }

    pub fn resize_window(hwnd: Hwnd, width: i32, height: i32) {
        unsafe {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                width,
                height,
                0x0002 | 0x0004 | 0x0010, // NOMOVE | NOZORDER | NOACTIVATE
            );
        }
    }

    pub fn set_window_title(hwnd: Hwnd, title: &str) {
        if hwnd.is_null() {
            return;
        }
        let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SetWindowTextW(hwnd, title.as_ptr());
        }
    }

    pub fn show_window(hwnd: Hwnd) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            ShowWindow(hwnd, 5); // SW_SHOW
            UpdateWindow(hwnd);
            // 窗口可能由 VST3 UI 线程而不是前台 UI 线程创建；显式提到最前，
            // 否则第一次点“打开…”会看到它藏在 Motiflow 后面。
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    }

    pub fn destroy_window(hwnd: Hwnd) {
        if !hwnd.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
        }
    }
}
