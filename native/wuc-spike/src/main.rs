#![allow(dead_code)]
//! WUC 合成根可行性台架（`docs/composition-wuc-plan.md` A0 前置）。
//!
//! 目标：在**不改产品代码**的前提下先回答三个 go/no-go 问题：
//!   * G1 层序：content sprite 盖在 backdrop 上，α=0 处透出背板；
//!   * G2 真采样：HostBackdrop 采到窗口背后「实时合成」的东西（含动态内容），不是黑底、不是静态图；
//!   * G4 提交：不写显式 Commit，靠逐帧 PeekMessage/DispatchMessage 驱动，画面持续更新。
//!
//! 做法：同一份内容（透明底 + 边框 + 移动竖条 + 2× 超采样细线）分别挂在两种窗口上：
//!   * `top`  窗口：TOPMOST，背后压一个**颜色在动**的 underlay 窗口 —— 背板颜色若跟着 underlay
//!     一起变，就证明采到的是实时合成结果（这正是动态壁纸要的东西）；
//!   * `desk` 窗口：插到桌面锚点上方（与 Dock/卡片同层），Win+D 露出桌面后截图，
//!     用外部脚本把「窗口内截图像素」与「同区域壁纸」做对比 —— 背板必须是真壁纸。
//!
//! 输出：`<out>/*.bmp` + `report.txt`（逐张均值/差分，机器可判）。

mod effect;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use effect::GaussianBlur;
use windows::core::{w, HSTRING, Interface, PCWSTR, Result};
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffectSource};
use windows::UI::Composition::{
    CompositionBorderMode, CompositionBrush, CompositionClip, CompositionEffectSourceParameter,
    CompositionStretch, CompositionSurfaceBrush, Compositor, ContainerVisual,
    Desktop::DesktopWindowTarget, SpriteVisual, Visual,
};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_HOSTBACKDROPBRUSH,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, FillRect, GetDC, InvalidateRect, ReleaseDC, SelectObject, UpdateWindow,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBRUSH, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::{
    ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, VIRTUAL_KEY, VK_D,
    VK_LWIN,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

// ───────────────────────────── 环境参数 ─────────────────────────────

struct Cfg {
    out: std::path::PathBuf,
    sigma: f32,
    radius: f32,
    backdrop: String, // host | normal | color
    dq: bool,
    scenario: String, // top | desk | both
    nowind: bool,
    ss: u32,
}

impl Cfg {
    fn load() -> Self {
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        Self {
            out: std::path::PathBuf::from(env("MC_SPIKE_OUT", ".engineering/wuc-spike")),
            sigma: env("MC_SPIKE_SIGMA", "7").parse().unwrap_or(7.0),
            radius: env("MC_SPIKE_RADIUS", "16").parse().unwrap_or(16.0),
            backdrop: env("MC_SPIKE_BACKDROP", "host"),
            dq: env("MC_SPIKE_DQ", "1") != "0",
            scenario: env("MC_SPIKE_SCENARIO", "both"),
            nowind: env("MC_SPIKE_NOWIND", "0") == "1",
            ss: env("MC_SPIKE_SS", "2").parse().unwrap_or(2),
        }
    }
}

fn log(msg: impl AsRef<str>) {
    println!("[wuc] {}", msg.as_ref());
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("wuc-spike-console.log"))
    {
        let _ = writeln!(f, "{}", msg.as_ref());
    }
}

fn say(report: &mut String, s: impl AsRef<str>) {
    let s = s.as_ref();
    log(s);
    report.push_str(s);
    report.push('\n');
}

// ───────────────────────────── 窗口过程 ─────────────────────────────

unsafe extern "system" fn card_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

static UNDERLAY_RGB: AtomicU32 = AtomicU32::new(0x202040);

