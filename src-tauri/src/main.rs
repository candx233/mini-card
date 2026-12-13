#![windows_subsystem = "windows"]

//! mini-card 外壳（Tauri 2）：托盘 / 单实例 / 全局热键 / 更新 / 数据 plumbing。
//!
//! 0.1.6 起运行时不再创建任何 WebView 窗口：主界面（`native_main`）、桌面卡片 / Dock
//! （`minicard-bin` 子进程）与托盘右键菜单（`tray_menu_native`）全部是 Rust 原生 D2D 自绘。
//! Tauri 只作为壳负责事件循环与系统集成；配置按所有权拆成
//! `settings/window/cards/dock/runtime.toml`（`minicard_core::store`）——
//! 壳只写前两个，卡片/Dock 的改动走 `inbox/` 意图交给绘制进程（docs/shell-plan-v1.md §3）。

// 配置与采样快照已抽到 `native/minicard-core`（自绘卡进程共用同一份实现）。
// `pub use` 而不是 `mod`：`crate::config::…` / `crate::data::…` 的引用一处都不用改。
pub use minicard_core::{config, data};

/// 发布防呆标记：`docs/verify/mc_pack_release.py` 在 exe 里搜 `APPDATAmini-card<版本>`，
/// 确认编进 exe 的是本次版本（不是上一版产物）。版本取自 Cargo.toml（与 tauri.conf.json 同改）。
/// 0.1.6 删掉 `web/` 后二进制里不再天然出现这段相邻字符串，所以显式留一个；
/// main() 里用 `black_box` 引用一次，保证它不会被优化掉。
pub(crate) const VERSION_MARK: &str = concat!("APPDATAmini-card", env!("CARGO_PKG_VERSION"));

/// 原生绘制进程的发布期内嵌。
///
/// release 构建时 `build.rs` 把 `native/minicard-bin/target/release/minicard-bin.exe`
/// 写进 `OUT_DIR/native/assets.rs`；首次启动解到
/// `%APPDATA%\mini-card\native\<版本>\`。这样 0.1.1 的旧更新器只换主 exe 也不会
/// 出现「没有绘制进程、九张卡全没」；debug 构建拿到空常量，走开发态路径。
///
/// 2026-12-10：主窗只用 400（docs/typography-system.md v3），不请求 500/600/700，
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
// 旧 WebView 卡片/Dock 的拖动辅助线窗口：0.1.6 起本 crate 不再建任何 WebView 窗，
// 原生卡片在 `minicard-bin` 里有自己的 guide；这里保留模块（不参与本 crate 运行路径），
// 供 0.1.7 纯 Win32 壳复用。
#[allow(dead_code)]
mod guide;
mod media;
mod native_main;
mod tray_menu_native;
mod update;
mod weather;

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use config::{CardKind, Config, ZOrder};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// 单实例锁：与 egui 版同一个锁名，迁移期两个版本互斥。
fn ensure_single_instance() {
    // 验收/取证专用：允许与正式实例并存（smoke.py / accept.py 一直用这个变量，
    // 但之前没接线，用户开着正式版时隔离实例会直接 quiet exit）。
    if std::env::var("MC_ALLOW_MULTI").as_deref() == Ok("1") {
        return;
    }
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = "Local\\mini-card-instance"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // 自更新拉起的新进程：老进程正在退出，锁要先等一下再判定
    let after_update = std::env::args().any(|a| a == update::ARG_AFTER_UPDATE);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                return; // 创建失败：照旧放行
            }
            if GetLastError() != 183 {
                return; // 新建成功 = 拿到锁（句柄故意不关：进程活着期间锁就在）
            }
            // ⚠️ 已存在时必须把这一次拿到的句柄关掉（2026-10-13 实测踩坑，症状是
            // 「自更新完成后程序没了、要用户再双击一次」）：命名对象是「最后一个句柄关闭
            // 才销毁」——循环里每次 CreateMutexW 都留一个自家句柄的话，旧进程退出后
            // 对象照样活着（被自己吊着），这里就永远等不到「新建成功」，20s 后 exit(0)。
            let _ = CloseHandle(h);
        }
        if !after_update || std::time::Instant::now() >= deadline {
            std::process::exit(0);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// 自然退出（窗口表空了）要不要拦：原生主窗还开着、或用户选了「关闭到托盘」时拦。
///
/// 原生主窗是自建 Win32 窗，不进 Tauri 的窗口表；只剩它时销毁托盘菜单窗也会让
/// 框架送出 `ExitRequested { code: None }`，误杀整个应用。显式退出走 `app.exit(0)`
/// （`code = Some`），不受影响。
fn should_prevent_natural_exit(code_is_none: bool, close_to_tray: bool, native_open: bool) -> bool {
    code_is_none && (close_to_tray || native_open)
}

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
    // 短暂置顶当作「高亮」：原生卡没有前端 __flash 圈，用户看到的是卡片跳出来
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
fn card_locate(_app: AppHandle, id: String) -> bool {
    locate_native(Config::load(), &id)
}

/* ───────────── 全局热键：显示/隐藏全部卡片 ───────────── */

/// 卡片当前是否显示（热键是运行时开关，不改 config 的 enabled）
struct CardVis(AtomicBool);

/// 原生自绘卡 / Dock 的显隐：它们全在 `minicard-bin` 子进程里画（0.1.2 起），
/// 不进 Tauri 的窗口表，所以热键必须单独按「子进程 pid + 窗口类名」枚举。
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

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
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

    let pid = match NATIVE_CHILD.lock().unwrap().as_ref() {
        Some(c) => c.id(),
        None => return,
    };
    let ctx = Ctx { pid, hide };
    unsafe {
        EnumWindows(Some(cb), &ctx as *const Ctx as LPARAM);
    }
}

