//! Gate 2 · 独立 HLSL pass 与 CPU 参考的 golden 比对测试。
//!
//! 真实 D3D11 硬件设备上跑：上传静态测试纹理 → 两次高斯模糊 pass（float）→ 表面着色器 pass
//! → readback RGBA8；同输入喂给 `minicard_core::liquid_glass::evaluate_pixel` 逐像素对比。
//! 容差：内部（alpha 全覆盖）RGB ≤1 码值；边缘 AA 带允许 ≤2 码值、alpha ≤1；边界外 alpha=0。
//! 设置 `MC_LIQUID_GATE2_OUT=<dir>` 时把 GPU/CPU 结果 PNG 与 `summary_core.md` / `summary_dpr.md` 落盘（证据/复跑）。
//!
//! 设备不可用（无硬件 D3D11 / 远程软件渲染）时返回空并通过——与现有 `gfx_tests` 同口径；
//! 本机 release 证据由实际运行记录证明不是空跑。

use super::*;
use minicard_core::liquid_glass::{
    self as lg, CardDensity, MaterialMode, OpticsRecipe, QualityTier, ShaderUniforms,
    SurfaceFrame, SurfacePolicy, SurfaceRole,
};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::core::Result;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11Query, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP,
    D3D11_QUERY_TIMESTAMP_DISJOINT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_SAMPLE_DESC,
};

fn put4(buf: &mut [u8], off: usize, v: [f32; 4]) {
    for i in 0..4 {
        buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&v[i].to_le_bytes());
    }
}

const BG_W: u32 = 448;
const BG_H: u32 = 288;
const ORIGIN: [f32; 2] = [64.0, 48.0];

// ───────────────────────────── 测试图像（静态、确定性） ─────────────────────────────

#[derive(Clone)]
struct Img {
    w: u32,
    h: u32,
    rgb: Vec<[u8; 3]>,
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn img_from_fn(w: u32, h: u32, f: impl Fn(f32, f32) -> [f32; 3]) -> Img {
    let mut rgb = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let v = (y as f32 + 0.5) / h as f32;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let c = f(u, v);
            rgb.push([
                (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ]);
        }
    }
    Img { w, h, rgb }
}

fn blob(u: f32, v: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let dx = (u - cx) * 1.5;
    let dy = v - cy;
    (-(dx * dx + dy * dy) / (r * r)).exp()
}

fn bg_green() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let leaf = ((u * 19.0).sin() * 0.5 + (v * 13.0 + u * 7.0).sin() * 0.5) * 0.5 + 0.5;
        let fine = (u * 67.0 + v * 59.0).sin() * 0.5 + 0.5;
        let b1 = blob(u, v, 0.30, 0.32, 0.16);
        let b2 = blob(u, v, 0.72, 0.58, 0.20);
        let dark = blob(u, v, 0.52, 0.85, 0.25);
        let mut r = 0.12 + 0.18 * leaf + 0.05 * fine + 0.55 * b1 + 0.38 * b2;
        let mut g = 0.26 + 0.32 * leaf + 0.06 * fine + 0.45 * b1 + 0.30 * b2;
        let mut b = 0.07 + 0.10 * leaf + 0.03 * fine + 0.12 * b1 + 0.10 * b2;
        let k = 1.0 - 0.65 * dark;
        r *= k;
        g *= k;
        b *= k;
        [r, g, b]
    })
}

fn bg_blue() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let streak = (((u * 3.0 + v) * 14.0).sin() * 0.5 + 0.5).powi(3);
        let glow = blob(u, v, 0.68, 0.30, 0.22);
        [
            0.05 + 0.10 * v + 0.20 * streak + 0.25 * glow,
            0.16 + 0.22 * v + 0.28 * streak + 0.35 * glow,
            0.42 + 0.30 * v + 0.30 * streak + 0.30 * glow,
        ]
    })
}

fn bg_warm() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let sun = blob(u, v, 0.34, 0.68, 0.20);
        let purple = smoothstep(0.45, 0.95, u + 0.35 * v);
        let band = smoothstep(0.38, 0.50, v + 0.12 * (u * 8.0).sin());
        [
            0.30 + 0.62 * sun + 0.42 * band - 0.18 * purple * (1.0 - band),
            0.34 + 0.42 * sun + 0.20 * band - 0.16 * purple,
            0.52 - 0.10 * band + 0.22 * purple + 0.12 * sun,
        ]
    })
}

fn bg_gray() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let base = 0.16 + 0.62 * smoothstep(0.0, 1.0, 0.7 * u + 0.3 * v);
        let check = if ((u * 22.0) as i32 + (v * 22.0) as i32) % 2 == 0 { 0.08 } else { 0.0 };
        [base + check, base + check, base + check]
    })
}

fn bg_stripes() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let x = (u * BG_W as f32) as i32;
        let y = (v * BG_H as f32) as i32;
        let vband = (x / 12) % 2 == 0;
        let hband = (y / 20) % 3 == 0;
        if hband {
            [0.10, 0.55, 0.90]
        } else if vband {
            [0.97, 0.97, 0.97]
        } else {
            [0.04, 0.04, 0.04]
        }
    })
}

fn bg_text() -> Img {
    // 亮底密集细线（模拟文档/界面小字）+ 色块/链接/高亮
    img_from_fn(BG_W, BG_H, |u, v| {
        let x = (u * BG_W as f32) as i32;
        let y = (v * BG_H as f32) as i32;
        let row = y / 9;
        let in_row = y % 9;
        let glyph = ((x / 2 + row * 7) % 9 != 0) && ((x + row * 3) % 5 != 0);
        let mut c = if in_row >= 2 && in_row <= 5 && glyph && row % 7 != 6 {
            [0.12, 0.14, 0.18]
        } else {
            [0.96, 0.96, 0.95]
        };
        if row % 7 == 6 {
            c = [0.93, 0.92, 0.90];
        }
        if u > 0.72 && u < 0.88 && v > 0.18 && v < 0.34 {
            c = [0.10, 0.42, 0.92];
        }
        if u > 0.08 && u < 0.22 && v > 0.70 && v < 0.80 {
            c = [0.95, 0.82, 0.22];
        }
        if u > 0.45 && u < 0.56 && v > 0.55 && v < 0.66 {
            c = [0.18, 0.72, 0.50];
        }
        c
    })
}

fn bg_photo() -> Img {
    img_from_fn(BG_W, BG_H, |u, v| {
        let diag = smoothstep(0.42, 0.50, u + v * 0.6);
        let sphere = blob(u, v, 0.62, 0.38, 0.19);
        let sphere2 = blob(u, v, 0.26, 0.62, 0.17);
        let stripes = (((u * 44.0).sin() + 0.5) * 0.5).clamp(0.0, 1.0) * smoothstep(0.25, 0.45, v) * (1.0 - smoothstep(0.55, 0.75, v));
        [
            (0.85 * diag + 0.12 * (1.0 - diag)) + 0.55 * sphere + 0.20 * sphere2 + 0.25 * stripes,
            (0.30 * diag + 0.65 * (1.0 - diag)) + 0.25 * sphere + 0.50 * sphere2 + 0.20 * stripes,
            (0.28 * diag + 0.72 * (1.0 - diag)) + 0.10 * sphere + 0.35 * sphere2 + 0.30 * stripes,
        ]
    })
}