unsafe extern "system" fn underlay_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(h, &mut ps);
                let c = UNDERLAY_RGB.load(Ordering::Relaxed);
                let (r, g, b) = ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
                let brush = CreateSolidBrush(COLORREF(r | (g << 8) | (b << 16)));
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let _ = FillRect(ps.hdc, &rc, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
                let _ = EndPaint(h, &ps);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn register_classes(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(card_proc),
            hInstance: hinst,
            lpszClassName: w!("WucSpike"),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let wc2 = WNDCLASSW {
            lpfnWndProc: Some(underlay_proc),
            hInstance: hinst,
            lpszClassName: w!("WucSpikeUnderlay"),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc2);
    }
}

fn create_card_window(
    hinst: HINSTANCE,
    class: PCWSTR,
    title: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    topmost: bool,
) -> Result<HWND> {
    let mut ex = WINDOW_EX_STYLE((WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as u32);
    if topmost {
        ex |= WS_EX_TOPMOST;
    }
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        CreateWindowExW(
            ex,
            class,
            PCWSTR(t.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst),
            None,
        )
    }
}

// ───────────────────────────── 合成 / 绘制 ─────────────────────────────

struct Gfx {
    hwnd: HWND,
    compositor: Compositor,
    #[allow(dead_code)]
    dq: Option<windows::System::DispatcherQueueController>,
    #[allow(dead_code)]
    device: ID3D11Device,
    #[allow(dead_code)]
    factory: ID2D1Factory1,
    d2d: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    swap: IDXGISwapChain1,
    #[allow(dead_code)]
    target: ID2D1Bitmap1,
    #[allow(dead_code)]
    target_win: DesktopWindowTarget,
    root: ContainerVisual,
    #[allow(dead_code)]
    content: SpriteVisual,
    #[allow(dead_code)]
    backdrop: Option<SpriteVisual>,
    w: f32,
    h: f32,
    ss: u32,
    t0: Instant,
}

