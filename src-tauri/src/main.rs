#![windows_subsystem = "windows"]

//! mini-card 外壳（0.1.7 A1 起纯 Win32，无 Tauri）：托盘 / 单实例唤醒 / 全局热键 / 更新 / 数据 plumbing。
//!
//! 0.1.6 起运行时不再创建任何 WebView 窗口：主界面（`native_main`）、桌面卡片 / Dock
//! （`minicard-bin` 子进程）与托盘右键菜单（`tray_menu_native`）全部是 Rust 原生 D2D 自绘。
//! 壳用自建 `GetMessageW` 泵与普通隐藏窗负责系统集成（`shell.rs`）；配置按所有权拆成
//! `settings/window/cards/dock/runtime.toml`（`minicard_core::store`）——
//! 壳只写前两个，卡片/Dock 的改动走 `inbox/` 意图交给绘制进程。

// 配置与采样快照已抽到 `native/minicard-core`（自绘卡进程共用同一份实现）。
// `pub use` 而不是 `mod`：`crate::config::…` / `crate::data::…` 的引用一处都不用改。
pub use minicard_core::{config, data};

/// 发布防呆标记：`tools/verify/mc_pack_release.py` 在 exe 里搜 `APPDATAmini-card<版本>`，
/// 确认编进 exe 的是本次版本（不是上一版产物）。版本唯一来源 = `src-tauri/Cargo.toml`。
/// 0.1.6 删掉 `web/` 后二进制里不再天然出现这段相邻字符串，所以显式留一个；
/// main() 里用 `black_box` 引用一次，保证它不会被优化掉。
pub(crate) const VERSION_MARK: &str = concat!("APPDATAmini-card", env!("CARGO_PKG_VERSION"));

/// 原生绘制进程的发布期内嵌。
///
/// release 构建时 `build.rs` 把同一 workspace target 目录里的 `release/minicard-bin.exe`
/// 写进 `OUT_DIR/native/assets.rs`（由 `cargo xtask build-release` 保证先构建 native 且源码新鲜）；
/// 首次启动解到
/// `%APPDATA%\mini-card\native\<版本>\`。这样 0.1.1 的旧更新器只换主 exe 也不会
/// 出现「没有绘制进程、九张卡全没」；debug 构建拿到空常量，走开发态路径。
///
/// canonical v4（docs/typography-system.md）：主窗只用 400，不请求 500/600/700，
/// 也不内嵌 MiSans；同一角色（正文/说明）始终是同一个字面，层级靠字号和颜色。
/// 卡片侧同口径 §6，唯一字重例外是时钟大数字 72/600。
mod native_embed {
    include!(concat!(env!("OUT_DIR"), "/native/assets.rs"));

    use std::path::PathBuf;
    use std::sync::OnceLock;

    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();

    fn base_dir() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("mini-card")
            .join("native")
            .join(env!("CARGO_PKG_VERSION"))
    }

    /// 返回绘制进程 exe 路径；debug / 未嵌入时返回 None。
    pub fn ensure() -> Option<PathBuf> {
        CACHE
            .get_or_init(|| {
                if NATIVE_BIN.is_empty() {
                    return None;
                }
                let dir = base_dir();
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    crate::spawn_log(&format!("native embed: 建目录失败 {e}"));
                    return None;
                }
                let p = dir.join("minicard-bin.exe");
                // 字节级比较：同版本重打包（0.1.1 曾同版本重传过）时长度可能一样，
                // 只比长度会把旧绘制进程留在盘上。
                let need = std::fs::read(&p)
                    .map(|old| old != NATIVE_BIN)
                    .unwrap_or(true);
                if need {
                    if let Err(e) = std::fs::write(&p, NATIVE_BIN) {
                        crate::spawn_log(&format!("native embed: 写 {} 失败 {e}", p.display()));
                        return None;
                    }
                }
                Some(p)
            })
            .clone()
    }
}

mod display;
mod dock;
mod icons;
mod installed_apps;
mod media;
mod native_main;
mod shell;
mod tray_menu_native;
mod update;
mod weather;

/// FFI panic 注入（仅单测编译）：验证 panic 在 `extern "system"` 回调内部被 catch_unwind 拦住。
/// release / debug 产品运行完全不编译线程局部存储；`hit` 是空内联。
pub(crate) mod ffi_test {
    #[cfg(test)]
    std::thread_local! {
        static ARMED: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(test)]
    pub fn arm(tag: &'static str) {
        ARMED.with(|a| *a.borrow_mut() = Some(tag));
    }

    #[inline(always)]
    pub fn hit(_tag: &str) {
        #[cfg(test)]
        {
            let armed = ARMED.with(|a| a.borrow_mut().take());
            if armed == Some(_tag) {
                panic!("injected FFI panic at {_tag}");
            }
        }
    }
}

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use config::{CardKind, Config, ZOrder};

// 单实例（互斥锁 + 命名管道唤醒 + --after-update 等锁）在 `shell::acquire_or_wake`。

