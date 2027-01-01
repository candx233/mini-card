//! 正式主窗：纯 Win32 壳 UI 线程内的原生 DComp/D2D 主界面。
//!
//! 与本地 UI 台架（`ui-spike`，不入库）的区别：这里不带 P0 样张，只跑 `minicard-mainui` 四页；
//! 窗口生命周期/位置落盘/托盘唤回/统一退出（`shell::request_exit`）都走产品路径。
//!
//! 0.1.6 起主界面**只有原生一条路**：运行时不再创建任何 WebView 窗口（下文旧 WebView 版/`index.html` 等均指已删除的旧版）。
//!
//! 模块划分（Batch 4 机械拆分：只搬移代码、显式化可见性，不改行为）：
//! - `apps`：安装应用选择弹层（扫描/图标 worker 事件、Dock 添加提交）。
//! - `edit_ime`：原生 EDIT 浮窗、IME 定位与 EDIT 子类化回调。
//! - `input`：拖拽、卡堆滚轮、热键录制、命中动作分发与滚动条辅助。
//! - `paint`：主窗绘制、切页动画与绘制日志开关。
//! - `persist`：MainState 差分落盘与主窗几何保存。
//! - `preview`：配置/快照 → 预览重建、选中同步、显隐意图收口与 Dock 启动。
//! - `update_ui`：更新检查/安装工作线程与设置页共享态。
//! - `weather_ui`：数据/天气订阅、城市搜索 UI 线程状态机与 worker 消息。
//! - `wndproc`：主窗 WndProc 与窗口消息路由。
//! - `tests`：原 `native_main::tests` 的全部单测（模块路径与名称不变）。

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use minicard_core::config::Config;
use minicard_draw::image::Image;
use minicard_draw::text::TextEngine;
use minicard_mainui::{dock, settings, Layout, MainState, PreviewData};
use minicard_shell::gfx::Gfx;
use minicard_ui::HitTable;
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

mod apps;
mod edit_ime;
mod input;
mod paint;
mod persist;
mod preview;
mod preview_liquid;
mod update_ui;
mod weather_ui;
mod wndproc;
#[cfg(test)]
mod tests;

use apps::AppDialogState;
use edit_ime::{edit_popup_wndproc, EditCtx};
use input::Drag;
use paint::PageAnim;
use wndproc::wndproc;

pub use weather_ui::install_data_sources;
pub(crate) use update_ui::report_update_available;

const WM_APP_SHOW: u32 = WM_APP + 0x202;
const WM_APP_CLOSE_EDIT: u32 = WM_APP + 0x206;
const WM_APP_UPDATE: u32 = WM_APP + 0x208;
const WM_APP_APPS_EVENT: u32 = WM_APP + 0x209;
const WM_APP_WEATHER_EVENT: u32 = WM_APP + 0x20a;

const WIN_RADIUS: f32 = 18.0;

/// 设置页滚动上限只转调 `mainui::settings::scroll_spec`：视口/正文底/行模型与绘制同源。
fn settings_scroll_max(w: f32, h: f32) -> f32 {
    settings::scroll_spec(&Layout::new(w, h)).max()
}

/// 外壳不自己算 Dock 可滚上限：只转调 `mainui::dock::scroll_spec`。
fn dock_scroll_max(w: f32, h: f32) -> f32 {
    dock::scroll_spec(&Layout::new(w, h)).max()
}

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static T0: OnceLock<Instant> = OnceLock::new();

/// 壳进程液态预览管理/退出清理需要主窗原始句柄（0 = 未创建/已销毁）。
pub(crate) fn main_hwnd_raw() -> isize {
    HWND_MAIN.load(Ordering::Relaxed)
}


