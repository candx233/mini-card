//! 托盘右键菜单（**原生自绘**，0.1.6 P0-5；A1 去 Tauri）。
//!
//! 与 Dock 右键菜单共用 `minicard-menu` 的窗口 / D2D 绘制 / 模态循环；这里只做托盘那一层：
//! 壳窗给的图标矩形（物理 px）→ 按任务栏所在边算锚点（上/下/左/右四向）→
//! 在**专用线程**里跑阻塞模态（不阻塞壳 UI 线程）→ `PostMessage(WM_APP_TRAY_PICK)` 回壳窗执行。
//!
//! 旧 WebView 版（已删除）的实现是 `tray_menu.rs` + `web/menu.html`（WebView2 窗口，0.1.5）；0.1.6 起运行时不再创建
//! 任何 WebView 窗口，菜单文字也统一走 v4 栅格（与卡片/Dock 同一条）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use minicard_core::config::{Config, Theme};
use minicard_core::liquid_glass::{
    default_policy, MaterialMode, QualityTier, SurfaceRole,
};
use minicard_draw::color::Palette;
use minicard_draw::text::TextEngine;
use minicard_menu::{
    Anchor, Item, MenuLiquidHost, MenuLiquidRequest, MenuLiquidSession, BOX_W,
};
use minicard_shell::liquid::runtime::{
    LiquidGlassRuntime, LiquidSurfaceSpec, SurfaceChannel,
};
use windows::Win32::Foundation::HWND as WinHwnd;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SetWindowDisplayAffinity,
};

/// 菜单项文案（顺序 = 返回下标 = 动作）。
pub const ITEMS: [&str; 2] = ["显示主窗口", "退出 Mini Card"];
/// 菜单盒与托盘图标之间的间隙（DIP，沿用旧 WebView 版（已删除）的 `web/menu.html` 的 `bottom: calc(100% + 8px)`）。
pub const GAP: f32 = 8.0;
/// 菜单项下标（壳窗 `WM_APP_TRAY_PICK` 的 wParam）。
pub const PICK_SHOW: usize = 0;
pub const PICK_QUIT: usize = 1;

/// 防重入：连点托盘只开一个菜单（模态循环在线程里跑，第二个点击直接忽略）。
static OPEN: AtomicBool = AtomicBool::new(false);

/* ───────────────────────────── Gate 6：托盘菜单液态桥接（壳进程独立按需运行时） ───────────────────────────── */

/// 壳进程的菜单液态状态。live 进程的 `[liquid_glass]` 运行时只服务 live 窗口；托盘菜单跑在
/// 壳进程的独立模态线程里，所以壳进程按需持有一份 `LiquidGlassRuntime::start_for_menus()`
/// （不批量排除主窗 WDA，仅对菜单窗逐个排除），默认 `classic` / 未列 `menu` 角色时完全不启动。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellRuntimeScope {
    /// Gate 6：只服务托盘/切换菜单（start_for_menus，不批量排除主窗）。
    MenuOnly,
    /// Gate 7：主界面预览（start()，会排除本进程全部可见顶层窗含主窗，防止预览自采样）。
    PreviewAll,
}

struct ShellMenuLiquidState {
    runtime: Option<Arc<LiquidGlassRuntime>>,
    scope: Option<ShellRuntimeScope>,
    /// 当前配置是否启用 menu 角色（决定是否保留 MenuOnly 运行时）。
    enabled: bool,
    /// Gate 7：主界面预览宿主要求保留 PreviewAll 运行时（由预览宿主每帧设置/释放）。
    preview_active: bool,
    /// 正在进行的菜单模态会话数：切换运行时作用域时若有菜单开着先保留现状，关完再切。
    menu_sessions: usize,
    /// 启动/重建失败后的 5s 退避。
    retry_after: Option<Instant>,
    mode: MaterialMode,
    intensity: f32,
}

fn shell_state() -> &'static Mutex<ShellMenuLiquidState> {
    static STATE: OnceLock<Mutex<ShellMenuLiquidState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ShellMenuLiquidState {
            runtime: None,
            scope: None,
            enabled: false,
            preview_active: false,
            menu_sessions: 0,
            retry_after: None,
            mode: MaterialMode::Clear,
            intensity: 1.0,
        })
    })
}

