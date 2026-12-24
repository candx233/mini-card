//! 音频端点模型 + COM 胶水（MMDevice 枚举器 / IPolicyConfig / 音量与设备回调）。
//!
//! 所有 COM 对象及回调只由 worker 线程创建、注销、释放；回调只向 worker 投递
//! `CbMsg`，不直接读写快照，也不回写音量。

use std::ffi::c_void;
use std::sync::mpsc;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eConsole, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Variant::{VARENUM, VT_BSTR, VT_LPWSTR};
use windows_core::{implement, IUnknown, Interface, GUID, HRESULT, PCWSTR};

use super::win::wide_str;
use super::CbMsg;

/// 一个音频端点（UI 列表行）。
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEndpoint {
    /// 系统端点 id（只存内存，不落盘不进日志）
    pub id: String,
    pub name: String,
    pub is_input: bool,
    /// 是否是该 flow 的默认设备（eConsole 口径，与任务栏音量图标跟随的那个一致）
    pub is_default: bool,
}

/// 音频子状态（快照的一部分）。
#[derive(Debug, Clone, Default)]
pub struct AudioState {
    /// worker 已起来且枚举器可用
    pub ready: bool,
    /// 当前默认输出设备名（面板头部的「当前设备」）
    pub out_name: Option<String>,
    pub in_name: Option<String>,
    pub out_id: Option<String>,
    pub in_id: Option<String>,
    /// 默认输出主音量 0..1；None = 还没读到过
    pub volume: Option<f32>,
    pub muted: bool,
    /// 面板打开时才填的完整列表（outputs/inputs 同为该 flow 的 ACTIVE 端点）
    pub outputs: Vec<AudioEndpoint>,
    pub inputs: Vec<AudioEndpoint>,
    /// 完整列表是否已建（建过之后设备事件会保持新鲜；没建过则继续不建，省 COM 调用）
    pub endpoints_loaded: bool,
    /// IPolicyConfig 配对路径是否可用；验证失败后置 false，面板据此隐藏设备行走降级
    pub switch_supported: bool,
    /// 音量回调是否注册成功（false = 走 500ms 兜底轮询）
    pub callback_ok: bool,
}

/// 音量档位（E3 阈值，边界在此钉住）：0=静音，1=低（<33%），2=中（33–66%），3=高（>66%）。
pub fn volume_tier(volume: f32, muted: bool) -> u8 {
    if muted || volume <= 0.0 {
        return 0;
    }
    if volume < 0.33 {
        1
    } else if volume <= 0.66 {
        2
    } else {
        3
    }
}

// ------------------------------------------------------------------ 小工具（照 E0 探针）

/// windows 0.62.2 无此常量；GUID 在 SDK `um\mmdeviceapi.h` 核实（E0 台架记录第 1 项）。
pub(super) const CLSID_MMDEVICEENUMERATOR: GUID =
    GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
/// IPolicyConfig（Win7+ 配对）：CLSID 与 IID 必须配对，枚举器 QI 整条路 E_NOINTERFACE（E0 #8/#9/#10）。
const CLSID_POLICYCONFIGCLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICYCONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

pub(super) fn device_id(dev: &IMMDevice) -> Option<String> {
    match unsafe { dev.GetId() } {
        Ok(p) => {
            let s = wide_str(p.0);
            unsafe { CoTaskMemFree(Some(p.0 as *mut c_void)) };
            Some(s)
        }
        Err(_) => None,
    }
}

pub(super) fn device_name(dev: &IMMDevice) -> Option<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let mut pv = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;
    let vt: VARENUM = unsafe { pv.Anonymous.Anonymous.vt };
    let name = if vt == VT_LPWSTR {
        wide_str(unsafe { pv.Anonymous.Anonymous.Anonymous.pwszVal }.0)
    } else if vt == VT_BSTR {
        let b = unsafe { &*pv.Anonymous.Anonymous.Anonymous.bstrVal };
        wide_str(b.as_ptr())
    } else {
        String::new()
    };
    let _ = unsafe { PropVariantClear(&mut pv) };
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

pub(super) fn read_volume(ep: &IAudioEndpointVolume) -> (Option<f32>, Option<bool>) {
    let v = unsafe { ep.GetMasterVolumeLevelScalar() }.ok();
    let m = unsafe { ep.GetMute() }.ok().map(|b| b.0 != 0);
    (v, m)
}

