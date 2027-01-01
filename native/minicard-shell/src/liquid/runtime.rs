//! Gate 3 液态玻璃运行时：中央采集/着色服务（每进程一个，由 live 主循环持有）。
//!
//! 数据流（单显示器，Gate 3 首个角色 = 单张 weather 卡）：
//!   WGC 主屏捕获 → 中央 D3D11 `capture_tex`（BGRA8）
//!     → 变化探针 `probe_ps`（64×36 派生摘要，仅此摘要回读用于「有没有变」门控）
//!     → 变化时：精确可分离高斯（横+纵，float）→ `frost_tex`
//!     → 对每个注册表面：`surface_ps`（B8G8R8A8_UNORM 输出预乘 RGBA）→ NT handle + keyed mutex 共享纹理
//!     → 窗口 `Gfx::attach_liquid(channel)` 在 `Gfx::begin()` 里消费并 D2D 绘制（前景文字仍由原绘制层负责）
//!
//! 空闲门控：WGC 在桌面静止时仍持续送帧（Gate 0 实测），且本窗 Present 会触发 WGC 再送帧；
//! 用 `SetMinUpdateInterval` 自适应节流（变化后 2s 内 16ms / 静置 500ms / 静置满 5s 后 1000ms）
//! + 探针摘要判定内容是否变化：
//! 未变化 → 不跑霜化/表面 pass、不递增 serial → `Gfx` 不重绘 → 打断自激环。
//! 探针只回读 64×36 个派生摘要格（判断变化用），**不读回画面像素原文、不落盘/日志**；这是对
//! 方案 §4.2「生产关闭读回」的唯一最小例外，已记录在 Gate 3 证据里。
//!
//! 回退：任一环节失败（设备丢失、WGC 关闭/启动失败、纹理/共享失效、keyed mutex 连续超时等）
//! → 所有 `SurfaceChannel::fallback = true`，`Gfx` 停止铺液态背景，整窗自动回到原经典 WUC 背板；
//! 窗口位置/前景/交互不变，绝不黑窗。

use super::*;
use minicard_core::liquid_glass::{
    self as lg, CardDensity, MaterialMode, OpticsRecipe, QualityTier, ShaderUniforms,
    SurfaceFrame, SurfacePolicy, SurfaceRole,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::{Interface, BOOL};
use windows::Foundation::{TypedEventHandler, TimeSpan};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter1, IDXGIDevice, IDXGIKeyedMutex, IDXGIResource1, DXGI_ADAPTER_DESC1,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFOEXW, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

/// 变化探针代理图尺寸（64×36 = 2304 格，每格 4×4=16 个双线性采样点均值，约每 7.5px 一点）。
/// 属采样摘要而非整格面积平均：落在采样间隙的极小（约 <8px）变化/极短闪烁可能漏检，
/// 阈值还取决于命中样本数（独立验收 R-2 的量化说明见 Gate 3 证据 README）。
const PROBE_W: u32 = 64;
const PROBE_H: u32 = 36;
/// 探针阈值（0..1 sRGB 编码空间，逐格 16 点均值的 RGB 最大通道差）：
/// 任一格差超过 `PROBE_MAX_CELL_THRESHOLD`（≈12.75 码值）或全屏平均超过 `PROBE_MEAN_THRESHOLD`
/// 即认为画面有变化。单格显著变化可捕获小窗移动/图标/时钟跳字/等亮度色相切换（命中采样点时）。
const PROBE_MAX_CELL_THRESHOLD: f32 = 0.05;
const PROBE_MEAN_THRESHOLD: f32 = 0.002;
/// 静置节流 / 变化后的实时节拍（毫秒）；Gate 0 实测 500ms ≈ 2 次/s 回调。
/// 静置满 `DEEP_IDLE_AFTER` 后进一步降到 1000ms（1 次/s，仍 ≤ 预算 2 次/s），把 WGC 回调/探针
/// 回读的静置 CPU 开销减半；有任何桌面变化/交互立刻回到 16ms 活跃档（2s 后再回落 500ms）。
const IDLE_INTERVAL_MS: i64 = 500;
const DEEP_IDLE_INTERVAL_MS: i64 = 1000;
const DEEP_IDLE_AFTER: Duration = Duration::from_secs(5);
const ACTIVE_INTERVAL_MS: i64 = 16;

/// 窗口侧消费句柄：`Gfx::attach_liquid` 持有它；字段都是同进程共享的安全原语。
pub struct SurfaceChannel {
    /// NT shared handle（`IDXGIResource1::CreateSharedHandle` 产出）；消费者自己 open。
    pub(crate) handle: isize,
    pub width: u32,
    pub height: u32,
    /// 运行时每产出一帧 +1；0 表示还没有任何帧。
    pub serial: AtomicU64,
    /// true = 该表面已回退/运行时不健康（或越界临时回退）：`Gfx` 必须停止铺液态，露出原经典 WUC 背板。
    pub fallback: AtomicBool,
    /// 仅由 `Gfx` 消费者在硬错误（非超时 Acquire/Release 失败）时置 true；宿主据此 3s 后重建
    /// 运行时/通道。与 `fallback` 分开：卡片合法越界只置 `fallback`，不会周期性重建整套运行时。
    pub consumer_failed: AtomicBool,
    #[allow(dead_code)]
    pub(crate) hwnd: isize,
}

/// 注册一个液态表面的参数（角色/材质/策略/质量档/强度 + 物理几何）。
///
/// `w_px × h_px` 是运行时产出的共享纹理尺寸（不一定等于窗口尺寸，见 `offset_px`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidSurfaceSpec {
    pub role: SurfaceRole,
    pub mode: MaterialMode,
    pub policy: SurfacePolicy,
    pub tier: QualityTier,
    pub intensity: f32,
    pub radius_dip: f32,
    pub scale: f32,
    pub w_px: u32,
    pub h_px: u32,
    /// `role == Card` 时的九卡密度分档（Gate 4）；`None` 用角色基准配方。
    pub card_density: Option<CardDensity>,
    /// 液态纹理左上角相对窗口左上角的偏移（物理 px）；整窗表面 = `[0, 0]`。
    /// Dock 这类「窗口含大片预留、玻璃只是底部一条」的表面用它定位条区域；Gate 6 动态高度
    /// 面板用负偏移把固定最大高度纹理底边对齐当前窗口底边 —— 与 `active_rect_px` 一样可经
    /// `update_style` 逐帧更新，不重建共享纹理。
    pub offset_px: [i32; 2],
    /// 输出纹理内的实际圆角表面矩形 `[left, top, right, bottom]`（纹理局部物理 px）；
    /// `None` = 整张纹理（卡片/面板/菜单）。Dock 的条宽随悬停动画在固定最大宽纹理内变化，
    /// 该矩形经 `update_style` 更新（样式项，不重建纹理）。
    pub active_rect_px: Option<[f32; 4]>,
    /// 着色采样相对窗口位置的下移量（物理 px）；Dock 自动避让根偏移滑出时背景采样跟着走
    /// （样式项，经 `update_style` 更新）。整窗表面 = `[0.0, 0.0]`。
    pub capture_shift_px: [f32; 2],
}

impl LiquidSurfaceSpec {
    /// 基础配方（**不**乘 intensity）：intensity 只由 `ShaderUniforms::from_recipe` 统一应用一次，
    /// 否则非默认 intensity 会被平方缩放（独立验收发现）。
    fn recipe(&self) -> OpticsRecipe {
        match (self.role, self.card_density) {
            (SurfaceRole::Card | SurfaceRole::Preview, Some(density)) => {
                lg::recipe_for_card_density(density, self.mode, self.policy, self.tier)
            }
            _ => lg::recipe(self.role, self.mode, self.policy, self.tier),
        }
    }
}

/// 运行时统计快照（诊断/Gate 3 证据用）。
#[derive(Debug, Clone, Default)]
pub struct LiquidRuntimeStats {
    pub frames_arrived: u64,
    pub frames_changed: u64,
    pub surface_renders: u64,
    /// 当前注册在运行时里的液态表面数（Gate 4 九卡应为 9；加 Dock 为 10）。
    pub surfaces_registered: usize,
    pub idle_frames_skipped: u64,
    /// 实际执行的高斯霜化 pass 次数（按 σ 分组复用：九卡共享 1 次；Dock 不同 σ 再加 1 次）。
    pub frost_blur_passes: u64,
    /// 宿主 `update_style` 实际更新并标脏的次数（含 Dock 活动条矩形/滑移采样偏移更新）。
    pub style_updates: u64,
    /// `set_interaction` 实际变化并标脏的次数（Dock 指针/按压/拖拽）。
    pub interaction_updates: u64,
    /// 生产端拿不到 key=0（上一帧已产出但消费端尚未取走）而延后重试的次数：busy，不是失败。
    pub producer_timeouts: u64,
    pub healthy: bool,
    pub fallback_surfaces: usize,
    pub last_error: String,
}

#[derive(Clone, Default)]
struct Status {
    frames_arrived: u64,
    frames_changed: u64,
    surface_renders: u64,
    idle_frames_skipped: u64,
    frost_blur_passes: u64,
    style_updates: u64,
    interaction_updates: u64,
    producer_timeouts: u64,
    last_error: String,
}