/// 原生卡的窗口句柄：类名固定、标题 `MiniCardLive · <Kind>`；按绘制进程 pid 复核，
/// 防止旧进程残留窗同名。
fn native_live_hwnd(kind: CardKind) -> Option<*mut core::ffi::c_void> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
    let pid = NATIVE_CHILD.lock().unwrap().as_ref().map(|c| c.id())?;
    let class: Vec<u16> = "MiniCardNativeLive\0".encode_utf16().collect();
    let title: Vec<u16> = format!("MiniCardLive · {kind:?}\0")
        .encode_utf16()
        .collect();
    let h = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if h.is_null() {
        return None;
    }
    let mut wpid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, &mut wpid);
    }
    if wpid != pid {
        return None;
    }
    Some(h)
}

fn locate_native(mut cfg: Config, id: &str) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };
    let Some(card) = cfg.cards.iter().find(|c| c.id == id) else {
        return false;
    };
    let kind = card.kind;
    let Some(h) = native_live_hwnd(kind) else {
        return false;
    };
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    let rect = (r.left, r.top, r.right, r.bottom);
    let full: Vec<display::R4> = display::monitors().into_iter().map(|(m, _)| m).collect();
    if !full.is_empty() && !display::visible_enough(rect, &full, 32) {
        if let Some(work) = display::nearest_work(rect) {
            let (nx, ny) = display::clamp_into(rect, work, 40);
            unsafe {
                let _ = SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    nx,
                    ny,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if let Some(c) = cfg.cards.iter_mut().find(|c| c.id == id) {
                // config 的 pos 是**物理 px**（minicard-bin/src/live.rs 建窗与拖拽落盘同口径）。
                // 旧代码在这里除以缩放存回：96 DPI 下零变化，125%/150% 会把位置写歪（P1-2）。
                c.pos = [nx as f32, ny as f32];
                let _ = cfg.save();
            }
        }
    }
    // 短暂置顶当作「高亮」：原生卡没有旧 WebView 前端（已删除）的 __flash 圈，用户看到的是卡片跳出来
    unsafe {
        let _ = SetWindowPos(
            h,
            -1isize as *mut core::ffi::c_void,
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
        );
        let z = cfg.settings.z_order;
        let raw = h as isize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let h = raw as *mut core::ffi::c_void;
            match z {
                ZOrder::Desktop => apply_desktop_zorder(h),
                ZOrder::Normal => {
                    let _ = SetWindowPos(
                        h,
                        -2isize as *mut core::ffi::c_void, // HWND_NOTOPMOST
                        0,
                        0,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                    );
                }
                ZOrder::Top => {}
            }
        });
    }
    true
}

/// 主界面「桌面卡片」页的「定位」：原生卡片走 `locate_native`（找绘制进程的窗口）。
/// native_main 直接调用（不是 IPC 命令）——0.1.6 起没有 WebView 页面。
fn card_locate(id: String) -> bool {
    locate_native(Config::load(), &id)
}

/* ───────────── 全局热键：显示/隐藏全部卡片 ───────────── */

/// 卡片当前是否显示（热键是运行时开关，不改 config 的 enabled；A1 去 Tauri State 后静态原子）
static CARD_VISIBLE: AtomicBool = AtomicBool::new(true);

/// 原生自绘卡 / Dock 的显隐：它们全在 `minicard-bin` 子进程里画（0.1.2 起），
/// 不归壳页的消息泵所有，所以热键必须按「子进程 pid + 窗口类名」枚举绘制进程的窗口。
/// 类名是本仓库自己的 `MiniCardNativeLive`（卡片与 Dock 共用，见 native/minicard-bin/src/live.rs），
/// 比标题之类的隐式契约稳。
fn toggle_native_card_windows(hide: bool) {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE,
    };

    struct Ctx {
        pid: u32,
        hide: bool,
    }

    unsafe fn cb_inner(hwnd: HWND, lp: LPARAM) -> BOOL {
        crate::ffi_test::hit("main.toggle_cards_enum");
        let ctx = &*(lp as *const Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid {
            return 1;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 || String::from_utf16_lossy(&buf[..n as usize]) != "MiniCardNativeLive" {
            return 1;
        }
        let visible = IsWindowVisible(hwnd) != 0;
        // Dock 通知面板是「按需弹出」的浮层，不属于卡片显隐组：热键显示全部卡片时
        // 绝不能把它一起放出来；隐藏时跟着一起收掉（避免孤儿面板浮在桌面上）。
        let mut tbuf = [0u16; 128];
        let tn = GetWindowTextW(hwnd, tbuf.as_mut_ptr(), tbuf.len() as i32);
        let is_panel =
            tn > 0 && String::from_utf16_lossy(&tbuf[..tn as usize]).contains("DockNotifyPanel");
        if ctx.hide {
            if visible {
                ShowWindow(hwnd, SW_HIDE);
            }
        } else if is_panel {
            if visible {
                ShowWindow(hwnd, SW_HIDE);
            }
        } else if !visible {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        1
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb_inner(hwnd, lp))) {
            Ok(r) => r,
            Err(_) => {
                spawn_log("toggle_native_card_windows 枚举回调 panic 已拦截");
                1
            }
        }
    }

    let pid = match NATIVE_CHILD.lock().unwrap().as_ref() {
        Some(c) => c.id(),
        None => return,
    };
    let ctx = Ctx { pid, hide };
    unsafe {
        EnumWindows(Some(cb), &ctx as *const Ctx as LPARAM);
    }
}

