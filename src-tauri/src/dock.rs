//! Dock 外壳后端：条目图标入口 / 启动 / 运行态窗口枚举胶水。
//!
//! 纯规则（路径/URL 规范化、`.lnk` 目标+参数解析缓存、`same_app` 系统别名/安装树、
//! `match_key`/`item_running`）统一由 `minicard_core::dock_backend` 提供。
//! 普通文件/`.lnk` 图标与自绘进程共用 `minicard_core::icon_cache::ensure_file_icon` 的
//! `PrivateExtractIconsW` 唯一提取器和同一套缓存新鲜度/最小尺寸（≥96px、>4096 字节）规则；
//! 本模块只保留外壳专属分支（用户自定义 `item.icon`、回收站 stock icon、URL/空路径）以及
//! 窗口枚举、FFI 守卫、激活/最小化、注册表桌面图标开关等 Win32 胶水。
//! · 启动：ShellExecuteW（返回值 >32 = 成功）。
//! · 运行态：EnumWindows 可见顶层窗口（过滤 tool window / DWM cloaked；最小化仍算 —— 与任务栏同口径）。

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use crate::config::DockItem;
#[cfg(test)]
pub use minicard_core::dock_backend::same_app;
pub use minicard_core::dock_backend::{
    is_url, item_running, lnk_target, match_key, match_key_with, normalize_path, resolve_lnk,
    win_path,
};
use minicard_core::icon_cache::ensure_file_icon;
use windows_sys::Win32 as ws;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 条目图标（PNG 路径）。
/// · `item.icon` 非空且文件存在 → 直接用（用户自定义）
/// · 内置回收站 → 系统 stock icon（空桶/满桶槽位，独立键空间）
/// · URL / 空路径 → None（原生端落首字母色块）
/// · 普通文件/`.lnk` → 共享 `ensure_file_icon`：缓存须新鲜且 ≥96px、>4096 字节，否则用
///   `PrivateExtractIconsW` 唯一提取器重提（`PrivateExtractIconsW` 吃不了 `.lnk`，内部先解析到目标 exe）
pub fn ensure_icon(item: &DockItem) -> Option<PathBuf> {
    if !item.icon.is_empty() {
        let p = PathBuf::from(&item.icon);
        if p.exists() {
            return Some(p);
        }
    }
    // 内置回收站（2026-12-15）：不是磁盘文件，图标由共享内核从系统外壳取（满桶/空桶随当前状态）
    if item.is_recycle_bin() {
        return minicard_core::recycle::ensure_icon(minicard_core::recycle::is_full());
    }
    // 打包/商店应用（Appx / MSIX，例如 OpenAI.Codex）：条目路径是 shell:AppsFolder\<AUMID>，
    // 没有磁盘 exe 可提取，走 AUMID 专用缓存与 shell 图像工厂。
    if let Some(aumid) = minicard_core::icon_cache::aumid_from_shell_path(&item.path) {
        return minicard_core::icon_cache::ensure_aumid_icon(aumid).ok();
    }
    if is_url(&item.path) || item.path.trim().is_empty() {
        return None;
    }
    ensure_file_icon(&item.path).ok()
}

/// ShellExecuteW 启动条目（exe / lnk / 文件夹 / URL）
pub fn launch(item: &DockItem) -> Result<(), String> {
    if item.path.trim().is_empty() {
        return Err("路径为空".into());
    }
    // 内置回收站：用系统外壳打开（与桌面 Dock 左键 / 右键「打开回收站」同一条路）
    if item.is_recycle_bin() {
        return minicard_core::recycle::open();
    }
    let op = wide("open");
    let file = wide(&item.path);
    let params: Vec<u16> = if item.args.trim().is_empty() {
        Vec::new()
    } else {
        wide(&item.args)
    };
    let r = unsafe {
        ws::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            if params.is_empty() {
                std::ptr::null()
            } else {
                params.as_ptr()
            },
            std::ptr::null(),
            ws::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    let code = r as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW 返回 {code}（≤32 = 失败）"))
    }
}

#[allow(dead_code)]
unsafe fn proc_exe(pid: u32) -> String {
    use ws::System::Threading as th;
    let h = th::OpenProcess(th::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return String::new();
    }
    let mut buf = vec![0u16; 1024];
    let mut sz = buf.len() as u32;
    let ok = th::QueryFullProcessImageNameW(h, th::PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut sz);
    ws::Foundation::CloseHandle(h);
    if ok == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..sz as usize])
}

