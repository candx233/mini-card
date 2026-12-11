#![windows_subsystem = "windows"]

//! mini-card 主界面 + 桌面卡片窗口（Tauri 2 迁移版）
//! 配置与 egui 版共用同一份 config.toml；卡片 = 无边框透明小窗，
//! 玻璃靠 WCA Acrylic（失焦不掉，DWM backdrop 失焦会回白——实测），
//! 数据靠 1s 采样线程 emit 推送。

// 配置与采样快照已抽到 `native/minicard-core`（自绘卡进程共用同一份实现）。
// `pub use` 而不是 `mod`：`crate::config::…` / `crate::data::…` 的引用一处都不用改。
pub use minicard_core::{config, data};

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
mod dock_drop;
mod guide;
#[cfg(debug_assertions)]
mod mainui_spike;
mod media;
mod native_main;
mod tray_menu;
mod update;
mod weather;

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicIsize, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};
use std::sync::Mutex;

use config::{CardInstance, CardKind, Config, ZOrder};
use data::{DataSnapshot, SharedSnap};
use raw_window_handle::HasWindowHandle;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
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

fn card_label(id: &str) -> String {
    format!("card-{id}")
}

/* ─────────── 位置落盘节流（拖动中的 Moved 是一像素一枪） ─────────── */

/// 拖动时 `WindowEvent::Moved` 每个鼠标采样都来一次（60~125Hz）。原来每条都
/// `Config::load()`（读盘 + TOML 解析）+ `cfg.save()`（整份 5KB 覆写盘，还会被杀软
/// 实时扫描一遍）—— 位置只对「松手之后」有意义，前面那些写入全是白费 IO。
/// 这里把落盘节流到 250ms 一次，并保证最后一次改动一定补写（拖完立刻退出也不丢位置）。
const POS_FLUSH_MS: u64 = 250;

enum PosUpdate {
    Card {
        id: String,
        pos: [f32; 2],
    },
    /// Dock：已经换算成 config 口径（cx = 条中心 x / y = 虚拟 92 框上沿）
    Dock {
        cx: f32,
        y: f32,
    },
}

static POS_Q: Mutex<Vec<PosUpdate>> = Mutex::new(Vec::new());
static POS_FLUSH_ARMED: AtomicBool = AtomicBool::new(false);

/// 记一次待落盘的位置。同一个 id 多次入队 = 后写的赢（队列按到达顺序应用）。
fn queue_pos(u: PosUpdate) {
    // ⚠️ 置位与入队必须在同一把锁里：分开做的话「线程刚取空批并退出 → 这枪又入队」会把
    // 最后一次位置留在队列里再也不落盘（拖完立刻关机就丢了）。
    let spawn = {
        let Ok(mut q) = POS_Q.lock() else { return };
        let spawn = !POS_FLUSH_ARMED.swap(true, Ordering::Relaxed);
        q.push(u);
        spawn
    };
    if !spawn {
        return;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(POS_FLUSH_MS));
        let (batch, more) = {
            let Ok(mut q) = POS_Q.lock() else { return };
            let b = std::mem::take(&mut *q);
            let more = !q.is_empty();
            if !more {
                POS_FLUSH_ARMED.store(false, Ordering::Relaxed);
            }
            (b, more)
        };
        flush_pos(batch);
        if !more {
            break;
        }
    });
}

/// 把一批位置写进盘上的 config（一次 load + 一次 save）。
fn flush_pos(batch: Vec<PosUpdate>) {
    if batch.is_empty() {
        return;
    }
    let mut cfg = Config::load();
    for u in batch {
        match u {
            PosUpdate::Card { id, pos } => {
                if let Some(c) = cfg.cards.iter_mut().find(|c| c.id == id) {
                    c.pos = pos;
                }
            }
            PosUpdate::Dock { cx, y } => {
                cfg.dock.cx = cx;
                cfg.dock.y = y;
            }
        }
    }
    let _ = cfg.save();
}

/// 退出前把队列里没写完的位置补上（否则节流窗口里退出 = 最后一次拖动白拖）。
fn flush_pos_now() {
    let batch = match POS_Q.lock() {
        Ok(mut q) => {
            POS_FLUSH_ARMED.store(false, Ordering::Relaxed);
            std::mem::take(&mut *q)
        }
        Err(_) => return,
    };
    flush_pos(batch);
}

/// 自然退出（窗口表空了）要不要拦：原生主窗还开着、或用户选了「关闭到托盘」时拦。
///
/// 原生主窗是自建 Win32 窗，不进 Tauri 的窗口表；只剩它时销毁托盘菜单窗也会让
/// 框架送出 `ExitRequested { code: None }`，误杀整个应用。显式退出走 `app.exit(0)`
/// （`code = Some`），不受影响。
fn should_prevent_natural_exit(code_is_none: bool, close_to_tray: bool, native_open: bool) -> bool {
    code_is_none && (close_to_tray || native_open)
}

/// 最近一次采样到的磁盘数 + 是否还没有数据（采样未到 / 真的 0 块盘）。
/// 快照线程每秒更新；建窗 / 参数面板 / 自动高度三处都读它算磁盘卡的实际窗口高。
static DISK_N: AtomicUsize = AtomicUsize::new(0);
static DISK_STALE: AtomicBool = AtomicBool::new(true);

/// 该卡此刻的**实际窗口尺寸**。
/// 除磁盘卡外都等于 config 里的固定尺寸；磁盘卡的高度由盘数决定（见 config::disk_height_px），
/// config 里的 size 只当「默认档」——算出来的高度是**派生值，绝不写回 config**
/// （写回去就会变成「3 盘机器上跑一次，5 盘机器就按 3 盘的高度显示」）。
/// 采样未到（stale）时回默认档，避免卡片启动瞬间先缩成空态再弹回来。
fn effective_size(
    kind: CardKind,
    cfg_size: [f32; 2],
    disk_count: usize,
    disk_stale: bool,
) -> [f32; 2] {
    if !matches!(kind, CardKind::Disks) || disk_stale {
        return cfg_size;
    }
    [cfg_size[0], config::disk_height_px(disk_count)]
}

/// 磁盘卡高度随盘数自动调整（快照线程每秒调一次）。
/// **幂等**：只有盘数真的变了（或首次拿到数据）才动手，否则每秒 set_size 会让窗口抖。
/// 拖动中跳过 —— 拖动循环里改窗口尺寸会跟 guide.rs 的磁吸 / 落点吸附互相打架。
fn sync_disk_height(app: &AppHandle, count: usize, stale: bool) {
    let prev = DISK_N.swap(count, Ordering::Relaxed);
    let was_stale = DISK_STALE.swap(stale, Ordering::Relaxed);
    if stale || (prev == count && !was_stale) {
        return;
    }
    if guide::is_moving() {
        return; // 这一轮的盘数已经存下，等拖动结束后的下一轮再改高度
    }
    let cfg = Config::load();
    for card in cfg
        .cards
        .iter()
        .filter(|c| matches!(c.kind, CardKind::Disks))
    {
        let want = config::disk_height_px(count);
        let Some(w) = app.get_webview_window(&card_label(&card.id)) else {
            continue;
        };
        let sf = w.scale_factor().unwrap_or(1.0);
        if let Ok(sz) = w.inner_size() {
            let cur = sz.to_logical::<f32>(sf).height;
            if (cur - want).abs() < 1.0 {
                continue; // 已经是目标高度，不动
            }
        }
        let _ = w.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            card.size[0] as f64,
            want as f64,
        )));
        // 尺寸变了：磨砂层是按「卡片 X/Y 裁壁纸切片」定位的，必须让它按新尺寸重画一次，
        // 否则卡内平均亮度会和卡外对不上（磨砂切片错位）。
        let _ = w.eval("window.__onResize && window.__onResize();");
    }
}

/// 窗口几何能不能当「还原几何」落盘：
/// · 最小化 → `outer_position` 是 -32000 残影、尺寸是 160×28 徽章；
/// · 最大化 → 外框是满屏（Win10 还是 -8,-8 连边框一起），存进去就把正常尺寸顶掉了。
fn bounds_usable(iconic: bool, maxed: bool) -> bool {
    !iconic && !maxed
}

/// 窗口当前外框（物理像素 → 逻辑点）写进 cfg.main_window，并记下最大化状态。
///
/// **最大化时只记 `main_maxed`、不写几何**：这时 `outer_position/outer_size` 是满屏外框，
/// 写进 `main_window` 就把上次正常窗口的尺寸吃了 —— 托盘唤回（ensure_main）拿它
/// set_position/set_size 再 maximize()，用户一取消最大化就回不到原尺寸。
fn overlay_main_bounds(w: &WebviewWindow, cfg: &mut Config) {
    let maxed = w.is_maximized().unwrap_or(false);
    cfg.main_maxed = maxed;
    if !bounds_usable(is_iconic(w), maxed) {
        return;
    }
    let (Ok(pos), Ok(size)) = (w.outer_position(), w.outer_size()) else {
        return;
    };
    let s = w.scale_factor().unwrap_or(1.0);
    cfg.main_window = [
        (pos.x as f64 / s) as f32,
        (pos.y as f64 / s) as f32,
        (size.width as f64 / s) as f32,
        (size.height as f64 / s) as f32,
    ];
}

/// 活着的卡片窗口位置盖进 cfg（窗口没开的卡保持原值）
fn overlay_card_positions(app: &AppHandle, cfg: &mut Config) {
    // 原生自绘模式下卡片窗口在**别的进程**里：主窗找不到对应 webview 窗，
    // 前端手里那份 pos 是旧的 → 必须从盘上取，不然「拖完保存设置」会把位置吃掉。
    let native = cfg.settings.native_cards;
    let disk = if native { Some(Config::load()) } else { None };
    for card in cfg.cards.iter_mut() {
        if let Some(w) = app.get_webview_window(&card_label(&card.id)) {
            if let Ok(pos) = w.outer_position() {
                let s = w.scale_factor().unwrap_or(1.0);
                card.pos = [(pos.x as f64 / s) as f32, (pos.y as f64 / s) as f32];
            }
        } else if let Some(d) = &disk {
            if let Some(dc) = d.cards.iter().find(|c| c.id == card.id) {
                card.pos = dc.pos;
                // 待办勾选也可能是在原生卡上点的
                if !dc.todo.is_empty() {
                    card.todo = dc.todo.clone();
                }
            }
        }
    }
}

/// 活着的 Dock 窗位置盖进 cfg（存的是「中心 x + 上边缘 y」——y 的口径是**虚拟 92 框的上边缘**，
/// 与条在屏幕上的位置一一对应：条顶 = y + 28。余量态下窗口上边缘 = y，常态 = y + 28）
fn overlay_dock_pos(app: &AppHandle, cfg: &mut Config) {
    if let Some(w) = app.get_webview_window(dock_label()) {
        if let (Ok(pos), Ok(size)) = (w.outer_position(), w.outer_size()) {
            let s = w.scale_factor().unwrap_or(1.0);
            cfg.dock.cx = ((pos.x as f64 + size.width as f64 / 2.0) / s) as f32;
            // config 存的 y = 虚拟 92 框上边缘 = 条顶边往上 28；窗口上边缘比它高 (预留 − 28)，恒定
            let grow = (DOCK_MARGIN - dock_top_reserve()) as f64;
            cfg.dock.y = (pos.y as f64 / s - grow) as f32;
        }
    }
}

fn persist_bounds(w: &WebviewWindow) {
    // 最小化时 outer_position 是 -32000 残影、尺寸是 160×28 徽章 —— 写进去就是坏几何
    // （load 时会被回退默认值 → 用户的位置丢失）。最小化状态直接不写，保留 config 里上一次的真值。
    if is_iconic(w) {
        return;
    }
    let mut c = Config::load();
    overlay_main_bounds(w, &mut c);
    let _ = c.save();
}

/// 窗口当前是否最小化（rect 为 -32000 残影的判别入口）
fn is_iconic(w: &WebviewWindow) -> bool {
    hwnd_of(w)
        .map(|h| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(h) != 0 })
        .unwrap_or(false)
}

/// 屏幕物理像素尺寸
fn screen_size() -> (i32, i32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;
    unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) }
}

/// 主界面「位置」滑条 / Dock 位置轨道的量程（逻辑 px）：
/// · `x/y/w/h` = 所有显示器并集的包围盒（卡片 XY 滑条用；负坐标的副屏也覆盖）
/// · `pw/ph` = 主屏尺寸（Dock 轨道按主屏宽度画）
/// 混合 DPI 下按主屏缩放换算包围盒 —— 滑条只求「行程够用」，精确落点仍由
/// `card_move` 的逻辑坐标决定，不做逐屏换算。
#[tauri::command]
fn desk_geometry(app: AppHandle) -> serde_json::Value {
    let mons = display::monitors();
    let primary = app.primary_monitor().ok().flatten();
    let s = primary.as_ref().map(|m| m.scale_factor()).unwrap_or(1.0);
    let (pw, ph) = primary
        .as_ref()
        .map(|m| {
            (
                m.size().width as f64 / m.scale_factor(),
                m.size().height as f64 / m.scale_factor(),
            )
        })
        .unwrap_or((1920.0, 1080.0));
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (m, _) in &mons {
        x0 = x0.min(m.0);
        y0 = y0.min(m.1);
        x1 = x1.max(m.2);
        y1 = y1.max(m.3);
    }
    if mons.is_empty() {
        (x0, y0, x1, y1) = (0, 0, 1920, 1080);
    }
    serde_json::json!({
        "x": (x0 as f64 / s).round() as i32,
        "y": (y0 as f64 / s).round() as i32,
        "w": (((x1 - x0) as f64) / s).round() as i32,
        "h": (((y1 - y0) as f64) / s).round() as i32,
        "pw": pw.round() as i32,
        "ph": ph.round() as i32,
    })
}

/// 极简 base64（只为把壁纸塞进 data URL，避免引 crate）
// base64 已随 config/data/weather/media 一起进 `minicard-core`（自绘卡进程也要用）
pub use minicard_core::base64_encode;

