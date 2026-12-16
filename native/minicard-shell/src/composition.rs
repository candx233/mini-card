//! WUC（`Windows.UI.Composition`）合成根：窗口的**唯一**合成方式。
//!
//! 方案见 `docs/composition-wuc-plan.md`。我们在 2026-12-05 把它定为唯一实现：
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
//! 深玻璃 `Darken`：`C_out = 0.42·C^1.1` 压顶（D0 冻结），保白字；浅玻璃分两档：
//! 白字沿用 `Lift`（`0.34·C+0.62`，158–245），深字走 `Frost`（修订六，dock 霜白基线：
//! 低斜率 + 分通道偏移，把背板收进 dock 实测的霜白带内）。Gamma 建链
//! 失败 → ColorMatrix（5×4「行=输入通道」lay2 版）→ 普通模糊链，三级回落不黑窗。
//!
//! Win2D 之外没有现成的 effect description，这里手写了一个只描述 `CLSID_D2D1GaussianBlur`
//! 的最小 COM 对象（`IGraphicsEffect` + `IGraphicsEffectSource` + 私有 `IGraphicsEffectD2D1Interop`）。

#![allow(non_snake_case, unused_unsafe)]

use std::cell::RefCell;
use std::ffi::c_void;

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

/// 背板效果链档位：产品窗口按玻璃深浅 + 文字深浅选 `Darken`/`Lift`/`Frost`
/// （可热切换，见 `WucRoot::set_mode`），`Standard` 只供探针/对照显式使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackdropMode {
    /// 只有高斯模糊（旧链，探针恒等/性能对照用）。
    Standard,
    /// 深玻璃：模糊后限亮曲线 `0.42·C^1.1` 压顶（背板 ≤107），保白字。
    Darken,
    /// 浅玻璃 + 白字：模糊后上提曲线 `0.34·C+0.62`（背板 158–245）。
    Lift,
    /// 浅玻璃 + 深字（0.1.7 修订六）：dock 霜白基线。`C_out = 0.05·C + 分通道偏移`
    /// （R 208.3 / G 213.45 / B 222.05，8bit 口径），背板约 208–235；dock 在典型亮底
    /// 下的实测中位 (217,223,233) 原样保留，卡片/通知面板/菜单从偏灰拉到同一霜白带。
    Frost,
}

impl BackdropMode {
    pub fn label(self) -> &'static str {
        match self {
            BackdropMode::Standard => "standard",
            BackdropMode::Darken => "darken",
            BackdropMode::Lift => "lift",
            BackdropMode::Frost => "frost",
        }
    }
}

/// 限亮（Darken）曲线振幅 A（D0 实测冻结）：纯白 underlay 输出 sRGB 107，
/// 真实 fg token 对比度 4.84:1。**不得上调**（A=0.50 时只剩 3.63:1）。
pub const ADAPTIVE_AMPLITUDE: f32 = 0.42;
/// 限亮曲线指数 p：只雕中间调（纯色/纯白格与 p 无关），1.1 为 D0 推荐折中。
pub const ADAPTIVE_EXPONENT: f32 = 1.1;
/// 最坏背板（纯白 underlay、纱 α=0）经限亮曲线后的 WCAG 相对亮度 Y≈0.147。
/// 白字 token 对比度验收的统一最坏底（`docs/bench-d0-report.md` §3）。
pub const ADAPTIVE_WORST_BG_Y: f32 = 0.147;

