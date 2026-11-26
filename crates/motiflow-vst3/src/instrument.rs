//! 一个可被 Motiflow 音频线程使用的 VST3 乐器实例。
//!
//! 首版覆盖 stereo/多输出乐器的加载、初始化、Note On/Off、`process()` 和清理；
//! 同实例原生编辑器在 `editor.rs`，state sidecar 和完整参数自动化仍未实现。

use std::ffi::{c_char, c_void};
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;

use libloading::Library;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirections_, BusInfo, Event,
    Event_::{EventFlags_, EventTypes_},
    IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler, IComponentTrait,
    IConnectionPoint, IConnectionPointTrait, IEditController, IEditControllerTrait, IEventList,
    IMidiMapping, IMidiMappingTrait, IParameterChanges, MediaTypes_, NoteOffEvent, NoteOnEvent,
    ProcessContext,
    ProcessContext_::StatesAndFlags_,
    ProcessData, ProcessModes_, ProcessSetup, SymbolicSampleSizes_,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IPluginBaseTrait, IPluginFactory, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, kResultOk, kResultTrue,
};
use vst3::{ComPtr, ComWrapper, Interface};

use crate::editor::{EditorParts, Vst3Editor, create_editor};
use crate::event_list::MidiEventList;
use crate::host::HostContext;
use crate::parameter_changes::ParameterChanges;
use crate::stream::MemoryStream;

/// CC 0..=127，再加 VST3 的 Pitch Bend 控制器号 129。
const MIDI_CONTROLLER_SLOTS: usize = 130;
const PITCH_BEND_CONTROLLER: usize = 129;

#[link(name = "ole32")]
unsafe extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> i32;
}

type GetPluginFactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;
type InitDllFn = unsafe extern "system" fn() -> bool;
type ExitDllFn = unsafe extern "system" fn() -> bool;

#[derive(Debug, Clone)]
pub struct Vst3Error(pub String);

impl std::fmt::Display for Vst3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Vst3Error {}

fn err(message: impl Into<String>) -> Vst3Error {
    Vst3Error(message.into())
}

fn trace(message: impl std::fmt::Display) {
    if std::env::var_os("MOTIFLOW_VST3_TRACE").is_some() {
        eprintln!("[vst3] {message}");
    }
}

/// 模块由音频实例和原生编辑器共享；只有最后一个引用释放后才调用 ExitDll。
/// Library 永远不主动卸载。
pub(crate) struct PluginModule {
    library: std::mem::ManuallyDrop<Library>,
    exit_dll: Option<ExitDllFn>,
    previous_dll_directory: Option<Vec<u16>>,
    initialized: bool,
}

impl PluginModule {
    fn new(library: Library, previous_dll_directory: Option<Vec<u16>>) -> Self {
        let exit_dll = unsafe { library.get::<ExitDllFn>(b"ExitDll\0") }
            .ok()
            .map(|symbol| *symbol);
        Self {
            library: std::mem::ManuallyDrop::new(library),
            exit_dll,
            previous_dll_directory,
            initialized: false,
        }
    }

    fn library(&self) -> &Library {
        &self.library
    }

    fn initialize(&mut self) -> Result<(), Vst3Error> {
        let init = unsafe { self.library.get::<InitDllFn>(b"InitDll\0") }
            .ok()
            .map(|symbol| *symbol);
        if let Some(init) = init {
            if !unsafe { init() } {
                return Err(err("VST3 InitDll 返回失败"));
            }
            self.initialized = true;
        }
        Ok(())
    }
}

impl Drop for PluginModule {
    fn drop(&mut self) {
        if self.initialized
            && let Some(exit) = self.exit_dll
        {
            trace("ExitDll");
            let _ = unsafe { exit() };
        }
        // ManuallyDrop：不在实例重建/退出时 FreeLibrary。
        #[cfg(windows)]
        if let Some(previous) = &self.previous_dll_directory {
            restore_dll_directory(previous);
        }
    }
}