#[derive(Clone, Copy)]
enum Bg {
    Green,
    Blue,
    Warm,
    Gray,
    Stripes,
    Text,
    Photo,
}

impl Bg {
    fn make(self) -> Img {
        match self {
            Bg::Green => bg_green(),
            Bg::Blue => bg_blue(),
            Bg::Warm => bg_warm(),
            Bg::Gray => bg_gray(),
            Bg::Stripes => bg_stripes(),
            Bg::Text => bg_text(),
            Bg::Photo => bg_photo(),
        }
    }
}

// ───────────────────────────── CPU 参考（与 GPU 对齐） ─────────────────────────────

fn srgb_to_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// 可分离高斯模糊（与 `blur_ps.hlsl` 同式）：σ 像素、半径 ceil(3σ)、clamp-to-edge、f32 累加。
/// 横向 pass 先逐 tap 把 sRGB 编码输入解码到线性光，纵向 pass 在线性光累加；输出线性光。
fn cpu_blur(img: &Img, sigma_px: f32) -> Vec<[f32; 3]> {
    let w = img.w as usize;
    let h = img.h as usize;
    let kernel = gaussian_kernel(sigma_px);
    let r = (kernel.len() / 2) as i32;
    let mut tmp = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (ki, k) in (-r..=r).enumerate() {
                let sx = (x as i32 + k).clamp(0, w as i32 - 1) as usize;
                let px = img.rgb[y * w + sx];
                let wgt = kernel[ki];
                for c in 0..3 {
                    acc[c] += srgb_to_linear(px[c] as f32 / 255.0) * wgt;
                }
            }
            tmp[y * w + x] = acc;
        }
    }
    let mut out = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (ki, k) in (-r..=r).enumerate() {
                let sy = (y as i32 + k).clamp(0, h as i32 - 1) as usize;
                let px = tmp[sy * w + x];
                let wgt = kernel[ki];
                for c in 0..3 {
                    acc[c] += px[c] * wgt;
                }
            }
            out[y * w + x] = acc;
        }
    }
    out
}

struct CpuSampler<'a> {
    sharp: &'a Img,
    heavy: &'a [[f32; 3]],
    light: &'a [[f32; 3]],
    w: usize,
    h: usize,
}

impl CpuSampler<'_> {
    /// 连续坐标（像素中心在 i+0.5）双线性 + clamp-to-edge，与 GPU 线性 clamp 采样对齐。
    fn bilinear_sharp(&self, c: [f32; 2]) -> [f32; 3] {
        let x = c[0] - 0.5;
        let y = c[1] - 0.5;
        let x0f = x.floor();
        let y0f = y.floor();
        let fx = x - x0f;
        let fy = y - y0f;
        let x0 = x0f as i32;
        let y0 = y0f as i32;
        let cx = |i: i32| i.clamp(0, self.w as i32 - 1) as usize;
        let cy = |i: i32| i.clamp(0, self.h as i32 - 1) as usize;
        let p = |xx: usize, yy: usize| -> [f32; 3] {
            let px = self.sharp.rgb[yy * self.w + xx];
            [px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0]
        };
        let (x0, x1, y0, y1) = (cx(x0), cx(x0 + 1), cy(y0), cy(y0 + 1));
        let a = p(x0, y0);
        let b = p(x1, y0);
        let d = p(x0, y1);
        let e = p(x1, y1);
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = d[i] + (e[i] - d[i]) * fx;
            out[i] = top + (bottom - top) * fy;
        }
        out
    }

    fn bilinear_linear(&self, c: [f32; 2], data: &[[f32; 3]]) -> [f32; 3] {
        let x = c[0] - 0.5;
        let y = c[1] - 0.5;
        let x0f = x.floor();
        let y0f = y.floor();
        let fx = x - x0f;
        let fy = y - y0f;
        let x0 = x0f as i32;
        let y0 = y0f as i32;
        let cx = |i: i32| i.clamp(0, self.w as i32 - 1) as usize;
        let cy = |i: i32| i.clamp(0, self.h as i32 - 1) as usize;
        let p = |xx: usize, yy: usize| data[yy * self.w + xx];
        let (x0, x1, y0, y1) = (cx(x0), cx(x0 + 1), cy(y0), cy(y0 + 1));
        let a = p(x0, y0);
        let b = p(x1, y0);
        let d = p(x0, y1);
        let e = p(x1, y1);
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = d[i] + (e[i] - d[i]) * fx;
            out[i] = top + (bottom - top) * fy;
        }
        out
    }

    fn sample(&self, c: [f32; 2], layer: lg::SampleLayer) -> [f32; 3] {
        match layer {
            lg::SampleLayer::Sharp => self.bilinear_sharp(c),
            lg::SampleLayer::HeavyFrost => self.bilinear_linear(c, self.heavy),
            lg::SampleLayer::LightFrost => self.bilinear_linear(c, self.light),
        }
    }
}

// ───────────────────────────── GPU 离屏设备与资源 ─────────────────────────────

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    blur_decode: ID3D11PixelShader,
    blur_linear: ID3D11PixelShader,
    surface_rgba: ID3D11PixelShader,
    surface_bgra: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
}

fn try_gpu() -> Option<Gpu> {
    unsafe {
        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        if D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .is_err()
        {
            return None;
        }
        let device = device?;
        let ctx = ctx?;
        let vs = create_fullscreen_vs(&device).ok()?;
        let blur_decode = create_blur_ps(&device, true).ok()?;
        let blur_linear = create_blur_ps(&device, false).ok()?;
        let surface_rgba = create_surface_ps(&device, false).ok()?;
        let surface_bgra = create_surface_ps(&device, true).ok()?;
        let sampler = create_linear_clamp_sampler(&device).ok()?;
        Some(Gpu {
            device,
            ctx,
            vs,
            blur_decode,
            blur_linear,
            surface_rgba,
            surface_bgra,
            sampler,
        })
    }
}