/// 上提（Lift）曲线：`C_out = 0.34·C + 0.62`（sRGB 编码域）。
/// 黑 underlay 地板 158（Y≈0.342）、白 underlay 天花板 245，保深墨字 ≥5.4:1，
/// 且背板整体在浅色区间 —— 「白色感」的来源（限亮曲线最高才 107，必然偏灰）。
/// 修订五（2026-12-16，用户再报「浅档偏灰」）：旧 `0.20·C+0.58` 把全域压进
/// 148–199 的窄带——天花板 199 让亮壁纸也显灰，斜率 0.20 又把壁纸颜色/纹理
/// 洗掉八成，整块卡面只剩一坨均匀灰。改 0.34/0.62 后中调明显提亮、保留的
/// 壁纸变化近翻倍（87 级），地板 Y 反而略升（0.296→0.342），深字对比度不降。
/// 「只能这样」不成立的另一半：下限由纯黑 underlay 决定（深字 ≥4.5 需要
/// Y≳0.26），所以再白就得继续抬 offset、压斜率换平整——那是旋钮不是墙。
pub const LIFT_AMPLITUDE: f32 = 0.34;
pub const LIFT_OFFSET: f32 = 0.62;
/// 最坏底（纯黑 underlay、纱 α=0）经上提曲线后的 WCAG 相对亮度 Y≈0.342。
pub const LIFT_MIN_BG_Y: f32 = 0.342;

/// 霜白（Frost，浅玻璃 + 深字）曲线：`C_out = FROST_AMPLITUDE·C + FROST_OFFSETS_8[通道]/255`
/// （sRGB 编码域；GammaTransfer / ColorMatrix 兜底同一套参数）。
///
/// 修订六（2026-12-16，用户实报「dock 和卡片颜色不一样，包括打开的通知卡；以 dock 为基线」）：
/// 实测旧 `Lift` 下三处背板——dock 中位 (217,223,233)（底部亮壁纸 raw≈174/191/219）、
/// 卡片中位 (188,191,198)（顶部暗壁纸 raw≈89/97/118）、打开的通知面板 (184,187,199)
/// （还在 Lift 之上叠了 12% 黑 scrim）——确实不同。根因是同一斜率的 Lift 仍把 87 级的
/// 壁纸明暗差原样带到玻璃上，而 dock 恰好压在亮的底部。霜白把斜率降到 0.05 并把
/// 三个通道的偏移按 dock 基线锚定：raw(174,191,219) → (217,223,233)（dock 中位不变），
/// 卡片中位 → ≈(212.8,218.3,228.0)（离 dock 只差 ≈4–5 级），通知面板（去掉深字不该有的
/// 黑 scrim）→ ≈(215.7,221.7,232.3)，三处肉眼同一块冷白磨砂玻璃，只剩很轻的壁纸冷暖/明暗。
/// 对深字只赚不赔：最坏底亮度从 Lift 的 Y≈0.342 升到 ≈0.6655，深墨正文对比度 ≈11.2:1
/// （次级文字 muted ≈7.7:1）。
pub const FROST_AMPLITUDE: f32 = 0.05;
/// 分通道偏移（8bit 口径；除 255 得归一化值）。R/G/B 不同是为了保住 dock 实测的冷蓝白。
pub const FROST_OFFSETS_8: [f32; 3] = [208.3, 213.45, 222.05];
/// 霜白最暗底（纯黑 underlay、纱 α=0）RGB≈(208,213,222) 的 WCAG 相对亮度。
pub const FROST_MIN_BG_Y: f32 = 0.6655;

#[derive(Clone, Copy)]
struct Tone {
    amp: [f32; 3],
    exp: f32,
    off: [f32; 3],
}

/// 各背板模式的逐通道曲线参数（唯一来源：GammaTransfer 与 ColorMatrix 兜底都从这里取）。
fn tone(mode: BackdropMode) -> Tone {
    match mode {
        BackdropMode::Frost => Tone {
            amp: [FROST_AMPLITUDE; 3],
            exp: 1.0,
            off: [
                FROST_OFFSETS_8[0] / 255.0,
                FROST_OFFSETS_8[1] / 255.0,
                FROST_OFFSETS_8[2] / 255.0,
            ],
        },
        BackdropMode::Lift => Tone {
            amp: [LIFT_AMPLITUDE; 3],
            exp: 1.0,
            off: [LIFT_OFFSET; 3],
        },
        _ => Tone {
            amp: [ADAPTIVE_AMPLITUDE; 3],
            exp: ADAPTIVE_EXPONENT,
            off: [0.0; 3],
        },
    }
}