fn toggle_cards() {
    let visible = CARD_VISIBLE.load(Ordering::SeqCst);
    // 原生自绘卡 + Dock（在 minicard-bin 子进程里画）跟热键一起显隐
    toggle_native_card_windows(visible);
    CARD_VISIBLE.store(!visible, Ordering::SeqCst);
}

// ─── 全局热键：RegisterHotKey 状态机在 shell.rs；这里保留 native_main 的调用名 ───

fn sync_hotkey() -> Result<(), String> {
    shell::sync_hotkey()
}

/// 界面「重新录制」按下组合键后调这里（先注册成功才落盘）。
fn hotkey_set(combo: String) -> Result<(), String> {
    shell::hotkey_set(&combo)
}

/// 设置页「全局热键」开关：注册/注销成功才落盘。
fn hotkey_enable(on: bool) -> Result<(), String> {
    shell::hotkey_enable(on)
}

// ─── 开机自启（HKCU\...\Run）：设置页那个开关以前只改 config，这里补上真实现 ───

const AUTOSTART_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE: &str = "Mini Card";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 注册表里当前的启动命令（没有则 None）
fn autostart_command() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_SZ,
    };
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(AUTOSTART_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return None;
        }
        let name = wide(AUTOSTART_VALUE);
        let mut kind: u32 = 0;
        let mut len: u32 = 0;
        let mut st = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut len,
        );
        if st != 0 || kind != REG_SZ || len < 2 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; len as usize + 2];
        st = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut len,
        );
        RegCloseKey(hkey);
        if st != 0 {
            return None;
        }
        let words: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let n = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        Some(String::from_utf16_lossy(&words[..n]))
    }
}

/// 注册表里的自启项是否指向当前这个 exe（指向旧路径 / 别的版本都算没开）
fn autostart_enabled() -> bool {
    let cur = std::env::current_exe()
        .ok()
        .map(|p| format!("\"{}\"", p.display()));
    match (autostart_command(), cur) {
        (Some(v), Some(c)) => v.trim().eq_ignore_ascii_case(c.trim()),
        _ => false,
    }
}

fn autostart_apply(on: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    let exe = std::env::current_exe().map_err(|e| format!("取程序路径失败：{e}"))?;
    let cmd = format!("\"{}\"", exe.display()); // 带引号：路径含空格时 Run 不会切碎
    unsafe {
        if on {
            let mut hkey: HKEY = std::ptr::null_mut();
            let mut disp: u32 = 0;
            let st = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(AUTOSTART_KEY).as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                std::ptr::null(),
                &mut hkey,
                &mut disp,
            );
            if st != 0 {
                return Err(format!("打开注册表失败（错误码 {st}）"));
            }
            let name = wide(AUTOSTART_VALUE);
            let data: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
            let st = RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            RegCloseKey(hkey);
            if st != 0 {
                return Err(format!("写入自启项失败（错误码 {st}）"));
            }
        } else {
            let mut hkey: HKEY = std::ptr::null_mut();
            let st = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(AUTOSTART_KEY).as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if st == 0 {
                let name = wide(AUTOSTART_VALUE);
                let _ = RegDeleteValueW(hkey, name.as_ptr()); // 值本来就不在也算成功
                RegCloseKey(hkey);
            }
        }
    }
    Ok(())
}

/// 设置页「开机自动启动」开关
fn autostart_set(on: bool) -> Result<bool, String> {
    autostart_apply(on)?;
    let mut cfg = Config::load();
    cfg.settings.autostart = on;
    cfg.save()?;
    Ok(autostart_enabled())
}

// ─── 软件更新：查 Release / 自更新（实现在 update.rs）───

/// 把「有新版 / 没有」写回 config：自动检查可能发生在设置页打开之前，
/// 落盘后由原生主窗在下次读取配置/进入设置页时显示。
fn persist_pending_update(info: &serde_json::Value) {
    let has_new = info
        .get("has_new")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let latest = info
        .get("latest")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_owned();
    let want = if has_new && !latest.is_empty() {
        Some(latest)
    } else {
        None
    };
    let mut cfg = Config::load();
    if cfg.settings.pending_update != want {
        cfg.settings.pending_update = want;
        let _ = cfg.save();
    }
}

/// 真查一次：有新版回 has_new=true（界面 toast + 可以自己点开 url）。
/// 同步阻塞 HTTP；调用方（手动检查/8s 自动检查）都放到 `std::thread`，不占 UI 线程。
fn check_update() -> Result<serde_json::Value, String> {
    let cur = env!("CARGO_PKG_VERSION");
    let info = update::check(cur)?;
    persist_pending_update(&info);
    Ok(info)
}

// 自更新安装（下载/验签/sha/解压/替换/拉起新版）在 update.rs + native_main 的更新线程；
// 安装成功后的退出统一走 shell::request_exit()。