fn make_tex(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind: u32,
) -> Result<ID3D11Texture2D> {
    let desc: D3D11_TEXTURE2D_DESC = full_texture_desc(w, h, format, bind);
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn make_srv(device: &ID3D11Device, tex: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    unsafe { device.CreateShaderResourceView(tex, None, Some(&mut srv))? };
    srv.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn make_rtv(device: &ID3D11Device, tex: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
    let mut rtv: Option<ID3D11RenderTargetView> = None;
    unsafe { device.CreateRenderTargetView(tex, None, Some(&mut rtv))? };
    rtv.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn make_cb_bytes(device: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11Buffer> {
    let mut padded = vec![0u8; (bytes.len() + 15) / 16 * 16];
    padded[..bytes.len()].copy_from_slice(bytes);
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: padded.len() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut cb: Option<ID3D11Buffer> = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut cb))? };
    cb.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn upload_cb(ctx: &ID3D11DeviceContext, cb: &ID3D11Buffer, bytes: &[u8]) {
    let mut padded = vec![0u8; (bytes.len() + 15) / 16 * 16];
    padded[..bytes.len()].copy_from_slice(bytes);
    unsafe {
        ctx.UpdateSubresource(cb, 0, None, padded.as_ptr() as *const c_void, 0, 0);
    }
}

/// 上传 sRGB 测试图（BGRA8_UNORM，SRV）。CPU 侧用同一份 u8 码值，避免输入量化差异。
fn upload_bg(gpu: &Gpu, img: &Img) -> Result<ID3D11Texture2D> {
    let tex = make_tex(
        &gpu.device,
        img.w,
        img.h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
    )?;
    let mut bytes = vec![0u8; (img.w * img.h * 4) as usize];
    for (i, px) in img.rgb.iter().enumerate() {
        bytes[i * 4] = px[2];
        bytes[i * 4 + 1] = px[1];
        bytes[i * 4 + 2] = px[0];
        bytes[i * 4 + 3] = 255;
    }
    unsafe {
        gpu.ctx.UpdateSubresource(&tex, 0, None, bytes.as_ptr() as *const c_void, img.w * 4, 0);
    }
    Ok(tex)
}

fn draw_fullscreen(
    gpu: &Gpu,
    ps: &ID3D11PixelShader,
    cb: &ID3D11Buffer,
    rtv: &ID3D11RenderTargetView,
    srvs: &[ID3D11ShaderResourceView],
    w: u32,
    h: u32,
) {
    unsafe {
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        gpu.ctx.RSSetViewports(Some(&[vp]));
        gpu.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        gpu.ctx.VSSetShader(&gpu.vs, None);
        gpu.ctx.PSSetShader(ps, None);
        let cbs = [Some(cb.clone())];
        gpu.ctx.VSSetConstantBuffers(0, Some(&cbs));
        gpu.ctx.PSSetConstantBuffers(0, Some(&cbs));
        let srv_opts: Vec<Option<ID3D11ShaderResourceView>> = srvs.iter().cloned().map(Some).collect();
        if !srv_opts.is_empty() {
            gpu.ctx.PSSetShaderResources(0, Some(&srv_opts));
        }
        let samplers = [Some(gpu.sampler.clone())];
        gpu.ctx.PSSetSamplers(0, Some(&samplers));
        gpu.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        gpu.ctx.Draw(3, 0);
    }
}

/// 读回任意纹理（staging → 紧凑行）。
fn readback(gpu: &Gpu, tex: &ID3D11Texture2D) -> (u32, u32, Vec<u8>) {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        gpu.device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .expect("staging texture");
        let staging = staging.expect("staging texture");
        gpu.ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.ctx
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .expect("map staging");
        let bpp = if desc.Format == DXGI_FORMAT_R32G32B32A32_FLOAT { 16 } else { 4 };
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut out = vec![0u8; w * h * bpp];
        for y in 0..h {
            let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(y * w * bpp), w * bpp);
        }
        gpu.ctx.Unmap(&staging, 0);
        (desc.Width, desc.Height, out)
    }
}

// ───────────────────────────── 运行一次 golden 比对 ─────────────────────────────

struct Case {
    name: &'static str,
    role: SurfaceRole,
    mode: MaterialMode,
    policy: SurfacePolicy,
    tier: QualityTier,
    /// `role == Card` 时的 Gate 4 密度分档；`None` 走角色基准配方。
    density: Option<CardDensity>,
    /// Gate 5：固定纹理内的活动表面矩形（纹理物理 px）；`None` = 整纹理。
    active_rect_px: Option<[f32; 4]>,
    w_dip: f32,
    h_dip: f32,
    radius_dip: f32,
    scale: f32,
    bg: Bg,
    pointer: Option<([f32; 2], f32, f32)>, // (表面内归一化位置, hover, press)
    light: Option<[f32; 2]>,
}

impl Case {
    fn new(
        name: &'static str,
        role: SurfaceRole,
        mode: MaterialMode,
        policy: SurfacePolicy,
        w_dip: f32,
        h_dip: f32,
        radius_dip: f32,
        scale: f32,
        bg: Bg,
    ) -> Self {
        Self {
            name,
            role,
            mode,
            policy,
            tier: QualityTier::Balanced,
            density: None,
            active_rect_px: None,
            w_dip,
            h_dip,
            radius_dip,
            scale,
            bg,
            pointer: None,
            light: None,
        }
    }
}

struct CaseStats {
    name: String,
    w: u32,
    h: u32,
    interior: u64,
    edge: u64,
    outside: u64,
    max_rgb_diff_interior: i32,
    max_rgb_diff_edge: i32,
    max_alpha_diff: i32,
    interior_over: u64,
    edge_over: u64,
    mean_rgb_diff: f64,
    blur_max_abs_diff: f32,
    blur_mean_abs_diff: f32,
    failures: Vec<String>,
    gpu_rgba: Vec<u8>,
    cpu_rgba: Vec<u8>,
}

impl CaseStats {
    fn passed(&self) -> bool {
        self.failures.is_empty()
            && self.max_rgb_diff_interior <= 1
            && self.max_rgb_diff_edge <= 2
            && self.max_alpha_diff <= 1
            && self.interior_over == 0
            && self.edge_over == 0
    }
}

