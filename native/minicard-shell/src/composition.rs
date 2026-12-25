//! WUC（`Windows.UI.Composition`）合成根：窗口的**唯一**合成方式。
//!
//! 以下 WUC 合成方案自 2026-12-05 起被定为唯一实现（原方案文档未入库）：
//!   * 合成根 = `DesktopWindowTarget` + 视觉树；内容 = 我们自己的 `CreateSwapChainForComposition` 交换链；
//!   * 背板 = `CreateBackdropBrush`（采窗口背后的**实时合成结果**）+ 自建 GaussianBlur(σ) + 圆角几何裁剪；
//!   * 动态壁纸（Wallpaper Engine 等）能直接透进玻璃（G2′ 真机已确认），不需要壁纸切片兜底。
//!
//! 可行性证据（本地 WUC 台架，不入库）：
//!   * 桌面层窗口的背板 = 实时合成结果（换 underlay 颜色窗内跟着变，不只是壁纸）；
//!   * 背板与「壁纸按 σ=7 高斯模糊」逐像素对得上（MAE 0.29）；
//!   * 圆角几何裁剪无方角外溢；内容 sprite 盖在背板上，α=0 处透出背板；
//!   * **没有 DispatcherQueue 时 `Compositor::new` 直接 E_ACCESSDENIED** → 本模块每线程先建 DQ。
//!
//! 0.1.7 D 段加了背板色调节点：模糊后链尾挂一条有界色调曲线。
//! 深玻璃 `Darken`：`C_out = 0.42·C^1.1` 压顶（D0 冻结），保白字；浅玻璃（白纱）
//! 统一 `Lift`：`C_out = 0.12·C + 分通道偏移`（修订八）——材质只跟玻璃深浅走，
//! 文字颜色不再参与选曲线。Gamma 建链失败 → ColorMatrix（5×4「行=输入通道」lay2 版）
//! → 普通模糊链，三级回落不黑窗。
//!
//! Win2D 之外没有现成的 effect description，这里手写了一个只描述 `CLSID_D2D1GaussianBlur`
//! 的最小 COM 对象（`IGraphicsEffect` + `IGraphicsEffectSource` + 私有 `IGraphicsEffectD2D1Interop`）。

#![allow(non_snake_case, unused_unsafe)]

use std::cell::RefCell;
use std::ffi::c_void;

use minicard_core::glass::{lift_tone, FROST_MIN};
pub use minicard_core::glass::{LIFT_AMPLITUDE, LIFT_OFFSETS_8};
use windows::core::{implement, interface, HRESULT, HSTRING, PCWSTR, GUID, Interface, Result};
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffect_Impl, IGraphicsEffectSource_Impl,
};
use windows::UI::Composition::{
    CompositionBackdropBrush, CompositionBorderMode, CompositionBrush, CompositionClip,
    CompositionEffectBrush, CompositionEffectFactory, CompositionEffectSourceParameter,
    CompositionGraphicsDevice, CompositionRoundedRectangleGeometry, CompositionStretch, Compositor,
    ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual, Visual,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_HOSTBACKDROPBRUSH, DWMSBT_NONE,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISwapChain1};
use windows::Win32::System::WinRT::Composition::{ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows_numerics::{Vector2, Vector3};
// `#[interface]` 展开的 vtable 基类按字面量引用这两个名字
#[allow(unused_imports)]
use windows_core::{IUnknown, IUnknown_Vtbl};

/// 建窗口时的临时 σ（DIP）。产品路径建好窗口后立刻用
/// `Gfx::set_backdrop_sigma(外观页的模糊值)` 覆盖它。
const INITIAL_SIGMA_DIP: f32 = 7.0;

// ───────────────────────────── 高斯模糊 effect 描述 ─────────────────────────────

/// `GRAPHICS_EFFECT_PROPERTY_MAPPING`（只用到 DIRECT 一档）
const MAPPING_DIRECT: i32 = 1;

const PROP_STANDARD_DEVIATION: u32 = 0; // D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION
const PROP_OPTIMIZATION: u32 = 1; // D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION
const PROP_BORDER_MODE: u32 = 2; // D2D1_GAUSSIANBLUR_PROP_BORDER_MODE

const E_INVALIDARG: HRESULT = HRESULT(0x8007_0057u32 as i32);
const E_BOUNDS: HRESULT = HRESULT(0x8000_000Bu32 as i32);

/// 私有 interop 接口（`windows.graphics.effects.interop.h`，`: public IUnknown`）。
#[interface("2FC57384-A068-44D7-A331-30982FCF7177")]
unsafe trait IGraphicsEffectD2D1Interop: IUnknown {
    fn GetEffectId(&self, id: *mut GUID) -> HRESULT;
    fn GetNamedPropertyMapping(&self, name: PCWSTR, index: *mut u32, mapping: *mut i32) -> HRESULT;
    fn GetPropertyCount(&self, count: *mut u32) -> HRESULT;
    fn GetProperty(&self, index: u32, value: *mut *mut c_void) -> HRESULT;
    fn GetSource(&self, index: u32, source: *mut *mut c_void) -> HRESULT;
    fn GetSourceCount(&self, count: *mut u32) -> HRESULT;
}

/// 高斯模糊描述节点：`source` 是命名输入（`CompositionEffectSourceParameter("backdrop")`）。
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct GaussianBlur {
    name: HSTRING,
    /// σ（D2D 口径的 StandardDeviation，像素）
    sigma: f32,
    border_mode: i32,
    optimization: i32,
    source: Option<IGraphicsEffectSource>,
}

impl IGraphicsEffectSource_Impl for GaussianBlur_Impl {}

impl IGraphicsEffect_Impl for GaussianBlur_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.clone())
    }
    fn SetName(&self, _name: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for GaussianBlur_Impl {
    unsafe fn GetEffectId(&self, id: *mut GUID) -> HRESULT {
        if id.is_null() {
            return E_INVALIDARG;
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
            return E_INVALIDARG;
        }
        let n = unsafe { name.to_string() }.unwrap_or_default();
        let idx = match n.as_str() {
            "StandardDeviation" => PROP_STANDARD_DEVIATION,
            "Optimization" => PROP_OPTIMIZATION,
            "BorderMode" => PROP_BORDER_MODE,
            _ => return E_INVALIDARG,
        };
        unsafe {
            *index = idx;
            *mapping = MAPPING_DIRECT;
        }
        HRESULT(0)
    }

    unsafe fn GetPropertyCount(&self, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *count = 3 };
        HRESULT(0)
    }

    unsafe fn GetProperty(&self, index: u32, value: *mut *mut c_void) -> HRESULT {
        if value.is_null() {
            return E_INVALIDARG;
        }
        let pv: Result<IPropertyValue> = match index {
            PROP_STANDARD_DEVIATION => PropertyValue::CreateSingle(self.sigma).and_then(|v| v.cast()),
            PROP_OPTIMIZATION => {
                PropertyValue::CreateUInt32(self.optimization.max(0) as u32).and_then(|v| v.cast())
            }
            PROP_BORDER_MODE => {
                PropertyValue::CreateUInt32(self.border_mode.max(0) as u32).and_then(|v| v.cast())
            }
            _ => return E_BOUNDS,
        };
        match pv {
            Ok(pv) => {
                unsafe { *value = Interface::into_raw(pv) };
                HRESULT(0)
            }
            Err(e) => e.code(),
        }
    }

    unsafe fn GetSource(&self, index: u32, source: *mut *mut c_void) -> HRESULT {
        if source.is_null() {
            return E_INVALIDARG;
        }
        if index != 0 {
            return E_BOUNDS;
        }
        match &self.source {
            Some(s) => {
                unsafe { *source = Interface::into_raw(s.clone()) };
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
            return E_INVALIDARG;
        }
        unsafe { *count = 1 };
        HRESULT(0)
    }
}

// ───────────────────────────── 背板模式（D 段自适应） ─────────────────────────────

fn prop_single(v: f32) -> Result<IPropertyValue> {
    PropertyValue::CreateSingle(v).and_then(|x| x.cast())
}

fn prop_bool(v: bool) -> Result<IPropertyValue> {
    PropertyValue::CreateBoolean(v).and_then(|x| x.cast())
}

fn prop_uint(v: u32) -> Result<IPropertyValue> {
    PropertyValue::CreateUInt32(v).and_then(|x| x.cast())
}

fn put_prop(pv: Result<IPropertyValue>, value: *mut *mut c_void) -> HRESULT {
    match pv {
        Ok(pv) => {
            unsafe { *value = Interface::into_raw(pv) };
            HRESULT(0)
        }
        Err(e) => e.code(),
    }
}

/// 背板效果链档位：产品窗口按玻璃深浅选 `Darken`/`Lift`
/// （可热切换，见 `WucRoot::set_mode`），`Standard` 只供探针/对照显式使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackdropMode {
    /// 只有高斯模糊（旧链，探针恒等/性能对照用）。
    Standard,
    /// 深玻璃：模糊后限亮曲线 `0.42·C^1.1` 压顶（背板 ≤107），保白字。
    Darken,
    /// 浅玻璃（白纱）统一档：模糊后上提 `0.12·C + 分通道偏移`（背板约 177–213）。
    /// 修订八起文字深浅不再选曲线：同一玻璃档必须是同一种材质。
    Lift,
}