struct Slot {
    channel: Arc<SurfaceChannel>,
    hwnd: isize,
    #[allow(dead_code)]
    shared_tex: ID3D11Texture2D,
    shared_mx: IDXGIKeyedMutex,
    rtv: ID3D11RenderTargetView,
    recipe: OpticsRecipe,
    policy: SurfacePolicy,
    intensity: f32,
    radius_dip: f32,
    scale: f32,
    w_px: u32,
    h_px: u32,
    offset_px: [i32; 2],
    active_rect_px: Option<[f32; 4]>,
    capture_shift_px: [f32; 2],
    dirty: bool,
    ever_rendered: bool,
    pointer_px: [f32; 2],
    pointer_on: f32,
    hover: f32,
    press: f32,
}

impl Slot {
    /// `surface_rect` 是纹理在屏幕上的静态矩形（窗口矩形 + `offset_px`）；
    /// 采样原点再加上 Dock 滑移用的 `capture_shift_px`。
    fn make_uniforms(&self, surface_rect: &RECT, monitor_origin: [i32; 2], monitor_size: [u32; 2]) -> ShaderUniforms {
        let mut frame = SurfaceFrame::new(
            [self.w_px as f32, self.h_px as f32],
            self.radius_dip * self.scale,
            [
                (surface_rect.left - monitor_origin[0]) as f32 + self.capture_shift_px[0],
                (surface_rect.top - monitor_origin[1]) as f32 + self.capture_shift_px[1],
            ],
            [monitor_size[0] as f32, monitor_size[1] as f32],
            self.scale,
        );
        frame.active_rect_px = self.active_rect_px;
        frame.pointer_px = self.pointer_px;
        frame.pointer_on = self.pointer_on;
        frame.hover = self.hover;
        frame.press = self.press;
        ShaderUniforms::from_recipe(&self.recipe, &frame, self.policy, self.intensity)
    }
}

struct Shared {
    stop: AtomicBool,
    slots: Mutex<Vec<Slot>>,
    wake: Condvar,
    wake_lock: Mutex<()>,
    frame_signal: AtomicBool,
    central_device: ID3D11Device,
    central_luid: (u32, i32),
    monitor_rect: RECT,
    monitor_size: [u32; 2],
    healthy: AtomicBool,
    stats: Mutex<Status>,
    startup: Mutex<Option<std::result::Result<(), String>>>,
}

impl Shared {
    fn signal(&self) {
        self.frame_signal.store(true, Ordering::Release);
        let _g = self.wake_lock.lock();
        self.wake.notify_all();
    }
    fn notify(&self) {
        let _g = self.wake_lock.lock();
        self.wake.notify_all();
    }
    fn status(&self) -> LiquidRuntimeStats {
        let s = self.stats.lock().map(|v| v.clone()).unwrap_or_default();
        let stamp = |st: &Status| LiquidRuntimeStats {
            frames_arrived: st.frames_arrived,
            frames_changed: st.frames_changed,
            surface_renders: st.surface_renders,
            surfaces_registered: 0,
            idle_frames_skipped: st.idle_frames_skipped,
            frost_blur_passes: st.frost_blur_passes,
            style_updates: st.style_updates,
            interaction_updates: st.interaction_updates,
            producer_timeouts: st.producer_timeouts,
            healthy: self.healthy.load(Ordering::Acquire),
            fallback_surfaces: 0,
            last_error: st.last_error.clone(),
        };
        let mut out = stamp(&s);
        if let Ok(slots) = self.slots.lock() {
            out.surfaces_registered = slots.len();
            out.fallback_surfaces = slots
                .iter()
                .filter(|s| s.channel.fallback.load(Ordering::Acquire))
                .count();
        }
        out
    }
    fn record_error(&self, msg: String) {
        if let Ok(mut s) = self.stats.lock() {
            if s.last_error.is_empty() || s.last_error != msg {
                crate::mlog!("液态玻璃：{msg}");
            }
            s.last_error = msg;
        }
    }
}

/// 进程内单例运行时（由 live 主循环持有）。Drop 时停止线程并回退全部表面。
pub struct LiquidGlassRuntime {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LiquidGlassRuntime {
    /// 启动中央 D3D11 + HLSL + WGC 主屏采集 + 渲染线程。失败返回原因（调用方继续经典背板）。
    ///
    /// 启动前与运行期（每 200ms）对**本进程全部可见顶层窗**设
    /// `WDA_EXCLUDEFROMCAPTURE`，保证 WGC 捕获结果不含自有窗（live 进程的卡片/Dock/面板）；
    /// 捕获/自采样防护以这一条为默认。
    pub fn start() -> std::result::Result<Self, String> {
        Self::start_with(true)
    }

    /// 只给「按需临时表面」（壳进程托盘菜单）用的启动方式：不批量排除本进程全部窗口，
    /// 只在 `register()` 为新表面逐个设 WDA。避免壳进程把常驻主界面也永久排除出捕获
    /// （否则 live 进程的卡片背景会看不到主窗口；托盘菜单仍然被排除、不污染截图/WGC）。
    pub fn start_for_menus() -> std::result::Result<Self, String> {
        Self::start_with(false)
    }

    fn start_with(exclude_all_own: bool) -> std::result::Result<Self, String> {
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if inject::start_fails() {
            return Err("注入故障：液态运行时启动失败（one-shot，5s 后重试应恢复）".into());
        }
        let device = create_central_device()?;
        let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut _) }.as_bool() == false {
            return Err("读不到主屏 MONITORINFO".into());
        }
        let rect = mi.monitorInfo.rcMonitor;
        let monitor_size = [
            (rect.right - rect.left).max(1) as u32,
            (rect.bottom - rect.top).max(1) as u32,
        ];
        let central_luid = adapter_luid(&device).ok_or("读不到中央设备适配器 LUID")?;
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            slots: Mutex::new(Vec::new()),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
            frame_signal: AtomicBool::new(false),
            central_device: device,
            central_luid,
            monitor_rect: rect,
            monitor_size,
            healthy: AtomicBool::new(false),
            stats: Mutex::new(Status::default()),
            startup: Mutex::new(None),
        });
        let shared_thread = shared.clone();
        let thread = std::thread::Builder::new()
            .name("mc-liquid".into())
            .spawn(move || render_thread(shared_thread, exclude_all_own))
            .map_err(|e| format!("启动液态渲染线程失败: {e}"))?;
        // 等线程初始化（含 WGC 会话启动）完成，超时 5s
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            {
                let guard = shared.startup.lock().map_err(|_| "startup 锁毒化".to_string())?;
                if let Some(res) = guard.as_ref() {
                    return match res {
                        Ok(()) => Ok(Self { shared: shared.clone(), thread: Some(thread) }),
                        Err(e) => {
                            shared.stop.store(true, Ordering::Release);
                            shared.notify();
                            Err(e.clone())
                        }
                    };
                }
            }
            if Instant::now() >= deadline {
                shared.stop.store(true, Ordering::Release);
                shared.notify();
                return Err("液态运行时启动超时".into());
            }
            let g = shared.wake_lock.lock().unwrap();
            let _ = shared.wake.wait_timeout(g, Duration::from_millis(20));
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.shared.healthy.load(Ordering::Acquire)
    }

    /// 中央设备所在适配器 LUID（Live 宿主用它和窗口 `Gfx` 的适配器比对，不同则整类回退）。
    pub fn adapter_luid(&self) -> (u32, i32) {
        self.shared.central_luid
    }

    pub fn stats(&self) -> LiquidRuntimeStats {
        self.shared.status()
    }

    /// 注册一个表面：在中央设备建共享纹理并生成 `SurfaceChannel`；首帧就绪后 `channel.serial>0`。
    pub fn register(&self, hwnd: HWND, spec: LiquidSurfaceSpec) -> std::result::Result<Arc<SurfaceChannel>, String> {
        if spec.w_px == 0 || spec.h_px == 0 {
            return Err("表面尺寸为 0".into());
        }
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if inject::register_fails() {
            return Err("注入故障：液态表面注册失败（one-shot，5s 后重试应恢复）".into());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: spec.w_px,
            Height: spec.h_px,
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
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe { self.shared.central_device.CreateTexture2D(&desc, None, Some(&mut tex)) }
            .map_err(|e| format!("创建液态共享纹理失败: {e:?}"))?;
        let tex = tex.ok_or("CreateTexture2D 无返回")?;
        let mx: IDXGIKeyedMutex = tex.cast().map_err(|e| format!("keyed mutex: {e:?}"))?;
        // 先建 RTV 再导出 NT handle：RTV 失败时不会留下未关闭的共享句柄。
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        unsafe { self.shared.central_device.CreateRenderTargetView(&tex, None, Some(&mut rtv)) }
            .map_err(|e| format!("CreateRenderTargetView 失败: {e:?}"))?;
        let rtv = rtv.ok_or("CreateRenderTargetView 无返回")?;
        let res1: IDXGIResource1 = tex.cast().map_err(|e| format!("IDXGIResource1: {e:?}"))?;
        let handle: HANDLE = unsafe {
            res1.CreateSharedHandle(
                None,
                DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                windows::core::PCWSTR::null(),
            )
        }
        .map_err(|e| format!("CreateSharedHandle 失败: {e:?}"))?;
        let channel = Arc::new(SurfaceChannel {
            handle: handle.0 as isize,
            width: spec.w_px,
            height: spec.h_px,
            serial: AtomicU64::new(0),
            fallback: AtomicBool::new(false),
            consumer_failed: AtomicBool::new(false),
            hwnd: hwnd.0 as isize,
        });
        // WDA：新窗口在加入前立刻排除出自采样，失败即拒绝注册（整类回退经典，不自采样）。
        unsafe {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
                .map_err(|e| format!("新表面 SetWindowDisplayAffinity 失败: {e:?}"))?;
        }
        let slot = Slot {
            channel: channel.clone(),
            hwnd: hwnd.0 as isize,
            shared_tex: tex,
            shared_mx: mx,
            rtv,
            recipe: spec.recipe(),
            policy: spec.policy,
            intensity: spec.intensity,
            radius_dip: spec.radius_dip,
            scale: spec.scale,
            w_px: spec.w_px,
            h_px: spec.h_px,
            offset_px: spec.offset_px,
            active_rect_px: spec.active_rect_px,
            capture_shift_px: spec.capture_shift_px,
            dirty: true,
            ever_rendered: false,
            pointer_px: [0.0, 0.0],
            pointer_on: 0.0,
            hover: 0.0,
            press: 0.0,
        };
        self.shared.slots.lock().map_err(|_| "slots 锁毒化")?.push(slot);
        self.shared.signal();
        Ok(channel)
    }

    /// 主题/材质/强度/圆角变化：更新配方并标脏，下一拍重渲该表面。
    pub fn update_style(&self, channel: &Arc<SurfaceChannel>, spec: LiquidSurfaceSpec) {
        if let Ok(mut slots) = self.shared.slots.lock() {
            if let Some(s) = slots.iter_mut().find(|s| Arc::ptr_eq(&s.channel, channel)) {
                s.recipe = spec.recipe();
                s.policy = spec.policy;
                s.intensity = spec.intensity;
                s.radius_dip = spec.radius_dip;
                s.scale = spec.scale;
                // Gate 5/6：活动条/活动面板矩形（Dock 悬停展开、面板动态高度）、纹理相对窗口偏移
                // 与滑移采样偏移都是样式项，不重建纹理。
                s.offset_px = spec.offset_px;
                s.active_rect_px = spec.active_rect_px;
                s.capture_shift_px = spec.capture_shift_px;
                s.dirty = true;
                if let Ok(mut st) = self.shared.stats.lock() {
                    st.style_updates += 1;
                }
            }
        }
        self.shared.signal();
    }

    /// 指针/悬停/按压反馈：只在值真的变了时标脏，避免空转。
    #[allow(clippy::too_many_arguments)]
    pub fn set_interaction(
        &self,
        channel: &Arc<SurfaceChannel>,
        pointer_px: [f32; 2],
        pointer_on: f32,
        hover: f32,
        press: f32,
    ) {
        // 只有真的变化才 signal：宿主每拍调用时若值没变仍 signal，会让渲染线程在静置时被
        // 无意义唤醒（并让 busy 表面空转计数），破坏静置零唤醒预算。
        let mut changed_any = false;
        if let Ok(mut slots) = self.shared.slots.lock() {
            if let Some(s) = slots.iter_mut().find(|s| Arc::ptr_eq(&s.channel, channel)) {
                let changed = (s.pointer_px[0] - pointer_px[0]).abs() > 0.25
                    || (s.pointer_px[1] - pointer_px[1]).abs() > 0.25
                    || (s.pointer_on - pointer_on).abs() > 0.02
                    || (s.hover - hover).abs() > 0.02
                    || (s.press - press).abs() > 0.02;
                if changed {
                    s.pointer_px = pointer_px;
                    s.pointer_on = pointer_on;
                    s.hover = hover;
                    s.press = press;
                    s.dirty = true;
                    changed_any = true;
                    if let Ok(mut st) = self.shared.stats.lock() {
                        st.interaction_updates += 1;
                    }
                }
            }
        }
        if changed_any {
            self.shared.signal();
        }
    }

    /// 撤销表面：从注册表移除并让旧通道回退（Gfx 若还挂着会停铺液态，露出经典背板）。
    pub fn unregister(&self, channel: &Arc<SurfaceChannel>) {
        if let Ok(mut slots) = self.shared.slots.lock() {
            if let Some(idx) = slots.iter().position(|s| Arc::ptr_eq(&s.channel, channel)) {
                let s = slots.remove(idx);
                s.channel.fallback.store(true, Ordering::Release);
                let h = s.channel.handle;
                drop(s);
                let _ = unsafe { CloseHandle(HANDLE(h as *mut c_void)) };
            }
        }
        self.shared.notify();
    }
}