impl Gfx {
    fn new(hwnd: HWND, w_px: u32, h_px: u32, dpi: f32, radius: f32, cfg: &Cfg, dq: Option<windows::System::DispatcherQueueController>) -> Result<Self> {
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
            let mut device = None;
            let mut ctx11 = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx11),
            )?;
            let device: ID3D11Device = device.unwrap();
            let _ctx11 = ctx11.unwrap();
            let dxgi_dev: IDXGIDevice = device.cast()?;
            let adapter = dxgi_dev.GetAdapter()?;
            let factory2: IDXGIFactory2 = adapter.GetParent()?;

            // 顺序：Compositor → CreateGraphicsDevice → 交换链 → CompositionSurface
            let compositor = Compositor::new()?;
            let interop: ICompositorInterop = compositor.cast()?;
            if let Err(e) = interop.CreateGraphicsDevice(&dxgi_dev) {
                log(format!("CreateGraphicsDevice 失败: {e:?}"));
            }

            let ss = cfg.ss.max(1).min(4);
            let (sw, sh) = (w_px * ss, h_px * ss);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: sw,
                Height: sh,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap = factory2.CreateSwapChainForComposition(&device, &desc, None)?;
            let surface = interop.CreateCompositionSurfaceForSwapChain(&swap)?;
            let sbrush: CompositionSurfaceBrush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
            sbrush.SetStretch(CompositionStretch::Fill)?;

            // D2D 内容（与产品 gfx.rs 同一套：透明底 + ss 倍基础变换）
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = factory.CreateDevice(&dxgi_dev)?;
            let d2d = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetDpi(dpi, dpi);
            d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let buffer: IDXGISurface = swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: Default::default(),
            };
            let target = d2d.CreateBitmapFromDxgiSurface(&buffer, Some(&props))?;
            let ti: ID2D1Image = target.cast()?;
            d2d.SetTarget(Some(&ti));
            let brush = d2d.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)?;

            // 视觉树
            let root = compositor.CreateContainerVisual()?;
            let root_v: Visual = root.cast()?;
            root_v.SetBorderMode(CompositionBorderMode::Soft)?;
            root_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;

            // 背板：HostBackdrop → GaussianBlur → 圆角几何裁剪
            let mut backdrop = None;
            if cfg.backdrop != "color" {
                let bd = compositor.CreateSpriteVisual()?;
                let bd_v: Visual = bd.cast()?;
                bd_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
                bd_v.SetBorderMode(CompositionBorderMode::Soft)?;

                let backdrop_src = if cfg.backdrop == "normal" {
                    compositor.CreateBackdropBrush()?
                } else {
                    compositor.CreateHostBackdropBrush()?
                };
                let param = CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?;
                let param_src: IGraphicsEffectSource = param.cast()?;
                let desc = GaussianBlur {
                    name: HSTRING::from("BackdropBlur"),
                    sigma: cfg.sigma,
                    border_mode: 1,  // D2D1_BORDER_MODE_HARD
                    optimization: 1, // D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED
                    source: Some(param_src),
                };
                let geff: IGraphicsEffect = desc.into();
                let ef = compositor.CreateEffectFactory(&geff)?;
                let ebrush = ef.CreateBrush()?;
                let src_brush: CompositionBrush = backdrop_src.cast()?;
                ebrush.SetSourceParameter(&HSTRING::from("backdrop"), &src_brush)?;
                let ebrush2: CompositionBrush = ebrush.cast()?;
                bd.SetBrush(&ebrush2)?;

                let geo = compositor.CreateRoundedRectangleGeometry()?;
                geo.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
                geo.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
                let clip = compositor.CreateGeometricClipWithGeometry(&geo)?;
                let clip2: CompositionClip = clip.cast()?;
                bd_v.SetClip(&clip2)?;

                let children = root.Children()?;
                children.InsertAtTop(&bd_v)?;
                backdrop = Some(bd);
            }

            let content = compositor.CreateSpriteVisual()?;
            let content_v: Visual = content.cast()?;
            content_v.SetSize(Vector2 { X: w_px as f32, Y: h_px as f32 })?;
            content_v.SetBorderMode(CompositionBorderMode::Soft)?;
            let sbrush2: CompositionBrush = sbrush.cast()?;
            content.SetBrush(&sbrush2)?;
            let children = root.Children()?;
            children.InsertAtTop(&content_v)?;

            let desktop: ICompositorDesktopInterop = compositor.cast()?;
            let target_win = desktop.CreateDesktopWindowTarget(hwnd, false)?;
            target_win.SetRoot(&root_v)?;

            // DWM：关掉系统整窗材质、开宿主背板
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &DWMSBT_NONE as *const _ as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let use_host: i32 = 1;
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &use_host as *const _ as *const c_void,
                4,
            );
            log(format!("DwmSetWindowAttribute(USE_HOSTBACKDROPBRUSH) → {:?}", hr.map(|_| "ok")));
            let corner: i32 = 1; // DWMWCP_DONOTROUND
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const c_void,
                4,
            );

            Ok(Self {
                hwnd,
                compositor,
                dq,
                device,
                factory,
                d2d,
                brush,
                swap,
                target,
                target_win,
                root,
                content,
                backdrop,
                w: w_px as f32 * 96.0 / dpi,
                h: h_px as f32 * 96.0 / dpi,
                ss,
                t0: Instant::now(),
            })
        }
    }

    fn paint(&self, now: Instant) -> Result<()> {
        let t = now.duration_since(self.t0).as_secs_f32();
        unsafe {
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            if self.ss > 1 {
                let m = windows_numerics::Matrix3x2 {
                    M11: self.ss as f32,
                    M22: self.ss as f32,
                    ..Default::default()
                };
                self.d2d.SetTransform(&m);
            }
            let (w, h) = (self.w, self.h);
            // 外圈 2 DIP 亮边：内容层不透明处必须完全盖住背板
            self.brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.95 });
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 1.0, top: 1.0, right: w - 1.0, bottom: h - 1.0 },
                radiusX: 16.0,
                radiusY: 16.0,
            };
            self.d2d.DrawRoundedRectangle(&rr, &self.brush, 2.0, None);
            // 1 DIP 移动竖线（2× 超采样下 = 2 物理像素，用来看锐度）
            let phase = (t * 0.9).fract();
            let x = 24.0 + phase * (w - 48.0);
            self.brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 0.55, b: 0.1, a: 1.0 });
            self.d2d.FillRectangle(
                &D2D_RECT_F { left: x, top: 20.0, right: x + 1.0, bottom: h - 20.0 },
                &self.brush,
            );
            // 半透明白块：验证「α=0 处透背板 / α>0 处压住」的层序
            self.brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.35 });
            self.d2d.FillRectangle(
                &D2D_RECT_F { left: 12.0, top: 12.0, right: 92.0, bottom: 44.0 },
                &self.brush,
            );
            let _ = self.d2d.EndDraw(None, None)?;
            let _ = self.swap.Present(1, DXGI_PRESENT(0)).ok();
        }
        Ok(())
    }
}

