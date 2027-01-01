//! Gate 3/4/5/6 液态玻璃在 live 进程里的接线层。
//!
//! 职责（保持 `live/runtime.rs` 主循环改动最小）：
//!   - 读 `[liquid_glass]` 配置：`mode=auto` 且版本匹配，且 `enabled_roles` 含对应角色
//!     （`card` / `dock` / `panel` / `menu`）才启用；其余情况（默认 classic / 显式关闭）
//!     完全不启动运行时，窗口行为与旧版一致。
//!   - Gate 4：九类受管桌面卡（`MANAGED_CARD_KINDS`，不含 `Notify` 与 Dock 面板），每张卡一个
//!     `LiquidSurfaceSpec`（CardDensity 分档）；Gate 5：Dock 玻璃条作为 `SurfaceRole::Dock`
//!     表面（IconFirst 配方，固定最大条宽纹理 + 活动条矩形，随悬停展开/避让滑移走 `update_style`）。
//!     Gate 6：通知/音频/网络/电量面板作为 `SurfaceRole::Panel`（TextFirst）；动态高度面板用
//!     固定最大高度纹理 + 底部对齐活动矩形，窗口原地 resize 时逐帧 `update_style` 跟随；
//!     Dock 右键菜单通过 `minicard_menu::set_liquid_host` 的桥接在模态期间临时注册
//!     `SurfaceRole::Menu` 表面并直接挂到菜单 `Gfx`。
//!     所有表面共享同一个 `LiquidGlassRuntime` 的一次 WGC 采集；不同霜化 σ 在运行时内按 σ 分组
//!     复用（九卡 1 次 + Dock 1 次 + 面板 1 次 + 菜单 1 次，按实际存在的角色）。
//!   - 运行时健康时：注册表面、把 `SurfaceChannel` 挂到对应窗口的 `Gfx`（`attach_liquid`），
//!     跟随主题 → Clear/Deep、Gfx 重建或运行时重启后重新挂接、窗口关闭/类型不再受管/
//!     几何变化后撤销并重建；适配器 LUID 不一致时整类回退经典。
//!   - 2026-12-31 用户要求：鼠标移上去**卡片不加液态高光**。卡片仍由 `Gfx.hover` 触发既有 D2D
//!     前景重绘，但不把指针位置/悬停强度送进液态 shader（卡片不调用 `set_interaction`）。
//!     Dock 例外（Gate 5）：指针压在条内/按住/拖拽排序时把指针位置与 press 送进 Dock 表面
//!     的指针湿润光斑与水线/倒角增益。面板/菜单不驱动指针高光。
//!   - 新帧到达（`channel.serial` 增加）时请求该窗口重画（卡片/通知面板 `next_draw = now`，
//!     Dock 清 `last_sig`，音频/网络/电量置 `paint_pending` 并让主循环立即推进一拍），
//!     让现有绘制循环重画（前景仍由原 D2D 内容层绘制；`card_chrome`、Dock 与各面板
//!     `paint_inner` 在液态帧激活时跳过经典 veil/描边）。
//!   - 失败（启动失败 / 运行时线程退出 / WGC 关闭 / 设备丢失 / 共享超时 / 挂接失败 / LUID 不同）→
//!     摘掉全部旧消费者 + 通道回退 + 强制重画露出经典 WUC 背板；按 5s 退避重试，不阻塞、不黑窗。

use super::*;
use minicard_core::config::Theme;
use minicard_core::liquid_glass::{
    default_policy, CardDensity, MaterialMode, QualityTier, SurfaceRole,
};
use minicard_menu::{MenuLiquidHost, MenuLiquidRequest, MenuLiquidSession};
use minicard_shell::liquid::runtime::{
    LiquidGlassRuntime, LiquidRuntimeStats, LiquidSurfaceSpec, SurfaceChannel,
};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};

/// 失败后的重试退避（启动失败 / 运行时不健康 / 挂接失败 / 消费端硬错误）。
const RETRY_BACKOFF: Duration = Duration::from_secs(5);
/// 消费端硬错误（非超时 Acquire/Release 失败）持续多久后重建整套运行时/通道。
const CONSUMER_FAILED_GRACE: Duration = Duration::from_secs(3);

/// Gate 6：动态高度面板的固定最大纹理高度（DIP，按当前 DPI 换算物理 px）。
///
/// 面板窗口高会随数据/分页动画逐帧变化（`Gfx::resize`），无法每次重建共享纹理；改为
/// 固定最大高度纹理 + 底边对齐的 `active_rect_px`，高度变化只走 `update_style`。
/// 取值 = 面板布局可达最大高度 + 余量：通知窗固定 460；音频最大约 326；网络列表最大
/// 约 318（密码页 244）；电量固定 108。超过时仍会回退到真实高度并触发一次重建。
const PANEL_AUDIO_MAX_H_DIP: f32 = 360.0;
const PANEL_NETWORK_MAX_H_DIP: f32 = 360.0;
const PANEL_BATTERY_MAX_H_DIP: f32 = 140.0;

pub(super) struct LiquidHost {
    runtime: Option<Arc<LiquidGlassRuntime>>,
    surfaces: Vec<HostSurface>,
    /// 失败后的重试时刻（启动失败/不健康/挂接失败/配置不足时跳过重试）。
    retry_after: Option<Instant>,
    /// 菜单液态桥接共享状态（`minicard_menu::set_liquid_host` 安装的宿主只持 Weak）。
    menu_state: Arc<Mutex<MenuLiquidState>>,
}

/// 菜单桥接读取的运行时/样式快照（每次 `sync` 结束发布；菜单右键发生在主循环事件阶段）。
struct MenuLiquidState {
    runtime: Option<Arc<LiquidGlassRuntime>>,
    enabled: bool,
    mode: MaterialMode,
    intensity: f32,
}

impl Default for MenuLiquidState {
    fn default() -> Self {
        Self {
            runtime: None,
            enabled: false,
            mode: MaterialMode::Clear,
            intensity: 1.0,
        }
    }
}

/// live 进程安装到 `minicard-menu` 的液态桥接：菜单窗创建时注册 `SurfaceRole::Menu` 表面、
/// 把共享纹理挂到菜单 `Gfx`；菜单关闭时注销表面。
struct LiveMenuLiquidHost {
    state: Weak<Mutex<MenuLiquidState>>,
}

impl MenuLiquidHost for LiveMenuLiquidHost {
    fn open(&self, req: &mut MenuLiquidRequest<'_>) -> Option<Box<dyn MenuLiquidSession>> {
        let (runtime, mode, intensity) = {
            let st = self.state.upgrade()?;
            let guard = st.lock().ok()?;
            if !guard.enabled {
                return None;
            }
            (guard.runtime.clone()?, guard.mode, guard.intensity)
        };
        let spec = menu_liquid_spec(mode, intensity, req.w_px, req.h_px, req.dpi, req.radius_dip);
        let channel = match runtime.register(HWND(req.hwnd as *mut core::ffi::c_void), spec) {
            Ok(c) => c,
            Err(e) => {
                minicard_shell::mlog!("菜单液态表面注册失败（本菜单保持经典 WUC）：{e}");
                return None;
            }
        };
        if let Err(e) = req.gfx.attach_liquid(channel.clone()) {
            runtime.unregister(&channel);
            minicard_shell::mlog!("菜单液态挂接失败（本菜单保持经典 WUC）：{e:?}");
            return None;
        }
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if std::env::var_os("MC_LIQUID_STATS_ONLY").is_none() {
            if let Some(dir) = std::env::var_os("MC_LIQUID_DUMP_DIR").map(std::path::PathBuf::from) {
                if req.gfx.dump.is_none() {
                    req.gfx.dump = Some(dir.join("menu_frame.bgra"));
                }
            }
        }
        Some(Box::new(LiveMenuLiquidSession { runtime, channel }))
    }
}

struct LiveMenuLiquidSession {
    runtime: Arc<LiquidGlassRuntime>,
    channel: Arc<SurfaceChannel>,
}