/// 桌面锚点 = 含 SHELLDLL_DefView 的桌面壳窗口（Win11 24H2+ 就是 Progman）；0 = 待解析
static ANCHOR: AtomicIsize = AtomicIsize::new(0);
/// 顶层窗是不是「桌面壳」（Progman / WorkerW）？
/// ⚠️ 必须按窗口类筛：资源管理器的 CabinetWClass 窗口，子窗里**也有** SHELLDLL_DefView
/// （那是资源管理器自己的文件视图），光靠「子窗含 DefView」会把资源管理器窗口当成桌面锚点。
fn is_shell_class_name(name: &str) -> bool {
    matches!(name, "Progman" | "WorkerW")
}

fn is_desktop_shell(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return false;
    }
    is_shell_class_name(&String::from_utf16_lossy(&buf[..n as usize]))
}

/// 找桌面锚点：顶层窗里，**窗口类是 Progman/WorkerW 且**子窗口含 SHELLDLL_DefView 的那个
/// （= 桌面图标宿主）。
///
/// 历史坑（2026-10-06 实测）：早期只判「子窗含 SHELLDLL_DefView」，而 EnumWindows 是
/// 按 z 序 top→bottom 枚举的 → 只要资源管理器窗口开着且排在前面，锚点就被解析成资源管理器
/// 的 CabinetWClass 窗口，卡片被插到它正上方 = 卡片「跟着跳到文件管理器前面」
/// （触发条件：ANCHOR 被 WM_SETTINGCHANGE/WM_DISPLAYCHANGE 清掉后的下一轮重解析、
/// 冷启动时资源管理器排在最前、Explorer 重启）。加窗口类判据后锚点恒为 Progman/WorkerW。
fn find_desktop_anchor() -> *mut core::ffi::c_void {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW,
    };

    struct FindShell {
        hwnd: *mut core::ffi::c_void,
    }
    unsafe fn child_cb_inner(h: *mut core::ffi::c_void, lparam: isize) -> i32 {
        crate::ffi_test::hit("main.anchor_child_enum");
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == "SHELLDLL_DefView" {
            let f = &mut *(lparam as *mut FindShell);
            f.hwnd = h;
            return 0;
        }
        1
    }
    unsafe extern "system" fn child_cb(h: *mut core::ffi::c_void, lparam: isize) -> i32 {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| child_cb_inner(h, lparam))) {
            Ok(r) => r,
            Err(_) => {
                spawn_log("find_desktop_anchor child enum panic 已拦截");
                1
            }
        }
    }
    unsafe fn top_cb_inner(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
        crate::ffi_test::hit("main.anchor_top_enum");
        // 先按窗口类筛掉资源管理器（CabinetWClass）等同样带 SHELLDLL_DefView 子窗的普通窗口
        if !is_desktop_shell(hwnd) {
            return 1;
        }
        let f = &mut *(lparam as *mut FindShell);
        let mut sub = FindShell {
            hwnd: std::ptr::null_mut(),
        };
        EnumChildWindows(hwnd, Some(child_cb), &mut sub as *mut FindShell as isize);
        if !sub.hwnd.is_null() {
            f.hwnd = hwnd;
            return 0;
        }
        1
    }
    unsafe extern "system" fn top_cb(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| top_cb_inner(hwnd, lparam))) {
            Ok(r) => r,
            Err(_) => {
                spawn_log("find_desktop_anchor top enum panic 已拦截");
                1
            }
        }
    }

    let mut shell = FindShell {
        hwnd: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(top_cb), &mut shell as *mut FindShell as isize);
    }
    shell.hwnd
}

/// 锚点句柄：缓存着用；失效（Explorer 重启 / 抢 WorkerW）就重解析。
/// ⚠️ 校验必须带「窗口类是 Progman/WorkerW」这一条：只判 `IsWindow` 的话，
///    句柄被系统回收复用（重解析期间那一下）也能通过，卡片就会按错误的锚点排 z 序。
fn anchor_hwnd() -> *mut core::ffi::c_void {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
    let a = ANCHOR.load(Ordering::Relaxed);
    if a != 0 {
        let h = a as *mut core::ffi::c_void;
        if unsafe { IsWindow(h) } != 0 && is_desktop_shell(h) {
            return h;
        }
        ANCHOR.store(0, Ordering::Relaxed);
    }
    let f = find_desktop_anchor();
    ANCHOR.store(f as isize, Ordering::Relaxed);
    f
}

/// 补上 WS_EX_NOACTIVATE（外部样式重写后仍由 WM_STYLECHANGING 兜回）
fn ensure_noactivate(card: *mut core::ffi::c_void) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE,
    };
    unsafe {
        let style = GetWindowLongPtrW(card, GWL_EXSTYLE);
        if style & (WS_EX_NOACTIVATE as isize) == 0 {
            SetWindowLongPtrW(card, GWL_EXSTYLE, style | WS_EX_NOACTIVATE as isize);
        }
    }
}

