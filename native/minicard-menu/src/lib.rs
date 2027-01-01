//! mini-card 自绘右键菜单（D2D 绘制 + WUC 背板），Dock 右键菜单与托盘右键菜单共用。
//!
//! 来源：0.1.6 的 P0-5 整理 —— 把 `native/minicard-bin/src/menu.rs` 从 bin 里提成共享 crate，
//! `minicard-bin`（Dock 图标/空白区右键）与 `src-tauri`（托盘右键）共用同一套窗口/绘制/模态。
//!
//! 为什么自绘：系统 `TrackPopupMenu` 是 Win32 老样式（灰底方角、系统字体），跟自绘 Dock 完全不搭。
//! 这里是一个自己的弹出窗：`WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP`，
//! 背板由 WUC 合成器采样 + 高斯（见 `minicard_shell::composition`），内容层只压一层暗纱；
//! 圆角 12、行高 32、内边距 6、hover 强调色 16%、danger 红、Esc/失焦/点外关闭。
//!
//! 0.1.6 的三处升级（行为等价；观感基线取自当时未入库的本地像素记录）：
//!
//! 1. **文字走 v4**：不再 `DrawTextLayout`（旧 D2D 灰阶），改 `minicard_draw::text::draw_text`
//!    —— 与卡片/Dock 同一条五段式栅格。字重 400、字号 13.5、文字行盒 20（菜单行高仍是 32）。
//! 2. **主题统一走 `Palette`**：暗纱 = `bubble_bg` 62%、文字 = `fg`、hover = `accent` 16%，
//!    暗/亮两套与 Dock 菜单同源（danger 的红字/红 hover 保持 0.1.5 的取值）。
//! 3. **DPI/多屏修正**：旧代码用 `GetDpiForSystem()` + `SM_CXSCREEN`（只对主屏成立），
//!    现在按**锚点所在显示器**取 `MonitorFromPoint` + `GetDpiForMonitor`（owner 窗口 /
//!    系统 DPI 兜底），窗口宽高/行高/圆角/描边/边距全部按 `dpi/96` 换算，夹紧用该屏
//!    **工作区**矩形 —— 多屏（同缩放）时菜单落在锚点所在屏。
//!
//! 用法（阻塞模态，返回选中项下标；取消 → `None`）：
//!
//! ```text
//! let items = vec![Item::new("Dock 设置")];
//! let pick = minicard_menu::show(anchor, &items, &te, &pal, owner_hwnd, sigma_dip, frost);
//! ```
//!
//! 托盘适配提醒（`src-tauri` 侧）：托盘菜单沿用旧 WebView 版（已删除）的 `web/menu.html` 的**固定盒宽 168** 历史口径，用
//! [`show_with_size`] 传 `Some((BOX_W, 该函数算出的高度))` 即可；[`show`] 按最长文案测算宽度
//! （Dock 右键菜单的既有口径，0.1.5 观感基线依赖它）。

mod paint;

use std::cell::RefCell;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{Mode, TextEngine};
use minicard_shell::gfx::{BackdropMode, Gfx};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;

pub use paint::{colors, paint_sheet, row_top, text_y, Colors};

/* ───────────────────────────── 规格（DIP） ───────────────────────────── */

/// 菜单行高（含 hover 高亮整行）：以本常量 `ROW_H` 为准；旧 WebView 版（已删除）的 `web/menu.html` 的 `.mi { height: 32px }` 仅作历史来源。
pub const ROW_H: f32 = 32.0;
/// 菜单盒上下内边距（左右也用它）：`.menu { padding: 6px }`。
pub const PAD: f32 = 6.0;
/// 菜单盒圆角。
pub const RADIUS: f32 = 12.0;
/// 菜单盒描边宽度。
pub const BORDER: f32 = 1.0;
/// 菜单字号：以本常量 `FONT_SIZE` 为准；旧 WebView 版（已删除）的 `menu.html` 的 `font-size: 13.5px` 仅作历史来源。
pub const FONT_SIZE: f32 = 13.5;
/// 文字行盒高度（`.mi { line-height: 20px }`）：文字在 32 高的行里垂直居中。
pub const LINE_H: f32 = 20.0;
/// 行内左右文字留白（`.mi { padding: 0 10px }`）。
pub const TEXT_PAD: f32 = 10.0;
/// hover 高亮块的圆角（`.mi { border-radius: 8px }`）。
pub const HOVER_RADIUS: f32 = 8.0;
/// 菜单盒最小宽度（文案很短时也撑得住圆角与 hover 块）。
pub const MIN_W: f32 = 140.0;
/// 托盘菜单的固定盒宽：以本常量 `BOX_W` 为准；旧 WebView 版（已删除）的 `web/menu.html` 的 `.menu { width: 168px }` 仅作历史来源，Dock 菜单不强制。
pub const BOX_W: f32 = 168.0;
/// 菜单盒离工作区边缘的最小距离（屏幕夹紧用）。
pub const SCREEN_MARGIN: f32 = 8.0;