fn toggle_cards(app: &AppHandle) {
    let vis = app.state::<CardVis>();
    let visible = vis.0.load(Ordering::SeqCst);
    // 原生自绘卡 + Dock（在 minicard-bin 子进程里画）跟热键一起显隐
    toggle_native_card_windows(visible);
    vis.0.store(!visible, Ordering::SeqCst);
}

/// 注册热键：先注册 `new`，成功后才注销 `old`（`new` 为空 = 只注销旧键）。
///
/// 以前是先 `unregister_all` 再注册：新组合被别的程序占用时，旧键也没了，
/// 界面却仍显示「开」。现在注册失败直接返回，旧键原样保留。
fn apply_hotkey(app: &AppHandle, old: &str, new: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    let old = old.trim();
    let new = new.trim();
    if new.is_empty() {
        if !old.is_empty() {
            if let Ok(sc) = Shortcut::from_str(old) {
                let _ = gs.unregister(sc);
            }
        }
        return Ok(());
    }
    let sc = Shortcut::from_str(new).map_err(|e| format!("无法识别「{new}」：{e}"))?;
    if !gs.is_registered(sc) {
        gs.register(sc)
            .map_err(|e| format!("注册失败（可能已被其它程序占用）：{e}"))?;
    }
    // 新键就位后才摘旧键；解析后是同一个键就不摘（重录同组合 / 大小写差异）。
    if !old.is_empty() {
        if let Ok(old_sc) = Shortcut::from_str(old) {
            if old_sc != sc {
                let _ = gs.unregister(old_sc);
            }
        }
    }
    Ok(())
}

/// 按 config 里的开关状态同步注册结果：关掉时不注册（键位保留在 config 里）。
/// 启动、点开关都走这一个入口，避免各写一遍。
fn sync_hotkey(app: &AppHandle) -> Result<(), String> {
    let s = Config::load().settings;
    if s.hotkey_on {
        // 同步路径还没有任何已注册的键，旧键传空。
        apply_hotkey(app, "", &s.hotkey)
    } else {
        apply_hotkey(app, &s.hotkey, "")
    }
}

/// 界面「重新录制」按下组合键后调这里
fn hotkey_set(app: AppHandle, combo: String) -> Result<(), String> {
    // 先注册成功才落盘（录制成功即视为启用）：占用/非法时 config 与旧键都不动。
    let mut cfg = Config::load();
    let old = cfg.settings.hotkey.clone();
    apply_hotkey(&app, &old, &combo)?;
    cfg.settings.hotkey = combo;
    cfg.settings.hotkey_on = true;
    cfg.save()?;
    Ok(())
}