fn c_text(bytes: &[c_char]) -> String {
    let bytes: Vec<u8> = bytes
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn is_audio_module(info: &PClassInfo) -> bool {
    let category = c_text(&info.category);
    category == "Audio Module Class" || category == "Audio Effect Class"
}

/// 同时接受单文件 VST3 和标准 bundle 目录。工程/登记表保存用户导入的路径，
/// 真正 LoadLibrary 的路径在这里解析。
fn resolve_module_path(path: &Path) -> Result<PathBuf, Vst3Error> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    if !path.is_dir() {
        return Err(err(format!("VST3 路径不存在: {}", path.display())));
    }
    let is_bundle = path
        .extension()
        .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("vst3"));
    if !is_bundle {
        return Err(err(format!("目录不是 .vst3 bundle: {}", path.display())));
    }
    let modules = path.join("Contents").join("x86_64-win");
    let mut candidates = std::fs::read_dir(&modules)
        .map_err(|error| {
            err(format!(
                "读取 VST3 bundle {} 失败: {error}",
                modules.display()
            ))
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|candidate| {
            candidate.is_file()
                && candidate.extension().is_some_and(|ext| {
                    let ext = ext.to_string_lossy();
                    ext.eq_ignore_ascii_case("vst3") || ext.eq_ignore_ascii_case("dll")
                })
        })
        .collect::<Vec<_>>();
    candidates.sort();
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| err(format!("bundle 里没有 x86_64-win 模块: {}", path.display())))
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDllDirectoryW(length: u32, buffer: *mut u16) -> u32;
    fn SetDllDirectoryW(path: *const u16) -> i32;
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(Library, Option<Vec<u16>>), Vst3Error> {
    let absolute = std::path::absolute(path)
        .map_err(|error| err(format!("解析 VST3 绝对路径失败: {error}")))?;

    // Kontakt 在 createView 里还会通过 boost::dll 显式加载平台模块。
    // SetDllDirectoryW 把这个目录加入后续 LoadLibrary，同时保留宿主原来的
    // CWD/PATH；不要用 SetDefaultDllDirectories 把它们排掉。
    let previous = current_dll_directory();
    let directory = absolute
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    if unsafe { SetDllDirectoryW(directory.as_ptr()) } == 0 {
        trace("SetDllDirectoryW failed; continuing with ALTERED_SEARCH_PATH");
    }

    // LOAD_WITH_ALTERED_SEARCH_PATH
    let loaded =
        unsafe { libloading::os::windows::Library::load_with_flags(&absolute, 0x0000_0008) };
    let module = match loaded {
        Ok(module) => module,
        Err(error) => {
            if let Some(previous) = &previous {
                restore_dll_directory(previous);
            }
            return Err(err(format!("加载 VST3 模块失败: {error}")));
        }
    };
    Ok((module.into(), previous))
}

#[cfg(windows)]
fn current_dll_directory() -> Option<Vec<u16>> {
    let required = unsafe { GetDllDirectoryW(0, ptr::null_mut()) };
    if required == 0 {
        return Some(Vec::new());
    }
    let mut buffer = vec![0u16; required as usize];
    let written = unsafe { GetDllDirectoryW(required, buffer.as_mut_ptr()) };
    if written == 0 || written >= required {
        return None;
    }
    buffer.truncate(written as usize + 1);
    Some(buffer)
}

#[cfg(windows)]
fn restore_dll_directory(previous: &[u16]) {
    if previous.is_empty() {
        unsafe {
            SetDllDirectoryW(ptr::null());
        }
    } else {
        unsafe {
            SetDllDirectoryW(previous.as_ptr());
        }
    }
}

#[cfg(not(windows))]
fn load_library(path: &Path) -> Result<(Library, Option<Vec<u16>>), Vst3Error> {
    unsafe { Library::new(path) }
        .map(|library| (library, None))
        .map_err(|error| err(format!("加载 VST3 模块失败: {error}")))
}

fn activate_default_buses(component: &ComPtr<IComponent>) {
    for (media, direction) in [
        (MediaTypes_::kAudio, BusDirections_::kInput),
        (MediaTypes_::kAudio, BusDirections_::kOutput),
        (MediaTypes_::kEvent, BusDirections_::kInput),
        (MediaTypes_::kEvent, BusDirections_::kOutput),
    ] {
        let count = unsafe { component.getBusCount(media, direction) };
        for index in 0..count {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            let found = unsafe { component.getBusInfo(media, direction, index, &mut info) };
            if found == kResultOk && info.flags & 1 != 0 {
                unsafe {
                    component.activateBus(media, direction, index, 1);
                }
            }
        }
    }
}