impl MenuLiquidSession for LiveMenuLiquidSession {
    fn wait_ready(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.channel.serial.load(Ordering::Acquire) > 0
                || self.channel.fallback.load(Ordering::Acquire)
                || Instant::now() >= deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn ready(&self) -> bool {
        self.channel.serial.load(Ordering::Acquire) > 0
            && !self.channel.fallback.load(Ordering::Acquire)
    }

    fn finish(self: Box<Self>) {
        self.runtime.unregister(&self.channel);
    }
}

struct HostSurface {
    hwnd: isize,
    channel: Arc<SurfaceChannel>,
    seen_serial: u64,
    spec: LiquidSurfaceSpec,
    /// 最近一次写给运行时的交互值 `[px, py, pointer_on, hover, press]`（仅 Dock 用；
    /// 值没变就不调 `set_interaction`，避免每拍无谓持锁/信号）。
    last_interaction: [f32; 5],
    /// 该表面 `consumer_failed` 自何时起持续为真（仅硬错误；合法越界不置位）。
    consumer_failed_since: Option<Instant>,
}

/// 表面种类（dump 文件名 / 重画落点；实际查找仍按 hwnd）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceTag {
    Card,
    Dock,
    NotifyPanel,
    AudioPanel,
    AuxNetwork,
    AuxBattery,
}

struct DesiredSurface {
    hwnd: isize,
    spec: LiquidSurfaceSpec,
    tag: SurfaceTag,
    /// Dock：液态纹理在窗内 DIP 坐标的目标矩形 `[left, top, right, bottom]`；其余 = None。
    dst_dip: Option<[f32; 4]>,
}

/// Dock 玻璃条固定最大宽纹理的布局（Gate 5）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct DockLiquidLayout {
    tex_w_px: u32,
    tex_h_px: u32,
    /// 纹理左上角相对窗口左上角（物理 px）。
    offset_px: [i32; 2],
    /// 纹理目标矩形（窗内 DIP `[left, top, right, bottom]`），交给 `Gfx::set_liquid_destination_dip`。
    dst_dip: [f32; 4],
    /// 当前悬停进度下活动玻璃条矩形（纹理局部物理 px `[left, top, right, bottom]`）。
    active_rect_px: [f32; 4],
    /// 自动避让根偏移滑移量（物理 px，向下为正），作为背景采样偏移。
    capture_shift_px: [f32; 2],
    scale: f32,
}

/// Dock 液态指针交互（纹理局部物理 px + 归一化权重）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct DockInteraction {
    pointer_px: [f32; 2],
    pointer_on: f32,
    hover: f32,
    press: f32,
}

impl DockInteraction {
    const NONE: Self = Self {
        pointer_px: [0.0, 0.0],
        pointer_on: 0.0,
        hover: 0.0,
        press: 0.0,
    };
}

/// 按 Dock 当前 Tokens / DPI / 悬停进度 / 避让滑移计算固定纹理与活动条布局（纯函数，可单测）。
///
/// - 纹理 = 条最大悬停宽度 `bar_w_max` × 条高 `bar_h`（物理 px），固定在窗口底部条区域；
///   窗口顶部气泡/菜单预留不占纹理。悬停展开/收起只改活动矩形宽度（居中），不重建共享纹理。
/// - 避让滑移由合成根 `Offset.Y` 实现，窗口位置不变；`capture_shift_px` 让着色采样跟随实际
///   屏幕位置，避免滑入/滑出时仍采到旧位置的背景。
fn dock_liquid_layout(
    t: &minicard_cards::dock::Tokens,
    dpi: f32,
    ease: f32,
    slide: f32,
) -> DockLiquidLayout {
    let scale = if dpi > 0.0 && dpi.is_finite() { dpi / 96.0 } else { 1.0 };
    let win_w_px = (t.w * scale).round().max(1.0) as i32;
    let tex_w_px = ((t.bar_w_max * scale).round().max(1.0) as u32).min(win_w_px.max(1) as u32);
    let tex_h_px = (t.bar_h * scale).round().max(1.0) as u32;
    let offset_x = (win_w_px - tex_w_px as i32) / 2;
    let offset_y = (t.top * scale).round() as i32;
    let dst_dip = [
        offset_x as f32 / scale,
        offset_y as f32 / scale,
        (offset_x + tex_w_px as i32) as f32 / scale,
        (offset_y + tex_h_px as i32) as f32 / scale,
    ];
    let ease = if ease.is_finite() { ease.clamp(0.0, 1.0) } else { 0.0 };
    let bw_dip = t.bar_w0 + (t.bar_w_max - t.bar_w0) * ease;
    let bw_px = (bw_dip * scale).clamp(1.0, tex_w_px as f32);
    let cx = tex_w_px as f32 * 0.5;
    let active_rect_px = [
        (cx - bw_px * 0.5).max(0.0),
        0.0,
        (cx + bw_px * 0.5).min(tex_w_px as f32),
        tex_h_px as f32,
    ];
    let shift = autohide::slide_offset_px(t.bar_h, dpi, slide);
    DockLiquidLayout {
        tex_w_px,
        tex_h_px,
        offset_px: [offset_x, offset_y],
        dst_dip,
        active_rect_px,
        capture_shift_px: [0.0, if shift.is_finite() { shift } else { 0.0 }],
        scale,
    }
}

/// Dock 液态表面规格（角色 Dock / IconFirst；几何字段来自布局，活动矩形与采样偏移走样式更新）。
fn dock_liquid_spec(cfg: &Config, t: &minicard_cards::dock::Tokens, layout: &DockLiquidLayout) -> LiquidSurfaceSpec {
    LiquidSurfaceSpec {
        role: SurfaceRole::Dock,
        mode: theme_mode(cfg.settings.theme),
        policy: default_policy(SurfaceRole::Dock),
        tier: QualityTier::Balanced,
        intensity: cfg.liquid_glass.safe_intensity(),
        radius_dip: t.radius,
        scale: layout.scale,
        w_px: layout.tex_w_px,
        h_px: layout.tex_h_px,
        card_density: None,
        offset_px: layout.offset_px,
        active_rect_px: Some(layout.active_rect_px),
        capture_shift_px: layout.capture_shift_px,
    }
}

/// Gate 6：通知面板（固定尺寸，整窗纹理）的液态规格。
///
/// 通知面板与九卡同用 `Panel / TextFirst / Balanced`，Light→Clear、其余→Deep；
/// 半径沿用通知卡 `radius_of(CardKind::Notify, w, h)`，与经典圆角一致。
fn notify_panel_surface_spec(cfg: &Config, w_dip: f32, h_dip: f32, dpi: f32) -> LiquidSurfaceSpec {
    let scale = if dpi > 0.0 && dpi.is_finite() { dpi / 96.0 } else { 1.0 };
    let w_px = (w_dip * scale).round().max(1.0) as u32;
    let h_px = (h_dip * scale).round().max(1.0) as u32;
    LiquidSurfaceSpec {
        role: SurfaceRole::Panel,
        mode: theme_mode(cfg.settings.theme),
        policy: default_policy(SurfaceRole::Panel),
        tier: QualityTier::Balanced,
        intensity: cfg.liquid_glass.safe_intensity(),
        radius_dip: radius_of(CardKind::Notify, w_dip, h_dip),
        scale,
        w_px,
        h_px,
        card_density: None,
        offset_px: [0, 0],
        active_rect_px: None,
        capture_shift_px: [0.0, 0.0],
    }
}

/// Gate 6：动态高度面板（音频/网络/电量）的液态规格（纯函数，可单测）。
///
/// - 纹理固定为 `w_px × max_h_dip·scale`（圆整向上），窗口实际高 `cur_h_px` 变化只改
///   `offset_px`（负值，把纹理底边对齐窗口底边）与 `active_rect_px`（纹理底部 `cur_h_px`
///   高的活动矩形）——都是 `update_style` 项，不重建共享纹理；窗口原地 resize 时
///   `Gfx` 保留消费者并自动按底边对齐铺纹理。
/// - `cur_h_px` 意外超过固定最大高度时纹理临时取真实高度、活动矩形铺满（不会截断面板）。
#[allow(clippy::too_many_arguments)]
fn fixed_panel_surface_spec(
    cfg: &Config,
    radius_dip: f32,
    scale: f32,
    w_px: i32,
    cur_h_px: i32,
    max_h_dip: f32,
) -> LiquidSurfaceSpec {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let max_h_px = (max_h_dip.max(1.0) * scale).ceil().max(1.0) as u32;
    let tex_w = w_px.max(1) as u32;
    let cur_h_px = cur_h_px.max(1) as u32;
    let tex_h = max_h_px.max(cur_h_px);
    let active_top = tex_h.saturating_sub(cur_h_px) as f32;
    let offset_y = cur_h_px as i32 - tex_h as i32;
    LiquidSurfaceSpec {
        role: SurfaceRole::Panel,
        mode: theme_mode(cfg.settings.theme),
        policy: default_policy(SurfaceRole::Panel),
        tier: QualityTier::Balanced,
        intensity: cfg.liquid_glass.safe_intensity(),
        radius_dip,
        scale,
        w_px: tex_w,
        h_px: tex_h,
        card_density: None,
        offset_px: [0, offset_y],
        active_rect_px: Some([0.0, active_top, tex_w as f32, tex_h as f32]),
        capture_shift_px: [0.0, 0.0],
    }
}