/// 投影余量（历史值来自旧 WebView 版（已删除）的 `web/menu.html` 的 `--pad-top/--pad-x/--pad-bottom`；窗口比菜单盒多出的透明边）。
///
/// 0.1.5 的 Dock 菜单窗口 = 菜单盒（没有阴影余量，观感基线不能动）；这三个值留给托盘适配层，
/// 用来算「含投影余量的窗口尺寸」或将来给 `minicard_draw::shadow` 预留画布。
pub const SHADOW_TOP: f32 = 12.0;
pub const SHADOW_X: f32 = 12.0;
pub const SHADOW_BOTTOM: f32 = 8.0;

/* ───────────────────────────── 数据 ───────────────────────────── */

/// 菜单锚点（**物理像素**）：水平中心 + 底边应该落在哪。
///
/// Dock 的用法是「图标中心 x」+「条顶再往上 6px」（历史口径见旧 WebView 版（已删除）的 `web/dock.html` 的 `.menu{bottom: bar + 6}`）；
/// 托盘适配层给「菜单盒中心 x」+「图标顶再往上 8px」即可让 [`show`] 把盒放回原位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchor {
    pub cx: i32,
    pub bottom: i32,
}

/// 一项菜单。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub label: String,
    pub danger: bool,
    pub disabled: bool,
}

impl Item {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            danger: false,
            disabled: false,
        }
    }
}

/* ───────────────────────────── 纯计算：尺寸 / 落点 ───────────────────────────── */

/// 菜单盒高度（DIP）= n × 行高 + 上下内边距。
///
/// 与 0.1.5 的 Dock 菜单口径一致（3 项 = 108）。注意它**不含**旧 WebView 版（已删除）的 `web/menu.html` 里
/// `gap:2px + border:1px` 那 4px：Dock 菜单 0.1.5 的观感基线就是 108，不能为了让托盘
/// 菜单凑 80 而把 Dock 菜单改高。
pub fn box_height(n: usize) -> f32 {
    n as f32 * ROW_H + PAD * 2.0
}

/// 按最长文案测算的菜单盒尺寸（DIP）。度量口径与 0.1.5 相同（`layout_spec` 的自然宽）。
pub fn box_size(te: &TextEngine, items: &[Item]) -> (f32, f32) {
    let mut text_w = 0.0f32;
    for it in items {
        if let Ok(lay) = te.layout_spec(&spec(&it.label), 600.0, 22.0, Mode::Clip) {
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = unsafe { lay.GetMetrics(&mut m) };
            text_w = text_w.max(m.widthIncludingTrailingWhitespace);
        }
    }
    let w = (text_w + TEXT_PAD * 2.0 + PAD * 2.0).max(MIN_W);
    (w, box_height(items.len()))
}

/// 一项菜单文字的排版规格：v4 入口（`draw_text`）与度量共用同一份，防止两处漂移。
pub(crate) fn spec(label: &str) -> TextSpec {
    TextSpec {
        s: label.to_string(),
        size: FONT_SIZE,
        line_h: LINE_H,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: false,
        spacing_em: 0.0,
    }
}