fn run_case(gpu: &Gpu, case: &Case) -> CaseStats {
    let recipe: OpticsRecipe = match (case.role, case.density) {
        (SurfaceRole::Card, Some(density)) => {
            lg::recipe_for_card_density(density, case.mode, case.policy, case.tier)
        }
        _ => lg::recipe(case.role, case.mode, case.policy, case.tier),
    };
    let w_px = (case.w_dip * case.scale).round().max(8.0) as u32;
    let h_px = (case.h_dip * case.scale).round().max(8.0) as u32;
    let radius_px = case.radius_dip * case.scale;
    let mut frame = SurfaceFrame::new(
        [w_px as f32, h_px as f32],
        radius_px,
        ORIGIN,
        [BG_W as f32, BG_H as f32],
        case.scale,
    );
    frame.active_rect_px = case.active_rect_px;
    if let Some((pos, hover, press)) = case.pointer {
        frame.pointer_px = [pos[0] * w_px as f32, pos[1] * h_px as f32];
        frame.pointer_on = 1.0;
        frame.hover = hover;
        frame.press = press;
    }
    if let Some(l) = case.light {
        frame.light_dir = l;
    }
    let uniforms = ShaderUniforms::from_recipe(&recipe, &frame, case.policy, 1.0);

    // —— CPU 参考 ——
    let bg = case.bg.make();
    let heavy_sigma_px = recipe.frost_sigma_dip * case.scale;
    let light_sigma_px = recipe.edge_frost_sigma_dip * case.scale;
    let cpu_heavy = cpu_blur(&bg, heavy_sigma_px);
    let cpu_light = cpu_blur(&bg, light_sigma_px);
    let sampler = CpuSampler {
        sharp: &bg,
        heavy: &cpu_heavy,
        light: &cpu_light,
        w: bg.w as usize,
        h: bg.h as usize,
    };
    let mut cpu_rgba = vec![0u8; (w_px * h_px * 4) as usize];
    let sample = |c: [f32; 2], layer: lg::SampleLayer| sampler.sample(c, layer);
    for y in 0..h_px {
        for x in 0..w_px {
            let o = lg::evaluate_pixel(&uniforms, [x as f32 + 0.5, y as f32 + 0.5], &sample);
            let i = ((y * w_px + x) * 4) as usize;
            for c in 0..4 {
                cpu_rgba[i + c] = (o[c].clamp(0.0, 1.0) * 255.0 + 0.5).floor().min(255.0) as u8;
            }
        }
    }

    // —— GPU ——
    let sharp_tex = upload_bg(gpu, &bg).expect("upload bg");
    let sharp_srv = make_srv(&gpu.device, &sharp_tex).expect("sharp srv");
    let mut blur_params = [0u8; 32];
    let rt_srv_bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
    let temp_tex = make_tex(
        &gpu.device,
        bg.w,
        bg.h,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        rt_srv_bind,
    )
    .expect("temp tex");
    let frost_tex = make_tex(
        &gpu.device,
        bg.w,
        bg.h,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        rt_srv_bind,
    )
    .expect("heavy frost tex");
    let edge_frost_tex = make_tex(
        &gpu.device,
        bg.w,
        bg.h,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        rt_srv_bind,
    )
    .expect("light frost tex");
    let temp_rtv = make_rtv(&gpu.device, &temp_tex).expect("temp rtv");
    let temp_srv = make_srv(&gpu.device, &temp_tex).expect("temp srv");
    let frost_rtv = make_rtv(&gpu.device, &frost_tex).expect("heavy frost rtv");
    let frost_srv = make_srv(&gpu.device, &frost_tex).expect("heavy frost srv");
    let edge_frost_rtv = make_rtv(&gpu.device, &edge_frost_tex).expect("light frost rtv");
    let edge_frost_srv = make_srv(&gpu.device, &edge_frost_tex).expect("light frost srv");
    let blur_cb = make_cb_bytes(&gpu.device, &blur_params).expect("blur cb");
    let mut blur_2d = |sigma_px: f32, dst_rtv: &ID3D11RenderTargetView| {
        // 水平 pass：sharp(BGRA8 sRGB) → temp(float 线性)
        put4(&mut blur_params, 0, [1.0, 0.0, sigma_px.max(0.5), gaussian_radius(sigma_px) as f32]);
        put4(&mut blur_params, 16, [bg.w as f32, bg.h as f32, 0.0, 0.0]);
        upload_cb(&gpu.ctx, &blur_cb, &blur_params);
        draw_fullscreen(gpu, &gpu.blur_decode, &blur_cb, &temp_rtv, &[sharp_srv.clone()], bg.w, bg.h);
        // 垂直 pass：temp(float 线性) → frost(float 线性)
        put4(&mut blur_params, 0, [0.0, 1.0, sigma_px.max(0.5), gaussian_radius(sigma_px) as f32]);
        upload_cb(&gpu.ctx, &blur_cb, &blur_params);
        draw_fullscreen(gpu, &gpu.blur_linear, &blur_cb, dst_rtv, &[temp_srv.clone()], bg.w, bg.h);
    };
    blur_2d(heavy_sigma_px, &frost_rtv);
    blur_2d(light_sigma_px, &edge_frost_rtv);

    // 表面 pass → RGBA8
    let out_tex = make_tex(
        &gpu.device,
        w_px,
        h_px,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
    )
    .expect("out tex");
    let out_rtv = make_rtv(&gpu.device, &out_tex).expect("out rtv");
    let mut ub = [0u8; 192];
    for (gi, g) in [
        uniforms.g0, uniforms.g1, uniforms.g2, uniforms.g3, uniforms.g4, uniforms.g5,
        uniforms.g6, uniforms.g7, uniforms.g8, uniforms.g9, uniforms.g10, uniforms.g11,
    ]
    .iter()
    .enumerate()
    {
        for i in 0..4 {
            ub[gi * 16 + i * 4..gi * 16 + i * 4 + 4].copy_from_slice(&g[i].to_le_bytes());
        }
    }
    let surf_cb = make_cb_bytes(&gpu.device, &ub).expect("surface cb");
    upload_cb(&gpu.ctx, &surf_cb, &ub);
    draw_fullscreen(
        gpu,
        &gpu.surface_rgba,
        &surf_cb,
        &out_rtv,
        &[sharp_srv, frost_srv, edge_frost_srv],
        w_px,
        h_px,
    );
    let (_, _, gpu_rgba) = readback(gpu, &out_tex);
    // 霜化纹理回读（float RGBA）与 CPU 线性高斯对比（heavy + light 两份取最大/平均）
    let mut blur_max = 0.0f32;
    let mut blur_sum = 0.0f64;
    let mut blur_n = 0u64;
    for (tex, cpu_frost) in [(&frost_tex, &cpu_heavy), (&edge_frost_tex, &cpu_light)] {
        let (_, _, frost_raw) = readback(gpu, tex);
        for i in 0..cpu_frost.len() {
            let f = {
                let base = i * 16;
                [
                    f32::from_le_bytes(frost_raw[base..base + 4].try_into().unwrap()),
                    f32::from_le_bytes(frost_raw[base + 4..base + 8].try_into().unwrap()),
                    f32::from_le_bytes(frost_raw[base + 8..base + 12].try_into().unwrap()),
                ]
            };
            for c in 0..3 {
                let d = (f[c] - cpu_frost[i][c]).abs();
                blur_max = blur_max.max(d);
                blur_sum += d as f64;
                blur_n += 1;
            }
        }
    }

    // —— 比对 ——
    let mut st = CaseStats {
        name: case.name.to_string(),
        w: w_px,
        h: h_px,
        interior: 0,
        edge: 0,
        outside: 0,
        max_rgb_diff_interior: 0,
        max_rgb_diff_edge: 0,
        max_alpha_diff: 0,
        interior_over: 0,
        edge_over: 0,
        mean_rgb_diff: 0.0,
        blur_max_abs_diff: blur_max,
        blur_mean_abs_diff: if blur_n > 0 { (blur_sum / blur_n as f64) as f32 } else { 0.0 },
        failures: Vec::new(),
        gpu_rgba: gpu_rgba.clone(),
        cpu_rgba: cpu_rgba.clone(),
    };
    let mut diff_sum = 0.0f64;
    let mut diff_n = 0u64;
    for y in 0..h_px {
        for x in 0..w_px {
            let i = ((y * w_px + x) * 4) as usize;
            let cpu = &cpu_rgba[i..i + 4];
            let got = &gpu_rgba[i..i + 4];
            let ad = (cpu[3] as i32 - got[3] as i32).abs();
            st.max_alpha_diff = st.max_alpha_diff.max(ad);
            let rgb_diff = (0..3)
                .map(|c| (cpu[c] as i32 - got[c] as i32).abs())
                .max()
                .unwrap_or(0);
            if cpu[3] == 0 && got[3] == 0 {
                st.outside += 1;
                if rgb_diff > 0 {
                    if st.failures.len() < 16 {
                        st.failures.push(format!("({x},{y}) 外部像素非零: gpu={got:?} cpu={cpu:?}"));
                    }
                    st.edge_over += 1;
                }
                continue;
            }
            // 内部 = 自身及 4 邻域 alpha 全满（避开 1px AA 边界）
            let is_interior = cpu[3] == 255
                && got[3] == 255
                && x > 0
                && y > 0
                && x + 1 < w_px
                && y + 1 < h_px
                && [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)].iter().all(|&(nx, ny)| {
                    let j = ((ny * w_px + nx) * 4) as usize;
                    cpu_rgba[j + 3] == 255 && gpu_rgba[j + 3] == 255
                });
            diff_sum += rgb_diff as f64;
            diff_n += 1;
            if is_interior {
                st.interior += 1;
                st.max_rgb_diff_interior = st.max_rgb_diff_interior.max(rgb_diff);
                if rgb_diff > 1 {
                    st.interior_over += 1;
                    if st.failures.len() < 16 {
                        st.failures.push(format!("({x},{y}) 内部差 {rgb_diff}: gpu={got:?} cpu={cpu:?}"));
                    }
                }
            } else {
                st.edge += 1;
                st.max_rgb_diff_edge = st.max_rgb_diff_edge.max(rgb_diff);
                if rgb_diff > 2 {
                    st.edge_over += 1;
                    if st.failures.len() < 16 {
                        st.failures.push(format!("({x},{y}) 边缘差 {rgb_diff}: gpu={got:?} cpu={cpu:?}"));
                    }
                }
            }
            if ad > 1 && st.failures.len() < 16 {
                st.failures.push(format!("({x},{y}) alpha 差 {ad}: gpu={got:?} cpu={cpu:?}"));
            }
        }
    }
    st.mean_rgb_diff = if diff_n > 0 { diff_sum / diff_n as f64 } else { 0.0 };
    st
}

