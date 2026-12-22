//! 桌面窗口/进程的一点点 Win32 胶水（Dock 的「运行中」与点击行为用）。
//!
//! 「运行中」的口径与 `src-tauri/src/dock.rs` 的 `running_set / same_app` **保持一致**：
//! 只看**可见顶层窗口**（比枚举进程准：有 UI 才算「在跑」），exe 路径小写比较，
//! 同一安装树也算同一应用（Steam 这类 launcher：条目是 Steam.exe，
//! 真正开窗的是 bin\cef\…\steamwebhelper.exe）。
//!
//! ⚠️ **点击**不走可见口径：QQ 关到托盘后所有顶层窗都是 `IsWindowVisible=false`，
//! 只看可见窗会匹配不到 → 再 ShellExecute 一个 QQ（用户报「dock 点开 QQ 还是新开 QQ」）。
//! `click` 用 `all_windows()`（含隐藏/最小化），先激活已有窗口，真没有才启动。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FlashWindowEx, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow, SwitchToThisWindow, FLASHWINFO,
    FLASHW_ALL, FLASHW_TIMERNOFG, GWL_EXSTYLE, GW_OWNER, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, WINDOWPLACEMENT, WS_EX_TOOLWINDOW,
};

// PrintWindow 在 windows crate 里被归到 Xps feature（我们只用一个函数，不值当多开一套绑定）。
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

/// `PW_RENDERFULLCONTENT`：Electron/合成窗要这个标志才画内容，否则整块黑
const PW_RENDERFULLCONTENT: u32 = 2;

fn base(p: &str) -> &str {
    p.rsplit('\\').next().unwrap_or(p)
}

/// 同一应用判定（与外壳 `same_app` 同规则）
pub fn same_app(item_key: &str, exe: &str) -> bool {
    if item_key == exe {
        return true;
    }
    let sys_like = |p: &str| p.starts_with("c:\\windows\\system32\\") || p.contains("\\windowsapps\\");
    if sys_like(item_key) && base(item_key) == base(exe) {
        return true;
    }
    if !sys_like(item_key) {
        if let Some((dir, _)) = item_key.rsplit_once('\\') {
            if dir.len() > 6
                && exe.len() > dir.len() + 1
                && exe.starts_with(dir)
                && exe.as_bytes().get(dir.len()) == Some(&b'\\')
            {
                return true;
            }
        }
    }
    false
}


/// `.lnk` → 目标路径（IShellLinkW；拿不到 = None）。带进程内缓存。
/// Dock 里 14/16 个条目是桌面快捷方式，不解析就等于「明明开着却永远不亮运行点」。
pub fn lnk_target(path: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        IPersistFile, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let key = path.to_lowercase();
    {
        let mut c = CACHE.lock().unwrap();
        let map = c.get_or_insert_with(HashMap::new);
        if let Some(v) = map.get(&key) {
            return v.clone();
        }
    }
    if !key.ends_with(".lnk") {
        return None;
    }
    let out = (|| -> Option<String> {
        unsafe {
            // 已有别的套间模型就继续用（RPC_E_CHANGED_MODE 不影响读 lnk）
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let pf: IPersistFile = link.cast().ok()?;
            pf.Load(&HSTRING::from(path), STGM_READ).ok()?;
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
            let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
            if n == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..n]))
        }
    })();
    CACHE.lock().unwrap().get_or_insert_with(Default::default).insert(key, out.clone());
    out
}

/// 运行态比对用的键：`.lnk` 先解析到目标 exe，再统一成反斜杠 + 小写（与外壳 `match_key` 同口径）
pub fn match_key(path: &str) -> String {
    let p = path.trim();
    if p.is_empty() {
        return String::new();
    }
    if p.starts_with("http") || p.contains("://") {
        return p.to_lowercase();
    }
    let target = lnk_target(p).unwrap_or_else(|| p.to_string());
    target.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn item_running(item_key: &str, running: &HashSet<String>) -> bool {
    !item_key.is_empty() && running.iter().any(|exe| exe == item_key || same_app(item_key, exe))
}

fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut n,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n as usize]).to_lowercase())
    }
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let rows = &mut *(lparam.0 as *mut Vec<(isize, String)>);
    if !IsWindowVisible(hwnd).as_bool() {
        return true.into();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != 0 {
        if let Some(exe) = exe_of(pid) {
            rows.push((hwnd.0 as isize, exe));
        }
    }
    true.into()
}

/// 可见顶层窗口 → (hwnd, exe 小写)
pub fn visible_windows() -> Vec<(isize, String)> {
    let mut rows: Vec<(isize, String)> = Vec::new();
    unsafe {
        let p = &mut rows as *mut Vec<(isize, String)>;
        let _ = EnumWindows(Some(enum_cb), LPARAM(p as isize));
    }
    rows
}

/// 「运行中」集合（Dock 的运行点用；2 秒一轮足够）
pub fn running_set() -> HashSet<String> {
    visible_windows().into_iter().map(|(_, e)| e).collect()
}

/// 条目当前是否在跑（单条便利版；批量请用 `running_set` + `item_running`）
#[allow(dead_code)]
pub fn is_running(item_path: &str) -> bool {
    item_running(&match_key(item_path), &running_set())
}