// ───────────────────────────── 截屏 / BMP ─────────────────────────────

struct Shot {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

fn capture_screen() -> Result<Shot> {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sw,
                biHeight: -sh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        let r = BitBlt(mem, 0, 0, sw, sh, Some(screen), 0, 0, SRCCOPY);
        let n = (sw as usize) * (sh as usize) * 4;
        let mut bgra = vec![0u8; n];
        if r.is_ok() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, bgra.as_mut_ptr(), n);
        }
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        r?;
        Ok(Shot { w: sw as u32, h: sh as u32, bgra })
    }
}

fn save_bmp(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) -> Result<()> {
    let row = (w * 4) as usize;
    let pix = row * h as usize;
    let mut out = Vec::with_capacity(54 + pix);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + pix) as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pix as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h as usize).rev() {
        out.extend_from_slice(&bgra[y * row..(y + 1) * row]);
    }
    std::fs::write(path, &out)?;
    Ok(())
}

fn mean_rgb(shot: &Shot, rect: (i32, i32, i32, i32)) -> (f64, f64, f64) {
    let (x0, y0, w, h) = rect;
    let mut sum = [0f64; 3];
    let mut n = 0f64;
    for y in y0.max(0)..(y0 + h).min(shot.h as i32) {
        for x in x0.max(0)..(x0 + w).min(shot.w as i32) {
            let o = ((y as u32 * shot.w + x as u32) * 4) as usize;
            sum[0] += shot.bgra[o + 2] as f64; // R
            sum[1] += shot.bgra[o + 1] as f64; // G
            sum[2] += shot.bgra[o] as f64; // B
            n += 1.0;
        }
    }
    (sum[0] / n, sum[1] / n, sum[2] / n)
}

fn mean_abs_diff(a: &Shot, b: &Shot, rect: (i32, i32, i32, i32)) -> (f64, f64, f64) {
    let (x0, y0, w, h) = rect;
    let mut sum = [0f64; 3];
    let mut n = 0f64;
    for y in y0.max(0)..(y0 + h).min(a.h as i32).min(b.h as i32) {
        for x in x0.max(0)..(x0 + w).min(a.w as i32).min(b.w as i32) {
            let o = ((y as u32 * a.w + x as u32) * 4) as usize;
            for (k, ch) in [(0usize, 2usize), (1, 1), (2, 0)] {
                sum[k] += (a.bgra[o + ch] as f64 - b.bgra[o + ch] as f64).abs();
            }
            n += 1.0;
        }
    }
    (sum[0] / n, sum[1] / n, sum[2] / n)
}

// ───────────────────────────── 桌面层 / Win+D ─────────────────────────────

struct FindAnchor {
    hwnd: HWND,
}

unsafe extern "system" fn enum_windows_cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
    unsafe {
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, &mut buf);
        let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if cls == "Progman" || cls == "WorkerW" {
            if let Ok(c) = FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
                if !c.0.is_null() {
                    let s = &mut *(l.0 as *mut FindAnchor);
                    s.hwnd = h;
                    return false.into();
                }
            }
        }
        true.into()
    }
}

fn find_anchor() -> HWND {
    unsafe {
        let mut f = FindAnchor { hwnd: HWND::default() };
        let _ = EnumWindows(Some(enum_windows_cb), LPARAM(&mut f as *mut _ as isize));
        f.hwnd
    }
}