fn log(s: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("minicard-native-main.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
    {
        let ms = T0.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0;
        let _ = writeln!(f, "[{ms:>8.1}] {s}");
    }
}

struct NativeMain {
    gfx: Gfx,
    te: TextEngine,
    hwnd: HWND,
    anim: Option<PageAnim>,
    /// 已向系统登记 WM_MOUSELEAVE（离开窗口要清 hover）。
    tracking_mouse: bool,
    /// 15ms 动画 timer 是否在跑（切页 / hover 补间 / 开关补间共用）。
    ui_anim_timer_on: bool,
    /// Gate 7：液态预览轮询 timer 是否在跑（只检查运行时 serial 是否更新）。
    preview_timer_on: bool,
    /// 当前预览轮询节拍（40ms 活跃 / 500ms 静置；0=未启动）。
    preview_timer_ms: u32,
    /// Gate 7：主界面预览液态表面宿主（不透明实色主窗 + 预览区同源液态）。
    preview_liquid: preview_liquid::PreviewLiquidHost,
    /// 最近一次滚轮时间；0.8s 内视为「正在滚动」，显示滚动条。
    last_scroll: Option<Instant>,
    /// 鼠标位置（DIP），用于滚动条 hover 显示。
    mouse: (f32, f32),
    /// 鼠标是否停在右侧滚动条带里（变化时补一帧）。
    scroll_strip_hot: bool,
    dpi: f32,
    state: MainState,
    /// 上一次成功落盘后的状态；只把两者差值写回 config，避免覆盖外部改动。
    baseline: MainState,
    drag: Option<Drag>,
    /// 当前 config + 真实快照；页面绘制与交互都读这一份。
    config: Config,
    preview: PreviewData,
    cover_key: String,
    cover: Option<Arc<Image>>,
    /// 上一帧同步给 WUC 合成器的背板 σ（DIP）；外观页模糊档位变了才重建 effect brush。
    backdrop_sigma: std::cell::Cell<f32>,
    /// 上一帧同步给 WUC 合成器的霜白强度 m；厚度/主题/墨色变化时保持与 live 同源。
    backdrop_frost: std::cell::Cell<f32>,
    last_data_hash: u64,
    /// 上一次给 Dock 页预览加载回收站图标时的空/满状态（1s 数据拍里状态翻转换图标用）
    dock_recycle_full: bool,
    hits: HitTable,
    hover: Option<u32>,
    pressed: Option<u32>,
    edit: Option<EditCtx>,
    field_text: String,
    last_bounds_save: Instant,
    frame_count: u64,
    /// 卡堆滚轮累积量（触控板一次手势是几十个 1~3 单位的小 delta）。
    deck_acc: f32,
    /// 上一次卡堆滚轮时间：空闲 120ms 清零累积，两次手势不粘连。
    deck_wheel_at: Option<Instant>,
    /// 卡堆翻页锁：翻一张后 460ms 内不再翻（与已删除的旧 WebView 版 DECK_LOCK 一致）。
    deck_lock_until: Option<Instant>,
    /// 外观滑杆拖动时上一次把玻璃参数**流式**写盘的时间。
    /// 绘制进程按 config mtime 热载并逐帧补间，滑杆拖动即可实时看到白纱/模糊变化
    /// （2026-12-06 用户：以前只在松手时落盘 + 重启绘制进程，卡片会消失再出现）。
    last_glass_save: Option<Instant>,
    app_dialog: AppDialogState,
}

unsafe fn create_window() -> windows::core::Result<HWND> {
    let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
    let main_class = w!("MiniCardNativeMain");
    let edit_class = w!("MiniCardNativeMainEdit");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        lpszClassName: main_class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    };
    let wc2 = WNDCLASSW {
        lpfnWndProc: Some(edit_popup_wndproc),
        hInstance: hinst,
        lpszClassName: edit_class,
        hCursor: LoadCursorW(None, IDC_IBEAM)?,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);
    let _ = RegisterClassW(&wc2);

    let cfg = Config::load();
    let b = cfg.main_window;
    let dpi = GetDpiForSystem().max(96) as f32;
    let (mut x, mut y, lw, lh) = (
        (b[0] * dpi / 96.0).round() as i32,
        (b[1] * dpi / 96.0).round() as i32,
        (b[2].max(992.0) * dpi / 96.0).round() as i32,
        (b[3].max(670.0) * dpi / 96.0).round() as i32,
    );
    // 显示器还在 → 保留负坐标（左侧副屏）；拔了/关了 → 夹回最近的工作区，
    // 别把窗建到屏外再也找不回来（P1-5，和卡片窗同一套 visible_enough 口径）。
    {
        let rect = (x, y, x + lw, y + lh);
        let mons: Vec<crate::display::R4> =
            crate::display::monitors().iter().map(|(m, _)| *m).collect();
        if !mons.is_empty() && !crate::display::visible_enough(rect, &mons, 32) {
            if let Some(work) = crate::display::nearest_work(rect) {
                let (nx, ny) = crate::display::clamp_into(rect, work, 8);
                x = nx;
                y = ny;
            }
        }
    }
    let hwnd = CreateWindowExW(
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
        main_class,
        w!("Mini Card"),
        WS_OVERLAPPEDWINDOW,
        x,
        y,
        lw,
        lh,
        None,
        None,
        Some(hinst),
        None,
    )?;
    let _ = SetWindowPos(
        hwnd,
        None,
        x,
        y,
        lw,
        lh,
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
    let mut cr = RECT::default();
    let _ = GetClientRect(hwnd, &mut cr);
    let (cw, ch) = (
        (cr.right - cr.left).max(1) as u32,
        (cr.bottom - cr.top).max(1) as u32,
    );
    // 2× 超采样：主界面文字/开关/描边整体 2× 绘制再降采样，配合 SS 灰阶补偿，
    // 解决 1× 下小字笔画偏细、字缘发虚的问题（用户 2026-12-06 要求）。
    // 取证开关（仅 debug）：MC_MAINUI_SS=2 可回到 2× A/B；release 固定 1× 且不读环境。
    #[cfg(debug_assertions)]
    let ss = std::env::var("MC_MAINUI_SS")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 2);
    #[cfg(not(debug_assertions))]
    let ss = 1u32;
    let mut gfx = Gfx::new_scaled(hwnd, cw, ch, dpi, WIN_RADIUS, ss)?;
    if cfg.main_maxed {
        let _ = gfx.set_radius(0.0);
    }
    // 动效取证开关（仅 debug）：MC_MAINUI_DUMP_SEQ=<目录> 时逐帧读回；release 不读 env。
    #[cfg(debug_assertions)]
    if let Ok(dir) = std::env::var("MC_MAINUI_DUMP_SEQ") {
        gfx.dump_seq = Some(std::path::PathBuf::from(dir));
        let n = std::env::var("MC_MAINUI_DUMP_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        gfx.dump_seq_left.set(n);
    }
    let te = TextEngine::from_system("Microsoft YaHei")?;
    log("文字栅格：DWrite 排版 + CT 3x1→A8 + gasp 分档 + Skia 8 桶 gamma（五段式）");
    let state = MainState::from_config(&cfg);
    let mut state = state;
    // 视觉回归钩子（仅 debug）：固定首屏页（`MC_MAINUI_PAGE=appearance|settings|dock|desk`）。
    // 只影响首帧，不写 config；默认行为不变。
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("MC_MAINUI_PAGE") {
        state.page = match p.to_ascii_lowercase().as_str() {
            "desk" => minicard_mainui::Page::Desk,
            "dock" => minicard_mainui::Page::Dock,
            "appearance" => minicard_mainui::Page::Appearance,
            "settings" => minicard_mainui::Page::Settings,
            _ => state.page,
        };
    }
    if let Some(latest) = cfg.settings.pending_update.clone() {
        state.update_checked = true;
        state.update_has_new = true;
        state.update_latest = latest;
    }
    let baseline = state.clone();
    let me = Box::new(NativeMain {
        gfx,
        te,
        hwnd,
        anim: None,
        tracking_mouse: false,
        ui_anim_timer_on: false,
        preview_timer_on: false,
        preview_timer_ms: 0,
        preview_liquid: preview_liquid::PreviewLiquidHost::new(),
        last_scroll: None,
        mouse: (0.0, 0.0),
        scroll_strip_hot: false,
        dpi,
        state,
        baseline,
        drag: None,
        config: cfg.clone(),
        preview: PreviewData::default(),
        cover_key: String::new(),
        cover: None,
        backdrop_sigma: std::cell::Cell::new(-1.0),
        backdrop_frost: std::cell::Cell::new(-1.0),
        last_data_hash: 0,
        hits: HitTable::default(),
        hover: None,
        pressed: None,
        edit: None,
        field_text: String::new(),
        last_bounds_save: Instant::now(),
        frame_count: 0,
        deck_acc: 0.0,
        deck_wheel_at: None,
        deck_lock_until: None,
            last_glass_save: None,
            app_dialog: AppDialogState::default(),
        dock_recycle_full: minicard_core::recycle::is_full(),
    });
    let ptr = Box::into_raw(me);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
    (*ptr).rebuild_preview();
    let _ = SetTimer(Some(hwnd), 2, 1000, None);
    crate::icons::set_exact_window_icons(hwnd.0 as windows_sys::Win32::Foundation::HWND);
    if cfg.main_maxed {
        let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
    } else {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    let _ = SetForegroundWindow(hwnd);
    let _ = (*ptr).paint();
    log(&format!(
        "client={cw}x{ch} dpi={dpi} bounds={b:?} maxed={}",
        cfg.main_maxed
    ));
    Ok(hwnd)
}

fn ptr(hwnd: HWND) -> *mut NativeMain {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NativeMain }
}

/// 在壳 UI 线程创建 native 主窗。失败返回 false（没有 WebView 可回退，调用方只记日志）。
///
/// DPI 意识已由 `build.rs` 的 winres 清单声明 PerMonitorV2（在创建任何窗口之前由系统生效），
/// 这里不再调用 `SetProcessDpiAwarenessContext`（增补 13：二选一，不混用）。
pub fn start() -> bool {
    if HWND_MAIN.load(Ordering::Relaxed) != 0 {
        return true;
    }
    // 启动清理（P1-3）：点通知时会把系统通知库拷到 `%TEMP%\minicard-wpn-*`，正常读完即删；
    // 进程被强杀时可能残留。绘制进程与主界面各清一次（只清 >1h 的，不碰正在用的）。
    let stale = minicard_core::notify_launch::cleanup_stale_temp(Duration::from_secs(3600));
    if stale > 0 {
        log(&format!("启动清理：删掉 {stale} 个残留通知临时库"));
    }
    unsafe {
        match create_window() {
            Ok(hwnd) => {
                HWND_MAIN.store(hwnd.0 as isize, Ordering::Relaxed);
                log(&format!("主窗已建 hwnd={hwnd:?}"));
                // F0 台架钩子（仅 debug）：MC_UPDATE_AUTO_INSTALL=1 时主窗建好后自动触发一次更新安装。
                #[cfg(debug_assertions)]
                update_ui::maybe_auto_update_install();
                true
            }
            Err(e) => {
                log(&format!("建窗失败：{e:?}"));
                false
            }
        }
    }
}

pub fn show() {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_SHOW,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// 统一退出第③步（UI 线程）：提交编辑框、落盘状态/几何，再销毁主窗。
///
/// `WM_DESTROY` 只释放本窗状态，不 `PostQuitMessage`；退出消息由壳隐藏窗统一投递。
pub fn shutdown_for_exit() {
    let h = HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void;
    if h.is_null() {
        return;
    }
    let hwnd = HWND(h);
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        let p = ptr(hwnd);
        if !p.is_null() {
            unsafe {
                let nm = &mut *p;
                nm.close_edit(true);
                nm.save_state();
                nm.save_bounds_now();
            }
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