/// 一个顶层窗口的快照（**含隐藏窗**）。QQ 关到托盘时主窗 `IsWindowVisible=false`，
/// 上一版只枚举可见窗 → 匹配不到 → 回退 ShellExecute，表现为「点通知又开一个新 QQ」。
#[derive(Debug, Clone)]
struct WinRow {
    hwnd: isize,
    exe: String,
    title: String,
    class: String,
    rect: RECT,
    /// 还原后的矩形（`GetWindowPlacement().rcNormalPosition`）。
    /// 最小化窗口的 `GetWindowRect` 是 (-32000,-32000)-(…,160×28) 占位值，面积/可用性都要看这个。
    rc_normal: RECT,
    visible: bool,
    iconic: bool,
    owner: isize,
    tool: bool,
}

unsafe extern "system" fn enum_all_cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let rows = &mut *(lparam.0 as *mut Vec<(isize, u32)>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != 0 {
        rows.push((hwnd.0 as isize, pid));
    }
    true.into()
}

/// 全部顶层窗（含隐藏 / 最小化）。与 `visible_windows()` 分开：Dock 的「运行中」
/// 仍按可见口径，这里只给「点通知激活发送方」用。
fn all_windows() -> Vec<WinRow> {
    let mut raw: Vec<(isize, u32)> = Vec::new();
    unsafe {
        let p = &mut raw as *mut Vec<(isize, u32)>;
        let _ = EnumWindows(Some(enum_all_cb), LPARAM(p as isize));
    }
    let mut exe_cache: HashMap<u32, Option<String>> = HashMap::new();
    let mut out = Vec::with_capacity(raw.len());
    for (h, pid) in raw {
        let exe = exe_cache.entry(pid).or_insert_with(|| exe_of(pid)).clone();
        let Some(exe) = exe else { continue };
        let hwnd = HWND(h as *mut _);
        unsafe {
            let mut title = [0u16; 256];
            let n = GetWindowTextW(hwnd, &mut title) as usize;
            let mut class = [0u16; 256];
            let m = GetClassNameW(hwnd, &mut class) as usize;
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let _ = GetWindowPlacement(hwnd, &mut wp);
            let owner = GetWindow(hwnd, GW_OWNER).map(|x| x.0 as isize).unwrap_or(0);
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            out.push(WinRow {
                hwnd: h,
                exe,
                title: String::from_utf16_lossy(&title[..n]),
                class: String::from_utf16_lossy(&class[..m]),
                rect: r,
                rc_normal: wp.rcNormalPosition,
                visible: IsWindowVisible(hwnd).as_bool(),
                iconic: IsIconic(hwnd).as_bool(),
                owner,
                tool: ex_style & WS_EX_TOOLWINDOW.0 as isize != 0,
            });
        }
    }
    out
}

/// 窗口「真实尺寸」：最小化时 `GetWindowRect` 是 (-32000,-32000) 起的 160×28 占位值，
/// 必须用 `rcNormalPosition`，否则最小化的主窗会被当成小工具窗过滤掉（2026-11-14 现场）。
fn size_of_window(w: &WinRow) -> (i64, i64) {
    let (mut ww, mut hh) = (
        (w.rect.right - w.rect.left) as i64,
        (w.rect.bottom - w.rect.top) as i64,
    );
    if w.iconic || ww < 120 || hh < 90 {
        let (nw, nh) = (
            (w.rc_normal.right - w.rc_normal.left) as i64,
            (w.rc_normal.bottom - w.rc_normal.top) as i64,
        );
        if nw > 0 && nh > 0 {
            ww = nw;
            hh = nh;
        }
    }
    (ww, hh)
}

/// 像不像「可直接激活的主窗」：挡掉 IME/辅助窗、0×0 与小工具条（与 Dock 的 120×90 同口径）
fn usable(w: &WinRow) -> bool {
    let (ww, hh) = size_of_window(w);
    if ww < 120 || hh < 90 || w.tool {
        return false;
    }
    let c = w.class.as_str();
    !(c == "IME" || c == "MSCTFIME UI" || c.starts_with("GDI+"))
}

fn hit_keys(w: &WinRow, keys: &[String]) -> bool {
    let stem = base(&w.exe).trim_end_matches(".exe");
    keys.iter().any(|k| {
        k.len() >= 2
            && (stem == k.as_str()
                || (k.len() >= 4 && stem.contains(k.as_str()))
                || (stem.len() >= 4 && k.contains(stem)))
    })
}

fn title_hit(w: &WinRow, keys: &[String]) -> bool {
    let t = w.title.to_lowercase();
    keys.iter().any(|k| k.chars().count() >= 2 && t.contains(k.as_str()))
}

/// 在「可见 / 隐藏」这一档里挑最像主窗的：标题命中 > 无 owner > 非最小化 > 面积大。
/// QQ 现场（5 个隐藏窗）会选中 1054×695 的主面板，而不是会话窗/小工具窗。
fn score_of(w: &WinRow, keys: &[String]) -> i64 {
    let (ww, hh) = size_of_window(w);
    let area = ww.max(0) * hh.max(0);
    let title = if title_hit(w, keys) { 1_000_000_000i64 } else { 0 };
    title
        + if w.owner == 0 { 100_000_000i64 } else { 0 }
        + if !w.iconic { 10_000_000i64 } else { 0 }
        + area
}

