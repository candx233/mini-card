//! Gate 0 台架：液态玻璃捕获 / 共享纹理可行性 spike（仅 `--features dev-hooks`）。
//!
//! 目标（阶段 2.1 方案 §6 Gate 0）：
//!   * 一个透明 WUC 窗口（走真实的 `Gfx` / `WucRoot` / D2D / swapchain 路径）；
//!   * 中央硬件 D3D11 设备生成纯色 / 径向渐变（`generated`），或 WGC 捕获主显示器（`wgc`）；
//!   * 中央设备 → NT handle + keyed mutex 共享纹理 → 现有 `Gfx` 自己的 D3D11 设备打开并拷贝；
//!   * D2D 位图把共享纹理铺到透明交换链，WUC 合成上屏；
//!   * `WDA_EXCLUDEFROMCAPTURE` 排除自有窗，验证捕获画面里不出现自采样/递归；
//!   * 记录 OS 版本、WGC 帧统计、适配器 LUID、跨设备读写、静置/动画性能基线。
//!
//! 这不是产品路径：只用于出 go/no-go 报告与预算基线。默认 release 不编译本 bin。
//!
//! 用法：
//!   cargo run -p minicard-bin --features dev-hooks --bin liquid-bench -- gate0
//!     [--out docs/evidence/liquid-glass-gate0] [--full-out .oil-ui/liquid-glass-gate0]
//!     [--static-secs 2.0] [--anim-secs 4.0] [--linger 0] [--skip-wgc] [--no-exclude]
//!     [--size 960x540] [--radius 24]

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use minicard_shell::gfx::{BackdropMode, Gfx};
use windows::core::{s, w, Interface, PCSTR, PCWSTR, BOOL};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureDirtyRegionMode, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, FILETIME, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11Device1, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter1, IDXGIAdapter3, IDXGIDevice, IDXGIKeyedMutex, IDXGIResource1, IDXGISurface,
    DXGI_ADAPTER_DESC1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_PRESENT, DXGI_QUERY_VIDEO_MEMORY_INFO, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, EnumDisplayMonitors, FillRect, GetDC, GetMonitorInfoW,
    InvalidateRect, MonitorFromPoint, ReleaseDC, SelectObject, UpdateWindow, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFOEXW,
    MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Performance::{
    QueryPerformanceCounter, QueryPerformanceFrequency,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessHandleCount, GetProcessTimes,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 采集线程唤醒主循环的私有消息（PostMessage 到镜像窗）。
const WM_APP_FRAME: u32 = WM_APP + 1;

// ───────────────────────────── 参数与公共工具 ─────────────────────────────

#[derive(Clone, Debug)]
struct Args {
    out: PathBuf,
    full_out: PathBuf,
    static_secs: f32,
    anim_secs: f32,
    linger_secs: f32,
    skip_wgc: bool,
    no_exclude: bool,
    hold_static: bool,
    dirty_report_only: bool,
    min_idle_ms: u64,
    size: (u32, u32),
    radius: f32,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            out: PathBuf::from("docs/evidence/liquid-glass-gate0"),
            full_out: PathBuf::from(".oil-ui/liquid-glass-gate0"),
            static_secs: 2.0,
            anim_secs: 4.0,
            linger_secs: 0.0,
            skip_wgc: false,
            no_exclude: false,
            hold_static: false,
            dirty_report_only: false,
            // 默认启用自适应节流：静置 500ms 最小更新间隔（实测 2 次/s 回调），
            // 动态阶段恢复 16ms。设 0 可复现「不节流时 WGC 静置仍 ~50fps 送帧」。
            min_idle_ms: 500,
            size: (960, 540),
            radius: 24.0,
        }
    }
}

impl Args {
    fn parse() -> Self {
        let mut a = Self::default();
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < argv.len() {
            match argv[i].as_str() {
                "gate0" => {}
                "--out" => {
                    i += 1;
                    if let Some(v) = argv.get(i) {
                        a.out = PathBuf::from(v);
                    }
                }
                "--full-out" => {
                    i += 1;
                    if let Some(v) = argv.get(i) {
                        a.full_out = PathBuf::from(v);
                    }
                }
                "--static-secs" => {
                    i += 1;
                    if let Some(v) = argv.get(i).and_then(|s| s.parse().ok()) {
                        a.static_secs = v;
                    }
                }
                "--anim-secs" => {
                    i += 1;
                    if let Some(v) = argv.get(i).and_then(|s| s.parse().ok()) {
                        a.anim_secs = v;
                    }
                }
                "--linger" => {
                    i += 1;
                    if let Some(v) = argv.get(i).and_then(|s| s.parse().ok()) {
                        a.linger_secs = v;
                    }
                }
                "--skip-wgc" => a.skip_wgc = true,
                "--no-exclude" => a.no_exclude = true,
                "--hold-static" => a.hold_static = true,
                "--dirty-report-only" => a.dirty_report_only = true,
                "--min-idle-ms" => {
                    i += 1;
                    if let Some(v) = argv.get(i).and_then(|s| s.parse().ok()) {
                        a.min_idle_ms = v;
                    }
                }
                "--size" => {
                    i += 1;
                    if let Some(v) = argv.get(i) {
                        if let Some((w, h)) = v.split_once('x') {
                            if let (Ok(w), Ok(h)) = (w.parse(), h.parse()) {
                                a.size = (w, h);
                            }
                        }
                    }
                }
                "--radius" => {
                    i += 1;
                    if let Some(v) = argv.get(i).and_then(|s| s.parse().ok()) {
                        a.radius = v;
                    }
                }
                other => eprintln!("[liquid-bench] 忽略未知参数 {other}"),
            }
            i += 1;
        }
        a
    }
}

fn e2s(e: windows::core::Error) -> String {
    format!("{} (0x{:08X})", e.message(), e.code().0 as u32)
}

fn qpc_freq() -> i64 {
    unsafe {
        let mut f = 0i64;
        let _ = QueryPerformanceFrequency(&mut f);
        f.max(1)
    }
}

fn qpc_now() -> i64 {
    unsafe {
        let mut c = 0i64;
        let _ = QueryPerformanceCounter(&mut c);
        c
    }
}

fn qpc_to_100ns(qpc: i64, freq: i64) -> i64 {
    ((qpc as i128 * 10_000_000i128) / freq as i128) as i64
}

#[derive(Default, Clone, Debug)]
struct Stat {
    n: usize,
    avg: f64,
    p50: f64,
    p95: f64,
    max: f64,
    min: f64,
}

impl Stat {
    fn from(mut v: Vec<f64>) -> Self {
        if v.is_empty() {
            return Self::default();
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let sum: f64 = v.iter().sum();
        let pick = |q: f64| v[((n as f64 - 1.0) * q).round() as usize];
        Self {
            n,
            avg: sum / n as f64,
            p50: pick(0.5),
            p95: pick(0.95),
            max: v[n - 1],
            min: v[0],
        }
    }
}

#[derive(Debug, Clone)]
struct OsVersion {
    major: u32,
    minor: u32,
    build: u32,
}

fn os_version_rtl() -> OsVersion {
    // RtlGetVersion 不走兼容性 shim，读到的是真实内部版本。
    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
            return OsVersion { major: 0, minor: 0, build: 0 };
        };
        let Some(p) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
            return OsVersion { major: 0, minor: 0, build: 0 };
        };
        let f: unsafe extern "system" fn(*mut OsVersionInfoW) -> i32 = std::mem::transmute(p);
        let mut info = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        let status = f(&mut info);
        if status == 0 {
            OsVersion {
                major: info.major,
                minor: info.minor,
                build: info.build,
            }
        } else {
            OsVersion { major: 0, minor: 0, build: 0 }
        }
    }
}

