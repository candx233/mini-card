//! A1：纯 Win32 壳（隐藏消息窗 / 托盘 / 全局热键 / 单实例唤醒 / 统一退出）。
//!
//! 线程口径：
//! - UI 线程：本模块的隐藏普通顶层窗（**不是** `HWND_MESSAGE`，否则收不到 `TaskbarCreated`
//!   广播）、`RegisterHotKey`、主界面窗（`native_main`）都归它；消息泵是 `GetMessageW`。
//! - 托盘菜单：`tray_menu_native` 起专用工作线程跑阻塞模态，选中项 `PostMessage` 回壳窗。
//! - 单实例唤醒：专用的命名管道监听线程（只做「叫回主窗」小通道，不承载业务意图），
//!   收到请求后 `PostMessage(WM_APP_WAKE)` 回 UI 线程；不阻塞消息泵。
//! - COM：UI 线程**不**统一 `OleInitialize`。`dock.rs` 的 ShellLink 在工作线程里按需
//!   `CoInitializeEx(STA)`，托盘菜单线程自备 `CoInitializeEx(STA)` 且刻意不反初始化
//!   （短命线程，沿用旧实现；`RPC_E_CHANGED_MODE` 吞掉也是有意保留）。
//!
//! 退出口径（增补 14）：显式退出（关闭到托盘关闭时的主窗关闭 / 托盘「退出」/ 更新重启）
//! 全部走 `request_exit() -> PostMessage(WM_APP_QUIT)`，在 UI 线程按固定顺序执行：
//! ① `stop_native_cards()`（向绘制进程发 `MiniCardFlushAndExit`，等它自己落盘退出，最多
//!    `FLUSH_EXIT_WAIT_MS=1500ms`，失控才强杀）→ ② NIM_DELETE 托盘、注销热键 →
//! ③ 提交编辑框并落盘壳状态/几何，销毁主窗 → ④ 销毁壳窗、`PostQuitMessage`、销毁图标缓存。
//! 这里明确**接受** UI 线程最长约 1.5s 的冻结（托盘/热键/重绘暂时无响应），不另起异步状态机。
//! 更新器先拉起新版（`--after-update`），新版在单实例锁上等旧进程退出；旧进程此时尚未
//! 释放互斥锁/结束，所以不会出现两个绘制进程同写 `cards.toml`。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, GENERIC_WRITE, HANDLE, HWND, LPARAM,
    LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIM_ADD, NIM_DELETE, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, TranslateMessage, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

const SHELL_CLASS: &str = "MiniCardShellMailbox";
const SHELL_TITLE: &str = "Mini Card Shell";
const TRAY_ID: u32 = 1;
const TRAY_TOOLTIP: &str = "Mini Card";

// 与 native_main 的 WM_APP + 0x202..0x208 错开；壳窗与主窗是不同 HWND，数值只要求在本窗唯一。
pub const WM_APP_TRAY: u32 = WM_APP + 0x220;
pub const WM_APP_TRAY_PICK: u32 = WM_APP + 0x221;
pub const WM_APP_WAKE: u32 = WM_APP + 0x222;
pub const WM_APP_QUIT: u32 = WM_APP + 0x223;

// NOTIFYICON_VERSION_4：回调 lParam 低字是事件、高字是图标 id。
const NIN_SELECT: u32 = 0x0400;
const NIN_KEYSELECT: u32 = 0x0401;
const ASFW_ANY: u32 = u32::MAX;

const MUTEX_NAME: &str = "Local\\mini-card-instance";
const WAKE_PIPE: &str = r"\\.\pipe\mini-card-instance-wake-v1";
const WAKE_MAGIC: &[u8] = b"MINICARD_WAKE_V1";

static SHELL_HWND: AtomicIsize = AtomicIsize::new(0);
static MUTEX_HANDLE: AtomicIsize = AtomicIsize::new(0);
static QUITTING: AtomicBool = AtomicBool::new(false);
static TRAY_INSTALLED: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_invalid_handle(h: HANDLE) -> bool {
    h == (-1isize as HANDLE)
}