/// 设置页「全局热键」那个开关：注册/注销成功才落盘，失败时 config 保持原样。
fn hotkey_enable(app: AppHandle, on: bool) -> Result<(), String> {
    let mut cfg = Config::load();
    if on {
        apply_hotkey(&app, "", &cfg.settings.hotkey)?;
    } else {
        apply_hotkey(&app, &cfg.settings.hotkey, "")?;
    }
    cfg.settings.hotkey_on = on;
    cfg.save()?;
    Ok(())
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
/// 落盘后等原生主窗下一拍 `refresh()` 或用户进设置页时还看得到。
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

/// 真查一次：有新版回 has_new=true（界面 toast + 可以自己点开 url）
async fn check_update(app: AppHandle) -> Result<serde_json::Value, String> {
    let cur = app.package_info().version.to_string();
    let info = tauri::async_runtime::spawn_blocking(move || update::check(&cur))
        .await
        .map_err(|e| format!("检查更新失败：{e}"))??;
    persist_pending_update(&info);
    Ok(info)
}

/// 自更新：下载 → ed25519 验签 → sha256 校验 → 解压 → 改名替换 → 启动新版 → 本进程退出。
/// 阻塞 IO 全部在 spawn_blocking 里（同步命令里做网络 IO 会占死 tokio worker）。
async fn update_install(app: AppHandle) -> Result<(), String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || update::install(&handle))
        .await
        .map_err(|e| format!("更新失败：{e}"))??;
    // 更新已装好：清掉待更新标记，避免新版本第一次开主窗误报「发现新版本 v当前版本」
    {
        let mut cfg = Config::load();
        if cfg.settings.pending_update.is_some() {
            cfg.settings.pending_update = None;
            let _ = cfg.save();
        }
    }
    // 替换已就位、新版已拉起 → 退出本进程（新版在单实例锁上等着接管）
    let h2 = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || quit(&h2)).await;
    Ok(())
}