fn dump_z(report: &mut String, tag: &str) {
    unsafe {
        let mut h = GetTopWindow(None).unwrap_or_default();
        let mut i = 0;
        say(report, format!("--- z-order {tag} ---"));
        while !h.0.is_null() && i < 400 {
            let cls = class_of(h);
            let vis = IsWindowVisible(h).as_bool();
            if vis || cls.contains("Wuc") || cls == "Progman" || cls == "WorkerW" || cls == "SHELLDLL_DefView" {
                let (l, t, r, b) = win_rect(h);
                say(report, format!("z{i} {cls} vis={vis} rect=({l},{t},{r},{b}) hwnd={:?}", h.0));
            }
            h = match GetWindow(h, GW_HWNDNEXT) {
                Ok(n) => n,
                Err(_) => HWND::default(),
            };
            i += 1;
        }
    }
}
fn insert_above_desktop(hwnd: HWND) {
    unsafe {
        let a = find_anchor();
        if !a.0.is_null() {
            let _ = SetWindowPos(hwnd, Some(a), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            log("已插入桌面锚点上方");
        } else {
            log("找不到桌面锚点（Progman/WorkerW）");
        }
    }
}

fn class_of(h: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 96];
        let n = GetClassNameW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn anchor_label() -> String {
    let a = find_anchor();
    format!("{:?}/{}", a.0, class_of(a))
}

fn neighbors(hwnd: HWND) -> (String, String) {
    unsafe {
        let above = FindWindowExW(None, Some(hwnd), PCWSTR::null(), PCWSTR::null())
            .map(|h| class_of(h))
            .unwrap_or_default();
        let below = GetWindow(hwnd, GW_HWNDNEXT).map(|h| class_of(h)).unwrap_or_default();
        (above, below)
    }
}

fn win_rect(h: HWND) -> (i32, i32, i32, i32) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        (r.left, r.top, r.right, r.bottom)
    }
}

/// 把所有「盖住大半屏的普通窗口」最小化，露出桌面（Win+D 不行：Windows 会把 Progman
/// 抬到所有窗口之上，桌面层窗口反而被壁纸盖住，测不到背板）。
fn minimize_obscurors() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN) as i64;
        let sh = GetSystemMetrics(SM_CYSCREEN) as i64;
        let mut h = match GetTopWindow(None) {
            Ok(h) => h,
            Err(_) => return out,
        };
        let mut guard = 0;
        while !h.0.is_null() && guard < 500 {
            let cls = class_of(h);
            let vis = IsWindowVisible(h).as_bool();
            let is_ours = cls == "WucSpike" || cls == "WucSpikeUnderlay";
            let (l, tt, r, b) = win_rect(h);
            let area = ((r - l) as i64).max(0) * ((b - tt) as i64).max(0);
            if vis
                && !is_ours
                && cls != "Progman"
                && cls != "WorkerW"
                && cls != "Shell_TrayWnd"
                && cls != "Cua.AgentCursorOverlay"
                && area > (sw * sh) / 3
            {
                let _ = ShowWindow(h, SW_MINIMIZE);
                out.push(h);
                log(format!("最小化遮挡窗: {cls} rect=({l},{tt},{r},{b})"));
            }
            h = match GetWindow(h, GW_HWNDNEXT) {
                Ok(n) => n,
                Err(_) => HWND::default(),
            };
            guard += 1;
        }
    }
    out
}

fn restore_minimized(hwnds: &[HWND]) {
    for &h in hwnds {
        unsafe {
            let _ = ShowWindow(h, SW_RESTORE);
        }
    }
}

fn toggle_desktop() {
    unsafe {
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(if up { 2 } else { 0 }),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [key(VK_LWIN, false), key(VK_D, false), key(VK_D, true), key(VK_LWIN, true)];
        let n = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        log(format!("Win+D → SendInput {n}"));
    }
}

// ───────────────────────────── 主流程 ─────────────────────────────

fn main() {
    let cfg = Cfg::load();
    if let Err(e) = run(&cfg) {
        log(format!("失败: {e:?}"));
        std::process::exit(1);
    }
}