impl BackdropMode {
    pub fn label(self) -> &'static str {
        match self {
            BackdropMode::Standard => "standard",
            BackdropMode::Darken => "darken",
            BackdropMode::Lift => "lift",
        }
    }
}

/// 限亮（Darken）曲线振幅 A（D0 实测冻结）：纯白 underlay 输出 sRGB 107，
/// 真实 fg token 对比度 4.84:1。**不得上调**（A=0.50 时只剩 3.63:1）。
pub const ADAPTIVE_AMPLITUDE: f32 = 0.42;
/// 限亮曲线指数 p：只雕中间调（纯色/纯白格与 p 无关），1.1 为 D0 推荐折中。
pub const ADAPTIVE_EXPONENT: f32 = 1.1;
/// 最坏背板（纯白 underlay、纱 α=0）经限亮曲线后的 WCAG 相对亮度 Y≈0.147。
/// 白字 token 对比度验收的统一最坏底（D0 台架实测标定）。
pub const ADAPTIVE_WORST_BG_Y: f32 = 0.147;

/// 浅玻璃 `Lift` 常量与公式的权威定义在 [`minicard_core::glass`]：
/// `LIFT_AMPLITUDE` / `LIFT_OFFSETS_8` 在那里按旧口径冻结，本模块只重导出保留原路径，
/// 并用 `lift_tone(m)` 随霜白强度 m 插值。`m=1` 精确等于旧全量 `Lift`
/// （最暗底≈(177,180,182)、纯白天花板≈(208,210,213)）；m 越小白纱越薄、越接近壁纸本色。
/// 材质只由玻璃深浅与霜白强度决定，文字颜色仍只换墨色。
/// 最暗底（纯黑 underlay、纱 α=0）RGB≈(177,180,182) 的 WCAG 相对亮度 Y≈0.4532。
pub const LIFT_MIN_BG_Y: f32 = 0.4532;

#[derive(Clone, Copy)]
struct Tone {
    amp: [f32; 3],
    exp: f32,
    off: [f32; 3],
}

/// 各背板模式的逐通道曲线参数（唯一来源：GammaTransfer 与 ColorMatrix 兜底都从这里取）。
/// 只有 `Lift` 读取霜白强度 `frost`（即 m）；`Standard`/`Darken` 完全沿用旧参数。
fn tone(mode: BackdropMode, frost: f32) -> Tone {
    match mode {
        BackdropMode::Lift => {
            let t = lift_tone(frost);
            Tone {
                amp: t.amp,
                exp: t.exp,
                off: t.off,
            }
        }
        BackdropMode::Standard | BackdropMode::Darken => Tone {
            amp: [ADAPTIVE_AMPLITUDE; 3],
            exp: ADAPTIVE_EXPONENT,
            off: [0.0; 3],
        },
    }
}

/// ColorMatrix 兜底矩阵（lay2：**5 行×4 列、行=输入通道** R/G/B/A/常数，
/// 列=输出 R/G/B/A，行主序）。限亮版在 D0 台架实测白→107 与理论吻合；
/// 4×5「输出行」布局在 premultiplied 下工厂成功但画面恒等（静默假成功），禁用。
fn tone_color_matrix(mode: BackdropMode, frost: f32) -> [f32; 20] {
    let Tone { amp: a, off: o, .. } = tone(mode, frost);
    [
        a[0], 0.0, 0.0, 0.0, // R 输入 → R 输出
        0.0, a[1], 0.0, 0.0, // G
        0.0, 0.0, a[2], 0.0, // B
        0.0, 0.0, 0.0, 1.0, // A（alpha 恒等）
        o[0], o[1], o[2], 0.0, // 常数行（给 R/G/B 各加本通道偏移；限亮版全 0）
    ]
}

/// GammaTransfer 描述节点（按 D0 台架验证过的官方常量口径）：
/// 共 **17** 个属性（每通道 Amplitude/Exponent/Offset/Disable 交错排布，
/// R 0–3、G 4–7、B 8–11、A 12–15，ClampOutput=16）；Disable/ClampOutput
/// 的类型是 **BOOL** 不是 UINT32（UINT 装法工厂层 E_INVALIDARG，D0 已实测）。
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct GammaTransferNode {
    name: HSTRING,
    amp: [f32; 4],
    exp: [f32; 4],
    off: [f32; 4],
    disable: [bool; 4],
    clamp: bool,
    source: Option<IGraphicsEffectSource>,
}

impl IGraphicsEffectSource_Impl for GammaTransferNode_Impl {}