impl Drop for LiquidGlassRuntime {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.notify();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Ok(mut slots) = self.shared.slots.lock() {
            for s in slots.drain(..) {
                s.channel.fallback.store(true, Ordering::Release);
                let _ = unsafe { CloseHandle(HANDLE(s.channel.handle as *mut c_void)) };
            }
        }
    }
}

// ───────────────────────────── 渲染线程 ─────────────────────────────

fn create_central_device() -> std::result::Result<ID3D11Device, String> {
    unsafe {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let mut d: Option<ID3D11Device> = None;
        let mut c: Option<ID3D11DeviceContext> = None;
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
        .map_err(|e| format!("中央 D3D11CreateDevice 失败: {e:?}"))?;
        d.ok_or_else(|| "中央 D3D11 设备为空".into())
    }
}

fn adapter_luid(device: &ID3D11Device) -> Option<(u32, i32)> {
    unsafe {
        let dxgi: IDXGIDevice = device.cast().ok()?;
        let adapter = dxgi.GetAdapter().ok()?;
        let a1: IDXGIAdapter1 = adapter.cast().ok()?;
        let desc: DXGI_ADAPTER_DESC1 = a1.GetDesc1().ok()?;
        Some((desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart))
    }
}

fn tex(device: &ID3D11Device, w: u32, h: u32, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT, bind: u32) -> Result<ID3D11Texture2D> {
    let desc = full_texture_desc(w, h, format, bind);
    let mut t: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn srv(device: &ID3D11Device, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut s: Option<ID3D11ShaderResourceView> = None;
    unsafe { device.CreateShaderResourceView(t, None, Some(&mut s))? };
    s.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn rtv(device: &ID3D11Device, t: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
    let mut r: Option<ID3D11RenderTargetView> = None;
    unsafe { device.CreateRenderTargetView(t, None, Some(&mut r))? };
    r.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn cb(device: &ID3D11Device, bytes: usize) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: ((bytes + 15) / 16 * 16) as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut b: Option<ID3D11Buffer> = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut b))? };
    b.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))
}

fn upload_cb(ctx: &ID3D11DeviceContext, b: &ID3D11Buffer, bytes: &[u8]) {
    unsafe { ctx.UpdateSubresource(b, 0, None, bytes.as_ptr() as *const c_void, 0, 0) };
}

fn raw_acquire(mx: &IDXGIKeyedMutex, key: u64, ms: u32) -> windows::core::HRESULT {
    unsafe { (Interface::vtable(mx).AcquireSync)(Interface::as_raw(mx), key, ms) }
}

fn raw_release(mx: &IDXGIKeyedMutex, key: u64) -> windows::core::HRESULT {
    unsafe { (Interface::vtable(mx).ReleaseSync)(Interface::as_raw(mx), key) }
}

fn is_timeout(hr: windows::core::HRESULT) -> bool {
    hr == windows::core::HRESULT(0x102) || hr == windows::core::HRESULT(1) || hr == DXGI_ERROR_WAIT_TIMEOUT
}

// ───────────────────────────── Gate 3–6 工程加固（仅 debug / dev-hooks） ─────────────────────────────
//
// 1) 故障注入：`MC_LIQUID_INJECT`（每个进程只触发一次 one-shot，验证「失败→整类回退经典→5s 重试→恢复」）：
//    - `start-fail-once`        首次 start_with 直接 Err
//    - `register-fail-once`     首次 register 返回 Err
//    - `die-after-renders:N`    运行中累计渲染 N 个表面后模拟运行线程失败（健康检查→回退→重试）
//    - `consumer-fail-once`     首次表面渲染完成后给该表面置 consumer_failed（3s 硬错误宽限→重建）
// 2) 性能计数（`MC_LIQUID_PERF=1`）：D3D11 timestamp query 量每帧液态全部 GPU pass（霜化+表面着色）
//    耗时，并记录渲染线程单拍 CPU 工作时长；只写进 dump 的 stats.txt，不参与生产逻辑/不落盘画面。

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
mod inject {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Inject {
        StartFailOnce,
        RegisterFailOnce,
        DieAfterRenders(u64),
        ConsumerFailOnce,
    }

    pub enum AfterRender {
        None,
        ConsumerFail,
        Die(&'static str),
    }

    pub fn parse(spec: &str) -> Option<Inject> {
        let spec = spec.trim();
        match spec {
            "start-fail-once" => Some(Inject::StartFailOnce),
            "register-fail-once" => Some(Inject::RegisterFailOnce),
            "consumer-fail-once" => Some(Inject::ConsumerFailOnce),
            _ => {
                let n = spec.strip_prefix("die-after-renders:")?.trim().parse::<u64>().ok()?;
                Some(Inject::DieAfterRenders(n.max(1)))
            }
        }
    }

    fn configured() -> Option<Inject> {
        static CONFIG: OnceLock<Option<Inject>> = OnceLock::new();
        *CONFIG.get_or_init(|| {
            std::env::var("MC_LIQUID_INJECT").ok().and_then(|s| parse(&s))
        })
    }

    static FIRED: AtomicBool = AtomicBool::new(false);
    fn fire_once() -> bool {
        !FIRED.swap(true, Ordering::SeqCst)
    }

    pub fn start_fails() -> bool {
        matches!(configured(), Some(Inject::StartFailOnce)) && fire_once()
    }

    pub fn register_fails() -> bool {
        matches!(configured(), Some(Inject::RegisterFailOnce)) && fire_once()
    }

