//! 液态玻璃 GPU 管线（Windows-only）：嵌入的 HLSL 字节码 + 离屏 D3D11 原语。
//!
//! - 着色器源码：`surface_ps.hlsl` / `blur_ps.hlsl` / `fullscreen_vs.hlsl` / `probe_ps.hlsl`，
//!   由 `build.rs` 在构建期用 Windows SDK fxc 编译到 `OUT_DIR` 后 `include_bytes!` 嵌入；
//!   源码不提交 `.cso` 编译产物，运行时不依赖 SDK fxc 路径，也不每帧重编译。
//!   也可用 `tools/shaders/compile_liquid_glass.ps1` 手动编译到 `compiled/` 查看产物。
//! - 光学数学与 `minicard_core::liquid_glass::evaluate_pixel` 逐行对应；常量缓冲布局 =
//!   `minicard_core::liquid_glass::ShaderUniforms`（12 个 vec4 = 192 字节）。
//! - 本模块只放 GPU 原语与 golden 测试；采集 / 运行时 / Gfx 集成在后续 Gate 3 的
//!   `liquid_glass` 运行时模块里完成。

use windows::core::Result;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11PixelShader, ID3D11SamplerState, ID3D11VertexShader,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_SAMPLER_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_COMPARISON_NEVER,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

/// 嵌入的顶点着色器字节码（全屏三角形，SV_VertexID）。
pub const FULLSCREEN_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fullscreen_vs.cso"));
/// 嵌入的线性解码高斯霜化像素着色器字节码（横向 pass：sRGB 捕获 → 线性 temp）。
pub const BLUR_PS_DECODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/blur_ps_decode.cso"));
/// 嵌入的纯线性高斯霜化像素着色器字节码（纵向 pass：线性 temp → 重霜/轻霜纹理）。
pub const BLUR_PS_LINEAR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/blur_ps_linear.cso"));
/// 嵌入的变化探测探针字节码（64×36 派生摘要，仅用于空闲门控的「有没有变」判断）。
pub const PROBE_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/probe_ps.cso"));
/// 表面着色器字节码：输出 RGBA 顺序（R8G8B8A8_UNORM 目标 / golden 对比）。
pub const SURFACE_PS_RGBA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/surface_ps_rgba.cso"));
/// 表面着色器字节码：输出 BGRA 顺序（B8G8R8A8_UNORM 目标 / D2D 位图）。
pub const SURFACE_PS_BGRA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/surface_ps_bgra.cso"));

/// 全屏三角形顶点着色器。
pub fn create_fullscreen_vs(device: &ID3D11Device) -> Result<ID3D11VertexShader> {
    unsafe {
        let mut vs: Option<ID3D11VertexShader> = None;
        device.CreateVertexShader(FULLSCREEN_VS, None, Some(&mut vs))?;
        vs.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
    }
}

/// 霜化模糊像素着色器；`decode=true` 取横向解码变体（sRGB → 线性），否则取纵向线性变体。
pub fn create_blur_ps(device: &ID3D11Device, decode: bool) -> Result<ID3D11PixelShader> {
    let bytes = if decode { BLUR_PS_DECODE } else { BLUR_PS_LINEAR };
    unsafe {
        let mut ps: Option<ID3D11PixelShader> = None;
        device.CreatePixelShader(bytes, None, Some(&mut ps))?;
        ps.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
    }
}

/// 表面像素着色器；`bgra_output=true` 时输出 BGRA 分量顺序（配合 B8G8R8A8_UNORM 目标）。
pub fn create_surface_ps(device: &ID3D11Device, bgra_output: bool) -> Result<ID3D11PixelShader> {
    let bytes = if bgra_output { SURFACE_PS_BGRA } else { SURFACE_PS_RGBA };
    unsafe {
        let mut ps: Option<ID3D11PixelShader> = None;
        device.CreatePixelShader(bytes, None, Some(&mut ps))?;
        ps.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
    }
}

/// 变化探测探针像素着色器（下采样代理图，只用于空闲门控）。
pub fn create_probe_ps(device: &ID3D11Device) -> Result<ID3D11PixelShader> {
    unsafe {
        let mut ps: Option<ID3D11PixelShader> = None;
        device.CreatePixelShader(PROBE_PS, None, Some(&mut ps))?;
        ps.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
    }
}

/// 线性/线性/点 + clamp-to-edge 采样器（sharp 与 frost 纹理都用它；坐标越界夹到边缘）。
pub fn create_linear_clamp_sampler(device: &ID3D11Device) -> Result<ID3D11SamplerState> {
    unsafe {
        let desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        device.CreateSamplerState(&desc, Some(&mut sampler))?;
        sampler.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
    }
}

/// 霜化高斯核半径（像素，与 HLSL blur_ps 的 `round(b0.w)` 同口径）：`ceil(3σ)`，至少 1。
pub fn gaussian_radius(sigma_px: f32) -> u32 {
    let s = if sigma_px.is_finite() { sigma_px.max(0.5) } else { 8.0 };
    (3.0 * s).ceil().max(1.0) as u32
}

/// 归一化一维高斯核（下标 k ∈ [-r, r] 对应索引 k+r）：`exp(-0.5·(k/σ)²)`。
pub fn gaussian_kernel(sigma_px: f32) -> Vec<f32> {
    let s = if sigma_px.is_finite() { sigma_px.max(0.5) } else { 8.0 };
    let r = gaussian_radius(s) as i32;
    let mut w: Vec<f32> = (-r..=r)
        .map(|k| {
            let x = k as f32 / s;
            (-0.5 * x * x).exp()
        })
        .collect();
    let sum: f32 = w.iter().sum();
    for v in &mut w {
        *v /= sum;
    }
    w
}

/// 纹理尺寸/格式便捷类型（供 runtime 与测试共用）。
pub fn full_texture_desc(
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    bind_flags: u32,
) -> windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC {
    windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC {
        Width: width.max(1),
        Height: height.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT,
        BindFlags: bind_flags,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

pub mod runtime;

#[cfg(test)]
mod tests;