fn pick_main<'a>(wins: &'a [WinRow], keys: &[String], want_visible: bool) -> Option<&'a WinRow> {
    let mut best: Option<(&WinRow, i64)> = None;
    for w in wins {
        if w.visible != want_visible || !usable(w) || !hit_keys(w, keys) {
            continue;
        }
        let score = score_of(w, keys);
        if best.map_or(true, |(_, s)| score > s) {
            best = Some((w, score));
        }
    }
    best.map(|(w, _)| w)
}

/// 同一档里按「像主窗」从高到低排（隐藏窗要逐个试，见 `activate_app`）
fn ranked<'a>(wins: &'a [WinRow], keys: &[String], want_visible: bool) -> Vec<&'a WinRow> {
    let mut v: Vec<(&WinRow, i64)> = wins
        .iter()
        .filter(|w| w.visible == want_visible && usable(w) && hit_keys(w, keys))
        .map(|w| (w, score_of(w, keys)))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.into_iter().map(|(w, _)| w).collect()
}

/// Dock 条目的主窗候选：**按目标 exe 路径**匹配（`same_app`：同一 exe / 同一安装树 /
/// WindowsApps 同名），不走 `hit_keys` 的「名字包含」——Dock 的显示名可能带别的应用名
/// （例：「QQ音乐」含「qq」），按名字包含匹配会把点击带到错误的实例上。
/// 打分里的标题命中只用于在**同一个应用**的多个窗口里挑主窗（用 exe 主文件名当键）。
fn pick_item<'a>(wins: &'a [WinRow], key: &str, want_visible: bool) -> Option<&'a WinRow> {
    let stem = item_stem(key);
    let title_keys: &[String] = if stem.is_empty() {
        &[]
    } else {
        std::slice::from_ref(&stem)
    };
    let mut best: Option<(&WinRow, i64)> = None;
    for w in wins {
        if w.visible != want_visible || !usable(w) || !same_app(key, &w.exe) {
            continue;
        }
        let score = score_of(w, title_keys);
        if best.map_or(true, |(_, s)| score > s) {
            best = Some((w, score));
        }
    }
    best.map(|(w, _)| w)
}

/// 同一档里按「像主窗」从高到低排（隐藏窗要逐个试，见 `activate_item`）
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn ranked_item<'a>(wins: &'a [WinRow], key: &str, want_visible: bool) -> Vec<&'a WinRow> {
    let stem = item_stem(key);
    let title_keys: &[String] = if stem.is_empty() {
        &[]
    } else {
        std::slice::from_ref(&stem)
    };
    let mut v: Vec<(&WinRow, i64)> = wins
        .iter()
        .filter(|w| w.visible == want_visible && usable(w) && same_app(key, &w.exe))
        .map(|w| (w, score_of(w, title_keys)))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.into_iter().map(|(w, _)| w).collect()
}

/// 目标 exe 的主文件名（小写、去 `.exe`）：`E:\QQ\QQ.exe` → `qq`。
/// 只给「同一应用多窗口里挑主窗」的**标题命中**打分用，不参与应用匹配。
fn item_stem(key: &str) -> String {
    base(key)
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_lowercase()
}

/// 可见窗兜底：没有「像主窗」的窗口时，按面积挑最大的可见窗 —— 保留旧行为的最小语义，
/// 避免「应用其实在跑（只有小工具条/辅助窗）却又被启动一个」。
fn pick_any_visible<'a>(wins: &'a [WinRow], key: &str) -> Option<&'a WinRow> {
    wins.iter()
        .filter(|w| w.visible && same_app(key, &w.exe))
        .max_by_key(|w| {
            let (ww, hh) = size_of_window(w);
            ww.max(0) * hh.max(0)
        })
}

/// 激活一个可见窗：已在前台就最小化（macOS 惯例），最小化的还原，其余抬到前台。
fn activate_visible(w: &WinRow) -> &'static str {
    let h = HWND(w.hwnd as *mut _);
    unsafe {
        if GetForegroundWindow() == h {
            let _ = ShowWindow(h, SW_MINIMIZE);
            minicard_shell::mlog!("dock 点击：{} 已在前台 → 最小化", w.exe);
            return "minimized";
        }
        // 最小化才 SW_RESTORE；正常可见/最大化的别还原成小窗
        let _ = ShowWindow(h, if w.iconic { SW_RESTORE } else { SW_SHOW });
    }
    let fg = raise_window(w.hwnd);
    minicard_shell::mlog!(
        "dock 点击：{} 可见窗 hwnd={} 到前台={fg}",
        w.exe,
        w.hwnd
    );
    "activated"
}