/// 桌面层级：插到锚点正上方（= 壁纸之上、所有普通窗口之下），并保证 NOACTIVATE
fn apply_desktop_zorder(card: *mut core::ffi::c_void) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };
    let anchor = anchor_hwnd();
    if anchor.is_null() {
        return;
    }
    ensure_noactivate(card);
    unsafe {
        SetWindowPos(
            card,
            anchor,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 原生自绘进程（`minicard-bin --live`）：一个进程画全部卡片。
/// 主窗只负责持有句柄，配置以 store 里的五个段文件为真源（壳只拥有 settings/window）。
static NATIVE_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

/// 找绘制进程的可执行文件：装好的版本跟主程序同目录（`minicard-bin.exe` /
/// 旧名 `minicard-cards.exe`）；workspace 开发态两进程都在 `target/<profile>/`。
fn native_cards_exe() -> Option<PathBuf> {
    // 发布版：绘制进程内嵌在主 exe，首次启动已解到 APPDATA（旧更新器只换主 exe 也能用）
    if let Some(p) = native_embed::ensure() {
        if p.exists() {
            return Some(p);
        }
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let local_native = exe_dir.join("minicard-bin.exe");
    let legacy_native = exe_dir.join("minicard-cards.exe");
    // debug 壳位于 target/debug；优先复用同 workspace 的 release native
    // （帧循环 60fps，debug 版明显吃 CPU），没有 release 时才退回同目录 debug 版。
    let is_debug_target = exe_dir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("debug"));
    let release_native = exe_dir.join("../release/minicard-bin.exe");
    let cands = if is_debug_target {
        [release_native, local_native, legacy_native]
    } else {
        [local_native, legacy_native, release_native]
    };
    cands.into_iter().find(|p| p.exists())
}

/// 保证原生绘制进程在跑（已在跑就什么都不做）
fn spawn_log(msg: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("minicard-spawn.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// 传给 `minicard-bin --live --blur` 的实际高斯 σ（DIP）：只从有效新档位换算，
/// 旧 `glass_blur` 原始值不参与。独立成纯函数便于回归钉住「不能传 0–100 档位原值」。
fn native_blur_arg(cfg: &Config) -> f32 {
    let profile = cfg.settings.effective_glass_profile();
    minicard_core::glass::blur_sigma_dip(profile.blur as f32)
}

fn ensure_native_cards(cfg: &Config) {
    if NATIVE_CHILD.lock().unwrap().is_some() {
        return;
    }
    let Some(exe) = native_embed::ensure().or_else(native_cards_exe) else {
        spawn_log(&format!(
            "找不到绘制进程，exe_dir={:?}",
            std::env::current_exe()
        ));
        // 旧 native-cards-missing/error 两个事件没有消费者（主窗同进程直接读状态），仅记日志。
        return;
    };
    let mut cmd = std::process::Command::new(&exe);
    // 新档位 0–100 → 实际高斯 σ（DIP）。`minicard-bin --live --blur` 的实参单位仍是实际 σ，
    // 直接传新档位原值会把 30 误当成 σ=30（满档重糊）。
    let sigma_dip = native_blur_arg(cfg);
    cmd.arg("--live")
        .arg("--blur")
        .arg(sigma_dip.to_string());
    // 2026-11-19 全栈换系统字体：不再传 --font，绘制进程用系统字体集（雅黑/Segoe UI）。
    // Args.font 仍有默认值以兼容直接调用，但 native 侧已不使用它渲染。
    // 控制台窗口不要弹出来
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    spawn_log(&format!("spawn {:?} args={:?}", exe, cmd));
    match cmd.spawn() {
        Ok(child) => {
            spawn_log(&format!("spawn ok pid={}", child.id()));
            *NATIVE_CHILD.lock().unwrap() = Some(child);
        }
        Err(e) => {
            spawn_log(&format!("spawn 失败: {e}"));
        }
    }
}

/// `RegisterWindowMessageW` 的懒注册（名字全系统唯一，注册两次拿到同一个号）。
///
/// 名字取共享内核里的常量：两边写成不同的字符串时消息会**静默失配** ——
/// 未注册的名字谁发谁就地注册，发出去没人接，也不报错。
fn reg_msg(name: &str) -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW;
    let w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    unsafe { RegisterWindowMessageW(w.as_ptr()) }
}

/// 只落盘（关机握手第一步）——被别的应用取消关机时还要接着跑，所以不退出。
fn flush_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_MSG_NAME))
}

/// 落盘并退出（退出顺序的最后一步）。
fn flush_exit_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_EXIT_MSG_NAME))
}

/// 把 `msg` 投给绘制进程的**每一个**顶层窗，返回发出去的条数。
///
/// 顶层窗有卡片窗 / Dock 窗 / 通知面板，任何几个接住都一样（处理幂等：
/// Flush 重复排队没副作用，Exit 第一个就把进程收掉）。发零个 = 它还没建窗，
/// 调用方按「没响应」处理（照旧强杀）。
fn post_to_render(pid: u32, msg: u32) -> usize {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW,
    };
    struct Ctx {
        pid: u32,
        msg: u32,
        n: usize,
    }
    unsafe fn cb_inner(hwnd: HWND, lp: LPARAM) -> BOOL {
        crate::ffi_test::hit("main.post_render_enum");
        let ctx = &mut *(lp as *mut Ctx);
        let mut wpid = 0u32;
        if GetWindowThreadProcessId(hwnd, &mut wpid) != 0
            && wpid == ctx.pid
            && PostMessageW(hwnd, ctx.msg, 0, 0) != 0
        {
            ctx.n += 1;
        }
        1
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb_inner(hwnd, lp))) {
            Ok(r) => r,
            Err(_) => {
                spawn_log("post_to_render 枚举回调 panic 已拦截");
                0
            }
        }
    }
    let mut ctx = Ctx { pid, msg, n: 0 };
    unsafe {
        EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM);
    }
    ctx.n
}