impl IGraphicsEffect_Impl for GammaTransferNode_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.clone())
    }
    fn SetName(&self, _name: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for GammaTransferNode_Impl {
    unsafe fn GetEffectId(&self, id: *mut GUID) -> HRESULT {
        if id.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *id = windows::Win32::Graphics::Direct2D::CLSID_D2D1GammaTransfer };
        HRESULT(0)
    }

    unsafe fn GetNamedPropertyMapping(
        &self,
        name: PCWSTR,
        index: *mut u32,
        mapping: *mut i32,
    ) -> HRESULT {
        if name.is_null() || index.is_null() || mapping.is_null() {
            return E_INVALIDARG;
        }
        let n = unsafe { name.to_string() }.unwrap_or_default();
        let idx = match n.as_str() {
            "RedAmplitude" => 0,
            "RedExponent" => 1,
            "RedOffset" => 2,
            "RedDisable" => 3,
            "GreenAmplitude" => 4,
            "GreenExponent" => 5,
            "GreenOffset" => 6,
            "GreenDisable" => 7,
            "BlueAmplitude" => 8,
            "BlueExponent" => 9,
            "BlueOffset" => 10,
            "BlueDisable" => 11,
            "AlphaAmplitude" => 12,
            "AlphaExponent" => 13,
            "AlphaOffset" => 14,
            "AlphaDisable" => 15,
            "ClampOutput" => 16,
            _ => return E_INVALIDARG,
        };
        unsafe {
            *index = idx;
            *mapping = MAPPING_DIRECT;
        }
        HRESULT(0)
    }

    unsafe fn GetPropertyCount(&self, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *count = 17 };
        HRESULT(0)
    }

    unsafe fn GetProperty(&self, index: u32, value: *mut *mut c_void) -> HRESULT {
        if value.is_null() {
            return E_INVALIDARG;
        }
        // 每通道基址 R=0 / G=4 / B=8 / A=12；+0 amp / +1 exp / +2 off / +3 disable
        let pv = match index {
            0 => prop_single(self.amp[0]),
            1 => prop_single(self.exp[0]),
            2 => prop_single(self.off[0]),
            3 => prop_bool(self.disable[0]),
            4 => prop_single(self.amp[1]),
            5 => prop_single(self.exp[1]),
            6 => prop_single(self.off[1]),
            7 => prop_bool(self.disable[1]),
            8 => prop_single(self.amp[2]),
            9 => prop_single(self.exp[2]),
            10 => prop_single(self.off[2]),
            11 => prop_bool(self.disable[2]),
            12 => prop_single(self.amp[3]),
            13 => prop_single(self.exp[3]),
            14 => prop_single(self.off[3]),
            15 => prop_bool(self.disable[3]),
            16 => prop_bool(self.clamp),
            _ => return E_BOUNDS,
        };
        put_prop(pv, value)
    }

    unsafe fn GetSource(&self, index: u32, source: *mut *mut c_void) -> HRESULT {
        if source.is_null() {
            return E_INVALIDARG;
        }
        if index != 0 {
            return E_BOUNDS;
        }
        match &self.source {
            Some(s) => {
                unsafe { *source = Interface::into_raw(s.clone()) };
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
            return E_INVALIDARG;
        }
        unsafe { *count = 1 };
        HRESULT(0)
    }
}

/// ColorMatrix 描述节点（兜底链）：0=ColorMatrix（`D2D1_MATRIX_5X4_F`，
/// SingleArray float[20]）、1=AlphaMode（PREMULTIPLIED=1）、2=ClampOutput（BOOL）。
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct ColorMatrixNode {
    name: HSTRING,
    matrix: [f32; 20],
    alpha_mode: u32,
    clamp: bool,
    source: Option<IGraphicsEffectSource>,
}

impl IGraphicsEffectSource_Impl for ColorMatrixNode_Impl {}

impl IGraphicsEffect_Impl for ColorMatrixNode_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.clone())
    }
    fn SetName(&self, _name: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for ColorMatrixNode_Impl {
    unsafe fn GetEffectId(&self, id: *mut GUID) -> HRESULT {
        if id.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *id = windows::Win32::Graphics::Direct2D::CLSID_D2D1ColorMatrix };
        HRESULT(0)
    }

    unsafe fn GetNamedPropertyMapping(
        &self,
        name: PCWSTR,
        index: *mut u32,
        mapping: *mut i32,
    ) -> HRESULT {
        if name.is_null() || index.is_null() || mapping.is_null() {
            return E_INVALIDARG;
        }
        let n = unsafe { name.to_string() }.unwrap_or_default();
        let idx = match n.as_str() {
            "ColorMatrix" => 0,
            "AlphaMode" => 1,
            "ClampOutput" => 2,
            _ => return E_INVALIDARG,
        };
        unsafe {
            *index = idx;
            *mapping = MAPPING_DIRECT;
        }
        HRESULT(0)
    }

    unsafe fn GetPropertyCount(&self, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *count = 3 };
        HRESULT(0)
    }

    unsafe fn GetProperty(&self, index: u32, value: *mut *mut c_void) -> HRESULT {
        if value.is_null() {
            return E_INVALIDARG;
        }
        let pv = match index {
            0 => PropertyValue::CreateSingleArray(&self.matrix).and_then(|x| x.cast()),
            1 => prop_uint(self.alpha_mode),
            2 => prop_bool(self.clamp),
            _ => return E_BOUNDS,
        };
        put_prop(pv, value)
    }

    unsafe fn GetSource(&self, index: u32, source: *mut *mut c_void) -> HRESULT {
        if source.is_null() {
            return E_INVALIDARG;
        }
        if index != 0 {
            return E_BOUNDS;
        }
        match &self.source {
            Some(s) => {
                unsafe { *source = Interface::into_raw(s.clone()) };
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
            return E_INVALIDARG;
        }
        unsafe { *count = 1 };
        HRESULT(0)
    }
}

// ───────────────────────────── 每线程合成器 ─────────────────────────────

/// 工厂缓存键：σ（物理像素）、背板模式、霜白强度 m 缺一不可。
///
/// 只按 (σ, mode) 缓存会让「只改白度」的更新拿到旧曲线；m 必须在键里，
/// 且带小容差以免补间末端的浮点噪声造成无意义重建。
const FACTORY_SIGMA_TOL_PX: f32 = 0.01;
const FACTORY_FROST_TOL: f32 = 1e-4;