/// 撤销主窗 WDA 排除：只有 PreviewAll 运行时（`start()`）会把主窗设成 WDA_EXCLUDEFROMCAPTURE；
/// 停止预览/切回菜单模式时必须恢复 WDA_NONE，否则 live 进程的 WGC 会看不到主窗。
fn clear_main_window_wda() {
    let h = crate::native_main::main_hwnd_raw();
    if h != 0 {
        unsafe {
            let _ = SetWindowDisplayAffinity(h as HWND, 0);
        }
    }
}

/// 幂等协调壳进程液态运行时作用域：PreviewAll > MenuOnly > 无。
/// 菜单模态打开期间不切换作用域（避免刚注册的菜单表面被运行时重建打断），关完再切。
fn reconcile_shell_runtime(st: &mut ShellMenuLiquidState) {
    let desired = if st.preview_active {
        Some(ShellRuntimeScope::PreviewAll)
    } else if st.enabled {
        Some(ShellRuntimeScope::MenuOnly)
    } else {
        None
    };
    // 运行中不健康：等菜单会话结束再收掉，按 5s 退避重建。
    if st.runtime.as_ref().is_some_and(|r| !r.is_healthy()) && st.menu_sessions == 0 {
        let old_scope = st.scope.take();
        st.runtime = None;
        if old_scope == Some(ShellRuntimeScope::PreviewAll) {
            clear_main_window_wda();
        }
        st.retry_after = Some(Instant::now() + Duration::from_secs(5));
        return;
    }
    if st.runtime.is_some() {
        if st.scope == desired {
            return;
        }
        if st.menu_sessions > 0 {
            return;
        }
        let old_scope = st.scope.take();
        st.runtime = None;
        if old_scope == Some(ShellRuntimeScope::PreviewAll) {
            clear_main_window_wda();
        }
    }
    let Some(scope) = desired else {
        st.scope = None;
        return;
    };
    if let Some(t) = st.retry_after {
        if Instant::now() < t {
            return;
        }
    }
    let res = match scope {
        ShellRuntimeScope::PreviewAll => LiquidGlassRuntime::start(),
        ShellRuntimeScope::MenuOnly => LiquidGlassRuntime::start_for_menus(),
    };
    match res {
        Ok(rt) => {
            st.runtime = Some(Arc::new(rt));
            st.scope = Some(scope);
            st.retry_after = None;
            minicard_shell::mlog!(
                "壳进程液态运行时：{:?} 启动完成",
                scope
            );
        }
        Err(e) => {
            minicard_shell::mlog!(
                "壳进程液态运行时：{:?} 启动失败（保持经典/5s 后重试）：{e}",
                scope
            );
            st.runtime = None;
            st.scope = None;
            st.retry_after = Some(Instant::now() + Duration::from_secs(5));
            if scope == ShellRuntimeScope::PreviewAll {
                clear_main_window_wda();
            }
        }
    }
}

/// Gate 7：主界面预览宿主每帧调用，确保壳进程持有 PreviewAll 运行时并返回句柄；
/// 不可用（未启用/退避中/正在切换）返回 None → 预览继续走经典 WUC 路径。
pub(crate) fn preview_runtime_acquire(cfg: &Config) -> Option<Arc<LiquidGlassRuntime>> {
    let Ok(mut st) = shell_state().lock() else {
        return None;
    };
    // 预览宿主只在 role_enabled(Preview) 时调用；这里只切 preview_active。
    let was = st.preview_active;
    st.preview_active = true;
    // 菜单配置只读刷新（不改 enabled；菜单角色由 prepare_for_config 管）。
    let _ = cfg;
    if was != st.preview_active
        || st.scope != Some(ShellRuntimeScope::PreviewAll)
        || st.runtime.as_ref().is_some_and(|r| !r.is_healthy())
    {
        reconcile_shell_runtime(&mut st);
    }
    if st.scope == Some(ShellRuntimeScope::PreviewAll) {
        st.runtime.clone()
    } else {
        None
    }
}