/// Gate 6：面板在窗内 DIP 的目标矩形（固定最大高度纹理，底边对齐当前窗口底边）。
/// 当前实现由 `Gfx::set_liquid_bottom_anchored(true)` 自动处理，这个纯函数用于单测/核对。
#[allow(dead_code)]
fn panel_dst_dip(scale: f32, cur_h_px: i32, tex_h_px: u32) -> [f32; 4] {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let tex_h_dip = tex_h_px as f32 / scale;
    let top = cur_h_px as f32 / scale - tex_h_dip;
    [0.0, top, 0.0, top + tex_h_dip]
}

/// Gate 6：菜单（Dock 右键菜单）的液态规格：`Menu / TextFirst / Balanced`，圆角 12 DIP，
/// 整窗纹理；Light→Clear、其余→Deep（由 live 宿主按当前配置传入 mode/intensity）。
fn menu_liquid_spec(
    mode: MaterialMode,
    intensity: f32,
    w_px: u32,
    h_px: u32,
    dpi: f32,
    radius_dip: f32,
) -> LiquidSurfaceSpec {
    let scale = if dpi > 0.0 && dpi.is_finite() { dpi / 96.0 } else { 1.0 };
    LiquidSurfaceSpec {
        role: SurfaceRole::Menu,
        mode,
        policy: default_policy(SurfaceRole::Menu),
        tier: QualityTier::Balanced,
        intensity,
        radius_dip,
        scale,
        w_px: w_px.max(1),
        h_px: h_px.max(1),
        card_density: None,
        offset_px: [0, 0],
        active_rect_px: None,
        capture_shift_px: [0.0, 0.0],
    }
}

/// 窗内 DIP 指针（仅压在玻璃条内/拖拽中为 Some）→ 纹理局部物理 px 与归一化交互权重。
fn dock_interaction(
    pointer_dip: Option<(f32, f32)>,
    press: bool,
    layout: &DockLiquidLayout,
) -> DockInteraction {
    let Some((x, y)) = pointer_dip else {
        return DockInteraction::NONE;
    };
    let px = [
        ((x - layout.dst_dip[0]) * layout.scale).clamp(0.0, layout.tex_w_px as f32),
        ((y - layout.dst_dip[1]) * layout.scale).clamp(0.0, layout.tex_h_px as f32),
    ];
    DockInteraction {
        pointer_px: px,
        pointer_on: 1.0,
        hover: 1.0,
        press: if press { 1.0 } else { 0.0 },
    }
}

fn gfx_ref<'a>(
    wins: &'a [CardWin],
    dock: Option<&'a DockWin>,
    audio: Option<&'a AudioPanel>,
    aux: Option<&'a AuxPanel>,
    hwnd: isize,
) -> Option<&'a Gfx> {
    if let Some(win) = wins.iter().find(|w| w.hwnd.0 as isize == hwnd) {
        win.gfx.as_ref()
    } else if let Some(d) = dock.filter(|d| d.hwnd.0 as isize == hwnd) {
        d.gfx.as_ref()
    } else if let Some(a) = audio.filter(|a| a.hwnd.0 as isize == hwnd) {
        a.gfx.as_ref()
    } else {
        aux.filter(|a| a.hwnd.0 as isize == hwnd)
            .and_then(|a| a.gfx.as_ref())
    }
}

fn with_gfx_mut<R>(
    wins: &mut [CardWin],
    mut dock: Option<&mut DockWin>,
    mut audio: Option<&mut AudioPanel>,
    mut aux: Option<&mut AuxPanel>,
    hwnd: isize,
    f: impl FnOnce(&mut Gfx) -> R,
) -> Option<R> {
    if let Some(win) = wins.iter_mut().find(|w| w.hwnd.0 as isize == hwnd) {
        return win.gfx.as_mut().map(f);
    }
    if let Some(d) = dock.as_deref_mut() {
        if d.hwnd.0 as isize == hwnd {
            return d.gfx.as_mut().map(f);
        }
    }
    if let Some(a) = audio.as_deref_mut() {
        if a.hwnd.0 as isize == hwnd {
            return a.gfx.as_mut().map(f);
        }
    }
    if let Some(a) = aux.as_deref_mut() {
        if a.hwnd.0 as isize == hwnd {
            return a.gfx.as_mut().map(f);
        }
    }
    None
}

/// 请求该窗口下一拍重画；Dock 额外清 `last_sig=0` 穿透它自己的绘制门控（悬停/动画/静置 1s）。
/// 音频/网络/电量面板没有 `next_draw`：置 `paint_pending` 让下一次 `tick` 重画，并在有可见
/// 动画时返回 `true`（调用方把主循环 `earliest` 设为 now，下一拍立即补画液态帧）。
fn request_redraw(
    wins: &mut [CardWin],
    dock: Option<&mut DockWin>,
    audio: Option<&mut AudioPanel>,
    aux: Option<&mut AuxPanel>,
    hwnd: isize,
    now: Instant,
) -> bool {
    if let Some(win) = wins.iter_mut().find(|w| w.hwnd.0 as isize == hwnd) {
        win.next_draw = now;
        return false;
    }
    if let Some(d) = dock {
        if d.hwnd.0 as isize == hwnd {
            d.last_sig = 0;
            // 空闲态（next_draw 约 1s 后）立即唤醒；悬停/滑移动画期间保留 tick_dock 的
            // 显示帧排程（未来 <60ms），避免把 next_draw 重置为 now 打乱节拍形成自激循环。
            if d.next_draw.saturating_duration_since(now) > Duration::from_millis(60) {
                d.next_draw = now;
            }
            return false;
        }
    }
    if let Some(a) = audio {
        if a.hwnd.0 as isize == hwnd {
            a.paint_pending = true;
            return a.open;
        }
    }
    if let Some(a) = aux {
        if a.hwnd.0 as isize == hwnd {
            a.paint_pending = true;
            return a.open;
        }
    }
    false
}

impl LiquidHost {
    pub(super) fn new() -> Self {
        let menu_state = Arc::new(Mutex::new(MenuLiquidState::default()));
        let weak = Arc::downgrade(&menu_state);
        minicard_menu::set_liquid_host(Some(Arc::new(LiveMenuLiquidHost { state: weak })));
        Self {
            runtime: None,
            surfaces: Vec::new(),
            retry_after: None,
            menu_state,
        }
    }

    #[allow(dead_code)]
    pub(super) fn runtime_stats(&self) -> Option<LiquidRuntimeStats> {
        self.runtime.as_ref().map(|r| r.stats())
    }

    /// 把当前运行时/角色启用状态发布给菜单桥接（每次 `sync` 结束都调）。
    fn publish_menu_state(&self, cfg: &Config, want_menu: bool) {
        if let Ok(mut st) = self.menu_state.lock() {
            st.enabled = want_menu && self.runtime.is_some();
            st.runtime = if st.enabled { self.runtime.clone() } else { None };
            st.mode = theme_mode(cfg.settings.theme);
            st.intensity = cfg.liquid_glass.safe_intensity();
        }
    }

    /// 停止运行时并回退全部已注册表面：摘掉目标窗口 `Gfx` 上的旧消费者（否则旧通道
    /// `fallback=true` 会永久阻塞下次重挂），并立即请求重画让经典 WUC 背板马上露出来。
    /// 返回是否还需要立即推一拍主循环（音频/网络/电量面板的 `paint_pending`）。
    fn stop_all(
        &mut self,
        wins: &mut [CardWin],
        mut dock: Option<&mut DockWin>,
        mut audio: Option<&mut AudioPanel>,
        mut aux: Option<&mut AuxPanel>,
        now: Instant,
        why: &str,
    ) -> bool {
        let had = self.runtime.take();
        let hwnds: Vec<isize> = self.surfaces.iter().map(|s| s.hwnd).collect();
        let mut need_push = false;
        for &h in &hwnds {
            with_gfx_mut(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                h,
                |g| g.detach_liquid(),
            );
            need_push |= request_redraw(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                h,
                now,
            );
        }
        if let Some(rt) = had {
            for s in self.surfaces.drain(..) {
                rt.unregister(&s.channel);
            }
            drop(rt);
            minicard_shell::mlog!("液态玻璃：{why} → 已回退经典 WUC 背板（窗口/前景/交互不变）");
        }
        self.surfaces.clear();
        need_push
    }