/// ColorMatrix 兜底矩阵（lay2：**5 行×4 列、行=输入通道** R/G/B/A/常数，
/// 列=输出 R/G/B/A，行主序）。限亮版在 D0 台架实测白→107 与理论吻合；
/// 4×5「输出行」布局在 premultiplied 下工厂成功但画面恒等（静默假成功），禁用。
fn tone_color_matrix(mode: BackdropMode) -> [f32; 20] {
    let Tone { amp: a, off: o, .. } = tone(mode);
    [
        a[0], 0.0, 0.0, 0.0, // R 输入 → R 输出
        0.0, a[1], 0.0, 0.0, // G
        0.0, 0.0, a[2], 0.0, // B
        0.0, 0.0, 0.0, 1.0, // A（alpha 恒等）
        o[0], o[1], o[2], 0.0, // 常数行（给 R/G/B 各加本通道偏移；限亮版全 0）
    ]
}

/// GammaTransfer 描述节点（照 D0 台架 `effect.rs` 的官方常量口径）：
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
    /// 当前 effect factory：键 = (σ 像素, 背板模式)；滑条/起雾/模式改了要重建。
    /// 模式进键是必须的 —— 同一 σ 下 Standard 与 Darken 是两支不同的图，
    /// 只按 σ 缓存会让后建的窗口吃错链（D1 验收「重建保模式、无路径退回普通」的根）。
    factory: RefCell<Option<(f32, BackdropMode, CompositionEffectFactory)>>,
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