    pub fn after_render(rendered: u64) -> AfterRender {
        match configured() {
            Some(Inject::DieAfterRenders(n)) if rendered >= n && fire_once() => {
                AfterRender::Die("注入故障：运行线程在渲染若干表面后模拟失败 → 回退经典")
            }
            Some(Inject::ConsumerFailOnce) if rendered >= 1 && fire_once() => AfterRender::ConsumerFail,
            _ => AfterRender::None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_injection_specs_and_rejects_unknown() {
            assert_eq!(parse("start-fail-once"), Some(Inject::StartFailOnce));
            assert_eq!(parse(" register-fail-once "), Some(Inject::RegisterFailOnce));
            assert_eq!(parse("consumer-fail-once"), Some(Inject::ConsumerFailOnce));
            assert_eq!(parse("die-after-renders:3"), Some(Inject::DieAfterRenders(3)));
            assert_eq!(parse("die-after-renders:0"), Some(Inject::DieAfterRenders(1)));
            assert_eq!(parse("die-after-renders:abc"), None);
            assert_eq!(parse("unknown"), None);
            assert_eq!(parse(""), None);
        }
    }
}

mod perf {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Query, D3D11_ASYNC_GETDATA_DONOTFLUSH, D3D11_QUERY_DATA_TIMESTAMP_DISJOINT,
        D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP, D3D11_QUERY_TIMESTAMP_DISJOINT,
    };

    const POOL: usize = 8;

    struct QuerySet {
        disjoint: ID3D11Query,
        t0: ID3D11Query,
        t1: ID3D11Query,
        in_flight: bool,
        record: bool,
    }

    /// `MC_LIQUID_PERF=1` 时启用；D3D11 timestamp query 异步回读上一拍已完成的 GPU 耗时。
    pub struct PerfTracker {
        enabled: bool,
        pool: Vec<QuerySet>,
        next: usize,
        #[cfg_attr(not(any(debug_assertions, feature = "dev-hooks")), allow(dead_code))]
        gpu_samples: Vec<f32>,
        #[cfg_attr(not(any(debug_assertions, feature = "dev-hooks")), allow(dead_code))]
        pub cpu_samples: Vec<f32>,
    }

    impl PerfTracker {
        pub fn new(device: &ID3D11Device) -> Self {
            // 仅 debug / dev-hooks 允许启用；正式 release 连环境变量字符串都不编入。
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let enabled = std::env::var_os("MC_LIQUID_PERF").is_some();
            #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
            let enabled = false;
            let mut pool = Vec::new();
            if enabled {
                for _ in 0..POOL {
                    if let (Some(disjoint), Some(t0), Some(t1)) = (
                        make_query(device, D3D11_QUERY_TIMESTAMP_DISJOINT),
                        make_query(device, D3D11_QUERY_TIMESTAMP),
                        make_query(device, D3D11_QUERY_TIMESTAMP),
                    ) {
                        pool.push(QuerySet {
                            disjoint,
                            t0,
                            t1,
                            in_flight: false,
                            record: false,
                        });
                    }
                }
            }
            let enabled = enabled && pool.len() == POOL;
            Self {
                enabled,
                pool,
                next: 0,
                gpu_samples: Vec::new(),
                cpu_samples: Vec::new(),
            }
        }

        pub fn begin(&mut self, ctx: &ID3D11DeviceContext) -> Option<usize> {
            if !self.enabled {
                return None;
            }
            let mut picked = None;
            for k in 0..self.pool.len() {
                let i = (self.next + k) % self.pool.len();
                if !self.pool[i].in_flight {
                    picked = Some(i);
                    break;
                }
            }
            let i = picked?;
            let s = &self.pool[i];
            unsafe {
                ctx.Begin(&s.disjoint);
                // D3D11 timestamp query 用 End 打点（不是 Begin/End 对）。
                ctx.End(&s.t0);
            }
            Some(i)
        }

        pub fn end(&mut self, ctx: &ID3D11DeviceContext, idx: usize, record: bool) {
            let s = &mut self.pool[idx];
            unsafe {
                ctx.End(&s.t1);
                ctx.End(&s.disjoint);
                // 必须立即 Flush：否则 End(t1) 会留在驱动命令缓冲里，等下一拍别的命令才提交，
                // GPU 时间戳会把中间的等待（帧间隔/重试）算进 pass 耗时（曾把 0.02ms 误报成 4.7ms）。
                ctx.Flush();
            }
            s.record = record;
            s.in_flight = true;
            self.next = (idx + 1) % self.pool.len();
        }

        /// 异步非阻塞回读（DONOTFLUSH）：查询完成才取数，未完成下一拍再看。
        pub fn poll(&mut self, ctx: &ID3D11DeviceContext) {
            if !self.enabled {
                return;
            }
            for s in &mut self.pool {
                if !s.in_flight {
                    continue;
                }
                unsafe {
                    let mut d: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = std::mem::zeroed();
                    if !raw_get_data(
                        ctx,
                        &s.disjoint,
                        &mut d as *mut _ as *mut c_void,
                        std::mem::size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                    ) {
                        continue;
                    }
                    let mut t0 = 0u64;
                    let mut t1 = 0u64;
                    if !raw_get_data(ctx, &s.t0, &mut t0 as *mut _ as *mut c_void, 8)
                        || !raw_get_data(ctx, &s.t1, &mut t1 as *mut _ as *mut c_void, 8)
                    {
                        continue;
                    }
                    s.in_flight = false;
                    if s.record && !d.Disjoint.as_bool() && d.Frequency > 0 && t1 >= t0 {
                        let ms = (t1 - t0) as f64 * 1000.0 / d.Frequency as f64;
                        self.gpu_samples.push(ms as f32);
                    }
                }
            }
        }

        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        pub fn summary(
            &self,
            st: &LiquidRuntimeStats,
            cur_interval_ms: Option<i64>,
            thread_cpu_ms: f64,
        ) -> String {
            let mut out = format!(
                "frames_arrived={}\nframes_changed={}\nsurface_renders={}\nsurfaces_registered={}\nidle_frames_skipped={}\nfrost_blur_passes={}\nstyle_updates={}\ninteraction_updates={}\nproducer_timeouts={}\nhealthy={}\nfallback_surfaces={}\n",
                st.frames_arrived,
                st.frames_changed,
                st.surface_renders,
                st.surfaces_registered,
                st.idle_frames_skipped,
                st.frost_blur_passes,
                st.style_updates,
                st.interaction_updates,
                st.producer_timeouts,
                st.healthy,
                st.fallback_surfaces,
            );
            if let Some(ms) = cur_interval_ms {
                out.push_str(&format!("cur_interval_ms={ms}\n"));
            }
            out.push_str(&format!("last_error={}\n", st.last_error));
            out.push_str(&format!("runtime_thread_cpu_ms={thread_cpu_ms:.3}\n"));
            out.push_str("perf_enabled=");
            out.push_str(if self.enabled { "true\n" } else { "false\n" });
            let stats = |name: &str, samples: &[f32]| -> String {
                if samples.is_empty() {
                    return format!("perf_{name}_samples=0\nperf_{name}_p50_ms=0\nperf_{name}_p95_ms=0\nperf_{name}_max_ms=0\n");
                }
                let mut v = samples.to_vec();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let p = |q: f32| v[((v.len() - 1) as f32 * q) as usize];
                format!(
                    "perf_{name}_samples={}\nperf_{name}_p50_ms={:.3}\nperf_{name}_p95_ms={:.3}\nperf_{name}_max_ms={:.3}\n",
                    v.len(),
                    p(0.50),
                    p(0.95),
                    v[v.len() - 1]
                )
            };
            out.push_str(&stats("gpu", &self.gpu_samples));
            out.push_str(&stats("cpu", &self.cpu_samples));
            out
        }
    }

    fn make_query(
        device: &ID3D11Device,
        kind: windows::Win32::Graphics::Direct3D11::D3D11_QUERY,
    ) -> Option<ID3D11Query> {
        let desc = D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 };
        let mut q: Option<ID3D11Query> = None;
        unsafe { device.CreateQuery(&desc, Some(&mut q)).ok()? };
        q
    }

