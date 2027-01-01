//! 呈现层：D3D11 → DXGI 合成交换链（逐像素 alpha）→ WUC 合成根 → Direct2D 绘制。
//!
//! 窗口 WS_EX_NOREDIRECTIONBITMAP（无重定向表面），内容由合成器直接合成，
//! 所以 alpha 是真的逐像素 alpha，不是分层窗口的整窗透明度。
//!
//! **合成根只有一种：`Windows.UI.Composition`**（`DesktopWindowTarget` + `ContainerVisual`，
//! 见 `composition.rs`）。背板 / GPU 模糊 / 几何裁剪都由它给；内容仍然是我们自己的交换链。

use windows::core::{Interface, Result};
pub use windows_numerics::{Matrix3x2, Vector2};

use crate::composition::WucRoot;

/// 背板模式门面别名：产品建窗默认 `Darken`（深玻璃）；浅玻璃一律 `Lift`
/// （材质只跟玻璃深浅走，文字颜色不参与），由调用方经 `*_mode` 入口显式传；
/// 探针要对照普通链时传 `Standard`。
pub use crate::composition::BackdropMode;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Device1, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_SWAP_CHAIN_FLAG, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

/// 文字栅格化的钩子类型：把一组 `IDWriteRenderingParams` 套到设备上下文上。
///
/// `minicard-shell` 的 windows features 里**没有** DirectWrite（补它要改 Cargo.toml），
/// 所以本 crate 建不出 `IDWriteRenderingParams`。改成由 `minicard-draw` 的
/// `TextEngine` 注册一个安装函数，`Gfx::new` 每建一个设备上下文套一次 ——
/// 九张卡 / Dock / 右键菜单的窗口全部走 `Gfx::new`，一处注册就全生效。
/// 参数 = (设备上下文, 超采样倍率)：文字侧据此决定是否加「降采样补偿」参数。
type TextRasterHook = fn(&ID2D1DeviceContext, u32);

static TEXT_RASTER_HOOK: std::sync::RwLock<Option<TextRasterHook>> =
    std::sync::RwLock::new(None);

/// 注册（或替换）文字栅格化安装函数。进程内重复调用以最后一次为准。
///
/// 注册时会把「钩子还没就位时建好的设备上下文」补套一遍 —— 探针路径是
/// **先 `Gfx::new` 后 `TextEngine::new`**，不补的话探针出图等于没生效。
pub fn set_text_raster_hook(f: TextRasterHook) {
    if let Ok(mut w) = TEXT_RASTER_HOOK.write() {
        *w = Some(f);
    }
    flush_pending_text_raster();
}