/// 抢前台四连兜底（与旧 Tauri 壳的 Dock 激活路径同口径）：
/// SetForegroundWindow → AttachThreadInput → 合成 ALT → SwitchToThisWindow；
/// 全败抬到 z 顶 + 闪任务栏。返回值 = 是否真拿到前台。
fn raise_window(hwnd: isize) -> bool {
    let h = HWND(hwnd as *mut _);
    unsafe {
        if GetForegroundWindow() == h {
            return true;
        }
        if SetForegroundWindow(h).as_bool() {
            return true;
        }
        // ① 临时把输入队列挂到前台线程上再抢
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != me {
            let _ = AttachThreadInput(me, fg_tid, true);
            let ok = SetForegroundWindow(h).as_bool();
            let _ = AttachThreadInput(me, fg_tid, false);
            if ok {
                return true;
            }
        }
        // ② 合成一次 ALT：把「最后输入事件」抢到本进程，前台锁就放行
        const VK_MENU: u8 = 0x12;
        keybd_event(VK_MENU, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_MENU, 0, KEYEVENTF_KEYUP, 0);
        if SetForegroundWindow(h).as_bool() {
            return true;
        }
        // ③ 未公开但任务栏那套一直在用
        SwitchToThisWindow(h, true);
        if GetForegroundWindow() == h {
            return true;
        }
        let _ = SetWindowPos(
            h,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let fwi = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: h,
            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        let _ = FlashWindowEx(&fwi);
        false
    }
}

/// 匹配键：应用名 / 去空格名 / AUMID（包名!AppId 拆开）/ 常见别名表
fn keys_of(app: &str, aumid: &str) -> Vec<String> {
    fn push(keys: &mut Vec<String>, s: &str) {
        let k = s.trim().to_lowercase();
        if k.chars().count() >= 2 && !keys.iter().any(|x| x == &k) {
            keys.push(k);
        }
    }
    let mut keys: Vec<String> = Vec::new();
    push(&mut keys, app);
    push(&mut keys, &app.replace(' ', ""));
    if let Some((pkg, appid)) = aumid.split_once('!') {
        push(&mut keys, appid);
        push(&mut keys, pkg.split('_').next().unwrap_or(pkg));
    } else {
        push(&mut keys, aumid);
    }
    let a = app.to_lowercase();
    for (needle, exe) in [
        ("qq", "qq"),
        ("微信", "wechat"),
        ("wechat", "wechat"),
        ("邮件", "outlook"),
        ("mail", "outlook"),
        ("outlook", "outlook"),
        ("edge", "msedge"),
        ("浏览器", "msedge"),
        ("画图", "mspaint"),
        ("paint", "mspaint"),
        ("记事本", "notepad"),
        ("notepad", "notepad"),
        ("计算器", "calculator"),
        ("calculator", "calculator"),
        ("截图", "snippingtool"),
        ("snipping", "snippingtool"),
        ("终端", "windowsterminal"),
        ("terminal", "windowsterminal"),
    ] {
        if a.contains(needle) {
            push(&mut keys, exe);
        }
    }
    keys
}

/// 通知等场景：按应用名/AUMID 找到**已在运行**的窗口并切到前台。
/// ① 可见窗（含最小化）直接用；没有才看 ② 隐藏窗（QQ 关到托盘 = 5 个 Chrome_WidgetWin_1
/// 全 IsWindowVisible=false）。②里 QQ 的会话/子窗也会隐藏，外部拉起可能只能得到一个
/// 空壳（2026-11-14 实测：720×640 只有 1 种颜色）——所以逐个「显示 + 抢前台 → 验内容」，
/// 空壳立刻藏回去，一个都不像主窗就什么都不显示。只要认领到窗口就返回 true，
/// 调用方绝不能再 ShellExecute。
pub fn activate_app(app: &str, aumid: &str) -> bool {
    let keys = keys_of(app, aumid);
    if keys.is_empty() {
        return false;
    }
    let wins = all_windows();

    // ① 可见窗：只对**最小化**的做 SW_RESTORE（别把最大化窗口还原成小窗）
    if let Some(w) = pick_main(&wins, &keys, true) {
        unsafe {
            if w.iconic {
                let _ = ShowWindow(HWND(w.hwnd as *mut _), SW_RESTORE);
            }
        }
        let fg = raise_window(w.hwnd);
        minicard_shell::mlog!("通知激活：{app} 可见窗 hwnd={} 到前台={fg}", w.hwnd);
        return true;
    }

    // ② 隐藏窗（QQ 关到托盘走这条）：按「像主窗」排序后逐个试
    let cands = ranked(&wins, &keys, false);
    if cands.is_empty() {
        return false;
    }
    for w in cands {
        unsafe {
            let cmd = if w.iconic { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(HWND(w.hwnd as *mut _), cmd);
        }
        // ⚠️ 先抢前台、再验内容（2026-11-29 实测）：挂起的隐藏窗只 SW_SHOW 时
        // PrintWindow 读到整块空白，会把真主窗误判成空壳；到前台后 Electron 才恢复绘制。
        let fg = raise_window(w.hwnd);
        // 给 Electron 一帧时间把内容画出来（实测 ~100ms 足够；点击本来就在工作线程）
        std::thread::sleep(Duration::from_millis(180));
        match paints_content(w.hwnd) {
            Some(ink) if ink < 3 => {
                unsafe {
                    let _ = ShowWindow(HWND(w.hwnd as *mut _), SW_HIDE);
                }
                minicard_shell::mlog!(
                    "通知激活：{app} 隐藏窗 hwnd={} 是空壳（墨迹 {ink}%），跳过",
                    w.hwnd
                );
            }
            ink => {
                minicard_shell::mlog!(
                    "通知激活：{app} 隐藏窗 hwnd={} 到前台={fg}（墨迹 {ink:?}%）",
                    w.hwnd
                );
                return true;
            }
        }
    }
    // 全是空壳：宁可什么都不显示，也不给用户一块黑屏，更不能借机再启动一个实例
    minicard_shell::mlog!("通知激活：{app} 只有空壳隐藏窗，放弃显示（不重开实例）");
    true
}

/// `SW_SHOW` 之后窗口里到底有没有内容：`PrintWindow(PW_RENDERFULLCONTENT)` 取样算墨迹率。
/// 空壳窗整块一个颜色（实测 1 种），QQ 主面板 >20%；低于 3% 就当空壳。
/// 返回 `None` = 量不了（尺寸异常/取不到 DC/PrintWindow 失败）→ 调用方按「有内容」处理。
fn paints_content(hwnd: isize) -> Option<u32> {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let (ww, hh) = (r.right - r.left, r.bottom - r.top);
        if ww <= 0 || hh <= 0 || ww > 4096 || hh > 4096 {
            return None;
        }
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen));
        if dc.is_invalid() {
            let _ = ReleaseDC(None, screen);
            return None;
        }
        let cleanup = |dc: HDC, dib: Option<HBITMAP>| {
            if let Some(dib) = dib {
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(dc);
            let _ = ReleaseDC(None, screen);
        };

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = ww;
        bmi.bmiHeader.biHeight = -hh; // 自上而下，省一次翻转
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            cleanup(dc, None);
            return None;
        };
        let old = SelectObject(dc, dib.into());
        let ok = PrintWindow(h, dc, PW_RENDERFULLCONTENT) != 0;
        SelectObject(dc, old);

        // 「有内容」= 取样中与主色不同的像素占比（墨迹率）。空壳窗整块一个色 → 0；
        // QQ 主面板实测 >20%。比「颜色种数」稳：抗主题色、抗边框/圆角。
        let mut ink: Option<u32> = None;
        if ok && !bits.is_null() {
            let px = std::slice::from_raw_parts(
                bits as *const u8,
                ww as usize * hh as usize * 4,
            );
            let step = ((ww as usize * hh as usize) / 40_000).max(1) * 4;
            let mut counts: HashMap<u32, u32> = HashMap::new();
            let mut total: u32 = 0;
            let mut i = 0;
            while i + 3 < px.len() {
                let key = ((px[i] >> 4) as u32) << 8
                    | ((px[i + 1] >> 4) as u32) << 4
                    | (px[i + 2] >> 4) as u32;
                *counts.entry(key).or_insert(0) += 1;
                total += 1;
                i += step;
            }
            let dominant = counts.values().copied().max().unwrap_or(0);
            ink = Some(((total - dominant) as u64 * 100 / total.max(1) as u64) as u32);
        }
        cleanup(dc, Some(dib));
        if !ok {
            return None;
        }
        ink
    }
}