// ─────────────────────────── 单实例：互斥锁 + 命名管道唤醒 ───────────────────────────

fn allow_multi() -> bool {
    // 仅 debug 验收：与正式实例并存的沙箱。release 完全忽略，防污染真实单实例锁。
    #[cfg(debug_assertions)]
    {
        std::env::var("MC_ALLOW_MULTI").as_deref() == Ok("1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// 启动第二步，只做「叫回已有实例」的小通道；后续 P3 的业务意图管道不复用这个名字。
fn wake_existing() -> bool {
    // 第二实例由用户刚才启动，允许第一实例（可能更高完整性级别）把它带到前台。
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
    let name = wide(WAKE_PIPE);
    let deadline = Instant::now() + Duration::from_millis(1800);
    loop {
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if !is_invalid_handle(h) {
            let mut wrote = 0u32;
            let ok = unsafe {
                WriteFile(
                    h,
                    WAKE_MAGIC.as_ptr(),
                    WAKE_MAGIC.len() as u32,
                    &mut wrote,
                    std::ptr::null_mut(),
                )
            };
            unsafe {
                CloseHandle(h);
            }
            if ok != 0 && wrote as usize == WAKE_MAGIC.len() {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// 取得单实例主角色：`Some(start_wake_server)` = 本进程是唯一主实例；
/// `None` = 已有实例（已尽量唤醒它）或 `--after-update` 等锁超时，调用方直接正常结束。
pub fn acquire_or_wake() -> Option<bool> {
    if allow_multi() {
        crate::mlog("单实例：debug MC_ALLOW_MULTI=1，跳过互斥锁与唤醒服务");
        return Some(false);
    }
    let name = wide(MUTEX_NAME);
    let after_update = std::env::args().any(|a| a == crate::update::ARG_AFTER_UPDATE);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if h.is_null() {
            crate::mlog(&format!(
                "单实例：CreateMutexW 失败（err={}），按无锁放行",
                unsafe { GetLastError() }
            ));
            return Some(false);
        }
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !already {
            // 主实例一直持有这个句柄到进程结束；对象销毁前其它候选都能看到 ERROR_ALREADY_EXISTS。
            MUTEX_HANDLE.store(h as isize, Ordering::SeqCst);
            return Some(true);
        }
        // ⚠️ 已存在时必须关掉本次拿到的句柄，否则新实例即使等到旧进程退出，
        // 对象仍被自己的句柄吊着，--after-update 会死等 20s（2026-10-13 实测坑）。
        unsafe {
            CloseHandle(h);
        }
        if !after_update {
            let woke = wake_existing();
            crate::mlog(&format!(
                "单实例：已有实例在运行，唤醒请求{}，第二进程退出",
                if woke { "已送达" } else { "未送达（对端可能未就绪）" }
            ));
            return None;
        }
        if Instant::now() >= deadline {
            crate::mlog("单实例：--after-update 等旧实例释放锁超过 20s，放弃并由用户手动重开");
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 命名管道监听线程：一次只服务一个短连接。读到 `MINICARD_WAKE_V1` 就投 `WM_APP_WAKE` 并退出循环。
pub fn start_wake_server() {
    let _ = std::thread::Builder::new()
        .name("mini-card-wake-pipe".into())
        .spawn(move || unsafe {
            // 显式 DACL：Everyone 可连接。否则提升的管理员实例可能拒收普通权限第二实例的唤醒请求。
            let sddl = wide("D:(A;;GA;;;WD)");
            let mut sd: *mut c_void = std::ptr::null_mut();
            let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            );
            if ok == 0 || sd.is_null() {
                crate::mlog(&format!(
                    "单实例唤醒：构建 Everyone IPC 安全描述符失败（err={}），退回默认 DACL",
                    GetLastError()
                ));
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let sa_ptr = if sd.is_null() {
                std::ptr::null()
            } else {
                &sa as *const SECURITY_ATTRIBUTES
            };
            let name = wide(WAKE_PIPE);
            loop {
                let pipe = CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    0,
                    64,
                    0,
                    sa_ptr,
                );
                if is_invalid_handle(pipe) {
                    crate::mlog(&format!(
                        "单实例唤醒：CreateNamedPipeW 失败（err={}），1s 后重试",
                        GetLastError()
                    ));
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let mut connected = ConnectNamedPipe(pipe, std::ptr::null_mut());
                if connected == 0 && GetLastError() == windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED {
                    connected = 1;
                }
                if connected != 0 {
                    let mut buf = [0u8; 32];
                    let mut got = 0u32;
                    let read_ok = ReadFile(
                        pipe,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut got,
                        std::ptr::null_mut(),
                    );
                    if read_ok != 0 && &buf[..got as usize] == WAKE_MAGIC {
                        deliver_wake();
                    }
                }
                DisconnectNamedPipe(pipe);
                CloseHandle(pipe);
            }
        });
}

fn deliver_wake() {
    // 服务器在壳窗建好之后才启动；仍留一点重试窗口给刚启动的极短竞态。
    for _ in 0..100 {
        let h = SHELL_HWND.load(Ordering::SeqCst) as HWND;
        if !h.is_null() {
            if unsafe { PostMessageW(h, WM_APP_WAKE, 0, 0) } != 0 {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    crate::mlog("单实例唤醒：管道收到请求但无法投递 WM_APP_WAKE（壳窗已退出？）");
}

// ─────────────────────────── 隐藏壳窗 + 消息泵 ───────────────────────────

fn taskbar_created_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

pub fn shell_hwnd() -> HWND {
    SHELL_HWND.load(Ordering::SeqCst) as HWND
}

/// 在 UI 线程创建普通隐藏顶层窗；返回是否成功。失败时调用方仍继续（无托盘/热键），只记日志。
pub fn create_mailbox() -> bool {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide(SHELL_CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(shell_wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        let atom = RegisterClassW(&wc);
        if atom == 0 && GetLastError() != 1410 {
            // 1410 = ERROR_CLASS_ALREADY_EXISTS（重复调用只在测试/异常路径）
            crate::mlog(&format!(
                "壳窗：RegisterClassW 失败 err={}",
                GetLastError()
            ));
            return false;
        }
        let title = wide(SHELL_TITLE);
        let h = CreateWindowExW(
            0 as WINDOW_EX_STYLE,
            class.as_ptr(),
            title.as_ptr(),
            0 as WINDOW_STYLE,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if h.is_null() {
            crate::mlog(&format!("壳窗：CreateWindowExW 失败 err={}", GetLastError()));
            return false;
        }
        SHELL_HWND.store(h as isize, Ordering::SeqCst);
        crate::mlog(&format!("壳窗已建 hwnd={h:?}（普通隐藏顶层窗）"));
        true
    }
}

/// 阻塞 UI 线程直到 `WM_QUIT`；返回进程退出码。
pub fn run_message_loop() -> i32 {
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r == 0 {
            // WM_QUIT：先处理，不再 Translate/Dispatch。
            return msg.wParam as i32;
        }
        if r == -1 {
            crate::mlog(&format!("GetMessageW 失败 err={}", unsafe { GetLastError() }));
            return 1;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 任意线程可调：把统一退出发到 UI 线程处理。失败只记日志（原实现 `let _ =` 吞掉）。
pub fn request_exit() {
    let h = shell_hwnd();
    if h.is_null() {
        crate::mlog("退出请求：壳窗不存在，无法投递 WM_APP_QUIT");
        return;
    }
    if unsafe { PostMessageW(h, WM_APP_QUIT, 0, 0) } == 0 {
        crate::mlog(&format!(
            "退出请求：PostMessageW(WM_APP_QUIT) 失败 err={}",
            unsafe { GetLastError() }
        ));
    }
}

unsafe extern "system" fn shell_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // panic 不能穿过 extern "system"：必须在回调内部拦，不是包在 DispatchMessage 外。
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        shell_wndproc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(r) => r,
        Err(_) => {
            crate::mlog(&format!("壳窗 WndProc panic 已拦截（msg=0x{msg:04x}）"));
            match msg {
                WM_CLOSE | WM_DESTROY => 0,
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
}

unsafe fn shell_wndproc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::ffi_test::hit("shell.wndproc");
    if msg == taskbar_created_msg() && msg != 0 {
        crate::mlog("壳窗：收到 TaskbarCreated，重新添加托盘图标");
        TRAY_INSTALLED.store(false, Ordering::SeqCst);
        add_tray_icon(hwnd);
        return 0;
    }
    match msg {
        WM_APP_TRAY => {
            on_tray_callback(hwnd, lp);
            0
        }
        WM_APP_WAKE => {
            crate::mlog("壳窗：单实例唤醒 → 显示并前置主窗");
            crate::native_main::show();
            0
        }
        WM_APP_TRAY_PICK => {
            match wp {
                crate::tray_menu_native::PICK_SHOW => crate::native_main::show(),
                crate::tray_menu_native::PICK_QUIT => perform_exit(hwnd),
                _ => {}
            }
            0
        }
        WM_APP_QUIT => {
            perform_exit(hwnd);
            0
        }
        WM_HOTKEY => {
            if registered_hotkey_id() == Some(wp as i32) {
                crate::toggle_cards();
            }
            0
        }
        WM_CLOSE => {
            // 隐藏壳窗没有用户可见的关闭入口；被外部要求关闭也统一走显式退出。
            request_exit();
            0
        }
        WM_DESTROY => {
            SHELL_HWND.store(0, Ordering::SeqCst);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn perform_exit(hwnd: HWND) {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::mlog("退出：① 通知绘制进程落盘并自退（最多 1500ms，UI 线程冻结已接受）");
    crate::stop_native_cards();
    crate::mlog("退出：② 移除托盘图标、注销全局热键");
    remove_tray_icon(hwnd);
    unregister_all_hotkeys();
    crate::mlog("退出：③ 提交编辑框、落盘主窗状态/几何并销毁主窗");
    crate::native_main::shutdown_for_exit();
    unsafe {
        if !hwnd.is_null() {
            DestroyWindow(hwnd);
        }
    }
    // 主窗和托盘均已不在引用这些 HICON。
    crate::icons::destroy_all();
    crate::mlog("退出：④ 壳窗已销毁，PostQuitMessage 完成");
}

// ─────────────────────────── 托盘图标 ───────────────────────────

fn fill_tip(dst: &mut [u16; 128], text: &str) {
    let ws: Vec<u16> = text.encode_utf16().collect();
    let n = ws.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&ws[..n]);
    dst[n] = 0;
}

fn add_tray_icon(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let px = crate::icons::tray_icon_px();
    let Some(hicon) = crate::icons::tray_icon(px) else {
        crate::mlog("托盘：没有可用 HICON（精确帧与回退链都失败）");
        return false;
    };
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = hicon;
    fill_tip(&mut nid.szTip, TRAY_TOOLTIP);
    let mut added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    if added == 0 {
        // Explorer 刚重启时曾登记的图标可能还在旧命名空间：删一次重加。
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
            added = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }
    if added == 0 {
        crate::mlog(&format!(
            "托盘：Shell_NotifyIconW(NIM_ADD) 失败 err={}（{px}px）",
            unsafe { GetLastError() }
        ));
        return false;
    }
    nid.uFlags = 0;
    nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    let ver_ok = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &nid) } != 0;
    TRAY_INSTALLED.store(true, Ordering::SeqCst);
    crate::mlog(&format!(
        "托盘：已添加（{px}px精确图标，NOTIFYICON_VERSION_4={}）",
        if ver_ok { "ok" } else { "FAIL" }
    ));
    true
}

/// UI 线程安装托盘图标；若失败只记日志并返回 false（稍后 TaskbarCreated 仍会重试）。
pub fn install_tray() -> bool {
    add_tray_icon(shell_hwnd())
}

fn remove_tray_icon(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    if TRAY_INSTALLED.swap(false, Ordering::SeqCst) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

fn tray_icon_rect(hwnd: HWND) -> (i32, i32, i32, i32) {
    let mut ident: NOTIFYICONIDENTIFIER = unsafe { std::mem::zeroed() };
    ident.cbSize = std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32;
    ident.hWnd = hwnd;
    ident.uID = TRAY_ID;
    let mut r = RECT::default();
    if unsafe { Shell_NotifyIconGetRect(&ident, &mut r) } >= 0
        && r.right > r.left
        && r.bottom > r.top
    {
        return (r.left, r.top, r.right - r.left, r.bottom - r.top);
    }
    // 取不到真实图标矩形（资源管理器正忙）：退到鼠标点附近相同尺寸的方框，菜单仍贴着托盘。
    let mut pt = windows_sys::Win32::Foundation::POINT::default();
    unsafe {
        GetCursorPos(&mut pt);
    }
    let px = crate::icons::tray_icon_px();
    (pt.x - px / 2, pt.y - px / 2, px, px)
}

fn on_tray_callback(hwnd: HWND, lp: LPARAM) {
    // NIM_SETVERSION(4)：LOWORD(lp) = 通知事件，HIWORD(lp) = uID。
    let event = (lp as usize & 0xffff) as u32;
    let id = ((lp as usize >> 16) & 0xffff) as u32;
    if id != TRAY_ID {
        return;
    }
    match event {
        NIN_SELECT | NIN_KEYSELECT => crate::native_main::show(),
        // 少数 shell 仍按旧消息投递时也兼容；正常 v4 是 WM_CONTEXTMENU。
        WM_CONTEXTMENU | WM_RBUTTONUP => {
            let rect = tray_icon_rect(hwnd);
            crate::tray_menu_native::toggle(hwnd, rect);
        }
        WM_LBUTTONUP => crate::native_main::show(),
        _ => {}
    }
}

// ─────────────────────────── 全局热键 ───────────────────────────

const HOTKEY_ID_A: i32 = 0x4D43_0001;
const HOTKEY_ID_B: i32 = 0x4D43_0002;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl Hotkey {
    /// 规范字符串：Ctrl / Alt / Shift / Win 顺序 + 大写键名，与录制器产出的格式一致。
    #[allow(dead_code)] // 生产写入保留录制器原串；此函数用于 round-trip 单测与诊断。
    pub fn to_config_string(self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.modifiers & MOD_CONTROL != 0 {
            parts.push("Ctrl");
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win");
        }
        let key: String;
        let key = match self.vk {
            0x30..=0x39 => {
                key = char::from_u32(self.vk).unwrap().to_string();
                &key
            }
            0x41..=0x5A => {
                key = char::from_u32(self.vk).unwrap().to_string();
                &key
            }
            0x70..=0x87 => {
                key = format!("F{}", self.vk - 0x6F);
                &key
            }
            _ => {
                return format!("{:?}", self);
            }
        };
        parts.push(key);
        parts.join("+")
    }
}

/// 录制器/配置字符串 → RegisterHotKey 的 `(MOD_*, vk)`。
///
/// 兼容录制器产出的 `Ctrl`/`Alt`/`Shift` + 字母/数字/F1–F24（如 `Ctrl+Alt+Q`），大小写不敏感；
/// 也接受 Control/Menu/Super/Command 与常见命名键，避免旧配置里手工写的组合失效。
pub fn parse_hotkey(input: &str) -> Result<Hotkey, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("热键为空".to_owned());
    }
    let mut modifiers = 0u32;
    let mut vk: Option<u32> = None;
    for raw in s.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            return Err(format!("热键格式不对：{input}"));
        }
        let low = tok.to_ascii_lowercase();
        let modifier = match low.as_str() {
            "ctrl" | "control" | "ctl" => Some(MOD_CONTROL),
            "alt" | "menu" => Some(MOD_ALT),
            "shift" => Some(MOD_SHIFT),
            "win" | "super" | "cmd" | "command" | "meta" => Some(MOD_WIN),
            _ => None,
        };
        if let Some(m) = modifier {
            modifiers |= m;
            continue;
        }
        let named = match low.as_str() {
            "space" => Some(0x20),
            "tab" => Some(0x09),
            "enter" | "return" => Some(0x0D),
            "esc" | "escape" => Some(0x1B),
            "backspace" | "back" => Some(0x08),
            "delete" | "del" => Some(0x2E),
            "insert" | "ins" => Some(0x2D),
            "home" => Some(0x24),
            "end" => Some(0x23),
            "pageup" | "pgup" => Some(0x21),
            "pagedown" | "pgdn" => Some(0x22),
            "left" => Some(0x25),
            "up" => Some(0x26),
            "right" => Some(0x27),
            "down" => Some(0x28),
            "printscreen" | "prtsc" => Some(0x2C),
            "pause" => Some(0x13),
            _ => None,
        };
        let parsed = if let Some(v) = named {
            Some(v)
        } else if low.len() == 1 {
            let b = low.as_bytes()[0];
            if b.is_ascii_lowercase() {
                Some((b - b'a' + b'A') as u32)
            } else if b.is_ascii_digit() {
                Some(b as u32)
            } else {
                None
            }
        } else if let Some(rest) = low.strip_prefix('f') {
            rest.parse::<u32>()
                .ok()
                .filter(|n| (1..=24).contains(n))
                .map(|n| 0x6F + n)
        } else {
            None
        };
        let Some(code) = parsed else {
            return Err(format!("无法识别热键「{tok}」（{input}）"));
        };
        if vk.replace(code).is_some() {
            return Err(format!("热键只能包含一个主键：{input}"));
        }
    }
    let Some(vk) = vk else {
        return Err(format!("热键缺少主键：{input}"));
    };
    Ok(Hotkey { modifiers, vk })
}

/// 当前在 UI 线程注册成功的 `(RegisterHotKey id, 键)`。只允许 UI 线程改。
static REGISTERED_HOTKEY: Mutex<Option<(i32, Hotkey)>> = Mutex::new(None);

fn registered_hotkey_id() -> Option<i32> {
    REGISTERED_HOTKEY.lock().ok().and_then(|g| g.map(|(id, _)| id))
}

/// 先注册 `new`，成功后才注销旧键；`new` 为空 = 只注销。失败时旧键保留。
pub fn apply_hotkey(old: &str, new: &str) -> Result<(), String> {
    let _ = old; // 旧键以本线程实际注册成功的状态为准（配置只是它的镜像）。
    let new = new.trim();
    let hwnd = shell_hwnd();
    if new.is_empty() {
        let taken = REGISTERED_HOTKEY.lock().unwrap().take();
        if let Some((id, _)) = taken {
            if !hwnd.is_null() {
                unsafe {
                    UnregisterHotKey(hwnd, id);
                }
            }
        }
        return Ok(());
    }
    let kh = parse_hotkey(new)?;
    let mut guard = REGISTERED_HOTKEY.lock().unwrap();
    if let Some((_, cur)) = *guard {
        if cur == kh {
            return Ok(());
        }
    }
    if hwnd.is_null() {
        return Err("壳窗尚未建立，无法注册全局热键".to_owned());
    }
    let new_id = match *guard {
        Some((HOTKEY_ID_A, _)) => HOTKEY_ID_B,
        _ => HOTKEY_ID_A,
    };
    let ok = unsafe {
        RegisterHotKey(
            hwnd,
            new_id,
            kh.modifiers | MOD_NOREPEAT,
            kh.vk,
        )
    };
    if ok == 0 {
        return Err(format!(
            "注册失败（可能已被其它程序占用）：{new}（Win32 错误 {}）",
            unsafe { GetLastError() }
        ));
    }
    let old_reg = guard.replace((new_id, kh));
    if let Some((old_id, _)) = old_reg {
        let unregistered = unsafe { UnregisterHotKey(hwnd, old_id) };
        if unregistered == 0 {
            crate::mlog(&format!(
                "热键：注销旧键 id={old_id} 失败 err={}（新键已生效）",
                unsafe { GetLastError() }
            ));
        }
    }
    Ok(())
}

pub fn unregister_all_hotkeys() {
    let taken = REGISTERED_HOTKEY.lock().ok().and_then(|mut g| g.take());
    if let Some((id, _)) = taken {
        let hwnd = shell_hwnd();
        if !hwnd.is_null() {
            unsafe {
                if UnregisterHotKey(hwnd, id) == 0 {
                    crate::mlog(&format!(
                        "热键：退出注销 id={id} 失败 err={}",
                        GetLastError()
                    ));
                }
            }
        }
    }
}

/// 按 config 开关同步热键：关着不注册（键位字符串保留在配置里）。
pub fn sync_hotkey() -> Result<(), String> {
    let s = crate::config::Config::load().settings;
    if s.hotkey_on {
        apply_hotkey("", &s.hotkey)
    } else {
        apply_hotkey(&s.hotkey, "")
    }
}

/// 录制成功：先注册成功再写 config 并视为启用（占用/非法则 config 与旧键都不动）。
pub fn hotkey_set(combo: &str) -> Result<(), String> {
    let mut cfg = crate::config::Config::load();
    let old = cfg.settings.hotkey.clone();
    apply_hotkey(&old, combo)?;
    cfg.settings.hotkey = combo.trim().to_owned();
    cfg.settings.hotkey_on = true;
    cfg.save()
}

/// 设置页开关：注册/注销成功才落盘，失败时 config 与已注册状态均不变。
pub fn hotkey_enable(on: bool) -> Result<(), String> {
    let mut cfg = crate::config::Config::load();
    if on {
        apply_hotkey("", &cfg.settings.hotkey)?;
    } else {
        apply_hotkey(&cfg.settings.hotkey, "")?;
    }
    cfg.settings.hotkey_on = on;
    cfg.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_recorder_outputs_modifiers_letters_digits_and_fkeys() {
        assert_eq!(
            parse_hotkey("Ctrl+Alt+K").unwrap(),
            Hotkey {
                modifiers: MOD_CONTROL | MOD_ALT,
                vk: 0x4B
            }
        );
        assert_eq!(
            parse_hotkey("Shift+7").unwrap(),
            Hotkey {
                modifiers: MOD_SHIFT,
                vk: 0x37
            }
        );
        assert_eq!(
            parse_hotkey("Ctrl+Alt+Shift+F24").unwrap(),
            Hotkey {
                modifiers: MOD_CONTROL | MOD_ALT | MOD_SHIFT,
                vk: 0x87
            }
        );
        assert_eq!(parse_hotkey("F1").unwrap().vk, 0x70);
        assert_eq!(parse_hotkey("ctrl + alt + q").unwrap(), parse_hotkey("Ctrl+Alt+Q").unwrap());
    }

    #[test]
    fn parse_rejects_empty_unknown_and_multi_key() {
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("Ctrl+Alt+").is_err());
        assert!(parse_hotkey("Ctrl+Alt+F25").is_err());
        assert!(parse_hotkey("Ctrl+Alt+A+B").is_err());
        assert!(parse_hotkey("Ctrl+Alt+?").is_err());
        assert!(parse_hotkey("Ctrl+Shift").is_err());
    }

    #[test]
    fn recorder_strings_round_trip_through_canonical_formatter() {
        for combo in [
            "Ctrl+Alt+Q",
            "Ctrl+Alt+K",
            "Ctrl+Shift+8",
            "Alt+F12",
            "Shift+F1",
            "Ctrl+Alt+Shift+F24",
            "Ctrl+Alt+Shift+Z",
        ] {
            let parsed = parse_hotkey(combo).unwrap();
            assert_eq!(parsed.to_config_string(), combo);
            assert_eq!(parse_hotkey(&parsed.to_config_string()).unwrap(), parsed);
        }
        // 大写键名与 DLL F 键外，小写/空白也归一到同一规范串。
        assert_eq!(parse_hotkey(" alt + ctrl + k ").unwrap().to_config_string(), "Ctrl+Alt+K");
    }

    /// 可注入 panic：壳窗 WndProc 内层 panic 必须被 catch_unwind 拦住并返回保守值，不跨 FFI。
    #[test]
    fn injected_panic_in_mailbox_wndproc_is_contained() {
        crate::ffi_test::arm("shell.wndproc");
        let r = unsafe { shell_wndproc(std::ptr::null_mut(), WM_CLOSE, 0, 0) };
        assert_eq!(r, 0);
    }
}