/// 由锚点算出菜单窗左上角（**物理像素**），夹紧在工作区矩形里（`(left, top, right, bottom)`）。
///
/// 菜单要「贴着条往上长」，所以是**底边**对齐锚点，不是左上角对齐；
/// `margin_px` = 菜单盒离工作区边缘的最小距离（调用方按 DPI 换算好传进来）。
pub fn place(
    anchor: Anchor,
    w_px: i32,
    h_px: i32,
    work: (i32, i32, i32, i32),
    margin_px: i32,
) -> (i32, i32) {
    let (left, top, right, _bottom) = work;
    let min_x = left + margin_px;
    let max_x = (right - w_px - margin_px).max(min_x);
    let x = (anchor.cx - w_px / 2).min(max_x).max(min_x);
    let y = (anchor.bottom - h_px).max(top + margin_px);
    (x, y)
}

/// 菜单尺寸的 DPI 换算结果（DIP → 物理 px）。
///
/// 绘制本身仍在 DIP 坐标里（`Gfx` 按 `dpi` 缩放），所以圆角/描边/行高不需要逐项乘；
/// 这里给出物理 px 是给**建窗**（`CreateWindowExW` 要 px）、背板圆角、以及托盘适配层
/// 算窗口/投影余量用的。
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// 锚点所在显示器的有效 DPI（96 = 100%）。
    pub dpi: f32,
    /// `dpi / 96`。
    pub scale: f32,
    /// 菜单盒宽（DIP）。
    pub w_dip: f32,
    /// 菜单盒高（DIP）。
    pub h_dip: f32,
    /// 菜单窗宽（物理 px，= 菜单盒宽，0.1.5 起窗口就是菜单盒）。
    pub w_px: i32,
    /// 菜单窗高（物理 px）。
    pub h_px: i32,
    /// 行高（物理 px）。
    pub row_px: i32,
    /// 菜单盒内边距（物理 px）。
    pub pad_px: i32,
    /// 行内文字左右留白（物理 px）。
    pub text_pad_px: i32,
    /// 菜单盒圆角（物理 px）。
    pub radius_px: f32,
    /// 描边宽度（物理 px）。
    pub border_px: f32,
    /// 屏幕夹紧边距（物理 px）。
    pub margin_px: i32,
    /// 投影余量（物理 px）：上 / 左右 / 下。
    pub shadow_top_px: i32,
    pub shadow_x_px: i32,
    pub shadow_bottom_px: i32,
}

impl Metrics {
    /// 纯换算：给定菜单盒 DIP 尺寸与 DPI。
    pub fn from_size(w_dip: f32, h_dip: f32, dpi: f32) -> Self {
        let dpi = if dpi.is_finite() && dpi > 0.0 { dpi } else { 96.0 };
        let s = dpi / 96.0;
        let px = |v: f32| (v * s).round() as i32;
        Self {
            dpi,
            scale: s,
            w_dip,
            h_dip,
            w_px: px(w_dip),
            h_px: px(h_dip),
            row_px: px(ROW_H),
            pad_px: px(PAD),
            text_pad_px: px(TEXT_PAD),
            radius_px: RADIUS * s,
            border_px: BORDER * s,
            margin_px: px(SCREEN_MARGIN),
            shadow_top_px: px(SHADOW_TOP),
            shadow_x_px: px(SHADOW_X),
            shadow_bottom_px: px(SHADOW_BOTTOM),
        }
    }

    /// 按项数 + 固定盒宽（托盘菜单口径）算尺寸。
    pub fn from_items(count: usize, dpi: f32, w_dip: f32) -> Self {
        Self::from_size(w_dip, box_height(count), dpi)
    }

    /// 按最长文案测算宽度（Dock 右键菜单口径）。
    pub fn new(te: &TextEngine, items: &[Item], dpi: f32) -> Self {
        let (w, h) = box_size(te, items);
        Self::from_size(w, h, dpi)
    }

    /// 菜单窗左上角（物理 px）：底边贴锚点、水平居中，夹紧在工作区里。
    pub fn place(&self, anchor: Anchor, work: (i32, i32, i32, i32)) -> (i32, i32) {
        place(anchor, self.w_px, self.h_px, work, self.margin_px)
    }

    /// 第 `i` 行 hover 块顶边（物理 px）。
    pub fn row_top_px(&self, i: usize) -> i32 {
        self.pad_px + i as i32 * self.row_px
    }
}

/* ───────────────────────────── 显示器 / DPI ───────────────────────────── */