fn write_png_rgba(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let img = image::RgbaImage::from_raw(w, h, rgba.to_vec()).expect("png buffer");
    img.save_with_format(path, image::ImageFormat::Png).expect("save png");
}

fn write_diff_png(path: &Path, w: u32, h: u32, gpu: &[u8], cpu: &[u8]) {
    let mut out = vec![0u8; gpu.len()];
    for i in (0..gpu.len()).step_by(4) {
        for c in 0..4 {
            let d = (gpu[i + c] as i32 - cpu[i + c] as i32).unsigned_abs().min(15) as u8;
            out[i + c] = if c == 3 { 255 } else { d * 17 };
        }
        if gpu[i + 3] == 0 && cpu[i + 3] == 0 {
            out[i] = 0;
            out[i + 1] = 0;
            out[i + 2] = 0;
        }
    }
    write_png_rgba(path, w, h, &out);
}

fn evidence_dir() -> Option<PathBuf> {
    std::env::var_os("MC_LIQUID_GATE2_OUT").map(PathBuf::from)
}

fn run_suite(gpu: &Gpu, cases: &[Case], title: &str) {
    let out_dir = evidence_dir();
    let mut stats: Vec<CaseStats> = Vec::new();
    for case in cases {
        let st = run_case(gpu, case);
        eprintln!(
            "[gate2] {:<28} {}x{} interior={} maxRGB={} edgeMaxRGB={} alphaMax={} over={}/{} mean={:.4} blurMax={:.5} blurMean={:.6}",
            st.name, st.w, st.h, st.interior, st.max_rgb_diff_interior, st.max_rgb_diff_edge,
            st.max_alpha_diff, st.interior_over, st.edge_over, st.mean_rgb_diff,
            st.blur_max_abs_diff, st.blur_mean_abs_diff
        );
        if let Some(dir) = &out_dir {
            write_png_rgba(&dir.join(format!("{}_gpu.png", st.name)), st.w, st.h, &st.gpu_rgba);
            write_png_rgba(&dir.join(format!("{}_cpu.png", st.name)), st.w, st.h, &st.cpu_rgba);
            write_diff_png(&dir.join(format!("{}_diff.png", st.name)), st.w, st.h, &st.gpu_rgba, &st.cpu_rgba);
        }
        stats.push(st);
    }
    // 设备丢失检查
    let removed_ok = unsafe { gpu.device.GetDeviceRemovedReason().is_ok() };
    // 汇总
    let failed: Vec<&CaseStats> = stats.iter().filter(|s| !s.passed()).collect();
    if let Some(dir) = &out_dir {
        let _ = std::fs::create_dir_all(dir);
        let mut md = String::new();
        md.push_str(&format!("# Gate 2 golden · {title}\n\n"));
        md.push_str("> 由 `cargo test -p minicard-shell --lib liquid::tests -- --nocapture` 生成（`MC_LIQUID_GATE2_OUT`）。\n");
        md.push_str("> 容差：内部 RGB ≤1 码值；边缘 AA 带（自身/邻域 alpha 非全满）RGB ≤2、alpha ≤1；边界外 alpha=0。\n\n");
        md.push_str("| case | 尺寸 | 内部像素 | 内部最大 RGB 差 | 边缘最大 RGB 差 | 最大 alpha 差 | 内部超差 | 边缘超差 | 平均差 | 霜化最大浮点差 | 结果 |\n|---|---|---|---|---|---|---|---|---|---|---|\n");
        for s in &stats {
            md.push_str(&format!(
                "| `{}` | {}x{} | {} | {} | {} | {} | {} | {} | {:.4} | {:.5} | {} |\n",
                s.name, s.w, s.h, s.interior, s.max_rgb_diff_interior, s.max_rgb_diff_edge,
                s.max_alpha_diff, s.interior_over, s.edge_over, s.mean_rgb_diff,
                s.blur_max_abs_diff, if s.passed() { "PASS" } else { "FAIL" }
            ));
        }
        md.push_str(&format!("\n设备丢失检查（GetDeviceRemovedReason）：{}\n", if removed_ok { "ok" } else { "DEVICE REMOVED" }));
        let _ = std::fs::write(dir.join(format!("summary_{title}.md")), &md);
    }
    assert!(removed_ok, "D3D11 设备丢失");
    if !failed.is_empty() {
        let mut msg = format!("gate2 golden 失败 {} 例：", failed.len());
        for s in &failed {
            msg.push_str(&format!(
                "\n- {} ({}x{}): maxInterior={} maxEdge={} maxAlpha={} interiorOver={} edgeOver={} failures={:?}",
                s.name, s.w, s.h, s.max_rgb_diff_interior, s.max_rgb_diff_edge, s.max_alpha_diff,
                s.interior_over, s.edge_over, s.failures
            ));
        }
        panic!("{msg}");
    }
}