/// 当前壁纸文件路径（SPI_GETDESKWALLPAPER）。
/// 磨砂自绘的底图：系统那条 backdrop-filter / WCA 在 Win11 22H2+ 已失效，
/// 只能「取壁纸按填充等比缩放、裁出卡片所在显示器区域、CSS blur」。
fn wallpaper_path() -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
    let mut buf = vec![0u16; 32768];
    let ok = unsafe {
        SystemParametersInfoW(
            0x0073, // SPI_GETDESKWALLPAPER
            buf.len() as u32,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    if n == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// 壁纸 data URL 缓存：(路径, mtime 秒, dataURL)。
/// 每张卡页面 onload 都会 invoke 一次 get_glass，6 张卡就是 6 次读盘 + base64；
/// 缓存后只在「换壁纸」（路径或 mtime 变）时重读。data URL 140KB+，也不适合频繁重发。
static WALL_CACHE: Mutex<Option<(String, u64, String)>> = Mutex::new(None);

pub(crate) fn wallpaper_data_url_cached() -> Option<String> {
    let path = wallpaper_path()?;
    let mtime = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(g) = WALL_CACHE.lock() {
        if let Some((p, t, u)) = g.as_ref() {
            if *p == path && *t == mtime {
                return Some(u.clone());
            }
        }
    }
    let bytes = std::fs::read(&path).ok()?;
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        _ => "image/jpeg",
    };
    let url = format!("data:{mime};base64,{}", base64_encode(&bytes));
    if let Ok(mut g) = WALL_CACHE.lock() {
        *g = Some((path, mtime, url.clone()));
    }
    Some(url)
}

/// 卡片磨砂层的全量数据（**逐卡**）。
///
/// ⚠️ 2026-10-07 多屏修：旧版是「主屏尺寸 + 全卡绝对坐标 + 循环里最后一张卡的 scale」三者
/// 拼一份 payload —— 副屏上的卡会裁到错位的壁纸块，混合 DPI 下连主屏的卡都可能被带歪。
/// 现在全部用**这张卡自己显示器**的坐标系：
///   · `mon` = 该显示器逻辑尺寸（物理 / 该卡 scale），
///   · `pos` = 卡在显示器内的相对位置（同尺，CSS px，与卡片页同一坐标系）。
/// Windows「填充」= 每台显示器各自 cover 壁纸，所以按显示器算才是对的。
fn card_glass_payload(app: &AppHandle, id: &str) -> Option<serde_json::Value> {
    window_glass_payload(app, &card_label(id))
}

/// 磨砂层全量数据（按窗口 label 取）—— 卡片与 Dock 共用
fn window_glass_payload(app: &AppHandle, label: &str) -> Option<serde_json::Value> {
    let w = app.get_webview_window(label)?;
    let s = w.scale_factor().unwrap_or(1.0);
    let wpos = w.outer_position().ok();
    let mon = hwnd_of(&w).and_then(display::window_monitor);
    let (mon_size, rel) = match (mon, wpos) {
        (Some((hmon, m)), Some(p)) => {
            // 记下「这个窗口最近一次全量推送时的显示器」：换屏时要重推全量（见 push_glass_pos）
            if let Ok(mut map) = last_mon().lock() {
                map.insert(label.to_string(), hmon);
            }
            (
                [(m.2 - m.0) as f64 / s, (m.3 - m.1) as f64 / s],
                [(p.x as f64 - m.0 as f64) / s, (p.y as f64 - m.1 as f64) / s],
            )
        }
        // 兜底（拿不到显示器句柄的罕见场景）：回退主屏口径 —— 单屏下与正式路径等价
        (_, Some(p)) => {
            let (sw, sh) = screen_size();
            (
                [(sw as f64) / s, (sh as f64) / s],
                [(p.x as f64) / s, (p.y as f64) / s],
            )
        }
        _ => return None,
    };
    let cfg = Config::load();
    Some(serde_json::json!({
        "wall": wallpaper_data_url_cached(),
        "mon": mon_size,
        "pos": rel,
        "blur": cfg.settings.glass_blur,
        "alpha": cfg.settings.glass_alpha,
    }))
}

/// 每张卡最近一次全量推送时的显示器句柄（换屏检测用）
static LAST_MON: std::sync::OnceLock<Mutex<std::collections::HashMap<String, isize>>> =
    std::sync::OnceLock::new();

fn last_mon() -> &'static Mutex<std::collections::HashMap<String, isize>> {
    LAST_MON.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[tauri::command]
fn get_glass(app: AppHandle, id: Option<String>) -> serde_json::Value {
    match id.as_deref().and_then(|id| card_glass_payload(&app, id)) {
        Some(p) => p,
        None => serde_json::json!({ "wall": null }),
    }
}

#[tauri::command]
fn get_config() -> Config {
    Config::load()
}

#[tauri::command]
fn get_snapshot(snap: tauri::State<SharedSnap>) -> DataSnapshot {
    snap.read().map(|s| s.clone()).unwrap_or_default()
}

/// 保存配置（写盘 + 同步卡片窗口）。
///
/// **必须 async**：同步命令跑在主线程上，而主线程要处理窗口创建/销毁的消息；
/// 在同步命令里 create/close 卡片窗口会互相等待 → 死锁，整个 App 的 IPC 全卡住
/// （实测：在同步 save_config 里加一张卡，App 表面还在但所有 invoke 永不返回）。
#[tauri::command]
async fn save_config(app: AppHandle, cfg: Config) -> Result<(), String> {
    let mut cfg = cfg;
    let _cfg_guard = dock_cfg_lock(); // 与 dock_* 的读改写串行（见 DOCK_CFG_LOCK）
                                      // 页面持有的是旧值：以活窗口为准盖回去，防止拖动/移动被旧数据覆盖
    overlay_card_positions(&app, &mut cfg);
    overlay_dock_pos(&app, &mut cfg);
    // Dock 条目**只认盘上活值**：增删排序一律走 dock_add / dock_remove / dock_reorder / dock_item_update，
    // 主界面手里那份 payload 可能落后于「刚在 Dock 条上拖完的排序」→ 用它盖回去就把顺序吃掉了
    cfg.dock.items = Config::load().dock.items;
    if let Some(w) = app.get_webview_window("main") {
        // 最小化中的残影几何不写（同 persist_bounds）
        if !is_iconic(&w) {
            overlay_main_bounds(&w, &mut cfg);
        }
    }
    cfg.save()?;
    drop(_cfg_guard); // 落盘完就放锁：下面的窗口同步不碰配置文件
    native_main::refresh();
    sync_cards(&app, &cfg);
    sync_dock(&app, &cfg);
    // 层级档切了就对所有活卡重放（设置页那个选项以前只存 config、不生效）
    let mode = z_mode_of(cfg.settings.z_order);
    if mode != Z_MODE.load(Ordering::Relaxed) {
        apply_z_mode(&app, mode);
    }
    // 玻璃厚度/模糊强度实时推给所有卡片（设置页那两个滑块以前只喂给已失效的 WCA，等于没用）；主题同理。
    // 强调色也推：卡面上的勾选框 / 今日块 / 进度条吃同一套颜色，主界面换了卡面就跟着换（2026-10-29）。
    let a = cfg.settings.glass_alpha;
    let b = cfg.settings.glass_blur;
    let ac = cfg.settings.accent;
    let dark = !matches!(cfg.settings.theme, config::Theme::Light);
    for (label, w) in app.webview_windows() {
        // tray-menu（G 段自绘托盘菜单）也吃主题推送 —— 它只定义 __setTheme，另两个是 eval 里判空跳过的
        if label.starts_with("card-") || label == dock_label() || label == tray_menu::LABEL {
            let _ = w.eval(&format!(
                "window.__setAccent && window.__setAccent([{},{},{}]); \
                 window.__setGlass && window.__setGlass({a}); window.__setBlur && window.__setBlur({b}); \
                 window.__setTheme && window.__setTheme({});",
                ac[0], ac[1], ac[2], dark
            ));
        }
    }
    Ok(())
}

/// 卡片隐藏 = enabled=false + 关窗口（同样必须 async，见 save_config 注释）。
/// 注意：卡片侧已经没有「双击隐藏」手势了（用户 2026-09-28 要求），
/// 显隐统一只在主界面「桌面卡片」页的开关里做 → 这条命令已删除。
/// 参数面板：改单张卡的尺寸 / 位置 / 显隐 —— 写 config + 立刻应用到活窗口。
/// 不走 save_config 是因为那边会用「活窗口位置」盖回 cfg（保护拖动结果），
/// 会把面板里手填的 X/Y 顶掉。
/// 参数面板单卡改动（可能触发建窗/关窗 → async，见 save_config 注释）
#[tauri::command]
async fn card_update(
    app: AppHandle,
    id: String,
    size: Option<[f32; 2]>,
    pos: Option<[f32; 2]>,
    enabled: Option<bool>,
    refresh_ms: Option<u64>,
    show_gpu: Option<bool>,
    warn90: Option<bool>,
) -> Result<Config, String> {
    let mut cfg = Config::load();
    {
        let Some(card) = cfg.cards.iter_mut().find(|c| c.id == id) else {
            return Err("card not found".into());
        };
        if let Some(s) = size {
            // 尺寸制：不接受任意尺寸，一律吸附到整格（60px 的整数倍），Rust 是最终闸门。
            // 磁盘卡例外：它的高度由盘数决定（派生值），不接受外部指定 —— 面板那行 2026-10-02
            // 已删，现在只有脚本/config 能碰到这里，但闸门得留着，否则一调就把自动高度顶掉。
            if !matches!(card.kind, CardKind::Disks) {
                card.size = card.kind.snap_size(s[0], s[1]);
            }
        }
        if let Some(p) = pos {
            // 位置自由（2026-09-28 用户：先不做吸到格点），面板/脚本给什么就存什么
            card.pos = p;
        }
        if let Some(e) = enabled {
            card.enabled = e;
        }
        if let Some(r) = refresh_ms {
            card.refresh_ms = r.max(200);
        }
        if let Some(g) = show_gpu {
            card.show_gpu = g;
        }
        if let Some(x) = warn90 {
            card.warn90 = x;
        }
    }
    cfg.save()?;
    if let Some(card) = cfg.cards.iter().find(|c| c.id == id) {
        if let Some(w) = app.get_webview_window(&card_label(&id)) {
            use tauri::{LogicalPosition, LogicalSize};
            // 磁盘卡的高度是派生值（盘数决定），别用 config 里的默认档盖回去
            let sz = effective_size(
                card.kind,
                card.size,
                DISK_N.load(Ordering::Relaxed),
                DISK_STALE.load(Ordering::Relaxed),
            );
            let _ = w.set_size(tauri::Size::Logical(LogicalSize::new(
                sz[0] as f64,
                sz[1] as f64,
            )));
            let _ = w.set_position(tauri::Position::Logical(LogicalPosition::new(
                card.pos[0] as f64,
                card.pos[1] as f64,
            )));
            // 刷新间隔 / 卡片选项实时生效（卡片端 __setRate 立刻重画一次并改节流）
            let _ = w.eval(&format!(
                "window.__setRate && window.__setRate({});                  window.__setOpts && window.__setOpts({{gpu:{}, warn:{}}});",
                card.refresh_ms,
                if card.show_gpu { 1 } else { 0 },
                if card.warn90 { 1 } else { 0 }
            ));
        }
    }
    sync_cards(&app, &cfg);
    Ok(cfg)
}

/// 位置面板的滑条：只改这一张卡的位置（滑条连发时别跑 `sync_cards`）。
/// 与 `card_update` 同一套逻辑坐标口径；窗口 Moved 事件会把真值再写回 config
/// 并推 `glass_pos`（主界面据此回填 X/Y）。
#[tauri::command]
fn card_move(app: AppHandle, id: String, pos: [f32; 2]) -> Result<(), String> {
    let mut cfg = Config::load();
    let Some(card) = cfg.cards.iter_mut().find(|c| c.id == id) else {
        return Err("card not found".into());
    };
    card.pos = pos;
    cfg.save()?;
    if let Some(w) = app.get_webview_window(&card_label(&id)) {
        let _ = w.set_position(tauri::Position::Logical(tauri::LogicalPosition::new(
            pos[0] as f64,
            pos[1] as f64,
        )));
    }
    Ok(())
}

/// 主界面「桌面卡片」页的图钉：固定/取消固定位置。
/// 不做建窗/关窗，同步命令即可（只有建/删窗口才会跟主线程互相等）。
#[tauri::command]
fn card_pin(app: AppHandle, id: String, pinned: bool) -> Result<Config, String> {
    let mut cfg = Config::load();
    {
        let Some(card) = cfg.cards.iter_mut().find(|c| c.id == id) else {
            return Err("card not found".into());
        };
        card.pinned = pinned;
    }
    cfg.save()?;
    if let Some(w) = app.get_webview_window(&card_label(&id)) {
        let _ = w.eval(&format!(
            "window.__setPinned && window.__setPinned({});",
            if pinned { 1 } else { 0 }
        ));
    }
    Ok(cfg)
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
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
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
            let dpi = unsafe { GetDpiForWindow(h) } as f32;
            let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
            if let Some(c) = cfg.cards.iter_mut().find(|c| c.id == id) {
                c.pos = [nx as f32 / s, ny as f32 / s];
                let _ = cfg.save();
            }
        }
    }
    // 短暂置顶当作「高亮」；没有 WebView 的 __flash 圈，但用户能看到卡片跳出来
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

/// 主界面「定位」：卡片跑出屏幕就搬回可见区 → 闪一圈高亮 → 短暂置顶，1.8s 后归位
#[tauri::command]
fn card_locate(app: AppHandle, id: String) -> bool {
    let cfg = Config::load();
    if cfg.settings.native_cards {
        return locate_native(cfg, &id);
    }
    let Some(w) = app.get_webview_window(&card_label(&id)) else {
        return false;
    };
    if let (Ok(pos), Ok(size)) = (w.outer_position(), w.outer_size()) {
        let rect = (
            pos.x,
            pos.y,
            pos.x + size.width as i32,
            pos.y + size.height as i32,
        );
        let full: Vec<display::R4> = display::monitors().into_iter().map(|(m, _)| m).collect();
        // 判据 = 「任意显示器上至少露得出 32×32」：副屏上摆得好好的卡不再被误判成越屏
        //（旧版按主屏尺寸判，会把副屏的卡拽回主屏）。落点 = 最近显示器工作区里夹回、
        // 保留尽量多原位置（旧版固定挪到主屏右上角）。越屏回收（rescue_offscreen）共用同一套。
        if !full.is_empty() && !display::visible_enough(rect, &full, 32) {
            if let Some(work) = display::nearest_work(rect) {
                let (nx, ny) = display::clamp_into(rect, work, 40);
                let _ = w.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                    nx, ny,
                )));
                let s = w.scale_factor().unwrap_or(1.0);
                let mut cfg = Config::load();
                if let Some(c) = cfg.cards.iter_mut().find(|c| c.id == id) {
                    c.pos = [nx as f32 / s as f32, ny as f32 / s as f32];
                    let _ = cfg.save();
                }
            }
        }
    }
    let _ = w.eval("window.__flash && window.__flash();");
    // 唯一允许临时置顶的例外：定位高亮。放行 1.8s，超时自动恢复（见窗口子类的 z 序总闸）
    suspend_z_lock(1800);
    if let Some(h) = hwnd_of(&w) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                h,
                -1isize as *mut core::ffi::c_void, // HWND_TOPMOST（不带 SWP_NOZORDER）
                0,
                0,
                0,
                0,
                0x0001 | 0x0002 | 0x0010, // NOSIZE | NOMOVE | NOACTIVATE
            );
        }
    }
    let w2 = w.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1800));
        let cfg = Config::load();
        if let Some(h) = hwnd_of(&w2) {
            match cfg.settings.z_order {
                ZOrder::Desktop => apply_desktop_zorder(h),
                ZOrder::Normal => {
                    let _ = w2.set_always_on_top(false);
                }
                ZOrder::Top => {
                    let _ = w2.set_always_on_top(true);
                }
            }
        }
        let _ = w2.eval("window.__unflash && window.__unflash();");
        resume_z_lock(); // 放行结束：巡检/子类重新接管 z 序
    });
    true
}

/* 位置不再有「对齐桌面」命令（2026-09-28 用户：先不做吸到格点，位置自由拖动）。
拖动对齐改成拖动时的辅助线 + 磁吸边，见 src/guide.rs。 */

/// 待办卡：勾选/取消一条（卡片内点击，`data-idx` = config.todo 原数组下标）。
/// 落盘后回传最新列表（卡片以响应为准重绘）。
#[tauri::command]
fn todo_toggle(id: String, index: usize) -> Result<Vec<config::TodoItem>, String> {
    let mut cfg = Config::load();
    let Some(card) = cfg.cards.iter_mut().find(|c| c.id == id) else {
        return Err("card not found".into());
    };
    if index >= card.todo.len() {
        return Err("index out of range".into());
    }
    card.todo[index].done = !card.todo[index].done;
    let items = card.todo.clone();
    cfg.save()?;
    Ok(items)
}

/// 参数面板编辑待办：整表替换（空文本剔除、上限 20 条）。
/// 落盘后卡片窗口开着的话让它立即刷新（__todoRefresh 钩子）。
#[tauri::command]
fn todo_set(
    app: AppHandle,
    id: String,
    items: Vec<config::TodoItem>,
) -> Result<Vec<config::TodoItem>, String> {
    let mut cfg = Config::load();
    let Some(card) = cfg.cards.iter_mut().find(|c| c.id == id) else {
        return Err("card not found".into());
    };
    card.todo = items
        .into_iter()
        .filter(|t| !t.text.trim().is_empty())
        .take(20)
        .collect();
    let out = card.todo.clone();
    cfg.save()?;
    if let Some(w) = app.get_webview_window(&card_label(&id)) {
        let _ = w.eval("window.__todoRefresh && window.__todoRefresh();");
    }
    Ok(out)
}

/* ───────────── 天气（Open-Meteo，免 key）─────────────
注意：Tauri 的**同步**命令跑在主线程上 → 网络请求必须走 async + spawn_blocking，
否则一次卡住的 DNS/TLS 会把整个 App（界面、卡片、热键）冻住（实测踩过）。 */

/// 当前天气快照（卡片/主界面取数；未取到 = None → 卡片停在「等待数据…」）
#[tauri::command]
fn get_weather(w: tauri::State<weather::SharedWeather>) -> Option<weather::WeatherSnap> {
    w.read().ok().and_then(|g| g.clone())
}

/// 立刻拉一轮（切城市后、或界面上的手动刷新）
#[tauri::command]
async fn weather_refresh(
    app: AppHandle,
    w: tauri::State<'_, weather::SharedWeather>,
) -> Result<weather::WeatherSnap, String> {
    let shared = w.inner().clone();
    tauri::async_runtime::spawn_blocking(move || weather::refresh(&shared, &app))
        .await
        .map_err(|e| e.to_string())?
}

/// 城市搜索（Photon/OSM 为主，Open-Meteo 地理编码兜底）
#[tauri::command]
async fn weather_search(q: String) -> Result<Vec<weather::Place>, String> {
    tauri::async_runtime::spawn_blocking(move || weather::search(&q))
        .await
        .map_err(|e| e.to_string())
}

/// 指定城市 / 切回自动检测。auto=true 时清掉坐标，由 IP 归属地决定。
#[tauri::command]
async fn weather_set_place(
    app: AppHandle,
    w: tauri::State<'_, weather::SharedWeather>,
    city: String,
    // 省（Photon 的 state），拿它把「朝阳」这种重名城市对到正确的中国天气网代码
    region: Option<String>,
    lat: f64,
    lon: f64,
    auto: bool,
) -> Result<Config, String> {
    let mut cfg = Config::load();
    if auto {
        cfg.settings.weather_city = String::new();
        cfg.settings.weather_lat = None;
        cfg.settings.weather_lon = None;
        cfg.settings.weather_wxid = None;
    } else {
        // 实况要走中国天气网就得先有城市代码；查不到存 None，实况自动回退 Open-Meteo
        cfg.settings.weather_wxid = weather::wx_resolve(&city, region.as_deref().unwrap_or(""));
        cfg.settings.weather_city = city;
        cfg.settings.weather_lat = Some(lat);
        cfg.settings.weather_lon = Some(lon);
    }
    cfg.save()?;
    // 拉失败不算错（卡片会自己退到异常态，界面照常显示新城市）
    let shared = w.inner().clone();
    let app2 = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || weather::refresh(&shared, &app2)).await;
    Ok(cfg)
}

/* ───────────── 全局热键：显示/隐藏全部卡片 ───────────── */

/// 卡片当前是否显示（热键是运行时开关，不改 config 的 enabled）
struct CardVis(AtomicBool);

/// 原生自绘卡 / Dock 的显隐：它们全在 `minicard-bin` 子进程里画（0.1.2 起），
/// 不走 Tauri 的 `get_webview_window`，所以热键必须单独按「子进程 pid + 窗口类名」枚举。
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
    let cfg = Config::load();
    for c in cfg.cards.iter().filter(|c| c.enabled) {
        if let Some(w) = app.get_webview_window(&card_label(&c.id)) {
            if visible {
                let _ = w.hide();
            } else {
                let _ = w.show();
            }
        }
    }
    // 原生自绘卡 + Dock（在子进程里画）也跟热键一起显隐
    toggle_native_card_windows(visible);
    // Dock 跟着一起显隐（dock-plan §4：热键一按，卡片 + Dock 一起消失）
    if cfg.dock.enabled {
        if let Some(w) = app.get_webview_window(dock_label()) {
            if visible {
                let _ = w.hide();
            } else {
                // 重新显出来时回到「常态」（只有条高）：热键按下时鼠标多半不在条上，
                // 带着余量态回来会在条上方凭空多一块隐形挡鼠标区
                DOCK_MENU_EXTRA.store(0, Ordering::Relaxed);
                if DOCK_GROWN.swap(false, Ordering::Relaxed) {
                    dock_apply_geom(&w, &cfg.dock);
                }
                let _ = w.show();
            }
        }
    }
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
#[tauri::command]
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
#[tauri::command]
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

/// 主窗是否最大化。前端标题栏的 ◻ 图标靠它同步 —— 能改这个状态的路不止按钮：
/// 双击拖拽条、Win+↑/↓、系统菜单都会改，所以 Resized 里反向推一枪（见 setup 的 on_window_event）。
static MAIN_MAXED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn win_min(window: WebviewWindow) {
    let _ = window.minimize();
}

/// 最大化/还原切换。**返回切换后的真值**（不是「我打算切成什么」），前端据此换图标。
#[tauri::command]
fn win_max(window: WebviewWindow) -> bool {
    if matches!(window.is_maximized(), Ok(true)) {
        let _ = window.unmaximize();
    } else {
        let _ = window.maximize();
    }
    window.is_maximized().unwrap_or(false)
}

#[tauri::command]
fn win_is_max(window: WebviewWindow) -> bool {
    window.is_maximized().unwrap_or(false)
}