/// 验收钩子：量一个窗口「有没有内容」——`Some(墨迹率 %)`；`None` = 量不了。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub fn probe_content(hwnd: isize) -> Option<u32> {
    paints_content(hwnd)
}

/// 点图标：**已在跑就切到前台**（没有前台窗口时先 restore），否则 ShellExecute 启动。
/// 返回给日志用的一句话。
///
/// 枚举**全部顶层窗（含托盘隐藏）**：QQ 关到托盘时 5 个顶层窗都是 `IsWindowVisible=false`，
/// 旧实现只看 `visible_windows()` → 匹配不到 → 再启动一个 QQ。隐藏窗先 `SW_SHOW`/`SW_RESTORE`
/// 并抢前台（挂起窗要激活后才会恢复绘制，这时验内容才准），空壳窗藏回再换下一个；
/// 全是空壳就什么都不显示，**绝不**借机再启动一个实例。
pub fn click(item_path: &str, args: &str) -> String {
    // 验收钩子：模拟「打开要很久」的条目（不真启动应用），用来量点击期间帧是否还在走
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(ms) = std::env::var("MC_DOCK_SLOW") {
        if let Ok(ms) = ms.parse::<u64>() {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            return "launched".into();
        }
    }
    let key = match_key(item_path);
    // 网址 / 文件夹 / `shell:` 这类没有可匹配的 exe：直接交给 ShellExecute
    if key.is_empty() || key.starts_with("http") || key.contains("://") || key.starts_with("shell:")
    {
        return launch_result(item_path, args);
    }
    match activate_item(&key) {
        Some(r) => r.to_string(),
        None => launch_result(item_path, args),
    }
}

fn launch_result(item_path: &str, args: &str) -> String {
    match launch(item_path, args) {
        Ok(()) => "launched".into(),
        Err(e) => format!("launch-failed: {e}"),
    }
}