fn find_instrument_class(
    factory: &ComPtr<IPluginFactory>,
) -> Result<(PClassInfo, String), Vst3Error> {
    let count = unsafe { factory.countClasses() };
    let mut fallback = None;
    for index in 0..count {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        if unsafe { factory.getClassInfo(index, &mut info) } != kResultOk {
            continue;
        }
        if !is_audio_module(&info) {
            continue;
        }
        let mut version = String::new();
        if let Some(factory2) = factory.cast::<vst3::Steinberg::IPluginFactory2>() {
            let mut info2: vst3::Steinberg::PClassInfo2 = unsafe { std::mem::zeroed() };
            let result = unsafe { factory2.getClassInfo2(index, &mut info2) };
            if result == kResultOk {
                version = c_text(&info2.version);
                if c_text(&info2.subCategories).contains("Instrument") {
                    return Ok((info, version));
                }
            }
        }
        if fallback.is_none() {
            fallback = Some((info, version));
        }
    }
    fallback.ok_or_else(|| err("VST3 工厂没有 Audio Module Class"))
}

fn create_instance(
    factory: &ComPtr<IPluginFactory>,
    cid: &[c_char; 16],
    iid: [u8; 16],
) -> Result<*mut c_void, Vst3Error> {
    let mut obj: *mut c_void = ptr::null_mut();
    let result = unsafe {
        factory.createInstance(
            cid.as_ptr() as FIDString,
            iid.as_ptr() as FIDString,
            &mut obj,
        )
    };
    if result != kResultOk || obj.is_null() {
        return Err(err(format!(
            "createInstance 失败: result={result}, obj={obj:p}"
        )));
    }
    Ok(obj)
}

fn note_on_event(offset: i32, pitch: u8, velocity: u8) -> Event {
    let mut event: Event = unsafe { std::mem::zeroed() };
    event.sampleOffset = offset;
    event.flags = EventFlags_::kIsLive as u16;
    event.r#type = EventTypes_::kNoteOnEvent as u16;
    event.__field0.noteOn = NoteOnEvent {
        channel: 0,
        pitch: pitch as i16,
        tuning: 0.0,
        velocity: velocity as f32 / 127.0,
        length: 0,
        noteId: -1,
    };
    event
}

fn note_off_event(offset: i32, pitch: u8) -> Event {
    let mut event: Event = unsafe { std::mem::zeroed() };
    event.sampleOffset = offset;
    event.flags = EventFlags_::kIsLive as u16;
    event.r#type = EventTypes_::kNoteOffEvent as u16;
    event.__field0.noteOff = NoteOffEvent {
        channel: 0,
        pitch: pitch as i16,
        velocity: 0.0,
        noteId: -1,
        tuning: 0.0,
    };
    event
}

pub struct Vst3Instrument {
    component: ComPtr<IComponent>,
    controller: ComPtr<IEditController>,
    controller_is_component: bool,
    audio: ComPtr<IAudioProcessor>,
    _host: ComWrapper<HostContext>,
    component_connection: Option<ComPtr<IConnectionPoint>>,
    controller_connection: Option<ComPtr<IConnectionPoint>>,
    event_list: ComWrapper<MidiEventList>,
    /// CC/Pitch Bend 经 `IMidiMapping` 解析成插件参数后从这里下发。
    parameter_changes: ComWrapper<ParameterChanges>,
    /// 控制器号 → 插件参数 id；`None` = 插件没有映射这个控制器。
    midi_mapping: [Option<u32>; MIDI_CONTROLLER_SLOTS],
    bus_samples: Vec<Vec<Vec<f32>>>,
    _bus_ptrs: Vec<Vec<*mut f32>>,
    output_buses: Vec<AudioBusBuffers>,
    process_context: ProcessContext,
    sample_rate: f64,
    max_block: usize,
    frames: usize,
    latency: u32,
    active_notes: [bool; 128],
    /// `all_sound_off()` 要求在本块下发、但调用时事件表还没开始/会被
    /// `begin_block` 清空的 Note Off。直接 push 进 `event_list` 会被下一段
    /// 的 `clear()` 吃掉，实机表现就是「停止/换图后旧音还挂着」。
    pending_all_notes: [bool; 128],
    position_samples: i64,
    name: String,
    /// class ID / 版本 / 路径 hash：state 信封用它判断「这份状态是不是我的」。
    identity: crate::state::StateIdentity,
    // Arc 同时被编辑器持有；只有最后一个引用释放才 ExitDll。
    _module: Arc<PluginModule>,
}