/// 锚点所在显示器的 `(有效 DPI, 工作区物理矩形 (left, top, right, bottom))`。
///
/// 旧实现是 `GetDpiForSystem()` + `SM_CXSCREEN`，只对主屏成立；这里改按锚点取
/// `MonitorFromPoint`，DPI 走 `GetDpiForMonitor`（owner 窗口 DPI → 系统 DPI 兜底），
/// 夹紧用该屏**工作区**（排除任务栏）。多屏同缩放时菜单因此落在锚点所在屏。
pub fn dpi_and_work(anchor: Anchor, owner_hwnd: isize) -> (f32, (i32, i32, i32, i32)) {
    unsafe {
        let pt = POINT {
            x: anchor.cx,
            y: anchor.bottom,
        };
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

        // 工作区：拿不到显示器信息时退回主屏全屏（与 0.1.5 的退路一致）
        let mut work = (
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        );
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let r = if mi.rcWork.right > mi.rcWork.left && mi.rcWork.bottom > mi.rcWork.top {
                mi.rcWork
            } else {
                mi.rcMonitor
            };
            work = (r.left, r.top, r.right, r.bottom);
        }

        // DPI：锚点所在屏 → owner 窗 → 系统
        let mut dpi = 0u32;
        let mut dpi_y = 0u32;
        let mut got = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_ok()
            && dpi > 0;
        if !got && owner_hwnd != 0 {
            let d = GetDpiForWindow(HWND(owner_hwnd as *mut core::ffi::c_void));
            if d > 0 {
                dpi = d;
                got = true;
            }
        }
        if !got {
            dpi = GetDpiForSystem();
        }
        if dpi == 0 {
            dpi = 96;
        }
        (dpi as f32, work)
    }
}

/* ───────────────────────────── 液态玻璃挂接（Gate 6） ───────────────────────────── */

/// 菜单窗交给液态宿主的建窗参数（物理像素几何；调用方已按锚点所在屏 DPI 换算）。
///
/// `minicard-menu` 自身不持有采集/运行时：live 进程在启动时通过 [`set_liquid_host`]
/// 注册一个桥接实现，它把菜单窗登记进共享的 `LiquidGlassRuntime` 并把共享纹理挂到
/// `gfx` 上。未安装宿主（如壳进程托盘菜单、classic 配置、角色未启用）或挂接失败时
/// `open` 返回 `None`，菜单保持原有经典 WUC 背板，行为逐像素不变。
pub struct MenuLiquidRequest<'a> {
    /// 已建好的菜单窗 HWND（`CreateWindowExW` 之后、`ShowWindow` 之前）。
    pub hwnd: isize,
    /// 菜单窗的 `Gfx`：宿主挂接成功后菜单首帧即可铺液态底。
    pub gfx: &'a mut Gfx,
    /// 菜单窗物理宽高（与 `Gfx` 同口径）。
    pub w_px: u32,
    pub h_px: u32,
    /// 菜单所在显示器 DPI（96 = 100%）。
    pub dpi: f32,
    /// 菜单盒圆角（DIP，即 [`RADIUS`]）。
    pub radius_dip: f32,
}

/// 一次菜单生命周期的液态会话（菜单关闭时由 [`show_with_size`] 调 [`Self::finish`]）。
pub trait MenuLiquidSession: Send {
    /// 等首帧共享纹理就绪（最多 `timeout`）；拿到或回退后立即返回。
    /// 菜单窗必须先 Show 出来（运行时只渲染可见窗口）再调用。
    fn wait_ready(&self, timeout: Duration);
    /// 首帧是否已就绪（供模态循环在首帧稍晚到达时补画一次）。
    fn ready(&self) -> bool;
    /// 菜单关闭：注销表面、释放共享句柄（调用方随后销毁窗口/Gfx）。
    fn finish(self: Box<Self>);
}

/// 菜单液态桥接实现（live 进程安装；线程安全，托盘线程也能调用）。
pub trait MenuLiquidHost: Send + Sync {
    fn open(&self, req: &mut MenuLiquidRequest<'_>) -> Option<Box<dyn MenuLiquidSession>>;
}

static LIQUID_HOST: OnceLock<RwLock<Option<Arc<dyn MenuLiquidHost>>>> = OnceLock::new();

/// 安装/卸载菜单液态桥接（进程级单例；传 `None` 恢复经典菜单）。
pub fn set_liquid_host(host: Option<Arc<dyn MenuLiquidHost>>) {
    let lock = LIQUID_HOST.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = host;
    }
}