/// 按 (σ, 模式) 建一支 effect factory。自适应模式的三级链：
/// GammaTransfer → ColorMatrix(lay2) → Standard，每级失败都记日志后回落，
/// 绝不黑窗（D0 已实测两级拒绝都在工厂层以 HRESULT 出现）。
fn build_factory(
    compositor: &Compositor,
    sigma_px: f32,
    mode: BackdropMode,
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
        // 自适应第一级：GammaTransfer（参数统一来自 `tone`；Frost 为逐通道不同的
        // amp/off，Darken/Lift 三通道相同；alpha 恒等，ClampOutput=TRUE）
        let t = tone(mode);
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
                matrix: tone_color_matrix(mode),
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

/// 拿当前 (σ, 模式) 对应的 effect factory（必要时重建）。要求线程合成器已就绪。
fn factory_for(sigma_px: f32, mode: BackdropMode) -> Result<CompositionEffectFactory> {
    THREAD.with(|slot| {
        let slot = slot.borrow();
        let t = slot.as_ref().expect("WucRoot 存在 ⇒ 线程合成器存在");
        let compositor = t.compositor.clone();
        let mut fac = t.factory.borrow_mut();
        let need = match fac.as_ref() {
            Some((s, m, _)) => (*s - sigma_px).abs() > 0.01 || *m != mode,
            None => true,
        };
        if need {
            let ef = build_factory(&compositor, sigma_px, mode)?;
            *fac = Some((sigma_px, mode, ef));
        }
        Ok(fac.as_ref().expect("刚建好").2.clone())
    })
}

/// 从当前 (σ, 模式) 的工厂造一支「背板模糊笔」。
fn make_backdrop_brush(sigma_px: f32, mode: BackdropMode) -> Result<CompositionEffectBrush> {
    let factory = factory_for(sigma_px, mode)?;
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
        let sigma_px = (INITIAL_SIGMA_DIP * scale).max(0.0);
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

            let ebrush = make_backdrop_brush(sigma_px, mode)?;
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

    /// 玻璃深浅切换（外观页选了浅/深玻璃时）：当前 σ 不变，换一支新模式的
    /// effect brush。工厂按 (σ,模式) 缓存，切换成本与改 σ 同级（≈0.02ms）。
    pub fn set_mode(&self, mode: BackdropMode) -> Result<()> {
        if self.mode.get() == mode {
            return Ok(());
        }
        let sigma_px = *self.sigma_px.borrow();
        let ebrush = make_backdrop_brush(sigma_px, mode)?;
        let ebrush2: CompositionBrush = ebrush.cast()?;
        self.backdrop.SetBrush(&ebrush2)?;
        *self.brush.borrow_mut() = ebrush;
        self.mode.set(mode);
        Ok(())
    }

    /// 模糊 σ（DIP）变了：换一支新的 effect brush（模式保持当前 `mode`）。
    ///
    /// 实测一次 0.0–0.2ms（含 factory 重建），所以外观页滑条补间、通知面板
    /// 「起雾」动画都可以逐帧调它 —— 不需要可动画属性那套。
    pub fn set_sigma_dip(&self, sigma_dip: f32) -> Result<()> {
        let sigma_px = (sigma_dip.max(0.0) * self.scale()).max(0.0);
        if (*self.sigma_px.borrow() - sigma_px).abs() < 0.01 {
            return Ok(());
        }
        let t0 = std::time::Instant::now();
        let ebrush = make_backdrop_brush(sigma_px, self.mode.get())?;
        let ebrush2: CompositionBrush = ebrush.cast()?;
        self.backdrop.SetBrush(&ebrush2)?;
        *self.sigma_px.borrow_mut() = sigma_px;
        *self.brush.borrow_mut() = ebrush;
        if std::env::var_os("MC_WUC_TIME").is_some() {
            crate::mlog!(
                "WUC σ={sigma_dip:.2} 换 effect brush 用时 {:.2} ms",
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(())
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
        let m = tone_color_matrix(BackdropMode::Darken);
        let a = ADAPTIVE_AMPLITUDE;
        let white = apply_cm(&m, [1.0, 1.0, 1.0, 1.0]);
        assert!((white[0] - a).abs() < 1e-6 && (white[1] - a).abs() < 1e-6);
        assert!((white[2] - a).abs() < 1e-6 && (white[3] - 1.0).abs() < 1e-6, "{white:?}");
        let red = apply_cm(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((red[0] - a).abs() < 1e-6 && red[1] == 0.0 && red[2] == 0.0, "{red:?}");
        let black = apply_cm(&m, [0.0, 0.0, 0.0, 1.0]);
        assert!(black[0] == 0.0 && black[1] == 0.0 && black[2] == 0.0 && black[3] == 1.0);
    }

    #[test]
    fn color_matrix_lift_黑地板o且白到a加o() {
        let m = tone_color_matrix(BackdropMode::Lift);
        let (a, o) = (LIFT_AMPLITUDE, LIFT_OFFSET);
        let black = apply_cm(&m, [0.0, 0.0, 0.0, 1.0]);
        assert!((black[0] - o).abs() < 1e-6 && (black[1] - o).abs() < 1e-6 && black[3] == 1.0);
        let white = apply_cm(&m, [1.0, 1.0, 1.0, 1.0]);
        assert!((white[0] - (a + o)).abs() < 1e-6 && (white[3] - 1.0).abs() < 1e-6, "{white:?}");
        let red = apply_cm(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((red[0] - (a + o)).abs() < 1e-6 && (red[1] - o).abs() < 1e-6, "{red:?}");
    }

    /// 霜白兜底矩阵必须逐通道带各自的偏移（R/G/B 不同），alpha 恒等；
    /// 否则 GammaTransfer 被拒回落 ColorMatrix 时会悄悄丢掉 dock 的冷白偏色。
    #[test]
    fn color_matrix_frost_逐通道偏移与锚点() {
        let m = tone_color_matrix(BackdropMode::Frost);
        let o = [
            FROST_OFFSETS_8[0] / 255.0,
            FROST_OFFSETS_8[1] / 255.0,
            FROST_OFFSETS_8[2] / 255.0,
        ];
        let black = apply_cm(&m, [0.0, 0.0, 0.0, 1.0]);
        for c in 0..3 {
            assert!((black[c] - o[c]).abs() < 1e-6, "黑底通道 {c}: {black:?}");
        }
        assert_eq!(black[3], 1.0);
        let white = apply_cm(&m, [1.0, 1.0, 1.0, 1.0]);
        for c in 0..3 {
            assert!(
                (white[c] - (FROST_AMPLITUDE + o[c])).abs() < 1e-6,
                "白底通道 {c}: {white:?}"
            );
        }
        assert_eq!(white[3], 1.0);
        let red = apply_cm(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((red[0] - (FROST_AMPLITUDE + o[0])).abs() < 1e-6 && (red[1] - o[1]).abs() < 1e-6);
        assert!(o[2] > o[1] && o[1] > o[0], "霜白偏移应为冷蓝白（B>G>R）");
    }

    #[test]
    fn adaptive_参数冻结在d0结论上() {
        // D0 台架实测：A=0.42 纯白最坏 CR(token)=4.84；A=0.50 只有 3.63。
        // 这里钉住常量本体，防止后人「顺手调亮一点」时没有测试拦。
        assert_eq!(ADAPTIVE_AMPLITUDE, 0.42);
        assert_eq!(ADAPTIVE_EXPONENT, 1.1);
        assert!((ADAPTIVE_WORST_BG_Y - 0.147).abs() < 0.002);
        // 修订五（2026-12-16）：0.20/0.58 的 148–199 窄带被用户实测报灰，
        // 改 0.34/0.62（158–245）。钉住新值防「顺手改回窄带」无声发生。
        assert_eq!(LIFT_AMPLITUDE, 0.34);
        assert_eq!(LIFT_OFFSET, 0.62);
        assert!((LIFT_MIN_BG_Y - 0.342).abs() < 0.002);
    }

    /// 修订六：Frost 锚定用户实测的 dock 中位色 (217,223,233)（背后 raw≈174/191/219）。
    /// 钉死斜率与三通道偏移，防止日后「顺手调亮/调灰」让卡片与 dock 再次分家。
    #[test]
    fn frost_锚定dock霜白基线且冻结() {
        assert_eq!(FROST_AMPLITUDE, 0.05);
        assert_eq!(FROST_OFFSETS_8, [208.3, 213.45, 222.05]);
        let anchor_raw = [174.0f32, 191.0, 219.0];
        let want = [217.0f32, 223.0, 233.0];
        for c in 0..3 {
            let got = FROST_AMPLITUDE * anchor_raw[c] + FROST_OFFSETS_8[c];
            assert!((got - want[c]).abs() < 0.05, "通道 {c}: {got} vs {}", want[c]);
        }
        // 卡片中位底（raw≈89/97/118）应被拉到 dock 同一霜白带，而不是停在旧 Lift 的灰蓝。
        let card = [
            FROST_AMPLITUDE * 89.0 + FROST_OFFSETS_8[0],
            FROST_AMPLITUDE * 97.0 + FROST_OFFSETS_8[1],
            FROST_AMPLITUDE * 118.0 + FROST_OFFSETS_8[2],
        ];
        for c in 0..3 {
            assert!(card[c] >= 210.0, "卡片通道 {c} 未被抬高: {card:?}");
            assert!(want[c] - card[c] <= 6.0, "卡片通道 {c} 仍离 dock 太远: {card:?}");
        }
        // 地板亮度：与 color.rs 深字对比度口径共用的常量。
        let floor = [
            FROST_OFFSETS_8[0] / 255.0,
            FROST_OFFSETS_8[1] / 255.0,
            FROST_OFFSETS_8[2] / 255.0,
        ];
        let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let y = 0.2126 * f(floor[0]) + 0.7152 * f(floor[1]) + 0.0722 * f(floor[2]);
        assert!((y - FROST_MIN_BG_Y).abs() < 0.002, "霜白地板 Y={y}");
    }
}