// ─── C 段：条目标识 / 显示名 / 打开所在文件夹 / 桌面图标显隐 ───

const EXPLORER_ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const HIDE_ICONS: &str = "HideIcons";

/// 读注册表真值：`Some(true)` = 桌面图标被隐藏。桌面右键「查看→显示桌面图标」改过之后，
/// 这里读到的才是实情（界面开关按它显示，别按我们自己的 config）
pub fn desktop_icons_hidden() -> Option<bool> {
    use ws::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    };
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let st = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(EXPLORER_ADV).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if st != 0 {
            return None;
        }
        let name = wide(HIDE_ICONS);
        let mut ty: u32 = 0;
        let mut data: u32 = 0;
        let mut len: u32 = 4;
        let st = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            &mut data as *mut u32 as *mut u8,
            &mut len,
        );
        RegCloseKey(hkey);
        if st != 0 {
            return Some(false); // 值不在 = 显示桌面图标（系统默认）
        }
        Some(data != 0)
    }
}

/// 设桌面图标显隐：写 `HKCU\...\Explorer\Advanced\HideIcons` + 通知外壳刷新。
/// ⚠️ 两个实测坑：① 只写注册表不生效，必须补发 `WM_COMMAND 0x7402`；
/// ② 这条消息是**开关语义**（真机上 0x7402 发给 DefView 本体才动，发给父窗 Progman/WorkerW 没反应），
/// 所以先读当前真值，状态真变了才发一次 —— 否则会把用户现有状态翻个面
pub fn set_desktop_icons(hide: bool) -> Result<(), String> {
    use ws::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_DWORD, REG_OPTION_NON_VOLATILE,
    };
    let cur = desktop_icons_hidden().unwrap_or(false);
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let mut disp: u32 = 0;
        let st = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(EXPLORER_ADV).as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        );
        if st != 0 {
            return Err(format!("打开注册表失败（错误码 {st}）"));
        }
        let name = wide(HIDE_ICONS);
        let val: u32 = if hide { 1 } else { 0 };
        let bytes = val.to_le_bytes();
        let st = RegSetValueExW(hkey, name.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
        RegCloseKey(hkey);
        if st != 0 {
            return Err(format!("写入 HideIcons 失败（错误码 {st}）"));
        }
    }
    if cur != hide {
        refresh_desktop_icons();
    }
    Ok(())
}

/// 通知外壳刷新桌面层：把 `WM_COMMAND 0x7402` 发给 `SHELLDLL_DefView` **本体**
/// （Progman 下没有就翻 WorkerW：壁纸幻灯片模式会把 DefView 挪走）。
/// 实测：发给父窗 Progman / WorkerW 不动，发给 DefView 才切换
fn refresh_desktop_icons() {
    use ws::UI::WindowsAndMessaging as wam;
    const WM_COMMAND: usize = 0x0111;
    const TOGGLE_DESKTOP_ICONS: usize = 0x7402;
    unsafe {
        let progman = wam::FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        let mut view: ws::Foundation::HWND = std::ptr::null_mut();
        if !progman.is_null() {
            view = wam::FindWindowExW(
                progman,
                std::ptr::null_mut(),
                wide("SHELLDLL_DefView").as_ptr(),
                std::ptr::null(),
            );
        }
        if view.is_null() {
            for top in top_level_of_class("WorkerW") {
                let v = wam::FindWindowExW(
                    top,
                    std::ptr::null_mut(),
                    wide("SHELLDLL_DefView").as_ptr(),
                    std::ptr::null(),
                );
                if !v.is_null() {
                    view = v;
                    break;
                }
            }
        }
        if view.is_null() {
            return;
        }
        let mut out: usize = 0;
        wam::SendMessageTimeoutW(
            view,
            WM_COMMAND as u32,
            TOGGLE_DESKTOP_ICONS,
            0,
            wam::SMTO_ABORTIFHUNG,
            1500,
            &mut out,
        );
    }
}

/// 顶层窗口里指定类名的句柄（Progman / WorkerW 都要挑，DefView 的位置随系统版本与壁纸模式变）
fn top_level_of_class(class: &str) -> Vec<ws::Foundation::HWND> {
    let mut out: Vec<ws::Foundation::HWND> = Vec::new();
    unsafe {
        let ptr = &mut out as *mut Vec<ws::Foundation::HWND>;
        ws::UI::WindowsAndMessaging::EnumWindows(Some(class_enum_cb), ptr as isize);
    }
    let want = wide(class);
    out.into_iter()
        .filter(|h| {
            let mut buf = [0u16; 64];
            let n = unsafe {
                ws::UI::WindowsAndMessaging::GetClassNameW(*h, buf.as_mut_ptr(), buf.len() as i32)
            };
            n > 0 && buf[..n as usize] == want[..n as usize]
        })
        .collect()
}