// COM 接口本身不是 Send/Sync；这个对象在创建后只交给一个音频线程，编辑器/控制
// 线程不共享它。后续如果引入共享 controller，必须拆成两个对象，而不是放宽这里。
unsafe impl Send for Vst3Instrument {}

impl Vst3Instrument {
    pub fn load(path: &Path, sample_rate: u32, max_block: usize) -> Result<Self, Vst3Error> {
        let module_path = resolve_module_path(path)?;
        let _ = unsafe { OleInitialize(ptr::null_mut()) };
        trace(format!("loading {}", module_path.display()));

        let (library, dll_directory) = load_library(&module_path)?;
        let mut module = PluginModule::new(library, dll_directory);
        module.initialize()?;
        let module = Arc::new(module);

        let get_factory = unsafe {
            module
                .library()
                .get::<GetPluginFactoryFn>(b"GetPluginFactory\0")
        }
        .map_err(|error| err(format!("缺少 GetPluginFactory: {error}")))?;
        let factory_ptr = unsafe { get_factory() };
        let factory = unsafe { ComPtr::<IPluginFactory>::from_raw(factory_ptr) }
            .ok_or_else(|| err("GetPluginFactory 返回空指针"))?;

        let host = ComWrapper::new(HostContext);
        let host_unknown = host
            .to_com_ptr::<FUnknown>()
            .ok_or_else(|| err("HostContext 无法转为 FUnknown"))?;

        if let Some(factory3) = factory.cast::<IPluginFactory3>() {
            unsafe {
                factory3.setHostContext(host_unknown.as_ptr());
            }
        }

        let (class, class_version) = find_instrument_class(&factory)?;
        let class_name = c_text(&class.name);
        let class_id: [u8; 16] = std::array::from_fn(|index| class.cid[index] as u8);
        let identity = crate::state::StateIdentity::new(&module_path, class_id, class_version);
        trace(format!(
            "class {class_name} v{} cid={class_id:?}",
            identity.plugin_version
        ));
        let component_ptr = create_instance(&factory, &class.cid, IComponent::IID)?;
        trace("component created");
        let component = unsafe { ComPtr::<IComponent>::from_raw(component_ptr as *mut IComponent) }
            .ok_or_else(|| err("IComponent 为空"))?;

        let component_init = unsafe { component.initialize(host_unknown.as_ptr()) };
        if component_init != kResultOk && component_init != kResultTrue {
            return Err(err("IComponent::initialize 返回失败"));
        }
        trace("component initialized");
        activate_default_buses(&component);

        let mut controller_cid = [0 as c_char; 16];
        let controller_result = unsafe { component.getControllerClassId(&mut controller_cid) };
        let (controller, controller_is_component) =
            if controller_result == kResultOk && controller_cid.iter().any(|byte| *byte != 0) {
                let ptr = create_instance(&factory, &controller_cid, IEditController::IID)?;
                (
                    unsafe { ComPtr::<IEditController>::from_raw(ptr as *mut IEditController) }
                        .ok_or_else(|| err("IEditController 为空"))?,
                    false,
                )
            } else if let Some(controller) = component.cast::<IEditController>() {
                (controller, true)
            } else {
                return Err(err("插件既没有 controller class，也不是 IEditController"));
            };
        trace("controller created");
        trace("controller initialize starting");

        if !controller_is_component {
            let controller_init = unsafe { controller.initialize(host_unknown.as_ptr()) };
            trace(format!("controller initialize -> {controller_init}"));
            if controller_init != kResultOk && controller_init != kResultTrue {
                return Err(err("IEditController::initialize 返回失败"));
            }
        }
        trace("controller initialized");

        trace("setting component handler");
        if let Some(handler) = host.to_com_ptr::<IComponentHandler>() {
            let result = unsafe { controller.setComponentHandler(handler.as_ptr()) };
            trace(format!("setComponentHandler -> {result}"));
        }
        trace("component handler set");
        // 临时诊断：如果 setComponentHandler 是崩溃点，下面会继续打印。
        trace("handler stage done");

        let component_connection = component.cast::<IConnectionPoint>();
        let controller_connection = controller.cast::<IConnectionPoint>();
        if let (Some(component_cp), Some(controller_cp)) =
            (&component_connection, &controller_connection)
        {
            unsafe {
                component_cp.connect(controller_cp.as_ptr());
                controller_cp.connect(component_cp.as_ptr());
            }
        }
        trace("connection points connected");

        // 先把 component 的初始状态交给 controller；空 state 也调用，行为和 JUCE 一致。
        let state_stream = ComWrapper::new(MemoryStream::new());
        if let Some(stream) = state_stream.to_com_ptr::<vst3::Steinberg::IBStream>() {
            let get_state = unsafe { component.getState(stream.as_ptr()) };
            if get_state == kResultOk || get_state == kResultTrue {
                let bytes = state_stream.bytes();
                let input = ComWrapper::new(MemoryStream::from_bytes(bytes));
                if let Some(input) = input.to_com_ptr::<vst3::Steinberg::IBStream>() {
                    unsafe {
                        controller.setComponentState(input.as_ptr());
                    }
                }
            }
        }

        trace("state sync done");
        let audio = component
            .cast::<IAudioProcessor>()
            .ok_or_else(|| err("IComponent 不支持 IAudioProcessor"))?;
        trace("audio processor cast");

        let output_count =
            unsafe { component.getBusCount(MediaTypes_::kAudio, BusDirections_::kOutput) };
        if output_count < 1 {
            return Err(err("插件没有音频输出总线"));
        }

        unsafe {
            component.setIoMode(vst3::Steinberg::Vst::IoModes_::kSimple);
        }

        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32,
            maxSamplesPerBlock: max_block as i32,
            sampleRate: sample_rate as f64,
        };
        let setup_result = unsafe { audio.setupProcessing(&mut setup) };
        trace(format!("setupProcessing -> {setup_result}"));
        if setup_result != kResultOk {
            return Err(err(format!("setupProcessing 失败: {setup_result}")));
        }