fn normalize_frost(frost: f32) -> f32 {
    if frost.is_nan() {
        FROST_MIN
    } else {
        frost.clamp(FROST_MIN, 1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FactoryKey {
    sigma_px: f32,
    mode: BackdropMode,
    frost: f32,
}

impl FactoryKey {
    fn new(sigma_px: f32, mode: BackdropMode, frost: f32) -> Self {
        let sigma_px = if sigma_px.is_finite() {
            sigma_px.max(0.0)
        } else {
            0.0
        };
        Self {
            sigma_px,
            mode,
            frost: normalize_frost(frost),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.mode == other.mode
            && (self.sigma_px - other.sigma_px).abs() <= FACTORY_SIGMA_TOL_PX
            && (self.frost - other.frost).abs() <= FACTORY_FROST_TOL
    }
}

/// 每个线程一个 Compositor（+ 一个 DispatcherQueue，WUC 强制要求）。
///
/// **DispatcherQueue 是硬前置**：没有它 `Compositor::new()` 直接
/// `E_ACCESSDENIED "The caller must initialize DispatcherQueue on this thread"`。
/// 之后画面提交靠该线程的消息泵（产品主循环本来每帧 `PeekMessage/DispatchMessage`）。
struct ThreadCompose {
    compositor: Compositor,
    interop: ICompositorInterop,
    #[allow(dead_code)]
    graphics: CompositionGraphicsDevice,
    /// 必须持有：丢了 DQ 就没了
    #[allow(dead_code)]
    dq: windows::System::DispatcherQueueController,
    /// 当前 effect factory：键 = (σ 像素, 背板模式, 霜白强度 m)；滑条/起雾/模式/白度改了要重建。
    /// 模式进键是必须的 —— 同一 σ 下 Standard 与 Darken 是两支不同的图，
    /// 只按 σ 缓存会让后建的窗口吃错链（D1 验收「重建保模式、无路径退回普通」的根）。
    factory: RefCell<Option<(FactoryKey, CompositionEffectFactory)>>,
}

thread_local! {
    static THREAD: RefCell<Option<ThreadCompose>> = const { RefCell::new(None) };
}

/// 首次调用时建本线程的 DispatcherQueue + Compositor + CompositionGraphicsDevice。
pub fn ensure_thread(dxgi: &IDXGIDevice) -> Result<()> {
    THREAD.with(|slot| {
        if slot.borrow().is_some() {
            return Ok(());
        }
        unsafe {
            let opts = DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            };
            let dq = CreateDispatcherQueueController(opts)?;
            let compositor = Compositor::new()?;
            let interop: ICompositorInterop = compositor.cast()?;
            let graphics = interop.CreateGraphicsDevice(dxgi)?;
            *slot.borrow_mut() = Some(ThreadCompose {
                compositor,
                interop,
                graphics,
                dq,
                factory: RefCell::new(None),
            });
            Ok(())
        }
    })
}

/// 按 (σ, 模式, 霜白强度) 建一支 effect factory。自适应模式的三级链：
/// GammaTransfer → ColorMatrix(lay2) → Standard，每级失败都记日志后回落，
/// 绝不黑窗（D0 已实测两级拒绝都在工厂层以 HRESULT 出现）。
fn build_factory(
    compositor: &Compositor,
    sigma_px: f32,
    mode: BackdropMode,
    frost: f32,
) -> Result<CompositionEffectFactory> {
    unsafe {
        let param: IGraphicsEffectSource =
            CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?.cast()?;
        let blur = GaussianBlur {
            name: HSTRING::from("BackdropBlur"),
            sigma: sigma_px,
            border_mode: 1,  // D2D1_BORDER_MODE_HARD
            optimization: 1, // D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED
            source: Some(param),
        };
        let blur_eff: IGraphicsEffect = blur.into();
        if mode == BackdropMode::Standard {
            return compositor.CreateEffectFactory(&blur_eff);
        }
        // 自适应第一级：GammaTransfer（参数统一来自 `tone`；Lift 随 m 缩放 amp/off，
        // Darken 三通道相同且不受 m 影响；alpha 恒等，ClampOutput=TRUE）
        let t = tone(mode, frost);
        let gamma_top: Result<IGraphicsEffect> = (|| {
            let src: IGraphicsEffectSource = blur_eff.clone().cast()?;
            Ok(GammaTransferNode {
                name: HSTRING::from("ToneCurve"),
                amp: [t.amp[0], t.amp[1], t.amp[2], 1.0],
                exp: [t.exp, t.exp, t.exp, 1.0],
                off: [t.off[0], t.off[1], t.off[2], 0.0],
                disable: [false; 4],
                clamp: true,
                source: Some(src),
            }
            .into())
        })();
        let gamma_factory = match gamma_top {
            Ok(top) => match compositor.CreateEffectFactory(&top) {
                Ok(f) => Ok(f),
                Err(e) => {
                    crate::mlog!(
                        "Backdrop {:?} GammaTransfer 工厂被拒（{e:?}），回落 ColorMatrix",
                        mode.label()
                    );
                    Err(e)
                }
            },
            Err(e) => {
                crate::mlog!(
                    "Backdrop {:?} GammaTransfer 建链失败（{e:?}），回落 ColorMatrix",
                    mode.label()
                );
                Err(e)
            }
        };
        if let Ok(f) = gamma_factory {
            return Ok(f);
        }
        // 自适应第二级：ColorMatrix（lay2 布局的同曲线矩阵，alpha 恒等）
        let cm_top: Result<IGraphicsEffect> = (|| {
            let src: IGraphicsEffectSource = blur_eff.clone().cast()?;
            Ok(ColorMatrixNode {
                name: HSTRING::from("ToneMatrix"),
                matrix: tone_color_matrix(mode, frost),
                alpha_mode: 1, // D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED
                clamp: true,
                source: Some(src),
            }
            .into())
        })();
        let cm_factory = match cm_top {
            Ok(top) => match compositor.CreateEffectFactory(&top) {
                Ok(f) => Ok(f),
                Err(e) => {
                    crate::mlog!(
                        "Backdrop {:?} ColorMatrix 工厂被拒（{e:?}），回落普通模糊链",
                        mode.label()
                    );
                    Err(e)
                }
            },
            Err(e) => {
                crate::mlog!(
                    "Backdrop {:?} ColorMatrix 建链失败（{e:?}），回落普通模糊链",
                    mode.label()
                );
                Err(e)
            }
        };
        match cm_factory {
            Ok(f) => Ok(f),
            Err(_) => compositor.CreateEffectFactory(&blur_eff),
        }
    }
}

/// 拿当前 (σ, 模式, 霜白强度) 对应的 effect factory（必要时重建）。要求线程合成器已就绪。
fn factory_for(
    sigma_px: f32,
    mode: BackdropMode,
    frost: f32,
) -> Result<CompositionEffectFactory> {
    THREAD.with(|slot| {
        let slot = slot.borrow();
        let t = slot.as_ref().expect("WucRoot 存在 ⇒ 线程合成器存在");
        let compositor = t.compositor.clone();
        let mut fac = t.factory.borrow_mut();
        let key = FactoryKey::new(sigma_px, mode, frost);
        let need = fac
            .as_ref()
            .is_none_or(|(have, _)| !have.matches(&key));
        if need {
            let ef = build_factory(&compositor, key.sigma_px, key.mode, key.frost)?;
            *fac = Some((key, ef));
        }
        Ok(fac.as_ref().expect("刚建好").1.clone())
    })
}

/// 从当前 (σ, 模式, 霜白强度) 的工厂造一支「背板模糊笔」。
fn make_backdrop_brush(
    sigma_px: f32,
    mode: BackdropMode,
    frost: f32,
) -> Result<CompositionEffectBrush> {
    let factory = factory_for(sigma_px, mode, frost)?;
    let compositor = THREAD.with(|slot| {
        let slot = slot.borrow();
        Ok::<_, windows::core::Error>(slot.as_ref().expect("线程合成器存在").compositor.clone())
    })?;
    unsafe {
        let src: CompositionBackdropBrush = compositor.CreateBackdropBrush()?;
        let ebrush = factory.CreateBrush()?;
        let srcb: CompositionBrush = src.cast()?;
        ebrush.SetSourceParameter(&HSTRING::from("backdrop"), &srcb)?;
        Ok(ebrush)
    }
}

fn dpi_scale(dpi: f32) -> f32 {
    if dpi > 0.0 {
        dpi / 96.0
    } else {
        1.0
    }
}

/// DIP → 物理像素 σ 的唯一换算：`sigma_px = sigma_dip × dpi/96`（保持旧 DPR 口径）。
fn sigma_px_from_dip(sigma_dip: f32, dpi: f32) -> f32 {
    if sigma_dip.is_finite() {
        sigma_dip.max(0.0) * dpi_scale(dpi)
    } else {
        0.0
    }
}

// ───────────────────────────── 每窗口合成根 ─────────────────────────────

/// 一个窗口的 WUC 视觉树：
/// ```text
/// DesktopWindowTarget
///  └─ ContainerVisual（root，BorderMode=Soft）
///      ├─ SpriteVisual backdrop ← EffectBrush(CreateBackdropBrush → GaussianBlur(σ)) + 圆角 Clip
///      └─ SpriteVisual content  ← SurfaceBrush(我们的交换链)
/// ```
pub struct WucRoot {
    target: RefCell<Option<DesktopWindowTarget>>,
    root: ContainerVisual,
    content: SpriteVisual,
    backdrop: SpriteVisual,
    geo: CompositionRoundedRectangleGeometry,
    brush: RefCell<CompositionEffectBrush>,
    sigma_px: RefCell<f32>,
    /// 当前背板模式（建窗定初值）：`set_sigma_dip` 重建 brush 时必须沿用它，
    /// 否则「模糊重建后退回普通链」就会静默发生；外观页切玻璃深浅时经
    /// `set_mode` 显式切换（换一支同 σ 的新 brush）。
    mode: std::cell::Cell<BackdropMode>,
    /// 当前霜白强度 m（0.15–1.0）。只影响 `Lift` 的色调曲线，但其它模式也记录；
    /// 切回 `Lift` 或重建 brush 时必须沿用最后记录值，不能退回 1.0 全亮。
    /// 默认 1.0 保留旧探针/直接建窗的行为。
    frost: std::cell::Cell<f32>,
    dpi: f32,
}

impl WucRoot {
    /// `backdrop_dip`: `Some((x, y, w, h))` = 整窗逻辑坐标里的背板矩形；`None` = 先不显示背板
    /// （Dock 这种「窗口里有大片预留、背板只盖一条」的窗口建好后由 `set_backdrop_dip` 补上）。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hwnd: HWND,
        swap: &IDXGISwapChain1,
        dxgi: &IDXGIDevice,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        radius_dip: f32,
        backdrop_dip: Option<(f32, f32, f32, f32)>,
        mode: BackdropMode,
    ) -> Result<Self> {
        ensure_thread(dxgi)?;
        let scale = dpi_scale(dpi);
        let sigma_px = sigma_px_from_dip(INITIAL_SIGMA_DIP, dpi);
        unsafe {
            let (compositor, interop) = THREAD.with(|slot| {
                let slot = slot.borrow();
                let t = slot.as_ref().expect("ensure_thread 刚建好");
                Ok::<_, windows::core::Error>((t.compositor.clone(), t.interop.clone()))
            })?;

            let surface = interop.CreateCompositionSurfaceForSwapChain(swap)?;
            let sbrush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
            sbrush.SetStretch(CompositionStretch::Fill)?;

            let root = compositor.CreateContainerVisual()?;
            let root_v: Visual = root.cast()?;
            root_v.SetBorderMode(CompositionBorderMode::Soft)?;
            root_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;

            // 背板：实时采样窗口背后 → 高斯模糊 → 圆角裁剪
            let bd = compositor.CreateSpriteVisual()?;
            let bd_v: Visual = bd.cast()?;
            bd_v.SetBorderMode(CompositionBorderMode::Soft)?;
            bd_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
            bd_v.SetOffset(Vector3 { X: 0.0, Y: 0.0, Z: 0.0 })?;
            bd_v.SetOpacity(0.0)?; // 等调用方给背板矩形再显示

            let ebrush = make_backdrop_brush(sigma_px, mode, 1.0)?;
            let ebrush2: CompositionBrush = ebrush.cast()?;
            bd.SetBrush(&ebrush2)?;

            let g = compositor.CreateRoundedRectangleGeometry()?;
            g.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
            g.SetCornerRadius(Vector2 { X: radius_dip * scale, Y: radius_dip * scale })?;
            let clip = compositor.CreateGeometricClipWithGeometry(&g)?;
            let clip2: CompositionClip = clip.cast()?;
            bd_v.SetClip(&clip2)?;

            root.Children()?.InsertAtBottom(&bd_v)?;

            // 内容：我们的交换链
            let content = compositor.CreateSpriteVisual()?;
            let content_v: Visual = content.cast()?;
            content_v.SetBorderMode(CompositionBorderMode::Soft)?;
            content_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
            let sbrush2: CompositionBrush = sbrush.cast()?;
            content.SetBrush(&sbrush2)?;
            root.Children()?.InsertAtTop(&content_v)?;

            let desktop: ICompositorDesktopInterop = compositor.cast()?;
            let target = desktop.CreateDesktopWindowTarget(hwnd, false)?;
            let root_v2: Visual = root.cast()?;
            target.SetRoot(&root_v2)?;

            // DWM：关掉系统整窗材质；宿主背板开关（HostBackdrop 才强制需要，
            // 开着也让 DWM 明确知道这个窗口要用宿主背板）
            let none = DWMSBT_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &none as *const _ as *const c_void,
                std::mem::size_of_val(&none) as u32,
            );
            let use_host: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &use_host as *const _ as *const c_void,
                4,
            );

            let me = Self {
                target: RefCell::new(Some(target)),
                root,
                content,
                backdrop: bd,
                geo: g,
                brush: RefCell::new(ebrush),
                sigma_px: RefCell::new(sigma_px),
                mode: std::cell::Cell::new(mode),
                frost: std::cell::Cell::new(1.0),
                dpi,
            };
            match backdrop_dip {
                Some((x, y, w, h)) => me.set_backdrop_dip(x, y, w, h, radius_dip)?,
                None => me.hide_backdrop()?,
            }
            Ok(me)
        }
    }

    fn scale(&self) -> f32 {
        dpi_scale(self.dpi)
    }

    /// 背板矩形（窗内 DIP 坐标）。Dock 每帧按条的几何调（条的宽度随 hover 变化）。
    pub fn set_backdrop_dip(&self, x: f32, y: f32, w: f32, h: f32, radius: f32) -> Result<()> {
        self.set_backdrop_dip_alpha(x, y, w, h, radius, 1.0)
    }

    /// 背板矩形 + 透明度（窗内 DIP 坐标）。通知面板弹入动画用：内容层在
    /// swapchain 里缩放/淡入，背板是合成器侧独立的 sprite——不同步改它的
    /// 矩形/透明度，动画期就会露出一整窗大小的固定框（内容缩在右下、背板
    /// 纹丝不动）。透明度谁调用谁负责，静止态传 1.0 即旧行为。
    pub fn set_backdrop_dip_alpha(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        opacity: f32,
    ) -> Result<()> {
        let bd_v: Visual = self.backdrop.cast()?;
        let s = self.scale();
        let (x_px, y_px) = (x * s, y * s);
        let (w_px, h_px) = ((w * s).max(1.0), (h * s).max(1.0));
        unsafe {
            bd_v.SetOffset(Vector3 { X: x_px, Y: y_px, Z: 0.0 })?;
            bd_v.SetSize(Vector2 { X: w_px, Y: h_px })?;
            bd_v.SetOpacity(opacity.clamp(0.0, 1.0))?;
            self.geo.SetSize(Vector2 { X: w_px, Y: h_px })?;
            self.geo
                .SetCornerRadius(Vector2 { X: radius * s, Y: radius * s })?;
        }
        Ok(())
    }

    fn hide_backdrop(&self) -> Result<()> {
        let v: Visual = self.backdrop.cast()?;
        unsafe { v.SetOpacity(0.0)? };
        Ok(())
    }

    /// 面板弹入锁步变换：背板 + 内容两层 sprite 同 Scale/CenterPoint/Opacity。
    ///
    /// 为什么不每帧改背板 Offset/Size 去「追」内容层的 D2D 缩放：合成器侧的
    /// 属性提交比 swapchain surface 的 Present 晚一拍（2026-12-16 实测：背板
    /// 边比内容边落后约一帧，动画期两层永远分层、内容不跟玻璃走）。两层同为
    /// Visual 属性、在同一帧设置，就在同一笔提交里生效——晚一起晚、到一起到。
    ///
    /// 前提：两层 sprite 都是整窗大小、Offset=(0,0)（面板窗正是这种建法；
    /// Dock 那种「背板只盖一条」的窗口不要调本方法）。锚点是窗内 DIP 坐标。
    pub fn set_pop_transform(
        &self,
        anchor_dip: (f32, f32),
        scale: f32,
        opacity: f32,
    ) -> Result<()> {
        let s = self.scale();
        let center = Vector3 {
            X: anchor_dip.0 * s,
            Y: anchor_dip.1 * s,
            Z: 0.0,
        };
        let sc = Vector3 {
            X: scale.clamp(0.0, 4.0),
            Y: scale.clamp(0.0, 4.0),
            Z: 1.0,
        };
        let op = opacity.clamp(0.0, 1.0);
        unsafe {
            for v in [&self.backdrop, &self.content] {
                let vv: Visual = v.cast()?;
                vv.SetCenterPoint(center)?;
                vv.SetScale(sc)?;
                vv.SetOpacity(op)?;
            }
        }
        Ok(())
    }

    /// 弹入/收起彻底结束后**无条件**回到恒等变换（Scale=1, CenterPoint=0, Opacity=1）。
    ///
    /// 修订六补丁（2026-12-16）：弹入完成时若还停在 0.998x 的残余 Scale，合成器会继续
    /// 对已经是 1× 栅格的交换链（文字）做双线性重采样——通知面板黑字发虚的根因。
    /// `sync_panel_pop` 的 0.002 容差只能用于动画中间帧；终态必须走这里精确复位。
    pub fn reset_pop_transform(&self) -> Result<()> {
        unsafe {
            for v in [&self.backdrop, &self.content] {
                let vv: Visual = v.cast()?;
                vv.SetScale(Vector3 { X: 1.0, Y: 1.0, Z: 1.0 })?;
                vv.SetCenterPoint(Vector3 { X: 0.0, Y: 0.0, Z: 0.0 })?;
                vv.SetOpacity(1.0)?;
            }
        }
        Ok(())
    }

    /// 整棵合成树纵向平移（物理像素）：只改根 `ContainerVisual` 的 Offset.Y。
    ///
    /// 背板与内容都是根的子节点，同一次提交一起下移；不碰窗口位置、swapchain、
    /// effect brush 或圆角裁剪。调用方负责把距离做到「条高 + 2px」使玻璃条完全
    /// 越过窗口底边（由 DesktopWindowTarget 自然裁掉），回到原位时精确写 0。
    pub fn set_root_offset_y(&self, y_px: f32) -> Result<()> {
        let y = if y_px.is_finite() { y_px.max(0.0) } else { 0.0 };
        let root_v: Visual = self.root.cast()?;
        unsafe {
            root_v.SetOffset(Vector3 { X: 0.0, Y: y, Z: 0.0 })?;
        }
        Ok(())
    }

    /// 交换链重建（`ResizeBuffers` 之后调用）：surface / surface brush 要跟着换。
    pub fn rebuild_surface(&self, swap: &IDXGISwapChain1) -> Result<()> {
        THREAD.with(|slot| {
            let slot = slot.borrow();
            let t = slot.as_ref().expect("WucRoot 存在 ⇒ 线程合成器存在");
            unsafe {
                let surface = t.interop.CreateCompositionSurfaceForSwapChain(swap)?;
                let brush = t.compositor.CreateSurfaceBrushWithSurface(&surface)?;
                brush.SetStretch(CompositionStretch::Fill)?;
                let b: CompositionBrush = brush.cast()?;
                self.content.SetBrush(&b)?;
            }
            Ok(())
        })
    }

    /// 窗口尺寸变了：root/content/背板几何一起改（背板矩形由调用方重新 set）。
    pub fn set_size(&self, w_px: u32, h_px: u32) -> Result<()> {
        let size = Vector2 { X: w_px as f32, Y: h_px as f32 };
        unsafe {
            let root_v: Visual = self.root.cast()?;
            root_v.SetSize(size)?;
            let content_v: Visual = self.content.cast()?;
            content_v.SetSize(size)?;
            let bd_v: Visual = self.backdrop.cast()?;
            bd_v.SetSize(size)?;
            self.geo.SetSize(size)?;
        }
        Ok(())
    }

    /// 本窗口当前背板模式（重建保模式，见 `mode` 字段注释）。
    pub fn mode(&self) -> BackdropMode {
        self.mode.get()
    }

    /// 当前背板高斯 σ（DIP）。只读诊断/回归用：与 `set_sigma_dip` 写回的 `sigma_px` 同源。
    pub fn sigma_dip(&self) -> f32 {
        (*self.sigma_px.borrow() / self.scale()).max(0.0)
    }

    /// 当前记录的霜白强度 m（0.15–1.0）。非 `Lift` 模式下也会保留最近一次记录值。
    pub fn frost(&self) -> f32 {
        self.frost.get()
    }

    /// 按当前 (σ, 模式, 霜白强度) 一次性更新状态；只有真正改变计算参数的组合才重建 brush。
    /// 同一次更新同时改 σ 与 m 只重建一次。
    fn apply_backdrop_params(
        &self,
        sigma_px: f32,
        mode: BackdropMode,
        frost: f32,
    ) -> Result<()> {
        let sigma_px = if sigma_px.is_finite() {
            sigma_px.max(0.0)
        } else {
            0.0
        };
        let frost = normalize_frost(frost);
        let cur_sigma = *self.sigma_px.borrow();
        let sigma_changed = (cur_sigma - sigma_px).abs() > FACTORY_SIGMA_TOL_PX;
        let mode_changed = self.mode.get() != mode;
        let frost_changed = (self.frost.get() - frost).abs() > FACTORY_FROST_TOL;
        if !sigma_changed && !mode_changed && !frost_changed {
            return Ok(());
        }
        // 只有 Lift 的曲线吃 m；Standard/Darken 只记录、不因白度变化重建。
        let need_rebuild = sigma_changed || mode_changed || (mode == BackdropMode::Lift && frost_changed);
        if !need_rebuild {
            self.frost.set(frost);
            return Ok(());
        }
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let t0 = std::time::Instant::now();
        let ebrush = make_backdrop_brush(sigma_px, mode, frost)?;
        let ebrush2: CompositionBrush = ebrush.cast()?;
        self.backdrop.SetBrush(&ebrush2)?;
        *self.sigma_px.borrow_mut() = sigma_px;
        self.mode.set(mode);
        self.frost.set(frost);
        *self.brush.borrow_mut() = ebrush;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if std::env::var_os("MC_WUC_TIME").is_some() {
            crate::mlog!(
                "WUC σ={:.3} DIP / m={:.3}（{}）换 effect brush 用时 {:.2} ms",
                sigma_px / self.scale(),
                frost,
                mode.label(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(())
    }

    /// 玻璃深浅切换（外观页选了浅/深玻璃时）：当前 σ 不变，换一支新模式的
    /// effect brush；同时沿用最后记录的霜白强度（Lift↔Darken 往返不会退回全亮）。
    /// 工厂按 (σ,模式,m) 缓存，切换成本与改 σ 同级（≈0.02ms）。
    pub fn set_mode(&self, mode: BackdropMode) -> Result<()> {
        if self.mode.get() == mode {
            return Ok(());
        }
        let sigma_px = *self.sigma_px.borrow();
        self.apply_backdrop_params(sigma_px, mode, self.frost.get())
    }

    /// 模糊 σ（DIP）变了：换一支新的 effect brush（模式保持当前 `mode`）。
    ///
    /// 实测一次 0.0–0.2ms（含 factory 重建），所以外观页滑条补间、通知面板
    /// 「起雾」动画都可以逐帧调它 —— 不需要可动画属性那套。
    pub fn set_sigma_dip(&self, sigma_dip: f32) -> Result<()> {
        let sigma_px = sigma_px_from_dip(sigma_dip, self.dpi);
        self.apply_backdrop_params(sigma_px, self.mode.get(), self.frost.get())
    }

    /// 霜白强度 m 变了：沿用当前 σ 与模式重建（仅 `Lift` 需要换 brush，深色/Standard 只记录）。
    pub fn set_backdrop_frost(&self, frost: f32) -> Result<()> {
        let sigma_px = *self.sigma_px.borrow();
        self.apply_backdrop_params(sigma_px, self.mode.get(), frost)
    }

    /// 同一拍同时收到新的 σ 与 m：合并成一次参数更新，避免连续重建两支 brush。
    pub fn set_backdrop_sigma_and_frost(&self, sigma_dip: f32, frost: f32) -> Result<()> {
        let sigma_px = sigma_px_from_dip(sigma_dip, self.dpi);
        self.apply_backdrop_params(sigma_px, self.mode.get(), frost)
    }

    /// 整窗圆角（DIP）变了：只改背板裁剪几何的圆角。
    pub fn set_radius_dip(&self, radius_dip: f32) -> Result<()> {
        let s = self.scale();
        unsafe {
            self.geo
                .SetCornerRadius(Vector2 { X: radius_dip.max(0.0) * s, Y: radius_dip.max(0.0) * s })?
        };
        Ok(())
    }

    /// 断开合成（换新 Gfx 前调用）：丢掉 DesktopWindowTarget 的 COM 引用，
    /// DWM 随之放掉这棵视觉树；调用方随后会把整个 `Gfx` drop 干净。
    pub fn detach(&self) {
        let _ = self.target.borrow_mut().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// lay2 语义（行=输入通道）：out_j = Σ_i in_i·M[i][j] + 常数行。
    /// 拿它钉住兜底矩阵的布局 —— 4×5 版同样能建工厂却静默恒等，
    /// 只有在纯函数层先把「白→A、红→(A,0,0)、alpha 恒等」钉死才防得住写错行序。
    fn apply_cm(m: &[f32; 20], inp: [f32; 4]) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for i in 0..5 {
            let v = if i < 4 { inp[i] } else { 1.0 };
            for j in 0..4 {
                out[j] += v * m[i * 4 + j];
            }
        }
        out
    }

    #[test]
    fn color_matrix_lay2_白乘a且alpha恒等() {
        let m = tone_color_matrix(BackdropMode::Darken, 1.0);
        let a = ADAPTIVE_AMPLITUDE;
        let white = apply_cm(&m, [1.0, 1.0, 1.0, 1.0]);
        assert!((white[0] - a).abs() < 1e-6 && (white[1] - a).abs() < 1e-6);
        assert!((white[2] - a).abs() < 1e-6 && (white[3] - 1.0).abs() < 1e-6, "{white:?}");
        let red = apply_cm(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((red[0] - a).abs() < 1e-6 && red[1] == 0.0 && red[2] == 0.0, "{red:?}");
        let black = apply_cm(&m, [0.0, 0.0, 0.0, 1.0]);
        assert!(black[0] == 0.0 && black[1] == 0.0 && black[2] == 0.0 && black[3] == 1.0);
    }

    /// 浅色兜底矩阵必须逐通道带各自的偏移（R/G/B 不同），alpha 恒等；
    /// 否则 GammaTransfer 被拒回落 ColorMatrix 时会悄悄丢掉冷白偏色。
    #[test]
    fn color_matrix_lift_逐通道偏移与锚点() {
        let m = tone_color_matrix(BackdropMode::Lift, 1.0);
        let o = [
            LIFT_OFFSETS_8[0] / 255.0,
            LIFT_OFFSETS_8[1] / 255.0,
            LIFT_OFFSETS_8[2] / 255.0,
        ];
        let black = apply_cm(&m, [0.0, 0.0, 0.0, 1.0]);
        for c in 0..3 {
            assert!((black[c] - o[c]).abs() < 1e-6, "黑底通道 {c}: {black:?}");
        }
        assert_eq!(black[3], 1.0);
        let white = apply_cm(&m, [1.0, 1.0, 1.0, 1.0]);
        for c in 0..3 {
            assert!(
                (white[c] - (LIFT_AMPLITUDE + o[c])).abs() < 1e-6,
                "白底通道 {c}: {white:?}"
            );
        }
        assert_eq!(white[3], 1.0);
        let red = apply_cm(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((red[0] - (LIFT_AMPLITUDE + o[0])).abs() < 1e-6 && (red[1] - o[1]).abs() < 1e-6);
        assert!(o[2] > o[1] && o[1] > o[0], "浅色偏移应为冷白（B>G>R）");
    }

    /// GammaTransfer（解析式）与 ColorMatrix（5×4 兜底）必须取自同一 `tone(mode,m)`：
    /// 在多个霜白强度、多组输入（含纯黑/纯白/逐通道/灰）下逐通道一致，alpha 恒定 1。
    #[test]
    fn lift_gamma_and_matrix_agree_for_multiple_frost_levels() {
        for m in [
            FROST_MIN,
            minicard_core::glass::frost_strength(30.0),
            minicard_core::glass::frost_strength(50.0),
            0.8,
            1.0,
        ] {
            let t = tone(BackdropMode::Lift, m);
            let mat = tone_color_matrix(BackdropMode::Lift, m);
            for [r, g, b] in [
                [0.0f32, 0.0, 0.0],
                [1.0, 1.0, 1.0],
                [0.2, 0.5, 0.8],
                [0.0, 0.25, 1.0],
            ] {
                let input = [r, g, b, 1.0];
                let actual = apply_cm(&mat, input);
                for c in 0..3 {
                    // GammaTransfer: amplitude·input^exponent + offset（RGB 通道；A 恒等）。
                    let gamma = t.amp[c] * input[c].powf(t.exp) + t.off[c];
                    assert!(
                        (actual[c] - gamma).abs() < 1e-6,
                        "m={m} c={c} input={input:?} gamma={gamma} matrix={}",
                        actual[c]
                    );
                }
                assert!((actual[3] - 1.0).abs() < 1e-6, "alpha 必须恒等");
                assert_eq!(t.exp, 1.0, "Lift 指数固定 1");
            }
        }
    }

    /// m<1 的新 Lift 参数：斜率回到 1、冷白偏移按比例缩小，逐通道与 core 公式对上。
    #[test]
    fn lift_tone_parameters_follow_frost_strength() {
        for (t, m) in [(0.0, 0.15), (30.0, 0.405), (50.0, 0.575), (100.0, 1.0)] {
            let f = minicard_core::glass::frost_strength(t);
            assert!((f - m).abs() < 1e-6);
            let got = tone(BackdropMode::Lift, f);
            let want_amp = 1.0 - m * (1.0 - 0.12);
            assert!((got.amp[0] - want_amp).abs() < 1e-6, "m={m} amp={}", got.amp[0]);
            for c in 0..3 {
                let want_off = m * LIFT_OFFSETS_8[c] / 255.0;
                assert!(
                    (got.off[c] - want_off).abs() < 1e-6,
                    "m={m} c={c} off={} want={want_off}",
                    got.off[c]
                );
                let black = got.amp[c] * 0.0 + got.off[c];
                assert!((black - want_off).abs() < 1e-6);
            }
            assert_eq!(got.exp, 1.0);
        }
        // Standard/Darken 完全不受霜白强度影响（深色不重定标）。
        assert_eq!(tone(BackdropMode::Darken, 0.15).amp, tone(BackdropMode::Darken, 1.0).amp);
        assert_eq!(tone(BackdropMode::Darken, 0.15).off, tone(BackdropMode::Darken, 1.0).off);
        assert_eq!(tone_color_matrix(BackdropMode::Darken, 0.15), tone_color_matrix(BackdropMode::Darken, 1.0));
    }

    /// 工厂缓存键必须同时区分 σ、模式和 m；只改 m / 只改 σ 都 miss；
    /// m 从 1 → 0.405 → 1 往返的每一步都不能误用上一次的工厂缓存。
    #[test]
    fn factory_cache_key_tracks_sigma_frost_and_roundtrips() {
        let sigma = minicard_core::glass::blur_sigma_dip(30.0);
        let m_full = 1.0f32;
        let m_default = minicard_core::glass::frost_strength(30.0);
        let base = FactoryKey::new(sigma, BackdropMode::Lift, m_default);
        assert!(base.matches(&FactoryKey::new(sigma + 0.004, BackdropMode::Lift, m_default + 0.000_05)));
        assert!(
            !base.matches(&FactoryKey::new(sigma, BackdropMode::Lift, m_full)),
            "只改 m 必须 miss"
        );
        assert!(
            !base.matches(&FactoryKey::new(minicard_core::glass::blur_sigma_dip(50.0), BackdropMode::Lift, m_default)),
            "只改 σ 必须 miss"
        );
        assert!(
            !base.matches(&FactoryKey::new(sigma, BackdropMode::Darken, m_default)),
            "改模式必须 miss"
        );
        assert!(
            !base.matches(&FactoryKey::new(5.0, BackdropMode::Standard, m_default)),
            "Standard 与 Lift 不可共用缓存"
        );
        // 单槽工厂缓存：回切到曾用过的 m=1 也不能命中当前 m=0.405 的缓存。
        let mut cached = FactoryKey::new(sigma, BackdropMode::Lift, m_full);
        for next_m in [m_default, m_full] {
            let next = FactoryKey::new(sigma, BackdropMode::Lift, next_m);
            assert!(!cached.matches(&next), "m 往返切到 {next_m} 时误命中旧缓存");
            cached = next;
        }
        // 0 档与 100 档的 m 都必须进键且实际曲线不同。
        let low = tone(BackdropMode::Lift, minicard_core::glass::frost_strength(0.0));
        let high = tone(BackdropMode::Lift, minicard_core::glass::frost_strength(100.0));
        assert!((low.amp[0] - high.amp[0]).abs() > 0.7);
        assert!(low.off[0] < high.off[0]);
    }

    #[test]
    fn sigma_px_keeps_dpr_conversion() {
        let sigma_dip = minicard_core::glass::blur_sigma_dip(50.0);
        assert!((sigma_px_from_dip(sigma_dip, 96.0) - 6.0).abs() < 1e-6);
        assert!((sigma_px_from_dip(sigma_dip, 120.0) - 6.0 * 1.25).abs() < 1e-6);
        assert!((sigma_px_from_dip(sigma_dip, 144.0) - 6.0 * 1.5).abs() < 1e-6);
        assert_eq!(sigma_px_from_dip(-3.0, 120.0), 0.0);
        assert_eq!(sigma_px_from_dip(f32::NAN, 120.0), 0.0);
    }

    #[test]
    fn adaptive_参数冻结在d0结论上() {
        // D0 台架实测：A=0.42 纯白最坏 CR(token)=4.84；A=0.50 只有 3.63。
        // 这里钉住常量本体，防止后人「顺手调亮一点」时没有测试拦。
        assert_eq!(ADAPTIVE_AMPLITUDE, 0.42);
        assert_eq!(ADAPTIVE_EXPONENT, 1.1);
        assert!((ADAPTIVE_WORST_BG_Y - 0.147).abs() < 0.002);
        // 修订八（2026-12-16）：浅玻璃统一成一条折中曲线（斜率 0.12 + 分通道偏移），
        // 材质不再跟文字颜色走。钉住常量防「顺手调亮/调灰」让两个文字档再次分家。
        assert_eq!(LIFT_AMPLITUDE, 0.12);
        assert_eq!(LIFT_OFFSETS_8, [177.2, 179.8, 182.3]);
        assert!((LIFT_MIN_BG_Y - 0.4532).abs() < 0.002);
    }

    /// 修订八：浅玻璃只有一条曲线。除了常量，还钉住用户可见的两个量：
    /// dock 与卡片的中位差（不能回到 0.34 的 30+ 级），和最亮处（不能又变成霜白）。
    #[test]
    fn light_统一曲线锚点与地板() {
        let out = |raw: [f32; 3]| {
            [
                LIFT_AMPLITUDE * raw[0] + LIFT_OFFSETS_8[0],
                LIFT_AMPLITUDE * raw[1] + LIFT_OFFSETS_8[1],
                LIFT_AMPLITUDE * raw[2] + LIFT_OFFSETS_8[2],
            ]
        };
        // 用户实机壁纸中位：dock 在亮底、卡片在暗底。
        let dock = out([174.0, 191.0, 219.0]);
        let card = out([89.0, 97.0, 118.0]);
        for c in 0..3 {
            let d = dock[c] - card[c];
            assert!(d > 8.0 && d < 14.0, "通道 {c}: dock {dock:?} card {card:?} 差 {d}");
            assert!(dock[c] < 215.0, "浅色档又回到霜白的亮度：{dock:?}");
        }
        // 地板亮度：与 color.rs 深字对比度口径共用的常量。
        let floor = [
            LIFT_OFFSETS_8[0] / 255.0,
            LIFT_OFFSETS_8[1] / 255.0,
            LIFT_OFFSETS_8[2] / 255.0,
        ];
        let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let y = 0.2126 * f(floor[0]) + 0.7152 * f(floor[1]) + 0.0722 * f(floor[2]);
        assert!((y - LIFT_MIN_BG_Y).abs() < 0.002, "浅色地板 Y={y}");
    }
}