unsafe fn class_enum_cb_inner(
    hwnd: ws::Foundation::HWND,
    lparam: ws::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    crate::ffi_test::hit("dock.class_enum");
    let out = &mut *(lparam as *mut Vec<ws::Foundation::HWND>);
    out.push(hwnd);
    1
}

/// FFI 守卫（A1）：EnumWindows 的调用栈是 system → user32 → 本回调；panic 必须在回调内拦。
unsafe extern "system" fn class_enum_cb(
    hwnd: ws::Foundation::HWND,
    lparam: ws::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        class_enum_cb_inner(hwnd, lparam)
    })) {
        Ok(r) => r,
        Err(_) => {
            crate::mlog("dock::class_enum_cb panic 已拦截");
            1
        }
    }
}

// ─── D 段：运行态（EnumWindows）+ 激活/最小化 ───

/// 可见顶层窗口 → (hwnd, exe 小写)。D1 的「运行中」与 D2 的「找目标窗口」共用同一份枚举
fn visible_windows() -> Vec<(isize, String)> {
    let mut rows: Vec<(isize, String)> = Vec::new();
    unsafe {
        let ptr = &mut rows as *mut Vec<(isize, String)>;
        ws::UI::WindowsAndMessaging::EnumWindows(Some(enum_win_cb), ptr as isize);
    }
    rows
}

unsafe fn enum_win_cb_inner(
    hwnd: ws::Foundation::HWND,
    lparam: ws::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    crate::ffi_test::hit("dock.enum_win");
    use ws::UI::WindowsAndMessaging as wam;
    let rows = &mut *(lparam as *mut Vec<(isize, String)>);
    if wam::IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let ex = wam::GetWindowLongW(hwnd, wam::GWL_EXSTYLE) as u32;
    if ex & wam::WS_EX_TOOLWINDOW != 0 {
        return 1;
    }
    let mut cloaked: u32 = 0;
    let hr = ws::Graphics::Dwm::DwmGetWindowAttribute(
        hwnd,
        ws::Graphics::Dwm::DWMWA_CLOAKED as u32,
        &mut cloaked as *mut u32 as *mut c_void,
        4,
    );
    if hr >= 0 && cloaked != 0 {
        return 1;
    }
    let mut pid = 0u32;
    wam::GetWindowThreadProcessId(hwnd, &mut pid);
    let mut exe = proc_exe(pid);
    // UWP / MSIX：顶层窗是 ApplicationFrameWindow，属于 ApplicationFrameHost.exe；
    // 真正跑 App 的进程挂在它的子窗 `Windows.UI.Core.CoreWindow` 上。
    if is_frame_window(hwnd) {
        let child = wam::FindWindowExW(
            hwnd,
            std::ptr::null_mut(),
            windows_sys::w!("Windows.UI.Core.CoreWindow"),
            std::ptr::null(),
        );
        if !child.is_null() {
            let mut cpid = 0u32;
            wam::GetWindowThreadProcessId(child, &mut cpid);
            let cexe = proc_exe(cpid);
            if !cexe.is_empty() {
                exe = cexe;
            }
        }
    }
    if !exe.is_empty() {
        rows.push((hwnd as isize, exe.to_lowercase()));
    }
    1
}

/// FFI 守卫（A1）：窗口枚举途中任何 panic 都拦住并继续枚举，不跨 `extern "system"`。
unsafe extern "system" fn enum_win_cb(
    hwnd: ws::Foundation::HWND,
    lparam: ws::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        enum_win_cb_inner(hwnd, lparam)
    })) {
        Ok(r) => r,
        Err(_) => {
            crate::mlog("dock::enum_win_cb panic 已拦截");
            1
        }
    }
}

/// 顶层窗是不是 UWP 的宿主框（`ApplicationFrameWindow`）
fn is_frame_window(hwnd: ws::Foundation::HWND) -> bool {
    use ws::UI::WindowsAndMessaging as wam;
    let mut buf = [0u16; 64];
    let n = unsafe { wam::GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..n as usize]);
    cls == "ApplicationFrameWindow"
}