        let mut bus_samples: Vec<Vec<Vec<f32>>> = Vec::with_capacity(output_count as usize);
        for index in 0..output_count {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            let result = unsafe {
                component.getBusInfo(
                    MediaTypes_::kAudio,
                    BusDirections_::kOutput,
                    index,
                    &mut info,
                )
            };
            let channels = if result == kResultOk {
                info.channelCount.clamp(0, 16) as usize
            } else {
                0
            };
            bus_samples.push(
                (0..channels)
                    .map(|_| vec![0.0f32; max_block.max(1)])
                    .collect(),
            );
        }
        let mut bus_ptrs: Vec<Vec<*mut f32>> = bus_samples
            .iter_mut()
            .map(|channels| {
                channels
                    .iter_mut()
                    .map(|channel| channel.as_mut_ptr())
                    .collect()
            })
            .collect();
        let output_buses: Vec<AudioBusBuffers> = bus_ptrs
            .iter_mut()
            .enumerate()
            .map(|(index, ptrs)| AudioBusBuffers {
                numChannels: bus_samples[index].len() as i32,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 {
                    channelBuffers32: if ptrs.is_empty() {
                        ptr::null_mut()
                    } else {
                        ptrs.as_mut_ptr()
                    },
                },
            })
            .collect();

        let active = unsafe { component.setActive(1) };
        trace(format!("setActive -> {active}"));
        if active != kResultOk {
            return Err(err(format!("setActive(1) 失败: {active}")));
        }
        let latency = unsafe { audio.getLatencySamples() };
        // 部分插件用 -1/u32::MAX 表示“未报告”，不要把 42 亿帧当真。
        let latency = if latency == u32::MAX { 0 } else { latency };
        unsafe {
            audio.setProcessing(1);
        }
        trace(format!("active; latency={latency}"));