/// 已有窗口 → 激活它：`Some("minimized" | "activated")`；真的没有窗口才 `None`（允许启动）。
///
/// 2026-11-30：Dock 点击**不再激活托盘态的隐藏窗**。外部 `ShowWindow` 拽出来的 Electron
/// 主窗画得出、键盘能打字，但鼠标点击全被吞（QQ 内部仍认为窗口 hidden），是个死窗；
/// Windows 原生桌面图标在应用进托盘后也是直接开新实例。所以这里没有可见窗就返回 `None`，
/// 交给 `click()` 走 `ShellExecute` 启动新实例，由 QQ 自己的单实例逻辑把窗口恢复出来。
/// `activate_app`（通知点击）仍保留隐藏窗激活逻辑，两边口径按场景各自定。
fn activate_item(key: &str) -> Option<&'static str> {
    let wins = all_windows();

    // ① 可见窗（含最小化）：与旧行为一致 —— 已在前台就最小化，否则还原 + 抢前台
    if let Some(w) = pick_item(&wins, key, true) {
        return Some(activate_visible(w));
    }
    // ①b 可见但没有「像主窗」的窗口（只有小工具条 / 无尺寸的辅助窗）：仍按旧行为激活面积最大的
    // 那个可见窗，避免「本来在跑却因为窗口太小而再启动一个实例」。
    if let Some(w) = pick_any_visible(&wins, key) {
        return Some(activate_visible(w));
    }

    // ② 只有隐藏窗（应用关到托盘）：默认不激活死窗，回 None 让 `click()` 启动新实例。
    //    需要旧的「拉起隐藏窗」行为做 A/B 时，设 MC_DOCK_ACTIVATE_HIDDEN=1。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    {
        if std::env::var("MC_DOCK_ACTIVATE_HIDDEN").is_err() {
            return None;
        }

        // ③ 旧路径（默认停用）：按「像主窗」排序后逐个拉起、验内容
        let cands = ranked_item(&wins, key, false);
        if cands.is_empty() {
            return None;
        }
        for w in cands {
            unsafe {
                let cmd = if w.iconic { SW_RESTORE } else { SW_SHOW };
                let _ = ShowWindow(HWND(w.hwnd as *mut _), cmd);
            }
            // ⚠️ 先抢前台、再验内容（2026-11-29 实测）：QQ 藏到托盘后窗口是「挂起」的，
            // 只 SW_SHOW 不激活时 PrintWindow 读到整块空白（墨迹 0%），会把它误判成空壳藏回去；
            // 到前台后 Electron 才恢复绘制（同一窗口墨迹 63%）。顺序反了 = 点了 QQ 什么都不出来。
            let fg = raise_window(w.hwnd);
            // 给 Electron 一帧时间把内容画出来（与 `activate_app` 同一口径）
            std::thread::sleep(Duration::from_millis(180));
            let mut ink_seen = None;
            if let Some(ink) = paints_content(w.hwnd) {
                if ink < 3 {
                    unsafe {
                        let _ = ShowWindow(HWND(w.hwnd as *mut _), SW_HIDE);
                    }
                    minicard_shell::mlog!(
                        "dock 点击：{key} 隐藏窗 hwnd={} 是空壳（墨迹 {ink}%），跳过",
                        w.hwnd
                    );
                    continue;
                }
                ink_seen = Some(ink);
            }
            minicard_shell::mlog!(
                "dock 点击：{key} 隐藏窗 hwnd={} 已显示并到前台={fg}（墨迹 {ink_seen:?}%）",
                w.hwnd
            );
            return Some("activated");
        }
        // 全是空壳：宁可什么都不显示，也不能借机再启动一个实例（同 `activate_app`）
        minicard_shell::mlog!("dock 点击：{key} 只有空壳隐藏窗，放弃显示（不重开实例）");
        return Some("activated");
    }
    #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
    {
        None
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 与外壳 `dock::launch` 同一条路径（ShellExecuteW "open"）
pub fn launch(path: &str, args: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    if path.trim().is_empty() {
        return Err("路径为空".into());
    }
    let op = wide("open");
    let file = wide(path);
    let params = if args.trim().is_empty() { Vec::new() } else { wide(args) };
    let r = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(op.as_ptr()),
            windows::core::PCWSTR(file.as_ptr()),
            if params.is_empty() {
                windows::core::PCWSTR::null()
            } else {
                windows::core::PCWSTR(params.as_ptr())
            },
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = r.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW 返回 {code}（≤32 = 失败）"))
    }
}


/// 在资源管理器里选中该文件（右键菜单「打开所在文件夹」）
pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let p = path.replace('/', "\\");
    if p.trim().is_empty() || p.starts_with("http") || p.contains("://") {
        return Err("网址没有所在文件夹".into());
    }
    // .lnk 先解析到真实目标：直接 select 一个快捷方式会让资源管理器跳到桌面
    let target = lnk_target(&p).unwrap_or(p);
    let args = format!("/select,\"{target}\"");
    let op = wide("open");
    let file = wide("explorer.exe");
    let params = wide(&args);
    let r = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(op.as_ptr()),
            windows::core::PCWSTR(file.as_ptr()),
            windows::core::PCWSTR(params.as_ptr()),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = r.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW 返回 {code}"))
    }
}