/// Gate 7：预览宿主关闭/离开预览页面/窗口隐藏时释放 PreviewAll 请求；
/// 若 menu 角色仍启用则切回 MenuOnly（start_for_menus），否则停掉运行时并恢复主窗 WDA。
pub(crate) fn preview_runtime_release() {
    let Ok(mut st) = shell_state().lock() else {
        return;
    };
    if !st.preview_active && st.scope != Some(ShellRuntimeScope::PreviewAll) {
        return;
    }
    st.preview_active = false;
    reconcile_shell_runtime(&mut st);
}

fn on_menu_session_finished() {
    let Ok(mut st) = shell_state().lock() else {
        return;
    };
    st.menu_sessions = st.menu_sessions.saturating_sub(1);
    reconcile_shell_runtime(&mut st);
}

fn theme_mode(theme: Theme) -> MaterialMode {
    match theme {
        Theme::Light => MaterialMode::Clear,
        _ => MaterialMode::Deep,
    }
}

fn shell_menu_spec(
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

struct ShellMenuLiquidHost;

impl MenuLiquidHost for ShellMenuLiquidHost {
    fn open(&self, req: &mut MenuLiquidRequest<'_>) -> Option<Box<dyn MenuLiquidSession>> {
        let (runtime, mode, intensity) = {
            let st = shell_state().lock().ok()?;
            if !st.enabled {
                return None;
            }
            (st.runtime.clone()?, st.mode, st.intensity)
        };
        let spec = shell_menu_spec(mode, intensity, req.w_px, req.h_px, req.dpi, req.radius_dip);
        let channel = match runtime.register(WinHwnd(req.hwnd as *mut core::ffi::c_void), spec) {
            Ok(c) => c,
            Err(e) => {
                minicard_shell::mlog!("tray menu：液态表面注册失败（本次保持经典 WUC）：{e}");
                return None;
            }
        };
        if let Err(e) = req.gfx.attach_liquid(channel.clone()) {
            runtime.unregister(&channel);
            minicard_shell::mlog!("tray menu：液态挂接失败（本次保持经典 WUC）：{e:?}");
            return None;
        }
        #[cfg(debug_assertions)]
        minicard_shell::mlog!(
            "托盘菜单：已注册液态表面 {}×{}（dpi {:.0}，mode {:?}）",
            spec.w_px,
            spec.h_px,
            req.dpi,
            mode
        );
        if let Ok(mut st) = shell_state().lock() {
            st.menu_sessions += 1;
        }
        Some(Box::new(ShellMenuLiquidSession { runtime, channel }))
    }
}

struct ShellMenuLiquidSession {
    runtime: Arc<LiquidGlassRuntime>,
    channel: Arc<SurfaceChannel>,
}

impl MenuLiquidSession for ShellMenuLiquidSession {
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
        let ShellMenuLiquidSession { runtime, channel } = *self;
        runtime.unregister(&channel);
        // 先放掉本会话的 Arc，再让协调器决定是否切换/释放运行时（drop runtime 会 join 线程，
        // 确保先停线程再撤销主窗 WDA，避免旧线程的 200ms housekeeping 重新把主窗排除）。
        drop(runtime);
        on_menu_session_finished();
    }
}

/// 按当前配置准备/停启壳进程菜单运行时（托盘右键前与壳启动时调用）：幂等。
/// 仅当 `liquid_glass.mode=auto`、配方版本匹配且 `enabled_roles` 含 `menu` 时才保留运行时；
/// 改为 classic / 去掉 menu 角色后立即停线程、释放 WGC 会话，后续菜单回到经典 WUC。
pub(crate) fn prepare_for_config(cfg: &Config) {
    static HOST: OnceLock<()> = OnceLock::new();
    HOST.get_or_init(|| {
        minicard_menu::set_liquid_host(Some(Arc::new(ShellMenuLiquidHost)));
    });
    let want = cfg.liquid_glass.role_enabled(SurfaceRole::Menu);
    let mode = theme_mode(cfg.settings.theme);
    let intensity = cfg.liquid_glass.safe_intensity();
    // 状态锁覆盖整个幂等启停：主线程启动预热与托盘线程右键不会并发各起一份运行时。
    // 渲染线程不触碰本状态锁，持锁 join 不会死锁（只在停用时 join）。
    let Ok(mut st) = shell_state().lock() else { return };
    st.mode = mode;
    st.intensity = intensity;
    st.enabled = want;
    reconcile_shell_runtime(&mut st);
}