/// 退出：原生主窗在 WM_CLOSE 里自己落盘几何，卡片 / Dock 拖动时就把位置写进 config，
/// 这里只需要让 Tauri 走正常退出（RunEvent::Exit 里 stop_native_cards）。
fn quit(app: &AppHandle) {
    app.exit(0);
}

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
    unsafe extern "system" fn child_cb(h: *mut core::ffi::c_void, lparam: isize) -> i32 {
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == "SHELLDLL_DefView" {
            let f = &mut *(lparam as *mut FindShell);
            f.hwnd = h;
            return 0;
        }
        1
    }
    unsafe extern "system" fn top_cb(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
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

/// 补上 WS_EX_NOACTIVATE（tao 每次整份重写 exstyle 后由 WM_STYLECHANGING 兜回）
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

/// 找绘制进程的可执行文件：开发态在 native/minicard-bin/target/debug，
/// 装好的版本跟主程序同目录（`minicard-cards.exe`）。
fn native_cards_exe() -> Option<PathBuf> {
    // 发布版：绘制进程内嵌在主 exe，首次启动已解到 APPDATA（旧更新器只换主 exe 也能用）
    if let Some(p) = native_embed::ensure() {
        if p.exists() {
            return Some(p);
        }
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let cands = [
        exe_dir.join("minicard-bin.exe"),
        exe_dir.join("minicard-cards.exe"),
        // 开发态：优先 release 版绘制进程（帧循环 60fps，debug 版明显吃 CPU）
        exe_dir.join("../../../native/minicard-bin/target/release/minicard-bin.exe"),
        exe_dir.join("../../../native/minicard-bin/target/debug/minicard-bin.exe"),
        exe_dir.join("../../native/minicard-bin/target/debug/minicard-bin.exe"),
    ];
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

fn ensure_native_cards(app: &AppHandle, cfg: &Config) {
    if NATIVE_CHILD.lock().unwrap().is_some() {
        return;
    }
    let Some(exe) = native_embed::ensure().or_else(native_cards_exe) else {
        spawn_log(&format!(
            "找不到绘制进程，exe_dir={:?}",
            std::env::current_exe()
        ));
        let _ = app.emit("native-cards-missing", ());
        return;
    };
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--live")
        .arg("--blur")
        .arg(cfg.settings.glass_blur.to_string());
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
            let _ = app.emit("native-cards-error", e.to_string());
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
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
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
/// P0 报告 §6.2（计划 §4.2-5）：以前这里直接 `kill()` —— 进程在初始化时就死了，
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
fn sync_cards(app: &AppHandle, cfg: &Config) {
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
        ensure_native_cards(app, cfg);
    }
}

/// Dock 配置改动后的统一收尾（native_main 保存 Dock 设置后直接调用）。
/// 0.1.6 起 Dock 只有原生一条路：窗口与绘制都在 `minicard-bin --live` 里，
/// 它按 config mtime 自己热载；本进程只需刷新原生主窗，让 Dock 页预览跟着变。
fn dock_after_change(_app: &AppHandle, _cfg: &Config) {
    native_main::refresh();
}

/// Dock 配置同步入口（native_main 直接调用）。
/// 原生 Dock 没有本进程的窗口需要同步：保留这个入口是为了 native_main 的调用链，
/// 0.1.7 纯 Win32 壳若需要重启绘制进程，在这里加。
fn sync_dock(_app: &AppHandle, _cfg: &Config) {}

/// 把主窗口叫回来。托盘左键单击、菜单「显示主窗口」共用这一条。
/// 0.1.6 起主界面只有原生一条路：`native_main` 窗口常驻（关闭到托盘只是 hide），
/// 不存在「窗口没打开」的状态，所以不需要按需重建。
fn show_main(_app: &AppHandle) {
    native_main::show();
}

/// 外壳日志（%TEMP%\minicard-mainwin.log）：只记关键事件与错误。
/// 主窗建窗 / 托盘菜单 / Dock 等出支持问题时先看这里（原生主窗另有 minicard-native-main.log）。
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

fn build_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    // 0.1.6：右键菜单是**原生自绘**（`tray_menu_native` + `native/minicard-menu`），
    // 与 Dock 右键菜单同一套 D2D 绘制；`web/menu.html` 与 WebView 菜单已删除。
    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("Mini Card")
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                match button {
                    // Windows 习惯：左键单击 = 直接开主界面
                    MouseButton::Left => show_main(tray.app_handle()),
                    // 右键 = 原生自绘菜单（图标上方 8px；连点不叠菜单，见 tray_menu_native）
                    MouseButton::Right => tray_menu_native::toggle(tray.app_handle(), rect),
                    _ => {}
                }
            }
        });

    // 托盘图标用 32px 精确帧（icons/tray.png）：exe 图标资源里 256px 帧被系统缩到托盘 16/20/24
    // 会糊出一圈灰边，直接给一张按像素网格画的 32px 图最干净。
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))
        .ok()
        .or_else(|| app.default_window_icon().cloned())
        .or_else(|| tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png")).ok());
    if let Some(ic) = icon {
        builder = builder.icon(ic);
    }
    let _ = builder.build(app);
    Ok(())
}

/// 给窗口设精确尺寸的图标（单帧 ico → HICON）。
/// Tauri 默认只给系统一个 16×16 的小图标（实测 ICON_SMALL=16×16），而任务栏在 100% DPI 下按
/// 24px 绘制，explorer 把 16 拉伸到 24 就会发虚——这就是"任务栏 logo 糊"的根因。
/// 这里按任务栏/Alt+Tab 实际绘制的尺寸各给一个精确 HICON，列表按 1:1 画，不再插值。
/// 让任务栏重建按钮。explorer 不会因为之后的 WM_SETICON 去更新一个已存在的任务栏按钮：
/// 实测把图标从 16px 换成 24px（并且换成平滑圆角的帧）之后，按钮上显示的仍是旧图标，
/// 四角还留着上一版硬边帧的阶梯缺口。把窗口临时标成 WS_EX_TOOLWINDOW（任务栏移除按钮）
/// 再标回来，按钮会重新创建并重取窗口当前的 HICON。
/// 必须在窗口已显示、按钮已建好之后再调用，所以放到线程里延迟执行。
pub(crate) unsafe fn refresh_taskbar_button(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW as isize);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
}