        // VST3 的 CC/弯音不是输入 Event，而是插件参数：先问 IMidiMapping 要
        // 控制器对应的 ParamID，process() 时再作为 IParameterChanges 下发。
        let mut midi_mapping = [None; MIDI_CONTROLLER_SLOTS];
        if let Some(mapping) = controller.cast::<IMidiMapping>() {
            for controller in 0..=127u16 {
                let mut parameter_id = 0u32;
                let result = unsafe {
                    mapping.getMidiControllerAssignment(0, 0, controller as i16, &mut parameter_id)
                };
                if result == kResultOk || result == kResultTrue {
                    midi_mapping[controller as usize] = Some(parameter_id);
                }
            }
            let mut parameter_id = 0u32;
            let result = unsafe {
                mapping.getMidiControllerAssignment(
                    0,
                    0,
                    PITCH_BEND_CONTROLLER as i16,
                    &mut parameter_id,
                )
            };
            if result == kResultOk || result == kResultTrue {
                midi_mapping[PITCH_BEND_CONTROLLER] = Some(parameter_id);
            }
        }
        trace(format!(
            "IMidiMapping: cc1={:?} cc11={:?} cc64={:?} bend={:?}",
            midi_mapping[1],
            midi_mapping[11],
            midi_mapping[64],
            midi_mapping[PITCH_BEND_CONTROLLER]
        ));
        let mut mapped_ids: Vec<u32> = midi_mapping.iter().flatten().copied().collect();
        mapped_ids.sort_unstable();
        mapped_ids.dedup();
        let parameter_changes = ComWrapper::new(ParameterChanges::new(
            &mapped_ids,
            max_block.saturating_mul(2).max(64),
        ));

        let event_list = ComWrapper::new(MidiEventList::with_capacity(2048));
        let mut process_context: ProcessContext = unsafe { std::mem::zeroed() };
        process_context.sampleRate = sample_rate as f64;
        process_context.tempo = 120.0;
        process_context.timeSigNumerator = 4;
        process_context.timeSigDenominator = 4;
        process_context.state = (StatesAndFlags_::kPlaying
            | StatesAndFlags_::kProjectTimeMusicValid
            | StatesAndFlags_::kTempoValid
            | StatesAndFlags_::kTimeSigValid
            | StatesAndFlags_::kContTimeValid) as u32;