    fn raw_get_data(
        ctx: &ID3D11DeviceContext,
        q: &ID3D11Query,
        data: *mut c_void,
        size: u32,
    ) -> bool {
        unsafe {
            let hr = (Interface::vtable(ctx).GetData)(
                Interface::as_raw(ctx),
                Interface::as_raw(q),
                data,
                size,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            );
            hr.0 == 0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_fs(
    ctx: &ID3D11DeviceContext,
    vs: &ID3D11VertexShader,
    ps: &ID3D11PixelShader,
    cb: &ID3D11Buffer,
    rtv: &ID3D11RenderTargetView,
    srvs: &[ID3D11ShaderResourceView],
    sampler: &ID3D11SamplerState,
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
        ctx.RSSetViewports(Some(&[vp]));
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.VSSetShader(vs, None);
        ctx.PSSetShader(ps, None);
        let cbs = [Some(cb.clone())];
        ctx.VSSetConstantBuffers(0, Some(&cbs));
        ctx.PSSetConstantBuffers(0, Some(&cbs));
        let srv_opts: Vec<Option<ID3D11ShaderResourceView>> = srvs.iter().cloned().map(Some).collect();
        if !srv_opts.is_empty() {
            ctx.PSSetShaderResources(0, Some(&srv_opts));
        }
        let samplers = [Some(sampler.clone())];
        ctx.PSSetSamplers(0, Some(&samplers));
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.Draw(3, 0);
    }
}

/// 对本进程**当前全部顶层窗口**应用 `WDA_EXCLUDEFROMCAPTURE`；返回是否全部成功。
///
/// 每次都重新枚举并重新设置（不维护易错的 seen 集合）：窗口销毁后 HWND 可能被复用，
/// 只对「新 HWND」设置会漏掉复用句柄的新窗口，留下自采样窗口。
fn exclude_own_windows() -> std::result::Result<(), String> {
    struct Fail {
        class: [u16; 64],
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let fail = &mut *(lparam.0 as *mut Fail);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // 只要求当前**可见**的自有顶窗必须 WDA 成功（不可见窗口不参与合成/捕获；某些
        // 系统辅助/隐藏窗对 SetWindowDisplayAffinity 返回失败，不应因此整类回退）。
        // 隐藏窗之后一旦显示，下一次 200ms 周期枚举会把它按可见窗校验/设置。
        if pid == GetCurrentProcessId() && IsWindowVisible(hwnd).as_bool() {
            let mut buf = [0u16; 64];
            let n = (GetClassNameW(hwnd, &mut buf).max(0) as usize).min(64);
            let class = String::from_utf16_lossy(&buf[..n]);
            // 伪控制台窗口（重定向 stdio 的测试启动器才会创建，不是产品 UI 窗）不支持 WDA，
            // 也不出现在桌面合成/捕获里，跳过；其余任何可见自有顶窗排除失败都整类回退。
            if class != "PseudoConsoleWindow"
                && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err()
                && fail.class[0] == 0
            {
                fail.class[..n].copy_from_slice(&buf[..n]);
            }
        }
        BOOL(1)
    }
    let mut fail = Fail { class: [0; 64] };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut fail as *mut Fail as isize));
    }
    if fail.class[0] == 0 {
        Ok(())
    } else {
        let n = fail.class.iter().position(|&c| c == 0).unwrap_or(64);
        Err(format!(
            "WDA 排除自有可见顶层窗失败（class={}）→ 回退经典",
            String::from_utf16_lossy(&fail.class[..n])
        ))
    }
}

struct Capture {
    _session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    _item: GraphicsCaptureItem,
    _on_frame: TypedEventHandler<Direct3D11CaptureFramePool, windows::core::IInspectable>,
    _on_closed: TypedEventHandler<GraphicsCaptureItem, windows::core::IInspectable>,
    _frame_token: i64,
    _closed_token: i64,
    _rt_device: IDirect3DDevice,
}

struct ThreadGpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    blur_ps_decode: ID3D11PixelShader,
    blur_ps_linear: ID3D11PixelShader,
    surface_ps: ID3D11PixelShader,
    probe_ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blur_cb: ID3D11Buffer,
    surface_cb: ID3D11Buffer,
    probe_cb: ID3D11Buffer,
    capture_tex: ID3D11Texture2D,
    capture_srv: ID3D11ShaderResourceView,
    temp_tex: ID3D11Texture2D,
    temp_srv: ID3D11ShaderResourceView,
    temp_rtv: ID3D11RenderTargetView,
    _frost_tex: ID3D11Texture2D,
    frost_srv: ID3D11ShaderResourceView,
    frost_rtv: ID3D11RenderTargetView,
    _edge_frost_tex: ID3D11Texture2D,
    edge_frost_srv: ID3D11ShaderResourceView,
    edge_frost_rtv: ID3D11RenderTargetView,
    probe_tex: ID3D11Texture2D,
    _probe_srv: ID3D11ShaderResourceView,
    probe_rtv: ID3D11RenderTargetView,
    probe_staging: ID3D11Texture2D,
}

fn setup_thread_gpu(shared: &Arc<Shared>) -> std::result::Result<(ThreadGpu, Capture), String> {
    let device = shared.central_device.clone();
    let ctx = unsafe { device.GetImmediateContext() }.map_err(|e| format!("GetImmediateContext: {e:?}"))?;
    let mw = shared.monitor_size[0];
    let mh = shared.monitor_size[1];
    let e2 = |what: &str, e: windows::core::Error| format!("{what}: {e:?}");
    let vs = create_fullscreen_vs(&device).map_err(|e| e2("VS", e))?;
    let blur_ps_decode = create_blur_ps(&device, true).map_err(|e| e2("blur decode PS", e))?;
    let blur_ps_linear = create_blur_ps(&device, false).map_err(|e| e2("blur linear PS", e))?;
    let surface_ps = create_surface_ps(&device, false).map_err(|e| e2("surface PS", e))?;
    let probe_ps = create_probe_ps(&device).map_err(|e| e2("probe PS", e))?;
    let sampler = create_linear_clamp_sampler(&device).map_err(|e| e2("sampler", e))?;
    let blur_cb = cb(&device, 32).map_err(|e| e2("blur cb", e))?;
    let surface_cb = cb(&device, 192).map_err(|e| e2("surface cb", e))?;
    let probe_cb = cb(&device, 16).map_err(|e| e2("probe cb", e))?;
    let rt_bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
    let capture_tex = tex(&device, mw, mh, DXGI_FORMAT_B8G8R8A8_UNORM, rt_bind).map_err(|e| e2("capture tex", e))?;
    let capture_srv = srv(&device, &capture_tex).map_err(|e| e2("capture srv", e))?;
    let temp_tex = tex(&device, mw, mh, DXGI_FORMAT_R32G32B32A32_FLOAT, rt_bind).map_err(|e| e2("temp tex", e))?;
    let temp_srv = srv(&device, &temp_tex).map_err(|e| e2("temp srv", e))?;
    let temp_rtv = rtv(&device, &temp_tex).map_err(|e| e2("temp rtv", e))?;
    let frost_tex = tex(&device, mw, mh, DXGI_FORMAT_R32G32B32A32_FLOAT, rt_bind).map_err(|e| e2("frost tex", e))?;
    let frost_srv = srv(&device, &frost_tex).map_err(|e| e2("frost srv", e))?;
    let frost_rtv = rtv(&device, &frost_tex).map_err(|e| e2("frost rtv", e))?;
    let edge_frost_tex = tex(&device, mw, mh, DXGI_FORMAT_R32G32B32A32_FLOAT, rt_bind).map_err(|e| e2("edge frost tex", e))?;
    let edge_frost_srv = srv(&device, &edge_frost_tex).map_err(|e| e2("edge frost srv", e))?;
    let edge_frost_rtv = rtv(&device, &edge_frost_tex).map_err(|e| e2("edge frost rtv", e))?;
    let probe_tex = tex(&device, PROBE_W, PROBE_H, DXGI_FORMAT_R32G32B32A32_FLOAT, rt_bind).map_err(|e| e2("probe tex", e))?;
    let probe_srv = srv(&device, &probe_tex).map_err(|e| e2("probe srv", e))?;
    let probe_rtv = rtv(&device, &probe_tex).map_err(|e| e2("probe rtv", e))?;
    let probe_desc = D3D11_TEXTURE2D_DESC {
        Width: PROBE_W,
        Height: PROBE_H,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut ps: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&probe_desc, None, Some(&mut ps)) }.map_err(|e| e2("probe staging", e))?;
    let probe_staging = ps.ok_or("probe staging 无返回")?;
    let gpu = ThreadGpu {
        device: device.clone(),
        ctx,
        vs,
        blur_ps_decode,
        blur_ps_linear,
        surface_ps,
        probe_ps,
        sampler,
        blur_cb,
        surface_cb,
        probe_cb,
        capture_tex,
        capture_srv,
        temp_tex,
        temp_srv,
        temp_rtv,
        _frost_tex: frost_tex,
        frost_srv,
        frost_rtv,
        _edge_frost_tex: edge_frost_tex,
        edge_frost_srv,
        edge_frost_rtv,
        probe_tex: probe_tex.clone(),
        _probe_srv: probe_srv,
        probe_rtv,
        probe_staging,
    };
    // WGC 主屏捕获
    let capture = (|| -> std::result::Result<Capture, String> {
        unsafe {
            let interop: IGraphicsCaptureItemInterop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(|e| e2("GraphicsCaptureItem factory", e))?;
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let item: GraphicsCaptureItem = interop.CreateForMonitor(mon).map_err(|e| e2("CreateForMonitor", e))?;
            let size = item.Size().map_err(|e| e2("item.Size", e))?;
            let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| e2("IDXGIDevice", e))?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev).map_err(|e| e2("CreateDirect3D11DeviceFromDXGIDevice", e))?;
            let rt_device: IDirect3DDevice = inspectable.cast().map_err(|e| e2("IDirect3DDevice", e))?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &rt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )
            .map_err(|e| e2("CreateFreeThreaded", e))?;
            let session = pool.CreateCaptureSession(&item).map_err(|e| e2("CreateCaptureSession", e))?;
            // 关键安全/节流属性必须成功：任何一项失败都整类回退经典（不带着黄边/光标/无节流上线）。
            session
                .SetIsCursorCaptureEnabled(false)
                .map_err(|e| e2("SetIsCursorCaptureEnabled(false)", e))?;
            session
                .SetIsBorderRequired(false)
                .map_err(|e| e2("SetIsBorderRequired(false)", e))?;
            let _ = session.SetDirtyRegionMode(windows::Graphics::Capture::GraphicsCaptureDirtyRegionMode::ReportOnly);
            session
                .SetMinUpdateInterval(TimeSpan { Duration: IDLE_INTERVAL_MS * 10_000 })
                .map_err(|e| e2("SetMinUpdateInterval(500ms)", e))?;
            let shared_frame = shared.clone();
            let on_frame = TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
                move |_pool, _sender| {
                    {
                        let mut st = shared_frame.stats.lock().unwrap();
                        st.frames_arrived += 1;
                    }
                    shared_frame.signal();
                    Ok(())
                },
            );
            let shared_closed = shared.clone();
            let on_closed = TypedEventHandler::<GraphicsCaptureItem, windows::core::IInspectable>::new(
                move |_item, _sender| {
                    shared_closed.stop.store(true, Ordering::Release);
                    shared_closed.record_error("WGC 捕获项已关闭（显示器变化/会话结束）→ 回退经典".into());
                    shared_closed.notify();
                    Ok(())
                },
            );
            let frame_token = pool.FrameArrived(&on_frame).map_err(|e| e2("FrameArrived", e))?;
            let closed_token = item.Closed(&on_closed).map_err(|e| e2("item.Closed", e))?;
            session.StartCapture().map_err(|e| e2("StartCapture", e))?;
            Ok(Capture {
                _session: session,
                pool,
                _item: item,
                _on_frame: on_frame,
                _on_closed: on_closed,
                _frame_token: frame_token,
                _closed_token: closed_token,
                _rt_device: rt_device,
            })
        }
    })()?;
    Ok((gpu, capture))
}