    /// 每拍调用（放在 `now` 已取、热载已完成、Dock tick 与面板 tick 之后、卡片绘制之前；
    /// 当前在 `tick_dock` 之后）。只做轻量状态比对；实际 GPU 工作都在运行时的独立线程里。
    /// 返回 `true` 表示音频/网络/电量面板需要立刻补画一拍（新液态帧已就绪/刚回退），
    /// 调用方应把本轮等待时间设为 0。
    pub(super) fn sync(
        &mut self,
        cfg: &Config,
        wins: &mut [CardWin],
        mut dock: Option<&mut DockWin>,
        mut audio: Option<&mut AudioPanel>,
        mut aux: Option<&mut AuxPanel>,
        now: Instant,
    ) -> bool {
        let want_card = cfg.liquid_glass.role_enabled(SurfaceRole::Card);
        let want_dock = cfg.liquid_glass.role_enabled(SurfaceRole::Dock);
        let want_panel = cfg.liquid_glass.role_enabled(SurfaceRole::Panel);
        let want_menu = cfg.liquid_glass.role_enabled(SurfaceRole::Menu);
        if !want_card && !want_dock && !want_panel && !want_menu {
            let need_push = self.stop_all(
                wins,
                dock,
                audio,
                aux,
                now,
                "配置为 classic / 未启用 card / dock / panel / menu 角色",
            );
            self.retry_after = None;
            self.publish_menu_state(cfg, false);
            return need_push;
        }
        // 当前帧应接入的表面：九类受管桌面卡 + Dock 玻璃条 + 活动中的通知/音频/网络/电量面板。
        let mut desired: Vec<DesiredSurface> = Vec::new();
        if want_card {
            for win in wins.iter() {
                let Some(spec) = surface_spec(cfg, win) else {
                    continue;
                };
                desired.push(DesiredSurface {
                    hwnd: win.hwnd.0 as isize,
                    spec,
                    tag: SurfaceTag::Card,
                    dst_dip: None,
                });
            }
        }
        if want_panel {
            // 通知面板（常驻隐藏窗，居中面板动画/可见期间接入；整窗固定尺寸纹理）。
            for win in wins.iter().filter(|w| w.panel) {
                let active = win.panel_anim.is_some()
                    || unsafe { IsWindowVisible(win.hwnd).as_bool() };
                if !active || win.gfx.is_none() {
                    continue;
                }
                let spec = notify_panel_surface_spec(cfg, win.w, win.h, win.dpi);
                desired.push(DesiredSurface {
                    hwnd: win.hwnd.0 as isize,
                    spec,
                    tag: SurfaceTag::NotifyPanel,
                    dst_dip: None,
                });
            }
            // 音频面板：固定宽度、高度随设备列表/布局变化（底部对齐固定最大高度纹理）。
            if let Some(ap) = audio.as_deref() {
                if (ap.open || ap.anim.is_some()) && ap.gfx.is_some() {
                    let scale = if ap.dpi > 0.0 && ap.dpi.is_finite() {
                        ap.dpi / 96.0
                    } else {
                        1.0
                    };
                    let spec = fixed_panel_surface_spec(
                        cfg,
                        minicard_cards::audiopanel::RADIUS,
                        scale,
                        ap.w_px,
                        ap.h_px,
                        PANEL_AUDIO_MAX_H_DIP,
                    );
                    desired.push(DesiredSurface {
                        hwnd: ap.hwnd.0 as isize,
                        spec,
                        tag: SurfaceTag::AudioPanel,
                        dst_dip: None,
                    });
                }
            }
            // 网络 / 电量共用窗：网络页高度随列表/分页逐帧变化，电量页固定 108 DIP。
            if let Some(ax) = aux.as_deref() {
                if (ax.open || ax.anim.is_some()) && ax.gfx.is_some() {
                    let scale = if ax.dpi > 0.0 && ax.dpi.is_finite() {
                        ax.dpi / 96.0
                    } else {
                        1.0
                    };
                    let (tag, radius, max_h) = match ax.kind {
                        AuxKind::Network => (
                            SurfaceTag::AuxNetwork,
                            minicard_cards::netpanel::RADIUS,
                            PANEL_NETWORK_MAX_H_DIP,
                        ),
                        AuxKind::Battery => (
                            SurfaceTag::AuxBattery,
                            minicard_cards::powerpanel::RADIUS,
                            PANEL_BATTERY_MAX_H_DIP,
                        ),
                    };
                    let spec = fixed_panel_surface_spec(
                        cfg, radius, scale, ax.w_px, ax.h_px, max_h,
                    );
                    desired.push(DesiredSurface {
                        hwnd: ax.hwnd.0 as isize,
                        spec,
                        tag,
                        dst_dip: None,
                    });
                }
            }
        }
        // Dock 液态交互（仅 Dock 角色启用且 Dock 窗口存在时）。
        let mut dock_state: Option<(isize, DockInteraction)> = None;
        if want_dock {
            if let Some(d) = dock.as_deref() {
                // 完全下潜（自动避让/全屏隐藏到位）时撤销 Dock 表面：窗口不可见却仍让运行时
                // 渲染会产生无人消费的 busy 帧（key=1 无人归还）和多余霜化；滑入/滑出过程中
                // 仍保留（`tick_dock` 的 liquid_sliding 会逐帧重画消费），回浮即可重新注册。
                let dock_fully_hidden = d.slide >= 1.0 - 1e-4 && !d.input_interactive;
                if cfg.dock.enabled && d.gfx.is_some() && !dock_fully_hidden {
                    let layout = dock_liquid_layout(&d.t, d.dpi, d.ease, d.slide);
                    let spec = dock_liquid_spec(cfg, &d.t, &layout);
                    let inter = dock_interaction(d.liquid_ptr_dip, d.liquid_press, &layout);
                    let hwnd = d.hwnd.0 as isize;
                    desired.push(DesiredSurface {
                        hwnd,
                        spec,
                        tag: SurfaceTag::Dock,
                        dst_dip: Some(layout.dst_dip),
                    });
                    dock_state = Some((hwnd, inter));
                }
            }
        }
        if desired.is_empty() && !want_menu {
            let need_push = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                "没有可接入的液态表面",
            );
            self.retry_after = None;
            self.publish_menu_state(cfg, false);
            return need_push;
        }
        // 失败退避：启动失败 / 运行时不健康 / 挂接失败后 5s 内不再重试。
        if let Some(t) = self.retry_after {
            if now < t {
                return false;
            }
            self.retry_after = None;
        }
        if self.runtime.is_none() {
            match LiquidGlassRuntime::start() {
                Ok(rt) => {
                    minicard_shell::mlog!(
                        "液态玻璃运行时启动（Gate 6：{} 个表面共享采集；卡片/Dock/面板 + 菜单按需，WGC + 共享纹理）",
                        desired.len()
                    );
                    self.runtime = Some(Arc::new(rt));
                }
                Err(e) => {
                    minicard_shell::mlog!("液态玻璃启动失败（保持经典背板，5s 后重试）：{e}");
                    self.retry_after = Some(now + RETRY_BACKOFF);
                    self.publish_menu_state(cfg, false);
                    return false;
                }
            }
        }
        // 健康检查（把对 runtime 的借用限制在小块里，失败分支要 &mut self 回退）。
        let unhealthy = {
            let rt = self.runtime.as_ref().expect("刚确保存在");
            if rt.is_healthy() {
                None
            } else {
                Some(rt.stats().last_error)
            }
        };
        if let Some(msg) = unhealthy {
            let need_push = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                &format!("运行时线程不健康（{msg}）"),
            );
            self.retry_after = Some(now + RETRY_BACKOFF);
            self.publish_menu_state(cfg, false);
            return need_push;
        }
        // 适配器一致性：中央采集/着色设备与本进程所有已建 Gfx 的目标窗口设备必须同 LUID，
        // 否则共享纹理不可用。任一目标窗口读不到 LUID 也按不成立处理（整类回退经典，
        // 5s 后重试），不冒险挂接。
        let luid_mismatch = {
            let rt = self.runtime.as_ref().expect("刚确保存在");
            let want_luid = rt.adapter_luid();
            desired.iter().any(|d| {
                gfx_ref(
                    wins,
                    dock.as_deref(),
                    audio.as_deref(),
                    aux.as_deref(),
                    d.hwnd,
                )
                .is_some_and(|g| g.adapter_luid() != Some(want_luid))
            })
        };
        if luid_mismatch {
            let need_push = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                "中央设备与窗口 Gfx 适配器 LUID 不一致或读不到",
            );
            self.retry_after = Some(now + RETRY_BACKOFF);
            self.publish_menu_state(cfg, false);
            return need_push;
        }

        let mut need_push = false;
        // 撤销不再受管 / 几何变化的旧表面（先摘旧消费者再让通道回退，窗口立即重画经典背板）。
        let mut removed: Vec<Arc<SurfaceChannel>> = Vec::new();
        let mut i = 0;
        while i < self.surfaces.len() {
            let s = &self.surfaces[i];
            let keep = desired
                .iter()
                .find(|d| d.hwnd == s.hwnd)
                .is_some_and(|d| !geometry_changed(&s.spec, &d.spec));
            if keep {
                i += 1;
                continue;
            }
            let s = self.surfaces.remove(i);
            with_gfx_mut(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                s.hwnd,
                |g| g.detach_liquid(),
            );
            need_push |= request_redraw(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                s.hwnd,
                now,
            );
            removed.push(s.channel);
        }
        if !removed.is_empty() {
            if let Some(rt) = self.runtime.as_ref() {
                for ch in &removed {
                    rt.unregister(ch);
                }
            }
        }

        // 为新出现的卡片 / Dock / 面板注册表面（同一运行时共享一次采集与按 σ 分组的霜化）。
        let mut register_err: Option<String> = None;
        {
            let rt = self.runtime.as_ref().expect("刚确保存在");
            for d in &desired {
                if self.surfaces.iter().any(|s| s.hwnd == d.hwnd) {
                    continue;
                }
                match rt.register(HWND(d.hwnd as *mut core::ffi::c_void), d.spec) {
                    Ok(channel) => self.surfaces.push(HostSurface {
                        hwnd: d.hwnd,
                        channel,
                        seen_serial: 0,
                        spec: d.spec,
                        last_interaction: [0.0; 5],
                        consumer_failed_since: None,
                    }),
                    Err(e) => {
                        register_err = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(e) = register_err {
            let need_push = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                "注册液态表面失败",
            );
            self.retry_after = Some(now + RETRY_BACKOFF);
            self.publish_menu_state(cfg, false);
            minicard_shell::mlog!("液态玻璃注册表面失败（保持经典，5s 后重试）：{e}");
            return need_push;
        }

        // 样式/主题/强度/密度/Dock 活动条矩形/面板动态高度（offset + active rect）/
        // 避让采样偏移变化：更新配方并标脏，下一拍由运行时重渲该表面（不重建共享纹理）。
        {
            let rt = self.runtime.as_ref().expect("刚确保存在");
            for d in &desired {
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.hwnd == d.hwnd) {
                    if s.spec != d.spec {
                        rt.update_style(&s.channel, d.spec);
                        s.spec = d.spec;
                    }
                }
            }
        }

        // dev-hooks 取证落盘目标（只在显式设 MC_LIQUID_DUMP_DIR 时；生产不设）。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let dump_targets: Vec<Option<std::path::PathBuf>> = {
            let stats_only = std::env::var_os("MC_LIQUID_STATS_ONLY").is_some();
            let dir = if stats_only {
                None
            } else {
                std::env::var_os("MC_LIQUID_DUMP_DIR").map(std::path::PathBuf::from)
            };
            desired
                .iter()
                .map(|d| {
                    dir.as_ref().map(|dir| match d.tag {
                        SurfaceTag::Card => wins
                            .iter()
                            .find(|w| w.hwnd.0 as isize == d.hwnd)
                            .map(|w| dump_path(dir, w))
                            .unwrap_or_else(|| dir.join("card_frame_unknown.bgra")),
                        SurfaceTag::Dock => dir.join("dock_frame.bgra"),
                        SurfaceTag::NotifyPanel => dir.join("panel_notify_frame.bgra"),
                        SurfaceTag::AudioPanel => dir.join("panel_audio_frame.bgra"),
                        SurfaceTag::AuxNetwork => dir.join("panel_network_frame.bgra"),
                        SurfaceTag::AuxBattery => dir.join("panel_battery_frame.bgra"),
                    })
                })
                .collect()
        };

        // 挂接/重挂 + 新帧触发重画 + 消费端硬错误计时。
        let mut attach_err: Option<(isize, String)> = None;
        let mut rebuild_runtime = false;
        for (di, d) in desired.iter().enumerate() {
            #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
            let _ = di;
            let Some(si) = self.surfaces.iter().position(|s| s.hwnd == d.hwnd) else {
                continue;
            };
            let channel = self.surfaces[si].channel.clone();
            let want_ptr = Arc::as_ptr(&channel) as usize;
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let dump_target = dump_targets.get(di).cloned().flatten();
            let mut attached_now = false;
            let mut local_err: Option<String> = None;
            with_gfx_mut(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                d.hwnd,
                |g| {
                    if g.liquid_channel_id() != Some(want_ptr) {
                        match g.attach_liquid(channel.clone()) {
                            Ok(()) => attached_now = true,
                            Err(e) => {
                                local_err = Some(format!("{e:?}"));
                                return;
                            }
                        }
                    }
                    // Gate 6 面板的固定最大高度纹理：窗口原地 resize 时保留消费者、底边对齐；
                    // 通知面板是精确尺寸（仍是整窗绘制），Dock/卡片保持精确纹理语义。
                    match d.tag {
                        SurfaceTag::Card | SurfaceTag::Dock => {
                            g.set_liquid_keep_on_resize(false);
                            g.set_liquid_bottom_anchored(false);
                        }
                        SurfaceTag::NotifyPanel => {
                            g.set_liquid_keep_on_resize(true);
                            g.set_liquid_bottom_anchored(false);
                        }
                        SurfaceTag::AudioPanel
                        | SurfaceTag::AuxNetwork
                        | SurfaceTag::AuxBattery => {
                            g.set_liquid_keep_on_resize(true);
                            g.set_liquid_bottom_anchored(true);
                        }
                    }
                    // Dock：纹理只盖玻璃条（窗内 DIP 矩形）；面板由 bottom_anchored 自动贴底；
                    // 卡片不设 = 整窗。
                    if let Some([l, t, r, b]) = d.dst_dip {
                        g.set_liquid_destination_dip(l, t, r - l, b - t);
                    }
                    // dev-hooks 取证：每张卡各自落一份呈现帧，Dock 落 dock_frame.bgra，面板各落
                    // panel_*_frame.bgra（Gfx::dump 既有能力；生产/未设环境变量时不写任何东西）。
                    // 网络/电量共用同一 Gfx：随种类切换更新落盘路径，网络页最后一帧留在
                    // panel_network_frame.bgra，电量页起写 panel_battery_frame.bgra。
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if let Some(p) = &dump_target {
                        g.dump = Some(p.clone());
                    }
                },
            );
            if let Some(e) = local_err {
                attach_err = Some((d.hwnd, e));
                break;
            }
            if attached_now {
                // 新消费者 seen_serial=0：无论运行时是否已产出过帧，都立刻重画一次把液态铺上
                // （修复 Gfx 绘制失败重建 / 运行时重启后只挂不画、要等下次内容刷新才显形）。
                need_push |= request_redraw(
                    wins,
                    dock.as_deref_mut(),
                    audio.as_deref_mut(),
                    aux.as_deref_mut(),
                    d.hwnd,
                    now,
                );
            }
            let s = &mut self.surfaces[si];
            // 消费端硬错误兜底（R-3）：只有 `consumer_failed`（Gfx 的 Acquire/Release 非超时失败）
            // 持续 3s 才重建运行时/通道；卡片合法越界 / Dock 临时越界只置 `fallback`，不触发重建。
            if s.channel.consumer_failed.load(Ordering::Acquire) {
                let since = *s.consumer_failed_since.get_or_insert(now);
                if now.duration_since(since) >= CONSUMER_FAILED_GRACE {
                    rebuild_runtime = true;
                }
            } else {
                s.consumer_failed_since = None;
            }
            // 新背景帧 → 立刻让该窗口重画（前景文字/图标照旧由原 draw 层画）
            let serial = s.channel.serial.load(Ordering::Acquire);
            if serial > s.seen_serial {
                s.seen_serial = serial;
                need_push |= request_redraw(
                    wins,
                    dock.as_deref_mut(),
                    audio.as_deref_mut(),
                    aux.as_deref_mut(),
                    d.hwnd,
                    now,
                );
            }
        }
        if let Some((hwnd, e)) = attach_err {
            minicard_shell::mlog!("液态玻璃挂接表面失败（hwnd 0x{hwnd:x}，保持经典，5s 后重试）：{e}");
            let need = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                "挂接共享纹理失败",
            );
            self.retry_after = Some(now + RETRY_BACKOFF);
            self.publish_menu_state(cfg, false);
            return need_push || need;
        }
        if rebuild_runtime {
            let need = self.stop_all(
                wins,
                dock.as_deref_mut(),
                audio.as_deref_mut(),
                aux.as_deref_mut(),
                now,
                "消费端硬错误持续 3s → 重建运行时/通道",
            );
            self.retry_after = Some(now + RETRY_BACKOFF);
            self.publish_menu_state(cfg, false);
            return need_push || need;
        }
        // Dock 指针/按住/拖拽湿润光斑与加压增益（Gate 5）。只有值变化才调 runtime
        // （未变化不持锁、不 signal，静置零额外唤醒）。面板/菜单不驱动指针高光。
        if let Some((dhwnd, inter)) = dock_state {
            let want = [
                inter.pointer_px[0],
                inter.pointer_px[1],
                inter.pointer_on,
                inter.hover,
                inter.press,
            ];
            if let Some(si) = self.surfaces.iter().position(|s| s.hwnd == dhwnd) {
                if self.surfaces[si].last_interaction != want {
                    if let Some(rt) = self.runtime.as_ref() {
                        let ch = self.surfaces[si].channel.clone();
                        rt.set_interaction(
                            &ch,
                            inter.pointer_px,
                            inter.pointer_on,
                            inter.hover,
                            inter.press,
                        );
                    }
                    self.surfaces[si].last_interaction = want;
                }
            }
        }
        self.publish_menu_state(cfg, want_menu);
        need_push
    }
}