/// 左侧栏底部那一个版本号：从 package_info 取，别在前端硬编码（发版时只改 tauri.conf）。
#[tauri::command]
fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// 关闭按钮：按 config 决定「关闭到托盘（= 主窗休眠，释放 webview）」或退出；落一次窗口位置。
#[tauri::command]
fn win_close(window: WebviewWindow) {
    if Config::load().settings.close_to_tray {
        sleep_main(&window.app_handle().clone());
    } else {
        persist_bounds(&window);
        quit(&window.app_handle().clone());
    }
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
#[tauri::command]
fn autostart_set(on: bool) -> Result<bool, String> {
    autostart_apply(on)?;
    let mut cfg = Config::load();
    cfg.settings.autostart = on;
    cfg.save()?;
    Ok(autostart_enabled())
}

/// 回读真实状态（任务管理器里被禁过 / 手动删过注册表项时，界面显示的就是实情）
#[tauri::command]
fn autostart_state() -> bool {
    autostart_enabled()
}

// ─── 软件更新：查 Release / 自更新（实现在 update.rs）───

/// 把「有新版 / 没有」写回 config：主窗是「用时建、闲时销毁」，自动检查的事件只在主窗
/// 活着时能收到 → 落盘后在 `ensure_main` 重建主窗时补发一次（0.1.3）。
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
#[tauri::command]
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
#[tauri::command]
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
    // 替换已就位、新版已拉起 → 落盘窗口位置后退出（新版在单实例锁上等着接管）
    let h2 = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || quit(&h2)).await;
    Ok(())
}

/// 退出前把 main + 所有卡片窗口位置落盘
fn quit(app: &AppHandle) {
    let mut cfg = Config::load();
    if let Some(w) = app.get_webview_window("main") {
        // 最小化中的残影几何不写（同 persist_bounds）
        if !is_iconic(&w) {
            overlay_main_bounds(&w, &mut cfg);
        }
    }
    overlay_card_positions(app, &mut cfg);
    overlay_dock_pos(app, &mut cfg);
    let _ = cfg.save();
    app.exit(0);
}

// ─── 卡片窗口 chrome：小框 / 玻璃 / 桌面层级 三个修复的落点 ───

/// 被子类化的原窗口过程。全部卡片窗口同属一个窗口类 → 原 proc 唯一，存一份即可。
static ORIG_PROC: Mutex<Option<windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC>> =
    Mutex::new(None);

/// WM_NCCALCSIZE = 0x0083：直接令 NC=0（客户区=窗口区），
/// 消掉 tao 无条件 WS_CAPTION 带来的 8px 非客户区带 + DWM 可见边框线（=「小框」）。
/// 实测仅改 style 位不够（tao window_state.rs:244 每次 flags 同步都会加回 WS_CAPTION）。
///
/// 另：WM_NCACTIVATE(0x0086) 一并吞掉——实测这是「卡片顶上多出一条带窗口标题的浅色
/// 标题栏」的根因：Windows 在激活状态变化时让 DefWindowProc 重画 caption，而我们的
/// NC 区是 0，caption 就画进客户区，透过半透明卡面显出来（先稳定复现：SendMessage
/// WM_NCACTIVATE(1) 必现；隐藏/重显窗口可清掉）。WM_NCPAINT 与主题引擎私有的
/// WM_NCUAHDRAWCAPTION/WM_NCUAHDRAWFRAME 同理一并拒绝绘制。
unsafe extern "system" fn card_wnd_proc(
    hwnd: *mut core::ffi::c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, STYLESTRUCT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WINDOWPOS,
        WS_EX_NOACTIVATE,
    };

    match msg {
        // wParam!=0: rgrc[0] 即候选矩形，不改它 → 客户区=窗口矩形，NC=0
        0x0083 => return 0,          // WM_NCCALCSIZE
        0x0086 => return 1,          // WM_NCACTIVATE：自己处理，不回原 proc → 不重画标题栏
        0x0085 => return 0,          // WM_NCPAINT：无 NC 区，无需绘制
        0x00AE | 0x00AF => return 0, // WM_NCUAHDRAWCAPTION / WM_NCUAHDRAWFRAME

        /* ── 桌面层锁（只在 Desktop 档、且没被「定位」临时放行时生效）── */
        // B：点击不激活、也不丢鼠标消息（MA_NOACTIVATE=3）。
        //    微软文档：WS_EX_NOACTIVATE 只挡「前台激活」，点击引起的输入队列激活
        //    必须靠处理 WM_MOUSEACTIVATE 才行。用 4（…ANDEAT）会把点击吃掉。
        0x0021 => {
            if window_lock_active(hwnd) || is_dock_hwnd(hwnd) {
                return 3; // WM_MOUSEACTIVATE → MA_NOACTIVATE（Dock 永不激活：点图标不该抢焦点）
            }
        }
        // C：z 序总闸。任何来源的抬升（别家 BringWindowToTop、显示桌面恢复、Explorer
        //    重排、拖动循环）都在这里被改成「插到桌面锚点正上方」。我们自己带 SWP_NOZORDER
        //    的调用（1px 抖动 / set_size）不动它，所以不会跟 tao 打架。
        0x0046 => {
            // WM_WINDOWPOSCHANGING
            if window_lock_active(hwnd) && !z_suspended() {
                let wp = &mut *(lparam as *mut WINDOWPOS);
                if wp.flags & SWP_NOZORDER == 0 {
                    let a = anchor_hwnd();
                    if !a.is_null() {
                        wp.hwndInsertAfter = a;
                        wp.flags |= SWP_NOACTIVATE;
                    }
                }
                // Win+D / 点任务栏「显示桌面」会要求把窗口搬到 -32000：跟它耗住
                if wp.x == -32000 && wp.y == -32000 {
                    wp.flags |= SWP_NOMOVE | SWP_NOSIZE;
                }
            }
        }
        // A：tao 每次 flag 同步都用 to_window_styles() 整份重写 exstyle → 这里补回来
        0x007C => {
            // WM_STYLECHANGING
            if window_lock_active(hwnd) && !z_suspended() && wparam as i32 == GWL_EXSTYLE {
                let ss = &mut *(lparam as *mut STYLESTRUCT);
                ss.styleNew |= WS_EX_NOACTIVATE;
            }
        }
        // 拖动：对齐辅助线 + 磁吸边（guide.rs）。
        // WM_MOVING 是系统拖动循环里「位置还没落地」的那一枪 → 改 RECT 就能无抖动地磁吸；
        // WM_EXITSIZEMOVE 收尾（清线 + 隐藏辅助线窗口 + 把卡钉回桌面层）。
        0x0216 => {
            // WM_MOVING：卡片按整窗对齐；Dock 用可见玻璃条对齐
            // （窗口含上下/两侧预留，按窗口边吸会吸到看不见的边）
            let r = &mut *(lparam as *mut windows_sys::Win32::Foundation::RECT);
            if is_dock_hwnd(hwnd) {
                let d = DOCK_LAST
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| Config::load().dock);
                let bar = dock_bar_rect_px(&d, r);
                guide::moving_dock(hwnd, &bar, r);
            } else {
                guide::moving(hwnd, r);
            }
        }
        // 拖动开始/结束（WM_ENTERSIZEMOVE=0x0231 / WM_EXITSIZEMOVE=0x0232）
        // ⚠️ 2026-09-28 修：这里原先写的是 0x0024（= WM_GETMINMAXINFO，不是 WM_EXITSIZEMOVE！）
        //    → 拖完既不收辅助线也不立刻归位；辅助线一直挂在屏幕上就是这么来的。
        0x0231 => {
            guide::begin_move();
        }
        0x0232 => {
            guide::end_move(hwnd);
            if window_lock_active(hwnd) {
                apply_desktop_zorder(hwnd);
            }
        }
        // 屏幕拓扑 / 系统设置 / 每窗口 DPI 变了（分辨率、显示器增删、Windows 缩放、壁纸、
        // Explorer 重启）→ 锚点作废；去抖后统一善后（越屏回收 + 磨砂切片重推）。
        // WM_DPICHANGED(0x02E0) 是「缩放变了」最准的一枪（每个窗口各发一次，去抖器合并）。
        0x007E | 0x001A | 0x02E0 => {
            ANCHOR.store(0, Ordering::Relaxed);
            schedule_display_recheck();
        }
        _ => {}
    }
    let orig = ORIG_PROC.lock().ok().and_then(|g| *g);
    match orig {
        Some(p) => windows_sys::Win32::UI::WindowsAndMessaging::CallWindowProcW(
            p, hwnd, msg, wparam, lparam,
        ),
        None => {
            windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    color: u32, // ABGR
    anim: i32,
}
#[repr(C)]
struct WcaData {
    attrib: u32,
    _pad: u32,
    data: *const AccentPolicy,
    len: usize,
}

/// 未公开 API，user32.lib 里没有 → 动态 GetProcAddress 取。
type WcaFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut WcaData) -> i32;

fn wca_fn() -> Option<WcaFn> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    unsafe {
        let name = b"SetWindowCompositionAttribute\0";
        let m = GetModuleHandleW(core::ptr::null());
        if m.is_null() {
            return None;
        }
        let p = GetProcAddress(m, name.as_ptr())?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            WcaFn,
        >(p))
    }
}

/// WCA 丙烯酸玻璃：实测聚焦/失焦两张截图逐像素一致（g_wcaB on==off），
/// 替代 DWM backdrop（失焦回退白色，terminal#593 同款系统行为，无解）。
/// glass_alpha(0-100 UI) → 白色染色 alpha。
fn apply_wca_glass(hwnd: *mut core::ffi::c_void, glass_alpha: u8) {
    let Some(f) = wca_fn() else { return };
    let alpha = (glass_alpha as u32).saturating_mul(2).min(220);
    let policy = AccentPolicy {
        state: 3, // ACCENT_ENABLE_ACRYLICBLURBEHIND
        flags: 2,
        color: (alpha << 24) | 0x00FF_FFFF, // ABGR 白
        anim: 0,
    };
    let mut data = WcaData {
        attrib: 19, // WCA_ACCENT_POLICY
        _pad: 0,
        data: &policy,
        len: core::mem::size_of::<AccentPolicy>(),
    };
    unsafe {
        f(hwnd, &mut data);
    }
}

/* ───────────── 桌面层锁：卡片永远待在「壁纸上、普通窗口下」─────────────

历史坑（实测）：tao 0.35.3 的 `WindowState::set_window_flags()` 在任一 flag 变化时
用 `to_window_styles()` **整份重写** GWL_STYLE + GWL_EXSTYLE（window_state.rs:437-441），
而它只在 `!FOCUSABLE` 时才带 WS_EX_NOACTIVATE（window_state.rs:296-298）。
建卡顺序（chrome → 手加 NOACTIVATE → set_size 1px 抖动 → show()）里，
set_inner_size / set_visible 都走 set_window_flags → 手加的位必掉
（实测活卡 exstyle = 0x00040110，没有 0x08000000）→ 点卡片被系统激活 → 抬到普通窗口之上。
四道锁缺一不可（方案与验收见 docs/desktop-layer-lock.md）：
  A 样式：set_focusable(false)（tao 自己算风格就带 NOACTIVATE）+ WM_STYLECHANGING 兜底
  B 点不激活：WM_MOUSEACTIVATE → MA_NOACTIVATE（微软文档点名的做法）
  C z 序总闸：WM_WINDOWPOSCHANGING 里把 hwndInsertAfter 钉回桌面锚点
  D 重锚：巡检线程 + WM_DISPLAYCHANGE/SETTINGCHANGE 自愈（锚点会死） */

/// 桌面锚点 = 含 SHELLDLL_DefView 的桌面壳窗口（Win11 24H2+ 就是 Progman）；0 = 待解析
static ANCHOR: AtomicIsize = AtomicIsize::new(0);
/// 层级档（0=Desktop / 1=Normal / 2=Top）；子类里要用它决定锁不锁
static Z_MODE: AtomicU8 = AtomicU8::new(0);
/// 桌面层锁的临时放行截止时间（ms；0 = 不放行）。只给主界面「定位」的 1.8s 高亮用。
static Z_SUSPEND_UNTIL: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn z_mode_of(z: ZOrder) -> u8 {
    match z {
        ZOrder::Desktop => 0,
        ZOrder::Normal => 1,
        ZOrder::Top => 2,
    }
}

fn desktop_mode() -> bool {
    Z_MODE.load(Ordering::Relaxed) == 0
}

/* ───────────── Dock（玻璃启动栏，0.1.2）───────────── */

/// Dock 窗口 label（单例）
fn dock_label() -> &'static str {
    "dock"
}

/// Dock 窗口句柄（0 = 未建）：子类里要按「这是不是 Dock 窗」走不同的锁分支
static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);
/// Dock 的桌面层锁是否激活（dock.z == Desktop 时 true；卡片看的是全局 Z_MODE）
static DOCK_DESKTOP_LOCK: AtomicBool = AtomicBool::new(false);
/// 放大余量（逻辑 px）：**常态不计入窗口** —— 窗口平时只有玻璃条那么高，上方没有隐形挡鼠标的 28px；
/// 鼠标压到条上时才临时长高这么多给放大图标腾渲染空间（E3）。
/// ⚠️ 别退回「窗口固定 92 + 子类里 WM_NCHITTEST 返 HTTRANSPARENT」这条老方案：实测
/// ① 鼠标在 WebView2 子窗上方时顶层窗根本收不到 WM_NCHITTEST（系统只问最深处的子窗）；
/// ② HTTRANSPARENT 只对**同线程**窗口生效，穿透不到别的进程 → 余量区照样吃点击。
/// 两枪都记在 docs/dock-spike.md 坑 13。
const DOCK_MARGIN: f32 = 28.0;
/// 菜单预留高（逻辑 px）：自绘右键菜单长在条上方，窗口**永久**预留这么高 ——
/// 菜单开合**不再改窗口几何**（F+2：改几何必在合成器上留一帧错位，实测见 docs/dock-spike.md 坑 18）。
/// 最长那份菜单 = 条目菜单 4 项（打开所在文件夹 / 从 Dock 移除 / 分隔线开关 / 取消）148
/// + 贴条 6 + 投影/顶部留白 ≈ 172；`dock_menu` 的 extra 上限是 reserve−8，页面按「菜单高 + 16」申请，
/// 所以这里必须 ≥ 菜单高 + 16，否则菜单上半截会被窗口上缘裁掉。
const DOCK_MENU_RESERVE: f32 = 172.0;
/// Dock 窗当前是否处于「余量态」（页面按指针在不在条上推过来）—— 只切**窗口区域**，不动几何
/// F++：区域动画（窗口局部逻辑 px：x0,y0,x1,y1）。见 `dock_apply_region` 的说明。
static DOCK_REGION_CUR: Mutex<[f32; 4]> = Mutex::new([0.0, 0.0, 0.0, 0.0]);
static DOCK_REGION_TGT: Mutex<[f32; 4]> = Mutex::new([0.0, 0.0, 0.0, 0.0]);
static DOCK_REGION_WRITTEN: Mutex<[i32; 4]> = Mutex::new([i32::MIN; 4]);
static DOCK_REGION_ON: AtomicBool = AtomicBool::new(false);
/// 「区域该收、但页面里的条还在往回缩」→ 记下开始等的时间；页面报 settle（或超时）才真收。
/// ⚠️ 别退回「区域逐拍缓动」：页面条是 rAF 逐帧连续走的（实测 200Hz / 5ms 一帧），
/// 区域每拍 SetWindowRgn 一次（还带 redraw）→ 两条曲线不同步，收尾那几步就是用户听到的
/// 「变长/变短最后一下卡帧」。区域只要**始终包住视觉**就够了，不必跟得一样细。
static DOCK_REGION_PENDING: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// 悬停时区域要放开的「条以上高度」：放大图标最多顶出条顶 28px；名字气泡坐在「条顶以上 44px」
/// 处、自身高 ≈22 → 最高到条顶以上 66px。给 **72** 留 6px 余量（区域太小会把气泡上沿裁掉）。
/// ⚠️ 这个值只影响**区域**（=窗口可见/可点范围），不影响窗口几何（窗口常备 136 预留够用）。
const DOCK_HOVER_EXTRA: f32 = 72.0;
/// 常态区域左右各放开的余量（见 dock_region_rect）
const DOCK_REGION_SLACK: f32 = 12.0;
/// 区域「等页面落定再收」的兜底超时：页面 settle（rAF 停）正常几百毫秒内到；
/// 丢了就按这个时间强收（τ=180ms 指数缓动 600ms 后残差 ≈0.9px，肉眼不可见）
const DOCK_REGION_SETTLE_MS: u64 = 600;
static DOCK_GROWN: AtomicBool = AtomicBool::new(false);
/// 右键菜单要求的窗口加高量（逻辑 px，0 = 没开菜单）：菜单要长在条上方，比 28px 余量还高，
/// 所以窗口高度取「悬停余量 28」与「菜单需要的高度」的较大者（F2）。
static DOCK_MENU_EXTRA: AtomicI32 = AtomicI32::new(0);
/// 最近一次由**代码**摆的窗口矩形（物理 px）：Moved 事件里据此跳过自摆位移，
/// 否则余量态来回切会把 config 里的 y 每切一次写歪 28px
static DOCK_SELF_RECT: Mutex<[i32; 4]> = Mutex::new([0, 0, 0, 0]);
/// Dock 的「指针关注区」= 虚拟 92 框（逻辑 px：x, y, w, h）：指针进这一带才把真光标坐标推给页面。
/// 由 `dock_set_pointer_box` 在几何变化处维护；看门狗线程读它决定推不推。
static DOCK_POINTER_BOX: Mutex<[f32; 4]> = Mutex::new([0.0, 0.0, 0.0, 0.0]);

fn is_dock_hwnd(hwnd: *mut core::ffi::c_void) -> bool {
    let cur = DOCK_HWND.load(Ordering::Relaxed);
    cur != 0 && cur == hwnd as isize
}

/// 该窗口的桌面层锁是否激活：卡片看全局档位，Dock 看自己的档位（dock.z）
fn window_lock_active(hwnd: *mut core::ffi::c_void) -> bool {
    if is_dock_hwnd(hwnd) {
        DOCK_DESKTOP_LOCK.load(Ordering::Relaxed)
    } else {
        desktop_mode()
    }
}

/// 放行中？（只有「定位」高亮那 1.8s）
fn z_suspended() -> bool {
    let t = Z_SUSPEND_UNTIL.load(Ordering::Relaxed);
    t != 0 && now_ms() < t
}

fn suspend_z_lock(ms: u64) {
    Z_SUSPEND_UNTIL.store(now_ms() + ms, Ordering::Relaxed);
}

fn resume_z_lock() {
    Z_SUSPEND_UNTIL.store(0, Ordering::Relaxed);
}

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

/// 把所有卡片钉回桌面层（档位是 Desktop 且没被放行时才动）
/// 把「本该在桌面层」的窗口重新钉回锚点正上方。
/// 卡片看 `settings.z_order`；**Dock 看它自己的 `dock.z`**（两档可以不同，别用同一个开关判）。
/// 为什么要反复钉：Win+D「显示桌面」会把 Progman 抬到所有桌面层窗口之上（实测 z 49），
/// 不钉的话 Dock/卡片在「显示桌面」状态下点不到、也拖不进（系统拖放只认最上面那层窗口）。
fn reassert_desktop_layer(app: &AppHandle) {
    if z_suspended() {
        return;
    }
    let cards_desktop = desktop_mode();
    let dock_desktop = DOCK_DESKTOP_LOCK.load(Ordering::Relaxed);
    if !cards_desktop && !dock_desktop {
        return;
    }
    for (label, w) in app.webview_windows() {
        let want = if label.starts_with("card-") {
            cards_desktop
        } else if label == dock_label() {
            dock_desktop
        } else {
            false
        };
        if want {
            if let Some(h) = hwnd_of(&w) {
                apply_desktop_zorder(h);
            }
        }
    }
}