fn reg_value(name: &str) -> Option<String> {
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "/v",
            name,
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(name) {
            let rest = rest.trim();
            if let Some(rest) = rest.strip_prefix("REG_SZ") {
                return Some(rest.trim().to_string());
            }
            if let Some(rest) = rest.strip_prefix("REG_DWORD") {
                return Some(rest.trim().to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Default)]
struct AdapterInfo {
    description: String,
    luid_low: u32,
    luid_high: i32,
}

impl AdapterInfo {
    fn luid_text(&self) -> String {
        format!("{:08x}-{:08x}", self.luid_high as u32, self.luid_low)
    }
    fn same_luid(&self, other: &Self) -> bool {
        self.luid_low == other.luid_low && self.luid_high == other.luid_high
    }
}

fn adapter_info(device: &ID3D11Device) -> Option<AdapterInfo> {
    unsafe {
        let dxgi: IDXGIDevice = device.cast().ok()?;
        let adapter = dxgi.GetAdapter().ok()?;
        let adapter1: IDXGIAdapter1 = adapter.cast().ok()?;
        let desc: DXGI_ADAPTER_DESC1 = adapter1.GetDesc1().ok()?;
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        Some(AdapterInfo {
            description: String::from_utf16_lossy(&desc.Description[..end]),
            luid_low: desc.AdapterLuid.LowPart,
            luid_high: desc.AdapterLuid.HighPart,
        })
    }
}

fn gpu_local_usage_mb(device: &ID3D11Device) -> Option<u64> {
    unsafe {
        let dxgi: IDXGIDevice = device.cast().ok()?;
        let adapter = dxgi.GetAdapter().ok()?;
        let adapter3: IDXGIAdapter3 = adapter.cast().ok()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        adapter3
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            .ok()?;
        Some((info.CurrentUsage / (1024 * 1024)) as u64)
    }
}

fn process_cpu_ms() -> f64 {
    unsafe {
        let mut c = FILETIME::default();
        let mut e = FILETIME::default();
        let mut k = FILETIME::default();
        let mut u = FILETIME::default();
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        let to_ms = |ft: FILETIME| -> f64 {
            ((((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64) as f64) / 10_000.0
        };
        to_ms(k) + to_ms(u)
    }
}

fn process_handle_count() -> u32 {
    unsafe {
        let mut n = 0u32;
        let _ = GetProcessHandleCount(GetCurrentProcess(), &mut n);
        n
    }
}

#[derive(Clone)]
struct MonitorInfo {
    hmon: HMONITOR,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi: u32,
    device: String,
    primary: bool,
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut _).as_bool() {
        let mut dx = 0u32;
        let mut dy = 0u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let end = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
        out.push(MonitorInfo {
            hmon,
            x: mi.monitorInfo.rcMonitor.left,
            y: mi.monitorInfo.rcMonitor.top,
            w: mi.monitorInfo.rcMonitor.right - mi.monitorInfo.rcMonitor.left,
            h: mi.monitorInfo.rcMonitor.bottom - mi.monitorInfo.rcMonitor.top,
            dpi: if dx == 0 { 96 } else { dx },
            device: String::from_utf16_lossy(&mi.szDevice[..end]),
            primary: (mi.monitorInfo.dwFlags & 1) != 0,
        });
    }
    BOOL(1)
}

fn enum_monitors() -> Vec<MonitorInfo> {
    let mut list: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list
}

// ───────────────────────────── 台架共享状态 ─────────────────────────────

#[derive(Clone, Debug)]
struct Arrival {
    at_100ns: i64,
    published: bool,
}

#[derive(Clone, Debug)]
struct Presented {
    phase: &'static str,
    ts_100ns: i64,
    latency_ms: f64,
    copy_us: f64,
    d2d_end_ms: f64,
    present_ms: f64,
}

#[derive(Default)]
struct Shared {
    frame_count: AtomicU64,
    dirty_frames: AtomicU64,
    empty_frames: AtomicU64,
    unknown_frames: AtomicU64,
    dirty_report_only: AtomicBool,
    dirty_info: Mutex<String>,
    published: AtomicU64,
    serial: AtomicU64,
    last_published_ts: AtomicI64,
    producer_timeouts: AtomicU64,
    consumer_timeouts: AtomicU64,
    producer_errors: AtomicU64,
    consumer_errors: AtomicU64,
    arrivals: Mutex<Vec<Arrival>>,
    presented: Mutex<Vec<Presented>>,
    errors: Mutex<Vec<String>>,
    last_frame_size: Mutex<(i32, i32)>,
    unique_ts: Mutex<Vec<i64>>,
}

impl Shared {
    fn record_error(&self, msg: String) {
        let mut e = self.errors.lock().unwrap();
        if e.len() < 64 {
            e.push(msg);
        }
    }
}

fn make_frame_handler(
    shared: Arc<Shared>,
    central_ctx: ID3D11DeviceContext,
    shared_tex: ID3D11Texture2D,
    shared_mx: IDXGIKeyedMutex,
    freq: i64,
    notify_hwnd: isize,
) -> TypedEventHandler<Direct3D11CaptureFramePool, windows::core::IInspectable> {
    TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
        move |pool, _sender| {
            shared.frame_count.fetch_add(1, Ordering::Relaxed);
            let now_100ns = qpc_to_100ns(qpc_now(), freq);
            let result = (|| -> windows::core::Result<()> {
                let Ok(pool) = pool.ok() else {
                    return Ok(());
                };
                unsafe {
                let frame = pool.TryGetNextFrame()?;
                let ts = frame.SystemRelativeTime()?.Duration;
                let content = frame.ContentSize()?;
                if let Ok(mut s) = shared.last_frame_size.lock() {
                    *s = (content.Width, content.Height);
                }
                if let Ok(mut u) = shared.unique_ts.lock() {
                    if !u.contains(&ts) {
                        if u.len() >= 256 {
                            u.remove(0);
                        }
                        u.push(ts);
                    }
                }
                let surface = frame.Surface()?;
                let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
                let tex: ID3D11Texture2D = access.GetInterface()?;
                // DirtyRegions（Win11 24H2+）：ReportOnly 模式下用来判断这帧是否真有变化。
                // 空脏区 = 桌面静止但 WGC 仍按合成节拍送帧 → 不拷贝、不发布、不唤醒渲染。
                let mut dirty_known = false;
                let mut dirty_count = 0usize;
                if let Ok(regions) = frame.DirtyRegions() {
                    if let Ok(n) = regions.Size() {
                        dirty_known = true;
                        dirty_count = n as usize;
                        if n > 0 {
                            if let Ok(r0) = regions.GetAt(0) {
                                if let Ok(mut info) = shared.dirty_info.lock() {
                                    if info.is_empty() {
                                        *info = format!(
                                            "拆帧时首帧脏区数={}，第 0 块=({}, {}) {}x{}",
                                            n, r0.X, r0.Y, r0.Width, r0.Height
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                if dirty_known {
                    if dirty_count == 0 {
                        shared.empty_frames.fetch_add(1, Ordering::Relaxed);
                    } else {
                        shared.dirty_frames.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    shared.unknown_frames.fetch_add(1, Ordering::Relaxed);
                }
                let skip_static = shared.dirty_report_only.load(Ordering::Relaxed)
                    && dirty_known
                    && dirty_count == 0;
                if skip_static {
                    if let Ok(mut a) = shared.arrivals.lock() {
                        a.push(Arrival { at_100ns: now_100ns, published: false });
                    }
                    return Ok(());
                }
                match shared_mx.AcquireSync(0, 8) {
                    Ok(()) => {
                        central_ctx.CopyResource(&shared_tex, &tex);
                        central_ctx.Flush();
                        let rel = shared_mx.ReleaseSync(1);
                        if let Err(e) = rel {
                            shared.producer_errors.fetch_add(1, Ordering::Relaxed);
                            shared.record_error(format!("producer ReleaseSync: {}", e2s(e)));
                        }
                        shared.last_published_ts.store(ts, Ordering::Relaxed);
                        shared.published.fetch_add(1, Ordering::Relaxed);
                        shared.serial.fetch_add(1, Ordering::Release);
                        if let Ok(mut a) = shared.arrivals.lock() {
                            a.push(Arrival { at_100ns: now_100ns, published: true });
                        }
                        // 唤醒主循环（主循环阻塞在 MsgWaitForMultipleObjects，不 1ms 空转）
                        let _ = PostMessageW(
                            Some(HWND(notify_hwnd as *mut c_void)),
                            WM_APP_FRAME,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        shared.producer_timeouts.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut a) = shared.arrivals.lock() {
                            a.push(Arrival { at_100ns: now_100ns, published: false });
                        }
                    }
                    Err(e) => {
                        shared.producer_errors.fetch_add(1, Ordering::Relaxed);
                        shared.record_error(format!("producer AcquireSync: {}", e2s(e)));
                    }
                }
                }
                Ok(())
            })();
            if let Err(e) = result {
                shared.producer_errors.fetch_add(1, Ordering::Relaxed);
                shared.record_error(format!("FrameArrived: {}", e2s(e)));
            }
            Ok(())
        },
    )
}

// ───────────────────────────── 中央设备：纯色 / 径向渐变 ─────────────────────────────

const GRADIENT_HLSL: &str = r#"
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.uv = p;
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return o;
}
cbuffer Params : register(b0) {
    float4 g0; // cx, cy, radius(uv), phase
    float4 g1; // aspectX, aspectY, brightness, unused
    float4 g2; // inner rgb, 1
    float4 g3; // outer rgb, 1
};
float4 ps_main(VSOut i) : SV_Target {
    float2 d = i.uv - g0.xy;
    float r = saturate(length(d * g1.xy) / max(g0.z, 1e-4));
    float t = smoothstep(0.0, 1.0, r);
    float3 col = lerp(g2.rgb * g1.z, g3.rgb, t);
    float2 hp = float2(0.5 + 0.33 * cos(g0.w * 6.2831853), 0.5 + 0.26 * sin(g0.w * 6.2831853 * 1.3));
    float2 hd = (i.uv - hp) * g1.xy;
    col += exp(-dot(hd, hd) * 26.0) * float3(1.0, 0.93, 0.82) * 0.5;
    return float4(saturate(col), 1.0);
}
"#;

struct GradientRenderer {
    rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    vp: D3D11_VIEWPORT,
}

fn compile_shader(stage: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        let r = D3DCompile(
            GRADIENT_HLSL.as_ptr() as *const c_void,
            GRADIENT_HLSL.len(),
            PCSTR::null(),
            None,
            None,
            windows::core::PCSTR(entry.as_ptr()),
            windows::core::PCSTR(target.as_ptr()),
            0,
            0,
            &mut blob,
            Some(&mut err),
        );
        if let Err(e) = r {
            let mut msg = format!("{stage} D3DCompile 失败: {}", e2s(e));
            if let Some(eb) = err {
                let p = eb.GetBufferPointer() as *const u8;
                let n = eb.GetBufferSize();
                if !p.is_null() && n > 0 {
                    let bytes = std::slice::from_raw_parts(p, n);
                    msg.push_str(&String::from_utf8_lossy(bytes));
                }
            }
            return Err(msg);
        }
        let blob = blob.ok_or_else(|| format!("{stage} D3DCompile 未返回 blob"))?;
        let p = blob.GetBufferPointer() as *const u8;
        let n = blob.GetBufferSize();
        Ok(std::slice::from_raw_parts(p, n).to_vec())
    }
}

impl GradientRenderer {
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        target: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Result<Self, String> {
        // CString 入口名以 NUL 结尾
        let vs_src = compile_shader("vs", "vs_main\0", "vs_5_0\0")?;
        let ps_src = compile_shader("ps", "ps_main\0", "ps_5_0\0")?;
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(&vs_src, None, Some(&mut vs)).map_err(e2s)?;
            let vs = vs.ok_or("CreateVertexShader 无返回")?;
            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(&ps_src, None, Some(&mut ps)).map_err(e2s)?;
            let ps = ps.ok_or("CreatePixelShader 无返回")?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(target, None, Some(&mut rtv))
                .map_err(e2s)?;
            let rtv = rtv.ok_or("CreateRenderTargetView 无返回")?;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: 64,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&desc, None, Some(&mut cb))
                .map_err(e2s)?;
            let cb = cb.ok_or("CreateBuffer 无返回")?;
            let _ = ctx;
            Ok(Self {
                rtv,
                vs,
                ps,
                cb,
                vp: D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: w as f32,
                    Height: h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                },
            })
        }
    }

    fn clear(&self, ctx: &ID3D11DeviceContext, rgba: [f32; 4]) {
        unsafe { ctx.ClearRenderTargetView(&self.rtv, &rgba) };
    }

    fn render(&self, ctx: &ID3D11DeviceContext, params: &[f32; 16]) -> Result<(), String> {
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .map_err(e2s)?;
            std::ptr::copy_nonoverlapping(
                params.as_ptr() as *const u8,
                mapped.pData as *mut u8,
                64,
            );
            ctx.Unmap(&self.cb, 0);
            ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[self.vp]));
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            let cbs = [Some(self.cb.clone())];
            ctx.VSSetConstantBuffers(0, Some(&cbs));
            ctx.PSSetConstantBuffers(0, Some(&cbs));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.Draw(3, 0);
        }
        Ok(())
    }
}

// ───────────────────────────── 共享纹理 / 读写回 / 呈现 ─────────────────────────────

#[derive(Debug)]
enum LockErr {
    Timeout,
    Other(String),
}

/// 直接调 vtable 拿原始 HRESULT：实测本机（RTX 4080 Laptop）keyed mutex 等待超时
/// 返回 0x00000102（WAIT_TIMEOUT，正数），windows-rs 的 `.ok()` 会当成功而不是
/// 文档写的 DXGI_ERROR_WAIT_TIMEOUT；不区分就会「假装拿到锁」去写纹理。
fn raw_acquire(mx: &IDXGIKeyedMutex, key: u64, ms: u32) -> windows::core::HRESULT {
    unsafe { (Interface::vtable(mx).AcquireSync)(Interface::as_raw(mx), key, ms) }
}

fn raw_release(mx: &IDXGIKeyedMutex, key: u64) -> windows::core::HRESULT {
    unsafe { (Interface::vtable(mx).ReleaseSync)(Interface::as_raw(mx), key) }
}

/// 超时 HRESULT：文档口径是 DXGI_ERROR_WAIT_TIMEOUT；实测本机（RTX 4080 Laptop /
/// Driver 32.0.16.2124）返回 0x00000102（Win32 WAIT_TIMEOUT），它 >= 0，windows-rs 的
/// `.ok()` 会误判为「已拿到锁」。必须按原始 HRESULT 区分，否则会把坏帧当成功。
const WAIT_TIMEOUT_HR: windows::core::HRESULT = windows::core::HRESULT(0x102);

fn is_timeout_hr(hr: windows::core::HRESULT) -> bool {
    hr == WAIT_TIMEOUT_HR || hr == windows::core::HRESULT(1) || hr == DXGI_ERROR_WAIT_TIMEOUT
}

fn acquire_mx(mx: &IDXGIKeyedMutex, key: u64, timeout_ms: u32) -> Result<(), LockErr> {
    let hr = raw_acquire(mx, key, timeout_ms);
    if hr.0 == 0 {
        return Ok(());
    }
    if is_timeout_hr(hr) {
        return Err(LockErr::Timeout);
    }
    Err(LockErr::Other(format!("AcquireSync HRESULT 0x{:08X}", hr.0 as u32)))
}

fn producer_lock<R>(
    ctx: &ID3D11DeviceContext,
    mx: &IDXGIKeyedMutex,
    timeout_ms: u32,
    f: impl FnOnce(&ID3D11DeviceContext) -> R,
) -> Result<R, LockErr> {
    acquire_mx(mx, 0, timeout_ms)?;
    let r = f(ctx);
    unsafe {
        ctx.Flush();
    }
    let hr = raw_release(mx, 1);
    if hr.0 != 0 {
        return Err(LockErr::Other(format!("producer ReleaseSync HRESULT 0x{:08X}", hr.0 as u32)));
    }
    Ok(r)
}

fn consumer_copy(
    gfx_dev_ctx: &ID3D11DeviceContext,
    opened: &ID3D11Texture2D,
    opened_mx: &IDXGIKeyedMutex,
    local: &ID3D11Texture2D,
    timeout_ms: u32,
) -> Result<(), LockErr> {
    acquire_mx(opened_mx, 1, timeout_ms)?;
    unsafe {
        gfx_dev_ctx.CopyResource(local, opened);
    }
    let hr = raw_release(opened_mx, 0);
    if hr.0 != 0 {
        return Err(LockErr::Other(format!("consumer ReleaseSync HRESULT 0x{:08X}", hr.0 as u32)));
    }
    Ok(())
}

fn readback(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
) -> Result<(u32, u32, Vec<u8>), String> {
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
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(e2s)?;
        let staging = staging.ok_or("CreateTexture2D(staging) 无返回")?;
        ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(e2s)?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(y * w * 4), w * 4);
        }
        ctx.Unmap(&staging, 0);
        Ok((desc.Width, desc.Height, out))
    }
}

/// BGRA → RGBA，保存 PNG。
fn save_png(path: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.chunks_exact(4) {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("PNG 缓冲尺寸不符")?;
    img.save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| format!("save {}: {e}", path.display()))
}

fn crop_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if x < 0 || y < 0 || w == 0 || h == 0 {
        return None;
    }
    let x = x as u32;
    let y = y as u32;
    if x + w > src_w || y + h > src_h {
        return None;
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        let s = (((y + row) * src_w + x) * 4) as usize;
        let d = (row * w * 4) as usize;
        out[d..d + (w * 4) as usize].copy_from_slice(&src[s..s + (w * 4) as usize]);
    }
    Some((w, h, out))
}

