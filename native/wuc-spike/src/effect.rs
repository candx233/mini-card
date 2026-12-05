#![allow(non_snake_case)]
//! 自建 `IGraphicsEffect` 描述节点（GaussianBlur）。
//!
//! `Compositor::CreateEffectFactory` 只认 Win2D 那套 effect description：一个对象同时挂
//! `IGraphicsEffect` / `IGraphicsEffectSource` / `IGraphicsEffectD2D1Interop` 三个接口，
//! 最后一个（私有接口）告诉合成器「这是哪个 D2D effect、几个输入、属性值是多少」。
//! Win2D 之外没有现成实现，这里手写一个只描述 `CLSID_D2D1GaussianBlur` 的最小版本。
//!
//! 参考：`windows.ui.composition.interop.h` 与 Microsoft 的
//! `microsoft.ui.private.composition.effects_impl.h`（Win2D-like effect description）。

use windows::core::{implement, interface, HRESULT, HSTRING, PCWSTR, GUID};
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffect_Impl, IGraphicsEffectSource_Impl,
};
// `#[interface]` 展开的 vtable 基类按字面量引用这两个名字
#[allow(unused_imports)]
use windows_core::{Interface, IUnknown, IUnknown_Vtbl};

/// `GRAPHICS_EFFECT_PROPERTY_MAPPING`（只用到 UNKNOWN / DIRECT 两档）
pub const MAPPING_UNKNOWN: i32 = 0;
pub const MAPPING_DIRECT: i32 = 1;

// D2D1_GAUSSIANBLUR_PROP_*：0 = StandardDeviation，1 = Optimization，2 = BorderMode
const PROP_STANDARD_DEVIATION: u32 = 0;
const PROP_OPTIMIZATION: u32 = 1;
const PROP_BORDER_MODE: u32 = 2;

/// 私有 interop 接口（`windows.graphics.effects.interop.h`，: public IUnknown）。
#[interface("2FC57384-A068-44D7-A331-30982FCF7177")]
unsafe trait IGraphicsEffectD2D1Interop: IUnknown {
    fn GetEffectId(&self, id: *mut GUID) -> HRESULT;
    fn GetNamedPropertyMapping(
        &self,
        name: PCWSTR,
        index: *mut u32,
        mapping: *mut i32,
    ) -> HRESULT;
    fn GetPropertyCount(&self, count: *mut u32) -> HRESULT;
    fn GetProperty(&self, index: u32, value: *mut *mut core::ffi::c_void) -> HRESULT;
    fn GetSource(&self, index: u32, source: *mut *mut core::ffi::c_void) -> HRESULT;
    fn GetSourceCount(&self, count: *mut u32) -> HRESULT;
}

/// 高斯模糊描述节点：`source` 是命名输入（通常是 `CompositionEffectSourceParameter("backdrop")`）。
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
pub struct GaussianBlur {
    pub name: HSTRING,
    /// σ（D2D 口径的 StandardDeviation）
    pub sigma: f32,
    pub border_mode: i32,
    pub optimization: i32,
    pub source: Option<IGraphicsEffectSource>,
}

impl IGraphicsEffectSource_Impl for GaussianBlur_Impl {}

impl IGraphicsEffect_Impl for GaussianBlur_Impl {
    fn Name(&self) -> windows::core::Result<HSTRING> {
        Ok(self.name.clone())
    }
    fn SetName(&self, _name: &HSTRING) -> windows::core::Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for GaussianBlur_Impl {
    unsafe fn GetEffectId(&self, id: *mut GUID) -> HRESULT {
        if id.is_null() {
            return windows::core::HRESULT(0x8007_0057u32 as i32); // E_INVALIDARG
        }
        unsafe {
            *id = windows::Win32::Graphics::Direct2D::CLSID_D2D1GaussianBlur;
        }
        HRESULT(0)
    }

    unsafe fn GetNamedPropertyMapping(
        &self,
        name: PCWSTR,
        index: *mut u32,
        mapping: *mut i32,
    ) -> HRESULT {
        if name.is_null() || index.is_null() || mapping.is_null() {
            return HRESULT(0x8007_0057u32 as i32);
        }
        let n = unsafe { name.to_string() }.unwrap_or_default();
        let (idx, map) = match n.as_str() {
            "StandardDeviation" => (PROP_STANDARD_DEVIATION, MAPPING_DIRECT),
            "Optimization" => (PROP_OPTIMIZATION, MAPPING_DIRECT),
            "BorderMode" => (PROP_BORDER_MODE, MAPPING_DIRECT),
            _ => return HRESULT(0x8007_0057u32 as i32),
        };
        unsafe {
            *index = idx;
            *mapping = map;
        }
        HRESULT(0)
    }

    unsafe fn GetPropertyCount(&self, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return HRESULT(0x8007_0057u32 as i32);
        }
        unsafe { *count = 3 };
        HRESULT(0)
    }

    unsafe fn GetProperty(&self, index: u32, value: *mut *mut core::ffi::c_void) -> HRESULT {
        if value.is_null() {
            return HRESULT(0x8007_0057u32 as i32);
        }
        let pv: windows::core::Result<IPropertyValue> = match index {
            PROP_STANDARD_DEVIATION => PropertyValue::CreateSingle(self.sigma)
                .and_then(|v| v.cast()),
            PROP_OPTIMIZATION => PropertyValue::CreateUInt32(self.optimization as u32)
                .and_then(|v| v.cast()),
            PROP_BORDER_MODE => PropertyValue::CreateUInt32(self.border_mode as u32)
                .and_then(|v| v.cast()),
            _ => return HRESULT(0x8000_000Bu32 as i32), // E_BOUNDS
        };
        match pv {
            Ok(pv) => {
                unsafe { *value = windows::core::Interface::into_raw(pv) };
                HRESULT(0)
            }
            Err(e) => e.code(),
        }
    }

    unsafe fn GetSource(&self, index: u32, source: *mut *mut core::ffi::c_void) -> HRESULT {
        if source.is_null() {
            return HRESULT(0x8007_0057u32 as i32);
        }
        if index != 0 {
            return HRESULT(0x8000_000Bu32 as i32);
        }
        match &self.source {
            Some(s) => {
                unsafe { *source = windows::core::Interface::into_raw(s.clone()) };
                HRESULT(0)
            }
            None => {
                unsafe { *source = std::ptr::null_mut() };
                HRESULT(0)
            }
        }
    }

    unsafe fn GetSourceCount(&self, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return HRESULT(0x8007_0057u32 as i32);
        }
        unsafe { *count = 1 };
        HRESULT(0)
    }
}