thread_local! {
    /// 建上下文时钩子还没注册 → 先记下来，等 draw 侧注册时回填。
    static PENDING_TEXT_RASTER: std::cell::RefCell<Vec<(ID2D1DeviceContext, u32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 把已注册的参数套到上下文；没注册就先排队等补。
fn apply_text_raster(d2d: &ID2D1DeviceContext, ss: u32) {
    if let Ok(r) = TEXT_RASTER_HOOK.read() {
        if let Some(f) = *r {
            f(d2d, ss);
            return;
        }
    }
    PENDING_TEXT_RASTER.with(|p| p.borrow_mut().push((d2d.clone(), ss)));
}

fn flush_pending_text_raster() {
    let hook = TEXT_RASTER_HOOK.read().ok().and_then(|r| *r);
    let Some(f) = hook else { return };
    PENDING_TEXT_RASTER.with(|p| {
        for (d2d, ss) in p.borrow_mut().drain(..) {
            f(&d2d, ss);
        }
    });
}

/// 单个窗口的液态背景消费者：打开运行时给的 NT 共享纹理 → 拷贝到本设备本地纹理 →
/// D2D 位图；只在有更新序号且不在回退时尝试 keyed mutex，超时复用上一帧、绝不阻塞 UI。
struct LiquidConsumer {
    channel: std::sync::Arc<crate::liquid::runtime::SurfaceChannel>,
    opened: ID3D11Texture2D,
    opened_mx: windows::Win32::Graphics::Dxgi::IDXGIKeyedMutex,
    local: ID3D11Texture2D,
    bmp: ID2D1Bitmap1,
    seen_serial: u64,
    has_frame: bool,
    failed: bool,
}

pub struct Gfx {
    /// 单调递增的实例代号：D2D/字形位图缓存用它区分「换了设备上下文」的新窗口。
    /// COM 对象地址会被复用，只按 d2d.as_raw() 做键可能在重建后命中旧设备的位图。
    gen: u64,
    /// 鼠标在本卡内的位置（逻辑点）；None = 不在卡上。hover 态由各卡自己按 id/矩形判定。
    pub hover: Option<(f32, f32)>,
    pub d2d: ID2D1DeviceContext,
    pub factory: ID2D1Factory1,
    // Gate 3 起：液态外部背景消费者在 release 也需要本窗 D3D11 设备/上下文（原来只在探针构建保留）。
    device: ID3D11Device,
    ctx11: ID3D11DeviceContext,
    pub brush: ID2D1SolidColorBrush,
    pub swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    /// 液态玻璃外部背景（Gate 3）：由 `LiquidGlassRuntime` 产出的共享纹理；None/回退时
    /// 完全走经典 WUC 背板，不改变原绘制路径。
    liquid: std::cell::RefCell<Option<LiquidConsumer>>,
    /// Gate 7：主界面预览用的多个液态表面（key = 主界面预览槽位）。与 base `liquid` 分开：
    /// 主窗自身实色/面板不变，只在预览绘制点按 key 取纹理画到当前 clip/transform 内。
    preview_liquid: std::cell::RefCell<Vec<(u64, LiquidConsumer)>>,
    /// 本帧是否铺了液态背景（`card_chrome` / Dock `paint_inner` 据此跳过经典 veil/描边）。
    /// base 液态在 `begin()` 置位；预览液态在每次 `draw_preview_liquid` 时按该表面实际是否
    /// 画出更新（单卡回退时该卡仍走经典 veil，不拖累其它卡）。
    liquid_drawn: std::cell::Cell<bool>,
    /// 液态纹理在窗内 DIP 坐标里的目标矩形 `[left, top, right, bottom]`；`None` = 铺满整窗。
    /// Dock 用：纹理只盖玻璃条（窗口顶部还有气泡/菜单预留），且纹理是固定的最大条宽。
    liquid_dst: std::cell::Cell<Option<[f32; 4]>>,
    /// Gate 6 动态高度面板：液态纹理是固定最大高度，每帧按「底边对齐窗口底边」自动摆放，
    /// 窗口原地 resize 时仍保留消费者（不重建共享纹理）。
    liquid_bottom_anchored: std::cell::Cell<bool>,
    /// `resize()` 是否保留当前液态消费者（仅配合固定尺寸纹理的底部对齐面板）。
    liquid_keep_on_resize: std::cell::Cell<bool>,
    /// 合成根：Windows.UI.Composition（唯一实现，见 `composition.rs`）
    comp: WucRoot,
    /// 层池：D2D 的 layer 资源**同一时刻只能用一个**，嵌套 push（圆角裁剪 + 不透明度）会报
    /// 0x88990013（LAYER_ALREADY_IN_USE）→ 按嵌套深度各取一层
    layers: std::cell::RefCell<Vec<ID2D1Layer>>,
    depth: std::cell::Cell<usize>,
    clip: ID2D1Geometry,
    /// 整窗圆角（DIP），resize 时重建 clip 几何要用
    radius: f32,
    pub w: f32, // DIPs
    pub h: f32,
    pub dpi: f32,
    /// 超采样倍率：1 = 正常；2 = swapchain 2× 像素渲染，由 CompositionSurfaceBrush Fill 拉伸回窗口尺寸。
    pub scale: f32,
    /// 当前绘制内容的动画缩放（`set_anim_transform` 的 `k`），用于按**有效设备像素**
    /// 栅格文字（卡片预览 0.9/1.4×、通知 pop 等）。`reset_transform` 归 1。
    text_scale: std::cell::Cell<f32>,
    /// 设了就把每帧的面板缓冲读回来落盘（BGRA 原始像素 + `<path>.txt` 里的 "宽x高"）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub dump: Option<std::path::PathBuf>,
    /// 连续帧序列目录 + 剩余帧数（动效取证用）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub dump_seq: Option<std::path::PathBuf>,
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub dump_seq_left: std::cell::Cell<u32>,
    /// 序列帧独立递增序号（从 0 命名 f000/f001…）：与 `dump_seq_left` 解耦，
    /// 避免旧命名 `400-left` 在 N≠400 时从 f370 之类怪号起（F0 台架取证）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub dump_seq_idx: std::cell::Cell<u32>,
    /// 文字原点偏移（亚像素，px）——用来复验「我的字形原点是否比浏览器偏」。
    /// 2026-12-11 卡片全部接 v4 文字管线后，只剩日历卡 A/B 取证会用（默认 0）。
    pub text_dx: f32,
    pub text_dy: f32,
    /// 上一帧耗时分解（毫秒）：D2D 绘制结束 / Present 等待
    pub t_end_raw: std::cell::Cell<f32>,
    pub t_present: std::cell::Cell<f32>,
}

/// 每建一个 Gfx 领一个代号（进程内单调递增，不复用）。
static NEXT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 消费一个液态共享纹理通道：有新 serial 时非阻塞取 key=1、拷到本地纹理、归还 key=0；
/// 回退/超时沿用上一帧；可绘制返回 true。base 液态与 Gate 7 预览液态共用同一套健壮性逻辑。
fn pump_liquid_consumer(l: &mut LiquidConsumer, ctx11: &ID3D11DeviceContext) -> bool {
    if l.failed {
        return false;
    }
    let serial = l.channel.serial.load(std::sync::atomic::Ordering::Acquire);
    let fallback = l.channel.fallback.load(std::sync::atomic::Ordering::Acquire);
    if serial > l.seen_serial {
        // fallback（回到主屏外/运行时临时回退）时仍做一次非阻塞 acquire/release 归还 key；
        // 否则「上一帧已产出但未消费（key=1）」叠加越界回退会让生产端永远拿不到 key=0
        // （独立验收 R-3）；回退状态下不拷贝、不更新本地帧、不绘制。
        let timeout_ms = if fallback { 0 } else { 2 };
        let hr = unsafe {
            (Interface::vtable(&l.opened_mx).AcquireSync)(
                Interface::as_raw(&l.opened_mx),
                1,
                timeout_ms,
            )
        };
        if hr.0 == 0 {
            if !fallback {
                unsafe {
                    ctx11.CopyResource(&l.local, &l.opened);
                }
                l.has_frame = true;
            }
            let rel = unsafe {
                (Interface::vtable(&l.opened_mx).ReleaseSync)(
                    Interface::as_raw(&l.opened_mx),
                    0,
                )
            };
            if rel.0 != 0 {
                // keyed mutex 归还失败：消费者硬错误，宿主据 consumer_failed 重建运行时/通道。
                l.failed = true;
                l.channel
                    .fallback
                    .store(true, std::sync::atomic::Ordering::Release);
                l.channel
                    .consumer_failed
                    .store(true, std::sync::atomic::Ordering::Release);
                return false;
            }
            l.seen_serial = serial;
        } else if hr.0 != 0x102
            && hr.0 != 1
            && hr != windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAIT_TIMEOUT
        {
            // 硬错误：标记消费者失败 + 通道回退；宿主据 consumer_failed 3s 后重建运行时/通道。
            l.failed = true;
            l.channel
                .fallback
                .store(true, std::sync::atomic::Ordering::Release);
            l.channel
                .consumer_failed
                .store(true, std::sync::atomic::Ordering::Release);
            return false;
        }
    }
    if fallback {
        return false;
    }
    l.has_frame
}

impl Gfx {
    /// 本实例的代号：设备相关的缓存键必须带上它（见 dw.rs 的字形位图缓存）。
    pub fn generation(&self) -> u64 {
        self.gen
    }

    /// 台架（debug / dev-hooks）专用：借用本窗口 `Gfx` 自己的 D3D11 设备。
    /// 跨设备共享纹理（液态玻璃 Gate 0/2 台架）要验证「中央设备 → 现有 Gfx 设备」，
    /// 不能另建一个替身设备；正式代码不读它。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub fn d3d11_device(&self) -> &ID3D11Device {
        &self.device
    }

    /// 台架（debug / dev-hooks）专用：借用本窗口 `Gfx` 自己的 D3D11 立即上下文。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub fn d3d11_context(&self) -> &ID3D11DeviceContext {
        &self.ctx11
    }

    /// 挂接液态玻璃外部背景（Gate 3）：打开运行时产出的 NT 共享纹理，建立本设备本地拷贝
    /// 与 D2D 位图。失败不改变窗口行为（继续经典 WUC 背板）。
    fn open_liquid_consumer(
        &self,
        channel: std::sync::Arc<crate::liquid::runtime::SurfaceChannel>,
    ) -> Result<LiquidConsumer> {
        let handle = windows::Win32::Foundation::HANDLE(channel.handle as *mut core::ffi::c_void);
        let dev1: ID3D11Device1 = self.device.cast()?;
        let opened: ID3D11Texture2D = unsafe { dev1.OpenSharedResource1(handle)? };
        let opened_mx: windows::Win32::Graphics::Dxgi::IDXGIKeyedMutex = opened.cast()?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: channel.width,
            Height: channel.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut local: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut local))? };
        let local = local.ok_or_else(windows::core::Error::from_thread)?;
        let surface: IDXGISurface = local.cast()?;
        let bmp = unsafe {
            self.d2d.CreateBitmapFromDxgiSurface(
                &surface,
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
            )?
        };
        Ok(LiquidConsumer {
            channel,
            opened,
            opened_mx,
            local,
            bmp,
            seen_serial: 0,
            has_frame: false,
            failed: false,
        })
    }

    pub fn attach_liquid(
        &mut self,
        channel: std::sync::Arc<crate::liquid::runtime::SurfaceChannel>,
    ) -> Result<()> {
        let consumer = self.open_liquid_consumer(channel)?;
        *self.liquid.borrow_mut() = Some(consumer);
        // 新通道默认整窗、精确尺寸纹理；宿主在 attach 后按角色设置下面两个开关。
        self.liquid_dst.set(None);
        self.liquid_bottom_anchored.set(false);
        self.liquid_keep_on_resize.set(false);
        Ok(())
    }

    /// Gate 7：把一个预览液态表面绑到本窗 Gfx（key = 主界面预览槽位）。同一 key 再次绑定
    /// 会替换旧消费者（几何/通道变化时宿主重新 bind）；失败返回 Err，该预览槽位继续走经典路径。
    pub fn bind_preview_liquid(
        &self,
        key: u64,
        channel: std::sync::Arc<crate::liquid::runtime::SurfaceChannel>,
    ) -> Result<()> {
        let consumer = self.open_liquid_consumer(channel)?;
        let mut v = self.preview_liquid.borrow_mut();
        if let Some(slot) = v.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = consumer;
        } else {
            v.push((key, consumer));
        }
        Ok(())
    }

    pub fn unbind_preview_liquid(&self, key: u64) {
        self.preview_liquid.borrow_mut().retain(|(k, _)| *k != key);
    }

    pub fn clear_preview_liquids(&self) {
        self.preview_liquid.borrow_mut().clear();
    }

    pub fn preview_liquid_keys(&self) -> Vec<u64> {
        self.preview_liquid.borrow().iter().map(|(k, _)| *k).collect()
    }

    /// Gate 7：在当前 D2D clip/transform 内画一个预览液态表面。成功铺上返回 true 并把
    /// `liquid_frame_active()` 置 true（对应预览卡的 `paint_card_chrome` / Dock `paint_inner`
    /// 据此跳过经典 veil/描边）；未绑定/通道回退/尚无帧返回 false（调用方保持经典路径）。
    pub fn draw_preview_liquid(&self, key: u64, dst: D2D_RECT_F) -> bool {
        self.liquid_drawn.set(false);
        let mut v = self.preview_liquid.borrow_mut();
        let Some((_, l)) = v.iter_mut().find(|(k, _)| *k == key) else {
            return false;
        };
        if !pump_liquid_consumer(l, &self.ctx11) {
            return false;
        }
        unsafe {
            self.d2d.DrawBitmap(
                &l.bmp,
                Some(&dst),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        self.liquid_drawn.set(true);
        true
    }

    /// 是否已经挂接液态外部背景（含已回退的通道；回退由 pump 内检查处理）。
    pub fn liquid_attached(&self) -> bool {
        self.liquid.borrow().is_some()
    }

    /// 当前挂接的液态通道身份（`Arc::as_ptr` 地址）；宿主用它判断是否仍挂着旧运行时
    /// （classic→auto / 不健康重试后旧消费者不能阻塞新通道重挂）。
    pub fn liquid_channel_id(&self) -> Option<usize> {
        self.liquid
            .borrow()
            .as_ref()
            .map(|l| std::sync::Arc::as_ptr(&l.channel) as usize)
    }

    /// 本窗 Gfx 所在 D3D11 适配器 LUID `(LowPart, HighPart)`：宿主拿它和液态运行时中央设备
    /// 比对，不同 adapter 时共享纹理不可用 → 整类回退经典。
    pub fn adapter_luid(&self) -> Option<(u32, i32)> {
        unsafe {
            let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice = self.device.cast().ok()?;
            let adapter = dxgi.GetAdapter().ok()?;
            let a1: windows::Win32::Graphics::Dxgi::IDXGIAdapter1 = adapter.cast().ok()?;
            let desc = a1.GetDesc1().ok()?;
            Some((desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart))
        }
    }

    /// 摘掉当前液态消费者（回退/关闭时由宿主调用）：下一帧起 `begin()` 只画透明底，
    /// 由下层经典 WUC 背板显示；之后可再 `attach_liquid` 挂新通道。
    pub fn detach_liquid(&mut self) {
        *self.liquid.borrow_mut() = None;
        self.liquid_drawn.set(false);
        self.liquid_dst.set(None);
        self.liquid_bottom_anchored.set(false);
        self.liquid_keep_on_resize.set(false);
    }

    /// Gate 6 动态高度面板：液态纹理固定最大高度、底边对齐窗口底边（窗内 DIP 自动随
    /// `resize` 重算，覆盖目标窗当前高度）。`false` 恢复整窗/显式目标矩形。
    pub fn set_liquid_bottom_anchored(&self, on: bool) {
        self.liquid_bottom_anchored.set(on);
    }

    /// Gate 6：窗口 `resize()` 时保留液态消费者（固定尺寸纹理的底部对齐面板），
    /// 不把旧通道置回退、不丢本地纹理；下一次 `pump_liquid` 按新窗口高度铺底。
    pub fn set_liquid_keep_on_resize(&self, keep: bool) {
        self.liquid_keep_on_resize.set(keep);
    }

    /// 液态纹理在窗内 DIP 坐标里的目标矩形（`x, y, w, h`）。Dock 专用：纹理是固定的
    /// 最大条宽，玻璃实际宽度由着色器里的活动矩形决定；卡片不调用 = 铺满整窗。
    /// 挂接/重挂后由宿主重新设置（`detach_liquid` 会清回整窗默认）。
    pub fn set_liquid_destination_dip(&self, x: f32, y: f32, w: f32, h: f32) {
        if [x, y, w, h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0 {
            self.liquid_dst.set(Some([x, y, x + w, y + h]));
        } else {
            self.liquid_dst.set(None);
        }
    }

    /// 本帧是否真的铺了液态背景（前景经典 veil 应据此让位，见 `card_chrome`）。
    pub fn liquid_frame_active(&self) -> bool {
        self.liquid_drawn.get()
    }

    /// begin() 里调用：有更新且通道未回退时取共享纹理；超时复用上一帧；回退返回 false。
    fn pump_liquid(&self) -> bool {
        self.liquid_drawn.set(false);
        let mut guard = self.liquid.borrow_mut();
        let Some(l) = guard.as_mut() else {
            return false;
        };
        if !pump_liquid_consumer(l, &self.ctx11) {
            return false;
        }
        // 默认整窗铺满；Dock 等「玻璃只是窗口一部分」的表面用宿主设的目标矩形；
        // 动态高度面板用「固定最大高度纹理底边对齐窗口底边」（窗口变高/变矮都贴底）。
        // 纹理本身由活动矩形 SDF 生成透明边（圆角 AA），超出活动矩形的像素 alpha=0。
        let dst = if self.liquid_bottom_anchored.get() {
            let dpi = if self.dpi.is_finite() && self.dpi > 0.0 { self.dpi } else { 96.0 };
            let tex_h_dip = l.channel.height as f32 * 96.0 / dpi;
            D2D_RECT_F {
                left: 0.0,
                top: self.h - tex_h_dip,
                right: self.w,
                bottom: self.h,
            }
        } else {
            match self.liquid_dst.get() {
                Some([left, top, right, bottom]) => D2D_RECT_F { left, top, right, bottom },
                None => D2D_RECT_F { left: 0.0, top: 0.0, right: self.w, bottom: self.h },
            }
        };
        unsafe {
            self.d2d.DrawBitmap(
                &l.bmp,
                Some(&dst),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        self.liquid_drawn.set(true);
        true
    }

    pub fn new(hwnd: HWND, w_px: u32, h_px: u32, dpi: f32, radius_dip: f32) -> Result<Self> {
        Self::new_scaled(hwnd, w_px, h_px, dpi, radius_dip, 1)
    }

    /// `ss` = 超采样倍率：swapchain 按 ss× 像素建，D2D 上下文带 ss 倍基础变换，
    /// 合成根按 1/ss 缩放显示。**逻辑坐标（DIP）与 `w/h` 不变**，命中测试不用改；
    /// 文字与矢量图形因此在 ss 倍分辨率上栅格化，再降采样到屏幕。
    ///
    /// 背板默认覆盖**整个窗口**（卡 / 菜单 / 主界面 / 通知面板都是这种形状）。
    /// Dock 那种「窗口含大片预留、背板只盖一条」的窗口用 `new_scaled_with_backdrop`。
    pub fn new_scaled(
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        radius_dip: f32,
        ss: u32,
    ) -> Result<Self> {
        Self::new_scaled_mode(hwnd, w_px, h_px, dpi, radius_dip, ss, BackdropMode::Darken)
    }

    /// 同 `new_scaled`，但显式指定背板模式（探针/对照才用 `Standard`，
    /// 产品窗口按玻璃深浅显式传模式（`new_scaled_mode`），默认入口为 `Darken`）。
    #[allow(clippy::too_many_arguments)]
    pub fn new_scaled_mode(
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        radius_dip: f32,
        ss: u32,
        mode: BackdropMode,
    ) -> Result<Self> {
        let w_dip = w_px as f32 * 96.0 / dpi;
        let h_dip = h_px as f32 * 96.0 / dpi;
        Self::new_scaled_with_backdrop_mode(
            hwnd,
            w_px,
            h_px,
            dpi,
            radius_dip,
            ss,
            Some((0.0, 0.0, w_dip, h_dip)),
            mode,
        )
    }

    /// 背板覆盖整窗、模式 `Darken`（产品默认入口，0.1.7 D1 起；浅玻璃由调用方切 Lift）。
    #[allow(clippy::too_many_arguments)]
    pub fn new_scaled_with_backdrop(
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        radius_dip: f32,
        ss: u32,
        backdrop_dip: Option<(f32, f32, f32, f32)>,
    ) -> Result<Self> {
        Self::new_scaled_with_backdrop_mode(
            hwnd,
            w_px,
            h_px,
            dpi,
            radius_dip,
            ss,
            backdrop_dip,
            BackdropMode::Darken,
        )
    }

    /// `backdrop_dip = None`：先不显示背板（等调用方 `set_backdrop_dip` 给出矩形）。
    #[allow(clippy::too_many_arguments)]
    pub fn new_scaled_with_backdrop_mode(
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        radius_dip: f32,
        ss: u32,
        backdrop_dip: Option<(f32, f32, f32, f32)>,
        mode: BackdropMode,
    ) -> Result<Self> {
        let ss = ss.max(1).min(4);
        let (sw, sh) = (w_px * ss, h_px * ss);
        unsafe {
            let levels = [
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut device = None;
            let mut ctx11 = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx11),
            )?;
            let device: ID3D11Device = device.unwrap();
            let ctx11: ID3D11DeviceContext = ctx11.unwrap();
            let dxgi_dev: IDXGIDevice = device.cast()?;
            let adapter = dxgi_dev.GetAdapter()?;
            let factory2: IDXGIFactory2 = adapter.GetParent()?;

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

            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = factory.CreateDevice(&dxgi_dev)?;
            let d2d = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetDpi(dpi, dpi);
            d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // 透明表面（预乘 alpha 交换链）只能走灰阶抗锯齿：子像素覆盖率没地方放。
            // 实测 D2D1_TEXT_ANTIALIAS_MODE_DEFAULT 在这块表面上与 GRAYSCALE **逐字节相同**，
            // CLEARTYPE 则会把 alpha 写坏（字几乎消失：墨量只剩 12%、整卡平均差 3.42→29.58），
            // 所以这里钉死 GRAYSCALE，不受系统 ClearType 开关影响。
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            // 灰阶下真正决定「字缘软硬」的是 IDWriteRenderingParams（gamma / 渲染模式），
            // 由 minicard-draw 侧注册的钩子套上来（见 set_text_raster_hook）。
            apply_text_raster(&d2d, ss);

            let surface: IDXGISurface = swap.GetBuffer(0)?;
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
            let target = d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            let target_image: ID2D1Image = target.cast()?;
            d2d.SetTarget(Some(&target_image));

            let comp = WucRoot::new(
                hwnd,
                &swap,
                &dxgi_dev,
                w_px,
                h_px,
                dpi,
                radius_dip,
                backdrop_dip,
                mode,
            )
            .inspect_err(|e| crate::mlog!("WUC 合成根创建失败: {e:?}"))?;

            let brush = d2d.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)?;
            let first_layer = d2d.CreateLayer(None)?;
            let w = w_px as f32 * 96.0 / dpi;
            let h = h_px as f32 * 96.0 / dpi;
            let clip_geo = factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h },
                radiusX: radius_dip,
                radiusY: radius_dip,
            })?;
            let clip: ID2D1Geometry = clip_geo.cast()?;

            Ok(Self {
                gen: NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                hover: None,
                d2d,
                device,
                ctx11,
                factory,
                brush,
                swap,
                target: Some(target),
                comp,
                liquid: std::cell::RefCell::new(None),
                preview_liquid: std::cell::RefCell::new(Vec::new()),
                liquid_drawn: std::cell::Cell::new(false),
                liquid_dst: std::cell::Cell::new(None),
                liquid_bottom_anchored: std::cell::Cell::new(false),
                liquid_keep_on_resize: std::cell::Cell::new(false),
                layers: std::cell::RefCell::new(vec![first_layer]),
                depth: std::cell::Cell::new(0),
                clip,
                radius: radius_dip,
                w,
                h,
                dpi,
                scale: ss as f32,
                text_scale: std::cell::Cell::new(1.0),
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                dump: None,
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                dump_seq: None,
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                dump_seq_left: std::cell::Cell::new(0),
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                dump_seq_idx: std::cell::Cell::new(0),
            text_dx: 0.0,
            text_dy: 0.0,
                t_end_raw: std::cell::Cell::new(0.0),
                t_present: std::cell::Cell::new(0.0),
            })
        }
    }

    /// 主窗可缩放：只重建 swapchain buffer + D2D target + 合成 surface，**不重建 DesktopWindowTarget**。
    /// 重造整个 `Gfx` 会在同一 HWND 上重复建合成目标（P0 S2 实测），
    /// 所以主窗 resize 必须走这里。
    pub fn resize(&mut self, w_px: u32, h_px: u32, dpi: f32) -> Result<()> {
        // 尺寸变了：普通表面（纹理尺寸=窗口尺寸）整类回退经典背板（旧的消费者释放，通道置回退）；
        // Gate 6 底部对齐面板的纹理是固定最大高度，窗口原地变高/变矮仍可继续消费，保留消费者。
        if !self.liquid_keep_on_resize.get() {
            if let Some(l) = self.liquid.borrow_mut().take() {
                l.channel
                    .fallback
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            self.liquid_dst.set(None);
            self.liquid_bottom_anchored.set(false);
        }
        unsafe {
            // 先释放 D2D 对 back buffer 的引用，否则 ResizeBuffers 会失败
            self.d2d.SetTarget(None);
            self.target = None;
            let sw = (w_px * self.scale as u32).max(1);
            let sh = (h_px * self.scale as u32).max(1);
            self.swap
                .ResizeBuffers(0, sw, sh, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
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
            let target = self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.d2d.SetDpi(dpi, dpi);
            let target_image: ID2D1Image = target.cast()?;
            self.d2d.SetTarget(Some(&target_image));
            self.target = Some(target);
            self.dpi = dpi;
            self.w = w_px as f32 * 96.0 / dpi;
            self.h = h_px as f32 * 96.0 / dpi;
            // WUC 的 surface 绑的是交换链缓冲：ResizeBuffers 之后必须换一根 surface brush
            // （D5 实测；不换会黑屏/停在旧帧）。
            if let Err(e) = self.comp.rebuild_surface(&self.swap) {
                crate::mlog!("WUC surface 重建失败: {e:?}");
            }
            let _ = self.comp.set_size(w_px, h_px);
            self.rebuild_clip()?;
            apply_text_raster(&self.d2d, self.scale as u32);
        }
        Ok(())
    }

    /// 改整窗圆角半径（DIP）：最大化时传 0，还原后再传回 18。
    ///
    /// 只重建整窗裁剪几何（`push_clip` 用），不动 swapchain / 合成根，
    /// 所以可以和 `resize` 同一拍调用。窗口圆角是「画出来的」——
    /// 透明窗口没有 DWM 圆角可依赖，`begin()` 清成透明后由 `push_clip` 裁掉四角。
    pub fn set_radius(&mut self, radius_dip: f32) -> Result<()> {
        let r = radius_dip.max(0.0);
        if (self.radius - r).abs() < 0.01 {
            return Ok(());
        }
        self.radius = r;
        // 背板裁剪几何是合成器侧的另一个圆角，要一起改，否则背板矩形会露角
        let _ = self.comp.set_radius_dip(r);
        unsafe { self.rebuild_clip() }
    }

    /// 背板矩形（窗内 DIP）：Dock 这种「窗口大、玻璃只有一条」的窗口每帧按条的几何调。
    pub fn set_backdrop_dip(&self, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        if let Err(e) = self.comp.set_backdrop_dip(x, y, w, h, radius) {
            crate::mlog!("set_backdrop_dip 失败: {e:?}");
        }
    }

    /// 背板矩形 + 透明度（窗内 DIP）：需要单独控制背板矩形/不透明度的窗口用
    /// （面板弹入锁步见 `set_pop_transform`，别再用改矩形去追内容)。
    pub fn set_backdrop_dip_alpha(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, opacity: f32) {
        if let Err(e) = self.comp.set_backdrop_dip_alpha(x, y, w, h, radius, opacity) {
            crate::mlog!("set_backdrop_dip_alpha 失败: {e:?}");
        }
    }

    /// 面板弹入锁步变换（两层同 Scale/CenterPoint/Opacity，见 composition.rs
    /// `WucRoot::set_pop_transform`）：通知面板动画期每帧调用，内容/背板同提交。
    pub fn set_pop_transform(&self, anchor_dip: (f32, f32), scale: f32, opacity: f32) {
        if let Err(e) = self.comp.set_pop_transform(anchor_dip, scale, opacity) {
            crate::mlog!("set_pop_transform 失败: {e:?}");
        }
    }

    /// 弹入/收起结束后的恒等复位（Scale=1/CenterPoint=0/Opacity=1，见
    /// `WucRoot::reset_pop_transform`）。终态必须精确调用，不能吃 0.002 容差，
    /// 否则通知面板会停在残余缩放下被合成器重采样、文字持续发虚。
    pub fn reset_pop_transform(&self) {
        if let Err(e) = self.comp.reset_pop_transform() {
            crate::mlog!("reset_pop_transform 失败: {e:?}");
        }
    }

    /// Dock 智能避让：整棵 WUC 根树纵向平移（物理像素，只改根 Visual.Offset.Y）。
    /// 背板与交换链内容一起移动并被窗口边界裁切，不移动窗口、不重建 Gfx。
    pub fn set_root_offset_y(&self, offset_px: f32) {
        if let Err(e) = self.comp.set_root_offset_y(offset_px) {
            crate::mlog!("set_root_offset_y 失败: {e:?}");
        }
    }

    /// 本窗口的当前背板模式（σ 重建沿用同一模式，见 `WucRoot::mode`）。
    pub fn backdrop_mode(&self) -> BackdropMode {
        self.comp.mode()
    }

    /// 当前背板高斯 σ（DIP）；供重建/材质回归核对新建的 Gfx 是否带上传入的 σ。
    pub fn backdrop_sigma(&self) -> f32 {
        self.comp.sigma_dip()
    }

    /// 当前霜白强度 m（0.15–1.0）；供重建/材质回归核对新建的 Gfx 是否带上传入的材质。
    pub fn backdrop_frost(&self) -> f32 {
        self.comp.frost()
    }

    /// 切换背板模式（外观页切玻璃深浅时）：当前 σ 与霜白强度不变，换一支新模式 effect brush。
    /// 非 Lift 模式也会记住霜白强度，切回 Lift 时沿用。
    pub fn set_backdrop_mode(&self, mode: BackdropMode) {
        if let Err(e) = self.comp.set_mode(mode) {
            crate::mlog!("set_backdrop_mode 失败: {e:?}");
        }
    }

    /// 实际高斯 σ（DIP）变了（外观页模糊补间 / 面板起雾动画）：合成器侧重造 effect brush。
    /// 只换 σ 不换模式 —— 自适应窗口重建后仍是原模式（深浅切换走 set_backdrop_mode）。
    pub fn set_backdrop_sigma(&self, sigma_dip: f32) {
        if let Err(e) = self.comp.set_sigma_dip(sigma_dip) {
            crate::mlog!("set_backdrop_sigma 失败: {e:?}");
        }
    }

    /// 霜白强度 m（0.15–1.0）变了（外观页白纱补间 / 重建沿用当前材质）。
    /// 薄封装：公式与参数化都在合成器里，调色板/设置不在这里重复计算。
    pub fn set_backdrop_frost(&self, frost: f32) {
        if let Err(e) = self.comp.set_backdrop_frost(frost) {
            crate::mlog!("set_backdrop_frost 失败: {e:?}");
        }
    }

    /// 同一拍 σ 与 m 都变了：合并为一次 brush 重建，避免连续换两次 effect brush。
    pub fn set_backdrop_sigma_and_frost(&self, sigma_dip: f32, frost: f32) {
        if let Err(e) = self.comp.set_backdrop_sigma_and_frost(sigma_dip, frost) {
            crate::mlog!("set_backdrop_sigma_and_frost 失败: {e:?}");
        }
    }

    unsafe fn rebuild_clip(&mut self) -> Result<()> {
        let geo = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: self.w,
                bottom: self.h,
            },
            radiusX: self.radius,
            radiusY: self.radius,
        })?;
        self.clip = geo.cast()?;
        Ok(())
    }

    pub fn begin(&self) -> Result<()> {
        // 每帧从无动画缩放开始；任何 set_anim_transform 都必须在本帧内配 reset_transform。
        self.text_scale.set(1.0);
        unsafe {
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            if self.scale != 1.0 {
                // 基础变换 = ss 倍：所有逻辑坐标按 ss 倍栅格化（文字/图形吃满 2× 采样）
                let m = Matrix3x2 { M11: self.scale, M22: self.scale, ..Default::default() };
                self.d2d.SetTransform(&m);
            }
            // Gate 3 液态背景：在基准变换（ss）下按 DIP 满窗绘制（MC_SS>1 时同样覆盖整窗）；
            // 未挂接/回退/尚无帧时什么也不画 → 继续透出经典 WUC 背板。
            self.pump_liquid();
            Ok(())
        }
    }

    /// 在**基础变换（超采样 `scale`）之上**叠一层「绕 `anchor` 缩放 `k`、旋转 `deg` 度、
    /// 再平移 `d`」。用于面板弹入 / ticker 探头 / 铃铛按下这类**只变换绘制内容**的动效：
    /// 窗口、swapchain、玻璃切片都不动，所以不会闪、不用重建合成。
    ///
    /// 坐标系约定与 D2D 一致（行向量）：`p' = p · M`。
    /// 终态 `(1.0, 0.0, (0,0))` 与基础变换逐位等价（由 `anim_matrix` 保证）。
    pub fn set_anim_transform(&self, anchor: (f32, f32), k: f32, deg: f32, d: (f32, f32)) {
        self.text_scale.set(if k.is_finite() && k > 0.0 { k } else { 1.0 });
        let m = anim_matrix(anchor, k, deg, d, self.scale);
        unsafe { self.d2d.SetTransform(&m) };
    }

    /// 当前动画缩放（文字按有效设备像素栅格用）。1.0 = 无缩放。
    pub fn text_scale(&self) -> f32 {
        self.text_scale.get()
    }

    /// 把变换恢复成基础变换（`begin()` 里那一份）。任何「临时变换」画完必须调它，
    /// 否则同一次 paint 里后面画的东西（描边/角标）会跟着歪。
    pub fn reset_transform(&self) {
        self.text_scale.set(1.0);
        let m = if self.scale != 1.0 {
            Matrix3x2 { M11: self.scale, M22: self.scale, ..Default::default() }
        } else {
            Matrix3x2::identity()
        };
        unsafe { self.d2d.SetTransform(&m) };
    }

    pub fn end(&self) -> Result<()> {
        unsafe {
            let t0 = std::time::Instant::now();
            self.d2d.EndDraw(None, None)?;
            self.t_end_raw.set(t0.elapsed().as_secs_f32() * 1000.0);
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Some(p) = &self.dump {
                if let Err(e) = self.write_frame(p) {
                    crate::mlog!("读回失败: {e:?}");
                }
            }
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Some(dir) = &self.dump_seq {
                let left = self.dump_seq_left.get();
                if left > 0 {
                    let idx = self.dump_seq_idx.get();
                    let p = dir.join(format!("f{:03}.bgra", idx));
                    if let Err(e) = self.write_frame(&p) {
                        crate::mlog!("序列读回失败: {e:?}");
                    }
                    self.dump_seq_idx.set(idx + 1);
                    self.dump_seq_left.set(left - 1);
                }
            }
            let t1 = std::time::Instant::now();
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
            self.t_present.set(t1.elapsed().as_secs_f32() * 1000.0);
            Ok(())
        }
    }

    /// 把当前后台缓冲读回 CPU（staging texture），用于离屏取证（M1 的「渲成 PNG 比对」前置）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    fn write_frame(&self, path: &std::path::Path) -> Result<()> {
        unsafe {
            let tex: ID3D11Texture2D = self.swap.GetBuffer(0)?;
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
            let mut staging = None;
            self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            self.ctx11.CopyResource(&staging, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx11.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let (w, h) = (desc.Width as usize, desc.Height as usize);
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                let src = (m.pData as *const u8).add(y * m.RowPitch as usize);
                std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(y * w * 4), w * 4);
            }
            self.ctx11.Unmap(&staging, 0);
            std::fs::write(path, &out)?;
            // 尺寸 + 进程内相对时刻（ms）：逐帧动效取证要能对上真实时长，
            // 不能拿「第几帧 / 60」冒充时间（读回本身会让帧间隔变长）。
            static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let ms = T0.get_or_init(std::time::Instant::now).elapsed().as_millis();
            std::fs::write(path.with_extension("txt"), format!("{w}x{h} {ms}"))?;
            Ok(())
        }
    }

    /// 取第 `depth` 层（不够就建），并推进深度
    fn next_layer(&self) -> Result<ID2D1Layer> {
        let d = self.depth.get();
        let mut v = self.layers.borrow_mut();
        while v.len() <= d {
            let l = unsafe { self.d2d.CreateLayer(None) }?;
            v.push(l);
        }
        self.depth.set(d + 1);
        Ok(v[d].clone())
    }

    fn pop_layer(&self) {
        let d = self.depth.get();
        if d > 0 {
            self.depth.set(d - 1);
        }
        unsafe { self.d2d.PopLayer() };
    }

    /// 出错兜底：把本帧已经 Push 的 layer 全部弹出（嵌套深度清回 0）。
    ///
    /// 只在「绘制中途失败、某个 `push_clip*` 没有配对的 `pop`」时调用；正常路径不要调。
    /// 它不看 D2D 的真实栈，按自己的嵌套计数成对弹出——正常路径下两者恒等。
    pub fn reset_layers(&self) {
        while self.depth.get() > 0 {
            self.pop_layer();
        }
    }

    /// 断开这个窗口的合成（重设尺寸要换一份 Gfx 时先调它）：
    /// 同一个 HWND 上再建 `DesktopWindowTarget` 前，旧的视觉树必须先放掉。
    pub fn detach(&self) {
        self.comp.detach();
    }

    pub fn push_clip(&self) -> Result<()> {
        unsafe {
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: 0.0, top: 0.0, right: self.w, bottom: self.h },
                geometricMask: core::mem::ManuallyDrop::new(Some(self.clip.clone())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: core::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            let layer = self.next_layer()?;
            self.d2d.PushLayer(&params, &layer);
            Ok(())
        }
    }

    pub fn pop_clip(&self) {
        self.pop_layer();
    }

    /// 在**已画好的内容上挖一个圆角透明的洞**（`D2D1_PRIMITIVE_BLEND_COPY`）。
    ///
    /// 主界面预览要用：预览区（卡堆舞台 / Dock 舞台 / 外观样本）
    /// 不再往 D2D 里画壁纸，而是把这块清成 alpha=0，让下面 WUC 合成根的背板
    /// （窗口背后的**当前**桌面 + 同一档高斯模糊）透上来。洞的 alpha 必须是 0，
    /// 所以不能用 source-over 填透明色（那样什么也不做），必须 COPY 连 alpha 一起覆盖。
    ///
    /// 圆角边缘的亚像素覆盖由 D2D 抗锯齿给出：COPY 下边缘像素按覆盖率把目标
    /// alpha 压到 0 与 1 之间，所以洞边是软的，不是硬切。
    pub fn punch_round(&self, rect: D2D_RECT_F, radius: f32) -> Result<()> {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return Ok(());
        }
        let r = radius.clamp(0.0, w.min(h) * 0.5);
        unsafe {
            self.d2d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            self.brush.SetColor(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            });
            self.d2d.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
            );
            self.d2d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        }
        Ok(())
    }

    /// 按**任意圆角矩形**裁一层（`push_clip` 的通用版）。
    /// 玻璃必须裁成条的圆角形状：整窗裁剪的圆角只在窗口边界上，条自己那圈角是方的。
    pub fn push_clip_round(&self, rect: D2D_RECT_F, radius: f32) -> Result<()> {
        unsafe {
            let geo = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            })?;
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect,
                geometricMask: core::mem::ManuallyDrop::new(Some(geo.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: core::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            let layer = self.next_layer()?;
            self.d2d.PushLayer(&params, &layer);
            Ok(())
        }
    }

    /// 圆角外框里再挖一个圆角内洞，用于「铺一层底、但避开某个圆角矩形」。
    ///
    /// Dock 页预览要用：舞台白纱不能盖到玻璃条，否则条的白纱会叠双倍、
    /// 四个角还会露出没铺纱的背板（黑角）。几何组用 `ALTERNATE` 填充，
    /// 内矩形与外框重叠的部分变成洞。
    pub fn push_clip_round_hole(
        &self,
        outer: D2D_RECT_F,
        outer_r: f32,
        inner: D2D_RECT_F,
        inner_r: f32,
    ) -> Result<()> {
        unsafe {
            let a = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: outer,
                radiusX: outer_r,
                radiusY: outer_r,
            })?;
            let b = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: inner,
                radiusX: inner_r,
                radiusY: inner_r,
            })?;
            let geos = [Some(a.cast()?), Some(b.cast()?)];
            let group = self
                .factory
                .CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geos)?;
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: outer,
                geometricMask: core::mem::ManuallyDrop::new(Some(group.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: core::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            let layer = self.next_layer()?;
            self.d2d.PushLayer(&params, &layer);
            Ok(())
        }
    }

    pub fn pop_clip_round(&self) {
        self.pop_layer();
    }

    /// 轴对齐矩形裁剪（`PushAxisAlignedClip`，**不是图层**）：只裁之后的绘制，
    /// 不改变合成路径。配合 `punch_round` 用时，洞可以保持圆角，越出矩形外的部分被裁掉。
    pub fn push_clip_rect(&self, rect: D2D_RECT_F) {
        unsafe {
            self.d2d
                .PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip_rect(&self) {
        unsafe { self.d2d.PopAxisAlignedClip() };
    }

    /// 整层不透明度（翻月/翻页那种「淡入 + 位移」用：`opacity` 0.2 → 1）
    pub fn push_opacity(&self, opacity: f32) -> Result<()> {
        unsafe {
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: 0.0, top: 0.0, right: self.w, bottom: self.h },
                geometricMask: core::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: opacity.clamp(0.0, 1.0),
                opacityBrush: core::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            let layer = self.next_layer()?;
            self.d2d.PushLayer(&params, &layer);
            Ok(())
        }
    }

    pub fn pop_opacity(&self) {
        self.pop_layer();
    }

    /// 屏幕截图 → D2D 位图（dpi 与窗口一致，1 物理像素 = 1 DIP 的 96/dpi 倍）
    pub fn bitmap_from_bgra(&self, bgra: &[u8], w: u32, h: u32) -> Result<ID2D1Bitmap1> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: Default::default(),
            };
            self.d2d.CreateBitmap(
                D2D_SIZE_U { width: w, height: h },
                Some(bgra.as_ptr() as *const core::ffi::c_void),
                w * 4,
                &props,
            )
        }
    }

    pub fn set_color(&self, c: D2D1_COLOR_F) -> Result<()> {
        unsafe { self.brush.SetColor(&c) }
        Ok(())
    }

    pub fn fill_round(&self, rect: D2D_RECT_F, radius: f32) -> Result<()> {
        unsafe {
            self.d2d.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius },
                &self.brush,
            );
            Ok(())
        }
    }

    pub fn stroke_round(&self, rect: D2D_RECT_F, radius: f32, width: f32) -> Result<()> {
        unsafe {
            self.d2d.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius },
                &self.brush,
                width,
                None,
            );
            Ok(())
        }
    }

    #[allow(dead_code)]
    pub fn target_bitmap(&self) -> &ID2D1Bitmap1 {
        self.target.as_ref().expect("Gfx::target 已被 resize 释放")
    }
}