#[test]
fn golden_surface_matches_cpu_reference() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用（不能作为 golden 通过证据）");
        return;
    };
    let cases = vec![
        Case::new("card_clear_text_green", SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 160.0, 100.0, 18.0, 1.0, Bg::Green),
        Case::new("card_deep_text_blue", SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, 160.0, 100.0, 18.0, 1.0, Bg::Blue),
        Case::new("card_clear_icon_warm", SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::IconFirst, 160.0, 100.0, 18.0, 1.0, Bg::Warm),
        Case::new("dock_clear_icon_stripes", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 220.0, 44.0, 22.0, 1.0, Bg::Stripes),
        Case::new("dock_deep_icon_gray", SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, 220.0, 44.0, 22.0, 1.0, Bg::Gray),
        Case::new("panel_clear_text_smalltext", SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, 160.0, 130.0, 24.0, 1.0, Bg::Text),
        Case::new("panel_deep_text_photo", SurfaceRole::Panel, MaterialMode::Deep, SurfacePolicy::TextFirst, 160.0, 130.0, 24.0, 1.0, Bg::Photo),
        Case::new("menu_clear_text_stripes", SurfaceRole::Menu, MaterialMode::Clear, SurfacePolicy::TextFirst, 120.0, 64.0, 12.0, 1.0, Bg::Stripes),
        Case::new("odd_size_menu_deep", SurfaceRole::Menu, MaterialMode::Deep, SurfacePolicy::TextFirst, 127.0, 73.0, 11.0, 1.0, Bg::Photo),
        Case {
            pointer: Some(([0.82, 0.5], 0.6, 0.5)),
            light: Some([0.75, -0.65]),
            ..Case::new("menu_deep_text_pointer_pressed", SurfaceRole::Menu, MaterialMode::Deep, SurfacePolicy::TextFirst, 120.0, 64.0, 12.0, 1.0, Bg::Gray)
        },
        Case::new("dock_low_tier_green", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 200.0, 42.0, 21.0, 1.0, Bg::Green),
    ];
    let mut cases = cases;
    cases[10].tier = QualityTier::Low;
    run_suite(&gpu, &cases, "core");
}

#[test]
fn golden_dpr_sweep_scales_geometry_and_blur() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用");
        return;
    };
    let mut cases = Vec::new();
    for (scale, name) in [
        (1.0f32, "dpr_100_photo"),
        (1.25, "dpr_125_photo"),
        (1.5, "dpr_150_photo"),
        (1.75, "dpr_175_photo"),
        (2.0, "dpr_200_photo"),
    ] {
        cases.push(Case::new(name, SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 120.0, 80.0, 16.0, scale, Bg::Photo));
    }
    run_suite(&gpu, &cases, "dpr");
}

#[test]
fn golden_card_density_variants_match_cpu_reference() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用");
        return;
    };
    // Gate 4：九卡密度分档（Dense/Regular/Compact × Clear/Deep）在真实 GPU 上仍与
    // CPU 参考逐像素对齐；尺寸取各档卡片的实际 DIP 几何。
    let cases = vec![
        Case {
            density: Some(CardDensity::Dense),
            ..Case::new("card_dense_clear_text", SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 160.0, 120.0, 18.0, 1.0, Bg::Text)
        },
        Case {
            density: Some(CardDensity::Dense),
            ..Case::new("card_dense_deep_photo", SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, 160.0, 120.0, 18.0, 1.0, Bg::Photo)
        },
        Case {
            density: Some(CardDensity::Dense),
            ..Case::new("card_dense_clear_green", SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 160.0, 120.0, 18.0, 1.0, Bg::Green)
        },
        Case {
            density: Some(CardDensity::Regular),
            ..Case::new("card_regular_deep_smalltext", SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, 160.0, 80.0, 16.0, 1.0, Bg::Text)
        },
        Case {
            density: Some(CardDensity::Compact),
            ..Case::new("card_compact_clear_green", SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 80.0, 80.0, 16.0, 1.0, Bg::Green)
        },
        Case {
            density: Some(CardDensity::Compact),
            ..Case::new("card_compact_deep_photo", SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, 80.0, 80.0, 16.0, 1.0, Bg::Photo)
        },
    ];
    run_suite(&gpu, &cases, "card_density");
}

#[test]
fn golden_dock_active_rect_variants_match_cpu_reference() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用");
        return;
    };
    // Gate 5：Dock 固定最大宽度纹理 + 活动条矩形（静止 1000 / 半展开 / 全展开，Clear/Deep）。
    // 纹理比活动条宽，活动矩形外必须透明；SDF/球冠/液唇/水线全部按活动矩形几何走。
    let cases = vec![
        Case {
            active_rect_px: Some([30.0, 0.0, 210.0, 64.0]),
            ..Case::new("dock_active_rest_clear", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 240.0, 64.0, 20.0, 1.0, Bg::Stripes)
        },
        Case {
            active_rect_px: Some([15.0, 0.0, 225.0, 64.0]),
            pointer: Some(([0.55, 0.5], 0.8, 0.0)),
            ..Case::new("dock_active_mid_clear_pointer", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 240.0, 64.0, 20.0, 1.0, Bg::Green)
        },
        Case {
            active_rect_px: Some([0.0, 0.0, 240.0, 64.0]),
            pointer: Some(([0.42, 0.5], 1.0, 1.0)),
            ..Case::new("dock_active_wide_deep_drag", SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, 240.0, 64.0, 20.0, 1.0, Bg::Photo)
        },
        Case {
            active_rect_px: Some([25.0, 0.0, 275.0, 80.0]),
            ..Case::new("dock_active_rest_clear_dpr125", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 240.0, 64.0, 20.0, 1.25, Bg::Blue)
        },
    ];
    run_suite(&gpu, &cases, "dock_active_rect");
}

#[test]
fn golden_panel_and_menu_gate6_variants_match_cpu_reference() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用");
        return;
    };
    // Gate 6：面板（通知整窗 360×460；音频/网络固定最大高度 340×360 + 底部活动矩形；
    // 电量固定 108 高）与 Dock 菜单（208×108 / 140×76）在真实 GPU 上与 CPU 参考逐像素对齐。
    let cases = vec![
        Case::new("panel_notify_clear_text", SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, 360.0, 460.0, 22.0, 1.0, Bg::Text),
        Case {
            active_rect_px: Some([0.0, 60.0, 340.0, 360.0]),
            ..Case::new("panel_audio_fixed_clear_text", SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, 340.0, 360.0, 18.0, 1.0, Bg::Text)
        },
        Case {
            active_rect_px: Some([0.0, 42.0, 340.0, 360.0]),
            ..Case::new("panel_network_fixed_deep_photo", SurfaceRole::Panel, MaterialMode::Deep, SurfacePolicy::TextFirst, 340.0, 360.0, 18.0, 1.0, Bg::Photo)
        },
        Case {
            active_rect_px: Some([0.0, 75.0, 425.0, 450.0]),
            ..Case::new("panel_network_fixed_clear_dpr125", SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, 340.0, 360.0, 18.0, 1.25, Bg::Stripes)
        },
        Case {
            active_rect_px: Some([0.0, 32.0, 300.0, 140.0]),
            ..Case::new("panel_battery_fixed_clear_green", SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, 300.0, 140.0, 18.0, 1.0, Bg::Green)
        },
        Case::new("menu_dock_clear_text_208x108", SurfaceRole::Menu, MaterialMode::Clear, SurfacePolicy::TextFirst, 208.0, 108.0, 12.0, 1.0, Bg::Gray),
        Case::new("menu_dock_deep_text_140x76", SurfaceRole::Menu, MaterialMode::Deep, SurfacePolicy::TextFirst, 140.0, 76.0, 12.0, 1.0, Bg::Photo),
        Case::new("menu_dock_clear_text_dpr150", SurfaceRole::Menu, MaterialMode::Clear, SurfacePolicy::TextFirst, 140.0, 76.0, 12.0, 1.5, Bg::Stripes),
    ];
    run_suite(&gpu, &cases, "gate6_panel_menu");
}