/// 巡检线程：2s 一次。锚点会死（Explorer 重启、Wallpaper Engine/Fences 抢 WorkerW、
/// 多屏拓扑变化、壁纸切换），死了就重解析，再把卡片钉回桌面层。
/// 代价 = 每轮两个 API 调用 + 每卡一次 SetWindowPos（z 序本就对时等于空操作）。
///
/// 2026-10-08 起这里还做一件事：**显示器签名巡检**（分辨率/拓扑/缩放变化）。
/// 卡片子类收 WM_DISPLAYCHANGE/SETTINGCHANGE/DPICHANGED 是第一道触发，但那条路
/// 依赖「有卡窗存在」；这轮签名检查是兜底，也覆盖主窗单独在的场景。
fn spawn_z_guard(app: AppHandle) {
    std::thread::spawn(move || {
        let mut sig = display_signature();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let cur = display_signature();
            if cur != sig {
                sig = cur;
                ANCHOR.store(0, Ordering::Relaxed);
                schedule_display_recheck();
            }
            if !desktop_mode() && !DOCK_DESKTOP_LOCK.load(Ordering::Relaxed) {
                continue;
            }
            let _ = anchor_hwnd(); // 失效自动重解析
            reassert_desktop_layer(&app);
        }
    });
}

/// 显示器布局签名（物理 px + 主屏 DPI）：分辨率、显示器增删、主屏缩放任一变都改这个值。
/// 只比整数，2s 一次，开销可忽略。
fn display_signature() -> (i32, i32, i32, i32, i32, i32, i32, i32) {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        let dpi = if dc.is_null() {
            96
        } else {
            let d = GetDeviceCaps(dc, LOGPIXELSX as i32);
            ReleaseDC(std::ptr::null_mut(), dc);
            d
        };
        (
            GetSystemMetrics(0),  // SM_CXSCREEN
            GetSystemMetrics(1),  // SM_CYSCREEN
            GetSystemMetrics(76), // SM_XVIRTUALSCREEN
            GetSystemMetrics(77), // SM_YVIRTUALSCREEN
            GetSystemMetrics(78), // SM_CXVIRTUALSCREEN
            GetSystemMetrics(79), // SM_CYVIRTUALSCREEN
            GetSystemMetrics(80), // SM_CMONITORS
            dpi,
        )
    }
}

/// 全局 AppHandle：卡片子类等 Win32 回调没有 Tauri 上下文，靠这个入口派任务。
static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();
/// 上一次显示器善后的时间戳（去抖：一次系统变化会广播给每个窗口，别每张卡各跑一遍）
static RECHECK_AT: AtomicU64 = AtomicU64::new(0);

/// 显示器拓扑/缩放/分辨率变化后的统一善后（去抖 900ms 后跑一次）：
/// 越屏回收 → （①修后还会推磨砂全量）。卡片子类收广播时调，2s 巡检兜底。
fn schedule_display_recheck() {
    let Some(app) = APP.get() else {
        return;
    };
    let now = now_ms();
    if now.saturating_sub(RECHECK_AT.load(Ordering::Relaxed)) < 900 {
        return;
    }
    RECHECK_AT.store(now, Ordering::Relaxed);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(900)); // 等系统把新布局/新缩放落定
        rescue_offscreen(&app);
        refresh_glass_all(&app);
    });
}

/// 越屏回收：分辨率变小 / 拔显示器 / 改缩放之后，把「整个都露不出来」的卡片和主窗
/// 夹回最近显示器的工作区（保留尽量多原位置）。
/// 不碰：拖动中（跟磁吸打架）、部分越屏（用户可能故意摆出边）、最小化的主窗（-32000 是残影）。
fn rescue_offscreen(app: &AppHandle) {
    if guide::is_moving() {
        return;
    }
    let mons = display::monitors();
    if mons.is_empty() {
        return;
    }
    let full: Vec<display::R4> = mons.iter().map(|(m, _)| *m).collect();
    let mut cfg = Config::load();
    let mut dirty = false;

    for card in cfg.cards.iter_mut().filter(|c| c.enabled) {
        let Some(w) = app.get_webview_window(&card_label(&card.id)) else {
            continue;
        };
        let (Ok(pos), Ok(sz)) = (w.outer_position(), w.outer_size()) else {
            continue;
        };
        let rect = (
            pos.x,
            pos.y,
            pos.x + sz.width as i32,
            pos.y + sz.height as i32,
        );
        if display::visible_enough(rect, &full, 32) {
            continue;
        }
        let Some(work) = display::nearest_work(rect) else {
            continue;
        };
        let (nx, ny) = display::clamp_into(rect, work, 8);
        let _ = w.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
            nx, ny,
        )));
        let s = w.scale_factor().unwrap_or(1.0);
        card.pos = [nx as f32 / s as f32, ny as f32 / s as f32];
        dirty = true;
    }

    // 主窗：藏到托盘时会保留原位置，一并夹；最小化时不碰（rect 是 -32000 残影）
    if let Some(w) = app.get_webview_window("main") {
        let iconic = hwnd_of(&w)
            .map(|h| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(h) } != 0)
            .unwrap_or(false);
        if !iconic {
            if let (Ok(pos), Ok(sz)) = (w.outer_position(), w.outer_size()) {
                let rect = (
                    pos.x,
                    pos.y,
                    pos.x + sz.width as i32,
                    pos.y + sz.height as i32,
                );
                if !display::visible_enough(rect, &full, 32) {
                    if let Some(work) = display::nearest_work(rect) {
                        let (nx, ny) = display::clamp_into(rect, work, 8);
                        let _ = w.set_position(tauri::Position::Physical(
                            tauri::PhysicalPosition::new(nx, ny),
                        ));
                        overlay_main_bounds(&w, &mut cfg);
                        dirty = true;
                    }
                }
            }
        }
    }

    if dirty {
        let _ = cfg.save();
    }
}

/// 磨砂切片全量重推给所有卡片 + Dock（显示器变化善后用；卡片页/Dock 页 onload 自己也会拉一次）。
fn refresh_glass_all(app: &AppHandle) {
    let cfg = Config::load();
    for card in cfg.cards.iter().filter(|c| c.enabled) {
        let Some(payload) = card_glass_payload(app, &card.id) else {
            continue;
        };
        if let Some(w) = app.get_webview_window(&card_label(&card.id)) {
            let _ = w.eval(&format!("window.__setWall && window.__setWall({payload});"));
        }
    }
    if cfg.dock.enabled {
        if let Some(w) = app.get_webview_window(dock_label()) {
            push_dock_glass(app, &w);
        }
    }
}

/// 卡片移动后推磨砂数据：
/// · 同一显示器 → 只发 id + 相对位置（轻量）：壁纸 data URL 140KB+，不能跟着拖动重发；
/// · 换显示器（跨屏拖动）→ 重推全量 —— 显示器的尺寸/原点/壁纸都变了，只推位置会错位。
/// 同时把未换屏时的绝对位置（pos）照旧推给主界面（参数面板「位置」跟着动）。
fn push_glass_pos(app: &AppHandle, id: &str) {
    let Some(w) = app.get_webview_window(&card_label(id)) else {
        return;
    };
    let Some(h) = hwnd_of(&w) else {
        return;
    };
    let Some((hmon, m)) = display::window_monitor(h) else {
        return;
    };
    let changed = last_mon()
        .lock()
        .map(|mut map| map.insert(id.to_string(), hmon) != Some(hmon))
        .unwrap_or(true);
    if changed {
        if let Some(payload) = card_glass_payload(app, id) {
            let _ = w.eval(&format!("window.__setWall && window.__setWall({payload});"));
        }
        return;
    }
    let Ok(p) = w.outer_position() else {
        return;
    };
    let s = w.scale_factor().unwrap_or(1.0);
    let rel = [(p.x as f64 - m.0 as f64) / s, (p.y as f64 - m.1 as f64) / s];
    let abs = [p.x as f64 / s, p.y as f64 / s];
    let _ = app.emit(
        "glass_pos",
        serde_json::json!({ "id": id, "pos": abs, "wpos": rel }),
    );
}

/// 切层级档：Desktop = 桌面层锁全开；Normal/Top = 退回普通窗口（可激活、可置顶）
fn apply_z_mode(app: &AppHandle, mode: u8) {
    Z_MODE.store(mode, Ordering::Relaxed);
    for (label, w) in app.webview_windows() {
        if !label.starts_with("card-") {
            continue;
        }
        match mode {
            0 => {
                let _ = w.set_focusable(false);
                if let Some(h) = hwnd_of(&w) {
                    apply_desktop_zorder(h);
                }
            }
            1 => {
                let _ = w.set_focusable(true);
                let _ = w.set_always_on_top(false);
            }
            _ => {
                let _ = w.set_focusable(true);
                let _ = w.set_always_on_top(true);
            }
        }
    }
}

fn hwnd_of(w: &WebviewWindow) -> Option<*mut core::ffi::c_void> {
    let handle = w.window_handle().ok()?;
    let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() else {
        return None;
    };
    Some(h.hwnd.get() as *mut core::ffi::c_void)
}

/// 卡片 chrome = 登记拖动对齐白名单 + 共用玻璃 chrome
fn apply_card_chrome(w: &WebviewWindow, size: [f32; 2], s: &config::Settings) {
    if let Some(hwnd) = hwnd_of(w) {
        guide::register(hwnd); // 拖动对齐的目标白名单：只认登记过的卡窗（主界面同名类、Dock 都不进）
    }
    apply_glass_chrome(w, size, s);
}

/// 卡片与 Dock 共用的玻璃窗 chrome 三合一：
/// ① DWM 系统圆角；② 剥 WS_CAPTION + 子类化 WM_NCCALCSIZE 消小框，再把尺寸压回设计值；
/// ③ 玻璃 = DWM 系统背景材质（acrylic/mica，真磨砂；本机实测 WCA 那条老路没效果）。
fn apply_glass_chrome(w: &WebviewWindow, size: [f32; 2], s: &config::Settings) {
    let Some(hwnd) = hwnd_of(w) else { return };
    unsafe {
        // ① 圆角：卡片自己画 16px 圆角（.card 已改成 inset:0 铺满窗口），窗口保持方角，
        //    否则 DWM 的 8px 圆角会把卡片的 16px 圆角切掉一圈。
        let pref: u32 = 1; // DWMWCP_DONOTROUND
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            33,
            &pref as *const _ as *const core::ffi::c_void,
            4,
        );
        // ③ 玻璃材质：38 = DWMWA_SYSTEMBACKDROP_TYPE（1=NONE / 2=MICA / 3=ACRYLIC），
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE（材质的明暗变体）。实测 DWM 材质在「永不聚焦的桌面层卡片」
        // 上稳定渲染，失焦回白的老问题（terminal#593）没有复现；WCA 那条路本机返回成功但无视觉变化。
        let (backdrop, dark): (u32, u32) = match s.glass_mode.as_str() {
            "acrylic" => (3, 1),
            "mica" => (2, 1),
            _ => (1, 0), // wca / off：关掉 DWM 背景，由 WCA（或无玻璃）兜底
        };
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            20,
            &dark as *const _ as *const core::ffi::c_void,
            4,
        );
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            38,
            &backdrop as *const _ as *const core::ffi::c_void,
            4,
        );
        // DWM 默认窗口边框会画在窗口最外沿（= 卡面外 6px 处），浅色壁纸下就是「卡片外面那个小框」→ 显式关掉
        let noborder: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            34,
            &noborder as *const _ as *const core::ffi::c_void,
            4,
        );

        // ② 剥框架样式（tao 会无条件加回，故再叠子类化兜底）
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, GWLP_WNDPROC,
            GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        };
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let stripped = (style
            & !(0x00C0_0000 // WS_CAPTION
                | 0x0004_0000 // WS_THICKFRAME
                | 0x0008_0000 // WS_SYSMENU
                | 0x0002_0000 // WS_MINIMIZEBOX
                | 0x0001_0000)) // WS_MAXIMIZEBOX
            | 0x8000_0000; // WS_POPUP
        SetWindowLongW(hwnd, GWL_STYLE, stripped as i32);

        let mut origs = ORIG_PROC.lock().unwrap();
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, card_wnd_proc as *const () as isize);
        if prev != 0 && origs.is_none() {
            *origs = Some(std::mem::transmute::<
                isize,
                windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC,
            >(prev));
        }
        drop(origs);

        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
    // NC 归零后客户区=旧外框，把尺寸压回设计值（外框=客户区=设计尺寸）
    use tauri::LogicalSize;
    let _ = w.set_size(tauri::Size::Logical(LogicalSize::new(
        size[0] as f64,
        size[1] as f64,
    )));

    // 建窗瞬间 tao 还带着 WS_CAPTION，系统可能已把 caption 画进窗口表面（半透明卡面会透出来）→
    // 强制整窗重绘一次把它擦掉（与「隐藏/重显」等效，实测能清掉 caption 残留）
    unsafe {
        windows_sys::Win32::Graphics::Gdi::RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            0x0001 | 0x0004 | 0x0400 | 0x0080 | 0x0100, // INVALIDATE|ERASE|FRAME|ALLCHILDREN|UPDATENOW
        );
    }

    // ③ 玻璃：dwm 模式已由 DWM 材质提供；只有 wca 模式才需要手工染色兜底
    if s.glass_mode == "wca" {
        apply_wca_glass(hwnd, s.glass_alpha);
    }
}

fn create_card(app: &AppHandle, cfg: &Config, card: &CardInstance) {
    let label = card_label(&card.id);
    if app.get_webview_window(&label).is_some() {
        return;
    }
    // 磁盘卡：按当前盘数决定建窗高度（派生值，见 effective_size）。
    // 必须在 first_paint 之前算好，否则冷启动会先按 config 的 180 建一次再缩，用户看得见闪一下。
    let sz = effective_size(
        card.kind,
        card.size,
        DISK_N.load(Ordering::Relaxed),
        DISK_STALE.load(Ordering::Relaxed),
    );
    let kind = serde_json::to_string(&card.kind).unwrap_or_else(|_| "\"Performance\"".into());
    let url = format!(
        "card.html?kind={}&id={}&glass={}&blur={}&dark={}&pinned={}&gpu={}&warn={}&rate={}&accent={},{},{}",
        kind.trim_matches('"'),
        card.id,
        cfg.settings.glass_alpha,
        cfg.settings.glass_blur,
        if matches!(cfg.settings.theme, config::Theme::Light) { 0 } else { 1 },
        if card.pinned { 1 } else { 0 },
        if card.show_gpu { 1 } else { 0 },
        if card.warn90 { 1 } else { 0 },
        // 刷新间隔必须走 URL：以前只在 card_update 里 eval __setRate，
        // 重启后卡片退回内置默认（实测六卡 __getRate() 全为 0，天气按 30s 而不是配置的 30min）
        card.refresh_ms,
        // 强调色同理走 URL：首帧就是主界面那套颜色，不用等 save_config 的推送（新加的卡也一样）
        cfg.settings.accent[0],
        cfg.settings.accent[1],
        cfg.settings.accent[2]
    );
    let win = match WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
        .title(format!("MiniCard · {}", card.kind.display_name()))
        .inner_size(sz[0] as f64, sz[1] as f64)
        .position(card.pos[0] as f64, card.pos[1] as f64)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .skip_taskbar(true)
        .focused(false)
        .always_on_top(matches!(cfg.settings.z_order, ZOrder::Top))
        .visible(false) // 先隐藏：chrome 处理 + 1px 抖动在隐藏时做，用户看不到未处理的裸窗和白条
        .build()
    {
        Ok(w) => w,
        Err(_) => return,
    };
    apply_card_chrome(&win, sz, &cfg.settings);

    // 桌面层级：普通窗口之下 + 点击不激活不抬升（四道锁见 apply_desktop_zorder 上方注释）
    if matches!(cfg.settings.z_order, ZOrder::Desktop) {
        // tao 自己算窗口风格就带 WS_EX_NOACTIVATE —— 比手加持久（手加的会被 tao 重写掉）
        let _ = win.set_focusable(false);
        if let Some(h) = hwnd_of(&win) {
            apply_desktop_zorder(h);
        }
    }

    // WebView2 的表面 bounds 不会跟着 NC 变化重算 → 左侧留 ~6px 未覆盖（WRY_WEBVIEW 白底）
    // = 用户报的「左边白色的一条」。一次 1px 尺寸抖动逼它重算，再 show()。
    nudge_and_show(&win, sz);

    // 拖动落盘：位置变了才写，写的是自己这张卡。
    // 位置**不吸附**（2026-09-28 用户：先不做吸到格点，位置自由）；对齐提示走 guide.rs：
    // 拖动中 WM_MOVING 里做磁吸 + 画辅助线，落点就是用户放下的地方。
    let last: Mutex<Option<(i32, i32)>> = Mutex::new(None);
    let id = card.id.clone();
    let app_move = app.clone();
    let win_ev = win.clone();
    let card_hwnd = hwnd_of(&win).map(|h| h as isize); // 销毁时从对齐白名单里注销（句柄会被系统复用）
    win.on_window_event(move |e| {
        if let tauri::WindowEvent::Destroyed = e {
            if let Some(h) = card_hwnd {
                guide::forget(h as windows_sys::Win32::Foundation::HWND);
            }
            return;
        }
        if let tauri::WindowEvent::Moved(p) = e {
            // ⚠️ scale 必须**事件到达时现取**（原来建窗时缓存一份）：把卡拖到另一台缩放
            //    不同的显示器后缓存值会过期 → 写盘/推送给主界面的逻辑坐标整体偏。
            //    与 overlay_card_positions 的实时口径保持一致（两处必须同源）。
            let s = win_ev.scale_factor().unwrap_or(1.0) as f64;
            let logical = ((p.x as f64 / s) as i32, (p.y as f64 / s) as i32);
            {
                let mut last = last.lock().unwrap();
                if *last == Some(logical) {
                    return;
                }
                *last = Some(logical);
            }
            // 位置落盘走节流（见 queue_pos）：拖动中这条事件每像素一枪，别每条都整份覆写盘
            queue_pos(PosUpdate::Card {
                id: id.clone(),
                pos: [logical.0 as f32, logical.1 as f32],
            });
            // 移动后推磨砂 + 位置（真值）：同屏只发相对位置、换屏重推全量（见 push_glass_pos）；
            // 主界面参数面板的「位置」也吃这条事件，不显示拖动中途的野坐标
            push_glass_pos(&app_move, &id);
        }
    });
}

