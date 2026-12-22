//! 正式主窗：纯 Win32 壳 UI 线程内的原生 DComp/D2D 主界面。
//!
//! 与本地 UI 台架（`ui-spike`，不入库）的区别：这里不带 P0 样张，只跑 `minicard-mainui` 四页；
//! 窗口生命周期/位置落盘/托盘唤回/统一退出（`shell::request_exit`）都走产品路径。
//!
//! 0.1.6 起主界面**只有原生一条路**：运行时不再创建任何 WebView 窗口（下文旧 WebView 版/`index.html` 等均指已删除的旧版）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use minicard_core::config::{enqueue, CardInstance, Config};
use minicard_core::data::{DataSnapshot, SharedSnap};
use minicard_core::media::MusicSnap;
use minicard_core::weather::WeatherSnap;
use minicard_draw::image::Image;
use minicard_draw::text::TextEngine;
use minicard_mainui::{
    appearance, data::plan_visibility_intent, desk, dock, settings, CardPending, Layout,
    MainState, Page, PreviewData, NAV_ITEMS,
};
use minicard_mainui::edit::{self, EditSpec, EditStyle, EditTarget};
use minicard_mainui::state::pending_slot_for;
use minicard_mainui::app_dialog::{self, AppDialogPhase, AppDialogRow, AppDialogView};
use minicard_mainui::desk::Anim;
use minicard_shell::gfx::{BackdropMode, Gfx};
use minicard_ui::HitTable;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateFontW, CreateRoundRectRgn, CreateSolidBrush,
    DeleteDC, DeleteObject, FillRect, GetTextMetricsW, SelectObject, SetBkColor, SetTextColor,
    SetWindowRgn, ValidateRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, TEXTMETRICW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::{EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmGetOpenStatus, ImmReleaseContext, ImmSetCandidateWindow,
    ImmSetCompositionWindow, CANDIDATEFORM, COMPOSITIONFORM, CFS_CANDIDATEPOS, CFS_POINT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetActiveWindow, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_APP_SHOW: u32 = WM_APP + 0x202;
const WM_APP_HIDE: u32 = WM_APP + 0x203;
const WM_APP_PAGE: u32 = WM_APP + 0x204;
const WM_APP_REFRESH: u32 = WM_APP + 0x205;
const WM_APP_CLOSE_EDIT: u32 = WM_APP + 0x206;
const WM_APP_SAVE: u32 = WM_APP + 0x207;
const WM_APP_UPDATE: u32 = WM_APP + 0x208;
const WM_APP_APPS_EVENT: u32 = WM_APP + 0x209;
const WM_APP_WEATHER_EVENT: u32 = WM_APP + 0x20a;

/// 「添加应用到 Dock」外壳异步状态：扫描/图标 worker 只投事件，不碰窗口状态；
/// 代次不符/弹层已关的事件直接丢弃。绘制走只读的 `AppDialogView`。
struct AppDialogState {
    open: bool,
    generation: u64,
    phase: AppDialogPhase,
    items: Vec<crate::installed_apps::InstalledApp>,
    icons: HashMap<String, Option<Arc<Image>>>,
    pending_key: Option<String>,
    row_errors: HashMap<String, String>,
    error: String,
    scroll: f32,
}

impl Default for AppDialogState {
    fn default() -> Self {
        Self {
            open: false,
            generation: 0,
            phase: AppDialogPhase::Loading,
            items: Vec::new(),
            icons: HashMap::new(),
            pending_key: None,
            row_errors: HashMap::new(),
            error: String::new(),
            scroll: 0.0,
        }
    }
}

enum AppBackendEvent {
    Scanned {
        generation: u64,
        result: Result<Vec<crate::installed_apps::InstalledApp>, String>,
    },
    Icon {
        generation: u64,
        key: String,
        icon: Option<Arc<Image>>,
    },
}

static APP_EVENTS: Mutex<Vec<AppBackendEvent>> = Mutex::new(Vec::new());
static APP_ACTIVE_GEN: AtomicU64 = AtomicU64::new(0);

fn push_app_event(ev: AppBackendEvent) {
    if let Ok(mut q) = APP_EVENTS.lock() {
        q.push(ev);
    }
    let main = HWND_MAIN.load(Ordering::Relaxed);
    if main != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(main as *mut core::ffi::c_void)), WM_APP_APPS_EVENT, WPARAM(0), LPARAM(0));
        }
    }
}

fn spawn_installed_scan(generation: u64) {
    APP_ACTIVE_GEN.store(generation, Ordering::SeqCst);
    std::thread::spawn(move || {
        let result = match crate::installed_apps::programs_roots() {
            roots if roots.is_empty() => Err("未找到开始菜单 Programs 目录".to_string()),
            roots => crate::installed_apps::scan_installed_apps(&roots),
        };
        if APP_ACTIVE_GEN.load(Ordering::SeqCst) == generation {
            push_app_event(AppBackendEvent::Scanned { generation, result });
        }
    });
}

fn spawn_app_icon_load(generation: u64, apps: Vec<crate::installed_apps::InstalledApp>) {
    std::thread::spawn(move || {
        for app in apps {
            if APP_ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                break;
            }
            let item = crate::installed_apps::app_icon_request(&app);
            let icon = crate::dock::ensure_icon(&item)
                .and_then(|p| minicard_mainui::imgcache::load_file(&p))
                .map(|img| Arc::new(minicard_draw::image::downscale(&img, 64)));
            if APP_ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                break;
            }
            push_app_event(AppBackendEvent::Icon {
                generation,
                key: app.key.clone(),
                icon,
            });
        }
    });
}

#[derive(Clone, Default)]
struct UpdateUi {
    checking: bool,
    checked: bool,
    has_new: bool,
    can_update: bool,
    latest: String,
    error: String,
    progress: f32,
    phase: String,
}

static UPDATE: Mutex<Option<UpdateUi>> = Mutex::new(None);

const WIN_RADIUS: f32 = 18.0;
const TOP_H: f32 = 30.0;
/// 设置页滚动上限只转调 `mainui::settings::scroll_spec`：视口/正文底/行模型与绘制同源。
fn settings_scroll_max(w: f32, h: f32) -> f32 {
    settings::scroll_spec(&Layout::new(w, h)).max()
}

/// 外壳不自己算 Dock 可滚上限：只转调 `mainui::dock::scroll_spec`。
fn dock_scroll_max(w: f32, h: f32) -> f32 {
    dock::scroll_spec(&Layout::new(w, h)).max()
}

/// 卡片集合指纹（id + 启用态 + 几何）：主窗打开期间用它察觉绘制进程已把意图落盘
/// 或外部改了卡片，变化就重读配置、按新真值重建统一卡堆并按同类型优先保住选择。
fn cards_fingerprint(cards: &[CardInstance]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in cards {
        c.id.hash(&mut h);
        c.enabled.hash(&mut h);
        c.size[0].to_bits().hash(&mut h);
        c.size[1].to_bits().hash(&mut h);
        c.pos[0].to_bits().hash(&mut h);
        c.pos[1].to_bits().hash(&mut h);
        c.pinned.hash(&mut h);
        c.refresh_ms.hash(&mut h);
        c.todo.len().hash(&mut h);
    }
    h.finish()
}

/// 数据 plumbing（A1 去 Tauri State）：主进程启动时注入，与旧 `app.manage(...)` 同口径；
/// 未注入或读锁失败时快照返回 default / 天气返回 None，不 panic。
static SNAP: OnceLock<SharedSnap> = OnceLock::new();
static WEATHER_SERVICE: OnceLock<Arc<crate::weather::WeatherService>> = OnceLock::new();

enum WeatherUiMsg {
    SearchDone {
        generation: u64,
        query: String,
        outcome: minicard_core::weather::SearchOutcome,
    },
}

static WEATHER_UI_MSGS: Mutex<Vec<WeatherUiMsg>> = Mutex::new(Vec::new());

/// worker 只往无锁队列推消息并唤醒 UI 线程；不等待、不轮询、不直接改状态。
fn push_weather_ui(msg: WeatherUiMsg) {
    if let Ok(mut q) = WEATHER_UI_MSGS.lock() {
        q.push(msg);
    }
    notify_weather_event();
}

pub(crate) fn notify_weather_event() {
    let main = HWND_MAIN.load(Ordering::Relaxed);
    if main != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(main as *mut core::ffi::c_void)),
                WM_APP_WEATHER_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn install_data_sources(snap: SharedSnap, weather: Arc<crate::weather::WeatherService>) {
    let _ = SNAP.set(snap);
    weather.set_wake(Arc::new(notify_weather_event));
    let _ = WEATHER_SERVICE.set(weather);
}

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static T0: OnceLock<Instant> = OnceLock::new();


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

/// `MC_PAINT_LOG` 只用于 debug 取证；release 完全忽略该环境变量。
fn paint_log_enabled() -> bool {
    #[cfg(debug_assertions)]
    {
        std::env::var_os("MC_PAINT_LOG").is_some()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// 热键注册/录制失败的用户可见提示（开关/录制状态已由调用方回滚，config 未动）。
/// 只在用户主动操作（点开关/按录制组合）失败时弹一次；启动自愈同步失败只记日志不打扰。
fn hotkey_error_dialog(detail: &str) {
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let text = wide(&format!(
        "全局热键没有更改，仍保持原设置。\n\n{detail}\n\n请换一个组合，或关闭其它占用该热键的程序后重试。"
    ));
    let caption = wide("Mini Card · 全局热键");
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void,
            text.as_ptr(),
            caption.as_ptr(),
            0x0000_0000 | 0x0000_0030 | 0x0001_0000, // MB_OK | MB_ICONWARNING | MB_SETFOREGROUND
        );
    }
}

/// 把主窗带到前台（托盘单击、单实例唤醒、菜单「显示主窗口」共用）。
///
/// `SetForegroundWindow` 受前台锁限制：后台第一实例被第二实例唤醒时，第二实例已尝试
/// `AllowSetForegroundWindow(ASFW_ANY)`；这里再临时把 UI 线程输入队列附到当前前台线程
/// （AttachThreadInput）后置前/激活，最后立刻解除，避免依赖「谁是当前前台进程」。
fn bring_to_front(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let this = GetCurrentThreadId();
        let attached = fg_tid != 0
            && fg_tid != this
            && AttachThreadInput(this, fg_tid, true).as_bool();
        let _ = ShowWindow(
            hwnd,
            if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(this, fg_tid, false);
        }
    }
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
                maybe_auto_update_install();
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

/// 关闭到托盘（WM_APP_HIDE）。0.1.6 起原生主窗的 WM_CLOSE 直接隐藏，暂无调用方；
/// 保留为 0.1.7 纯 Win32 壳的对外 API（与 show 成对）。
#[allow(dead_code)]
pub fn hide() {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_HIDE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// 切页（对外 API，当前托盘菜单只有显示/退出两项，暂无调用方）。
#[allow(dead_code)]
pub fn show_page(page: Page) {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_PAGE,
                WPARAM(page.nav_index()),
                LPARAM(0),
            );
        }
    }
}

#[allow(dead_code)]
pub fn refresh() {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_REFRESH,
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

fn post_update() {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_UPDATE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn begin_update_check() {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        x.checking = true;
        x.error.clear();
        x.phase = "正在检查更新…".into();
        x.progress = 0.0;
    }
    post_update();
    std::thread::spawn(move || {
        let res = crate::check_update();
        {
            let mut u = UPDATE.lock().unwrap();
            let x = u.get_or_insert_with(UpdateUi::default);
            x.checking = false;
            x.checked = true;
            match res {
                Ok(v) => {
                    x.has_new = v.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false);
                    x.can_update = v
                        .get("can_update")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    x.latest = v
                        .get("latest")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    x.error.clear();
                    x.phase = if x.has_new {
                        "发现新版本".into()
                    } else {
                        "已是最新版本".into()
                    };
                }
                Err(e) => {
                    x.error = e;
                    x.phase = "检查更新失败".into();
                }
            }
        }
        post_update();
    });
}

/// 把「有新版」的查询结果写进设置页共享态并唤醒主窗（自动检查线程/手动检查共用）。
fn apply_update_available(x: &mut UpdateUi, v: &serde_json::Value) {
    x.checking = false;
    x.checked = true;
    x.has_new = v.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false);
    x.can_update = v
        .get("can_update")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    x.latest = v
        .get("latest")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
}

/// 启动后 8s 自动检查发现新版时由主线程调用（替代旧 `listen("update_available")`）。
pub(crate) fn report_update_available(v: &serde_json::Value) {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        apply_update_available(x, v);
        x.error.clear();
        x.phase = "发现新版本".into();
    }
    post_update();
}