pub(crate) unsafe fn set_exact_window_icons(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON,
    };
    const VER: u32 = 0x0003_0000; // 3.0 版图标资源
    const LR_DEFAULTCOLOR: u32 = 0x0000_0000;
    // 注意：CreateIconFromResourceEx 吃的是 RT_ICON 资源数据（不含 ICO 文件头），
    // 直接喂整个 .ico 文件字节会返回 NULL（实测）。单帧 ico = 6 字节 ICONDIR + 16 字节 DIRENTRY = 22 字节头。
    // 尺寸要对上 explorer 的绘制尺寸：量任务栏像素反推图标是 24px 画的（外框外沿到蓝块 11~12px、
    // 描边 2px），给 20px 会被放大 1.2 倍反而更糊。所以 SMALL 用 24px，BIG 给 Alt+Tab 用 32px。
    let small = &include_bytes!("../icons/icon24.ico")[22..]; // 任务栏按钮（实测绘制 24px）
    let big = &include_bytes!("../icons/icon32.ico")[22..]; // Alt+Tab / 任务视图
    let h_small = CreateIconFromResourceEx(
        small.as_ptr(),
        small.len() as u32,
        1,
        VER,
        0,
        0,
        LR_DEFAULTCOLOR,
    );
    let h_big = CreateIconFromResourceEx(
        big.as_ptr(),
        big.len() as u32,
        1,
        VER,
        0,
        0,
        LR_DEFAULTCOLOR,
    );
    if !h_small.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, h_small as isize);
    }
    if !h_big.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, h_big as isize);
    }
    // 等窗口显示、任务栏按钮建好之后，强制重建按钮让新图标生效
    // HWND 是裸指针、不实现 Send，转成 isize 传进线程
    let raw = hwnd as isize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        unsafe { refresh_taskbar_button(raw as windows_sys::Win32::Foundation::HWND) };
    });
}