fn current_liquid_host() -> Option<Arc<dyn MenuLiquidHost>> {
    LIQUID_HOST
        .get()
        .and_then(|lock| lock.read().ok().and_then(|guard| guard.clone()))
}

/* ───────────────────────────── 模态弹窗 ───────────────────────────── */

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
    /// 命中测试要用的窗口几何（物理 px）；由 `show_with_size` 在建窗后按 DPI 写入。
    static HIT: RefCell<Hit> = RefCell::new(Hit {
        count: 0,
        pad_px: 0.0,
        row_px: 0.0,
    });
}

#[derive(Default)]
struct State {
    hwnd: isize,
    hover: Option<usize>,
    chosen: Option<usize>,
    closed: bool,
}

#[derive(Clone, Copy, Default)]
struct Hit {
    count: usize,
    pad_px: f32,
    row_px: f32,
}

fn class_name() -> PCWSTR {
    w!("MiniCardNativeMenu")
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
            let idx = row_at(y);
            ST.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != idx {
                    s.hover = idx;
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Some(i) = row_at(y) {
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.chosen = Some(i);
                    s.closed = true;
                });
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u32 == 0x1B {
                ST.with(|s| s.borrow_mut().closed = true);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            // 失去焦点（点到别处）就收
            ST.with(|s| s.borrow_mut().closed = true);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 窗内 y（物理 px）→ 行下标（含顶部内边距，行高按 DPI 缩放）。
fn row_at(y: f32) -> Option<usize> {
    let h = HIT.with(|c| *c.borrow());
    let inner = y - h.pad_px;
    if inner < 0.0 || h.row_px <= 0.0 {
        return None;
    }
    let i = (inner / h.row_px).floor() as usize;
    if i < h.count {
        Some(i)
    } else {
        None
    }
}

fn ensure_class() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class_name(),
            ..Default::default()
        };
        // 已注册会返回 0，不用管
        let _ = RegisterClassW(&wc);
    }
}

/// 弹出菜单并阻塞到有结果。返回选中的下标（None = 取消/点到外面）。
///
/// 宽度按最长文案测算（Dock 右键菜单口径）。托盘菜单要固定 168 宽请用 [`show_with_size`]。
///
/// 背景不再是 CPU 壁纸切片：窗口本身是 WUC 合成窗口，背板由合成器采样 + 高斯（见
/// `minicard_shell::composition`），内容层只压一层暗纱（见 [`paint_sheet`]）。
pub fn show(
    anchor: Anchor,
    items: &[Item],
    te: &TextEngine,
    pal: &Palette,
    owner_hwnd: isize,
    sigma_dip: f32,
    frost: f32,
) -> Option<usize> {
    show_with_size(anchor, items, te, pal, owner_hwnd, sigma_dip, frost, None)
}