/// 运行中应用集合（exe 小写路径）—— D1 轮询的数据源
pub fn running_set() -> std::collections::HashSet<String> {
    visible_windows().into_iter().map(|(_, exe)| exe).collect()
}


#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::icon_cache::fnv1a_hex;

    #[test]
    fn path_normalize_and_url() {
        assert_eq!(win_path("C:/a/b.exe"), "C:\\a\\b.exe");
        assert_eq!(normalize_path("C:/A/B.exe"), "c:\\a\\b.exe");
        assert!(is_url("https://example.com"));
        assert!(is_url("HTTP://x"));
        assert!(!is_url("C:\\x.exe"));
        assert_eq!(fnv1a_hex("a"), fnv1a_hex("a"));
        assert_ne!(fnv1a_hex("a"), fnv1a_hex("b"));
    }

    #[test]
    fn app_match_rules() {
        // 普通应用：全路径相等才算运行中
        assert!(same_app("c:\\a\\b.exe", "c:\\a\\b.exe"));
        assert!(!same_app("c:\\a\\b.exe", "d:\\a\\b.exe"));
        // 系统应用别名（Win11 记事本：System32 转发器 vs WindowsApps 真身）按文件名认
        assert!(same_app(
            "c:\\windows\\system32\\notepad.exe",
            "c:\\program files\\windowsapps\\microsoft.windowsnotepad_x\\notepad\\notepad.exe"
        ));
        assert!(same_app(
            "c:\\program files\\windowsapps\\x\\app.exe",
            "c:\\program files\\windowsapps\\y\\app.exe"
        ));
        // 但普通目录下同名不算（别把别的 chrome 当自己）
        assert!(!same_app("d:\\tools\\a\\app.exe", "d:\\tools\\b\\app.exe"));

        // 同一安装树：launcher 型（Steam 条目 Steam.exe，窗口是 bin\\cef\\…\\steamwebhelper.exe）
        assert!(same_app(
            "g:\\steam\\steam.exe",
            "g:\\steam\\bin\\cef\\cef.win64\\steamwebhelper.exe"
        ));
        // 前缀必须落在目录边界上（d:\\ab 不能认成 d:\\a 里的）
        assert!(!same_app("d:\\a\\b.exe", "d:\\ab\\c.exe"));
        // 系统目录**不参与**同一安装树（否则 System32 下任何进程都能认成记事本）
        assert!(!same_app(
            "c:\\windows\\system32\\notepad.exe",
            "c:\\windows\\system32\\cmd.exe"
        ));
        assert!(same_app(
            "c:\\windows\\system32\\notepad.exe",
            "c:\\windows\\system32\\notepad.exe"
        ));
    }

    #[test]
    fn item_running_uses_match_rules() {
        let mut set = std::collections::HashSet::new();
        set.insert("c:\\program files\\windowsapps\\x\\notepad\\notepad.exe".to_string());
        assert!(item_running("c:\\windows\\system32\\notepad.exe", &set));
        assert!(!item_running("c:\\other\\notepad.exe", &set));
        assert!(!item_running("", &set));
    }

    #[test]
    fn ensure_icon_keeps_custom_icon_and_rejects_url_or_empty_before_cache() {
        let custom = std::env::temp_dir().join(format!(
            "mc_dock_custom_icon_{}_{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&custom, b"fixture").unwrap();
        let item = DockItem {
            path: "https://example.com/should-not-be-used".into(),
            icon: custom.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert_eq!(ensure_icon(&item), Some(custom.clone()));
        let _ = std::fs::remove_file(&custom);
        // 自定义图标路径不存在时落回普通分支：URL/空路径仍返回 None。
        let missing_icon = DockItem {
            path: "https://example.com/app".into(),
            icon: custom.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert_eq!(ensure_icon(&missing_icon), None);
        assert_eq!(
            ensure_icon(&DockItem {
                path: "   ".into(),
                ..Default::default()
            }),
            None
        );
    }

    /// 可注入 panic：两个 EnumWindows 类回调各自在回调内吞掉 panic，返回继续枚举。
    #[test]
    fn injected_panics_in_dock_enum_callbacks_are_contained() {
        crate::ffi_test::arm("dock.class_enum");
        assert_eq!(
            unsafe { class_enum_cb(std::ptr::null_mut(), 0) },
            1
        );
        crate::ffi_test::arm("dock.enum_win");
        assert_eq!(unsafe { enum_win_cb(std::ptr::null_mut(), 0) }, 1);
    }
}