        Ok(Self {
            component,
            controller,
            controller_is_component,
            audio,
            _host: host,
            component_connection,
            controller_connection,
            event_list,
            parameter_changes,
            midi_mapping,
            bus_samples,
            _bus_ptrs: bus_ptrs,
            output_buses,
            process_context,
            sample_rate: sample_rate as f64,
            max_block,
            frames: 0,
            latency,
            active_notes: [false; 128],
            pending_all_notes: [false; 128],
            position_samples: 0,
            name: c_text(&class.name),
            identity,
            _module: module,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn latency_samples(&self) -> u32 {
        self.latency
    }

    /// 原位改采样率：停处理 → 重新 `setupProcessing` → 重新激活。
    ///
    /// 不销毁 component/controller，所以插件窗口、用户刚调的音色和 state
    /// 都保留。调用方必须先把 Renderer 从音频回调里交接出来。
    pub fn set_sample_rate(&mut self, sample_rate: u32) -> Result<(), Vst3Error> {
        if sample_rate == 0 {
            return Err(err("采样率不能为 0"));
        }
        let old_rate = self.sample_rate;
        if (sample_rate as f64 - old_rate).abs() < 0.5 {
            return Ok(());
        }
        unsafe {
            self.audio.setProcessing(0);
            self.component.setActive(0);
        }
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32,
            maxSamplesPerBlock: self.max_block as i32,
            sampleRate: sample_rate as f64,
        };
        let setup_result = unsafe { self.audio.setupProcessing(&mut setup) };
        if setup_result != kResultOk {
            return Err(err(format!(
                "切换采样率到 {sample_rate} Hz 失败: setupProcessing={setup_result}"
            )));
        }
        let active = unsafe { self.component.setActive(1) };
        if active != kResultOk {
            return Err(err(format!(
                "切换采样率到 {sample_rate} Hz 失败: setActive={active}"
            )));
        }
        unsafe {
            self.audio.setProcessing(1);
        }
        // 采样时刻按比例换算，保持插件看到的绝对时间连续。
        self.position_samples = (self.position_samples as f64 * sample_rate as f64 / old_rate)
            .round()
            .max(0.0) as i64;
        self.sample_rate = sample_rate as f64;
        self.process_context.sampleRate = self.sample_rate;
        unsafe {
            self.event_list.clear();
            self.parameter_changes.clear();
        }
        self.active_notes.fill(false);
        self.pending_all_notes.fill(false);
        self.latency = {
            let latency = unsafe { self.audio.getLatencySamples() };
            if latency == u32::MAX { 0 } else { latency }
        };
        Ok(())
    }

    /// 插件身份：class ID、版本、模块路径 hash。
    pub fn state_identity(&self) -> &crate::state::StateIdentity {
        &self.identity
    }

    /// 原生编辑器仍引用本实例的 controller/host；不会新建第二个 Kontakt。
    /// 真正的 view 在 VST3 UI 线程创建；返回的只是可跨线程持有的句柄。
    pub fn editor(&self) -> Result<Vst3Editor, Vst3Error> {
        create_editor(self.editor_parts())
    }

    pub(crate) fn editor_parts(&self) -> EditorParts {
        EditorParts {
            name: self.name.clone(),
            component: self.component.clone(),
            controller: self.controller.clone(),
            host: self._host.clone(),
            module: self._module.clone(),
            identity: self.identity.clone(),
        }
    }

    pub fn begin_block(&mut self, frames: usize) {
        self.frames = frames.min(self.max_block);
        unsafe {
            self.event_list.clear();
            self.parameter_changes.clear();
        }
        self.drain_pending_all_notes();
    }

    /// 只更新本块帧数，不丢弃已 staging 的事件（停止态试听/尾音用）。
    pub fn set_block_frames(&mut self, frames: usize) {
        self.frames = frames.min(self.max_block);
        // `render_tail` 不经过 `begin_block`，panic 的 Note Off 必须在这里补上。
        self.drain_pending_all_notes();
    }

    /// 把 `all_sound_off()` 记下的 Note Off 排到当前事件表最前面。
    ///
    /// 必须在 `event_list.clear()` 之后、本块新事件之前调用：先清掉旧音，
    /// 再让新按下的音正常起音。
    fn drain_pending_all_notes(&mut self) {
        for key in 0..128u8 {
            if self.pending_all_notes[key as usize] {
                self.pending_all_notes[key as usize] = false;
                unsafe {
                    self.event_list.push(note_off_event(0, key));
                }
            }
        }
    }

    pub fn note_on(&mut self, offset: u32, key: u8, velocity: u8) {
        if key > 127 {
            return;
        }
        self.active_notes[key as usize] = true;
        let offset = offset.min(self.frames.saturating_sub(1) as u32) as i32;
        unsafe {
            self.event_list
                .push(note_on_event(offset, key, velocity.max(1)));
        }
    }

    pub fn note_off(&mut self, offset: u32, key: u8) {
        if key > 127 {
            return;
        }
        self.active_notes[key as usize] = false;
        let offset = offset.min(self.frames.saturating_sub(1) as u32) as i32;
        unsafe {
            self.event_list.push(note_off_event(offset, key));
        }
    }

    /// MIDI CC：经加载时缓存的 `IMidiMapping` 找到参数，写成归一化参数点。
    /// 插件没有映射这个控制器时静默忽略——VST3 没有通用的输入 CC 事件可退。
    pub fn control_change(&mut self, offset: u32, controller: u8, value: u8) {
        if controller > 127 {
            return;
        }
        let Some(parameter_id) = self.midi_mapping[controller as usize] else {
            return;
        };
        let offset = offset.min(self.frames.saturating_sub(1) as u32) as i32;
        unsafe {
            self.parameter_changes
                .push(parameter_id, offset, f64::from(value.min(127)) / 127.0);
        }
    }

    /// 14-bit Pitch Bend（-8192..=8191）→ 插件归一化参数 0..1，中心 0.5。
    pub fn pitch_bend(&mut self, offset: u32, value: i16) {
        let Some(parameter_id) = self.midi_mapping[PITCH_BEND_CONTROLLER] else {
            return;
        };
        let normalized = (f64::from(value.clamp(-8192, 8191)) + 8192.0) / 16383.0;
        let offset = offset.min(self.frames.saturating_sub(1) as u32) as i32;
        unsafe {
            self.parameter_changes
                .push(parameter_id, offset, normalized);
        }
    }

    pub fn all_sound_off(&mut self) {
        for key in 0..128u8 {
            if self.active_notes[key as usize] {
                self.active_notes[key as usize] = false;
                // 不能直接 push：下一段的 `begin_block` 会 clear 掉。
                self.pending_all_notes[key as usize] = true;
            }
        }
    }

    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) -> Result<(), Vst3Error> {
        let frames = out_l.len().min(out_r.len()).min(self.max_block);
        if frames == 0 {
            return Ok(());
        }
        // 兜底：任何没经过 begin_block/set_block_frames 的调用路径也要清音。
        self.drain_pending_all_notes();
        for bus in &mut self.bus_samples {
            for channel in bus {
                channel[..frames].fill(0.0);
            }
        }

        let event_count = self.event_list.len();
        let event_ptr = self
            .event_list
            .to_com_ptr::<IEventList>()
            .ok_or_else(|| err("IEventList 转换失败"))?;
        let parameter_ptr = self
            .parameter_changes
            .to_com_ptr::<IParameterChanges>()
            .ok_or_else(|| err("IParameterChanges 转换失败"))?;
        self.process_context.projectTimeSamples = self.position_samples;
        self.process_context.continousTimeSamples = self.position_samples;
        self.process_context.projectTimeMusic =
            self.position_samples as f64 / self.sample_rate * (120.0 / 60.0);
        self.process_context.barPositionMusic = 0.0;

        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32,
            numSamples: frames as i32,
            numInputs: 0,
            numOutputs: self.output_buses.len() as i32,
            inputs: ptr::null_mut(),
            outputs: self.output_buses.as_mut_ptr(),
            inputParameterChanges: parameter_ptr.as_ptr(),
            outputParameterChanges: ptr::null_mut(),
            inputEvents: event_ptr.as_ptr(),
            outputEvents: ptr::null_mut(),
            processContext: &mut self.process_context,
        };