/// 原生自绘进程（`minicard-bin --live`）：一个进程画全部卡片。
/// 主窗只负责持有句柄，配置仍以 config.toml 为唯一真源。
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

fn stop_native_cards() {
    if let Some(mut c) = NATIVE_CHILD.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// config ↔ 卡片窗口双向同步：enabled 的保证存在，禁用/删掉的关掉。
///
/// 上一次交给绘制进程的「启用卡 id 列表」：变了只记日志，**不重启进程**。
/// `minicard-bin --live` 自己按 config mtime 对齐窗口集合（见 `live.rs` 的
/// `reconcile_card_windows`）；以前在这里 stop+spawn 会让用户点一下「显示在桌面」
/// 就看到桌面上所有卡一起消失再出现（2026-12-10 反馈）。
static NATIVE_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn sync_cards(app: &AppHandle, cfg: &Config) {
    if cfg.settings.native_cards {
        // 原生自绘：关掉所有 card.html 窗口，起（或复用）绘制进程
        for card in &cfg.cards {
            if let Some(w) = app.get_webview_window(&card_label(&card.id)) {
                let _ = w.close();
            }
        }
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
                *last = want.clone();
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
        return;
    }
    stop_native_cards();
    for card in &cfg.cards {
        let label = card_label(&card.id);
        let exists = app.get_webview_window(&label).is_some();
        if card.enabled && !exists {
            create_card(app, cfg, card);
        } else if !card.enabled && exists {
            if let Some(w) = app.get_webview_window(&label) {
                let _ = w.close();
            }
        }
    }
    for (label, w) in app.webview_windows() {
        if let Some(id) = label.strip_prefix("card-") {
            if !cfg.cards.iter().any(|c| c.id == id) {
                let _ = w.close();
            }
        }
    }
}

/// 主界面改外观（强调色/玻璃/主题/模糊）后**不重启**自绘卡进程：
/// `minicard-bin --live` 按 config mtime 热载这些设置（白纱/模糊逐帧补间），
/// 松手重启会留下「卡片整体消失再出现」的空档（2026-12-06 用户反馈）。

/* ───────────── Dock（玻璃启动栏，0.1.2）：窗口 / 落盘 / 同步 / 命令 ───────────── */
/// 1px 尺寸抖动逼 WebView2 重算表面 bounds，再 show()（卡片与 Dock 共用，原因见 create_card 注释）
fn nudge_and_show(w: &WebviewWindow, sz: [f32; 2]) {
    use tauri::{LogicalSize, Size};
    let _ = w.set_size(Size::Logical(LogicalSize::new(
        (sz[0] + 1.0) as f64,
        (sz[1] + 1.0) as f64,
    )));
    std::thread::sleep(std::time::Duration::from_millis(40));
    let _ = w.set_size(Size::Logical(LogicalSize::new(sz[0] as f64, sz[1] as f64)));
    let _ = w.show();
}

/// Dock 落点：cx/y 未设置（<0）时按「主屏底部居中、距底边 8px」算好并写回 config
fn dock_pos(app: &AppHandle, d: &config::Dock, sz: [f32; 2]) -> (f32, f32) {
    if d.cx >= 0.0 && d.y >= 0.0 {
        return (d.cx - sz[0] / 2.0, d.y);
    }
    let (sw, sh, s) = match app.primary_monitor() {
        Ok(Some(m)) => (
            m.size().width as f64,
            m.size().height as f64,
            m.scale_factor(),
        ),
        _ => {
            let (w, h) = screen_size();
            (w as f64, h as f64, 1.0)
        }
    };
    let (lw, lh) = (sw / s, sh / s);
    let x = ((lw - sz[0] as f64) / 2.0) as f32;
    let y = (lh - 8.0 - sz[1] as f64) as f32;
    let mut cfg = Config::load();
    cfg.dock.cx = x + sz[0] / 2.0;
    cfg.dock.y = y;
    let _ = cfg.save();
    (x, y)
}

/// 指针关注区（逻辑 px）= **整个固定窗口**：指针进这一带 → 指针看门狗开始把真光标坐标推给
/// 页面（页面据此决定余量态与放大）。窗口本身含玻璃条、悬停余量与菜单预留三段。
fn dock_pointer_box(d: &config::Dock) -> [f32; 4] {
    let (x, y, w, h) = dock_window_rect(d);
    [x, y, w, h]
}

fn dock_set_pointer_box(d: &config::Dock) {
    *DOCK_POINTER_BOX.lock().unwrap() = dock_pointer_box(d);
    *DOCK_LAST.lock().unwrap() = Some(d.clone());
}

/// 拖放落点判位用的「最近一份 Dock 配置」：拖动时 Over 事件很密，
/// 每个事件都 `Config::load()` 读盘解析 TOML 会把事件循环拖住 → 这里放一份同步时的快照。
static DOCK_LAST: Mutex<Option<config::Dock>> = Mutex::new(None);

/// Dock 配置读改写锁：`dock_*` 命令与 `save_config` 都是「Config::load → 改 → save」，
/// 两个并发 invoke（比如同时改启动参数和分组分隔线）会互相把对方的改动盖掉 —— 这一段串行化。
/// 只在「读盘 + 改 + 写盘」之间持有，窗口操作 / IPC 推送都在锁外。
static DOCK_CFG_LOCK: Mutex<()> = Mutex::new(());

/// 拿 Dock 配置锁（中毒也继续：锁保护的是读写顺序，状态本身无内部分支）
fn dock_cfg_lock() -> std::sync::MutexGuard<'static, ()> {
    DOCK_CFG_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 拖放事件给的物理坐标（相对窗内）→ 插入位次：除以 scale 换成逻辑 x 再按图标中心判左右。
fn dock_drop_index(w: &WebviewWindow, pos: tauri::PhysicalPosition<f64>) -> usize {
    let s = w.scale_factor().unwrap_or(1.0);
    let d = DOCK_LAST
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| Config::load().dock);
    // 事件坐标是**窗内**的；条在常态下左边贴着侧向量（见 dock_bar_origin）→ 换成条内坐标
    let x = (pos.x / s) as f32 - dock_bar_origin(&d).0;
    d.insert_index_for_x(x)
}

/// 当前该给 Dock 留多少「条以上的高度」（逻辑 px）：悬停余量 28 与右键菜单高度取大者。
/// 0 = 常态（窗口只有玻璃条那么高，上方那 28px 不归我们）。
fn dock_extra() -> f32 {
    // 悬停要放开的高度 = 放大图标 + 名字气泡（DOCK_HOVER_EXTRA，比几何余量 DOCK_MARGIN 大）
    let hover = if DOCK_GROWN.load(Ordering::Relaxed) {
        DOCK_HOVER_EXTRA
    } else {
        0.0
    };
    hover.max(DOCK_MENU_EXTRA.load(Ordering::Relaxed) as f32)
}

/// 顶部预留 = max(悬停余量, 菜单预留)：Dock 窗**固定**这么高，余量靠窗口区域按需放开。
fn dock_top_reserve() -> f32 {
    DOCK_MARGIN.max(DOCK_MENU_RESERVE)
}

/// 侧向预留（逻辑 px）：F+3 的「位移 + 条宽外扩」让悬停时的玻璃比常态宽，窗口两侧要留出来，
/// 免得外扩的玻璃/图标被窗口边缘裁掉。算法与 `dock.html` 的逐帧布局**同一套**（扫指针位置取上界）。
fn dock_side_reserve(d: &config::Dock) -> f32 {
    // 单一实现：`minicard-core` 里与自绘端共用（算法照 dock.html 的逐帧布局扫上界）
    d.side_reserve()
}

/// 玻璃条在屏幕上的物理矩形（WM_MOVING 的对齐基准）。
/// 不能拿整个 Dock 窗口去吸：窗口含上下/两侧预留（顶部预留 172、两侧 side），
/// 按窗口边对齐会让看不见的预留边吸到屏幕上，条本身反而不齐。
/// 窗口高 = 条高 + 顶部预留（逻辑），用实际窗口高反推缩放；条在窗内水平居中。
fn dock_bar_rect_px(
    d: &config::Dock,
    win: &windows_sys::Win32::Foundation::RECT,
) -> windows_sys::Win32::Foundation::RECT {
    let win_w = (win.right - win.left) as f32;
    let win_h = (win.bottom - win.top) as f32;
    let logical_h = d.bar_height() + dock_top_reserve();
    let s = if logical_h > 0.0 {
        win_h / logical_h
    } else {
        1.0
    };
    let bar_w = d.bar_width() * s;
    let bar_h = d.bar_height() * s;
    let top = win.top as f32 + dock_top_reserve() * s;
    let cx = win.left as f32 + win_w / 2.0;
    windows_sys::Win32::Foundation::RECT {
        left: (cx - bar_w / 2.0).round() as i32,
        top: top.round() as i32,
        right: (cx + bar_w / 2.0).round() as i32,
        bottom: (top + bar_h).round() as i32,
    }
}

/// Dock 窗口的**固定**矩形（逻辑 px）：条永远贴窗口底边、上方常备 `dock_top_reserve()`、
/// 两侧各备侧向量 —— **悬停/开菜单都不再改它**（改几何会在合成器上留一帧错位，见坑 18）。
/// `d.cx/d.y` 的口径不变（中心 x + 虚拟 92 框的上边缘 = 条顶边往上 28）。
fn dock_window_rect(d: &config::Dock) -> (f32, f32, f32, f32) {
    let side = dock_side_reserve(d);
    let w = d.bar_width() + 2.0 * side;
    let bar_top = d.y + DOCK_MARGIN;
    (
        d.cx - w / 2.0,
        bar_top - dock_top_reserve(),
        w,
        d.bar_height() + dock_top_reserve(),
    )
}

/// 玻璃条左上角在**窗口内**的常态位置（逻辑 px）——悬停时条会向两侧外扩，这是「常态」值。
#[allow(dead_code)] // 页面布局用同一套数；Rust 侧供单测/诊断
fn dock_bar_origin(d: &config::Dock) -> (f32, f32) {
    (dock_side_reserve(d), dock_top_reserve())
}

/// 当前档位该放的窗口区域（逻辑 px，**窗口局部坐标**）：区域外的点系统根本不认为属于本窗
/// → 点击落到下面**任意进程**的窗口（2026-10-16 实测 PASS：`docs/verify/mc_dock_region_passthru.py`）。
/// 常态化只放玻璃条（上方 136 预留既不可见也不吃点击）；悬停/开菜单才放开那一段。
fn dock_region_rect(d: &config::Dock) -> (f32, f32, f32, f32) {
    let extra = dock_extra();
    let side = dock_side_reserve(d);
    let w = d.bar_width() + 2.0 * side;
    if extra <= 0.5 {
        // 常态比条本身左右各宽 DOCK_REGION_SLACK：进门那一拍页面先把条涨起来、看门狗要到
        // 下一拍（闲档 80ms）才把区域放开 —— 这段窗口里条会长出 ~9px，没有余量就被裁一下
        // （区域实测：10 个采样点里就这一处 6.5px 的裁切）。12px×64 的代价可以忽略。
        (
            side - DOCK_REGION_SLACK,
            dock_top_reserve(),
            d.bar_width() + 2.0 * DOCK_REGION_SLACK,
            d.bar_height(),
        )
    } else {
        // +8：给悬停名字气泡与菜单投影留几像素（悬停中多接几像素点击无副作用）；
        // 再夹到顶部预留内 —— 区域越出窗口的部分不生效（菜单会被裁），这里做最后一道闸门
        let e = (extra + 8.0).min(dock_top_reserve());
        (0.0, dock_top_reserve() - e, w, d.bar_height() + e)
    }
}

/// 把窗口区域设成当前档位该有的样子（**只设目标**，动画交给指针看门狗逐拍缓动）。
/// ⚠️ SetWindowRgn 成功后 region 归系统所有（别再 DeleteObject）；区域外的点不属于本窗 ——
/// 这就是「余量按需存在」的落地方式，比 HTTRANSPARENT 干净（不受同线程限制）。
///
/// ⚠️ 时序规矩（F++ 第三枪，两句话）：
/// - **放开**（区域变大）：立刻写。只大不小 → 任何一帧都包得住视觉，一次 SetWindowRgn 就够。
/// - **收回**（区域变小）：**等页面里的条缩完**（页面 rAF 落定后调 `dock_region_settle`，
///   或超时兜底）再一次收起。不能瞬收（会把还很大的条裁掉 —— 用户实测「缩回那一些有直接切掉」），
///   也不能逐拍缓动（区域 16ms 一拍、页面 5ms 一帧，两条曲线对不齐，收尾那几像素就是
///   用户听到的「变长/变短最后一下卡帧」；而且每拍 SetWindowRgn 都要整窗重绘）。
fn dock_apply_region(w: &WebviewWindow, d: &config::Dock) {
    let tgt = dock_region_target(d);
    *DOCK_REGION_TGT.lock().unwrap() = tgt;
    if !DOCK_REGION_ON.load(Ordering::Relaxed) {
        dock_region_snap(w);
        return;
    }
    let cur = *DOCK_REGION_CUR.lock().unwrap();
    let grows = tgt[0] <= cur[0] + 0.01
        && tgt[1] <= cur[1] + 0.01
        && tgt[2] >= cur[2] - 0.01
        && tgt[3] >= cur[3] - 0.01;
    if grows {
        *DOCK_REGION_PENDING.lock().unwrap() = None;
        dock_region_snap(w);
    } else {
        // 记「从什么时候开始等」，别覆盖已有计时（连续两次 apply 不该重置超时）
        let mut p = DOCK_REGION_PENDING.lock().unwrap();
        if p.is_none() {
            *p = Some(std::time::Instant::now());
        }
    }
}

/// 页面报「条与图标的动效都落定了」→ 区域该收就收（一次 SetWindowRgn）。
/// 页面在 `rafTick` 里 busy: true→false 那一下调，一击一次。
#[tauri::command]
fn dock_region_settle(app: AppHandle) {
    if DOCK_REGION_PENDING.lock().unwrap().is_none() {
        return;
    }
    let cfg = Config::load();
    let tgt = dock_region_target(&cfg.dock);
    *DOCK_REGION_TGT.lock().unwrap() = tgt;
    *DOCK_REGION_PENDING.lock().unwrap() = None;
    if let Some(w) = app.get_webview_window(dock_label()) {
        dock_region_snap(&w);
    }
}

fn dock_region_target(d: &config::Dock) -> [f32; 4] {
    let (x, y, cw, ch) = dock_region_rect(d);
    [x, y, x + cw, y + ch]
}

/// 立刻把区域落到目标（建窗 / 几何变化 / 换档用；悬停进出不要用这个）。
fn dock_apply_region_snap(w: &WebviewWindow, d: &config::Dock) {
    *DOCK_REGION_TGT.lock().unwrap() = dock_region_target(d);
    dock_region_snap(w);
}

fn dock_region_snap(w: &WebviewWindow) {
    let tgt = *DOCK_REGION_TGT.lock().unwrap();
    *DOCK_REGION_CUR.lock().unwrap() = tgt;
    DOCK_REGION_ON.store(true, Ordering::Relaxed);
    dock_region_write(w, tgt);
}

fn dock_region_write(w: &WebviewWindow, r: [f32; 4]) {
    let Some(hwnd) = hwnd_of(w) else { return };
    let s = w.scale_factor().unwrap_or(1.0) as f32;
    let rounded = [
        (r[0] * s).round() as i32,
        (r[1] * s).round() as i32,
        (r[2] * s).round() as i32,
        (r[3] * s).round() as i32,
    ];
    {
        let mut wr = DOCK_REGION_WRITTEN.lock().unwrap();
        if *wr == rounded {
            return; // 像素级没变就别再 SetWindowRgn（省重绘）
        }
        *wr = rounded;
    }
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn};
        let r = CreateRectRgn(rounded[0], rounded[1], rounded[2], rounded[3]);
        SetWindowRgn(hwnd, r, 1);
    }
}

/// 看门狗每拍调一次：区域「等页面落定」超时兜底（页面 settle 丢了也不至于永远开着）。
fn dock_region_tick(w: &WebviewWindow) -> bool {
    let expired = {
        let mut p = DOCK_REGION_PENDING.lock().unwrap();
        match *p {
            Some(t0) if t0.elapsed().as_millis() as u64 >= DOCK_REGION_SETTLE_MS => {
                *p = None;
                true
            }
            Some(_) => false,
            None => return false,
        }
    };
    if expired {
        let tgt = *DOCK_REGION_TGT.lock().unwrap();
        *DOCK_REGION_CUR.lock().unwrap() = tgt;
        dock_region_write(w, tgt);
    }
    DOCK_REGION_PENDING.lock().unwrap().is_some()
}

/// 用一次（原子）SetWindowPos 把 Dock 摆到当前余量态该在的位置/尺寸：
/// 位置+尺寸一起给，别用 tauri 的 set_size/set_position 两连发（中间那一下会先长高再挪位，看得见抖）
fn dock_apply_geom(w: &WebviewWindow, d: &config::Dock) {
    dock_set_pointer_box(d);
    let Some(hwnd) = hwnd_of(w) else { return };
    let (x, y, cw, ch) = dock_window_rect(d);
    let s = w.scale_factor().unwrap_or(1.0) as f32;
    let (px, py, pw, ph) = (
        (x * s).round() as i32,
        (y * s).round() as i32,
        (cw * s).round() as i32,
        (ch * s).round() as i32,
    );
    *DOCK_SELF_RECT.lock().unwrap() = [px, py, pw, ph]; // Moved 处理器据此跳过自摆位移
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
        };
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            px,
            py,
            pw,
            ph,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
    let _ = w.eval("window.__onResize && window.__onResize()");
    dock_apply_region_snap(w, d); // 几何固定，但条宽/档位/余量变了区域要跟着重摆（这类切换直接落位）
}

/// E3/F+2：鼠标压到玻璃条上（grown=true）/ 离开条与放大图标（false）→ 切换窗口**区域**。
/// 常态区域只有玻璃条（上方 136 预留既不可见也不吃点击，见 `dock_region_rect`）；放开区域只为给
/// 放大图标/气泡腾渲染与命中空间。**窗口几何自始至终不变**（改了就会在合成器上跳一帧，见坑 18）。
#[tauri::command]
async fn dock_hover(app: AppHandle, grown: bool) -> Result<(), String> {
    DOCK_GROWN.store(grown, Ordering::Relaxed);
    let cfg = Config::load();
    if let Some(w) = app.get_webview_window(dock_label()) {
        dock_apply_region(&w, &cfg.dock);
    }
    Ok(())
}