// IPolicyConfig 手写 vtable（无 windows-rs 绑定，按 E0 台架验证过的方式移植）
type GetMixFormatFn = unsafe extern "system" fn(*mut c_void, PCWSTR, *mut *mut c_void) -> HRESULT;
type SetDefaultFn = unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT;

fn vtbl_slot<T>(obj: *mut c_void, idx: usize) -> T {
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let p = *vtbl.add(idx);
        std::mem::transmute_copy(&p)
    }
}

/// CoCreate IPolicyConfig 并用 slot3 GetMixFormat 验证布局；验证不过返回 None（绝不盲调 slot13）。
pub(super) fn policy_open(probe_id: &str) -> Option<*mut c_void> {
    let unk: IUnknown =
        unsafe { CoCreateInstance(&CLSID_POLICYCONFIGCLIENT, None, CLSCTX_ALL) }.ok()?;
    let mut out: *mut c_void = std::ptr::null_mut();
    let vtbl = Interface::vtable(&unk);
    let hr =
        unsafe { (vtbl.QueryInterface)(Interface::as_raw(&unk), &IID_IPOLICYCONFIG, &mut out) };
    if hr.0 != 0 || out.is_null() {
        return None;
    }
    // 护栏：GetMixFormat 成功才认这对象是预期布局（E0 实测 Vista 布局在此返回 NOT_SUPPORTED）
    let wide: Vec<u16> = probe_id.encode_utf16().chain(std::iter::once(0)).collect();
    let f: GetMixFormatFn = vtbl_slot(out, 3);
    let mut fmt_ptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { f(out, PCWSTR(wide.as_ptr()), &mut fmt_ptr) };
    if hr.0 == 0 && !fmt_ptr.is_null() {
        unsafe { CoTaskMemFree(Some(fmt_ptr)) };
        Some(out)
    } else {
        unsafe {
            let u = IUnknown::from_raw(out);
            drop(u);
        }
        None
    }
}

pub(super) fn policy_set(obj: *mut c_void, id: &str, role: ERole) -> bool {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let f: SetDefaultFn = vtbl_slot(obj, 13);
    unsafe { f(obj, PCWSTR(wide.as_ptr()), role) }.0 == 0
}

pub(super) fn policy_release(obj: *mut c_void) {
    if !obj.is_null() {
        unsafe {
            let u = IUnknown::from_raw(obj);
            drop(u);
        }
    }
}

// ------------------------------------------------------------------ 回调实现（只投递数值/置脏，绝不回写音量）

#[implement(IAudioEndpointVolumeCallback)]
pub(super) struct VolCb {
    pub(super) tx: mpsc::Sender<CbMsg>,
}

impl IAudioEndpointVolumeCallback_Impl for VolCb_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows_core::Result<()> {
        if !pnotify.is_null() {
            let d = unsafe { &*pnotify };
            let _ = self.tx.send(CbMsg::Volume {
                volume: d.fMasterVolume,
                muted: d.bMuted.0 != 0,
            });
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
pub(super) struct NotifCb {
    pub(super) tx: mpsc::Sender<CbMsg>,
}

impl IMMNotificationClient_Impl for NotifCb_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        _role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        key: &windows::Win32::Foundation::PROPERTYKEY,
    ) -> windows_core::Result<()> {
        // 洪水过滤（E0 #7）：只有 FriendlyName 变了才值得重读，其余属性通知一律丢弃
        if key.fmtid == PKEY_Device_FriendlyName.fmtid && key.pid == PKEY_Device_FriendlyName.pid {
            let _ = self.tx.send(CbMsg::DevicesDirty);
        }
        Ok(())
    }
}

pub(super) fn endpoints_of(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    is_input: bool,
) -> Vec<AudioEndpoint> {
    let mut out = Vec::new();
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|d| device_id(&d))
        .unwrap_or_default();
    let coll = match unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) } {
        Ok(c) => c,
        Err(_) => return out,
    };
    let cnt = unsafe { coll.GetCount() }.unwrap_or(0);
    for i in 0..cnt {
        let dev = match unsafe { coll.Item(i) } {
            Ok(d) => d,
            Err(_) => continue,
        };
        let id = device_id(&dev).unwrap_or_default();
        out.push(AudioEndpoint {
            is_default: !default_id.is_empty() && id == default_id,
            name: device_name(&dev).unwrap_or_else(|| "未知设备".into()),
            id,
            is_input,
        });
    }
    out
}