fn begin_update_install() {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        x.checking = true;
        x.error.clear();
        x.phase = "正在下载并安装更新…".into();
        x.progress = 0.0;
    }
    post_update();
    std::thread::spawn(move || {
        // 进度回调替代旧 Tauri 的 update_progress 事件：在阻塞 IO 线程里同步写共享态并
        // PostMessage(WM_APP_UPDATE) 给主窗（UI 线程只读快照重绘，不被网络/解压占用）。
        let progress = |_phase: &str, text: &str, got: u64, total: u64| {
            let pct = if total > 0 {
                (got as f64) * 100.0 / (total as f64)
            } else {
                0.0
            };
            {
                let mut u = UPDATE.lock().unwrap();
                let x = u.get_or_insert_with(UpdateUi::default);
                x.checking = true;
                x.phase = text.to_owned();
                x.progress = ((pct * 10.0).round() / 10.0) as f32;
            }
            post_update();
        };
        let res = crate::update::install(&progress);
        match res {
            Ok(()) => {
                // 更新已装好、新版已拉起（--after-update 在新版里等旧进程释放单实例锁）：
                // 先清待更新标记，再走统一退出入口（落盘 → 移除托盘/热键 → 销毁 → PostQuit）。
                let mut cfg = Config::load();
                if cfg.settings.pending_update.is_some() {
                    cfg.settings.pending_update = None;
                    let _ = cfg.save();
                }
                // F0 台架钩子（仅 debug）：成功结果文件；release 完全忽略该环境变量。
                #[cfg(debug_assertions)]
                update_result_write("OK");
                crate::shell::request_exit();
            }
            Err(e) => {
                #[cfg(debug_assertions)]
                update_result_write(&e);
                let mut u = UPDATE.lock().unwrap();
                let x = u.get_or_insert_with(UpdateUi::default);
                x.checking = false;
                x.error = e;
                x.phase = "更新失败".into();
                post_update();
            }
        }
    });
}

/// F0 更新台架结果文件（仅 debug）：`MC_UPDATE_RESULT_FILE=<path>` 时把触发/最终结果写该文件：
/// 自动触发写 `STARTED`，安装 Err 写错误原文，Ok 写 `OK`（与退出竞速，可能来不及）。
/// release 构建里本函数与全部调用点被 `#[cfg(debug_assertions)]` 整段剔除，环境变量被完全忽略。
#[cfg(debug_assertions)]
fn update_result_write(text: &str) {
    if let Ok(p) = std::env::var("MC_UPDATE_RESULT_FILE") {
        let _ = std::fs::write(&p, format!("{text}\n"));
    }
}

/// F0 更新台架钩子（仅 debug）：`MC_UPDATE_AUTO_INSTALL=1` 时主窗建好后只自动触发一次
/// `begin_update_install()`（等价设置页更新按钮），之后不再重复。普通用户路径不可见。
#[cfg(debug_assertions)]
fn maybe_auto_update_install() {
    static FIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var("MC_UPDATE_AUTO_INSTALL").as_deref() != Ok("1") {
        return;
    }
    if FIRED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    update_result_write("STARTED");
    log("F0 钩子：MC_UPDATE_AUTO_INSTALL=1 → 自动触发一次 begin_update_install()");
    begin_update_install();
}

struct EditCtx {
    popup: HWND,
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    target: EditTarget,
    style: EditStyle,
    dpi: f32,
    /// GDI 实际文本行盒高度（`tmHeight`，物理像素）。单行 EDIT 把选区和字形贴子窗顶边，
    /// 子窗按这个高度居中放进静态框，不能直接铺满外层 28px 宿主。
    line_h_px: i32,
}

fn colorref((r, g, b): (u8, u8, u8)) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

/// GDI 字体高度（逻辑单位，负 = 字符框高度），与静态 D2D 的 14/20 正文字号同源。
fn edit_font_height_px(style: &EditStyle, dpi: f32) -> i32 {
    -((style.font_size_dip * dpi.max(96.0) / 96.0).round() as i32).max(1)
}

/// 用真实 HFONT 读 GDI `tmHeight`（微软雅黑 -14@96DPI = 20px，正好是静态 14/20 的行盒）。
/// 不在代码里硬写 20：125%/150% 下字体逻辑高度与 DIP 行高取整不同，必须问实际字体。
fn edit_line_height_px(font: HFONT, style: &EditStyle, dpi: f32) -> i32 {
    let scale = dpi.max(96.0) / 96.0;
    let fallback = (style.line_height_dip * scale).round().max(1.0) as i32;
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return fallback;
        }
        let old = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm).as_bool() && tm.tmHeight > 0;
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
        let _ = DeleteDC(dc);
        if ok {
            tm.tmHeight
        } else {
            fallback
        }
    }
}

/// `EM_SETMARGINS` 的左右内边距打包（物理像素，低字左、高字右），与静态框 pad 同源。
fn edit_margin_lparam(style: &EditStyle, dpi: f32) -> u32 {
    let p = (style.pad_x_dip * dpi.max(96.0) / 96.0).round().clamp(0.0, 1024.0) as u32;
    (p & 0xffff) | ((p & 0xffff) << 16)
}

fn edit_region_diameter(style: &EditStyle, dpi: f32) -> i32 {
    ((style.radius * 2.0 * dpi.max(96.0) / 96.0).round() as i32).max(1)
}