/// F2：右键菜单开/关 —— 菜单长在玻璃条上方，页面量好自己的高度报过来（`extra` = 需要的条以上高度，逻辑 px）。
/// 窗口高度取「悬停 28」与「菜单高度」的较大者，所以先开菜单再划走鼠标不会把菜单压扁。
#[tauri::command]
async fn dock_menu(app: AppHandle, open: bool, extra: f32) -> Result<(), String> {
    // 夹在预留内：区域不能越出窗口（越出部分不生效 → 菜单会被裁）
    let want = if open {
        extra.clamp(0.0, DOCK_MENU_RESERVE - 8.0).round() as i32
    } else {
        0
    };
    DOCK_MENU_EXTRA.store(want, Ordering::Relaxed);
    let cfg = Config::load();
    if let Some(w) = app.get_webview_window(dock_label()) {
        // 开菜单：区域**瞬开**（菜单面板是立刻出现的，缓动会把菜单上半截裁掉）；关菜单：缓动收回。
        if open {
            dock_apply_region_snap(&w, &cfg.dock);
        } else {
            dock_apply_region(&w, &cfg.dock);
        }
    }
    Ok(())
}

/// F1：拖放过程把「会插到第几位」推给页面画插入标线（`index = null` 收起）。
/// Dock 自注册拖放目标的回调（`dock_drop.rs` 在 UI 线程上调用）。
/// 坐标是窗内**物理 px**（与 wry 的 `DragDropEvent` 同口径）→ 与 DragDrop 分支共用 `dock_drop_index`。
fn dock_drop_hooks(win: WebviewWindow) -> dock_drop::Hooks {
    let (w1, w2, w3, w4) = (win.clone(), win.clone(), win.clone(), win);
    dock_drop::Hooks {
        enter: Box::new(move |x, y, paths| {
            let idx = dock_drop_index(&w1, tauri::PhysicalPosition::new(x as f64, y as f64));
            mlog(&format!(
                "dock drop(own): enter idx={idx} n={}",
                paths.len()
            ));
            push_dock_drop(&w1, Some(idx));
        }),
        over: Box::new(move |x, y| {
            let idx = dock_drop_index(&w2, tauri::PhysicalPosition::new(x as f64, y as f64));
            push_dock_drop(&w2, Some(idx));
        }),
        leave: Box::new(move || push_dock_drop(&w3, None)),
        drop: Box::new(move |x, y, paths| {
            let idx = dock_drop_index(&w4, tauri::PhysicalPosition::new(x as f64, y as f64));
            push_dock_drop(&w4, None);
            mlog(&format!("dock drop(own): Drop idx={idx} paths={paths:?}"));
            let app = w4.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = dock_add(app, paths, Some(idx)).await {
                    mlog(&format!("dock drop(own) ERR {e}"));
                }
            });
        }),
    }
}

fn push_dock_drop(w: &WebviewWindow, index: Option<usize>) {
    let js = match index {
        Some(i) => format!("window.__setDrop && window.__setDrop({{ index: {i} }});"),
        None => "window.__setDrop && window.__setDrop(null);".to_string(),
    };
    let _ = w.eval(&js);
}

/// Dock 的 URL 参数：尺寸档 / 放大强度 / 玻璃两参 / 明暗 / 强调色
fn dock_url(d: &config::Dock, s: &config::Settings) -> String {
    format!(
        "dock.html?size={}&mag={}&glass={}&blur={}&dark={}&pinned={}&accent={},{},{}",
        d.size,
        d.mag,
        s.glass_alpha,
        s.glass_blur,
        if matches!(s.theme, config::Theme::Light) {
            0
        } else {
            1
        },
        if d.pinned { 1 } else { 0 },
        s.accent[0],
        s.accent[1],
        s.accent[2]
    )
}

/// Dock 全量 payload（`get_dock` 命令与 `__setDock` 推送同一份形状）：
/// `{ enabled, pinned, size, mag, z, hide_desktop_icons, items: [{id,name,path,args,divider_before,icon}] }`
/// `icon` = 提取好的 PNG 绝对路径（前端 convertFileSrc 加载）；取不到 = null → 前端落首字母色块。
fn dock_payload(cfg: &Config) -> serde_json::Value {
    let items: Vec<serde_json::Value> = cfg
        .dock
        .items
        .iter()
        .map(|it| {
            serde_json::json!({
                "id": it.id,
                "name": if it.name.is_empty() { dock::display_name(&it.path) } else { it.name.clone() },
                "path": it.path,
                "args": it.args,
                "divider_before": it.divider_before,
                // `icon` = 实际用的 PNG；`icon_custom` = 这张是用户指定的（主界面据此决定「恢复自动」是否可点）
                "icon": dock::ensure_icon(it).map(|p| p.to_string_lossy().to_string()),
                "icon_custom": !it.icon.is_empty(),
            })
        })
        .collect();
    serde_json::json!({
        "enabled": cfg.dock.enabled,
        "pinned": cfg.dock.pinned,
        "size": cfg.dock.size,
        "mag": cfg.dock.mag,
        "z": if matches!(cfg.dock.z, ZOrder::Desktop) { "desktop" } else { "top" },
        "hide_desktop_icons": cfg.dock.hide_desktop_icons,
        "items": items,
    })
}

/// 建 Dock 窗（enabled=true 且不存在时）。骨架阶段：玻璃条 + 图标 + 拖动落盘 + 显隐随热键。
fn create_dock(app: &AppHandle, cfg: &Config) {
    if app.get_webview_window(dock_label()).is_some() {
        return;
    }
    let d = &cfg.dock;
    let sz = d.window_size(); // 虚拟 92 框（cx/y 的口径不变）
    let (x, vy) = dock_pos(app, d, sz); // 顺带把未设置的 cx/y 写回 config
    let mut dcur = d.clone();
    dcur.cx = x + sz[0] / 2.0;
    dcur.y = vy;
    DOCK_GROWN.store(false, Ordering::Relaxed);
    DOCK_MENU_EXTRA.store(0, Ordering::Relaxed);
    *DOCK_SELF_RECT.lock().unwrap() = [0, 0, 0, 0];
    dock_set_pointer_box(&dcur);
    // 窗口**固定**（条 + 上方预留 + 两侧侧向量）；余量靠区域按需放开，几何永不变
    let (wx, wy, ww, wh) = dock_window_rect(&dcur);
    let url = dock_url(d, &cfg.settings);
    let win = match WebviewWindowBuilder::new(app, dock_label(), WebviewUrl::App(url.into()))
        .title("MiniCard · Dock")
        .inner_size(ww as f64, wh as f64)
        .position(wx as f64, wy as f64)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .skip_taskbar(true)
        .focused(false)
        .shadow(false)
        .always_on_top(matches!(d.z, ZOrder::Top))
        .visible(false)
        .build()
    {
        Ok(w) => w,
        Err(e) => {
            mlog(&format!("create_dock: build ERR {e}"));
            return;
        }
    };
    apply_glass_chrome(&win, [ww, wh], &cfg.settings);
    // Dock 永不激活（点图标不抢焦点）；桌面层档再叠桌面锚点
    let _ = win.set_focusable(false);
    let desk = matches!(d.z, ZOrder::Desktop);
    DOCK_DESKTOP_LOCK.store(desk, Ordering::Relaxed);
    if let Some(h) = hwnd_of(&win) {
        DOCK_HWND.store(h as isize, Ordering::Relaxed);
        if desk {
            apply_desktop_zorder(h);
        }
    }
    dock_apply_region_snap(&win, &cfg.dock); // 初始区域 = 常态（只有玻璃条，上方预留不吃点击）
    nudge_and_show(&win, [ww, wh]);
    // 文件拖入：wry 的 WindowEvent::DragDrop 在本机 WebView2 上收不到（见 dock_drop.rs 头注释），
    // 自注册 IDropTarget 兜住 —— 与上面 DragDrop 分支同一套落点判位。
    dock_drop::install_async(app.clone(), dock_label(), dock_drop_hooks);

    // 拖动落盘：写「中心 x + 上边缘 y」（宽随图标数变，按中心回推才不会漂）。
    // ⚠️ 余量态来回切是**我们**动的窗口 → 按 DOCK_SELF_RECT 跳过，否则 y 每切一次写歪 28px
    let last: Mutex<Option<(i32, i32)>> = Mutex::new(None);
    let app_move = app.clone();
    let win_ev = win.clone();
    win.on_window_event(move |e| match e {
        tauri::WindowEvent::DragDrop(d) => match d {
            // F1：拖 exe/lnk 到条上 —— Enter/Over 只推「会插到第几位」给页面画插入标线，
            // Drop 才真插（插到落点对应的位次，落点由 Event 给的物理坐标 ÷ scale 换算成窗内逻辑 x）
            tauri::DragDropEvent::Enter { position, .. } => {
                push_dock_drop(&win_ev, Some(dock_drop_index(&win_ev, *position)));
            }
            tauri::DragDropEvent::Over { position } => {
                push_dock_drop(&win_ev, Some(dock_drop_index(&win_ev, *position)));
            }
            tauri::DragDropEvent::Drop { paths, position } => {
                let idx = dock_drop_index(&win_ev, *position);
                push_dock_drop(&win_ev, None);
                let paths: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                mlog(&format!("dock drop: idx={idx} paths={paths:?}"));
                let app_drop = app_move.clone();
                // 事件回调在事件循环线程上：加条目要提图标（IO+GDI）+ 写盘 → 甩到异步里做
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = dock_add(app_drop, paths, Some(idx)).await {
                        mlog(&format!("dock drop ERR {e}"));
                    }
                });
            }
            tauri::DragDropEvent::Leave => push_dock_drop(&win_ev, None),
            _ => {}
        },
        tauri::WindowEvent::Moved(p) => {
            let s = win_ev.scale_factor().unwrap_or(1.0) as f64;
            {
                let self_rect = *DOCK_SELF_RECT.lock().unwrap();
                let h = win_ev.outer_size().map(|z| z.height as i32).unwrap_or(0);
                if self_rect != [0, 0, 0, 0]
                    && p.x == self_rect[0]
                    && p.y == self_rect[1]
                    && h == self_rect[3]
                {
                    return;
                }
            }
            let logical = ((p.x as f64 / s) as i32, (p.y as f64 / s) as i32);
            {
                let mut last = last.lock().unwrap();
                if *last == Some(logical) {
                    return;
                }
                *last = Some(logical);
            }
            let w = win_ev
                .outer_size()
                .map(|z| z.width as f64 / s)
                .unwrap_or(sz[0] as f64);
            // 存的是「虚拟 92 框的上边缘」= 条顶边往上 28：窗口上边缘比它高 (预留 − 28)，恒定
            let grow = DOCK_MARGIN - dock_top_reserve();
            // 同卡片：落盘节流（拖动中 Moved 每像素一枪，别整份覆写 config）
            queue_pos(PosUpdate::Dock {
                cx: (logical.0 as f64 + w / 2.0) as f32,
                y: logical.1 as f32 - grow,
            });
            push_dock_glass(&app_move, &win_ev);
        }
        _ => {}
    });
}

/// 推 Dock 的磨砂数据（全量；窗不高频重定位，直接全量最简单）
fn push_dock_glass(app: &AppHandle, w: &WebviewWindow) {
    if let Some(payload) = window_glass_payload(app, dock_label()) {
        let _ = w.eval(&format!("window.__setWall && window.__setWall({payload});"));
    }
}

/// config ↔ Dock 窗口双向同步：enabled 保证存在（尺寸档/条目数变了就 set_size + 按 cx 回推左上角），
/// 关掉就关窗；最新 payload 推给页面。
fn sync_dock(app: &AppHandle, cfg: &Config) {
    // `dock.native` = Dock 也走 Rust 自绘：这条 WebView 窗彻底不建，
    // 由 minicard-bin 里的 dock 模块画（回退：把 native 设回 false 即可）
    if cfg.dock.native {
        if let Some(w) = app.get_webview_window(dock_label()) {
            let _ = w.close();
            DOCK_HWND.store(0, Ordering::Relaxed);
            DOCK_DESKTOP_LOCK.store(false, Ordering::Relaxed);
        }
        return;
    }
    if cfg.dock.enabled && app.get_webview_window(dock_label()).is_none() {
        create_dock(app, cfg);
    }
    let Some(w) = app.get_webview_window(dock_label()) else {
        return;
    };
    if !cfg.dock.enabled {
        let _ = w.close();
        DOCK_HWND.store(0, Ordering::Relaxed);
        DOCK_DESKTOP_LOCK.store(false, Ordering::Relaxed);
        DOCK_MENU_EXTRA.store(0, Ordering::Relaxed);
        *DOCK_POINTER_BOX.lock().unwrap() = [0.0, 0.0, 0.0, 0.0];
        *DOCK_LAST.lock().unwrap() = None;
        return;
    }
    dock_set_pointer_box(&cfg.dock);
    // 尺寸 / 位置：宽随条目数与档位变，高随「余量态」变（常态 = 只有玻璃条那么高 + 上边缘下移 28）
    let want = dock_window_rect(&cfg.dock);
    if let (Ok(pos), Ok(size)) = (w.outer_position(), w.outer_size()) {
        let s = w.scale_factor().unwrap_or(1.0) as f32;
        let (cx, cy) = (pos.x as f32 / s, pos.y as f32 / s);
        let (cw, ch) = (size.width as f32 / s, size.height as f32 / s);
        if (cx - want.0).abs() > 0.5
            || (cy - want.1).abs() > 0.5
            || (cw - want.2).abs() > 0.5
            || (ch - want.3).abs() > 0.5
        {
            dock_apply_geom(&w, &cfg.dock);
        }
    }
    // 层级
    let desk = matches!(cfg.dock.z, ZOrder::Desktop);
    DOCK_DESKTOP_LOCK.store(desk, Ordering::Relaxed);
    let set_top = w.set_always_on_top(matches!(cfg.dock.z, ZOrder::Top));
    if let Some(h) = hwnd_of(&w) {
        let ex =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongW(h, -20) as u32 };
        mlog(&format!(
            "dock z: cfg={:?} desk={desk} set_top={set_top:?} ex=0x{ex:08x} TOPMOST={}",
            cfg.dock.z,
            (ex & 0x8) != 0
        ));
        DOCK_HWND.store(h as isize, Ordering::Relaxed);
        if desk {
            apply_desktop_zorder(h);
        }
    }
    // 内容 / 参数
    let payload = dock_payload(cfg);
    let _ = w.eval(&format!("window.__setDock && window.__setDock({payload});"));
}

/// Dock 全量配置（含逐条目的图标缓存路径 + **运行态**）；图标提取是 IO+GDI 活 → spawn_blocking。
/// 运行态只在这条路上加（`sync_dock` 那份 payload 不带）：主界面预览要跟真条一样显示运行指示点，
/// 而真条的指示点本来就有 2s 一轮的推送线程，不需要每次同步都扫一遍窗口。
#[tauri::command]
async fn get_dock() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = Config::load();
        let mut p = dock_payload(&cfg);
        let run = dock::running_set();
        if let Some(items) = p.get_mut("items").and_then(|v| v.as_array_mut()) {
            for it in items.iter_mut() {
                let path = it
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let key = dock::match_key(&path);
                let on = !key.is_empty() && !dock::is_url(&path) && dock::item_running(&key, &run);
                if let Some(o) = it.as_object_mut() {
                    o.insert("running".into(), serde_json::Value::Bool(on));
                }
            }
        }
        p
    })
    .await
    .map_err(|e| e.to_string())
}

/// Dock 的磨砂 payload（形状同卡片 get_glass）
#[tauri::command]
fn dock_glass(app: AppHandle) -> serde_json::Value {
    if let Some(p) = window_glass_payload(&app, dock_label()) {
        return p;
    }
    // 原生 Dock（0.1.3 起默认）不建 WebView 窗 → 上面那条必然落空。主界面「Dock 预览」嵌的
    // 就是 dock.html，它同样靠 dock_glass 拿壁纸切片；拿不到只剩 9% 白纱 + 10% 描边，
    // 浅色舞台上看就是「只有图标、没有 Dock」（用户 2026-11-16 报）。这里按 config 里的
    // Dock 矩形合成同一份 payload。
    match dock_glass_virtual(&app) {
        Some(p) => p,
        None => serde_json::json!({ "wall": null }),
    }
}

/// 给「没有窗口」的 Dock 合成磨砂 payload：按 `dock_window_rect`（逻辑 px）找所在显示器，
/// 换算成 dock.html 要的 `mon`（该屏逻辑尺寸）/ `pos`（窗口相对该屏的逻辑位置）。
///
/// 缩放取主窗的：预览里只是一段被模糊 30px 的壁纸切片，多屏混合 DPI 下偏几十像素看不出来；
/// 单屏（绝对多数）下与真 Dock 窗的口径完全一致。
fn dock_glass_virtual(app: &AppHandle) -> Option<serde_json::Value> {
    let cfg = Config::load();
    let (x, y, w, h) = dock_window_rect(&cfg.dock);
    let s = app
        .get_webview_window("main")
        .and_then(|w| w.scale_factor().ok())
        .unwrap_or(1.0) as f64;
    let px = (x as f64 + w as f64 / 2.0) * s;
    let py = (y as f64 + h as f64 / 2.0) * s;
    let mon = display::monitors()
        .into_iter()
        .map(|(m, _)| m)
        .find(|m| px >= m.0 as f64 && px < m.2 as f64 && py >= m.1 as f64 && py < m.3 as f64)?;
    let mon_logical = [(mon.2 - mon.0) as f64 / s, (mon.3 - mon.1) as f64 / s];
    let pos = [x as f64 - mon.0 as f64 / s, y as f64 - mon.1 as f64 / s];
    // 预览的 iframe 只比玻璃条高 28px（index.html 的窗口公式：条高 + 28），没有真窗上方
    // 172px 的放大预留。真窗 payload 的 `pos` 是**窗口**位置，照它铺壁纸会整体偏上 ~144px
    // （颜色明显偏亮）。所以附加一个 `bar`：条左上角在屏上的位置，dock.html 见到它就按条对齐。
    let bar = [
        (x + dock_side_reserve(&cfg.dock)) as f64 - mon.0 as f64 / s,
        (y + dock_top_reserve()) as f64 - mon.1 as f64 / s,
    ];
    Some(serde_json::json!({
        "wall": wallpaper_data_url_cached(),
        "mon": mon_logical,
        "pos": pos,
        "bar": bar,
        "blur": cfg.settings.glass_blur,
        "alpha": cfg.settings.glass_alpha,
    }))
}

/// Dock 配置改动后的统一收尾：同步 Dock 窗 + 把同一份 payload 推给主界面 Dock 页
fn dock_after_change(app: &AppHandle, cfg: &Config) {
    sync_dock(app, cfg);
    native_main::refresh();
    let payload = dock_payload(cfg);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval(&format!(
            "window.__setDockPage && window.__setDockPage({payload});"
        ));
    }
}