impl Drop for LiquidHost {
    fn drop(&mut self) {
        // 卸载菜单桥接（之后若还有菜单弹出走经典 WUC），并把共享状态清空。
        minicard_menu::set_liquid_host(None);
        if let Ok(mut st) = self.menu_state.lock() {
            st.runtime = None;
            st.enabled = false;
        }
        // Drop 时没有 wins 可用：仅摘运行时（通道回退），窗口随进程退出。
        if let Some(rt) = self.runtime.take() {
            for s in self.surfaces.drain(..) {
                rt.unregister(&s.channel);
            }
            drop(rt);
        }
    }
}

fn theme_mode(theme: Theme) -> MaterialMode {
    match theme {
        Theme::Light => MaterialMode::Clear,
        _ => MaterialMode::Deep,
    }
}

/// 几何变化（纹理宽高/缩放/圆角）必须重建共享纹理与插槽；
/// 仅样式/密度/活动矩形（Dock 展开、面板动态高度）/窗口内偏移/采样偏移变化走 `update_style`。
fn geometry_changed(a: &LiquidSurfaceSpec, b: &LiquidSurfaceSpec) -> bool {
    a.w_px != b.w_px
        || a.h_px != b.h_px
        || (a.scale - b.scale).abs() > 1e-4
        || (a.radius_dip - b.radius_dip).abs() > 1e-3
}