/// 用指定 SRV 跑一次 64×36 变化探针，返回 `Some((changed, proxy))`；Map 失败返回 `None`。
fn probe_from_srv(
    gpu: &ThreadGpu,
    src: &ID3D11ShaderResourceView,
    monitor_size: [u32; 2],
    prev: Option<&[[f32; 3]]>,
) -> Option<(bool, Vec<[f32; 3]>)> {
    let mut pb = [0u8; 16];
    put4(
        &mut pb,
        0,
        [
            PROBE_W as f32,
            PROBE_H as f32,
            monitor_size[0] as f32,
            monitor_size[1] as f32,
        ],
    );
    upload_cb(&gpu.ctx, &gpu.probe_cb, &pb);
    draw_fs(
        &gpu.ctx,
        &gpu.vs,
        &gpu.probe_ps,
        &gpu.probe_cb,
        &gpu.probe_rtv,
        &[src.clone()],
        &gpu.sampler,
        PROBE_W,
        PROBE_H,
    );
    unsafe { gpu.ctx.CopyResource(&gpu.probe_staging, &gpu.probe_tex) };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    if unsafe { gpu.ctx.Map(&gpu.probe_staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.is_err() {
        return None;
    }
    let mut proxy: Vec<[f32; 3]> = Vec::with_capacity((PROBE_W * PROBE_H) as usize);
    for y in 0..PROBE_H {
        let row = unsafe {
            std::slice::from_raw_parts(
                (mapped.pData as *const u8).add(y as usize * mapped.RowPitch as usize),
                PROBE_W as usize * 16,
            )
        };
        for x in 0..PROBE_W as usize {
            let base = x * 16;
            let f = |o: usize| f32::from_le_bytes(row[base + o..base + o + 4].try_into().unwrap());
            // 每格保留 RGB 三通道：等亮度色相变化也能检出（不再只算亮度均值）。
            proxy.push([f(0), f(4), f(8)]);
        }
    }
    unsafe { gpu.ctx.Unmap(&gpu.probe_staging, 0) };
    let changed = match prev {
        None => true,
        Some(prev) => {
            let mut sum = 0.0f32;
            let mut maxd = 0.0f32;
            for (a, b) in prev.iter().zip(proxy.iter()) {
                let d = (a[0] - b[0])
                    .abs()
                    .max((a[1] - b[1]).abs())
                    .max((a[2] - b[2]).abs());
                sum += d;
                maxd = maxd.max(d);
            }
            // 单格显著变化（局部小窗/图标/时钟跳字/纯色相切换）或整体平均变化都算变。
            maxd > PROBE_MAX_CELL_THRESHOLD || sum / prev.len().max(1) as f32 > PROBE_MEAN_THRESHOLD
        }
    };
    Some((changed, proxy))
}

fn set_startup(shared: &Shared, res: std::result::Result<(), String>) {
    if let Ok(mut s) = shared.startup.lock() {
        *s = Some(res);
    }
    shared.notify();
}

fn render_thread(shared: Arc<Shared>, exclude_all_own: bool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let result = (|| -> std::result::Result<(), String> {
        // 先对本进程全部顶层窗设 WDA，**再**创建/启动 WGC 会话（StartCapture 之后才开始出帧）。
        // 任何自有窗排除失败 → 不启动捕获，整类回退经典（防止自采样递归）。
        // 仅「临时菜单表面」模式跳过批量排除：新表面 register() 时逐个设 WDA（见 start_for_menus）。
        if exclude_all_own {
            exclude_own_windows()?;
        }
        let (gpu, capture) = setup_thread_gpu(&shared)?;
        let mut perf = perf::PerfTracker::new(&gpu.device);
        let _ = unsafe { gpu.device.GetDeviceRemovedReason() };
        shared.healthy.store(true, Ordering::Release);
        set_startup(&shared, Ok(()));
        if exclude_all_own {
            crate::mlog!(
                "液态玻璃运行时已启动：主屏 {}x{}，WDA 已排除全部自有顶层窗（先于 StartCapture）",
                shared.monitor_size[0],
                shared.monitor_size[1]
            );
        } else {
            crate::mlog!(
                "液态玻璃运行时已启动（菜单表面模式）：主屏 {}x{}，按表面逐个 WDA 排除",
                shared.monitor_size[0],
                shared.monitor_size[1]
            );
        }
        run_loop(&shared, &gpu, &capture, exclude_all_own, &mut perf);
        // 退出：会话由 Capture Drop 关闭
        let _ = &capture.pool;
        Ok(())
    })();
    shared.healthy.store(false, Ordering::Release);
    if let Err(e) = &result {
        shared.record_error(e.clone());
        if shared.startup.lock().map(|s| s.is_none()).unwrap_or(false) {
            set_startup(&shared, Err(e.clone()));
        }
    }
    if let Ok(slots) = shared.slots.lock() {
        for s in slots.iter() {
            s.channel.fallback.store(true, Ordering::Release);
        }
    }
    crate::mlog!("液态玻璃运行时线程退出（回退经典背板）");
}

fn run_loop(
    shared: &Arc<Shared>,
    gpu: &ThreadGpu,
    capture: &Capture,
    exclude_all_own: bool,
    perf: &mut perf::PerfTracker,
) {
    let mut prev_proxy: Option<Vec<[f32; 3]>> = None;
    let mut have_capture = false;
    let mut active_until = Instant::now() + Duration::from_secs(2);
    let mut last_activity = Instant::now();
    let mut cur_interval_ms = IDLE_INTERVAL_MS;
    let mut frost_heavy_sigma: Option<f32> = None;
    let mut frost_light_sigma: Option<f32> = None;
    let mut last_housekeeping = Instant::now();
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    let mut first_dump_done = false;
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    let mut surface_dump_done: Vec<isize> = Vec::new();
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    let dump_dir = std::env::var_os("MC_LIQUID_DUMP_DIR").map(std::path::PathBuf::from);
    // `MC_LIQUID_STATS_ONLY=1`：仍写 stats.txt，但不落任何画面帧（性能测量不受 staging 读回/写盘污染）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    let dump_tex = dump_dir.is_some() && std::env::var_os("MC_LIQUID_STATS_ONLY").is_none();
    let mut last_health_check = Instant::now();
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    let mut renders_this_runtime: u64 = 0;

    loop {
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        // 等到帧信号 / 注册变更 / 16ms（实时）或 100ms（静置轮询守卫）
        {
            let g = shared.wake_lock.lock().unwrap();
            if !shared.frame_signal.load(Ordering::Acquire) && !shared.stop.load(Ordering::Acquire) {
                let wait = if Instant::now() < active_until { 8 } else { 100 };
                let _ = shared.wake.wait_timeout(g, Duration::from_millis(wait));
            }
        }
        let woke_by_frame = shared.frame_signal.swap(false, Ordering::Acquire);
        let t_loop = Instant::now();
        perf.poll(&gpu.ctx);

        // 1) 取走 WGC 最新帧（先不拷贝：静置帧只做 64×36 探针，确认变化后才拷进 capture_tex）
        let mut got_frame = false;
        let mut probe_frame: Option<Direct3D11CaptureFrame> = None;
        let mut probe_tex: Option<ID3D11Texture2D> = None;
        if woke_by_frame {
            for _ in 0..4 {
                let frame = match capture.pool.TryGetNextFrame() {
                    Ok(f) => f,
                    Err(_) => break,
                };
                let surface = match frame.Surface() {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let access: IDirect3DDxgiInterfaceAccess = match surface.cast() {
                    Ok(a) => a,
                    Err(_) => continue,
                };
                let ftex: ID3D11Texture2D = match unsafe { access.GetInterface() } {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                // 只保留最新一帧（旧帧在此处释放回 WGC 帧池）；帧对象保持存活到探针/拷贝结束。
                probe_frame = Some(frame);
                probe_tex = Some(ftex);
                got_frame = true;
            }
        }

        // 2) 变化探针：64×36 派生摘要 → 仅判断「有没有变」
        let mut changed = false;
        if got_frame {
            let frame_tex = probe_tex
                .as_ref()
                .expect("got_frame 时必有 probe_tex")
                .clone();
            let mut copied = false;
            // 直接从 WGC 帧纹理建 SRV 做探针：静置帧不再 CopyResource 整张 1920×1080（8MB）
            // + Flush，只在确认 changed 后拷贝到 capture_tex 供霜化/表面着色使用。
            let probe_res = match srv(&gpu.device, &frame_tex) {
                Ok(frame_srv) => probe_from_srv(&gpu, &frame_srv, shared.monitor_size, prev_proxy.as_deref()),
                Err(_) => None,
            };
            let probe_res = match probe_res {
                Some(r) => Some(r),
                None => {
                    // WGC 帧纹理不可作 SRV（或映射失败）：回退为拷到 capture_tex 再用 capture_srv 探一次。
                    if srv(&gpu.device, &frame_tex).is_err() {
                        unsafe {
                            gpu.ctx.CopyResource(&gpu.capture_tex, &frame_tex);
                            gpu.ctx.Flush();
                        }
                        copied = true;
                        probe_from_srv(&gpu, &gpu.capture_srv, shared.monitor_size, prev_proxy.as_deref())
                    } else {
                        None
                    }
                }
            };
            match probe_res {
                Some((ch, proxy)) => {
                    changed = ch;
                    if changed {
                        prev_proxy = Some(proxy);
                    }
                }
                None => {
                    // 映射失败：保守按有变化处理（最多多跑一次 pass）
                    changed = true;
                }
            }
            if changed && !copied {
                unsafe {
                    gpu.ctx.CopyResource(&gpu.capture_tex, &frame_tex);
                    gpu.ctx.Flush();
                }
            }
            if changed {
                have_capture = true;
            }
            // 帧对象必须在探针/拷贝完成后才释放：显式 drop 让意图清晰。
            drop(probe_frame);
        }

        // 3) 周期性综合维护：WDA 兜底排除 + 设备/健康检查
        let now = Instant::now();
        if now.duration_since(last_housekeeping) >= Duration::from_millis(200) {
            if exclude_all_own {
                if let Err(e) = exclude_own_windows() {
                    shared.record_error(e);
                    break;
                }
            }
            last_housekeeping = now;
        }
        if now.duration_since(last_health_check) >= Duration::from_millis(500) {
            last_health_check = now;
            if unsafe { gpu.device.GetDeviceRemovedReason() }.is_err() {
                shared.record_error("中央 D3D 设备丢失 → 回退经典".into());
                break;
            }
        }
        if changed {
            frost_heavy_sigma = None;
            frost_light_sigma = None;
            active_until = now + Duration::from_secs(2);
            last_activity = now;
            if let Ok(mut st) = shared.stats.lock() {
                st.frames_changed += 1;
            }
        }

        // 4) 表面渲染（仅 changed 或表面 dirty 时）
        let mut any_rendered = false;
        {
            let mut slots = match shared.slots.lock() {
                Ok(s) => s,
                Err(_) => break,
            };
            // 至少取到过一帧捕获才允许渲染（避免用未初始化捕获帧闪黑玻璃）；dirty 重试
            // 不再依赖 frost_sigma.is_some()——changed 帧被隐藏/尺寸不符跳过并清空 frost 后，
            // 下一拍 dirty 仍须能重新 blur+渲染（独立验收 R-1）。
            //
            // Gate 5：Dock 的霜化 σ（Clear 8.0 / Deep 9.0）与九卡（9.5 / 10.5）不同。
            // 按 σ 从小到大排序候选表面，让同 σ 的表面连续渲染、共享一次高斯霜化；
            // 否则 9 卡与 Dock 交错会让每张卡都重跑一次 blur（最多 10 次/帧）。
            let mut order: Vec<usize> = (0..slots.len())
                .filter(|&i| {
                    let s = &slots[i];
                    (changed || s.dirty || !s.ever_rendered) && have_capture
                })
                .collect();
            order.sort_by(|&a, &b| {
                let ka = (
                    slots[a].recipe.frost_sigma_dip * slots[a].scale,
                    slots[a].recipe.edge_frost_sigma_dip * slots[a].scale,
                );
                let kb = (
                    slots[b].recipe.frost_sigma_dip * slots[b].scale,
                    slots[b].recipe.edge_frost_sigma_dip * slots[b].scale,
                );
                ka.0.partial_cmp(&kb.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| ka.1.partial_cmp(&kb.1).unwrap_or(std::cmp::Ordering::Equal))
            });
            // GPU 计时在拿到第一个 key 之后才开始：避免把 keyed mutex 等消费端归还 key 的等待
            // 算进「液态 pass」耗时（pass 本身只包含霜化 + 表面着色提交）。
            let mut perf_idx: Option<usize> = None;
            for slot_idx in order {
                let slot = &mut slots[slot_idx];
                let hwnd = HWND(slot.hwnd as *mut c_void);
                unsafe {
                    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                        // 隐藏/最小化：保留 dirty，可见后重试（不能丢变化帧）。
                        slot.dirty = true;
                        continue;
                    }
                }
                let mut win_rect = RECT::default();
                if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
                    slot.dirty = true;
                    continue;
                }
                // 纹理在屏幕上的静态矩形 = 窗口矩形 + 纹理相对窗口的偏移（整窗表面偏移为 0）。
                // Dock 的窗口含顶部预留，玻璃条纹理只占底部一条，不能拿窗口尺寸和纹理尺寸比较。
                let rect = RECT {
                    left: win_rect.left + slot.offset_px[0],
                    top: win_rect.top + slot.offset_px[1],
                    right: win_rect.left + slot.offset_px[0] + slot.w_px as i32,
                    bottom: win_rect.top + slot.offset_px[1] + slot.h_px as i32,
                };
                let origin = [shared.monitor_rect.left, shared.monitor_rect.top];
                // 实际玻璃区域（活动矩形）必须完整在主屏内（Gate 3 单屏；跨屏/越界 surface 走经典，
                // 回到屏内后自动恢复）。Gate 6：动态高度面板的固定最大纹理可在窗口上方超出屏幕/窗口，
                // 只要当前活动面板矩形在屏内即可（越界部分由 shader 输出透明 + 采样 clamp）。
                let active = lg::resolve_active_rect(slot.active_rect_px, slot.w_px as f32, slot.h_px as f32);
                let act_l = rect.left + active[0].floor() as i32;
                let act_t = rect.top + active[1].floor() as i32;
                let act_r = rect.left + active[2].ceil() as i32;
                let act_b = rect.top + active[3].ceil() as i32;
                if act_l < shared.monitor_rect.left
                    || act_t < shared.monitor_rect.top
                    || act_r > shared.monitor_rect.right
                    || act_b > shared.monitor_rect.bottom
                {
                    slot.channel.fallback.store(true, Ordering::Release);
                    slot.dirty = true;
                    continue;
                }
                let uniforms = slot.make_uniforms(&rect, origin, shared.monitor_size);
                // 非阻塞尝试（timeout=0）：key=1 表示上一帧已产出但消费端（Gfx 未绘制/被遮挡/
                // 最小化/暂未重画）还没取走。这不是故障：保留 dirty，下一拍再试，绝不累计失败；
                // 消费端下次 begin() 会 Acquire(1)/Release(0) 归还 key=0 后本帧继续（N-1 修复）。
                // **先拿 key 再跑高斯霜化**：busy 重试只花一次 AcquireSync，不重复跑 blur
                // （否则 Dock(σ8/9) 与九卡(σ9.5/10.5) 交错重试时每次都会切 σ 重算霜化）。
                let hr = raw_acquire(&slot.shared_mx, 0, 0);
                if hr.0 != 0 {
                    slot.dirty = true;
                    if is_timeout(hr) {
                        // 消费端尚未取走上一帧：延后重试（busy 计数，不算失败）。
                        if let Ok(mut st) = shared.stats.lock() {
                            st.producer_timeouts += 1;
                        }
                    } else {
                        // 非超时的硬错误：整类回退（线程退出后全部通道 fallback + 宿主 stop_all/重试）。
                        slot.dirty = false;
                        shared.record_error(format!("AcquireSync 失败 HRESULT=0x{:08X} → 回退经典", hr.0 as u32));
                        shared.stop.store(true, Ordering::Release);
                    }
                    continue;
                }
                if perf_idx.is_none() {
                    perf_idx = perf.begin(&gpu.ctx);
                }
                // 双档霜化缓存按 σ 复用：changed 时已把两者置空；候选已按 (heavy σ, light σ)
                // 排序，同值表面共享一次 2D blur，不同值各跑一次。
                let heavy_sigma_px = slot.recipe.frost_sigma_dip * slot.scale;
                let need_heavy = frost_heavy_sigma
                    .map(|s| (s - heavy_sigma_px).abs() > 1e-4)
                    .unwrap_or(true);
                if need_heavy {
                    if gpu_blur(gpu, heavy_sigma_px, FrostTier::Heavy).is_err() {
                        let _ = raw_release(&slot.shared_mx, 0);
                        shared.record_error("体部霜化 GPU pass 失败 → 回退经典".into());
                        shared.stop.store(true, Ordering::Release);
                        break;
                    }
                    frost_heavy_sigma = Some(heavy_sigma_px);
                    if let Ok(mut st) = shared.stats.lock() {
                        st.frost_blur_passes += 1;
                    }
                }
                let light_sigma_px = slot.recipe.edge_frost_sigma_dip * slot.scale;
                let need_light = frost_light_sigma
                    .map(|s| (s - light_sigma_px).abs() > 1e-4)
                    .unwrap_or(true);
                if need_light {
                    if gpu_blur(gpu, light_sigma_px, FrostTier::Light).is_err() {
                        let _ = raw_release(&slot.shared_mx, 0);
                        shared.record_error("边缘轻霜 GPU pass 失败 → 回退经典".into());
                        shared.stop.store(true, Ordering::Release);
                        break;
                    }
                    frost_light_sigma = Some(light_sigma_px);
                    if let Ok(mut st) = shared.stats.lock() {
                        st.frost_blur_passes += 1;
                    }
                }
                let mut ub = [0u8; 192];
                for (gi, g) in [uniforms.g0, uniforms.g1, uniforms.g2, uniforms.g3, uniforms.g4, uniforms.g5, uniforms.g6, uniforms.g7, uniforms.g8, uniforms.g9, uniforms.g10, uniforms.g11].iter().enumerate() {
                    put4(&mut ub, gi * 16, *g);
                }
                upload_cb(&gpu.ctx, &gpu.surface_cb, &ub);
                draw_fs(&gpu.ctx, &gpu.vs, &gpu.surface_ps, &gpu.surface_cb, &slot.rtv, &[gpu.capture_srv.clone(), gpu.frost_srv.clone(), gpu.edge_frost_srv.clone()], &gpu.sampler, slot.w_px, slot.h_px);
                unsafe {
                    gpu.ctx.Flush();
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Some(dir) = dump_dir.as_ref().filter(|_| dump_tex) {
                    if !surface_dump_done.contains(&slot.hwnd) {
                        surface_dump_done.push(slot.hwnd);
                        // 必须在持锁（key 0）期间读回共享纹理，否则 keyed mutex 保护下拷贝无效。
                        let name = format!("surface_shared_frame_{slot_idx}");
                        let _ = dump_texture_bgra(gpu, &slot.shared_tex, dir, &name);
                    }
                }
                let rel = raw_release(&slot.shared_mx, 1);
                if rel.0 != 0 {
                    slot.dirty = false;
                    shared.record_error(format!("ReleaseSync 失败 HRESULT=0x{:08X} → 回退经典", rel.0 as u32));
                    shared.stop.store(true, Ordering::Release);
                    break;
                }
                slot.channel.fallback.store(false, Ordering::Release);
                slot.channel.serial.fetch_add(1, Ordering::Release);
                slot.dirty = false;
                slot.ever_rendered = true;
                any_rendered = true;
                if let Ok(mut st) = shared.stats.lock() {
                    st.surface_renders += 1;
                    st.last_error.clear();
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                {
                    renders_this_runtime += 1;
                    match inject::after_render(renders_this_runtime) {
                        inject::AfterRender::None => {}
                        inject::AfterRender::ConsumerFail => {
                            slot.channel.consumer_failed.store(true, Ordering::Release);
                            crate::mlog!("液态玻璃注入故障：表面消费端硬错误 → 宿主应在 3s 后重建（one-shot）");
                        }
                        inject::AfterRender::Die(msg) => {
                            shared.record_error(msg.to_string());
                            shared.stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
                // dev-hooks 证据：落一份捕获帧原始 BGRA（仅当显式设 MC_LIQUID_DUMP_DIR；生产不设）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Some(dir) = dump_dir.as_ref().filter(|_| dump_tex) {
                    if !first_dump_done {
                        first_dump_done = true;
                        let _ = dump_capture_frame(gpu, shared, dir);
                    }
                }
            }
            if let Some(idx) = perf_idx {
                perf.end(&gpu.ctx, idx, any_rendered);
            }
            // 捕获帧到了但无表面需要渲染：记一次空闲跳过（用于证据）
            if got_frame && !any_rendered && !changed {
                if let Ok(mut st) = shared.stats.lock() {
                    st.idle_frames_skipped += 1;
                }
            }
        }
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if changed || any_rendered {
            perf.cpu_samples.push(t_loop.elapsed().as_secs_f32() * 1000.0);
        }
        #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
        let _ = t_loop;
        // 5) 自适应节流：有变化/重绘后的 2s 内 16ms；之后 500ms；静置满 5s 后降到 1000ms。
        let now2 = Instant::now();
        let desired = if now2 < active_until {
            ACTIVE_INTERVAL_MS
        } else if now2.duration_since(last_activity) >= DEEP_IDLE_AFTER {
            DEEP_IDLE_INTERVAL_MS
        } else {
            IDLE_INTERVAL_MS
        };
        if desired != cur_interval_ms {
            match capture._session.SetMinUpdateInterval(TimeSpan { Duration: desired * 10_000 }) {
                Ok(()) => cur_interval_ms = desired,
                Err(e) => {
                    shared.record_error(format!("SetMinUpdateInterval 失败 → 回退经典: {e:?}"));
                    break;
                }
            }
        }
        // dev-hooks 证据：显式设 MC_LIQUID_DUMP_DIR 时每拍把运行时统计写到 stats.txt
        // （frames_arrived / frames_changed / surface_renders / idle_frames_skipped）。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Some(dir) = dump_dir.as_ref() {
            let st = shared.status();
            let text = perf.summary(&st, Some(cur_interval_ms), current_thread_cpu_ms());
            write_text_atomic(dir, "stats.txt", &text);
        }
    }
    // 线程退出前落最后一次统计（含 final 的 healthy / fallback / perf 汇总）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Some(dir) = dump_dir.as_ref() {
        let st = shared.status();
        let text = perf.summary(&st, Some(cur_interval_ms), current_thread_cpu_ms());
        write_text_atomic(dir, "stats.txt", &text);
    }
}

/// 当前线程累计 CPU 时间（kernel + user，毫秒）：隔离量液体运行时线程自身的静置/交互开销，
/// 不受 live 进程其它线程（九卡动画等）影响。仅 debug/dev-hooks 调用。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn current_thread_cpu_ms() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let mut c = FILETIME::default();
    let mut e = FILETIME::default();
    let mut k = FILETIME::default();
    let mut u = FILETIME::default();
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) }.is_err() {
        return 0.0;
    }
    let to_ms = |ft: FILETIME| {
        (((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64) as f64 / 10_000.0
    };
    to_ms(k) + to_ms(u)
}

/// dev-hooks：统计/取证小文件先写临时文件再原子改名，避免主进程 `--exit-after` 硬退出时
/// 正在写的 `stats.txt` 被截成 0 字节（真实运行取证踩到过）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn write_text_atomic(dir: &std::path::Path, name: &str, text: &str) {
    let tmp = dir.join(format!("{name}.tmp"));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(name));
    }
}