/// 同 [`show`]，但可以指定菜单盒的 DIP 尺寸（`None` = 按文案测算 / Dock 口径）。
///
/// 托盘适配层用 `Some((BOX_W, box_height(items.len())))` 拿到固定 168 宽（沿用旧 WebView 版（已删除）的 `web/menu.html` 口径）。
#[allow(clippy::too_many_arguments)]
pub fn show_with_size(
    anchor: Anchor,
    items: &[Item],
    te: &TextEngine,
    pal: &Palette,
    owner_hwnd: isize,
    sigma_dip: f32,
    frost: f32,
    size_dip: Option<(f32, f32)>,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    ensure_class();
    let (dpi, work) = dpi_and_work(anchor, owner_hwnd);
    let m = match size_dip {
        Some((w, h)) => Metrics::from_size(w, h, dpi),
        None => Metrics::new(te, items, dpi),
    };
    let (x, y) = m.place(anchor, work);
    minicard_shell::mlog!(
        "menu：{}×{} DIP / {}×{} px（dpi {:.0}）锚点 cx={} bottom={} → rect {x},{y}",
        m.w_dip.round(),
        m.h_dip.round(),
        m.w_px,
        m.h_px,
        dpi,
        anchor.cx,
        anchor.bottom
    );

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
            class_name(),
            w!(""),
            WS_POPUP,
            x,
            y,
            m.w_px,
            m.h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        return None;
    };
    // 背板曲线只跟玻璃深浅走（修订八，与桌面卡/Dock/主界面同一把尺）：
    // 黑纱=深玻璃限亮；白纱=浅玻璃统一上提。文字深浅只换墨色。
    let backdrop_mode = if pal.veil.r < 0.5 {
        BackdropMode::Darken
    } else {
        BackdropMode::Lift
    };
    let Ok(mut gfx) = Gfx::new_scaled_mode(hwnd, m.w_px as u32, m.h_px as u32, dpi, RADIUS, 1, backdrop_mode)
    else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return None;
    };
    // 菜单与卡片/Dock 共用当前实际 σ（DIP）与霜白强度 m；创建后、首次绘制前一次落定，
    // 避免连续重建两次 effect brush（菜单窗口的背板矩形 = 整窗）。液态激活时它保留为
    // 回退/首帧未就绪时的经典底，不额外增加任何重建。
    gfx.set_backdrop_sigma_and_frost(sigma_dip, frost);
    // Gate 6：若 live 进程安装了液态宿主且 Menu 角色启用，则把本菜单窗登记进共享运行时
    // 并挂接液态纹理；未安装/失败返回 None，下面完全走经典 WUC 背板。
    let mut liquid: Option<Box<dyn MenuLiquidSession>> = current_liquid_host().and_then(|host| {
        let mut req = MenuLiquidRequest {
            hwnd: hwnd.0 as isize,
            gfx: &mut gfx,
            w_px: m.w_px as u32,
            h_px: m.h_px as u32,
            dpi,
            radius_dip: RADIUS,
        };
        host.open(&mut req)
    });

    ST.with(|s2| {
        let mut st = s2.borrow_mut();
        *st = State {
            hwnd: hwnd.0 as isize,
            hover: None,
            chosen: None,
            closed: false,
        };
    });
    HIT.with(|c| {
        *c.borrow_mut() = Hit {
            count: items.len(),
            pad_px: PAD * m.scale,
            row_px: ROW_H * m.scale,
        }
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
    }
    // 运行时只渲染可见窗口：先 Show 再等首帧共享纹理（通常几毫秒；超时/回退则首帧走经典，
    // 模态循环里一旦就绪会补画一次，不让菜单长时间停在经典底上）。
    let mut liquid_pending = false;
    if let Some(sess) = liquid.as_ref() {
        sess.wait_ready(Duration::from_millis(60));
        liquid_pending = !sess.ready();
    }

    // 模态循环：自己的消息泵 + 重绘 + 点外面自动收
    let mut last_hover: Option<usize> = None;
    let mut first = true;
    loop {
        if liquid_pending && liquid.as_ref().is_some_and(|s| s.ready()) {
            liquid_pending = false;
            first = true;
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let (closed, hover, chosen) = ST.with(|s| {
            let s = s.borrow();
            (s.closed, s.hover, s.chosen)
        });
        if closed {
            let _ = paint_sheet(&gfx, te, pal, items, hover, m.w_dip, m.h_dip);
            let r = chosen;
            if let Some(sess) = liquid.take() {
                sess.finish();
            }
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            ST.with(|s| s.borrow_mut().hwnd = 0);
            HIT.with(|c| *c.borrow_mut() = Hit::default());
            return r;
        }
        // 点到菜单外面 → 收（owner 窗口的按下不会进这里，所以只看光标与鼠标键）
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let in_rect = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
            if !in_rect && (GetAsyncKeyState(0x01) as u16 & 0x8001) != 0 {
                ST.with(|s| s.borrow_mut().closed = true);
            }
        }
        if hover != last_hover || first {
            last_hover = hover;
            first = false;
            let _ = paint_sheet(&gfx, te, pal, items, hover, m.w_dip, m.h_dip);
        }
        let _ = owner_hwnd; // owner 只用于 DPI 兜底 / 日志
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1920×1080 屏，菜单 208×108：底边贴锚点，水平以图标中心居中
    #[test]
    fn 贴条往上长() {
        let a = Anchor { cx: 760, bottom: 997 };
        let (x, y) = place(a, 208, 108, (0, 0, 1920, 1080), 8);
        assert_eq!((x, y), (760 - 104, 997 - 108));
        assert_eq!(x + 208 / 2, a.cx); // 水平居中于图标
        assert_eq!(y + 108, a.bottom); // 底边 = 锚点（条顶再往上 6px）
    }

    /// 靠左的图标：菜单会出窗口 → 夹到 x=8，仍不越过右边界
    #[test]
    fn 左侧夹紧() {
        let (x, y) = place(Anchor { cx: 40, bottom: 997 }, 208, 108, (0, 0, 1920, 1080), 8);
        assert_eq!(x, 8);
        assert_eq!(y, 889);
    }

    /// 靠右：x = 屏宽 - 菜单宽 - 8
    #[test]
    fn 右侧夹紧() {
        let (x, _) = place(Anchor { cx: 1900, bottom: 997 }, 208, 108, (0, 0, 1920, 1080), 8);
        assert_eq!(x, 1920 - 208 - 8);
    }

    /// 真机实测口径：Dock 窗原点 (426,831)、条顶窗内 172、第 5 个图标中心 384、dpi 96
    /// → 锚点 (810, 997)，菜单 208×108 → rect (706, 889)，底边正好离条顶 6px
    #[test]
    fn dock_实测锚点() {
        let a = Anchor {
            cx: 426 + 384,
            bottom: 831 + 172 - 6,
        };
        let (x, y) = place(a, 208, 108, (0, 0, 1920, 1080), 8);
        assert_eq!((x, y), (706, 889));
        assert_eq!(y + 108, 831 + 172 - 6); // 底边 = 条顶 - 6
    }

    /// 锚点离屏顶太近：y 至少 8，不会跑出去
    #[test]
    fn 顶部夹紧() {
        let (_, y) = place(Anchor { cx: 600, bottom: 100 }, 208, 108, (0, 0, 1920, 1080), 8);
        assert_eq!(y, 8);
    }

    /// 多屏（同缩放）：锚点在左侧副屏（x 为负）时，菜单夹在**副屏**工作区里，
    /// 不能被主屏的 `x ≥ 8` 规则拽回主屏。
    #[test]
    fn 副屏锚点落在副屏() {
        let a = Anchor { cx: -1800, bottom: 997 };
        let (x, y) = place(a, 208, 108, (-1920, 0, 0, 1080), 8);
        assert_eq!(x, -1800 - 104);
        assert_eq!(y, 889);
        // 贴近副屏左沿 → 夹到副屏左沿 + 8，不会跑出 -1920
        let (x2, _) = place(Anchor { cx: -1900, bottom: 997 }, 208, 108, (-1920, 0, 0, 1080), 8);
        assert_eq!(x2, -1920 + 8);
        // 贴近副屏右沿（主屏左沿）→ 不会越过副屏右沿
        let (x3, _) = place(Anchor { cx: 40, bottom: 997 }, 208, 108, (-1920, 0, 0, 1080), 8);
        assert_eq!(x3, 0 - 208 - 8);
    }

    /// 菜单盒/行高/圆角/描边/边距随 DPI 缩放（96 → 120 → 144）。
    #[test]
    fn 菜单盒尺寸随_dpi_缩放() {
        let m96 = Metrics::from_size(140.0, 108.0, 96.0);
        assert_eq!((m96.w_px, m96.h_px), (140, 108));
        assert_eq!((m96.row_px, m96.pad_px, m96.margin_px), (32, 6, 8));
        assert!((m96.radius_px - 12.0).abs() < 1e-6);
        assert!((m96.border_px - 1.0).abs() < 1e-6);

        // 125%：140→175、108→135；行高 40、内边距 7.5→8、边距 10
        let m125 = Metrics::from_size(140.0, 108.0, 120.0);
        assert_eq!((m125.w_px, m125.h_px), (175, 135));
        assert_eq!((m125.row_px, m125.pad_px, m125.margin_px), (40, 8, 10));
        assert!((m125.radius_px - 15.0).abs() < 1e-6);
        assert!((m125.border_px - 1.25).abs() < 1e-6);

        // 150%：140→210、108→162；圆角 18、描边 1.5、投影余量 18/18/12
        let m150 = Metrics::from_size(140.0, 108.0, 144.0);
        assert_eq!((m150.w_px, m150.h_px), (210, 162));
        assert_eq!((m150.row_px, m150.pad_px), (48, 9));
        assert_eq!(
            (m150.shadow_top_px, m150.shadow_x_px, m150.shadow_bottom_px),
            (18, 18, 12)
        );
        assert!((m150.radius_px - 18.0).abs() < 1e-6);
    }

    /// 异常 DPI 不能把窗口算成 0 宽：退回 96。
    #[test]
    fn 非法_dpi_退回_96() {
        for dpi in [0.0, -120.0, f32::NAN] {
            let m = Metrics::from_size(168.0, 76.0, dpi);
            assert_eq!(m.dpi, 96.0);
            assert_eq!((m.w_px, m.h_px), (168, 76));
        }
    }

    /// 菜单盒高度 = n × 32 + 上下 6（3 项 = 108，与 0.1.5 Dock 菜单基线一致）。
    #[test]
    fn 菜单盒高度按项数() {
        assert_eq!(box_height(1), 44.0);
        assert_eq!(box_height(2), 76.0);
        assert_eq!(box_height(3), 108.0);
    }

    /// `Metrics::from_items`（托盘固定 168 宽）与逐项换算一致。
    #[test]
    fn 托盘固定宽尺寸() {
        let m = Metrics::from_items(2, 96.0, BOX_W);
        assert_eq!((m.w_dip, m.h_dip), (168.0, 76.0));
        assert_eq!((m.w_px, m.h_px), (168, 76));
        // 第一行 hover 块顶 = 6，第二行 = 38（物理 px @96）
        assert_eq!(m.row_top_px(0), 6);
        assert_eq!(m.row_top_px(1), 38);
        // 150% 时同一几何 * 1.5
        let m150 = Metrics::from_items(2, 144.0, BOX_W);
        assert_eq!((m150.w_px, m150.h_px), (252, 114));
        assert_eq!((m150.row_top_px(0), m150.row_top_px(1)), (9, 57));
    }

    /// 真机冒烟（默认 ignore：会短暂弹出一个真实菜单窗，需要桌面会话）：
    /// 走一遍 `show` 的建窗 → Gfx/WUC → 模态泵，半秒后给菜单窗发 Esc，确认能取消。
    ///
    /// 跑法：`cargo test --release -- --ignored --nocapture`。
    #[test]
    #[ignore = "需要真实桌面会话：会短暂弹出菜单窗"]
    fn 冒烟_show_弹出并_esc_取消() {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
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
        let pal = Palette::new(30.0, false);
        let items = vec![Item::new("打开所在文件夹"), Item::new("Dock 设置")];
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen2 = seen.clone();
        let t = std::thread::spawn(move || {
            // 等窗口建出来（WUC/D2D 首次初始化可能慢一点）
            for _ in 0..200 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                if let Ok(hwnd) = unsafe { FindWindowW(class_name(), None) } {
                    if !hwnd.0.is_null() {
                        seen2.store(true, std::sync::atomic::Ordering::SeqCst);
                        unsafe {
                            let _ = PostMessageW(
                                Some(hwnd),
                                WM_KEYDOWN,
                                WPARAM(VK_ESCAPE.0 as usize),
                                LPARAM(0),
                            );
                        }
                        return;
                    }
                }
            }
        });
        let t0 = std::time::Instant::now();
        // 与产品默认档 30/30 换算后的实参一致（菜单只接收实际 σ 与 m，不直接依赖 core）。
        let sigma_dip = 2.594_8;
        let frost = 0.405;
        let pick = show(
            Anchor { cx: 960, bottom: 900 },
            &items,
            &te,
            &pal,
            0,
            sigma_dip,
            frost,
        );
        let _ = t.join();
        assert!(pick.is_none(), "Esc 应返回 None（取消）");
        assert!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            "2s 内没找到菜单窗：建窗/Gfx 失败？"
        );
        assert!(t0.elapsed().as_secs() < 10, "模态循环没退出");
        unsafe {
            let _ = windows::Win32::System::Com::CoUninitialize();
        }
    }
}
