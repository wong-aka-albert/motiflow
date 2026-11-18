//! 最小 VST3 加载探针。
//!
//! 只服务 spike：在独立进程里加载指定 `.vst3`，枚举 class，实例化 component /
//! controller，查询总线、参数和 MIDI 映射，注入 Note/CC，跑多个 process 块并检查输出峰值。
//! `--state` 可做 state 往返实验，`--editor` 可探测 createView。
//!
//! 不实现完整宿主：不建 Win32 父窗口/消息泵、不接音频设备、不写工程。

use std::collections::HashMap;
use std::error::Error;
use std::ffi::{c_char, c_void};
use std::io::{self, Write};
use std::path::PathBuf;
use std::ptr;
use std::time::Instant;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirections_, BusInfo, BusTypes_, Event,
    Event_::{EventFlags_, EventTypes_},
    IAttributeList,
    IAttributeList_::AttrID,
    IAttributeListTrait, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler,
    IComponentHandler2, IComponentHandler2Trait, IComponentHandler3, IComponentHandler3Trait,
    IComponentHandlerBusActivation, IComponentHandlerBusActivationTrait, IComponentHandlerTrait,
    IComponentTrait, IConnectionPoint, IConnectionPointTrait, IContextMenu, IEditController,
    IEditControllerTrait, IEventList, IEventListTrait, IHostApplication, IHostApplicationTrait,
    IMessage, IMessageTrait, IMidiLearn, IMidiMapping, IMidiMapping2, IMidiMappingTrait,
    IProgramListData, IProgramListDataTrait, IUnitData, IUnitDataTrait, IUnitHandler,
    IUnitHandler2, IUnitHandler2Trait, IUnitHandlerTrait, IUnitInfo, IUnitInfoTrait,
    LegacyMIDICCOutEvent, MediaTypes_, NoteOffEvent, NoteOnEvent, ParameterInfo, ProcessContext,
    ProcessContext_::StatesAndFlags_,
    ProcessData, ProcessSetup, ProgramListInfo, String128, SymbolicSampleSizes_, UnitInfo,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IBStream, IBStream_::IStreamSeekMode_, IBStreamTrait, IPlugView,
    IPlugViewTrait, IPluginBaseTrait, IPluginFactory, IPluginFactory2, IPluginFactory2Trait,
    IPluginFactory3, IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2,
    PFactoryInfo, TUID, ViewRect, char8, kInternalError, kInvalidArgument, kNoInterface,
    kResultFalse, kResultOk, kResultTrue, tresult,
};
use vst3::Steinberg::{IPlugFrame, IPlugFrameTrait};
use vst3::{Class, ComPtr, ComWrapper, Interface};

type GetPluginFactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;
type InitDllFn = unsafe extern "system" fn() -> bool;
type ExitDllFn = unsafe extern "system" fn() -> bool;

type DynLib = libloading::Library;

#[link(name = "ole32")]
unsafe extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> i32;
    fn OleUninitialize();
}

enum AttrValue {
    Int(i64),
    Float(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
}

struct ProbeAttributeList {
    values: Mutex<HashMap<usize, AttrValue>>,
}

impl ProbeAttributeList {
    fn new() -> Self {
        Self {
            values: Mutex::new(HashMap::new()),
        }
    }
}

impl Class for ProbeAttributeList {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for ProbeAttributeList {
    unsafe fn setInt(&self, id: AttrID, value: i64) -> tresult {
        self.values
            .lock()
            .map(|mut values| {
                values.insert(id as usize, AttrValue::Int(value));
                kResultOk
            })
            .unwrap_or(kInternalError)
    }

    unsafe fn getInt(&self, id: AttrID, value: *mut i64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        match self.values.lock().ok().and_then(|values| {
            values.get(&(id as usize)).and_then(|value| match value {
                AttrValue::Int(value) => Some(*value),
                _ => None,
            })
        }) {
            Some(found) => {
                *value = found;
                kResultTrue
            }
            None => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: AttrID, value: f64) -> tresult {
        self.values
            .lock()
            .map(|mut values| {
                values.insert(id as usize, AttrValue::Float(value));
                kResultOk
            })
            .unwrap_or(kInternalError)
    }

    unsafe fn getFloat(&self, id: AttrID, value: *mut f64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        match self.values.lock().ok().and_then(|values| {
            values.get(&(id as usize)).and_then(|value| match value {
                AttrValue::Float(value) => Some(*value),
                _ => None,
            })
        }) {
            Some(found) => {
                *value = found;
                kResultTrue
            }
            None => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: AttrID, string: *const u16) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut units = Vec::new();
        let mut index = 0;
        loop {
            let unit = *string.add(index);
            if unit == 0 {
                break;
            }
            units.push(unit);
            index += 1;
        }
        units.push(0);
        self.values
            .lock()
            .map(|mut values| {
                values.insert(id as usize, AttrValue::String(units));
                kResultOk
            })
            .unwrap_or(kInternalError)
    }

    unsafe fn getString(&self, id: AttrID, string: *mut u16, size: u32) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        match self.values.lock().ok().and_then(|values| {
            values.get(&(id as usize)).and_then(|value| match value {
                AttrValue::String(value) => Some(value.clone()),
                _ => None,
            })
        }) {
            Some(units) => {
                let count = (size as usize / 2).min(units.len());
                ptr::copy_nonoverlapping(units.as_ptr(), string, count);
                if count < units.len() && count > 0 {
                    *string.add(count - 1) = 0;
                }
                kResultTrue
            }
            None => kResultFalse,
        }
    }

    unsafe fn setBinary(&self, id: AttrID, data: *const c_void, size_in_bytes: u32) -> tresult {
        if data.is_null() && size_in_bytes != 0 {
            return kInvalidArgument;
        }
        let bytes = if size_in_bytes == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec()
        };
        self.values
            .lock()
            .map(|mut values| {
                values.insert(id as usize, AttrValue::Binary(bytes));
                kResultOk
            })
            .unwrap_or(kInternalError)
    }