fn put4(buf: &mut [u8], off: usize, v: [f32; 4]) {
    for i in 0..4 {
        buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&v[i].to_le_bytes());
    }
}

/// 双档霜化目标纹理。
#[derive(Clone, Copy)]
enum FrostTier {
    /// 体部重霜。
    Heavy,
    /// 边缘轻霜。
    Light,
}

/// 横向（sRGB 解码到线性）+ 纵向（线性）高斯模糊：
/// `capture_tex` → `temp_tex` → `frost_tex`（Heavy）或 `edge_frost_tex`（Light）。
fn gpu_blur(gpu: &ThreadGpu, sigma_px: f32, tier: FrostTier) -> std::result::Result<(), ()> {
    let sigma = if sigma_px.is_finite() { sigma_px.max(0.5) } else { 8.0 };
    let radius = gaussian_radius(sigma);
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { gpu.temp_tex.GetDesc(&mut desc) };
    let (w, h) = (desc.Width, desc.Height);
    let dst_rtv = match tier {
        FrostTier::Heavy => gpu.frost_rtv.clone(),
        FrostTier::Light => gpu.edge_frost_rtv.clone(),
    };
    let mut pb = [0u8; 32];
    for (dir, rtv, src, ps) in [
        (
            [1.0f32, 0.0f32],
            gpu.temp_rtv.clone(),
            gpu.capture_srv.clone(),
            &gpu.blur_ps_decode,
        ),
        (
            [0.0f32, 1.0f32],
            dst_rtv,
            gpu.temp_srv.clone(),
            &gpu.blur_ps_linear,
        ),
    ] {
        put4(&mut pb, 0, [dir[0], dir[1], sigma, radius as f32]);
        put4(&mut pb, 16, [w as f32, h as f32, 0.0, 0.0]);
        upload_cb(&gpu.ctx, &gpu.blur_cb, &pb);
        draw_fs(&gpu.ctx, &gpu.vs, ps, &gpu.blur_cb, &rtv, &[src], &gpu.sampler, w, h);
    }
    unsafe { gpu.ctx.Flush() };
    Ok(())
}