/// 动效变换矩阵（纯函数，便于单测）：`p' = anchor + k·R(deg)·(p − anchor) + d`，
/// 再乘上超采样倍率 `ss`（与基础变换同一口径）。
///
/// D2D 的行向量约定：`x' = x·M11 + y·M21 + M31`，`y' = x·M12 + y·M22 + M32`。
/// `k=1, deg=0, d=(0,0)` 时退化成 `M11=M22=ss` —— 与 `begin()` 里那份逐位一致。
pub fn anim_matrix(
    anchor: (f32, f32),
    k: f32,
    deg: f32,
    d: (f32, f32),
    ss: f32,
) -> Matrix3x2 {
    let rad = deg.to_radians();
    let (sin, cos) = (rad.sin(), rad.cos());
    let a = k * ss;
    Matrix3x2 {
        M11: a * cos,
        M12: a * sin,
        M21: -a * sin,
        M22: a * cos,
        M31: ss * (anchor.0 * (1.0 - k * cos) + anchor.1 * k * sin + d.0),
        M32: ss * (anchor.1 * (1.0 - k * cos) - anchor.0 * k * sin + d.1),
    }
}

/// 把点按矩阵变换一次（单测与离线复核用，和 D2D 同一个公式）
pub fn transform_point(m: &Matrix3x2, p: (f32, f32)) -> (f32, f32) {
    (
        p.0 * m.M11 + p.1 * m.M21 + m.M31,
        p.0 * m.M12 + p.1 * m.M22 + m.M32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// 终态必须和基础变换逐位等价：否则静止帧会整体错位。
    #[test]
    fn 恒等变换与基础变换一致() {
        let m = anim_matrix((100.0, 200.0), 1.0, 0.0, (0.0, 0.0), 2.0);
        assert!(close(m.M11, 2.0) && close(m.M22, 2.0));
        assert!(close(m.M12, 0.0) && close(m.M21, 0.0));
        assert!(close(m.M31, 0.0) && close(m.M32, 0.0));
        let p = transform_point(&m, (123.0, 47.0));
        assert!(close(p.0, 246.0) && close(p.1, 94.0), "{p:?}");
    }

    /// 锚点是不动点：面板弹入/铃铛摆动都要求「越贴锚点位移越小」。
    #[test]
    fn 锚点在任何缩放与旋转下都不动() {
        for (k, deg) in [(0.8, 0.0), (0.55, 0.0), (1.07, 0.0), (0.9, 7.0), (1.0, -9.0)] {
            let anchor = (312.0, 460.0);
            let m = anim_matrix(anchor, k, deg, (0.0, 0.0), 2.0);
            let p = transform_point(&m, anchor);
            // 锚点在逻辑坐标里被 ss 放大成设备坐标
            assert!(close(p.0, anchor.0 * 2.0), "k={k} deg={deg} x={}", p.0);
            assert!(close(p.1, anchor.1 * 2.0), "k={k} deg={deg} y={}", p.1);
        }
    }

    /// 0.8 倍 + 底右角锚点：面板左上角往里缩（内容缩小，右下角不动）。
    #[test]
    fn 缩小后左上角向锚点收拢() {
        let (w, h) = (360.0, 460.0);
        let m = anim_matrix((w - 6.0, h), 0.8, 0.0, (0.0, 0.0), 1.0);
        let tl = transform_point(&m, (0.0, 0.0));
        let br = transform_point(&m, (w, h));
        assert!(tl.0 > 60.0 && tl.1 > 70.0, "左上角应内收：{tl:?}");
        assert!(close(br.1, h), "底边留在原位：{br:?}");
        assert!(br.0 < w, "右缘略内收（锚点内缩 6px）：{br:?}");
    }

    /// 平移是加在缩放之后（逻辑 px），不受 k 影响
    #[test]
    fn 平移按逻辑像素叠加() {
        let m = anim_matrix((50.0, 50.0), 0.5, 0.0, (3.0, -4.0), 2.0);
        let p = transform_point(&m, (50.0, 50.0));
        assert!(close(p.0, 50.0 * 2.0 + 3.0 * 2.0), "{p:?}");
        assert!(close(p.1, 50.0 * 2.0 - 4.0 * 2.0), "{p:?}");
    }
}