    unsafe fn getBinary(
        &self,
        id: AttrID,
        data: *mut *const c_void,
        size_in_bytes: *mut u32,
    ) -> tresult {
        if data.is_null() || size_in_bytes.is_null() {
            return kInvalidArgument;
        }
        let values = self.values.lock().map_err(|_| kInternalError);
        let Ok(values) = values else {
            return kInternalError;
        };
        match values.get(&(id as usize)) {
            Some(AttrValue::Binary(bytes)) => {
                *data = bytes.as_ptr() as *const c_void;
                *size_in_bytes = bytes.len() as u32;
                kResultTrue
            }
            _ => kResultFalse,
        }
    }
}

struct ProbeMessage {
    message_id: Mutex<Vec<u8>>,
    attributes: ComWrapper<ProbeAttributeList>,
}

impl ProbeMessage {
    fn new() -> Self {
        Self {
            message_id: Mutex::new(b"\0".to_vec()),
            attributes: ComWrapper::new(ProbeAttributeList::new()),
        }
    }
}

impl Class for ProbeMessage {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for ProbeMessage {
    unsafe fn getMessageID(&self) -> FIDString {
        self.message_id
            .lock()
            .map(|id| id.as_ptr() as FIDString)
            .unwrap_or(ptr::null())
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        if id.is_null() {
            return;
        }
        let mut bytes = Vec::new();
        let mut index = 0;
        loop {
            let byte = *id.add(index) as u8;
            bytes.push(byte);
            if byte == 0 {
                break;
            }
            index += 1;
        }
        if let Ok(mut message_id) = self.message_id.lock() {
            *message_id = bytes;
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attributes
            .to_com_ptr::<IAttributeList>()
            .map(ComPtr::into_raw)
            .unwrap_or(ptr::null_mut())
    }
}

struct ProbeHost;

impl Class for ProbeHost {
    type Interfaces = (
        IHostApplication,
        IComponentHandler,
        IComponentHandler2,
        IComponentHandler3,
        IComponentHandlerBusActivation,
        IUnitHandler,
        IUnitHandler2,
    );
}

impl IHostApplicationTrait for ProbeHost {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let dst = unsafe { &mut *name };
        let len = dst.len();
        dst.fill(0);
        for (slot, unit) in dst
            .iter_mut()
            .take(len - 1)
            .zip("Motiflow VST3 Probe".encode_utf16())
        {
            *slot = unit;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut [std::ffi::c_char; 16],
        iid: *mut [std::ffi::c_char; 16],
        obj: *mut *mut c_void,
    ) -> tresult {
        if obj.is_null() || cid.is_null() || iid.is_null() {
            return kInvalidArgument;
        }
        *obj = ptr::null_mut();
        let cid_bytes = &*cid;
        let iid_bytes = &*iid;
        let matches = |expected: &[u8; 16]| {
            cid_bytes
                .iter()
                .zip(expected)
                .all(|(actual, expected)| *actual as u8 == *expected)
                && iid_bytes
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| *actual as u8 == *expected)
        };
        if matches(&IMessage::IID) {
            println!("[host] createInstance(IMessage)");
            let message = ComWrapper::new(ProbeMessage::new());
            if let Some(message) = message.to_com_ptr::<IMessage>() {
                *obj = message.into_raw() as *mut c_void;
                return kResultOk;
            }
        } else if matches(&IAttributeList::IID) {
            println!("[host] createInstance(IAttributeList)");
            let list = ComWrapper::new(ProbeAttributeList::new());
            if let Some(list) = list.to_com_ptr::<IAttributeList>() {
                *obj = list.into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        kNoInterface
    }
}

impl IComponentHandlerTrait for ProbeHost {
    unsafe fn beginEdit(&self, _id: u32) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, _id: u32, _value: f64) -> tresult {
        kResultOk
    }

    unsafe fn endEdit(&self, _id: u32) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, _flags: i32) -> tresult {
        kResultOk
    }
}

impl IComponentHandler2Trait for ProbeHost {
    unsafe fn setDirty(&self, _state: u8) -> tresult {
        kResultOk
    }

    unsafe fn requestOpenEditor(&self, _name: FIDString) -> tresult {
        kResultFalse
    }

    unsafe fn startGroupEdit(&self) -> tresult {
        kResultFalse
    }

    unsafe fn finishGroupEdit(&self) -> tresult {
        kResultFalse
    }
}

impl IComponentHandler3Trait for ProbeHost {
    unsafe fn createContextMenu(
        &self,
        _plug_view: *mut IPlugView,
        _param_id: *const u32,
    ) -> *mut IContextMenu {
        ptr::null_mut()
    }
}

impl IComponentHandlerBusActivationTrait for ProbeHost {
    unsafe fn requestBusActivation(
        &self,
        _media_type: i32,
        _direction: i32,
        _index: i32,
        _state: u8,
    ) -> tresult {
        kResultOk
    }
}

impl IUnitHandlerTrait for ProbeHost {
    unsafe fn notifyUnitSelection(&self, _unit_id: i32) -> tresult {
        kResultFalse
    }

    unsafe fn notifyProgramListChange(&self, _list_id: i32, _program_index: i32) -> tresult {
        kResultFalse
    }
}

impl IUnitHandler2Trait for ProbeHost {
    unsafe fn notifyUnitByBusChange(&self) -> tresult {
        kResultFalse
    }
}

struct ProbeEventList {
    events: Mutex<Vec<Event>>,
    count_calls: AtomicUsize,
    get_calls: AtomicUsize,
}

impl ProbeEventList {
    fn new(events: Vec<Event>) -> Self {
        Self {
            events: Mutex::new(events),
            count_calls: AtomicUsize::new(0),
            get_calls: AtomicUsize::new(0),
        }
    }

    fn stats(&self) -> (usize, usize) {
        (
            self.count_calls.load(Ordering::Relaxed),
            self.get_calls.load(Ordering::Relaxed),
        )
    }
}

impl Class for ProbeEventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for ProbeEventList {
    unsafe fn getEventCount(&self) -> i32 {
        self.count_calls.fetch_add(1, Ordering::Relaxed);
        self.events
            .lock()
            .map(|events| events.len() as i32)
            .unwrap_or(0)
    }

    unsafe fn getEvent(&self, index: i32, event: *mut Event) -> tresult {
        if event.is_null() || index < 0 {
            return kInvalidArgument;
        }
        let Ok(events) = self.events.lock() else {
            return kInternalError;
        };
        let Some(source) = events.get(index as usize) else {
            return kInvalidArgument;
        };
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        unsafe {
            *event = *source;
        }
        kResultOk
    }

    unsafe fn addEvent(&self, event: *mut Event) -> tresult {
        if event.is_null() {
            return kInvalidArgument;
        }
        let Ok(mut events) = self.events.lock() else {
            return kInternalError;
        };
        events.push(unsafe { *event });
        kResultOk
    }
}

struct StreamState {
    data: Vec<u8>,
    pos: usize,
}

struct ProbeStream {
    state: Mutex<StreamState>,
}

impl ProbeStream {
    fn new() -> Self {
        Self {
            state: Mutex::new(StreamState {
                data: Vec::new(),
                pos: 0,
            }),
        }
    }