/// 九类受管桌面卡 → Gate 4 液态表面规格；`Notify` 独立卡与 Dock 面板（`panel=true`）
/// 返回 `None`（面板由 `want_panel` 分支走 `SurfaceRole::Panel` 规则，不按卡片角色接入）。
fn surface_spec(cfg: &Config, win: &CardWin) -> Option<LiquidSurfaceSpec> {
    surface_spec_for(cfg, win.kind, win.panel, win.w, win.h, win.dpi)
}

/// 可单测的纯规格计算：只有九类受管桌面卡、且不是 Dock 面板才产出液态表面。
fn surface_spec_for(
    cfg: &Config,
    kind: CardKind,
    panel: bool,
    w: f32,
    h: f32,
    dpi: f32,
) -> Option<LiquidSurfaceSpec> {
    if panel || minicard_core::config::managed_index(&kind).is_none() {
        return None;
    }
    let scale = if dpi > 0.0 && dpi.is_finite() { dpi / 96.0 } else { 1.0 };
    let w_px = (w * scale).round().max(1.0) as u32;
    let h_px = (h * scale).round().max(1.0) as u32;
    Some(LiquidSurfaceSpec {
        role: SurfaceRole::Card,
        mode: theme_mode(cfg.settings.theme),
        // 九卡全部 TextFirst（密集中文小字守亮度护栏）；密度分档在 CardDensity 里做有界调整。
        policy: default_policy(SurfaceRole::Card),
        tier: QualityTier::Balanced,
        intensity: cfg.liquid_glass.safe_intensity(),
        radius_dip: radius_of(kind, w, h),
        scale,
        w_px,
        h_px,
        card_density: Some(CardDensity::of_kind(kind)),
        offset_px: [0, 0],
        active_rect_px: None,
        capture_shift_px: [0.0, 0.0],
    })
}