/// 托盘右键：弹出菜单。`rect` = `(x, y, w, h)` 物理 px（`Shell_NotifyIconGetRect` 的结果）；
/// `owner` = 壳隐藏窗（只作为 DPI/焦点归属的 owner，不参与阻塞消息循环）。
pub fn toggle(owner: HWND, rect: (i32, i32, i32, i32)) {
    if OPEN.swap(true, Ordering::SeqCst) {
        minicard_shell::mlog!("tray menu：已经在开着，忽略这次右键（连点不叠菜单）");
        return;
    }
    let owner_raw = owner as isize;
    // 阻塞模态循环**不能**跑在壳 UI 线程：起一个专用线程，窗口/Gfx/TextEngine 全在线程里建与释放。
    std::thread::spawn(move || {
        let pick = run_blocking(rect, owner_raw);
        OPEN.store(false, Ordering::SeqCst);
        let Some(idx) = pick else {
            return;
        };
        // 动作回 UI 线程：真正改窗口/退出都只发生在壳消息泵线程，线程安全靠 PostMessage。
        if unsafe {
            PostMessageW(
                owner_raw as HWND,
                crate::shell::WM_APP_TRAY_PICK,
                idx,
                0,
            )
        } == 0
        {
            minicard_shell::mlog!("tray menu：PostMessage(WM_APP_TRAY_PICK) 失败，动作丢弃");
        }
    });
}

/// 在菜单线程里跑一次模态：建 TextEngine / Palette → 算锚点 → 阻塞到选中/取消。
fn run_blocking(rect: (i32, i32, i32, i32), owner: isize) -> Option<usize> {
    // 菜单线程不是壳 UI 线程：DWrite/WIC 用 COM，必须自己初始化。短命工作线程，
    // 沿用旧实现不配对 CoUninitialize（有意吞掉 RPC_E_CHANGED_MODE）。
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
    let te = TextEngine::from_system("Microsoft YaHei").ok()?;
    let cfg = minicard_core::config::Config::load();
    // 菜单与卡片/Dock 同一份有效材质：新刻度厚度档位 + 换算后的实际 σ（DIP）+ 霜白强度 m。
    let profile = cfg.settings.effective_glass_profile();
    let sigma_dip = minicard_core::glass::blur_sigma_dip(profile.blur as f32);
    let frost = minicard_core::glass::frost_strength(profile.thickness as f32);
    let pal = Palette::new(profile.thickness as f32, false)
        .with_dark_text(!cfg.settings.text_light)
        .with_accent(cfg.settings.accent)
        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
    let items = menu_items();
    // Gate 6：每次右键前按当前配置幂等准备壳进程菜单液态运行时（classic/未启用 menu
    // 角色时立即停掉并保持经典 WUC；配置热载后下一次右键生效）。
    prepare_for_config(&cfg);
    let icon = (
        rect.0 as f32,
        rect.1 as f32,
        rect.2 as f32,
        rect.3 as f32,
    );
    // 先以「图标顶」为探针点取该屏 DPI / 工作区，再算真正的锚点。
    let probe = Anchor {
        cx: (icon.0 + icon.2 / 2.0).round() as i32,
        bottom: icon.1.round() as i32,
    };
    let (dpi, work) = minicard_menu::dpi_and_work(probe, owner);
    let m = minicard_menu::Metrics::from_items(items.len(), dpi, BOX_W);
    let anchor = anchor_for(icon, dpi, work, m.w_px, m.h_px, m.margin_px);
    minicard_shell::mlog!(
        "tray menu：锚点 cx={} bottom={}（dpi {:.0}，work {:?}）→ {}×{} DIP",
        anchor.cx,
        anchor.bottom,
        dpi,
        work,
        m.w_dip.round(),
        m.h_dip.round()
    );
    let pick = minicard_menu::show_with_size(
        anchor,
        &items,
        &te,
        &pal,
        owner,
        sigma_dip,
        frost,
        Some((m.w_dip, m.h_dip)),
    );
    #[cfg(debug_assertions)]
    {
        let summary = match shell_state().lock() {
            Ok(st) => match st.runtime.as_ref() {
                Some(rt) => {
                    let s = rt.stats();
                    format!(
                        "healthy={} renders={} registered={} fallback={} blur_passes={} producer_timeouts={} last_error={}",
                        s.healthy,
                        s.surface_renders,
                        s.surfaces_registered,
                        s.fallback_surfaces,
                        s.frost_blur_passes,
                        s.producer_timeouts,
                        s.last_error
                    )
                }
                None => "no-runtime(classic)".to_string(),
            },
            Err(_) => "state-lock-poisoned".to_string(),
        };
        minicard_shell::mlog!("托盘菜单：show_with_size 返回 pick={pick:?}；壳液态运行时 {summary}");
    }
    pick
}