fn main() {
    // 从终端 / IDE 启动时，壳进程会带 `ELECTRON_RUN_AS_NODE=1`（VS Code、DSH 把 Electron
    // 当 node 用的开关），子进程（minicard-bin）会继承 → 被点开的 Electron 应用会安静秒退。
    // 原生 Dock 那条路在 minicard-bin 的 main 里也清了一遍。
    std::env::remove_var("ELECTRON_RUN_AS_NODE");

    ensure_single_instance();
    update::cleanup_old_exes(); // 清掉上一轮自更新留下的 mini-card.old*.exe
    std::hint::black_box(VERSION_MARK); // 发布防呆标记必须真的编进 exe（见 VERSION_MARK 注释）
    let snap = data::spawn_sampler();
    let weather_snap: weather::SharedWeather = std::sync::Arc::new(std::sync::RwLock::new(None));
    let weather_seed = weather_snap.clone();

    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    // 按下才切，松开那次忽略
                    if event.state == ShortcutState::Pressed {
                        toggle_cards(app);
                    }
                })
                .build(),
        )
        // 数据 plumbing：原生主窗/原生菜单都从 State 读快照与天气
        .manage(snap)
        .manage(weather_snap)
        .manage(CardVis(AtomicBool::new(true)))
        .setup(move |app| {
            let handle = app.handle().clone();
            // P0（docs/shell-plan-v1.md §3）：壳是 settings/window 的唯一写者；cards/dock/runtime
            // 归绘制进程，壳对它们的改动一律写成 `inbox/` 意图。角色必须在第一次 Config::load
            // 之前声明，否则迁移会按 Standalone 把绘制进程的文件也写了。
            minicard_core::config::set_role(minicard_core::config::Role::Shell);
            match Config::ensure_migrated() {
                Ok(true) => mlog("配置已拆分为 settings/window/cards/dock/runtime.toml"),
                Ok(false) => {}
                Err(e) => mlog(&format!("配置迁移失败（按读到的内容继续跑）: {e}")),
            }
            // 启动时把上一轮没来得及消费的意图（绘制进程投的，改的是 settings/window）吃掉：
            // 否则「壳已退出、意图还在 inbox」的那几条永远没人处理。
            let mut cfg = Config::load();
            match cfg.poll_inbox() {
                Ok(0) => {}
                Ok(n) => {
                    mlog(&format!("启动：应用 {n} 条遗留意图"));
                    cfg = Config::load();
                }
                Err(e) => mlog(&format!("启动：遗留意图应用失败 {e}")),
            }
            // 桌面图标显隐以**注册表**为准（用户可能从桌面右键「查看→显示桌面图标」改回去过）：
            // 只把真值回写 config，不反向强推 —— 别跟用户抢这一格
            if let Some(hidden) = dock::desktop_icons_hidden() {
                if hidden != cfg.dock.hide_desktop_icons {
                    let mut c = cfg.clone();
                    c.dock.hide_desktop_icons = hidden;
                    let _ = c.save();
                }
            }
            // 主窗只有原生一条路：失败只记日志（0.1.6 起没有 WebView 可回退）
            if !native_main::start(&handle) {
                mlog("native_main::start 失败：运行时没有 WebView 主窗可回退，主界面不可用");
            }
            build_tray(app)?;

            // 按 config 拉起已启用的卡片 / Dock（minicard-bin --live 一个进程画全部）
            sync_cards(&handle, &cfg);

            // 天气：先贴上次落盘的值，再起 30 分钟轮询
            weather::spawn(weather_seed);

            // 媒体（音乐卡）：1s 轮询 SMTC；封面 Rust 缓存换曲才重读
            media::spawn();

            // 全局热键：注册 config 里存的那一组（失败不拦启动，界面里能重录）
            let _ = sync_hotkey(&handle);

            // 开机自启：以 config 为准回写注册表（exe 换路径 / 注册表被手动删过都能自愈）
            if cfg.settings.autostart != autostart_enabled() {
                let _ = autostart_apply(cfg.settings.autostart);
            }

            // 软件更新：开着「自动检查」就晚一点查一次，有新版推给原生设置页
            if cfg.settings.update_auto {
                let upd_handle = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(8));
                    let _ = tauri::async_runtime::block_on(async move {
                        match check_update(upd_handle.clone()).await {
                            Ok(info) => {
                                persist_pending_update(&info);
                                if info.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false) {
                                    let _ = upd_handle.emit("update_available", info);
                                }
                            }
                            Err(_) => {} // 自动检查失败不打扰用户（界面里手动点会给出原因）
                        }
                    });
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building mini-card");

    app.run(|_app, event| {
        // 主窗关闭（关闭到托盘）也会走 ExitRequested：这里不杀绘制进程
        //（否则「桌面的卡跟着主界面一起消失」），只在真正要退出时收。
        if let tauri::RunEvent::Exit = event {
            stop_native_cards();
        }
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            // 原生主窗是自建 Win32 窗，不进 Tauri 的窗口表：窗口表空了也会送 code=None，
            // 按「关闭到托盘」语义拒绝；托盘点「退出」走 app.exit(0)（code=Some），不受影响。
            if should_prevent_natural_exit(
                code.is_none(),
                Config::load().settings.close_to_tray,
                native_main::is_open(),
            ) {
                api.prevent_exit();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::is_shell_class_name;
    use super::should_prevent_natural_exit;

    /// 自然退出只在「原生主窗还开着」或「关闭到托盘」时拦；显式退出（code=Some）永不拦。
    #[test]
    fn prevent_natural_exit_only_for_code_none_with_main_window_alive() {
        // 托盘菜单回收：close_to_tray=false、原生主窗还开着 → 拦（P1-4）。
        assert!(should_prevent_natural_exit(true, false, true));
        // 关闭到托盘 + 原生主窗隐藏（hide，窗口还在）→ 拦（回归原行为）。
        assert!(should_prevent_natural_exit(true, true, false));
        assert!(should_prevent_natural_exit(true, true, true));
        // 什么都没有了 → 放行（真该退的时候不留幽灵进程）。
        assert!(!should_prevent_natural_exit(true, false, false));
        // 显式退出（托盘「退出」/ 更新重启走 app.exit(0)）→ 永不拦。
        assert!(!should_prevent_natural_exit(false, false, true));
        assert!(!should_prevent_natural_exit(false, true, true));
    }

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
}