    fn from_bytes(data: Vec<u8>) -> Self {
        Self {
            state: Mutex::new(StreamState { data, pos: 0 }),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.state
            .lock()
            .map(|state| state.data.clone())
            .unwrap_or_default()
    }
}

impl Class for ProbeStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for ProbeStream {
    unsafe fn read(
        &self,
        buffer: *mut c_void,
        num_bytes: i32,
        num_bytes_read: *mut i32,
    ) -> tresult {
        if buffer.is_null() || num_bytes_read.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let available = state.data.len().saturating_sub(state.pos);
        let count = available.min(num_bytes as usize);
        unsafe {
            ptr::copy_nonoverlapping(state.data.as_ptr().add(state.pos), buffer as *mut u8, count);
            *num_bytes_read = count as i32;
        }
        state.pos += count;
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: i32,
        num_bytes_written: *mut i32,
    ) -> tresult {
        if buffer.is_null() || num_bytes_written.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let count = num_bytes as usize;
        let end = state.pos.saturating_add(count);
        if state.data.len() < end {
            state.data.resize(end, 0);
        }
        unsafe {
            ptr::copy_nonoverlapping(
                buffer as *const u8,
                state.data.as_mut_ptr().add(state.pos),
                count,
            );
            *num_bytes_written = count as i32;
        }
        state.pos = end;
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        if result.is_null() {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let base = if mode == IStreamSeekMode_::kIBSeekSet {
            0
        } else if mode == IStreamSeekMode_::kIBSeekCur {
            state.pos as i64
        } else if mode == IStreamSeekMode_::kIBSeekEnd {
            state.data.len() as i64
        } else {
            return kInvalidArgument;
        };
        let target = (base + pos).max(0) as usize;
        state.pos = target.min(state.data.len());
        unsafe {
            *result = state.pos as i64;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        let Ok(state) = self.state.lock() else {
            return kInternalError;
        };
        unsafe {
            *pos = state.pos as i64;
        }
        kResultOk
    }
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

fn legacy_cc_event(offset: i32, controller: u8, value: u8) -> Event {
    let mut event: Event = unsafe { std::mem::zeroed() };
    event.sampleOffset = offset;
    event.flags = EventFlags_::kIsLive as u16;
    event.r#type = EventTypes_::kLegacyMIDICCOutEvent as u16;
    event.__field0.midiCCOut = LegacyMIDICCOutEvent {
        controlNumber: controller,
        channel: 0,
        value: value as i8,
        value2: 0,
    };
    event
}

struct ProbePlugFrame;

impl Class for ProbePlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for ProbePlugFrame {
    unsafe fn resizeView(&self, _view: *mut IPlugView, _new_size: *mut ViewRect) -> tresult {
        kResultOk
    }
}

fn flush_stdout() {
    let _ = io::stdout().flush();
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().map(PathBuf::from).ok_or(
        "用法：vst3-probe <plugin.vst3> [--editor] [--window [秒]] [--state <file>] [--save-state <file>]",
    )?;
    let mut open_editor = false;
    let mut open_window = false;
    let mut window_secs = 30u64;
    let mut external_state = None;
    let mut save_state = None;
    while let Some(arg) = args.next() {
        if arg == "--editor" {
            open_editor = true;
        } else if arg == "--window" {
            open_editor = true;
            open_window = true;
        } else if arg == "--window-secs" {
            window_secs = args
                .next()
                .and_then(|value| value.to_str().and_then(|text| text.parse().ok()))
                .ok_or("--window-secs 需要秒数")?;
        } else if arg == "--state" {
            external_state = Some(PathBuf::from(args.next().ok_or("--state 缺少文件路径")?));
        } else if arg == "--save-state" {
            save_state = Some(PathBuf::from(
                args.next().ok_or("--save-state 缺少文件路径")?,
            ));
        }
    }

    let ole_result = unsafe { OleInitialize(ptr::null_mut()) };
    println!("[probe] OleInitialize -> 0x{ole_result:08X}");
    println!("[probe] plugin: {}", path.display());
    println!("[probe] current exe: {:?}", std::env::current_exe()?);
    println!("[probe] cwd: {:?}", std::env::current_dir()?);

    // module 必须比所有 COM 对象活得更久。
    let module = unsafe { libloading::Library::new(&path)? };
    println!("[probe] module loaded");

    // VST3 的 InitDll 是可选的，但完整 Kontakt 插件需要它来初始化内部平台层。
    match unsafe { module.get::<InitDllFn>(b"InitDll\0") } {
        Ok(init_dll) => {
            let result = unsafe { init_dll() };
            println!("[probe] InitDll -> {result}");
        }
        Err(_) => println!("[probe] InitDll 不存在"),
    }

    let factory = unsafe { load_factory(&module)? };
    print_factory_info(&factory)?;
    let classes = enumerate_classes(&factory)?;
    if classes.is_empty() {
        return Err("工厂没有 class".into());
    }

    let host = ComWrapper::new(ProbeHost);
    let host_unknown = host
        .to_com_ptr::<FUnknown>()
        .ok_or("无法把 host application 转为 FUnknown")?;

    if let Some(factory3) = factory.cast::<IPluginFactory3>() {
        let result = unsafe { factory3.setHostContext(host_unknown.as_ptr()) };
        println!("[probe] IPluginFactory3::setHostContext -> {result}");
    } else {
        println!("[probe] factory 不支持 IPluginFactory3");
    }

    let mut attempted = 0usize;
    for (index, class) in classes.iter().enumerate() {
        println!(
            "\n[class {index}] {} {} cid={}",
            class.category, class.name, class.cid
        );
        if let Some(info2) = &class.info2 {
            println!(
                "  vendor={} version={} subcategories={}",
                info2.0, info2.1, info2.2
            );
        }
        if !class.category.contains("Audio Module Class") {
            println!("  skip: 不是 Audio Module Class");
            continue;
        }
        attempted += 1;
        if let Err(err) = instantiate_class(
            &factory,
            class,
            &host_unknown,
            open_editor,
            open_window,
            window_secs,
            external_state.as_deref(),
            save_state.as_deref(),
        ) {
            println!("  [FAIL] {err}");
        }
    }

    if attempted == 0 {
        return Err("没有可实例化的 Audio Module Class".into());
    }

    println!("\n[probe] done");
    if let Ok(exit_dll) = unsafe { module.get::<ExitDllFn>(b"ExitDll\0") } {
        let result = unsafe { exit_dll() };
        println!("[probe] ExitDll -> {result}");
    }
    // TestSynth 这类 Rust cdylib 在主动卸载时会崩；探针直接退出，保留映射交给 OS 回收。
    std::mem::forget(module);
    unsafe {
        OleUninitialize();
    }
    Ok(())
}

unsafe fn load_factory(module: &DynLib) -> Result<ComPtr<IPluginFactory>, Box<dyn Error>> {
    let get_factory = unsafe {
        *module
            .get::<GetPluginFactoryFn>(b"GetPluginFactory\0")
            .map_err(|err| format!("没有 GetPluginFactory: {err}"))?
    };
    println!("[probe] GetPluginFactory found");
    let raw = unsafe { get_factory() };
    if raw.is_null() {
        return Err("GetPluginFactory 返回 null".into());
    }
    println!("[probe] factory = {raw:p}");
    unsafe { ComPtr::from_raw(raw) }.ok_or_else(|| "factory 指针为 null".into())
}

fn print_factory_info(factory: &ComPtr<IPluginFactory>) -> Result<(), Box<dyn Error>> {
    let mut info: PFactoryInfo = unsafe { std::mem::zeroed() };
    let result = unsafe { factory.getFactoryInfo(&mut info) };
    println!(
        "[probe] factory info result={} vendor={} url={} email={} flags=0x{:x}",
        result,
        c_array_string(&info.vendor),
        c_array_string(&info.url),
        c_array_string(&info.email),
        info.flags
    );
    Ok(())
}

struct ClassEntry {
    cid: String,
    category: String,
    name: String,
    raw_cid: [c_char; 16],
    info2: Option<(String, String, String)>,
}

fn enumerate_classes(factory: &ComPtr<IPluginFactory>) -> Result<Vec<ClassEntry>, Box<dyn Error>> {
    let count = unsafe { factory.countClasses() };
    println!("[probe] class count = {count}");
    let factory2 = factory.cast::<IPluginFactory2>();
    if factory2.is_none() {
        println!("[probe] factory 不支持 IPluginFactory2");
    }

    let mut classes = Vec::new();
    for index in 0..count {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        let result = unsafe { factory.getClassInfo(index, &mut info) };
        if result != kResultOk {
            println!("[class {index}] getClassInfo failed: {result}");
            continue;
        }

        let info2 = factory2.as_ref().and_then(|factory2| {
            let mut info2: PClassInfo2 = unsafe { std::mem::zeroed() };
            let result = unsafe { factory2.getClassInfo2(index, &mut info2) };
            if result == kResultOk {
                Some((
                    c_array_string(&info2.vendor),
                    c_array_string(&info2.version),
                    c_array_string(&info2.subCategories),
                ))
            } else {
                None
            }
        });

        classes.push(ClassEntry {
            cid: cid_hex(&info.cid),
            category: c_array_string(&info.category),
            name: c_array_string(&info.name),
            raw_cid: info.cid,
            info2,
        });
    }
    Ok(classes)
}

fn instantiate_class(
    factory: &ComPtr<IPluginFactory>,
    class: &ClassEntry,
    host: &ComPtr<FUnknown>,
    open_editor: bool,
    open_window: bool,
    window_secs: u64,
    external_state: Option<&std::path::Path>,
    save_state: Option<&std::path::Path>,
) -> Result<(), Box<dyn Error>> {
    println!("  creating IComponent...");
    let component = create_instance(
        factory,
        &class.raw_cid,
        vst3::Steinberg::Vst::IComponent::IID,
    )?;
    let component = unsafe { ComPtr::<IComponent>::from_raw(component as *mut IComponent) }
        .ok_or("IComponent 为 null")?;

    println!("  IComponent acquired");
    let init = unsafe { component.initialize(host.as_ptr()) };
    println!(
        "  IComponent::initialize -> {init} (host={:p})",
        host.as_ptr()
    );
    if init != kResultOk {
        return Err(format!("IComponent::initialize failed: {init}").into());
    }

    let result = print_buses(&component);
    if let Err(err) = result {
        println!("  [bus] {err}");
    }
    activate_default_buses(&component);

    let audio = component
        .cast::<IAudioProcessor>()
        .ok_or("IComponent 不支持 IAudioProcessor")?;
    println!("  IAudioProcessor OK");

    let sample32 = unsafe { audio.canProcessSampleSize(SymbolicSampleSizes_::kSample32) };
    let sample64 = unsafe { audio.canProcessSampleSize(SymbolicSampleSizes_::kSample64) };
    println!(
        "  canProcessSampleSize: f32={} (result {sample32}), f64={} (result {sample64})",
        sample32 == kResultOk,
        sample64 == kResultOk
    );

    let controller = prepare_controller(factory, &component, host);
    let mut component_connection = None;
    let mut controller_connection = None;
    let mut external_state_loaded = false;
    match &controller {
        Ok(controller) => {
            // JUCE 把同一个 host context 既传给 initialize，也作为 IComponentHandler；
            // 不再另建一个 handler stub。
            if let Some(handler_ref) = host.cast::<IComponentHandler>() {
                let result = unsafe { controller.setComponentHandler(handler_ref.as_ptr()) };
                println!("  setComponentHandler(host) -> {result}");
            }
            component_connection = component.cast::<IConnectionPoint>();
            controller_connection = controller.cast::<IConnectionPoint>();
            match (&component_connection, &controller_connection) {
                (Some(component_cp), Some(controller_cp)) => {
                    let to_controller = unsafe { component_cp.connect(controller_cp.as_ptr()) };
                    let to_component = unsafe { controller_cp.connect(component_cp.as_ptr()) };
                    println!(
                        "  IConnectionPoint connect: component->controller={to_controller}, controller->component={to_component}"
                    );
                }
                _ => println!("  IConnectionPoint: 一方不支持，跳过 connect"),
            }

            if let Some(path) = external_state {
                match std::fs::read(path) {
                    Ok(bytes) => {
                        println!(
                            "  external state: {} ({} bytes)",
                            path.display(),
                            bytes.len()
                        );
                        let stream = ComWrapper::new(ProbeStream::from_bytes(bytes.clone()));
                        if let Some(stream_ptr) = stream.to_com_ptr::<IBStream>() {
                            let result = unsafe { component.setState(stream_ptr.as_ptr()) };
                            println!("  IComponent::setState(external) -> {result}");
                            external_state_loaded = result == kResultOk;
                            if result == kResultOk {
                                let controller_stream =
                                    ComWrapper::new(ProbeStream::from_bytes(bytes.clone()));
                                if let Some(controller_stream_ptr) =
                                    controller_stream.to_com_ptr::<IBStream>()
                                {
                                    let controller_result = unsafe {
                                        controller.setState(controller_stream_ptr.as_ptr())
                                    };
                                    println!(
                                        "  IEditController::setState(external) -> {controller_result}"
                                    );
                                }
                                if let Err(err) = sync_controller_state(controller, &bytes) {
                                    println!("  external controller state sync failed: {err}");
                                }
                            }
                        }
                    }
                    Err(err) => println!("  external state read failed: {err}"),
                }
            }

            match capture_component_state(&component) {
                Ok(state) => {
                    print_state_summary("component", &state);
                    if let Err(err) = sync_controller_state(controller, &state) {
                        println!("  controller state sync failed: {err}");
                    }
                }
                Err(err) => println!("  component state unavailable: {err}"),
            }
            let _ = capture_controller_state(controller);
            inspect_extended_interfaces(&component, controller);
        }
        Err(err) => println!("  [controller] {err}"),
    }

    if external_state_loaded {
        println!("  state 已注入，等待 3 秒观察 Kontakt 异步加载...");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }

    // 先在编辑器里加载音色，再在同一个进程/实例里跑 NoteOn。不要反过来跑空块。
    if let Ok(controller) = &controller {
        inspect_controller(
            controller,
            &component,
            &audio,
            open_editor,
            open_window,
            window_secs,
            save_state,
        );
    }
    run_silent_block(&audio, &component)?;

    println!("  shutting down processing...");
    unsafe {
        audio.setProcessing(0);
        component.setActive(0);
    }

    if let (Some(component_cp), Some(controller_cp)) =
        (&component_connection, &controller_connection)
    {
        unsafe {
            component_cp.disconnect(controller_cp.as_ptr());
            controller_cp.disconnect(component_cp.as_ptr());
        }
    }

    if let Ok(controller) = controller {
        unsafe {
            controller.terminate();
        }
    }
    let terminate = unsafe { component.terminate() };
    println!("  IComponent::terminate -> {terminate}");
    Ok(())
}

fn create_instance(
    factory: &ComPtr<IPluginFactory>,
    cid: &[c_char; 16],
    iid: [u8; 16],
) -> Result<*mut c_void, Box<dyn Error>> {
    let mut obj: *mut c_void = ptr::null_mut();
    let result = unsafe {
        factory.createInstance(
            cid.as_ptr() as FIDString,
            iid.as_ptr() as FIDString,
            &mut obj,
        )
    };
    if result != kResultOk || obj.is_null() {
        return Err(format!("createInstance result={result} obj={obj:p}").into());
    }
    Ok(obj)
}

fn print_state_summary(label: &str, bytes: &[u8]) {
    println!("  {label} state = {} bytes", bytes.len());
    let mut found = 0;
    let mut current = Vec::new();
    for byte in bytes.iter().copied().chain(std::iter::once(0)) {
        if (0x20..=0x7e).contains(&byte) {
            current.push(byte);
            continue;
        }
        if current.len() >= 4 {
            let text = String::from_utf8_lossy(&current);
            if text.contains("nki")
                || text.contains("Kontakt")
                || text.contains("NKI")
                || text.contains(".wav")
                || text.contains("Libraries")
            {
                println!("    string: {text}");
                found += 1;
                if found >= 20 {
                    break;
                }
            }
        }
        current.clear();
    }
    if found == 0 {
        println!("    （没有发现路径/乐器名片段）");
    }
}

fn capture_component_state(component: &ComPtr<IComponent>) -> Result<Vec<u8>, Box<dyn Error>> {
    let stream = ComWrapper::new(ProbeStream::new());
    let stream_ptr = stream.to_com_ptr::<IBStream>().ok_or("无法创建 IBStream")?;
    println!("  IComponent::getState...");
    flush_stdout();
    let result = unsafe { component.getState(stream_ptr.as_ptr()) };
    flush_stdout();
    let bytes = stream.bytes();
    println!("  IComponent::getState -> {result}, {} bytes", bytes.len());
    if result != kResultOk && result != kResultTrue {
        return Err(format!("IComponent::getState failed: {result}").into());
    }
    Ok(bytes)
}

fn sync_controller_state(
    controller: &ComPtr<IEditController>,
    component_state: &[u8],
) -> Result<(), Box<dyn Error>> {
    // 即使 component state 为空也要调用一次 setComponentState；VST3 宿主就是这样初始化
    // controller 的，跳过会让部分插件在 createView 时解引用未初始化状态。
    let stream = ComWrapper::new(ProbeStream::from_bytes(component_state.to_vec()));
    let stream_ptr = stream
        .to_com_ptr::<IBStream>()
        .ok_or("无法创建 state IBStream")?;
    println!("  IEditController::setComponentState...");
    flush_stdout();
    let result = unsafe { controller.setComponentState(stream_ptr.as_ptr()) };
    flush_stdout();
    println!("  IEditController::setComponentState -> {result}");
    Ok(())
}

fn capture_controller_state(controller: &ComPtr<IEditController>) -> Option<Vec<u8>> {
    let stream = ComWrapper::new(ProbeStream::new());
    let Some(stream_ptr) = stream.to_com_ptr::<IBStream>() else {
        println!("  IEditController::getState -> 无法创建 IBStream");
        return None;
    };
    println!("  IEditController::getState...");
    flush_stdout();
    let result = unsafe { controller.getState(stream_ptr.as_ptr()) };
    flush_stdout();
    let bytes = stream.bytes();
    println!(
        "  IEditController::getState -> {result}, {} bytes",
        bytes.len()
    );
    if result == kResultOk || result == kResultTrue {
        print_state_summary("controller", &bytes);
        Some(bytes)
    } else {
        None
    }
}

fn save_state_pair(
    component: &ComPtr<IComponent>,
    controller: &ComPtr<IEditController>,
    path: &std::path::Path,
) {
    if let Ok(bytes) = capture_component_state(component) {
        match std::fs::write(path, &bytes) {
            Ok(()) => println!(
                "    saved component state: {} ({} bytes)",
                path.display(),
                bytes.len()
            ),
            Err(err) => println!("    save component state failed: {err}"),
        }
    }
    if let Some(controller_bytes) = capture_controller_state(controller) {
        let controller_path = path.with_file_name(format!(
            "{}.controller",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("controller.state")
        ));
        match std::fs::write(&controller_path, &controller_bytes) {
            Ok(()) => println!(
                "    saved controller state: {} ({} bytes)",
                controller_path.display(),
                controller_bytes.len()
            ),
            Err(err) => println!("    save controller state failed: {err}"),
        }
    }
}

fn inspect_extended_interfaces(
    component: &ComPtr<IComponent>,
    controller: &ComPtr<IEditController>,
) {
    for (label, unit_info, program_data, unit_data, midi_learn) in [
        (
            "component",
            component.cast::<IUnitInfo>(),
            component.cast::<IProgramListData>(),
            component.cast::<IUnitData>(),
            component.cast::<IMidiLearn>(),
        ),
        (
            "controller",
            controller.cast::<IUnitInfo>(),
            controller.cast::<IProgramListData>(),
            controller.cast::<IUnitData>(),
            controller.cast::<IMidiLearn>(),
        ),
    ] {
        println!(
            "  {label} IUnitInfo={} IProgramListData={} IUnitData={} IMidiLearn={}",
            unit_info.is_some(),
            program_data.is_some(),
            unit_data.is_some(),
            midi_learn.is_some()
        );
        if let Some(unit_info) = unit_info {
            let unit_count = unsafe { unit_info.getUnitCount() };
            let selected = unsafe { unit_info.getSelectedUnit() };
            let list_count = unsafe { unit_info.getProgramListCount() };
            println!("    units={unit_count} selected={selected} program_lists={list_count}");
            for index in 0..unit_count.min(4) {
                let mut info: UnitInfo = unsafe { std::mem::zeroed() };
                let result = unsafe { unit_info.getUnitInfo(index, &mut info) };
                if result == kResultOk {
                    println!(
                        "      unit {index}: id={} parent={} name={} program_list={}",
                        info.id,
                        info.parentUnitId,
                        utf16_string(&info.name),
                        info.programListId
                    );
                }
            }
            for index in 0..list_count.min(4) {
                let mut info: ProgramListInfo = unsafe { std::mem::zeroed() };
                let result = unsafe { unit_info.getProgramListInfo(index, &mut info) };
                if result == kResultOk {
                    println!(
                        "      program list {index}: id={} name={} count={}",
                        info.id,
                        utf16_string(&info.name),
                        info.programCount
                    );
                    for program in 0..info.programCount.min(5) {
                        let mut name: String128 = unsafe { std::mem::zeroed() };
                        let result =
                            unsafe { unit_info.getProgramName(info.id, program, &mut name) };
                        if result == kResultOk {
                            println!("        program {program}: {}", utf16_string(&name));
                        }
                    }
                }
            }
        }
        if let Some(program_data) = program_data {
            println!(
                "    IProgramListData::programDataSupported(0) = {}",
                unsafe { program_data.programDataSupported(0) }
            );
        }
        if let Some(unit_data) = unit_data {
            println!("    IUnitData::unitDataSupported(0) = {}", unsafe {
                unit_data.unitDataSupported(0)
            });
        }
    }
}

fn print_buses(component: &ComPtr<IComponent>) -> Result<(), Box<dyn Error>> {
    for (label, media, direction) in [
        ("audio input", MediaTypes_::kAudio, BusDirections_::kInput),
        ("audio output", MediaTypes_::kAudio, BusDirections_::kOutput),
        ("event input", MediaTypes_::kEvent, BusDirections_::kInput),
        ("event output", MediaTypes_::kEvent, BusDirections_::kOutput),
    ] {
        let count = unsafe { component.getBusCount(media, direction) };
        println!("  {label} buses = {count}");
        for index in 0..count {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            let result = unsafe { component.getBusInfo(media, direction, index, &mut info) };
            println!(
                "    [{label} {index}] result={result} channels={} type={} flags=0x{:x} name={}",
                info.channelCount,
                if info.busType == BusTypes_::kMain {
                    "main"
                } else {
                    "aux"
                },
                info.flags,
                utf16_string(&info.name),
            );
        }
    }
    Ok(())
}

fn activate_default_buses(component: &ComPtr<IComponent>) {
    for (label, media, direction) in [
        ("audio input", MediaTypes_::kAudio, BusDirections_::kInput),
        ("audio output", MediaTypes_::kAudio, BusDirections_::kOutput),
        ("event input", MediaTypes_::kEvent, BusDirections_::kInput),
        ("event output", MediaTypes_::kEvent, BusDirections_::kOutput),
    ] {
        let count = unsafe { component.getBusCount(media, direction) };
        for index in 0..count {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            let result = unsafe { component.getBusInfo(media, direction, index, &mut info) };
            if result == kResultOk && info.flags & 1 != 0 {
                let result = unsafe { component.activateBus(media, direction, index, 1) };
                if result != kResultOk {
                    println!("  {label} {index} default activate -> {result}");
                }
            }
        }
    }
    println!("  default-active buses activated");
}

fn prepare_controller(
    factory: &ComPtr<IPluginFactory>,
    component: &ComPtr<IComponent>,
    host: &ComPtr<FUnknown>,
) -> Result<ComPtr<IEditController>, Box<dyn Error>> {
    let mut controller_cid = [0 as c_char; 16];
    let result = unsafe { component.getControllerClassId(&mut controller_cid) };
    println!(
        "  getControllerClassId -> {result} {}",
        cid_hex(&controller_cid)
    );

    if result == kResultOk && controller_cid.iter().any(|byte| *byte != 0) {
        let raw = create_instance(
            factory,
            &controller_cid,
            vst3::Steinberg::Vst::IEditController::IID,
        )?;
        let controller =
            unsafe { ComPtr::<IEditController>::from_raw(raw as *mut IEditController) }
                .ok_or("IEditController 为 null")?;
        let init = unsafe { controller.initialize(host.as_ptr()) };
        println!("  IEditController::initialize -> {init}");
        if init != kResultOk {
            return Err(format!("IEditController::initialize failed: {init}").into());
        }
        return Ok(controller);
    }

    component
        .cast::<IEditController>()
        .ok_or_else(|| "没有独立 controller，component 也不是 IEditController".into())
}

fn inspect_controller(
    controller: &ComPtr<IEditController>,
    component: &ComPtr<IComponent>,
    audio: &ComPtr<IAudioProcessor>,
    open_editor: bool,
    open_window: bool,
    window_secs: u64,
    save_state: Option<&std::path::Path>,
) {
    let count = unsafe { controller.getParameterCount() };
    println!("  controller params = {count}");
    let limit = if std::env::var_os("VST3_PROBE_ALL_PARAMS").is_some() {
        count
    } else {
        count.min(8)
    };
    for index in 0..limit {
        let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
        let result = unsafe { controller.getParameterInfo(index, &mut info) };
        if result == kResultOk {
            println!(
                "    param {index}: id={} flags=0x{:x} default={} title={}",
                info.id,
                info.flags,
                info.defaultNormalizedValue,
                utf16_string(&info.title)
            );
        }
    }

    for (label, mapping, mapping2) in [
        (
            "component",
            component.cast::<IMidiMapping>(),
            component.cast::<IMidiMapping2>(),
        ),
        (
            "controller",
            controller.cast::<IMidiMapping>(),
            controller.cast::<IMidiMapping2>(),
        ),
    ] {
        println!(
            "  {label} IMidiMapping={} IMidiMapping2={}",
            mapping.is_some(),
            mapping2.is_some()
        );
        let Some(mapping) = mapping else {
            continue;
        };
        for cc in [1u16, 11, 64, 120, 123] {
            let mut param_id = 0u32;
            let result =
                unsafe { mapping.getMidiControllerAssignment(0, 0, cc as i16, &mut param_id) };
            println!("    CC {cc} -> result={result} param={param_id}");
        }
        // VST3 的 Pitch Bend 在 ControllerNumbers 里是 kPitchBend (= 129)。
        let mut bend_id = 0u32;
        let bend_result =
            unsafe { mapping.getMidiControllerAssignment(0, 0, 128 + 1, &mut bend_id) };
        println!("    Bend(129) -> result={bend_result} param={bend_id}");
    }

    if !open_editor {
        println!("  editor: skipped (加 --editor 单独测)");
        return;
    }

    let parent = if open_window {
        win32::create_window("Motiflow VST3 Probe - Kontakt")
    } else {
        None
    };
    if open_window {
        println!("  Win32 parent hwnd = {parent:?}");
    }

    let frame = ComWrapper::new(ProbePlugFrame);
    let frame_ptr = frame.to_com_ptr::<IPlugFrame>();
    println!("  createView(editor)...");
    flush_stdout();
    let raw_view = unsafe { controller.createView(b"editor\0".as_ptr() as FIDString) };
    flush_stdout();
    if raw_view.is_null() {
        println!("  createView(editor) -> null");
        if let Some(parent) = parent {
            win32::destroy_window(parent);
        }
        return;
    }
    println!("  createView(editor) -> {raw_view:p}");
    let view = unsafe { ComPtr::<IPlugView>::from_raw(raw_view) };
    if let Some(view) = view {
        let supported = unsafe { view.isPlatformTypeSupported(vst3::Steinberg::kPlatformTypeHWND) };
        let set_frame = match &frame_ptr {
            Some(frame_ptr) => unsafe { view.setFrame(frame_ptr.as_ptr()) },
            None => kInternalError,
        };
        println!("    setFrame -> {set_frame}");
        let mut rect: ViewRect = unsafe { std::mem::zeroed() };
        let size_before = unsafe { view.getSize(&mut rect) };
        let can_resize = unsafe { view.canResize() };
        println!(
            "    HWND supported={supported} canResize={can_resize} size(before attach) result={size_before} {}x{}",
            rect.right - rect.left,
            rect.bottom - rect.top
        );

        if let Some(parent) = parent {
            let attached = unsafe { view.attached(parent, b"HWND\0".as_ptr() as FIDString) };
            println!("    attached(HWND) -> {attached}");
            if attached == kResultOk {
                let mut attached_rect: ViewRect = unsafe { std::mem::zeroed() };
                let attached_size = unsafe { view.getSize(&mut attached_rect) };
                println!(
                    "    size(after attach) result={attached_size} {}x{}",
                    attached_rect.right - attached_rect.left,
                    attached_rect.bottom - attached_rect.top
                );
                println!("    pumping Win32 messages for {window_secs}s...");
                flush_stdout();
                win32::pump_for(window_secs.saturating_mul(1000));
                if let Some(path) = save_state {
                    println!("    stopping processing and deactivating before getState...");
                    unsafe {
                        audio.setProcessing(0);
                        component.setActive(0);
                    }
                    save_state_pair(component, controller, path);
                }
                unsafe {
                    view.removed();
                }
                if let Some(path) = save_state {
                    let closed_path = path.with_file_name(format!(
                        "{}.closed",
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("closed.state")
                    ));
                    println!("    capturing state after view.removed...");
                    save_state_pair(component, controller, &closed_path);
                }
            }
            win32::destroy_window(parent);
        }
    }
}

fn run_silent_block(
    audio: &ComPtr<IAudioProcessor>,
    component: &ComPtr<IComponent>,
) -> Result<(), Box<dyn Error>> {
    let mut setup = ProcessSetup {
        processMode: vst3::Steinberg::Vst::ProcessModes_::kRealtime,
        symbolicSampleSize: SymbolicSampleSizes_::kSample32,
        maxSamplesPerBlock: 512,
        sampleRate: 48_000.0,
    };
    let setup_result = unsafe { audio.setupProcessing(&mut setup) };
    println!("  setupProcessing(f32, 512, 48k) -> {setup_result}");
    if setup_result != kResultOk {
        return Err(format!("setupProcessing failed: {setup_result}").into());
    }

    let out_count = unsafe { component.getBusCount(MediaTypes_::kAudio, BusDirections_::kOutput) };
    if out_count < 1 {
        return Err("没有音频输出总线".into());
    }

    unsafe {
        component.setIoMode(vst3::Steinberg::Vst::IoModes_::kSimple);
    }

    let active = unsafe { component.setActive(1) };
    println!("  setActive(1) -> {active}");

    let latency = unsafe { audio.getLatencySamples() };
    let tail = unsafe { audio.getTailSamples() };
    println!("  latency={latency} samples, tail={tail} samples");

    let processing = unsafe { audio.setProcessing(1) };
    println!("  setProcessing(1) -> {processing}");

    let frames = 512usize;
    let total_blocks = 32usize;
    // Kontakt 把 32 路输出都报告为 default-active；process 必须给出同样数量的 bus 数组。
    let mut bus_channels: Vec<Vec<Vec<f32>>> = Vec::with_capacity(out_count as usize);
    for index in 0..out_count {
        let mut info: BusInfo = unsafe { std::mem::zeroed() };
        let result = unsafe {
            component.getBusInfo(
                MediaTypes_::kAudio,
                BusDirections_::kOutput,
                index,
                &mut info,
            )
        };
        let channel_count = if result == kResultOk {
            info.channelCount.clamp(0, 16) as usize
        } else {
            0
        };
        bus_channels.push(vec![vec![0.0f32; frames]; channel_count]);
    }
    let mut bus_ptrs: Vec<Vec<*mut f32>> = bus_channels
        .iter_mut()
        .map(|channels| {
            channels
                .iter_mut()
                .map(|channel| channel.as_mut_ptr())
                .collect()
        })
        .collect();
    let mut output_buses: Vec<AudioBusBuffers> = bus_ptrs
        .iter_mut()
        .enumerate()
        .map(|(index, ptrs)| AudioBusBuffers {
            numChannels: bus_channels[index].len() as i32,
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
    println!(
        "  process output buses = {}, bus0 channels={}",
        output_buses.len(),
        bus_channels[0].len()
    );

    let mut context: ProcessContext = unsafe { std::mem::zeroed() };
    context.state = (StatesAndFlags_::kPlaying
        | StatesAndFlags_::kProjectTimeMusicValid
        | StatesAndFlags_::kTempoValid
        | StatesAndFlags_::kTimeSigValid
        | StatesAndFlags_::kContTimeValid) as u32;
    context.sampleRate = 48_000.0;
    context.tempo = 120.0;
    context.timeSigNumerator = 4;
    context.timeSigDenominator = 4;

    let mut total_peak = 0.0f32;
    let mut nonzero_blocks = 0usize;
    let started = Instant::now();
    for block in 0..total_blocks {
        for bus in &mut bus_channels {
            for channel in bus {
                channel.fill(0.0);
            }
        }
        let events = match block {
            0 => vec![
                legacy_cc_event(0, 64, 127),
                legacy_cc_event(0, 1, 64),
                legacy_cc_event(0, 11, 100),
                note_on_event(0, 60, 100),
            ],
            24 => vec![note_off_event(0, 60)],
            _ => Vec::new(),
        };
        let event_count = events.len();
        let event_list = ComWrapper::new(ProbeEventList::new(events));
        let event_ptr = event_list
            .to_com_ptr::<IEventList>()
            .ok_or("无法创建 IEventList")?;

        context.projectTimeSamples = (block * frames) as i64;
        context.continousTimeSamples = (block * frames) as i64;
        context.projectTimeMusic = (block * frames) as f64 / 48_000.0 * 2.0;
        context.barPositionMusic = 0.0;

        let mut data = ProcessData {
            processMode: vst3::Steinberg::Vst::ProcessModes_::kRealtime,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32,
            numSamples: frames as i32,
            numInputs: 0,
            numOutputs: output_buses.len() as i32,
            inputs: ptr::null_mut(),
            outputs: output_buses.as_mut_ptr(),
            inputParameterChanges: ptr::null_mut(),
            outputParameterChanges: ptr::null_mut(),
            inputEvents: event_ptr.as_ptr(),
            outputEvents: ptr::null_mut(),
            processContext: &mut context,
        };

        let result = unsafe { audio.process(&mut data) };
        if result != kResultOk {
            println!("  block {block}: process -> {result}");
            break;
        }
        let peak = bus_channels
            .iter()
            .flat_map(|bus| bus.iter())
            .flat_map(|channel| channel.iter())
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        total_peak = total_peak.max(peak);
        if peak > 0.0 {
            nonzero_blocks += 1;
        }
        let (count_calls, get_calls) = event_list.stats();
        if block == 0 || block == 24 || block == total_blocks - 1 {
            println!(
                "  block {block}: events={event_count} peak={peak:.6} eventlist(getEventCount={count_calls}, getEvent={get_calls}) processing={:?}",
                started.elapsed()
            );
        }
    }
    println!(
        "  note/CC 注入完成：{total_blocks} 块，非零输出块={nonzero_blocks}，总峰值={total_peak:.6}"
    );
    Ok(())
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::ptr;
    use std::time::{Duration, Instant};

    type Hwnd = *mut c_void;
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
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
        l_private: u32,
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
        fn PeekMessageW(
            msg: *mut Msg,
            hwnd: Hwnd,
            filter_min: u32,
            filter_max: u32,
            remove: u32,
        ) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
        fn LoadCursorW(instance: Hinstance, name: Lpcwstr) -> Hcursor;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: Lpcwstr) -> Hinstance;
    }

    unsafe extern "system" fn wndproc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        const WM_CLOSE: u32 = 0x0010;
        const WM_DESTROY: u32 = 0x0002;
        match msg {
            WM_CLOSE => {
                unsafe { DestroyWindow(hwnd) };
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn create_window(title: &str) -> Option<Hwnd> {
        let class_name: Vec<u16> = "MotiflowVst3Probe\0".encode_utf16().collect();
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
        let atom = unsafe { RegisterClassW(&class) };
        if atom == 0 {
            // 1410 = class already registered；探针每次只注册一次，仍继续尝试建窗。
            println!("  Win32 RegisterClassW -> 0 (可能已注册)");
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0x10CF0000, // WS_OVERLAPPEDWINDOW | WS_VISIBLE
                100,
                100,
                900,
                700,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            ShowWindow(hwnd, 5);
            UpdateWindow(hwnd);
        }
        Some(hwnd)
    }

    pub fn pump_for(millis: u64) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(millis) {
            let mut msg: Msg = unsafe { std::mem::zeroed() };
            while unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) } != 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn destroy_window(hwnd: Hwnd) {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
mod win32 {
    use std::ffi::c_void;

    pub fn create_window(_title: &str) -> Option<*mut c_void> {
        None
    }
    pub fn pump_for(_millis: u64) {}
    pub fn destroy_window(_hwnd: *mut c_void) {}
}

fn c_array_string(array: &[char8]) -> String {
    let bytes: Vec<u8> = array
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn utf16_string(array: &[u16]) -> String {
    let units: Vec<u16> = array
        .iter()
        .take_while(|unit| **unit != 0)
        .copied()
        .collect();
    String::from_utf16_lossy(&units)
}

fn cid_hex(cid: &[c_char; 16]) -> String {
    cid.iter()
        .map(|byte| format!("{:02X}", *byte as u8))
        .collect::<Vec<_>>()
        .join("")
}