/// dev-hooks 取证文件名：`card_frame_<Kind>_<id>_<hwnd>.bgra`（同目录多卡互不覆盖）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dump_path(dir: &std::path::Path, win: &CardWin) -> std::path::PathBuf {
    let id: String = win
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let id = if id.is_empty() { "card".to_string() } else { id };
    dir.join(format!("card_frame_{:?}_{}_{:x}.bgra", win.kind, id, win.hwnd.0 as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::{Dock, DockItem};
    use minicard_core::liquid_glass::{LiquidGlassMode, SurfacePolicy};

    #[test]
    fn gate4_covers_exactly_the_nine_managed_card_kinds() {
        for kind in minicard_core::config::MANAGED_CARD_KINDS {
            assert!(
                minicard_core::config::managed_index(&kind).is_some(),
                "{kind:?} 应属于 Gate 4 九卡"
            );
        }
        assert!(minicard_core::config::managed_index(&CardKind::Notify).is_none());
        assert_eq!(
            CardDensity::of_kind(CardKind::Weather),
            CardDensity::Dense
        );
    }

    #[test]
    fn surface_spec_covers_nine_cards_and_excludes_panels_and_notify() {
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Card];
        cfg.liquid_glass.intensity = 1.15;
        cfg.settings.theme = Theme::Light;
        for kind in minicard_core::config::MANAGED_CARD_KINDS {
            let [w, h] = kind.default_size();
            let spec = surface_spec_for(&cfg, kind, false, w, h, 96.0)
                .unwrap_or_else(|| panic!("{kind:?} 应产出液态规格"));
            assert_eq!(spec.role, SurfaceRole::Card);
            assert_eq!(spec.policy, default_policy(SurfaceRole::Card));
            assert_eq!(spec.mode, MaterialMode::Clear);
            assert_eq!(spec.card_density, Some(CardDensity::of_kind(kind)));
            assert!((spec.intensity - 1.15).abs() < 1e-6);
            assert_eq!((spec.w_px, spec.h_px), (w as u32, h as u32));
            assert!((spec.radius_dip - radius_of(kind, w, h)).abs() < 1e-6);
            assert_eq!(spec.offset_px, [0, 0]);
            assert!(spec.active_rect_px.is_none());
            assert_eq!(spec.capture_shift_px, [0.0, 0.0]);
            // Dock 面板（即使 kind=Weather）不属于九卡桌面表面。
            assert!(surface_spec_for(&cfg, kind, true, w, h, 96.0).is_none());
        }
        assert!(surface_spec_for(&cfg, CardKind::Notify, false, 240.0, 300.0, 96.0).is_none());
        // Dark → Deep；150% DPI 按物理像素换算；非法 DPI 退回 1.0x。
        cfg.settings.theme = Theme::Dark;
        let scaled = surface_spec_for(&cfg, CardKind::Weather, false, 240.0, 180.0, 144.0).unwrap();
        assert_eq!(scaled.mode, MaterialMode::Deep);
        assert!((scaled.scale - 1.5).abs() < 1e-6);
        assert_eq!((scaled.w_px, scaled.h_px), (360, 270));
        let fallback_dpi = surface_spec_for(&cfg, CardKind::Weather, false, 240.0, 180.0, f32::NAN).unwrap();
        assert_eq!((fallback_dpi.scale, fallback_dpi.w_px, fallback_dpi.h_px), (1.0, 240, 180));
    }

    #[test]
    fn geometry_changes_only_on_size_scale_or_radius() {
        let base = LiquidSurfaceSpec {
            role: SurfaceRole::Card,
            mode: MaterialMode::Clear,
            policy: default_policy(SurfaceRole::Card),
            tier: QualityTier::Balanced,
            intensity: 1.0,
            radius_dip: 16.0,
            scale: 1.0,
            w_px: 270,
            h_px: 224,
            card_density: Some(CardDensity::Dense),
            offset_px: [0, 0],
            active_rect_px: None,
            capture_shift_px: [0.0, 0.0],
        };
        let mut style_only = base;
        style_only.mode = MaterialMode::Deep;
        style_only.intensity = 1.2;
        style_only.card_density = Some(CardDensity::Compact);
        // Gate 5：Dock 活动条矩形与避让采样偏移是样式项，不走重建。
        style_only.active_rect_px = Some([10.0, 0.0, 200.0, 64.0]);
        style_only.capture_shift_px = [0.0, 20.5];
        // Gate 6：面板固定最大高度纹理的窗口内偏移也是样式项（高度逐帧变化只 update_style）。
        style_only.offset_px = [0, -60];
        assert!(!geometry_changed(&base, &style_only));
        let mut resized = base;
        resized.h_px = 180;
        assert!(geometry_changed(&base, &resized));
        let mut widened = base;
        widened.w_px = 280;
        assert!(geometry_changed(&base, &widened));
        let mut scaled = base;
        scaled.scale = 1.25;
        assert!(geometry_changed(&base, &scaled));
        let mut rounder = base;
        rounder.radius_dip = 20.0;
        assert!(geometry_changed(&base, &rounder));
    }

    fn dock_tokens(items: usize) -> minicard_cards::dock::Tokens {
        let mut d = Dock { enabled: true, mag: 55, size: 48, notify: true, sys_audio: false, sys_network: false, sys_battery: false, ..Dock::default() };
        d.items = (0..items)
            .map(|i| DockItem {
                id: format!("it{i}"),
                name: format!("应用{i}"),
                path: format!("C:\\apps\\app{i}.exe"),
                icon: String::new(),
                args: String::new(),
                divider_before: false,
            })
            .collect();
        minicard_cards::dock::Tokens::dock_with_power(
            &d,
            &minicard_core::sysstatus::PowerState { has_battery: Some(false), ..Default::default() },
        )
    }

    #[test]
    fn gate5_dock_spec_is_dock_role_icon_first_fixed_max_texture_with_active_rect() {
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Dock];
        cfg.liquid_glass.intensity = 1.2;
        cfg.settings.theme = Theme::Light;
        let t = dock_tokens(8);
        // 静止态：纹理宽 = bar_w_max，活动矩形宽 = bar_w0，居中，上下占满纹理。
        let rest = dock_liquid_layout(&t, 96.0, 0.0, 0.0);
        assert_eq!((rest.tex_w_px, rest.tex_h_px), (t.bar_w_max.round() as u32, t.bar_h.round() as u32));
        assert_eq!(rest.offset_px, [((t.w.round() as i32 - rest.tex_w_px as i32) / 2), t.top.round() as i32]);
        let w_rest = rest.active_rect_px[2] - rest.active_rect_px[0];
        assert!((w_rest - t.bar_w0).abs() < 1e-3);
        assert!((rest.active_rect_px[0] + rest.active_rect_px[2] - rest.tex_w_px as f32).abs() < 1e-3, "活动条必须居中");
        assert_eq!((rest.active_rect_px[1], rest.active_rect_px[3]), (0.0, rest.tex_h_px as f32));
        assert_eq!(rest.capture_shift_px, [0.0, 0.0]);
        let spec = dock_liquid_spec(&cfg, &t, &rest);
        assert_eq!(spec.role, SurfaceRole::Dock);
        assert_eq!(spec.policy, SurfacePolicy::IconFirst);
        assert_eq!(spec.mode, MaterialMode::Clear);
        assert_eq!(spec.card_density, None);
        assert!((spec.intensity - 1.2).abs() < 1e-6);
        assert!((spec.radius_dip - minicard_cards::dock::RADIUS).abs() < 1e-6);
        assert_eq!((spec.w_px, spec.h_px), (rest.tex_w_px, rest.tex_h_px));
        assert_eq!(spec.offset_px, rest.offset_px);
        assert_eq!(spec.active_rect_px, Some(rest.active_rect_px));
        // Dark → Deep；几何/纹理尺寸/窗口内偏移不变（只换样式）。
        cfg.settings.theme = Theme::Dark;
        let deep = dock_liquid_spec(&cfg, &t, &rest);
        assert_eq!(deep.mode, MaterialMode::Deep);
        assert!(!geometry_changed(&spec, &deep));
        // 全展开：活动矩形宽 = bar_w_max（占满纹理）；半展开宽居中插值；都是样式变化，不重建。
        let full = dock_liquid_layout(&t, 96.0, 1.0, 0.0);
        let mid = dock_liquid_layout(&t, 96.0, 0.5, 0.0);
        let w_full = full.active_rect_px[2] - full.active_rect_px[0];
        let w_mid = mid.active_rect_px[2] - mid.active_rect_px[0];
        assert!((w_full - t.bar_w_max).abs() < 1e-3);
        assert!((w_mid - (t.bar_w0 + t.bar_w_max) * 0.5).abs() < 1e-3);
        assert!(!geometry_changed(&spec, &dock_liquid_spec(&cfg, &t, &mid)));
        assert!(!geometry_changed(&spec, &dock_liquid_spec(&cfg, &t, &full)));
        // 150% DPI：纹理/偏移/目标矩形/半径按物理像素换算；目标矩形宽高 = 纹理尺寸 / scale。
        let hi = dock_liquid_layout(&t, 144.0, 0.25, 0.0);
        assert_eq!(hi.tex_w_px, (t.bar_w_max * 1.5).round() as u32);
        assert_eq!(hi.offset_px[1], (t.top * 1.5).round() as i32);
        let dst_w = hi.dst_dip[2] - hi.dst_dip[0];
        let dst_h = hi.dst_dip[3] - hi.dst_dip[1];
        assert!((dst_w * 1.5 - hi.tex_w_px as f32).abs() < 1e-3);
        assert!((dst_h * 1.5 - hi.tex_h_px as f32).abs() < 1e-3);
        assert_eq!(hi.scale, 1.5);
        // 非法 DPI 回退 1.0x；越界 ease 夹紧。
        let bad = dock_liquid_layout(&t, f32::NAN, 9.0, 0.0);
        assert_eq!(bad.scale, 1.0);
        assert_eq!(bad.active_rect_px, dock_liquid_layout(&t, 96.0, 1.0, 0.0).active_rect_px);
    }

    #[test]
    fn gate5_dock_slide_shift_and_pointer_mapping() {
        let t = dock_tokens(4);
        assert!(t.bar_w_max <= t.w + 0.01, "最大条宽必须能放进窗口");
        let rest = dock_liquid_layout(&t, 96.0, 0.0, 0.0);
        let hidden = dock_liquid_layout(&t, 96.0, 0.0, 1.0);
        // 避让滑移只改采样偏移（样式），不改纹理/偏移/活动矩形几何。
        assert_eq!(hidden.capture_shift_px[0], 0.0);
        assert!((hidden.capture_shift_px[1] - (t.bar_h + 2.0)).abs() < 1e-4);
        assert_eq!(hidden.active_rect_px, rest.active_rect_px);
        assert_eq!(hidden.offset_px, rest.offset_px);
        // 150% DPI 滑移按物理 px 放大
        let hi_hidden = dock_liquid_layout(&t, 144.0, 0.0, 1.0);
        assert!((hi_hidden.capture_shift_px[1] - (t.bar_h * 1.5 + 2.0)).abs() < 1e-3);
        // 指针在玻璃条内：映射到纹理局部 px（DIP 减目标矩形左上角再乘 scale）并给 pointer_on/hover；
        // 按住/拖拽再加 press；指针不在条内 = 全零。
        let p_dip = (rest.dst_dip[0] + 40.0, rest.dst_dip[1] + 20.0);
        let inter = dock_interaction(Some(p_dip), false, &rest);
        assert_eq!(inter.pointer_px, [40.0, 20.0]);
        assert_eq!((inter.pointer_on, inter.hover, inter.press), (1.0, 1.0, 0.0));
        let pressed = dock_interaction(Some(p_dip), true, &rest);
        assert_eq!(pressed.press, 1.0);
        let clamped = dock_interaction(Some((-50.0, 999.0)), false, &rest);
        assert_eq!(clamped.pointer_px, [0.0, rest.tex_h_px as f32]);
        assert_eq!(dock_interaction(None, true, &rest), DockInteraction::NONE);
        assert_eq!(dock_interaction(None, false, &rest), DockInteraction::NONE);
        // 空 Dock（0 条目）也能布局（空态条有最小宽度）
        let empty = dock_tokens(0);
        let e = dock_liquid_layout(&empty, 96.0, 0.0, 0.0);
        assert!(e.tex_w_px >= 1 && e.tex_h_px >= 1);
        assert!(e.active_rect_px[2] > e.active_rect_px[0]);
    }

    #[test]
    fn gate6_notify_panel_spec_is_panel_role_text_first_full_texture() {
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Panel];
        cfg.liquid_glass.intensity = 1.15;
        cfg.settings.theme = Theme::Light;
        let spec = notify_panel_surface_spec(&cfg, NOTIFY_PANEL_W, NOTIFY_PANEL_H, 96.0);
        assert_eq!(spec.role, SurfaceRole::Panel);
        assert_eq!(spec.policy, SurfacePolicy::TextFirst);
        assert_eq!(spec.mode, MaterialMode::Clear);
        assert_eq!(spec.tier, QualityTier::Balanced);
        assert!(spec.card_density.is_none());
        assert!((spec.intensity - 1.15).abs() < 1e-6);
        assert!((spec.radius_dip - radius_of(CardKind::Notify, NOTIFY_PANEL_W, NOTIFY_PANEL_H)).abs() < 1e-6);
        assert_eq!((spec.w_px, spec.h_px), (360, 460));
        assert_eq!(spec.offset_px, [0, 0]);
        assert!(spec.active_rect_px.is_none());
        // 150% DPI：整窗物理像素等比放大；半径仍是逻辑 DIP。
        let hi = notify_panel_surface_spec(&cfg, NOTIFY_PANEL_W, NOTIFY_PANEL_H, 144.0);
        assert!((hi.scale - 1.5).abs() < 1e-6);
        assert_eq!((hi.w_px, hi.h_px), (540, 690));
        assert!((hi.radius_dip - spec.radius_dip).abs() < 1e-6);
        // Dark → Deep，且不改变几何（走 update_style）。
        cfg.settings.theme = Theme::Dark;
        let deep = notify_panel_surface_spec(&cfg, NOTIFY_PANEL_W, NOTIFY_PANEL_H, 96.0);
        assert_eq!(deep.mode, MaterialMode::Deep);
        assert!(!geometry_changed(&spec, &deep));
        // 非法 DPI 退回 1.0x。
        let bad = notify_panel_surface_spec(&cfg, NOTIFY_PANEL_W, NOTIFY_PANEL_H, f32::NAN);
        assert_eq!((bad.scale, bad.w_px, bad.h_px), (1.0, 360, 460));
    }

    #[test]
    fn gate6_fixed_panel_spec_bottom_anchors_texture_and_updates_as_style() {
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Panel];
        cfg.settings.theme = Theme::Light;
        // 音频面板：宽 340，纹理固定 360 高（DIP）；当前窗口 300 高 → 活动矩形取底部 300。
        let tall = fixed_panel_surface_spec(&cfg, 18.0, 1.0, 340, 300, PANEL_AUDIO_MAX_H_DIP);
        assert_eq!(tall.role, SurfaceRole::Panel);
        assert_eq!(tall.policy, SurfacePolicy::TextFirst);
        assert_eq!(tall.mode, MaterialMode::Clear);
        assert_eq!((tall.w_px, tall.h_px), (340, 360));
        assert_eq!(tall.offset_px, [0, -60]);
        assert_eq!(tall.active_rect_px, Some([0.0, 60.0, 340.0, 360.0]));
        // 窗口变矮到 120：纹理/偏移几何不变（不重建），仅 offset 与 active_rect 变（update_style）。
        let short = fixed_panel_surface_spec(&cfg, 18.0, 1.0, 340, 120, PANEL_AUDIO_MAX_H_DIP);
        assert_eq!((short.w_px, short.h_px), (340, 360));
        assert_eq!(short.offset_px, [0, -240]);
        assert_eq!(short.active_rect_px, Some([0.0, 240.0, 340.0, 360.0]));
        assert_ne!(tall, short);
        assert!(!geometry_changed(&tall, &short));
        // 窗口内 DIP 目标矩形底边对齐窗口底边（高度 = 纹理固定高度）。
        assert_eq!(panel_dst_dip(1.0, 300, 360), [0.0, -60.0, 0.0, 300.0]);
        assert_eq!(panel_dst_dip(1.0, 120, 360), [0.0, -240.0, 0.0, 120.0]);
        // 150% DPI：纹理高 ceil(360×1.5)=540 px；窗口 270 px → offset -270、active 底部 270。
        let hi = fixed_panel_surface_spec(&cfg, 18.0, 1.5, 510, 270, PANEL_AUDIO_MAX_H_DIP);
        assert_eq!((hi.w_px, hi.h_px), (510, 540));
        assert_eq!(hi.offset_px, [0, -270]);
        assert_eq!(hi.active_rect_px, Some([0.0, 270.0, 510.0, 540.0]));
        // Dark → Deep 只改样式。
        cfg.settings.theme = Theme::Dark;
        let deep = fixed_panel_surface_spec(&cfg, 18.0, 1.0, 340, 300, PANEL_AUDIO_MAX_H_DIP);
        assert_eq!(deep.mode, MaterialMode::Deep);
        assert!(!geometry_changed(&tall, &deep));
        // 超过固定最大高度：临时取真实高度并铺满活动矩形，不截断面板。
        let over = fixed_panel_surface_spec(&cfg, 18.0, 1.0, 340, 400, PANEL_AUDIO_MAX_H_DIP);
        assert_eq!((over.w_px, over.h_px, over.offset_px), (340, 400, [0, 0]));
        assert_eq!(over.active_rect_px, Some([0.0, 0.0, 340.0, 400.0]));
        // 电量面板固定 108 高，余量纹理 140：活动矩形底部 108。
        let bat = fixed_panel_surface_spec(&cfg, 18.0, 1.0, 300, 108, PANEL_BATTERY_MAX_H_DIP);
        assert_eq!((bat.w_px, bat.h_px, bat.offset_px), (300, 140, [0, -32]));
        assert_eq!(bat.active_rect_px, Some([0.0, 32.0, 300.0, 140.0]));
    }

    #[test]
    fn gate6_menu_spec_is_menu_role_text_first_full_window() {
        let dark = menu_liquid_spec(MaterialMode::Deep, 1.2, 264, 114, 120.0, 12.0);
        assert_eq!(dark.role, SurfaceRole::Menu);
        assert_eq!(dark.policy, SurfacePolicy::TextFirst);
        assert_eq!(dark.mode, MaterialMode::Deep);
        assert_eq!(dark.tier, QualityTier::Balanced);
        assert!((dark.intensity - 1.2).abs() < 1e-6);
        assert!((dark.radius_dip - 12.0).abs() < 1e-6);
        assert!((dark.scale - 1.25).abs() < 1e-6);
        assert_eq!((dark.w_px, dark.h_px), (264, 114));
        assert_eq!(dark.offset_px, [0, 0]);
        assert!(dark.active_rect_px.is_none());
        assert!(dark.card_density.is_none());
        let clear = menu_liquid_spec(MaterialMode::Clear, 1.2, 208, 108, 96.0, 12.0);
        assert_eq!(clear.mode, MaterialMode::Clear);
        assert_eq!((clear.w_px, clear.h_px, clear.scale), (208, 108, 1.0));
        // Light/Dark 切换与主题无关的几何比较：模式变化不触发重建。
        let clear_hd = menu_liquid_spec(MaterialMode::Clear, 1.5, 264, 114, 120.0, 12.0);
        assert!(!geometry_changed(&dark, &clear_hd));
        // 非法 DPI 退回 1.0x；0 尺寸夹到 1px。
        let bad = menu_liquid_spec(MaterialMode::Clear, 1.0, 0, 0, f32::NAN, 12.0);
        assert_eq!((bad.scale, bad.w_px, bad.h_px), (1.0, 1, 1));
    }
}