fn menu_items() -> Vec<Item> {
    vec![
        Item::new(ITEMS[PICK_SHOW]),
        Item {
            label: ITEMS[PICK_QUIT].into(),
            danger: true,
            disabled: false,
        },
    ]
}

/// 图标矩形（物理 px）→ 锚点（物理 px；`cx` = 菜单盒水平中心，`bottom` = 菜单盒底边）。
///
/// 四向规则（任务栏所占边由图标中心和该屏**工作区**的位置判定）：
/// - 顶/底任务栏：图标在工作区横向范围内 → 默认向上贴着图标 `GAP`；上方放不下就落到下方 `GAP`；
/// - 左任务栏：图标中心在工作区左边之外 → 菜单弹到工作区左侧内沿（向右），纵向以图标为中心并夹在工作区；
/// - 右任务栏：图标中心在工作区右边之外 → 菜单弹到工作区右侧内沿（向左），纵向同样居中并夹紧。
///
/// 横向最终仍由 `minicard_menu::place` 夹进 `[work.left+margin, work.right-menu_w-margin]`；
/// 纵向在竖向任务栏分支这里先夹好，避免靠近底角的托盘图标把菜单顶出工作区底部。
pub fn anchor_for(
    icon: (f32, f32, f32, f32),
    dpi: f32,
    work: (i32, i32, i32, i32),
    menu_w_px: i32,
    menu_h_px: i32,
    margin_px: i32,
) -> Anchor {
    let (ix, iy, iw, ih) = icon;
    let s = if dpi.is_finite() && dpi > 0.0 {
        dpi / 96.0
    } else {
        1.0
    };
    let gap = (GAP * s).round() as i32;
    let cx = (ix + iw / 2.0).round() as i32;
    let cy = (iy + ih / 2.0).round() as i32;
    let (wl, wt, wr, wb) = work;
    let min_x = wl + margin_px;
    let max_x = (wr - menu_w_px - margin_px).max(min_x);
    let min_y = wt + margin_px;
    let max_y = (wb - menu_h_px - margin_px).max(min_y);

    if cx < wl {
        // 任务栏贴左：菜单从工作区左沿向右弹出，纵向中心对齐托盘图标。
        let x = (wl + gap).clamp(min_x, max_x);
        let y = (cy - menu_h_px / 2).clamp(min_y, max_y);
        return Anchor {
            cx: x + menu_w_px / 2,
            bottom: y + menu_h_px,
        };
    }
    if cx >= wr {
        // 任务栏贴右：菜单从工作区右沿向左弹出，纵向中心对齐托盘图标。
        let x = (wr - gap - menu_w_px).clamp(min_x, max_x);
        let y = (cy - menu_h_px / 2).clamp(min_y, max_y);
        return Anchor {
            cx: x + menu_w_px / 2,
            bottom: y + menu_h_px,
        };
    }

    // 顶/底任务栏：保持 0.1.6 的纵向规则与期望 cx。
    let above = iy.round() as i32 - gap;
    if above - menu_h_px >= wt + margin_px {
        Anchor { cx, bottom: above }
    } else {
        // 上方放不下：菜单顶边贴图标底边 + GAP
        let below_bottom = (iy + ih).round() as i32 + gap + menu_h_px;
        Anchor {
            cx,
            bottom: below_bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1080p / 96 DPI / 任务栏在底部：菜单在图标上方 8px。
    #[test]
    fn 图标上方有地方就往上长() {
        let icon = (1800.0, 1040.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 140, 76, 8);
        assert_eq!(a.cx, 1812);
        assert_eq!(a.bottom, 1032);
    }

    /// 任务栏在顶部：上方放不下 → 菜单落到图标下方 8px（顶边 = 图标底边 + 8）。
    #[test]
    fn 上方放不下就落到图标下方() {
        let icon = (1800.0, 0.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 140, 76, 8);
        assert_eq!(a.cx, 1812);
        // 菜单底边 = 图标底 24 + 8 + 76 = 108 → 顶边 32 = 24 + 8
        assert_eq!(a.bottom, 108);
        assert_eq!(a.bottom - 76, 32);
    }

    /// 150%：GAP 与尺寸都按 dpi/96 换算（8 DIP = 12 物理）。
    #[test]
    fn 高缩放按_dpi_换算() {
        let icon = (2700.0, 1560.0, 36.0, 36.0);
        let a = anchor_for(icon, 144.0, (0, 0, 2880, 1620), 210, 114, 12);
        assert_eq!(a.cx, 2718);
        assert_eq!(a.bottom, 1548); // 1560 − 12
    }

    /// 左侧竖向任务栏：图标在 work.left 之外 → 菜单从工作区左沿向右 8px，纵向以图标为中心。
    #[test]
    fn 左侧任务栏向右弹出并纵向居中() {
        let icon = (0.0, 500.0, 24.0, 24.0);
        let work = (80, 0, 1840, 1040);
        let a = anchor_for(icon, 96.0, work, 140, 76, 8);
        let (x, y) = minicard_menu::place(a, 140, 76, work, 8);
        assert_eq!(x, 88); // work.left + gap
        assert_eq!(y, 474); // 图标中心 512 − 76/2
        assert_eq!(a.bottom, 550);
    }

    /// 右侧竖向任务栏：菜单从工作区右沿向左 8px，纵向居中；底角图标夹在工作区底边内。
    #[test]
    fn 右侧任务栏向左弹出并夹在底部工作区内() {
        let icon = (1896.0, 1000.0, 24.0, 24.0);
        let work = (0, 0, 1840, 1040);
        let a = anchor_for(icon, 96.0, work, 140, 76, 8);
        let (x, y) = minicard_menu::place(a, 140, 76, work, 8);
        assert_eq!(x, 1692); // work.right 1840 − gap 8 − menu_w 140
        assert_eq!(y, 956); // 1040 − margin 8 − menu_h 76（未越出工作区）
        assert!(x + 140 <= work.2 - 8);
        assert!(y + 76 <= work.3 - 8);
    }

    /// 竖向任务栏 150%：GAP 12 物理像素；菜单宽同按 DPI 放大。
    #[test]
    fn 左侧任务栏150百分比按dpi换算() {
        let icon = (0.0, 740.0, 36.0, 36.0);
        let work = (120, 0, 2880, 1620);
        let a = anchor_for(icon, 144.0, work, 210, 114, 12);
        let (x, y) = minicard_menu::place(a, 210, 114, work, 12);
        assert_eq!(x, 132); // 120 + gap 12
        assert_eq!(y, 701); // 758 − 57
    }

    /// Gate 6：托盘菜单液态规格 = Menu / TextFirst / Balanced / 圆角 12 DIP / 整窗纹理。
    #[test]
    fn tray_menu_liquid_spec_is_menu_role_text_first() {
        let dark = shell_menu_spec(MaterialMode::Deep, 1.25, 210, 162, 144.0, 12.0);
        assert_eq!(dark.role, SurfaceRole::Menu);
        assert_eq!(dark.policy, minicard_core::liquid_glass::SurfacePolicy::TextFirst);
        assert_eq!(dark.mode, MaterialMode::Deep);
        assert_eq!(dark.tier, QualityTier::Balanced);
        assert!((dark.scale - 1.5).abs() < 1e-6);
        assert!((dark.radius_dip - 12.0).abs() < 1e-6);
        assert!((dark.intensity - 1.25).abs() < 1e-6);
        assert_eq!((dark.w_px, dark.h_px), (210, 162));
        assert_eq!(dark.offset_px, [0, 0]);
        assert!(dark.active_rect_px.is_none());
        let bad = shell_menu_spec(MaterialMode::Clear, 1.0, 0, 0, f32::NAN, 12.0);
        assert_eq!((bad.scale, bad.w_px, bad.h_px), (1.0, 1, 1));
        assert_eq!(theme_mode(Theme::Light), MaterialMode::Clear);
        assert_eq!(theme_mode(Theme::Dark), MaterialMode::Deep);
    }

    /// 真机冒烟（默认 ignore：会短暂弹出真实托盘菜单窗并启动壳进程液态运行时；需要桌面会话）：
    /// `cargo test -p mini-card --locked tray_menu_native -- --ignored --nocapture`
    /// 验证：按 `menu` 角色启停壳进程运行时、菜单通过 `MenuLiquidHost` 注册并渲染液态表面、
    /// Esc 关闭后表面注销、改回 classic 后运行时线程释放。可与运行中的 live 进程并存
    /// （双进程各自 WGC，互不改对方的 WDA/配置；测试不读不写用户配置文件）。
    #[test]
    #[ignore = "需要真实桌面会话：会短暂弹出菜单窗并启动液态运行时"]
    fn smoke_tray_liquid_menu_registers_renders_and_disables() {
        use minicard_core::liquid_glass::LiquidGlassMode;
        use windows::core::{w, PCWSTR};
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, PostMessageW, WM_KEYDOWN,
        };

        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        let Ok(te) = TextEngine::from_system("Microsoft YaHei") else {
            eprintln!("跳过：系统无微软雅黑");
            return;
        };
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Menu];
        cfg.settings.theme = Theme::Light;
        prepare_for_config(&cfg);
        {
            let st = shell_state().lock().unwrap();
            assert!(st.enabled && st.runtime.is_some(), "启用 menu 角色后应保留壳进程运行时");
        }
        let pal = Palette::new(30.0, false);
        let items = vec![Item::new("显示主窗口"), Item::new("退出 Mini Card")];
        // 等菜单窗建出来，停 900ms 让液态首帧渲染/绘制后再 PostMessage(Esc) 收起。
        let closer = std::thread::spawn(move || -> bool {
            let class: PCWSTR = w!("MiniCardNativeMenu");
            for _ in 0..300 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                if let Ok(hwnd) = unsafe { FindWindowW(class, None) } {
                    if !hwnd.0.is_null() {
                        std::thread::sleep(std::time::Duration::from_millis(900));
                        unsafe {
                            let _ = PostMessageW(
                                Some(hwnd),
                                WM_KEYDOWN,
                                windows::Win32::Foundation::WPARAM(VK_ESCAPE.0 as usize),
                                windows::Win32::Foundation::LPARAM(0),
                            );
                        }
                        return true;
                    }
                }
            }
            false
        });
        let pick = minicard_menu::show_with_size(
            Anchor { cx: 960, bottom: 900 },
            &items,
            &te,
            &pal,
            0,
            2.595,
            0.405,
            Some((BOX_W, minicard_menu::box_height(items.len()))),
        );
        let found = closer.join().unwrap_or(false);
        assert!(found, "2s 内没找到菜单窗");
        assert!(pick.is_none(), "Esc 应返回 None（取消）");
        {
            let st = shell_state().lock().unwrap();
            let rt = st.runtime.as_ref().expect("运行时应保留供下次菜单复用");
            let stats = rt.stats();
            assert!(stats.healthy, "壳进程液态运行时应健康：{:?}", stats.last_error);
            assert!(stats.surface_renders >= 1, "菜单液态表面应至少渲染一帧：{stats:?}");
            assert_eq!(stats.surfaces_registered, 0, "菜单关闭后表面应已注销：{stats:?}");
            assert_eq!(stats.fallback_surfaces, 0, "不应有回退表面：{stats:?}");
        }
        // classic / 去掉 menu 角色：停线程并清状态；随后菜单回到经典 WUC。
        cfg.liquid_glass.mode = LiquidGlassMode::Classic;
        prepare_for_config(&cfg);
        let st = shell_state().lock().unwrap();
        assert!(!st.enabled && st.runtime.is_none(), "classic 后应释放壳进程运行时");
        drop(st);
        unsafe {
            let _ = windows::Win32::System::Com::CoUninitialize();
        }
    }

    /// 菜单项文案与旧版一致（发布说明/验收按这两条点）。
    #[test]
    fn 菜单项文案保持两条() {
        let items = menu_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[PICK_SHOW].label, "显示主窗口");
        assert_eq!(items[PICK_QUIT].label, "退出 Mini Card");
        assert!(!items[0].danger);
        assert!(items[1].danger);
    }
}