/// 加条目（主界面选文件 / 拖放到 Dock 都走这条）：名字按路径推、图标当场提好再落盘，
/// 免得前端先闪一下字母块。同路径重复直接跳过；图标是 IO+GDI 活 → 整段进 spawn_blocking。
/// `index` = 插到第几位（F1 拖入用；不传 = 追加到末尾）。
#[tauri::command]
async fn dock_add(
    app: AppHandle,
    paths: Vec<String>,
    index: Option<usize>,
) -> Result<serde_json::Value, String> {
    let at = index.unwrap_or(usize::MAX);
    let cfg = tauri::async_runtime::spawn_blocking(move || -> Result<Config, String> {
        let _g = dock_cfg_lock();
        let mut cfg = Config::load();
        let mut n = 0usize;
        for raw in paths {
            let p = raw.trim().to_string();
            if p.is_empty()
                || cfg
                    .dock
                    .items
                    .iter()
                    .any(|it| it.path.eq_ignore_ascii_case(&p))
            {
                continue;
            }
            let mut id = dock::short_id();
            while cfg.dock.items.iter().any(|it| it.id == id) {
                id = dock::short_id();
            }
            let item = config::DockItem {
                id,
                name: dock::display_name(&p),
                path: p,
                args: String::new(),
                icon: String::new(),
                divider_before: false,
            };
            let _ = dock::ensure_icon(&item);
            // 位次：落点那一位（多个路径按顺序依次插进去），末尾追加时 at 取了 usize::MAX
            let pos = at.saturating_add(n).min(cfg.dock.items.len());
            cfg.dock.items.insert(pos, item);
            n += 1;
        }
        cfg.save()?;
        Ok(cfg)
    })
    .await
    .map_err(|e| e.to_string())??;
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// 删条目
#[tauri::command]
async fn dock_remove(app: AppHandle, id: String) -> Result<serde_json::Value, String> {
    let cfg = {
        let _g = dock_cfg_lock();
        let mut cfg = Config::load();
        cfg.dock.items.retain(|it| it.id != id);
        cfg.save()?;
        cfg
    };
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// 按给定顺序重排：只认已知 id，没列到的按原相对顺序追加到末尾（少传不会漏条目）
#[tauri::command]
async fn dock_reorder(app: AppHandle, ids: Vec<String>) -> Result<serde_json::Value, String> {
    let cfg = {
        let _g = dock_cfg_lock();
        let mut cfg = Config::load();
        let mut rest = cfg.dock.items.clone();
        let mut out: Vec<config::DockItem> = Vec::new();
        for id in &ids {
            if let Some(pos) = rest.iter().position(|it| &it.id == id) {
                out.push(rest.remove(pos));
            }
        }
        out.extend(rest);
        cfg.dock.items = out;
        cfg.save()?;
        cfg
    };
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// 单条目设置（主界面 Dock 页逐条编辑）：启动参数 / 自定义图标 / 分组分隔线。
/// · 三个参数各传 `None` = 这一项不动（三个控件分别保存，互不覆盖）
/// · `icon` 传空串 = 恢复自动提取；非空 = 复制/缩放成 PNG 存进 icons 目录
/// · 图标是解码 + 缩放（IO/CPU）活 → 整段进 spawn_blocking
#[tauri::command]
async fn dock_item_update(
    app: AppHandle,
    id: String,
    args: Option<String>,
    icon: Option<String>,
    divider: Option<bool>,
) -> Result<serde_json::Value, String> {
    let cfg = tauri::async_runtime::spawn_blocking(move || -> Result<Config, String> {
        let _g = dock_cfg_lock();
        let mut cfg = Config::load();
        let Some(item) = cfg.dock.items.iter_mut().find(|it| it.id == id) else {
            return Err("这个 Dock 条目已经不存在了".into());
        };
        if let Some(a) = args {
            item.args = a.trim().to_string();
        }
        if let Some(p) = icon {
            if p.trim().is_empty() {
                item.icon.clear();
            } else {
                item.icon = dock::custom_icon(&id, &p)?;
            }
        }
        if let Some(d) = divider {
            item.divider_before = d;
        }
        cfg.save()?;
        Ok(cfg)
    })
    .await
    .map_err(|e| e.to_string())??;
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// Dock 设置项（启用/固定位置/尺寸/放大/层级/隐藏桌面图标）。
/// · 条目增删排序走各自命令 → 这里**忽略 payload 里的 items**（页面列表可能是旧的，会吃掉刚加的条目）
/// · `cx/y/auto_hide` 同理以盘上活值为准（刚拖过窗口的那一下就写在盘上，别被页面的旧值顶掉）
/// · 尺寸过 `snap_size` 闸门（手改 config 的野值也在 Rust 侧收口）
#[tauri::command]
async fn dock_update(app: AppHandle, dock: config::Dock) -> Result<serde_json::Value, String> {
    let (cfg, switched) = {
        let _g = dock_cfg_lock();
        let mut cfg = Config::load();
        let mut d = dock;
        // 原生/自绘是运行时形态，不由 Dock 设置页改；旧前端 payload 缺这个字段时
        // serde 会按 Dock::default 取 false，必须从盘上真值补回来。
        d.native = cfg.dock.native;
        d.cx = cfg.dock.cx;
        d.y = cfg.dock.y;
        d.auto_hide = cfg.dock.auto_hide;
        d.items = cfg.dock.items.clone();
        d.size = cfg.dock.snap_size(d.size);
        d.mag = d.mag.min(100);
        let switched = d.enabled != cfg.dock.enabled || d.native != cfg.dock.native;
        if d.hide_desktop_icons != cfg.dock.hide_desktop_icons {
            dock::set_desktop_icons(d.hide_desktop_icons)?;
        }
        cfg.dock = d;
        cfg.save()?;
        (cfg, switched)
    };
    // 原生 Dock 的窗口集合在绘制进程启动时就定了：开关切换必须重启子进程，
    // 否则关掉后条还挂在桌面上（开关→没有任何反应）。
    if switched {
        stop_native_cards();
        ensure_native_cards(&app, &cfg);
    }
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// 点图标（D 段起的主入口）：**未运行 → 启动**；**已运行 → 前台/最小化**。
/// 「运行中」以 Rust 侧 EnumWindows 真值为准（不信前端那份 2s 前的状态），
/// 返回 `launched` / `activated` / `minimized` / `flash` 给前端决定弹不弹跳
#[tauri::command]
async fn dock_click(id: String) -> Result<String, String> {
    let cfg = Config::load();
    let item = cfg
        .dock
        .items
        .iter()
        .find(|it| it.id == id)
        .ok_or("条目不存在")?
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        let key = dock::match_key(&item.path);
        if !key.is_empty()
            && !dock::is_url(&item.path)
            && dock::item_running(&key, &dock::running_set())
        {
            match dock::activate_or_minimize(&key) {
                Ok(s) => Ok(s),
                Err(e) => {
                    // 运行中但没有可激活的窗口（托盘应用 / launcher 只剩隐藏窗 / 窗口在别的会话）
                    // → 退回「再启动一次」：单实例应用会自己把已有窗口唤到前面（微信 / QQ音乐 / Steam 都是）
                    crate::mlog(&format!("dock click 回退启动：{e}"));
                    dock::launch(&item).map(|_| "launched")
                }
            }
        } else {
            dock::launch(&item).map(|_| "launched")
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|s| s.to_string())
}

/// 点图标 → 启动（保留这条原始能力：脚本 / 以后拖放「启动」用得上）
#[tauri::command]
async fn dock_launch(id: String) -> Result<(), String> {
    let cfg = Config::load();
    let item = cfg
        .dock
        .items
        .iter()
        .find(|it| it.id == id)
        .ok_or("条目不存在")?
        .clone();
    tauri::async_runtime::spawn_blocking(move || dock::launch(&item))
        .await
        .map_err(|e| e.to_string())?
}

/// 右键「打开所在文件夹」
#[tauri::command]
async fn dock_reveal(path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || dock::reveal(&path))
        .await
        .map_err(|e| e.to_string())?
}

/// 切到主界面 Dock 页（幂等：已经在 Dock 页就不动）。
/// 主窗是「用时建、闲时销毁」的 —— 刚按需重建那拍页面还没跑起来，eval 会被丢掉，
/// 所以调用方按 150ms 重发几次，直到页面自己跑起来接住这一枪。
const GOTO_DOCK_PAGE_JS: &str = "(function(){var p=document.getElementById('page-dock');\
if(p&&!p.classList.contains('active')&&window.__gotoDockPage){window.__gotoDockPage();}})()";

/// F2：右键空白「Dock 设置」→ 唤回主窗并切到 Dock 页
#[tauri::command]
async fn dock_open_settings(app: AppHandle) -> Result<(), String> {
    show_main(&app);
    if native_main::enabled() && native_main::is_open() {
        native_main::show_page(minicard_mainui::Page::Settings);
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || {
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.eval(GOTO_DOCK_PAGE_JS);
            }
        }
    });
    Ok(())
}

/// 桌面图标显隐开关：写注册表 + 通知外壳；同时把真值写回 config 并广播
#[tauri::command]
async fn dock_set_desktop_icons(app: AppHandle, on: bool) -> Result<serde_json::Value, String> {
    dock::set_desktop_icons(on)?;
    let mut cfg = Config::load();
    cfg.dock.hide_desktop_icons = on;
    cfg.save()?;
    dock_after_change(&app, &cfg);
    Ok(dock_payload(&cfg))
}

/// 桌面图标的**真实**状态（桌面右键改过就按注册表来，别显示我们自己的旧值）
#[tauri::command]
async fn dock_desktop_icons_state() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| dock::desktop_icons_hidden().unwrap_or(false))
        .await
        .map_err(|e| e.to_string())
}

/// 托盘：主窗口藏起来之后的回家路
/// 把主窗口叫回来。托盘左键单击与菜单「显示主窗口」共用这一条，
/// 免得两处各写一遍 show/unminimize/set_focus。
fn show_main(app: &AppHandle) {
    if native_main::enabled() && native_main::is_open() {
        native_main::show();
        return;
    }
    if let Some(w) = ensure_main(app) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 主窗 chrome：位置/尺寸（config 真值）+ 系统不圆角 + 精确尺寸 HICON。
/// 冷启动与托盘唤回（按需重建）共用 —— 原来这段只写死在 setup 的启动路径里。
fn apply_main_chrome(w: &WebviewWindow, bounds: [f32; 4]) {
    use tauri::{LogicalPosition, LogicalSize};
    let _ = w.set_position(tauri::Position::Logical(LogicalPosition::new(
        bounds[0] as f64,
        bounds[1] as f64,
    )));
    let _ = w.set_size(tauri::Size::Logical(LogicalSize::new(
        bounds[2] as f64,
        bounds[3] as f64,
    )));
    if let Ok(h) = w.window_handle() {
        if let raw_window_handle::RawWindowHandle::Win32(h) = h.as_raw() {
            let pref: u32 = 1; // DWMWCP_DONOTROUND：圆角交给 CSS（主窗真透明 + --radius-win 18px），系统 8px 会切掉 CSS 圆角
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    h.hwnd.get() as *mut core::ffi::c_void,
                    33,
                    &pref as *const _ as *const core::ffi::c_void,
                    4,
                );
                // 窗口图标：Tauri 只给系统一个 16×16 的小图标（实测 ICON_SMALL=16×16），
                // 而任务栏在 100% DPI 下按 24px 绘制 → explorer 把 16px 拉伸到 24 → 发虚。
                // 这里改成按目标尺寸给单帧 ico 造的精确 HICON，让 explorer 1:1 画。
                set_exact_window_icons(h.hwnd.get() as windows_sys::Win32::Foundation::HWND);
            }
        }
    }
}

/// 主窗按需创建：不存在就按 tauri.conf.json 的声明（`"create": false`）现建，
/// 位置/尺寸吃 config.toml。建窗顺序与冷启动一致：先隐藏建好 → chrome（含 24px HICON）
/// → show —— 图标必须在首次显示前设好，否则任务栏按钮会先用 Tauri 的 16px 图标建好、之后不刷新。
fn ensure_main(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("main") {
        return Some(w);
    }
    let cfg = Config::load();
    let wc = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")?
        .clone();
    let builder = match WebviewWindowBuilder::from_config(app, &wc) {
        Ok(b) => b,
        Err(e) => {
            mlog(&format!("ensure_main: from_config ERR {e}"));
            return None;
        }
    };
    let win = match builder.build() {
        Ok(w) => w,
        Err(e) => {
            mlog(&format!("ensure_main: build ERR {e}"));
            return None;
        }
    };
    apply_main_chrome(&win, cfg.main_window);
    // 托盘关闭时是最大化：几何落的是「上次正常窗口」的外框（overlay_main_bounds 在最大化
    // 时不覆盖它），所以这里必须补一枪 maximize()。少了它唤回后窗口只是「摆成了正常尺寸，
    // 却没最大化」：body 没有 .maxed（18px 圆角直接露在桌面上）、◻ 还画成「最大化」。
    // 顺序：chrome（含 HICON）→ maximize → show —— maximize 会顺带显示窗口，
    // 图标仍然在首次显示之前设好。
    if cfg.main_maxed {
        if let Err(e) = win.maximize() {
            mlog(&format!("ensure_main: maximize ERR {e}"));
        }
    }
    // 以窗口真值为准（maximize 失败时别把 ◻ 画成「还原」）
    let maxed_now = win.is_maximized().unwrap_or(cfg.main_maxed);
    if maxed_now != cfg.main_maxed {
        mlog(&format!(
            "ensure_main: maxed mismatch want={} real={maxed_now}",
            cfg.main_maxed
        ));
    }
    MAIN_MAXED.store(maxed_now, Ordering::Relaxed);
    if let Err(e) = win.show() {
        mlog(&format!("ensure_main: show ERR {e}"));
    }
    // 0.1.3：自动检查的 update_available 事件只在主窗活着时能收到（主窗闲时销毁）→
    // 在 config 里记了待更新版本，主窗重建时补发一次（延迟 1s 等前端 listener 挂上）。
    if let Some(latest) = cfg.settings.pending_update.clone() {
        let app2 = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let cur = app2.package_info().version.to_string();
            let payload = serde_json::json!({
                "has_new": true,
                "latest": latest,
                "current": cur,
                "can_update": false,
                "pending": true,
            });
            let _ = app2.emit("update_available", payload);
        });
    }
    Some(win)
}

/// G 段（0.1.2）：自绘托盘菜单的菜单项动作。
/// 顺序 = **先执行动作、再关窗**（tray-menu-plan 坑 #4）：`show_main` 会抢焦点，
/// 顺带触发菜单的 blur 关闭；显式再关一次让顺序确定（关两次无副作用）。
/// async：动作里可能建主窗（同步命令建窗会跟消息循环互等 → IPC 冻死）。
#[tauri::command]
async fn menu_pick(app: AppHandle, id: String) -> Result<(), String> {
    match id.as_str() {
        "show" => show_main(&app),
        "quit" => quit(&app),
        _ => {}
    }
    tray_menu::hide(&app);
    Ok(())
}

/// G 段（0.1.2）：关闭自绘托盘菜单（ESC / 点在菜单盒外的透明区）
#[tauri::command]
async fn menu_close(app: AppHandle) -> Result<(), String> {
    tray_menu::hide(&app);
    Ok(())
}

/// 主窗生命周期日志（%TEMP%\minicard-mainwin.log）：只记关键事件与错误。
/// 主窗「用时建、闲时销毁」是新机制，出支持问题先看这里（以前 .ok()? 会把失败吞掉）。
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

/// 主窗休眠：落盘位置 → 真销毁 webview（「关闭到托盘」+「最小化闲置」都走这里）。
/// 以前隐藏/最小化都保活 —— 一个不显示的主窗常驻 153MB 工作集 / 108MB 提交（实测）。
/// 唤回统一走 show_main → ensure_main 重建；托盘图标是唯一回家路，不受影响。
fn sleep_main(app: &AppHandle) {
    if native_main::enabled() && native_main::is_open() {
        native_main::hide();
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        persist_bounds(&w);
        if let Err(e) = w.destroy() {
            mlog(&format!("sleep_main: destroy ERR {e}"));
        }
    }
}