/// 只通知、不等待（关机钩子里用：WM_QUERYENDSESSION 必须快速返回）。
pub(crate) fn flush_native_cards() {
    let pid = NATIVE_CHILD.lock().unwrap().as_ref().map(|c| c.id());
    let Some(pid) = pid else { return };
    let n = post_to_render(pid, flush_msg());
    spawn_log(&format!("通知绘制进程落盘（不退出，pid {pid} / {n} 个窗）"));
}

/// 收掉绘制进程：**先让它在自己的线程里落盘、自己退出**，超时才强杀。
///
/// P0 退出握手的约定：以前这里直接 `kill()` —— 进程在初始化时就死了，
/// `cfg` 里「拖动中 / 刚改完还没写回」的那点状态就丢了，而且没有任何握手能确认
/// 「它写完了」。现在的顺序是：
///   ① PostMessage(落盘并退出) ② 等它自己退（≤`FLUSH_EXIT_WAIT_MS`）
///   ③ 真挂住才 kill —— kill 只是兜底，正常路径不会走到。
pub(crate) fn stop_native_cards() {
    let Some(mut c) = NATIVE_CHILD.lock().unwrap().take() else {
        return;
    };
    let pid = c.id();
    let n = post_to_render(pid, flush_exit_msg());
    let t0 = std::time::Instant::now();
    loop {
        match c.try_wait() {
            Ok(Some(st)) => {
                spawn_log(&format!(
                    "绘制进程自行退出：{} ms，code={:?}（落盘消息 {n} 个窗）",
                    t0.elapsed().as_millis(),
                    st.code()
                ));
                return;
            }
            Ok(None) => {
                if t0.elapsed().as_millis() as u64 >= minicard_core::FLUSH_EXIT_WAIT_MS {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => {
                spawn_log(&format!("try_wait 失败（{e}），强杀"));
                break;
            }
        }
    }
    spawn_log(&format!(
        "绘制进程 {pid} 没响应落盘请求（{} ms / {n} 个窗），强杀",
        t0.elapsed().as_millis()
    ));
    let _ = c.kill();
    let _ = c.wait();
}

/// config ↔ 卡片窗口双向同步：enabled 的保证存在，禁用/删掉的关掉。
///
/// 上一次交给绘制进程的「启用卡 id 列表」：变了只记日志，**不重启进程**。
/// `minicard-bin --live` 自己按 config mtime 对齐窗口集合（见 `live.rs` 的
/// `reconcile_card_windows`）；以前在这里 stop+spawn 会让用户点一下「显示在桌面」
/// 就看到桌面上所有卡一起消失再出现（2026-12-10 反馈）。
static NATIVE_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// config ↔ 原生绘制进程同步：活着的绘制进程按 config mtime 自己热载卡片增删，
/// 这里只负责「进程没起来/已经退出时拉起」，并把启用卡 id 列表的变化记进日志。
fn sync_cards(cfg: &Config) {
    let want: Vec<String> = cfg
        .cards
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.id.clone())
        .collect();
    {
        let mut last = NATIVE_IDS.lock().unwrap();
        if *last != want {
            spawn_log(&format!(
                "card set changed → live 热载增删（{} → {} 张）",
                last.len(),
                want.len()
            ));
            *last = want;
        }
    }
    // 活着的绘制进程会自己热载；只有进程没起来/已经退出时才拉起。
    let dead = {
        let mut guard = NATIVE_CHILD.lock().unwrap();
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => {
                    *guard = None;
                    true
                }
                _ => false,
            },
            None => true,
        }
    };
    if dead {
        ensure_native_cards(cfg);
    }
}