/// 主窗收到 `WM_ACTIVATE(WA_INACTIVE)` 时，是否该提交并关掉编辑框。
///
/// 打开浮窗会先把主窗降为 inactive，`lp` 是新的激活窗；它就是自己的
/// popup / edit（或 popup 的子窗）时必须留着 —— 否则输入框「点开即关」。
fn should_close_edit_on_deactivate(next: HWND, popup: HWND, edit: HWND) -> bool {
    if next.0.is_null() {
        return true;
    }
    if next == popup || next == edit {
        return false;
    }
    unsafe { !IsChild(popup, next).as_bool() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    DeskX,
    DeskY,
    Gap,
    Thickness,
    Blur,
    DockSize,
    DockMag,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    kind: DragKind,
    track_x: f32,
    track_w: f32,
}

/// 切页过渡：0.18s 内同时做「新页淡入 + 6px 上移」和「侧栏选中块滑动」。
struct PageAnim {
    t0: Instant,
    from: f32,
    to: f32,
}

const PAGE_ANIM_SECS: f32 = 0.18;
const PAGE_TIMER: usize = 3;
/// 滚轮停止后再等 850ms，让滚动条淡出（淡出本身由 PAGE_TIMER 的补间驱动）。
const SCROLL_TIMER: usize = 4;
const SCROLLBAR_HOT_SECS: f32 = 0.8;

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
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
    /// 上一帧同步给 WUC 合成器的背板 σ（DIP）；外观页滑条变了才重建 effect brush。
    backdrop_sigma: std::cell::Cell<f32>,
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
            "desk" => Page::Desk,
            "dock" => Page::Dock,
            "appearance" => Page::Appearance,
            "settings" => Page::Settings,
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

impl NativeMain {
    fn current_page_dy(&self) -> f32 {
        match &self.anim {
            Some(a) => {
                let t = a.t0.elapsed().as_secs_f32() / PAGE_ANIM_SECS;
                if t >= 1.0 {
                    0.0
                } else {
                    6.0 * (1.0 - ease_out(t))
                }
            }
            None => 0.0,
        }
    }

    fn edit_spec_for(&self, target: EditTarget) -> Option<EditSpec> {
        let l = Layout::new(self.gfx.w, self.gfx.h);
        edit::spec_current(&l, &self.state, target, self.current_page_dy())
    }

    fn sync_app_dialog_view(&mut self) {
        if !self.app_dialog.open {
            self.state.app_dialog.open = false;
            return;
        }
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let count = self.app_dialog.items.len();
        self.app_dialog.scroll = app_dialog::clamp_scroll(self.app_dialog.scroll, count, &l);
        // 「已添加」永远按当前 Dock 真值重算（外壳内存配置随保存/刷新更新），不是按钮记忆。
        let added_keys: std::collections::HashSet<String> = self
            .app_dialog
            .items
            .iter()
            .filter(|a| crate::installed_apps::is_app_in_dock(a, &self.config.dock))
            .map(|a| a.key.clone())
            .collect();
        let rows = self
            .app_dialog
            .items
            .iter()
            .map(|a| AppDialogRow {
                key: a.key.clone(),
                name: a.name.clone(),
                icon: self.app_dialog.icons.get(&a.key).and_then(|o| o.clone()),
            })
            .collect();
        self.state.app_dialog = AppDialogView {
            open: true,
            phase: self.app_dialog.phase,
            items: rows,
            added_keys,
            pending_key: self.app_dialog.pending_key.clone(),
            row_errors: self.app_dialog.row_errors.clone(),
            error: self.app_dialog.error.clone(),
            scroll: self.app_dialog.scroll,
        };
    }

    fn begin_app_scan(&mut self, generation: u64) {
        self.app_dialog.open = true;
        self.app_dialog.generation = generation;
        self.app_dialog.phase = AppDialogPhase::Loading;
        self.app_dialog.items.clear();
        self.app_dialog.icons.clear();
        self.app_dialog.pending_key = None;
        self.app_dialog.row_errors.clear();
        self.app_dialog.error.clear();
        self.app_dialog.scroll = 0.0;
        spawn_installed_scan(generation);
    }

    fn open_app_dialog(&mut self) {
        if self.app_dialog.open {
            return;
        }
        self.hover = None;
        self.pressed = None;
        self.state.hover = None;
        self.state.pressed = None;
        let generation = self.app_dialog.generation.wrapping_add(1).max(1);
        self.begin_app_scan(generation);
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    fn retry_app_dialog(&mut self) {
        if !self.app_dialog.open || self.app_dialog.phase != AppDialogPhase::Error {
            return;
        }
        let generation = self.app_dialog.generation.wrapping_add(1).max(1);
        self.begin_app_scan(generation);
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    fn close_app_dialog(&mut self) {
        if !self.app_dialog.open {
            return;
        }
        self.app_dialog.open = false;
        APP_ACTIVE_GEN.store(0, Ordering::SeqCst);
        self.hover = None;
        self.pressed = None;
        self.state.hover = None;
        self.state.pressed = None;
        // 只关弹层：底页 dock_scroll / settings_scroll 原样保留，不退出主界面。
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    fn handle_app_events(&mut self) {
        let events: Vec<AppBackendEvent> = match APP_EVENTS.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };
        let mut changed = false;
        for ev in events {
            match ev {
                AppBackendEvent::Scanned { generation, result } => {
                    if !self.app_dialog.open || generation != self.app_dialog.generation {
                        continue;
                    }
                    self.app_dialog.pending_key = None;
                    match result {
                        Ok(apps) => {
                            self.app_dialog.phase = if apps.is_empty() {
                                AppDialogPhase::Empty
                            } else {
                                AppDialogPhase::Ready
                            };
                            self.app_dialog.icons.clear();
                            self.app_dialog.row_errors.clear();
                            self.app_dialog.scroll = 0.0;
                            let load = apps.clone();
                            self.app_dialog.items = apps;
                            if !load.is_empty() {
                                spawn_app_icon_load(generation, load);
                            }
                        }
                        Err(e) => {
                            log(&format!("installed-apps scan ERR {e}"));
                            self.app_dialog.phase = AppDialogPhase::Error;
                            self.app_dialog.error = e;
                            self.app_dialog.items.clear();
                            self.app_dialog.icons.clear();
                        }
                    }
                }
                AppBackendEvent::Icon { generation, key, icon } => {
                    if !self.app_dialog.open
                        || generation != self.app_dialog.generation
                        || !self.app_dialog.items.iter().any(|a| a.key == key)
                    {
                        continue;
                    }
                    self.app_dialog.icons.insert(key, icon);
                }
            }
            changed = true;
        }
        if changed && self.app_dialog.open {
            self.sync_app_dialog_view();
            let _ = self.paint();
        }
    }

    /// 结构化添加唯一提交：重新读盘 → 按解析后的启动目标真值再去重 → 构造现有
    /// DockItem 插在回收站之前 → 走既有 Config::save 意图/通知语义并更新内存预览。
    fn commit_installed_app(&mut self, app: &crate::installed_apps::InstalledApp) -> Result<(), String> {
        let fresh = Config::load();
        if crate::installed_apps::is_app_in_dock(app, &fresh.dock) {
            self.config = fresh;
            self.rebuild_preview();
            return Ok(());
        }
        let item = crate::installed_apps::dock_item_for(app);
        let mut candidate = fresh;
        match candidate.dock.items.iter().position(|it| it.is_recycle_bin()) {
            Some(i) => candidate.dock.items.insert(i, item),
            None => candidate.dock.items.push(item),
        }
        candidate.save()?;
        self.config = candidate;
        self.rebuild_preview();
        Ok(())
    }

    fn add_installed_app_at(&mut self, idx: usize) {
        if !self.app_dialog.open || self.app_dialog.phase != AppDialogPhase::Ready {
            return;
        }
        let Some(app) = self.app_dialog.items.get(idx).cloned() else {
            return;
        };
        if self.app_dialog.pending_key.is_some() {
            log("添加应用：已有条目在添加中，吸收重复触发");
            return;
        }
        if crate::installed_apps::is_app_in_dock(&app, &self.config.dock) {
            let _ = self.paint();
            return;
        }
        self.app_dialog.pending_key = Some(app.key.clone());
        self.app_dialog.row_errors.remove(&app.key);
        match self.commit_installed_app(&app) {
            Ok(()) => {
                self.app_dialog.pending_key = None;
                self.app_dialog.row_errors.remove(&app.key);
                log(&format!("添加应用：{} → {}", app.name, app.launch_path()));
            }
            Err(e) => {
                log(&format!("添加应用失败 {}：{e}", app.name));
                self.app_dialog.pending_key = None;
                self.app_dialog.row_errors.insert(app.key.clone(), format!("添加失败：{e}"));
            }
        }
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    fn paint(&mut self) -> windows::core::Result<()> {
        self.sync_app_dialog_view();
        let paint_t0 = Instant::now();
        // 主窗背板（WUC 合成根）= 预览区里的「当前背景」：σ 跟外观页「毛玻璃模糊强度」
        // 同一档，和桌面卡完全一致；滑条一变，预览区里的背景立刻跟着糊/清。
        let sigma = self.state.glass_blur as f32;
        if (self.backdrop_sigma.get() - sigma).abs() > 0.01 {
            self.gfx.set_backdrop_sigma(sigma);
            self.backdrop_sigma.set(sigma);
        }
        // 预览洞背板曲线与桌面卡/Dock 同一把尺：材质只跟玻璃深浅走（修订八），
        // 深玻璃=限亮；浅玻璃=统一上提。文字深浅只换墨色，不换材料。
        let want_mode = if self.state.theme_dark {
            BackdropMode::Darken
        } else {
            BackdropMode::Lift
        };
        if self.gfx.backdrop_mode() != want_mode {
            self.gfx.set_backdrop_mode(want_mode);
        }
        let (page, nav) = if let Some(a) = &self.anim {
            let t = a.t0.elapsed().as_secs_f32() / PAGE_ANIM_SECS;
            if t >= 1.0 {
                (1.0, a.to)
            } else {
                let e = ease_out(t);
                (e, a.from + (a.to - a.from) * e)
            }
        } else {
            (1.0, self.state.page.nav_index() as f32)
        };
        let scroll_hot = self
            .last_scroll
            .is_some_and(|t| t.elapsed().as_secs_f32() < SCROLLBAR_HOT_SECS)
            || self.is_scroll_strip(self.mouse.0, self.mouse.1);
        self.gfx.begin()?;
        // 整窗 18px 圆角：透明窗没有 DWM 圆角可借，四角由整窗几何遮罩裁出来
        // （最大化时 WM_SIZE 会把半径设成 0，见 `set_radius`）。
        self.gfx.push_clip()?;
        self.hits.clear();
        let paint_res = desk::paint_body(
            &self.gfx,
            &self.te,
            &self.state,
            &self.preview,
            &mut self.hits,
            Anim {
                page,
                nav,
                scroll_hot,
                maxed: unsafe { IsZoomed(self.hwnd).as_bool() },
            },
        );
        // 内容画到一半失败时，layer 栈可能还有没弹的层：先清回本帧开始时的深度，
        // 再 end()。否则一次失败会让 layer 计数永久抬高、之后每帧多堆一层。
        if paint_res.is_ok() {
            self.gfx.pop_clip();
        } else {
            self.gfx.reset_layers();
        }
        // begin() 成功后无论绘制成败都要 end()：否则 swapchain 停在 BeginDraw 里，之后每帧都黑。
        let end_res = self.gfx.end();
        paint_res?;
        end_res?;
        // 绘制变换与命中变换共用同一显示偏移；滚动/补间后指针即使没动也要按新命中重算
        // hover。变了就再请求一帧把新 hover/补间画出来，不能高亮留在旧行。
        let now_hover = self.hits.hit_at(self.mouse.0, self.mouse.1);
        if now_hover != self.hover {
            self.hover = now_hover;
            self.state.hover = now_hover;
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
        self.frame_count += 1;
        if self.frame_count <= 8 || paint_log_enabled() {
            log(&format!(
                "paint #{} {:.2} ms（{}{}）",
                self.frame_count,
                paint_t0.elapsed().as_secs_f64() * 1000.0,
                "DW",
                if self.gfx.scale > 1.5 { " 2×" } else { " 1×" }
            ));
        }
        if self
            .anim
            .as_ref()
            .is_some_and(|a| a.t0.elapsed().as_secs_f32() >= PAGE_ANIM_SECS)
        {
            self.anim = None;
        }
        // 切页 + 页面内补间（hover/开关/选中块）共用这一个 15ms timer；没有动画就立刻停。
        let need_timer = self.anim.is_some() || desk::anim_active();

        unsafe {
            if need_timer && !self.ui_anim_timer_on {
                let _ = SetTimer(Some(self.hwnd), PAGE_TIMER, 15, None);
                self.ui_anim_timer_on = true;
            } else if !need_timer && self.ui_anim_timer_on {
                let _ = KillTimer(Some(self.hwnd), PAGE_TIMER);
                self.ui_anim_timer_on = false;
            }
        }
        Ok(())
    }

    /// 切页（带动画）；同页重复点击不重播。导航、托盘切页都走这里。
    fn go_page(&mut self, page: Page) {
        if self.state.page == page {
            return;
        }
        let from = self.state.page.nav_index() as f32;
        self.state.page = page;
        let to = page.nav_index() as f32;
        self.anim = Some(PageAnim {
            t0: Instant::now(),
            from,
            to,
        });
        // 旧页的 hover 补间不带进新页。
        desk::anim_reset();
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<u32> {
        self.hits.hit_at(x, y)
    }

    /// 鼠标是否停在右侧滚动条带（仅在页面确实可滚时算）。
    fn is_scroll_strip(&self, x: f32, y: f32) -> bool {
        let (top, max) = match self.state.page {
            Page::Settings => (Layout::HEADER_BODY_TOP, settings_scroll_max(self.gfx.w, self.gfx.h)),
            Page::Dock => {
                let spec = dock::scroll_spec(&Layout::new(self.gfx.w, self.gfx.h));
                (spec.viewport.y, spec.max())
            }
            _ => (0.0, 0.0),
        };
        max > 0.5 && x >= self.gfx.w - 18.0 && y >= top && y <= self.gfx.h
    }

    fn clamp_settings_scroll(&mut self) {
        let max = settings_scroll_max(self.gfx.w, self.gfx.h);
        self.state.settings_scroll = self.state.settings_scroll.clamp(0.0, max);
        let dmax = dock_scroll_max(self.gfx.w, self.gfx.h);
        self.state.dock_scroll = self.state.dock_scroll.clamp(0.0, dmax);
    }

    fn snapshot() -> DataSnapshot {
        let Some(st) = SNAP.get() else {
            return DataSnapshot::default();
        };
        st.read().map(|g| g.clone()).unwrap_or_default()
    }

    fn weather_snap() -> Option<WeatherSnap> {
        let svc = WEATHER_SERVICE.get()?;
        svc.shared().read().ok().and_then(|g| g.clone())
    }

    fn ensure_cover(&mut self, music: Option<&MusicSnap>) -> Option<Arc<Image>> {
        let url = music.map(|m| m.cover.as_str()).filter(|s| !s.is_empty());
        let Some(url) = url else {
            self.cover_key.clear();
            self.cover = None;
            return None;
        };
        if url == self.cover_key {
            return self.cover.clone();
        }
        let img = minicard_mainui::imgcache::load_data_url(url)?;
        let arc = Arc::new(img);
        self.cover_key = url.to_string();
        self.cover = Some(arc.clone());
        Some(arc)
    }

    /// 全量重建：config / 封面变了才走；1s tick 只更新动态字段。
    fn rebuild_preview(&mut self) {
        // 内置回收站是 Dock 的常驻条目：通常绘制进程启动时已把它写进 dock.toml；
        // 这里只在本进程内存里兜底补一次（不落盘），保证渲染进程还没写回时主界面预览也立即有它，
        // 且预览下标 / `launch_dock(idx)` / `refresh_dock_running` 三者对同一条目。
        self.config.dock.ensure_recycle_bin();
        let snap = Self::snapshot();
        let weather = Self::weather_snap();
        let music = crate::media::music_state();
        let cover = self.ensure_cover(music.as_ref());
        // 外部增删/确认显隐后：优先保留同类型的选中（记录被整个删掉也落在同类型
        // 模板上）；该类型不在了（如通知被删）则由 build 的默认规则选第一张启用卡。
        let want_kind = self.preview.selected_card().map(|c| c.kind().clone());
        let mut next = PreviewData::build(
            &self.config,
            &snap,
            weather.as_ref(),
            music.as_ref(),
            cover,
            env!("CARGO_PKG_VERSION"),
            Instant::now(),
        );
        if let Some(kind) = &want_kind {
            if let Some(idx) = next.desk_cards().iter().position(|c| c.kind() == kind) {
                next.select(idx);
            }
        }
        self.preview = next;
        // Dock 页预览与桌面 Dock 同一份数据：图标沿用外壳的 `ensure_icon`（与 live 同一套
        // 缓存命名），这里先降到 96（桌面 Dock 的最大视觉尺寸 84），绘制每帧只需建位图。
        self.preview.dock_icons = self
            .config
            .dock
            .items
            .iter()
            .map(|item| {
                crate::dock::ensure_icon(item).and_then(|path| {
                    minicard_mainui::imgcache::load_file(&path)
                        .map(|img| Arc::new(minicard_draw::image::downscale(&img, 96)))
                })
            })
            .collect();
        self.refresh_dock_running();
        self.dock_recycle_full = minicard_core::recycle::is_full();
        self.state.cards_on_desk = self.preview.enabled_count();
        self.sync_selected();
        self.last_data_hash = self.preview.dynamic_hash();
    }

    /// Dock 运行点：与桌面 Dock 同一套 `running_set` + `match_key`/`item_running`。
    fn refresh_dock_running(&mut self) {
        let set = crate::dock::running_set();
        self.preview.dock_running = self
            .config
            .dock
            .items
            .iter()
            .map(|it| crate::dock::item_running(&crate::dock::match_key(&it.path), &set))
            .collect();
    }

    /// Dock 页预览里的回收站图标跟桌面 Dock 同口径：回收站空↔满翻转时重载那一格图标（1s 数据拍里查）。
    fn refresh_dock_recycle_icon(&mut self) {
        // 查询失败保持上一次已知状态
        let Some(full) = minicard_core::recycle::query().map(|i| i.items > 0) else {
            return;
        };
        if full == self.dock_recycle_full {
            return;
        }
        self.dock_recycle_full = full;
        let Some(i) = self
            .config
            .dock
            .items
            .iter()
            .position(|it| it.is_recycle_bin())
        else {
            return;
        };
        let icon = crate::dock::ensure_icon(&self.config.dock.items[i]).and_then(|path| {
            minicard_mainui::imgcache::load_file(&path)
                .map(|img| Arc::new(minicard_draw::image::downscale(&img, 96)))
        });
        if let Some(slot) = self.preview.dock_icons.get_mut(i) {
            *slot = icon;
            self.last_data_hash = 0; // 强制 data_tick 末尾重画一帧（预览在 Dock 页才可见）
        }
    }

    /// 把当前选中条目的字段搬到 MainState（右侧面板/命中写回都读它）。
    /// 待确认的显隐目标覆盖真实 enabled，且不会被配置刷新改回。
    fn sync_selected(&mut self) {
        self.state.cards_on_desk = self.preview.enabled_count();
        let selected = self.preview.selected_card().cloned();
        let Some(card) = selected else {
            self.preview.select(0);
            self.state.selected_card = 0;
            self.state.show_on_desk = false;
            self.state.selected_id.clear();
            self.state.selected_is_template = true;
            return;
        };
        self.state.selected_card = self.preview.selected;
        self.state.selected_is_template = card.is_template();
        self.state.selected_id = if card.is_template() {
            String::new()
        } else {
            card.view.id.clone()
        };
        self.state.show_on_desk = self
            .state
            .pending_for(card.kind())
            .map(|p| p.target_enabled)
            .unwrap_or(card.view.enabled);
        self.state.pin = card.view.pinned;
        self.state.x = card.view.pos[0].round() as i32;
        self.state.y = card.view.pos[1].round() as i32;
        self.state.rate_secs = match card.view.refresh_ms {
            0..=1499 => 1,
            1500..=3499 => 2,
            _ => 5,
        };
    }

    /// 选卡/配置刷新后，只把「当前选中是谁/显示什么」同步进 baseline，
    /// 不把其它页尚未保存的差分冲掉。
    fn sync_selection_baseline(&mut self) {
        self.baseline.selected_card = self.state.selected_card;
        self.baseline.selected_id = self.state.selected_id.clone();
        self.baseline.selected_is_template = self.state.selected_is_template;
        self.baseline.cards_on_desk = self.state.cards_on_desk;
        self.baseline.show_on_desk = self.state.show_on_desk;
        self.baseline.pin = self.state.pin;
        self.baseline.rate_secs = self.state.rate_secs;
        self.baseline.x = self.state.x;
        self.baseline.y = self.state.y;
    }

    /// 切选中条目（亮、灰、模板都一样）：只同步右侧面板字段，不写盘。
    fn select_card(&mut self, idx: usize) {
        if idx >= self.preview.desk_cards().len() {
            return;
        }
        self.preview.select(idx);
        self.sync_selected();
        self.sync_selection_baseline();
        let _ = self.paint();
    }

    /// 桌面卡片页的卡堆滚轮：累积到阈值才翻一张，翻完 460ms 内不再翻。
    ///
    /// 手感沿用已删除的旧 WebView 版（`index.html` 的 `wheelPush` / `deckStep`）：
    /// - **累积**：精密触控板一次手势是几十个 1~3 单位的小 delta，攒够 40 才走一步；
    /// - **不粘连**：120ms 没有新的滚轮就清零，两次手势不互相借力；
    /// - **反向清零**：来回搓不会正负抵消成「纹丝不动」；
    /// - **翻页锁**：一次手势只翻一张，让 460ms 的滑动播完；
    /// - **到头停住**（clamp，不循环），与已删除的旧 WebView 版 `goDeck` 的 clamp 一致。
    fn deck_wheel(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        // 只认左侧卡堆舞台上的滚轮：右侧面板在本页没有可滚内容，
        // 在右栏滚动不该把预览卡换掉（顺手把累积量清掉，别让它带到下一次）。
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let (dx, dy, dw, dh) = desk::deck_stage(&l);
        let (mx, my) = self.mouse;
        if mx < dx || mx > dx + dw || my < dy || my > dy + dh {
            self.deck_acc = 0.0;
            return;
        }
        const LOCK: Duration = Duration::from_millis(460);
        const IDLE: Duration = Duration::from_millis(120);
        const TH: f32 = 40.0;
        let now = Instant::now();
        if self.deck_lock_until.is_some_and(|t| now < t) {
            self.deck_acc = 0.0;
            self.deck_wheel_at = Some(now);
            return;
        }
        if self
            .deck_wheel_at
            .is_none_or(|t| now.duration_since(t) > IDLE)
        {
            self.deck_acc = 0.0;
        }
        if self.deck_acc != 0.0 && (self.deck_acc > 0.0) != (delta > 0.0) {
            self.deck_acc = 0.0;
        }
        self.deck_wheel_at = Some(now);
        self.deck_acc += delta;
        if self.deck_acc.abs() < TH {
            return;
        }
        // 滚轮往前（delta > 0）= 上一张，往后 = 下一张。
        let dir = if self.deck_acc > 0.0 { -1i32 } else { 1i32 };
        self.deck_acc = 0.0;
        let n = self.preview.desk_cards().len();
        if n == 0 {
            return;
        }
        let cur = self.state.selected_card.min(n - 1);
        let next = (cur as i32 + dir).clamp(0, n as i32 - 1) as usize;
        if next == cur {
            return;
        }
        self.deck_lock_until = Some(now + LOCK);
        self.select_card(next);
    }

    fn data_tick(&mut self, hwnd: HWND) {
        // 兜底唤醒丢失：每秒拍也顺手收口搜索/天气结果（正常由 WM_APP 即时唤醒）。
        self.handle_weather_events();
        // 显隐确认/外部卡片变化先于可见性判断：即使主窗缩到托盘也要收口 pending，
        // 下次打开看到的是盘上真值。
        self.poll_card_pending();
        let visible = unsafe { !IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() };
        if !visible {
            return;
        }
        let snap = Self::snapshot();
        let weather = Self::weather_snap();
        let music = crate::media::music_state();
        if let Some(m) = music.as_ref() {
            if !m.cover.is_empty() && m.cover != self.cover_key {
                self.cover = self.ensure_cover(Some(m));
                self.preview.cover = self.cover.clone();
            } else if m.cover.is_empty() && self.cover.is_some() {
                self.cover = None;
                self.cover_key.clear();
                self.preview.cover = None;
            }
        }
        self.preview.tick(&snap, weather.as_ref(), music.as_ref());
        // Dock 运行点跟桌面 Dock 同一套判定；1s 一次（枚举可见窗，代价与数据 tick 同量级）
        self.refresh_dock_running();
        self.refresh_dock_recycle_icon();
        let h = self.preview.dynamic_hash();
        if h != self.last_data_hash {
            self.last_data_hash = h;
            let _ = self.paint();
        }
    }

    /// Dock 页点图标 → **按 index** 取 config 里同一条（与桌面 Dock 同一份数据）。
    ///
    /// 旧实现按 `id` 反查：config 里 OpenCode / 钉钉都是空 id 时会冒认到第一条（点钉钉开 OpenCode）。
    fn launch_dock(&self, idx: usize) {
        let Some(item) = self.config.dock.items.get(idx).cloned() else {
            log(&format!("dock launch: 第 {idx} 项不存在"));
            return;
        };
        // ShellExecuteW 可能被慢启动器拖住，别卡主界面线程
        std::thread::spawn(move || {
            if let Err(e) = crate::dock::launch(&item) {
                log(&format!("dock launch ERR {e}"));
            }
        });
    }

    /// 唯一显隐开关：按当前选中条目的种类投一条**绝对目标**意图。
    /// 待确认时只在 UI 显示目标态并吸收重复触发；确认/失败/超时由
    /// [`Self::poll_card_pending`] 按盘上真值收口。字段写回不在这里。
    fn toggle_visibility(&mut self) {
        let Some(card) = self.preview.selected_card().cloned() else {
            return;
        };
        let kind = card.kind().clone();
        let Some(slot) = pending_slot_for(&kind) else {
            return;
        };
        if self.state.card_pending[slot].is_some() {
            log(&format!("显示在桌面：{kind:?} 待确认中，忽略重复触发"));
            return;
        }
        let want = !self.state.show_on_desk;
        let record_id = if card.is_template() {
            None
        } else {
            Some(card.view.id.as_str())
        };
        let fresh = Config::load();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let Some((target, op)) = plan_visibility_intent(&fresh, &kind, record_id, want, now_ms) else {
            log(&format!(
                "显示在桌面：{kind:?} 盘上已是目标态或选择已失效，等待配置刷新收口"
            ));
            return;
        };
        match enqueue(op) {
            Ok(seq) => {
                self.state.card_pending[slot] = Some(CardPending {
                    target_enabled: target,
                    seq,
                    since: Instant::now(),
                });
                self.state.show_on_desk = target;
                log(&format!(
                    "显示在桌面：{kind:?} → {target}（意图 seq={seq}，待绘制确认）"
                ));
                // 绘制进程若已退出/还没起来，借 sync_cards 拉起；意图在 inbox 里
                // 由它按顺序幂等消费，这里不预写 config，也不提前解除 pending。
                crate::sync_cards(&self.config);
                let _ = self.paint();
            }
            Err(e) => {
                log(&format!("显示在桌面 set {kind:?} ERR {e}"));
                // 投递失败：立刻回到盘上真值，绝不能把假目标留在界面。
                self.sync_selected();
                self.sync_selection_baseline();
                let _ = self.paint();
            }
        }
    }

    /// pending 确认 + 外部卡片变化收口（每秒数据拍调用，托盘隐藏时也先跑）。
    ///
    /// 确认口径（按序）：意图进 `inbox/failed/` = 失败；绘制游标越过 seq = 成功；
    /// 挂满 30s = 超时。任一成立或盘上卡片指纹变化就重读配置、用落盘真值重建预览；
    /// 仍待确认的其他卡种继续按目标态展示，绝不被这次刷新改回。
    fn poll_card_pending(&mut self) {
        let fresh = Config::load();
        let mut pending = self.state.card_pending;
        let mut changed = false;
        for slot in pending.iter_mut() {
            let Some(p) = *slot else { continue };
            if minicard_core::config::intent_failed(p.seq) {
                log(&format!(
                    "显示在桌面：意图 seq={} 已失败（inbox/failed），按盘上真值刷新",
                    p.seq
                ));
                *slot = None;
                changed = true;
            } else if fresh.render_applied_seq >= p.seq {
                *slot = None;
                changed = true;
            } else if p.since.elapsed() > Duration::from_secs(30) {
                log(&format!(
                    "显示在桌面：意图 seq={} 超过 30s 未确认，按盘上真值刷新",
                    p.seq
                ));
                *slot = None;
                changed = true;
            }
        }
        if cards_fingerprint(&fresh.cards) != cards_fingerprint(&self.config.cards) {
            changed = true;
        }
        if !changed {
            return;
        }
        self.config = fresh;
        // 先撤掉已确认/失败的 pending，再重建并由 sync_selected 读取剩余目标态。
        self.state.card_pending = pending;
        self.rebuild_preview();
        self.sync_selection_baseline();
        let _ = self.paint();
    }

    fn set_z_order(&mut self, mode: u8) {
        self.state.z_desktop = mode == 0;
        self.state.z_top = mode == 2;
    }

    fn cancel_city_draft(&mut self) {
        let _ = self.state.weather_lookup.cancel_draft();
        self.state.city_input = self.state.city.clone();
    }

    fn weather_service() -> Option<Arc<crate::weather::WeatherService>> {
        WEATHER_SERVICE.get().cloned()
    }

    /// 点搜索/Enter 的同一入口：草稿只读 `city_input`，空输入不联网；发起后立即显示
    /// 「正在搜索…」，worker 只解析候选并回消息，保存/切地点/失效旧显示都在 UI 线程。
    fn city_search(&mut self) {
        // 原生 EDIT 还开着时先取到最新文本（城市提交只保留草稿，不触发刷新）。
        if self.edit.is_some() {
            self.close_edit(true);
        }
        let draft = self.state.city_input.clone();
        let Some((generation, query)) = self.state.weather_lookup.begin_search(&draft) else {
            let _ = self.paint();
            return;
        };
        log(&format!("city: 搜索 {query}…（ui gen={generation}）"));
        self.state.weather_lookup.tone = Some(minicard_mainui::state::WeatherTone::Info);
        let _ = self.paint();
        std::thread::spawn(move || {
            // 搜索 worker 只解析地点并返回候选，绝不 Config::load→改→save，也不改共享快照。
            let outcome = minicard_core::weather::search_places(&query);
            push_weather_ui(WeatherUiMsg::SearchDone { generation, query, outcome });
        });
    }

    /// UI 线程唯一的地点提交：重新读最新配置，一次写城市名+经纬度并清旧 wxid，
    /// 保存成功才通知服务切换地点（旧代次/旧显示/旧缓存立即失效并安排新抓取）。
    fn commit_weather_place(&mut self, generation: u64, place: &minicard_core::weather::Place) {
        let mut cfg = Config::load();
        minicard_core::weather::apply_place_to_config(&mut cfg, place);
        match cfg.save() {
            Ok(()) => {
                let actual = place.city.trim().to_string();
                self.config = cfg;
                self.state.city = actual.clone();
                self.state.city_input = actual;
                self.baseline.city = self.state.city.clone();
                let service_generation = Self::weather_service()
                    .map(|svc| svc.location_changed())
                    .unwrap_or(0);
                let accepted = self.state.weather_lookup.on_place_saved(generation, place, service_generation);
                log(&format!(
                    "city: 已提交 {}（weather service gen={service_generation}, accepted={accepted}）",
                    place.label
                ));
                // 共享快照已同步清空，重建预览让天气卡也立刻回到等待新地点数据，不贴旧城。
                self.rebuild_preview();
            }
            Err(e) => {
                log(&format!("city: 保存城市失败 {e}"));
                let _ = self.state.weather_lookup.on_save_failed(generation, &e);
            }
        }
        let _ = self.paint();
    }

    /// 自动检测：同一状态机显示进度，一次清空城市/两坐标/旧代码，保存成功才切换服务。
    fn city_auto(&mut self) {
        if self.state.weather_lookup.is_searching() {
            return;
        }
        if self.edit.is_some() {
            self.close_edit(true);
        }
        let generation = self.state.weather_lookup.begin_auto();
        let _ = self.paint();
        let mut cfg = Config::load();
        minicard_core::weather::apply_auto_to_config(&mut cfg);
        match cfg.save() {
            Ok(()) => {
                self.config = cfg;
                self.state.city = "自动检测".into();
                self.state.city_input = "自动检测".into();
                self.baseline.city = self.state.city.clone();
                let service_generation = Self::weather_service()
                    .map(|svc| svc.location_changed())
                    .unwrap_or(0);
                let accepted = self.state.weather_lookup.on_auto_saved(generation, service_generation);
                log(&format!("city: 自动检测已提交（service gen={service_generation}, accepted={accepted}）"));
                self.rebuild_preview();
            }
            Err(e) => {
                log(&format!("city: 自动检测保存失败 {e}"));
                let _ = self.state.weather_lookup.on_auto_save_failed(generation, &e);
            }
        }
        let _ = self.paint();
    }

    /// UI 线程处理搜索 worker 的候选回包：代次对不上的直接丢弃，不提交/不刷新。
    fn handle_weather_ui_messages(&mut self) -> bool {
        let messages: Vec<WeatherUiMsg> = match WEATHER_UI_MSGS.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return false,
        };
        let mut any = false;
        for msg in messages {
            any = true;
            match msg {
                WeatherUiMsg::SearchDone { generation, query, outcome } => {
                    let Some(place) = self.state.weather_lookup.on_search_outcome(generation, &query, outcome) else {
                        continue;
                    };
                    // 同步函数里完成保存 + 地点失效/新抓取调度；不在这里阻塞网络。
                    self.commit_weather_place(generation, &place);
                }
            }
        }
        any
    }

    /// 处理天气服务的发布/失败事件：只接受当前 Fetching 期望地点/代次，更新可见状态；
    /// 成功时立刻把新地点快照同步进主界面预览，摘要/天气卡同一拍切到真实新数据。
    fn handle_weather_service_events(&mut self) -> bool {
        let Some(svc) = Self::weather_service() else {
            return false;
        };
        let events = svc.drain_events();
        if events.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut got_snapshot = false;
        for ev in events {
            let outcome = match &ev.outcome {
                Ok(snap) if ev.location.matches_snapshot(snap) => Ok(()),
                Ok(_) => Err("天气快照地点与当前选择不一致".to_string()),
                Err(e) => Err(e.clone()),
            };
            if self.state.weather_lookup.on_fetch_event(ev.generation, &ev.location, outcome) {
                changed = true;
            }
            if ev.outcome.is_ok() {
                got_snapshot = true;
            }
        }
        if got_snapshot {
            let snap = Self::snapshot();
            let weather = Self::weather_snap();
            let music = crate::media::music_state();
            self.preview.tick(&snap, weather.as_ref(), music.as_ref());
            changed = true;
        }
        if changed {
            let _ = self.paint();
        }
        changed
    }

    fn handle_weather_events(&mut self) {
        if self.handle_weather_ui_messages() {
            let _ = self.paint();
        }
        let _ = self.handle_weather_service_events();
    }
    fn record_hotkey(&mut self, vk: u32) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
        };
        let state = |vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| unsafe {
            (GetKeyState(vk.0 as i32) as u16 & 0x8000) != 0
        };
        let ctrl = state(VK_CONTROL);
        let alt = state(VK_MENU);
        let shift = state(VK_SHIFT);
        let key = match vk {
            0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(|c| c.to_string()),
            0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
            _ => None,
        };
        let Some(key) = key else { return };
        let mut combo = Vec::new();
        if ctrl {
            combo.push("Ctrl".to_string());
        }
        if alt {
            combo.push("Alt".to_string());
        }
        if shift {
            combo.push("Shift".to_string());
        }
        combo.push(key);
        let combo = combo.join("+");
        // 注册成功才算数：失败时保持录制前状态（旧键仍有效），并留在录制里等换个组合 / ESC。
        let ok = match crate::hotkey_set(combo.clone()) {
            Ok(()) => {
                log(&format!("hotkey: {combo}"));
                true
            }
            Err(e) => {
                log(&format!("hotkey ERR {e}（保持录制，ESC 取消）"));
                hotkey_error_dialog(&e);
                false
            }
        };
        if ok {
            self.state.hotkey = true;
            self.state.hotkey_recording = false;
            self.baseline.hotkey = true;
        }
        let _ = self.paint();
    }

    fn save_state(&mut self) {
        // 页面/悬停/滚动等 UI 字段不落盘；没有真正变更时连 Config::load 都不做。
        if !self.state.persisted_diff(&self.baseline) {
            return;
        }
        let mut cfg = Config::load();
        self.state.apply_diff_to_config(&self.baseline, &mut cfg);
        let dock_changed = self.state.dock_enabled != self.baseline.dock_enabled
            || self.state.dock_pin != self.baseline.dock_pin
            || self.state.dock_hide_icons != self.baseline.dock_hide_icons
            || self.state.dock_notify != self.baseline.dock_notify
            || self.state.dock_sys_audio != self.baseline.dock_sys_audio
            || self.state.dock_sys_network != self.baseline.dock_sys_network
            || self.state.dock_sys_battery != self.baseline.dock_sys_battery
            || self.state.dock_size != self.baseline.dock_size
            || self.state.dock_mag != self.baseline.dock_mag;
        let card_changed = self.state.show_on_desk != self.baseline.show_on_desk
            || self.state.pin != self.baseline.pin
            || self.state.x != self.baseline.x
            || self.state.y != self.baseline.y
            || self.state.rate_secs != self.baseline.rate_secs
            || self.state.gap != self.baseline.gap;
        // 外观（强调色/玻璃/模糊/主题/层级/通知）**不再重启绘制进程**：
        // `minicard-bin --live` 已按 config mtime 热载这些设置（白纱/模糊还带逐帧补间）。
        // 旧逻辑在松手时 stop + ensure 整个进程，桌面卡片会整体消失再出现（2026-12-06 反馈）。
        match cfg.save() {
            Ok(()) => {
                self.config = cfg;
                self.rebuild_preview();
                self.baseline = self.state.clone();
                if dock_changed {
                    crate::sync_dock(&self.config);
                }
                if card_changed {
                    crate::sync_cards(&self.config);
                }
            }
            Err(e) => log(&format!("save_state ERR {e}")),
        }
    }

    /// 稳态用：拖动/移动时 250ms 最多写一次（否则每个 WM_MOVE 都在做磁盘 IO）
    fn save_bounds(&mut self) {
        if self.last_bounds_save.elapsed().as_millis() < 250 {
            return;
        }
        self.save_bounds_now();
    }

    /// 立刻写（关机 / 退出）：**绕过 250ms 节流**。
    ///
    /// 关机钩子里必须拿到「此刻」的几何：走节流版会被上一拍挡掉，
    /// 用户看到的就是「上次来关机的窗口位置」。
    fn save_bounds_now(&mut self) {
        self.last_bounds_save = Instant::now();
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return;
            }
            let maxed = IsZoomed(hwnd).as_bool();
            let mut cfg = Config::load();
            cfg.main_maxed = maxed;
            if !maxed {
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let s = self.dpi / 96.0;
                cfg.main_window = [
                    (wr.left as f32 / s).round(),
                    (wr.top as f32 / s).round(),
                    ((wr.right - wr.left) as f32 / s).round(),
                    ((wr.bottom - wr.top) as f32 / s).round(),
                ];
            }
            let _ = cfg.save();
        }
    }

    /// 打开原生 EDIT：只消费 `mainui` 的 [`EditSpec`]（当前页显示偏移、切页位移、
    /// 窗口宽高、DPI 全部已计入）。外观/内边距/字体基线也来自同一 `EditStyle`。
    fn open_edit(&mut self, target: EditTarget, initial: &str) {
        if self.edit.is_some() {
            return;
        }
        let Some(spec) = self.edit_spec_for(target) else {
            return;
        };
        if !spec.visible {
            return;
        }
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        self.field_text = initial.to_string();
        unsafe {
            let hinst: HINSTANCE = match GetModuleHandleW(None) {
                Ok(h) => h.into(),
                Err(_) => return,
            };
            let (cx, cy, w, h) = edit::popup_rect_px(spec.shown_rect, self.dpi);
            let mut tl = POINT { x: cx, y: cy };
            let _ = ClientToScreen(hwnd, &mut tl);
            let (x, y) = (tl.x + 1, tl.y + 1);
            let popup = match CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("MiniCardNativeMainEdit"),
                w!(""),
                WS_POPUP,
                x,
                y,
                w,
                h,
                Some(hwnd),
                None,
                Some(hinst),
                None,
            ) {
                Ok(p) => p,
                Err(e) => {
                    log(&format!("EDIT popup ERR {e:?}"));
                    return;
                }
            };
            let align_style = if spec.style.align_right { ES_RIGHT } else { ES_LEFT };
            let edit = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
                    | WINDOW_STYLE(align_style as u32),
                0,
                0,
                w,
                h,
                Some(popup),
                None,
                Some(hinst),
                None,
            ) {
                Ok(e) => e,
                Err(e) => {
                    log(&format!("EDIT child ERR {e:?}"));
                    let _ = DestroyWindow(popup);
                    return;
                }
            };
            let font = CreateFontW(
                edit_font_height_px(&spec.style, self.dpi),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                w!("Microsoft YaHei"),
            );
            let brush = CreateSolidBrush(colorref(spec.style.background));
            let line_h_px = edit_line_height_px(font, &spec.style, self.dpi);
            let (ex, ey, ew, eh) = edit::edit_text_rect_px(w, h, line_h_px);
            // 子窗只占真实文本行盒并在宿主内垂直居中：GDI 单行 EDIT 不会自行居中，
            // 铺满宿主会让选区/光标/IME 内容整体上飘（96 DPI 实测上偏 4px）。
            let _ = SetWindowPos(
                edit,
                None,
                ex,
                ey,
                ew,
                eh,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = SendMessageW(
                edit,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            if !initial.is_empty() {
                let wide: Vec<u16> = initial.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = SetWindowTextW(edit, PCWSTR(wide.as_ptr()));
            }
            let _ = SendMessageW(
                edit,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(edit_margin_lparam(&spec.style, self.dpi) as isize)),
            );
            let _ = SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let _ = SetWindowLongPtrW(popup, GWLP_USERDATA, self as *mut NativeMain as isize);
            let _ = SetWindowSubclass(
                edit,
                Some(edit_subclass),
                1,
                self as *mut NativeMain as usize,
            );
            let _ = SetWindowRgn(
                popup,
                Some(CreateRoundRectRgn(
                    0,
                    0,
                    w + 1,
                    h + 1,
                    edit_region_diameter(&spec.style, self.dpi),
                    edit_region_diameter(&spec.style, self.dpi),
                )),
                true,
            );
            self.edit = Some(EditCtx {
                popup,
                edit,
                font,
                brush,
                target,
                style: spec.style,
                dpi: self.dpi,
                line_h_px,
            });
            self.state.edit_target = Some(target);
            let _ = ShowWindow(popup, SW_SHOW);
            let _ = SetForegroundWindow(popup);
            let _ = SetFocus(Some(edit));
            Self::position_ime(edit);
            let ime = ImmGetContext(edit);
            let ime_open = ImmGetOpenStatus(ime).as_bool();
            let _ = ImmReleaseContext(edit, ime);
            log(&format!(
                "EDIT open target={target:?} popup={popup:?} edit={edit:?} rect=({x},{y},{w},{h}) ime_open={ime_open}"
            ));
        }
        let _ = self.paint();
    }

    /// IME 组合窗/候选窗贴住编辑框里的光标（增补 18）。
    ///
    /// Win11 微软拼音主路径是 TSF，但真 EDIT 控件仍会读 IMM 兼容位置；只用默认位置时
    /// 候选框会飘到屏幕/窗口左上角。坐标都是 edit 客户区物理像素（与 GetCaretPos 同口径）。
    fn position_ime(edit: HWND) {
        unsafe {
            let mut pt = POINT::default();
            if GetCaretPos(&mut pt).is_err() {
                pt = POINT { x: 2, y: 2 };
            }
            let dpi = GetDpiForWindow(edit).max(96) as f32;
            let line_h = (15.0 * dpi / 96.0).round() as i32;
            let ime = ImmGetContext(edit);
            if !ime.is_invalid() {
                let comp = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: pt,
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(ime, &comp);
                let cand = CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_CANDIDATEPOS,
                    ptCurrentPos: POINT {
                        x: pt.x,
                        y: pt.y + line_h,
                    },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCandidateWindow(ime, &cand);
                let _ = ImmReleaseContext(edit, ime);
            }
        }
    }

    fn close_edit(&mut self, commit: bool) {
        let Some(e) = self.edit.take() else { return };
        self.state.edit_target = None;
        let edit_alive = unsafe { IsWindow(Some(e.edit)).as_bool() };
        if edit_alive {
            let n = unsafe { GetWindowTextLengthW(e.edit) };
            let mut buf = vec![0u16; n as usize + 1];
            unsafe {
                let _ = GetWindowTextW(e.edit, &mut buf);
            }
            let text = String::from_utf16_lossy(&buf[..n as usize]);
            if e.target == EditTarget::City {
                // 草稿只活在输入状态里：失焦/提交保留草稿，绝不直接改有效城市或触发刷新。
                if commit {
                    self.state.city_input = text;
                } else {
                    self.cancel_city_draft();
                }
            } else if commit && self.state.selected_controls_enabled() {
                match e.target {
                    EditTarget::DeskX => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.x = v;
                        }
                    }
                    EditTarget::DeskY => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.y = v;
                        }
                    }
                    EditTarget::DeskGap => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.gap = v.clamp(0, 100);
                        }
                    }
                    EditTarget::City => {}
                }
                self.save_state();
            }
        }
        unsafe {
            if IsWindow(Some(e.popup)).as_bool() {
                let _ = DestroyWindow(e.popup);
            }
            let _ = DeleteObject(e.font.into());
            let _ = DeleteObject(e.brush.into());
        }
        let _ = self.paint();
    }

    /// 每帧/移动/改宽/DPI 改变时按最新 [`EditSpec`] 同步原生浮窗。样式（14/20、
    /// 左右内边距、浅灰底、圆角、右对齐）与静态框同源；滚出正文视口则提交关闭。
    fn reposition_edit(&mut self) {
        let Some((target, style, dpi)) = self
            .edit
            .as_ref()
            .map(|e| (e.target, e.style, e.dpi))
        else {
            return;
        };
        let Some(spec) = self.edit_spec_for(target) else {
            self.close_edit(true);
            return;
        };
        if !spec.visible {
            self.close_edit(true);
            return;
        }
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return;
            }
            let need_restyle = dpi != self.dpi || style != spec.style;
            if need_restyle {
                if let Some(e) = self.edit.as_mut() {
                    let new_font = CreateFontW(
                        edit_font_height_px(&spec.style, self.dpi),
                        0,
                        0,
                        0,
                        FW_NORMAL.0 as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        CLEARTYPE_QUALITY,
                        DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                        w!("Microsoft YaHei"),
                    );
                    let new_brush = CreateSolidBrush(colorref(spec.style.background));
                    if !new_font.0.is_null() {
                        let _ = SendMessageW(
                            e.edit,
                            WM_SETFONT,
                            Some(WPARAM(new_font.0 as usize)),
                            Some(LPARAM(1)),
                        );
                        let _ = DeleteObject(e.font.into());
                        e.font = new_font;
                    }
                    if !new_brush.0.is_null() {
                        let _ = DeleteObject(e.brush.into());
                        e.brush = new_brush;
                    }
                    let _ = SendMessageW(
                        e.edit,
                        EM_SETMARGINS,
                        Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                        Some(LPARAM(edit_margin_lparam(&spec.style, self.dpi) as isize)),
                    );
                    e.line_h_px = edit_line_height_px(e.font, &spec.style, self.dpi);
                    e.style = spec.style;
                    e.dpi = self.dpi;
                }
            }
            let (cx, cy, w, h) = edit::popup_rect_px(spec.shown_rect, self.dpi);
            let mut tl = POINT { x: cx, y: cy };
            let _ = ClientToScreen(hwnd, &mut tl);
            if let Some(e) = self.edit.as_mut() {
                let _ = SetWindowPos(
                    e.popup,
                    None,
                    tl.x + 1,
                    tl.y + 1,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let (ex, ey, ew, eh) = edit::edit_text_rect_px(w, h, e.line_h_px);
                let _ = SetWindowPos(
                    e.edit,
                    None,
                    ex,
                    ey,
                    ew,
                    eh,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let dia = edit_region_diameter(&e.style, e.dpi);
                let _ = SetWindowRgn(
                    e.popup,
                    Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, dia, dia)),
                    true,
                );
                // 主窗移动/DPI 改变后编辑框跟着挪：浮动 popup 是独立顶层窗，必须重投 IME 位置。
                Self::position_ime(e.edit);
            }
        }
    }

    fn drag_for(&self, id: u32, x: f32) -> Option<Drag> {
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let dock_controls = dock::controls(&l);
        let (kind, tx, tw) = match id {
            desk::ID_X | desk::ID_Y | desk::ID_GAP => {
                let row = match id {
                    desk::ID_X => 0,
                    desk::ID_Y => 1,
                    _ => 2,
                };
                let track = desk::position_slider_track(&l, row)?;
                if x < track.x {
                    return None; // 数字输入框及其前置净距：交给原生 EDIT
                }
                let kind = match id {
                    desk::ID_X => DragKind::DeskX,
                    desk::ID_Y => DragKind::DeskY,
                    _ => DragKind::Gap,
                };
                (kind, track.x, track.w)
            }
            appearance::ID_THICKNESS => {
                let track = appearance::controls(&l).thickness;
                (DragKind::Thickness, track.x, track.w)
            }
            appearance::ID_BLUR => {
                let track = appearance::controls(&l).blur;
                (DragKind::Blur, track.x, track.w)
            }
            dock::ID_SIZE => {
                let s = dock_controls.size_slider;
                if x < s.hit.x || x > s.hit.right() {
                    return None;
                }
                (DragKind::DockSize, s.track.x, s.track.w)
            }
            dock::ID_MAG => {
                let s = dock_controls.mag_slider;
                if x < s.hit.x || x > s.hit.right() {
                    return None;
                }
                (DragKind::DockMag, s.track.x, s.track.w)
            }
            _ => return None,
        };
        Some(Drag {
            kind,
            track_x: tx,
            track_w: tw.max(1.0),
        })
    }

    fn begin_drag(&mut self, id: u32, x: f32) -> bool {
        let Some(d) = self.drag_for(id, x) else {
            return false;
        };
        self.drag = Some(d);
        self.apply_drag(x);
        true
    }

    fn apply_drag(&mut self, x: f32) {
        let Some(d) = self.drag else { return };
        let t = ((x - d.track_x) / d.track_w).clamp(0.0, 1.0);
        let old_glass = (self.state.glass_thickness, self.state.glass_blur);
        match d.kind {
            DragKind::DeskX => self.state.x = (t * 1920.0).round() as i32,
            DragKind::DeskY => self.state.y = (t * 1080.0).round() as i32,
            DragKind::Gap => self.state.gap = (t * 40.0).round() as i32,
            DragKind::Thickness => self.state.glass_thickness = (t * 100.0).round() as u32,
            DragKind::Blur => self.state.glass_blur = (t * 100.0).round() as u32,
            DragKind::DockSize => {
                let vals = [32u32, 40, 48, 56];
                self.state.dock_size = vals[((t * 3.0).round() as usize).min(3)];
            }
            DragKind::DockMag => self.state.dock_mag = (t * 100.0).round() as u32,
        }
        // 白纱/模糊：拖动过程中就流式写盘，绘制进程热载 + 补间实时跟手。
        if matches!(d.kind, DragKind::Thickness | DragKind::Blur)
            && (self.state.glass_thickness, self.state.glass_blur) != old_glass
        {
            self.stream_glass_live();
        }
        let _ = self.paint();
    }

    /// 把当前白纱厚度 / 模糊强度写回 config（节流 ~25Hz）。
    ///
    /// 只写这两个字段，不碰页面状态；绘制进程（`minicard-bin --live`）看到 mtime
    /// 变化会把调色板和合成器 σ 逐帧补间到目标值 —— 松手不再重启进程，卡片不闪。
    fn stream_glass_live(&mut self) {
        const STREAM_MS: u128 = 40;
        let now = Instant::now();
        if self
            .last_glass_save
            .is_some_and(|t| now.duration_since(t).as_millis() < STREAM_MS)
        {
            return;
        }
        self.last_glass_save = Some(now);
        let mut cfg = Config::load();
        let want = (
            self.state.glass_thickness.min(255) as u8,
            self.state.glass_blur.min(100) as u8,
        );
        if (cfg.settings.glass_alpha, cfg.settings.glass_blur) == want {
            return;
        }
        cfg.settings.glass_alpha = want.0;
        cfg.settings.glass_blur = want.1;
        match cfg.save() {
            Ok(()) => self.config = cfg,
            Err(e) => log(&format!("stream glass ERR {e}")),
        }
    }

    fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            self.last_glass_save = None;
            self.save_state();
            let _ = self.paint();
        }
    }

    fn handle_hit(&mut self, id: u32) {
        match id {
            x if (app_dialog::ID_APP_BTN_BASE..app_dialog::ID_APP_BTN_BASE + 100_000).contains(&x) => {
                self.add_installed_app_at((x - app_dialog::ID_APP_BTN_BASE) as usize);
                return;
            }
            app_dialog::ID_APP_BACKDROP | app_dialog::ID_APP_CLOSE => {
                self.close_app_dialog();
                return;
            }
            app_dialog::ID_APP_DIALOG => return,
            app_dialog::ID_APP_RETRY => {
                self.retry_app_dialog();
                return;
            }
            x if (desk::ID_NAV0..desk::ID_NAV0 + NAV_ITEMS.len() as u32).contains(&x) => {
                // 页序唯一来源是 mainui 的 NAV_ITEMS：删中间页后这里不会再错位。
                if let Some(page) = Page::from_nav_index((x - desk::ID_NAV0) as usize) {
                    self.go_page(page);
                    if page == Page::Settings {
                        self.clamp_settings_scroll();
                    }
                }
            }
            desk::ID_TB_MIN => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            desk::ID_TB_MAX => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = ShowWindow(
                    hwnd,
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            },
            desk::ID_TB_CLOSE => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            // 胶囊序 = PreviewData::desk_chips()（九种受管卡全量 + 可能的通知卡尾巴，
            // 共至多 10 颗）：亮、灰、模板都只改变选中，不打开任何模态、不写配置。
            x if (desk::ID_CHIP0..desk::ID_CHIP0 + 10).contains(&x) => {
                let idx = (x - desk::ID_CHIP0) as usize;
                let chips = self.preview.desk_chips();
                if let Some(pos) = chips.get(idx).and_then(|c| c.select_pos) {
                    self.select_card(pos);
                }
                return;
            }
            desk::ID_SHOW => {
                self.toggle_visibility();
                return;
            }
            desk::ID_PIN => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                self.state.pin = !self.state.pin;
            }
            desk::ID_CARD | desk::ID_LOCATE => {
                if let Some(card) = self.preview.selected_card().filter(|c| c.enabled()) {
                    let id = card.view.id.clone();
                    let ok = crate::card_locate(id);
                    log(&format!("locate {ok}"));
                }
                return;
            }
            desk::ID_X => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.x.to_string();
                self.open_edit(EditTarget::DeskX, &initial);
                return;
            }
            desk::ID_Y => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.y.to_string();
                self.open_edit(EditTarget::DeskY, &initial);
                return;
            }
            desk::ID_GAP => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.gap.to_string();
                self.open_edit(EditTarget::DeskGap, &initial);
                return;
            }
            x if (desk::ID_RATE0..desk::ID_RATE0 + desk::RATE_SECS.len() as u32).contains(&x) => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                self.state.rate_secs = desk::RATE_SECS[(x - desk::ID_RATE0) as usize];
            }
            dock::ID_DOCK_ADD => {
                // 固定页头入口：打开后台扫描的本机开始菜单桌面应用列表；绝不打开路径 EDIT。
                self.open_app_dialog();
                return;
            }
            x if (dock::ID_ICON0..dock::ID_ICON0 + dock::MAX_ICONS).contains(&x) => {
                self.launch_dock((x - dock::ID_ICON0) as usize);
                return;
            }
            dock::ID_ENABLE => self.state.dock_enabled = !self.state.dock_enabled,
            dock::ID_PIN => self.state.dock_pin = !self.state.dock_pin,
            dock::ID_HIDE_ICONS => {
                self.state.dock_hide_icons = !self.state.dock_hide_icons;
                let _ = crate::dock::set_desktop_icons(self.state.dock_hide_icons);
            }
            dock::ID_NOTIFY => self.state.dock_notify = !self.state.dock_notify,
            dock::ID_SYS_AUDIO => self.state.dock_sys_audio = !self.state.dock_sys_audio,
            dock::ID_SYS_NETWORK => self.state.dock_sys_network = !self.state.dock_sys_network,
            dock::ID_SYS_BATTERY => self.state.dock_sys_battery = !self.state.dock_sys_battery,
            appearance::ID_THEME_LIGHT => self.state.theme_dark = false,
            appearance::ID_THEME_DARK => self.state.theme_dark = true,
            appearance::ID_TEXT_LIGHT => self.state.text_light = true,
            appearance::ID_TEXT_DARK => self.state.text_light = false,
            x if (appearance::ID_SW0..=appearance::ID_SW0 + 8).contains(&x) => {
                self.state.accent = appearance::swatch(x - appearance::ID_SW0);
            }
            appearance::ID_RESET_ACCENT => self.state.accent = [241, 151, 194],
            appearance::ID_RESET_GLASS => {
                self.state.glass_thickness = 45;
                self.state.glass_blur = 5;
            }
            settings::ID_AUTOSTART => {
                self.state.autostart = !self.state.autostart;
                if let Err(e) = crate::autostart_set(self.state.autostart) {
                    log(&format!("autostart ERR {e}"));
                }
            }
            settings::ID_CLOSE_TRAY => self.state.close_to_tray = true,
            settings::ID_CLOSE_QUIT => self.state.close_to_tray = false,
            settings::ID_Z_DESKTOP => self.set_z_order(0),
            settings::ID_Z_NORMAL => self.set_z_order(1),
            settings::ID_Z_TOP => self.set_z_order(2),
            settings::ID_NOTIFY => self.state.notify = !self.state.notify,
            settings::ID_NOTIFY_BODY => self.state.notify_body = !self.state.notify_body,
            x if (settings::ID_PERAPP1..=settings::ID_PERAPP3).contains(&x) => {
                self.state.notify_per_app = x - settings::ID_PERAPP1 + 1;
            }
            settings::ID_HOTKEY => {
                let want = !self.state.hotkey;
                // 注册/注销失败（占用等）就回弹：状态不改，config 也没落盘。
                match crate::hotkey_enable(want) {
                    Ok(()) => self.state.hotkey = want,
                    Err(e) => {
                        log(&format!("hotkey switch ERR {e}"));
                        hotkey_error_dialog(&e);
                    }
                }
            }
            settings::ID_CITY_INPUT => {
                let initial = self.state.city_input.clone();
                self.open_edit(EditTarget::City, &initial);
                return;
            }
            settings::ID_CITY_SEARCH => {
                self.city_search();
                return;
            }
            settings::ID_CITY_AUTO => {
                self.city_auto();
                return;
            }
            settings::ID_HOTKEY_RESET => {
                // 不预置开关位置：录制成功才置开，失败/ESC 保持原状态。
                self.state.hotkey_recording = true;
                unsafe {
                    let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                    let _ = SetFocus(Some(hwnd));
                }
                log("hotkey: 等待组合键");
            }
            settings::ID_UPDATE_AUTO => self.state.update_auto = !self.state.update_auto,
            settings::ID_UPDATE_CHECK => {
                begin_update_check();
                return;
            }
            settings::ID_UPDATE_INSTALL => {
                begin_update_install();
                return;
            }
            _ => return,
        }
        self.save_state();
        let _ = self.paint();
    }
}