fn build_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    // 0.1.2 G 段：右键菜单改**自绘**（`tray_menu.rs` + `web/menu.html`）。
    // 原来挂的 Windows 原生菜单（muda → TrackPopupMenu）已移除：它的文字左侧有 46px 固定空槽、
    // 行高与悬停高亮几何全是系统度量，没有 CSS 可写 —— 悬停时高亮左半截是空的（docs/tray-menu-plan.md）。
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
                    // Windows 习惯：左键单击 = 直接开主界面（先把菜单收起 —— 托盘点击不改前台，菜单等不到失焦）
                    MouseButton::Left => {
                        tray_menu::hide(tray.app_handle());
                        show_main(tray.app_handle());
                    }
                    // 右键 = 开 / 收自绘菜单（toggle）；位置按图标矩形现算（物理 px → 逻辑，见 tray_menu）
                    MouseButton::Right => tray_menu::toggle(tray.app_handle(), rect),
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
    // 网页版 Dock（native=false）在**本进程**里 ShellExecuteW 起图标应用，子进程继承本进程环境。
    // 从终端 / IDE 启动 mini-card 时壳里的 `ELECTRON_RUN_AS_NODE=1`（VS Code、DSH 把 Electron
    // 当 node 用的开关）会一起传下去 —— 被点开的 Hermes / DeepSeek Harness 会安静地秒退。
    // 原生 Dock 那条路（minicard-bin）在它自己的 main 里也清了一遍。
    // 取证脚本：docs/verify/verify_hermes_start.ps1
    std::env::remove_var("ELECTRON_RUN_AS_NODE");

    ensure_single_instance();
    update::cleanup_old_exes(); // 清掉上一轮自更新留下的 mini-card.old*.exe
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
        // Dock 页「添加应用」用它的原生文件选择器（前端走 plugin:dialog|open 裸 IPC，不引 npm 包）
        .plugin(tauri_plugin_dialog::init())
        .manage(snap.clone())
        .manage(weather_snap)
        .manage(CardVis(AtomicBool::new(true)))
        // 系统级关闭（Alt+F4 / 任务栏右键「关闭窗口」/ 窗口系统菜单）也要和界面里的 ✕ 一致。
        // 不拦的话窗口被真销毁，而卡片窗口还开着 → 进程不会退出、留在托盘，
        // 托盘菜单的「显示主窗口」只会去 show 一个已经不存在的主窗 → 主窗口再也调不回来，
        // 用户只能从托盘退出再重开（下载来就双击 exe 的人一定会踩）。
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                if Config::load().settings.close_to_tray {
                    // 「关闭到托盘」= 主窗休眠：落盘位置后让这次 close 真走到销毁。
                    // 以前是 prevent_close + hide 保活 —— 隐藏期间整个 webview 常驻
                    // （实测 153MB 工作集 / 108MB 提交）。唤回走托盘 → show_main → ensure_main 按需重建。
                    mlog("main CloseRequested -> sleep");
                    if let Some(w) = window.app_handle().get_webview_window("main") {
                        persist_bounds(&w);
                    }
                } else {
                    quit(&window.app_handle().clone());
                }
            }
            // 最大化状态变化（按钮 / 双击拖拽条 / Win+↑↓ / 系统菜单都算）→ 推给前端换 ◻ 图标
            if let tauri::WindowEvent::Resized(_) = event {
                let m = window.is_maximized().unwrap_or(false);
                if MAIN_MAXED.swap(m, Ordering::Relaxed) != m {
                    let _ = window.emit("win_state", serde_json::json!({ "maximized": m }));
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            get_snapshot,
            get_glass,
            get_dock,
            dock_glass,
            dock_add,
            dock_remove,
            dock_reorder,
            dock_item_update,
            dock_update,
            dock_click,
            dock_launch,
            dock_hover,
    dock_region_settle,
            dock_menu,
            dock_reveal,
            dock_open_settings,
            dock_set_desktop_icons,
            dock_desktop_icons_state,
            save_config,
            desk_geometry,
            card_update,
            card_move,
            card_locate,
            card_pin,
            todo_toggle,
            todo_set,
            media::music_state,
            media::music_action,
            get_weather,
            weather_refresh,
            weather_search,
            weather_set_place,
            hotkey_set,
            hotkey_enable,
            autostart_set,
            autostart_state,
            check_update,
            update_install,
            win_min,
            win_max,
            win_is_max,
            win_close,
            app_version,
            menu_pick,
            menu_close
        ])
        .setup(move |app| {
            #[cfg(debug_assertions)]
            mainui_spike::maybe_spawn(app.handle()); // P0 S2/S6：MC_UI_SPIKE=1 时验证 Tauri 主线程托管 native 窗 + 命令桥（仅 debug）
            // P0-2：debug 构建可强制拉起主窗，配合 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS 抓 CDP rect
            #[cfg(debug_assertions)]
            if std::env::var("MC_SHOW_MAIN").is_ok() {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                    let h2 = h.clone();
                    let _ = h.run_on_main_thread(move || show_main(&h2));
                });
            }
            guide::prepare(); // 先备好拖动辅助线窗口（隐藏）
            let handle = app.handle().clone();
            let cfg = Config::load();
            // 桌面图标显隐以**注册表**为准（用户可能从桌面右键「查看→显示桌面图标」改回去过）：
            // 只把真值回写 config，不反向强推 —— 别跟用户抢这一格
            if let Some(hidden) = dock::desktop_icons_hidden() {
                if hidden != cfg.dock.hide_desktop_icons {
                    let mut c = cfg.clone();
                    c.dock.hide_desktop_icons = hidden;
                    let _ = c.save();
                }
            }
            // 主窗按需创建（tauri.conf.json 声明 `"create": false`）：启动这拍直接走 show_main，
            // 与托盘唤回同一条路 —— 建窗、chrome（不圆角 + 24px HICON）、位置/尺寸全在 ensure_main 里。
            // 「图标必须在首次显示前设好」这条顺序约束也收在 ensure_main 内部。
            // 正式主窗：native DComp 在 Tauri 主线程；失败才回退 WebView 主窗。
            if !native_main::start(&handle) {
                show_main(&handle);
            }
            build_tray(app)?;
            // G 段（0.1.2）：托盘菜单「用时建、闲时回收」—— 隐藏 30s 后由回收线程销毁窗口
            tray_menu::spawn_reaper(handle.clone());

            // 主窗「最小化 = 闲置」看门狗：win_min 命令、任务栏最小化、Win+D 显示桌面三条路
            // 都只表现为 IsIconic，没有统一事件可听 —— 30s 轮询，连续两拍仍最小化（≈60s）
            // 就休眠释放 webview（托盘唤回时重建）。期间用户恢复则计数清零，不打扰。
            {
                let h = handle.clone();
                std::thread::spawn(move || {
                    let mut idle = 0u32;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(30));
                        let iconic = h
                            .get_webview_window("main")
                            .and_then(|w| hwnd_of(&w))
                            .map(|hw| unsafe {
                                windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hw) != 0
                            })
                            .unwrap_or(false);
                        if iconic {
                            idle += 1;
                            if idle >= 2 {
                                sleep_main(&h);
                                idle = 0;
                            }
                        } else {
                            idle = 0;
                        }
                    }
                });
            }

            // 桌面层档位 + 巡检线程：卡片永远待在壁纸上、普通窗口下（见 apply_desktop_zorder 注释）
            Z_MODE.store(z_mode_of(cfg.settings.z_order), Ordering::Relaxed);
            let _ = APP.set(handle.clone()); // 子类/巡检线程要拿 AppHandle 做显示器善后
            spawn_z_guard(handle.clone());

            // 垫一次盘数：采样线程通常已写出首帧，磁盘卡建窗时就能按正确盘数算高度。
            // 万一还没写出（采样线程要先建 PDH 探针），这一垫不生效 → 卡片先按 config 默认档建，
            // 1s 内快照线程的 sync_disk_height 会纠正。盘数 == 默认档的机器（如本机 5 盘）看不出来。
            if let Ok(s) = snap.read() {
                DISK_N.store(s.disks.len(), Ordering::Relaxed);
                DISK_STALE.store(s.disks.is_empty(), Ordering::Relaxed);
            }

            // 按 config 拉起已启用的卡片
            sync_cards(&handle, &cfg);

            // Dock（enabled 时建窗；骨架阶段：无条目也先把玻璃条画出来）
            sync_dock(&handle, &cfg);

            // D1 Dock 运行态：2s 一轮 EnumWindows，把「运行中」的条目 id 推给 Dock 页（指示点）。
            // 窗不在（Dock 关着 / 被热键藏了）就空转 —— 别白跑一遍进程枚举
            {
                let h = handle.clone();
                std::thread::Builder::new()
                    .name("mini-card-dock-state".into())
                    .spawn(move || loop {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        if h.get_webview_window(dock_label()).is_none() {
                            continue;
                        }
                        let running = dock::running_set();
                        let cfg = Config::load();
                        let mut map = serde_json::Map::new();
                        for it in &cfg.dock.items {
                            let key = dock::match_key(&it.path);
                            if !dock::is_url(&it.path) && dock::item_running(&key, &running) {
                                map.insert(it.id.clone(), serde_json::Value::Bool(true));
                            }
                        }
                        if let Some(w) = h.get_webview_window(dock_label()) {
                            let payload = serde_json::Value::Object(map);
                            let _ = w.eval(&format!(
                                "window.__setRunning && window.__setRunning({payload});"
                            ));
                        }
                    })
                    .expect("spawn dock state watcher");
            }

            // E3 Dock 指针看门狗：指针位置**只认系统真值**（GetCursorPos），由这里推给页面；
            // 页面再不接自己的 mousemove —— 实测 WebView2 会在窗口几何变化前后补发坐标不实的
            // 合成 mousemove（光标在余量带里却收到 (62,90) 那种点），会让「长高/缩回」来回抖。
            // 指针在 Dock 那一带（虚拟 92 框）里：16ms 一轮（≈60Hz）推窗内坐标；不在：转 80ms 空转，
            // 只在「离开」那一枪推个 null 让页面归位。窗不在 / 被热键藏了就整段空转。
            {
                let h = handle.clone();
                std::thread::Builder::new()
                    .name("mini-card-dock-pointer".into())
                    .spawn(move || {
                        let mut was_in = false;
                        let mut sleep_ms: u64 = 80;
                        loop {
                            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                            let Some(w) = h.get_webview_window(dock_label()) else {
                                was_in = false;
                                continue;
                            };
                            if !w.is_visible().unwrap_or(false) {
                                was_in = false;
                                continue;
                            }
                            let Ok(pos) = w.outer_position() else {
                                continue;
                            };
                            let s = w.scale_factor().unwrap_or(1.0) as f32;
                            let (wl, wt_) = (pos.x as f32 / s, pos.y as f32 / s);
                            let boxr = *DOCK_POINTER_BOX.lock().unwrap();
                            let (cx, cy) = unsafe {
                                let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                                windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
                                (p.x as f32 / s, p.y as f32 / s)
                            };
                            // 左键是否按下（全局真值）：拖拽排序在窗外松手时页面收不到 pointerup，
                            // 靠这一位兜底结束拖拽（0 = 已松开）
                            let lb = unsafe {
                                (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01)
                                    as u16)
                                    & 0x8000
                                    != 0
                            };
                            let in_zone = boxr[2] > 0.0
                                && cx >= boxr[0] - 2.0
                                && cx <= boxr[0] + boxr[2] + 2.0
                                && cy >= boxr[1] - 2.0
                                && cy <= boxr[1] + boxr[3] + 2.0;
                            if in_zone != was_in {
                                // 诊断：进出关注区的转换 + 当时的关注框/光标（%TEMP%\minicard-mainwin.log）
                                mlog(&format!(
                                    "dock pointer: in_zone {} -> {} | box {:?} | cursor {:.0},{:.0} | win {:.0},{:.0} scale {:.2}",
                                    was_in, in_zone, boxr, cx, cy, wl, wt_, s
                                ));
                            }
                            if in_zone {
                                let _ = w.eval(&format!(
                                    "window.__setPointer && window.__setPointer({:.1}, {:.1}, {});",
                                    cx - wl,
                                    cy - wt_,
                                    if lb { 1 } else { 0 }
                                ));
                            } else if was_in {
                                let _ = w.eval(&format!(
                                    "window.__setPointer && window.__setPointer(null, null, {});",
                                    if lb { 1 } else { 0 }
                                ));
                            }
                            was_in = in_zone;
                            // 区域：放开时已经同步写过；这里只管「等页面落定再收」的超时兜底
                            let pending = dock_region_tick(&w);
                            // 16ms ≈ 60Hz：推送就是图标位置的采样率（页面再短平滑插值，见 PTR_TAU）
                            sleep_ms = if pending || was_in { 16 } else { 80 };
                        }
                    })
                    .expect("spawn dock pointer watcher");
            }

            // 启动即回收一次越屏卡片（上次退出后拔了显示器/改了分辨率/改了缩放的场景）
            rescue_offscreen(&handle);

            // 1s 快照推给所有窗口（卡片页监听 snapshot 事件）
            let emit_handle = handle.clone();
            std::thread::spawn(move || loop {
                let s = snap.read().map(|s| s.clone()).unwrap_or_default();
                let _ = emit_handle.emit("snapshot", &s);
                // 磁盘卡高度随盘数自动调整（幂等：盘数没变时只是个原子读）
                sync_disk_height(&emit_handle, s.disks.len(), s.disks.is_empty());
                std::thread::sleep(std::time::Duration::from_secs(1));
            });

            // 天气：先贴上次落盘的值，再起 30 分钟轮询
            weather::spawn(weather_seed, handle.clone());

            // 媒体（音乐卡）：1s 轮询 SMTC → emit("music")；封面 Rust 缓存换曲才重读
            media::spawn(handle.clone());

            // 全局热键：注册 config 里存的那一组（失败不拦启动，界面里能重录）
            // 开关关着就不注册；键位仍留在 config 里（设置页那个 switch）
            let _ = sync_hotkey(&handle);

            // 开机自启：以 config 为准回写注册表（exe 换路径 / 注册表被手动删过都能自愈）
            if cfg.settings.autostart != autostart_enabled() {
                let _ = autostart_apply(cfg.settings.autostart);
            }

            // 软件更新：开着「自动检查」就晚一点查一次，有新版推给主界面 toast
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
        // 退出前补写节流窗口里的最后一次位置（拖完 250ms 内退出也不丢）
        if let tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit = event {
            // ⚠️ 这里**不能**杀绘制进程：主窗关闭（关闭到托盘）也会走 ExitRequested，
            //    虽然下面 prevent_exit 了，但子进程已经被杀 → 「桌面的卡跟着主界面一起消失」。
            //    只在真正要退出（RunEvent::Exit）时收。
            flush_pos_now();
        }
        if let tauri::RunEvent::Exit = event {
            stop_native_cards();
        }
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            // 主窗改成「销毁式休眠」后，「所有窗口都没了」成为可达状态
            //（关到托盘 + 一张卡都未开 = 销毁主窗即最后一个窗口）：
            // 框架会把 code=None 的自然退出请求送到这里 —— 按「关闭到托盘」语义拒绝。
            // 托盘点「退出」走 app.exit(0)，带 code=Some，不受影响。
            // 原生主窗不进 Tauri 窗口表：`close_to_tray=false` 时托盘菜单 30s 回收
            // 销毁最后一个 WebView 窗也会送出 code=None（P1-4），一并拦下。
            if should_prevent_natural_exit(code.is_none(), Config::load().settings.close_to_tray, native_main::is_open()) {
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
        // 关闭到托盘 + WebView 主窗休眠 → 拦（回归原行为）。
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

    /// F+2：余量靠**窗口区域**按需放开，窗口几何**永不因悬停/菜单而变**
    /// （改几何必在合成器上留一帧错位 —— 实测见 docs/dock-spike.md 坑 18）。
    /// 条顶边恒 = y + 28（虚拟 92 框口径不变）；区域框在「条 / 条+余量 / 条+菜单段」间切，
    /// 底边都钉在窗口底边；指针关注区 = 整个固定窗口。
    #[test]
    fn dock_margin_is_on_demand_and_bar_stays_put() {
        let mut d = super::config::Dock::default();
        d.cx = 720.0;
        d.y = 1000.0; // 虚拟 92 框的上边缘 → 条顶 = 1028
        d.size = 48;
        assert_eq!(d.bar_height(), 64.0);
        assert_eq!(d.bar_width(), 24.0, "空 Dock 只剩左右内边距");
        super::DOCK_GROWN.store(false, std::sync::atomic::Ordering::Relaxed);
        super::DOCK_MENU_EXTRA.store(0, std::sync::atomic::Ordering::Relaxed);

        // 六图标（用户那台就是 6 个）：窗口固定 = 条宽 + 两侧侧向量
        d.items = (0..6)
            .map(|i| super::config::DockItem {
                id: format!("i{i}"),
                ..Default::default()
            })
            .collect();
        let side = super::dock_side_reserve(&d);
        assert!(
            side >= 24.0,
            "侧向量要盖住悬停外扩（实测最坏 24.3）：{side}"
        );
        let wr = super::dock_window_rect(&d);
        assert_eq!(wr.0 + wr.2 / 2.0, d.cx, "窗口仍以 cx 为中心");
        assert_eq!(wr.2, d.bar_width() + 2.0 * side);
        assert_eq!(wr.1, 1028.0 - super::dock_top_reserve());
        assert_eq!(wr.1 + wr.3, 1028.0 + 64.0, "条底边 = 窗口底边");
        assert_eq!(super::dock_bar_origin(&d).1, super::dock_top_reserve());

        // 悬停 / 菜单都不动窗口几何（这是 F+2 的全部意义）
        super::DOCK_GROWN.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(super::dock_window_rect(&d), wr, "悬停不改几何");
        super::DOCK_MENU_EXTRA.store(
            super::DOCK_MENU_RESERVE as i32,
            std::sync::atomic::Ordering::Relaxed,
        );
        assert_eq!(super::dock_window_rect(&d), wr, "开菜单不改几何");

        // 区域：常态只有条；悬停向上放开；菜单再放开到菜单段 —— 底边都不动、都不越出窗口
        super::DOCK_MENU_EXTRA.store(0, std::sync::atomic::Ordering::Relaxed);
        super::DOCK_GROWN.store(false, std::sync::atomic::Ordering::Relaxed);
        let r0 = super::dock_region_rect(&d);
        assert_eq!(
            (r0.1, r0.3),
            (super::dock_top_reserve(), 64.0),
            "常态区域 = 只有玻璃条"
        );
        assert_eq!(
            r0.2,
            d.bar_width() + 2.0 * super::DOCK_REGION_SLACK,
            "常态区域宽度 = 条宽 + 两侧 slack（进门那一拍不被裁）"
        );
        super::DOCK_GROWN.store(true, std::sync::atomic::Ordering::Relaxed);
        let r1 = super::dock_region_rect(&d);
        assert!(r1.1 < r0.1 && r1.3 > r0.3, "悬停区域向上放开");
        assert_eq!(r1.1 + r1.3, r0.1 + r0.3, "区域底边（= 条底边）不动");
        super::DOCK_MENU_EXTRA.store(
            super::DOCK_MENU_RESERVE as i32,
            std::sync::atomic::Ordering::Relaxed,
        );
        let r2 = super::dock_region_rect(&d);
        assert!(r2.1 < r1.1, "菜单区域比悬停更高");
        assert_eq!(r2.1 + r2.3, r0.1 + r0.3);
        assert!(
            r2.1 >= 0.0 && r2.1 + r2.3 <= wr.3 + 0.5,
            "区域不越出窗口（顶部预留是最后一道闸门）"
        );
        assert_eq!(
            r2.1, 0.0,
            "菜单要的高度 = 预留 → 夹满（顶上到 0；生产路径 dock_menu 先夹一次）"
        );
        super::DOCK_MENU_EXTRA.store(0, std::sync::atomic::Ordering::Relaxed);
        super::DOCK_GROWN.store(false, std::sync::atomic::Ordering::Relaxed);

        // 指针关注区 = 整个固定窗口
        let bx = super::dock_pointer_box(&d);
        assert_eq!((bx[0], bx[1], bx[2], bx[3]), wr);

        // 档位跟着走：56 档条高 72；图标数改宽度后仍以 cx 为中心
        d.size = 56;
        assert_eq!(
            super::dock_window_rect(&d).3,
            72.0 + super::dock_top_reserve()
        );
        d.items = (0..5)
            .map(|i| super::config::DockItem {
                id: format!("i{i}"),
                ..Default::default()
            })
            .collect();
        let g5 = super::dock_window_rect(&d);
        assert_eq!(
            g5.2,
            5.0 * (56.0 + 12.0) + 24.0 + 2.0 * super::dock_side_reserve(&d)
        );
        assert_eq!(g5.0 + g5.2 / 2.0, d.cx);
    }

    /// 主窗几何落盘判据：正常才写外框；最小化（-32000 残影）与最大化（满屏外框）
    /// 都必须拒绝 —— 后者若写进去，托盘唤回后再「取消最大化」就回不到原尺寸。
    #[test]
    fn main_bounds_only_persisted_when_normal() {
        assert!(super::bounds_usable(false, false), "正常窗口：写");
        assert!(!super::bounds_usable(true, false), "最小化：残影几何不能写");
        assert!(
            !super::bounds_usable(false, true),
            "最大化：满屏外框不能当还原几何"
        );
        assert!(!super::bounds_usable(true, true), "最小化 + 最大化：都不写");
    }
}