#[test]
fn bgra_output_variant_is_channel_swapped_rgba() {
    let Some(gpu) = try_gpu() else {
        eprintln!("跳过：D3D11 硬件设备不可用");
        return;
    };
    // 用一个小表面直接跑两套表面 PS 到 RGBA8 目标：BGRA 版读回字节应是 [B,G,R,A]。
    let case = Case::new("bgra_variant", SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 96.0, 40.0, 20.0, 1.0, Bg::Green);
    let recipe = lg::recipe(case.role, case.mode, case.policy, case.tier);
    let (w_px, h_px) = (96u32, 40u32);
    let frame = SurfaceFrame::new([w_px as f32, h_px as f32], 20.0, ORIGIN, [BG_W as f32, BG_H as f32], 1.0);
    let uniforms = ShaderUniforms::from_recipe(&recipe, &frame, case.policy, 1.0);
    let bg = case.bg.make();
    let sharp_tex = upload_bg(&gpu, &bg).unwrap();
    let sharp_srv = make_srv(&gpu.device, &sharp_tex).unwrap();
    let frost_tex = make_tex(&gpu.device, BG_W, BG_H, DXGI_FORMAT_R32G32B32A32_FLOAT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32).unwrap();
    let frost_srv = make_srv(&gpu.device, &frost_tex).unwrap();
    let light_frost_tex = make_tex(&gpu.device, BG_W, BG_H, DXGI_FORMAT_R32G32B32A32_FLOAT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32).unwrap();
    let light_frost_rtv = make_rtv(&gpu.device, &light_frost_tex).unwrap();
    unsafe { gpu.ctx.ClearRenderTargetView(&light_frost_rtv, &[0.35, 0.40, 0.32, 1.0]) };
    let light_frost_srv = make_srv(&gpu.device, &light_frost_tex).unwrap();
    let mut ub = [0u8; 192];
    for (gi, g) in [uniforms.g0, uniforms.g1, uniforms.g2, uniforms.g3, uniforms.g4, uniforms.g5, uniforms.g6, uniforms.g7, uniforms.g8, uniforms.g9, uniforms.g10, uniforms.g11].iter().enumerate() {
        for i in 0..4 {
            ub[gi * 16 + i * 4..gi * 16 + i * 4 + 4].copy_from_slice(&g[i].to_le_bytes());
        }
    }
    let cb = make_cb_bytes(&gpu.device, &ub).unwrap();
    upload_cb(&gpu.ctx, &cb, &ub);
    let draw = |ps: &ID3D11PixelShader| -> Vec<u8> {
        let out = make_tex(&gpu.device, w_px, h_px, DXGI_FORMAT_R8G8B8A8_UNORM, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32).unwrap();
        let rtv = make_rtv(&gpu.device, &out).unwrap();
        draw_fullscreen(&gpu, ps, &cb, &rtv, &[sharp_srv.clone(), frost_srv.clone(), light_frost_srv.clone()], w_px, h_px);
        readback(&gpu, &out).2
    };
    let a = draw(&gpu.surface_rgba);
    let b = draw(&gpu.surface_bgra);
    assert_eq!(a.len(), b.len());
    let mut mismatches = 0;
    for i in (0..a.len()).step_by(4) {
        if a[i] != b[i + 2] || a[i + 1] != b[i + 1] || a[i + 2] != b[i] || a[i + 3] != b[i + 3] {
            mismatches += 1;
        }
    }
    assert_eq!(mismatches, 0, "BGRA 变体应与 RGBA 变体逐通道互换（不一致 {mismatches} 像素）");
}

/// 性能探针（手动 `--ignored --nocapture`）：纯 D3D11 离屏测 Dock 尺寸（1325×170）surface_ps
/// 与 1920×1080 两次高斯霜化的 GPU 稳态耗时（timestamp query，连续提交 80 帧避免 idle 降频）。
fn make_query(device: &ID3D11Device, kind: windows::Win32::Graphics::Direct3D11::D3D11_QUERY) -> ID3D11Query {
    let desc = D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 };
    let mut q: Option<ID3D11Query> = None;
    unsafe { device.CreateQuery(&desc, Some(&mut q)).expect("CreateQuery") };
    q.expect("query")
}

fn query_u64(gpu: &Gpu, q: &ID3D11Query) -> u64 {
    let mut v = 0u64;
    unsafe {
        gpu.ctx
            .GetData(q, Some(&mut v as *mut _ as *mut c_void), 8, 0)
            .expect("GetData timestamp");
    }
    v
}

fn query_disjoint(gpu: &Gpu, q: &ID3D11Query) -> (u64, bool) {
    let mut d: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = unsafe { std::mem::zeroed() };
    unsafe {
        gpu.ctx
            .GetData(
                q,
                Some(&mut d as *mut _ as *mut c_void),
                std::mem::size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                0,
            )
            .expect("GetData disjoint");
    }
    (d.Frequency, d.Disjoint.as_bool())
}

fn pct(v: &[f32], q: f32) -> f32 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    s[((s.len() - 1) as f32 * q) as usize]
}