/// FFI 边界守卫：所有 `extern "system"` 回调都把 panic 拦在函数体内（增补 16）。
unsafe extern "system" fn edit_popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        edit_popup_wndproc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("EDIT 浮窗 WndProc panic 已拦截（msg=0x{msg:04x}）"));
            LRESULT(0)
        }
    }
}

unsafe fn edit_popup_wndproc_inner(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    crate::ffi_test::hit("native.edit_popup");
    let p = ptr(hwnd);
    if !p.is_null() {
        if msg == WM_LBUTTONDOWN {
            // 子 EDIT 只占居中的文本行盒；点在上下留白/圆角底上仍把焦点交还输入框。
            if let Some(e) = (*p).edit.as_ref() {
                let _ = SetFocus(Some(e.edit));
                return LRESULT(0);
            }
        } else if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORSTATIC {
            if let Some(e) = (*p).edit.as_ref() {
                let hdc = HDC(wp.0 as *mut core::ffi::c_void);
                SetTextColor(hdc, colorref(e.style.text));
                SetBkColor(hdc, colorref(e.style.background));
                return LRESULT(e.brush.0 as isize);
            }
        } else if msg == WM_ERASEBKGND {
            if let Some(e) = (*p).edit.as_ref() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let hdc = HDC(wp.0 as *mut core::ffi::c_void);
                let _ = FillRect(hdc, &rc, e.brush);
                return LRESULT(1);
            }
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        edit_subclass_inner(hwnd, msg, wp, lp, id, data)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("EDIT 子类化回调 panic 已拦截（msg=0x{msg:04x}）"));
            LRESULT(0)
        }
    }
}