        let result = unsafe { self.audio.process(&mut data) };
        self.position_samples += frames as i64;
        unsafe {
            self.event_list.clear();
            self.parameter_changes.clear();
        }
        if result != kResultOk {
            out_l[..frames].fill(0.0);
            out_r[..frames].fill(0.0);
            return Err(err(format!("IAudioProcessor::process 失败: {result}")));
        }

        let bus = &self.bus_samples[0];
        if let Some(left) = bus.first() {
            out_l[..frames].copy_from_slice(&left[..frames]);
        } else {
            out_l[..frames].fill(0.0);
        }
        if let Some(right) = bus.get(1) {
            out_r[..frames].copy_from_slice(&right[..frames]);
        } else {
            out_r[..frames].copy_from_slice(&out_l[..frames]);
        }
        if event_count > 0 {
            let peak = out_l[..frames]
                .iter()
                .chain(&out_r[..frames])
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            trace(format!(
                "process pos={} events={event_count} peak={peak:.4}",
                self.position_samples
            ));
        }
        Ok(())
    }
}

impl Drop for Vst3Instrument {
    fn drop(&mut self) {
        trace("drop: stop processing");
        unsafe {
            self.audio.setProcessing(0);
            self.component.setActive(0);
        }
        trace("drop: disconnected");
        if let (Some(component), Some(controller)) =
            (&self.component_connection, &self.controller_connection)
        {
            unsafe {
                component.disconnect(controller.as_ptr());
                controller.disconnect(component.as_ptr());
            }
        }
        unsafe {
            if !self.controller_is_component {
                self.controller.terminate();
            }
            self.component.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("motiflow-vst3-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn accepts_a_single_file_module() {
        let root = temp_root("single");
        std::fs::create_dir_all(&root).unwrap();
        let module = root.join("TestSynth.vst3");
        std::fs::write(&module, b"test").unwrap();
        assert_eq!(resolve_module_path(&module).unwrap(), module);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resolves_the_windows_module_inside_a_bundle() {
        let root = temp_root("bundle");
        let bundle = root.join("TestSynth.vst3");
        let modules = bundle.join("Contents").join("x86_64-win");
        std::fs::create_dir_all(&modules).unwrap();
        let module = modules.join("TestSynth.vst3");
        std::fs::write(&module, b"test").unwrap();
        assert_eq!(resolve_module_path(&bundle).unwrap(), module);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_an_empty_bundle() {
        let root = temp_root("empty");
        let bundle = root.join("Empty.vst3");
        std::fs::create_dir_all(bundle.join("Contents").join("x86_64-win")).unwrap();
        assert!(resolve_module_path(&bundle).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
