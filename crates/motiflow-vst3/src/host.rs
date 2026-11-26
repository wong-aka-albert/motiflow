//! VST3 宿主侧上下文。
//!
//! 这里刻意只保留一个对象：JUCE 把 `IHostApplication`、`IComponentHandler*`
//! 和 `IUnitHandler` 放在同一个 COM 对象里，并把它同时传给 `initialize()` 和
//! `setComponentHandler()`。拆成多个对象会让 Kontakt 的编辑器初始化路径崩。

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Mutex;

use vst3::Steinberg::Vst::{
    IAttributeList, IAttributeList_::AttrID, IAttributeListTrait, IComponentHandler,
    IComponentHandler2, IComponentHandler2Trait, IComponentHandler3, IComponentHandler3Trait,
    IComponentHandlerBusActivation, IComponentHandlerBusActivationTrait, IComponentHandlerTrait,
    IContextMenu, IHostApplication, IHostApplicationTrait, IMessage, IMessageTrait, IUnitHandler,
    IUnitHandler2, IUnitHandler2Trait, IUnitHandlerTrait, String128,
};
use vst3::Steinberg::{
    FIDString, IPlugView, kInternalError, kInvalidArgument, kNoInterface, kResultFalse, kResultOk,
    kResultTrue, tresult,
};
use vst3::{Class, ComPtr, ComWrapper, Interface};

pub struct HostContext;

impl Drop for HostContext {
    fn drop(&mut self) {
        if std::env::var_os("MOTIFLOW_VST3_TRACE").is_some() {
            eprintln!("[vst3] HostContext dropped");
        }
    }
}

enum AttrValue {
    Int(i64),
    Float(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
}

struct AttributeList {
    values: Mutex<HashMap<usize, AttrValue>>,
}

impl AttributeList {
    fn new() -> Self {
        Self {
            values: Mutex::new(HashMap::new()),
        }
    }
}

impl Class for AttributeList {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for AttributeList {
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
        let Ok(values) = self.values.lock() else {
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

struct Message {
    message_id: Mutex<Vec<u8>>,
    attributes: ComWrapper<AttributeList>,
}

impl Message {
    fn new() -> Self {
        Self {
            message_id: Mutex::new(b"\0".to_vec()),
            attributes: ComWrapper::new(AttributeList::new()),
        }
    }
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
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

impl Class for HostContext {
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

impl IHostApplicationTrait for HostContext {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let dst = unsafe { &mut *name };
        let len = dst.len();
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(len - 1).zip("Motiflow".encode_utf16()) {
            *slot = unit;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut [c_char; 16],
        iid: *mut [c_char; 16],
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
            if std::env::var_os("MOTIFLOW_VST3_TRACE").is_some() {
                eprintln!("[vst3] host createInstance(IMessage)");
            }
            let message = ComWrapper::new(Message::new());
            if let Some(message) = message.to_com_ptr::<IMessage>() {
                *obj = message.into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        // processor 与 controller 之间传消息时，插件会向宿主申请属性表。
        // 少了这一支，部分插件（Kontakt 的 resource 同步）会直接放弃同步。
        if matches(&IAttributeList::IID) {
            if std::env::var_os("MOTIFLOW_VST3_TRACE").is_some() {
                eprintln!("[vst3] host createInstance(IAttributeList)");
            }
            let list = ComWrapper::new(AttributeList::new());
            if let Some(list) = list.to_com_ptr::<IAttributeList>() {
                *obj = list.into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        kNoInterface
    }
}

impl IComponentHandlerTrait for HostContext {
    unsafe fn beginEdit(&self, _id: u32) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, _id: u32, _value: f64) -> tresult {
        // 参数变化意味着插件状态已经和工程保存点不同。
        crate::mark_plugin_edited();
        kResultOk
    }

    unsafe fn endEdit(&self, _id: u32) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, _flags: i32) -> tresult {
        crate::mark_plugin_edited();
        kResultOk
    }
}

impl IComponentHandler2Trait for HostContext {
    unsafe fn setDirty(&self, state: u8) -> tresult {
        if state != 0 {
            crate::mark_plugin_edited();
        }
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

impl IComponentHandler3Trait for HostContext {
    unsafe fn createContextMenu(
        &self,
        _plug_view: *mut IPlugView,
        _param_id: *const u32,
    ) -> *mut IContextMenu {
        ptr::null_mut()
    }
}

impl IComponentHandlerBusActivationTrait for HostContext {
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

impl IUnitHandlerTrait for HostContext {
    unsafe fn notifyUnitSelection(&self, _unit_id: i32) -> tresult {
        kResultFalse
    }

    unsafe fn notifyProgramListChange(&self, _list_id: i32, _program_index: i32) -> tresult {
        kResultFalse
    }
}

impl IUnitHandler2Trait for HostContext {
    unsafe fn notifyUnitByBusChange(&self) -> tresult {
        kResultFalse
    }
}