/// 「添加应用」用的系统文件选择框（comdlg32 的 GetOpenFileNameW，同步阻塞）
pub fn pick_exe() -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = "程序 (*.exe;*.lnk)\0*.exe;*.lnk\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "选择要添加到 Dock 的程序\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: windows::core::PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if !ok.as_bool() {
        return None;
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
    if n == 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

/// 唤出迷你卡片主窗（Dock 右键「Dock 设置」走这条，不需要跟外壳加 IPC）
pub fn raise_main_window() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    unsafe {
        let Ok(h) = FindWindowW(
            windows::core::w!("Tauri Window"),
            windows::core::w!("Mini Card"),
        ) else {
            return false;
        };
        let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(h);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 同一安装树算同一应用() {
        // Steam：条目是 Steam.exe，开窗的是 bin\cef\...\steamwebhelper.exe
        assert!(same_app(
            "g:\\steam\\steam.exe",
            "g:\\steam\\bin\\cef\\cef.win7\\steamwebhelper.exe"
        ));
        // 系统目录只认文件名（Win11 记事本在 WindowsApps 里）
        assert!(same_app(
            "c:\\windows\\system32\\notepad.exe",
            "c:\\program files\\windowsapps\\notepad\\notepad.exe"
        ));
        // 不同目录的同名 exe 不算
        assert!(!same_app("c:\\a\\notepad.exe", "c:\\b\\notepad.exe"));
    }

    /// 真机：桌面一定有可见顶层窗口（explorer 等），集合不该是空的
    #[test]
    fn 真机可见窗口集合非空() {
        let set = running_set();
        assert!(!set.is_empty(), "可见窗口集合为空 → 运行点永远点不亮");
        assert!(set.iter().any(|e| e.ends_with("explorer.exe")), "连 explorer 都没有？");
    }

    /// 真机：桌面快捷方式能解析出目标 exe（拿不到 → 运行点永远是灭的）
    #[test]
    fn 快捷方式解析到_exe() {
        let lnk = "C:\\Users\\Public\\Desktop\\微信.lnk";
        if !std::path::Path::new(lnk).exists() {
            return; // 机器上没有就跳过
        }
        let t = lnk_target(lnk).expect("IShellLinkW 解析失败");
        assert!(t.to_lowercase().ends_with(".exe"), "{t}");
        assert!(std::path::Path::new(&t).exists(), "目标不存在：{t}");
    }

    #[test]
    fn 运行点判定() {
        let mut set = HashSet::new();
        set.insert("c:\\program files\\wechat\\wechat.exe".to_string());
        assert!(item_running("c:\\program files\\wechat\\wechat.exe", &set));
        assert!(!item_running("c:\\other\\wechat.exe", &set));
        assert!(!item_running("", &set));
    }

    /// 真机手测：QQ 关到托盘（窗口全隐藏）时，点通知应把已有主窗拉起来而不是再开一个。
    /// 默认 ignore（会改变前台窗口，需要人手把 QQ 藏回托盘）。
    #[test]
    #[ignore = "会真的把 QQ 拉到前台"]
    fn qq已有窗口激活() {
        assert!(activate_app("QQ", "QQ"), "没找到运行中的 QQ 窗口");
    }

    fn row(
        hwnd: isize,
        exe: &str,
        title: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        visible: bool,
        iconic: bool,
        owner: isize,
    ) -> WinRow {
        let rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        WinRow {
            hwnd,
            exe: exe.to_string(),
            title: title.to_string(),
            class: "Chrome_WidgetWin_1".to_string(),
            rect,
            rc_normal: rect,
            visible,
            iconic,
            owner,
            tool: false,
        }
    }

    /// 最小化窗口的 GetWindowRect 是占位值（160×28），必须按 rcNormalPosition 判可用
    #[test]
    fn 最小化主窗仍然可用() {
        let keys = keys_of("QQ", "QQ");
        let mut min = row(
            400,
            r"e:\qq\qq.exe",
            "QQ",
            -32000,
            -32000,
            160,
            28,
            true,
            true,
            0,
        );
        min.rc_normal = RECT {
            left: 434,
            top: 199,
            right: 1488,
            bottom: 894,
        };
        let wins = vec![
            min,
            // 隐藏的会话窗：不该在「可见档」里被选到
            row(401, r"e:\qq\qq.exe", "QQ", 600, 236, 720, 640, false, false, 0),
        ];
        let hit = pick_main(&wins, &keys, true).expect("最小化的主窗应可用");
        assert_eq!(hit.hwnd, 400);
        assert!(pick_main(&wins, &keys, false).unwrap().hwnd == 401);
    }

    /// 隐藏窗逐个试：主面板（面积大）排在会话窗前面
    #[test]
    fn 隐藏窗按像主窗排序() {
        let keys = keys_of("QQ", "QQ");
        let wins = vec![
            row(500, r"e:\qq\qq.exe", "QQ", 600, 236, 720, 640, false, false, 0),
            row(501, r"e:\qq\qq.exe", "QQ", 434, 199, 1054, 695, false, false, 0),
            row(502, r"e:\qq\qq.exe", "QQ", 959, 555, 48, 39, false, false, 0),
        ];
        let order: Vec<isize> = ranked(&wins, &keys, false).iter().map(|w| w.hwnd).collect();
        assert_eq!(order, vec![501, 500], "小工具窗被可用性过滤，主面板排第一");
    }

    /// 2026-11-14 现场：QQ 关托盘时 5 个 Chrome_WidgetWin_1 全隐藏；主面板 1054×695。
    /// 修复前只枚举可见窗 → 找不到 → ShellExecute 再开一个 QQ；修复后应选中隐藏主窗。
    #[test]
    fn 隐藏主窗按标题与面积选中() {
        let keys = keys_of("QQ", "QQ");
        let wins = vec![
            row(100, r"e:\qq\qq.exe", "QQ", 560, 256, 800, 600, false, false, 0),
            row(101, r"e:\qq\qq.exe", "QQ", 434, 199, 1054, 695, false, false, 0),
            row(102, r"e:\qq\qq.exe", "QQ", 959, 555, 48, 39, false, false, 0),
            row(103, r"e:\other\wechat.exe", "微信", 0, 0, 1920, 1080, false, false, 0),
        ];
        let hit = pick_main(&wins, &keys, false).expect("应找到隐藏主窗");
        assert_eq!(hit.hwnd, 101, "应选面积最大的 1054×695 主面板");
        // 可见档里没有 → 旧逻辑确实会漏（这正是 bug 的入口）
        assert!(pick_main(&wins, &keys, true).is_none());
    }

    /// 标题命中优先于纯面积（避免把标题为空的窗口/会话窗当主窗）
    #[test]
    fn 标题命中优先于面积() {
        let keys = keys_of("QQ", "QQ");
        let wins = vec![
            row(200, r"e:\qq\qq.exe", "", 0, 0, 1600, 900, false, false, 0),
            row(201, r"e:\qq\qq.exe", "QQ", 0, 0, 300, 200, false, false, 0),
        ];
        assert_eq!(pick_main(&wins, &keys, false).unwrap().hwnd, 201);
    }

    /// 可见窗与隐藏窗分两档选：可见档不得把隐藏窗选进来（保持旧行为）
    #[test]
    fn 可见与隐藏分档() {
        let keys = keys_of("QQ", "QQ");
        let wins = vec![
            row(300, r"e:\qq\qq.exe", "QQ", 0, 0, 500, 400, true, false, 0),
            row(301, r"e:\qq\qq.exe", "QQ", 0, 0, 1054, 695, false, false, 0),
        ];
        assert_eq!(pick_main(&wins, &keys, true).unwrap().hwnd, 300);
        assert_eq!(pick_main(&wins, &keys, false).unwrap().hwnd, 301);
    }

    /// 应用名 / AUMID / 别名表都能产出匹配键（QQ 的 AUMID 实测就是 "QQ"）
    #[test]
    fn 匹配键覆盖应用名与_aumid() {
        let k = keys_of("QQ", "QQ");
        assert!(k.iter().any(|x| x == "qq"), "{k:?}");
        let k = keys_of("WeChat", "Tencent.WeChat_8wekyb3d8bbwe!App");
        assert!(k.iter().any(|x| x == "wechat"), "{k:?}");
        assert!(k.iter().any(|x| x == "tencent.wechat"), "{k:?}");
        assert!(!keys_of("", "").iter().any(|x| x.is_empty()));
    }

    /// Dock 点击：QQ 关到托盘（顶层窗全隐藏）时按**目标 exe** 选主窗 —— 旧实现只枚举
    /// 可见窗，匹配不到就 ShellExecute，于是「点开 QQ 还是新开 QQ」（2026-11-29 用户报）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 点图标优先激活隐藏主窗() {
        let key = r"e:\qq\qq.exe";
        let wins = vec![
            row(800, r"e:\qq\qq.exe", "QQ", 560, 256, 800, 600, false, false, 0),
            row(801, r"e:\qq\qq.exe", "QQ", 434, 199, 1054, 695, false, false, 0),
            row(802, r"e:\qq\qq.exe", "QQ", 959, 555, 48, 39, false, false, 0),
            row(803, r"d:\other\qq.exe", "QQ", 0, 0, 1200, 800, false, false, 0),
        ];
        assert!(
            pick_item(&wins, key, true).is_none(),
            "全隐藏时可见档必然是空的（就是旧实现的漏点）"
        );
        let order: Vec<isize> = ranked_item(&wins, key, false)
            .iter()
            .map(|w| w.hwnd)
            .collect();
        assert_eq!(
            order,
            vec![801, 800],
            "主面板第一；小工具窗被可用性过滤；别的目录的同名 exe 不进候选"
        );
    }

    /// Dock 点击按「同一安装树」认窗口（Steam 的 helper 在子目录），别把别的安装当成自己
    #[test]
    fn 点图标按安装树匹配窗口() {
        let steam = r"g:\steam\steam.exe";
        let wins = vec![
            row(
                900,
                r"g:\steam\bin\cef\cef.win7\steamwebhelper.exe",
                "Steam",
                0,
                0,
                1200,
                800,
                true,
                false,
                0,
            ),
            row(901, r"d:\steam\steam.exe", "Steam", 0, 0, 1000, 700, true, false, 0),
        ];
        assert_eq!(
            pick_item(&wins, steam, true).unwrap().hwnd,
            900,
            "同一安装树的 helper 窗要认"
        );
        assert!(
            pick_item(&wins[1..], steam, true).is_none(),
            "不同安装树的同名 exe 不算"
        );
        assert_eq!(item_stem(steam), "steam");
        assert_eq!(item_stem(r"E:\QQ\QQ.EXE"), "qq", "扩展名大小写都要去掉");
        assert_eq!(item_stem(""), "");
    }

    /// 只有小工具窗（都过不了「像主窗」门槛）时，也要按可见兜底认领 —— 别因为窗口太小
    /// 就判「没在跑」再启动一个实例。
    #[test]
    fn 只有小窗时也不误启动() {
        let key = r"e:\tool\clip.exe";
        let wins = vec![
            row(950, r"e:\tool\clip.exe", "Clip", 0, 0, 48, 39, true, false, 0),
            row(951, r"e:\tool\clip.exe", "Clip", 0, 0, 100, 80, true, false, 0),
            row(952, r"e:\tool\clip.exe", "Clip", 0, 0, 800, 600, false, false, 0),
        ];
        assert!(
            pick_item(&wins, key, true).is_none(),
            "两个可见窗都太小，过不了可用性过滤"
        );
        let w = pick_any_visible(&wins, key).expect("仍有可见窗 → 不该回退启动");
        assert_eq!(w.hwnd, 951, "兜底按面积挑最大的可见窗");
        assert!(
            pick_any_visible(&wins[2..], key).is_none(),
            "只剩隐藏窗时兜底也不该命中"
        );
    }
}