/// dev-hooks：把运行时捕获帧写盘（BGRA + 尺寸 txt），只用于 Gate 3 取证。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dump_capture_frame(gpu: &ThreadGpu, shared: &Shared, dir: &std::path::Path) -> std::result::Result<(), String> {
    let _ = shared;
    dump_texture_bgra(gpu, &gpu.capture_tex, dir, "capture_frame")
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dump_texture_bgra(gpu: &ThreadGpu, src_tex: &ID3D11Texture2D, dir: &std::path::Path, name: &str) -> std::result::Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        src_tex.GetDesc(&mut desc);
        let sd = D3D11_TEXTURE2D_DESC {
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
        let mut st: Option<ID3D11Texture2D> = None;
        gpu.device.CreateTexture2D(&sd, None, Some(&mut st)).map_err(|e| format!("{e:?}"))?;
        let st = st.ok_or("staging")?;
        // 先解绑 RTV/SRV，避免 CopyResource 源仍绑定在管线上（否则可能静默不拷贝）。
        gpu.ctx.OMSetRenderTargets(None, None);
        gpu.ctx.PSSetShaderResources(0, None);
        gpu.ctx.CopyResource(&st, src_tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| format!("{e:?}"))?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let src = (m.pData as *const u8).add(y * m.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(y * w * 4), w * 4);
        }
        gpu.ctx.Unmap(&st, 0);
        let _ = std::fs::write(dir.join(format!("{name}.bgra")), &out);
        let _ = std::fs::write(dir.join(format!("{name}.txt")), format!("{w}x{h}"));
    }
    Ok(())
}