unsafe fn edit_subclass_inner(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    crate::ffi_test::hit("native.edit_subclass");
    if msg == WM_KEYDOWN {
        let vk = wp.0 as u32;
        if vk == VK_ESCAPE.0 as u32 || vk == VK_RETURN.0 as u32 {
            if let Ok(parent) = GetParent(hwnd) {
                if let Ok(main) = GetParent(parent) {
                    // 0=取消（恢复实际城市/放弃草稿），1=失焦式提交（只保留草稿），
                    // 2=Enter 提交并按目标触发（城市输入即发起同一个搜索）。
                    let commit = if vk == VK_ESCAPE.0 as u32 { 0 } else { 2 };
                    let _ = PostMessageW(Some(main), WM_APP_CLOSE_EDIT, WPARAM(0), LPARAM(commit));
                }
            }
            return LRESULT(0);
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// 主界面 WndProc 的 FFI 守卫：catch_unwind 必须在 WndProc 内层，DispatchMessage 外层包不住。
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wndproc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("主窗 WndProc panic 已拦截（msg=0x{msg:04x}）"));
            match msg {
                WM_NCCALCSIZE | WM_NCHITTEST | WM_PAINT | WM_ERASEBKGND | WM_SIZE | WM_TIMER
                | WM_CLOSE | WM_DESTROY => LRESULT(0),
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
}

unsafe fn wndproc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::ffi_test::hit("native.wndproc");
    let p = ptr(hwnd);
    match msg {
        WM_NCCALCSIZE => {
            if wp.0 != 0 {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_NCHITTEST => {
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let edge = (4.0 * dpi / 96.0).round() as i32;
            if pt.x < wr.left + edge {
                return LRESULT(HTLEFT as isize);
            }
            if pt.x >= wr.right - edge {
                return LRESULT(HTRIGHT as isize);
            }
            if pt.y < wr.top + edge {
                return LRESULT(HTTOP as isize);
            }
            if pt.y >= wr.bottom - edge {
                return LRESULT(HTBOTTOM as isize);
            }
            let top = wr.top + (TOP_H * dpi / 96.0).round() as i32;
            if pt.y < top && pt.x < wr.right - (144.0 * dpi / 96.0).round() as i32 {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            // 四页当前按 992×670 设计；低于这个尺寸不重排，直接不给缩，
            // 免得把右侧开关/滑杆裁到窗外。860×600 的紧凑档留给 S1。
            mmi.ptMinTrackSize.x = (992.0 * dpi / 96.0).round() as i32;
            mmi.ptMinTrackSize.y = (670.0 * dpi / 96.0).round() as i32;
            LRESULT(0)
        }
        WM_PAINT => {
            if !p.is_null() {
                let _ = (*p).paint();
            }
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if !p.is_null() && !IsIconic(hwnd).as_bool() {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let (w, h) = (
                    (cr.right - cr.left).max(1) as u32,
                    (cr.bottom - cr.top).max(1) as u32,
                );
                let nm = &mut *p;
                // 最大化：直角（和已删除的旧 WebView 版 CSS 一致）；还原回 18。
                let _ = nm
                    .gfx
                    .set_radius(if IsZoomed(hwnd).as_bool() { 0.0 } else { WIN_RADIUS });
                if nm.gfx.resize(w, h, dpi).is_ok() {
                    nm.dpi = dpi;
                    nm.clamp_settings_scroll();
                    let _ = nm.paint();
                    nm.reposition_edit();
                }
                nm.save_bounds();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if !p.is_null() {
                if wp.0 == PAGE_TIMER {
                    let _ = (*p).paint();
                    // 滚动/切页补间每帧同步原生浮窗：不分离、不漂移；滚出视口即提交关闭。
                    (*p).reposition_edit();
                } else if wp.0 == SCROLL_TIMER {
                    // 滚轮停下 850ms：补一帧让滚动条开始淡出（之后由动画 timer 接管）。
                    let _ = KillTimer(Some(hwnd), SCROLL_TIMER);
                    let _ = (*p).paint();
                } else if wp.0 == 2 {
                    (*p).data_tick(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            if !p.is_null() {
                (*p).save_bounds();
            }
            LRESULT(0)
        }
        WM_MOVE => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.reposition_edit();
                if !IsIconic(hwnd).as_bool() {
                    nm.save_bounds();
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !p.is_null() {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let nm = &mut *p;
                let _ = nm.gfx.resize(
                    (cr.right - cr.left).max(1) as u32,
                    (cr.bottom - cr.top).max(1) as u32,
                    dpi,
                );
                nm.dpi = dpi;
                nm.reposition_edit();
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if !p.is_null() && (wp.0 & 0xffff) == WA_INACTIVE as usize {
                let nm = &mut *p;
                let own = nm.edit.as_ref().map(|e| (e.popup, e.edit));
                if let Some((popup, edit)) = own {
                    let next = HWND(lp.0 as *mut core::ffi::c_void);
                    if should_close_edit_on_deactivate(next, popup, edit) {
                        nm.close_edit(true);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            if !p.is_null() {
                let nm = &mut *p;
                if nm.edit.is_some() {
                    nm.close_edit(true);
                }
                let dpi = nm.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                nm.pressed = nm.hit_at(x, y);
                nm.state.pressed = nm.pressed;
                if nm.pressed.is_some() {
                    // 抓住鼠标：拖到窗外松手也能收到 WM_LBUTTONUP，按下滑杆/按钮不会「卡住」。
                    let _ = SetCapture(hwnd);
                }
                if let Some(id) = nm.pressed {
                    if !nm.begin_drag(id, x) {
                        nm.handle_hit(id);
                    }
                }
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.pressed = None;
                nm.state.pressed = None;
                let _ = ReleaseCapture();
                nm.end_drag();
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !p.is_null() {
                let nm = &mut *p;
                if nm.pressed.is_some() || nm.drag.is_some() {
                    nm.pressed = None;
                    nm.state.pressed = None;
                    nm.end_drag();
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if !p.is_null() {
                let nm = &mut *p;
                let delta = ((wp.0 >> 16) as i16) as f32;
                // 应用选择弹层自己持有滚动状态：滚轮只滚它的列表，底页不滚/不换 hover。
                if nm.app_dialog.open {
                    let l = Layout::new(nm.gfx.w, nm.gfx.h);
                    let count = nm.app_dialog.items.len();
                    nm.app_dialog.scroll = app_dialog::scroll_by_wheel(nm.app_dialog.scroll, delta, count, &l);
                    nm.pressed = None;
                    nm.state.pressed = None;
                    nm.sync_app_dialog_view();
                    let _ = nm.paint();
                    return LRESULT(0);
                }
                if nm.state.page == Page::Settings {
                    let max = settings_scroll_max(nm.gfx.w, nm.gfx.h);
                    nm.state.settings_scroll =
                        (nm.state.settings_scroll - delta / 120.0 * 40.0).clamp(0.0, max);
                    nm.last_scroll = Some(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), SCROLL_TIMER, 850, None);
                    }
                    let _ = nm.paint();
                } else if nm.state.page == Page::Dock {
                    let spec = dock::scroll_spec(&Layout::new(nm.gfx.w, nm.gfx.h));
                    nm.state.dock_scroll = spec.clamp(nm.state.dock_scroll - delta / 120.0 * 40.0);
                    nm.last_scroll = Some(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), SCROLL_TIMER, 850, None);
                    }
                    let _ = nm.paint();
                } else if nm.state.page == Page::Desk && !nm.preview.desk_cards().is_empty() {
                    // 卡堆：在左边舞台上上下滚 = 前一张 / 后一张，整条轨道 460ms 滑过去。
                    nm.deck_wheel(delta);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !p.is_null() {
                let nm = &mut *p;
                if !nm.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    nm.tracking_mouse = true;
                }
                let dpi = nm.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                nm.mouse = (x, y);
                let strip = nm.is_scroll_strip(x, y);
                if strip != nm.scroll_strip_hot {
                    nm.scroll_strip_hot = strip;
                    let _ = nm.paint();
                }
                if nm.drag.is_some() {
                    nm.apply_drag(x);
                    return LRESULT(0);
                }
                let id = nm.hit_at(x, y);
                if id != nm.hover {
                    nm.hover = id;
                    nm.state.hover = id;
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.tracking_mouse = false;
                if nm.hover.is_some() {
                    nm.hover = None;
                    nm.state.hover = None;
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if !p.is_null() {
                let nm = &*p;
                let id = nm.hover;
                let hand = id.is_some_and(|v| {
                    (desk::ID_NAV0..desk::ID_NAV0 + NAV_ITEMS.len() as u32).contains(&v)
                        || (desk::ID_TB_MIN..=desk::ID_TB_CLOSE).contains(&v)
                        || v == dock::ID_ENABLE
                        || v == appearance::ID_THEME_LIGHT
                        || v == appearance::ID_TEXT_LIGHT
                });
                let cursor =
                    if id == Some(settings::ID_CITY_INPUT) {
                        LoadCursorW(None, IDC_IBEAM)
                    } else if hand {
                        LoadCursorW(None, IDC_HAND)
                    } else {
                        LoadCursorW(None, IDC_ARROW)
                    };
                if let Ok(c) = cursor {
                    let _ = SetCursor(Some(c));
                }
            }
            LRESULT(1)
        }
        WM_KEYDOWN => {
            if !p.is_null() {
                let nm = &mut *p;
                // Esc 只关应用选择弹层：不退出主界面、不触碰底页滚动。
                if nm.app_dialog.open && wp.0 as u32 == VK_ESCAPE.0 as u32 {
                    nm.close_app_dialog();
                    return LRESULT(0);
                }
                if nm.state.hotkey_recording {
                    if wp.0 as u32 == VK_ESCAPE.0 as u32 {
                        // ESC 取消录制：状态不变（旧键仍有效），别再吞后续按键。
                        nm.state.hotkey_recording = false;
                        let _ = nm.paint();
                    } else {
                        nm.record_hotkey(wp.0 as u32);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_APP_SHOW => {
            bring_to_front(hwnd);
            if !p.is_null() {
                let _ = (*p).paint();
            }
            LRESULT(0)
        }
        WM_APP_HIDE => {
            if !p.is_null() {
                (*p).close_edit(true);
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_APP_PAGE => {
            if !p.is_null() {
                // 编号空间 = mainui 的 NAV_ITEMS 下标（show_page 发的是 nav_index）；
                // 越界编号忽略，不再把未知编号默认成设置页。
                if let Some(page) = Page::from_nav_index(wp.0 as usize) {
                    (*p).go_page(page);
                    if page == Page::Settings || page == Page::Dock {
                        (*p).clamp_settings_scroll();
                    }
                    let _ = (*p).paint();
                }
            }
            LRESULT(0)
        }
        WM_APP_REFRESH => {
            if !p.is_null() {
                let nm = &mut *p;
                let old = nm.state.page;
                let scroll = nm.state.settings_scroll;
                let dock_scroll = nm.state.dock_scroll;
                let card_pending = nm.state.card_pending;
                let edit_target = nm.state.edit_target;
                let weather_lookup = nm.state.weather_lookup.clone();
                // P0：先把绘制进程投进来的意图（改 settings/window 的那几条）吃掉再读盘。
                // 壳极少收到意图，但通道要完整：不然「绘制进程改了设置」会一直躺在 inbox 里。
                let mut cfg = Config::load();
                match cfg.poll_inbox() {
                    Ok(0) => {}
                    Ok(n) => {
                        log(&format!("inbox：应用 {n} 条意图（来自绘制进程）"));
                        cfg = Config::load(); // 意图已落盘：重读拿真值
                    }
                    Err(e) => log(&format!("inbox 应用失败: {e}")),
                }
                nm.config = cfg.clone();
                nm.state = MainState::from_config(&cfg);
                nm.state.page = old;
                nm.state.settings_scroll = scroll;
                nm.state.dock_scroll = dock_scroll;
                nm.state.card_pending = card_pending;
                nm.state.edit_target = edit_target;
                nm.state.weather_lookup = weather_lookup;
                nm.clamp_settings_scroll();
                nm.rebuild_preview();
                nm.baseline = nm.state.clone();
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_APP_SAVE => {
            if !p.is_null() {
                (*p).save_state();
            }
            LRESULT(0)
        }
        WM_APP_APPS_EVENT => {
            if !p.is_null() {
                (*p).handle_app_events();
            }
            LRESULT(0)
        }
        WM_APP_WEATHER_EVENT => {
            if !p.is_null() {
                (*p).handle_weather_events();
            }
            LRESULT(0)
        }
        WM_APP_UPDATE => {
            if !p.is_null() {
                let u = UPDATE.lock().unwrap().clone().unwrap_or_default();
                let nm = &mut *p;
                nm.state.update_checking = u.checking;
                nm.state.update_checked = u.checked;
                nm.state.update_has_new = u.has_new;
                nm.state.update_can_update = u.can_update;
                nm.state.update_latest = u.latest;
                nm.state.update_error = u.error;
                nm.state.update_progress = u.progress;
                nm.state.update_phase = u.phase;
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_APP_CLOSE_EDIT => {
            if !p.is_null() {
                let nm = &mut *p;
                let target = nm.edit.as_ref().map(|e| e.target);
                let mode = lp.0;
                nm.close_edit(mode != 0);
                // 原生 EDIT 内按 Enter：提交草稿后立刻发起同一个城市查询；失焦只留草稿。
                if mode == 2 && target == Some(EditTarget::City) {
                    nm.city_search();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if !p.is_null() {
                (*p).close_edit(true);
                (*p).save_bounds();
            }
            if Config::load().settings.close_to_tray {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                // 统一退出入口（异步投到壳窗）：不在此 WndProc 里忙等绘制进程。
                crate::shell::request_exit();
            }
            LRESULT(0)
        }
        // ── 关机 / 重启（退出握手）────────────────────────────────────────────
        // 系统的预算是 5 秒量级、超时直接强杀，所以这里**同步**把壳自己的段写完：
        // 设置页里改过但还没落盘的值 + 主窗几何（绕过节流），再让绘制进程落盘退出。
        // 两个进程各写各的段（P0 的所有权），互不踩。
        WM_QUERYENDSESSION => {
            if !p.is_null() {
                (*p).close_edit(true);
                (*p).save_state();
                (*p).save_bounds_now();
            }
            crate::flush_native_cards();
            LRESULT(1) // TRUE = 同意结束会话
        }
        // 会话真结束了：等绘制进程落完盘并自己退（超时才强杀），然后放行。
        WM_ENDSESSION if wp.0 != 0 => {
            crate::stop_native_cards();
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 2);
            if !p.is_null() {
                let _ = Box::from_raw(p);
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            HWND_MAIN.store(0, Ordering::Relaxed);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::{CardKind, Op};

    fn hwnd(v: isize) -> HWND {
        HWND(v as *mut core::ffi::c_void)
    }

    #[test]
    fn edit_survives_activation_of_its_own_popup_or_child() {
        let popup = hwnd(1);
        let edit = hwnd(2);
        assert!(!should_close_edit_on_deactivate(popup, popup, edit));
        assert!(!should_close_edit_on_deactivate(edit, popup, edit));
    }

    #[test]
    fn edit_closes_when_another_window_activates() {
        let popup = hwnd(1);
        let edit = hwnd(2);
        assert!(should_close_edit_on_deactivate(hwnd(3), popup, edit));
        assert!(should_close_edit_on_deactivate(HWND::default(), popup, edit));
    }

    #[test]
    fn edit_rect_scales_dip_to_physical_pixels() {
        let r = minicard_ui::Rect::new(100.0, 50.0, 160.0, 30.0);
        // 96dpi：DIP == 物理像素，只减 2px 内缩。
        assert_eq!(edit::popup_rect_px(r, 96.0), (100, 50, 158, 28));
        // 150%：左上和宽高一起乘 1.5。
        assert_eq!(edit::popup_rect_px(r, 144.0), (150, 75, 238, 43));
        // 原生 EDIT 的字号/内边距与静态 EditStyle 同源（14/20、左右 8/12 DIP）。
        assert_eq!(edit_font_height_px(&EditStyle::numeric(), 96.0), -14);
        assert_eq!(edit_margin_lparam(&EditStyle::numeric(), 96.0), 0x0008_0008);
        assert_eq!(edit_margin_lparam(&EditStyle::city(), 96.0), 0x000c_000c);
        assert_eq!(edit_font_height_px(&EditStyle::city(), 144.0), -21);
    }

    fn card(id: &str, kind: CardKind, enabled: bool) -> CardInstance {
        CardInstance {
            id: id.into(),
            kind,
            enabled,
            size: kind.default_size(),
            pos: [10.0, 20.0],
            refresh_ms: 1000,
            pinned: false,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        }
    }

    /// 迁到 T1 的纯显隐规划：目标绝对值、按记录 id 精确命中、模板才 card.add。
    #[test]
    fn visibility_intent_is_absolute_and_exact() {
        let mut cfg = Config::default();
        cfg.cards = vec![
            card("perf-1", CardKind::Performance, true),
            card("weather-1", CardKind::Weather, false),
        ];
        let (target, op) =
            plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-1"), false, 42).unwrap();
        assert!(!target, "关闭目标必须是绝对值 false，不能读盘取反");
        assert_eq!(
            op,
            Op::CardEnable {
                id: Some("perf-1".into()),
                kind: Some(CardKind::Performance),
                enabled: false,
            }
        );
        let (target, op) =
            plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-1"), true, 42).unwrap();
        assert!(target);
        assert_eq!(
            op,
            Op::CardEnable {
                id: Some("weather-1".into()),
                kind: Some(CardKind::Weather),
                enabled: true,
            }
        );
        // 已是目标态 / 模板关闭：无操作，重复触发不会反复写。
        assert!(plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-1"), true, 42).is_none());
        assert!(plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-1"), false, 42).is_none());
        assert!(plan_visibility_intent(&cfg, &CardKind::Todo, None, false, 42).is_none());

        // 模板打开：卡种默认尺寸/刷新，恰一条 CardAdd。
        let (target, op) = plan_visibility_intent(&cfg, &CardKind::Todo, None, true, 42).unwrap();
        assert!(target);
        let Op::CardAdd { card, insert } = op else { panic!("模板打开必须走 card.add") };
        assert_eq!(card.id, "todo-42");
        assert_eq!(card.kind, CardKind::Todo);
        assert!(card.enabled);
        assert_eq!(card.size, CardKind::Todo.default_size());
        assert_eq!(card.refresh_ms, minicard_mainui::data::default_refresh_ms(&CardKind::Todo));
        assert_eq!(insert, None);
        let (_, op) = plan_visibility_intent(&cfg, &CardKind::Disks, None, true, 7).unwrap();
        match op {
            Op::CardAdd { card, .. } => assert_eq!(card.refresh_ms, 5000),
            other => panic!("磁盘模板打开应走 card.add，实际 {other:?}"),
        }
    }

    /// 同卡种有历史重复启用记录时仍只指向第一条启用的记录 id；绝不误写第二条。
    #[test]
    fn visibility_intent_targets_only_first_enabled_duplicate() {
        let mut cfg = Config::default();
        cfg.cards = vec![
            card("clock-off", CardKind::Clock, false),
            card("clock-1", CardKind::Clock, true),
            card("clock-2", CardKind::Clock, true),
        ];
        // 统一卡堆定位第一条启用记录 clock-1。
        let preview = PreviewData::build(&cfg, &minicard_core::data::DataSnapshot::default(), None, None, None, "test", Instant::now());
        let selected = preview
            .desk_cards()
            .iter()
            .find(|c| c.kind() == &CardKind::Clock)
            .unwrap();
        assert_eq!(selected.view.id, "clock-1");
        let (target, op) =
            plan_visibility_intent(&cfg, &CardKind::Clock, Some(selected.view.id.as_str()), false, 1).unwrap();
        assert!(!target);
        assert_eq!(
            op,
            Op::CardEnable {
                id: Some("clock-1".into()),
                kind: Some(CardKind::Clock),
                enabled: false,
            }
        );
        let mut after = cfg.clone();
        op.apply(&mut after).unwrap();
        assert!(after.cards[2].enabled, "第二条重复启用记录本轮不整理、不被误关");
        assert!(!after.cards[1].enabled);
    }

    /// 指纹只对卡片集合变化敏感：同集合恒等，翻启用态/挪位置必须变
    /// （poll_card_pending 靠它察觉绘制进程已落盘）。
    #[test]
    fn cards_fingerprint_tracks_membership_and_enabled() {
        let a = vec![card("perf-1", CardKind::Performance, true)];
        assert_eq!(cards_fingerprint(&a), cards_fingerprint(&a));
        let b = vec![card("perf-1", CardKind::Performance, false)];
        assert_ne!(cards_fingerprint(&a), cards_fingerprint(&b));
        let mut c = a.clone();
        c[0].pos = [99.0, 20.0];
        assert_ne!(cards_fingerprint(&a), cards_fingerprint(&c));
        assert_ne!(
            cards_fingerprint(&a),
            cards_fingerprint(&[]),
            "空集合不能和非空集合撞指纹"
        );
    }

    /// 可注入 panic：主窗/EDIT 浮窗/EDIT 子类化三个 `extern "system"` 入口各自把 panic 拦在 FFI 内。
    #[test]
    fn injected_panics_in_native_callbacks_are_contained() {
        let h = hwnd(0);
        crate::ffi_test::arm("native.edit_popup");
        assert_eq!(unsafe { edit_popup_wndproc(h, 0, WPARAM(0), LPARAM(0)) }, LRESULT(0));
        crate::ffi_test::arm("native.edit_subclass");
        assert_eq!(
            unsafe { edit_subclass(h, WM_KEYDOWN, WPARAM(0x41), LPARAM(0), 0, 0) },
            LRESULT(0)
        );
        crate::ffi_test::arm("native.wndproc");
        assert_eq!(
            unsafe { wndproc(h, WM_CLOSE, WPARAM(0), LPARAM(0)) },
            LRESULT(0)
        );
    }
}