#[test]
#[ignore = "性能探针：需硬件 D3D11，手动 --ignored --nocapture"]
fn perf_probe_surface_and_blur_gpu_time() {
    let Some(gpu) = try_gpu() else {
        println!("跳过：无硬件 D3D11");
        return;
    };
    let (cw, ch) = (1920u32, 1080u32);
    // 不透明中灰背景（避免 NaN/全零特殊值干扰 pow 耗时）
    let sharp_tex = make_tex(
        &gpu.device,
        cw,
        ch,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
    )
    .unwrap();
    let sharp_rtv = make_rtv(&gpu.device, &sharp_tex).unwrap();
    unsafe { gpu.ctx.ClearRenderTargetView(&sharp_rtv, &[0.45, 0.5, 0.42, 1.0]) };
    let sharp_srv = make_srv(&gpu.device, &sharp_tex).unwrap();
    let frost_tex = make_tex(
        &gpu.device,
        cw,
        ch,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
    )
    .unwrap();
    let frost_rtv = make_rtv(&gpu.device, &frost_tex).unwrap();
    unsafe { gpu.ctx.ClearRenderTargetView(&frost_rtv, &[0.45, 0.5, 0.42, 1.0]) };
    let frost_srv = make_srv(&gpu.device, &frost_tex).unwrap();
    let light_frost_tex = make_tex(
        &gpu.device,
        cw,
        ch,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
    )
    .unwrap();
    let light_frost_rtv = make_rtv(&gpu.device, &light_frost_tex).unwrap();
    unsafe { gpu.ctx.ClearRenderTargetView(&light_frost_rtv, &[0.45, 0.5, 0.42, 1.0]) };
    let light_frost_srv = make_srv(&gpu.device, &light_frost_tex).unwrap();

    // Dock Clear 配方，1325×170（固定最大宽纹理 1:1）
    let (w, h) = (1325u32, 170u32);
    let recipe = lg::recipe(
        SurfaceRole::Dock,
        MaterialMode::Clear,
        SurfacePolicy::IconFirst,
        QualityTier::Balanced,
    );
    let frame = SurfaceFrame::new(
        [w as f32, h as f32],
        20.0,
        [100.0, 100.0],
        [cw as f32, ch as f32],
        1.0,
    );
    let uniforms = ShaderUniforms::from_recipe(&recipe, &frame, SurfacePolicy::IconFirst, 1.0);
    let mut ub = [0u8; 192];
    for (gi, g) in [
        uniforms.g0, uniforms.g1, uniforms.g2, uniforms.g3, uniforms.g4, uniforms.g5,
        uniforms.g6, uniforms.g7, uniforms.g8, uniforms.g9, uniforms.g10, uniforms.g11,
    ]
    .iter()
    .enumerate()
    {
        for i in 0..4 {
            ub[gi * 16 + i * 4..gi * 16 + i * 4 + 4].copy_from_slice(&g[i].to_le_bytes());
        }
    }
    let surf_cb = make_cb_bytes(&gpu.device, &ub).unwrap();
    upload_cb(&gpu.ctx, &surf_cb, &ub);
    let out_tex = make_tex(
        &gpu.device,
        w,
        h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
    )
    .unwrap();
    let out_rtv = make_rtv(&gpu.device, &out_tex).unwrap();

    // 先预热若干帧（让 GPU 升频）
    for _ in 0..30 {
        draw_fullscreen(
            &gpu,
            &gpu.surface_bgra,
            &surf_cb,
            &out_rtv,
            &[sharp_srv.clone(), frost_srv.clone(), light_frost_srv.clone()],
            w,
            h,
        );
    }
    unsafe { gpu.ctx.Flush() };

    let n = 80usize;
    let make3 = |kind: windows::Win32::Graphics::Direct3D11::D3D11_QUERY| -> Vec<ID3D11Query> {
        (0..n).map(|_| make_query(&gpu.device, kind)).collect()
    };
    let (disj, t0, t1) = (
        make3(D3D11_QUERY_TIMESTAMP_DISJOINT),
        make3(D3D11_QUERY_TIMESTAMP),
        make3(D3D11_QUERY_TIMESTAMP),
    );
    for i in 0..n {
        unsafe {
            gpu.ctx.Begin(&disj[i]);
            gpu.ctx.End(&t0[i]);
        }
        draw_fullscreen(
            &gpu,
            &gpu.surface_bgra,
            &surf_cb,
            &out_rtv,
            &[sharp_srv.clone(), frost_srv.clone(), light_frost_srv.clone()],
            w,
            h,
        );
        unsafe {
            gpu.ctx.Flush();
            gpu.ctx.End(&t1[i]);
            gpu.ctx.End(&disj[i]);
        }
    }
    unsafe { gpu.ctx.Flush() };
    let mut samples = Vec::with_capacity(n);
    for i in 0..n {
        let (freq, disjoint) = query_disjoint(&gpu, &disj[i]);
        let a = query_u64(&gpu, &t0[i]);
        let b = query_u64(&gpu, &t1[i]);
        if !disjoint && freq > 0 && b >= a {
            samples.push((b - a) as f32 * 1000.0 / freq as f32);
        }
    }
    println!(
        "surface_ps Dock 1325x170 steady state: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        samples.len(),
        pct(&samples, 0.5),
        pct(&samples, 0.95),
        samples.iter().copied().fold(0.0f32, f32::max)
    );

    // 1920×1080 线性高斯大/轻两档霜化（每档 2 passes；共 4 passes）
    let sigma_heavy = recipe.frost_sigma_dip;
    let sigma_light = recipe.edge_frost_sigma_dip;
    let blur_cb = make_cb_bytes(&gpu.device, &[0u8; 32]).unwrap();
    let temp_tex = make_tex(
        &gpu.device,
        cw,
        ch,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
    )
    .unwrap();
    let temp_rtv = make_rtv(&gpu.device, &temp_tex).unwrap();
    let temp_srv = make_srv(&gpu.device, &temp_tex).unwrap();
    let mut blur_params = [0u8; 32];
    let (bdisj, bt0, bt1) = (
        make3(D3D11_QUERY_TIMESTAMP_DISJOINT),
        make3(D3D11_QUERY_TIMESTAMP),
        make3(D3D11_QUERY_TIMESTAMP),
    );
    for i in 0..n {
        unsafe {
            gpu.ctx.Begin(&bdisj[i]);
            gpu.ctx.End(&bt0[i]);
        }
        let mut pass = |dir: [f32; 4], dst: &ID3D11RenderTargetView, src: &ID3D11ShaderResourceView, ps: &ID3D11PixelShader| {
            put4(&mut blur_params, 0, dir);
            put4(&mut blur_params, 16, [cw as f32, ch as f32, 0.0, 0.0]);
            upload_cb(&gpu.ctx, &blur_cb, &blur_params);
            draw_fullscreen(&gpu, ps, &blur_cb, dst, &[src.clone()], cw, ch);
        };
        for (sigma, dst) in [(sigma_heavy, &frost_rtv), (sigma_light, &light_frost_rtv)] {
            let r = gaussian_radius(sigma) as f32;
            pass([1.0, 0.0, sigma.max(0.5), r], &temp_rtv, &sharp_srv, &gpu.blur_decode);
            pass([0.0, 1.0, sigma.max(0.5), r], dst, &temp_srv, &gpu.blur_linear);
        }
        unsafe {
            gpu.ctx.Flush();
            gpu.ctx.End(&bt1[i]);
            gpu.ctx.End(&bdisj[i]);
        }
    }
    unsafe { gpu.ctx.Flush() };
    let mut blur_samples = Vec::with_capacity(n);
    for i in 0..n {
        let (freq, disjoint) = query_disjoint(&gpu, &bdisj[i]);
        let a = query_u64(&gpu, &bt0[i]);
        let b = query_u64(&gpu, &bt1[i]);
        if !disjoint && freq > 0 && b >= a {
            blur_samples.push((b - a) as f32 * 1000.0 / freq as f32);
        }
    }
    println!(
        "blur heavy+light 4x 1920x1080 sigma_heavy={sigma_heavy:.2} sigma_light={sigma_light:.2}: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        blur_samples.len(),
        pct(&blur_samples, 0.5),
        pct(&blur_samples, 0.95),
        blur_samples.iter().copied().fold(0.0f32, f32::max)
    );
}

#[test]
fn embedded_shader_bytecode_is_dxbc() {
    for (name, bytes) in [
        ("fullscreen_vs", FULLSCREEN_VS),
        ("blur_ps_decode", BLUR_PS_DECODE),
        ("blur_ps_linear", BLUR_PS_LINEAR),
        ("surface_ps_rgba", SURFACE_PS_RGBA),
        ("surface_ps_bgra", SURFACE_PS_BGRA),
    ] {
        assert!(bytes.len() > 64, "{name} 字节码过短");
        assert_eq!(&bytes[0..4], b"DXBC", "{name} 不是 DXBC 字节码（应用 compile_liquid_glass.ps1 重新生成）");
    }
    // 高斯核：归一化、对称、半径 = ceil(3σ)
    for sigma in [2.0f32, 8.0, 9.5, 11.0, 19.0] {
        let k = gaussian_kernel(sigma);
        assert_eq!(k.len(), (gaussian_radius(sigma) * 2 + 1) as usize);
        let sum: f32 = k.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
        for i in 0..k.len() / 2 {
            assert!((k[i] - k[k.len() - 1 - i]).abs() < 1e-6, "核应左右对称");
        }
    }
}
