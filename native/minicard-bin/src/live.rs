//! 真数据接线：一个进程、每张启用的卡片一个窗口，共用一份采样快照（下文 `card.html`/`dock.html` 均指 0.1.6 起已删除的旧 WebView 版页面，仅作历史口径对照）。
//!
//! 与 `main.rs` 的单窗探针模式分开：探针用写死数据、逐像素对照；这里用 `minicard-core`
//! 的真采样（与 Win32 壳同一份实现），窗口位置/尺寸/开关全部来自配置
//! （0.1.7 起是 `cards.toml` / `dock.toml` / `runtime.toml` 三个文件，见 `minicard_core::store`；
//! 本进程是这三个文件的**唯一写者**，壳改卡片/Dock 只能通过 `inbox/` 意图）。
//!
//! 资源口径：**TextEngine 共享一份**（系统字体引擎只建一次），**Gfx 每窗一份**
//! （D2D 设备上下文是窗口绑定的）。绘制层的笔刷/描边/位图缓存键都带上下文身份，
//! 所以共享 TextEngine 不会串。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_CONTROL, VK_MENU,
};
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

use minicard_cards::{calendar, clock, disks, lunar, music, net, notify as notify_card, perf, pomo, todo, weather};
use minicard_core::config::{self, CardKind, Config, TodoItem};
use minicard_core::data::{self, SharedSnap};
use minicard_core::notify::{NotifyService, NotifySnapshot};
use minicard_core::{media, weather as wx};
use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::{fill_round, set_color, stroke_round};
use minicard_draw::text::{draw_text, Mode as TextMode, TextEngine};
use minicard_shell::gfx::{BackdropMode, Gfx};

use crate::autohide;
use crate::display::{advance_deadline, DisplayTiming};
use crate::dock_overlay::{self, OverlayAnchor, OverlayPlace, OverlayRect, Work as OverlayWork};

/// 超采样倍率（环境变量控制，默认 **1×**）。
///
/// 2026-12-06 起卡片/Dock 文字改走 **FreeType 1× 栅格 + 覆盖率 LUT**，不再靠窗口级
/// 超采样补墨或抹毛刺：2× 的加墨来自合成器降采样，代价是边缘更软（实测在
/// 当时的本地未入库实测：小字墨量 +31%，
/// 边缘能量 114.5→102.8）。
/// 1× 下的字形质量由栅格器保证，所以 `ss` 回到 1，`MC_SS=2` 保留作 A/B。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(crate) fn ss_factor() -> u32 {
    std::env::var("MC_SS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 4)
}

#[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
pub(crate) fn ss_factor() -> u32 {
    1
}

/// 当前 unix 毫秒（番茄钟持久化用绝对时刻，跨进程/跨重启都对得上）
fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 通知卡服务（进程内单例）：第一次画通知卡时才启动，避免没这张卡时也轮询通知。
/// 0.1.3 D5 会在开关关闭时 `stop()` 并清空（届时改这里）。
static NOTIFY_SERVICE: Mutex<Option<Arc<NotifyService>>> = Mutex::new(None);
/// 通知卡总开关（config.settings.notify_card）；关闭时停掉服务、卡面画「未启用」。
static NOTIFY_ON: AtomicBool = AtomicBool::new(false);

fn notify_enabled() -> bool {
    NOTIFY_ON.load(Ordering::Relaxed)
}

fn set_notify_enabled(on: bool) {
    NOTIFY_ON.store(on, Ordering::Relaxed);
    if !on {
        if let Some(svc) = NOTIFY_SERVICE.lock().unwrap().take() {
            svc.stop();
            minicard_shell::mlog!("通知卡关闭：NotifyService 已停止");
        }
    }
}

fn notify_service() -> Arc<NotifyService> {
    let mut slot = NOTIFY_SERVICE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(NotifyService::spawn());
    }
    slot.as_ref().unwrap().clone()
}

/// 通知卡应用图标：CPU 侧缓存「AUMID → 96px 预乘图」，每帧只负责建 D2D 位图。
static NOTIFY_ICON_IMGS: OnceLock<Mutex<HashMap<String, Option<minicard_draw::image::Image>>>> =
    OnceLock::new();

/// 当前快照里可见应用的真图标。取不到（或 shell 只给通用文件图标）→ 不放进 map，
/// 卡面自动回退首字母色块。
pub(crate) fn notify_icon_map(
    gfx: &Gfx,
    snap: &NotifySnapshot,
) -> HashMap<String, ID2D1Bitmap1> {
    let cache = NOTIFY_ICON_IMGS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut out = HashMap::new();
    for it in &snap.items {
        if it.aumid.trim().is_empty() || out.contains_key(&it.aumid) {
            continue;
        }
        let img = {
            let mut m = cache.lock().unwrap();
            if let Some(v) = m.get(&it.aumid) {
                v.clone()
            } else {
                let v = crate::icon::ensure_aumid(&it.aumid)
                    .and_then(|p| minicard_draw::image::decode_file(&p).ok())
                    .map(|img| minicard_draw::image::downscale(&img, 96));
                m.insert(it.aumid.clone(), v.clone());
                v
            }
        };
        if let Some(img) = img {
            if let Ok(bmp) = minicard_draw::image::bitmap(gfx, &img) {
                out.insert(it.aumid.clone(), bmp);
            }
        }
    }
    out
}

/// 是否真的需要读通知：总开关打开 +（config 里至少有一张启用的通知卡 **或** 通知已融合进 Dock）。
fn notify_wanted(cfg: &Config) -> bool {
    cfg.settings.notify_card
        && (cfg
            .cards
            .iter()
            .any(|c| c.kind == CardKind::Notify && c.enabled)
            || dock_notify_integrated(cfg))
}

/// 通知是否由 Dock 承接（2026-11-26）：Dock 开着、走原生绘制、且 `dock.notify` 打开。
/// 此时不再单独建通知卡窗口，通知改由 Dock 端头铃铛 + 贴靠面板承载。
fn dock_notify_integrated(cfg: &Config) -> bool {
    cfg.dock.enabled && cfg.dock.notify
}

/// 从 config 恢复番茄钟（0.1.3 持久化）：run 态按绝对结束时刻补偿；end 已过 = 「本轮完成」。
fn pomo_from_state(st: Option<&config::PomoState>, now: Instant) -> pomo::Pomo {
    let mut p = pomo::Pomo::new();
    let Some(st) = st else { return p };
    p.dur = st.dur.clamp(5, 120);
    p.remain_ms = st.remain_ms.clamp(0.0, p.total_ms());
    match st.mode.as_str() {
        "run" => {
            p.mode = pomo::PomoMode::Run;
            let end_ms = st.end_unix_ms.unwrap_or_else(|| unix_now_ms() + p.remain_ms as i64);
            let left = end_ms.saturating_sub(unix_now_ms()).max(0);
            p.end_at = Some(now + Duration::from_millis(left as u64));
        }
        "paused" => p.mode = pomo::PomoMode::Paused,
        "done" => {
            p.mode = pomo::PomoMode::Done;
            p.remain_ms = 0.0;
            p.end_at = None;
        }
        _ => {
            p.mode = pomo::PomoMode::Set;
            p.remain_ms = p.total_ms();
            p.end_at = None;
        }
    }
    // 直接落成当前 mm:ss，避免重建后第一帧显示默认的 25:00
    p.shown = p.mmss(now);
    p
}

/// 把番茄钟写回 config（每次用户动作后调用；run 态存绝对结束时刻）。
fn save_pomo(p: &pomo::Pomo) {
    let now = Instant::now();
    let mode = match p.mode {
        pomo::PomoMode::Set => "set",
        pomo::PomoMode::Run => "run",
        pomo::PomoMode::Paused => "paused",
        pomo::PomoMode::Done => "done",
    };
    let end_unix_ms = if matches!(p.mode, pomo::PomoMode::Run) {
        p.end_at.map(|e| unix_now_ms() + (e - now).as_millis() as i64)
    } else {
        None
    };
    let mut cfg = Config::load();
    cfg.pomodoro = Some(config::PomoState {
        mode: mode.to_owned(),
        dur: p.dur,
        remain_ms: p.remain(now),
        end_unix_ms,
    });
    if let Err(e) = cfg.save() {
        minicard_shell::mlog!("番茄钟状态落盘失败: {e}");
    }
}


/// 窗口线程只往里塞事件，动作在主循环里做（这样能正常借用 wins/cfg，不用满地 static mut）
enum UiEvent {
    Click { hwnd: isize, x: i32, y: i32 },
    /// 鼠标滚轮：通知卡翻组用（delta > 0 向上）
    Wheel { hwnd: isize, delta: i32 },
    DragEnd { hwnd: isize },
    /// Dock 图标点击（窗内逻辑坐标）
    DockClick { x: f32, y: f32 },
    /// Dock 拖拽松手（窗内逻辑 x）
    DockDrop { x: f32 },
    /// Dock 右键（窗内坐标 + 屏幕坐标：TrackPopupMenu 要屏幕点）
    DockMenu { x: f32, y: f32 },
    /// 音频面板按下/拖动/抬手（窗内逻辑坐标；MOVE 只在滑条捕获中入队）
    AudioDown { x: f32, y: f32 },
    AudioMove { x: f32, y: f32 },
    AudioUp,
    /// 音频面板滚轮（只滚列表）
    AudioWheel { delta: i32 },
    /// 音频面板 Esc / 失焦（收起并归还焦点）
    AudioEsc,
    AudioFocusLost,
    /// 网络 / 电量面板（共用一扇窗，同一套窗口消息走 Aux* 分支）
    AuxDown { x: f32, y: f32 },
    AuxMove { x: f32, y: f32 },
    AuxUp,
    AuxWheel { delta: i32 },
    AuxEsc,
    AuxFocusLost,
    /// 网络页密码输入：WM_CHAR 可打印字符 / 退格 / 回车 / Ctrl+V
    AuxChar(u32),
    AuxBackspace,
    AuxEnter,
    AuxPaste,
    /// 显示器增删 / DPI 变化（WM_DISPLAYCHANGE / WM_DPICHANGED）：0.1.3 保底重采样
    DisplayChanged,
    /// 关机/退出：把内存态同步落盘（参数只进日志，说明是谁要求的）
    Flush(&'static str),
    /// 落盘之后退出进程；和 `Flush` 一前一后入队，**顺序就是约定**
    Exit,
}

static EVENTS: Mutex<Vec<UiEvent>> = Mutex::new(Vec::new());

/// `RegisterWindowMessageW` 的懒注册（名字全系统唯一，注册两次拿到同一个号）。
fn reg_msg(name: &str) -> u32 {
    let w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    unsafe { RegisterWindowMessageW(PCWSTR(w.as_ptr())) }
}

/// 壳发来的「只落盘」（关机握手第一步；名字见 [`minicard_core::FLUSH_MSG_NAME`]）。
fn flush_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_MSG_NAME))
}

/// 壳发来的「落盘并退出」（名字见 [`minicard_core::FLUSH_EXIT_MSG_NAME`]）。
fn flush_exit_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_EXIT_MSG_NAME))
}

/// 关机/退出前的**同步**落盘：
/// ①先把本段还挂着的意图吃掉（否则「壳投了、还没吃」的那几条会被带到下一个进程），
/// ②再把内存态整段写回（拖到一半的卡片位置就存在 `cfg` 里）。
///
/// 必须同步做完再走：`write_atomic` 每次 write + fsync + rename，几毫秒量级；
/// 交给后台线程的话进程已经 `exit(0)` 了，写没写成没人知道。
fn flush_now(cfg: &mut Config, why: &str) {
    match cfg.poll_inbox() {
        Ok(n) if n > 0 => minicard_shell::mlog!("{why}：先应用 {n} 条意图"),
        Ok(_) => {}
        Err(e) => minicard_shell::mlog!("{why}：意图应用失败 {e}"),
    }
    match cfg.save() {
        Ok(()) => minicard_shell::mlog!(
            "{why}：已落盘（卡片 {} 项 / Dock {} 项）",
            cfg.cards.len(),
            cfg.dock.items.len()
        ),
        Err(e) => minicard_shell::mlog!("{why}：落盘失败 {e}"),
    }
}

/// 「这一拍要不要真落盘」：`FLUSH_DEDUPE` 内重复的 `Flush` 直接吞掉。
///
/// 壳是按「绘制进程的每个顶层窗都发一条」来保证不丢的（10 张卡 + Dock + 面板 = 12 个窗），
/// 于是关机时这里会收到 12 条相同的请求。落盘本身幂等，但没必要做 12 遍：
/// 关机预算只有几秒，一遍 `poll_inbox + save` 就够（约几毫秒）。
fn flush_due() -> bool {
    const FLUSH_DEDUPE: Duration = Duration::from_secs(2);
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap();
    if g.is_some_and(|t| t.elapsed() < FLUSH_DEDUPE) {
        return false;
    }
    *g = Some(Instant::now());
    true
}

/// 最近一帧画出来的 Dock 几何（含 Tokens）：点击命中必须走这一份（与绘制同源）
static DOCK_SNAP: Mutex<Option<(minicard_cards::dock::Tokens, minicard_cards::dock::Geo)>> =
    Mutex::new(None);

/// 点击动作在**工作线程**跑（`ShellExecuteW` 会阻塞到目标进程真正起来，Steam/WeGame 那种
/// 能卡 1~3 秒），结果通过这里回主循环，再由主循环改气泡文案。
static CLICK_RESULT: Mutex<Option<(usize, String)>> = Mutex::new(None);
/// 已经在启动/切换中：期间不再重复派活，避免连点起多份
static CLICK_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 主循环上一拍的时刻 + 点击期间的最大停顿（判据：点了之后 UI 不该停）
static ITER_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static CLICK_MAXGAP_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 结果回填后置位，下一拍把「停顿」打出来（同一拍里刚点完还没量到）
static CLICK_REPORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 「哪些应用在跑」的快照：由后台线程每 2s 刷一次。
/// 枚举所有顶层窗口 + 逐个取 exe 路径在主线程要 30~150ms，2s 一次就是固定停顿。
static RUNNING_SET: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
static RUNNING_WATCHER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 常驻的「点击执行」线程：`ShellExecuteW` 会阻塞到目标进程起来，但**不能占主循环**；
/// 每次 `thread::spawn` 又要 ~80ms（加载器锁 + 栈分配），所以线程只起一次、用信道派活。
static CLICK_TX: Mutex<Option<std::sync::mpsc::Sender<(usize, String, String, String)>>> =
    Mutex::new(None);
static CLICK_WORKER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn spawn_click_worker() {
    if CLICK_WORKER.swap(true, Ordering::Relaxed) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<(usize, String, String, String)>();
    *CLICK_TX.lock().unwrap() = Some(tx);
    std::thread::spawn(move || {
        for (i, name, path, args) in rx {
            let t0 = Instant::now();
            let r = crate::appwin::click(&path, &args);
            let ms = t0.elapsed().as_secs_f32() * 1000.0;
            minicard_shell::mlog!("dock 点击 [{i}] {name} → {r}（{ms:.0} ms）");
            if let Ok(mut g) = CLICK_RESULT.lock() {
                *g = Some((i, r));
            }
        }
    });
}

fn spawn_running_watcher() {
    if RUNNING_WATCHER.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        // 钩子必须装在「有消息循环的线程」上：这里就是
        let hooked = crate::winevent::install();
        let mut last = Instant::now() - Duration::from_secs(10);
        loop {
            // 抽 100ms 消息（钩子回调在这里跑），有事件或者超过 3s 就补扫一次
            let ev = crate::winevent::pump(100);
            let due = last.elapsed() > Duration::from_secs(3);
            if ev || due || !hooked {
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                let t0 = Instant::now();
                let set = crate::appwin::running_set();
                if let Ok(mut g) = RUNNING_SET.lock() {
                    *g = Some(set);
                }
                last = Instant::now();
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if std::env::var("MC_DOCK_LOG").is_ok() {
                    minicard_shell::mlog!(
                        "运行点扫描：{} → {} ms（{}）",
                        if ev { "事件" } else { "兜底" },
                        t0.elapsed().as_millis(),
                        if hooked { "钩子" } else { "轮询" }
                    );
                }
            }
        }
    });
}

/// Dock 窗在屏幕上的原点 + dpi（菜单要按屏幕像素定位，窗口线程拿不到 `dw`）
static DOCK_ORIGIN: Mutex<Option<(i32, i32, f32)>> = Mutex::new(None);

/// 按下但还没抬手：`(图标下标, 按下时的窗内坐标)`。超过 4px 才算拖拽（与卡片同阈值）
static DOCK_PRESS: Mutex<Option<(usize, f32, f32)>> = Mutex::new(None);

/// 铃铛正被按住（抬手/失焦即复位）：Dock 每帧据此把铃铛缩到 0.90，弹出时再弹回来
static BELL_PRESS: AtomicBool = AtomicBool::new(false);
/// 回收站状态需要立刻重查（清空线程返回后置位）：帧循环看到就重查项数并在空↔满翻转时换图标
static RECYCLE_REFRESH: AtomicBool = AtomicBool::new(false);
/// 回收站清空流程进行中（系统确认/进度对话框还没关）：防止右键菜单重复派活
static RECYCLE_CLEARING: AtomicBool = AtomicBool::new(false);
/// 内置回收站在 `dock.items` 里的下标（-1 = 没有）。它固定在应用行末尾：
/// 按下它不算拖拽源；外部拖入 / 内部拖拽排序 / 主界面「添加应用」都插在它前面。
static DOCK_RECYCLE_IDX: AtomicIsize = AtomicIsize::new(-1);

/// 把最新的回收站下标记给 WndProc / DockDrop 用（建窗、重建窗时调）。
fn dock_note_recycle_idx(items: &[minicard_core::config::DockItem]) {
    let idx = items
        .iter()
        .position(|it| it.is_recycle_bin())
        .map(|i| i as isize)
        .unwrap_or(-1);
    DOCK_RECYCLE_IDX.store(idx, Ordering::Relaxed);
}

/// 窗内坐标 → 命中图标（走最近一次绘制的几何，与画面同源）
fn dock_hit_at(x: f32, y: f32) -> Option<usize> {
    let snap = DOCK_SNAP.lock().unwrap().clone();
    snap.and_then(|(tk, geo)| minicard_cards::dock::hit(&tk, &geo, x, y))
}

/// 窗内逻辑坐标是否压在可见且可交互的 Dock 表面（圆角玻璃条 / 放大图标 / 到达提醒）。
/// 与 `DOCK_SNAP` 最近一帧画出来的几何同源；顶部透明预留、气泡和余量带一律不算。
fn dock_surface_at(x: f32, y: f32) -> bool {
    let Some((tk, geo)) = DOCK_SNAP.lock().unwrap().clone() else {
        return false;
    };
    if minicard_cards::dock::hit_surface(&tk, &geo, x, y) {
        return true;
    }
    let g = TICKER.lock().unwrap();
    g.as_ref().is_some_and(|st| {
        let cx = st
            .icon_idx
            .and_then(|i| geo.cx.get(i).copied())
            .unwrap_or(geo.bell_cx);
        minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y)
    })
}

struct Drag {
    hwnd: isize,
    cx: i32,
    cy: i32,
    wx: i32,
    wy: i32,
    moved: bool,
}

static DRAG: Mutex<Option<Drag>> = Mutex::new(None);
/// 所有卡片当前屏幕矩形（物理 px）——磁吸要拿邻居位置，窗口线程里查这张表
static CARD_RECTS: Mutex<Vec<(isize, crate::guide::R4)>> = Mutex::new(Vec::new());
/// 磁吸参数（逻辑 px，按拖动窗口的 DPI 换算成物理 px）
static SNAP_TOL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(crate::guide::TOL);
static SNAP_GAP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static SNAP_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 一张卡窗口 + 它自己的绘制状态
struct CardWin {
    hwnd: HWND,
    /// `Option`：磁盘卡按盘数改窗口高度时要「先丢旧 Gfx 再建新的」
    /// （`CreateTargetForHwnd` 在旧合成目标还在时会报 WINDOW_ALREADY_COMPOSED），
    /// 中间那一瞬没有 Gfx —— 见 `set_card_height`。
    gfx: Option<Gfx>,
    kind: CardKind,
    w: f32,
    h: f32,
    state: State,
    /// 本卡是否是「Dock 通知面板」（不是 config 里的桌面卡）：不参与拖拽/磁吸/落盘
    panel: bool,
    /// Dock 面板的开合动画（`None` = 没有在跑；不是面板的卡恒为 `None`）
    panel_anim: Option<PanelAnim>,
    /// 面板玻璃当前的「起雾系数」（0..1，1 = 目标 σ）：和 `panel_fog_k` 比，变了才改合成器
    panel_sigma: f32,
    /// 面板两层 sprite 已同步到的弹入 (缩放, 透明度)：动画期每帧和
    /// `panel_pop_at` 比对，没变就不重复打合成器（见 `sync_panel_pop`）。
    /// 建窗即整窗全透明度 1.0，占位 (1, 1) 与建窗的恒等变换一致。
    panel_bd_last: (f32, f32),
    /// 面板弹入锚点（窗内 DIP）：铃铛中线在面板内的投影（x）+ 底边（y），
    /// `panel_show` 每次打开时按夹位结果重算——面板居中于铃铛、从铃铛中线长出
    /// （用户 2026-12-16：页面的出现以按钮中线为主），被工作区夹偏时锚自动跟着偏。
    /// 非面板卡恒为 (0, 0) 不用。
    panel_anchor: (f32, f32),
    /// 上一次实际写给合成器的锚点：动画中途 Dock 伸缩导致投影变化时要补写，
    /// 不能因为 scale/alpha 没变就被 `sync_panel_pop` 的容差跳过。
    panel_bd_anchor: (f32, f32),
    /// 下次重绘时刻（绝对 deadline：动画期按显示帧整步推进，静置按 refresh_ms）
    next_draw: Instant,
    /// 静置节拍（config 的 refresh_ms，钳到 200ms..60s）
    refresh: Duration,
    /// 这张卡所在显示器的刷新率与动画节拍（建窗 / 跨屏 / 显示器变化时重新探测）
    timing: DisplayTiming,
    /// `MC_FPS_LOG=1` 时的动画帧间隔采样（默认 None：不分配、不动）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    fps: Option<FpsProbe>,
    /// 对应的 `config.cards[i].id`。config 热载时按 id 对齐窗口（增/删/换序都不错卡）；
    /// 面板窗为空串。
    id: String,
    /// 在 config.cards 里的下标（拖动/勾选要回写）；热载时按 id 重排。
    cfg_idx: usize,
    /// 该窗口的 DPI（客户区像素 → 逻辑点）
    dpi: f32,
    /// 遮挡闸门：下次复查时刻 + 上次判定。整块被普通窗口盖住时画了也看不见，
    /// 直接跳过重绘（露出来立刻补一帧）。
    cover_at: Instant,
    covered: bool,
    /// 上一次绘制失败的 `(错误码, 上次打日志时刻, 连续失败次数)`：同一张卡连续失败
    /// 不每帧刷日志（同码 1 次/秒），错误码变了或恢复后再失败就立刻打。`None` = 没失败过。
    draw_err: Option<(i32, Instant, u32)>,
}

/// Dock 自绘窗口（D0：静态条；D1 接 hover 放大）
struct DockWin {
    hwnd: HWND,
    /// 换尺寸时要先断开旧合成再建新的，所以包一层 Option
    gfx: Option<Gfx>,
    t: minicard_cards::dock::Tokens,
    icons: Vec<Option<ID2D1Bitmap1>>,
    /// 窗口左上角（屏幕物理 px）—— 指针换算用
    origin: (i32, i32),
    /// 该窗的 DPI（指针/区域换算）
    dpi: f32,
    /// 该窗所在显示器的刷新率（交互动画每个显示帧一步）
    timing: DisplayTiming,
    /// 布局用的指针 x（窗内逻辑 px）；离场保留最后位置，收缩才不会往左吸
    px: f32,
    /// 进场进度 0..1 与速度（临界阻尼 τ=50ms）
    ease: f32,
    ease_v: f32,
    /// 上一拍在往哪个目标积分（0 = 收、1 = 放）：用来识别「目标刚翻转」——
    /// 翻转那一拍动画才刚开始，不能把之前空闲的轮询间隔当成动画步长（见下方 ease 块注释）
    ease_to: f32,
    /// 本条最后画的那一帧的几何指纹（避免静置时重复重绘）
    last_sig: u64,
    /// 醒来的时刻（悬停时 60fps 轮询光标）
    next_draw: Instant,
    /// 下一次「静置兜底重绘」的时刻（1s，与醒来节拍分开）
    next_paint: Instant,
    /// 上一帧的时刻：动画的 dt 必须用它算（用 `next_draw` 会得到 0 → 退回 1/60，
    /// 在 120Hz 下会让 260ms 的进场变成 520ms）
    last_t: Instant,
    /// 运行中指示点（每 2s 扫一次可见窗口）
    running: Vec<bool>,
    next_running: Instant,
    /// 内置回收站是否非空（决定 Dock 上是满桶还是空桶图标；1s 只读查一次，
    /// 清空线程结束后置脏立即查）。没有回收站条目时该字段无意义。
    recycle_full: bool,
    /// 下一次查询回收站状态的时刻
    next_recycle: Instant,
    /// 每个条目的未读数 + 总未读（300ms 刷一次；变了就强制重绘）
    badges: Vec<usize>,
    unread: usize,
    badges_at: Instant,
    /// 铃铛：按住回缩 / 弹簧缩放 / 到达时摆动 / hover 放大
    bell_press: bool,
    bell_k: f32,
    bell_k_v: f32,
    bell_ring_t0: Option<Instant>,
    /// 角标弹出：最近一次未读数变化的时刻 + 这次每个角标是「新出现(1)」还是「数量变了(2)」
    badge_t0: Option<Instant>,
    badge_kind: Vec<u8>,
    /// 铃铛角标这次的档位（同上；0 = 没变）
    bell_kind: u8,
    /// 画这一帧用的每个条目角标缩放（静止时全是 1.0，不新增绘制开销）
    badge_k: Vec<f32>,
    /// 拖拽排序：被拖条目 + 指针 x；松手后 140ms 回弹（各图标从旧槽滑到新槽）
    drag_from: Option<usize>,
    drag_x: f32,
    settle_from: Vec<f32>,
    settle_t0: Option<Instant>,
    /// 名字气泡：进场进度 / 点击反馈文案（+ 显示时长）
    bubble_a: f32,
    flash: Option<Flash>,
    flash_ms: f32,
    /// 智能避让：档位 + 底部热区唤出回差（AutoHide 内维护 auto_revealed）。
    auto: autohide::AutoHideState,
    /// 最近一次 40ms 限频探测到的前台档位（与 auto.mode() 同步）。
    observed_mode: autohide::DockMode,
    /// Dock 所在显示器的完整矩形（rcMonitor，物理 px）；热区用其物理底边。
    mon: autohide::PixelRect,
    /// 上次/下次档位探测时刻（约 25Hz 上限）。
    last_probe: Instant,
    next_probe: Instant,
    /// 合成根下滑弹簧：进度 0=原位、1=完全下潜；速度与当前目标（用于首拍保护/反转）。
    slide: f32,
    slide_v: f32,
    slide_to: f32,
    /// 上一次实际写给当前 Gfx 的根偏移（物理 px）；重建换 Gfx 后必须清空重写。
    slide_offset_last: Option<f32>,
    /// 仅到位可见时才为 true；WM_NCHITTEST / 悬停 / 点击 / OLE 拖放都跟它走。
    input_interactive: bool,
    drop_registered: bool,
    /// 转不可交互时强制画一帧无气泡/ticker 的透明预留区，避免根平移把旧内容带到下面。
    needs_clean_paint: bool,
}

/// 与 `Dock::items` 的 reorder 同一口径：把 `from` 处的元素挪到最终下标 `to`。
///
/// Dock 的若干逐条状态（图标位图、运行点、角标…）都按同一下标与 `cfg.dock.items`
/// 绑定；`cfg` 里挪了一条，这些数组就必须跟着挪，否则下一帧会用新名字去配旧图标。
fn move_vec_item<T>(v: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= v.len() {
        return false;
    }
    let item = v.remove(from);
    let at = to.min(v.len());
    v.insert(at, item);
    true
}

/// 按 `move_vec_item(from → to)` 的同一置换，算出旧下标 `i` 的新下标。
fn index_after_move(i: usize, from: usize, to: usize) -> usize {
    if i == from {
        to
    } else if from < to {
        if i > from && i <= to { i - 1 } else { i }
    } else if from > to {
        if i >= to && i < from { i + 1 } else { i }
    } else {
        i
    }
}

/// 点击反馈气泡（「启动中… / 已启动 / 已切到前台 …」）。
///
/// `anchor` = **被点的那条图标下标**：气泡 x 每帧按它的视觉中心重算 —— 指针离开、整排
/// 放大/收缩时图标中心会平移，气泡必须跟着走（用户：点完图标「启动中」定在原地不动）。
/// 与已删除的旧 WebView 版 `dock.html` 的 `bubbleItem + placeBubble()` 同一口径。
struct Flash {
    text: String,
    t0: Instant,
    anchor: Option<usize>,
}

/// Dock 的输入状态。**不能用 `SetWindowRgn`**：`WS_EX_NOREDIRECTIONBITMAP` + 合成窗一旦
/// 设了小于整窗的区域，DWM 会把整个合成内容裁没（历史实测）。`WM_NCHITTEST ->
/// HTTRANSPARENT` 又只对同线程窗口生效；跨进程穿透必须由 `WS_EX_TRANSPARENT` 完成。
/// 所以视觉窗常驻，按指针是否压在真实可交互表面逐拍切换整窗的透明样式。
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);
/// Dock 是否处于「原位且可交互」：wndproc 与主循环事件消费都读它，隐藏/动画中整窗穿透。
static DOCK_INTERACTIVE: AtomicBool = AtomicBool::new(false);
/// Dock 通知面板窗口（常驻、默认隐藏；由铃铛开合）
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static PANEL_OPEN: AtomicBool = AtomicBool::new(false);
/// 指针离开「面板 + Dock」区域后开始计时的收起时刻（400ms 后自动关）
static PANEL_LEAVE: Mutex<Option<Instant>> = Mutex::new(None);
/// 上一次看到的通知 id（`None` = 还没初始化，启动时的旧通知不弹提醒）
static LAST_NOTIFY_ID: Mutex<Option<u32>> = Mutex::new(None);
/// 下一次查通知新 id 的时刻（400ms 一次，别每帧锁快照）
static NEXT_NOTIFY_CHECK: Mutex<Option<Instant>> = Mutex::new(None);
/// 到达提醒（滚出来的 ticker）：同一时刻最多一条
struct TickerState {
    item_id: u32,
    /// 「微信 · 刚刚」
    meta: String,
    title: String,
    body: String,
    /// 指向的 Dock 条目（None = 该应用不在 Dock 里 → 指铃铛）
    icon_idx: Option<usize>,
    until: Instant,
    a: f32,
    target: f32,
}
static TICKER: Mutex<Option<TickerState>> = Mutex::new(None);
/// 到达提醒是否在屏上：Dock 激活区要跟着往上多放开一截，否则 ticker 点不到
static TICKER_VISIBLE: AtomicBool = AtomicBool::new(false);

/// (hwnd, pinned)：原生卡的「固定位置」只在主界面写 config，wndproc 得有个
/// 不读盘的查询表；建窗/热载时同步。
static PINNED: Mutex<Vec<(isize, bool)>> = Mutex::new(Vec::new());

fn is_pinned(hwnd: HWND) -> bool {
    PINNED
        .lock()
        .unwrap()
        .iter()
        .any(|(h, p)| *h == hwnd.0 as isize && *p)
}
/// Dock 底部唤出热区（全部物理 px）：纵向 = 所在显示器 rcMonitor 底边窄带，横向 = 静止玻璃条范围。
fn dock_hotzone(dw: &DockWin, dock: &minicard_core::config::Dock) -> autohide::Hotzone {
    let bar = dw.t.geo(dock, None, 0.0).bar;
    let s = if dw.dpi > 0.0 { dw.dpi / 96.0 } else { 1.0 };
    let left = dw.origin.0 + (bar.left * s).floor() as i32;
    let right = dw.origin.0 + (bar.right * s).ceil() as i32;
    autohide::Hotzone {
        left,
        right,
        monitor_bottom: dw.mon.bottom,
        band: autohide::hotzone_height(dw.mon.height()),
    }
}

/// 把当前 slide 进度映射到根 Offset.Y 并写给合成器；新 Gfx 用 force=true 立即补写。
fn sync_dock_root_offset(dw: &mut DockWin, force: bool) {
    let offset = autohide::slide_offset_px(dw.t.bar_h, dw.dpi, dw.slide);
    if !force && dw.slide_offset_last == Some(offset) {
        return;
    }
    let Some(g) = dw.gfx.as_ref() else {
        dw.slide_offset_last = None;
        return;
    };
    g.set_root_offset_y(offset);
    dw.slide_offset_last = Some(offset);
}

/// 不可交互态的真实跨进程点击穿透：`WM_NCHITTEST` 返回 HTTRANSPARENT 只对同线程窗口生效，
/// 这里同时切 `WS_EX_LAYERED | WS_EX_TRANSPARENT`（真机实测 WUC 渲染不变、点击落到下层应用）。
fn set_dock_clickthrough(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let bits = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let next = if on { ex | bits } else { ex & !bits };
        if next != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// 交互状态唯一写入口：下潜目标一变立即撤销 OLE/输入；回浮精确到位才恢复并强制刷新一帧。
fn sync_dock_interaction(
    dw: &mut DockWin,
    dock: &minicard_core::config::Dock,
    want: bool,
    now: Instant,
) {
    let changed = dw.input_interactive != want;
    dw.input_interactive = want;
    DOCK_INTERACTIVE.store(want, Ordering::Relaxed);
    // 下潜/隐藏立即整窗穿透；回浮时先保持穿透，等主循环按真实指针位置判定是否落在交互面。
    if !want {
        set_dock_clickthrough(dw.hwnd, true);
    }
    if !changed {
        return;
    }
    if want {
        dw.needs_clean_paint = false;
        if !dw.drop_registered {
            dw.drop_registered =
                crate::drop::install(dw.hwnd, dock.clone(), dw.origin, dw.dpi);
        }
        dw.last_sig = 0;
        dw.next_paint = now;
        dw.next_draw = now;
    } else {
        if dw.drop_registered {
            crate::drop::uninstall(dw.hwnd);
            dw.drop_registered = false;
        }
        *DOCK_PRESS.lock().unwrap() = None;
        BELL_PRESS.store(false, Ordering::Relaxed);
        dw.bell_press = false;
        if unsafe { GetCapture() == dw.hwnd } {
            let _ = unsafe { ReleaseCapture() };
        }
        dw.drag_from = None;
        dw.drag_x = 0.0;
        dw.settle_t0 = None;
        // 立即退出悬停放大：静止几何的图标都在条内，整树下移「条高+2px」才足以完全离窗。
        // 若保留放大态去画清理帧，最大 1.75× 的图标会伸出条顶，滑到底时反而在底边露出圆顶。
        dw.ease = 0.0;
        dw.ease_v = 0.0;
        dw.ease_to = 0.0;
        dw.bell_k = 1.0;
        dw.bell_k_v = 0.0;
        dw.bubble_a = 0.0;
        dw.flash = None;
        // 到达提醒属于 Dock 的浮动内容；让位时立即收掉，不能跟着整树滑进旧条带。
        if let Ok(mut t) = TICKER.lock() {
            *t = None;
        }
        TICKER_VISIBLE.store(false, Ordering::Relaxed);
        dw.needs_clean_paint = true;
        dw.last_sig = 0;
        dw.next_draw = now;
    }
}

impl DockWin {
    /// 指针（屏幕 px）→ 窗内逻辑坐标；返回是否落在「激活区」内
    fn pointer(&self, dpi: f32) -> Option<(f32, f32)> {
        let mut pt = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let s = dpi / 96.0;
        let x = (pt.x - self.origin.0) as f32 / s;
        let y = (pt.y - self.origin.1) as f32 / s;
        // 激活区：条本身；进场后往上放开 HOVER_EXTRA。到达提醒可见时再往上多放一截
        // （ticker 顶比常态激活区高），否则鼠标压到提醒上 Dock 不进场、点不到。
        let grow = if self.ease > 0.002 {
            minicard_core::config::Dock::HOVER_EXTRA
        } else {
            0.0
        };
        let grow = if TICKER_VISIBLE.load(Ordering::Relaxed) {
            grow.max(minicard_core::config::Dock::HOVER_EXTRA + 32.0)
        } else {
            grow
        };
        let in_bar = x >= 0.0 && x <= self.t.w && y >= self.t.top - grow && y <= self.t.h;
        if in_bar {
            Some((x.clamp(0.0, self.t.w), y))
        } else {
            None
        }
    }
}


enum State {
    Perf {
        show_gpu: bool,
        /// 三行条的补间（时长 ≈ 采样间隔，否则一秒一格地跳）
        tweens: [net::Tween; 3],
    },
    Disks { warn90: bool },
    Clock(clock::Clock),
    Net(net::NetState),
    Pomo(pomo::Pomo),
    Todo(Vec<todo::Item>),
    /// 通知卡（0.1.3）：数据在 `NotifyService` 全局服务里，绘制时读快照。
    Notify {
        /// 连续滚动 / 到达 / 删除 / hover / 清除确认 / 状态淡入的时间基（B 案 Motion）
        motion: notify_card::Motion,
        show_body: bool,
        per_app: usize,
        /// 抬头「清除」第一次点击后的确认截止时刻（3 秒内再点才真清）
        clear_armed: Option<Instant>,
    },
    /// `seen_at` = 上一帧画上去的 `WeatherSnap.at`。快照换了一版就立刻重绘：
    /// 天气卡的 refresh_ms 被钳到 60s，光等节拍最多要 60s 才看到新天气。
    Weather { seen_at: i64 },
    Music {
        /// (封面 dataURL, 位图)：**屏上正在显示的那张**；换图才重解码
        cover: Option<(String, ID2D1Bitmap1)>,
        /// 翻转中的旧封面（屏上换下来那张）+ 起始时刻（0.22s 转出 + 0.26s 转回）
        prev: Option<ID2D1Bitmap1>,
        flip_t0: Option<Instant>,
        /// 下一次翻转要用的方向：+1 = 下一首（向左翻），−1 = 上一首。
        /// 由卡上 ⏮/⏭ 点击写入，**起翻那一刻**才用掉并复位 —— 不能每帧复位：
        /// 新封面可能晚到 1~2s，复位早了方向就丢了（0.1.3 前的老问题）。
        flip_dir: f32,
        /// 正在跑的那次翻转的方向（起翻时从 `flip_dir` 拷贝，动画期间不再变）
        flip_dir_run: f32,
        /// 仅 `MC_FLIP_DEMO=1` 用：下一次自动翻转的时刻（没有真换曲时也能看动画）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        demo_t0: Option<Instant>,
        /// 换曲 → 换图判定：缩略图常比歌名晚到，晚到时要补翻（2026-11-15 用户报）
        plan: music::FlipPlan,
        /// 解码/上传失败过的封面 URL：同一张别每帧重试（下一首/换图自然会清）
        bad_cover: Option<String>,
    },
    Calendar(calendar::Calendar, i32, u32),
}

/// 本地时间的一小块：年/月/日/时/分/秒/星期（0=周日）
fn now_parts() -> (i32, u32, u32, u8, u8, u32) {
    let st = unsafe { GetLocalTime() };
    (
        st.wYear as i32,
        st.wMonth as u32,
        st.wDay as u32,
        st.wHour as u8,
        st.wMinute as u8,
        st.wDayOfWeek as u32,
    )
}

const WEEK_CN: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];

fn wmo_u8(code: i32) -> u8 {
    // -1 / 缺字段在 core 里用 unwrap_or(-1) 兜底；直接 as u8 会变 255 → 雷暴
    if (0..=99).contains(&code) {
        code as u8
    } else {
        3
    }
}

fn date_text(y: i32, m: u32, d: u32, wd: u32) -> String {
    format!("{}年{}月{}日 周{}", y, m, d, WEEK_CN[(wd as usize) % 7])
}

fn mem_ratio(snap: &data::DataSnapshot) -> f32 {
    if snap.mem_total == 0 {
        0.0
    } else {
        (snap.mem_used as f64 / snap.mem_total as f64 * 100.0) as f32
    }
}

/// 性能卡的行（CPU / RAM / GPU），关掉 GPU 选项时只留两行
fn perf_rows(snap: &data::DataSnapshot, show_gpu: bool) -> Vec<perf::Row> {
    // 口径同已删除的旧 WebView 版 `card.html` 的 `perfRows()`：三行都是**百分比**，GPU 缺数据时写「未检测到」（不带 .num）
    let cpu = snap.cpu.round();
    let ram = mem_ratio(snap).round();
    let mut rows = vec![
        perf::Row { label: "CPU".into(), text: format!("{cpu:.0}%"), pct: Some(snap.cpu) },
        perf::Row { label: "RAM".into(), text: format!("{ram:.0}%"), pct: Some(mem_ratio(snap)) },
    ];
    if show_gpu {
        match snap.gpus.first() {
            Some(g) => {
                let usage = g.usage;
                rows.push(perf::Row {
                    label: "GPU".into(),
                    text: format!("{:.0}%", usage.round()),
                    pct: Some(usage),
                })
            }
            None => rows.push(perf::Row {
                label: "GPU".into(),
                text: "未检测到".into(),
                pct: None,
            }),
        }
    }
    rows
}

fn todo_items(items: &[TodoItem]) -> Vec<todo::Item> {
    items
        .iter()
        .map(|t| todo::Item::new(t.text.clone(), t.done))
        .collect()
}

/// 当月日历（本月 1 号是周几 + 天数 + 今天）
fn calendar_of(y: i32, m: u32, today: u32) -> calendar::Calendar {
    let days = calendar::days_in_month_of(y, m);
    // 1 号的星期：用 Sakamoto 公式（0=周日），再转成「周一起始」
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let wd0 = (yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + 1) % 7; // 0=周日
    let mut c = calendar::Calendar::build(y, m, wd0 as u32, days, today);
    c.holiday = calendar::holiday(y, m, today);
    c
}

/// 卡片自己的圆角半径 —— **必须**从对应卡的 `Tokens` 取。
/// 曾经统一按性能卡的公式算（`min(w/240, h/120)`），而网络/番茄钟的基准是 120×120
/// （k=1 → 半径 16），于是窗口裁剪半径只有 8，比卡片本身还紧，圆角里多出一块硬边。
pub fn radius_of(kind: CardKind, w: f32, h: f32) -> f32 {
    match kind {
        CardKind::Performance => perf::Tokens::perf(w, h).radius,
        CardKind::Disks => disks::Tokens::disks(w, h, 1).radius,
        CardKind::Clock => clock::Tokens::clock(w, h).radius,
        CardKind::NetRate => net::Tokens::net(w, h, 1.044, 0.282).radius,
        CardKind::Pomodoro => pomo::Tokens::pomo(w, h).radius,
        CardKind::Todo => todo::Tokens::todo(w, h).radius,
        CardKind::Weather => weather::Tokens::weather(w, h).radius,
        CardKind::Music => music::Tokens::music(w, h).radius,
        CardKind::Calendar => calendar::Tokens::cal(w, h).radius,
        CardKind::Notify => notify_card::Tokens::notify(w, h).radius,
    }
}

/// 按窗口几何造一份能画的 `Gfx`（建窗 / 绘制失败重建共用同一条路径，别各写一份）。
///
/// `Gfx` 的 swapchain、D2D 目标位图、layer 池都是按「窗口 + 这一份上下文」建的：
/// 绘制中途报错后 layer 深度可能停在半空、`BeginDraw` 也没有配对的 `EndDraw`，
/// 这份上下文不能再画，只能整份重造（见 `recover_card_gfx`）。
/// 调用前旧的那份必须已经 `detach()` 并 drop 干净（同一 HWND 再建 WUC 目标会撞车）。
fn new_card_gfx(
    hwnd: HWND,
    w: f32,
    h: f32,
    dpi: f32,
    kind: CardKind,
    blur: f32,
    mode: BackdropMode,
) -> Result<Gfx> {
    let w_px = (w * dpi / 96.0).round().max(1.0) as u32;
    let h_px = (h * dpi / 96.0).round().max(1.0) as u32;
    let mut g = Gfx::new_scaled_mode(hwnd, w_px, h_px, dpi, radius_of(kind, w, h), ss_factor(), mode)?;
    g.text_dx = 0.0;
    // σ 跟外观页的「模糊」走（WUC 合成器背板）
    g.set_backdrop_sigma(blur);
    Ok(g)
}

/// 单卡绘制失败的恢复：把画坏的 `Gfx`（layer 栈 / 未配对的 `BeginDraw`）整份丢掉，
/// 用 `new_card_gfx` 重造这一张，下一拍接着画；日志按卡限流（同码 1 次/秒）。
///
/// 以前帧循环里是 `draw_one(...)?`：任意一张卡报错都冒到 `run()` → 整个 minicard-bin 退出、
/// 主程序再拉起，用户看到所有卡一起消失/闪一下（0.1.6 P1-1）。完整 device-lost（整块
/// D3D 设备没了）的重建不在本版，这里只保证「一张卡不带走全部」。
fn recover_card_gfx(win: &mut CardWin, err: &windows::core::Error, blur: f32, now: Instant) {
    let code = err.code().0;
    let code_u = code as u32;
    // 连续失败次数 + 这次要不要打日志：同码 1 次/秒，换码/恢复后再失败立刻打
    let (n, log_it) = match win.draw_err {
        Some((c, t, n)) if c == code => (n + 1, now.duration_since(t) >= Duration::from_secs(1)),
        _ => (1, true),
    };
    win.draw_err = match win.draw_err {
        Some((_, t, _)) if !log_it => Some((code, t, n)),
        _ => Some((code, now, n)),
    };
    // 旧 Gfx 先 detach 再 drop：同一 HWND 再建 WUC 目标会报 WINDOW_ALREADY_COMPOSED
    // （layer 栈也随之丢弃，新 Gfx 的 depth 从 0 起）
    let mode = win
        .gfx
        .as_ref()
        .map(|g| g.backdrop_mode())
        .unwrap_or(BackdropMode::Darken);
    if let Some(old) = win.gfx.take() {
        old.detach();
    }
    let rebuilt = new_card_gfx(win.hwnd, win.w, win.h, win.dpi, win.kind, blur, mode);
    if log_it {
        let id = if win.id.is_empty() { "-" } else { win.id.as_str() };
        match &rebuilt {
            Ok(_) => minicard_shell::mlog!(
                "卡绘制失败（id {id} kind {:?}，错误 0x{code_u:08X}，第 {n} 次）：已重建该卡 Gfx，下一拍继续",
                win.kind
            ),
            Err(e) => minicard_shell::mlog!(
                "卡绘制失败（id {id} kind {:?}，错误 0x{code_u:08X}，第 {n} 次）：重建 Gfx 也失败（0x{:08X}），1s 后重试",
                win.kind,
                e.code().0 as u32
            ),
        }
    }
    win.gfx = rebuilt.ok();
}

/// 采样多久没有新值算「数据异常」。
/// 与已删除的旧 WebView 版浏览器 `card.html::computeState` 的 `Date.now() - lastAt > 3500` 同一个口径。
const DATA_STALE_MS: u64 = 3500;

/// 采样健康度：性能 / 磁盘 / 网络三张卡的空态、异常态都由它决定。
///
/// 旧 WebView 版（已删除）的浏览器是「没收到过快照 → `empty`」「3.5s 没新值 → `error`」两档；原生这边
/// 快照自带 `at`（采样线程每拍打的 unix 毫秒，见 `data::DataSnapshot::at`），
/// `at == 0` 就是还没采到。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DataHealth {
    Empty,
    Fresh,
    Stale,
}

impl DataHealth {
    fn of(at: u64, now_ms: u64) -> Self {
        if at == 0 {
            Self::Empty
        } else if now_ms.saturating_sub(at) > DATA_STALE_MS {
            Self::Stale
        } else {
            Self::Fresh
        }
    }

    /// 整卡文案（`None` = 正常态，画各自的内容）
    fn text(self) -> Option<&'static str> {
        match self {
            Self::Empty => Some("等待数据…"),
            Self::Stale => Some("数据异常"),
            Self::Fresh => None,
        }
    }
}

/// unix 毫秒（与 `DataSnapshot.at` 同一时钟）
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 「整卡一行灰字」的几何：沿用已删除的旧 WebView 版 `card.html` 的
/// `.card > .card-body > .empty { flex:1; display:grid; place-items:center; font-size:.78125rem }`。
///
/// 居中盒是**卡片自己的 padding box**（每张卡的 padding 写在 `.card-*` 里，这里按下表取），
/// 字号 = 0.78125rem = 0.78125 × 16k；k 与圆角同源（`border-radius:1rem` = 16k），
/// 所以直接从 `radius_of` 反推，不用再抄一遍各卡的 BASE。
#[derive(Clone, Copy, Debug)]
struct StatusTok {
    pad_lr: f32,
    pad_tb: f32,
    fs: f32,
    line_h: f32,
    radius: f32,
}

fn status_tokens(kind: CardKind, w: f32, h: f32) -> StatusTok {
    let r = radius_of(kind, w, h); // = 1rem = 16k
    let (pad_lr, pad_tb) = match kind {
        // .card-perf { padding: .4375rem 1rem }
        CardKind::Performance => (1.0 * r, 0.4375 * r),
        // .card-disk { padding: .5rem .75rem }
        CardKind::Disks => (0.75 * r, 0.5 * r),
        // .card-net { padding: 0 .5rem }
        CardKind::NetRate => (0.5 * r, 0.0),
        // 其余卡的空态在各自模块里画；这里给 .card 的 0.875rem/1rem 兜底
        _ => (1.0 * r, 0.875 * r),
    };
    let fs = 0.78125 * r;
    StatusTok {
        pad_lr,
        pad_tb,
        fs,
        line_h: fs * 1.55, // body { line-height:1.55 }
        radius: r,
    }
}

/// 空态 / 异常态的整卡：玻璃 + 白纱 + 描边 + 正中一行灰字（文字只画一遍，无阴影）。
#[allow(clippy::too_many_arguments)]
fn paint_status(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &StatusTok,
    w: f32,
    h: f32,
    text: &str,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    unsafe {
        g.begin()?;
        g.push_clip()?;
        if let Some((bmp, rect)) = glass {
            g.d2d.DrawBitmap(
                bmp,
                Some(&rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        let full = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: h,
        };
        set_color(g, pal.veil)?;
        fill_round(g, full, t.radius)?;
        set_color(
            g,
            if g.hover.is_some() {
                pal.fg30
            } else {
                pal.border
            },
        )?;
        stroke_round(
            g,
            D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: w - 0.5,
                bottom: h - 0.5,
            },
            (t.radius - 0.5).max(0.0),
            1.0,
        )?;

        let box_w = (w - 2.0 * t.pad_lr).max(0.0);
        let box_h = (h - 2.0 * t.pad_tb).max(0.0);
        let y = t.pad_tb + (box_h - t.line_h).max(0.0) / 2.0;
        // 统一文字入口 = v4 五段式栅格（空态/异常态也是卡片表面，不能留在旧 D2D 灰阶路径）。
        // 宽高/对齐沿用旧布局：盒宽 = 卡宽扣左右内边距，高 = 行高 + 8，居中。
        let spec = TextSpec {
            s: text.to_string(),
            size: t.fs,
            line_h: t.line_h,
            weight: 400,
            wrap: false,
            align: 2,
            tabular: false,
            spacing_em: 0.0,
        };
        draw_text(
            g,
            &spec,
            t.pad_lr,
            y,
            box_w,
            t.line_h + 8.0,
            TextMode::Clip,
            pal.muted,
            te,
        )?;

        g.pop_clip();
        g.end()?;
    }
    Ok(())
}

/// 磁盘卡此刻该不该换高度、换成多少（`None` = 不动）。
///
/// 三个「不动」的条件都很重要：
/// - 不是磁盘卡（其它卡尺寸由 config 定死）；
/// - 拖动中（改窗口尺寸会跟 guide.rs 的磁吸 / 落点吸附打架，外壳同一条规则）；
/// - 采样不是新鲜态（没到 / 断了都保持当前高度，别先缩成 180 的空档再弹回来）。
///
/// 高度是**派生值**，只用于建窗 / SetWindowPos，**绝不写回 config**：
/// 写回去的话，3 盘机器上跑一次就把 180 存成 120，换到 5 盘机器就是 5 行塞进 120 高。
fn disk_height_for(
    kind: CardKind,
    cur_h: f32,
    disk_n: usize,
    health: DataHealth,
    dragging: bool,
) -> Option<f32> {
    if !matches!(kind, CardKind::Disks) || dragging || health != DataHealth::Fresh {
        return None;
    }
    let want = config::disk_height_px(disk_n);
    // 幂等：已经是目标高度就别每秒 SetWindowPos（会抖）
    if (cur_h - want).abs() < 0.5 {
        None
    } else {
        Some(want)
    }
}

/// 磁盘卡的窗口高度 = **派生值**：1 盘 60 / 2–3 盘 120 / 4–5 盘 180（`config::disk_height_px`）。
///
/// 只改窗口和 Gfx，**不写回 config**（写回去就成了「3 盘机器上跑一次 → 5 盘机器按 3 盘高显示」）。
/// 换尺寸必须重造 Gfx：swapchain / D2D 目标位图都是按窗口像素建的，
/// 旧的得先 `detach` 再丢掉，否则同一 HWND 上再建 `DesktopWindowTarget` 会撞车
/// （`dock_rebuild` 同一条路）。
fn set_card_height(win: &mut CardWin, new_h: f32) -> Result<()> {
    let old_h = win.h;
    let w_px = (win.w * win.dpi / 96.0).round().max(1.0) as i32;
    let old_h_px = (old_h * win.dpi / 96.0).round().max(1.0) as i32;
    let h_px = (new_h * win.dpi / 96.0).round().max(1.0) as i32;
    unsafe {
        let _ = SetWindowPos(
            win.hwnd,
            None,
            0,
            0,
            w_px,
            h_px,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let old_mode = win
        .gfx
        .as_ref()
        .map(|g| g.backdrop_mode())
        .unwrap_or(BackdropMode::Darken);
    if let Some(old) = win.gfx.take() {
        old.detach();
    }
    match Gfx::new_scaled_mode(
        win.hwnd,
        w_px as u32,
        h_px as u32,
        win.dpi,
        radius_of(win.kind, win.w, new_h),
        ss_factor(),
        old_mode,
    ) {
        Ok(mut g) => {
            g.text_dx = 0.0;
            win.gfx = Some(g);
            win.h = new_h;
        }
        Err(e) => {
            // 回滚：窗口退回旧高度，尽量重造一份能画的 Gfx（至少别留一块空白卡）
            unsafe {
                let _ = SetWindowPos(
                    win.hwnd,
                    None,
                    0,
                    0,
                    w_px,
                    old_h_px,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            win.gfx = Gfx::new_scaled_mode(
                win.hwnd,
                w_px as u32,
                old_h_px as u32,
                win.dpi,
                radius_of(win.kind, win.w, old_h),
                ss_factor(),
                old_mode,
            )
            .ok();
            if let Some(g) = win.gfx.as_mut() {
                g.text_dx = 0.0;
            }
            return Err(e);
        }
    }
    // 背板由合成器按窗口实际位置采样：高度变了不用重切任何东西
    win.next_draw = Instant::now();
    Ok(())
}


/// 指数逼近：滑块的「当前值 → 目标值」补间。`dt` 是本帧间隔（秒），`tau` 是时间常数；
/// 差距 ≤0.05 直接吸附，避免长尾每帧白重绘。抽成纯函数便于验证「不跳变 / 会收敛」。
fn approach(cur: f32, target: f32, dt: f32, tau: f32) -> f32 {
    if (target - cur).abs() <= 0.05 {
        return target;
    }
    cur + (target - cur) * (1.0 - (-dt / tau).exp())
}

/// Dock 通知面板的逻辑尺寸（360×460 → notify Tokens 的 k=1，再多出来的高度变行数）。
const NOTIFY_PANEL_W: f32 = 360.0;
const NOTIFY_PANEL_H: f32 = 460.0;

/// 面板弹入：打开 440ms、收起 260ms，曲线用**临界阻尼弹簧形状**（`k=6.5`）——
/// 2026-11-29 试过「对称 smoothstep 620ms」和「500ms」两版，用户拍板：「换回之前的，
/// 之前的效果好，就是点击后出现的时间可以早一点」。所以曲线与时长按旧版恢复，
/// 只把**露脸**提前：
/// - 第一拍把时间基对到「当下 − 1/60 s」（`PANEL_PREROLL_S`），第一帧就有进度；
/// - 打开起点透明度 `PANEL_OPEN_ALPHA0 = 0.18`：点下去那一帧就是一层看得见的淡影
///   （旧版这里是 0，前 40ms 几乎全透明，就是用户说的「前几帧是空白」）；
/// - 淡入在段内 30%（约 132ms）收满，与旧版的 124ms 同档，之后只长大不加深。
const PANEL_OPEN_S: f32 = 0.44;
const PANEL_CLOSE_S: f32 = 0.26;
const PANEL_POP_FROM: f32 = 0.80;
/// 淡入用掉这一段进度的多少（打开 440ms → 约 132ms 全不透明；旧版是 124ms）。
const PANEL_FADE_U: f32 = 0.30;
/// 打开起点的整体透明度（0 = 从全透明淡入，旧版；0.18 = 点下去就看得见）。
const PANEL_OPEN_ALPHA0: f32 = 0.18;
/// 半途反转时按「还要走多远」缩短时长，最短收到标称的 35%：
/// 反复点铃铛不会出现「只差 5% 却慢慢挪 440ms」的假慢动作。
const PANEL_MIN_SPAN: f32 = 0.35;
/// 首帧预跑时长：第一拍把时间基对到「当下 − 一帧」，这样**第一帧画出来就有一帧的进度**。
/// 不对的话 `panel_show` 之后第一帧必是 u=0，等于白掉一帧。
const PANEL_PREROLL_S: f32 = 1.0 / 60.0;
/// 弹簧形状的刚度：越大越「快出慢落」。两端速度恒为 0，所以起步/落点都不会硬拐。
const PANEL_SPRING_K: f32 = 6.5;

/// Dock 通知面板的开合动画（只变换绘制内容：窗口/swapchain 不动，所以不闪）。
#[derive(Clone)]
struct PanelAnim {
    t0: Instant,
    /// 起点进度（0 = 完全收起，1 = 完全展开）；半途反转时从当前值接着跑
    from: f32,
    /// 终点：1 = 打开，0 = 收起
    to: f32,
    /// 时长（秒）
    secs: f32,
    /// 这一段起点的整体透明度：半途反转时取上一帧的值，接到新一段上（不闪、不跳）。
    alpha_from: f32,
    /// 时间基是否已经对到「第一帧真的画出来」那一刻（见 `panel_anim_step`）。
    /// `panel_show` 里 ShowWindow / 置顶 / 重切玻璃都可能再压几十毫秒，
    /// 从那一刻起算的话观众看到的动画会短一截 —— 第一拍之前把 `t0` 挪到当下。
    anchored: bool,
}

/// 开合时长：标称时长 × 还要走的距离（下限 `PANEL_MIN_SPAN`）。
fn panel_secs(from: f32, to: f32) -> f32 {
    let base = if to > from { PANEL_OPEN_S } else { PANEL_CLOSE_S };
    base * (to - from).abs().max(PANEL_MIN_SPAN)
}

/// 两端零速度的缓动：**临界阻尼弹簧响应的归一化形状**
/// `s(u)=(1−(1+k·u)e^{−k·u})/(1−(1+k)e^{−k})`，`k=PANEL_SPRING_K`，满足
/// `s(0)=0, s(1)=1, s'(0)=s'(1)=0`：起步轻轻起、中段一口气长出来、落点慢慢稳住。
///
/// 2026-11-29 中途试过对称 smoothstep（620ms / 500ms 两版，全程匀速），用户对比后
/// 选了回来：「还是之前的效果好」—— 这版「快出后稳」的节奏就是他们要的手感。
fn panel_spring_ease(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let k = PANEL_SPRING_K;
    let denom = 1.0 - (1.0 + k) * (-k).exp();
    (1.0 - (1.0 + k * u) * (-k * u).exp()) / denom
}

/// 进度 = 起点 → 终点，弹簧形状缓动（开合共用一条曲线，方向由 from/to 定）。
fn panel_anim_progress(a: &PanelAnim, now: Instant) -> f32 {
    let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
    a.from + (a.to - a.from) * panel_spring_ease(u)
}

/// 进度 → 缩放。只由进度决定（`p=1` 正好 1.0，静止态与旧路径逐位一致；`p=0` 是 0.80）。
fn panel_scale(p: f32) -> f32 {
    PANEL_POP_FROM + (1.0 - PANEL_POP_FROM) * p.clamp(0.0, 1.0)
}

/// 一段开/合的透明度：`alpha_from` 起步，`opening` 决定形状。
///
/// - 打开：从 `alpha_from`（正常开面板 = `PANEL_OPEN_ALPHA0` = 0.18，**点下去就看得见**）
///   涨到 1，段内 `PANEL_FADE_U`（30%，440ms 时约 132ms）收满，之后只长大不加深；
/// - 收起：整段线性淡出到 0（260ms 里均匀掉干净，不在最后一帧「啪」地消失）。
///
/// 方向由 `opening` 给，起点由 `alpha_from` 给 —— **半途反转逐帧连续**，不靠「反推透明度」。
fn panel_alpha_seg(alpha_from: f32, opening: bool, u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let a0 = alpha_from.clamp(0.0, 1.0);
    if opening {
        let k = (u / PANEL_FADE_U).clamp(0.0, 1.0);
        a0 + (1.0 - a0) * k
    } else {
        a0 * (1.0 - u)
    }
}

/// 面板这一刻的 (缩放, 透明度)。
fn panel_pop_at(a: &PanelAnim, now: Instant) -> (f32, f32) {
    let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
    (
        panel_scale(a.from + (a.to - a.from) * panel_spring_ease(u)),
        panel_alpha_seg(a.alpha_from, a.to >= a.from, u),
    )
}

/// 面板这一刻的透明度（`panel_show`/`panel_hide` 反转时要把它接进新一段）。
fn panel_alpha_now(a: &PanelAnim, now: Instant) -> f32 {
    panel_pop_at(a, now).1
}

/// 弹入动画锚点（窗内 DIP）：`(按钮中线 − 面板左缘, 底边)`，x 夹进 `[6, w−6]`。
/// 面板中线对齐按钮中线，所以没被夹时锚点正是面板底边中心 `(w/2, h)`；被工作区
/// 夹偏时投影跟着偏，生长原点始终钉在按钮中线上。锚点在窗内（含底边）时，
/// 缩放后的内容框四缘恒在窗内（出窗就被窗口裁掉露硬边）。
#[cfg(test)]
fn panel_pop_anchor(btn_cx: f32, panel_x: f32, w: f32, h: f32) -> (f32, f32) {
    ((btn_cx - panel_x).clamp(6.0, w - 6.0), h)
}

/// 弹入变换的中间帧容差：小于半个千分位的抖动不值得打一次合成器。
const PANEL_POP_EPS: f32 = 0.002;

/// 弹入变换的规范化目标：scale/alpha 已落到 1±1e-6 内一律吸附成**精确** (1.0, 1.0)。
///
/// 修订六补丁（2026-12-16，用户实报「通知卡黑字有一点不清楚」）：终态若带着
/// `0.998x` 的残余 Scale 留在合成器里，WUC 会一直对 1× 栅格的交换链（含 v4 文字）
/// 做双线性重采样。动画中间帧可以容差跳过，终态必须归一。
fn panel_pop_target(scale: f32, alpha: f32) -> (f32, f32) {
    if (scale - 1.0).abs() <= 1e-6 && (alpha - 1.0).abs() <= 1e-6 {
        (1.0, 1.0)
    } else {
        (scale, alpha)
    }
}

/// 这一拍要不要把目标写给合成器。`last` = 上一次实际写入合成器的值。
///
/// - 终态 `(1, 1)`：只有上次已经是精确 `(1, 1)` 才跳过（不看容差！否则最后一帧
///   落到 0.998–1.0 之间的残余缩放会被容差吞掉，面板永远停在非恒等缩放下）。
/// - 中间帧：与上次写入值差 > `PANEL_POP_EPS` 才写。
fn panel_pop_should_apply(last: (f32, f32), next: (f32, f32)) -> bool {
    let next = panel_pop_target(next.0, next.1);
    if next == (1.0, 1.0) {
        return last != (1.0, 1.0);
    }
    (last.0 - next.0).abs() > PANEL_POP_EPS || (last.1 - next.1).abs() > PANEL_POP_EPS
}

/// 把弹入变换锁步写进合成器（背板+内容两层同 Scale/Opacity，同一提交生效）。
///
/// 修订六（2026-12-16，用户实报「内容和玻璃板分层了」）：上一版让内容走 D2D
/// 缩放、逐帧改背板矩形去追——合成器属性比 surface Present 晚一拍，背板边比
/// 内容边落后约一帧，动画全程两层分层（实测差 10–17px）。改走视觉层变换后
/// 内容绘制恒为满幅（`draw_one` 传 pop=1/1），两层只剩同一组 Visual 属性，
/// 不存在谁追谁。`notify::paint` 的 pop 参数保留给探针离线序列用。
/// 动画中间帧按 `PANEL_POP_EPS` 跳过微小变化；**终态精确复位**走
/// `Gfx::reset_pop_transform`（Scale=1/CenterPoint=0/Opacity=1），文字回到 1:1 上屏。
/// `Gfx` 还没重建回来时不更新缓存，重建完下一帧会自动补上（别学 σ 那条无条件更新）。
fn sync_panel_pop(win: &mut CardWin, scale: f32, alpha: f32) {
    let target = panel_pop_target(scale, alpha);
    let value_changed = panel_pop_should_apply(win.panel_bd_last, target);
    // 恒等变换与锚点无关；只有动画中间帧才需要把移动后的按钮中线重新写进 CenterPoint。
    let anchor_changed = win.panel_bd_anchor != win.panel_anchor && target != (1.0, 1.0);
    if !value_changed && !anchor_changed {
        return;
    }
    let Some(g) = win.gfx.as_ref() else {
        return;
    };
    if target == (1.0, 1.0) {
        g.reset_pop_transform();
    } else {
        g.set_pop_transform(win.panel_anchor, target.0, target.1);
    }
    win.panel_bd_last = target;
    win.panel_bd_anchor = win.panel_anchor;
}

/// 探针用：60fps 序列第 `frame` 帧的面板弹入 `(scale, alpha)`（与 live 动画同一套数学）。
///
/// 带 `PANEL_PREROLL_S` 的预跑：live 的第一帧也是「已经走了一帧」的状态，探针序列要
/// 和真机逐帧对得上，所以这里同样把第 0 帧当成 `t = 1/60`。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(crate) fn panel_pop_seq(frame: u32) -> (f32, f32) {
    let u = (((frame as f32 / 60.0) + PANEL_PREROLL_S) / PANEL_OPEN_S).clamp(0.0, 1.0);
    (
        panel_scale(panel_spring_ease(u)),
        panel_alpha_seg(PANEL_OPEN_ALPHA0, true, u),
    )
}

/// 这一拍这张卡必须画吗？面板开合动画期**必须每拍都画**，不吃遮挡闸门、也不给 Dock 让帧。
///
/// 2026-11-27 用户反馈「多次点击有时直接蹦出来、没有弹出动画」的两个原因：
/// ① 点铃铛时指针就在 Dock 上 → `dock_busy` 恒真，而 200Hz 下 Dock 绘制常超 2.5ms 预算 →
///    面板的头几帧被让掉（上一次取证没插真鼠标，所以没暴露）；
/// ② 面板隐藏时遮挡闸门给它缓存了 `covered=true`，`cover_at` 又最多压 250ms →
///    `panel_show` 后的头几帧被判「被盖住」跳过，等再画时进度已经跑掉一大截。
/// 两条叠在一起，观感就是「直接出来」。
fn panel_pop_bypass(panel: bool, animating: bool) -> bool {
    panel && animating
}

/// 临界阻尼弹簧（无过冲）：给铃铛 hover/按下用。量程不是 0..1，所以不用 `dock::step_ease`
/// （那条对 Dock 进场进度做了 0..1 夹取）。
fn spring_step(x: f32, v: f32, target: f32, dt: f32, tau: f32) -> (f32, f32) {
    let w = 1.0 / tau.max(1e-4);
    let acc = w * w * (target - x) - 2.0 * w * v;
    let v = v + acc * dt;
    (x + v * dt, v)
}

/// Dock 进场这一拍的积分步长（秒）。`gap` = 上一次积分到现在的真实间隔，`step` = 显示帧长，
/// `flipped` = 目标刚翻转（指针进 / 出条）。
///
/// 翻转那一拍最多按**一个显示帧**推进：静置时这个循环 50ms 才醒一次
/// （循环末尾 `earliest = now + 50ms`），那段空转里动画一个像素都没长，把它当 `dt` 会让
/// τ=50ms 的临界阻尼一步走完 0→1 —— 就是用户报的「鼠标一移上去，图标一帧变大」。
/// 平时照吃真实帧间隔（掉帧就按掉帧走，不把动画拖慢）。
fn dock_anim_dt(gap: f32, step: f32, flipped: bool) -> f32 {
    let dt = gap.clamp(1.0 / 240.0, 0.05);
    if flipped {
        dt.min(step.max(1.0 / 240.0))
    } else {
        dt
    }
}

/// 气泡锚点：**点击反馈按住被点的那条图标**（`flash_anchor`），否则跟悬停图标。
/// 下标越界（重建后条目变少）时逐级退回。返回 `None` = 没有锚定图标。
fn bubble_anchor_i(
    geo: &minicard_cards::dock::Geo,
    flash_anchor: Option<usize>,
    hover_i: Option<usize>,
) -> Option<usize> {
    let ok = |i: usize| i < geo.cx.len();
    if let Some(i) = flash_anchor.filter(|i| ok(*i)) {
        return Some(i);
    }
    hover_i.filter(|i| ok(*i))
}

/// 气泡几何（窗内）：`(中心 x, 图标视觉顶边)`。没有锚定图标时 `cx` 退回指针位置、顶边为 `None`
/// （气泡退回设计高度）。每帧重算 —— 指针离开后整排收缩，锚定图标的中心/顶边都在动，
/// 写死一次就是「气泡定在原地、跟图标脱节」。
fn bubble_geom(
    geo: &minicard_cards::dock::Geo,
    tk: &minicard_cards::dock::Tokens,
    flash_anchor: Option<usize>,
    hover_i: Option<usize>,
    px: f32,
) -> (f32, Option<f32>) {
    let Some(i) = bubble_anchor_i(geo, flash_anchor, hover_i) else {
        return (px, None);
    };
    let cx = geo.cx.get(i).copied().unwrap_or(px);
    let top = tk.icon_bottom() - tk.size * geo.ks.get(i).copied().unwrap_or(1.0);
    (cx, Some(top))
}

/// 当前屏幕上的 Dock 帧（DOCK_SNAP / DOCK_ORIGIN）→ 统一锚点投放的输入。
///
/// 以最近一次**实际画出**的帧为准（悬停展开后的槽位置已在里面）；重载当帧 `DOCK_SNAP`
/// 短暂为空时用配置的静止几何兜底，下一帧画出来会自动校正。`None` 只在 Dock 尚未建过的
/// 理论上出现（此时退回 [`dock_overlay::resting_frame`] 的静止计算）。
fn dock_frame_for_overlay(cfg: &Config) -> ((i32, i32), f32, minicard_cards::dock::Geo, OverlayWork) {
    let origin = DOCK_ORIGIN.lock().ok().and_then(|g| *g);
    let work_hwnd = HWND(DOCK_HWND.load(Ordering::Relaxed) as *mut _);
    let work = if work_hwnd.0.is_null() {
        (0, 0, i32::MAX / 2, i32::MAX / 2)
    } else {
        work_area(work_hwnd).unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2))
    };
    if let (Some((ox, oy, dpi)), Some((_tk, geo))) = (
        origin,
        DOCK_SNAP.lock().ok().and_then(|g| g.clone()),
    ) {
        return ((ox, oy), dpi, geo, work);
    }
    let dpi = origin
        .map(|o| o.2)
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or_else(|| unsafe { GetDpiForSystem() } as f32);
    let ((rx, ry), _, _tk, geo) = dock_overlay::resting_frame(&cfg.dock, &sys_power(), dpi);
    let (ox, oy) = origin.map(|o| (o.0, o.1)).unwrap_or((rx, ry));
    ((ox, oy), dpi, geo, work)
}

/// 弹层当前应处的最终物理矩形 + 弹入锚点（统一走 [`dock_overlay::overlay_rect`]）。
/// 目标槽缺失/被禁用（或 Dock 自己被关掉）返回 `None`。
fn overlay_rect_now(anchor: OverlayAnchor, cfg: &Config, panel_w: f32, panel_h: f32) -> Option<OverlayRect> {
    let (origin, dpi, geo, work) = dock_frame_for_overlay(cfg);
    dock_overlay::overlay_rect(anchor, origin, dpi, &geo, work, panel_w, panel_h)
}

/// 当前 Dock 帧下某个锚点的投放信息（改高度时保持底边不动也用它）。
fn overlay_place_now(anchor: OverlayAnchor, cfg: &Config) -> Option<OverlayPlace> {
    let (origin, dpi, geo, work) = dock_frame_for_overlay(cfg);
    dock_overlay::place_at(anchor, origin, dpi, &geo, work)
}

/// 应用名 → Dock 条目：先精确（不区分大小写），再互相包含取最长匹配。
/// 例：微信→微信；QQ→QQ（不会错配到 QQ音乐）；网易云音乐→网易云。
fn dock_item_for_app(items: &[minicard_core::config::DockItem], app: &str) -> Option<usize> {
    let a = app.trim().to_lowercase();
    if a.is_empty() {
        return None;
    }
    if let Some(i) = items.iter().position(|it| it.name.trim().to_lowercase() == a) {
        return Some(i);
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            let n = it.name.trim().to_lowercase();
            n.chars().count() >= 2 && (a.contains(&n) || n.contains(&a))
        })
        .max_by_key(|(_, it)| it.name.chars().count())
        .map(|(i, _)| i)
}

/// 每个 Dock 条目的未读数 + 总未读。
fn unread_badges(
    items: &[minicard_core::config::DockItem],
    snap: &NotifySnapshot,
) -> (Vec<usize>, usize) {
    let mut badges = vec![0usize; items.len()];
    for it in snap.items.iter().filter(|i| i.unread) {
        if let Some(idx) = dock_item_for_app(items, &it.app) {
            if let Some(b) = badges.get_mut(idx) {
                *b += 1;
            }
        }
    }
    (badges, snap.unread_count())
}

/// 建通知面板窗：常驻、默认隐藏，复用通知卡的 `State::Notify`（画/点/滚/四态全同源）。
fn spawn_notify_panel(
    cls: windows::core::PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    cfg: &Config,
    blur: f32,
    dpi_sys: f32,
) -> Result<CardWin> {
    let w = NOTIFY_PANEL_W;
    let h = NOTIFY_PANEL_H;
    // 建窗位置也走统一锚点几何：按配置的静止 Dock 帧 + 系统 DPI 算最终物理矩形（含工作区夹紧），
    // 出生点就在最终 rect，不先建在 (0,0) 再搬（避免背板取样错位/顶角黑块）。
    let dpi0 = DOCK_ORIGIN
        .lock()
        .ok()
        .and_then(|g| g.map(|o| o.2))
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(dpi_sys);
    let s0 = dpi0 / 96.0;
    let ((ox, oy), _, _tk0, geo0) = dock_overlay::resting_frame(&cfg.dock, &sys_power(), dpi0);
    let probe = work_area_at(
        (ox as f32 + geo0.bell_cx * s0).round() as i32,
        (oy as f32 + geo0.bar.top * s0).round() as i32,
    )
    .unwrap_or((i32::MIN / 4, i32::MIN / 4, i32::MAX / 4, i32::MAX / 4));
    let rect0 = dock_overlay::overlay_rect(OverlayAnchor::Notify, (ox, oy), dpi0, &geo0, probe, w, h)
        .unwrap_or_else(|| dock_overlay::rect_at(ox as f32, oy as f32 + geo0.bar.top * s0, dpi0, w, h, probe));
    let (px, py, pw, ph) = (rect0.x, rect0.y, rect0.w, rect0.h);
    // 创建样式不绑定层级（四个弹层都在显示时由 `apply_overlay_z(cfg.dock.z)` 统一应用）；
    // 通知页保留 WS_EX_NOACTIVATE：点击不抢键盘焦点
    let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let title: Vec<u16> = "MiniCardLive · DockNotifyPanel"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            cls,
            windows::core::PCWSTR(title.as_ptr()),
            WS_POPUP,
            px,
            py,
            pw,
            ph,
            None,
            None,
            Some(hinst.into()),
            None,
        )?
    };
    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 { dpi_sys as u32 } else { d }
    } as f32;
    let w_px = pw.max(1) as u32;
    let h_px = ph.max(1) as u32;
    let radius = radius_of(CardKind::Notify, w, h);
    let mut gfx = Gfx::new_scaled_mode(
        hwnd,
        w_px,
        h_px,
        dpi,
        radius,
        ss_factor(),
        glass_backdrop_mode(cfg.settings.theme),
    )?;
    gfx.text_dx = 0.0;
    gfx.set_backdrop_sigma(blur);
    let now = Instant::now();
    let win = CardWin {
        hwnd,
        gfx: Some(gfx),
        kind: CardKind::Notify,
        w,
        h,
        state: State::Notify {
            motion: notify_card::Motion::new(),
            show_body: cfg.settings.notify_show_body,
            per_app: cfg.settings.notify_max_per_app.clamp(1, 3) as usize,
            clear_armed: None,
        },
        panel: true,
        panel_anim: None,
        panel_sigma: 0.0,
        panel_bd_last: (1.0, 1.0),
        panel_anchor: rect0.anchor,
        panel_bd_anchor: (0.0, 0.0),
        next_draw: now,
        refresh: Duration::from_millis(1000),
        timing: crate::display::detect(hwnd),
        // 面板也是卡窗口：`MC_FPS_LOG=1` 时同样采样它的动画帧间隔（量「200Hz 到底跑没跑到」用）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        fps: FpsProbe::enabled().then(FpsProbe::new),
        id: String::new(),
        cfg_idx: usize::MAX,
        dpi,
        cover_at: now,
        covered: false,
        draw_err: None,
    };
    // 面板默认隐藏：起雾动画从「清晰」起步，σ 归零
    if let Some(g) = win.gfx.as_ref() {
        g.set_backdrop_sigma(0.0);
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    PANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    minicard_shell::mlog!("通知面板已建（默认隐藏）：{}×{} @ ({px},{py})", pw, ph);
    Ok(win)
}

/// 打开面板：摆到 Dock 上方 → 显示（不抢焦点）→ 跟随 Dock 层级。
/// 显示后从「右下角锚点 0.80 倍 + 全透明」按两端零速度的弹簧形状长到 1.0（`PANEL_OPEN_S`），
/// 窗口几何全程不变；玻璃从「几乎不糊」按同一条弹簧连续起雾到目标 σ（见帧循环里的 k）。
fn panel_show(wins: &mut [CardWin], cfg: &Config) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else { return };
    // 面板盖在条上方，到达提醒改成淡出（不瞬消，否则两个浮层一起「跳」一下）
    if let Some(st) = TICKER.lock().unwrap().as_mut() {
        st.target = 0.0;
    }
    let now = Instant::now();
    // 初次摆放与逐帧跟随共用 dock_overlay：取 Dock 当前画面的槽中线/条顶（悬停展开已计入），
    // 整窗夹进工作区；目标槽缺失/被禁用（如铃铛关掉）就不该打开。
    let Some(rect) = overlay_rect_now(OverlayAnchor::Notify, cfg, win.w, win.h) else {
        return;
    };
    win.panel_anchor = rect.anchor;
    unsafe {
        let _ = SetWindowPos(
            win.hwnd,
            None,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    // 起点进度：隐藏 = 0（第一次弹出从零长）；已在收起中途 = 当前值（接着长大，不回跳）；
    // 已经开着 = 1（不重播动画，热载重摆位置时不闪）。
    let visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    // 从「隐藏」开始的一段新动画：把合成器背板 σ 归零，起雾从清晰起步（之后每帧由 k 推）
    if !visible {
        if let Some(g) = win.gfx.as_ref() {
            g.set_backdrop_sigma(0.0);
        }
        // 两层先锁步到弹入起点再 ShowWindow：否则合成器会先呈现一帧整窗
        // 大小的旧画面（固定框先闪一下，内容的第一帧还没跟上）。
        sync_panel_pop(win, panel_scale(0.0), PANEL_OPEN_ALPHA0);
    }
    // 起点透明度同理：隐藏 = `PANEL_OPEN_ALPHA0`（点下去就看得见，不是从全透明慢慢淡）、
    // 正在跑上一段 = 上一段此刻的值、静止开着 = 1
    let (cur, alpha_from) = if !visible {
        (0.0, PANEL_OPEN_ALPHA0)
    } else {
        match win.panel_anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        }
    };
    // 时间基从「现在」起：背板由合成器给，不再有切壁纸/糊底图的几十毫秒
    let anim_now = Instant::now();
    if cur < 0.999 {
        win.panel_anim = Some(PanelAnim {
            t0: anim_now,
            from: cur,
            to: 1.0,
            // 半途反转只差一点点时不再拖满 620ms（见 `panel_secs`）
            secs: panel_secs(cur, 1.0),
            alpha_from,
            anchored: false,
        });
    }
    win.next_draw = anim_now;
    // 遮挡缓存必须就地作废：面板隐藏时那一拍算出来的是 `covered=true`、`cover_at` 还压着
    // 最多 250ms，不清掉的话弹出动画的头几帧会被判「被盖住」直接跳过（见 `panel_pop_bypass`）。
    win.covered = false;
    win.cover_at = anim_now;
    // 取证：从这次开合动画的第一帧起逐帧读回（只设一次；配 `--exit-after` 收尾）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(dir) = std::env::var("MC_DOCK_NOTIFY_DUMP_SEQ") {
        if win.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
            let p = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&p).ok();
            if let Some(g) = win.gfx.as_mut() {
                g.dump_seq = Some(p);
                g.dump_seq_left.set(400);
            }
            minicard_shell::mlog!("通知面板：逐帧读回已开启");
        }
    }
    unsafe {
        let _ = ShowWindow(win.hwnd, SW_SHOWNOACTIVATE);
    }
    apply_overlay_z(win.hwnd, cfg.dock.z);
    PANEL_OPEN.store(true, Ordering::Relaxed);
    *PANEL_LEAVE.lock().unwrap() = None;
    minicard_shell::mlog!("通知面板：打开 @({},{}) {}×{} 层级 {:?}", rect.x, rect.y, rect.w, rect.h, cfg.dock.z);
}

/// 收起面板：`PANEL_OPEN` 立即置 false（外部点击/热键/自动收起的语义不变），
/// 窗口再跑 `PANEL_CLOSE_S`（260ms）缩小淡出，进度归零才 `SW_HIDE` —— 收起后桌面同样不留东西。
fn panel_hide(wins: &mut [CardWin]) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else { return };
    let now = Instant::now();
    let visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    let (cur, alpha_from) = if !visible {
        (0.0, 0.0)
    } else {
        match win.panel_anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        }
    };
    if !visible || cur <= 0.001 {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
        win.panel_anim = None;
    } else {
        win.panel_anim = Some(PanelAnim {
            t0: now,
            from: cur,
            to: 0.0,
            secs: panel_secs(cur, 0.0),
            alpha_from,
            anchored: false,
        });
        win.next_draw = now;
    }
    PANEL_OPEN.store(false, Ordering::Relaxed);
    *PANEL_LEAVE.lock().unwrap() = None;
    minicard_shell::mlog!("通知面板：收起");
}

/// 进入沉浸让位时立即收掉通知面板（含正在进行收起动画的窗口），不留在全屏游戏上。
fn panel_dismiss_now(wins: &mut [CardWin]) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else { return };
    let was_visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    let was = PANEL_OPEN.swap(false, Ordering::Relaxed) || win.panel_anim.is_some() || was_visible;
    *PANEL_LEAVE.lock().unwrap() = None;
    win.panel_anim = None;
    if was_visible {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
    }
    if was {
        win.next_draw = Instant::now();
        minicard_shell::mlog!("通知面板：沉浸让位立即收起");
    }
}

/// 面板开合动画每帧推进一步：没跑完就要求这一轮重绘（显示帧节拍），
/// 收起跑完才真正 `SW_HIDE`（在此之前窗口一直在，只是内容缩没了）。
/// 面板开合动画每帧推进一步：没跑完就要求这一轮重绘（显示帧节拍），
/// 收起跑完才真正 `SW_HIDE`（在此之前窗口一直在，只是内容缩没了）。
fn panel_anim_step(win: &mut CardWin, now: Instant, z: minicard_core::config::ZOrder) {
    let Some(a) = win.panel_anim.as_mut() else { return };
    // 第一拍把时间基对到「当下 − 一帧」：`panel_show` 里 ShowWindow / 置顶层 / 重切玻璃
    // 都可能再压几十毫秒，t0 从那一刻起算的话观众看到的动画会短一截（下一拍再画时
    // 进度已经跑掉一截，就是「直接出来」）。
    // 减掉一帧（`PANEL_PREROLL_S`）是为了让**这一帧画出来就不是全透明**：
    // 若严格 t0 = now，第一帧 u 恒为 0 → alpha 0 → 观众先看到一帧空白。
    if !a.anchored {
        a.t0 = now
            .checked_sub(Duration::from_secs_f32(PANEL_PREROLL_S))
            .unwrap_or(now);
        a.anchored = true;
    }
    let p = panel_anim_progress(a, now);
    let opening = a.to >= 0.5;
    let done = if opening { p >= 0.999 } else { p <= 0.001 };
    if !done {
        win.next_draw = now;
        return;
    }
    win.panel_anim = None;
    if !opening {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
    }
    // 每次开、合到位后都按当前 cfg.dock.z 再应用一次层级（热载改了档位也不残留旧层级）
    apply_overlay_z(win.hwnd, z);
    win.next_draw = now;
    minicard_shell::mlog!(
        "通知面板：{}完成（层级 {:?}）",
        if opening { "展开" } else { "收起" },
        z
    );
}

fn panel_toggle(wins: &mut [CardWin], cfg: &Config) {
    if PANEL_OPEN.load(Ordering::Relaxed) {
        panel_hide(wins);
    } else {
        panel_show(wins, cfg);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 音频面板（E3）：独立窗口，不复用通知面板（专用 360×460、靠离开收起、没有滑条/列表）。
// 它是**可激活的前台临时弹层**：打开时记录原前台窗口，Esc/失焦关闭并归还焦点；
// 与通知面板互斥（开一个收另一个，互斥点在 DockClick 分支与 AudioPanel::show 里）。
// 布局/绘制/命中在 `minicard_cards::audiopanel`，这里只管窗口与命令。
// ─────────────────────────────────────────────────────────────────────────────

/// 系统状态采样句柄（绘制进程内单例；worker 在 core::sysstatus）。
static SYS: Mutex<Option<minicard_core::sysstatus::SysHandle>> = Mutex::new(None);
/// 音频面板窗口（常驻、默认隐藏；与通知面板同一套「先建好再开合」）
static APANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static APANEL_OPEN: AtomicBool = AtomicBool::new(false);
/// 滑条拖动中（捕获中）：wndproc 据此决定要不要把 MOVE 转发成事件
static APANEL_CAPTURED: AtomicBool = AtomicBool::new(false);

fn sys_init() {
    let mut g = SYS.lock().unwrap();
    if g.is_none() {
        *g = Some(minicard_core::sysstatus::SysHandle::start());
    }
}

fn sys_snapshot() -> Option<minicard_core::sysstatus::SysSnapshot> {
    SYS.lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.snapshot()))
}

fn sys_power() -> minicard_core::sysstatus::PowerState {
    sys_snapshot()
        .map(|s| s.power)
        .unwrap_or_default()
}

fn sys_with<T>(f: impl FnOnce(&minicard_core::sysstatus::SysHandle) -> T) -> Option<T> {
    let g = SYS.lock().ok()?;
    g.as_ref().map(f)
}

/// 面板窗出生即在最终 rect（同通知面板建法）：先在 (0,0) 建窗再搬动/改尺寸，
/// 背板取样区域会错位、顶角留黑块（2026-12-16 实测：12×12 黑角）；整窗新建无此问题。
/// 创建失败返回 Err，调用方保留旧窗。
#[allow(clippy::too_many_arguments)]
fn ap_create(
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    cfg: &Config,
    blur: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi_sys: f32,
) -> Result<(HWND, Gfx, f32)> {
    use minicard_cards::audiopanel as ap;
    // 可激活：不能带 WS_EX_NOACTIVATE（那是通知面板不抢焦点的路子，这里要接管焦点）。
    // NOREDIRECTIONBITMAP 与通知/卡片同一套 WUC 直呈口径：带重定向表面时 DWM 会先呈现
    // 整窗旧画面，合成器对两层 sprite 的缩放/淡入既慢一拍又可能被盖住。
    // 创建时不绑定层级：与另外三个弹层一样，显示时统一按 `cfg.dock.z`（apply_overlay_z）。
    // Top → 置顶；Desktop → 插回桌面锚点上方、普通窗口之下（焦点仍由激活流程接管）。
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
    let title: Vec<u16> = "MiniCardLive · DockAudioPanel"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            cls,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w.max(1),
            h.max(1),
            None,
            None,
            Some(hinst.into()),
            None,
        )?
    };
    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 { dpi_sys as u32 } else { d }
    } as f32;
    let s = dpi / 96.0;
    let mut gfx = Gfx::new_scaled_mode(
        hwnd,
        (w as f32 * 1.0).round() as u32,
        (h as f32 * 1.0).round() as u32,
        dpi,
        ap::RADIUS,
        ss_factor(),
        glass_backdrop_mode(cfg.settings.theme),
    )?;
    let _ = s;
    gfx.text_dx = 0.0;
    gfx.set_backdrop_sigma(blur);
    Ok((hwnd, gfx, dpi))
}

/// 把临时弹层可靠地提到前台并接住键盘焦点。
///
/// 仅 `SetForegroundWindow` 在 Windows 前台锁下可能静默失败（调用进程刚被别的应用抢过
/// 焦点时）：窗口虽显示出来，Esc 仍发给身后的应用，失焦收起也收不到。
/// 先走正常激活；被前台锁拒绝时补一次真实的 Alt 轻敲——系统把这次输入记到本进程后，
/// 再 SetForegroundWindow 就能走正常的激活/焦点消息链。不用 AttachThreadInput：
/// 那会改变线程输入队列的归属，解绑后本窗收不到后续 WM_KILLFOCUS。
fn activate_audio_panel(hwnd: HWND) {
    unsafe {
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            let vk = VK_MENU.0 as u8;
            keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
            let _ = SetForegroundWindow(hwnd);
        }
        if GetForegroundWindow() == hwnd {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

struct AudioPanel {
    hwnd: HWND,
    gfx: Option<Gfx>,
    /// 建窗参数（show/relayout 时按最终 rect 整窗新建，见 ap_create 的注释）
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    dpi: f32,
    /// 当前窗高（逻辑 px；宽恒 audiopanel::PANEL_W）
    h: f32,
    /// 当前窗左上（物理 px）
    x_px: i32,
    y_px: i32,
    open: bool,
    prev_fg: isize,
    /// 当前显示滚动量（动画值）与目标（滚轮/翻页改目标，tick 逐帧趋近——连贯动画）
    scroll: f32,
    scroll_target: f32,
    /// 滚动条拖拽中：(按下时 y, 按下时目标滚动量)
    sb_drag: Option<(f32, f32)>,
    last_tick: Instant,
    hover: minicard_cards::audiopanel::Hover,
    dragging: bool,
    drag_value: f32,
    last_send: Instant,
    /// 最近一次实际发给 worker 的音量（节流期可落后于 `drag_value`）
    last_sent_volume: f32,
    /// 那次发送时已看到的快照序号：只有更新的快照才拿来确认落定
    last_send_seq: u64,
    /// 松手后待回读确认的乐观音量（None = 直接按快照画）
    pending_volume: Option<f32>,
    /// 静音钮乐观态：(目标态, 发起时快照序号, 发起时刻)
    pending_mute: Option<(bool, u64, Instant)>,
    last_sigma: f32,
    /// 开合动画中收到的布局变高（设备列表刚到）推迟到动画结束再整窗重排，
    /// 避免动画中途重建合成根导致缩放重置/闪整窗。
    relayout_deferred: bool,
    /// 等确认的切换：(is_input, 行下标, 目标 id, 发起时刻)
    pending: Option<(bool, usize, String, Instant)>,
    last_seq: u64,
    layout: minicard_cards::audiopanel::Layout,
    snap: Option<minicard_core::sysstatus::SysSnapshot>,
    devices_refresh_sent: bool,
    /// 开合动画（与通知面板同一套 `PanelAnim`：打开 440ms 从按钮长大、收起 260ms
    /// 缩小淡出，窗口几何不动、合成器两层锁步，见 `sync_ap_pop`）
    anim: Option<PanelAnim>,
    /// 上一次写给合成器的 (缩放, 透明度)；整窗重建后回 (1, 1)（新窗恒等变换）
    pop_last: (f32, f32),
    /// 弹入锚点（窗内逻辑 DIP）：x = 音频格中心在面板内的投影、y = 面板底边——
    /// 面板从 Dock 音频钮「长」出来，与通知面板锚铃铛中线同一手法
    anchor: (f32, f32),
    /// 玻璃起雾系数（`panel_fog_k` 上次实际写入的档位；静止恒为 1）
    fog_k: f32,
    /// 有一帧必须画（整窗重建后新表面空白、刚 show）：tick 见到就画并清除，
    /// 不等快照序号变化（序号没变时旧逻辑要等设备刷新回执才画得出第一帧）
    paint_pending: bool,
    /// 面板所在显示器的刷新率（滚动趋近/开合动画按显示帧唤醒主循环用）
    timing: DisplayTiming,
    /// 当前在屏幕上的统一锚点投放（Dock 实时槽位；改高度时用它保持底边不动）
    place: Option<OverlayPlace>,
    /// 是否已经按最终矩形建过窗：首次 show 走 rebuild；之后显示/改高只原地 SetWindowPos + Gfx::resize
    built: bool,
    /// 当前窗口物理尺寸（与 Gfx 同步，用来判断原地 resize 是否真需要）
    w_px: i32,
    h_px: i32,
}

impl AudioPanel {
    fn spawn(
        cls: PCWSTR,
        hinst: windows::Win32::Foundation::HMODULE,
        cfg: &Config,
        blur: f32,
        dpi_sys: f32,
    ) -> Result<Self> {
        use minicard_cards::audiopanel as ap;
        let lay0 = ap::Layout::compute(&minicard_core::sysstatus::AudioState::default(), 0.0);
        let s0 = dpi_sys / 96.0;
        let pw = (ap::PANEL_W * s0).round() as i32;
        let ph = (lay0.h * s0).round() as i32;
        // 初始窗只是占位（首次 show 会按最终 rect 整窗新建，见 ap_create 注释）
        let (hwnd, gfx, dpi) = ap_create(cls, hinst, cfg, blur, 0, 0, pw, ph, dpi_sys)?;
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        let h0 = lay0.h;
        Ok(Self {
            hwnd,
            gfx: Some(gfx),
            cls,
            hinst,
            dpi,
            h: lay0.h,
            x_px: 0,
            y_px: 0,
            open: false,
            prev_fg: 0,
            scroll: 0.0,
            scroll_target: 0.0,
            sb_drag: None,
            last_tick: Instant::now(),
            hover: ap::Hover::None,
            dragging: false,
            drag_value: 0.0,
            last_send: Instant::now(),
            last_sent_volume: 0.0,
            last_send_seq: 0,
            pending_volume: None,
            pending_mute: None,
            last_sigma: blur,
            relayout_deferred: false,
            pending: None,
            last_seq: 0,
            layout: lay0,
            snap: None,
            devices_refresh_sent: false,
            anim: None,
            pop_last: (1.0, 1.0),
            anchor: (ap::PANEL_W - 6.0, h0),
            fog_k: 1.0,
            paint_pending: false,
            timing: crate::display::detect(hwnd),
            place: None,
            built: false,
            w_px: pw,
            h_px: ph,
        })
    }

    fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    /// 整窗新建到指定 rect（旧窗销毁在后）：新窗出生即最终位置/尺寸，避开
    /// 「先建后搬」造成的背板顶角黑块。新窗建失败 → 保留旧窗不动。
    fn rebuild(&mut self, x: i32, y: i32, w_px: i32, h_px: i32, cfg: &Config, blur: f32) -> bool {
        let Ok((hwnd, gfx, dpi)) = ap_create(self.cls, self.hinst, cfg, blur, x, y, w_px, h_px, self.dpi) else {
            minicard_shell::mlog!("音频面板：重建窗口失败，保留旧窗");
            return false;
        };
        if let Some(old) = &self.gfx {
            old.detach();
        }
        self.gfx = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = x;
        self.y_px = y;
        self.w_px = w_px;
        self.h_px = h_px;
        self.built = true;
        self.last_sigma = blur;
        // 新窗是恒等变换 + 配置 σ（ap_create 里设的）：动画缓存回静止档，
        // 动画中途被重建时下一 tick 的 anim_step 会把当前帧重新同步上去
        self.fog_k = 1.0;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.timing = crate::display::detect(self.hwnd);
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.relayout_deferred = false;
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        true
    }

    /// 已建好的窗口原地搬到新矩形（同一 DPI）：SetWindowPos 改外框 → `Gfx::resize` 原地换
    /// 交换链缓冲 / D2D 目标 / 合成 surface 与圆角裁剪。不销毁 HWND、不重置开合变换与输入态。
    fn apply_geometry(&mut self, rect: OverlayRect, logical_h: f32, source: &str) {
        let _ = source;
        let size_changed = rect.w != self.w_px || rect.h != self.h_px;
        let moved = rect.x != self.x_px || rect.y != self.y_px;
        if moved || size_changed {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if size_changed {
            if let Some(g) = self.gfx.as_mut() {
                if let Err(e) = g.resize(rect.w.max(1) as u32, rect.h.max(1) as u32, self.dpi) {
                    minicard_shell::mlog!("音频面板 Gfx::resize({}×{}) 失败: {e:?}", rect.w, rect.h);
                }
            }
        }
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.h = logical_h;
        self.anchor = rect.anchor;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: audio {source} hwnd={:?} rect=({},{},{}×{}) h={logical_h:.2} size_changed={size_changed}",
                self.hwnd.0, rect.x, rect.y, rect.w, rect.h
            );
        }
    }

    /// Dock 实时跟随（主循环每拍调）：开着或仍在收起动画中都按统一锚点移动；
    /// 只 `SWP_NOSIZE` 搬窗并同步弹入锚点，不重画内容、不动焦点。锚点消失 → 正常收起。
    fn follow(&mut self, place: Option<OverlayPlace>) {
        if !self.open && self.anim.is_none() {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        self.place = Some(place);
        let rect = place.rect(minicard_cards::audiopanel::PANEL_W, self.h);
        let mut moved = false;
        if rect.x != self.x_px || rect.y != self.y_px {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.x,
                    rect.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.x_px = rect.x;
            self.y_px = rect.y;
            moved = true;
        }
        self.anchor = rect.anchor;
        let _ = moved;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if moved && overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: audio follow hwnd={:?} -> ({},{}) anchor=({:.2},{:.2})",
                self.hwnd.0, rect.x, rect.y, self.anchor.0, self.anchor.1
            );
        }
    }

    /// 显示器增删 / DPI 变化：只有像素密度真的变了才整窗重建一次 Gfx（落新 DPI 的最终矩形、
    /// 保留进度/滚动/拖动状态、不重播打开动画）；同 DPI 换屏只需搬位置。
    fn on_display_changed(&mut self, place: Option<OverlayPlace>, cfg: &Config, blur: f32) {
        let active = self.open || self.anim.is_some();
        if !active {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        let now = Instant::now();
        let lay = match self.snap.as_ref() {
            Some(s) => minicard_cards::audiopanel::Layout::compute(&s.audio, self.scroll),
            None => minicard_cards::audiopanel::Layout::compute(
                &minicard_core::sysstatus::AudioState::default(),
                self.scroll,
            ),
        };
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, lay.scroll_max);
        self.layout = lay;
        let new_h = self.layout.h;
        self.h = new_h;
        self.relayout_deferred = false;
        if (place.dpi - self.dpi).abs() <= 0.01 && self.built {
            // 同 DPI：沿用同一 HWND/Gfx，只把外框原地调到新投放矩形（底边固定）
            self.place = Some(place);
            let rect = place.rect(minicard_cards::audiopanel::PANEL_W, new_h);
            self.apply_geometry(rect, new_h, "display");
            return;
        }
        let rect = place.rect(minicard_cards::audiopanel::PANEL_W, new_h);
        self.recreate_for_dpi(rect, place, cfg, blur, now);
    }

    /// DPI 变化时的一次性重建：新窗出生在新 DPI 的最终矩形；保留 `open`/`anim`/滚动/拖动等逻辑态。
    fn recreate_for_dpi(&mut self, rect: OverlayRect, place: OverlayPlace, cfg: &Config, blur: f32, now: Instant) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was_fg = unsafe { GetForegroundWindow() == self.hwnd };
        let (old_anim, old_anchor) = (self.anim.clone(), self.anchor);
        let Ok((hwnd, gfx, dpi)) = ap_create(
            self.cls, self.hinst, cfg, blur, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("音频面板：DPI 变化重建失败，保留旧窗");
            return;
        };
        if let Some(old) = &self.gfx {
            old.detach();
        }
        self.gfx = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.place = Some(place);
        self.built = true;
        self.anchor = rect.anchor;
        self.timing = crate::display::detect(self.hwnd);
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.relayout_deferred = false;
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        // 新 Gfx 是恒等变换 + 配置 σ；若开合动画还在跑，把当前帧的变换/雾度重新写上去
        // （不重播：anim 的 t0/from/to 原样沿用，锚点换到新矩形的投影）。
        self.anim = old_anim;
        let _ = old_anchor;
        if let Some(a) = self.anim.as_ref() {
            let opening = a.to >= 0.5;
            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
            let fog = panel_fog_k(if opening { u } else { 1.0 - u });
            let (scale, alpha) = panel_pop_at(a, now);
            if let Some(g) = self.gfx.as_ref() {
                g.set_backdrop_sigma(blur * fog);
            }
            self.last_sigma = blur * fog;
            self.fog_k = fog;
            self.pop_last = (1.0, 1.0);
            self.sync_ap_pop(scale, alpha);
        } else {
            self.last_sigma = blur;
            self.fog_k = 1.0;
        }
        minicard_shell::mlog!(
            "音频面板：DPI/换屏重建 hwnd={:?} → {:?} rect=({},{},{}×{}) dpi={} 保留状态 open={} pin={}",
            old_anchor, self.hwnd.0, rect.x, rect.y, rect.w, rect.h, self.dpi, self.open, self.prev_fg
        );
        if was_visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            if was_fg {
                activate_panel_on_layer(self.hwnd, cfg.dock.z);
            } else {
                apply_overlay_z(self.hwnd, cfg.dock.z);
            }
        }
    }

    /// 按当前快照重算布局；高度变了就**原地**改窗高并 `Gfx::resize`（底边钉在条顶上方，不重建窗）。
    fn relayout(&mut self, snap: &minicard_core::sysstatus::SysSnapshot, _blur: f32, _cfg: &Config) {
        use minicard_cards::audiopanel as ap;
        let want_h = ap::Layout::compute(&snap.audio, self.scroll).h;
        // 开合动画中不做原地 resize（打断合成变换）：先记下，动画落定后按最终高度补做
        // （tick 里补做）。
        if self.open && self.anim.is_some() && (want_h - self.h).abs() >= 0.5 {
            self.relayout_deferred = true;
            return;
        }
        let lay = ap::Layout::compute(&snap.audio, self.scroll);
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, lay.scroll_max);
        let new_h = lay.h;
        self.layout = lay;
        self.relayout_deferred = false;
        if !self.open || (new_h - self.h).abs() < 0.5 {
            self.h = new_h;
            return;
        }
        let Some(place) = self.place else {
            self.h = new_h;
            return;
        };
        let rect = place.rect(ap::PANEL_W, new_h);
        if self.built && (self.dpi - place.dpi).abs() <= 0.01 {
            self.apply_geometry(rect, new_h, "relayout");
        } else {
            self.h = new_h;
        }
    }

    /// 打开：按统一锚点投放（当前 Dock 帧的音频槽中线/条顶 + 工作区夹紧）→ 显示并抢焦点。
    /// 首次显示整窗新建在最终 rect；之后复用同一 HWND/Gfx 原地摆放+resize，不闪。
    /// 与通知面板同一套开合动画：显示前把锁步变换落到起位（0.80 倍 + 0.18 透明度，
    /// 锚在音频钮中线上），随后 440ms 弹簧长到整窗、玻璃同步起雾。
    fn show(&mut self, place: OverlayPlace, cfg: &Config, blur: f32) {
        use minicard_cards::audiopanel as ap;
        sys_init();
        // 端点列表只在面板打开时重建。首次打开时先发刷新并等它落进快照
        // （通常几毫秒，最多 150ms），让窗口一出生就是带完整设备列表的最终高度：
        // 否则首帧只有标题+滑条，列表晚到会在 440ms 开场动画中途触发整窗重建，动画直接断掉。
        let _ = sys_with(|h| h.refresh_devices());
        let wait_until = Instant::now() + Duration::from_millis(150);
        let snap = loop {
            let snap = sys_snapshot().unwrap_or_default();
            if snap.audio.endpoints_loaded || Instant::now() >= wait_until {
                break snap;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        self.snap = Some(snap.clone());
        self.last_seq = snap.seq;
        let lay = ap::Layout::compute(&snap.audio, self.scroll);
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll;
        self.sb_drag = None;
        let shown_h = lay.h;
        self.layout = lay;
        // 统一锚点几何：中线对齐音频槽、底边贴条顶、整窗夹进工作区；弹入锚点 x 投影回槽中心
        let rect = place.rect(ap::PANEL_W, shown_h);
        self.place = Some(place);
        self.h = shown_h;
        self.anchor = rect.anchor;
        // 起点进度/透明度（必须在可能的整窗重建前读，重建换窗会丢动画态）：隐藏 = 0/0.18
        //（点下去就看得见）；收起途中 = 当前值接着长（不回跳）；已经开着 = 1/1（不重播）
        let now = Instant::now();
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (cur, alpha_from) = if !was_visible {
            (0.0, PANEL_OPEN_ALPHA0)
        } else {
            match self.anim.as_ref() {
                Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
                None => (1.0, 1.0),
            }
        };
        // 打开前的焦点窗口（收起时归还）：当前前台就是面板自己时别覆盖（重复 show 会把
        // prev_fg 记成面板自己，收起时把焦点还给已隐藏的窗 = 焦点丢失）
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        // 焦点若还在任一弹层自己身上（刚收起/切页的过渡拍），不要把「上一个前台」记成弹层
        if fg != APANEL_HWND.load(Ordering::Relaxed) && fg != AUX_HWND.load(Ordering::Relaxed) {
            self.prev_fg = fg;
        }
        // 仅首次显示（或 DPI 变了）整窗新建在最终 rect；之后复用同一 HWND/Gfx 原地摆放/resize。
        let need_rebuild = !self.built || (self.dpi - place.dpi).abs() > 0.01;
        if need_rebuild {
            if !self.rebuild(rect.x, rect.y, rect.w, rect.h, cfg, blur) {
                return;
            }
            self.place = Some(place);
            self.anchor = rect.anchor;
            self.pop_last = (1.0, 1.0);
        } else {
            // 原地复用：保留合成变换缓存（收起途中反向长大时从当前透明度/缩放接上）
            self.apply_geometry(rect, shown_h, "show");
        }
        // 开合动画：锁步变换先落到起位再 ShowWindow（否则合成器先呈现一帧整窗旧画面）；
        // 新开时玻璃 σ 归零起雾从清晰起步，收起途中反向长大则接住当前雾度不跳变
        if cur < 0.999 {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 1.0,
                secs: panel_secs(cur, 1.0),
                alpha_from,
                anchored: false,
            });
            self.sync_ap_pop(panel_scale(cur), alpha_from);
            if !was_visible {
                if let Some(g) = self.gfx.as_ref() {
                    g.set_backdrop_sigma(0.0);
                }
                self.last_sigma = 0.0;
                self.fog_k = 0.0;
            }
        } else {
            self.anim = None;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
        }
        // 显示/激活后统一按 cfg.dock.z 定位层级：Top=置顶；Desktop=激活后再用 SWP_NOACTIVATE
        // 放回桌面锚点上方、普通窗口之下，并确认键盘焦点仍在面板上。
        activate_panel_on_layer(self.hwnd, cfg.dock.z);
        self.open = true;
        self.dragging = false;
        self.pending = None;
        self.relayout_deferred = false;
        self.pending_volume = None;
        self.pending_mute = None;
        // 本轮刷新已经发过；worker 回执晚到也由 relayout 的动画期延后保护。
        self.devices_refresh_sent = true;
        self.paint_pending = true;
        APANEL_OPEN.store(true, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        // 验收取证（仅设了环境变量时）：从打开起逐帧读回 BGRA 序列
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Ok(dir) = std::env::var("MC_AUDIO_DUMP_SEQ") {
            if self.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
                let p = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&p).ok();
                let n = std::env::var("MC_AUDIO_DUMP_SEQ_N")
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(260);
                if let Some(g) = self.gfx.as_mut() {
                    g.dump_seq = Some(p);
                    g.dump_seq_idx.set(0);
                    g.dump_seq_left.set(n);
                }
                minicard_shell::mlog!("音频面板：逐帧读回已开启（{n} 帧）");
            }
        }
        minicard_shell::mlog!(
            "音频面板：打开 hwnd={:?} rect=({},{},{}×{}) dpi={} 重建={} 层级={:?}",
            self.hwnd.0, rect.x, rect.y, rect.w, rect.h, self.dpi, need_rebuild, cfg.dock.z
        );
    }

    /// 收起：先把焦点还给打开前的窗口（已不存在就只藏窗），窗口再跑一遍缩小淡出
    /// （与通知面板同一条收起曲线，260ms 后才真正 SW_HIDE）。`open` 立即置 false：
    /// 期间再点音频格 = 从当前进度反向长大（`show` 接住，不跳变）；重复收起
    ///（失焦/点外紧跟着到）在动画跑完前直接 no-op，不会接着又弹出来。
    fn hide(&mut self) {
        self.close(true);
    }

    /// 失焦收起：焦点已经被用户点到别的窗口了，不再把它抢回旧窗口。
    fn hide_on_focus_lost(&mut self) {
        self.close(false);
    }

    /// 沉浸让位：无论正在打开还是在关闭动画中，都立即藏窗（不把淡出残影留在全屏应用上）。
    fn dismiss_now(&mut self) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was = self.open || self.anim.is_some() || was_visible;
        if self.open {
            self.close(false);
        }
        self.open = false;
        self.anim = None;
        APANEL_OPEN.store(false, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        if was_visible || was {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was {
            self.paint_pending = false;
            minicard_shell::mlog!("音频面板：沉浸让位立即收起");
        }
    }

    fn close(&mut self, restore_focus: bool) {
        if !self.open {
            return;
        }
        let now = Instant::now();
        let (cur, alpha_from) = match self.anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        };
        self.open = false;
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.relayout_deferred = false;
        APANEL_OPEN.store(false, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        if restore_focus {
            unsafe {
                if self.prev_fg != 0 {
                    let prev = HWND(self.prev_fg as *mut _);
                    let alive = IsWindow(Some(prev)).as_bool();
                    if alive && prev != self.hwnd {
                        let _ = SetForegroundWindow(prev);
                    }
                }
            }
        }
        if cur <= 0.001 {
            self.anim = None;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        } else {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 0.0,
                secs: panel_secs(cur, 0.0),
                alpha_from,
                anchored: false,
            });
            self.last_tick = now;
        }
        minicard_shell::mlog!("音频面板：收起");
    }

    fn send_volume(&mut self, v: f32, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_send) < Duration::from_millis(30) {
            return;
        }
        let v = v.clamp(0.0, 1.0);
        self.last_send = now;
        self.last_sent_volume = v;
        // `last_seq` 是本拍已消化的快照序号：只有比它新的回读才算这次写入的确认。
        self.last_send_seq = self.last_seq;
        self.pending_volume = Some(v);
        let _ = sys_with(|h| h.set_volume(v));
    }

    fn ui_state(&self) -> minicard_cards::audiopanel::Ui {
        use minicard_cards::audiopanel as ap;
        ap::Ui {
            hover: self.hover,
            dragging: self.dragging,
            drag_value: self.drag_value,
            pending_volume: if self.dragging { None } else { self.pending_volume },
            muted_override: self.pending_mute.map(|(m, _, _)| m),
            pending: self.pending.as_ref().map(|(is_input, idx, _, _)| (*is_input, *idx)),
            error: self.snap.as_ref().and_then(|s| s.last_error.clone()),
        }
    }

    fn paint(&self, te: &TextEngine, pal: &Palette) {
        let Some(g) = &self.gfx else { return };
        let Some(snap) = &self.snap else { return };
        let _ = minicard_cards::audiopanel::paint(g, te, pal, &snap.audio, &self.layout, &self.ui_state());
    }

    /// 把弹入变换锁步写进合成器（背板+内容同 Scale/Opacity、同一提交生效；
    /// 与通知面板的 `sync_panel_pop` 同一口径，宿主换成 AudioPanel、锚点换到音频钮）。
    /// 终态 (1, 1) 精确复位恒等变换（残余缩放会让合成器持续重采样、文字发虚）。
    fn sync_ap_pop(&mut self, scale: f32, alpha: f32) {
        let target = panel_pop_target(scale, alpha);
        if !panel_pop_should_apply(self.pop_last, target) {
            return;
        }
        let Some(g) = self.gfx.as_ref() else { return };
        if target == (1.0, 1.0) {
            g.reset_pop_transform();
        } else {
            g.set_pop_transform(self.anchor, target.0, target.1);
        }
        self.pop_last = target;
    }

    /// 开合动画推进一步（通知面板 `panel_anim_step` 的同源版）：首拍把时间基预跑一帧
    ///（第一帧就不是全透明）、同步合成器变换与玻璃起雾；收起跑完才真正 SW_HIDE 并复位。
    fn anim_step(&mut self, now: Instant, blur: f32, z: minicard_core::config::ZOrder) {
        // 先把这一拍要用的量在借用 anim 的块里算完，再动 self 其他字段（避借用打架）
        let stepped = {
            let Some(a) = self.anim.as_mut() else { return };
            if !a.anchored {
                a.t0 = now
                    .checked_sub(Duration::from_secs_f32(PANEL_PREROLL_S))
                    .unwrap_or(now);
                a.anchored = true;
            }
            let opening = a.to >= 0.5;
            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
            let p = panel_anim_progress(a, now);
            // 玻璃起雾：开 = 时间正走（清晰→磨砂），收 = 反走（磨砂→清晰），与通知面板同曲线
            let fog = panel_fog_k(if opening { u } else { 1.0 - u });
            let done = if opening { p >= 0.999 } else { p <= 0.001 };
            (opening, done, fog, panel_pop_at(a, now))
        };
        let (opening, done, fog, (scale, alpha)) = stepped;
        if (self.fog_k - fog).abs() > 0.002 {
            if let Some(g) = self.gfx.as_ref() {
                g.set_backdrop_sigma(blur * fog);
            }
            self.fog_k = fog;
            self.last_sigma = blur * fog;
        }
        self.sync_ap_pop(scale, alpha);
        if !done {
            return;
        }
        self.anim = None;
        if opening {
            // 展开到位：σ 精确回配置值。到点判定是 p≥0.999，可能比 440ms 早一帧；
            // 上面这一拍算出的 fog 还差最后一点（200Hz 到点时 fog≈0.9915），
            // 不能只把缓存写成 1.0 就当作已经写入合成器。
            if (self.last_sigma - blur).abs() > 0.0 {
                if let Some(g) = self.gfx.as_ref() {
                    g.set_backdrop_sigma(blur);
                }
                self.last_sigma = blur;
            }
        } else {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.fog_k = 1.0;
        // 开、收到点都必须无条件把合成器变换精确归一回恒等（Scale=1/CenterPoint=0/Opacity=1）。
        //
        // 到点判定是 p≥0.999：200Hz 实测机到点那一拍 p≈0.99925、scale≈0.99985，
        // `panel_pop_target` 的 1e-6 吸附接不住；而最后一拍与上一拍差 <0.002 又被
        // `panel_pop_should_apply` 的中间帧容差跳过——不复位的话 `pop_last` 会停在
        // 约 0.9985×，合成器此后一直对 1× 栅格的交换链（文字）做双线性重采样，
        // 小字号发虚，和通知面板修订六补上的「残余 Scale」是同一个病。
        // `sync_ap_pop(1,1)` 在缓存已是精确恒等时是空操作，可以每段到点都调。
        self.sync_ap_pop(1.0, 1.0);
        // 每次显示/收起完成后都按当前 cfg.dock.z 再应用一次层级（桌面层下收起动画结束隐藏后
        // 重插到桌面锚点上方不残留任何置顶属性；置顶档则保持置顶）
        apply_overlay_z(self.hwnd, z);
        minicard_shell::mlog!(
            "音频面板：{}完成（层级 {:?}）",
            if opening { "展开" } else { "收起" },
            z
        );
    }

    /// 这几拍主循环还得按显示帧尽快醒来吗：开合动画中、或列表滚动还在趋近目标。
    /// 静置零唤醒（tick 内按脏判绘）；以前这里没有登记，循环末尾只搭 50ms 兜底
    /// 节拍，滚动动画每秒只走 ~20 帧——用户实报「滚动帧数很低」就是这个。
    fn wants_frame(&self) -> bool {
        self.anim.is_some()
            || (self.open && (self.scroll - self.scroll_target).abs() > 0.05)
    }

    fn frame_step(&self) -> Duration {
        self.timing.frame_step()
    }

    /// 每循环一拍调用（面板开着时）：快照变了/hover 变了才重绘（静置零绘制）。
    /// 收起动画期间 `open` 已是 false 但窗还可见，照样推进动画；刚 show/重建后
    /// 有一帧必须要画（`paint_pending`），不等快照序号变化。
    /// 返回 true = 这一拍画了（调用方据此别让 Dock 长睡，面板跟手优先）。
    fn tick(&mut self, te: &TextEngine, pal: &Palette, blur: f32, cfg: &Config) -> bool {
        use minicard_cards::audiopanel as ap;
        if !self.open && self.anim.is_none() {
            self.last_tick = Instant::now();
            return false;
        }
        let now = Instant::now();
        let mut dirty = false;
        let dt = self.last_tick.elapsed().as_secs_f32();
        self.last_tick = now;
        if self.open {
            // 拖动期间被 30ms 节流吞掉的中间值：指针停住也要补发最后一次，系统音量才会跟上手柄。
            if self.dragging
                && (self.last_sent_volume - self.drag_value).abs() > 0.001
                && now.duration_since(self.last_send) >= Duration::from_millis(30)
            {
                self.send_volume(self.drag_value, false);
            }
            let snap = sys_snapshot().unwrap_or_default();
            if snap.seq != self.last_seq {
                self.last_seq = snap.seq;
                self.snap = Some(snap.clone());
                self.relayout(&snap, blur, cfg);
                dirty = true;
            }
            // 乐观值的收口：只有「发送之后到的更新快照」且已经等于目标（或明确报错/超时）
            // 才撤掉覆盖；旧快照恰好等于目标不能当作确认，否则会先闪回旧值再跳到新值。
            if let Some(pending) = self.pending_volume {
                let fresh = self.last_seq > self.last_send_seq;
                let snap_ref = self.snap.as_ref();
                if !self.dragging {
                    let confirmed = fresh
                        && snap_ref
                            .and_then(|s| s.audio.volume)
                            .is_some_and(|a| (a - pending).abs() <= 0.02);
                    let failed = fresh && snap_ref.is_some_and(|s| s.last_error.is_some());
                    if confirmed
                        || failed
                        || now.duration_since(self.last_send) > Duration::from_secs(1)
                    {
                        self.pending_volume = None;
                        dirty = true;
                    }
                }
            }
            if let Some((want_muted, sent_seq, sent_at)) = self.pending_mute {
                let fresh = self.last_seq > sent_seq;
                let snap_ref = self.snap.as_ref();
                let confirmed = fresh && snap_ref.is_some_and(|s| s.audio.muted == want_muted);
                let failed = fresh && snap_ref.is_some_and(|s| s.last_error.is_some());
                if confirmed || failed || now.duration_since(sent_at) > Duration::from_secs(1) {
                    self.pending_mute = None;
                    dirty = true;
                }
            }
            // 滚动动画：目标由滚轮/翻页改，显示值逐帧趋近（拖滚动条时直接跟手，不走动画）
            self.scroll_target = self.scroll_target.clamp(0.0, self.layout.scroll_max);
            if self.sb_drag.is_none() && (self.scroll - self.scroll_target).abs() > 0.05 {
                let next = minicard_cards::audiopanel::scroll_approach(self.scroll, self.scroll_target, dt);
                if (next - self.scroll).abs() > 0.01 {
                    self.scroll = next;
                    let lay = minicard_cards::audiopanel::Layout::compute(&snap.audio, self.scroll);
                    self.scroll = lay.scroll;
                    self.layout = lay;
                    dirty = true;
                }
            } else if self.sb_drag.is_none() {
                self.scroll = self.scroll_target;
            }
            if !snap.audio.endpoints_loaded && !self.devices_refresh_sent {
                self.devices_refresh_sent = true;
                let _ = sys_with(|h| h.refresh_devices());
            }
            // pending 收口：目标已成默认 / 超时 6s / 出错（错误文案由快照带）
            if let Some((is_input, idx, id, since)) = self.pending.clone() {
                let list = if is_input { &snap.audio.inputs } else { &snap.audio.outputs };
                let done = list.get(idx).map(|e| e.is_default && &e.id == &id).unwrap_or(false);
                if done || since.elapsed() > Duration::from_secs(6) || snap.last_error.is_some() {
                    self.pending = None;
                    dirty = true;
                }
            }
            // hover 轮询（静止时鼠标不动也要在设备切换后刷新格子高亮位置；
            // 滚动条拖动中手柄保持高亮，不按光标位置改）
            if self.sb_drag.is_some() {
                if self.hover != ap::Hover::Scrollbar {
                    self.hover = ap::Hover::Scrollbar;
                    dirty = true;
                }
            } else if let Some((x, y)) = self.cursor_logical() {
                let h = self.layout.hover_at(x, y);
                if h != self.hover {
                    self.hover = h;
                    dirty = true;
                }
            }
            if self.paint_pending {
                dirty = true;
            }
        }
        // 开合动画每拍推进（动画期只需同步合成器属性，不必重绘内容——内容恒满幅绘制）；
        // 静止时目标 σ 变了才写（外观页改模糊立刻跟手）。收起途中不碰快照/布局，
        // relayout 只会在开合动画落定后原地改高，不在收起中途抢焦点/换窗。
        if self.anim.is_some() {
            self.anim_step(now, blur, cfg.dock.z);
        } else if self.open && (self.last_sigma - blur).abs() > 0.002 {
            self.last_sigma = blur;
            self.fog_k = 1.0;
            if let Some(g) = &self.gfx {
                g.set_backdrop_sigma(blur);
            }
        }
        // 开场动画结束后再处理动画期延后的「设备列表刚到、面板需变高」：
        // 此时从完整缩放置回恒等不会被打断，重排后保持底边贴条顶。
        if self.open && self.anim.is_none() && self.relayout_deferred {
            if let Some(snap) = self.snap.clone() {
                self.relayout(&snap, blur, cfg);
                dirty = true;
            }
        }
        if dirty && self.open {
            self.paint(te, pal);
            self.paint_pending = false;
        }
        dirty && self.open
    }

    /// 光标 → 窗内逻辑坐标（物理差 / DPI 比例）。
    fn cursor_logical(&self) -> Option<(f32, f32)> {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return None;
            }
            let s = self.scale();
            Some(((pt.x - self.x_px) as f32 / s, (pt.y - self.y_px) as f32 / s))
        }
    }

    fn on_down(&mut self, x: f32, y: f32) {
        use minicard_cards::audiopanel as ap;
        // 静音钮先判（与 Layout::hover_at 同序）：钮与滑条带在右缘外交叠，
        // 先判滑条会把「点钮静音」吃成「拉满音量」（2026-12-16 用户实报钮没反应）。
        if self.layout.mute_at(x, y) {
            // 以「当前画出来的态」（含尚未确认的乐观态）取反：快速连点两下能立刻翻回去，
            // 而不是两次都读旧快照、连发同一个 true。
            let muted = self
                .pending_mute
                .map(|(m, _, _)| m)
                .unwrap_or_else(|| self.snap.as_ref().map(|s| s.audio.muted).unwrap_or(false));
            let want = !muted;
            self.pending_mute = Some((want, self.last_seq, Instant::now()));
            let _ = sys_with(|h| h.set_muted(want));
            return;
        }
        if let Some(v) = self.layout.slider_value_at(x, y) {
            self.dragging = true;
            self.drag_value = v;
            self.send_volume(v, true);
            APANEL_CAPTURED.store(true, Ordering::Relaxed);
            return;
        }
        if self.layout.settings_at(x, y) {
            // 降级兜底：系统声音设置页（launch 是带参 ShellExecute 的现成路）
            if let Err(e) = crate::appwin::launch("ms-settings:sound", "") {
                minicard_shell::mlog!("打开系统声音设置失败: {e}");
            }
            return;
        }
        // 滚动条：手柄按下开始拖动（捕获跟手）；轨道点击翻页（目标动画过去）
        if let Some(hit) = self.layout.scrollbar_at(x, y) {
            self.hover = ap::Hover::Scrollbar;
            match hit {
                ap::ScrollbarHit::Thumb => {
                    // 基点用当前显示值而非目标值：滚动动画在途时按下，
                    // 手柄可视位置 = scroll 处而不是 target 处，按 target 起步第一下就跳变
                    self.sb_drag = Some((y, self.scroll));
                    APANEL_CAPTURED.store(true, Ordering::Relaxed);
                }
                ap::ScrollbarHit::PageUp => {
                    let page = (self.layout.list_view.bottom - self.layout.list_view.top) * 0.9;
                    self.scroll_target = (self.scroll_target - page).clamp(0.0, self.layout.scroll_max);
                }
                ap::ScrollbarHit::PageDown => {
                    let page = (self.layout.list_view.bottom - self.layout.list_view.top) * 0.9;
                    self.scroll_target = (self.scroll_target + page).clamp(0.0, self.layout.scroll_max);
                }
            }
            return;
        }
        if let ap::Hover::Row { is_input, idx } = self.layout.hover_at(x, y) {
            self.switch_to(is_input, idx);
        }
    }

    fn switch_to(&mut self, is_input: bool, idx: usize) {
        let Some(snap) = &self.snap else { return };
        if !snap.audio.switch_supported {
            return;
        }
        let list = if is_input { &snap.audio.inputs } else { &snap.audio.outputs };
        let Some(ep) = list.get(idx) else { return };
        if ep.is_default {
            return;
        }
        if self.pending.as_ref().map(|(_, _, id, _)| id == &ep.id).unwrap_or(false) {
            return;
        }
        self.pending = Some((is_input, idx, ep.id.clone(), Instant::now()));
        let id = ep.id.clone();
        let _ = sys_with(|h| h.set_default(&id, is_input));
    }

    fn on_move(&mut self, x: f32, y: f32) {
        // 滚动条拖动：无极跟手（当前值与目标同步、跳过趋近动画），
        // 按手柄行程比例连续换算（scrollbar_drag_scroll，与绘制端手柄位置互逆）
        if let Some((y0, scroll0)) = self.sb_drag {
            let lv = self.layout.list_view;
            let vh = lv.bottom - lv.top;
            let th_h = self.layout.scroll_thumb.map(|t| t.bottom - t.top).unwrap_or(vh);
            let v = minicard_cards::audiopanel::scrollbar_drag_scroll(
                scroll0,
                y0,
                y,
                self.layout.scroll_max,
                vh,
                th_h,
            );
            self.scroll_target = v;
            self.scroll = self.scroll_target;
            if let Some(snap) = self.snap.clone() {
                let lay = minicard_cards::audiopanel::Layout::compute(&snap.audio, self.scroll);
                self.scroll = lay.scroll;
                self.scroll_target = lay.scroll;
                self.layout = lay;
            }
            return;
        }
        if !self.dragging {
            return;
        }
        // 拖动只认横坐标：指针纵向飘出轨道带（或拖出窗口左右）时继续跟手/钳位，
        // 不再用「点击命中带」把拖动卡在半路。
        let v = self.layout.slider_value_at_x(x);
        self.drag_value = v;
        self.send_volume(v, false);
    }

    fn on_up(&mut self) {
        self.sb_drag = None;
        if self.dragging {
            self.dragging = false;
            // 松手落定值再写一次（节流可能吞了拖动尾巴）；失败时 worker 回读实际值，
            // 面板按快照画，自然回弹并带错误提示——不假装成功。
            self.send_volume(self.drag_value, true);
        }
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
    }

    fn on_wheel(&mut self, delta: i32) {
        // 滚轮只滚列表（V1 不做滚轮调音量）；只改目标，显示值由 tick 平滑趋近
        let step = if delta > 0 { -90.0 } else { 90.0 };
        self.scroll_target = (self.scroll_target + step).clamp(0.0, self.layout.scroll_max);
    }
}

/// 查一次「有没有新通知」：只在总开关打开时读服务；启动时先记下当前最新 id（旧通知不弹）。
/// 返回 true = 这一次真的弹出/更新了一条到达提醒（Dock 据此让铃铛摆一下）。
// ─────────────────────────────────────────────────────────────────────────────
// 网络 / 电量页面：与音频面板同源的独立弹层窗口（布局/绘制在 netpanel / powerpanel）。
// 两页共用一扇常驻隐藏窗（同一时刻只会开一页）：点 Dock 网络格或电量格打开对应页，
// 与音频面板/通知面板三方互斥；Esc、失焦、再点本格或点 Dock 其它位置收起并归还焦点。
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuxKind {
    Network,
    Battery,
}

impl AuxKind {
    fn code(self) -> u8 {
        match self {
            AuxKind::Network => 1,
            AuxKind::Battery => 2,
        }
    }

    fn width(self) -> f32 {
        match self {
            AuxKind::Network => minicard_cards::netpanel::PANEL_W,
            AuxKind::Battery => minicard_cards::powerpanel::PANEL_W,
        }
    }
}

enum AuxLayout {
    Net(minicard_cards::netpanel::Layout),
    Power,
}

static AUX_HWND: AtomicIsize = AtomicIsize::new(0);
/// 当前打开的是哪一页：0 无 / 1 网络 / 2 电量（wndproc 只需知道是不是自己这扇窗）。
static AUX_OPEN_KIND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// 网络页滚动条拖动中（捕获中）：wndproc 据此把 MOVE 转发成 AuxMove。
static AUX_CAPTURED: AtomicBool = AtomicBool::new(false);

#[allow(clippy::too_many_arguments)]
fn aux_create(
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    cfg: &Config,
    blur: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi_sys: f32,
) -> Result<(HWND, Gfx, f32)> {
    // 与音频面板完全相同的窗样式：可激活、NOREDIRECTIONBITMAP；创建时不绑定层级，
    // 显示/热载时四个弹层统一按 cfg.dock.z（apply_overlay_z）决定置顶或桌面层。
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
    let title: Vec<u16> = "MiniCardLive · DockStatusPanel"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            cls,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w.max(1),
            h.max(1),
            None,
            None,
            Some(hinst.into()),
            None,
        )?
    };
    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 { dpi_sys as u32 } else { d }
    } as f32;
    let mut gfx = Gfx::new_scaled_mode(
        hwnd,
        (w as f32 * 1.0).round() as u32,
        (h as f32 * 1.0).round() as u32,
        dpi,
        minicard_cards::netpanel::RADIUS,
        ss_factor(),
        glass_backdrop_mode(cfg.settings.theme),
    )?;
    gfx.text_dx = 0.0;
    gfx.set_backdrop_sigma(blur);
    Ok((hwnd, gfx, dpi))
}

struct AuxPanel {
    kind: AuxKind,
    hwnd: HWND,
    gfx: Option<Gfx>,
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    dpi: f32,
    /// 当前**显示**的逻辑高度（物理窗高 = round(h·dpi/96)；页面/数据补间逐帧更新它）
    h: f32,
    /// 当前窗口物理尺寸（与 Gfx 同步；原地 resize 只在像素尺寸真的变了时做）
    w_px: i32,
    h_px: i32,
    x_px: i32,
    y_px: i32,
    open: bool,
    prev_fg: isize,
    /// 网络列表滚动：显示值/目标/拖动基点（与音频面板同一套趋近与跟手公式）
    scroll: f32,
    scroll_target: f32,
    sb_drag: Option<(f32, f32)>,
    last_tick: Instant,
    hover: minicard_cards::netpanel::Hover,
    /// 正在连接的目标 Wi-Fi：(SSID, 发起时快照序号, 发起时刻)。成功/失败/超时后清掉
    pending_wifi: Option<(String, u64, Instant)>,
    /// 已发「断开」，等快照落定：(SSID, 发起时刻)
    pending_disconnect: Option<(String, Instant)>,
    /// 密码视图**活动**输入态（Some = 目标为密码页、可接受键盘/光标闪烁；明文只在内存，收起/提交/返回即释放）
    password: Option<minicard_cards::netpanel::PasswordEdit>,
    /// 密码视图对应的目标网络（连接方式/认证算法从快照拷贝，提交时一起发给 worker）
    password_target: Option<minicard_core::sysstatus::WifiNetwork>,
    /// 返回/提交后仍在向右滑出的密码页显示快照（活动输入已丢弃；滑出动画结束即释放）
    form_ghost: Option<minicard_cards::netpanel::PasswordEdit>,
    /// 进入密码页前的列表滚动位置 `(scroll, scroll_target)`：返回/提交后恢复
    scroll_saved: Option<(f32, f32)>,
    /// 已发「刷新扫描」，短暂显示「刷新中…」
    refresh_sent: Option<Instant>,
    /// 密码输入光标闪烁状态
    caret_on: bool,
    caret_at: Instant,
    last_seq: u64,
    /// 目标页布局：Network = 列表布局（目标 List）或密码页布局（目标 Password）；Battery = Power
    layout: AuxLayout,
    /// Network 专用：列表页的最新自适应布局（即使当前目标为密码页也持续跟随 wifi/滚动更新）
    list_layout: minicard_cards::netpanel::Layout,
    /// Network 专用：列表 ↔ 密码 的分页状态机（0 列表在位 … 1 密码页在位）
    pager: minicard_cards::netpanel::Pager,
    /// Network 专用：当前分页这一段起步时的显示逻辑高度（折返连续性的起点）
    page_from_h: f32,
    /// Network 专用：列表数据自身变化导致高度变化时的 160ms ease-out 补间
    height_tw: minicard_cards::netpanel::HeightTween,
    snap: Option<minicard_core::sysstatus::SysSnapshot>,
    anim: Option<PanelAnim>,
    pop_last: (f32, f32),
    anchor: (f32, f32),
    fog_k: f32,
    last_sigma: f32,
    relayout_deferred: bool,
    paint_pending: bool,
    timing: DisplayTiming,
    /// 当前统一锚点投放（Dock 实时槽位；改高度时用它保持底边固定）
    place: Option<OverlayPlace>,
    /// 是否已经按最终矩形建过窗（首次 show 走 rebuild；之后只在原地搬运/Gfx::resize，不重建 HWND）
    built: bool,
}

impl AuxPanel {
    fn spawn(
        cls: PCWSTR,
        hinst: windows::Win32::Foundation::HMODULE,
        cfg: &Config,
        blur: f32,
        dpi_sys: f32,
    ) -> Result<Self> {
        use minicard_cards::netpanel;
        let lay0 = netpanel::Layout::compute(
            &minicard_core::sysstatus::WifiState::default(),
            0.0,
            false,
        );
        let h0 = lay0.h;
        let s0 = dpi_sys / 96.0;
        let pw = (netpanel::PANEL_W * s0).round() as i32;
        let ph = (h0 * s0).round() as i32;
        let (hwnd, gfx, dpi) = aux_create(cls, hinst, cfg, blur, 0, 0, pw, ph, dpi_sys)?;
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        Ok(Self {
            kind: AuxKind::Network,
            hwnd,
            gfx: Some(gfx),
            cls,
            hinst,
            dpi,
            h: h0,
            w_px: pw,
            h_px: ph,
            x_px: 0,
            y_px: 0,
            open: false,
            prev_fg: 0,
            scroll: 0.0,
            scroll_target: 0.0,
            sb_drag: None,
            last_tick: Instant::now(),
            hover: netpanel::Hover::None,
            pending_wifi: None,
            pending_disconnect: None,
            password: None,
            password_target: None,
            form_ghost: None,
            scroll_saved: None,
            refresh_sent: None,
            caret_on: true,
            caret_at: Instant::now(),
            last_seq: 0,
            layout: AuxLayout::Net(lay0.clone()),
            list_layout: lay0,
            pager: netpanel::Pager::new(),
            page_from_h: h0,
            height_tw: netpanel::HeightTween::new(h0),
            snap: None,
            anim: None,
            pop_last: (1.0, 1.0),
            anchor: (netpanel::PANEL_W - 6.0, h0),
            fog_k: 1.0,
            last_sigma: blur,
            relayout_deferred: false,
            paint_pending: false,
            timing: crate::display::detect(hwnd),
            place: None,
            built: false,
        })
    }

    fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    /// 当前物理窗高对应的显示逻辑高度（按设备像素取整后的真实落地值）。
    fn displayed_h(&self) -> f32 {
        self.h_px as f32 * 96.0 / self.dpi.max(1.0)
    }

    /// 目标页布局高度：列表页 = 自适应列表高；密码页 = 固定 FORM_H；电量页 = 108。
    fn target_page_h(&self) -> f32 {
        match self.kind {
            AuxKind::Battery => minicard_cards::powerpanel::PANEL_H,
            AuxKind::Network => match self.pager.target() {
                minicard_cards::netpanel::Page::List => self.list_layout.h,
                minicard_cards::netpanel::Page::Password => minicard_cards::netpanel::FORM_H,
            },
        }
    }

    /// 整窗新建到最终 rect（首次显示 / 换屏 DPI 变化专用）：新窗出生即最终位置/尺寸。
    /// 不碰逻辑状态（打开页、密码输入、滚动、pager 进度由调用方保留）。
    fn rebuild(&mut self, rect: OverlayRect, place: OverlayPlace, cfg: &Config, blur: f32) -> bool {
        let Ok((hwnd, gfx, dpi)) = aux_create(
            self.cls, self.hinst, cfg, blur, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("状态面板：重建窗口失败，保留旧窗");
            return false;
        };
        if let Some(old) = &self.gfx {
            old.detach();
        }
        self.gfx = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.place = Some(place);
        self.anchor = rect.anchor;
        self.built = true;
        self.last_sigma = blur;
        self.fog_k = 1.0;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.timing = crate::display::detect(self.hwnd);
        self.sb_drag = None;
        self.hover = minicard_cards::netpanel::Hover::None;
        self.relayout_deferred = false;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        true
    }

    /// 已建好的窗口原地搬到新矩形：`SetWindowPos` 改外框（保持底边/布局）→ 尺寸真的变了才
    /// `Gfx::resize` 原地调整交换链缓冲、D2D 目标、合成 surface 与圆角裁剪。
    /// 不销毁 HWND、不建新 Gfx、不重排/重建内容；逻辑状态原样保留。
    fn apply_geometry(&mut self, rect: OverlayRect, logical_h: f32, source: &str) {
        let _ = source;
        let size_changed = rect.w != self.w_px || rect.h != self.h_px;
        let moved = rect.x != self.x_px || rect.y != self.y_px;
        if moved || size_changed {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if size_changed {
            if let Some(g) = self.gfx.as_mut() {
                if let Err(e) = g.resize(rect.w.max(1) as u32, rect.h.max(1) as u32, self.dpi) {
                    minicard_shell::mlog!(
                        "状态面板原地 Gfx::resize({}×{}) 失败: {e:?}",
                        rect.w,
                        rect.h
                    );
                }
            }
        }
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.h = logical_h;
        self.anchor = rect.anchor;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if aux_trace() {
            minicard_shell::mlog!(
                "overlay trace: aux {:?} {source} hwnd={:?} rect=({},{},{}×{}) h={logical_h:.2} size_changed={size_changed}",
                self.kind, self.hwnd.0, rect.x, rect.y, rect.w, rect.h
            );
        }
    }

    /// 按当前 `place` 把窗口调到显示高度 `new_h`（原地；用于分页/数据高度补间逐帧）。
    fn apply_height_now(&mut self, new_h: f32, source: &str) -> bool {
        let Some(place) = self.place else {
            self.h = new_h;
            return false;
        };
        if !self.built || (self.dpi - place.dpi).abs() > 0.01 {
            self.h = new_h;
            return false;
        }
        let rect = place.rect(self.kind.width(), new_h);
        self.apply_geometry(rect, new_h, source);
        true
    }

    /// Dock 实时跟随（主循环每拍、tick 之前调）：开着或仍在收起动画中的都按统一锚点移动；
    /// 只 `SWP_NOSIZE` 搬窗并同步弹入锚点，不重画内容、不动焦点。锚点消失 → 正常收起（归焦点）。
    fn follow(&mut self, place: Option<OverlayPlace>) {
        if !self.open && self.anim.is_none() {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        self.place = Some(place);
        let rect = place.rect(self.kind.width(), self.h);
        let mut moved = false;
        if rect.x != self.x_px || rect.y != self.y_px {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.x,
                    rect.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.x_px = rect.x;
            self.y_px = rect.y;
            moved = true;
        }
        self.anchor = rect.anchor;
        let _ = moved;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if moved && overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: aux {:?} follow hwnd={:?} -> ({},{}) h={:.2} anchor=({:.2},{:.2})",
                self.kind,
                self.hwnd.0,
                rect.x,
                rect.y,
                self.h,
                self.anchor.0,
                self.anchor.1
            );
        }
    }

    /// 页面/数据动画在途时换屏：先让**目标页**精确落位（保留打开页/密码输入/滚动位置，不重播开合），
    /// 再重建一次 Gfx 到新 DPI 的最终矩形。开合弹入/收起动画（`PanelAnim`）保持原进度继续。
    fn on_display_changed(&mut self, place: Option<OverlayPlace>, cfg: &Config, blur: f32) {
        let active = self.open || self.anim.is_some();
        if !active {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        let now = Instant::now();
        if self.kind == AuxKind::Network {
            // 页面切换若在途：直接让逻辑目标页落位（目标页 = 用户已选定的页，不丢密码输入态）。
            // `finish` 把位置精确落到当前 leg 的目标；不重播打开/分页动画。
            if self.pager.is_animating() {
                self.pager.finish();
            }
            // 滑出用的旧密码页快照不再需要：落位后只剩目标页（目标 Password 时活动密码仍在 password）
            self.form_ghost = None;
            // 用当前快照重算目标页布局（新工作区/新 DPI 下的最终布局）
            if let Some(snap) = self.snap.clone() {
                self.relayout(&snap, blur, cfg);
            }
            // 直接落在最终高度（不走数据补间；尺寸变化由下面的原地 resize/重建一次完成）
            let target_h = self.target_page_h();
            self.layout = AuxLayout::Net(match self.pager.target() {
                minicard_cards::netpanel::Page::List => self.list_layout.clone(),
                minicard_cards::netpanel::Page::Password => {
                    match self.snap.as_ref() {
                        Some(s) => minicard_cards::netpanel::Layout::compute(&s.wifi, 0.0, true),
                        None => minicard_cards::netpanel::Layout::compute(
                            &minicard_core::sysstatus::WifiState::default(),
                            0.0,
                            true,
                        ),
                    }
                }
            });
            self.h = target_h;
            self.height_tw.snap(target_h);
        } else {
            self.layout = AuxLayout::Power;
            self.h = minicard_cards::powerpanel::PANEL_H;
            self.height_tw.snap(self.h);
        }
        self.relayout_deferred = false;
        if (place.dpi - self.dpi).abs() <= 0.01 && self.built {
            // 同 DPI（仅换屏/工作区变化）：不重建 Gfx，原地应用最终矩形即可
            self.place = Some(place);
            let rect = place.rect(self.kind.width(), self.h);
            self.apply_geometry(rect, self.h, "display");
            return;
        }
        let rect = place.rect(self.kind.width(), self.h);
        self.recreate_for_dpi_rect(rect, place, cfg, blur, now);
    }

    /// 真正的一次性 DPI 重建：新 Gfx 在新 DPI 的最终矩形上，保留逻辑态与开合动画进度。
    fn recreate_for_dpi_rect(
        &mut self,
        rect: OverlayRect,
        place: OverlayPlace,
        cfg: &Config,
        blur: f32,
        now: Instant,
    ) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was_fg = unsafe { GetForegroundWindow() == self.hwnd };
        let old_anim = self.anim.clone();
        let old_hwnd = self.hwnd.0;
        let Ok((hwnd, gfx, dpi)) = aux_create(
            self.cls, self.hinst, cfg, blur, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("状态面板：DPI 变化重建失败，保留旧窗");
            return;
        };
        if let Some(old) = &self.gfx {
            old.detach();
        }
        self.gfx = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.place = Some(place);
        self.anchor = rect.anchor;
        self.built = true;
        self.timing = crate::display::detect(self.hwnd);
        self.sb_drag = None;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.relayout_deferred = false;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        self.anim = old_anim;
        if let Some(a) = self.anim.as_ref() {
            let opening = a.to >= 0.5;
            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
            let fog = panel_fog_k(if opening { u } else { 1.0 - u });
            let (scale, alpha) = panel_pop_at(a, now);
            if let Some(g) = self.gfx.as_ref() {
                g.set_backdrop_sigma(blur * fog);
            }
            self.last_sigma = blur * fog;
            self.fog_k = fog;
            self.sync_aux_pop(scale, alpha);
        } else {
            self.last_sigma = blur;
            self.fog_k = 1.0;
        }
        minicard_shell::mlog!(
            "状态面板：DPI/换屏重建 {:?} hwnd={:?} → {:?} rect=({},{},{}×{}) dpi={} 保留 open={} pager_target={:?} pos={:.2}",
            self.kind, old_hwnd, self.hwnd.0, rect.x, rect.y, rect.w, rect.h, self.dpi, self.open,
            self.pager.target(), self.pager.position()
        );
        if was_visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            if was_fg {
                activate_panel_on_layer(self.hwnd, cfg.dock.z);
            } else {
                apply_overlay_z(self.hwnd, cfg.dock.z);
            }
        }
    }

    /// 按新快照重算布局并更新目标高度：
    /// * 目标为密码页：窗口高固定 FORM_H，不随 wifi 数据变化；
    /// * 目标为列表页：数据变化导致高度变化时启动 160ms ease-out 高度补间（原地 resize）；
    /// * 开合弹入/收起动画期间不做 resize，记 `relayout_deferred`，落定后 tick 补做；
    /// * 页面切换动画期间高度由 Pager 的同一条 leg 驱动（tick 里做），这里只更新目标布局。
    fn relayout(&mut self, snap: &minicard_core::sysstatus::SysSnapshot, _blur: f32, _cfg: &Config) {
        use minicard_cards::netpanel::{self, Page};
        match self.kind {
            AuxKind::Battery => {
                self.layout = AuxLayout::Power;
                let desired = minicard_cards::powerpanel::PANEL_H;
                if (desired - self.h).abs() >= 0.5 && self.open && self.anim.is_none() {
                    self.height_tw.retarget(desired, netpanel::DATA_HEIGHT_MS);
                } else if !self.height_tw.animating() {
                    self.h = desired;
                    self.height_tw.snap(desired);
                }
            }
            AuxKind::Network => {
                let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
                self.scroll = list.scroll;
                self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
                self.list_layout = list;
                let target = self.pager.target();
                self.layout = AuxLayout::Net(match target {
                    Page::List => self.list_layout.clone(),
                    Page::Password => netpanel::Layout::compute(&snap.wifi, 0.0, true),
                });
                let desired = match target {
                    Page::List => self.list_layout.h,
                    Page::Password => netpanel::FORM_H,
                };
                self.relayout_deferred = false;
                if !self.open {
                    self.h = desired;
                    self.height_tw.snap(desired);
                    return;
                }
                // 页面切换动画在途：高度由 tick 的 page_height_at 驱动，目标页高取最新布局
                if self.pager.is_animating() {
                    self.height_tw.snap(self.h);
                    return;
                }
                // 开合弹入/收起动画期间沿用推迟策略，等开合结束再补做（避免打断合成变换）
                if self.anim.is_some() && (desired - self.h).abs() >= 0.5 {
                    self.relayout_deferred = true;
                    return;
                }
                if self.height_tw.animating() {
                    if (self.height_tw.target() - desired).abs() < 0.01 {
                        return; // 正在追同一个目标：不重启补间
                    }
                } else if (desired - self.h).abs() < 0.5 {
                    self.h = desired;
                    self.height_tw.snap(desired);
                    return;
                }
                // 从当前显示高度出发平滑追到新目标（同目标不重复起播；半途改目标连续折返）
                self.height_tw.retarget(desired, netpanel::DATA_HEIGHT_MS);
            }
        }
    }

    /// 打开指定页：按统一锚点投放（当前 Dock 帧的对应状态格中线/条顶 + 工作区夹紧），
    /// 首次显示整窗新建在最终 rect，之后复用同一 HWND/Gfx 原地摆放/resize。
    /// 弹出动画/玻璃起雾与音频面板同一条曲线；与通知/音频面板互斥由调用方保证。
    fn show(&mut self, kind: AuxKind, place: OverlayPlace, cfg: &Config, blur: f32) {
        use minicard_cards::netpanel;
        sys_init();
        self.kind = kind;
        // 打开即取新鲜数据：网络页发 Wi-Fi 扫描 + 立刻重采网络/电量；电量页立刻重采一次电量
        let before_seq = sys_snapshot().map(|s| s.seq).unwrap_or(0);
        let _ = sys_with(|h| {
            h.refresh_net_power();
            if kind == AuxKind::Network {
                h.refresh_wifi();
            }
        });
        let wait_until = Instant::now() + Duration::from_millis(140);
        let snap = loop {
            let s = sys_snapshot().unwrap_or_default();
            let ready = match kind {
                AuxKind::Network => s.wifi.loaded && (s.seq != before_seq || Instant::now() >= wait_until),
                AuxKind::Battery => s.seq != before_seq,
            };
            if ready || Instant::now() >= wait_until {
                break s;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        self.snap = Some(snap.clone());
        self.last_seq = snap.seq;
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.sb_drag = None;
        self.pending_wifi = None;
        self.pending_disconnect = None;
        self.password = None;
        self.password_target = None;
        self.form_ghost = None;
        self.scroll_saved = None;
        self.refresh_sent = None;
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.hover = netpanel::Hover::None;
        self.pager.reset();
        self.relayout_deferred = false;
        // 每次打开从列表页开始（电量页则是固定 Power 布局）
        let shown_h = match kind {
            AuxKind::Network => {
                let list = netpanel::Layout::compute(&snap.wifi, 0.0, false);
                self.list_layout = list.clone();
                self.layout = AuxLayout::Net(list.clone());
                self.page_from_h = list.h;
                self.height_tw.snap(list.h);
                list.h
            }
            AuxKind::Battery => {
                self.layout = AuxLayout::Power;
                self.h = minicard_cards::powerpanel::PANEL_H;
                self.page_from_h = self.h;
                self.height_tw.snap(self.h);
                self.h
            }
        };
        self.h = shown_h;
        let rect = place.rect(kind.width(), shown_h);
        self.place = Some(place);
        self.anchor = rect.anchor;
        // 起点进度/透明度（必须在可能的整窗重建前读）：隐藏 = 0/0.18；收起途中反向 = 当前值；已开着 = 1/1
        let now = Instant::now();
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (cur, alpha_from) = if !was_visible {
            (0.0, PANEL_OPEN_ALPHA0)
        } else {
            match self.anim.as_ref() {
                Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
                None => (1.0, 1.0),
            }
        };
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        if fg != AUX_HWND.load(Ordering::Relaxed) && fg != APANEL_HWND.load(Ordering::Relaxed) {
            self.prev_fg = fg;
        }
        let need_rebuild = !self.built || (self.dpi - place.dpi).abs() > 0.01;
        if need_rebuild {
            if !self.rebuild(rect, place, cfg, blur) {
                return;
            }
            self.pop_last = (1.0, 1.0);
            self.anchor = rect.anchor;
        } else {
            self.apply_geometry(rect, shown_h, "show");
        }
        // 开合动画：先锁步落到起位再 ShowWindow；新开时玻璃 σ 归零起雾
        if cur < 0.999 {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 1.0,
                secs: panel_secs(cur, 1.0),
                alpha_from,
                anchored: false,
            });
            self.sync_aux_pop(panel_scale(cur), alpha_from);
            if !was_visible {
                if let Some(g) = self.gfx.as_ref() {
                    g.set_backdrop_sigma(0.0);
                }
                self.last_sigma = 0.0;
                self.fog_k = 0.0;
            }
        } else {
            self.anim = None;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
        }
        // 显示/激活后统一按 cfg.dock.z 定位层级，并在桌面层下确认焦点仍在面板上
        activate_panel_on_layer(self.hwnd, cfg.dock.z);
        self.open = true;
        self.paint_pending = true;
        AUX_OPEN_KIND.store(kind.code(), Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        // 验收取证（仅设了环境变量时）：从打开起逐帧读回 BGRA 序列（配 --exit-after 收尾）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Ok(dir) = std::env::var("MC_AUX_DUMP_SEQ") {
            if self.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
                let p = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&p).ok();
                let n = std::env::var("MC_AUX_DUMP_SEQ_N")
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(260);
                if let Some(g) = self.gfx.as_mut() {
                    g.dump_seq = Some(p);
                    g.dump_seq_idx.set(0);
                    g.dump_seq_left.set(n);
                }
                minicard_shell::mlog!("状态面板：逐帧读回已开启（{n} 帧）");
            }
        }
        minicard_shell::mlog!(
            "状态面板：打开{} hwnd={:?} rect=({},{},{}×{}) h={shown_h:.1} dpi={} 重建={} 层级={:?}",
            if kind == AuxKind::Network { "网络页" } else { "电量页" },
            self.hwnd.0,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            self.dpi,
            need_rebuild,
            cfg.dock.z
        );
    }

    fn hide(&mut self) {
        self.close(true);
    }

    fn hide_on_focus_lost(&mut self) {
        self.close(false);
    }

    /// 沉浸让位：开着或正在收起动画中都立即藏窗，避免网络/电量页悬浮在游戏上。
    fn dismiss_now(&mut self) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was = self.open || self.anim.is_some() || was_visible;
        if self.open {
            self.close(false);
        }
        self.open = false;
        self.anim = None;
        AUX_OPEN_KIND.store(0, Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        if was_visible || was {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was {
            self.paint_pending = false;
            minicard_shell::mlog!(
                "状态面板：沉浸让位立即收起{}",
                if self.kind == AuxKind::Network { "网络页" } else { "电量页" }
            );
        }
    }

    fn close(&mut self, restore_focus: bool) {
        if !self.open {
            return;
        }
        let now = Instant::now();
        let (cur, alpha_from) = match self.anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        };
        self.open = false;
        self.sb_drag = None;
        self.pending_wifi = None;
        self.pending_disconnect = None;
        self.password = None;
        self.password_target = None;
        self.form_ghost = None;
        self.scroll_saved = None;
        self.refresh_sent = None;
        self.relayout_deferred = false;
        self.pager.reset();
        self.height_tw.snap(self.h);
        AUX_OPEN_KIND.store(0, Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        if restore_focus {
            unsafe {
                if self.prev_fg != 0 {
                    let prev = HWND(self.prev_fg as *mut _);
                    let alive = IsWindow(Some(prev)).as_bool();
                    if alive && prev != self.hwnd {
                        let _ = SetForegroundWindow(prev);
                    }
                }
            }
        }
        if cur <= 0.001 {
            self.anim = None;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        } else {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 0.0,
                secs: panel_secs(cur, 0.0),
                alpha_from,
                anchored: false,
            });
            self.last_tick = now;
        }
        minicard_shell::mlog!(
            "状态面板：收起{}",
            if self.kind == AuxKind::Network { "网络页" } else { "电量页" }
        );
    }

    fn ui_state(&self) -> minicard_cards::netpanel::Ui {
        let disconnecting = self.pending_disconnect.as_ref().is_some_and(|(ssid, _)| {
            self.snap.as_ref().is_some_and(|s| {
                let net_hit = matches!(
                    &s.net,
                    minicard_core::sysstatus::NetState::Wifi { ssid: Some(cur) } if cur == ssid
                );
                net_hit || s.wifi.networks.iter().any(|n| n.connected && &n.ssid == ssid)
            })
        });
        minicard_cards::netpanel::Ui {
            hover: self.hover,
            pending_ssid: self.pending_wifi.as_ref().map(|(s, _, _)| s.clone()),
            disconnecting,
            editing: self.password.clone(),
            caret_on: self.caret_on,
            refresh_busy: self
                .refresh_sent
                .is_some_and(|t| t.elapsed() < Duration::from_millis(1500)),
        }
    }

    fn paint(&self, te: &TextEngine, pal: &Palette) {
        use minicard_cards::netpanel;
        let Some(g) = &self.gfx else { return };
        let Some(snap) = &self.snap else { return };
        if self.kind == AuxKind::Network {
            let ui = self.ui_state();
            // 密码页要画的内容：活动输入态；返回/提交后滑出动画期间用暂存快照
            let form_edit: Option<&minicard_cards::netpanel::PasswordEdit> =
                self.password.as_ref().or(self.form_ghost.as_ref());
            let form_layout = netpanel::password_layout();
            let (list_dx, form_dx) = self.pager.offsets();
            let view = netpanel::View {
                ui: &ui,
                list: &self.list_layout,
                form: form_edit.map(|e| (&form_layout, e)),
                height: self.h,
                list_dx,
                form_dx,
            };
            let _ = netpanel::paint(g, te, pal, &snap.net, &snap.wifi, &view);
        } else {
            let _ = minicard_cards::powerpanel::paint(g, te, pal, &snap.power);
        }
    }

    fn sync_aux_pop(&mut self, scale: f32, alpha: f32) {
        let target = panel_pop_target(scale, alpha);
        if !panel_pop_should_apply(self.pop_last, target) {
            return;
        }
        let Some(g) = self.gfx.as_ref() else { return };
        if target == (1.0, 1.0) {
            g.reset_pop_transform();
        } else {
            g.set_pop_transform(self.anchor, target.0, target.1);
        }
        self.pop_last = target;
    }

    /// 开合动画推进（与 AudioPanel::anim_step 同一口径：到点精确复位 σ 与变换，并按 cfg.dock.z 复套层级）。
    fn anim_step(&mut self, now: Instant, blur: f32, z: minicard_core::config::ZOrder) {
        let stepped = {
            let Some(a) = self.anim.as_mut() else { return };
            if !a.anchored {
                a.t0 = now
                    .checked_sub(Duration::from_secs_f32(PANEL_PREROLL_S))
                    .unwrap_or(now);
                a.anchored = true;
            }
            let opening = a.to >= 0.5;
            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
            let p = panel_anim_progress(a, now);
            let fog = panel_fog_k(if opening { u } else { 1.0 - u });
            let done = if opening { p >= 0.999 } else { p <= 0.001 };
            (opening, done, fog, panel_pop_at(a, now))
        };
        let (opening, done, fog, (scale, alpha)) = stepped;
        if (self.fog_k - fog).abs() > 0.002 {
            if let Some(g) = self.gfx.as_ref() {
                g.set_backdrop_sigma(blur * fog);
            }
            self.fog_k = fog;
            self.last_sigma = blur * fog;
        }
        self.sync_aux_pop(scale, alpha);
        if !done {
            return;
        }
        self.anim = None;
        if opening {
            if (self.last_sigma - blur).abs() > 0.0 {
                if let Some(g) = self.gfx.as_ref() {
                    g.set_backdrop_sigma(blur);
                }
                self.last_sigma = blur;
            }
        } else {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.fog_k = 1.0;
        self.sync_aux_pop(1.0, 1.0);
        apply_overlay_z(self.hwnd, z);
        minicard_shell::mlog!(
            "状态面板：{}完成{}（层级 {:?}）",
            if opening { "展开" } else { "收起" },
            if self.kind == AuxKind::Network { "（网络页）" } else { "（电量页）" },
            z
        );
    }

    fn wants_frame(&self) -> bool {
        self.anim.is_some()
            || self.kind == AuxKind::Network
                && (self.pager.is_animating()
                    || self.height_tw.animating()
                    || (self.open
                        && ((self.scroll - self.scroll_target).abs() > 0.05
                            || self.password.is_some())))
    }

    fn frame_step(&self) -> Duration {
        self.timing.frame_step()
    }

    fn cursor_logical(&self) -> Option<(f32, f32)> {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return None;
            }
            let s = self.scale();
            Some(((pt.x - self.x_px) as f32 / s, (pt.y - self.y_px) as f32 / s))
        }
    }

    /// 每循环一拍调用：快照变/hover 变才重绘；分页与高度补间按显示帧推进；
    /// 高度变化只原地 SetWindowPos + Gfx::resize + 重绘，不重建 HWND。
    fn tick(&mut self, te: &TextEngine, pal: &Palette, blur: f32, cfg: &Config) -> bool {
        use minicard_cards::audiopanel as ap;
        use minicard_cards::netpanel::{self, Page};
        use minicard_core::sysstatus::NetState;
        if !self.open && self.anim.is_none() {
            self.last_tick = Instant::now();
            return false;
        }
        let now = Instant::now();
        let mut dirty = false;
        let dt_s = self.last_tick.elapsed().as_secs_f32();
        let dt_ms = dt_s * 1000.0;
        self.last_tick = now;

        // ── 分页 / 高度补间推进（只在打开态；关闭/收起中冻结内容，仅跑 pop 收起）────────
        if self.open && self.kind == AuxKind::Network {
            if self.pager.is_animating() {
                self.pager.advance(dt_ms);
                if self.pager.is_animating() {
                    // 高度与水平进度共用同一条 leg 的 ease-out cubic；中点连续、底边固定
                    let target_h = self.target_page_h();
                    let e = self.pager.leg_eased();
                    let new_h = netpanel::page_height_at(self.page_from_h, target_h, e);
                    self.h = new_h;
                    let _ = self.apply_height_now(new_h, "page");
                } else {
                    // 完成帧：目标页在窗内、位移精确 0/±W、高度精确等于目标布局高度
                    let target = self.pager.target();
                    if target == Page::List {
                        self.form_ghost = None;
                    }
                    let target_h = self.target_page_h();
                    self.h = target_h;
                    self.height_tw.snap(target_h);
                    let _ = self.apply_height_now(target_h, "page-done");
                    // 终态精确复位绘制变换（滑动位移/缩放一律归恒等；弹入合成层若已结束也确认为恒等）
                    if let Some(g) = self.gfx.as_ref() {
                        g.reset_transform();
                    }
                    if self.anim.is_none() {
                        self.sync_aux_pop(1.0, 1.0);
                    }
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if aux_trace() {
                        minicard_shell::mlog!(
                            "状态面板：分页完成 target={:?} h={target_h:.1} hwnd={:?} offsets={:?}",
                            target,
                            self.hwnd.0,
                            self.pager.offsets()
                        );
                    }
                }
                dirty = true;
            } else if self.height_tw.animating() {
                self.height_tw.advance(dt_ms);
                let new_h = self.height_tw.value();
                self.h = new_h;
                let _ = self.apply_height_now(new_h, "data");
                dirty = true;
            }
        }

        if self.open {
            let snap = sys_snapshot().unwrap_or_default();
            if snap.seq != self.last_seq {
                self.last_seq = snap.seq;
                if let Some((target, _, sent_at)) = self.pending_wifi.clone() {
                    let connected = match &snap.net {
                        NetState::Wifi { ssid: Some(cur) } => cur == &target,
                        _ => false,
                    } || snap.wifi.networks.iter().any(|n| n.connected && n.ssid == target);
                    let failed = snap.wifi.action_error.is_some();
                    if connected
                        || failed
                        || sent_at.elapsed()
                            > Duration::from_secs(
                                minicard_core::sysstatus::WIFI_CONNECT_TIMEOUT_SECS + 1,
                            )
                    {
                        self.pending_wifi = None;
                    }
                }
                if let Some((target, sent_at)) = self.pending_disconnect.clone() {
                    let still = match &snap.net {
                        NetState::Wifi { ssid: Some(cur) } => cur == &target,
                        _ => false,
                    } || snap.wifi.networks.iter().any(|n| n.connected && n.ssid == target);
                    let failed = snap.wifi.action_error.is_some();
                    if !still || failed || sent_at.elapsed() > Duration::from_secs(6) {
                        self.pending_disconnect = None;
                    }
                }
                self.snap = Some(snap.clone());
                self.relayout(&snap, blur, cfg);
                dirty = true;
            } else if self.pending_wifi.as_ref().is_some_and(|(_, _, t)| {
                t.elapsed()
                    > Duration::from_secs(minicard_core::sysstatus::WIFI_CONNECT_TIMEOUT_SECS + 1)
            }) {
                self.pending_wifi = None;
                dirty = true;
            }
            if self
                .pending_disconnect
                .as_ref()
                .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(6))
            {
                self.pending_disconnect = None;
                dirty = true;
            }
            if self.kind == AuxKind::Network {
                // 「刷新中…」只做短暂状态提示，到点恢复可点
                if self
                    .refresh_sent
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(1500))
                {
                    self.refresh_sent = None;
                    dirty = true;
                }
                // 密码输入光标闪烁（目标为密码页 / 活动密码输入时才走帧节拍）
                if self.password.is_some()
                    && now.duration_since(self.caret_at) >= Duration::from_millis(530)
                {
                    self.caret_at = now;
                    self.caret_on = !self.caret_on;
                    dirty = true;
                }
                // 列表滚动只在目标为列表页且没有页面滑动时进行（密码页冻结滚动；返回/提交恢复原位）
                let on_list = self.pager.target() == Page::List;
                let can_scroll = on_list && !self.pager.is_animating();
                if can_scroll {
                    let smax = self.list_layout.scroll_max;
                    self.scroll_target = self.scroll_target.clamp(0.0, smax);
                    let mut lay_changed = false;
                    if self.sb_drag.is_none() && (self.scroll - self.scroll_target).abs() > 0.05 {
                        let next = ap::scroll_approach(self.scroll, self.scroll_target, dt_s);
                        if (next - self.scroll).abs() > 0.01 {
                            self.scroll = next;
                            if let Some(s) = self.snap.clone() {
                                let lay = netpanel::Layout::compute(&s.wifi, self.scroll, false);
                                self.scroll = lay.scroll;
                                self.list_layout = lay;
                                lay_changed = true;
                            }
                        }
                    } else if self.sb_drag.is_none() && (self.scroll - self.scroll_target).abs() > 0.0 {
                        self.scroll = self.scroll_target;
                        if let Some(s) = self.snap.clone() {
                            let lay = netpanel::Layout::compute(&s.wifi, self.scroll, false);
                            self.scroll = lay.scroll;
                            self.list_layout = lay;
                            lay_changed = true;
                        }
                    }
                    if lay_changed {
                        self.layout = AuxLayout::Net(self.list_layout.clone());
                        dirty = true;
                    }
                }
                if self.sb_drag.is_some() {
                    if self.hover != netpanel::Hover::Scrollbar {
                        self.hover = netpanel::Hover::Scrollbar;
                        dirty = true;
                    }
                } else if let Some((x, y)) = self.cursor_logical() {
                    let ui = self.ui_state();
                    let h = match (&self.layout, self.snap.as_ref()) {
                        (AuxLayout::Net(lay), Some(snap)) => lay.hover_at(x, y, &snap.wifi, &ui),
                        _ => netpanel::Hover::None,
                    };
                    if h != self.hover {
                        self.hover = h;
                        dirty = true;
                    }
                }
            }
            if self.paint_pending {
                dirty = true;
            }
        }
        if self.anim.is_some() {
            self.anim_step(now, blur, cfg.dock.z);
        } else if self.open && (self.last_sigma - blur).abs() > 0.002 {
            self.last_sigma = blur;
            self.fog_k = 1.0;
            if let Some(g) = &self.gfx {
                g.set_backdrop_sigma(blur);
            }
        }
        if self.open && self.anim.is_none() && self.relayout_deferred {
            if let Some(snap) = self.snap.clone() {
                self.relayout(&snap, blur, cfg);
                dirty = true;
            }
        }
        if dirty && self.open {
            self.paint(te, pal);
            self.paint_pending = false;
        }
        dirty && self.open
    }

    fn on_down(&mut self, x: f32, y: f32, te: &TextEngine, pal: &Palette, blur: f32, cfg: &Config) {
        use minicard_cards::netpanel::{self, Page};
        use minicard_core::sysstatus::WifiConnectKind;
        if self.kind != AuxKind::Network {
            return;
        }
        let Some(snap) = self.snap.clone() else { return };
        // 滑动期间禁用按钮点击（避免点到运动中的控件）；目标页决定命中哪一页的控件
        if self.pager.is_animating() {
            return;
        }
        let editing = self.password.is_some();
        let (hover, sb_hit) = {
            let AuxLayout::Net(lay) = &self.layout else { return };
            let ui = self.ui_state();
            (
                lay.hover_at(x, y, &snap.wifi, &ui),
                lay.scrollbar_at(x, y),
            )
        };
        // ── 密码视图：只认显示/隐藏、头部返回、连接；点输入框重置光标闪烁 ──
        if editing && self.pager.target() == Page::Password {
            if self.password.is_none() {
                return;
            }
            match hover {
                netpanel::Hover::PasswordReveal => {
                    if let Some(e) = self.password.as_mut() {
                        e.reveal = !e.reveal;
                    }
                    self.caret_at = Instant::now();
                    self.caret_on = true;
                    self.paint(te, pal);
                }
                netpanel::Hover::PasswordBack => self.back_to_list(te, pal, blur, cfg),
                netpanel::Hover::PasswordSubmit => self.submit_password(te, pal, blur, cfg),
                _ => {
                    self.caret_at = Instant::now();
                    self.caret_on = true;
                    self.paint(te, pal);
                }
            }
            return;
        }
        // ── 列表视图（目标为列表页）──
        match hover {
            // 滚动条优先：拖手柄 / 点轨道翻页（连接中也可滚动看其它网络）
            netpanel::Hover::Scrollbar => {
                self.hover = netpanel::Hover::Scrollbar;
                let Some(hit) = sb_hit else { return };
                match hit {
                    netpanel::ScrollbarHit::Thumb => {
                        self.sb_drag = Some((y, self.scroll));
                        AUX_CAPTURED.store(true, Ordering::Relaxed);
                    }
                    netpanel::ScrollbarHit::PageUp | netpanel::ScrollbarHit::PageDown => {
                        let (page, smax) = (
                            (self.list_layout.rows_view.bottom - self.list_layout.rows_view.top) * 0.9,
                            self.list_layout.scroll_max,
                        );
                        let dir = if matches!(hit, netpanel::ScrollbarHit::PageUp) { -1.0 } else { 1.0 };
                        self.scroll_target = (self.scroll_target + dir * page).clamp(0.0, smax);
                    }
                }
            }
            netpanel::Hover::Refresh => {
                if self
                    .refresh_sent
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
                {
                    self.refresh_sent = Some(Instant::now());
                    let _ = sys_with(|h| h.refresh_wifi());
                }
            }
            netpanel::Hover::Disconnect => {
                let Some(n) = snap.wifi.networks.iter().find(|n| n.connected) else { return };
                if self.pending_wifi.is_none() && self.pending_disconnect.is_none() {
                    self.pending_disconnect = Some((n.ssid.clone(), Instant::now()));
                    self.hover = netpanel::Hover::None;
                    let _ = sys_with(|h| h.disconnect_wifi());
                }
            }
            netpanel::Hover::Row(idx) => {
                let Some(n) = snap.wifi.networks.get(idx) else { return };
                let pending = self.pending_wifi.as_ref().map(|(s, _, _)| s.as_str());
                if !netpanel::row_actionable(n, pending) {
                    return;
                }
                match minicard_core::sysstatus::wifi_connect_kind(n.has_profile, n.secured) {
                    WifiConnectKind::NeedPassword => {
                        // 个人认证：进入密码页（企业认证 hover_at 已判不可点）
                        if minicard_core::sysstatus::wifi_password_supported(n.auth) {
                            self.open_password(n.clone(), te, pal, blur, cfg);
                        }
                    }
                    _ => {
                        // 已保存配置的网络用系统返回的 profile 名连接（用户可改名，不一定等于 SSID）；
                        // 拿不到 profile 名时才退回 SSID；开放无配置网络走发现连接。不换页，原地变「连接中…」。
                        let profile = if n.has_profile {
                            Some(n.profile.as_deref().unwrap_or(n.ssid.as_str()))
                        } else {
                            None
                        };
                        self.pending_wifi = Some((n.ssid.clone(), self.last_seq, Instant::now()));
                        self.hover = netpanel::Hover::None;
                        let _ = sys_with(|h| h.connect_wifi(&n.ssid, profile, n.secured));
                    }
                }
            }
            _ => {}
        }
    }

    /// 进入密码页：记下目标网络与进入前列表滚动位置，目标立即切到密码页；
    /// 启动 0→1 分页（列表左滑出、密码页从右滑入），高度与水平进度共用同一条 240ms ease-out cubic。
    fn open_password(
        &mut self,
        net: minicard_core::sysstatus::WifiNetwork,
        _te: &TextEngine,
        _pal: &Palette,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        let Some(snap) = self.snap.clone() else { return };
        if self.password.is_some() {
            return;
        }
        // 进入前列表滚动位置：返回 / 提交后恢复
        self.scroll_saved = Some((self.scroll, self.scroll_target));
        self.form_ghost = None;
        self.password = Some(netpanel::PasswordEdit {
            ssid: net.ssid.clone(),
            password: String::new(),
            reveal: false,
            error: None,
        });
        self.password_target = Some(net.clone());
        self.hover = netpanel::Hover::None;
        self.sb_drag = None;
        self.caret_on = true;
        self.caret_at = Instant::now();
        // 目标页立刻切到密码页（键盘输入自此刻起接受；滑动期间点击禁用）
        self.layout = AuxLayout::Net(netpanel::Layout::compute(&snap.wifi, 0.0, true));
        // 折返起点 = 当前屏幕上真正显示的高度（取整后的窗高），保证不跳
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::Password);
        // 分页第一帧的 dt 从「开始换页此刻」起算：空闲时主循环可能隔了几十毫秒才被点击唤醒，
        // 若把这段睡眠算进 240ms 缓动，第一帧就会直接跳过 20%+ 进度（高度/位移跳一大格）。
        self.last_tick = Instant::now();
        self.paint_pending = true;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if aux_trace() {
            minicard_shell::mlog!(
                "状态面板：进入密码页 ssid={} hwnd={:?} from_h={:.2} pos={:.3}",
                net.ssid,
                self.hwnd.0,
                self.page_from_h,
                self.pager.position()
            );
        }
    }

    /// 返回列表（头部返回箭头 / Esc / 提交成功）：立即丢弃活动密码（暂存一份仅供滑出动画绘制），
    /// 恢复进入前列表滚动位置；启动 1→0（密码页右滑出、列表从左滑回）。
    fn back_to_list(&mut self, _te: &TextEngine, _pal: &Palette, _blur: f32, _cfg: &Config) {
        use minicard_cards::netpanel::{self, Page};
        if self.password.is_none() && self.pager.target() != Page::Password {
            return;
        }
        self.form_ghost = self.password.take();
        self.password_target = None;
        if let Some((sc, st)) = self.scroll_saved.take() {
            self.scroll = sc;
            self.scroll_target = st;
        }
        self.hover = netpanel::Hover::None;
        self.sb_drag = None;
        self.caret_on = true;
        if let Some(snap) = self.snap.clone() {
            let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
            self.scroll = list.scroll;
            self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
            self.list_layout = list.clone();
            self.layout = AuxLayout::Net(list);
        }
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::List);
        // 折返段同样从此刻重新计 dt（不把空闲睡眠算进第一帧）
        self.last_tick = Instant::now();
        self.paint_pending = true;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if aux_trace() {
            minicard_shell::mlog!(
                "状态面板：返回列表（丢弃密码）hwnd={:?} from_h={:.2} pos={:.3} target={:?}",
                self.hwnd.0,
                self.page_from_h,
                self.pager.position(),
                self.pager.target()
            );
        }
    }

    /// 提交密码：先在本地校验格式；失败留在密码页显示错误行（固定高度，不换页）。
    /// 通过后关闭密码视图、记 pending、发命令，并启动 1→0 回列表在对应行显示「连接中…」。
    /// 密码明文不写日志、不进快照；失败提示只来自本地校验或 worker 的固定文案。
    fn submit_password(&mut self, _te: &TextEngine, _pal: &Palette, _blur: f32, _cfg: &Config) {
        use minicard_cards::netpanel::{self, Page};
        let (Some(edit), Some(target)) = (self.password.as_ref(), self.password_target.as_ref()) else {
            return;
        };
        let password = edit.password.clone();
        let ssid = target.ssid.clone();
        let auth = target.auth;
        let cipher = target.cipher;
        if let Err(msg) = minicard_core::sysstatus::validate_wifi_password(&password, auth) {
            if let Some(e) = self.password.as_mut() {
                e.error = Some(msg.to_string());
            }
            self.caret_on = true;
            self.caret_at = Instant::now();
            self.paint_pending = true;
            return;
        }
        let Some(snap) = self.snap.clone() else { return };
        self.form_ghost = self.password.take();
        self.password_target = None;
        self.pending_wifi = Some((ssid.clone(), self.last_seq, Instant::now()));
        self.hover = netpanel::Hover::None;
        self.caret_on = true;
        let _ = sys_with(|h| h.connect_wifi_with_password(&ssid, &password, auth, cipher));
        drop(password);
        if let Some((sc, st)) = self.scroll_saved.take() {
            self.scroll = sc;
            self.scroll_target = st;
        }
        let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
        self.scroll = list.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
        self.list_layout = list.clone();
        self.layout = AuxLayout::Net(list);
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::List);
        self.last_tick = Instant::now();
        self.paint_pending = true;
        minicard_shell::mlog!(
            "状态面板：密码已提交，回到列表显示连接中 hwnd={:?} from_h={:.2}",
            self.hwnd.0,
            self.page_from_h
        );
    }

    /// 密码输入：只收可打印 ASCII；超长/非 ASCII 给固定提示并保留原输入。
    fn on_char(&mut self, code: u32, te: &TextEngine, pal: &Palette) {
        if self.password.is_none() || code < 0x20 || code == 0x7f {
            return;
        }
        let Some(ch) = char::from_u32(code) else { return };
        if let Some(edit) = self.password.as_mut() {
            if !(ch.is_ascii() && !ch.is_ascii_control()) {
                edit.error = Some("仅支持英文、数字和符号".into());
            } else if edit.password.len() >= 64 {
                edit.error = Some("密码最多 63 位".into());
            } else {
                edit.password.push(ch);
                edit.error = None;
            }
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    fn on_backspace(&mut self, te: &TextEngine, pal: &Palette) {
        let Some(edit) = self.password.as_mut() else { return };
        if edit.password.pop().is_some() {
            edit.error = None;
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    /// 粘贴：去掉换行等控制符后按字符追加；超长截到 64 位并提示，非 ASCII 不写入。
    fn on_paste(&mut self, text: &str, te: &TextEngine, pal: &Palette) {
        let Some(edit) = self.password.as_mut() else { return };
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        if !clean.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
            edit.error = Some("仅支持英文、数字和符号".into());
        } else {
            let mut overflow = false;
            for ch in clean.chars() {
                if edit.password.len() >= 64 {
                    overflow = true;
                    break;
                }
                edit.password.push(ch);
            }
            edit.error = if overflow { Some("密码最多 63 位".into()) } else { None };
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    fn on_enter(&mut self, te: &TextEngine, pal: &Palette, blur: f32, cfg: &Config) {
        if self.password.is_some() {
            self.submit_password(te, pal, blur, cfg);
        }
    }

    fn on_move(&mut self, _x: f32, y: f32) {
        use minicard_cards::audiopanel as ap;
        use minicard_cards::netpanel;
        if self.kind != AuxKind::Network {
            return;
        }
        let Some((y0, scroll0)) = self.sb_drag else { return };
        let AuxLayout::Net(lay) = &self.layout else { return };
        let rv = lay.rows_view;
        let vh = rv.bottom - rv.top;
        let th_h = lay.scroll_thumb.map(|t| t.bottom - t.top).unwrap_or(vh);
        let v = ap::scrollbar_drag_scroll(scroll0, y0, y, lay.scroll_max, vh, th_h);
        self.scroll_target = v;
        self.scroll = v;
        if let Some(snap) = self.snap.clone() {
            let l2 = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
            self.scroll = l2.scroll;
            self.scroll_target = l2.scroll;
            self.list_layout = l2.clone();
            self.layout = AuxLayout::Net(l2);
        }
    }

    fn on_up(&mut self) {
        self.sb_drag = None;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
    }

    fn on_wheel(&mut self, delta: i32) {
        use minicard_cards::netpanel::Page;
        if self.kind != AuxKind::Network
            || self.password.is_some()
            || self.pager.is_animating()
            || self.pager.target() != Page::List
        {
            return;
        }
        let smax = self.list_layout.scroll_max;
        let step = if delta > 0 { -90.0 } else { 90.0 };
        self.scroll_target = (self.scroll_target + step).clamp(0.0, smax);
    }
}

/// 四个弹层统一跟随当前帧 Dock（主循环在 Dock 画完/算完当前帧几何之后、各面板 tick 之前调）。
///
/// 只做纯搬窗：目标不同才 `SetWindowPos(SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE)`，同步弹入锚点
/// 与面板记录的锚点投放；不重画内容、不激活、不抢焦点。锚点消失/被禁用时对应弹层正常收起
/// （通知走 panel_hide、交互弹层走 hide() 归还焦点），不牵连其它弹层。
fn follow_overlays(
    wins: &mut [CardWin],
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    origin: (i32, i32),
    dock_dpi: f32,
    geo: &minicard_cards::dock::Geo,
    work: OverlayWork,
) {
    // 通知面板（常驻隐藏窗，不抢焦点）
    if let Some(win) = wins.iter_mut().find(|w| w.panel) {
        let active = PANEL_OPEN.load(Ordering::Relaxed) || win.panel_anim.is_some();
        if active {
            match dock_overlay::place_at(OverlayAnchor::Notify, origin, dock_dpi, geo, work) {
                Some(place) => {
                    let rect = place.rect(win.w, win.h);
                    let mut wr = RECT::default();
                    let ok = unsafe { GetWindowRect(win.hwnd, &mut wr).is_ok() };
                    if ok && (wr.left != rect.x || wr.top != rect.y) {
                        unsafe {
                            let _ = SetWindowPos(
                                win.hwnd,
                                None,
                                rect.x,
                                rect.y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        if overlay_trace() {
                            minicard_shell::mlog!(
                                "overlay trace: notify follow hwnd={:?} -> ({},{})",
                                win.hwnd.0,
                                rect.x,
                                rect.y
                            );
                        }
                    }
                    win.panel_anchor = rect.anchor;
                }
                None => {
                    if PANEL_OPEN.load(Ordering::Relaxed) {
                        panel_hide(wins);
                    }
                }
            }
        }
    }
    // 音频面板
    if let Some(ap) = audio_panel.as_mut() {
        ap.follow(dock_overlay::place_at(
            OverlayAnchor::Audio,
            origin,
            dock_dpi,
            geo,
            work,
        ));
    }
    // 网络 / 电量共用窗：按当前打开页对应锚点
    if let Some(aux) = aux_panel.as_mut() {
        let anchor = match aux.kind {
            AuxKind::Network => OverlayAnchor::Network,
            AuxKind::Battery => OverlayAnchor::Battery,
        };
        aux.follow(dock_overlay::place_at(anchor, origin, dock_dpi, geo, work));
    }
}

/// 读系统剪贴板的 Unicode 文本（密码框 Ctrl+V 用）。失败/非文本返回 None。
fn clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            // CF_UNICODETEXT = 13
            let h = GetClipboardData(13).ok()?;
            let hglobal = HGLOBAL(h.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let max_units = GlobalSize(hglobal) / 2;
            let mut len = 0usize;
            while len < max_units && *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hglobal);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn poll_ticker(cfg: &Config, now: Instant) -> bool {
    if !notify_enabled() {
        *LAST_NOTIFY_ID.lock().unwrap() = None;
        if TICKER.lock().unwrap().take().is_some() {
            TICKER_VISIBLE.store(false, Ordering::Relaxed);
        }
        return false;
    }
    let due = {
        let mut g = NEXT_NOTIFY_CHECK.lock().unwrap();
        match *g {
            Some(t) if now < t => false,
            _ => {
                *g = Some(now + Duration::from_millis(400));
                true
            }
        }
    };
    if !due {
        return false;
    }
    let snap = notify_service().snapshot();
    let top = snap.items.first().cloned();
    let mut last = LAST_NOTIFY_ID.lock().unwrap();
    let prev = *last;
    *last = top.as_ref().map(|i| i.id);
    if let (Some(prev), Some(item)) = (prev, top) {
        if item.id != prev && item.unread {
            // 同一条已经在提醒里就不重播（新快照每 500ms 会重复给同一个 top id）
            if TICKER.lock().unwrap().as_ref().is_some_and(|st| st.item_id == item.id) {
                return false;
            }
            // 面板开着时不再弹（面板里已经能看到）；关着才探头
            if PANEL_OPEN.load(Ordering::Relaxed) {
                return false;
            }
            let icon_idx = dock_item_for_app(&cfg.dock.items, &item.app);
            let mut tk = TICKER.lock().unwrap();
            *tk = Some(TickerState {
                item_id: item.id,
                meta: format!("{} · 刚刚", item.app),
                title: item.title.clone(),
                body: item.body.clone(),
                icon_idx,
                until: now + Duration::from_secs(4),
                a: 0.0,
                target: 1.0,
            });
            TICKER_VISIBLE.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// ticker 每帧推进：到点淡出、鼠标压着就续命；完全退场后清掉。
fn tick_ticker(now: Instant, dt: f32, hover: bool) {
    let mut guard = TICKER.lock().unwrap();
    let Some(st) = guard.as_mut() else { return };
    if hover {
        st.until = now + Duration::from_millis(800);
    }
    if now >= st.until {
        st.target = 0.0;
    }
    st.a = approach(st.a, st.target, dt, 0.06);
    if st.target <= 0.0 && st.a <= 0.02 {
        *guard = None;
        TICKER_VISIBLE.store(false, Ordering::Relaxed);
    }
}

/// 建一张桌面卡窗口。
///
/// 启动建窗与 config 热载「新启用一张卡」共用这一份，避免两套初始化漂移。
/// 返回的 `CardWin` 已经显示、已经写进 `PINNED`；失败时已销毁半成品窗口。
#[allow(clippy::too_many_arguments)]
unsafe fn create_card_window(
    cfg: &Config,
    cfg_idx: usize,
    card: &config::CardInstance,
    blur: f32,
    topmost: bool,
    cls: PCWSTR,
    hinst: HINSTANCE,
    dpi_sys: f32,
    wshared: &wx::SharedWeather,
    timing_seen: &mut Vec<(u32, &'static str)>,
) -> Result<CardWin> {
    let (win_w, win_h) = (card.size[0], card.size[1]);
    let w_px = (win_w * dpi_sys / 96.0).round() as i32;
    let h_px = (win_h * dpi_sys / 96.0).round() as i32;
    let z = if topmost {
        minicard_core::config::ZOrder::Top
    } else {
        cfg.settings.z_order
    };
    let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    if matches!(z, minicard_core::config::ZOrder::Top) {
        ex |= WS_EX_TOPMOST;
    }
    let title: Vec<u16> = format!("MiniCardLive · {:?}", card.kind)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = CreateWindowExW(
        ex,
        cls,
        PCWSTR(title.as_ptr()),
        WS_POPUP,
        card.pos[0].round() as i32,
        card.pos[1].round() as i32,
        w_px,
        h_px,
        None,
        None,
        Some(hinst),
        None,
    )?;
    let dpi = {
        let d = GetDpiForWindow(hwnd);
        if d == 0 {
            dpi_sys as u32
        } else {
            d
        }
    } as f32;
    let gfx = match new_card_gfx(
        hwnd,
        win_w,
        win_h,
        dpi,
        card.kind,
        blur,
        glass_backdrop_mode(cfg.settings.theme),
    ) {
        Ok(g) => g,
        Err(e) => {
            let _ = DestroyWindow(hwnd);
            return Err(e);
        }
    };

    let now = Instant::now();
    let state = match card.kind {
        CardKind::Performance => State::Perf {
            show_gpu: card.show_gpu,
            tweens: [
                net::Tween::with_ms(0.0, 0.0, now, 950.0),
                net::Tween::with_ms(0.0, 0.0, now, 950.0),
                net::Tween::with_ms(0.0, 0.0, now, 950.0),
            ],
        },
        CardKind::Disks => State::Disks { warn90: card.warn90 },
        CardKind::Clock => {
            let mut c = clock::Clock::new();
            let (_, _, _, hh, mm, _) = now_parts();
            c.snap(hh, mm);
            State::Clock(c)
        }
        CardKind::NetRate => State::Net(net::NetState::new(0.0, 0.0, now)),
        CardKind::Pomodoro => State::Pomo(pomo_from_state(cfg.pomodoro.as_ref(), now)),
        CardKind::Todo => State::Todo(todo_items(&card.todo)),
        CardKind::Weather => State::Weather {
            // 初值就取当前快照的 at：首次绘制之后只有「换了一版」才触发额外重绘
            seen_at: wshared
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.at)
                .unwrap_or(i64::MIN),
        },
        CardKind::Music => State::Music {
            cover: None,
            prev: None,
            flip_t0: None,
            flip_dir: 1.0,
            flip_dir_run: 1.0,
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            demo_t0: None,
            plan: music::FlipPlan::new(),
            bad_cover: None,
        },
        CardKind::Calendar => {
            let (y, m, d, _, _, _) = now_parts();
            State::Calendar(calendar_of(y, m, d), 0, d)
        },
        CardKind::Notify => State::Notify {
            motion: notify_card::Motion::new(),
            show_body: cfg.settings.notify_show_body,
            per_app: cfg.settings.notify_max_per_app.clamp(1, 3) as usize,
            clear_armed: None,
        },
    };
    // Desktop 档：插到 Progman/WorkerW 锚点正上方（被普通窗口压住 = 与真卡同层）
    if matches!(z, minicard_core::config::ZOrder::Desktop) {
        if let Err(e) = minicard_shell::desktop::insert_above_desktop(hwnd) {
            minicard_shell::mlog!("桌面层插入失败: {e:?}");
        }
    }
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    PINNED.lock().unwrap().push((hwnd.0 as isize, card.pinned));
    // 显示同步：按这张卡所在显示器探测刷新率（多屏可以不同档）
    let timing = crate::display::detect(hwnd);
    log_timing_once(&timing, timing_seen);
    Ok(CardWin {
        hwnd,
        gfx: Some(gfx),
        kind: card.kind,
        w: win_w,
        h: win_h,
        state,
        panel: false,
        panel_anim: None,
        panel_sigma: 0.0,
        panel_bd_last: (1.0, 1.0),
        panel_anchor: (0.0, 0.0),
        panel_bd_anchor: (0.0, 0.0),
        next_draw: Instant::now(),
        refresh: Duration::from_millis(card.refresh_ms.clamp(200, 60_000)),
        timing,
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        fps: FpsProbe::enabled().then(FpsProbe::new),
        id: card.id.clone(),
        cfg_idx,
        dpi,
        cover_at: Instant::now(),
        covered: false,
        draw_err: None,
    })
}

/// 把每个卡窗的 `cfg_idx` 按 `id` 对到当前 config。
///
/// config 增删卡会移动后续下标；窗口必须按 id 认卡，否则「写回 pinned/pos/refresh」
/// 会落到别的卡上（2026-12-10 起卡窗可以热增删）。
fn remap_cfg_idx(wins: &mut [CardWin], cfg: &Config) {
    for w in wins.iter_mut().filter(|w| !w.panel) {
        if let Some((idx, _)) = cfg.cards.iter().enumerate().find(|(_, c)| c.id == w.id) {
            w.cfg_idx = idx;
        }
    }
}

/// config 热载：让卡窗集合与 `cfg.cards` 里「启用且需要独立窗」的卡对齐。
///
/// 只增删差集、按 `id` 对齐：桌面卡片页「显示在桌面」的显隐意图
/// 改的是同一条 config，绘制进程下一拍就补/撤对应窗口。
///
/// **不能退化成重启进程**：2026-12-10 用户反馈点一下开关「所有卡消失一下」——旧实现
/// 在 `sync_cards` 里 stop+spawn，全部窗口重建期间桌面是空的。这里只动变化的那几张。
#[allow(clippy::too_many_arguments)]
unsafe fn reconcile_card_windows(
    wins: &mut Vec<CardWin>,
    cfg: &Config,
    blur: f32,
    topmost: bool,
    cls: PCWSTR,
    hinst: HINSTANCE,
    dpi_sys: f32,
    wshared: &wx::SharedWeather,
    timing_seen: &mut Vec<(u32, &'static str)>,
) {
    let dock_notify = dock_notify_integrated(cfg);
    let desired: Vec<(usize, &config::CardInstance)> = cfg
        .cards
        .iter()
        .enumerate()
        .filter(|(_, c)| c.enabled && !(dock_notify && c.kind == CardKind::Notify))
        .collect();

    let unchanged = desired.len() == wins.iter().filter(|w| !w.panel).count()
        && desired
            .iter()
            .all(|(_, c)| wins.iter().any(|w| !w.panel && w.id == c.id));
    if unchanged {
        // 只重排下标（config 里卡片的顺序可能变了：删中间一张、再加一张）。
        remap_cfg_idx(wins, cfg);
        return;
    }

    // 先撤掉不再需要显示的卡（按 id 判断，不按 index）。
    let mut i = 0;
    while i < wins.len() {
        if wins[i].panel || desired.iter().any(|(_, c)| c.id == wins[i].id) {
            i += 1;
            continue;
        }
        let dead = wins.remove(i);
        PINNED
            .lock()
            .unwrap()
            .retain(|(h, _)| *h != dead.hwnd.0 as isize);
        // 先放掉 Gfx（WUC 合成目标绑在 HWND 上）再销毁窗口，避免对已销毁窗口做合成清理。
        let (dead_hwnd, dead_id, dead_kind) = (dead.hwnd, dead.id.clone(), dead.kind);
        drop(dead);
        let _ = DestroyWindow(dead_hwnd);
        minicard_shell::mlog!("config 热载：撤下卡片窗 {dead_id} ({dead_kind:?})");
    }

    // 再补上新启用的；同时按 id 修正已有窗口的 cfg_idx。
    for (idx, card) in desired {
        if let Some(w) = wins.iter_mut().find(|w| !w.panel && w.id == card.id) {
            w.cfg_idx = idx;
            continue;
        }
        match create_card_window(
            cfg, idx, card, blur, topmost, cls, hinst, dpi_sys, wshared, timing_seen,
        ) {
            Ok(w) => {
                minicard_shell::mlog!("config 热载：补上卡片窗 {} ({:?})", w.id, w.kind);
                wins.push(w);
            }
            Err(e) => minicard_shell::mlog!(
                "config 热载：补卡片窗失败 {:?} ({:?}): {e:?}",
                card.id,
                card.kind
            ),
        }
    }

    // 拖拽中的窗口被撤掉：清掉拖拽态，别让 SetCapture 留在一个已销毁的 HWND 上。
    let dragging_gone = DRAG
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|d| !wins.iter().any(|w| w.hwnd.0 as isize == d.hwnd));
    if dragging_gone {
        *DRAG.lock().unwrap() = None;
        let _ = ReleaseCapture();
        crate::guide::hide();
    }
}

/// `MC_DOCK_RM=<index>` 验收钩子：启动满 2 秒后只移除一次指定 Dock 条目。
///
/// 缺失、非法或越界下标不算一次有效触发；一旦成功选中下标，`done` 保证后续帧不再删条目。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dock_rm_index(
    raw: Option<&str>,
    elapsed_s: f32,
    done: &AtomicBool,
    item_count: usize,
) -> Option<usize> {
    if elapsed_s <= 2.0 {
        return None;
    }
    let i = raw?.parse::<usize>().ok()?;
    if i >= item_count {
        return None;
    }
    if done
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }
    Some(i)
}

pub fn run(
    mut cfg: Config,
    te: Arc<TextEngine>,
    pal_in: Palette,
    blur_in: f32,
    topmost: bool,
    exit_after: Option<u64>,
) -> Result<()> {
    // 热载用：强调色/主题/玻璃厚度改完不必重启绘制进程
    let mut pal = pal_in;
    let mut blur = blur_in;
    // 玻璃厚度 / 模糊的「当前值 → 目标值」补间：设置页滑块现在以 ~20Hz 流式写 config，
    // 原生进程不再一帧跳到新值（用户说的「卡片一帧变化」），而是按帧追过去。
    let mut glass_target = cfg.settings.glass_alpha as f32;
    let mut glass_cur = glass_target;
    let mut blur_target = cfg.settings.glass_blur as f32;
    let mut tween_t0: Option<Instant> = None;
    // 通知卡总开关：关着时即使 config 里有通知卡，也不启动轮询
    set_notify_enabled(notify_wanted(&cfg));
    // 验收钩子 `MC_TEST_DRAW_ERR=1`：让第一张要画的卡下一次绘制失败一次（见 `draw_one`）。
    // 只在启动时读一次环境变量；不设时后面每帧只是一次 Relaxed 原子读，行为与以前一致。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if std::env::var_os("MC_TEST_DRAW_ERR").is_some() {
        TEST_DRAW_ERR.store(true, Ordering::Relaxed);
    }
    // 层级以 config 的 z_order 为准；`--live-topmost` 只是取证覆盖
    let z = if topmost {
        minicard_core::config::ZOrder::Top
    } else {
        cfg.settings.z_order
    };
    minicard_shell::mlog!("live：层级 {:?}", z);

    // 单实例：两个 live 叠在同一位置时，点击会落到「上面那个进程」的窗口上，
    // 排查起来像「点了没反应」。用命名互斥量挡掉。
    {
        use windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        use windows::Win32::System::Threading::CreateMutexW;
        // 取证/沙箱实例可用 MC_LIVE_INSTANCE=<后缀> 起第二份，不动用户正在跑的 live；
        // 生产不设该变量 → 名字与以前完全一致。
        let mut instance = "MiniCardNativeLiveSingleInstance".to_owned();
        if let Ok(suffix) = std::env::var("MC_LIVE_INSTANCE") {
            let suffix = suffix.trim();
            if !suffix.is_empty() {
                instance.push('-');
                instance.push_str(suffix);
            }
        }
        let name: Vec<u16> = instance.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe { CreateMutexW(None, true, windows::core::PCWSTR(name.as_ptr())) };
        match h {
            Ok(m) => {
                if windows::core::Error::from_thread().code() == ERROR_ALREADY_EXISTS.to_hresult() {
                    let _ = unsafe { windows::Win32::Foundation::CloseHandle(m) };
                    minicard_shell::mlog!("已有 live 实例在跑，退出");
                    return Ok(());
                }
                // 句柄故意不关（HANDLE 没有 Drop），进程退出时由系统释放
                let _keep = m;
            }
            Err(e) => minicard_shell::mlog!("单实例互斥量创建失败: {e:?}"),
        }
    }

    // 启动清理：点通知时会把系统通知库拷到 `%TEMP%\minicard-wpn-<pid>-<stamp>`，正常读完即删；
    // 进程崩在点击路径才会残留。这里顺手清掉超过 1 小时的（正在点的那份 mtime 是新的，不动）。
    let stale = minicard_core::notify_launch::cleanup_stale_temp(Duration::from_secs(3600));
    if stale > 0 {
        minicard_shell::mlog!("启动清理：删掉 {stale} 个残留的临时通知库目录");
    }

    let snap: SharedSnap = data::spawn_sampler();
    let wshared = wx::SharedWeather::default();
    wx::seed(&wshared);
    // 天气：起一个刷新线程。以前只有 `seed` —— 卡上那张是启动那一刻的缓存，一整天不动。
    // 现在：城市改了立刻刷，否则 10 分钟一轮（失败 30 秒后重试）。
    {
        let ws = wshared.clone();
        std::thread::spawn(move || {
            let mut seen = String::new();
            let mut last = Instant::now() - Duration::from_secs(3600);
            loop {
                let cfg = Config::load();
                let city = cfg.settings.weather_city.clone();
                let city_changed = city != seen;
                let due = last.elapsed() >= Duration::from_secs(600);
                if city_changed || due {
                    match wx::refresh_local(&ws) {
                        Ok(s) => {
                            seen = city;
                            last = Instant::now();
                            if s.days.is_empty() {
                                minicard_shell::mlog!(
                                    "天气已刷新：{} {}°（三日预报为空，源不可达）",
                                    s.city,
                                    s.temp
                                );
                            } else {
                                minicard_shell::mlog!(
                                    "天气已刷新：{} {}° 预报 {} 天",
                                    s.city,
                                    s.temp,
                                    s.days.len()
                                );
                            }
                        }
                        Err(e) => {
                            last = Instant::now() - Duration::from_secs(570);
                            minicard_shell::mlog!("天气刷新失败: {e}");
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }

    // SMTC 音乐：core 的 Sampler 每拍更新内部快照，这里只负责起线程 + 读。
    // 音乐卡不可见时降到 5s 一拍（SMTC 的 WinRT 查询不便宜）；200ms 一片的短睡保证
    // 「切回桌面」那拍 200ms 内就补一次，不会挂着上一首。
    std::thread::spawn(|| {
        let mut s = media::Sampler::new();
        let mut last = Instant::now() - Duration::from_secs(60);
        loop {
            let visible = minicard_core::util::kind_visible(CardKind::Music);
            let interval = if visible {
                Duration::from_millis(media::TICK_MS)
            } else {
                Duration::from_secs(5)
            };
            if last.elapsed() >= interval {
                let _ = s.tick();
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let cls = w!("MiniCardNativeLive");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            minicard_shell::mlog!(
                "RegisterClassW 失败: {:?}",
                windows::core::Error::from_thread()
            );
            return Err(windows::core::Error::from_thread());
        }
        let dpi_sys = GetDpiForSystem() as f32;
        // 通知融合进 Dock 时，不再单建通知卡窗（改由贴靠面板承载）
        let dock_notify = dock_notify_integrated(&cfg);
        let mut wins: Vec<CardWin> = Vec::new();
        // 启动日志去重：同一档刷新率只打一行（多屏不同档才各打一行）
        let mut timing_seen: Vec<(u32, &'static str)> = Vec::new();
        for (cfg_idx, card) in cfg
            .cards
            .iter()
            .enumerate()
            .filter(|(_, c)| c.enabled && !(dock_notify && c.kind == CardKind::Notify))
        {
            let (win_w, win_h) = (card.size[0], card.size[1]);
            let w_px = (win_w * dpi_sys / 96.0).round() as i32;
            let h_px = (win_h * dpi_sys / 96.0).round() as i32;
            let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            if matches!(z, minicard_core::config::ZOrder::Top) {
                ex |= WS_EX_TOPMOST;
            }
            let title: Vec<u16> = format!("MiniCardLive · {:?}", card.kind)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let hwnd = CreateWindowExW(
                ex,
                cls,
                windows::core::PCWSTR(title.as_ptr()),
                WS_POPUP,
                card.pos[0].round() as i32,
                card.pos[1].round() as i32,
                w_px,
                h_px,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;
            let dpi = {
                let d = GetDpiForWindow(hwnd);
                if d == 0 {
                    dpi_sys as u32
                } else {
                    d
                }
            } as f32;
            let gfx = new_card_gfx(
                hwnd,
                win_w,
                win_h,
                dpi,
                card.kind,
                blur,
                glass_backdrop_mode(cfg.settings.theme),
            )?;

            // 玻璃缓存：建窗后由 reslice 一次切好（固定 pad + 1/6 降采样），
            // 之后模糊滑条逐帧只糊小图，不再重切壁纸（见 reblur）。

            let now = Instant::now();
            let state = match card.kind {
                CardKind::Performance => State::Perf {
                    show_gpu: card.show_gpu,
                    tweens: [
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                    ],
                },
                CardKind::Disks => State::Disks { warn90: card.warn90 },
                CardKind::Clock => {
                    let mut c = clock::Clock::new();
                    let (_, _, _, hh, mm, _) = now_parts();
                    c.snap(hh, mm);
                    State::Clock(c)
                }
                CardKind::NetRate => State::Net(net::NetState::new(0.0, 0.0, now)),
                CardKind::Pomodoro => State::Pomo(pomo_from_state(cfg.pomodoro.as_ref(), now)),
                CardKind::Todo => State::Todo(todo_items(&card.todo)),
                CardKind::Weather => State::Weather {
                    // 初值就取当前快照的 at：首次绘制之后只有「换了一版」才触发额外重绘
                    seen_at: wshared
                        .read()
                        .unwrap()
                        .as_ref()
                        .map(|s| s.at)
                        .unwrap_or(i64::MIN),
                },
                CardKind::Music => State::Music {
                    cover: None,
                    prev: None,
                    flip_t0: None,
                    flip_dir: 1.0,
                    flip_dir_run: 1.0,
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    demo_t0: None,
                    plan: music::FlipPlan::new(),
                    bad_cover: None,
                },
                CardKind::Calendar => {
                    let (y, m, d, _, _, _) = now_parts();
                    State::Calendar(calendar_of(y, m, d), 0, d)
                }
                CardKind::Notify => State::Notify {
                    motion: notify_card::Motion::new(),
                    show_body: cfg.settings.notify_show_body,
                    per_app: cfg.settings.notify_max_per_app.clamp(1, 3) as usize,
                    clear_armed: None,
                },
            };
            // Desktop 档：插到 Progman/WorkerW 锚点正上方（被普通窗口压住 = 与真卡同层）
            if matches!(z, minicard_core::config::ZOrder::Desktop) {
                if let Err(e) = minicard_shell::desktop::insert_above_desktop(hwnd) {
                    minicard_shell::mlog!("桌面层插入失败: {e:?}");
                }
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            PINNED.lock().unwrap().push((hwnd.0 as isize, card.pinned));
            // 显示同步：按这张卡所在显示器探测刷新率（多屏可以不同档）
            let timing = crate::display::detect(hwnd);
            log_timing_once(&timing, &mut timing_seen);
            wins.push(CardWin {
                hwnd,
                gfx: Some(gfx),
                kind: card.kind,
                w: win_w,
                h: win_h,
                state,
                panel: false,
                panel_anim: None,
                panel_sigma: 0.0,
                panel_bd_last: (1.0, 1.0),
                panel_anchor: (0.0, 0.0),
                panel_bd_anchor: (0.0, 0.0),
                next_draw: Instant::now(),
                refresh: Duration::from_millis(card.refresh_ms.clamp(200, 60_000)),
                timing,
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                fps: FpsProbe::enabled().then(FpsProbe::new),
                id: card.id.clone(),
                cfg_idx,
                dpi,
                cover_at: Instant::now(),
                covered: false,
                draw_err: None,
            });
        }
        // 磁吸参数 + 辅助线窗口
        SNAP_ON.store(cfg.settings.snap_on_drag, std::sync::atomic::Ordering::Relaxed);
        SNAP_GAP.store(cfg.settings.card_gap.round() as i32, std::sync::atomic::Ordering::Relaxed);
        let _ = crate::guide::ensure_overlay();
        // ── Dock 自绘（唯一路径：dock.enabled） ──
        minicard_shell::mlog!(
            "dock 配置：enabled={} items={} 配置目录={:?}",
            cfg.dock.enabled,
            cfg.dock.items.len(),
            minicard_core::config::dir()
        );
        let mut dock_win: Option<DockWin> = None;
        if cfg.dock.enabled {
            let d = cfg.dock.clone();
            // 状态格按当前采样解析（首次采样未落时电量槽先不占位，落了再由帧内对齐重建一次）
            if d.sys_audio || d.sys_network || d.sys_battery {
                sys_init();
            }
            let dk = minicard_cards::dock::Tokens::dock_with_power(&d, &sys_power());
            let w_px = (dk.w * dpi_sys / 96.0).round() as i32;
            let h_px = (dk.h * dpi_sys / 96.0).round() as i32;
            // 窗口 = 条 + 两侧预留（悬停外扩）/ 条高 + 顶部预留（气泡、菜单）；
            // `d.y` 的口径是「虚拟 92 框的上边缘」= 条顶 − 28（与外壳 dock_window_rect 一致）
            let x = (d.cx - dk.w / 2.0).round() as i32;
            let y = (d.y + minicard_core::config::Dock::MARGIN - dk.top).round() as i32;
            // 0.1.7 智能避让：Dock 恒置顶；旧的 dock.z 只保留配置兼容，不再参与运行时层级。
            let ex = WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST;
            let title: Vec<u16> = "MiniCardLive · Dock"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            match CreateWindowExW(
                ex,
                cls,
                windows::core::PCWSTR(title.as_ptr()),
                WS_POPUP,
                x,
                y,
                w_px,
                h_px,
                None,
                None,
                Some(hinst.into()),
                None,
            ) {
                Ok(hwnd) => {
                    let dpi = {
                        let d = GetDpiForWindow(hwnd);
                        if d == 0 { dpi_sys as u32 } else { d }
                    } as f32;
                    let w_p = (dk.w * dpi / 96.0).round() as u32;
                    let h_p = (dk.h * dpi / 96.0).round() as u32;
                    // 背板先不显示：Dock 的玻璃只盖「条」，等下面算出条的几何再交给合成器
                    let mut gfx = Gfx::new_scaled_with_backdrop_mode(
                        hwnd,
                        w_p,
                        h_p,
                        dpi,
                        minicard_cards::dock::RADIUS,
                        ss_factor(),
                        None,
                        glass_backdrop_mode(cfg.settings.theme),
                    )?;
                    gfx.text_dx = 0.0;
                    gfx.set_backdrop_sigma(blur);
                    {
                        let geo0 = dk.geo(&d, None, 0.0);
                        gfx.set_backdrop_dip(
                            geo0.bar.left,
                            geo0.bar.top,
                            geo0.bar.right - geo0.bar.left,
                            geo0.bar.bottom - geo0.bar.top,
                            dk.radius,
                        );
                    }
                    // 图标：与外壳同一套缓存命名；内置回收站取系统回收站图标（满桶/空桶随当前状态）
                    let mut icons: Vec<Option<ID2D1Bitmap1>> = Vec::new();
                    for it in &d.items {
                        icons.push(dock_item_bitmap(&gfx, it));
                    }
                    let now0 = Instant::now();
                    let mon = autohide::monitor_rects(hwnd)
                        .map(|(m, _)| m)
                        .unwrap_or_else(|| autohide::PixelRect::new(x, y, x + w_px, y + h_px));
                    *DOCK_ORIGIN.lock().unwrap() = Some((x, y, dpi));
                    let dk_dpi = dpi;
                    let timing = crate::display::detect(hwnd);
                    log_timing_once(&timing, &mut timing_seen);
                    let mut dw = DockWin {
                        hwnd,
                        gfx: Some(gfx),
                        t: dk,
                        icons,
                        origin: (x, y),
                        dpi: dk_dpi,
                        timing,
                        px: dk.w / 2.0,
                        ease: 0.0,
                        ease_v: 0.0,
                        ease_to: 0.0,
                        last_sig: 0,
                        next_draw: Instant::now(),
                        next_paint: Instant::now(),
                        last_t: Instant::now(),
                        running: vec![false; d.items.len()],
                        next_running: Instant::now(),
                        recycle_full: minicard_core::recycle::is_full(),
                        next_recycle: Instant::now() + Duration::from_millis(1000),
                        badges: vec![0; d.items.len()],
                        unread: 0,
                        badges_at: Instant::now(),
                        bell_press: false,
                        bell_k: 1.0,
                        bell_k_v: 0.0,
                        bell_ring_t0: None,
                        badge_t0: None,
                        badge_kind: vec![0; d.items.len()],
                        bell_kind: 0,
                        badge_k: vec![1.0; d.items.len()],
                        drag_from: None,
                        drag_x: 0.0,
                        settle_from: Vec::new(),
                        settle_t0: None,
                        bubble_a: 0.0,
                        flash: None,
                        flash_ms: 1.2,
                        auto: autohide::AutoHideState::default(),
                        observed_mode: autohide::DockMode::Normal,
                        mon,
                        last_probe: now0,
                        next_probe: now0,
                        slide: 0.0,
                        slide_v: 0.0,
                        slide_to: 0.0,
                        slide_offset_last: None,
                        input_interactive: false,
                        drop_registered: false,
                        needs_clean_paint: true,
                    };
                    DOCK_HWND.store(dw.hwnd.0 as isize, Ordering::Relaxed);
                    dock_note_recycle_idx(&d.items);
                    // 首帧显示前先探测：若启动时前台已是最大化/全屏窗口，根偏移先就位，不闪露一条。
                    dw.observed_mode = autohide::probe(dw.hwnd);
                    let mut pt0 = POINT::default();
                    let _ = GetCursorPos(&mut pt0);
                    let hz0 = dock_hotzone(&dw, &d);
                    let sig0 = autohide::DockSignals {
                        hotzone: autohide::cursor_in_bottom_hotzone((pt0.x, pt0.y), hz0),
                        on_dock: dw.pointer(dpi).is_some(),
                        dragging: false,
                        overlay_open: false,
                    };
                    let upd0 = dw.auto.update(dw.observed_mode, sig0);
                    if upd0.mode_changed() {
                        minicard_shell::mlog!(
                            "Dock 避让：{} → {}",
                            upd0.previous.as_str(),
                            upd0.mode.as_str()
                        );
                    }
                    let target0 = autohide::slide_target(dw.auto.mode(), dw.auto.revealed());
                    dw.slide = target0;
                    dw.slide_to = target0;
                    dw.slide_v = 0.0;
                    dw.last_probe = Instant::now();
                    dw.next_probe = dw.last_probe + autohide::PROBE_INTERVAL;
                    let init_at = dw.last_probe;
                    sync_dock_interaction(&mut dw, &d, target0 == 0.0, init_at);
                    // 首拍按真实指针判定前先保持跨进程穿透，避免透明预留盖住启动瞬间的点击。
                    set_dock_clickthrough(dw.hwnd, true);
                    sync_dock_root_offset(&mut dw, true);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    minicard_shell::mlog!("Dock 自绘：{} 项，窗口 {}×{}", d.items.len(), w_px, h_px);
                    spawn_running_watcher();
                    spawn_click_worker();
                    dw.next_draw = Instant::now();
                    dw.next_paint = dw.next_draw;
                    dw.last_t = dw.next_draw;
                    // 验收钩子：把 Dock 首帧读回成 BGRA（真机角标/铃铛取证，不依赖截图）
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if let Ok(path) = std::env::var("MC_DOCK_DUMP") {
                        if let Some(gfx) = dw.gfx.as_mut() {
                            gfx.dump = Some(std::path::PathBuf::from(path));
                        }
                    }
                    // 验收钩子：Dock 逐帧序列（验 ticker 长大 / 铃铛摆动 / 角标弹出）
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if let Ok(dir) = std::env::var("MC_DOCK_DUMP_SEQ") {
                        let p = std::path::PathBuf::from(dir);
                        std::fs::create_dir_all(&p).ok();
                        if let Some(gfx) = dw.gfx.as_mut() {
                            gfx.dump_seq = Some(p);
                            gfx.dump_seq_left.set(400);
                        }
                    }
                    dock_win = Some(dw);
                }
                Err(e) => minicard_shell::mlog!("Dock 窗口创建失败: {e:?}"),
            }
        }

        minicard_shell::mlog!(
            "live：{} 张卡窗口（磁吸 {}，固定间距 {}px）",
            wins.len(),
            if cfg.settings.snap_on_drag { "开" } else { "关" },
            cfg.settings.card_gap
        );

        // 通知面板：常驻隐藏窗（铃铛点开）。窗口类名与卡相同 → 全局热键枚举得到，
        // 主程序那边会把它固定隐藏（见 src-tauri 的 toggle_cards）。
        // 只要走原生 Dock 就先建好（`dock.notify` 动态开关时不用重启）。
        {
            match spawn_notify_panel(cls, hinst, &cfg, blur, dpi_sys) {
                Ok(panel) => wins.push(panel),
                Err(e) => minicard_shell::mlog!("通知面板创建失败: {e:?}"),
            }
            // 音频面板（E3）：常驻隐藏窗，Dock 开着就先建好（点音频格才显示）。
            // sysstatus worker 只在 Dock 开着且任一状态开关开时起（采样只服务状态格）。
            if cfg.dock.enabled
                && (cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery)
            {
                sys_init();
            }
            // 验收钩子：启动即打开面板（离屏/真机截图用，正常路径靠点铃铛）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DOCK_NOTIFY_OPEN").is_ok() {
                panel_show(&mut wins, &cfg);
            }
            // 验收钩子：注入一条假到达提醒（不依赖真通知；只影响本次进程）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DOCK_TICKER_DEMO").is_ok() {
                let icon_idx = dock_item_for_app(&cfg.dock.items, "微信");
                *TICKER.lock().unwrap() = Some(TickerState {
                    item_id: 0,
                    meta: "微信 · 刚刚".to_string(),
                    title: "文件传输助手".to_string(),
                    body: "周报.pdf 已收到，共 2 个文件".to_string(),
                    icon_idx,
                    until: Instant::now() + Duration::from_secs(120),
                    a: 1.0,
                    target: 1.0,
                });
                TICKER_VISIBLE.store(true, Ordering::Relaxed);
            }
            // 验收钩子：把面板首帧读回成 BGRA（面板在桌面层被窗口盖住也能验内容）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Ok(path) = std::env::var("MC_DOCK_NOTIFY_DUMP") {
                if let Some(win) = wins.iter_mut().find(|w| w.panel) {
                    if let Some(g) = win.gfx.as_mut() {
                        g.dump = Some(std::path::PathBuf::from(path));
                    }
                }
            }
        }

        // 音频面板常驻隐藏窗（E3）：创建失败只是点音频格没反应，不拖垮整条 Dock
        let mut audio_panel: Option<AudioPanel> = match AudioPanel::spawn(cls, hinst, &cfg, blur, dpi_sys) {
            Ok(p) => Some(p),
            Err(e) => {
                minicard_shell::mlog!("音频面板创建失败: {e:?}");
                None
            }
        };
        // 网络 / 电量页面共用一扇常驻隐藏窗（创建失败只是这两格点不开，不影响音频与 Dock）
        let mut aux_panel: Option<AuxPanel> = match AuxPanel::spawn(cls, hinst, &cfg, blur, dpi_sys) {
            Ok(p) => Some(p),
            Err(e) => {
                minicard_shell::mlog!("状态面板创建失败: {e:?}");
                None
            }
        };

        // 帧循环：自节拍 16.667ms（与单窗模式同一套），消息循环与绘制交替
        let _timer = windows::Win32::Media::timeBeginPeriod(1);
        let t_start = Instant::now();
        // 上一拍的数据健康度（只在换档时唤醒卡片，别每帧都叫）
        let mut last_health = DataHealth::Empty;
        // 配置指纹：5 个段文件的 mtime/size + inbox 的最大 seq（P0 起不再是单一 config.toml）
        let mut cfg_stamp = Config::stamp();
        // 指纹查询要读 5 个文件 + 扫两遍 inbox：限到 ~40Hz。上游最快也就 25Hz
        // （壳拖玻璃滑杆时的落盘节拍），查得比它勤纯属白烧 CPU。
        let mut cfg_stamp_at = Instant::now();
        // 诊断（MC_DRAW_LOG=1）：帧循环的耗时账本，2 秒打一行 —— 用来区分
        // 「画得太多」和「单帧太贵」。只读不改变行为。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_last = Instant::now();
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_iters = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_busy_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_draws = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_draw_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_end_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_present_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_dock_draws = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_dock_us = 0f64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_kind_draws = [0u64; 10];
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_cover_skips = 0u64;
        let mut rects_at = Instant::now();
        loop {
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                st_iters += 1;
            }
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let st_iter_t0 = Instant::now();
            // 先把消息吃完
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    // 退出前统一落盘：ESC / 壳关进程 / 会话结束都走这里。
                    flush_now(&mut cfg, "收到 WM_QUIT");
                    clean_exit();
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Some(limit) = exit_after {
                if t_start.elapsed().as_millis() as u64 >= limit {
                    flush_now(&mut cfg, "台架 --exit-after 到点");
                    clean_exit();
                }
            }
            // 窗口消息里只记事件；动作在这里做（能正常借用 wins/cfg/te）
            let events: Vec<UiEvent> = { EVENTS.lock().unwrap().drain(..).collect() };
            let mut dock_need_rebuild = false;
            for ev in events {
                match ev {
                    // 关机/退出：先落盘，`Exit` 排在 `Flush` 后面（入队顺序就是约定）。
                    // 关机时也把当前几何写一次 —— 拖到一半的卡不会丢在内存里。
                    UiEvent::Flush(why) => {
                        if flush_due() {
                            flush_now(&mut cfg, why);
                        }
                    }
                    UiEvent::Exit => {
                        flush_now(&mut cfg, "落盘后退出");
                        clean_exit();
                    }
                    UiEvent::DisplayChanged => {
                        // 屏/DPI 变了：按当前窗口 DPI 重采样 + 重切玻璃 + 夹回工作区；Dock 在此重建
                        handle_display_changed(&mut wins, dock_win.as_mut(), &cfg, blur);
                        // 面板不再因换屏直接收起：只有像素密度真的变了才重建一次 Gfx（落新 DPI 的
                        // 最终矩形），保留已打开的页 / 密码输入 / 滚动位置，不重播打开动画；
                        // 同 DPI 仅换屏则原地搬窗+按需 resize。锚点已不存在（Dock 关了）才正常收起。
                        let ctx = dock_win.as_ref().map(|dw| {
                            let geo = dw.t.geo(&cfg.dock, None, dw.ease);
                            let work = work_area(dw.hwnd)
                                .unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2));
                            ((dw.origin.0, dw.origin.1), dw.dpi, geo, work)
                        });
                        if let Some(ap) = audio_panel.as_mut() {
                            let place = ctx.as_ref().and_then(|(o, d, g, w)| {
                                dock_overlay::place_at(OverlayAnchor::Audio, *o, *d, g, *w)
                            });
                            ap.on_display_changed(place, &cfg, blur);
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            let anchor = match aux.kind {
                                AuxKind::Network => OverlayAnchor::Network,
                                AuxKind::Battery => OverlayAnchor::Battery,
                            };
                            let place = ctx.as_ref().and_then(|(o, d, g, w)| {
                                dock_overlay::place_at(anchor, *o, *d, g, *w)
                            });
                            aux.on_display_changed(place, &cfg, blur);
                        }
                    }
                    UiEvent::Click { hwnd, x, y } => {
                        click(&mut wins, &mut cfg, &te, &pal, HWND(hwnd as *mut _), x, y);
                    }
                    UiEvent::Wheel { hwnd, delta } => {
                        // 通知总开关关闭：滚轮不能把 NotifyService 再拉起来（隐私承诺：关掉立即停读）。
                        if !notify_enabled() {
                            continue;
                        }
                        let Some(win) = wins.iter_mut().find(|w| w.hwnd.0 as isize == hwnd) else {
                            continue;
                        };
                        if let State::Notify {
                            motion,
                            show_body,
                            per_app,
                            clear_armed,
                        } = &mut win.state
                        {
                            let tk = notify_card::Tokens::notify(win.w, win.h);
                            let snap = notify_service().snapshot();
                            let opts = notify_card::Options {
                                show_body: *show_body,
                                per_app: *per_app,
                                clear_armed: clear_armed.is_some(),
                                scrim: 0.0,
                                ..Default::default()
                            };
                            // 连续滚动（2026-11-09 用户拍板）：按像素补间，不再整页翻
                            let max = notify_card::max_scroll_px(&tk, Some(&snap), opts, motion);
                            let step = notify_card::wheel_step_px(&tk);
                            // WM_MOUSEWHEEL：delta > 0 = 向上滚 = 内容下移 = offset 减小
                            let dir = if delta > 0 { -1.0 } else { 1.0 };
                            motion.scroll_by(dir * step, max, Instant::now());
                            win.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AudioDown { x, y } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            // 收起动画的 260ms 里窗口还可见可点：那时不接单（点它等于点空气）
                            if ap.open {
                                ap.on_down(x, y);
                                ap.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AudioMove { x, y } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_move(x, y);
                            // 滑条拖动与滚动条拖动都要实时画：以前只认滑条，
                            // 拖滚动条时 on_move 改了布局却没人paint，内容/手柄全程不动、
                            // 松手才跳过去（用户实报「滚动条没做成无极拖动」）
                            if ap.dragging || ap.sb_drag.is_some() {
                                ap.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AudioUp => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_up();
                            ap.paint(&te, &pal);
                        }
                    }
                    UiEvent::AudioWheel { delta } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_wheel(delta);
                            ap.paint(&te, &pal);
                        }
                    }
                    UiEvent::AudioEsc => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.hide();
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AudioFocusLost => {
                        // 过期事件守卫：整窗重建（show/relayout）销毁旧窗时会排一发
                        // KillFocus，而新窗此刻已是前台——那一发不是真失焦，不收。
                        let fg = GetForegroundWindow().0 as isize;
                        let stale = fg != 0 && fg == APANEL_HWND.load(Ordering::Relaxed);
                        // 点 Dock 音频格：KillFocus 先到（按下时焦点切到 Dock），
                        // 抬手的 DockClick 还没处理——这一发不收、交给 DockClick 的
                        // 开关分支定夺。否则它的 hide 先跑，DockClick 再按「已关」
                        // 重新打开，用户实报「再点一下不收起」（运行日志时序实证：
                        // 收起 → 约 100ms（一次点击按下时长）→ 通知收起+音频打开，
                        // 正是 KillFocus / DockClick 两段在同一只手点击里先后到达）。
                        let to_dock = fg != 0 && fg == DOCK_HWND.load(Ordering::Relaxed);
                        if !stale && !to_dock {
                            if let Some(ap) = audio_panel.as_mut() {
                                // 用户已经点到别的窗口：收起即可，别再把焦点从他刚点的窗口抢走。
                                ap.hide_on_focus_lost();
                            }
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AuxDown { x, y } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_down(x, y, &te, &pal, blur, &cfg);
                                aux.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxMove { x, y } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_move(x, y);
                            if aux.sb_drag.is_some() {
                                aux.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxUp => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_up();
                        }
                    }
                    UiEvent::AuxWheel { delta } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_wheel(delta);
                        }
                    }
                    UiEvent::AuxEsc => {
                        let mut closed_panel = true;
                        if let Some(aux) = aux_panel.as_mut() {
                            // 目标为密码页 / 正在密码页：Esc 等同头部返回箭头（丢弃已输入、回到列表）；
                            // 其他情况（目标为列表页）仍收起整页并归还焦点。
                            let password_side = aux.pager.target()
                                == minicard_cards::netpanel::Page::Password
                                || aux.password.is_some();
                            if aux.open && password_side {
                                aux.back_to_list(&te, &pal, blur, &cfg);
                                closed_panel = false;
                            } else {
                                aux.hide();
                            }
                        }
                        if closed_panel {
                            if let Some(dw) = dock_win.as_mut() {
                                dw.last_sig = 0;
                                dw.next_draw = Instant::now();
                            }
                        }
                    }
                    UiEvent::AuxChar(code) => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_char(code, &te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxBackspace => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_backspace(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxEnter => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_enter(&te, &pal, blur, &cfg);
                            }
                        }
                    }
                    UiEvent::AuxPaste => {
                        if let Some(text) = clipboard_text() {
                            if let Some(aux) = aux_panel.as_mut() {
                                if aux.open {
                                    aux.on_paste(&text, &te, &pal);
                                }
                            }
                        }
                    }
                    UiEvent::AuxFocusLost => {
                        // 与音频面板同一条过期守卫：整窗重建销毁旧窗产生的 KillFocus 不算失焦
                        let fg = GetForegroundWindow().0 as isize;
                        let stale = fg != 0 && fg == AUX_HWND.load(Ordering::Relaxed);
                        let to_dock = fg != 0 && fg == DOCK_HWND.load(Ordering::Relaxed);
                        if !stale && !to_dock {
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide_on_focus_lost();
                            }
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::DockClick { x, y } => {
                        if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                            continue;
                        }
                        let snap = DOCK_SNAP.lock().unwrap().clone();
                        if let Some((tk, geo)) = snap {
                            // 系统状态格（E2/E3）：优先级高于图标与铃铛命中
                            if let Some(cell) = minicard_cards::dock::hit_sys(&tk, &geo, x, y) {
                                use minicard_cards::dock::SysCell;
                                match cell {
                                    SysCell::Audio => {
                                        let is_open = audio_panel.as_ref().map(|p| p.open).unwrap_or(false);
                                        if is_open {
                                            if let Some(ap) = audio_panel.as_mut() {
                                                ap.hide();
                                            }
                                        } else {
                                            // 与通知面板、网络/电量页互斥：开音频先收其它弹层
                                            let mut inherit_prev = 0isize;
                                            if let Some(aux) = aux_panel.as_mut() {
                                                if aux.open {
                                                    inherit_prev = aux.prev_fg;
                                                }
                                                aux.hide();
                                            }
                                            panel_hide(&mut wins);
                                            if dock_win.is_some() {
                                                if let Some(place) =
                                                    overlay_place_now(OverlayAnchor::Audio, &cfg)
                                                {
                                                    if let Some(ap) = audio_panel.as_mut() {
                                                        ap.show(place, &cfg, blur);
                                                        // 从另一弹层切过来：沿用它的「上一个前台」，Esc 时归还给真正的应用
                                                        if inherit_prev != 0 {
                                                            ap.prev_fg = inherit_prev;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    SysCell::Network | SysCell::Battery => {
                                        // 网络/电量各自弹出对应页面；再点本格收起，点另一格切页。
                                        let kind = if cell == SysCell::Network {
                                            AuxKind::Network
                                        } else {
                                            AuxKind::Battery
                                        };
                                        let already = aux_panel
                                            .as_ref()
                                            .is_some_and(|p| p.open && p.kind == kind);
                                        if already {
                                            if let Some(aux) = aux_panel.as_mut() {
                                                aux.hide();
                                            }
                                        } else {
                                            let mut inherit_prev = 0isize;
                                            if let Some(ap) = audio_panel.as_mut() {
                                                if ap.open {
                                                    inherit_prev = ap.prev_fg;
                                                }
                                                ap.hide();
                                            }
                                            panel_hide(&mut wins);
                                            if dock_win.is_some() {
                                                let anchor = match kind {
                                                    AuxKind::Network => OverlayAnchor::Network,
                                                    AuxKind::Battery => OverlayAnchor::Battery,
                                                };
                                                if let Some(place) = overlay_place_now(anchor, &cfg)
                                                {
                                                    if let Some(aux) = aux_panel.as_mut() {
                                                        aux.show(kind, place, &cfg, blur);
                                                        if inherit_prev != 0 {
                                                            aux.prev_fg = inherit_prev;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(dw) = dock_win.as_mut() {
                                    dw.last_sig = 0;
                                    dw.next_draw = Instant::now();
                                }
                                continue;
                            }
                            // 铃铛：开/收通知面板（常驻入口）；与音频/网络/电量面板互斥
                            if minicard_cards::dock::hit_bell(&tk, &geo, x, y) {
                                if let Some(ap) = audio_panel.as_mut() {
                                    ap.hide();
                                }
                                if let Some(aux) = aux_panel.as_mut() {
                                    aux.hide();
                                }
                                panel_toggle(&mut wins, &cfg);
                                if let Some(dw) = dock_win.as_mut() {
                                    dw.last_sig = 0;
                                    dw.next_draw = Instant::now();
                                }
                                continue;
                            }
                            // 到达提醒：点一下 → 收掉提醒并打开通知面板
                            let tick_hit = {
                                let g = TICKER.lock().unwrap();
                                g.as_ref()
                                    .map(|st| {
                                        let cx = st
                                            .icon_idx
                                            .and_then(|i| geo.cx.get(i).copied())
                                            .unwrap_or(geo.bell_cx);
                                        minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y)
                                    })
                                    .unwrap_or(false)
                            };
                            if tick_hit {
                                if let Some(ap) = audio_panel.as_mut() {
                                    ap.hide();
                                }
                                if let Some(aux) = aux_panel.as_mut() {
                                    aux.hide();
                                }
                                // 点掉提醒：走淡出（不瞬消），面板同时从铃铛长大
                                if let Some(st) = TICKER.lock().unwrap().as_mut() {
                                    st.target = 0.0;
                                    st.until = Instant::now();
                                }
                                if !PANEL_OPEN.load(Ordering::Relaxed) {
                                    panel_show(&mut wins, &cfg);
                                }
                                if let Some(dw) = dock_win.as_mut() {
                                    dw.last_sig = 0;
                                    dw.next_draw = Instant::now();
                                }
                                continue;
                            }
                            // 点 Dock 其它位置：面板先收起，再按图标/空白处理
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide();
                            }
                            if PANEL_OPEN.load(Ordering::Relaxed) {
                                panel_hide(&mut wins);
                                if let Some(dw) = dock_win.as_mut() {
                                    dw.last_sig = 0;
                                    dw.next_draw = Instant::now();
                                }
                            }
                            if let Some(i) = minicard_cards::dock::hit(&tk, &geo, x, y) {
                                if let Some(item) = cfg.dock.items.get(i) {
                                    // 气泡先说「启动中…」，真正的结果由工作线程回填
                                    if let Some(dw) = dock_win.as_mut() {
                                        dw.flash = Some(Flash {
                                            text: if item.is_recycle_bin() {
                                                "正在打开…".to_string()
                                            } else {
                                                "启动中…".to_string()
                                            },
                                            t0: Instant::now(),
                                            anchor: Some(i),
                                        });
                                        dw.flash_ms = 1.5;
                                        dw.last_sig = 0;
                                    }
                                    // 变异检验口：MC_DOCK_INLINE=1 走旧的「主线程直接执行」，
                                    // 用来证明停顿测量是灵敏的（不带这个变量才是线上路径）
                                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                                    if std::env::var("MC_DOCK_INLINE").is_ok() {
                                        CLICK_BUSY.store(true, Ordering::Relaxed);
                                        let t_inline = Instant::now();
                                        let r = crate::appwin::click(&item.path, &item.args);
                                        // 主线程被这次调用整段占住，停顿就是它本身的耗时
                                        CLICK_MAXGAP_US.store(
                                            t_inline.elapsed().as_micros() as u64,
                                            Ordering::Relaxed,
                                        );
                                        let _ = CLICK_RESULT.lock().map(|mut g| *g = Some((i, r)));
                                        continue;
                                    }
                                    let busy = CLICK_BUSY.swap(true, Ordering::Relaxed);
                                    if busy {
                                        minicard_shell::mlog!("dock 点击 [{i}] {}：上一次还没结束，忽略", item.name);
                                    } else {
                                        let job = (
                                            i,
                                            item.name.clone(),
                                            item.path.clone(),
                                            item.args.clone(),
                                        );
                                        let sent = CLICK_TX
                                            .lock()
                                            .ok()
                                            .and_then(|g| g.as_ref().cloned())
                                            .map(|tx| tx.send(job).is_ok())
                                            .unwrap_or(false);
                                        if !sent {
                                            CLICK_BUSY.store(false, Ordering::Relaxed);
                                            minicard_shell::mlog!("dock 点击：[{i}] 派活失败（线程没起）");
                                        }
                                    }
                                }
                            } else {
                                minicard_shell::mlog!("dock 点击 ({x:.0},{y:.0}) 未命中图标");
                            }
                        }
                    }
                    UiEvent::DockDrop { x } => {
                        if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                            if let Some(dw) = dock_win.as_mut() {
                                dw.drag_from = None;
                            }
                            continue;
                        }
                        // 在 Dock 上拖图标：音频面板收起（失焦到 Dock 已不再代收，
                        // 见 AudioFocusLost 守卫，这里补上：拖拽也算「动了 Dock」）
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.hide();
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.hide();
                        }
                        let snap = DOCK_SNAP.lock().unwrap().clone();
                        if let Some((tk, geo)) = snap {
                            // 回收站固定在应用行末尾：既不能作为拖拽源，任何条目也都只能插在它前面
                            let recycle_idx = cfg
                                .dock
                                .items
                                .iter()
                                .position(|it| it.is_recycle_bin())
                                .unwrap_or(cfg.dock.items.len());
                            let from = dock_win
                                .as_ref()
                                .and_then(|dw| dw.drag_from)
                                .filter(|&f| f != recycle_idx);
                            if let Some(from) = from {
                                // 插入位次：落在第 i 个槽中心右边 → 插到 i+1（去掉自己那一位）
                                let mut insert = geo.cx.iter().filter(|&&c| c < x).count();
                                insert = insert.min(recycle_idx);
                                if insert > from {
                                    insert -= 1;
                                }
                                let n = cfg.dock.items.len();
                                let insert = insert.min(n.saturating_sub(1));
                                if insert != from && from < n {
                                    let item = cfg.dock.items.remove(from);
                                    cfg.dock.items.insert(insert, item);
                                    save_cfg(&cfg);
                                    minicard_shell::mlog!("dock 拖拽：[{from}] → [{insert}]");
                                    if let Some(dw) = dock_win.as_mut() {
                                        // cfg 的顺序已经变了，所有按下标与 items 绑定的状态都必须同步置换。
                                        // 只存 settle_from 而把 icons/running/badges 留在旧序，画面就会
                                        // 变成「旧图标 + 新名字」，点击/右键也会落到别的应用上。
                                        dw.settle_from = geo.cx.clone();
                                        dw.settle_t0 = Some(Instant::now());
                                        move_vec_item(&mut dw.icons, from, insert);
                                        move_vec_item(&mut dw.running, from, insert);
                                        move_vec_item(&mut dw.badges, from, insert);
                                        move_vec_item(&mut dw.badge_k, from, insert);
                                        move_vec_item(&mut dw.badge_kind, from, insert);
                                        if let Some(anchor) =
                                            dw.flash.as_ref().and_then(|f| f.anchor)
                                        {
                                            if let Some(flash) = dw.flash.as_mut() {
                                                flash.anchor =
                                                    Some(index_after_move(anchor, from, insert));
                                            }
                                        }
                                        dw.drag_from = None;
                                        dw.last_sig = 0;
                                    }
                                    if let Ok(mut ticker) = TICKER.lock() {
                                        if let Some(st) = ticker.as_mut() {
                                            if let Some(idx) = st.icon_idx {
                                                st.icon_idx =
                                                    Some(index_after_move(idx, from, insert));
                                            }
                                        }
                                    }
                                    dock_note_recycle_idx(&cfg.dock.items);
                                } else if let Some(dw) = dock_win.as_mut() {
                                    dw.drag_from = None;
                                    dw.last_sig = 0;
                                }
                                let _ = tk;
                            }
                        }
                    }
                    UiEvent::DockMenu { x, y, .. } => {
                        if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                            continue;
                        }
                        // 右键菜单：与左键点 Dock 其它位置同一口径，先收音频面板
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.hide();
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.hide();
                        }
                        let snap = DOCK_SNAP.lock().unwrap().clone();
                        if let Some((tk, geo)) = snap {
                            let hwnd = dock_win.as_ref().map(|d| d.hwnd.0 as isize).unwrap_or(0);
                            match minicard_cards::dock::hit(&tk, &geo, x, y) {
                                Some(i) => {
                                    let Some(item) = cfg.dock.items.get(i).cloned() else {
                                        continue;
                                    };
                                    // 内置回收站（2026-12-15）：专门的右键菜单 —— 打开 / 清空。
                                    // 没有「打开所在文件夹 / 从 Dock 移除 / 分隔线」：它不是磁盘文件、也不可被误删。
                                    if item.is_recycle_bin() {
                                        // None = 只读查询失败（状态未知）：菜单仍可点清空，交给系统弹确认框；
                                        // Some(0) = 确认是空桶 → 菜单项禁用。
                                        let count = minicard_core::recycle::query().map(|i| i.items);
                                        let maybe_has_items = count != Some(0);
                                        let clearing = RECYCLE_CLEARING.load(Ordering::Relaxed);
                                        let clear_label = if clearing {
                                            "正在清空回收站…".to_string()
                                        } else {
                                            match count {
                                                Some(0) => "清空回收站（回收站是空的）".to_string(),
                                                Some(n) => format!("清空回收站（{n} 项）"),
                                                None => "清空回收站".to_string(),
                                            }
                                        };
                                        let rows = vec![
                                            crate::menu::Item {
                                                label: "打开回收站".into(),
                                                danger: false,
                                                disabled: false,
                                            },
                                            crate::menu::Item {
                                                label: clear_label,
                                                danger: true,
                                                disabled: clearing || count == Some(0),
                                            },
                                        ];
                                        minicard_shell::mlog!(
                                            "dock 右键：回收站（项数={count:?}，清空中={clearing}）菜单 2 项"
                                        );
                                        let anchor = dock_anchor(&tk, &geo, Some(i), x);
                                        let pick = crate::menu::show(
                                            anchor,
                                            &rows,
                                            &te,
                                            &pal,
                                            hwnd,
                                            blur,
                                        );
                                        minicard_shell::mlog!("dock 右键选择（回收站）：{pick:?}");
                                        match pick {
                                            Some(0) => {
                                                // 左键走 ShellExecute("shell:RecycleBinFolder")；右键第一项同一路径
                                                if let Err(e) = minicard_core::recycle::open() {
                                                    minicard_shell::mlog!("打开回收站失败：{e}");
                                                }
                                            }
                                            Some(1) => {
                                                // 清空 = 系统自带确认框 + 进度 UI（flags=0）。会阻塞到对话框关闭，
                                                // 必须放工作线程，不能占住 Dock/卡片共用的消息循环。
                                                if maybe_has_items
                                                    && !clearing
                                                    && !RECYCLE_CLEARING.swap(true, Ordering::Relaxed)
                                                {
                                                    let owner = hwnd;
                                                    std::thread::spawn(move || {
                                                        let hwnd = if owner != 0 {
                                                            Some(HWND(owner as *mut std::ffi::c_void))
                                                        } else {
                                                            None
                                                        };
                                                        minicard_shell::mlog!(
                                                            "回收站：等待用户在系统确认框中确认清空…"
                                                        );
                                                        let r = minicard_core::recycle::empty(hwnd);
                                                        match r {
                                                            Ok(minicard_core::recycle::EmptyOutcome::Cleared) => {
                                                                minicard_shell::mlog!("回收站：已清空")
                                                            }
                                                            Ok(minicard_core::recycle::EmptyOutcome::Cancelled) => {
                                                                minicard_shell::mlog!(
                                                                    "回收站：用户取消，未删除任何项目"
                                                                )
                                                            }
                                                            Ok(minicard_core::recycle::EmptyOutcome::AlreadyEmpty) => {
                                                                minicard_shell::mlog!(
                                                                    "回收站：本来就是空的，未弹确认框"
                                                                )
                                                            }
                                                            Err(e) => {
                                                                minicard_shell::mlog!("回收站：清空失败 {e}")
                                                            }
                                                        }
                                                        RECYCLE_CLEARING.store(false, Ordering::Relaxed);
                                                        RECYCLE_REFRESH.store(true, Ordering::Relaxed);
                                                    });
                                                }
                                            }
                                            _ => {}
                                        }
                                        continue;
                                    }
                                    let is_url = item.path.starts_with("http");
                                    let mut rows: Vec<crate::menu::Item> = vec![
                                        crate::menu::Item {
                                            label: "打开所在文件夹".into(),
                                            danger: false,
                                            disabled: is_url,
                                        },
                                        crate::menu::Item {
                                            label: "从 Dock 移除".into(),
                                            danger: true,
                                            disabled: false,
                                        },
                                    ];
                                    if i > 0 {
                                        rows.push(crate::menu::Item {
                                            label: if item.divider_before {
                                                "移除前面的分隔线".into()
                                            } else {
                                                "在此前加分隔线".into()
                                            },
                                            danger: false,
                                            disabled: false,
                                        });
                                    }
                                    minicard_shell::mlog!(
                                        "dock 右键：条目 [{i}] {} 菜单 {} 项",
                                        item.name,
                                        rows.len()
                                    );
                                    let anchor = dock_anchor(&tk, &geo, Some(i), x);
                                    let pick = crate::menu::show(
                                        anchor,
                                        &rows,
                                        &te,
                                        &pal,
                                        hwnd,
                                        blur,
                                    );
                                    minicard_shell::mlog!("dock 右键选择：{pick:?}");
                                    match pick {
                                        Some(0) => {
                                            if let Err(e) =
                                                crate::appwin::reveal_in_explorer(&item.path)
                                            {
                                                minicard_shell::mlog!("打开文件夹失败：{e}");
                                            }
                                        }
                                        Some(1) => {
                                            cfg.dock.items.remove(i);
                                            save_cfg(&cfg);
                                            dock_need_rebuild = true;
                                        }
                                        Some(2) => {
                                            if let Some(it) = cfg.dock.items.get_mut(i) {
                                                it.divider_before = !it.divider_before;
                                            }
                                            save_cfg(&cfg);
                                            dock_need_rebuild = true;
                                        }
                                        _ => {}
                                    }
                                }
                                None => {
                                    // 条空白区：添加应用 / Dock 设置
                                    let anchor = dock_anchor(&tk, &geo, None, x);
                                    let rows = vec![
                                        crate::menu::Item {
                                            label: "添加应用…".into(),
                                            danger: false,
                                            disabled: false,
                                        },
                                        crate::menu::Item {
                                            label: "Dock 设置".into(),
                                            danger: false,
                                            disabled: false,
                                        },
                                    ];
                                    let pick = crate::menu::show(
                                        anchor,
                                        &rows,
                                        &te,
                                        &pal,
                                        hwnd,
                                        blur,
                                    );
                                    minicard_shell::mlog!("dock 空白区菜单选择：{pick:?}");
                                    match pick {
                                        Some(0) => {
                                            if let Some(path) = crate::appwin::pick_exe() {
                                                let name = std::path::Path::new(&path)
                                                    .file_stem()
                                                    .map(|s| s.to_string_lossy().to_string())
                                                    .unwrap_or_else(|| path.clone());
                                                let id =
                                                    minicard_core::store::new_dock_item_id(
                                                        &cfg.dock.items,
                                                        &path,
                                                        &name,
                                                    );
                                                cfg.dock.items.push(minicard_core::config::DockItem {
                                                    id,
                                                    name,
                                                    path: path.clone(),
                                                    ..Default::default()
                                                });
                                                save_cfg(&cfg);
                                                dock_need_rebuild = true;
                                                minicard_shell::mlog!("dock 添加：{path}");
                                            }
                                        }
                                        Some(1) => {
                                            if !crate::appwin::raise_main_window() {
                                                minicard_shell::mlog!("没找到主窗口（可能在托盘里）");
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    UiEvent::DragEnd { hwnd } => {
                        drag_end(&mut wins, &mut cfg, HWND(hwnd as *mut _));
                    }
                }
            }

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Ok(raw) = std::env::var("MC_DOCK_RM") {
                use std::sync::OnceLock;
                static T0: OnceLock<Instant> = OnceLock::new();
                static DONE: AtomicBool = AtomicBool::new(false);
                let t0 = *T0.get_or_init(Instant::now);
                if let Some(i) = dock_rm_index(
                    Some(&raw),
                    t0.elapsed().as_secs_f32(),
                    &DONE,
                    cfg.dock.items.len(),
                ) {
                    let n = cfg.dock.items.remove(i);
                    save_cfg(&cfg);
                    minicard_shell::mlog!(
                        "dock 移除测试：条目 [{i}] {}，剩 {} 项",
                        n.name,
                        cfg.dock.items.len()
                    );
                    dock_need_rebuild = true;
                }
            }
            // 验收钩子：MC_DOCK_DROP=<路径> 在 3s 后走一遍「拖入」的落库链路（不依赖真鼠标拖放）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Ok(p) = std::env::var("MC_DOCK_DROP") {
                use std::sync::OnceLock;
                static T0: OnceLock<Instant> = OnceLock::new();
                let t0 = *T0.get_or_init(Instant::now);
                if t0.elapsed().as_secs_f32() > 3.0 {
                    let n = crate::drop::add_paths(&[p.clone()], cfg.dock.items.len());
                    if n > 0 {
                        minicard_shell::mlog!("MC_DOCK_DROP 生效：{p}");
                        dock_need_rebuild = true;
                    }
                }
            }
            // 验收钩子：MC_DOCK_CLICK=<i> 在 3s 后按图标中心模拟一次点击（不依赖真鼠标）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Some(i) = std::env::var("MC_DOCK_CLICK")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
            {
                use std::sync::OnceLock;
                static T0: OnceLock<Instant> = OnceLock::new();
                let t0 = *T0.get_or_init(Instant::now);
                static DONE: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if t0.elapsed().as_secs_f32() > 3.0
                    && !DONE.swap(true, Ordering::Relaxed)
                    && i < cfg.dock.items.len()
                {
                    if let Some((tk, geo)) = DOCK_SNAP.lock().unwrap().clone() {
                        let x = geo.cx.get(i).copied().unwrap_or(tk.w / 2.0);
                        let y = tk.icon_bottom() - tk.size / 2.0;
                        let _ = EVENTS.lock().unwrap().push(UiEvent::DockClick { x, y });
                        minicard_shell::mlog!("MC_DOCK_CLICK：派发点击 [{i}]");
                    }
                }
            }
            // 验收钩子：MC_AUDIO_PANEL=1 在 3s 后打开音频面板（真机截图取证用，不走真鼠标）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_AUDIO_PANEL").is_ok() {
                use std::sync::OnceLock;
                static T0: OnceLock<Instant> = OnceLock::new();
                let t0 = *T0.get_or_init(Instant::now);
                static DONE: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if t0.elapsed().as_secs_f32() > 3.0 && !DONE.swap(true, Ordering::Relaxed) {
                    let has_audio = DOCK_SNAP
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|(tk, _)| tk.sys_audio);
                    if has_audio && dock_win.is_some() {
                        if let Some(place) = overlay_place_now(OverlayAnchor::Audio, &cfg) {
                            panel_hide(&mut wins);
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.show(place, &cfg, blur);
                                minicard_shell::mlog!("MC_AUDIO_PANEL：打开音频面板");
                            }
                        }
                    }
                }
            }
            // 验收钩子：MC_AUX_PANEL=network|battery 在 3s 后打开网络页/电量页（同音频面板口径）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Ok(which) = std::env::var("MC_AUX_PANEL") {
                use std::sync::OnceLock;
                static T0: OnceLock<Instant> = OnceLock::new();
                let t0 = *T0.get_or_init(Instant::now);
                static DONE: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if t0.elapsed().as_secs_f32() > 3.0 && !DONE.swap(true, Ordering::Relaxed) {
                    let kind = match which.trim() {
                        "network" => Some(AuxKind::Network),
                        "battery" => Some(AuxKind::Battery),
                        _ => None,
                    };
                    let enabled = match (kind, DOCK_SNAP.lock().unwrap().as_ref()) {
                        (Some(k), Some((tk, _))) => match k {
                            AuxKind::Network => tk.sys_network,
                            AuxKind::Battery => tk.sys_battery,
                        },
                        _ => false,
                    };
                    if let Some(kind) = kind.filter(|_| enabled && dock_win.is_some()) {
                        let anchor = match kind {
                            AuxKind::Network => OverlayAnchor::Network,
                            AuxKind::Battery => OverlayAnchor::Battery,
                        };
                        if let Some(place) = overlay_place_now(anchor, &cfg) {
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            panel_hide(&mut wins);
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.show(kind, place, &cfg, blur);
                                minicard_shell::mlog!("MC_AUX_PANEL：打开{which}页");
                            }
                        }
                    }
                }
            }
            // 验收钩子 `MC_AUX_SCRIPT="<at_ms>:<动作>;..."`：在注入进程内按绝对时刻派发
            // 网络/电量页事件（不经过系统鼠标键盘，不打扰正在用的桌面；与 wndproc 投递的
            // UiEvent 完全相同入口）。动作：`down:x,y`、`up`、`click:x,y`、`move:x,y`、
            // `wheel:delta`、`char:ascii`、`text:ascii串`、`backspace`、`enter`、`esc`、`log:说明`。
            // 仅验收用：不设该环境变量时零开销、不解析。
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var_os("MC_AUX_SCRIPT").is_some() {
                use std::sync::atomic::AtomicUsize;
                use std::sync::OnceLock;
                static STEPS: OnceLock<Vec<(u64, String)>> = OnceLock::new();
                static NEXT_STEP: AtomicUsize = AtomicUsize::new(0);
                let steps = STEPS.get_or_init(|| {
                    std::env::var("MC_AUX_SCRIPT")
                        .ok()
                        .map(|spec| {
                            spec.split(';')
                                .filter_map(|tok| {
                                    let tok = tok.trim();
                                    if tok.is_empty() {
                                        return None;
                                    }
                                    let (at, act) = tok.split_once(':')?;
                                    Some((at.trim().parse::<u64>().ok()?, act.trim().to_string()))
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                });
                let elapsed = t_start.elapsed().as_millis() as u64;
                loop {
                    let i = NEXT_STEP.load(Ordering::Relaxed);
                    if i >= steps.len() || steps[i].0 > elapsed {
                        break;
                    }
                    NEXT_STEP.store(i + 1, Ordering::Relaxed);
                    let (_, act) = &steps[i];
                    let (cmd, arg) = act.split_once(':').unwrap_or((act.as_str(), ""));
                    let pt = || -> Option<(f32, f32)> {
                        let (xs, ys) = arg.split_once(',')?;
                        Some((xs.trim().parse().ok()?, ys.trim().parse().ok()?))
                    };
                    let mut ev = EVENTS.lock().unwrap();
                    match cmd {
                        "down" => {
                            if let Some((x, y)) = pt() {
                                ev.push(UiEvent::AuxDown { x, y });
                            }
                        }
                        "up" => ev.push(UiEvent::AuxUp),
                        "click" => {
                            if let Some((x, y)) = pt() {
                                ev.push(UiEvent::AuxDown { x, y });
                                ev.push(UiEvent::AuxUp);
                            }
                        }
                        "move" => {
                            if let Some((x, y)) = pt() {
                                ev.push(UiEvent::AuxMove { x, y });
                            }
                        }
                        "wheel" => {
                            if let Ok(d) = arg.trim().parse::<i32>() {
                                ev.push(UiEvent::AuxWheel { delta: d });
                            }
                        }
                        "char" => {
                            if let Ok(c) = arg.trim().parse::<u32>() {
                                ev.push(UiEvent::AuxChar(c));
                            }
                        }
                        "text" => {
                            for c in arg.chars().filter(|c| c.is_ascii()) {
                                ev.push(UiEvent::AuxChar(c as u32));
                            }
                        }
                        "backspace" => ev.push(UiEvent::AuxBackspace),
                        "enter" => ev.push(UiEvent::AuxEnter),
                        "esc" => ev.push(UiEvent::AuxEsc),
                        _ => {}
                    }
                    drop(ev);
                    // 打开/切换弹层（与 Dock 状态格/铃铛点击同一路径：互斥隐藏 + 统一锚点 show）
                    match cmd {
                        "audio-open" => {
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide();
                            }
                            panel_hide(&mut wins);
                            if let Some(place) = overlay_place_now(OverlayAnchor::Audio, &cfg) {
                                if let Some(ap) = audio_panel.as_mut() {
                                    ap.show(place, &cfg, blur);
                                    minicard_shell::mlog!("MC_AUX_SCRIPT：打开音频面板（at {elapsed}ms）");
                                }
                            }
                        }
                        "aux-open" => {
                            let kind = if arg.trim() == "battery" {
                                AuxKind::Battery
                            } else {
                                AuxKind::Network
                            };
                            let anchor = match kind {
                                AuxKind::Network => OverlayAnchor::Network,
                                AuxKind::Battery => OverlayAnchor::Battery,
                            };
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            panel_hide(&mut wins);
                            if let Some(place) = overlay_place_now(anchor, &cfg) {
                                if let Some(aux) = aux_panel.as_mut() {
                                    aux.show(kind, place, &cfg, blur);
                                    minicard_shell::mlog!(
                                        "MC_AUX_SCRIPT：打开{}（at {elapsed}ms）",
                                        if kind == AuxKind::Battery { "电量页" } else { "网络页" }
                                    );
                                }
                            }
                        }
                        "notify-open" => {
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide();
                            }
                            panel_show(&mut wins, &cfg);
                            minicard_shell::mlog!("MC_AUX_SCRIPT：打开通知面板（at {elapsed}ms）");
                        }
                        _ => {}
                    }
                    if cmd == "log" {
                        minicard_shell::mlog!("MC_AUX_SCRIPT：{arg}（at {elapsed}ms）");
                    }
                }
            }
            // 验收钩子：启动后固定时刻开/收面板、模拟一条到达提醒（动效逐帧取证用，
            // 不依赖真鼠标/真通知）。配 `MC_DOCK_NOTIFY_DUMP_SEQ=<dir>` +
            // `MC_DOCK_NOTIFY_FORCE=1` + `--exit-after`。
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                use std::sync::atomic::AtomicBool as AB;
                static DONE_OPEN: AB = AB::new(false);
                static DONE_CLOSE: AB = AB::new(false);
                static DONE_ARRIVE: AB = AB::new(false);
                let at_ms = |v: &str| {
                    std::env::var(v).ok().and_then(|s| s.trim().parse::<u64>().ok())
                };
                let elapsed_ms = t_start.elapsed().as_millis() as u64;
                if let Some(at) = at_ms("MC_DOCK_NOTIFY_OPEN_AT_MS") {
                    if elapsed_ms >= at && !DONE_OPEN.swap(true, Ordering::Relaxed) {
                        panel_show(&mut wins, &cfg);
                        minicard_shell::mlog!("MC_DOCK_NOTIFY_OPEN_AT_MS：打开面板（{elapsed_ms}ms）");
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                }
                if let Some(at) = at_ms("MC_DOCK_NOTIFY_CLOSE_AT_MS") {
                    if elapsed_ms >= at && !DONE_CLOSE.swap(true, Ordering::Relaxed) {
                        panel_hide(&mut wins);
                        minicard_shell::mlog!("MC_DOCK_NOTIFY_CLOSE_AT_MS：收起面板（{elapsed_ms}ms）");
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                }
                // 到达提醒的效果编排：ticker 从图标上方长出 + 铃铛摆动（角标弹出由真实未读数驱动）
                if let Some(at) = at_ms("MC_DOCK_NOTIFY_ARRIVE_AT_MS") {
                    if elapsed_ms >= at && !DONE_ARRIVE.swap(true, Ordering::Relaxed) {
                        let now_a = Instant::now();
                        let icon_idx = dock_item_for_app(&cfg.dock.items, "微信");
                        *TICKER.lock().unwrap() = Some(TickerState {
                            item_id: u32::MAX,
                            meta: "微信 · 刚刚".to_string(),
                            title: "文件传输助手".to_string(),
                            body: "周报.pdf 已收到，共 2 个文件".to_string(),
                            icon_idx,
                            until: now_a + Duration::from_secs(30),
                            a: 0.0,
                            target: 1.0,
                        });
                        TICKER_VISIBLE.store(true, Ordering::Relaxed);
                        if let Some(dw) = dock_win.as_mut() {
                            dw.bell_ring_t0 = Some(now_a);
                            dw.last_sig = 0;
                            dw.next_draw = now_a;
                        }
                        minicard_shell::mlog!(
                            "MC_DOCK_NOTIFY_ARRIVE_AT_MS：模拟到达提醒（{elapsed_ms}ms，图标 {icon_idx:?}）"
                        );
                    }
                }
            }
            // 工作线程跑完的点击结果 → 改气泡文案（与已删除的旧 WebView 版 `dock.html` 的
            // 「已最小化 / 已切到前台 / 失败：…」同口径）
            let click_done = CLICK_RESULT.lock().ok().and_then(|mut g| g.take());
            if let Some((i, r)) = click_done {
                CLICK_BUSY.store(false, Ordering::Relaxed);
                CLICK_REPORT.store(true, Ordering::Relaxed);
                if let Some(dw) = dock_win.as_mut() {
                    let opened = cfg
                        .dock
                        .items
                        .get(i)
                        .is_some_and(|it| it.is_recycle_bin());
                    let (txt, ms) = match r.as_str() {
                        "launched" => (
                            if opened { "已打开" } else { "已启动" }.to_string(),
                            1.5,
                        ),
                        "minimized" => ("已最小化".to_string(), 1.2),
                        "activated" => ("已切到前台".to_string(), 1.2),
                        other => (format!("打开失败：{other}"), 2.2),
                    };
                    // 结果气泡继续挂在那条图标上（下标可能因中途重建越界 → 画的时候兜底）
                    dw.flash = Some(Flash {
                        text: txt,
                        t0: Instant::now(),
                        anchor: Some(i),
                    });
                    dw.flash_ms = ms;
                    dw.last_sig = 0;
                }
            }
            if crate::drop::take_dropped() {
                dock_need_rebuild = true;
            }
            if dock_need_rebuild {
                if let Some(dw) = dock_win.as_mut() {
                    if let Err(e) = dock_rebuild(dw, &cfg, blur) {
                        minicard_shell::mlog!("dock 重建失败：{e:?}");
                    }
                }
            }

            let now = Instant::now();
            // 点击期间主循环的最大停顿（判据：点了之后 UI 不该停）——真机验收用
            if let Ok(mut g) = ITER_LAST.lock() {
                if let Some(prev) = *g {
                    let us = now.duration_since(prev).as_micros() as u64;
                    if CLICK_BUSY.load(Ordering::Relaxed)
                        && us > CLICK_MAXGAP_US.load(Ordering::Relaxed)
                    {
                        CLICK_MAXGAP_US.store(us, Ordering::Relaxed);
                    }
                }
                *g = Some(now);
            }
            if CLICK_REPORT.swap(false, Ordering::Relaxed) {
                minicard_shell::mlog!(
                    "点击期间主循环最大停顿 {:.1} ms",
                    CLICK_MAXGAP_US.swap(0, Ordering::Relaxed) as f32 / 1000.0
                );
            }
            let (y, mo, d, hh, mm, _) = now_parts();
            let date = date_text(y, mo, d, now_parts().5);
            let lunar_txt = lunar::lunar_text(y, mo, d).unwrap_or_default();

            // ── 采样健康度：性能/磁盘/网络三卡的「等待数据…／数据异常」都按它判 ──
            // 判据与已删除的旧 WebView 版浏览器同一条（`card.html::computeState`）：没有快照 = 空态，
            // 3.5s 没有新值 = 异常。`at` 由采样线程每拍打（`data::DataSnapshot::at`），
            // 不能拿「数值变了没有」去推 —— 空载机器的 CPU/内存/网速/盘占用能一连几秒一模一样。
            let health = {
                let s = snap.read().unwrap();
                DataHealth::of(s.at, unix_ms())
            };
            // 健康度换档（正常 ↔ 空/异常）的那一拍立刻重绘：数据断了以后不会再有
            // 采样事件叫醒卡片，光等 refresh 节拍最多要 60s 才看见「数据异常」。
            if health != last_health {
                last_health = health;
                for win in wins.iter_mut() {
                    if matches!(
                        win.kind,
                        CardKind::Performance | CardKind::Disks | CardKind::NetRate
                    ) {
                        win.next_draw = now;
                    }
                }
            }

            // ── 天气刷新后立刻重绘 ──
            // 天气卡的 refresh_ms 会被钳到 60s，而天气线程是 10 分钟一轮；不在这里唤醒的话，
            // 新天气最多要等 60s 才上屏（且「城市改了 → 立刻刷」也看不见）。
            {
                let cur = wshared
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|s| s.at)
                    .unwrap_or(i64::MIN);
                for win in wins.iter_mut() {
                    if let State::Weather { seen_at } = &win.state {
                        if *seen_at != cur {
                            win.next_draw = now;
                        }
                    }
                }
            }

            // ── 磁盘卡高度跟盘数走（派生值，绝不写回 config） ──
            // 1 盘 60 / 2–3 盘 120 / 4–5 盘 180，与 `config::disk_height_px` 同源。
            // 只在数据新鲜时跟随：采样没到、或中途断了，都保持当前高度
            // （不然启动瞬间会先缩成 180 的空档再弹回来）。拖动中跳过 ——
            // 换尺寸会跟磁吸/落点吸附打架（外壳 `sync_disk_height` 同一条规则）。
            {
                let disk_n = snap.read().unwrap().disks.len();
                let dragging = DRAG.lock().unwrap().is_some();
                for win in wins.iter_mut() {
                    let Some(want) =
                        disk_height_for(win.kind, win.h, disk_n, health, dragging)
                    else {
                        continue;
                    };
                    match set_card_height(win, want) {
                        Ok(()) => minicard_shell::mlog!(
                            "磁盘卡高度：{disk_n} 盘 → {want:.0}px（窗口 {:.0}×{:.0}）",
                            win.w,
                            win.h
                        ),
                        Err(e) => minicard_shell::mlog!("磁盘卡换高度失败：{e:?}"),
                    }
                }
            }

            // 悬停：指针在哪张卡上（卡片内坐标），变了就立刻重绘
            let mut cur_pt = POINT::default();
            let _ = GetCursorPos(&mut cur_pt);
            let under = WindowFromPoint(cur_pt);
            let dragging_hwnd = DRAG
                .lock()
                .unwrap()
                .as_ref()
                .filter(|d| d.moved)
                .map(|d| d.hwnd);
            for win in wins.iter_mut() {
                let hov = if dragging_hwnd == Some(win.hwnd.0 as isize) {
                    None
                } else if under == win.hwnd {
                    let mut r = RECT::default();
                    if GetWindowRect(win.hwnd, &mut r).is_ok() {
                        let k = 96.0 / win.dpi.max(1.0);
                        Some(((cur_pt.x - r.left) as f32 * k, (cur_pt.y - r.top) as f32 * k))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let Some(g) = win.gfx.as_mut() else { continue };
                if g.hover != hov {
                    g.hover = hov;
                    win.next_draw = now;
                }
            }

            // config 热载：设置/卡片选项改完不用重启绘制进程
            {
                let now_stamp = if cfg_stamp_at.elapsed().as_millis() >= 25 {
                    cfg_stamp_at = now;
                    Some(Config::stamp())
                } else {
                    None
                };
                if now_stamp.is_some_and(|s| s != cfg_stamp) {
                    // P0：先把壳投进来的意图吃掉（会反过来重写 cards/dock/runtime），再热载。
                    // 两件事必须在同一个判定里做 —— 「意图生效」本身就是一次「配置变了」。
                    let mut fresh = Config::load();
                    match fresh.poll_inbox() {
                        Ok(0) => {}
                        Ok(n) => minicard_shell::mlog!("inbox：应用 {n} 条意图"),
                        Err(e) => minicard_shell::mlog!("inbox 应用失败: {e}"),
                    }
                    cfg_stamp = Config::stamp();
                    let nc = Config::load();
                    // 卡片可能被增删/换序：先把窗口的 cfg_idx 按 id 对齐到新 config。
                    // 不先对齐的话，下面按 index 读 card.pinned/pos/refresh 会串到别的卡上。
                    remap_cfg_idx(&mut wins, &nc);
                    set_notify_enabled(notify_wanted(&nc));
                    SNAP_ON.store(nc.settings.snap_on_drag, std::sync::atomic::Ordering::Relaxed);
                    SNAP_GAP.store(
                        nc.settings.card_gap.round() as i32,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    // 强调色 / 玻璃深浅变了 → 立即重建调色板；玻璃厚度只更新目标值，按帧补间（见下方）。
                    // settings.theme 即玻璃深浅选择（Light=白纱浅玻璃 / Dark=黑纱深玻璃）。
                    let pal_changed = nc.settings.accent != cfg.settings.accent
                        || nc.settings.theme != cfg.settings.theme
                        || nc.settings.text_light != cfg.settings.text_light;
                    if pal_changed {
                        pal = Palette::new(glass_cur, false)
                            .with_dark_text(!nc.settings.text_light)
                            .with_accent(nc.settings.accent)
                            .with_glass_dark(
                                nc.settings.theme != minicard_core::config::Theme::Light,
                            );
                        // 玻璃深浅变了：存量窗（卡片/Dock/通知面板）的背板曲线一并切
                        // （浅玻璃=Lift 统一档 / 深玻璃=Darken 限亮）。
                        // 文字深浅只换墨色、不换材质（修订八）。
                        if nc.settings.theme != cfg.settings.theme {
                            let m = glass_backdrop_mode(nc.settings.theme);
                            for w in wins.iter() {
                                if let Some(g) = w.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            if let Some(dw) = dock_win.as_mut() {
                                if let Some(g) = dw.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            minicard_shell::mlog!("config 热载：背板模式切到 {}", m.label());
                        }
                        // 主界面改强调色/主题不再重启绘制进程：Dock 有自己 1s 的静置节拍，
                        // 这里显式作废签名，颜色当拍就跟上（卡片在下面统一 next_draw）。
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                        }
                        minicard_shell::mlog!(
                            "config 热载：强调色 rgb{:?} / 玻璃深浅 {:?} / 文字浅色 {}",
                            nc.settings.accent,
                            nc.settings.theme,
                            nc.settings.text_light
                        );
                    }
                    glass_target = nc.settings.glass_alpha as f32;
                    // 模糊强度 → 只更新目标值；重切玻璃放进补间里按帧做（节流），Dock 不再重建。
                    let blur_changed = nc.settings.glass_blur != cfg.settings.glass_blur;
                    if blur_changed {
                        blur_target = nc.settings.glass_blur as f32;
                        minicard_shell::mlog!("config 热载：模糊目标 {}px", blur_target);
                    }
                    // 层级档改了：就地重摆（以前要重启绘制进程）
                    if !matches_theme_str(nc.settings.z_order, cfg.settings.z_order) && !topmost {
                        for win in wins.iter() {
                            // 桌面卡片仍跟随 settings.z_order；通知面板跟 Dock 恒置顶，不再读旧 dock.z。
                            if win.panel {
                                apply_overlay_z(win.hwnd, nc.dock.z);
                            } else {
                                apply_z(win.hwnd, nc.settings.z_order);
                            }
                        }
                        minicard_shell::mlog!("config 热载：层级 {:?}", nc.settings.z_order);
                    }
                    let dragging_now = DRAG.lock().unwrap().is_some();
                    for win in wins.iter_mut() {
                        // 通知面板不是 config 卡片：只跟设置里的正文/每应用条数走
                        if win.panel {
                            if let State::Notify { show_body, per_app, .. } = &mut win.state {
                                *show_body = nc.settings.notify_show_body;
                                *per_app = nc.settings.notify_max_per_app.clamp(1, 3) as usize;
                            }
                            win.next_draw = now;
                            continue;
                        }
                        if let Some(card) = nc.cards.get(win.cfg_idx) {
                            win.refresh =
                                Duration::from_millis(card.refresh_ms.clamp(200, 60_000));
                            if let Some(e) = PINNED
                                .lock()
                                .unwrap()
                                .iter_mut()
                                .find(|(h, _)| *h == win.hwnd.0 as isize)
                            {
                                e.1 = card.pinned;
                            }
                            // 主界面位置面板 / 外部改 config：原生窗不在主进程里，
                            // 只能由绘制进程按盘上的 pos 自己搬；拖动中不动（磁吸在跟手）。
                            if !dragging_now {
                                let mut r = RECT::default();
                                if GetWindowRect(win.hwnd, &mut r).is_ok() {
                                    let tx = card.pos[0].round() as i32;
                                    let ty = card.pos[1].round() as i32;
                                    if r.left != tx || r.top != ty {
                                        let _ = SetWindowPos(
                                            win.hwnd,
                                            None,
                                            tx,
                                            ty,
                                            0,
                                            0,
                                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                        );
                                        // 位置热载可能把卡搬到另一块屏：刷新率跟着重探
                                        retime_card(win);
                                    }
                                }
                            }
                            match &mut win.state {
                                State::Perf { show_gpu, .. } => *show_gpu = card.show_gpu,
                                State::Disks { warn90 } => *warn90 = card.warn90,
                                State::Notify {
                                    show_body,
                                    per_app,
                                    ..
                                } => {
                                    *show_body = nc.settings.notify_show_body;
                                    *per_app = nc.settings.notify_max_per_app.clamp(1, 3) as usize;
                                }
                                _ => {}
                            }
                        }
                        win.next_draw = now;
                    }
                    // Dock 的尺寸/条目数/位置/圆角相关项变了 → 重建 Dock 窗
                    // （settings 页里改 48↔64 档、隐藏桌面图标、Dock 换边都在这里生效）
                    let dock_geom_changed = {
                        let a = &cfg.dock;
                        let b = &nc.dock;
                        a.size != b.size
                            // 条目增删、换序、改路径/图标/分隔线都重建：图标位图与条目下标绑定，
                            // 外部（主界面 / inbox）改了 items 而只重画不重建同样会串图标。
                            || a.items != b.items
                            || a.cx != b.cx
                            || a.y != b.y
                            || a.enabled != b.enabled
                            || a.notify != b.notify
                            || a.sys_audio != b.sys_audio
                            || a.sys_network != b.sys_network
                            || a.sys_battery != b.sys_battery
                    };
                    cfg = nc;
                    // 卡片增删：按 id 对齐窗口集合，只补/撤差集（不重启进程 → 不闪）。
                    // 桌面卡片页「显示在桌面」（含模板新建、同 id 恢复）都走这条。
                    reconcile_card_windows(
                        &mut wins,
                        &cfg,
                        blur,
                        topmost,
                        cls,
                        hinst.into(),
                        dpi_sys,
                        &wshared,
                        &mut timing_seen,
                    );
                    // 只有尺寸/条目数/位置/圆角等几何项才重建 Dock 窗（含 Gfx）。
                    // 模糊/白纱变化绝不走这里 —— 重建 swapchain 会留一帧空档，就是「Dock 闪」。
                    if dock_geom_changed {
                        if cfg.dock.enabled {
                            if let Some(dw) = dock_win.as_mut() {
                                match dock_rebuild(dw, &cfg, blur) {
                                    Ok(()) => minicard_shell::mlog!("config 热载：Dock 重建"),
                                    Err(e) => minicard_shell::mlog!("config 热载：Dock 重建失败 {e:?}"),
                                }
                            }
                        }
                        // Dock 层级热载：四个弹层中仍开着（含仍在收起动画中的）立即按新档位应用一次，
                        // 不关闭、不重建；随后本拍 Dock 帧的跟随器负责把它们的物理位置校正到新几何。
                        if let Some(p) = wins.iter().find(|w| w.panel) {
                            if PANEL_OPEN.load(Ordering::Relaxed) || p.panel_anim.is_some() {
                                apply_overlay_z(p.hwnd, cfg.dock.z);
                            }
                        }
                        if let Some(ap) = audio_panel.as_mut() {
                            if ap.open || ap.anim.is_some() {
                                apply_overlay_z(ap.hwnd, cfg.dock.z);
                            }
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open || aux.anim.is_some() {
                                apply_overlay_z(aux.hwnd, cfg.dock.z);
                            }
                        }
                        if !cfg.dock.enabled {
                            // Dock 被关掉：四个弹层按正常收起动画收起并归还焦点
                            if PANEL_OPEN.load(Ordering::Relaxed) {
                                panel_hide(&mut wins);
                            }
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide();
                            }
                        } else if !cfg.dock.notify && PANEL_OPEN.load(Ordering::Relaxed) {
                            // 只关了通知铃铛：通知面板正常收起；音频/网络/电量各自看自己的锚点
                            panel_hide(&mut wins);
                        }
                        // 其余几何变化（cx/y、图标尺寸、增删图标、状态格开关）不再无条件 hide 面板：
                        // 仍在打开/收起中的弹层由本拍主循环的 follow_overlays 按新 Dock 帧跟随；
                        // 只有当前打开页的锚点真的消失（对应状态格被关）才会被正常收起。
                        if cfg.dock.enabled
                            && (cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery)
                        {
                            sys_init();
                        }
                    }
                }
            }

            // ── 玻璃厚度 / 模糊的逐帧补间 ───────────────────────────────────
            // 白纱 alpha 直接重算调色板（廉价，每帧追）；模糊 σ 交给合成器（换 effect brush，0.02ms 级）。
            // 两者都追到目标后就完全静默，不额外烧 CPU。
            let mut glass_tweening: bool;
            {
                // 静置时 tween_t0 会被清掉，第一帧按 1/60s 起步；之后用真实帧间隔并夹到
                // 16ms，避免偶发的长迭代把一帧推大半程（看起来还是「一帧一跳」）。
                let dt = tween_t0
                    .map(|t| now.duration_since(t).as_secs_f32().clamp(0.0, 0.016))
                    .unwrap_or(1.0 / 60.0);
                tween_t0 = Some(now);
                let tau = 0.07;   // τ≈70ms，约 200ms 落位
                let glass_prev = glass_cur;
                glass_cur = approach(glass_cur, glass_target, dt, tau);
                glass_tweening = glass_cur != glass_prev;
                let blur_prev = blur;
                blur = approach(blur, blur_target, dt, tau);
                let blur_moved = blur != blur_prev;
                if glass_tweening {
                    pal = Palette::new(glass_cur, false)
                        .with_dark_text(!cfg.settings.text_light)
                        .with_accent(cfg.settings.accent)
                        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
                }
                // 合成器背板：σ 一改就是换一支 effect brush（实测 0.02ms），逐帧跟手没有成本。
                // 白纱厚度补间要逐帧重画卡面（palette 变了，不推 next_draw 会等到 refresh 才生效）。
                if blur_moved || glass_tweening {
                    for win in wins.iter_mut() {
                        if blur_moved {
                            if let Some(g) = win.gfx.as_ref() {
                                g.set_backdrop_sigma(blur);
                            }
                        }
                        win.next_draw = now;
                    }
                }
                if glass_tweening || blur_moved {
                    if let Some(dw) = dock_win.as_mut() {
                        if blur_moved {
                            if let Some(g) = dw.gfx.as_ref() {
                                g.set_backdrop_sigma(blur);
                            }
                        }
                        dw.last_sig = 0;   // 强制重画（静置时 Dock 1s 才画一次）
                    }
                }
                glass_tweening |= blur_moved;
                // 彻底停住后清掉时基：下一次滑块动起来时第一帧只走一小步，不跳变。
                if !glass_tweening {
                    tween_t0 = None;
                }
            }

            // 刷新邻居矩形表（磁吸用）：拖动时每帧刷新；平时 250ms 一次就够，
            // 不必 60 次/秒白打 10 个 GetWindowRect。
            let drag_now = DRAG.lock().unwrap().is_some();
            if drag_now || now >= rects_at {
                rects_at = if drag_now { now } else { now + Duration::from_millis(250) };
                let mut rects = Vec::with_capacity(wins.len());
                for win in wins.iter() {
                    // 通知面板不是桌面卡：不参与磁吸/邻居计算
                    if win.panel {
                        continue;
                    }
                    let mut r = RECT::default();
                    if GetWindowRect(win.hwnd, &mut r).is_ok() {
                        rects.push((win.hwnd.0 as isize, (r.left, r.top, r.right, r.bottom)));
                    }
                }
                *CARD_RECTS.lock().unwrap() = rects;
            }

            // Dock：悬停放大 + 名字气泡（每帧算，指针不动就不重绘）
            let mut dock_busy = false;
            let mut dock_paint_ms = 0.0f32;
            // Dock 的显示帧长（无 Dock 时给个无害的 60Hz；dock_busy=false 时不会用到）
            let mut dock_frame_step = Duration::from_micros(16_667);
            if let Some(dw) = dock_win.as_mut() {
                let dpi = dw.dpi;
                // 回收站：空桶/满桶是两张不同的系统图标。1s 只读查一次项数（清空线程返回后置脏立即查），
                // 状态真的翻转了才重新取缓存 PNG 并换位图——平时零开销、不动 swapchain（不闪 Dock）。
                let recycle_dirty = RECYCLE_REFRESH.swap(false, Ordering::Relaxed);
                if recycle_dirty || now >= dw.next_recycle {
                    dw.next_recycle = now + Duration::from_millis(1000);
                    if let Some(idx) = cfg.dock.items.iter().position(|it| it.is_recycle_bin()) {
                        // 只读查询失败（None）时保持上一次已知状态，不把「查不到」误判成空桶
                        if let Some(full) = minicard_core::recycle::query().map(|i| i.items > 0) {
                        if full != dw.recycle_full {
                            let DockWin {
                                gfx,
                                icons,
                                recycle_full,
                                last_sig,
                                ..
                            } = dw;
                            *recycle_full = full;
                            let bmp = gfx.as_ref().and_then(|g| {
                                recycle_icon_path(full)
                                    .and_then(|p| minicard_draw::image::decode_file(&p).ok())
                                    .and_then(|img| {
                                        let small = minicard_draw::image::downscale(&img, 96);
                                        minicard_draw::image::bitmap(g, &small).ok()
                                    })
                            });
                            if let Some(slot) = icons.get_mut(idx) {
                                *slot = bmp;
                                *last_sig = 0; // 强制重画这一帧
                            }
                            minicard_shell::mlog!(
                                "dock 回收站：{} → 图标 {}",
                                if full { "非空" } else { "已清空" },
                                if icons.get(idx).and_then(|o| o.as_ref()).is_some() {
                                    "已换"
                                } else {
                                    "缺失（退回色块）"
                                }
                            );
                        }
                        }
                    }
                }
                // Dock 交互/放大动画：每个显示帧一步（200Hz → 5ms）；MC_DOCK_HZ 只留给台架覆盖
                let dock_step = dock_step_of(&dw.timing);
                dock_frame_step = dock_step;
                // ── 智能避让：25Hz 限频读前台档位；热区回差与滑移每拍沿主循环推进 ──
                if now >= dw.next_probe {
                    dw.last_probe = now;
                    dw.observed_mode = autohide::probe(dw.hwnd);
                    dw.next_probe = now + autohide::PROBE_INTERVAL;
                }
                if let Some((mon, _work)) = autohide::monitor_rects(dw.hwnd) {
                    dw.mon = mon;
                }
                let mut cursor_pt = POINT::default();
                let _ = GetCursorPos(&mut cursor_pt);
                let hz = dock_hotzone(dw, &cfg.dock);
                let ptr_raw = dw.pointer(dpi);
                let hotzone_hit =
                    autohide::cursor_in_bottom_hotzone((cursor_pt.x, cursor_pt.y), hz);
                let bar_bottom_px = dw.origin.1
                    + (dw.t.h * if dpi > 0.0 { dpi / 96.0 } else { 1.0 }).round() as i32;
                // 已唤出后，条底到屏幕底边之间的通道保持唤出，避免鼠标沿 Dock 上下移动穿过
                // 十几像素空隙时被采到“既不在热区也不在条内”而抖落；隐藏态它不参与唤出。
                let bridge_hit = dw.auto.revealed()
                    && autohide::cursor_in_reveal_bridge(
                        (cursor_pt.x, cursor_pt.y),
                        hz,
                        bar_bottom_px,
                    );
                let overlay_open = PANEL_OPEN.load(Ordering::Relaxed)
                    || audio_panel.as_ref().is_some_and(|p| p.open)
                    || aux_panel.as_ref().is_some_and(|p| p.open);
                let upd = dw.auto.update(
                    dw.observed_mode,
                    autohide::DockSignals {
                        hotzone: hotzone_hit,
                        on_dock: ptr_raw.is_some() || bridge_hit,
                        dragging: dw.drag_from.is_some(),
                        overlay_open,
                    },
                );
                if upd.mode_changed() {
                    minicard_shell::mlog!(
                        "Dock 避让：{} → {}",
                        upd.previous.as_str(),
                        upd.mode.as_str()
                    );
                }
                if dw.auto.mode() == autohide::DockMode::Immersive {
                    // 全屏应用/游戏优先：通知、音频、网络、电量面板连正在跑的收起动画也立即藏窗。
                    panel_dismiss_now(&mut wins);
                    if let Some(ap) = audio_panel.as_mut() {
                        ap.dismiss_now();
                    }
                    if let Some(aux) = aux_panel.as_mut() {
                        aux.dismiss_now();
                    }
                }
                let slide_target_now =
                    autohide::slide_target(dw.auto.mode(), dw.auto.revealed());
                let gap_s = (now - dw.last_t).as_secs_f32();
                dw.last_t = now;
                let slide_flipped = slide_target_now != dw.slide_to;
                dw.slide_to = slide_target_now;
                let slide_dt =
                    dock_anim_dt(gap_s, dock_step.as_secs_f32(), slide_flipped);
                let slide_was_moving = dw.slide != slide_target_now || dw.slide_v != 0.0;
                if slide_was_moving {
                    let (p, v) = autohide::step_slide(
                        dw.slide,
                        dw.slide_v,
                        slide_target_now,
                        slide_dt,
                    );
                    dw.slide = p;
                    dw.slide_v = v;
                } else {
                    dw.slide = slide_target_now;
                    dw.slide_v = 0.0;
                }
                let dock_slide_moving = dw.slide != slide_target_now || dw.slide_v != 0.0;
                // 下潜目标出现即失去输入；回浮（含 Normal 恢复）必须精确归 0 才恢复交互。
                let want_interactive =
                    slide_target_now == 0.0 && dw.slide == 0.0 && dw.slide_v == 0.0;
                sync_dock_interaction(dw, &cfg.dock, want_interactive, now);
                sync_dock_root_offset(dw, false);
                // 验收用：`MC_DOCK_DEMO=<窗内 x>` 把指针钉死，不依赖真鼠标（截图取证）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                let demo_x = std::env::var("MC_DOCK_DEMO").ok().and_then(|s| s.parse::<f32>().ok());
                #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
                let demo_x: Option<f32> = None;
                // 性能台架：`MC_DOCK_SWEEP=1` 让指针在条上来回扫（真鼠标会被抢走，量不了帧率）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                let sweep_x = if std::env::var("MC_DOCK_SWEEP").is_ok() {
                    use std::sync::OnceLock;
                    static T0: OnceLock<Instant> = OnceLock::new();
                    let t0 = T0.get_or_init(Instant::now);
                    let s = t0.elapsed().as_secs_f32();
                    // 扫掠幅度不出条：旧的 380 比条半宽还大（条宽 520 → 半宽 260），
                    // 约 47% 时间指针被 clamp 停在条外、内容不变 → 合法跳帧，会把
                    // 「两次 paint 的间隔」拉成 ~150 ms 的假停顿（2026-11-05 已归因）
                    let amp = (dw.t.w / 2.0 - 60.0).max(40.0);
                    Some((dw.t.w / 2.0 + amp * (s * 1.4).sin()).clamp(0.0, dw.t.w))
                } else {
                    None
                };
                #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
                let sweep_x: Option<f32> = None;
                // 未到位/隐藏时不接受任何悬停命中（原始 ptr_raw 只用于热区回差判定）。
                let ptr = if dw.input_interactive { ptr_raw } else { None };
                let px_in = if dw.input_interactive {
                    match (demo_x, sweep_x) {
                        (Some(x), _) => Some(x),
                        (None, Some(x)) => Some(x),
                        _ => ptr.map(|p| p.0),
                    }
                } else {
                    None
                };
                let hit = px_in;
                // 进出场：临界阻尼（τ=50ms），与已删除的旧 WebView 版 `dock.html` 同一个时钟感
                let target = if hit.is_some() { 1.0 } else { 0.0 };
                if let Some(x) = px_in {
                    dw.px = x;
                }
                // ⚠️ 动画的时间基（2026-11-27 修「鼠标一移上去，图标一帧就变大」）：
                // 静置时这个循环 50ms 才醒一次（循环末尾 `earliest = now + 50ms`，Dock 自己的
                // `next_draw` 更是 1s 一拍），所以「上一拍到现在」在起播那一拍是 50ms —— 可动画
                // 一个像素都还没长。旧代码直接拿它当 dt（clamp 上界又正好是 50ms），τ=50ms 的
                // 临界阻尼一步就把 0→1 走完（显式欧拉：v=τ⁻²·dt=20、x=v·dt=1.0）→ 一帧变大。
                // 目标一翻转（指针进 / 出条）= 动画从这一拍才开始：起播帧只按一个显示帧推进。
                let flipped = target != dw.ease_to;
                dw.ease_to = target;
                let frame_dt = dock_anim_dt(gap_s, dock_step.as_secs_f32(), flipped);
                let moving = (dw.ease - target).abs() > 0.0015 || dw.ease_v.abs() > 0.01;
                if moving {
                    let dt = frame_dt;
                    let (e, v) =
                        minicard_cards::dock::step_ease(dw.ease, dw.ease_v, target, dt, 0.05);
                    dw.ease = e;
                    dw.ease_v = v;
                } else if target == 0.0 {
                    dw.ease = 0.0;
                    dw.ease_v = 0.0;
                } else {
                    dw.ease = 1.0;
                    dw.ease_v = 0.0;
                }
                dock_busy = moving || hit.is_some() || dock_slide_moving;
                // 输入表面改由真实指针位置逐拍判定：放大时也只让可见玻璃条/图标/提醒吃鼠标。
                // 运行点：2s 一轮（可见顶层窗口 → exe），变了就强制重绘一次
                if now >= dw.next_running {
                    let set = RUNNING_SET
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .unwrap_or_default();
                    let want: Vec<bool> = cfg
                        .dock
                        .items
                        .iter()
                        .map(|it| {
                            // 内置回收站不是应用：不亮运行点（哪怕资源管理器正开着）
                            !it.is_recycle_bin()
                                && crate::appwin::item_running(
                                    &crate::appwin::match_key(&it.path),
                                    &set,
                                )
                        })
                        .collect();
                    if want != dw.running {
                        let n_on = want.iter().filter(|b| **b).count();
                        minicard_shell::mlog!("dock 运行点：{n_on}/{}", want.len());
                        dw.running = want;
                        dw.last_sig = 0;
                    }
                    dw.next_running = now + Duration::from_millis(120);
                }
                // 验收钩子 `MC_DOCK_DRAG=<from>:<窗内 x>`：一次跑完「按下 → 拖 → 松手」，
                // 不依赖真鼠标（用户鼠标一动，注入的拖拽就被抢走，量不了）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Ok(spec) = std::env::var("MC_DOCK_DRAG") {
                    use std::sync::OnceLock;
                    use std::sync::atomic::{AtomicBool, Ordering as AO};
                    static FIRED: AtomicBool = AtomicBool::new(false);
                    static T0: OnceLock<Instant> = OnceLock::new();
                    if !FIRED.load(AO::Relaxed) {
                        let t0 = *T0.get_or_init(Instant::now);
                        let el = t0.elapsed().as_secs_f32();
                        if let Some((from_s, to_s)) = spec.split_once(':') {
                            let from: usize = from_s.parse().unwrap_or(0);
                            let to: f32 = to_s.parse().unwrap_or(0.0);
                            if el > 0.4 && el < 0.8 {
                                let cx = dw.t.side + cfg.dock.item_center_x(from);
                                *DOCK_PRESS.lock().unwrap() = Some((from, cx, 204.0));
                            } else if el >= 0.8 && el < 1.6 {
                                if dw.drag_from.is_none() {
                                    dw.drag_from = Some(from);
                                    minicard_shell::mlog!("dock 拖拽开始：from={from} → x={to}");
                                }
                                dw.drag_x = to;
                                dw.last_sig = 0;
                            } else if el >= 1.6 && dw.drag_from.is_some() {
                                let _ = EVENTS.lock().unwrap().push(UiEvent::DockDrop { x: to });
                                *DOCK_PRESS.lock().unwrap() = None;
                                FIRED.store(true, AO::Relaxed);
                            }
                        }
                    }
                }
                // 拖着走：按下时命中的图标 + 挪动超过 4px → 进入拖拽排序
                if dw.drag_from.is_none() {
                    if let (Some((i, px0, py0)), Some((x, y))) =
                        (*DOCK_PRESS.lock().unwrap(), ptr)
                    {
                        if (x - px0).abs() + (y - py0).abs() > 4.0 {
                            dw.drag_from = Some(i);
                            dw.drag_x = x;
                            dw.bubble_a = 0.0;
                            dw.flash = None;
                            dw.last_sig = 0;
                        }
                    }
                }
                if dw.drag_from.is_some() {
                    if let Some((x, _)) = ptr {
                        dw.drag_x = x.clamp(0.0, dw.t.w);
                    }
                }
                // 系统状态（E2）：快照先到手（电量几何对齐要用）；开关全关时多一次
                // 内存 clone 的成本可忽略（worker 不在时直接 None，不起线程）
                let sys_snap = if cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery {
                    sys_snapshot()
                } else {
                    None
                };
                // 电量槽可见性与当前 Tokens 不一致（首次采样落定/设备变更）→ 重建一次 Dock 窗。
                // 台式机：未知→确认无电池时 desired 恒 false，永不触发；笔记本：只触发一次。
                {
                    let want_bat = cfg.dock.sys_battery
                        && sys_snap
                            .as_ref()
                            .map(|s| s.power.has_battery == Some(true))
                            .unwrap_or(false);
                    if want_bat != dw.t.sys_battery {
                        // 只收起「正开着且锚点就是电量槽」的电量页；音频页/网络页的锚点仍在，
                        // 不牵连关闭——重建后本拍下面的跟随器会把它们移到新 Dock 几何上。
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open && aux.kind == AuxKind::Battery {
                                aux.hide();
                            }
                        }
                        match dock_rebuild(dw, &cfg, blur) {
                            Ok(()) => {
                                dw.last_sig = 0;
                                minicard_shell::mlog!("dock 电量槽可见性变化：重建");
                            }
                            Err(e) => minicard_shell::mlog!("dock 电量槽重建失败: {e:?}"),
                        }
                    }
                }
                // 几何每帧算一份：命中与绘制必须同源
                let tk = dw.t;
                let dragging = dw.drag_from.is_some();
                let mut geo = tk.geo(&cfg.dock, if dragging { None } else { Some(dw.px) }, dw.ease);
                // 松手回弹：各槽从「旧位置」滑到「新位置」（140ms easeOutCubic）
                if let Some(t0) = dw.settle_t0 {
                    let u = now.duration_since(t0).as_secs_f32() / 0.14;
                    if u < 1.0 {
                        let e = 1.0 - (1.0 - u).powi(3);
                        for (i, c) in geo.cx.iter_mut().enumerate() {
                            if let Some(old) = dw.settle_from.get(i) {
                                *c += (old - *c) * (1.0 - e);
                            }
                        }
                    } else {
                        dw.settle_t0 = None;
                    }
                }
                // demo/sweep 时用钉住的 x（否则真鼠标在哪气泡就去哪，截图不可复现）
                let hover_pt = if demo_x.is_some() || sweep_x.is_some() {
                    px_in.map(|x| (x, tk.icon_bottom() - tk.size / 2.0))
                } else {
                    ptr
                };
                // 指针压在铃铛上：不开图标放大（否则只有最后一个图标被吸大）；
                // 区域仍按 ease 放开，铃铛可点。
                let bell_hover = hover_pt
                    .map(|(x, y)| minicard_cards::dock::hit_bell(&tk, &geo, x, y))
                    .unwrap_or(false);
                // 状态格同理（E2）：指针落在任一状态格时整体按 px=None 重算 geo，
                // 抑制最后一个图标被吸大；命中优先级 状态格 > 图标/铃铛 在点击侧保证。
                let sys_hover = hover_pt
                    .and_then(|(x, y)| minicard_cards::dock::hit_sys(&tk, &geo, x, y));
                if bell_hover || sys_hover.is_some() {
                    geo = tk.geo(&cfg.dock, None, dw.ease);
                }
                let hover_i = hover_pt.and_then(|(x, y)| minicard_cards::dock::hit(&tk, &geo, x, y));
                // 四个弹层统一跟随当前帧 Dock：通知 / 音频 / 网络 / 电量都按 dock_overlay 的
                // 槽中线 + 条顶 − PANEL_GAP 算目标物理矩形；正在显示或仍在收起动画中的都要跟。
                // 只搬窗（SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE）并同步弹入锚点，不重画、不动焦点。
                let overlay_work = work_area(dw.hwnd)
                    .unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2));
                follow_overlays(
                    &mut wins,
                    &mut audio_panel,
                    &mut aux_panel,
                    (dw.origin.0, dw.origin.1),
                    dw.dpi,
                    &geo,
                    overlay_work,
                );

                // ── 通知融合：未读数 / 铃铛 / 到达提醒 ──
                // 未读数 300ms 刷一次（快照是 20 条内存拷贝，别每帧锁）；变了强制重绘
                if now >= dw.badges_at {
                    dw.badges_at = now + Duration::from_millis(300);
                    let (b, u) = if notify_enabled() {
                        let snap = notify_service().snapshot();
                        unread_badges(&cfg.dock.items, &snap)
                    } else {
                        (vec![0; cfg.dock.items.len()], 0)
                    };
                    if b != dw.badges || u != dw.unread {
                        // 这 240ms 里：0→N 的角标「从无到有」长出来，N→M 的角标轻鼓一下；
                        // 没变的角标不动（别让整条 Dock 的角标一起跳）
                        if dw.badge_kind.len() != b.len() {
                            dw.badge_kind = vec![0; b.len()];
                            dw.badge_k = vec![1.0; b.len()];
                        }
                        for i in 0..b.len() {
                            let old = dw.badges.get(i).copied().unwrap_or(0);
                            let new = b[i];
                            dw.badge_kind[i] = if new == old {
                                0
                            } else if old == 0 {
                                1
                            } else {
                                2
                            };
                        }
                        dw.bell_kind = if u == dw.unread {
                            0
                        } else if dw.unread == 0 {
                            1
                        } else {
                            2
                        };
                        if dw.bell_kind > 0 || dw.badge_kind.iter().any(|k| *k > 0) {
                            dw.badge_t0 = Some(now);
                        }
                        dw.badges = b;
                        dw.unread = u;
                        dw.last_sig = 0;
                    }
                }
                // 到达提醒：新消息 → 铃铛摆一下（ticker 自己走 alpha 进场）
                let arrived = poll_ticker(&cfg, now);
                if arrived {
                    dw.bell_ring_t0 = Some(now);
                }
                if !dw.input_interactive {
                    // 隐藏/滑移途中不保留任何会落进顶部预留的浮动内容（包括验收注入的提醒）。
                    if let Ok(mut g) = TICKER.lock() {
                        *g = None;
                    }
                    TICKER_VISIBLE.store(false, Ordering::Relaxed);
                }
                // ticker 压在指针下就续命（4s → 每次 +0.8s），点它由 DockClick 分支处理
                let ticker_hover = {
                    let g = TICKER.lock().unwrap();
                    match g.as_ref() {
                        Some(st) => {
                            let cx = st
                                .icon_idx
                                .and_then(|i| geo.cx.get(i).copied())
                                .unwrap_or(geo.bell_cx);
                            hover_pt
                                .map(|(x, y)| {
                                    minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y)
                                })
                                .unwrap_or(false)
                        }
                        None => false,
                    }
                };
                tick_ticker(now, frame_dt, ticker_hover);
                let (ticker_a, ticker_animating) = {
                    let g = TICKER.lock().unwrap();
                    match g.as_ref() {
                        Some(st) => (st.a, (st.a - st.target).abs() > 0.01),
                        None => (0.0, false),
                    }
                };
                if ticker_animating {
                    dock_busy = true;
                }
                // 跨进程点击穿透：WS_EX_TRANSPARENT 是整窗开关，而视觉窗常驻整块 1468×236
                // 预留区。只有真实 OS 指针压在可见交互面（圆角条/放大图标/到达提醒），或正在
                // 按住拖拽时，才撤掉透明样式接鼠标；透明预留、气泡、放大余量带一律放给下层应用。
                // 悬停仍由全局 GetCursorPos 驱动，所以穿透状态不影响放大动画。
                let on_surface = if dw.input_interactive {
                    let s = if dw.dpi > 0.0 { dw.dpi / 96.0 } else { 1.0 };
                    let lx = (cursor_pt.x - dw.origin.0) as f32 / s;
                    let ly = (cursor_pt.y - dw.origin.1) as f32 / s;
                    let surface_hit = minicard_cards::dock::hit_surface(&tk, &geo, lx, ly)
                        || TICKER.lock().unwrap().as_ref().is_some_and(|st| {
                            let cx = st
                                .icon_idx
                                .and_then(|i| geo.cx.get(i).copied())
                                .unwrap_or(geo.bell_cx);
                            minicard_cards::dock::hit_ticker(&tk, cx, ticker_a, lx, ly)
                        });
                    surface_hit
                } else {
                    false
                };
                let holding = dw.drag_from.is_some()
                    || DOCK_PRESS.lock().unwrap().is_some()
                    || GetCapture() == dw.hwnd;
                set_dock_clickthrough(dw.hwnd, !dw.input_interactive || !(on_surface || holding));

                // ── 铃铛/角标的交互动效（与 ticker 同一条帧时间基） ──
                // 按下 0.90 / hover 1.07 / 静止 1.0：临界阻尼弹簧（τ=45ms，无过冲）
                dw.bell_press = BELL_PRESS.load(Ordering::Relaxed);
                let bell_target = if dw.bell_press {
                    0.90
                } else if bell_hover {
                    1.07
                } else {
                    1.0
                };
                let (bk, bv) = spring_step(dw.bell_k, dw.bell_k_v, bell_target, frame_dt, 0.045);
                dw.bell_k = bk;
                dw.bell_k_v = bv;
                let bell_moving =
                    (dw.bell_k - bell_target).abs() > 0.002 || dw.bell_k_v.abs() > 0.01;
                if !bell_moving {
                    dw.bell_k = bell_target;
                    dw.bell_k_v = 0.0;
                }
                let bell_rot = dw
                    .bell_ring_t0
                    .map(|t0| {
                        minicard_cards::dock::bell_ring_deg(now.duration_since(t0).as_secs_f32())
                    })
                    .unwrap_or(0.0);
                if dw
                    .bell_ring_t0
                    .is_some_and(|t0| now.duration_since(t0).as_secs_f32() >= minicard_cards::dock::BELL_RING_S)
                {
                    dw.bell_ring_t0 = None;
                }
                // 角标弹出：0→N 用 easeOutBack（0 → 1，过冲 ~10%），N→M 轻鼓 1.12 → 1.0
                let badge_p = dw
                    .badge_t0
                    .map(|t0| now.duration_since(t0).as_secs_f32() / minicard_cards::dock::BADGE_POP_S)
                    .unwrap_or(2.0);
                let badge_animating = badge_p < 1.0;
                if !badge_animating && dw.badge_t0.is_some() {
                    dw.badge_t0 = None;
                    dw.badge_kind.iter_mut().for_each(|k| *k = 0);
                    dw.bell_kind = 0;
                }
                if dw.badge_k.len() != dw.badges.len() {
                    dw.badge_k = vec![1.0; dw.badges.len()];
                }
                for i in 0..dw.badge_k.len() {
                    dw.badge_k[i] = match dw.badge_kind.get(i).copied().unwrap_or(0) {
                        1 if badge_animating => minicard_cards::dock::badge_pop_scale(badge_p),
                        2 if badge_animating => minicard_cards::dock::badge_bump_scale(badge_p),
                        _ => 1.0,
                    };
                }
                let bell_badge_k = match dw.bell_kind {
                    1 if badge_animating => minicard_cards::dock::badge_pop_scale(badge_p),
                    2 if badge_animating => minicard_cards::dock::badge_bump_scale(badge_p),
                    _ => 1.0,
                };
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if std::env::var("MC_DOCK_LOG").is_ok() {
                    use std::sync::atomic::{AtomicU64, Ordering as O};
                    static LAST: AtomicU64 = AtomicU64::new(0);
                    let ms = t_start.elapsed().as_millis() as u64;
                    if ms - LAST.load(O::Relaxed) >= 900 {
                        LAST.store(ms, O::Relaxed);
                        minicard_shell::mlog!(
                            "dock 状态：px_in={:?} hover={:?} a={:.2} ease={:.2} cx8={:?} k8={:?} bottom={:.1} pt={:?}",
                            px_in, hover_i, dw.bubble_a, dw.ease,
                            geo.cx.get(8).copied(), geo.ks.get(8).copied(),
                            tk.icon_bottom(), hover_pt
                        );
                    }
                }

                // 气泡：点击反馈（"启动中…"）优先，其次悬停的名字；120ms 淡入淡出
                let flash_left = dw
                    .flash
                    .as_ref()
                    .map(|f| dw.flash_ms - now.duration_since(f.t0).as_secs_f32())
                    .unwrap_or(-1.0);
                if flash_left <= 0.0 {
                    dw.flash = None;
                }
                // 四个自有格子（音频/网络/电量/铃铛）悬停**不弹气泡**（2026-12-16 用户拍板：
                // 状态格的文字信息留给点击后的面板/气泡闪报，hover 只做高亮）；
                // 图标气泡（hover_i）与点击反馈（flash）不受影响
                let bubble_target = if dragging || ticker_a > 0.01 {
                    0.0
                } else if flash_left > 0.0 || hover_i.is_some() {
                    1.0
                } else {
                    0.0
                };
                let dt_b = frame_dt;
                let bubble_moving = (dw.bubble_a - bubble_target).abs() > 0.001;
                if bubble_moving {
                    let dv = dt_b / 0.12;
                    dw.bubble_a = if bubble_target > dw.bubble_a {
                        (dw.bubble_a + dv).min(1.0)
                    } else {
                        (dw.bubble_a - dv).max(0.0)
                    };
                }
                let bubble_txt: Option<String> = if flash_left > 0.0 {
                    dw.flash.as_ref().map(|f| f.text.clone())
                } else if dw.bubble_a > 0.01 {
                    hover_i.and_then(|i| cfg.dock.items.get(i).map(|it| it.name.clone()))
                } else {
                    None
                };
                // 锚点：点击反馈挂在**被点的那条图标**上（指针移到别的图标 / 移出条也不换锚），
                // 其余情况跟悬停图标；最后才退回指针位置。每帧重算 = 气泡跟着图标缩小、平移。
                let flash_anchor = if flash_left > 0.0 {
                    dw.flash.as_ref().and_then(|f| f.anchor)
                } else {
                    None
                };
                let (bubble_cx, bubble_icon_top) =
                    bubble_geom(&geo, &tk, flash_anchor, hover_i, dw.px);
                let bubble = bubble_txt.as_ref().map(|s| minicard_cards::dock::Bubble {
                    text: s.as_str(),
                    cx: bubble_cx,
                    // 图标视觉顶边：图标缩小/放大时气泡跟着上下走（用户：启动中气泡定在原地）
                    icon_top: bubble_icon_top,
                    alpha: dw.bubble_a,
                });

                // 外部拖进来的落点线优先（拖放时条不放大，用静止态几何）
                let ext_drop = crate::drop::ui();
                let drag_draw = ext_drop
                    .map(|u| minicard_cards::dock::DragDraw {
                        from: usize::MAX,
                        x: u.x,
                        insert: u.insert,
                    })
                    .or_else(|| dw.drag_from.map(|from| {
                    // 插入位次：落在第 i 个槽中心右侧 → 插到 i+1；走到自己左边那半算原位
                    let mut insert = geo.cx.iter().filter(|&&c| c < dw.drag_x).count();
                    if insert > from {
                        insert -= 1;
                    }
                    minicard_cards::dock::DragDraw { from, x: dw.drag_x, insert }
                    }));
                let sig = (dw.ease * 4096.0) as u64 * 1_000_003
                    + (dw.px * 8.0) as u64
                    + hit.is_some() as u64
                    + (dw.bubble_a * 1024.0) as u64 * 7919
                    + hover_i.unwrap_or(999) as u64 * 31
                    + flash_left.max(0.0) as u64 * 104_729
                    + dw.drag_from.unwrap_or(999) as u64 * 31_337
                    + (dw.drag_x * 8.0) as u64
                    + dw.settle_t0.is_some() as u64 * 7
                    + ext_drop.map(|u| u.insert as u64 + 1).unwrap_or(0) * 1_009
                    + dw.unread as u64 * 3_337
                    + dw.badges.iter().sum::<usize>() as u64 * 37
                    + (ticker_a * 1024.0) as u64 * 17
                    // 铃铛弹簧 / 摆动 / 角标弹出：不进去的话动画帧会被 sig 挡掉
                    + (dw.bell_k * 4096.0) as u64 * 211
                    + (bell_rot.abs() * 64.0) as u64 * 1_009
                    + (badge_p.min(1.0) * 4096.0) as u64 * 53
                    + (bell_badge_k * 4096.0) as u64 * 7
                    + PANEL_OPEN.load(Ordering::Relaxed) as u64 * 1_003
                    // 系统状态（E2）：快照序号变了（音量/网络/电量更新）就得重画状态格；
                    // 外部改音量走回调即时到，1s 内跟手的节拍由它保证（sig 每拍都算）
                    + sys_snap.as_ref().map(|s| s.seq).unwrap_or(0) * 972_663
                    + APANEL_OPEN.load(Ordering::Relaxed) as u64 * 5_009
                    // 网络/电量页打开时对应状态格描边加深，关掉立刻恢复
                    + AUX_OPEN_KIND.load(Ordering::Relaxed) as u64 * 7_919;
                // 静置兜底 1s 一回；悬停但指针不动**不重绘**（否则白烧 60fps）
                let idle_due = now >= dw.next_paint;
                let bell_anim = bell_moving || bell_rot.abs() > 0.01;
                let clean_pending = dw.needs_clean_paint && !dw.input_interactive;
                let allow_dock_paint = dw.input_interactive || clean_pending;
                // 隐藏时零 D2D 重绘；只在转不可交互的第一帧画一帧无气泡/无 ticker 的干净内容，
                // 清空交换链顶部 172 DIP 预留，根树下移后旧条带位置才是真透明。
                if allow_dock_paint
                    && (clean_pending || moving || bubble_moving || sig != dw.last_sig || idle_due
                        || dw.settle_t0.is_some() || glass_tweening || bell_anim || badge_animating)
                {
                    dw.next_paint = now + Duration::from_millis(1000);
                    let DockWin {
                        gfx,
                        t: tk,
                        icons,
                        badges,
                        unread,
                        badge_k,
                        ..
                    } = dw;
                    let refs: Vec<Option<&ID2D1Bitmap1>> =
                        icons.iter().map(|o| o.as_ref()).collect();
                    let running = dw.running.clone();
                    // 背板由合成器采样 + GPU 模糊，内容层不画壁纸切片
                    let gg: Option<(&ID2D1Bitmap1, D2D_RECT_F)> = None;
                    // 背板矩形跟着条的几何走（hover 时条会变宽/变高）
                    if let Some(g) = gfx.as_ref() {
                        g.set_backdrop_dip(
                            geo.bar.left,
                            geo.bar.top,
                            geo.bar.right - geo.bar.left,
                            geo.bar.bottom - geo.bar.top,
                            tk.radius,
                        );
                    }
                    let paint_t0 = Instant::now();
                    *DOCK_SNAP.lock().unwrap() = Some((*tk, geo.clone()));
                    // 通知层：铃铛 hover 由当前指针判；ticker 锁要活到 paint 返回
                    let paint_interactive = dw.input_interactive;
                    let bell_hover = if paint_interactive {
                        hover_pt
                            .map(|(x, y)| minicard_cards::dock::hit_bell(tk, &geo, x, y))
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    let ticker_guard = TICKER.lock().unwrap();
                    let ticker_draw = if paint_interactive {
                        ticker_guard.as_ref().map(|st| minicard_cards::dock::Ticker {
                            meta: st.meta.as_str(),
                            title: st.title.as_str(),
                            body: st.body.as_str(),
                            icon: st
                                .icon_idx
                                .and_then(|i| refs.get(i).and_then(|o| *o)),
                            cx: st
                                .icon_idx
                                .and_then(|i| geo.cx.get(i).copied())
                                .unwrap_or(geo.bell_cx),
                            alpha: st.a,
                        })
                    } else {
                        None
                    };
                    let notify_draw = minicard_cards::dock::NotifyDraw {
                        badges,
                        badge_k: badge_k.as_slice(),
                        unread: *unread,
                        bell_k: dw.bell_k,
                        bell_rot,
                        bell_badge_k,
                        bell_hover,
                        bell_active: paint_interactive && PANEL_OPEN.load(Ordering::Relaxed),
                        ticker: ticker_draw,
                    };
                    // 系统状态格的绘制数据（E2）：快照引用直接借出（sys_snap 活到 paint 返回）
                    let sys_draw = sys_snap.as_ref().and_then(|s| {
                        if !(tk.sys_audio || tk.sys_network || tk.sys_battery) {
                            return None;
                        }
                        Some(minicard_cards::dock::SysDraw {
                            volume: s.audio.volume,
                            muted: s.audio.muted,
                            net: &s.net,
                            power: &s.power,
                            hover: if paint_interactive { sys_hover } else { None },
                            audio_active: paint_interactive && APANEL_OPEN.load(Ordering::Relaxed),
                            net_active: paint_interactive
                                && AUX_OPEN_KIND.load(Ordering::Relaxed) == AuxKind::Network.code(),
                            bat_active: paint_interactive
                                && AUX_OPEN_KIND.load(Ordering::Relaxed) == AuxKind::Battery.code(),
                        })
                    });
                    let Some(gfx) = gfx.as_ref() else { continue };
                    let bubble_draw = if paint_interactive { bubble.as_ref() } else { None };
                    let drag_draw_opt = if paint_interactive { drag_draw.as_ref() } else { None };
                    let r = minicard_cards::dock::paint(
                        gfx, &te, &pal, tk, &cfg.dock, &geo, &refs, &running, gg,
                        bubble_draw, drag_draw_opt, Some(&notify_draw),
                        sys_draw.as_ref(),
                    );
                    drop(ticker_guard);
                    let _ = r;
                    dock_paint_ms = paint_t0.elapsed().as_secs_f32() * 1000.0;
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    {
                        st_dock_draws += 1;
                        st_dock_us += dock_paint_ms as f64;
                    }
                    dw.last_sig = sig;
                    dw.needs_clean_paint = false;
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if std::env::var("MC_DOCK_LOG").is_ok() {
                        static LAST_PAINT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
                        static DTS: std::sync::Mutex<Vec<f32>> = std::sync::Mutex::new(Vec::new());
                        static DROPPED: std::sync::atomic::AtomicUsize =
                            std::sync::atomic::AtomicUsize::new(0);
                        let prev = *LAST_PAINT.lock().unwrap();
                        *LAST_PAINT.lock().unwrap() = Some(now);
                        if let Some(pv) = prev {
                            let d = (now - pv).as_secs_f32() * 1000.0;
                            if d > 0.0 && d < 500.0 {
                                DTS.lock().unwrap().push(d);
                            } else if d >= 500.0 {
                                // 静置/跳帧（paint gating）造成的长间隔单独计数：
                                // 它们是「没变化所以没画」，不是卡顿，不该混进 max
                                DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        let mut v = DTS.lock().unwrap();
                        if v.len() >= 120 {
                            let n = v.len();
                            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                            let p50 = v[n / 2];
                            let p95 = v[n * 95 / 100];
                            let mx = v[n - 1];
                            let dropped = DROPPED.swap(0, std::sync::atomic::Ordering::Relaxed);
                            minicard_shell::mlog!(
                                "dock 帧间隔 p50 {p50:.1} / p95 {p95:.1} / max {mx:.1} ms（{n} 帧，跳帧 {dropped} 次）绘制 {dock_paint_ms:.2} ms"
                            );
                            v.clear();
                        }
                    }
                }
                // 悬停/动画中：**每个显示帧**（绝对节拍 `next = prev + step`，不是 `now + step`），
                // 落后整帧就跳到下一个显示帧。刷新率来自所在显示器（MC_DOCK_HZ 只做台架覆盖）。
                if moving || hit.is_some() || bubble_moving || dragging
                    || dw.settle_t0.is_some() || glass_tweening || ticker_animating
                    || bell_anim || badge_animating || dock_slide_moving
                {
                    let (next, _) = advance_deadline(dw.next_draw, now, dock_step);
                    dw.next_draw = next;
                } else {
                    dw.next_draw = now + Duration::from_millis(1000);
                }
            }

            // Dock 通知面板：指针离开「面板 + Dock」400ms 自动收起；
            // 被外部隐藏（全局热键）时同步状态，避免下次点铃铛「以为开着」。
            if PANEL_OPEN.load(Ordering::Relaxed) {
                let ph = PANEL_HWND.load(Ordering::Relaxed);
                let dh = DOCK_HWND.load(Ordering::Relaxed);
                let mut inside = false;
                let mut visible = false;
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                for h in [ph, dh] {
                    if h == 0 {
                        continue;
                    }
                    let hwnd = HWND(h as *mut _);
                    if !IsWindowVisible(hwnd).as_bool() {
                        continue;
                    }
                    visible = true;
                    let mut r = RECT::default();
                    if GetWindowRect(hwnd, &mut r).is_ok()
                        && pt.x >= r.left - 6
                        && pt.x <= r.right + 6
                        && pt.y >= r.top - 6
                        && pt.y <= r.bottom + 6
                    {
                        inside = true;
                    }
                }
                if !visible && ph != 0 {
                    PANEL_OPEN.store(false, Ordering::Relaxed);
                    *PANEL_LEAVE.lock().unwrap() = None;
                } else if inside {
                    *PANEL_LEAVE.lock().unwrap() = None;
                } else {
                    let mut leave = PANEL_LEAVE.lock().unwrap();
                    match *leave {
                        None => *leave = Some(now),
                        Some(t0) if now.duration_since(t0) >= Duration::from_millis(400) => {
                            drop(leave);
                            panel_hide(&mut wins);
                            if let Some(dw) = dock_win.as_mut() {
                                dw.last_sig = 0;
                                dw.next_draw = Instant::now();
                            }
                        }
                        _ => {}
                    }
                }
            }

            // 音频面板（E3）：每拍都调（tick 内部对关闭态早退、收起动画期照常推进）；
            // 开着时查快照（外部改音量 1s 内跟手靠它），静置零绘制（按 seq/hover 判脏）。
            if let Some(ap) = audio_panel.as_mut() {
                ap.tick(&te, &pal, blur, &cfg);
            }
            // 网络 / 电量页面：同一拍节拍（关闭态内部早退；开着时按快照/hover 判脏）
            if let Some(aux) = aux_panel.as_mut() {
                aux.tick(&te, &pal, blur, &cfg);
            }

            // 静置时也要 50ms 醒一次查 config 的 mtime —— 以前 250ms 才查一次，
            // 滑块动完最多要等 1/4 秒绘制进程才知道，观感上就是「隔很久才动一下」。
            let mut earliest = now + Duration::from_millis(50);
            // Dock 通知面板的开合动画：推进进度，收起跑完才真正 SW_HIDE
            if let Some(win) = wins.iter_mut().find(|w| w.panel) {
                panel_anim_step(win, now, cfg.dock.z);
            }
            if glass_tweening {
                earliest = now + Duration::from_millis(8);
            }
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let mut drawn = 0usize;
            for win in wins.iter_mut() {
                if now < win.next_draw {
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                // 面板开合动画期：**两道闸门都不吃**（弹出/收起必须每拍都画出来，见
                // `panel_pop_bypass` 的注释：点铃铛时指针就压在 Dock 上，Dock 让帧闸门
                // 会把整段弹出动画让掉；遮挡缓存还会带着「隐藏时的 covered=true」）。
                let pop = panel_pop_bypass(win.panel, win.panel_anim.is_some());
                // Dock 正在跑显示帧、且上一帧已经吃掉一半帧预算：这一轮不画卡，下一轮再画
                // （卡只晚一个显示帧）。预算按 Dock 所在屏的帧长算：200Hz → 2.5ms，
                // 60Hz → 8.33ms（原写死 4ms 在 200Hz 下等于吃掉 80% 预算，所以跟着刷新率走）。
                let dock_yield_ms = (dock_frame_step.as_secs_f32() * 500.0).max(2.0);
                if !pop && dock_busy && dock_paint_ms > dock_yield_ms {
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                // 遮挡闸门：整块被别的窗口盖住 → 这一拍不画（4/s 复查）。
                // 露出来的那一拍 `covered=false`，会立刻补一帧当前状态。
                if !pop && now >= win.cover_at {
                    // 取证钩子：面板离屏 dump 时即使被窗口盖住也照画（正常路径不设）
                    let force_panel_dump = {
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        {
                            win.panel && std::env::var_os("MC_DOCK_NOTIFY_FORCE").is_some()
                        }
                        #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
                        {
                            false
                        }
                    };
                    if force_panel_dump {
                        win.covered = false;
                    } else {
                        win.covered = card_fully_covered(win.hwnd, win.w, win.h);
                    }
                    win.cover_at = now + Duration::from_millis(250);
                }
                if !pop && win.covered {
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    {
                        st_cover_skips += 1;
                    }
                    win.next_draw = now + Duration::from_millis(250);
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                {
                    drawn += 1;
                }
                // 面板开合动画：玻璃跟着进度「起雾 / 退雾」。
                // 现在背板在合成器里：每帧把 σ 设成 `目标 σ × 起雾系数` 就是连续雾化，
                // 换 effect brush 实测 0.0–0.2ms，不用节流、也不再有「一帧转换」的台阶。
                if win.panel {
                    let k = match win.panel_anim.as_ref() {
                        Some(a) => {
                            let u = (now.duration_since(a.t0).as_secs_f32()
                                / a.secs.max(1e-4))
                            .clamp(0.0, 1.0);
                            // 开 = 时间正走（清晰→磨砂），收 = 反走（磨砂→清晰）
                            panel_fog_k(if a.to >= a.from { u } else { 1.0 - u })
                        }
                        None => 1.0,
                    };
                    if (win.panel_sigma - k).abs() > 0.002 {
                        if let Some(g) = win.gfx.as_ref() {
                            g.set_backdrop_sigma(blur * k);
                        }
                        win.panel_sigma = k;
                    }
                    // 两层锁步变换（`panel_pop_at` 同一时刻同一把尺）：背板与
                    // 内容同 Scale/Opacity、同一次合成提交，不再分层（修订六）。
                    // 动画结束回 (1, 1)——收起跑完窗口已隐藏，无副作用。
                    let (pop_scale, pop_alpha) = match win.panel_anim.as_ref() {
                        Some(a) => panel_pop_at(a, now),
                        None => (1.0, 1.0),
                    };
                    sync_panel_pop(win, pop_scale, pop_alpha);
                }
                // 上次绘制失败、连 Gfx 都没重建回来（典型是整块 D3D 设备丢了；完整 device-lost
                // 恢复不在本版）：按 1s 节拍重试这一张，别留一张永远空白的卡。
                if win.gfx.is_none() {
                    match new_card_gfx(
                        win.hwnd,
                        win.w,
                        win.h,
                        win.dpi,
                        win.kind,
                        blur,
                        glass_backdrop_mode(cfg.settings.theme),
                    ) {
                        Ok(g) => win.gfx = Some(g),
                        Err(_) => {
                            // 第一次失败时 `recover_card_gfx` 已经打过一行；这里不重复刷日志
                            win.next_draw = now + Duration::from_secs(1);
                            if win.next_draw < earliest {
                                earliest = win.next_draw;
                            }
                            continue;
                        }
                    }
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                let st_draw_t0 = Instant::now();
                let drew = draw_one(
                    win,
                    &snap,
                    &wshared,
                    &te,
                    &pal,
                    health,
                    now,
                    (y, mo, d, hh, mm),
                    &date,
                    &lunar_txt,
                );
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                {
                    st_draws += 1;
                    st_draw_us += st_draw_t0.elapsed().as_micros() as u64;
                }
                let animating = match drew {
                    Ok(animating) => {
                        // 上一次失败过 → 这拍画成了：记一行恢复（正常路径不写）
                        if win.draw_err.take().is_some() {
                            let id = if win.id.is_empty() { "-" } else { win.id.as_str() };
                            minicard_shell::mlog!("卡绘制恢复（id {id} kind {:?}），继续出帧", win.kind);
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        if let Some(g) = win.gfx.as_ref() {
                            st_end_us += (g.t_end_raw.get() * 1000.0) as u64;
                            st_present_us += (g.t_present.get() * 1000.0) as u64;
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        {
                            st_kind_draws[kind_index(win.kind)] += 1;
                        }
                        animating
                    }
                    Err(e) => {
                        // 单卡绘制失败只影响这一张（P1-1）：重建它的 Gfx、下一拍继续画，
                        // 其他卡和 Dock 完全不受影响。以前这里是 `draw_one(...)?`：任意一张卡
                        // 报错都冒到 `run()`，整个 minicard-bin 退出、十张卡一起消失/闪一下。
                        recover_card_gfx(win, &e, blur, now);
                        // 连续失败时逐步拉长重试间隔（最多 2s）：既不让用户为一次错误等太久，
                        // 也不让「每次都失败」的坏状态把重建 Gfx 跑成热循环。
                        let fails = win.draw_err.map(|(_, _, n)| n).unwrap_or(1).min(10) as u64;
                        win.next_draw = now
                            + if win.gfx.is_some() {
                                // 建回来了就尽快补这一帧（第一次失败只等 200ms）
                                Duration::from_millis(200 * fails)
                            } else {
                                Duration::from_secs(1)
                            };
                        if win.next_draw < earliest {
                            earliest = win.next_draw;
                        }
                        continue;
                    }
                };
                // 动画中按显示器节拍：短动效（待办勾选/FLIP、翻月、时钟翻位）每显示帧一步；
                // 连续补间（性能/网络条、音乐播放、番茄钟进度）按 max(1,floor(hz/60)) 帧抽帧
                // （保证 ≥60fps，别让常驻卡白烧 CPU）；静置按卡片自己的 refresh。
                let anim_step = anim_step(win.kind, animating, win.refresh, &win.timing);
                // 绝对 deadline：从上一拍按整步推进（不是 now + step），落后跳帧、不累积漂移
                let (next, _skipped) = advance_deadline(win.next_draw, now, anim_step);
                win.next_draw = next;
                if win.next_draw < earliest {
                    earliest = win.next_draw;
                }
                // MC_FPS_LOG=1：按卡统计动画帧间隔（静置帧不计入）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Some(fps) = win.fps.as_mut() {
                    if animating {
                        fps.note(now, anim_step, _skipped);
                        fps.log_if_due(win.kind, win.timing.hz);
                    } else {
                        fps.reset();
                    }
                }
            }

            // 可见性位图：采样/轮询线程据此降频（卡片全被盖住时没必要 500ms 查一次 WinRT/PDH）
            {
                let mut vis = 0u64;
                for w in wins.iter() {
                    if !w.covered {
                        vis |= 1u64 << (w.kind as u64);
                    }
                }
                // 通知融合进 Dock 时没有通知卡窗口；铃铛角标/ticker 要 500ms 级轮询，
                // 所以通知这一位在「Dock 融合 + 总开关开」时恒置位（否则会被当不可见降频到 5s）。
                if dock_notify_integrated(&cfg) && notify_enabled() {
                    vis |= 1u64 << (CardKind::Notify as u64);
                }
                minicard_core::util::set_visible_mask(vis);
            }

            // Dock 的唤醒时刻也要算进等待（否则放大动画会被 100ms 的睡眠掐成 10fps）
            if let Some(dw) = dock_win.as_ref() {
                if dw.next_draw < earliest {
                    earliest = dw.next_draw;
                }
                // 档位探测的 40ms 限频同时作为唤醒上限：25Hz 轻量只读探测，前台切换不漏拍。
                if dw.next_probe < earliest {
                    earliest = dw.next_probe;
                }
            }

            // 音频面板的开合动画与滚动趋近同样要算进等待：以前只有卡与 Dock 的
            // next_draw，面板动画只能搭末尾 50ms 兜底节拍（~20fps），滚动发涩、
            // 滚轮动画一格一格（用户实报「滚动帧数很低」）
            if let Some(ap) = audio_panel.as_ref() {
                if ap.wants_frame() {
                    let t = now + ap.frame_step();
                    if t < earliest {
                        earliest = t;
                    }
                }
            }
            if let Some(aux) = aux_panel.as_ref() {
                if aux.wants_frame() {
                    let t = now + aux.frame_step();
                    if t < earliest {
                        earliest = t;
                    }
                }
            }

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DRAW_LOG").is_ok() {
                use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
                static LAST: AtomicU64 = AtomicU64::new(0);
                static CNT: AtomicUsize = AtomicUsize::new(0);
                let n = CNT.fetch_add(drawn, Ordering::Relaxed) + drawn;
                let ms = t_start.elapsed().as_millis() as u64;
                if ms - LAST.load(Ordering::Relaxed) >= 1000 {
                    minicard_shell::mlog!("draw {} 次/秒", n);
                    LAST.store(ms, Ordering::Relaxed);
                    CNT.store(0, Ordering::Relaxed);
                }
                // 2 秒一行的耗时账本：迭代率 / 画卡率 / 单帧拆分 / 循环忙时
                let since = st_last.elapsed();
                if since >= Duration::from_secs(2) {
                    let s = since.as_secs_f64();
                    let d = st_draws.max(1) as f64;
                    let dock_avg = if st_dock_draws > 0 {
                        st_dock_us / st_dock_draws as f64
                    } else {
                        0.0
                    };
                    minicard_shell::mlog!(
                        "stat {s:.1}s：iter {:.0}/s busy {:.0} ms/s（{:>4.1}%）| 卡 {:.1}/s 单帧 {:.2} ms（EndDraw {:.2} + Present {:.2}）合计 {:.0} ms/s | dock {:.1}/s 单帧 {:.2} ms | 遮挡跳过 {:.0}/s | 分布 {:?}",
                        st_iters as f64 / s,
                        st_busy_us as f64 / (s * 1000.0),
                        st_busy_us as f64 / (s * 10_000.0),
                        st_draws as f64 / s,
                        st_draw_us as f64 / d / 1000.0,
                        st_end_us as f64 / d / 1000.0,
                        st_present_us as f64 / d / 1000.0,
                        st_draw_us as f64 / (s * 1000.0),
                        st_dock_draws as f64 / s,
                        dock_avg,
                        st_cover_skips as f64 / s,
                        st_kind_draws
                    );
                    st_last = Instant::now();
                    st_iters = 0;
                    st_busy_us = 0;
                    st_draws = 0;
                    st_draw_us = 0;
                    st_end_us = 0;
                    st_present_us = 0;
                    st_dock_draws = 0;
                    st_dock_us = 0.0;
                    st_kind_draws = [0u64; 10];
                    st_cover_skips = 0;
                }
            }
            // 注意：合成窗的 Present(1) **不等 vblank**（实测不睡会跑成 200fps），
            // 所以节拍必须自己用 deadline 控；`dock_painted` 只用来决定卡片要不要让路。

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                st_busy_us += st_iter_t0.elapsed().as_micros() as u64;
            }
            let now2 = Instant::now();
            if earliest > now2 {
                let wait = (earliest - now2).min(Duration::from_millis(100));
                std::thread::sleep(wait);
            }
        }
    }
}

/// `MC_TEST_DRAW_ERR=1` 的验收开关：`run()` 读一次环境变量后置位，由 `draw_one` 消费一次。
/// 默认 false：正常路径只有一次 Relaxed 原子读，不改变任何行为。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
static TEST_DRAW_ERR: AtomicBool = AtomicBool::new(false);

/// `D2DERR_WRONG_STATE`（0x88990001）：`BeginDraw` 没配 `EndDraw` 时最常报的一个。
/// `MC_TEST_DRAW_ERR` 注入也用它，日志里能一眼认出来是台架而不是真故障。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
const D2DERR_WRONG_STATE: i32 = 0x8899_0001u32 as i32;

#[allow(clippy::too_many_arguments)]
fn draw_one(
    win: &mut CardWin,
    snap: &SharedSnap,
    wshared: &wx::SharedWeather,
    te: &TextEngine,
    pal: &Palette,
    health: DataHealth,
    now: Instant,
    t: (i32, u32, u32, u8, u8),
    date: &str,
    lunar_txt: &str,
) -> Result<bool> {
    let (y, mo, d, hh, mm) = t;
    // 磁盘卡换高度的那一拍没有 Gfx（旧的已拆、新的还没建好）：这一帧跳过
    let Some(gfx) = win.gfx.as_ref() else {
        return Ok(false);
    };
    // 验收钩子（`MC_TEST_DRAW_ERR=1`，见 `run()`）：让某一张卡这次绘制失败一次。
    // 先 `begin()` 再返回错误、故意不配 `EndDraw` —— 这正是真实 paint 中途报错留下的
    // 「上下文不能再画」的坏状态，用来验证单卡失败不带走进程、且该卡下一拍自己恢复。
    // 未设环境变量时这里只是一次 Relaxed 原子读，不改变任何行为。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if TEST_DRAW_ERR.swap(false, Ordering::Relaxed) {
        gfx.begin()?;
        return Err(windows::core::Error::new(
            windows::core::HRESULT(D2DERR_WRONG_STATE),
            "MC_TEST_DRAW_ERR 注入的绘制错误（只失败一次）",
        ));
    }
    // 背板由合成器给（真背板 + GPU 模糊），内容层不再画壁纸切片
    let glass_pair: Option<(&ID2D1Bitmap1, D2D_RECT_F)> = None;
    // 性能 / 磁盘 / 网络：采样没到 → 「等待数据…」，3.5s 没新值 → 「数据异常」。
    // 旧 WebView 版（已删除）的浏览器口径是整卡替换（`card.html::computeState` + `.empty`），内容/进度条都不画。
    if let Some(txt) = health.text() {
        if matches!(
            win.kind,
            CardKind::Performance | CardKind::Disks | CardKind::NetRate
        ) {
            let tk = status_tokens(win.kind, win.w, win.h);
            paint_status(gfx, te, pal, &tk, win.w, win.h, txt, glass_pair)?;
            return Ok(false);
        }
    }
    let snap_r = snap.read().unwrap();
    let animating = match (&mut win.state, win.kind) {
        (State::Perf { show_gpu, tweens }, _) => {
            let mut rows = perf_rows(&snap_r, *show_gpu);
            // 条宽补间：时长沿用已删除的旧 WebView 版 `card.html::barMs`（采样间隔 ×0.95，钳 300..1500），
            // 短了就是「一秒跳一格」，用户看到的就是不连续
            let ms = (win.refresh.as_millis() as f32 * 0.95).clamp(300.0, 1500.0);
            for (i, row) in rows.iter_mut().enumerate() {
                let Some(target) = row.pct else { continue };
                if (tweens[i].to - target as f64).abs() > 0.01 {
                    let from = tweens[i].value(now);
                    tweens[i] = net::Tween::with_ms(from, target as f64, now, ms);
                }
                // 数字用目标值（文字本来就一秒一跳），条的宽度用补间值
                row.pct = Some(tweens[i].value(now).clamp(0.0, 100.0) as f32);
            }
            let animating = tweens.iter().any(|t| t.live(now));
            let tk = perf::Tokens::perf(win.w, win.h);
            perf::paint(gfx, te, pal, &tk, &rows, glass_pair, false)?;
            animating
        }
        (State::Disks { warn90 }, _) => {
            let list: Vec<disks::Disk> = snap_r
                .disks
                .iter()
                .take(5)
                .map(|d| disks::Disk {
                    name: d.name.chars().next().unwrap_or('?').to_string(),
                    used: d.used,
                    total: d.total,
                })
                .collect();
            let tk = disks::Tokens::disks(win.w, win.h, list.len());
            disks::paint(gfx, te, pal, &tk, &list, glass_pair, *warn90, false)?;
            false
        }
        (State::Clock(c), _) => {
            c.set(hh, mm, now);
            let tk = clock::Tokens::clock(win.w, win.h);
            clock::paint(gfx, te, pal, &tk, c, date, lunar_txt, now, glass_pair)?;
            !c.idle(now)
        }
        (State::Net(st), _) => {
            st.set(snap_r.net.tx, snap_r.net.rx, now);
            let tk = net::Tokens::net(win.w, win.h, 1.044, 0.282);
            net::paint(gfx, te, pal, &tk, st, now, glass_pair)?;
            st.animating(now)
        }
        (State::Pomo(p), _) => {
            p.tick(now);
            let tk = pomo::Tokens::pomo(win.w, win.h);
            pomo::paint(gfx, te, pal, &tk, p, now, glass_pair)?;
            // 只有「有效模式仍是运行中」才需要持续高帧率重绘；到点后 eff_mode 变 Done，
            // 若还按 mode==Run 返回 true，会永远每显示帧重画（实测空转 30% CPU）。
            p.eff_mode(now) == pomo::PomoMode::Run || p.animating(now)
        }
        (State::Todo(items), _) => {
            let tk = todo::Tokens::todo(win.w, win.h);
            todo::paint(gfx, te, pal, &tk, items, now, glass_pair)?;
            todo::animating(items, now)
        }
        (State::Notify { motion, show_body, per_app, clear_armed }, _) => {
            // Dock 面板弹入缩放/淡入走合成器视觉层锁步变换（帧循环
            // `sync_panel_pop`），内容恒满幅绘制、恒传 (1, 1)——绘制层再缩放
            // 只会和背板分层（修订六）。paint 的 pop 参数留给探针离线序列。
            let (pop_scale, pop_alpha) = (1.0, 1.0);
            // 服务每 500ms 轮询一次；卡片按自身 refresh 节拍读快照（默认 1s，够及时也不白烧）
            let ns = if notify_enabled() {
                Some(notify_service().snapshot())
            } else {
                None
            };
            let tk = notify_card::Tokens::notify(win.w, win.h);
            let icons = ns
                .as_ref()
                .map(|s| notify_icon_map(gfx, s))
                .unwrap_or_default();
            if clear_armed.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
                *clear_armed = None;
            }
            let opts = notify_card::Options {
                show_body: *show_body,
                per_app: *per_app,
                clear_armed: clear_armed.is_some(),
                // 通知面板不再压跟墨色相关的黑纱（修订八）：同一玻璃档必须是同一种材质，
                // 否则白字下面板永远比 dock/卡片暗一档。可读性交给统一背板曲线。
                scrim: 0.0,
                pop_scale,
                pop_alpha,
            };
            notify_card::paint(
                gfx,
                te,
                pal,
                &tk,
                ns.as_ref(),
                &icons,
                opts,
                motion,
                now,
                glass_pair,
            )?;
            // 到达/删除/hover/滚动/清除/状态淡入还在跑：按显示帧继续重绘
            motion.animating(now) || win.panel_anim.is_some()
        }
        (State::Weather { seen_at }, _) => {
            let ws = wshared.read().unwrap().clone();
            // 旧 WebView 版（已删除）的浏览器口径（`card.html::computeState`）：>35 分钟没新快照 = 整卡「数据异常」
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let stale = ws
                .as_ref()
                .map(|s| s.at > 0 && now_secs.saturating_sub(s.at) > 35 * 60)
                .unwrap_or(false);
            let (city, temp, code, air, aqi, hum, days) = match &ws {
                Some(s) => (
                    s.city.clone(),
                    Some(s.temp as f32),
                    wmo_u8(s.code),
                    Some(s.air.clone()),
                    // 2026-11-29 用户「空气质量换成空气良+数值」：-1 = 没取到，别画成 0
                    if s.aqi >= 0.0 { Some(s.aqi) } else { None },
                    Some(s.humidity as i32),
                    s.days
                        .iter()
                        .map(|d| weather::Day {
                            label: d.label.clone(),
                            hi: Some(d.hi as f32),
                            lo: Some(d.lo as f32),
                            code: wmo_u8(d.code),
                        })
                        .collect(),
                ),
                None => ("—".to_string(), None, 3, None, None, None, Vec::new()),
            };
            let wk = weather::Tokens::weather(win.w, win.h);
            let wv = weather::Weather {
                city,
                temp,
                code,
                days,
                air,
                aqi,
                humidity: hum,
                empty: ws.is_none(),
                error: stale,
            };
            weather::paint(gfx, te, pal, &wk, &wv, glass_pair)?;
            // 记下画的是哪一版（主循环拿它判断「天气刷新了 → 立刻重绘」）
            *seen_at = ws.as_ref().map(|s| s.at).unwrap_or(i64::MIN);
            false
        }
        (State::Music {
            cover, prev, flip_t0, flip_dir, flip_dir_run,
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            demo_t0,
            plan, bad_cover,
        }, _) => {
            let m = media::snapshot();
            let mw = match &m {
                Some(s) if s.present => music::Music {
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    playing: s.status == "playing",
                    position_ms: s.position_ms as u64,
                    duration_ms: s.duration_ms as u64,
                },
                _ => music::Music {
                    // 无会话 / present=false = 占位样张（字面词，不填样例数据）
                    title: "歌名".into(),
                    artist: "歌手".into(),
                    playing: false,
                    position_ms: 0,
                    duration_ms: 0,
                },
            };
            let mk = music::Tokens::music(win.w, win.h);
            // 封面：换曲 → 换图判定交给 `music::FlipPlan`（缩略图常比歌名晚到一拍，
            // 旧实现只在「同拍」才起翻 → 晚到的封面直接换图 = 用户所见「翻转没生效，直接换封面」）。
            if let Some(s) = m.as_ref().filter(|s| s.present) {
                let px = (win.h - 2.0 * mk.pad) * win.dpi / 96.0;
                let cover_r = mk.cover_r * win.dpi / 96.0;
                let shown = cover.as_ref().map(|(u, _)| u.as_str()).unwrap_or("");
                let step = plan.step(
                    &format!("{}|{}", s.title, s.artist),
                    &s.cover,
                    shown,
                    now,
                );
                // 先处理「不动 / 放弃 / 清占位」，再把「要换的那张」交给统一的解码分支
                let to_show = match step {
                    music::FlipStep::Idle => None,
                    music::FlipStep::GaveUp => {
                        minicard_shell::mlog!(
                            "music cover: 换曲后 {}s 没等到新封面（沿用上一张）",
                            music::FLIP_WAIT.as_secs()
                        );
                        None
                    }
                    music::FlipStep::Clear => {
                        // 这歌确实没封面：别把上一首的图一直挂着（回落渐变 + 音符）
                        *cover = None;
                        *prev = None;
                        None
                    }
                    music::FlipStep::Show(url) => Some((url, false, Duration::ZERO)),
                    music::FlipStep::Flip { url, waited } => Some((url, true, waited)),
                };
                if let Some((url, flip, waited)) = to_show {
                    // 解码失败过的那张别每帧重试（一帧 60 次解码会把卡拖死）
                    if bad_cover.as_deref() != Some(url.as_str()) {
                        let side = px.round().max(1.0) as u32;
                        let made = minicard_draw::image::decode_data_url(&url).and_then(|img| {
                            let mut small = minicard_draw::image::resize_cover(&img, side, side);
                            minicard_draw::image::bake_round_alpha(&mut small, cover_r);
                            gfx.bitmap_from_bgra(&small.bgra, small.w, small.h)
                        });
                        match made {
                            Ok(b) => {
                                if flip && cover.is_some() {
                                    *prev = cover.take().map(|(_, b)| b);
                                    *flip_t0 = Some(now);
                                    *flip_dir_run = *flip_dir;   // 用掉方向提示（下次翻默认下一首）
                                    *flip_dir = 1.0;
                                    minicard_shell::mlog!(
                                        "music flip start（dir {}，封面晚到 {}ms）",
                                        *flip_dir_run,
                                        waited.as_millis()
                                    );
                                }
                                *cover = Some((url, b));
                                *bad_cover = None;
                            }
                            Err(e) => {
                                minicard_shell::mlog!(
                                    "封面解码/上传失败: {e:?}（dataURL {} 字节）",
                                    url.len()
                                );
                                *bad_cover = Some(url);
                            }
                        }
                    }
                }
            } else {
                // 无会话/断流：清掉旧封面，回到渐变 + 音符占位
                *cover = None;
                *prev = None;
            }
            // 开发用：MC_FLIP_DEMO=1 时每 2s 自翻一次（没有真换曲也能验动画）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var_os("MC_FLIP_DEMO").is_some() && cover.is_some() {
                let due = demo_t0.map(|t| now >= t).unwrap_or(true);
                if due && flip_t0.is_none() {
                    *flip_t0 = Some(now);
                    *flip_dir_run = *flip_dir;
                    *flip_dir = 1.0;
                    *demo_t0 = Some(now + Duration::from_millis(2000));
                }
            }
            let flip = flip_t0.map(|t0| music::CoverFlip {
                age: (now - t0).as_secs_f32(),
                dir: *flip_dir_run,
                old: prev.as_ref().or(cover.as_ref().map(|(_, b)| b)),
                new: cover.as_ref().map(|(_, b)| b),
            });
            music::paint(
                gfx,
                te,
                pal,
                &mk,
                &mw,
                glass_pair,
                cover.as_ref().map(|(_, b)| b),
                flip.as_ref(),
            )?;
            let flipping = flip
                .as_ref()
                .map(|f| !f.done())
                .unwrap_or(false);
            if !flipping {
                *flip_t0 = None;
                // 方向在起翻那一刻就用掉了（见上方 flip_dir_run），这里别再复位：
                // 否则新封面晚到时方向等不到翻开就被清掉
            }
            mw.playing || flipping || music::marquee_animating()
        }
        (State::Calendar(c, off, built_day), _) => {
            let (cy, cm) = month_with_offset(y, mo, *off);
            // 回到本月要跟着「今天」走；翻到别的月只在翻页时重建
            let today_day = if *off == 0 { d } else { 0 };
            if c.year != cy || c.month != cm || (*off == 0 && *built_day != d) {
                *c = calendar_for(y, mo, *off, d);
                *built_day = today_day;
            }
            // 台架钩子（默认关）：没有用户点击也能持续产生短动效，用来量「每显示帧」的节拍。
            // 每 N 毫秒调一次 flip + roll_header（真实点击时两者同时起跑；月份不变，只验动效）。
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Some(period) = cal_demo_period() {
                static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
                let due = {
                    let mut g = NEXT.lock().unwrap();
                    let due = g.map(|t| now >= t).unwrap_or(true);
                    if due {
                        *g = Some(now + period);
                    }
                    due
                };
                if due {
                    let prev_title = c.title();
                    let prev_holiday = c.holiday.clone();
                    c.flip(1);
                    c.roll_header(prev_title, prev_holiday, 1);
                }
            }
            let ck = calendar::Tokens::cal(win.w, win.h);
            calendar::paint(gfx, te, pal, &ck, c, glass_pair)?;
            // 翻月/按压缩放还在跑：按显示帧节拍继续重绘，别等静置节拍
            c.animating(now)
        }
    };
    Ok(animating)
}


/// 目标月份（相对本月偏移）
fn month_with_offset(y: i32, m: u32, off: i32) -> (i32, u32) {
    let total = y * 12 + m as i32 - 1 + off;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// 建某个月的日历（off==0 时把今天高亮，其它月不亮）
fn calendar_for(y: i32, m: u32, off: i32, today: u32) -> calendar::Calendar {
    let (cy, cm) = month_with_offset(y, m, off);
    let days = calendar::days_in_month_of(cy, cm);
    let wd1 = calendar::weekday(cy, cm, 1);
    let mut c = calendar::Calendar::build(cy, cm, wd1, days, if off == 0 { today } else { 0 });
    // 只在本月视图显示今天的节日；翻到别的月标题行留空（别拿 1 号的节日冒充今天）
    c.holiday = if off == 0 {
        calendar::holiday(cy, cm, today)
    } else {
        String::new()
    };
    c
}

/// 点一下：按卡片类型派发
fn click(
    wins: &mut [CardWin],
    cfg: &mut Config,
    te: &TextEngine,
    _pal: &Palette,
    hwnd: HWND,
    px: i32,
    py: i32,
) {
    let Some(win) = wins.iter_mut().find(|w| w.hwnd == hwnd) else {
        return;
    };
    // 客户区像素 → 逻辑点
    let k = 96.0 / win.dpi.max(1.0);
    let (x, y) = (px as f32 * k, py as f32 * k);
    minicard_shell::mlog!("click {:?} at ({x:.1},{y:.1})", win.kind);
    let now = Instant::now();
    let (yy, mo, dd, _, _, _) = now_parts();

    match &mut win.state {
        State::Todo(items) => {
            let tk = todo::Tokens::todo(win.w, win.h);
            if let Some(i) = todo::hit(te, &tk, items, x, y) {
                let old_order = todo::shown(items);
                if let Some(it) = items.get_mut(i) {
                    let done = !it.done;
                    it.set_done(done, now);
                    if let Some(card) = cfg.cards.get_mut(win.cfg_idx) {
                        if let Some(td) = card.todo.get_mut(i) {
                            td.done = done;
                        }
                    }
                    save_cfg(cfg);
                }
                // FLIP：勾完的顺序会变（完成沉底），给挪位的行记一个起始位移
                let new_order = todo::shown(items);
                let pitch = tk.row_h + tk.row_gap;
                for (new_row, &ii) in new_order.iter().enumerate() {
                    if let Some(orow) = old_order.iter().position(|&x| x == ii) {
                        if orow != new_row {
                            if let Some(it) = items.get_mut(ii) {
                                it.mv_from = (orow as f32 - new_row as f32) * pitch;
                                it.mv_t0 = Some(now);
                            }
                        }
                    }
                }
            }
        }
        State::Pomo(p) => {
            let tk = pomo::Tokens::pomo(win.w, win.h);
            if let Some(h) = pomo::hit(te, &tk, p, now, x, y) {
                match h {
                    pomo::Hit::Minus => {
                        p.dur = p.dur.saturating_sub(5).max(5);
                        p.reset();
                    }
                    pomo::Hit::Plus => {
                        p.dur = p.dur.saturating_add(5).min(120);
                        p.reset();
                    }
                    pomo::Hit::Act(k) => match k {
                        0 => p.start(now),
                        1 => p.toggle(now),
                        2 => p.reset(),
                        3 => p.reset(),
                        _ => {}
                    },
                }
                // 0.1.3：状态变化即时落盘（重启/电脑重启后计时不丢）
                save_pomo(p);
            }
        }
        State::Calendar(c, off, built_day) => {
            let tk = calendar::Tokens::cal(win.w, win.h);
            if let Some(h) = calendar::hit(te, &tk, c, x, y) {
                let dir = match h {
                    calendar::Hit::Prev => -1,
                    calendar::Hit::Next => 1,
                };
                // 建新页之前先记住旧标题/节日：头部要像滚轮一样「旧字滚出、新字滚入」
                let prev_title = c.title();
                let prev_holiday = c.holiday.clone();
                *off += dir;
                *c = calendar_for(yy, mo, *off, dd);
                *built_day = if *off == 0 { dd } else { 0 };
                // 只有用户点 ‹ › 才带动画（跨天刷新走 0，不重放）
                c.flip(dir);
                c.tap(dir);
                c.roll_header(prev_title, prev_holiday, dir);
            }
        }
        State::Music { flip_dir, .. } => {
            let m = media::snapshot();
            let mw = match &m {
                Some(s) => music::Music {
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    playing: s.status == "playing",
                    position_ms: s.position_ms as u64,
                    duration_ms: s.duration_ms as u64,
                },
                None => music::Music {
                    title: "歌名".into(),
                    artist: "歌手".into(),
                    playing: false,
                    position_ms: 0,
                    duration_ms: 0,
                },
            };
            let mk = music::Tokens::music(win.w, win.h);
            if let Some(h) = music::hit(te, &mk, &mw, x, y) {
                // 翻转方向跟着按钮走（CSS 里 d=−1 镜像）
                match h {
                    music::Hit::Prev => *flip_dir = -1.0,
                    music::Hit::Next => *flip_dir = 1.0,
                    music::Hit::Play => {}
                }
                let cmd = match h {
                    music::Hit::Prev => "previous",
                    music::Hit::Play => "toggle",
                    music::Hit::Next => "next",
                }
                .to_string();
                // 播放器不响应时 RequestAsync().join() 会阻塞；别冻住九张卡共用的消息循环
                std::thread::spawn(move || {
                    if let Err(e) = media::action(&cmd) {
                        minicard_shell::mlog!("音乐控制 {cmd} 失败: {e}");
                    }
                });
            }
        }
        State::Notify {
            motion,
            show_body,
            per_app,
            clear_armed,
        } => {
            if !notify_enabled() {
                return;
            }
            let snap = notify_service().snapshot();
            let tk = notify_card::Tokens::notify(win.w, win.h);
            let opts = notify_card::Options {
                show_body: *show_body,
                per_app: *per_app,
                clear_armed: clear_armed.is_some(),
                scrim: if win.panel { 0.12 } else { 0.0 },
                // 命中判定与弹入动画无关：坐标始终按满尺寸算
                ..Default::default()
            };
            let mut m: &TextEngine = te;
            if let Some(h) =
                notify_card::hit_at(&mut m, &tk, Some(&snap), opts, motion, x, y)
            {
                match h {
                    notify_card::Hit::Item { id, aumid } => {
                        notify_service().mark_read(id);
                        let app = snap
                            .items
                            .iter()
                            .find(|it| it.id == id)
                            .map(|it| it.app.clone())
                            .unwrap_or_default();
                        std::thread::spawn(move || {
                            // ① 复刻系统 toast 自己的激活：`activationType="protocol"` 时
                            //    Windows 点它只是 ShellExecute(launch)（QQ 邮件提醒就是这条，
                            //    打开的是那封邮件的页面）。比猜 hwnd 可靠，也不会点出空壳窗。
                            if let Some(act) =
                                minicard_core::notify_launch::for_notification(id)
                            {
                                if act.kind
                                    == minicard_core::notify_launch::ActivationKind::Protocol
                                {
                                    // 日志只记 app / 方式，URI（含邮箱与 mailid）不落盘
                                    minicard_shell::mlog!("通知打开：{app} → toast 协议激活");
                                    match crate::appwin::launch(&act.launch, "") {
                                        Ok(()) => return,
                                        Err(e) => minicard_shell::mlog!(
                                            "通知协议激活失败（回落窗口激活）：{e}"
                                        ),
                                    }
                                }
                            }
                            // ② 再按应用名/AUMID 切回**已在运行**的窗口（托盘隐藏也能拉起来）；
                            //    找到就绝不 ShellExecute，避免点通知又开第二个 QQ。
                            if crate::appwin::activate_app(&app, &aumid) {
                                // 日志只记 app / 路径，不含通知正文
                                minicard_shell::mlog!("通知打开：{app} → 激活已有窗口");
                                return;
                            }
                            let target = format!("shell:AppsFolder\\{aumid}");
                            if !aumid.trim().is_empty() {
                                minicard_shell::mlog!("通知打开：{app} → ShellExecute 启动");
                                if let Err(e) = crate::appwin::launch(&target, "") {
                                    minicard_shell::mlog!("通知打开发送方失败: {e}");
                                }
                            }
                        });
                    }
                    notify_card::Hit::Remove { id } => {
                        // 本地先退场（180ms 塌缩 + suppress 压住快照），Windows 删除是异步的
                        motion.mark_removed(id, Instant::now());
                        notify_service().remove(id);
                    }
                    notify_card::Hit::ClearAll => {
                        let armed = clear_armed
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
                        if armed {
                            // 立即本地退场：所有行同一帧进入 180ms 塌缩 + suppress（不等
                            // Windows 异步删除 / 下一次快照收敛的 ≤1.5s，见 AC1）
                            motion.mark_cleared(&snap.items, Instant::now());
                            // Windows 没有可靠的 ClearNotifications（0x80070490）→ 逐条 Remove
                            let svc = notify_service();
                            for it in &snap.items {
                                svc.remove(it.id);
                            }
                            *clear_armed = None;
                            motion.reset_scroll();
                            minicard_shell::mlog!("通知清除：{} 条", snap.items.len());
                        } else {
                            // 第一次点击先挂确认，3 秒内再点才真清；
                            // 150ms 交叉淡入由 paint 按 opts.clear_armed 同步给 Motion
                            *clear_armed = Some(Instant::now());
                            minicard_shell::mlog!("通知清除：等待确认");
                        }
                    }
                    notify_card::Hit::ToggleGroup { key } => {
                        // 「展开全部 N 条 / 收起」：整组进出配额，行高走既有的 180ms 入场/塌缩。
                        // 展开后视口内容变长，滚动上限由 `max_scroll_px` 下一帧按新展开集重算。
                        let expanded =
                            motion.toggle_group(&key, &snap.items, *per_app, Instant::now());
                        minicard_shell::mlog!(
                            "通知面板：{} 组 {}",
                            if expanded { "展开" } else { "收起" },
                            key
                        );
                    }
                    notify_card::Hit::Authorize => {
                        std::thread::spawn(|| {
                            if let Err(e) =
                                crate::appwin::launch("ms-settings:privacy-notifications", "")
                            {
                                minicard_shell::mlog!("打开通知设置失败: {e}");
                            }
                        });
                    }
                }
            }
        }
        _ => {}
    }
    // 立刻重绘一次（别等下一个节拍）
    win.next_draw = Instant::now();
}

/// 拖完：写回 config 的位置（背板由合成器按新窗口位置自动采样，不用重切任何东西）
fn drag_end(wins: &mut [CardWin], cfg: &mut Config, hwnd: HWND) {
    let Some(win) = wins.iter_mut().find(|w| w.hwnd == hwnd) else {
        return;
    };
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return;
    }
    let (x, y) = (r.left, r.top);
    if let Some(card) = cfg.cards.get_mut(win.cfg_idx) {
        if card.pos != [x as f32, y as f32] {
            card.pos = [x as f32, y as f32];
            save_cfg(cfg);
        }
    }
    // 拖到另一块屏：动画节拍跟着那块屏的刷新率走
    retime_card(win);
    win.next_draw = Instant::now();
}

/// 「起雾系数」：`t` = 本段归一化**时间**（0→1），返回 0.10→1.00。
///
/// 2026-11-30 用户：「现在是一帧转换」。上一版用 `√进度`：必进弹簧曲线的进度前 100ms 就冲到
/// 0.6 以上，而 σ 的可调区间只有「配置值×0.25 .. ×1」这一段有效 —— 结果雾在前两三次刷新里
/// 就糊满了，后面 300ms 不动，看着像「一帧切换」。改成**按时间线性**：整段 440ms 均匀起雾。
/// 起点留 0.10（几乎不糊但不至于完全没有），末尾正好是配置值。
fn panel_fog_k(t: f32) -> f32 {
    0.25 + 0.75 * t.clamp(0.0, 1.0)
}

/// 把窗口左上角夹进工作区（物理 px）。显示器被拔掉 / 改主屏后窗口可能整个落在屏外。
fn clamp_pos(pos: (i32, i32), size: (i32, i32), work: crate::guide::R4) -> (i32, i32) {
    let max_x = (work.2 - size.0).max(work.0);
    let max_y = (work.3 - size.1).max(work.1);
    (pos.0.clamp(work.0, max_x), pos.1.clamp(work.1, max_y))
}

/// 显示器增删 / DPI 变化后的保底处理（0.1.3）：
/// 逐卡按「当前窗口 DPI」重设物理尺寸 → 重建 Gfx（swapchain 跟 DPI 走）→
/// 位置夹回可见工作区；Dock 按 config 重建一次。逐像素重排留给后续版本，这里只保证不跑丢/不错位。
fn handle_display_changed(
    wins: &mut [CardWin],
    dock_win: Option<&mut DockWin>,
    cfg: &Config,
    blur: f32,
) {
    // 每个窗口都会收到一次 WM_DPICHANGED / WM_DISPLAYCHANGE → 合并成一次处理
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut g = LAST.lock().unwrap();
        let now = Instant::now();
        if let Some(t) = *g {
            if now.duration_since(t) < Duration::from_millis(300) {
                return;
            }
        }
        *g = Some(now);
    }
    for win in wins.iter_mut() {
        let new_dpi = win_dpi(win.hwnd);
        if new_dpi > 0.0 && (new_dpi - win.dpi).abs() > 0.01 {
            win.dpi = new_dpi;
            let s = new_dpi / 96.0;
            let (w_px, h_px) = ((win.w * s).round() as i32, (win.h * s).round() as i32);
            // 换尺寸必须先断开旧合成（同一 HWND 再 CreateTargetForHwnd 会报 WINDOW_ALREADY_COMPOSED）
            let old_mode = win
                .gfx
                .as_ref()
                .map(|g| g.backdrop_mode())
                .unwrap_or(BackdropMode::Darken);
            if let Some(old) = win.gfx.take() {
                old.detach();
            }
            unsafe {
                let _ = SetWindowPos(
                    win.hwnd,
                    None,
                    0,
                    0,
                    w_px,
                    h_px,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            match Gfx::new_scaled_mode(
                win.hwnd,
                w_px as u32,
                h_px as u32,
                new_dpi,
                radius_of(win.kind, win.w, win.h),
                ss_factor(),
                old_mode,
            ) {
                Ok(g) => {
                    if win.panel {
                        // 通知面板：新 Gfx 从恒等变换起步，下一拍按当前弹入进度重新写入
                        // （不保留旧 Gfx 的缓存，否则会跳过同步）；σ 先回配置值，再按需起雾。
                        win.panel_bd_last = (1.0, 1.0);
                        win.panel_bd_anchor = (0.0, 0.0);
                        g.set_backdrop_sigma(blur);
                        win.panel_sigma = 1.0;
                    }
                    win.gfx = Some(g)
                }
                Err(e) => minicard_shell::mlog!("DPI 变化后重建 Gfx 失败: {e:?}"),
            }
            minicard_shell::mlog!("卡 {:?} DPI → {new_dpi}，窗口 {w_px}×{h_px}", win.kind);
        }
        // 通知面板的位置/夹回由 Dock 锚定逻辑负责，不参与卡片的「工作区夹回」
        if win.panel {
            continue;
        }
        if let Some(work) = work_area(win.hwnd) {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(win.hwnd, &mut r) }.is_ok() {
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let (nx, ny) = clamp_pos((r.left, r.top), (w, h), work);
                if nx != r.left || ny != r.top {
                    unsafe {
                        let _ = SetWindowPos(
                            win.hwnd,
                            None,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    minicard_shell::mlog!("卡 {:?} 跑出工作区 → 夹回 ({nx},{ny})", win.kind);
                }
            }
        }
        // 显示器增删/改刷新率/跨屏之后，这张卡的节拍要按新屏重探
        retime_card(win);
        win.next_draw = Instant::now();
    }
    if let Some(dw) = dock_win {
        let new_dpi = win_dpi(dw.hwnd);
        if new_dpi > 0.0 {
            dw.dpi = new_dpi;
        }
        if let Err(e) = dock_rebuild(dw, cfg, blur) {
            minicard_shell::mlog!("显示器变化后 Dock 重建失败: {e:?}");
        }
    }
    // 面板跟着 Dock 所在屏/DPI 重摆（打开中才需要；隐藏时下次 panel_show 会重算）
    if PANEL_OPEN.load(Ordering::Relaxed) {
        panel_show(wins, cfg);
    }
}

/// 玻璃深浅 → 背板曲线模式（修订八起，全产品同一把尺）：
/// - 深玻璃（Dark/System）→ 限亮 `Darken`（白字保底）；
/// - 浅玻璃（白纱）→ 统一 `Lift` 上提。
///
/// 文字深浅**不参与**：材质只跟玻璃档走，否则切「文字颜色」时浅色底会整块换色
/// （修订六/七的 Frost/Lift 二分就是这么来的，用户实报两次）。
fn glass_backdrop_mode(theme: minicard_core::config::Theme) -> BackdropMode {
    match theme {
        minicard_core::config::Theme::Light => BackdropMode::Lift,
        _ => BackdropMode::Darken,
    }
}

fn matches_theme_str(
    a: minicard_core::config::ZOrder,
    b: minicard_core::config::ZOrder,
) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

/// 按 z 档摆桌面卡片窗口：Top = 置顶带；Desktop = 插到 WorkerW 锚点正上方。
/// Dock 本体恒置顶；弹层统一走 [`apply_overlay_z`]（同样恒置顶，单独留日志口）。
fn apply_z(hwnd: HWND, z: minicard_core::config::ZOrder) {
    use minicard_core::config::ZOrder;
    unsafe {
        match z {
            ZOrder::Top => {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            _ => {
                let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                if let Err(e) = minicard_shell::desktop::insert_above_desktop(hwnd) {
                    minicard_shell::mlog!("桌面层插入失败: {e:?}");
                }
            }
        }
    }
}

/// 取证开关：`MC_OVERLAY_TRACE=1` 时把弹层跟随/层级/焦点变化打进日志（默认静默）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn overlay_trace() -> bool {
    std::env::var_os("MC_OVERLAY_TRACE").is_some()
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn aux_trace() -> bool {
    overlay_trace() || std::env::var_os("MC_AUX_TRACE").is_some()
}

/// 弹层层级映射（纯函数）：0.1.7 智能避让收口后，旧 `dock.z` 的 Top/Desktop/Normal 一律按置顶处理。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayZ {
    Topmost,
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn overlay_z_of(_z: minicard_core::config::ZOrder) -> OverlayZ {
    OverlayZ::Topmost
}

/// 四个弹层统一恒置顶：兼容旧 `dock.z=Desktop/Normal` 配置，不再把面板降到普通窗口之下。
/// 参数保留仅为日志可追踪旧配置；每次显示、收起动画完成与热载时都调它。
fn apply_overlay_z(hwnd: HWND, z: minicard_core::config::ZOrder) {
    let _ = z;
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if overlay_trace() {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOPMOST,
            };
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let topmost = ex & WS_EX_TOPMOST.0 != 0;
            let fg = GetForegroundWindow();
            let focus_here = GetFocus() == hwnd;
            let class_of = |h: HWND| -> String {
                let mut buf = [0u16; 96];
                let n = GetClassNameW(h, &mut buf);
                if n <= 0 {
                    String::new()
                } else {
                    String::from_utf16_lossy(&buf[..n as usize])
                }
            };
            let above = GetWindow(hwnd, GW_HWNDPREV)
                .ok()
                .map(|h| class_of(h))
                .unwrap_or_default();
            let below = GetWindow(hwnd, GW_HWNDNEXT)
                .ok()
                .map(|h| class_of(h))
                .unwrap_or_default();
            minicard_shell::mlog!(
                "overlay trace: apply_overlay_z hwnd={:?} z={:?} action={:?} ex_topmost={topmost} fg_is_self={} focus={} z_above={above:?} z_below={below:?}",
                hwnd.0,
                z,
                overlay_z_of(z),
                fg == hwnd,
                focus_here
            );
        }
    }
}

/// 本线程创建的弹层窗口当前是否同时持有前台与键盘焦点。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn panel_owns_focus(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd && GetFocus() == hwnd }
}

/// 可交互弹层（音频/网络/电量）的显示激活：接管前台与焦点后统一落回置顶带。
/// 旧配置的 `dock.z=Desktop` 不再让面板退回桌面层；参数只用于日志。
fn activate_panel_on_layer(hwnd: HWND, z: minicard_core::config::ZOrder) {
    activate_audio_panel(hwnd);
    apply_overlay_z(hwnd, z);
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if overlay_trace() {
        minicard_shell::mlog!(
            "overlay trace: activated hwnd={:?} legacy_dock_z={:?} owns_focus={}",
            hwnd.0,
            z,
            panel_owns_focus(hwnd)
        );
    }
}

/// 回收站（内置条目）的当前状态图标：走 `minicard_core::recycle` 取系统外壳按**当前桶状态**
/// 画出的 256 档图标，缓存到 `%APPDATA%\mini-card\icons\recycle-{full,empty}.png`。
/// `full` 必须等于调用这一刻的真实状态；取不到返回 None（退回首字母色块）。
fn recycle_icon_path(full: bool) -> Option<std::path::PathBuf> {
    let p = minicard_core::recycle::ensure_icon(full);
    if p.is_none() {
        minicard_shell::mlog!("回收站系统图标提取失败（full={full}）");
    }
    p
}

/// Dock 条目图标缓存路径：与 `src-tauri/src/dock.rs::ensure_icon` 同一套命名
/// （FNV-1a over 小写、反斜杠、去尾斜杠的路径）。缓存没有就返回 None（落首字母色块）。
/// 内置回收站不走普通路径：`shell:RecycleBinFolder` 不是磁盘文件，改取系统回收站图标。
fn dock_icon_path(it: &minicard_core::config::DockItem) -> Option<std::path::PathBuf> {
    if it.is_recycle_bin() {
        return recycle_icon_path(minicard_core::recycle::is_full());
    }
    if !it.icon.is_empty() {
        let p = std::path::PathBuf::from(&it.icon);
        if p.exists() {
            return Some(p);
        }
    }
    // 统一走 icon::ensure：缓存里是很小的旧 PNG（32 档）时会自动重提一次
    crate::icon::ensure(&it.path)
}

/// 一个 Dock 条目 → 可直接画的 D2D 位图（CPU 先降到 96：> 最大视觉尺寸 84，逐帧线性采样就够干净）。
fn dock_item_bitmap(gfx: &Gfx, it: &minicard_core::config::DockItem) -> Option<ID2D1Bitmap1> {
    dock_icon_path(it)
        .and_then(|p| minicard_draw::image::decode_file(&p).ok())
        .and_then(|img| {
            let small = minicard_draw::image::downscale(&img, 96);
            minicard_draw::image::bitmap(gfx, &small).ok()
        })
}

/// 条目增减（右键「从 Dock 移除」/改分隔线）后重建 Dock 窗：
/// 尺寸变了 → SetWindowPos + 换一份 Gfx（swapchain 跟着尺寸）+ 重载图标。
fn dock_rebuild(dw: &mut DockWin, cfg: &Config, blur: f32) -> Result<()> {
    use minicard_core::config::Dock;
    let d = cfg.dock.clone();
    if d.sys_audio || d.sys_network || d.sys_battery {
        sys_init();
    }
    let dk = minicard_cards::dock::Tokens::dock_with_power(&d, &sys_power());
    let s = dw.dpi / 96.0;
    let w_px = (dk.w * s).round() as i32;
    let h_px = (dk.h * s).round() as i32;
    let x = (d.cx - dk.w / 2.0).round() as i32;
    let y = (d.y + Dock::MARGIN - dk.top).round() as i32;
    unsafe {
        let _ = SetWindowPos(
            dw.hwnd,
            None,
            x,
            y,
            w_px,
            h_px,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    dw.t = dk;
    crate::drop::uninstall(dw.hwnd);
    dw.drop_registered = false;
    if let Some(old) = &dw.gfx {
        old.detach();
    }
    dw.gfx = None; // 先把旧 Gfx 丢干净，否则 CreateTargetForHwnd 会报 WINDOW_ALREADY_COMPOSED
    dw.slide_offset_last = None;
    {
        // 背板先不显示：条几何下面再补（与建窗同一口径）
        let g = Gfx::new_scaled_with_backdrop_mode(
            dw.hwnd,
            w_px as u32,
            h_px as u32,
            dw.dpi,
            minicard_cards::dock::RADIUS,
            ss_factor(),
            None,
            glass_backdrop_mode(cfg.settings.theme),
        )?;
        g.set_backdrop_sigma(blur);
        // 新 Gfx 的根偏移默认 0：显示背板前按保留的 slide 进度立即补写，隐藏中重建不露馅。
        let offset = autohide::slide_offset_px(dk.bar_h, dw.dpi, dw.slide);
        g.set_root_offset_y(offset);
        let geo0 = dk.geo(&d, None, 0.0);
        g.set_backdrop_dip(
            geo0.bar.left,
            geo0.bar.top,
            geo0.bar.right - geo0.bar.left,
            geo0.bar.bottom - geo0.bar.top,
            dk.radius,
        );
        dw.gfx = Some(g);
        dw.slide_offset_last = Some(offset);
    }
    // 玻璃：与建窗时同一口径（Gfx 刚重建完，这里只补一份玻璃位图）
    // 图标重载（下标全变了）；内置回收站按当前空/满状态重取系统图标
    dw.icons.clear();
    for it in &d.items {
        let bmp = dw.gfx.as_ref().and_then(|g| dock_item_bitmap(g, it));
        dw.icons.push(bmp);
    }
    dw.recycle_full = minicard_core::recycle::is_full();
    dw.next_recycle = Instant::now() + Duration::from_millis(1000);
    dock_note_recycle_idx(&d.items);
    dw.origin = (x, y);
    *DOCK_ORIGIN.lock().unwrap() = Some((x, y, dw.dpi));
    if let Some((mon, _work)) = autohide::monitor_rects(dw.hwnd) {
        dw.mon = mon;
    }
    // Dock 可能换了屏/换了刷新率：交互动画节拍跟着重探（没变就静默）
    retime_dock(dw);
    // 隐藏/滑移途中重建只保持撤销；精确回浮到位后由交互同步器重装 OLE。
    dw.drop_registered = if dw.input_interactive {
        crate::drop::install(dw.hwnd, d.clone(), (x, y), dw.dpi)
    } else {
        false
    };
    dw.running = vec![false; d.items.len()];
    dw.drag_from = None;
    dw.settle_t0 = None;
    dw.bubble_a = 0.0;
    // 条目下标全变了：点击反馈的锚点不能再指向旧图标
    dw.flash = None;
    dw.last_sig = 0;
    dw.needs_clean_paint = true;
    *DOCK_SNAP.lock().unwrap() = None;
    minicard_shell::mlog!(
        "dock 重建：{} 项，窗口 {}×{}",
        d.items.len(),
        w_px,
        h_px
    );
    Ok(())
}

/// 菜单锚点：图标中心（空白区就用指针 x）+ 条顶往上 6px，全是屏幕像素。
fn dock_anchor(
    tk: &minicard_cards::dock::Tokens,
    geo: &minicard_cards::dock::Geo,
    hit: Option<usize>,
    fallback_dip: f32,
) -> crate::menu::Anchor {
    let (ox, oy, dpi) = DOCK_ORIGIN
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or((0, 0, 96.0));
    let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
    // 有命中就对齐图标中心；空白区就对齐指针 x（再让 place() 做屏幕夹紧）
    let cx_dip = hit.map(|i| geo.cx[i]).unwrap_or(fallback_dip);
    crate::menu::Anchor {
        cx: ox + (cx_dip * s).round() as i32,
        bottom: oy + (tk.top * s).round() as i32 - (6.0 * s).round() as i32,
    }
}

fn win_dpi(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) as f32 }
}

/// 窗口所在显示器的工作区（排除任务栏），物理 px
fn work_area(hwnd: HWND) -> Option<crate::guide::R4> {
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        work_area_of(mon)
    }
}

/// 物理点所在显示器的工作区（物理 px；还没拿到 hwnd 时用，如面板建窗前夹位）
fn work_area_at(px: i32, py: i32) -> Option<crate::guide::R4> {
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::Foundation::POINT;
    unsafe {
        let mon = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
        work_area_of(mon)
    }
}

fn work_area_of(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<crate::guide::R4> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            Some((w.left, w.top, w.right, w.bottom))
        } else {
            None
        }
    }
}

/// 显式收尾：D2D/合成器的窗口资源在进程退出路径上不一定能干净释放，
/// 直接 exit(0) 让脚本/托盘拿到确定的返回码（实测 return Ok 会得到 122/2170 这种怪码）。
fn clean_exit() -> ! {
    // sysstatus worker 按 E0 顺序注销回调再退（进程退出前把 COM 干净收掉）
    if let Ok(mut g) = SYS.lock() {
        if let Some(h) = g.take() {
            h.shutdown();
        }
    }
    std::process::exit(0)
}

fn save_cfg(cfg: &Config) {
    match cfg.save() {
        Ok(()) => minicard_shell::mlog!("config 已保存（卡片 {} 项）", cfg.cards.len()),
        Err(e) => minicard_shell::mlog!("config 保存失败: {e}"),
    }
}

/// 屏幕点 → 窗内逻辑坐标（音频面板分支用；与 Dock 分支同一换算口径）。
fn client_logical(hwnd: HWND) -> Option<(f32, f32)> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let dpi = GetDpiForWindow(hwnd) as f32;
        let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        Some(((pt.x - r.left) as f32 / s, (pt.y - r.top) as f32 / s))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            if hwnd.0 as isize != DOCK_HWND.load(Ordering::Relaxed) {
                return LRESULT(HTCLIENT as isize);
            }
            // 下潜一开始即停止接受输入；隐藏/动画期间整窗穿透到下面的最大化软件或游戏。
            if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            {
                // lp = 屏幕像素坐标（低 16 位 x、高 16 位 y，带符号）
                let x = (lp.0 & 0xFFFF) as i16 as f32;
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let cx = (x - wr.left as f32) / s;
                let cy = (y - wr.top as f32) / s;
                if !dock_surface_at(cx, cy) {
                    // 透明预留、名字气泡、圆角外和放大余量带：都不是可点区域。
                    return LRESULT(HTTRANSPARENT as isize);
                }
                return LRESULT(HTCLIENT as isize);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed)
                && !DOCK_INTERACTIVE.load(Ordering::Relaxed)
            {
                return LRESULT(0);
            }
            // 音频面板滚轮只滚列表（走专用事件，不进通知卡的 Wheel 路径）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioWheel { delta });
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxWheel { delta });
                return LRESULT(0);
            }
            let _ = EVENTS.lock().unwrap().push(UiEvent::Wheel {
                hwnd: hwnd.0 as isize,
                delta,
            });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            // 音频面板失焦即收（点外口径由主循环执行收窗+归还焦点）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioFocusLost);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxFocusLost);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            // Dock 窗不拖整条（D3 再做），按下直接吞掉，抬手时才判断点了哪个图标
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let x = (pt.x - r.left) as f32 / s;
                let y = (pt.y - r.top) as f32 / s;
                let _ = SetCapture(hwnd);
                // 回收站固定在应用行末尾，不能拖走：按下它不算拖拽源（抬手仍按点击打开回收站）
                let drag_src = dock_hit_at(x, y)
                    .filter(|&i| i as isize != DOCK_RECYCLE_IDX.load(Ordering::Relaxed));
                *DOCK_PRESS.lock().unwrap() = drag_src.map(|i| (i, x, y));
                // 铃铛：按住时缩到 0.90（抬手再弹回）；它不是图标，不影响拖拽排序
                let bell_hit = DOCK_SNAP
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|(tk, geo)| {
                        minicard_cards::dock::hit_bell(tk, geo, x, y)
                    });
                BELL_PRESS.store(bell_hit, Ordering::Relaxed);
                return LRESULT(0);
            }
            // 音频面板：按下先抓捕获，滑条拖动全程跟手（MOVE 在捕获中转发）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AudioDown { x, y });
                }
                return LRESULT(0);
            }
            // 网络/电量页面：同样抓捕获；网络页按下由 AuxDown 分发到滚动条/列表行
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxDown { x, y });
                }
                return LRESULT(0);
            }
            // 通知面板：按下只抓鼠标，抬手按点击派活；**不走卡片拖动**（面板不该被拖走）
            if hwnd.0 as isize == PANEL_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let _ = SetCapture(hwnd);
            *DRAG.lock().unwrap() = Some(Drag {
                hwnd: hwnd.0 as isize,
                cx: pt.x,
                cy: pt.y,
                wx: r.left,
                wy: r.top,
                moved: false,
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // 音频面板滑条拖动中：转发 MOVE（其余时候靠主循环轮询 hover，不入队刷屏）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed)
                && APANEL_CAPTURED.load(Ordering::Relaxed)
            {
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AudioMove { x, y });
                }
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed)
                && AUX_CAPTURED.load(Ordering::Relaxed)
            {
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxMove { x, y });
                }
                return LRESULT(0);
            }
            let mut g = DRAG.lock().unwrap();
            if let Some(d) = g.as_mut() {
                if d.hwnd == hwnd.0 as isize {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let (dx, dy) = (pt.x - d.cx, pt.y - d.cy);
                    if !d.moved && dx.abs() + dy.abs() > 4 {
                        // 固定位置的卡：算一次「拖过」但不移动，松手不当点击，
                        // 避免在卡上按住划一下误触待办/番茄钟按钮。
                        if is_pinned(hwnd) {
                            d.moved = true;
                            return LRESULT(0);
                        }
                        d.moved = true;
                    }
                    if d.moved && !is_pinned(hwnd) {
                        let (mut nx, mut ny) = (d.wx + dx, d.wy + dy);
                        // 磁吸（对齐 + 固定间距）：位移直接并进落点，跟手不抖
                        if SNAP_ON.load(std::sync::atomic::Ordering::Relaxed) {
                            let mut wr = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut wr);
                            let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
                            let dpi = win_dpi(hwnd);
                            let k = dpi / 96.0;
                            let tol = (SNAP_TOL.load(std::sync::atomic::Ordering::Relaxed) as f32 * k).round() as i32;
                            let gap = (SNAP_GAP.load(std::sync::atomic::Ordering::Relaxed) as f32 * k).round() as i32;
                            let others: Vec<crate::guide::R4> = CARD_RECTS
                                .lock()
                                .unwrap()
                                .iter()
                                .filter(|(id, _)| *id != hwnd.0 as isize)
                                .map(|(_, r)| *r)
                                .collect();
                            let work = work_area(hwnd);
                            let s = crate::guide::compute(
                                (nx, ny, nx + w, ny + h),
                                &others,
                                work,
                                tol,
                                gap,
                            );
                            nx += s.dx;
                            ny += s.dy;
                            if s.lines.is_empty() {
                                crate::guide::hide();
                            } else {
                                crate::guide::show_lines(&s.lines);
                            }
                        }
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    *DOCK_PRESS.lock().unwrap() = None;
                    BELL_PRESS.store(false, Ordering::Relaxed);
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                let _ = ReleaseCapture();
                BELL_PRESS.store(false, Ordering::Relaxed);
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let x = (pt.x - r.left) as f32 / s;
                let y = (pt.y - r.top) as f32 / s;
                // 按下时命中的是某个图标、且横向挪动超过 4px → 拖拽排序；否则算点击
                let moved = DOCK_PRESS
                    .lock()
                    .unwrap()
                    .map(|(_, px, py)| ((x - px).abs() + (y - py).abs()) > 4.0)
                    .unwrap_or(false);
                if moved {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DockDrop { x });
                } else {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DockClick { x, y });
                }
                *DOCK_PRESS.lock().unwrap() = None;
                return LRESULT(0);
            }
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                APANEL_CAPTURED.store(false, Ordering::Relaxed);
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioUp);
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                AUX_CAPTURED.store(false, Ordering::Relaxed);
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxUp);
                return LRESULT(0);
            }
            if hwnd.0 as isize == PANEL_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                    hwnd: hwnd.0 as isize,
                    x: pt.x,
                    y: pt.y,
                });
                return LRESULT(0);
            }
            let d = DRAG.lock().unwrap().take();
            let _ = ReleaseCapture();
            crate::guide::hide();
            if let Some(d) = d {
                if d.hwnd == hwnd.0 as isize {
                    if d.moved {
                        let _ = EVENTS.lock().unwrap().push(UiEvent::DragEnd { hwnd: hwnd.0 as isize });
                    } else {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                            hwnd: hwnd.0 as isize,
                            x: pt.x,
                            y: pt.y,
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let _ = EVENTS.lock().unwrap().push(UiEvent::DockMenu {
                    x: (pt.x - r.left) as f32 / s,
                    y: (pt.y - r.top) as f32 / s,
                });
                return LRESULT(0);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // 音频面板拖滑条/滚动条途中捕获被系统或别的窗口抢走：按松手收口，
            // 清掉拖动标志并落定最后值，避免手柄悬在拖动态等下一次点击。
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed)
                && APANEL_CAPTURED.swap(false, Ordering::Relaxed)
            {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioUp);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed)
                && AUX_CAPTURED.swap(false, Ordering::Relaxed)
            {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxUp);
            }
            if let Some(d) = DRAG.lock().unwrap().take() {
                if d.hwnd == hwnd.0 as isize && d.moved {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DragEnd { hwnd: hwnd.0 as isize });
                }
            }
            // 鼠标被别处抢走：按下的铃铛不能一直保持回缩态
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                *DOCK_PRESS.lock().unwrap() = None;
            }
            BELL_PRESS.store(false, Ordering::Relaxed);
            crate::guide::hide();
            LRESULT(0)
        }
        WM_DESTROY => {
            // 卡窗现在会被 config 热载**动态销毁**（切换「显示在桌面」的增删）。
            // 以前这里无条件 PostQuitMessage：销毁任意一张卡都会让整个绘制进程退出，
            // 表现为「所有卡消失」。进程退出统一走 clean_exit()/ESC。
            crate::guide::hide();
            LRESULT(0)
        }
        // 显示器增删 / 每显示器 DPI 变化：只入队，真正的重采样在主循环做（能借用 wins/cfg）
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::DisplayChanged);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // 音频面板 Esc 只关面板（必须排在下面全局退出臂之前）
        WM_KEYDOWN if wp.0 == 0x1B && hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AudioEsc);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == 0x1B && hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxEsc);
            LRESULT(0)
        }
        // 网络页密码输入：退格 / 回车 / Ctrl+V（其余可打印字符走下面的 WM_CHAR）
        WM_KEYDOWN if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            match wp.0 as u16 {
                0x08 => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxBackspace);
                    return LRESULT(0);
                }
                0x0D => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxEnter);
                    return LRESULT(0);
                }
                0x56 if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxPaste);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CHAR if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxChar(wp.0 as u32));
            LRESULT(0)
        }
        WM_PASTE if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxPaste);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == 0x1B => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // 验收钩子：外部脚本 PostMessage(card, MC_CLICK_MSG, 0x4D43, MAKELPARAM(x,y)) 注入一次
        // 客户区像素点击（游戏全屏时 SetCursorPos 会被 ClipCursor 吃掉，只能走这条）。
        // 入队的是与 WM_LBUTTONUP 完全相同的 UiEvent::Click，走同一套 hit/click 代码。
        // wParam 必须为 'MC'（0x4D43），防其他进程误触/误投。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        m if m == debug_click_msg() => {
            if wp.0 == 0x4D43 {
                let x = (lp.0 & 0xFFFF) as u16 as i16 as i32;
                let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                    hwnd: hwnd.0 as isize,
                    x,
                    y,
                });
            }
            LRESULT(0)
        }
        // ── 关机 / 退出（P0 定下的退出握手）────────────────────────────────────
        // 会话结束前系统给每个顶层窗发 WM_QUERYENDSESSION，预算约 5 秒。这里只入队：
        // wndproc 拿不到 `cfg`（它是 `run()` 的局部量），主循环当拍（≤100ms）就写，
        // 远在预算之内。返回 TRUE = 同意结束会话（不要阻塞在这个消息里）。
        WM_QUERYENDSESSION => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("系统要结束会话"));
            LRESULT(1)
        }
        // 会话真的结束了：先把落盘再排一遍（幂等），然后立刻退出，别等强杀
        WM_ENDSESSION if wp.0 != 0 => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("会话已结束"));
            let _ = EVENTS.lock().unwrap().push(UiEvent::Exit);
            LRESULT(0)
        }
        // 壳退出前发的「落盘并退出」：壳最多等 `FLUSH_EXIT_WAIT_MS`，超时才 kill
        m if m == flush_exit_msg() => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("壳请求落盘"));
            let _ = EVENTS.lock().unwrap().push(UiEvent::Exit);
            LRESULT(0)
        }
        // 关机握手的**第一步**：只落盘、不退出 —— 会话结束可能被别的应用取消，
        // 取消了我们还得接着画，所以「落盘」和「退出」是两条消息（见 core 里的常量注释）。
        m if m == flush_msg() => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("系统要结束会话"));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 验收钩子用的窗口消息（RegisterWindowMessageW；名字全系统唯一）
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn debug_click_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("MiniCardDebugClick")) })
}

/// 诊断用：把卡型映射到固定下标（`st_kind_draws` 的分布列）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn kind_index(k: CardKind) -> usize {
    match k {
        CardKind::Performance => 0,
        CardKind::Disks => 1,
        CardKind::Clock => 2,
        CardKind::Weather => 3,
        CardKind::NetRate => 4,
        CardKind::Pomodoro => 5,
        CardKind::Music => 6,
        CardKind::Calendar => 7,
        CardKind::Todo => 8,
        CardKind::Notify => 9,
    }
}

/// 这张卡是不是**整块**被别的窗口盖住了（5 点采样：中心 + 四角内缩）。
///
/// 桌面层的卡被普通窗口盖住时，画出来的像素用户一行也看不到 —— 继续按 60fps 重绘
/// 纯属白烧 CPU 和 GPU。这里只做「看不看得见」的粗判：5 个点全都落在别的窗口上
/// 才算盖住；有一个点还是自己 → 当作可见（宁可多画，不要漏画）。
fn card_fully_covered(hwnd: HWND, w: f32, h: f32) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{IsChild, WindowFromPoint};
    let w = w.round() as i32;
    let h = h.round() as i32;
    if w <= 2 || h <= 2 {
        return false;
    }
    let inset = 6.min(w / 4).max(1);
    let inset_y = 6.min(h / 4).max(1);
    let pts = [
        (w / 2, h / 2),
        (inset, inset_y),
        (w - inset, inset_y),
        (inset, h - inset_y),
        (w - inset, h - inset_y),
    ];
    for (x, y) in pts {
        let mut p = POINT { x, y };
        if !unsafe { ClientToScreen(hwnd, &mut p) }.as_bool() {
            return false;
        }
        let under = unsafe { WindowFromPoint(p) };
        if under == hwnd || unsafe { IsChild(hwnd, under) }.as_bool() {
            return false;
        }
    }
    true
}

/// 动画重绘间隔（显示同步后）：短动效每个显示帧一步，连续补间按整数帧抽帧。
///
/// 短动效（待办勾选/FLIP、时钟翻位、日历翻月）只有 200~420ms，60fps 在 200Hz 屏上会明显跳，
/// 所以按显示器刷新率每帧走；连续补间（性能/网络条、音乐播放、番茄钟进度等）是常驻的，
/// 按 `max(1, floor(hz/60))` 个显示帧抽一帧，保证 ≥60fps 又不让常驻卡白烧 CPU。
/// 静置仍用卡片自己的 `refresh`（数据刷新节拍）。
fn anim_step(
    kind: CardKind,
    animating: bool,
    refresh: Duration,
    timing: &DisplayTiming,
) -> Duration {
    if !animating {
        return refresh;
    }
    match kind {
        // 时钟：每秒翻一次位，是**周期性**短动效 —— 200Hz 屏上每帧一步等于每秒白画
        // ~40 帧。收到 60fps 足够（一次翻位 200~420ms，仍有 12~25 帧）。
        CardKind::Clock => timing.frame_step().max(Duration::from_nanos(16_666_666)),
        // 通知卡的到达/删除/hover/滚动/清除/状态淡入都是短交互（120~180ms）：
        // 与翻月/勾选同一档，每显示帧一步（B 案 2026-11-09）
        CardKind::Todo | CardKind::Calendar | CardKind::Notify => timing.frame_step(),
        _ => timing.ambient_step(),
    }
}

/// Dock 交互动画的一步：默认每个显示帧；`MC_DOCK_HZ` 只给台架覆盖（30..=1000）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn dock_step_of(timing: &DisplayTiming) -> Duration {
    static OVERRIDE: OnceLock<Option<u64>> = OnceLock::new();
    let hz = OVERRIDE.get_or_init(|| {
        std::env::var("MC_DOCK_HZ")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    match *hz {
        Some(hz) => Duration::from_micros(1_000_000 / hz.clamp(30, 1000)),
        None => timing.frame_step(),
    }
}

#[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
fn dock_step_of(timing: &DisplayTiming) -> Duration {
    timing.frame_step()
}

/// 启动日志去重：同一档刷新率只打一行（多屏不同档才各打一行）。
/// 行文格式见 `DisplayTiming::summary`，复核脚本按 `显示同步：` 开头抓。
fn log_timing_once(t: &DisplayTiming, seen: &mut Vec<(u32, &'static str)>) {
    let key = (t.hz, t.source.as_str());
    if seen.contains(&key) {
        return;
    }
    seen.push(key);
    minicard_shell::mlog!("{}", t.summary());
}

/// 卡片跨屏 / 显示器变化后重探刷新率；只有真的变了才打日志（避免拖动时刷屏）。
fn retime_card(win: &mut CardWin) {
    let t = crate::display::detect(win.hwnd);
    if t.hz != win.timing.hz || t.source != win.timing.source {
        win.timing = t;
        minicard_shell::mlog!("卡 {:?}：{}", win.kind, t.summary());
    }
}

/// Dock 跨屏 / 显示器变化后重探刷新率。
fn retime_dock(dw: &mut DockWin) {
    let t = crate::display::detect(dw.hwnd);
    if t.hz != dw.timing.hz || t.source != dw.timing.source {
        dw.timing = t;
        minicard_shell::mlog!("Dock：{}", t.summary());
    }
}

/// `MC_FPS_LOG=1` 的按卡动画帧间隔采样。
///
/// 只在动画连续绘制期间采样：静置那一拍之后的第一帧、或间隔 >500ms 的断档不计入；
/// 攒够 60 帧打一次 p50/p95/max + 期望帧长（台架验证「200Hz → 5ms 档」用）。
/// 阈值不能太高：300~420ms 的短动效在 200Hz 只有 64~84 帧，按 120 帧永远打不出来。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
struct FpsProbe {
    last: Option<Instant>,
    dts: Vec<f32>,
    expected: Duration,
    skipped: u32,
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
impl FpsProbe {
    fn enabled() -> bool {
        std::env::var_os("MC_FPS_LOG").is_some()
    }

    fn new() -> Self {
        Self { last: None, dts: Vec::new(), expected: Duration::from_millis(16), skipped: 0 }
    }

    /// 动画停下（或这一拍是静置帧）：结束当前采样窗口，下一段动画重新起算
    fn reset(&mut self) {
        self.last = None;
    }

    fn note(&mut self, now: Instant, expected: Duration, skipped: u32) {
        self.expected = expected;
        if let Some(last) = self.last {
            let dt = now.duration_since(last).as_secs_f32() * 1000.0;
            // >500ms = 中间是静置节拍（不是动画帧），不混进统计
            if dt > 0.0 && dt < 500.0 {
                self.dts.push(dt);
                self.skipped += skipped;
            }
        }
        self.last = Some(now);
    }

    fn log_if_due(&mut self, kind: CardKind, hz: u32) {
        if self.dts.len() < 60 {
            return;
        }
        let mut dts = std::mem::take(&mut self.dts);
        let skipped = std::mem::take(&mut self.skipped);
        dts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f32| dts[((dts.len() - 1) as f32 * q) as usize];
        let expected_ms = self.expected.as_secs_f32() * 1000.0;
        minicard_shell::mlog!(
            "卡 {kind:?} 动画帧间隔：{} 帧 p50 {:.2} / p95 {:.2} / max {:.2} ms（期望 {:.2} ms ≈ {:.1} fps，{hz}Hz 屏，跳帧 {}）",
            dts.len(),
            p(0.50),
            p(0.95),
            dts[dts.len() - 1],
            expected_ms,
            if expected_ms > 0.0 { 1000.0 / expected_ms } else { 0.0 },
            skipped
        );
    }
}

/// 台架钩子：`MC_CAL_DEMO_MS=800` → 日历卡每 800ms 自翻一页（默认关；只用于测短动效帧率）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
fn cal_demo_period() -> Option<Duration> {
    static V: OnceLock<Option<Duration>> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("MC_CAL_DEMO_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|ms| *ms >= 50)
            .map(Duration::from_millis)
    })
}

/// 供 `main` 调用的入口：读 config、装字体、跑循环
pub fn start(font: &std::path::Path, blur: f32, topmost: bool, exit_after: Option<u64>) -> Result<()> {
    // P0 约定：绘制进程是 cards/dock/runtime 的唯一写者。
    // 先声明角色再迁移/建段 —— 顺序反过来，迁移会按 Standalone 把 settings/window 也写了。
    minicard_core::config::set_role(minicard_core::config::Role::Render);
    if let Err(e) = Config::ensure_migrated() {
        minicard_shell::mlog!("配置迁移失败（继续跑，读到什么用什么）: {e}");
    }
    // 启动时先把上一轮遗留的意图（壳投的卡片/Dock 改动）吃掉：进程重启后指纹不会变，
    // 光靠「指纹变了才吃」会让退出前投的意图一直躺着。
    let mut cfg = Config::load();
    match cfg.poll_inbox() {
        Ok(0) => {}
        Ok(n) => {
            minicard_shell::mlog!("启动：应用 {n} 条遗留意图");
            cfg = Config::load();
        }
        Err(e) => minicard_shell::mlog!("启动：遗留意图应用失败 {e}"),
    }
    // 内置回收站条目（2026-12-15）：Dock 常驻一个回收站，右键可直接清空。
    // 旧 dock.toml 没有它 → 由 dock.toml 的唯一写者（绘制进程）在这里补上并落盘；幂等，已有就不动。
    // 之后它就是普通条目（id/位置/字段都进差量意图），主界面预览、拖拽排序、宽度计算全部自动带上。
    if cfg.dock.ensure_recycle_bin() {
        match cfg.save() {
            Ok(()) => minicard_shell::mlog!(
                "dock：已补上常驻回收站条目（{} 项，id={}）",
                cfg.dock.items.len(),
                minicard_core::config::RECYCLE_BIN_ID
            ),
            Err(e) => minicard_shell::mlog!("dock：保存常驻回收站条目失败：{e}"),
        }
    }
    let _ = font; // 2026-11-19 全栈换系统字体，font 路径参数保留兼容但不再使用
    // 系统字体集（雅黑）：自带系统回退、无缺字豆腐块。
    let te = Arc::new(TextEngine::from_system("Microsoft YaHei")?);
    // 强调色/压在强调色上的字色按 config（口径同已删除的旧 WebView 版 `card.html:paintOnAccent`）；
    // 白墨不变，玻璃深浅按 settings.theme（Light=白纱浅玻璃 / Dark=黑纱深玻璃）
    let pal = Palette::new(cfg.settings.glass_alpha as f32, false)
        .with_dark_text(!cfg.settings.text_light)
        .with_accent(cfg.settings.accent)
        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
    minicard_shell::mlog!(
        "live：强调色 rgb{:?} / 玻璃 {}/100 / 模糊 {}px / 玻璃深浅 {:?}（白字自适应）",
        cfg.settings.accent,
        cfg.settings.glass_alpha,
        cfg.settings.glass_blur,
        cfg.settings.theme
    );
    run(cfg, te, pal, blur, topmost, exit_after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn dock_rm_hook_fires_at_most_once() {
        let done = AtomicBool::new(false);
        assert_eq!(dock_rm_index(Some("0"), 1.99, &done, 2), None);
        assert_eq!(dock_rm_index(None, 2.1, &done, 2), None);
        assert_eq!(dock_rm_index(Some("x"), 2.1, &done, 2), None);
        assert_eq!(dock_rm_index(Some("2"), 2.1, &done, 2), None);
        assert!(!done.load(Ordering::Relaxed), "无效触发不应消耗这一次机会");

        assert_eq!(dock_rm_index(Some("1"), 2.01, &done, 2), Some(1));
        assert_eq!(
            dock_rm_index(Some("0"), 2.02, &done, 1),
            None,
            "后续帧即使剩余条目仍可删，也不能再次触发"
        );
        assert_eq!(dock_rm_index(Some("0"), 3.0, &done, 2), None);
        assert!(done.load(Ordering::Relaxed));
    }

    /// 拖拽换序后：配置里的条目顺序必须与所有随条目下标走的界面状态一致。
    #[test]
    fn 拖拽换序同步所有逐条状态() {
        let mut items: Vec<char> = "abcdefgh".chars().collect();
        let mut icons: Vec<i32> = (0..8).collect();
        let mut running: Vec<bool> = (0..8).map(|i| i == 5 || i == 7).collect();
        let mut badges: Vec<usize> = (0..8).collect();
        let mut badge_k: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let mut badge_kind: Vec<u8> = (0..8).map(|i| i as u8).collect();

        let (from, to) = (5, 2);
        let item = items.remove(from);
        items.insert(to, item);
        move_vec_item(&mut icons, from, to);
        move_vec_item(&mut running, from, to);
        move_vec_item(&mut badges, from, to);
        move_vec_item(&mut badge_k, from, to);
        move_vec_item(&mut badge_kind, from, to);

        assert_eq!(items, vec!['a', 'b', 'f', 'c', 'd', 'e', 'g', 'h']);
        assert_eq!(icons, vec![0, 1, 5, 2, 3, 4, 6, 7]);
        // 运行点、角标跟着各自的应用走，不是留在原槽位
        assert_eq!(running, vec![false, false, true, false, false, false, false, true]);
        assert_eq!(badges, vec![0, 1, 5, 2, 3, 4, 6, 7]);
        assert_eq!(badge_k, vec![0.0, 1.0, 5.0, 2.0, 3.0, 4.0, 6.0, 7.0]);
        assert_eq!(badge_kind, vec![0, 1, 5, 2, 3, 4, 6, 7]);

        // 向右挪（含插到末尾）同样成立
        let mut right: Vec<i32> = (0..6).collect();
        assert!(move_vec_item(&mut right, 1, 5));
        assert_eq!(right, vec![0, 2, 3, 4, 5, 1]);
        // 越界源是 no-op，不 panic、不改数据
        assert!(!move_vec_item(&mut right, 99, 0));
        assert_eq!(right, vec![0, 2, 3, 4, 5, 1]);
    }

    #[test]
    fn 换序后逐条附属状态的下标映射() {
        // 左移 5 → 2：原 2/3/4 顺次右移；5 到 2
        let old = [0, 1, 2, 3, 4, 5, 6, 7];
        let moved: Vec<usize> = old.iter().map(|&i| index_after_move(i, 5, 2)).collect();
        assert_eq!(moved, vec![0, 1, 3, 4, 5, 2, 6, 7]);
        // 逆映射是置换：每个旧下标仍恰好出现一次
        let mut sorted = moved.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, old);

        // 右移 1 → 5：原 2..=5 左移；1 到 5
        let moved: Vec<usize> = old.iter().map(|&i| index_after_move(i, 1, 5)).collect();
        assert_eq!(moved, vec![0, 5, 1, 2, 3, 4, 6, 7]);
        // 原位不动
        for i in 0..8 {
            assert_eq!(index_after_move(i, 3, 3), i);
        }
    }

    #[test]
    fn 玻璃补间一帧只走一小步不会跳变() {
        let first = approach(30.0, 60.0, 0.02, 0.07);
        assert!(first > 30.0 && first < 40.0, "首帧 {first} 不该跳半程");
        assert!(first - 30.0 < (60.0 - 30.0) * 0.3, "首帧步长要小于 3/10");
    }

    #[test]
    fn 玻璃补间多帧后收敛到目标并停住() {
        let mut v = 30.0f32;
        for _ in 0..25 {
            v = approach(v, 60.0, 0.02, 0.07);
        }
        assert_eq!(v, 60.0, "约 0.5s 后应精确吸附到目标");
        assert_eq!(approach(v, 60.0, 0.02, 0.07), v, "到位后不再变化");
    }

    /// 默认超采样 = 1×（2026-12-06 文字改 FreeType 1× + LUT；`MC_SS=2` 留给 A/B）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 默认超采样1倍且可环境变量覆盖() {
        // RAII：断言中途 panic 也能恢复 MC_SS，不污染同进程并行测试
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("MC_SS", v),
                    None => std::env::remove_var("MC_SS"),
                }
            }
        }
        let _guard = EnvGuard(std::env::var_os("MC_SS"));

        std::env::remove_var("MC_SS");
        assert_eq!(ss_factor(), 1, "无 MC_SS 时必须默认 1×（FT 栅格已接管清晰度）");
        std::env::set_var("MC_SS", "2");
        assert_eq!(ss_factor(), 2, "MC_SS=2 必须可回到 2× 做 A/B");
        std::env::set_var("MC_SS", "1");
        assert_eq!(ss_factor(), 1, "MC_SS=1 必须可退回原生 1×");
        std::env::set_var("MC_SS", "9");
        assert_eq!(ss_factor(), 4, "MC_SS 必须 clamp 到 4");
        std::env::set_var("MC_SS", "0");
        assert_eq!(ss_factor(), 1, "MC_SS 必须 clamp 到 1");
    }

    /// 0.1.3：显示器增删 / DPI 变化后，窗口位置必须夹回可见工作区（不跑丢）
    #[test]
    fn 显示器变化后窗口夹回工作区() {
        use crate::guide::R4;
        let work: R4 = (0, 0, 1920, 1040);
        // 完全在右侧屏外 → 贴右缘
        assert_eq!(clamp_pos((2500, 300), (240, 120), work), (1680, 300));
        // 负坐标（副屏被拔掉）→ 贴左/上缘
        assert_eq!(clamp_pos((-500, -200), (240, 120), work), (0, 0));
        // 正常位置不动
        assert_eq!(clamp_pos((100, 100), (240, 120), work), (100, 100));
        // 比工作区还大的窗口：对齐左上（不产生小于 min 的值）
        assert_eq!(clamp_pos((500, 500), (3000, 2000), work), (0, 0));
    }

    /// 0.1.3 番茄钟持久化：run 态按绝对结束时刻补偿；paused 保剩余；end 已过 = 完成
    #[test]
    fn pomo_restore_from_config() {
        let now = Instant::now();
        let running = config::PomoState {
            mode: "run".into(),
            dur: 25,
            remain_ms: 25.0 * 60000.0,
            end_unix_ms: Some(unix_now_ms() + 120_000),
        };
        let p = pomo_from_state(Some(&running), now);
        assert_eq!(p.mode, pomo::PomoMode::Run);
        assert!((p.remain(now) - 120_000.0).abs() < 1_500.0, "remain = {}", p.remain(now));
        assert_eq!(p.mmss(now), [0, 2, 0, 0], "恢复后应立刻是 02:00 那一档，不是默认 25:00");

        let paused = config::PomoState {
            mode: "paused".into(),
            dur: 30,
            remain_ms: 42_000.0,
            end_unix_ms: None,
        };
        let p2 = pomo_from_state(Some(&paused), now);
        assert_eq!(p2.mode, pomo::PomoMode::Paused);
        assert_eq!(p2.total_ms(), 30.0 * 60000.0);
        assert!((p2.remain(now) - 42_000.0).abs() < 1.0);

        // end 已过：仍记 run，但有效模式是「本轮完成」
        let expired = config::PomoState {
            mode: "run".into(),
            dur: 25,
            remain_ms: 0.0,
            end_unix_ms: Some(unix_now_ms() - 1_000),
        };
        let p3 = pomo_from_state(Some(&expired), now);
        assert_eq!(p3.eff_mode(now), pomo::PomoMode::Done);

        // 没有持久化字段 = 全新状态
        let fresh = pomo_from_state(None, now);
        assert_eq!(fresh.mode, pomo::PomoMode::Set);
        assert_eq!(fresh.dur, 25);
    }

    #[test]
    fn short_animations_run_every_display_frame_continuous_ones_are_decimated() {
        let idle = Duration::from_millis(1000);
        let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
        let t60 = DisplayTiming::new(60, crate::display::TimingSource::Dwm);
        // 200Hz 屏：短动效每显示帧 5ms
        assert_eq!(
            anim_step(CardKind::Todo, true, idle, &t200),
            Duration::from_micros(5_000)
        );
        // 时钟是周期性翻位：200Hz 屏也收到 60fps 上限（别每秒白画 40 帧）
        assert_eq!(
            anim_step(CardKind::Clock, true, idle, &t200),
            Duration::from_nanos(16_666_666)
        );
        assert_eq!(
            anim_step(CardKind::Calendar, true, idle, &t200),
            Duration::from_micros(5_000)
        );
        // 通知卡短交互（到达/删除/hover/滚动/清除/状态）也走每显示帧（B 案 2026-11-09）
        assert_eq!(
            anim_step(CardKind::Notify, true, idle, &t200),
            Duration::from_micros(5_000)
        );
        // 连续补间 3 帧抽 1 → 15ms
        assert_eq!(
            anim_step(CardKind::Performance, true, idle, &t200),
            Duration::from_micros(15_000)
        );
        assert_eq!(
            anim_step(CardKind::Music, true, idle, &t200),
            Duration::from_micros(15_000)
        );
        // 60Hz 屏：短动效 16.6667ms；补间不抽帧也是 16.6667ms
        assert_eq!(
            anim_step(CardKind::Todo, true, idle, &t60),
            Duration::from_nanos(16_666_666)
        );
        // 时钟在 60Hz 屏上本来就只有 60fps，不再额外降档
        assert_eq!(
            anim_step(CardKind::Clock, true, idle, &t60),
            Duration::from_nanos(16_666_666)
        );
        assert_eq!(
            anim_step(CardKind::Performance, true, idle, &t60),
            Duration::from_nanos(16_666_666)
        );
        // 144Hz 屏：短动效 6.9444ms；补间 2 帧抽 1 → 13.8889ms
        let t144 = DisplayTiming::new(144, crate::display::TimingSource::Dwm);
        assert_eq!(
            anim_step(CardKind::Calendar, true, idle, &t144),
            Duration::from_nanos(6_944_444)
        );
        assert_eq!(
            anim_step(CardKind::NetRate, true, idle, &t144),
            Duration::from_nanos(13_888_888)
        );
    }

    #[test]
    fn idle_cards_use_their_refresh_interval() {
        let refresh = Duration::from_millis(1000);
        let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
        assert_eq!(anim_step(CardKind::Todo, false, refresh, &t200), refresh);
        assert_eq!(anim_step(CardKind::Performance, false, refresh, &t200), refresh);
    }

    /// MC_DOCK_HZ 覆盖只影响 Dock；默认跟显示器走（200Hz → 5ms）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn dock_step_follows_display_unless_overridden() {
        let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
        // 测试进程里没设 MC_DOCK_HZ → 走显示帧
        if std::env::var("MC_DOCK_HZ").is_err() {
            assert_eq!(dock_step_of(&t200), Duration::from_micros(5_000));
            let t60 = DisplayTiming::new(60, crate::display::TimingSource::Fallback);
            assert_eq!(dock_step_of(&t60), Duration::from_nanos(16_666_666));
        }
    }

    /// 三态判据与已删除的旧 WebView 版浏览器同一条（`card.html::computeState`）：
    /// 没采到 → 空态；3.5s 没新值 → 异常；其余正常。
    #[test]
    fn data_health_matches_browser_thresholds() {
        assert_eq!(DataHealth::of(0, 1_000_000), DataHealth::Empty, "at=0 = 还没采到");
        assert_eq!(DataHealth::of(1_000, 1_000), DataHealth::Fresh);
        assert_eq!(DataHealth::of(1_000, 1_000 + 3_500), DataHealth::Fresh, "整 3500ms 还算新鲜");
        assert_eq!(DataHealth::of(1_000, 1_001 + 3_500), DataHealth::Stale);
        // 系统时钟回拨（at 在未来）：不能误报异常
        assert_eq!(DataHealth::of(2_000, 1_000), DataHealth::Fresh);
        // 文案就是浏览器那两句
        assert_eq!(DataHealth::Empty.text(), Some("等待数据…"));
        assert_eq!(DataHealth::Stale.text(), Some("数据异常"));
        assert_eq!(DataHealth::Fresh.text(), None);
    }

    /// 磁盘卡高度按盘数派生（浏览器/外壳同口径），且只在「数据新鲜 + 不是拖动中 + 真的变了」时动手。
    #[test]
    fn disk_card_height_follows_disk_count() {
        // 1 盘 60 / 2–3 盘 120 / 4–5 盘 180
        // 起点故意用「另一个档」，否则目标 == 当前高度时会按幂等规则返回 None
        for (n, cur, want) in [
            (1usize, 180.0f32, 60.0f32),
            (2, 60.0, 120.0),
            (3, 180.0, 120.0),
            (4, 120.0, 180.0),
            (5, 60.0, 180.0),
        ] {
            assert_eq!(
                disk_height_for(CardKind::Disks, cur, n, DataHealth::Fresh, false),
                Some(want),
                "{n} 块盘应给 {want}px"
            );
            assert_eq!(
                config::disk_height_px(n),
                want,
                "{n} 块盘的高度必须与 config::disk_height_px 同源"
            );
        }
        // 采样还没到（0 块盘只是「未知」）：保持默认档 180，别先缩成空态
        assert_eq!(config::disk_height_px(0), 180.0);
        assert_eq!(
            disk_height_for(CardKind::Disks, 180.0, 0, DataHealth::Fresh, false),
            None,
            "默认档本身就是 180，不该动"
        );
        // 已经是目标高度：不动（否则每秒 SetWindowPos 会让窗口抖）
        assert_eq!(
            disk_height_for(CardKind::Disks, 120.0, 3, DataHealth::Fresh, false),
            None
        );
        // 拖动中：不动（改尺寸会跟磁吸打架）
        assert_eq!(
            disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Fresh, true),
            None
        );
        // 采样没到 / 断了：保持当前高度
        assert_eq!(
            disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Empty, false),
            None
        );
        assert_eq!(
            disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Stale, false),
            None
        );
        // 其它卡尺寸由 config 定死，绝不跟着盘数变
        assert_eq!(
            disk_height_for(CardKind::Performance, 120.0, 5, DataHealth::Fresh, false),
            None
        );
    }

    /// 空态/异常态那行字的盒子沿用已删除的旧 WebView 版 `card.html` 的 `.empty`：
    /// 字号 0.78125rem、居中盒 = 各卡自己的 padding box（`.card-*` 原文）。
    #[test]
    fn status_tokens_match_browser_empty_box() {
        let cases = [
            // (卡, 宽, 高, 圆角, 字号, 左右内边距, 上下内边距)
            (CardKind::Performance, 240.0, 120.0, 10.0, 7.8125, 10.0, 4.375),
            (CardKind::Disks, 240.0, 60.0, 15.0, 11.71875, 11.25, 7.5),
            (CardKind::NetRate, 120.0, 120.0, 16.0, 12.5, 8.0, 0.0),
        ];
        for (kind, w, h, radius, fs, pad_lr, pad_tb) in cases {
            let t = status_tokens(kind, w, h);
            assert!((t.radius - radius).abs() < 1e-4, "{kind:?} 圆角 {:.4}", t.radius);
            assert!((t.fs - fs).abs() < 1e-4, "{kind:?} 字号 {:.4}", t.fs);
            assert!((t.pad_lr - pad_lr).abs() < 1e-4, "{kind:?} 左右 {:.4}", t.pad_lr);
            assert!((t.pad_tb - pad_tb).abs() < 1e-4, "{kind:?} 上下 {:.4}", t.pad_tb);
            // body { line-height:1.55 }
            assert!((t.line_h - fs * 1.55).abs() < 1e-4);
            // 圆角必须与正常态那张卡自己的一致，否则空态会露出硬边
            assert!((t.radius - radius_of(kind, w, h)).abs() < 1e-4);
        }
    }
}

/// 真窗口回归：纯函数测不出的两件事在这里验 ——
/// ① 磁盘卡换高度真的改了窗口物理尺寸、并换了一份能画的 Gfx；
/// ② 空态/异常态那张「整卡一行灰字」真的画出来了（灰度/居中都能查）。
///
/// 没有桌面 / D3D 时整条跳过（`eprintln!` 说明原因），不让 CI/无头环境红。
#[cfg(test)]
mod gfx_tests {
    use super::*;
    use std::sync::Once;

    static REG: Once = Once::new();

    fn hidden_window() -> Option<HWND> {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        let hinst = unsafe { GetModuleHandleW(None).ok()? };
        let cls = w!("MiniCardLiveTest");
        REG.call_once(|| unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: cls,
                hbrBackground: HBRUSH::default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        // 摆在所有显示器外面，别打扰正在用的桌面
        unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                cls,
                w!("mc-live-test"),
                WS_POPUP,
                -4000,
                -4000,
                240,
                180,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .ok()
        }
    }

    fn test_win(hwnd: HWND, kind: CardKind, w: f32, h: f32) -> Option<CardWin> {
        let dpi = {
            let d = unsafe { GetDpiForWindow(hwnd) };
            if d == 0 {
                96
            } else {
                d
            }
        } as f32;
        let w_px = (w * dpi / 96.0).round() as u32;
        let h_px = (h * dpi / 96.0).round() as u32;
        let mut gfx = Gfx::new_scaled(hwnd, w_px, h_px, dpi, radius_of(kind, w, h), ss_factor()).ok()?;
        gfx.text_dx = 0.0;
        let state = match kind {
            CardKind::Weather => State::Weather { seen_at: i64::MIN },
            _ => State::Disks { warn90: true },
        };
        Some(CardWin {
            hwnd,
            gfx: Some(gfx),
            kind,
            w,
            h,
            state,
            panel: false,
            panel_anim: None,
            panel_sigma: 0.0,
            panel_bd_last: (1.0, 1.0),
            panel_anchor: (0.0, 0.0),
            panel_bd_anchor: (0.0, 0.0),
            next_draw: Instant::now(),
            refresh: Duration::from_millis(5000),
            timing: DisplayTiming::new(60, crate::display::TimingSource::Fallback),
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            fps: None,
            id: String::new(),
            cfg_idx: 0,
            dpi,
            cover_at: Instant::now(),
            covered: false,
            draw_err: None,
        })
    }

    fn test_engine() -> Option<TextEngine> {
        // 产品文字走系统字体集（微软雅黑），图形用例与线上口径保持一致。
        TextEngine::from_system("Microsoft YaHei").ok()
    }

    /// 一进程多窗（每窗一个 `Gfx`）：文字位图缓存不能跨窗口复用。
    ///
    /// 2026-12-11 十张卡全接 v4 后 live 第一次暴露：`dw.rs` 的上屏位图缓存键只有
    /// (字形, 颜色)，位图却绑在某个窗口的 D2D 上下文上；下一个窗口复用它，
    /// `EndDraw` 报 `D2DERR_WRONG_FACTORY`（0x88990012），整个绘制进程退出。
    #[test]
    fn 两个窗口交替画字不复用别的窗口的字形位图() {
        let Some(h1) = hidden_window() else {
            eprintln!("跳过：建不了窗口");
            return;
        };
        let Some(h2) = hidden_window() else {
            eprintln!("跳过：建不了第二个窗口");
            unsafe {
                let _ = DestroyWindow(h1);
            }
            return;
        };
        let mk = |hwnd: HWND| Gfx::new_scaled(hwnd, 240, 120, 96.0, 16.0, 1).ok();
        let (Some(g1), Some(g2)) = (mk(h1), mk(h2)) else {
            eprintln!("跳过：D3D/D2D 不可用");
            unsafe {
                let _ = DestroyWindow(h1);
                let _ = DestroyWindow(h2);
            }
            return;
        };
        let te = TextEngine::from_system("Microsoft YaHei").expect("系统雅黑");
        let spec = minicard_draw::layout::TextSpec {
            s: "12:34".into(),
            size: 32.0,
            line_h: 38.0,
            weight: 400,
            wrap: false,
            align: 0,
            tabular: true,
            spacing_em: 0.0,
        };
        let fg = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        // 交替画两轮：第二轮若命中「另一个窗口」的位图缓存，就是这次 live 退出的那个 bug。
        for round in 0..2 {
            for (i, g) in [&g1, &g2].iter().enumerate() {
                g.begin().expect("begin");
                minicard_draw::text::draw_text(
                    g,
                    &spec,
                    8.0,
                    8.0,
                    200.0,
                    40.0,
                    minicard_draw::text::Mode::Clip,
                    fg,
                    &te,
                )
                .unwrap_or_else(|e| panic!("第 {round} 轮窗口 {i} 画字失败: {e:?}"));
                g.end().unwrap_or_else(|e| {
                    panic!("第 {round} 轮窗口 {i} EndDraw 失败（跨窗复用字形位图？）: {e:?}")
                });
            }
        }
        unsafe {
            let _ = DestroyWindow(h1);
            let _ = DestroyWindow(h2);
        }
    }

    /// 磁盘卡：1 / 3 / 5 盘 → 窗口 60 / 120 / 180（逻辑点），且每次都重造了 Gfx。
    #[test]
    fn 磁盘卡换高度真的改窗口尺寸并重建绘图() {
        let Some(hwnd) = hidden_window() else {
            eprintln!("跳过：建不了窗口");
            return;
        };
        let Some(mut win) = test_win(hwnd, CardKind::Disks, 240.0, 180.0) else {
            eprintln!("跳过：D3D/WUC 不可用");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        for (n, want) in [(1usize, 60.0f32), (3, 120.0), (5, 180.0)] {
            let target = disk_height_for(win.kind, win.h, n, DataHealth::Fresh, false)
                .unwrap_or_else(|| panic!("{n} 盘应该换高度"));
            assert_eq!(target, want, "{n} 盘的目标高度");
            set_card_height(&mut win, target).expect("换高度");
            let mut r = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut r) }.expect("GetWindowRect");
            let got = (r.bottom - r.top) as f32 * 96.0 / win.dpi;
            eprintln!(
                "{n} 盘 → 窗口 {}×{} 物理 px = {got:.1} 逻辑点（目标 {want:.0}）",
                r.right - r.left,
                r.bottom - r.top
            );
            assert!(
                (got - want).abs() <= 1.0,
                "{n} 盘：窗口 {got} 逻辑点，应为 {want}"
            );
            assert!((win.h - want).abs() < 0.5, "win.h 应同步成 {want}");
            assert!(win.gfx.is_some(), "换完高度必须还有一份能画的 Gfx");
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    /// 空态 / 异常态：整卡一行字，且**居中**（取字墨迹包围盒的中心）。
    /// dump 出来的 BGRA 留在 `MC_EVIDIR`（默认临时目录），便于人眼复核。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 空态与异常态各画出一行居中的字() {
        let Some(hwnd) = hidden_window() else {
            eprintln!("跳过：建不了窗口");
            return;
        };
        let Some(mut win) = test_win(hwnd, CardKind::Disks, 240.0, 60.0) else {
            eprintln!("跳过：D3D/WUC 不可用");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        let Some(te) = test_engine() else {
            eprintln!("跳过：没有字体");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        let pal = Palette::new(30.0, false);
        let dir = std::env::var("MC_EVIDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let tk = status_tokens(win.kind, win.w, win.h);
        for (txt, name) in [("等待数据…", "empty"), ("数据异常", "error")] {
            let path = dir.join(format!("live-status-{name}.bgra"));
            win.gfx.as_mut().unwrap().dump = Some(path.clone());
            paint_status(
                win.gfx.as_ref().unwrap(),
                &te,
                &pal,
                &tk,
                win.w,
                win.h,
                txt,
                None,
            )
            .expect("画空态");
            win.gfx.as_mut().unwrap().dump = None;

            let pix = std::fs::read(&path).expect("dump 文件");
            let dims = std::fs::read_to_string(path.with_extension("txt")).expect("dump 尺寸");
            let (w, h) = {
                // .txt = `宽x高 时刻ms`（动效取证要时刻），这里只取尺寸
                let head = dims.split_whitespace().next().unwrap_or("");
                let mut it = head.split('x').filter_map(|v| v.parse::<usize>().ok());
                (it.next().expect("w"), it.next().expect("h"))
            };
            assert_eq!(pix.len(), w * h * 4, "{name}: 读回的像素数与尺寸不符");

            // ① 卡片铺满（白纱 alpha 很低但不是 0）：四个角之外都该有像素
            let a = |x: usize, y: usize| pix[(y * w + x) * 4 + 3];
            assert!(a(w / 2, h / 2) > 0 || a(w / 2, 4) > 0, "{name}: 卡片没画出来");

            // ② 中间那一带必须有「字」（muted 是不透明的，白纱只有 ~9% alpha）
            let mut ink = 0usize;
            let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0usize, usize::MAX, 0usize);
            for yy in (h / 4)..(h * 3 / 4) {
                for xx in 0..w {
                    if a(xx, yy) > 150 {
                        ink += 1;
                        x0 = x0.min(xx);
                        x1 = x1.max(xx);
                        y0 = y0.min(yy);
                        y1 = y1.max(yy);
                    }
                }
            }
            assert!(ink > 40, "{name}: 中间带只有 {ink} 个字墨迹像素");
            let cx = (x0 + x1) as f32 / 2.0;
            let cy = (y0 + y1) as f32 / 2.0;
            assert!(
                (cx - w as f32 / 2.0).abs() <= 4.0,
                "{name}: 字没水平居中（墨迹中心 {cx:.1}，卡片中心 {:.1}）",
                w as f32 / 2.0
            );
            assert!(
                (cy - h as f32 / 2.0).abs() <= 4.0,
                "{name}: 字没垂直居中（墨迹中心 {cy:.1}，卡片中心 {:.1}）",
                h as f32 / 2.0
            );
            eprintln!("{name}: {w}×{h}, 墨迹 {ink}px 中心 ({cx:.1},{cy:.1}) → {}", path.display());
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    /// 天气刷新线程只写共享值，重绘得靠这条链路：draw_one 记下画的是哪一版 `at`，
    /// 主循环发现 `at` 变了就把 `next_draw` 提到当下（不然最多等 60s 的 refresh 节拍）。
    #[test]
    fn 天气换版后记下新的_at() {
        let Some(hwnd) = hidden_window() else {
            eprintln!("跳过：建不了窗口");
            return;
        };
        let Some(mut win) = test_win(hwnd, CardKind::Weather, 240.0, 180.0) else {
            eprintln!("跳过：D3D/WUC 不可用");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        let Some(te) = test_engine() else {
            eprintln!("跳过：没有字体");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        win.state = State::Weather { seen_at: 100 };
        let wsnap = wx::WeatherSnap {
            at: 200,
            city: "北京".into(),
            temp: 21.0,
            code: 0,
            humidity: 40,
            air: "优".into(),
            aqi: 42.0,
            ..Default::default()
        };
        let ws: wx::SharedWeather = Arc::new(std::sync::RwLock::new(Some(wsnap)));
        let snap = data::spawn_sampler();
        let pal = Palette::new(30.0, false);
        draw_one(
            &mut win,
            &snap,
            &ws,
            &te,
            &pal,
            DataHealth::Fresh,
            Instant::now(),
            (2026, 11, 4, 10, 30),
            "2026年11月4日 周三",
            "",
        )
        .expect("画天气卡");
        match win.state {
            State::Weather { seen_at } => assert_eq!(seen_at, 200, "应记下画上去的那一版 at"),
            _ => panic!("状态变了"),
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    /// D5：只有「总开关开 + 至少一张启用中的通知卡」才允许轮询通知。
    #[test]
    fn notify_wanted_requires_switch_and_enabled_card() {
        let mut cfg = Config::default();
        cfg.cards.clear();
        cfg.settings.notify_card = true;
        assert!(!notify_wanted(&cfg), "没有通知卡时不应轮询");

        let mut card = config::CardInstance::default();
        card.kind = CardKind::Notify;
        card.enabled = true;
        cfg.cards.push(card);
        assert!(notify_wanted(&cfg));

        cfg.cards[0].enabled = false;
        assert!(!notify_wanted(&cfg), "卡片在桌面关掉时不应轮询");
        cfg.cards[0].enabled = true;
        cfg.settings.notify_card = false;
        assert!(!notify_wanted(&cfg), "总开关关掉时不应轮询");
    }

    // ── Dock 通知交互动效（纯函数；规格来自当时未入库的本地动效记录） ──

    /// 测试用：`from → to` 这一段（透明度从 `alpha_from` 起）在归一化 u 处的 (缩放, 透明度)
    fn seg(from: f32, to: f32, alpha_from: f32, u: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        (
            panel_scale(from + (to - from) * panel_spring_ease(u)),
            panel_alpha_seg(alpha_from, to >= from, u),
        )
    }

    /// 面板弹入：起点 0.80 + **一层看得见的淡影**（不是全透明），终点正好 1/1
    /// （静止态与旧路径逐位一致）。
    #[test]
    fn 面板弹入起止点与静止态一致() {
        let (s0, a0) = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.0);
        assert!((s0 - PANEL_POP_FROM).abs() < 1e-5, "{s0}");
        assert!(
            (a0 - PANEL_OPEN_ALPHA0).abs() < 1e-6 && a0 > 0.10,
            "起点就该看得见：{a0}"
        );
        let (s1, a1) = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 1.0);
        assert!((s1 - 1.0).abs() < 1e-6 && (a1 - 1.0).abs() < 1e-6, "终态必须是 1/1");
        // 单调：越到后面越大、越不透明（不回头、不闪）
        let mut last = (0.0, 0.0);
        for i in 0..=200 {
            let v = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, i as f32 / 200.0);
            assert!(v.0 >= last.0 - 1e-6 && v.1 >= last.1 - 1e-6, "{v:?} < {last:?}");
            last = v;
        }
    }

    /// 锁步锚点钉在按钮中线上（用户 2026-12-16）：面板中线对齐钮中线时锚点是底边正中
    /// (w/2, h)；被工作区夹偏时投影跟着偏、全程夹进 [6, w−6]。锚点恒在窗内时视觉层
    /// 缩放任何一帧都不出窗——左缘 = ax(1-k) ≥ 0、右缘 = ax(1-k)+w·k ≤ w、底缘 = h 恒贴窗底。
    /// 两层同锚点同缩放由 `WucRoot::set_pop_transform` 结构保证（同一组 Visual 属性
    /// 写两层 sprite），这里只钉投影与不出窗本身别被顺手改走样。
    #[test]
    fn 面板锁步锚点在按钮中线且不越窗界() {
        let (w, h) = (360.0f32, 460.0f32);
        // 未被夹：面板左缘 = 钮中线 − w/2 → 锚点底边正中
        let (ax, ay) = panel_pop_anchor(1000.0, 1000.0 - w / 2.0, w, h);
        assert_eq!((ax, ay), (w / 2.0, h));
        // 被工作区夹偏：钮中线跑到面板外侧 → 投影夹到 [6, w−6]，锚还在钮那侧
        assert_eq!(panel_pop_anchor(500.0, 900.0, w, h).0, 6.0);
        assert_eq!(panel_pop_anchor(2000.0, 900.0, w, h).0, w - 6.0);
        for (bd_x, px) in [(1000.0, 820.0), (1000.0, 1000.0 - w / 2.0), (1000.0, 990.0)] {
            let (ax, ay) = panel_pop_anchor(bd_x, px, w, h);
            for i in 0..=100 {
                let k = PANEL_POP_FROM + (1.0 - PANEL_POP_FROM) * i as f32 / 100.0;
                let left = ax * (1.0 - k);
                let top = ay * (1.0 - k);
                let right = left + w * k;
                let bottom = top + h * k;
                assert!(left >= 0.0 && top >= 0.0 && right <= w && bottom <= h, "k={k} 越窗");
                assert!((bottom - h).abs() < 1e-3, "底缘恒贴窗底 k={k}");
            }
        }
    }

    /// 通知页对齐的是「此刻画面上的铃铛中线」：指针压在 Dock 上时条展开，右端槽会整体
    /// 右移（本机 24px）。只按静止态几何摆面板就会偏在按钮左侧；展开态也必须正中对齐。
    #[test]
    fn 通知面板中线跟随悬停展开后的铃铛且夹在工作区() {
        use minicard_cards::dock::Tokens;
        use minicard_core::config::{Dock, DockItem};
        use minicard_core::sysstatus::PowerState;

        let mut d = Dock::default();
        d.size = 48;
        d.mag = 50;
        d.cx = 960.0;
        d.y = 975.0;
        d.notify = true;
        d.sys_audio = true;
        d.sys_network = true;
        d.sys_battery = true;
        d.items = (0..17)
            .map(|i| DockItem {
                name: format!("app{i}"),
                ..Default::default()
            })
            .collect();
        let mut cfg = Config::default();
        cfg.dock = d.clone();
        let power = PowerState {
            has_battery: Some(true),
            ..Default::default()
        };
        let tk = Tokens::dock_with_power(&d, &power);
        let rest = tk.geo(&d, None, 0.0);
        // 指针在右端状态格/铃铛上：live 抑制图标放大（px=None），但条宽仍按 ease 展开到最大。
        let hot = tk.geo(&d, None, 1.0);
        let screen_bell = |inside: f32| 960.0 - tk.w / 2.0 + inside;
        let bell_rest = screen_bell(rest.bell_cx);
        let bell_hot = screen_bell(hot.bell_cx);
        assert!(
            bell_hot - bell_rest > 1.0,
            "悬停展开应把铃铛向右推：rest={bell_rest} hot={bell_hot}"
        );
        let w = NOTIFY_PANEL_W;
        let h = NOTIFY_PANEL_H;
        let work = (0, 0, 1920, 1040);
        // 统一锚点几何（与 live 跟随同一条函数）：96 DPI 下 Dock 原点 = round(cx − w/2), round(y+MARGIN−top)
        let origin = (
            (960.0 - tk.w / 2.0).round() as i32,
            ((975.0 + minicard_core::config::Dock::MARGIN) - tk.top).round() as i32,
        );
        let rect_rest = dock_overlay::overlay_rect(OverlayAnchor::Notify, origin, 96.0, &rest, work, w, h)
            .expect("悬停静止态应可投放通知面板");
        let rect_hot = dock_overlay::overlay_rect(OverlayAnchor::Notify, origin, 96.0, &hot, work, w, h)
            .expect("悬停展开态应可投放通知面板");
        assert!(
            rect_hot.x > rect_rest.x,
            "悬停展开把铃铛右推 → 面板也应右移：rest {} hot {}",
            rect_rest.x,
            rect_hot.x
        );
        for (geo, rect) in [(&rest, &rect_rest), (&hot, &rect_hot)] {
            let bell_px = origin.0 as f32 + geo.bell_cx;
            let got_cx = rect.x as f32 + rect.w as f32 / 2.0;
            assert!((got_cx - bell_px).abs() <= 0.5 + 1e-4, "面板中线 {got_cx} 应等于铃铛中线 {bell_px}");
            let bar_top_px = (origin.1 as f32 + geo.bar.top).round() as i32;
            assert_eq!(rect.y + rect.h, bar_top_px - minicard_cards::dock::PANEL_GAP as i32);
            assert_eq!(rect.anchor.1, h);
        }
        // 靠屏幕右缘：整窗夹回工作区，但弹入缩放锚点仍投影回真实铃铛中线（夹在窗内不越界）
        let edge_px = 1900.0f32;
        let bar_top_px = origin.1 as f32 + rest.bar.top;
        let r = dock_overlay::rect_at(edge_px, bar_top_px, 96.0, w, h, work);
        assert_eq!(r.x, 1920 - w as i32);
        assert!((r.x as f32 + r.anchor.0 - edge_px).abs() < 0.01);
        assert!(r.anchor.0 >= 6.0 && r.anchor.0 <= w - 6.0 && r.anchor.1 == h);
        // 贴左缘：夹到工作区左缘、锚点仍在 [6, w−6]
        let r_left = dock_overlay::rect_at(10.0, bar_top_px, 96.0, w, h, work);
        assert_eq!(r_left.x, 0);
        assert!(r_left.anchor.0 >= 6.0 && r_left.anchor.0 <= w - 6.0);
        // 走配置静止兜底（建窗/尚无绘制帧）也得到同一口径的铃铛槽矩形
        let ((ox, oy), dpi0, tk0, geo0) = dock_overlay::resting_frame(&cfg.dock, &power, 96.0);
        let r0 = dock_overlay::overlay_rect(OverlayAnchor::Notify, (ox, oy), dpi0, &geo0, work, w, h)
            .expect("静止兜底可投放");
        assert_eq!((r0.x, r0.y, r0.w, r0.h), (rect_rest.x, rect_rest.y, rect_rest.w, rect_rest.h));
        assert_eq!(tk0.w, tk.w);
    }

    /// 弹层层级映射纯函数 —— 智能避让收口后，旧 dock.z 三档一律恒置顶。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 四个弹层层级忽略旧dock_z恒置顶() {
        use minicard_core::config::ZOrder;
        for legacy in [ZOrder::Top, ZOrder::Desktop, ZOrder::Normal] {
            assert_eq!(overlay_z_of(legacy), OverlayZ::Topmost, "{legacy:?}");
        }
    }

    /// 缓动形状（用户选回来的一版）：两端零速度（不硬拐）、单调、偏「快出后稳」。
    #[test]
    fn 面板缓动两端零速度且单调() {
        let e = panel_spring_ease;
        assert!(e(0.0).abs() < 1e-6 && (e(1.0) - 1.0).abs() < 1e-6, "起止点必须是 0/1");
        let mut last = 0.0f32;
        for i in 0..=1000 {
            let v = e(i as f32 / 1000.0);
            assert!(v >= last - 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&v), "进度回头：{v} < {last}");
            last = v;
        }
        // 起步不硬拉：前 5% 时间只走掉不到 10%（easeOutCubic 在这里是 14%，且一上手就满速）
        assert!(e(0.05) < 0.10, "起步太硬：{}", e(0.05));
        // 落点不硬停：最后 5% 时间几乎不再移动
        assert!(1.0 - e(0.95) < 0.02, "收尾太硬：{}", 1.0 - e(0.95));
        // 中段：比线性早（这一版的手感就是「中段一口气长出来」），但不至于一瞬间全出来
        let mid = e(0.5);
        assert!((0.60..0.92).contains(&mid), "中点应在 0.60~0.92：{mid}");
    }

    /// 打开 440ms / 收起 260ms：到点必须恰好到终态，且打开比收起慢（进慢出快）。
    #[test]
    fn 面板开合按时到点且能半途反转() {
        let t0 = Instant::now();
        let open = PanelAnim { t0, from: 0.0, to: 1.0, secs: panel_secs(0.0, 1.0), alpha_from: PANEL_OPEN_ALPHA0, anchored: true };
        assert!((open.secs - PANEL_OPEN_S).abs() < 1e-6, "整段打开就是标称时长");
        assert!(panel_anim_progress(&open, t0) < 1e-5);
        let half = panel_anim_progress(&open, t0 + Duration::from_secs_f32(PANEL_OPEN_S * 0.5));
        assert!(half > 0.5, "中点应过半（比线性早看到东西），实测 {half}");
        assert!(
            (panel_anim_progress(&open, t0 + Duration::from_secs_f32(PANEL_OPEN_S)) - 1.0).abs()
                < 1e-5
        );
        let close = PanelAnim { t0, from: 1.0, to: 0.0, secs: panel_secs(1.0, 0.0), alpha_from: 1.0, anchored: true };
        assert!((close.secs - PANEL_CLOSE_S).abs() < 1e-6);
        let ch = panel_anim_progress(&close, t0 + Duration::from_secs_f32(PANEL_CLOSE_S * 0.5));
        assert!((0.05..0.5).contains(&ch), "收起中点应已缩回一半以上，实测 {ch}");
        assert!(
            panel_anim_progress(&close, t0 + Duration::from_secs_f32(PANEL_CLOSE_S)).abs() < 1e-5
        );
        assert!(PANEL_CLOSE_S < PANEL_OPEN_S, "收比开快");
        // 时长兜底：440/260 是用户对比过三版后选回来的值（620「有点慢」/ 500 试过），
        // 别在后续改动里又悄悄变成 600+ 那种拖沓，也别回到 280ms 的一闪而过。
        assert!(
            (0.40..=0.48).contains(&PANEL_OPEN_S),
            "打开时长偏离用户拍板值：{PANEL_OPEN_S}"
        );
        assert!(
            (0.22..=0.30).contains(&PANEL_CLOSE_S),
            "收起时长偏离拍板值：{PANEL_CLOSE_S}"
        );
        // 半途反转（收起没跑完又点开）：从当前值接着长大，不回跳到 0
        let mid = 0.4;
        let back = PanelAnim { t0, from: mid, to: 1.0, secs: panel_secs(mid, 1.0), alpha_from: 0.4, anchored: true };
        assert!((panel_anim_progress(&back, t0) - mid).abs() < 1e-5);
    }

    /// 时长按「还要走多远」缩短：反复点铃铛时只差一点点不会拖满整段（但最短收在 35%）。
    #[test]
    fn 面板反转时时长按距离缩短() {
        assert!((panel_secs(0.0, 1.0) - PANEL_OPEN_S).abs() < 1e-6);
        assert!((panel_secs(1.0, 0.0) - PANEL_CLOSE_S).abs() < 1e-6);
        // 中途反转：0.5 → 1 只走一半距离 → 一半时长
        assert!((panel_secs(0.5, 1.0) - PANEL_OPEN_S * 0.5).abs() < 1e-6);
        // 已经 95% 了：不再拖满，收在 35% 的下限
        assert!((panel_secs(0.95, 1.0) - PANEL_OPEN_S * PANEL_MIN_SPAN).abs() < 1e-6);
        assert!(panel_secs(0.5, 0.0) < panel_secs(1.0, 0.0), "收一半该比收整段快");
    }

    /// 淡入比缩放早收尾：点下去先显形（不能「半天不出来」），大小再慢慢稳住。
    #[test]
    fn 面板淡入早于缩放收尾() {
        let a_half = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.5);
        assert!(a_half.1 > 0.999, "中点就该全不透明，实测 {}", a_half.1);
        assert!(a_half.0 < 0.999, "缩放此时还没到位，实测 {}", a_half.0);
        // 段内 30%（440ms 时约 132ms，与旧版 124ms 同档）就全不透明：后半程只剩「长大」
        assert!(seg(0.0, 1.0, PANEL_OPEN_ALPHA0, PANEL_FADE_U).1 > 0.999);
        assert!(seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.15).1 > 0.55, "15% 时就该看清了");
        // 收起方向：整段匀速淡出（260ms 里掉干净，不在最后一帧「啪」地消失）
        assert!((seg(1.0, 0.0, 1.0, 0.5).1 - 0.5).abs() < 0.01, "收起中点该淡到一半");
        assert!(seg(1.0, 0.0, 1.0, 0.9).1 < 0.15, "收起尾段要落干净");
        assert!(seg(1.0, 0.0, 1.0, 1.0).1.abs() < 1e-6);
    }

    /// 点下去第一帧就得看得见（用户：「点击后出现的时间可以早一点」）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 面板首帧就有淡影并逐帧加深() {
        // 首帧：透明度从 PANEL_OPEN_ALPHA0 起跳（预跑一帧 → 约 0.23），不是从 0 慢慢淡进来
        let (_, a_first) = panel_pop_seq(0);
        assert!(
            a_first >= 0.20,
            "首帧只有 {a_first} 的可见度，用户会看成「没出来」"
        );
        // 之后单调加深（到 1 就停），段内 30% 收满
        let mut last = -1.0f32;
        for frame in 0..10u32 {
            let (_, a) = panel_pop_seq(frame);
            assert!(a >= last - 1e-6, "第 {frame} 帧倒退：{a} < {last}");
            if a < 1.0 {
                assert!(a > last, "第 {frame} 帧没在涨：{a} <= {last}");
            }
            last = a;
        }
        assert!(panel_pop_seq(1).1 > panel_pop_seq(0).1, "前两帧就该在变深");
        let full = (PANEL_FADE_U * PANEL_OPEN_S * 60.0).ceil() as u32;
        assert!(
            panel_pop_seq(full).1 > 0.99,
            "第 {full} 帧（段内 {}%）就该满不透明：{}",
            PANEL_FADE_U * 100.0,
            panel_pop_seq(full).1
        );
        // 缩放第 1→2 帧只挪 1% 出头（这一版曲线中段本来就快，但首帧不能一下跳到位）
        let (s0, _) = panel_pop_seq(0);
        let (s1, _) = panel_pop_seq(1);
        assert!((s1 - s0).abs() < 0.02, "首帧缩放跳变 {s0} -> {s1}");
    }

    /// 半途改方向时**缩放与透明度都接着上一帧**（不跳回 0.80/全透明，否则反复点击会闪一下）。
    #[test]
    fn 面板反转时缩放与透明度连续() {
        // 收起跑到一半（p=0.42、透明度 0.7）时又点开：新一段必须从 (0.42, 0.7) 起步
        let p = 0.42f32;
        let a_now = 0.7f32;
        let (s_open, a_open) = seg(p, 1.0, a_now, 0.0);
        let (s_close, a_close) = seg(p, 0.0, a_now, 0.0);
        assert!((s_open - s_close).abs() < 1e-6, "改方向缩放不许跳变");
        assert!((a_open - a_close).abs() < 1e-6, "改方向透明度不许跳变");
        assert!((a_open - a_now).abs() < 1e-6, "透明度必须从上一帧的值接上");
        assert!((s_open - panel_scale(p)).abs() < 1e-6, "{s_open}");
        // 接着往上走，不会先掉回 0 再淡入
        let (_, a_later) = seg(p, 1.0, a_now, 0.2);
        assert!(a_later > a_now, "接上之后应继续变不透明：{a_later} <= {a_now}");
    }

    /// 起雾曲线：进度 0 → 0（几乎不糊）、1 → 1（配置值），单调，且「一长出来就带薄雾」。
    #[test]
    fn 面板起雾跟着时间均匀走() {
        // 起点就压在「开始有雾」的门槛上（再低会被降采样噪声吃掉、白白浪费前 70ms），
        // 终点正好是配置的目标模糊 —— 中间线性，整段 440ms 均匀起雾。
        assert!((panel_fog_k(0.0) - 0.25).abs() < 1e-6, "起点该在起雾门槛上");
        assert!((panel_fog_k(1.0) - 1.0).abs() < 1e-6, "终点该是配置值");
        let mut last = -1.0f32;
        for i in 0..=100 {
            let v = panel_fog_k(i as f32 / 100.0);
            assert!(v >= last - 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&v), "回头：{v} < {last}");
            last = v;
        }
        // 线性：等间隔抽样时每一步的增量相等（观感「整段均匀起雾」，不是前两帧糊满）
        let d = |a: f32, b: f32| panel_fog_k(b) - panel_fog_k(a);
        let step = d(0.0, 0.1);
        for i in 0..9 {
            let (a, b) = (i as f32 / 10.0, (i + 1) as f32 / 10.0);
            assert!((d(a, b) - step).abs() < 1e-5, "{a}→{b} 的雾量不均匀：{} vs {step}", d(a, b));
        }
        // 头 1/4 时间还远没糊满：前 100ms 只走掉三成
        assert!(
            (panel_fog_k(0.25) - 0.4375).abs() < 1e-6,
            "四分之一处的雾量不对：{}",
            panel_fog_k(0.25)
        );
    }

    /// 探针序列（60fps）与 live 共用同一套数学：首帧已有淡影、440ms 后到 1。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    #[test]
    fn 面板探针序列与动画同源() {
        // 首帧不是 (0.80, 0)：live 第一拍也预跑了一帧、且从 PANEL_OPEN_ALPHA0 起
        let (s0, a0) = panel_pop_seq(0);
        assert!(
            s0 >= PANEL_POP_FROM - 1e-6 && s0 <= PANEL_POP_FROM + 0.01,
            "首帧缩放应停在 0.80 附近（预跑一帧）: {s0}"
        );
        assert!(a0 > 0.20, "探针首帧也该看得见：{a0}");
        let end = (PANEL_OPEN_S * 60.0).ceil() as u32;
        let (s, a) = panel_pop_seq(end);
        assert!((s - 1.0).abs() < 1e-4 && (a - 1.0).abs() < 1e-4, "第 {end} 帧应到终态");
    }
    /// 弹出动画不许被「遮挡闸门 / 给 Dock 让帧」跳过（2026-11-27 回归：点铃铛时指针
    /// 正压在 Dock 上，`dock_busy` 恒真，这两条闸门会把整段弹出动画让掉）。
    #[test]
    fn 面板动效不被遮挡闸门与让帧跳过() {
        assert!(panel_pop_bypass(true, true), "面板动效期必须每拍都画");
        assert!(!panel_pop_bypass(true, false), "静止的面板照常走遮挡闸门");
        assert!(!panel_pop_bypass(false, true), "桌面卡没有这层豁免");
        assert!(!panel_pop_bypass(false, false));
    }

    /// 修订六补丁回归：弹入终态必须精确回到恒等变换，不能被中间帧的 0.002 容差吞掉。
    /// 旧实现里最后一帧落在 (0.998, 1.0) 附近时 `sync_panel_pop(1.0, 1.0)` 直接 return，
    /// 面板永久停在残余 Scale 下被合成器双线性重采样（1× 黑字发虚）。
    #[test]
    fn 面板弹入终态精确归一转恒等变换() {
        // 终态：就算上次只差 0.0018（在旧容差内）也必须再写一次，且写成精确 1.0。
        for residual in [0.9975f32, 0.9982, 0.9990, 0.9998, 0.99999] {
            assert!(
                panel_pop_should_apply((residual, 1.0), (1.0, 1.0)),
                "残余 Scale={residual} 时终态被吞"
            );
        }
        // 已精确归一则不再重复打合成器。
        assert!(!panel_pop_should_apply((1.0, 1.0), (1.0, 1.0)));
        assert!(!panel_pop_should_apply((1.0, 1.0), (0.9999995, 1.0)));
        // 贴近 1 的动画帧按终态归一。
        assert_eq!(panel_pop_target(0.9999995, 1.0), (1.0, 1.0));
        assert_eq!(panel_pop_target(1.0, 0.9999995), (1.0, 1.0));
        // 中间帧容差仍生效：小于 0.002 的抖动不写，超过才写。
        assert!(!panel_pop_should_apply((0.900, 1.0), (0.9015, 1.0)));
        assert!(panel_pop_should_apply((0.900, 1.0), (0.9025, 1.0)));
        assert!(!panel_pop_should_apply((0.900, 1.0), (0.900, 0.9985)));
        assert!(panel_pop_should_apply((0.900, 1.0), (0.900, 0.9975)));

        // 200Hz 实测机 + 60/120/144/240：从隐藏起点起逐帧按生产同一套 apply 策略模拟，
        // 到点后帧循环传精确 (1.0, 1.0) 的那一拍必须写入，写入值必须是精确恒等。
        for hz in [60u32, 120, 144, 200, 240] {
            let t0 = Instant::now();
            let anim = PanelAnim {
                t0,
                from: 0.0,
                to: 1.0,
                secs: panel_secs(0.0, 1.0),
                alpha_from: PANEL_OPEN_ALPHA0,
                anchored: true,
            };
            // panel_show 隐藏起点：先锁步到 (0.80, 0.18)。
            let first = panel_pop_target(panel_scale(0.0), PANEL_OPEN_ALPHA0);
            assert!(panel_pop_should_apply((1.0, 1.0), first));
            let mut last = first;
            let dt = Duration::from_secs_f64(1.0 / hz as f64);
            let mut t = t0;
            loop {
                t += dt;
                if t.duration_since(t0) >= Duration::from_secs_f32(PANEL_OPEN_S) {
                    break;
                }
                let target = panel_pop_target(panel_pop_at(&anim, t).0, panel_pop_at(&anim, t).1);
                if panel_pop_should_apply(last, target) {
                    last = target;
                }
            }
            let done = panel_pop_target(1.0, 1.0);
            assert_eq!(done, (1.0, 1.0));
            assert!(
                panel_pop_should_apply(last, done),
                "{hz}Hz：终态被容差吞掉（残余 Scale={} / alpha={}）",
                last.0,
                last.1
            );
            // 写完终态后下一拍不再重复。
            assert!(!panel_pop_should_apply(done, done));
        }
    }

    /// 音频面板回归：它与通知面板共用 `PanelAnim` / `panel_pop_*`，但到点只看进度
    /// `p≥0.999`，且到点那一拍以后 `anim_step` 不再被调用。200Hz 到点时 p≈0.99925、
    /// scale≈0.99985，既不在 `panel_pop_target` 的 1e-6 吸附范围，又可能被 0.002
    /// 中间帧容差跳过；所以到点**必须**像生产代码那样无条件再写一次精确 (1,1)，
    /// 否则合成器永久停在残余缩放下对文字做双线性重采样（实报「有些字体像被加了模糊」）。
    #[test]
    fn 音频面板到点必须无条件精确复位变换() {
        for hz in [60u32, 120, 144, 180, 200, 240] {
            let t0 = Instant::now();
            let anim = PanelAnim {
                t0,
                from: 0.0,
                to: 1.0,
                secs: panel_secs(0.0, 1.0),
                alpha_from: PANEL_OPEN_ALPHA0,
                anchored: true,
            };
            // panel_show 新建后先落到起点。
            let mut last = panel_pop_target(panel_scale(0.0), PANEL_OPEN_ALPHA0);
            let dt = Duration::from_secs_f64(1.0 / hz as f64);
            let mut t = t0;
            let done_frame;
            loop {
                t += dt;
                let p = panel_anim_progress(&anim, t);
                let (s, a) = panel_pop_at(&anim, t);
                let target = panel_pop_target(s, a);
                if panel_pop_should_apply(last, target) {
                    last = target;
                }
                if p >= 0.999 {
                    done_frame = (p, s, a);
                    break;
                }
            }
            let (p, s, a) = done_frame;
            assert!(p >= 0.999 && p <= 1.0 && s <= 1.0, "{hz}Hz 到点帧异常：p={p} s={s}");
            if p < 1.0 {
                // 提前到点（200Hz 实测机正是这一档）：scale 还差 1.5e-4，吸附接不住。
                assert_ne!(
                    panel_pop_target(s, a),
                    (1.0, 1.0),
                    "{hz}Hz 提前到点的 scale 不该被误当成精确恒等"
                );
                if hz == 200 {
                    // 实测机：上一拍写入的是 0.4s 的 0.998487，到点这一拍被容差跳过。
                    assert!((last.0 - 0.998487).abs() < 5e-6, "200Hz 残余 Scale={}", last.0);
                }
                assert_ne!(last, (1.0, 1.0), "{hz}Hz 不显式复位就会留下残余缩放");
            } else {
                // 帧边界正好跨过 440ms 的刷新率：到点前最后一拍已经写入精确恒等。
                assert_eq!(last, (1.0, 1.0), "{hz}Hz p=1 时不该还有残余");
            }
            // 修复后的到点动作：无条件写精确 (1,1)。
            let done = panel_pop_target(1.0, 1.0);
            assert_eq!(done, (1.0, 1.0));
            if last != done {
                assert!(
                    panel_pop_should_apply(last, done),
                    "{hz}Hz 到点复位被容差吞掉（残余 Scale={}）",
                    last.0
                );
            }
            last = done;
            assert_eq!(last, (1.0, 1.0), "{hz}Hz 到点后必须是精确恒等");
            // 已恒等时再调一次复位是空操作，不重复打合成器。
            assert!(!panel_pop_should_apply(last, done));
        }
    }

    /// 修订八：背板只按玻璃深浅选，文字深浅不再参与（否则切文字颜色时浅色底整块换色）。
    #[test]
    fn 背板模式只按玻璃深浅选择() {
        use minicard_core::config::Theme;
        assert_eq!(glass_backdrop_mode(Theme::Light), BackdropMode::Lift);
        for theme in [Theme::Dark, Theme::System] {
            assert_eq!(glass_backdrop_mode(theme), BackdropMode::Darken);
        }
    }

    /// 铃铛弹簧：临界阻尼 → 收敛到目标、不过冲（hover 1.07 / 按下 0.90 都适用）。
    #[test]
    fn 铃铛弹簧收敛且不过冲() {
        let dt = 1.0 / 60.0;
        let x0 = 1.0f32;
        for target in [0.90f32, 1.07, 1.0] {
            let (mut k, mut v) = (x0, 0.0f32);
            // 越过目标的幅度（起点不算）：target 在起点下方就看「往下冲过头多少」，反之亦然
            let mut overshoot = 0.0f32;
            for _ in 0..60 {
                let (nk, nv) = spring_step(k, v, target, dt, 0.045);
                k = nk;
                v = nv;
                if target < x0 {
                    overshoot = overshoot.max(target - k);
                } else {
                    overshoot = overshoot.max(k - target);
                }
            }
            assert!((k - target).abs() < 1e-3, "1s 内应收敛到 {target}，实测 {k}");
            assert!(overshoot < 0.02, "过冲应很小：{overshoot:.4}（target {target}）");
        }
    }

    /// Dock 进场起播那一拍不许吃「静置空转」的间隔（2026-11-27 回归：
    /// 用户报「鼠标一移上去，图标一帧变大」——实测起播帧 gap=50.3ms 被当成 dt，
    /// 显式欧拉一步 0→1.0，图标根本看不见「长上去」的过程）。
    #[test]
    fn dock进场起播不吃空闲间隔() {
        let step = 1.0 / 200.0; // 200Hz 显示帧
        // 起播帧：静置 50ms 的间隔只按一个显示帧推进
        let dt = dock_anim_dt(0.05, step, true);
        assert!((dt - step).abs() < 1e-9, "起播步长应是 {step}，实测 {dt}");
        let (e, _) = minicard_cards::dock::step_ease(0.0, 0.0, 1.0, dt, 0.05);
        assert!(e < 0.01, "起播一帧就长到 {e}（应 ≈0.005）");
        // 60Hz：起播一帧 ≈4.5%，同样不是「一帧到位」
        let dt60 = dock_anim_dt(0.05, 1.0 / 60.0, true);
        let (e60, _) = minicard_cards::dock::step_ease(0.0, 0.0, 1.0, dt60, 0.05);
        assert!(e60 < 0.05, "60Hz 起播一帧长到 {e60}");
        // 收场同理：从 1.0 起播一帧只掉到 0.95 以上
        let (back, _) = minicard_cards::dock::step_ease(1.0, 0.0, 0.0, dt60, 0.05);
        assert!(back > 0.95, "收起起播一帧就掉到 {back}");
        // 平时照吃真实帧间隔（不被钳成固定步长，掉帧时动画不变慢）
        assert!((dock_anim_dt(0.006, step, false) - 0.006).abs() < 1e-9);
        // 极端卡顿仍夹到 50ms 上界（守恒，别让 dt 无限大）
        assert!((dock_anim_dt(2.0, step, false) - 0.05).abs() < 1e-9);
        assert!((dock_anim_dt(0.0001, step, false) - 1.0 / 240.0).abs() < 1e-9);
    }

    /// 点击反馈气泡必须**每帧**跟着被点的那条图标走：指针离开后整条从放大布局收回，
    /// 图标视觉中心/顶边都会动，锚点写死一次就是用户报的「启动中定在原地不动」。
    #[test]
    fn 启动气泡跟着被点图标中心走() {
        use minicard_cards::dock::{Geo, Tokens};
        use minicard_core::config::{Dock, DockItem};
        let mut d = Dock::default();
        d.items = (0..3)
            .map(|i| DockItem {
                name: format!("app{i}"),
                ..Default::default()
            })
            .collect();
        d.size = 48;
        let tk = Tokens::dock(&d);
        let rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 10.0,
            bottom: 10.0,
        };
        let geo = Geo {
            ks: vec![1.0, 1.5, 1.0],
            cx: vec![100.0, 300.0, 500.0],
            bar: rect,
            ease: 1.0,
            bell_cx: 0.0,
            bell_rect: rect,
            audio_rect: None,
            net_rect: None,
            bat_rect: None,
            audio_cx: 0.0,
            net_cx: 0.0,
            bat_cx: 0.0,
        };
        // 点击反馈：指针已经离开（hover=None）、最后位置 520 —— 仍然钉在被点的 [1] 上
        let (cx, top) = bubble_geom(&geo, &tk, Some(1), None, 520.0);
        assert_eq!(cx, 300.0);
        assert_eq!(top, Some(tk.icon_bottom() - tk.size * 1.5));
        // 同一图标收缩到 1×（中心 280、顶边下移）：气泡 x/顶边都跟着变（每帧重算，不是缓存值）
        let shrunk = Geo {
            ks: vec![1.0, 1.0, 1.0],
            cx: vec![90.0, 280.0, 470.0],
            ease: 0.0,
            ..geo.clone()
        };
        let (cx2, top2) = bubble_geom(&shrunk, &tk, Some(1), None, 520.0);
        assert_eq!(cx2, 280.0);
        assert_eq!(top2, Some(tk.icon_bottom() - tk.size));
        assert!(
            top2.unwrap() > top.unwrap(),
            "图标缩小时气泡顶边必须下移（{top:?} → {top2:?}）"
        );
        // 没有点击反馈时退回悬停图标；都没有才用指针位置（顶边 None = 设计高度）
        let (cx3, top3) = bubble_geom(&shrunk, &tk, None, Some(2), 520.0);
        assert_eq!(cx3, 470.0);
        assert!(top3.is_some());
        assert_eq!(bubble_geom(&shrunk, &tk, None, None, 520.0), (520.0, None));
        // 重建后条目变少（锚点越界）→ 逐级退回，不 panic
        let (cx4, _) = bubble_geom(&shrunk, &tk, Some(9), Some(0), 520.0);
        assert_eq!(cx4, 90.0);
        assert_eq!(bubble_geom(&shrunk, &tk, Some(9), None, 520.0), (520.0, None));
    }
}