/// 把主窗口叫回来。托盘左键单击、菜单「显示主窗口」共用这一条。
/// 0.1.6 起主界面只有原生一条路：`native_main` 窗口常驻（关闭到托盘只是 hide），
/// 不存在「窗口没打开」的状态，所以不需要按需重建。
/// 外壳日志（%TEMP%\minicard-mainwin.log）：只记关键事件与错误。
/// 主窗建窗 / 托盘菜单 / Dock 等出支持问题时先看这里（原生主窗另有 minicard-native-main.log）。
/// 仅隔离 debug 壳的验收钩子（正式 release 不编译）：
/// - `MC_TRAY_MENU_DEMO="<delay_ms>[,<hold_ms>]"`：延时向壳窗投递一次与托盘右键回调
///   完全相同的 `WM_APP_TRAY`（NOTIFYICON_VERSION_4 的 `WM_CONTEXTMENU`+uID），
///   走真实的 `on_tray_callback → tray_icon_rect → tray_menu_native::toggle → run_blocking`
///   整条壳进程托盘菜单路径（不移动真实鼠标）；菜单窗出现 hold_ms 后自动 Esc 收起。
/// - `MC_SHELL_EXIT_AFTER_MS=<ms>`：到点调 `shell::request_exit()` 走正常落盘退出。
/// 两者都要求 `MC_ALLOW_MULTI=1` 起隔离壳（debug），不干扰用户正在运行的 release 实例。
#[cfg(debug_assertions)]
fn shell_dev_hooks() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_KEYDOWN};
    if let Ok(spec) = std::env::var("MC_TRAY_MENU_DEMO") {
        let mut parts = spec.split(',');
        let delay = parts
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(1200);
        let hold = parts
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(800);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let h = shell::shell_hwnd();
            if h.is_null() {
                mlog("托盘菜单台架：壳窗不存在，放弃");
                return;
            }
            // NOTIFYICON_VERSION_4：LOWORD = WM_CONTEXTMENU(0x7B)，HIWORD = TRAY_ID(1)。
            let lp = ((1u32 << 16) | 0x007Bu32) as isize;
            unsafe {
                PostMessageW(h, shell::WM_APP_TRAY, 0, lp);
            }
            mlog(&format!("托盘菜单台架：派发托盘右键回调 delay={delay}ms hold={hold}ms"));
            let class = "MiniCardNativeMenu\0".encode_utf16().collect::<Vec<_>>();
            for _ in 0..600 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                let menu = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
                if !menu.is_null() {
                    mlog(&format!("托盘菜单台架：菜单窗已出现 {menu:?}，hold {hold}ms"));
                    std::thread::sleep(std::time::Duration::from_millis(hold));
                    unsafe {
                        PostMessageW(menu, WM_KEYDOWN, 0x1B, 0);
                    }
                    mlog("托盘菜单台架：已派发 Esc 收起");
                    return;
                }
            }
            mlog("托盘菜单台架：6s 内没有等到菜单窗");
        });
    }
    if let Ok(ms) = std::env::var("MC_SHELL_EXIT_AFTER_MS") {
        if let Ok(ms) = ms.trim().parse::<u64>() {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                mlog(&format!("壳台架：到点请求正常退出（{ms}ms）"));
                shell::request_exit();
            });
        }
    }
}

pub(crate) fn mlog(s: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("minicard-mainwin.log"))
    {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} {s}");
    }
}