fn pixel_bgra(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

struct PresentedFrame {
    end_ms: f32,
    present_ms: f32,
    frame: Option<(u32, u32, Vec<u8>)>,
}

#[allow(clippy::too_many_arguments)]
fn render_and_present(
    gfx: &Gfx,
    bmp: &ID2D1Bitmap,
    dpi: f32,
    src_rect_px: (f32, f32, f32, f32),
    w_px: u32,
    h_px: u32,
    radius_dip: f32,
    capture_buffer: bool,
) -> Result<PresentedFrame, String> {
    let w_dip = w_px as f32 * 96.0 / dpi;
    let h_dip = h_px as f32 * 96.0 / dpi;
    gfx.begin().map_err(e2s)?;
    gfx.push_clip_round(
        D2D_RECT_F { left: 0.0, top: 0.0, right: w_dip, bottom: h_dip },
        radius_dip,
    )
    .map_err(e2s)?;
    let dst = D2D_RECT_F { left: 0.0, top: 0.0, right: w_dip, bottom: h_dip };
    let src = D2D_RECT_F {
        left: src_rect_px.0,
        top: src_rect_px.1,
        right: src_rect_px.0 + src_rect_px.2,
        bottom: src_rect_px.1 + src_rect_px.3,
    };
    unsafe {
        gfx.d2d.DrawBitmap(bmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, Some(&src), None);
    }
    gfx.pop_clip_round();
    // 自采样标记：只画在镜像窗口的 D2D 前景上。若 WGC 帧的镜像窗区域里出现品红，
    // 说明 WDA 没把自有窗排除出捕获（自采样/递归）。
    gfx.set_color(D2D1_COLOR_F { r: 1.0, g: 0.0, b: 1.0, a: 1.0 }).map_err(e2s)?;
    gfx.fill_round(D2D_RECT_F { left: 20.0, top: 20.0, right: 84.0, bottom: 84.0 }, 10.0)
        .map_err(e2s)?;
    gfx.set_color(D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }).map_err(e2s)?;
    gfx.fill_round(D2D_RECT_F { left: 32.0, top: 32.0, right: 72.0, bottom: 72.0 }, 6.0)
        .map_err(e2s)?;
    gfx.set_color(D2D1_COLOR_F { r: 1.0, g: 0.0, b: 1.0, a: 1.0 }).map_err(e2s)?;
    gfx.fill_round(D2D_RECT_F { left: 42.0, top: 42.0, right: 62.0, bottom: 62.0 }, 2.0)
        .map_err(e2s)?;
    let t0 = Instant::now();
    unsafe { gfx.d2d.EndDraw(None, None) }.map_err(e2s)?;
    let end_ms = t0.elapsed().as_secs_f32() * 1000.0;
    let frame = if capture_buffer {
        let bb: ID3D11Texture2D = unsafe { gfx.swap.GetBuffer(0) }.map_err(e2s)?;
        Some(readback(gfx.d3d11_device(), gfx.d3d11_context(), &bb)?)
    } else {
        None
    };
    let t1 = Instant::now();
    let _ = unsafe { gfx.swap.Present(1, DXGI_PRESENT(0)) };
    let present_ms = t1.elapsed().as_secs_f32() * 1000.0;
    Ok(PresentedFrame { end_ms, present_ms, frame })
}

// ───────────────────────────── 台架窗口（镜像窗 + 刺激窗） ─────────────────────────────

static STIMULUS_COLOR: AtomicU32 = AtomicU32::new(0x0000_FF00); // COLORREF 0x00BBGGRR：纯绿

fn colorref_of(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}

unsafe extern "system" fn stimulus_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let color = STIMULUS_COLOR.load(Ordering::Relaxed);
            let brush = CreateSolidBrush(COLORREF(color));
            FillRect(hdc, &rc, brush);
            let _ = DeleteObject(brush.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn set_stimulus(hwnd: HWND, r: u8, g: u8, b: u8) {
    STIMULUS_COLOR.store(colorref_of(r, g, b), Ordering::Relaxed);
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
    }
}

/// 用 GDI BitBlt 截主屏（BGRA，自上而下）。只作台架截图取证；可能同样看不到 WDA 排除的窗。
fn gdi_screenshot(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    if w <= 0 || h <= 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen));
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits = std::ptr::null_mut::<c_void>();
        let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let out = match dib {
            Ok(dib) => {
                let old = SelectObject(dc, dib.into());
                let ok = BitBlt(dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY).is_ok();
                SelectObject(dc, old);
                if ok && !bits.is_null() {
                    Some(std::slice::from_raw_parts(bits as *const u8, w as usize * h as usize * 4).to_vec())
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        if let Ok(dib) = dib {
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(dc);
        let _ = ReleaseDC(None, screen);
        out
    }
}

struct WindowGuard {
    hwnd: HWND,
    hinst: HMODULE,
    class: PCWSTR,
}

impl WindowGuard {
    fn destroy(self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(self.class, Some(HINSTANCE(self.hinst.0)));
        }
    }
}

unsafe extern "system" fn panel_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn register_class(hinst: HMODULE, class: PCWSTR, wndproc: WNDPROC) -> Result<(), String> {
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: wndproc,
            hInstance: hinst.into(),
            lpszClassName: class,
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        Ok(())
    }
}

// ───────────────────────────── 报告结构 ─────────────────────────────

#[derive(Default, Clone, Debug)]
struct Phase {
    name: String,
    wall_s: f64,
    cpu_ms: f64,
    cpu_pct_single_core: f64,
    frames_arrived: u64,
    frames_dirty: u64,
    frames_empty: u64,
    frames_unknown: u64,
    frames_published: u64,
    frames_rendered: u64,
    producer_timeouts: u64,
    consumer_timeouts: u64,
    arrival_fps: f64,
    arrival_interval_ms: Stat,
    latency_ms: Stat,
    consumer_copy_us: Stat,
    d2d_end_ms: Stat,
    present_ms: Stat,
}

#[derive(Clone, Debug)]
struct Check {
    name: &'static str,
    pass: bool,
    critical: bool,
    detail: String,
}

impl Check {
    fn new(name: &'static str, pass: bool, critical: bool, detail: impl Into<String>) -> Self {
        Self { name, pass, critical, detail: detail.into() }
    }
}

#[derive(Clone, Debug)]
struct SelfCapture {
    excluded: bool,
    mirror_rect_in_capture: (i32, i32, i32, i32),
    green_fraction: f64,
    magenta_pixels: u64,
    whole_frame_magenta_pixels: u64,
    center_rgb: (u8, u8, u8),
    sampled_pixels: u64,
}

#[derive(Clone, Debug)]
struct ColorSample {
    expected_rgb: (u8, u8, u8),
    sampled_rgb: (u8, u8, u8),
    matched: bool,
}

#[derive(Default, Clone, Debug)]
struct MutexTest {
    timeout_ms: u32,
    elapsed_ms: f64,
    timed_out: bool,
    recovered: bool,
    detail: String,
}

#[derive(Default, Clone, Debug)]
struct Env {
    os: String,
    os_build: String,
    os_arch: String,
    remote_session: bool,
    logical_cores: usize,
    monitor_count: usize,
    primary_monitor: String,
    monitor_rect: String,
    monitor_dpi: u32,
    window_size_px: String,
    window_dpi: f32,
    window_rect: String,
    central_adapter: String,
    central_luid: String,
    gfx_adapter: String,
    gfx_luid: String,
    same_luid: bool,
    wda_affinity: String,
    wgc_item_size: String,
    wgc_display_name: String,
    wgc_cursor_capture_enabled: String,
    wgc_border_required: String,
    wgc_set_cursor_result: String,
    wgc_set_border_result: String,
    wgc_dirty_region_mode: String,
    wgc_min_update_interval: String,
}

#[derive(Default, Clone, Debug)]
struct Report {
    unix_time: u64,
    args: String,
    env: Env,
    checks: Vec<Check>,
    phases: Vec<Phase>,
    self_capture: Option<SelfCapture>,
    color_samples: Vec<ColorSample>,
    mutex_test: Option<MutexTest>,
    gpu_usage_mb_after_alloc: (Option<u64>, Option<u64>),
    gpu_usage_mb_end: (Option<u64>, Option<u64>),
    handle_count_end: u32,
    errors: Vec<String>,
    notes: Vec<String>,
    artifacts: Vec<String>,
    go: bool,
}

impl Report {
    fn critical_failures(&self) -> Vec<&Check> {
        self.checks.iter().filter(|c| c.critical && !c.pass).collect()
    }
}

fn jstr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn stat_json(s: &Stat) -> String {
    format!(
        "{{\"n\":{},\"avg\":{:.4},\"p50\":{:.4},\"p95\":{:.4},\"min\":{:.4},\"max\":{:.4}}}",
        s.n, s.avg, s.p50, s.p95, s.min, s.max
    )
}