fn run(cfg: &Cfg) -> Result<()> {
    std::fs::create_dir_all(&cfg.out).ok();
    let mut report = String::new();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        register_classes(hinst);
        say(&mut report, format!("spike 参数: sigma={} ss={} backdrop={} dq={} scenario={}",
            cfg.sigma, cfg.ss, cfg.backdrop, cfg.dq, cfg.scenario));
        say(&mut report, format!("系统 DPI = {}", GetDpiForSystem()));

        let dq = if cfg.dq {
            let opts = DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            };
            match CreateDispatcherQueueController(opts) {
                Ok(c) => {
                    say(&mut report, "DispatcherQueueController: ok");
                    Some(c)
                }
                Err(e) => {
                    say(&mut report, format!("DispatcherQueueController 失败: {e:?}"));
                    None
                }
            }
        } else {
            say(&mut report, "DispatcherQueueController: 跳过（MC_SPIKE_DQ=0）");
            None
        };

        // ── 场景 1：TOPMOST 窗口 + 动画 underlay ──
        if cfg.scenario == "both" || cfg.scenario == "top" {
            let (x, y, w, h) = (80, 80, 720, 260);
            let uw = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("WucSpikeUnderlay"),
                w!("WucSpike · underlay"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(hinst),
                None,
            )?;
            let hwnd = create_card_window(hinst, w!("WucSpike"), "WucSpike · top", x, y, w, h, true)?;
            let dpi = GetDpiForWindow(hwnd) as f32;
            let (wp, hp) = ((w as f32 * dpi / 96.0).round() as u32, (h as f32 * dpi / 96.0).round() as u32);
            let g = Gfx::new(hwnd, wp, hp, dpi, cfg.radius, cfg, dq.clone())?;
            let _ = ShowWindow(uw, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(uw, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);

            let inner = (x + 40, y + 60, w - 80, h - 120);
            let t_start = Instant::now();
            let mut shots: Vec<Shot> = Vec::new();
            let mut next_shot = Duration::from_millis(500);
            let mut idx = 0;
            while t_start.elapsed() < Duration::from_millis(2200) {
                let now = Instant::now();
                let tt = now.duration_since(t_start).as_secs_f32();
                let r = ((tt * 2.0).sin() * 0.5 + 0.5) * 255.0;
                let gc = ((tt * 2.0 + 2.1).sin() * 0.5 + 0.5) * 255.0;
                let b = ((tt * 2.0 + 4.2).sin() * 0.5 + 0.5) * 255.0;
                let packed = ((r as u32) << 16) | ((gc as u32) << 8) | (b as u32);
                UNDERLAY_RGB.store(packed, Ordering::Relaxed);
                let _ = InvalidateRect(Some(uw), None, false);
                let _ = UpdateWindow(uw);
                let _ = g.paint(now);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if t_start.elapsed() >= next_shot {
                    let s = capture_screen()?;
                    let m = mean_rgb(&s, inner);
                    say(&mut report, format!(
                        "top_t{idx}: underlay=#{:06x} 窗内均值=({:.1},{:.1},{:.1})",
                        packed, m.0, m.1, m.2));
                    save_bmp(&cfg.out.join(format!("top_t{idx}.bmp")), s.w, s.h, &s.bgra)?;
                    shots.push(s);
                    idx += 1;
                    next_shot += Duration::from_millis(500);
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            if shots.len() >= 3 {
                let d01 = mean_abs_diff(&shots[0], &shots[1], inner);
                let d12 = mean_abs_diff(&shots[1], &shots[2], inner);
                say(&mut report, format!(
                    "top 差分 t0→t1=({:.2},{:.2},{:.2}) t1→t2=({:.2},{:.2},{:.2})  [背板活着应 >2]",
                    d01.0, d01.1, d01.2, d12.0, d12.1, d12.2));
            }
            // 固定 underlay 为纯色，拍「纯色透出」对照
            UNDERLAY_RGB.store(0x3060c0, Ordering::Relaxed);
            let _ = InvalidateRect(Some(uw), None, false);
            let _ = UpdateWindow(uw);
            std::thread::sleep(Duration::from_millis(150));
            let _ = g.paint(Instant::now());
            std::thread::sleep(Duration::from_millis(150));
            let s = capture_screen()?;
            let m = mean_rgb(&s, inner);
            say(&mut report, format!("top_flat(underlay=#3060c0) 窗内均值=({:.1},{:.1},{:.1})", m.0, m.1, m.2));
            save_bmp(&cfg.out.join("top_flat.bmp"), s.w, s.h, &s.bgra)?;
            std::thread::sleep(Duration::from_millis(320));
            let _ = g.paint(Instant::now());
            std::thread::sleep(Duration::from_millis(120));
            let s2 = capture_screen()?;
            save_bmp(&cfg.out.join("top_flat2.bmp"), s2.w, s2.h, &s2.bgra)?;
            // 背板静止时，内容层（移动竖线）还在动 → G4「提交靠消息泵」的硬证据
            let bar_band = (x + 20, y + 24, w - 40, 8);
            let d2 = mean_abs_diff(&s, &s2, bar_band);
            say(&mut report, format!(
                "top_flat2 内容动画差分（背板静止）= ({:.2},{:.2},{:.2})  [>1 说明 swapchain 内容在逐帧更新]",
                d2.0, d2.1, d2.2));

            let _ = DestroyWindow(hwnd);
            let _ = DestroyWindow(uw);
            drop(g);
        }

        // ── 场景 1b：桌面层 + 桌面层 underlay（证明「桌面层窗口」的背板也采实时合成，
        //            不只是采壁纸 → 动态壁纸/WE 场景成立） ──
        if cfg.scenario == "deskunder" {
            let (x, y, w, h) = (120, 620, 820, 200);
            let uw = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("WucSpikeUnderlay"),
                w!("WucSpike · desk-underlay"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(hinst),
                None,
            )?;
            let hwnd = create_card_window(hinst, w!("WucSpike"), "WucSpike · deskunder", x, y, w, h, false)?;
            let dpi = GetDpiForWindow(hwnd) as f32;
            let (wp, hp) = ((w as f32 * dpi / 96.0).round() as u32, (h as f32 * dpi / 96.0).round() as u32);
            let g = Gfx::new(hwnd, wp, hp, dpi, cfg.radius, cfg, None)?;
            insert_above_desktop(uw);
            insert_above_desktop(hwnd);
            let _ = ShowWindow(uw, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let hidden_by_us = minimize_obscurors();
            let inner = (x + 40, y + 40, w - 80, h - 80);
            let pump = |g: &Gfx, ms: u64| {
                let t = Instant::now();
                while t.elapsed() < Duration::from_millis(ms) {
                    let _ = g.paint(Instant::now());
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            let mut colors = Vec::new();
            for (i, c) in [0x00ff00u32, 0xff0000u32, 0x0000ffu32].iter().enumerate() {
                UNDERLAY_RGB.store(*c, Ordering::Relaxed);
                let _ = InvalidateRect(Some(uw), None, false);
                let _ = UpdateWindow(uw);
                pump(&g, 350);
                let s = capture_screen()?;
                save_bmp(&cfg.out.join(format!("deskunder_{i}.bmp")), s.w, s.h, &s.bgra)?;
                let m = mean_rgb(&s, inner);
                say(&mut report, format!("deskunder_{i}: underlay=#{:06x} 窗内均值=({:.1},{:.1},{:.1})", c, m.0, m.1, m.2));
                colors.push(m);
            }
            if colors.len() == 3 {
                let d = (colors[0].0 - colors[1].0).abs() + (colors[0].1 - colors[1].1).abs() + (colors[0].2 - colors[1].2).abs();
                say(&mut report, format!("deskunder 换色差分和 = {:.1}  [>30 说明桌面层背板采的是实时合成，不只是壁纸]", d));
            }
            let _ = DestroyWindow(hwnd);
            let _ = DestroyWindow(uw);
            restore_minimized(&hidden_by_us);
            drop(g);
        }
        // ── 场景 2：桌面层窗口 + Win+D ──
        if cfg.scenario == "both" || cfg.scenario == "desk" {
            let (x, y, w, h) = (100, 700, 900, 180);
            let hwnd = create_card_window(hinst, w!("WucSpike"), "WucSpike · desk", x, y, w, h, false)?;
            let dpi = GetDpiForWindow(hwnd) as f32;
            let (wp, hp) = ((w as f32 * dpi / 96.0).round() as u32, (h as f32 * dpi / 96.0).round() as u32);
            let g = Gfx::new(hwnd, wp, hp, dpi, cfg.radius, cfg, None)?;
            insert_above_desktop(hwnd);
            let _ = ShowWindow(hwnd, SW_HIDE);
            log(format!("desk 窗口：rect={:?} vis={:?} 锚点={} 邻居上={} 下={}",
                win_rect(hwnd),
                IsWindowVisible(hwnd).as_bool(),
                anchor_label(),
                neighbors(hwnd).0,
                neighbors(hwnd).1));
            let inner_at = |x: i32, y: i32| (x + 30, y + 40, w - 60, h - 80);
            let pump = |g: &Gfx, ms: u64| {
                let t = Instant::now();
                while t.elapsed() < Duration::from_millis(ms) {
                    let _ = g.paint(Instant::now());
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            let hidden_by_us = if cfg.nowind { Vec::new() } else { minimize_obscurors() };
            pump(&g, 700);
            log(format!("露出桌面后：rect={:?} vis={:?} 邻居上={} 下={}",
                win_rect(hwnd),
                IsWindowVisible(hwnd).as_bool(),
                neighbors(hwnd).0,
                neighbors(hwnd).1));
            dump_z(&mut report, "after_uncover");
            let hidden = capture_screen()?;
            save_bmp(&cfg.out.join("desk_hidden.bmp"), hidden.w, hidden.h, &hidden.bgra)?;
            let hm = mean_rgb(&hidden, inner_at(x, y));
            say(&mut report, format!("desk_hidden（窗口隐藏=纯桌面）均值=({:.1},{:.1},{:.1})", hm.0, hm.1, hm.2));

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            pump(&g, 500);
            log(format!("show 后：rect={:?} vis={:?} 邻居上={} 下={}",
                win_rect(hwnd),
                IsWindowVisible(hwnd).as_bool(),
                neighbors(hwnd).0,
                neighbors(hwnd).1));
            dump_z(&mut report, "after_show");
            let shown = capture_screen()?;
            save_bmp(&cfg.out.join("desk_show.bmp"), shown.w, shown.h, &shown.bgra)?;
            let sm = mean_rgb(&shown, inner_at(x, y));
            let d = mean_abs_diff(&shown, &hidden, inner_at(x, y));
            say(&mut report, format!(
                "desk_show（窗口显示=背板）均值=({:.1},{:.1},{:.1}) 与桌面差分=({:.1},{:.1},{:.1})",
                sm.0, sm.1, sm.2, d.0, d.1, d.2));

            let (x2, y2) = (600, 420);
            let _ = SetWindowPos(hwnd, None, x2, y2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            pump(&g, 400);
            let moved = capture_screen()?;
            save_bmp(&cfg.out.join("desk_moved.bmp"), moved.w, moved.h, &moved.bgra)?;
            let mm = mean_rgb(&moved, inner_at(x2, y2));
            say(&mut report, format!("desk_moved（挪窗到 600,420）均值=({:.1},{:.1},{:.1})", mm.0, mm.1, mm.2));

            let _ = ShowWindow(hwnd, SW_HIDE);
            restore_minimized(&hidden_by_us);
            pump(&g, 300);
            let _ = DestroyWindow(hwnd);
            drop(g);
        }
    }
    std::fs::write(cfg.out.join("report.txt"), report.as_bytes()).ok();
    log(format!("报告已写入 {:?}", cfg.out.join("report.txt")));
    Ok(())
}