fn main() {
    // 壳进程也把 `minicard_shell::mlog!`（托盘菜单/液态桥接等共用日志）落到 native 日志文件：
    // 不初始化时 SINK 为空，release 下这些日志会静默消失。
    minicard_shell::log::init(&std::env::temp_dir().join("minicard-native.log"));
    // 从终端 / IDE 启动时，壳进程会带 `ELECTRON_RUN_AS_NODE=1`（VS Code、DSH 把 Electron
    // 当 node 用的开关），子进程（minicard-bin）会继承 → 被点开的 Electron 应用会安静秒退。
    // 原生 Dock 那条路在 minicard-bin 的 main 里也清了一遍。
    std::env::remove_var("ELECTRON_RUN_AS_NODE");

    // ① 单实例 + 唤醒（A1）：已有实例时普通第二进程发命名管道请求后退出；--after-update
    // 在互斥锁上最多等 20s 让旧进程退出。失败退出不跑下面任何初始化。
    let Some(start_wake_server) = shell::acquire_or_wake() else {
        return;
    };
    // ② 系统清理与单版本防呆：版本只来自 Cargo.toml。
    update::cleanup_old_exes(); // 清掉上一轮自更新留下的 mini-card.old*.exe
    std::hint::black_box(VERSION_MARK); // 发布防呆标记必须真的编进 exe（见 VERSION_MARK 注释）

    // ③ 数据源预建：sampler 必须先于主窗（data_tick 一秒拍读共享快照）；天气 Arc 先建好交给轮询线程。
    let snap = data::spawn_sampler();
    let weather_service = std::sync::Arc::new(weather::WeatherService::new());
    let weather_seed = weather_service.clone();
    native_main::install_data_sources(snap, weather_service);

    // ④ 壳是 settings/window 唯一写者；角色必须在第一次 Config::load
    // 之前声明，否则迁移会按 Standalone 把绘制进程的 cards/dock/runtime 也写了。
    minicard_core::config::set_role(minicard_core::config::Role::Shell);
    match Config::ensure_migrated() {
        Ok(true) => mlog("配置已拆分为 settings/window/cards/dock/runtime.toml"),
        Ok(false) => {}
        Err(e) => mlog(&format!("配置迁移失败（按读到的内容继续跑）: {e}")),
    }
    // 启动时吃掉上一轮没来得及消费的遗留意图（绘制进程投的，改的是 settings/window）。
    let mut cfg = Config::load();
    match cfg.poll_inbox() {
        Ok(0) => {}
        Ok(n) => {
            mlog(&format!("启动：应用 {n} 条遗留意图"));
            cfg = Config::load(); // 意图已落盘：重读拿真值
        }
        Err(e) => mlog(&format!("启动：遗留意图应用失败 {e}")),
    }
    // 桌面图标显隐以**注册表**为准（用户可能从桌面右键「查看→显示桌面图标」改回去过）：
    // 只把真值回写 config，不反向强推。
    if let Some(hidden) = dock::desktop_icons_hidden() {
        if hidden != cfg.dock.hide_desktop_icons {
            let mut c = cfg.clone();
            c.dock.hide_desktop_icons = hidden;
            let _ = c.save();
        }
    }

    // ⑤ 自建壳：先建普通隐藏壳窗（托盘/热键/唤醒消息的落点），再起命名管道监听线程。
    let mailbox_ok = shell::create_mailbox();
    if start_wake_server && mailbox_ok {
        shell::start_wake_server();
    } else if start_wake_server {
        mlog("壳窗创建失败：单实例唤醒监听不启动（首实例仍继续，--after-update 第二实例将等超时）");
    }

    // ⑥ 原生主窗（DPI 意识由 winres 清单在进程启动时生效，早于这里的任何建窗）。
    // 失败只记日志：没有 WebView 可回退；托盘仍可提供退出入口。
    if !native_main::start() {
        mlog("native_main::start 失败：主界面不可用（托盘/退出仍可用）");
    }
    // ⑦ 托盘：Shell_NotifyIconW + DPI 精确图标；失败只记日志，不把“无托盘”升级为崩溃。
    if mailbox_ok {
        shell::install_tray();
    }
    #[cfg(debug_assertions)]
    shell_dev_hooks();

    // ⑧ 按 config 拉起已启用的卡片 / Dock（minicard-bin --live 一个进程画全部；懒检保留，不新增监护线程）。
    sync_cards(&cfg);

    // ⑨ 天气：先贴上次落盘的值，再起 30 分钟轮询；媒体：1s 轮询 SMTC。
    weather::spawn(weather_seed);
    media::spawn();

    // ⑩ 全局热键：UI 线程注册 config 里存的那一组（失败不拦启动，界面里能重录/开关）。
    if let Err(e) = sync_hotkey() {
        mlog(&format!("启动：同步全局热键失败（保留开关显示失败由设置页重试）：{e}"));
    }

    // ⑪ 开机自启：以 config 为准回写注册表（exe 换路径 / 注册表被手动删过都能自愈）。
    if cfg.settings.autostart != autostart_enabled() {
        let _ = autostart_apply(cfg.settings.autostart);
    }

    // ⑫ 软件更新：自动检查晚 8s，在工作线程做阻塞 HTTP；有新版写 config 并通知原生设置页。
    if cfg.settings.update_auto {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(8));
            match check_update() {
                Ok(info) => {
                    if info.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false) {
                        native_main::report_update_available(&info);
                    }
                }
                Err(_) => {} // 自动检查失败不打扰用户（界面里手动点会给出原因）
            }
        });
    }

    // ⑬ 自建消息泵：GetMessageW → Translate → Dispatch；WM_QUIT 先处理并作为进程退出码。
    let code = shell::run_message_loop();
    mlog(&format!("消息泵结束，退出码 {code}"));
    // 统一退出已完成所有落盘/窗口清理、图标销毁与 PostQuitMessage。这里用
    // TerminateProcess(GetCurrentProcess(), code) 直接交付退出码：实测本机 debug 构建里
    // `std::process::exit(0)` 与 `ExitProcess(0x77)` 最后都被系统报成 0x87A（2170），
    // 而 TerminateProcess(..., 0x77) 准确回报 0x77；GUI 壳退出后由内核回收剩余句柄/线程。
    unsafe {
        windows_sys::Win32::System::Threading::TerminateProcess(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            code as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{is_shell_class_name, native_blur_arg};

    /// 桌面锚点的窗口类判据：只有 Progman / WorkerW 算桌面壳。
    /// 资源管理器的 CabinetWClass 窗口子窗里也有 SHELLDLL_DefView（文件视图），
    /// 漏掉这一条就会把资源管理器当成锚点、卡片被插到它正上方（实测过的 bug）。
    #[test]
    fn desktop_anchor_only_accepts_shell_classes() {
        assert!(is_shell_class_name("Progman"));
        assert!(is_shell_class_name("WorkerW"));
        assert!(!is_shell_class_name("CabinetWClass"));
        assert!(!is_shell_class_name("ExplorerWClass"));
        assert!(!is_shell_class_name("Tauri Window"));
        assert!(!is_shell_class_name(""));
    }

    #[test]
    fn native_spawn_passes_calibrated_sigma_not_raw_intensity() {
        let mut cfg = minicard_core::config::Config::default();
        assert!((native_blur_arg(&cfg) - 2.594_8).abs() < 1e-3, "默认 30 档应传 σ≈2.595，不是 30");
        cfg.settings.glass_profile = Some(minicard_core::glass::GlassProfile::new(30, 50));
        assert!((native_blur_arg(&cfg) - 6.0).abs() < 1e-6);
        cfg.settings.glass_profile = Some(minicard_core::glass::GlassProfile::new(30, 100));
        assert!((native_blur_arg(&cfg) - 30.0).abs() < 1e-4);
        // 旧字段只是回退数据：即使留着旧满档 σ=99，新装/缺 profile 仍取新默认 30 档的 σ。
        cfg.settings.glass_blur = 99;
        cfg.settings.glass_profile = None;
        assert!((native_blur_arg(&cfg) - 2.594_8).abs() < 1e-3);
    }
}