fn write_report(out_dir: &Path, r: &Report) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    // ── JSON ──
    let mut j = String::new();
    j.push_str("{\n");
    j.push_str(&format!("  \"unix_time\": {},\n", r.unix_time));
    j.push_str(&format!("  \"args\": {},\n", jstr(&r.args)));
    j.push_str(&format!("  \"go\": {},\n", r.go));
    j.push_str("  \"env\": {\n");
    let e = &r.env;
    let mut env_fields: Vec<(&str, String)> = vec![
        ("os", jstr(&e.os)),
        ("os_build", jstr(&e.os_build)),
        ("os_arch", jstr(&e.os_arch)),
        ("remote_session", e.remote_session.to_string()),
        ("logical_cores", e.logical_cores.to_string()),
        ("monitor_count", e.monitor_count.to_string()),
        ("primary_monitor", jstr(&e.primary_monitor)),
        ("monitor_rect", jstr(&e.monitor_rect)),
        ("monitor_dpi", e.monitor_dpi.to_string()),
        ("window_size_px", jstr(&e.window_size_px)),
        ("window_dpi", format!("{:.2}", e.window_dpi)),
        ("window_rect", jstr(&e.window_rect)),
        ("central_adapter", jstr(&e.central_adapter)),
        ("central_luid", jstr(&e.central_luid)),
        ("gfx_adapter", jstr(&e.gfx_adapter)),
        ("gfx_luid", jstr(&e.gfx_luid)),
        ("same_luid", e.same_luid.to_string()),
        ("wda_affinity", jstr(&e.wda_affinity)),
        ("wgc_item_size", jstr(&e.wgc_item_size)),
        ("wgc_display_name", jstr(&e.wgc_display_name)),
        ("wgc_cursor_capture_enabled", jstr(&e.wgc_cursor_capture_enabled)),
        ("wgc_border_required", jstr(&e.wgc_border_required)),
        ("wgc_set_cursor_result", jstr(&e.wgc_set_cursor_result)),
        ("wgc_set_border_result", jstr(&e.wgc_set_border_result)),
        ("wgc_dirty_region_mode", jstr(&e.wgc_dirty_region_mode)),
        ("wgc_min_update_interval", jstr(&e.wgc_min_update_interval)),
    ];
    let n = env_fields.len();
    for (i, (k, v)) in env_fields.drain(..).enumerate() {
        j.push_str(&format!("    {}: {}{}\n", jstr(k), v, if i + 1 < n { "," } else { "" }));
    }
    j.push_str("  },\n");
    j.push_str(&format!(
        "  \"gpu_usage_mb\": {{\"after_alloc\": [{}, {}], \"end\": [{}, {}]}},\n",
        r.gpu_usage_mb_after_alloc.0.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
        r.gpu_usage_mb_after_alloc.1.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
        r.gpu_usage_mb_end.0.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
        r.gpu_usage_mb_end.1.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
    ));
    j.push_str(&format!("  \"handle_count_end\": {},\n", r.handle_count_end));
    j.push_str("  \"checks\": [\n");
    for (i, c) in r.checks.iter().enumerate() {
        j.push_str(&format!(
            "    {{\"name\": {}, \"pass\": {}, \"critical\": {}, \"detail\": {}}}{}\n",
            jstr(c.name),
            c.pass,
            c.critical,
            jstr(&c.detail),
            if i + 1 < r.checks.len() { "," } else { "" }
        ));
    }
    j.push_str("  ],\n");
    j.push_str("  \"phases\": [\n");
    for (i, p) in r.phases.iter().enumerate() {
        j.push_str(&format!(
            "    {{\"name\": {}, \"wall_s\": {:.3}, \"cpu_ms\": {:.2}, \"cpu_pct_single_core\": {:.3}, \"frames_arrived\": {}, \"frames_dirty\": {}, \"frames_empty\": {}, \"frames_unknown\": {}, \"frames_published\": {}, \"frames_rendered\": {}, \"producer_timeouts\": {}, \"consumer_timeouts\": {}, \"arrival_fps\": {:.2}, \"arrival_interval_ms\": {}, \"latency_ms\": {}, \"consumer_copy_us\": {}, \"d2d_end_ms\": {}, \"present_ms\": {}}}{}\n",
            jstr(&p.name), p.wall_s, p.cpu_ms, p.cpu_pct_single_core, p.frames_arrived, p.frames_dirty, p.frames_empty, p.frames_unknown, p.frames_published, p.frames_rendered,
            p.producer_timeouts, p.consumer_timeouts, p.arrival_fps,
            stat_json(&p.arrival_interval_ms), stat_json(&p.latency_ms), stat_json(&p.consumer_copy_us),
            stat_json(&p.d2d_end_ms), stat_json(&p.present_ms),
            if i + 1 < r.phases.len() { "," } else { "" }
        ));
    }
    j.push_str("  ],\n");
    if let Some(s) = &r.self_capture {
        j.push_str(&format!(
            "  \"self_capture\": {{\"excluded\": {}, \"mirror_rect_in_capture\": [{}, {}, {}, {}], \"green_fraction\": {:.5}, \"magenta_pixels\": {}, \"whole_frame_magenta_pixels\": {}, \"center_rgb\": [{}, {}, {}], \"sampled_pixels\": {}}},\n",
            s.excluded, s.mirror_rect_in_capture.0, s.mirror_rect_in_capture.1, s.mirror_rect_in_capture.2, s.mirror_rect_in_capture.3,
            s.green_fraction, s.magenta_pixels, s.whole_frame_magenta_pixels, s.center_rgb.0, s.center_rgb.1, s.center_rgb.2, s.sampled_pixels
        ));
    }
    if let Some(m) = &r.mutex_test {
        j.push_str(&format!(
            "  \"mutex_test\": {{\"timeout_ms\": {}, \"elapsed_ms\": {:.3}, \"timed_out\": {}, \"recovered\": {}, \"detail\": {}}},\n",
            m.timeout_ms, m.elapsed_ms, m.timed_out, m.recovered, jstr(&m.detail)
        ));
    }
    j.push_str("  \"color_samples\": [\n");
    for (i, c) in r.color_samples.iter().enumerate() {
        j.push_str(&format!(
            "    {{\"expected_rgb\": [{}, {}, {}], \"sampled_rgb\": [{}, {}, {}], \"matched\": {}}}{}\n",
            c.expected_rgb.0, c.expected_rgb.1, c.expected_rgb.2,
            c.sampled_rgb.0, c.sampled_rgb.1, c.sampled_rgb.2,
            c.matched,
            if i + 1 < r.color_samples.len() { "," } else { "" }
        ));
    }
    j.push_str("  ],\n");
    j.push_str("  \"errors\": [");
    for (i, e) in r.errors.iter().enumerate() {
        j.push_str(&format!("{}{}", if i > 0 { ", " } else { "" }, jstr(e)));
    }
    j.push_str("],\n");
    j.push_str("  \"notes\": [");
    for (i, n) in r.notes.iter().enumerate() {
        j.push_str(&format!("{}{}", if i > 0 { ", " } else { "" }, jstr(n)));
    }
    j.push_str("],\n");
    j.push_str("  \"artifacts\": [");
    for (i, a) in r.artifacts.iter().enumerate() {
        j.push_str(&format!("{}{}", if i > 0 { ", " } else { "" }, jstr(a)));
    }
    j.push_str("]\n}\n");
    std::fs::write(out_dir.join("report.json"), &j).map_err(|e| format!("write report.json: {e}"))?;

    // ── Markdown ──
    let mut md = String::new();
    md.push_str("# Gate 0 捕获 / 共享纹理台架报告\n\n");
    md.push_str("> 由 `liquid-bench gate0` 自动生成；台架源码 `native/minicard-bin/src/bin/liquid_bench.rs`（仅 `dev-hooks`）。\n");
    md.push_str(&format!("> 结论：**{}**（critical 检查 {} 项，失败 {} 项）\n\n", if r.go { "GO" } else { "NO-GO" }, r.checks.iter().filter(|c| c.critical).count(), r.critical_failures().len()));
    md.push_str("## 环境\n\n| 项 | 值 |\n|---|---|\n");
    let e = &r.env;
    for (k, v) in [
        ("OS", format!("{} / build {}", e.os, e.os_build)),
        ("架构", e.os_arch.clone()),
        ("远程会话", e.remote_session.to_string()),
        ("逻辑核数", e.logical_cores.to_string()),
        ("显示器", format!("{} 个；主屏 {} {} @ {} DPI", e.monitor_count, e.primary_monitor, e.monitor_rect, e.monitor_dpi)),
        ("台架窗", format!("{} px @ {} DPI，屏幕位置 {}", e.window_size_px, e.window_dpi, e.window_rect)),
        ("中央设备", format!("{}（LUID {}）", e.central_adapter, e.central_luid)),
        ("Gfx 设备", format!("{}（LUID {}），同 LUID = {}", e.gfx_adapter, e.gfx_luid, e.same_luid)),
        ("窗口显示亲和性", e.wda_affinity.clone()),
        ("WGC item", format!("{} {}；display={}", e.wgc_item_size, e.wgc_border_required, e.wgc_display_name)),
        ("WGC dirty region mode", e.wgc_dirty_region_mode.clone()),
        ("WGC min update interval", e.wgc_min_update_interval.clone()),
    ] {
        md.push_str(&format!("| {k} | {v} |\n"));
    }
    md.push_str("\n## 检查项\n\n| 检查 | 级别 | 结果 | 细节 |\n|---|---|---|---|\n");
    for c in &r.checks {
        md.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            c.name,
            if c.critical { "关键" } else { "观察" },
            if c.pass { "PASS" } else { "FAIL" },
            c.detail.replace('|', "\\|")
        ));
    }
    md.push_str("\n## 阶段统计\n\n");
    for p in &r.phases {
        md.push_str(&format!(
            "### {}\n\n- 墙钟 {:.3}s，进程 CPU {:.2}ms（单逻辑核 {:.3}%），到达 {} 帧（脏 {} / 空 {} / 未知 {}）/ 发布 {} 帧 / 呈现 {} 帧，到达 {:.1} fps\n- 到达间隔 ms：avg {:.4} / p50 {:.4} / p95 {:.4} / max {:.4}\n- 帧时间戳→Present 延迟 ms：avg {:.3} / p50 {:.3} / p95 {:.3} / max {:.3}（n={}）\n- 消费端拷贝 µs：avg {:.1} / p95 {:.1} / max {:.1}；D2D EndDraw ms：avg {:.3} / p95 {:.3}；Present 调用 ms：avg {:.3} / p95 {:.3}\n- keyed mutex 超时：生产者 {} / 消费者 {}\n\n",
            p.name, p.wall_s, p.cpu_ms, p.cpu_pct_single_core, p.frames_arrived, p.frames_dirty, p.frames_empty, p.frames_unknown, p.frames_published, p.frames_rendered, p.arrival_fps,
            p.arrival_interval_ms.avg, p.arrival_interval_ms.p50, p.arrival_interval_ms.p95, p.arrival_interval_ms.max,
            p.latency_ms.avg, p.latency_ms.p50, p.latency_ms.p95, p.latency_ms.max, p.latency_ms.n,
            p.consumer_copy_us.avg, p.consumer_copy_us.p95, p.consumer_copy_us.max,
            p.d2d_end_ms.avg, p.d2d_end_ms.p95, p.present_ms.avg, p.present_ms.p95,
            p.producer_timeouts, p.consumer_timeouts
        ));
    }
    if let Some(s) = &r.self_capture {
        md.push_str("## 自采样检测\n\n");
        md.push_str(&format!(
            "- WDA 排除：{}\n- 捕获帧内镜像窗区域：({}, {}, {}×{})\n- 该区域纯绿占比：{:.4}%，品红像素：{}（全帧品红 {}）\n- 区域中心 RGB：({}, {}, {})\n\n",
            s.excluded, s.mirror_rect_in_capture.0, s.mirror_rect_in_capture.1, s.mirror_rect_in_capture.2, s.mirror_rect_in_capture.3,
            s.green_fraction * 100.0, s.magenta_pixels, s.whole_frame_magenta_pixels, s.center_rgb.0, s.center_rgb.1, s.center_rgb.2
        ));
    }
    if let Some(m) = &r.mutex_test {
        md.push_str(&format!(
            "## keyed mutex 超时测试\n\n- 持有者持锁时，另一设备 AcquireSync({}ms) 耗时 {:.2}ms，超时={}，随后恢复={}；{}\n\n",
            m.timeout_ms, m.elapsed_ms, m.timed_out, m.recovered, m.detail
        ));
    }
    if !r.color_samples.is_empty() {
        md.push_str("## 动态背景色采样（镜像窗区域中心像素 vs 刺激窗颜色）\n\n| 期望 RGB | 捕获采样 RGB | 匹配 |\n|---|---|---|\n");
        for c in &r.color_samples {
            md.push_str(&format!(
                "| ({}, {}, {}) | ({}, {}, {}) | {} |\n",
                c.expected_rgb.0, c.expected_rgb.1, c.expected_rgb.2,
                c.sampled_rgb.0, c.sampled_rgb.1, c.sampled_rgb.2,
                if c.matched { "PASS" } else { "FAIL" }
            ));
        }
        md.push('\n');
    }
    md.push_str(&format!(
        "## 资源\n\n- 分配后 GPU local usage（中央 / Gfx）：{:?} MB / {:?} MB\n- 结束前 GPU local usage（中央 / Gfx）：{:?} MB / {:?} MB\n- 进程句柄数（结束）：{}\n\n",
        r.gpu_usage_mb_after_alloc.0, r.gpu_usage_mb_after_alloc.1, r.gpu_usage_mb_end.0, r.gpu_usage_mb_end.1, r.handle_count_end
    ));
    if !r.notes.is_empty() {
        md.push_str("## 备注与未覆盖范围\n\n");
        for n in &r.notes {
            md.push_str(&format!("- {n}\n"));
        }
        md.push('\n');
    }
    if !r.errors.is_empty() {
        md.push_str("## 运行期错误\n\n");
        for e in &r.errors {
            md.push_str(&format!("- {e}\n"));
        }
        md.push('\n');
    }
    if !r.artifacts.is_empty() {
        md.push_str("## 产物\n\n");
        for a in &r.artifacts {
            md.push_str(&format!("- {a}\n"));
        }
        md.push('\n');
    }
    std::fs::write(out_dir.join("report.md"), &md).map_err(|e| format!("write report.md: {e}"))?;
    Ok(())
}

// ───────────────────────────── 主流程 ─────────────────────────────

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 事件驱动泵：阻塞在 `MsgWaitForMultipleObjects`（队列有消息或超时即醒），
/// 采集线程发布新帧后 PostMessage(WM_APP_FRAME) 唤醒，不再 1ms 空转。
fn pump(dur: Duration, max_wait_ms: u32, mut tick: impl FnMut()) {
    let end = Instant::now() + dur;
    loop {
        pump_messages();
        tick();
        let now = Instant::now();
        if now >= end {
            break;
        }
        let remain_ms = (end - now).as_millis().min(u128::from(u32::MAX)) as u32;
        let wait_ms = remain_ms.min(max_wait_ms.max(1));
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
        }
    }
}

struct Running<'a> {
    gfx: &'a Gfx,
    dpi: f32,
    w_px: u32,
    h_px: u32,
    bmp: ID2D1Bitmap,
    shared: Arc<Shared>,
    freq: i64,
    // 源区域（捕获 / 中央纹理坐标）：镜像窗口在显示器内的矩形
    src_rect: (f32, f32, f32, f32),
}

impl Running<'_> {
    fn present(&self, capture_buffer: bool, phase: &'static str, ts_100ns: i64, copy_us: f64) -> Result<PresentedFrame, String> {
        let pf = render_and_present(
            self.gfx,
            &self.bmp,
            self.dpi,
            self.src_rect,
            self.w_px,
            self.h_px,
            ARGS_RADIUS.with(|r| r.get()),
            capture_buffer,
        )?;
        if let Ok(mut ev) = self.shared.presented.lock() {
            // 延迟由调用方按此刻 QPC 算；这里先记下呈现时刻
            let _ = ev.push(Presented {
                phase,
                ts_100ns,
                latency_ms: 0.0, // 由 present_with_ts 填；占位防错
                copy_us,
                d2d_end_ms: pf.end_ms as f64,
                present_ms: pf.present_ms as f64,
            });
            // 覆写最后一条延迟
            let now_100ns = qpc_to_100ns(qpc_now(), self.freq);
            if ts_100ns > 0 {
                if let Some(last) = ev.last_mut() {
                    last.latency_ms = (now_100ns - ts_100ns) as f64 / 10_000.0;
                }
            }
        }
        Ok(pf)
    }
}

thread_local! {
    static ARGS_RADIUS: std::cell::Cell<f32> = const { std::cell::Cell::new(24.0) };
}

fn run(args: Args) -> Result<Report, String> {
    let t_start = Instant::now();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    ARGS_RADIUS.with(|r| r.set(args.radius));
    // 1ms 定时器粒度：keyed mutex 等待与节拍循环不被 15.6ms 系统节拍拖粗。
    unsafe {
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }

    let freq = qpc_freq();
    let unix_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut report = Report {
        unix_time,
        args: format!(
            "size={}x{} radius={} static={}s anim={}s linger={}s skip_wgc={} no_exclude={}",
            args.size.0, args.size.1, args.radius, args.static_secs, args.anim_secs, args.linger_secs, args.skip_wgc, args.no_exclude
        ),
        ..Default::default()
    };

    let ov = os_version_rtl();
    let monitors = enum_monitors();
    if monitors.is_empty() {
        return Err("EnumDisplayMonitors 没有返回显示器".into());
    }
    let primary = monitors.iter().find(|m| m.primary).cloned().unwrap_or_else(|| MonitorInfo {
        hmon: unsafe { MonitorFromPoint(windows::Win32::Foundation::POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) },
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
        dpi: 96,
        device: r"\\.\DISPLAY1".into(),
        primary: true,
    });
    let remote_session = unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 };
    let logical_cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let env = &mut report.env;
    env.os = format!(
        "{} {}",
        reg_value("ProductName").unwrap_or_else(|| "Windows".into()),
        reg_value("DisplayVersion").unwrap_or_default()
    )
    .trim()
    .to_string();
    env.os_build = format!(
        "{}.{}.{:05} (UBR {})",
        ov.major,
        ov.minor,
        ov.build,
        reg_value("UBR").unwrap_or_else(|| "?".into())
    );
    env.os_arch = std::env::consts::ARCH.to_string();
    env.remote_session = remote_session;
    env.logical_cores = logical_cores;
    env.monitor_count = monitors.len();
    env.primary_monitor = format!("{} {:?}", primary.device, primary.hmon);
    env.monitor_rect = format!("({},{}) {}x{}", primary.x, primary.y, primary.w, primary.h);
    env.monitor_dpi = primary.dpi;
    report.notes.push(format!(
        "本机显示器数={}；双屏/混合 DPI 行为本机不可验，留待支持机器补测。",
        monitors.len()
    ));
    report.notes.push("锁屏/安全桌面/受保护内容（DRM 视频）/显卡驱动 TDR 重置：需要人机介入，本次 Gate 0 运行未主动触发，按方案属 Gate 3 回退路径验证项。".into());
    if remote_session {
        report.notes.push("当前为远程桌面会话：性能/捕获结果不能当作硬件结论。".into());
    }

    // ── 中央 D3D11 设备 ──
    let (central_device, central_ctx): (ID3D11Device, ID3D11DeviceContext) = unsafe {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let mut d = None;
        let mut c = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )
        .map_err(|e| format!("中央 D3D11CreateDevice 失败: {}", e2s(e)))?;
        (d.ok_or("中央 D3D11 设备为空")?, c.ok_or("中央 D3D11 上下文为空")?)
    };
    let central_adapter = adapter_info(&central_device).ok_or("读不到中央设备适配器信息")?;

    // ── 窗口 ──
    let hinst = unsafe { GetModuleHandleW(None) }.map_err(e2s)?;
    let panel_class = w!("MiniCardLiquidBenchPanel");
    let stim_class = w!("MiniCardLiquidBenchStimulus");
    register_class(hinst, panel_class, Some(panel_wndproc))?;
    register_class(hinst, stim_class, Some(stimulus_wndproc))?;

    let w_px = args.size.0.max(64);
    let h_px = args.size.1.max(64);
    let mx = primary.x + (primary.w - w_px as i32) / 2;
    let my = primary.y + (primary.h - h_px as i32) / 2;
    let pad = 48i32;
    let sx = (mx - pad).max(primary.x);
    let sy = (my - pad).max(primary.y);
    let sw = (w_px as i32 + (mx - sx) + pad).min(primary.x + primary.w - sx);
    let sh = (h_px as i32 + (my - sy) + pad).min(primary.y + primary.h - sy);

    let stim_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            stim_class,
            w!("MiniCard Liquid Bench Stimulus"),
            WS_POPUP | WS_VISIBLE,
            sx,
            sy,
            sw,
            sh,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| format!("创建刺激窗失败: {}", e2s(e)))?;
    set_stimulus(stim_hwnd, 0, 255, 0);
    let stim_guard = WindowGuard { hwnd: stim_hwnd, hinst, class: stim_class };

    let mirror_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            panel_class,
            w!("MiniCard Liquid Gate0 Bench"),
            WS_POPUP | WS_VISIBLE,
            mx,
            my,
            w_px as i32,
            h_px as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| format!("创建镜像窗失败: {}", e2s(e)))?;
    let mirror_guard = WindowGuard { hwnd: mirror_hwnd, hinst, class: panel_class };
    unsafe {
        let _ = SetWindowPos(
            mirror_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(mirror_hwnd, SW_SHOWNOACTIVATE);
    }

    // WDA：在开始任何捕获之前排除自有窗（--no-exclude 是反例正对照，不进产品口径）。
    let mut wda_text = "not-set (--no-exclude)".to_string();
    if !args.no_exclude {
        unsafe {
            match SetWindowDisplayAffinity(mirror_hwnd, WDA_EXCLUDEFROMCAPTURE) {
                Ok(()) => {
                    let mut aff = 0u32;
                    let _ = GetWindowDisplayAffinity(mirror_hwnd, &mut aff);
                    wda_text = format!("0x{:X}", aff);
                }
                Err(e) => {
                    wda_text = format!("SetWindowDisplayAffinity failed: {}", e2s(e));
                    report.errors.push(wda_text.clone());
                }
            }
        }
    }
    report.env.wda_affinity = wda_text.clone();

    let dpi = {
        let d = unsafe { GetDpiForWindow(mirror_hwnd) };
        if d == 0 { primary.dpi as f32 } else { d as f32 }
    };
    let mut win_rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(mirror_hwnd, &mut win_rect);
    }
    report.env.window_size_px = format!("{}x{}", w_px, h_px);
    report.env.window_dpi = dpi;
    report.env.window_rect = format!(
        "({},{}) {}x{}",
        win_rect.left,
        win_rect.top,
        win_rect.right - win_rect.left,
        win_rect.bottom - win_rect.top
    );

    // 镜像窗口在显示器坐标系里的像素矩形 → 捕获/中央纹理源区域
    let src_x = (win_rect.left - primary.x) as f32;
    let src_y = (win_rect.top - primary.y) as f32;
    let src_w = (win_rect.right - win_rect.left) as f32;
    let src_h = (win_rect.bottom - win_rect.top) as f32;
    let cap_w = primary.w.max(1) as u32;
    let cap_h = primary.h.max(1) as u32;

    // ── Gfx（真实 WUC / D2D / swapchain 路径）──
    let gfx = Gfx::new_scaled_mode(
        mirror_hwnd,
        w_px,
        h_px,
        dpi,
        args.radius,
        1,
        BackdropMode::Darken,
    )
    .map_err(|e| format!("Gfx 创建失败: {}", e2s(e)))?;
    report.env.window_dpi = gfx.dpi;
    report.env.gfx_adapter = adapter_info(gfx.d3d11_device())
        .map(|a| a.description)
        .unwrap_or_else(|| "unknown".into());
    report.env.gfx_luid = adapter_info(gfx.d3d11_device())
        .map(|a| a.luid_text())
        .unwrap_or_else(|| "unknown".into());
    report.env.central_adapter = central_adapter.description.clone();
    report.env.central_luid = central_adapter.luid_text();
    let same_luid = adapter_info(gfx.d3d11_device())
        .map(|a| a.same_luid(&central_adapter))
        .unwrap_or(false);
    report.env.same_luid = same_luid;
    report.checks.push(Check::new(
        "same_adapter_luid",
        same_luid,
        true,
        format!(
            "中央 {} [{}] vs Gfx {} [{}]",
            report.env.central_adapter,
            report.env.central_luid,
            report.env.gfx_adapter,
            report.env.gfx_luid
        ),
    ));

    // ── 共享纹理（NT handle + keyed mutex），尺寸 = 显示器捕获尺寸 ──
    let tex_desc = D3D11_TEXTURE2D_DESC {
        Width: cap_w,
        Height: cap_h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0
            | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0) as u32,
    };
    let mut shared_tex_opt: Option<ID3D11Texture2D> = None;
    unsafe {
        central_device
            .CreateTexture2D(&tex_desc, None, Some(&mut shared_tex_opt))
            .map_err(|e| format!("创建共享纹理失败: {}", e2s(e)))?;
    }
    let shared_tex = shared_tex_opt.ok_or("CreateTexture2D 共享纹理无返回")?;
    let shared_mx: IDXGIKeyedMutex = shared_tex.cast().map_err(e2s)?;
    let res1: IDXGIResource1 = shared_tex.cast().map_err(e2s)?;
    let nt_handle: HANDLE = unsafe {
        res1.CreateSharedHandle(
            None,
            DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
            PCWSTR::null(),
        )
    }
    .map_err(|e| format!("CreateSharedHandle 失败: {}", e2s(e)))?;
    let gfx_dev: &ID3D11Device = gfx.d3d11_device();
    let gfx_dev1: ID3D11Device1 = gfx_dev.cast().map_err(e2s)?;
    let opened_res = unsafe { gfx_dev1.OpenSharedResource1::<ID3D11Texture2D>(nt_handle) };
    let opened_shared = match &opened_res {
        Ok(t) => t.clone(),
        Err(e) => {
            report.checks.push(Check::new(
                "shared_texture_nt_handle_opened",
                false,
                true,
                format!("Gfx 设备 OpenSharedResource1 失败: {}", e2s(e.clone())),
            ));
            return Err(format!("OpenSharedResource1 失败: {}", e2s(e.clone())));
        }
    };
    report.checks.push(Check::new(
        "shared_texture_nt_handle_opened",
        true,
        true,
        format!("NT handle {:?} → Gfx 设备打开成功（{}x{} BGRA8）", nt_handle.0, cap_w, cap_h),
    ));
    let opened_mx: IDXGIKeyedMutex = opened_shared.cast().map_err(e2s)?;

    // Gfx 自己的本地纹理（同尺寸，供 D2D 位图直接采样）
    let local_desc = D3D11_TEXTURE2D_DESC {
        Width: cap_w,
        Height: cap_h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut local_opt: Option<ID3D11Texture2D> = None;
    unsafe {
        gfx_dev
            .CreateTexture2D(&local_desc, None, Some(&mut local_opt))
            .map_err(|e| format!("Gfx 设备创建本地纹理失败: {}", e2s(e)))?;
    }
    let local_tex = local_opt.ok_or("Gfx CreateTexture2D 无返回")?;
    let local_surface: IDXGISurface = local_tex.cast().map_err(e2s)?;
    let d2d_bitmap: ID2D1Bitmap1 = unsafe {
        gfx.d2d
            .CreateBitmapFromDxgiSurface(
                &local_surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: Default::default(),
                }),
            )
    }
    .map_err(|e| format!("D2D CreateBitmapFromDxgiSurface 失败: {}", e2s(e)))?;
    let bmp: ID2D1Bitmap = d2d_bitmap.cast().map_err(e2s)?;

    report.gpu_usage_mb_after_alloc = (
        gpu_local_usage_mb(&central_device),
        gpu_local_usage_mb(gfx_dev),
    );

    let shared = Arc::new(Shared::default());
    shared.dirty_report_only.store(args.dirty_report_only, Ordering::Relaxed);
    let running = Running {
        gfx: &gfx,
        dpi,
        w_px,
        h_px,
        bmp,
        shared: shared.clone(),
        freq,
        src_rect: (src_x, src_y, src_w, src_h),
    };
    let gradient = GradientRenderer::new(&central_device, &central_ctx, &shared_tex, cap_w, cap_h)?;

    // ── 阶段 A：generated 纯色 + 跨设备读写校验 ──
    let solid_mark = begin_phase(&shared);
    let solid = [0.25f32, 0.5, 0.75, 1.0];
    let solid_expected_bgr = [191u8, 128, 64, 255];
    let solid_ok = producer_lock(&central_ctx, &shared_mx, 50, |ctx| {
        gradient.clear(ctx, solid);
    });
    let mut generated_solid_ok = false;
    let mut generated_solid_detail = String::new();
    match solid_ok {
        Ok(()) => {
            let mut copied = false;
            for _ in 0..50 {
                match consumer_copy(gfx.d3d11_context(), &opened_shared, &opened_mx, &local_tex, 20) {
                    Ok(()) => {
                        copied = true;
                        break;
                    }
                    Err(LockErr::Timeout) => std::thread::sleep(Duration::from_millis(2)),
                    Err(LockErr::Other(e)) => {
                        generated_solid_detail = format!("consumer copy error: {e}");
                        break;
                    }
                }
            }
            if copied {
                // 再拿一次生产者锁回读中央共享纹理，对比 Gfx 本地纹理（跨设备逐字节）
                let central_rb = producer_lock(&central_ctx, &shared_mx, 100, |ctx| {
                    readback(&central_device, ctx, &shared_tex)
                })
                .map_err(|e| format!("生产者锁错误: {e:?}"))
                .and_then(|r| r);
                let local_rb = readback(gfx.d3d11_device(), gfx.d3d11_context(), &local_tex);
                match (central_rb, local_rb) {
                    (Ok(central_copy), Ok(local_copy)) => {
                        let same = central_copy.0 == local_copy.0
                            && central_copy.1 == local_copy.1
                            && central_copy.2 == local_copy.2;
                        let center = pixel_bgra(&local_copy.2, local_copy.0, local_copy.0 / 2, local_copy.1 / 2);
                        report.checks.push(Check::new(
                            "cross_device_copy_exact",
                            same,
                            true,
                            format!(
                                "中央回读 {}x{} vs Gfx 本地 {}x{}：逐字节一致={}；中心 BGRA={:?}",
                                central_copy.0, central_copy.1, local_copy.0, local_copy.1, same, center
                            ),
                        ));
                        // 呈现该纯色帧（同时捕获交换链 back buffer 验证 D2D 输出）
                        let pf = running.present(true, "generated_solid", 0, 0.0)?;
                        if let Some((pw, ph, frame)) = &pf.frame {
                            let c = pixel_bgra(frame, *pw, *pw / 2, *ph / 2);
                            let m = pixel_bgra(frame, *pw, (52.0 * dpi / 96.0) as u32, (52.0 * dpi / 96.0) as u32);
                            let center_ok = (0..4).all(|i| (c[i] as i32 - solid_expected_bgr[i] as i32).abs() <= 1);
                            let marker_ok = m[2] > 200 && m[0] > 200 && m[1] < 60;
                            generated_solid_ok = same && center_ok && marker_ok;
                            generated_solid_detail = format!(
                                "presented backbuffer {}x{}：中心 BGRA={:?}（期望 {:?}），标记点 BGRA={:?}（期望品红）",
                                pw, ph, c, solid_expected_bgr, m
                            );
                            if let Some((out_w, out_h, out_buf)) = pf.frame.as_ref() {
                                let _ = save_png(&args.out.join("generated_solid_presented.png"), *out_w, *out_h, out_buf);
                            }
                        } else {
                            generated_solid_detail = "未能读回 back buffer".into();
                        }
                    }
                    (c, l) => {
                        generated_solid_detail = format!("回读失败 central={:?} local={:?}", c.err(), l.err());
                    }
                }
            }
        }
        Err(LockErr::Timeout) => generated_solid_detail = "生产者获取 keyed mutex 超时".into(),
        Err(LockErr::Other(e)) => generated_solid_detail = format!("生产者锁错误: {e}"),
    }
    if !generated_solid_ok && generated_solid_detail.is_empty() {
        generated_solid_detail = "未完成跨设备纯色闭环".into();
    }
    report.checks.push(Check::new(
        "d2d_presented_solid_closed_loop",
        generated_solid_ok,
        true,
        generated_solid_detail,
    ));

    // ── keyed mutex 超时自检（有界等待、不阻塞、可恢复）──
    let mutex_test = {
        // 归一化 key 状态：先让消费者吃一次 key=1 → release(0)，使下一把 key=0 归生产者
        let norm = consumer_copy(gfx.d3d11_context(), &opened_shared, &opened_mx, &local_tex, 100);
        let mut mt = MutexTest { timeout_ms: 15, ..Default::default() };
        let held_hr = raw_acquire(&shared_mx, 0, 100);
        if held_hr.0 == 0 {
            let t = Instant::now();
            let hr = raw_acquire(&opened_mx, 1, mt.timeout_ms);
            mt.elapsed_ms = t.elapsed().as_secs_f64() * 1000.0;
            mt.timed_out = is_timeout_hr(hr);
            let rel_hr = raw_release(&shared_mx, 1);
            // 恢复：消费端现在应能拿到 key=1，再释放回 key=0
            let recovered = consumer_copy(gfx.d3d11_context(), &opened_shared, &opened_mx, &local_tex, 100).is_ok();
            mt.recovered = recovered;
            mt.detail = format!(
                "normalize={:?}；对端 AcquireSync(1,{}ms) 原始 HRESULT=0x{:08X}（耗时 {:.2}ms）；生产者 ReleaseSync(1)=0x{:08X}；恢复消费={}",
                norm.is_ok(), mt.timeout_ms, hr.0 as u32, mt.elapsed_ms, rel_hr.0 as u32, recovered
            );
        } else {
            mt.detail = format!("无法让生产者先持锁: HRESULT 0x{:08X}", held_hr.0 as u32);
        }
        let pass = mt.timed_out && mt.recovered && mt.elapsed_ms < (mt.timeout_ms as f64 + 80.0);
        report.checks.push(Check::new(
            "keyed_mutex_timeout_bounded",
            pass,
            true,
            format!("持锁时对端等待上限 {}ms，实测耗时 {:.2}ms（timed_out={}, recovered={}）", mt.timeout_ms, mt.elapsed_ms, mt.timed_out, mt.recovered),
        ));
        mt
    };
    report.mutex_test = Some(mutex_test);
    report.phases.push(end_phase("generated_solid", &shared, solid_mark));

    // ── 阶段 B：generated 径向渐变动画（中央像素着色器 → 共享纹理 → Gfx 呈现）──
    {
            let anim_mark = begin_phase(&shared);
        let t0 = Instant::now();
        let dur = Duration::from_secs_f32(0.8);
        let mut phase_frames = 0u64;
        let aspect_x = (cap_w as f32 / cap_h as f32).max(1.0);
        let aspect_y = 1.0f32;
        let mut next_frame = Instant::now();
        pump(dur, 4, || {
            // 60Hz 节拍：Present(1) 在合成交换链上不阻塞，不节流会把台架跑成几百 fps 的忙循环。
            let now = Instant::now();
            if now < next_frame {
                return;
            }
            next_frame = now + Duration::from_micros(16_667);
            let phase = (t0.elapsed().as_secs_f32() / 2.4) % 1.0;
            let params: [f32; 16] = [
                0.5 + 0.10 * (phase * std::f32::consts::TAU).cos(),
                0.48 + 0.08 * (phase * std::f32::consts::TAU * 1.3).sin(),
                0.62,
                phase,
                aspect_x,
                aspect_y,
                1.0,
                0.0,
                0.92,
                0.56,
                0.30,
                1.0,
                0.05,
                0.09,
                0.16,
                1.0,
            ];
            let produced = producer_lock(&central_ctx, &shared_mx, 4, |ctx| {
                let _ = gradient.render(ctx, &params);
            });
            match produced {
                Ok(()) => {}
                Err(LockErr::Timeout) => {
                    shared.producer_timeouts.fetch_add(1, Ordering::Relaxed);
                }
                Err(LockErr::Other(e)) => {
                    shared.producer_errors.fetch_add(1, Ordering::Relaxed);
                    shared.record_error(format!("generated producer: {e}"));
                }
            }
            let t = Instant::now();
            match consumer_copy(gfx.d3d11_context(), &opened_shared, &opened_mx, &local_tex, 4) {
                Ok(()) => {
                    let copy_us = t.elapsed().as_secs_f64() * 1e6;
                    if running.present(false, "generated_anim", 0, copy_us).is_ok() {
                        phase_frames += 1;
                    }
                }
                Err(LockErr::Timeout) => {
                    shared.consumer_timeouts.fetch_add(1, Ordering::Relaxed);
                }
                Err(LockErr::Other(e)) => {
                    shared.consumer_errors.fetch_add(1, Ordering::Relaxed);
                    shared.record_error(format!("generated consumer: {e}"));
                }
            }
        });
        let anim_phase = end_phase("generated_anim", &shared, anim_mark);
        let wall = t0.elapsed().as_secs_f64();
        report.checks.push(Check::new(
            "generated_animation_renders",
            phase_frames >= 20,
            true,
            format!("{:.2}s 内呈现 {} 帧（{:.1} fps）", wall, phase_frames, phase_frames as f64 / wall.max(0.001)),
        ));
        report.phases.push(anim_phase);
    }

    // ── 阶段 C：WGC 捕获 ──
    let mut wgc_ok = false;
    let mut wgc_resources: Option<(
        GraphicsCaptureSession,
        Direct3D11CaptureFramePool,
        TypedEventHandler<Direct3D11CaptureFramePool, windows::core::IInspectable>,
        i64,
    )> = None;
    let mut wgc_session_ctrl: Option<GraphicsCaptureSession> = None;
    if !args.skip_wgc {
            let setup = (|| -> Result<(), String> {
            unsafe {
                let interop: IGraphicsCaptureItemInterop =
                    windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                        .map_err(|e| format!("GraphicsCaptureItem factory: {}", e2s(e)))?;
                let item: GraphicsCaptureItem = interop
                    .CreateForMonitor(primary.hmon)
                    .map_err(|e| format!("CreateForMonitor: {}", e2s(e)))?;
                let size = item.Size().map_err(|e| format!("item.Size: {}", e2s(e)))?;
                let display = item.DisplayName().map(|s| s.to_string_lossy()).unwrap_or_default();
                report.env.wgc_item_size = format!("{}x{}", size.Width, size.Height);
                report.env.wgc_display_name = display.clone();
                let dxgi_dev: IDXGIDevice = central_device.cast().map_err(e2s)?;
                let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)
                    .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice: {}", e2s(e)))?;
                let rt_device: IDirect3DDevice = inspectable.cast().map_err(e2s)?;
                let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &rt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )
                .map_err(|e| format!("CreateFreeThreaded: {}", e2s(e)))?;
                let session = frame_pool
                    .CreateCaptureSession(&item)
                    .map_err(|e| format!("CreateCaptureSession: {}", e2s(e)))?;
                let cursor_r = session.SetIsCursorCaptureEnabled(false);
                let border_r = session.SetIsBorderRequired(false);
                report.env.wgc_set_cursor_result = cursor_r.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e2s(e.clone()));
                report.env.wgc_set_border_result = border_r.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e2s(e.clone()));
                let dirty_set = if args.dirty_report_only {
                    session
                        .SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly)
                        .map(|_| "set ReportOnly ok".to_string())
                        .unwrap_or_else(|e| format!("set ReportOnly failed: {}", e2s(e)))
                } else {
                    "default (not set)".to_string()
                };
                let dirty_read = session
                    .DirtyRegionMode()
                    .map(|m| format!("read={}", m.0))
                    .unwrap_or_else(|e| format!("read failed: {}", e2s(e)));
                report.env.wgc_dirty_region_mode = format!("{dirty_set}; {dirty_read}");
                let min_set = if args.min_idle_ms > 0 {
                    session
                        .SetMinUpdateInterval(TimeSpan {
                            Duration: (args.min_idle_ms as i64) * 10_000,
                        })
                        .map(|_| format!("set {}ms ok", args.min_idle_ms))
                        .unwrap_or_else(|e| format!("set {}ms failed: {}", args.min_idle_ms, e2s(e)))
                } else {
                    "not set".to_string()
                };
                let min_read = session
                    .MinUpdateInterval()
                    .map(|t| format!("read={}ms", t.Duration / 10_000))
                    .unwrap_or_else(|e| format!("read failed: {}", e2s(e)));
                report.env.wgc_min_update_interval = format!("{min_set}; {min_read}");
                let cursor_after = session.IsCursorCaptureEnabled().map(|v| v.to_string()).unwrap_or_else(|e| e2s(e));
                let border_after = session.IsBorderRequired().map(|v| v.to_string()).unwrap_or_else(|e| e2s(e));
                report.env.wgc_cursor_capture_enabled = cursor_after.clone();
                report.env.wgc_border_required = border_after.clone();
                let handler = make_frame_handler(
                    shared.clone(),
                    central_ctx.clone(),
                    shared_tex.clone(),
                    shared_mx.clone(),
                    freq,
                    mirror_hwnd.0 as isize,
                );
                let token = frame_pool
                    .FrameArrived(&handler)
                    .map_err(|e| format!("FrameArrived: {}", e2s(e)))?;
                session.StartCapture().map_err(|e| format!("StartCapture: {}", e2s(e)))?;
                report.checks.push(Check::new(
                    "wgc_session_started",
                    true,
                    true,
                    format!("主屏 {} @ {:?}；{}x{}", display, size, size.Width, size.Height),
                ));
                report.checks.push(Check::new(
                    "wgc_cursor_capture_disabled",
                    cursor_after == "false",
                    true,
                    format!("SetIsCursorCaptureEnabled(false) → {}；读回 = {}", report.env.wgc_set_cursor_result, cursor_after),
                ));
                report.checks.push(Check::new(
                    "wgc_border_not_required",
                    border_after == "false",
                    true,
                    format!("SetIsBorderRequired(false) → {}；读回 = {}", report.env.wgc_set_border_result, border_after),
                ));
                wgc_session_ctrl = Some(session.clone());
                wgc_resources = Some((session, frame_pool, handler, token));
                Ok(())
            }
        })();
        match setup {
            Ok(()) => wgc_ok = true,
            Err(e) => {
                report.checks.push(Check::new("wgc_session_started", false, true, e.clone()));
                report.errors.push(e);
            }
        }
    } else {
        report.notes.push("--skip-wgc：本次未验证 WGC 捕获面。".into());
    }

    // 消费端 tick 辅助（WGC 阶段：有新发布帧才取；超时复用上一帧）
    let consumer_tick = |phase: &'static str, last_serial: &mut u64| {
        let serial = shared.serial.load(Ordering::Acquire);
        if serial == *last_serial {
            return None;
        }
        let t = Instant::now();
        match consumer_copy(gfx.d3d11_context(), &opened_shared, &opened_mx, &local_tex, 4) {
            Ok(()) => {
                let copy_us = t.elapsed().as_secs_f64() * 1e6;
                *last_serial = shared.serial.load(Ordering::Acquire);
                let ts = shared.last_published_ts.load(Ordering::Relaxed);
                let _ = running.present(false, phase, ts, copy_us);
                Some(ts)
            }
            Err(LockErr::Timeout) => {
                shared.consumer_timeouts.fetch_add(1, Ordering::Relaxed);
                None
            }
            Err(LockErr::Other(e)) => {
                shared.consumer_errors.fetch_add(1, Ordering::Relaxed);
                shared.record_error(format!("consumer_copy: {e}"));
                None
            }
        }
    };

    let mut last_serial = 0u64;

    if wgc_ok {
        // 等首批帧 + 稳定
        let warm = Instant::now();
        let mut any = false;
        while warm.elapsed() < Duration::from_millis(1500) {
            pump(Duration::from_millis(16), 8, || {
                if consumer_tick("wgc_static", &mut last_serial).is_some() {
                    any = true;
                }
            });
            if any && shared.published.load(Ordering::Relaxed) >= 2 {
                break;
            }
        }
        // 静态纯绿阶段
        set_stimulus(stim_hwnd, 0, 255, 0);
        let pub0 = shared.published.load(Ordering::Relaxed);
        let green_deadline = Instant::now() + Duration::from_millis(800);
        while shared.published.load(Ordering::Relaxed) < pub0 + 2 && Instant::now() < green_deadline {
            pump(Duration::from_millis(16), 8, || {
                consumer_tick("wgc_static", &mut last_serial);
            });
        }
        // 自采样分析：读回 Gfx 设备上的捕获帧副本（= 最近一次 WGC 帧）
        match readback(gfx.d3d11_device(), gfx.d3d11_context(), &local_tex) {
            Ok((fw, fh, buf)) => {
                let rx = (win_rect.left - primary.x).clamp(0, cap_w as i32 - 1) as u32;
                let ry = (win_rect.top - primary.y).clamp(0, cap_h as i32 - 1) as u32;
                let rw = (win_rect.right - win_rect.left).clamp(1, cap_w as i32 - rx as i32) as u32;
                let rh = (win_rect.bottom - win_rect.top).clamp(1, cap_h as i32 - ry as i32) as u32;
                let (mut green, mut total, mut magenta, mut whole_magenta) = (0u64, 0u64, 0u64, 0u64);
                let step = 3u32;
                for y in (0..fh).step_by(4) {
                    for x in (0..fw).step_by(4) {
                        let p = pixel_bgra(&buf, fw, x, y);
                        if p[2] > 180 && p[0] > 180 && p[1] < 100 {
                            whole_magenta += 1;
                        }
                    }
                }
                let mut yy = ry;
                while yy < ry + rh {
                    let mut xx = rx;
                    while xx < rx + rw {
                        let p = pixel_bgra(&buf, fw, xx, yy);
                        total += 1;
                        if p[1] > 235 && p[2] < 25 && p[0] < 25 {
                            green += 1;
                        }
                        if p[2] > 180 && p[0] > 180 && p[1] < 100 {
                            magenta += 1;
                        }
                        xx += step;
                    }
                    yy += step;
                }
                let center = pixel_bgra(&buf, fw, (rx + rw / 2).min(fw - 1), (ry + rh / 2).min(fh - 1));
                let green_fraction = if total > 0 { green as f64 / total as f64 } else { 0.0 };
                let wda_excluded = !args.no_exclude && report.env.wda_affinity == "0x11";
                let excluded = green_fraction >= 0.985 && magenta == 0;
                report.self_capture = Some(SelfCapture {
                    excluded,
                    mirror_rect_in_capture: (rx as i32, ry as i32, rw as i32, rh as i32),
                    green_fraction,
                    magenta_pixels: magenta,
                    whole_frame_magenta_pixels: whole_magenta,
                    center_rgb: (center[2], center[1], center[0]),
                    sampled_pixels: total,
                });
                report.checks.push(Check::new(
                    "wda_exclude_applied",
                    wda_excluded,
                    true,
                    format!("GetWindowDisplayAffinity = {}", report.env.wda_affinity),
                ));
                report.checks.push(Check::new(
                    "self_capture_excluded",
                    excluded && wda_excluded,
                    true,
                    format!(
                        "捕获帧内镜像窗区域 ({rx},{ry}) {rw}x{rh}：纯绿占比 {:.2}%，品红 {}（全帧品红 {}）；中心 RGB=({},{},{})",
                        green_fraction * 100.0, magenta, whole_magenta, center[2], center[1], center[0]
                    ),
                ));
                // 保存裁剪后的捕获帧（避免把整屏桌面内容写进仓库证据）
                let px = pad.max(8) as u32;
                let cx0 = (rx as i32 - px as i32).max(0);
                let cy0 = (ry as i32 - px as i32).max(0);
                let cw = ((rw + 2 * px) as i32).min(fw as i32 - cx0) as u32;
                let ch = ((rh + 2 * px) as i32).min(fh as i32 - cy0) as u32;
                if let Some((w, h, crop)) = crop_bgra(&buf, fw, fh, cx0, cy0, cw, ch) {
                    let _ = save_png(&args.out.join("captured_mirror_region.png"), w, h, &crop);
                }
                let _ = save_png(&args.full_out.join("wgc_frame_full.png"), fw, fh, &buf);
                // GDI 桌面截图（截主屏 → 裁剪台架区域）
                if let Some(full_shot) = gdi_screenshot(primary.x, primary.y, primary.w, primary.h) {
                    let _ = save_png(&args.full_out.join("desktop_gdi_full.png"), cap_w, cap_h, &full_shot);
                    if let Some((w, h, crop)) = crop_bgra(&full_shot, cap_w, cap_h, cx0, cy0, cw, ch) {
                        let _ = save_png(&args.out.join("desktop_gdi_bench_region.png"), w, h, &crop);
                    }
                }
            }
            Err(e) => report.errors.push(format!("自采样读回失败: {e}")),
        }
        // 静置测量：把刺激窗（纯绿、可被捕获的测试夹具）铺满主屏并压在镜像窗下面，
        // 盖住桌面其他应用的活动（实际桌面上有持续更新的聊天窗口/动画），
        // 否则量到的是桌面自己的变化，不是 WGC 的静置行为。
        set_stimulus(stim_hwnd, 0, 255, 0);
        unsafe {
            let _ = SetWindowPos(
                stim_hwnd,
                Some(mirror_hwnd),
                primary.x,
                primary.y,
                primary.w,
                primary.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                mirror_hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        pump(Duration::from_millis(200), 50, || {
            consumer_tick("wgc_static", &mut last_serial);
        });
        // 静态阶段性能统计：cpu + 帧
        let static_mark = begin_phase(&shared);
        pump(Duration::from_secs_f32(args.static_secs), 1000, || {
            // --hold-static：诊断用，静态阶段不再 Present 镜像窗，用来区分
            // 「WGC 自己送帧」还是「Present 排除窗 → DWM 脏 → WGC 又送帧」的自激环。
            if !args.hold_static {
                consumer_tick("wgc_static", &mut last_serial);
            }
        });
        let static_report = end_phase("wgc_static", &shared, static_mark);
        // 静置诊断：看静态阶段 WGC 帧里桌面是不是真的全绿（夹具盖住了其他窗口）
        if let Ok((fw, fh, buf)) = readback(gfx.d3d11_device(), gfx.d3d11_context(), &local_tex) {
            let _ = save_png(&args.full_out.join("static_phase_wgc_frame.png"), fw, fh, &buf);
            let (mut green, mut total) = (0u64, 0u64);
            for y in (0..fh).step_by(8) {
                for x in (0..fw).step_by(8) {
                    let p = pixel_bgra(&buf, fw, x, y);
                    total += 1;
                    if p[1] > 235 && p[2] < 25 && p[0] < 25 {
                        green += 1;
                    }
                }
            }
            let gf = if total > 0 { green as f64 / total as f64 } else { 0.0 };
            report.notes.push(format!(
                "静置阶段最后一帧全屏采样：纯绿占比 {:.2}%（若 <100% 说明夹具没盖住其他窗口，WGC 送帧来自桌面自身变化）",
                gf * 100.0
            ));
        }
        // 恢复刺激窗为镜像窗背后的 48px 色边
        unsafe {
            let _ = SetWindowPos(
                stim_hwnd,
                Some(mirror_hwnd),
                sx,
                sy,
                sw,
                sh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        let wall = static_report.wall_s;
        let arrivals_during_static = static_report.frames_arrived;
        report.phases.push(static_report.clone());
        report.checks.push(Check::new(
            "wgc_static_idle_low_activity",
            static_report.frames_published as f64 / wall.max(0.001) <= 2.5,
            false,
            format!(
                "静态纯色 {:.2}s 内 WGC 到达 {} 帧（{:.1}/s；脏 {} / 空脏区 {} / 未知 {}），实际发布 {} 帧（{:.2}/s）",
                wall,
                arrivals_during_static,
                arrivals_during_static as f64 / wall.max(0.001),
                static_report.frames_dirty,
                static_report.frames_empty,
                static_report.frames_unknown,
                static_report.frames_published,
                static_report.frames_published as f64 / wall.max(0.001)
            ),
        ));

        // 有交互/内容需要实时跟随时把最小更新间隔降到 16ms（≈60fps；实测设 0 会
        // 解除节流并叠加「Present 排除窗 → WGC 送帧」自激环，冲到 200fps）。
        if args.min_idle_ms > 0 {
            if let Some(s) = wgc_session_ctrl.as_ref() {
                let active = s.SetMinUpdateInterval(TimeSpan { Duration: 16 * 10_000 });
                let active_text = match &active {
                    Ok(()) => "ok".to_string(),
                    Err(e) => e2s(e.clone()),
                };
                report.notes.push(format!("动态阶段恢复 MinUpdateInterval=16ms：{active_text}"));
            }
        }
        // ── 动态背景阶段：刺激窗循环变色，验证 WGC 帧更新 + 镜像内容跟随 ──
            let anim_mark = begin_phase(&shared);
        let colors: [(u8, u8, u8); 4] = [(255, 0, 0), (0, 0, 255), (255, 255, 0), (0, 255, 0)];
        let slot = Duration::from_millis(500);
        let anim_start = Instant::now();
        let mut slot_idx = 0usize;
        while anim_start.elapsed() < Duration::from_secs_f32(args.anim_secs) {
            let (er, eg, eb) = colors[slot_idx % colors.len()];
            set_stimulus(stim_hwnd, er, eg, eb);
            let before = shared.published.load(Ordering::Relaxed);
            let wait_until = Instant::now() + slot;
            pump(Duration::from_millis(260), 1000, || {
                consumer_tick("wgc_anim", &mut last_serial);
            });
            // 若换色后还没新帧，等到有新帧（上限 240ms）
            let wait_frame = Instant::now() + Duration::from_millis(240);
            while shared.published.load(Ordering::Relaxed) == before && Instant::now() < wait_frame {
                pump(Duration::from_millis(10), 1000, || {
                    consumer_tick("wgc_anim", &mut last_serial);
                });
            }
            if let Ok((fw, fh, buf)) = readback(gfx.d3d11_device(), gfx.d3d11_context(), &local_tex) {
                let rx = ((win_rect.left - primary.x).clamp(0, cap_w as i32 - 1) as u32) + w_px / 2;
                let ry = ((win_rect.top - primary.y).clamp(0, cap_h as i32 - 1) as u32) + h_px / 2;
                let p = pixel_bgra(&buf, fw, rx.min(fw - 1), ry.min(fh - 1));
                let srgb = (p[2], p[1], p[0]);
                let matched = (srgb.0 as i32 - er as i32).abs() <= 12
                    && (srgb.1 as i32 - eg as i32).abs() <= 12
                    && (srgb.2 as i32 - eb as i32).abs() <= 12;
                report.color_samples.push(ColorSample {
                    expected_rgb: (er, eg, eb),
                    sampled_rgb: srgb,
                    matched,
                });
            }
            let remaining = wait_until.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                pump(remaining, 1000, || {
                    consumer_tick("wgc_anim", &mut last_serial);
                });
            }
            slot_idx += 1;
        }
        let anim_report = end_phase("wgc_anim", &shared, anim_mark);
        let wall = anim_report.wall_s;
        let arrivals_during_anim = anim_report.frames_arrived;
        let published_during_anim = anim_report.frames_published;
        report.phases.push(anim_report);
        report.checks.push(Check::new(
            "wgc_dynamic_frames_arrive",
            arrivals_during_anim >= 20 && published_during_anim >= 10,
            true,
            format!(
                "动态背景 {:.2}s：WGC 到达 {} 帧（{:.1} fps），发布到共享纹理 {} 帧",
                wall, arrivals_during_anim, arrivals_during_anim as f64 / wall.max(0.001), published_during_anim
            ),
        ));
        let matched_colors = report.color_samples.iter().filter(|c| c.matched).count();
        report.checks.push(Check::new(
            "wgc_dynamic_content_follows_background",
            matched_colors >= 3,
            true,
            format!("{} 次换色采样中 {} 次匹配（期望窗口区域捕获到刺激窗新颜色）", report.color_samples.len(), matched_colors),
        ));

        // ── 最小化行为记录 ──
        unsafe {
            let _ = ShowWindow(mirror_hwnd, SW_MINIMIZE);
        }
        let pub_before_min = shared.published.load(Ordering::Relaxed);
        pump(Duration::from_millis(400), 50, || {
            consumer_tick("wgc_minimize", &mut last_serial);
        });
        let min_frames = shared.published.load(Ordering::Relaxed) - pub_before_min;
        unsafe {
            let _ = ShowWindow(mirror_hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                mirror_hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        pump(Duration::from_millis(400), 50, || {
            consumer_tick("wgc_restore", &mut last_serial);
        });
        report.notes.push(format!("最小化 400ms 期间 WGC 新发布帧 {}（捕获不依赖本窗可见性）。", min_frames));
        // 最终呈现帧帧缓存（含镜像窗 D2D 输出）留档
        let last_ts = shared.last_published_ts.load(Ordering::Relaxed);
        if let Ok(pf) = running.present(true, "wgc_final", last_ts, 0.0) {
            if let Some((pw, ph, frame)) = pf.frame {
                let _ = save_png(&args.out.join("mirror_presented_frame.png"), pw, ph, &frame);
            }
        }

        // ── linger：可选保持窗口以便人工/外部截图 ──
        if args.linger_secs > 0.0 {
            eprintln!("[liquid-bench] linger {:.1}s（窗口保持显示中）", args.linger_secs);
            set_stimulus(stim_hwnd, 40, 110, 190);
            pump(Duration::from_secs_f32(args.linger_secs), 1000, || {
                consumer_tick("wgc_linger", &mut last_serial);
            });
            let last_ts = shared.last_published_ts.load(Ordering::Relaxed);
            if let Ok(pf) = running.present(true, "wgc_linger", last_ts, 0.0) {
                if let Some((pw, ph, frame)) = pf.frame {
                    let _ = save_png(&args.out.join("mirror_presented_frame.png"), pw, ph, &frame);
                }
            }
            if let Some(full_shot) = gdi_screenshot(primary.x, primary.y, primary.w, primary.h) {
                let rx = (win_rect.left - primary.x).clamp(0, cap_w as i32 - 1) as u32;
                let ry = (win_rect.top - primary.y).clamp(0, cap_h as i32 - 1) as u32;
                let rw = (win_rect.right - win_rect.left).clamp(1, cap_w as i32 - rx as i32) as u32;
                let rh = (win_rect.bottom - win_rect.top).clamp(1, cap_h as i32 - ry as i32) as u32;
                let px = pad.max(8) as u32;
                let cx0 = (rx as i32 - px as i32).max(0);
                let cy0 = (ry as i32 - px as i32).max(0);
                let cw = ((rw + 2 * px) as i32).min(cap_w as i32 - cx0) as u32;
                let ch = ((rh + 2 * px) as i32).min(cap_h as i32 - cy0) as u32;
                if let Some((w, h, crop)) = crop_bgra(&full_shot, cap_w, cap_h, cx0, cy0, cw, ch) {
                    let _ = save_png(&args.out.join("desktop_gdi_linger_region.png"), w, h, &crop);
                }
            }
        }

        // ── 停止：关闭会话与帧池，确认不再有新帧 ──
        if let Some((session, frame_pool, handler, token)) = wgc_resources.take() {
            let _ = frame_pool.RemoveFrameArrived(token);
            let _ = session.Close();
            let _ = frame_pool.Close();
            drop(handler);
            let pub_after_close = shared.published.load(Ordering::Relaxed);
                    pump(Duration::from_millis(350), 50, || {});
            let after = shared.published.load(Ordering::Relaxed);
            report.checks.push(Check::new(
                "wgc_stop_quiesces",
                after.saturating_sub(pub_after_close) <= 1,
                false,
                format!("Close 后 350ms 新增发布帧 = {}（允许 ≤1 个在途回调）", after.saturating_sub(pub_after_close)),
            ));
        }
    }

    // 资源与收尾
    report.gpu_usage_mb_end = (
        gpu_local_usage_mb(&central_device),
        gpu_local_usage_mb(gfx_dev),
    );
    report.handle_count_end = process_handle_count();
    report.errors.extend(shared.errors.lock().unwrap().clone());
    report.notes.push(format!(
        "台架总耗时 {:.2}s；读取路径：Gfx 设备副本仅台架回读（生产关闭）。",
        t_start.elapsed().as_secs_f64()
    ));
    report.notes.push("generated 阶段由中央 D3D11 + 小型 HLSL 像素着色器生成径向渐变；不属于生产光学管线。".into());
    if let Ok(info) = shared.dirty_info.lock() {
        if !info.is_empty() {
            report.notes.push(info.clone());
        }
    }

    // 产物列表
    for f in [
        "report.md",
        "report.json",
        "generated_solid_presented.png",
        "captured_mirror_region.png",
        "desktop_gdi_bench_region.png",
        "desktop_gdi_linger_region.png",
        "mirror_presented_frame.png",
    ] {
        if args.out.join(f).is_file() {
            report.artifacts.push(format!("{}/{}", args.out.display(), f));
        }
    }

    report.go = report.checks.iter().filter(|c| c.critical).all(|c| c.pass);

    // 释放顺序：先 detach/drop Gfx，再销毁窗口
    drop(running);
    gfx.detach();
    drop(gfx);
    drop(gradient);
    drop(opened_mx);
    drop(opened_shared);
    drop(local_tex);
    drop(shared_mx);
    drop(shared_tex);
    drop(res1);
    let _ = unsafe { CloseHandle(nt_handle) };
    mirror_guard.destroy();
    stim_guard.destroy();
    unsafe {
        let _ = windows::Win32::Media::timeEndPeriod(1);
    }

    write_report(&args.out, &report)?;
    Ok(report)
}

struct PhaseMark {
    t: Instant,
    cpu_ms: f64,
    arrivals: usize,
    prod_to: u64,
    cons_to: u64,
    dirty: u64,
    empty: u64,
    unknown: u64,
}

fn begin_phase(shared: &Arc<Shared>) -> PhaseMark {
    PhaseMark {
        t: Instant::now(),
        cpu_ms: process_cpu_ms(),
        arrivals: shared.arrivals.lock().map(|v| v.len()).unwrap_or(0),
        prod_to: shared.producer_timeouts.load(Ordering::Relaxed),
        cons_to: shared.consumer_timeouts.load(Ordering::Relaxed),
        dirty: shared.dirty_frames.load(Ordering::Relaxed),
        empty: shared.empty_frames.load(Ordering::Relaxed),
        unknown: shared.unknown_frames.load(Ordering::Relaxed),
    }
}

fn end_phase(name: &'static str, shared: &Arc<Shared>, mark: PhaseMark) -> Phase {
    let wall_s = mark.t.elapsed().as_secs_f64();
    let cpu_ms = (process_cpu_ms() - mark.cpu_ms).max(0.0);
    let arrivals_all = shared.arrivals.lock().map(|v| v.clone()).unwrap_or_default();
    let arr = &arrivals_all[mark.arrivals.min(arrivals_all.len())..];
    let presented = shared.presented.lock().map(|v| v.clone()).unwrap_or_default();
    let evs: Vec<&Presented> = presented.iter().filter(|e| e.phase == name).collect();
    let intervals: Vec<f64> = if arr.len() >= 2 {
        arr.windows(2)
            .map(|w| (w[1].at_100ns - w[0].at_100ns) as f64 / 10_000.0)
            .filter(|v| *v >= 0.0 && *v < 5000.0)
            .collect()
    } else {
        Vec::new()
    };
    let lat: Vec<f64> = evs.iter().filter(|e| e.ts_100ns > 0).map(|e| e.latency_ms).collect();
    Phase {
        name: name.to_string(),
        wall_s,
        cpu_ms,
        cpu_pct_single_core: if wall_s > 0.0 { cpu_ms / (wall_s * 1000.0) * 100.0 } else { 0.0 },
        frames_arrived: arr.len() as u64,
        frames_dirty: shared.dirty_frames.load(Ordering::Relaxed).saturating_sub(mark.dirty),
        frames_empty: shared.empty_frames.load(Ordering::Relaxed).saturating_sub(mark.empty),
        frames_unknown: shared.unknown_frames.load(Ordering::Relaxed).saturating_sub(mark.unknown),
        frames_published: arr.iter().filter(|a| a.published).count() as u64,
        frames_rendered: evs.len() as u64,
        producer_timeouts: shared
            .producer_timeouts
            .load(Ordering::Relaxed)
            .saturating_sub(mark.prod_to),
        consumer_timeouts: shared
            .consumer_timeouts
            .load(Ordering::Relaxed)
            .saturating_sub(mark.cons_to),
        arrival_fps: if wall_s > 0.0 { arr.len() as f64 / wall_s } else { 0.0 },
        arrival_interval_ms: Stat::from(intervals),
        latency_ms: Stat::from(lat),
        consumer_copy_us: Stat::from(evs.iter().map(|e| e.copy_us).collect()),
        d2d_end_ms: Stat::from(evs.iter().map(|e| e.d2d_end_ms).collect()),
        present_ms: Stat::from(evs.iter().map(|e| e.present_ms).collect()),
    }
}

fn main() {
    let args = Args::parse();
    match run(args) {
        Ok(report) => {
            println!("[liquid-bench] Gate 0 完成：go = {}", report.go);
            for c in &report.checks {
                println!(
                    "  [{}] {:<42} {}",
                    if c.pass { "PASS" } else { if c.critical { "FAIL*" } else { "FAIL " } },
                    c.name,
                    c.detail
                );
            }
            if !report.go {
                let fails: Vec<String> = report.critical_failures().iter().map(|c| c.name.to_string()).collect();
                eprintln!("[liquid-bench] 关键检查失败：{}", fails.join(", "));
                std::process::exit(3);
            }
            // 显式 0 退出：WUC 进程正常从 main 返回时在部分环境会得到 122/2170 之类的怪退出码，
            // 自动化按退出码判绿会误报（独立验收发现）。
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("[liquid-bench] 运行失败：{e}");
            std::process::exit(2);
        }
    }
}
