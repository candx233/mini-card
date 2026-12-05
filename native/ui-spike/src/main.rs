//! P0 spike：主界面 D2D native 的最小可验证闭环。
//!
//! 只验证五件事（对应 `docs/mainui-native-plan.md` §7）：
//!   S2 可激活主窗 + 任务栏 + 最小化/还原 + 缩放（Gfx 重建耗时）
//!   S1 顶层 EDIT 浮窗（焦点 / IME 上下文 / 消息日志 / 跟随）
//!   S4 滚动 + 裁剪 + 命中一致性（60 点自动断言）
//!   S3 预览缩放（假卡 1.4× + 圆角裁剪；真卡 paint 的 frame 归属问题另行记录）
//!   S5 13.5px 雅黑白底文字样本（落盘 PNG 供并排看）
//!
//! 用法：
//!   ui-spike.exe [--exit-after 20000] [--out <dir>] [--no-screen]
//! 产物：<out>/first.bgra、resize.bgra、scroll.bgra、restore.bgra、ui-spike.log
//!
//! 主界面验收（2026-12-05 加，配合 `docs/verify/_bgra_shots.py` 转 PNG）：
//!   MC_MAINUI=1            画 `minicard-mainui` 的桌面卡片页（真五页代码，demo 数据）
//!   MC_MAINUI_SHOTS=<dir>  窗口显示前把「标题栏三键 hover / 卡堆静止 + 滑动中途」落盘
//!   MC_NO_SHOW=1           只画不弹窗：不抢焦点、不盖住正在用的窗口

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    EndPaint, FillRect, ScreenToClient, SetBkColor, SetTextColor, SetWindowRgn, ValidateRect,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL,
    HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateTimerQueueTimer, WT_EXECUTEDEFAULT};
use windows::Win32::UI::Controls::{EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmGetConversionStatus, ImmGetDescriptionW, ImmGetOpenStatus,
    IME_CONVERSION_MODE, IME_SENTENCE_MODE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyboardLayout, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_ESCAPE, VK_F12, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use minicard_cards::perf::{paint_body as perf_paint_body, Row as PerfRow, Tokens as PerfTokens};
use minicard_draw::color::{srgb8, Palette};
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::stroke_path;
use minicard_draw::path::Path as McPath;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;

// ───────────────────────────── 颜色 / 尺寸 ─────────────────────────────
type Rgb = (u8, u8, u8);
const BG: Rgb = (244, 245, 247);
const RAIL: Rgb = (236, 237, 239);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (238, 240, 243);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = (79, 88, 101);
const MUTED2: Rgb = (100, 109, 121);
const ACCENT: Rgb = (76, 154, 255);
const ACCENT_STRONG: Rgb = (29, 106, 198);
const STAGE_A: Rgb = (238, 243, 248);
const STAGE_B: Rgb = (217, 227, 237);
const DARK_CARD: Rgb = (24, 30, 40);
const DARK_FG: Rgb = (232, 238, 246);

const RAIL_W: f32 = 64.0;
const TOP_H: f32 = 30.0;
const WIN_W: f32 = 992.0;
const WIN_H: f32 = 672.0;
const RADIUS: f32 = 18.0;

const ID_NAV0: u32 = 100;
const ID_TB_MIN: u32 = 200;
const ID_TB_MAX: u32 = 201;
const ID_TB_CLOSE: u32 = 202;
const ID_FIELD: u32 = 300;
const ID_MAINUI_SEARCH: u32 = minicard_mainui::library::ID_SEARCH;
const ID_MAINUI_CITY: u32 = minicard_mainui::settings::ID_CITY_INPUT;
const ID_LIST: u32 = 400;
const ID_ROW0: u32 = 1000;
const ID_ROW_EDIT0: u32 = 1200;
const ID_SCROLL: u32 = 900;
const ID_SWITCH: u32 = 500;
const ID_RANGE: u32 = 600;

const WM_APP_CLOSE_EDIT: u32 = WM_APP + 0x101;
const WM_APP_FRAME: u32 = WM_APP + 0x102;
static FRAME_ON: AtomicBool = AtomicBool::new(true);

unsafe extern "system" fn frame_cb(param: *mut core::ffi::c_void, _fired: bool) {
    if !FRAME_ON.load(Ordering::Relaxed) {
        return;
    }
    let hwnd = HWND(param);
    let _ = PostMessageW(Some(hwnd), WM_APP_FRAME, WPARAM(0), LPARAM(0));
}

// ───────────────────────────── 日志 ─────────────────────────────
struct Log {
    path: PathBuf,
}

impl Log {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
    fn line(&self, s: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "[{:>8.3}] {}", t0_elapsed_ms(), s);
        }
    }
}

static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
fn t0_elapsed_ms() -> f64 {
    T0.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

// ───────────────────────────── 命中表 ─────────────────────────────
#[derive(Clone, Copy)]
struct Hit {
    id: u32,
    rect: D2D_RECT_F,
    clip: Option<D2D_RECT_F>,
    z: u32,
}

fn contains(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 滚动列表第 i 行的「改」按钮（client 坐标）。
fn row_edit_rect(i: usize, scroll: f32) -> D2D_RECT_F {
    let vp = rect(72.0, 400.0, 680.0, 220.0);
    let y = vp.top + i as f32 * 34.0 - scroll;
    rect(vp.right - 58.0, y + 6.0, 44.0, 22.0)
}

/// 行内编辑浮窗的锚点：铺满行文字区（比按钮大，像真的行内输入）。
fn row_edit_field_rect(i: usize, scroll: f32) -> D2D_RECT_F {
    let vp = rect(72.0, 400.0, 680.0, 220.0);
    let y = vp.top + i as f32 * 34.0 - scroll;
    rect(vp.left + 14.0, y + 4.0, vp.right - vp.left - 90.0, 26.0)
}

// ───────────────────────────── EDIT 浮窗 ─────────────────────────────
struct Edit {
    popup: HWND,
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    field_id: u32,
    /// Some(row)：EDIT 挂在滚动列表的第 row 行上；滚出视口就关闭
    row: Option<usize>,
}

struct App {
    gfx: Gfx,
    te: TextEngine,
    /// 设置页专用字体：MiSans 真 Medium/Semibold；取不到时回落到 `te`（雅黑）。
    settings_te: TextEngine,
    dpi: f32,
    log: Log,
    out: PathBuf,
    hover: Option<u32>,
    pressed: Option<u32>,
    hits: Vec<Hit>,
    scroll: f32,
    scroll_drag: Option<f32>,
    field_text: String,
    field_rect: D2D_RECT_F,
    /// EDIT 浮窗的 client 锚点（主搜索框 / 行内「改」按钮），与 field_rect 分开
    edit_rect: D2D_RECT_F,
    edit: Option<Edit>,
    frame_count: u64,
    first_frame_logged: bool,
    frame_times: Vec<f32>,
    paint_ms: Vec<f32>,
    last_paint_ms: f32,
    sampling: bool,
    last_frame: Instant,
    resize_ms: f32,
    minimize_done: bool,
    restore_done: bool,
    resize_done: bool,
    scroll_done: bool,
    edit_done: bool,
    hit_checks: u32,
    hit_pass: u32,
    exit_after: Option<Instant>,
    quit: bool,
    /// MC_MAINUI=1：用 minicard-mainui 的桌面卡片页替换 P0 样张
    mainui: bool,
    mainui_state: minicard_mainui::MainState,
    mainui_data: minicard_mainui::PreviewData,
    screen_done: bool,
    /// MC_KEEP_EDIT=1：EDIT 保持到 18s（外部 IME 手打/截图用）
    keep_edit: bool,
}

/// 设置页字体：从 exe 同级的 `fonts/` 读 MiSans 三档真字面；缺失就返回 None（回落到雅黑）。
fn load_misans_engine() -> Option<TextEngine> {
    let dir = std::env::current_exe().ok()?.parent()?.join("fonts");
    let paths = [
        dir.join("MiSans-Regular.ttf"),
        dir.join("MiSans-Medium.ttf"),
        dir.join("MiSans-Semibold.ttf"),
    ];
    if !paths.iter().all(|p| p.exists()) {
        return None;
    }
    let refs: Vec<&std::path::Path> = paths.iter().map(|p| p.as_path()).collect();
    TextEngine::new_weights(&refs, "MiSans").ok()
}

impl App {
    fn log(&self, s: &str) {
        self.log.line(s);
    }

    fn paint(&mut self, dump: Option<PathBuf>) {
        let t = Instant::now();
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            self.log(&format!(
                "首帧绘制开始（窗口建立后 {:.1} ms）",
                t0_elapsed_ms()
            ));
        }
        self.gfx.dump = dump;
        let mut hits: Vec<Hit> = Vec::new();
        let r = self.paint_inner(&mut hits);
        self.hits = hits;
        self.gfx.dump = None;
        if let Err(e) = r {
            self.log(&format!("paint ERR {e:?}"));
        }
        self.frame_count += 1;
        self.last_paint_ms = t.elapsed().as_secs_f32() * 1000.0;
    }

    /// 验收用（`MC_MAINUI_SHOTS=<目录>`）：窗口显示**之前**，把标题栏三键 hover 与
    /// 卡堆滑动逐个状态直接落盘。不弹窗、不动鼠标 —— 正在用电脑的人不会被打断。
    ///
    /// 依赖：`desk::anim_reset()` 之后第一帧的补间「首见即终值」，所以 hover / 静止
    /// 位置是终态；滑动中途靠真等 190ms（轨道补间是时间轴，不是帧数）。
    fn mainui_shots(&mut self, dir: &std::path::Path) {
        use minicard_mainui::desk;
        if std::fs::create_dir_all(dir).is_err() {
            self.log("MC_MAINUI_SHOTS：建目录失败");
            return;
        }
        let shot = |app: &mut Self, name: &str| {
            app.paint(Some(dir.join(format!("{name}.bgra"))));
        };
        // 与真实桌面页一致的计数/开关（demo 有 8 张卡）。
        self.mainui_state.cards_on_desk = self.mainui_data.cards.len();
        self.mainui_state.show_on_desk = !self.mainui_data.cards.is_empty();
        // 1) 标题栏三键：同一套几何，只有关闭键是红底白叉。
        for (id, name) in [
            (desk::ID_TB_MIN, "tb-min"),
            (desk::ID_TB_MAX, "tb-max"),
            (desk::ID_TB_CLOSE, "tb-close"),
        ] {
            self.mainui_state.hover = Some(id);
            desk::anim_reset();
            shot(self, name);
        }
        self.mainui_state.hover = None;
        desk::anim_reset();
        shot(self, "tb-rest");
        // 2) 卡堆：静止第 0 张 → 滑向第 1 张的中途 → 静止第 1 张。
        self.mainui_state.selected_card = 0;
        self.mainui_data.select(0);
        desk::anim_reset();
        shot(self, "deck-0");
        self.mainui_state.selected_card = 1;
        self.mainui_data.select(1);
        self.paint(None); // 起跑
        std::thread::sleep(std::time::Duration::from_millis(190));
        shot(self, "deck-mid");
        std::thread::sleep(std::time::Duration::from_millis(520));
        shot(self, "deck-1");
        self.mainui_state.selected_card = 0;
        self.mainui_data.select(0);
        desk::anim_reset();
        self.log(&format!("MC_MAINUI_SHOTS 已落盘：{}", dir.display()));
    }

    fn paint_inner(&self, hits: &mut Vec<Hit>) -> Result<()> {        let g = &self.gfx;
        let (w, h) = (g.w, g.h);
        g.begin()?;

        if self.mainui {
            // 与正式主窗一致：整窗 18px 圆角靠几何遮罩裁出来（正式版在 native_main 里
            // `gfx.push_clip()`；spike 以前没裁，标题栏关闭键的 hover 底会画出方角）。
            g.push_clip()?;
            let mut ui_hits = minicard_ui::HitTable::default();
            let painted = minicard_mainui::desk::paint_body(
                g,
                &self.te,
                &self.settings_te,
                &self.mainui_state,
                &self.mainui_data,
                &mut ui_hits,
                minicard_mainui::desk::Anim::done(&self.mainui_state),
            );
            g.pop_clip();
            painted?;
            // 把 minicard-ui 的命中表接进 spike 的点击分发（P1 证明：绘制与命中同源）
            for h in ui_hits.hits() {
                hits.push(Hit {
                    id: h.id,
                    rect: rect(h.rect.x, h.rect.y, h.rect.w, h.rect.h),
                    clip: h.clip.map(|c| rect(c.x, c.y, c.w, c.h)),
                    z: h.z,
                });
            }
            g.end()?;
            return Ok(());
        }

        // 窗底 + 18px 圆角
        set_c(g, BG)?;
        g.fill_round(rect(0.0, 0.0, w, h), RADIUS)?;

        // 左侧 rail
        set_c(g, RAIL)?;
        g.fill_round(rect(0.0, 0.0, RAIL_W, h), RADIUS)?;
        set_c(g, RAIL)?;
        g.fill_round(rect(RAIL_W - 8.0, 0.0, 8.0, h), 0.0)?;
        set_c(g, LINE)?;
        g.fill_round(rect(RAIL_W - 1.0, 0.0, 1.0, h), 0.0)?;

        // logo
        set_c(g, PANEL)?;
        g.fill_round(rect(17.0, 13.0, 30.0, 30.0), 7.0)?;
        set_c(g, (21, 24, 29))?;
        g.stroke_round(rect(17.5, 13.5, 29.0, 29.0), 7.0, 3.0)?;
        set_c(g, ACCENT)?;
        g.fill_round(rect(33.0, 29.0, 14.0, 14.0), 4.0)?;

        // nav（5 个）+ 选中白底
        let nav_y0 = 63.0;
        let nav_step = 45.0;
        let sel = 0usize;
        let pill_y = nav_y0 + sel as f32 * nav_step + 10.0;
        set_c(g, (255, 255, 255))?;
        g.fill_round(rect(12.0, pill_y, 40.0, 40.0), 10.0)?;
        set_c(g, (225, 225, 230))?;
        g.stroke_round(rect(12.0, pill_y, 40.0, 40.0), 10.0, 1.0)?;
        for i in 0..5usize {
            let y = nav_y0 + i as f32 * nav_step;
            let hot = self.hover == Some(ID_NAV0 + i as u32);
            if hot && i != sel {
                set_c(g, (228, 230, 234))?;
                g.fill_round(rect(12.0, y, 40.0, 40.0), 10.0)?;
            }
            hits.push(Hit {
                id: ID_NAV0 + i as u32,
                rect: rect(12.0, y, 40.0, 40.0),
                clip: None,
                z: i as u32,
            });
            let col = if i == sel {
                ACCENT_STRONG
            } else {
                (113, 117, 126)
            };
            draw_nav_icon(g, i, 22.0, y + 10.0, col)?;
        }
        // 版本号
        text(
            g,
            &self.te,
            "0.1.5",
            11.0,
            16.0,
            400,
            8.0,
            h - 22.0,
            RAIL_W - 12.0,
            16.0,
            (95, 99, 107),
        )?;

        // 主区：右上三键
        let bx = w - 144.0;
        let min_hot = self.hover == Some(ID_TB_MIN);
        let max_hot = self.hover == Some(ID_TB_MAX);
        let close_hot = self.hover == Some(ID_TB_CLOSE);
        if min_hot || max_hot {
            set_c(g, (228, 230, 234))?;
            g.fill_round(rect(bx, 0.0, 96.0, TOP_H), 0.0)?;
        }
        if close_hot {
            set_c(g, (192, 57, 47))?;
            g.fill_round(rect(bx + 96.0, 0.0, 48.0, TOP_H), 0.0)?;
        }
        draw_icon_minus(g, bx + 17.0, 10.0, min_hot, (124, 131, 140))?;
        draw_icon_square(g, bx + 65.0, 10.0, max_hot, (124, 131, 140))?;
        draw_icon_x(g, bx + 113.0, 10.0, close_hot)?;
        for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
            hits.push(Hit {
                id: *id,
                rect: rect(bx + i as f32 * 48.0, 0.0, 48.0, TOP_H),
                clip: None,
                z: 100 + i as u32,
            });
        }

        // 内容：标题 + 副标题
        text(
            g,
            &self.te,
            "桌面卡片",
            20.0,
            28.0,
            600,
            84.0,
            50.0,
            260.0,
            28.0,
            FG,
        )?;
        text(
            g,
            &self.te,
            "9 张在桌面 · 当前编辑：性能监控",
            14.5,
            21.0,
            500,
            84.0,
            78.0,
            420.0,
            21.0,
            MUTED,
        )?;

        // 文字样本（S5）：13.5 / 12.5 / 11.5 三档
        set_c(g, PANEL)?;
        g.fill_round(rect(72.0, 108.0, 520.0, 76.0), 10.0)?;
        set_c(g, LINE)?;
        g.stroke_round(rect(72.0, 108.0, 520.0, 76.0), 10.0, 1.0)?;
        text(
            g,
            &self.te,
            "13.5px 正文：点一张卡，或在左边直接上下滚",
            13.5,
            20.0,
            400,
            84.0,
            118.0,
            496.0,
            20.0,
            FG,
        )?;
        text(
            g,
            &self.te,
            "12.5px 次级：CPU 32% · 内存 61% · GPU 18%",
            12.5,
            18.0,
            400,
            84.0,
            140.0,
            496.0,
            18.0,
            MUTED,
        )?;
        text(
            g,
            &self.te,
            "11.5px 最小：桌面卡片 · 卡片库 · Dock · 外观 · 设置",
            11.5,
            17.0,
            400,
            84.0,
            160.0,
            496.0,
            17.0,
            MUTED2,
        )?;

        // 预览舞台 + 1.4× 假卡（S3：变换 + 圆角裁剪）
        set_c(g, STAGE_A)?;
        g.fill_round(rect(72.0, 190.0, 360.0, 176.0), 12.0)?;
        set_c(g, STAGE_B)?;
        g.fill_round(rect(72.0, 334.0, 360.0, 32.0), 12.0)?;
        let (cx, cy) = (96.0, 198.0);
        g.set_anim_transform((0.0, 0.0), 1.4, 0.0, (cx, cy));
        g.push_clip_round(rect(0.0, 0.0, 240.0, 120.0), 16.0)?;
        // 真卡：perf 的 paint_body（P0 证明「卡渲染器可嵌进主界面一帧」）
        // 预览没有壁纸玻璃：先铺卡面深底，和 card.html?wall=0 的观感一致。
        set_c(g, DARK_CARD)?;
        g.fill_round(rect(0.0, 0.0, 240.0, 120.0), 16.0)?;
        let t = PerfTokens::perf(240.0, 120.0);
        let pal = Palette::new(0.0, false);
        let rows = [
            PerfRow {
                label: "CPU".into(),
                text: "32%".into(),
                pct: Some(32.0),
            },
            PerfRow {
                label: "RAM".into(),
                text: "61%".into(),
                pct: Some(61.0),
            },
            PerfRow {
                label: "GPU".into(),
                text: "18%".into(),
                pct: Some(18.0),
            },
        ];
        perf_paint_body(g, &self.te, &pal, &t, &rows, None, false)?;
        g.pop_clip_round();
        g.reset_transform();

        // 输入框 + 开关 + 滑条（S1 用输入框；其余是控件外观样张）
        set_c(g, PANEL)?;
        g.fill_round(self.field_rect, 7.0)?;
        set_c(g, LINE)?;
        g.stroke_round(self.field_rect, 7.0, 1.0)?;
        let shown = if self.field_text.is_empty() {
            "搜索卡片…"
        } else {
            &self.field_text
        };
        let col = if self.field_text.is_empty() {
            MUTED2
        } else {
            FG
        };
        text(
            g,
            &self.te,
            shown,
            13.5,
            20.0,
            400,
            self.field_rect.left + 9.0,
            self.field_rect.top + 6.0,
            self.field_rect.right - self.field_rect.left - 16.0,
            20.0,
            col,
        )?;
        hits.push(Hit {
            id: ID_FIELD,
            rect: self.field_rect,
            clip: None,
            z: 200,
        });

        let sw = rect(472.0, 200.0, 38.0, 20.0);
        set_c(g, ACCENT)?;
        g.fill_round(sw, 10.0)?;
        set_c(g, PANEL)?;
        g.fill_round(rect(sw.right - 17.0, sw.top + 2.0, 16.0, 16.0), 8.0)?;
        text(
            g,
            &self.te,
            "显示在桌面",
            13.0,
            18.0,
            400,
            520.0,
            201.0,
            120.0,
            18.0,
            MUTED,
        )?;
        hits.push(Hit {
            id: ID_SWITCH,
            rect: rect(472.0, 195.0, 180.0, 30.0),
            clip: None,
            z: 201,
        });

        // 滑条（track + fill + thumb）
        let rg = rect(472.0, 250.0, 220.0, 4.0);
        set_c(g, (227, 231, 236))?;
        g.fill_round(rg, 2.0)?;
        set_c(g, ACCENT)?;
        g.fill_round(rect(rg.left, rg.top, 88.0, 4.0), 2.0)?;
        set_c(g, PANEL)?;
        g.fill_round(rect(rg.left + 80.0, rg.top - 5.5, 15.0, 15.0), 7.5)?;
        set_c(g, (201, 207, 216))?;
        g.stroke_round(rect(rg.left + 80.0, rg.top - 5.5, 15.0, 15.0), 7.5, 1.0)?;
        text(
            g,
            &self.te,
            "白纱厚度  30",
            13.0,
            18.0,
            400,
            472.0,
            264.0,
            220.0,
            18.0,
            MUTED,
        )?;
        hits.push(Hit {
            id: ID_RANGE,
            rect: rect(472.0, 244.0, 220.0, 30.0),
            clip: None,
            z: 202,
        });

        // 滚动列表（S4）：20 行，视口 220，滚动条
        let vp = rect(72.0, 400.0, 680.0, 220.0);
        set_c(g, PANEL)?;
        g.fill_round(vp, 10.0)?;
        set_c(g, LINE)?;
        g.stroke_round(vp, 10.0, 1.0)?;
        g.push_clip_round(vp, 10.0)?;
        let row_h = 34.0;
        let content_h = row_h * 20.0;
        let max_scroll = (content_h - vp.bottom + vp.top).max(0.0);
        let scroll = self.scroll.clamp(0.0, max_scroll);
        for i in 0..20usize {
            let y = vp.top + i as f32 * row_h - scroll;
            if y + row_h < vp.top || y > vp.bottom {
                continue;
            }
            let hot = self.hover == Some(ID_ROW0 + i as u32);
            if hot {
                set_c(g, (245, 246, 248))?;
                g.fill_round(rect(vp.left, y, vp.right - vp.left, row_h), 0.0)?;
            }
            set_c(g, LINE_SOFT)?;
            g.fill_round(
                rect(
                    vp.left + 12.0,
                    y + row_h - 1.0,
                    vp.right - vp.left - 24.0,
                    1.0,
                ),
                0.0,
            )?;
            text(
                g,
                &self.te,
                &format!("第 {} 行 · 卡片条目", i + 1),
                13.0,
                18.0,
                400,
                vp.left + 14.0,
                y + 8.0,
                vp.right - vp.left - 110.0,
                18.0,
                if hot { FG } else { MUTED },
            )?;
            // S1：行内「改」按钮 → 打开 EDIT；用来验滚动时浮窗跟随/滚出关闭
            let br = row_edit_rect(i, scroll);
            set_c(g, (245, 246, 248))?;
            g.fill_round(br, 6.0)?;
            set_c(g, LINE)?;
            g.stroke_round(br, 6.0, 1.0)?;
            text(
                g,
                &self.te,
                "改",
                12.0,
                16.0,
                500,
                br.left + 12.0,
                br.top + 3.0,
                20.0,
                16.0,
                MUTED,
            )?;
            hits.push(Hit {
                id: ID_ROW_EDIT0 + i as u32,
                rect: br,
                clip: Some(vp),
                z: 800 + i as u32,
            });
            hits.push(Hit {
                id: ID_ROW0 + i as u32,
                rect: rect(vp.left, y, vp.right - vp.left - 10.0, row_h),
                clip: Some(vp),
                z: 300 + i as u32,
            });
        }
        g.pop_clip_round();
        // 滚动条
        let sb = rect(vp.right - 6.0, vp.top + 4.0, 4.0, vp.bottom - vp.top - 8.0);
        set_c(g, (231, 234, 238))?;
        g.fill_round(sb, 2.0)?;
        let thumb_h = (sb.bottom - sb.top) * (vp.bottom - vp.top) / content_h;
        let thumb_y =
            sb.top + (self.scroll / max_scroll.max(1.0)) * ((sb.bottom - sb.top) - thumb_h);
        set_c(g, (213, 216, 222))?;
        g.fill_round(rect(sb.left - 1.0, thumb_y, 6.0, thumb_h.max(18.0)), 3.0)?;
        hits.push(Hit {
            id: ID_SCROLL,
            rect: rect(sb.left - 4.0, sb.top, 12.0, sb.bottom - sb.top),
            clip: None,
            z: 350,
        });

        // 弹窗打开时不再画提示（会和列表行叠字；P0 只看浮窗本身）
        g.end()?;
        Ok(())
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<u32> {
        self.hits
            .iter()
            .filter(|h| contains(&h.rect, x, y) && h.clip.map_or(true, |c| contains(&c, x, y)))
            .max_by_key(|h| h.z)
            .map(|h| h.id)
    }

    fn assert_hits(&mut self) {
        let mut pass = 0u32;
        let mut total = 0u32;
        let w = self.gfx.w;
        for scroll in [0.0f32, 170.0, 300.0] {
            self.scroll = scroll;
            self.paint(None);
            // 每行取中心；如果行在视口内，hit 必须是它（或更上层元素）
            for i in 0..20usize {
                let y = 400.0 + i as f32 * 34.0 - scroll + 17.0;
                if y < 400.0 || y > 620.0 {
                    continue;
                }
                total += 1;
                let got = self.hit_at(200.0, y);
                if got == Some(ID_ROW0 + i as u32) {
                    pass += 1;
                }
            }
            // 固定控件
            for (x, y, want) in [
                (32.0, 83.0, ID_NAV0),
                (32.0, 128.0, ID_NAV0 + 1),
                (w - 120.0, 15.0, ID_TB_MIN),
                (w - 24.0, 15.0, ID_TB_CLOSE),
                (500.0, 300.0, ID_FIELD),
            ] {
                total += 1;
                let got = self.hit_at(x, y);
                if got == Some(want) {
                    pass += 1;
                }
            }
        }
        self.hit_checks += total;
        self.hit_pass += pass;
        self.log(&format!("S4 命中断言：{pass}/{total} PASS（3 档滚动）"));
    }

    fn resize_gfx(&mut self, w_px: u32, h_px: u32) -> bool {
        let dpi = self.dpi;
        let t = Instant::now();
        match self.gfx.resize(w_px, h_px, dpi) {
            Ok(()) => {
                self.resize_ms = t.elapsed().as_secs_f32() * 1000.0;
                self.log(&format!(
                    "Gfx::resize {}×{}px @{}dpi：{:.1} ms",
                    w_px, h_px, dpi, self.resize_ms
                ));
                true
            }
            Err(e) => {
                self.log(&format!("Gfx::resize 失败：{e:?}"));
                false
            }
        }
    }

    fn open_edit(&mut self, hwnd: HWND, row: Option<usize>) -> Result<()> {
        if self.edit.is_some() {
            return Ok(());
        }
        let field = self.edit_rect;
        let mut tl = POINT {
            x: field.left.round() as i32,
            y: field.top.round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(hwnd, &mut tl);
        };
        let (x, y) = (tl.x + 1, tl.y + 1);
        let (w, h) = (
            (field.right - field.left).round() as i32 - 2,
            (field.bottom - field.top).round() as i32 - 2,
        );
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(None)?.into() };
        let app_ptr = self as *mut App as isize;
        let popup = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("MiniCardUiSpikeEdit"),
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
            )?
        };
        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
                    | WINDOW_STYLE(ES_LEFT as u32),
                0,
                0,
                w,
                h,
                Some(popup),
                None,
                Some(hinst),
                None,
            )?
        };
        let dpi = self.dpi;
        let font = unsafe {
            CreateFontW(
                -((13.5 * dpi / 96.0).round() as i32),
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
            )
        };
        let brush = unsafe { CreateSolidBrush(COLORREF(0x00FF_FFFF)) };
        unsafe {
            let _ = SendMessageW(
                edit,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            if !self.field_text.is_empty() {
                let wide: Vec<u16> = self
                    .field_text
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                SetWindowTextW(edit, PCWSTR(wide.as_ptr()))?;
            }
            let _ = SendMessageW(
                edit,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(0x0008_0008)),
            );
            let _ = SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let _ = SetWindowRgn(
                popup,
                Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, 7, 7)),
                true,
            );
            SetWindowLongPtrW(popup, GWLP_USERDATA, app_ptr);
            SetWindowLongPtrW(edit, GWLP_USERDATA, app_ptr);
            let _ = SetWindowSubclass(edit, Some(edit_subclass), 1, app_ptr as usize);
        }
        self.edit = Some(Edit {
            popup,
            edit,
            font,
            brush,
            field_id: ID_FIELD,
            row,
        });
        unsafe {
            let _ = ShowWindow(popup, SW_SHOW);
            let _ = SetForegroundWindow(popup);
            let _ = SetFocus(Some(edit));
        }
        let ime = unsafe { ImmGetContext(edit) };
        let (ime_open, conv, sentence) = unsafe {
            let open = ImmGetOpenStatus(ime).as_bool();
            let (mut c, mut s) = (IME_CONVERSION_MODE(0), IME_SENTENCE_MODE(0));
            let _ = ImmGetConversionStatus(ime, Some(&mut c), Some(&mut s));
            let hkl = GetKeyboardLayout(0);
            let mut name = [0u16; 64];
            let n = ImmGetDescriptionW(hkl, Some(&mut name));
            let desc = String::from_utf16_lossy(&name[..n as usize]);
            (open, c.0, format!("{s:?} hkl={hkl:?} desc={desc:?}"))
        };
        self.log(&format!(
            "S1 EDIT 浮窗：popup={:?} edit={:?} pos=({x},{y},{w},{h}) 焦点={} ImmGetContext={} open={} conv=0x{:04X} {}",
            popup,
            edit,
            unsafe { GetFocus() == edit },
            if ime.is_invalid() { "null" } else { "non-null" },
            ime_open,
            conv,
            sentence
        ));
        self.paint(None);
        Ok(())
    }

    /// 主窗移动/缩放时把 EDIT 浮窗重新贴到字段上（P0 S1 的「跟手」）。
    fn open_mainui_edit(&mut self, hwnd: HWND, target: u32, initial: &str, rect: D2D_RECT_F) {
        self.field_text = initial.to_string();
        self.edit_rect = rect;
        if let Err(e) = self.open_edit(hwnd, None) {
            self.log(&format!("P1 打开 EDIT 失败：{e:?}"));
            return;
        }
        if let Some(ed) = &mut self.edit {
            ed.field_id = target;
        }
    }

    fn persist_state(&self) {
        if !self.mainui || std::env::var("MC_STATE_WRITE").as_deref() != Ok("1") {
            return;
        }
        let mut cfg = minicard_core::config::Config::load();
        self.mainui_state.apply_to_config(&mut cfg);
        match cfg.save() {
            Ok(()) => self.log(&format!(
                "P1 config 写回：accent={:?} dock={} size={} gap={} city={}",
                self.mainui_state.accent,
                self.mainui_state.dock_enabled,
                self.mainui_state.dock_size,
                self.mainui_state.gap,
                self.mainui_state.city
            )),
            Err(e) => self.log(&format!("P1 config 写回失败：{e}")),
        }
    }

    fn reposition_edit(&self, hwnd: HWND) {
        let Some(e) = &self.edit else { return };
        if unsafe { IsIconic(hwnd).as_bool() } {
            return; // 最小化时 WM_MOVE 是 -32000 图标位，别把浮窗甩到屏幕外
        }
        let mut tl = POINT {
            x: self.edit_rect.left.round() as i32,
            y: self.edit_rect.top.round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(hwnd, &mut tl);
        }
        let w = (self.edit_rect.right - self.edit_rect.left).round() as i32 - 2;
        let h = (self.edit_rect.bottom - self.edit_rect.top).round() as i32 - 2;
        unsafe {
            let _ = SetWindowPos(
                e.popup,
                None,
                tl.x + 1,
                tl.y + 1,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.log(&format!(
            "S1 浮窗跟随窗口移动：({},{},{w},{h})",
            tl.x + 1,
            tl.y + 1
        ));
    }

    fn close_edit(&mut self, commit: bool) {
        let Some(e) = self.edit.take() else { return };
        if commit {
            let n = unsafe { GetWindowTextLengthW(e.edit) };
            let mut buf = vec![0u16; n as usize + 1];
            unsafe {
                let _ = GetWindowTextW(e.edit, &mut buf);
            }
            let text = String::from_utf16_lossy(&buf[..n as usize]);
            match e.field_id {
                ID_MAINUI_SEARCH => {
                    if !text.is_empty() {
                        self.mainui_state.search_query = text.clone();
                    }
                    self.log(&format!("P1 EDIT 提交：搜索={text:?}"));
                }
                ID_MAINUI_CITY => {
                    if !text.is_empty() {
                        self.mainui_state.city_input = text.clone();
                        self.mainui_state.city = text.clone();
                    }
                    self.log(&format!("P1 EDIT 提交：城市={text:?}"));
                }
                _ => {
                    self.field_text = text.clone();
                    self.log(&format!("S1 提交：field_text={:?}", self.field_text));
                }
            }
        } else {
            self.log("S1 取消：field_text 不变");
        }
        unsafe {
            let _ = DestroyWindow(e.popup);
            let _ = DeleteObject(e.font.into());
            let _ = DeleteObject(e.brush.into());
        }
        self.paint(None);
    }

    fn tick(&mut self, hwnd: HWND, elapsed: Duration) {
        let ms = elapsed.as_millis() as u64;
        if !self.first_frame_logged {
            self.paint(None);
        }
        if ms >= 500 && !self.sampling && self.frame_times.is_empty() {
            self.sampling = true;
            self.last_frame = Instant::now();
            self.log("S2 60 帧采样开始（timer queue 16ms）");
        }
        if ms >= 300 && self.frame_times.is_empty() {
            self.log(&format!(
                "S2 首帧后：frames={} 进程启动 {:.0} ms，窗口可见={} 前景={} 任务栏样式={}",
                self.frame_count,
                t0_elapsed_ms(),
                unsafe { IsWindowVisible(hwnd).as_bool() },
                unsafe { GetForegroundWindow() == hwnd },
                unsafe { (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_APPWINDOW.0) != 0 }
            ));
            self.paint(None);
            self.paint(Some(self.out.join("first.bgra")));
            self.log("S2 已落盘 first.bgra");
        }
        if ms >= 1200 && !self.resize_done && !self.mainui {
            self.resize_done = true;
            let dpi = self.dpi;
            let nw = (860.0 * dpi / 96.0).round() as i32;
            let nh = (600.0 * dpi / 96.0).round() as i32;
            unsafe {
                let _ = SetWindowPos(hwnd, None, 200, 140, nw, nh, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let ok = self.resize_gfx(nw as u32, nh as u32);
            self.log(&format!("S2 缩放到 860×600：gfx_rebuilt={ok}"));
            self.paint(None);
            self.paint(Some(self.out.join("resize.bgra")));
        }
        if ms >= 2200 && !self.scroll_done && !self.mainui {
            self.scroll_done = true;
            self.assert_hits();
            self.scroll = 300.0;
            self.paint(None);
            self.paint(Some(self.out.join("scroll.bgra")));
            self.log("S4 已滚到 300，落盘 scroll.bgra");
        }
        if ms >= 2600
            && !self.edit_done
            && !self.mainui
            && std::env::var("MC_NO_AUTO_EDIT").is_err()
        {
            self.edit_done = true;
            self.edit_rect = self.field_rect;
            if let Err(e) = self.open_edit(hwnd, None) {
                self.log(&format!("S1 打开 EDIT 失败：{e:?}"));
            }
        }
        if ms >= 5200 && !self.screen_done {
            self.screen_done = true;
            if self.edit.is_some() {
                self.log("S1 截图点：EDIT 仍打开");
            } else {
                self.log("S1 截图点：EDIT 已关闭");
            }
        }
        if ms >= 9000 && !self.keep_edit && self.edit.is_some() {
            self.close_edit(true);
        }
        if ms >= 18000 && self.keep_edit && self.edit.is_some() {
            self.close_edit(true);
        }
        if ms >= 9500 && !self.minimize_done && !self.mainui {
            self.minimize_done = true;
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            self.log(&format!("S2 最小化：IsIconic={}", unsafe {
                IsIconic(hwnd).as_bool()
            }));
        }
        if ms >= 10500 && !self.restore_done && !self.mainui {
            self.restore_done = true;
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            self.log(&format!(
                "S2 还原：IsIconic={} visible={}",
                unsafe { IsIconic(hwnd).as_bool() },
                unsafe { IsWindowVisible(hwnd).as_bool() }
            ));
            self.paint(None);
            self.paint(Some(self.out.join("restore.bgra")));
        }
        if ms >= 12000 && !self.keep_edit {
            self.quit = true;
        }
        if ms >= 20000 && self.keep_edit {
            self.quit = true;
        }
        if let Some(t) = self.exit_after {
            if Instant::now() >= t {
                self.quit = true;
            }
        }
    }
}

fn set_c(g: &Gfx, c: Rgb) -> Result<()> {
    g.set_color(srgb8(c.0, c.1, c.2))
}

fn rect(l: f32, t: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: l,
        top: t,
        right: l + w,
        bottom: t + h,
    }
}

#[allow(clippy::too_many_arguments)]
fn text(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    line: f32,
    weight: u16,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Rgb,
) -> Result<()> {
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = weight;
    let c = srgb8(color.0, color.1, color.2);
    draw_text(g, &spec, x, y, w, h, Mode::Clip, c, te)?;
    // S5 扫档：2× SS 降采样掉墨 → 用极轻的双描边补墨（只小字；默认关）
    let (off, a) = *EMBOLD.get_or_init(|| {
        let off = std::env::var("MC_EMBOLD_OFF")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        let a = std::env::var("MC_EMBOLD_A")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        (off, a)
    });
    if size <= 15.5 && off > 0.0 && a > 0.0 {
        let mut c2 = c;
        c2.a = a;
        draw_text(g, &spec, x + off, y, w, h, Mode::Clip, c2, te)?;
        draw_text(g, &spec, x - off, y, w, h, Mode::Clip, c2, te)?;
    }
    Ok(())
}

static EMBOLD: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();

fn line(g: &Gfx, pts: &[(f32, f32)], width: f32, color: Rgb) -> Result<()> {
    let p = McPath::polyline(pts);
    set_c(g, color)?;
    stroke_path(g, &p, width, true)
}

fn draw_nav_icon(g: &Gfx, i: usize, x: f32, y: f32, color: Rgb) -> Result<()> {
    match i {
        0 => {
            set_c(g, color)?;
            g.stroke_round(rect(x, y + 1.0, 20.0, 15.0), 2.0, 1.7)?;
            line(g, &[(x + 6.0, y + 20.0), (x + 14.0, y + 20.0)], 1.7, color)?;
            line(g, &[(x + 10.0, y + 16.0), (x + 10.0, y + 20.0)], 1.7, color)?;
        }
        1 => {
            set_c(g, color)?;
            for (dx, dy) in [(0.0, 0.0), (10.5, 0.0), (0.0, 10.5), (10.5, 10.5)] {
                g.stroke_round(rect(x + dx, y + dy, 8.5, 8.5), 1.6, 1.7)?;
            }
        }
        2 => {
            set_c(g, color)?;
            g.stroke_round(rect(x, y + 6.0, 20.0, 9.0), 2.2, 1.7)?;
            for dx in [4.0, 9.0, 14.0] {
                g.fill_round(rect(x + dx, y + 9.5, 2.1, 2.1), 1.05)?;
            }
        }
        3 => {
            set_c(g, color)?;
            g.stroke_round(rect(x, y, 20.0, 20.0), 10.0, 1.7)?;
            g.fill_round(rect(x + 10.0, y, 10.0, 20.0), 10.0)?;
        }
        _ => {
            set_c(g, color)?;
            g.stroke_round(rect(x + 4.0, y + 4.0, 12.0, 12.0), 6.0, 1.7)?;
            for (a, b) in [
                ((x + 10.0, y + 1.0), (x + 10.0, y + 4.0)),
                ((x + 10.0, y + 16.0), (x + 10.0, y + 19.0)),
                ((x + 1.0, y + 10.0), (x + 4.0, y + 10.0)),
                ((x + 16.0, y + 10.0), (x + 19.0, y + 10.0)),
                ((x + 3.0, y + 3.0), (x + 5.0, y + 5.0)),
                ((x + 15.0, y + 15.0), (x + 17.0, y + 17.0)),
            ] {
                line(g, &[a, b], 1.7, color)?;
            }
        }
    }
    Ok(())
}

fn draw_icon_minus(g: &Gfx, x: f32, y: f32, hot: bool, color: Rgb) -> Result<()> {
    line(
        g,
        &[(x, y + 6.0), (x + 12.0, y + 6.0)],
        1.6,
        if hot { FG } else { color },
    )
}
fn draw_icon_square(g: &Gfx, x: f32, y: f32, hot: bool, color: Rgb) -> Result<()> {
    set_c(g, if hot { FG } else { color })?;
    g.stroke_round(rect(x, y, 12.0, 12.0), 1.5, 1.6)
}
fn draw_icon_x(g: &Gfx, x: f32, y: f32, hot: bool) -> Result<()> {
    let c = if hot {
        (255, 255, 255)
    } else {
        (124, 131, 140)
    };
    line(g, &[(x, y), (x + 12.0, y + 12.0)], 1.6, c)?;
    line(g, &[(x + 12.0, y), (x, y + 12.0)], 1.6, c)
}

// ───────────────────────────── 编辑框子类：IME 日志 ─────────────────────────────
unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let app = &mut *(data as *mut App);
    match msg {
        WM_IME_SETCONTEXT
        | WM_IME_STARTCOMPOSITION
        | WM_IME_COMPOSITION
        | WM_IME_ENDCOMPOSITION
        | WM_IME_NOTIFY
        | WM_IME_REQUEST
        | WM_IME_CHAR => {
            if msg != WM_IME_SETCONTEXT && msg != WM_IME_NOTIFY {
                app.log(&format!("IME msg=0x{msg:04X} wp={:?} lp={:?}", wp.0, lp.0));
            }
        }
        WM_CHAR => {
            let ch = wp.0 as u32;
            if ch >= 0x20 && ch != 0x7f {
                app.log(&format!(
                    "WM_CHAR U+{ch:04X} '{}'",
                    char::from_u32(ch).unwrap_or('?')
                ));
            }
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u32;
            if vk == VK_ESCAPE.0 as u32 || vk == VK_RETURN.0 as u32 || vk == VK_TAB.0 as u32 {
                app.log(&format!("S1 EDIT 按键 VK=0x{vk:02X}"));
                unsafe {
                    if let Ok(parent) = GetParent(hwnd) {
                        let _ = PostMessageW(
                            Some(parent),
                            WM_APP_CLOSE_EDIT,
                            WPARAM(vk as usize),
                            LPARAM(if vk == VK_ESCAPE.0 as u32 { 0 } else { 1 }),
                        );
                    }
                }
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            unsafe {
                let _ = SetCursor(Some(LoadCursorW(None, IDC_IBEAM).unwrap_or_default()));
            }
            return LRESULT(1);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn edit_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app_ptr = || GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    match msg {
        WM_CTLCOLOREDIT => {
            let p = app_ptr();
            if p.is_null() {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let app = &*p;
            let hdc = HDC(lp.0 as *mut core::ffi::c_void);
            SetTextColor(hdc, COLORREF(0x0027201C));
            SetBkColor(hdc, COLORREF(0x00FF_FFFF));
            if let Some(e) = &app.edit {
                return LRESULT(e.brush.0 as isize);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_COMMAND => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                let code = ((wp.0 >> 16) & 0xffff) as u16;
                if code as u32 == EN_CHANGE {
                    if let Some(e) = &app.edit {
                        let n = GetWindowTextLengthW(e.edit);
                        let mut buf = vec![0u16; n as usize + 1];
                        let _ = GetWindowTextW(e.edit, &mut buf);
                        let s = String::from_utf16_lossy(&buf[..n as usize]);
                        match e.field_id {
                            ID_MAINUI_SEARCH => app.mainui_state.search_query = s.clone(),
                            ID_MAINUI_CITY => {
                                app.mainui_state.city_input = s.clone();
                                app.mainui_state.city = s.clone();
                            }
                            _ => {}
                        }
                        app.log(&format!("S1 EN_CHANGE：{s:?}"));
                        app.paint(None);
                    }
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xffff) == WA_INACTIVE as usize {
                let p = app_ptr();
                if !p.is_null() {
                    let app = &*p;
                    let fg = GetForegroundWindow();
                    // 只要不是自己（或自己的子窗）拿到前台，就提交关闭
                    // MC_KEEP_EDIT=1 是取证模式：屏蔽「失活自动提交」，方便外部打 IME/截图
                    if !app.keep_edit && fg != hwnd && GetAncestor(fg, GA_ROOT) != hwnd {
                        app.log("S1 EDIT 失活 → 请求提交");
                        if let Ok(parent) = GetParent(hwnd) {
                            let _ =
                                PostMessageW(Some(parent), WM_APP_CLOSE_EDIT, WPARAM(0), LPARAM(1));
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let brush = CreateSolidBrush(COLORREF(0x00FF_FFFF));
            FillRect(hdc, &r, brush);
            let _ = DeleteObject(brush.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ───────────────────────────── 主窗 ─────────────────────────────
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app_ptr = || GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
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
            // 顶部 30 DIP 拖拽区（右侧三键除外）
            let top = wr.top + (TOP_H * dpi / 96.0).round() as i32;
            if pt.y < top && pt.x < wr.right - (144.0 * dpi / 96.0).round() as i32 {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            mmi.ptMinTrackSize.x = (760.0 * dpi / 96.0).round() as i32;
            mmi.ptMinTrackSize.y = (520.0 * dpi / 96.0).round() as i32;
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &*p;
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let dpi = app.dpi;
                let x = pt.x as f32 * 96.0 / dpi;
                let y = pt.y as f32 * 96.0 / dpi;
                let id = app.hit_at(x, y);
                let hand = id.map_or(false, |v| {
                    (ID_NAV0..=ID_NAV0 + 4).contains(&v)
                        || (ID_TB_MIN..=ID_TB_CLOSE).contains(&v)
                        || (ID_ROW0..=ID_ROW0 + 19).contains(&v)
                        || v == ID_SCROLL
                        || v == ID_SWITCH
                        || v == ID_RANGE
                });
                let cursor = if id == Some(ID_FIELD) {
                    LoadCursorW(None, IDC_IBEAM)
                } else if hand {
                    LoadCursorW(None, IDC_HAND)
                } else {
                    LoadCursorW(None, IDC_ARROW)
                };
                if let Ok(c) = cursor {
                    let _ = SetCursor(Some(c));
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEMOVE => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                let dpi = app.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                let id = app.hit_at(x, y);
                if app.pressed == Some(ID_SCROLL) {
                    // 拖动滚动条
                    let vp_h = 220.0f32;
                    let content_h = 34.0 * 20.0;
                    let max_scroll = (content_h - vp_h).max(0.0);
                    app.scroll = ((y - 400.0) / vp_h * max_scroll).clamp(0.0, max_scroll);
                    app.paint(None);
                } else if id != app.hover {
                    app.hover = id;
                    if app.mainui {
                        app.mainui_state.hover = id;
                    }
                    app.paint(None);
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                if app.hover.is_some() {
                    app.hover = None;
                    app.paint(None);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                let dpi = app.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                let id = app.hit_at(x, y);
                app.pressed = id;
                let _ = SetCapture(hwnd);
                app.log(&format!("点击 ({x:.0},{y:.0}) hit={id:?}"));
                match id {
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::desk::ID_NAV0
                                ..=minicard_mainui::desk::ID_NAV0 + 4)
                                .contains(&v) =>
                    {
                        app.mainui_state.page = match v - minicard_mainui::desk::ID_NAV0 {
                            0 => minicard_mainui::Page::Desk,
                            1 => minicard_mainui::Page::Lib,
                            2 => minicard_mainui::Page::Dock,
                            3 => minicard_mainui::Page::Appearance,
                            _ => minicard_mainui::Page::Settings,
                        };
                        app.log(&format!("P1 导航：page={:?}", app.mainui_state.page));
                        if app.mainui_state.page == minicard_mainui::Page::Settings {
                            let max = (792.0f32 + 16.0 - (app.gfx.h - 30.0)).max(0.0);
                            app.mainui_state.settings_scroll =
                                app.mainui_state.settings_scroll.clamp(0.0, max);
                        }
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::desk::ID_SHOW => {
                        app.mainui_state.show_on_desk = !app.mainui_state.show_on_desk;
                        app.log(&format!(
                            "P1 开关：显示在桌面={}",
                            app.mainui_state.show_on_desk
                        ));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::desk::ID_PIN => {
                        app.mainui_state.pin = !app.mainui_state.pin;
                        app.log(&format!("P1 开关：固定位置={}", app.mainui_state.pin));
                        app.paint(None);
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::desk::ID_RATE0
                                ..=minicard_mainui::desk::ID_RATE0 + 2)
                                .contains(&v) =>
                    {
                        app.mainui_state.rate_secs =
                            (v - minicard_mainui::desk::ID_RATE0 + 1) as u32;
                        app.log(&format!("P1 刷新间隔={}s", app.mainui_state.rate_secs));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::library::ID_SEARCH => {
                        let initial = app.mainui_state.search_query.clone();
                        app.open_mainui_edit(
                            hwnd,
                            ID_MAINUI_SEARCH,
                            &initial,
                            rect(774.0, 39.9, 190.0, 32.0),
                        );
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::library::ID_TILE0
                                ..=minicard_mainui::library::ID_TILE0 + 8)
                                .contains(&v) =>
                    {
                        app.log(&format!(
                            "P1 卡片库：点 tile {}",
                            v - minicard_mainui::library::ID_TILE0
                        ));
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::library::ID_REMOVE0
                                ..=minicard_mainui::library::ID_REMOVE0 + 8)
                                .contains(&v) =>
                    {
                        app.log(&format!(
                            "P1 卡片库：点移除 {}",
                            v - minicard_mainui::library::ID_REMOVE0
                        ));
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::desk::ID_CHIP0
                                ..=minicard_mainui::desk::ID_CHIP0 + 8)
                                .contains(&v) =>
                    {
                        let idx = (v - minicard_mainui::desk::ID_CHIP0) as usize;
                        app.mainui_state.selected_card = idx;
                        app.mainui_data.select(idx);
                        app.mainui_state.x = app
                            .mainui_data
                            .selected_card()
                            .map(|c| c.pos[0] as i32)
                            .unwrap_or(0);
                        app.mainui_state.y = app
                            .mainui_data
                            .selected_card()
                            .map(|c| c.pos[1] as i32)
                            .unwrap_or(0);
                        app.log(&format!("P1 选卡：{idx}"));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::appearance::ID_THEME_LIGHT => {
                        app.mainui_state.theme_dark = false;
                        app.log("P1 外观：文字颜色=浅色");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::appearance::ID_THEME_DARK => {
                        app.mainui_state.theme_dark = true;
                        app.log("P1 外观：文字颜色=深色");
                        app.paint(None);
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::appearance::ID_SW0
                                ..=minicard_mainui::appearance::ID_SW0 + 8)
                                .contains(&v) =>
                    {
                        let i = v - minicard_mainui::appearance::ID_SW0;
                        app.mainui_state.accent = minicard_mainui::appearance::swatch(i);
                        app.log(&format!("P1 外观：强调色[{i}]"));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::appearance::ID_RESET_ACCENT => {
                        app.mainui_state.accent = [241, 151, 194];
                        app.log("P1 外观：重置强调色");
                        app.paint(None);
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::appearance::ID_THICKNESS
                                ..=minicard_mainui::appearance::ID_BLUR)
                                .contains(&v) =>
                    {
                        app.log("P1 外观：点玻璃滑杆（拖动逻辑待接）");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_Z_DESKTOP => {
                        app.mainui_state.z_desktop = true;
                        app.log("P1 设置：层级=桌面层");
                        app.paint(None);
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::settings::ID_Z_NORMAL
                                ..=minicard_mainui::settings::ID_Z_TOP)
                                .contains(&v) =>
                    {
                        app.mainui_state.z_desktop = false;
                        app.log("P1 设置：层级=常规/置顶");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::appearance::ID_RESET_GLASS => {
                        app.mainui_state.glass_thickness = 45;
                        app.mainui_state.glass_blur = 5;
                        app.log("P1 外观：重置玻璃");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_UPDATE_AUTO => {
                        app.mainui_state.update_auto = !app.mainui_state.update_auto;
                        app.log(&format!(
                            "P1 设置：自动更新={}",
                            app.mainui_state.update_auto
                        ));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_UPDATE_CHECK => {
                        app.log("P1 设置：检查更新");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_AUTOSTART => {
                        app.mainui_state.autostart = !app.mainui_state.autostart;
                        app.log(&format!("P1 设置：自启={}", app.mainui_state.autostart));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_CLOSE_TRAY => {
                        app.mainui_state.close_to_tray = true;
                        app.log("P1 设置：关闭=隐藏到托盘");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_CLOSE_QUIT => {
                        app.mainui_state.close_to_tray = false;
                        app.log("P1 设置：关闭=退出程序");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_NOTIFY => {
                        app.mainui_state.notify = !app.mainui_state.notify;
                        app.log(&format!("P1 设置：通知={}", app.mainui_state.notify));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_NOTIFY_BODY => {
                        app.mainui_state.notify_body = !app.mainui_state.notify_body;
                        app.log(&format!(
                            "P1 设置：显示正文={}",
                            app.mainui_state.notify_body
                        ));
                        app.paint(None);
                    }
                    Some(v)
                        if app.mainui
                            && (minicard_mainui::settings::ID_PERAPP1
                                ..=minicard_mainui::settings::ID_PERAPP3)
                                .contains(&v) =>
                    {
                        app.mainui_state.notify_per_app =
                            v - minicard_mainui::settings::ID_PERAPP1 + 1;
                        app.log(&format!(
                            "P1 设置：每应用={}",
                            app.mainui_state.notify_per_app
                        ));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_HOTKEY => {
                        app.mainui_state.hotkey = !app.mainui_state.hotkey;
                        app.log(&format!("P1 设置：全局热键={}", app.mainui_state.hotkey));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_CITY_SEARCH => {
                        app.log("P1 设置：搜索城市");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_CITY_AUTO => {
                        app.log("P1 设置：自动检测城市");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_CITY_INPUT => {
                        let initial = app.mainui_state.city_input.clone();
                        app.open_mainui_edit(
                            hwnd,
                            ID_MAINUI_CITY,
                            &initial,
                            rect(624.0, 547.0, 160.0, 32.0),
                        );
                    }
                    Some(v) if app.mainui && v == minicard_mainui::settings::ID_HOTKEY_RESET => {
                        app.log("P1 设置：重新录制热键");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_DOCK_ADD => {
                        app.log("P1 Dock：点添加应用");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_ENABLE => {
                        app.mainui_state.dock_enabled = !app.mainui_state.dock_enabled;
                        app.log(&format!("P1 Dock：启用={}", app.mainui_state.dock_enabled));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_PIN => {
                        app.mainui_state.dock_pin = !app.mainui_state.dock_pin;
                        app.log(&format!("P1 Dock：固定={}", app.mainui_state.dock_pin));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_LAYER_TOP => {
                        app.mainui_state.dock_layer_top = true;
                        app.log("P1 Dock：层级=置顶");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_LAYER_DESK => {
                        app.mainui_state.dock_layer_top = false;
                        app.log("P1 Dock：层级=桌面层");
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_HIDE_ICONS => {
                        app.mainui_state.dock_hide_icons = !app.mainui_state.dock_hide_icons;
                        app.log(&format!(
                            "P1 Dock：隐藏桌面图标={}",
                            app.mainui_state.dock_hide_icons
                        ));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_NOTIFY => {
                        app.mainui_state.dock_notify = !app.mainui_state.dock_notify;
                        app.log(&format!(
                            "P1 Dock：通知融合={}",
                            app.mainui_state.dock_notify
                        ));
                        app.paint(None);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::dock::ID_ROW0 => {
                        app.log("P1 Dock：点应用行");
                    }
                    Some(v) if app.mainui && v == minicard_mainui::desk::ID_TB_MIN => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    Some(v) if app.mainui && v == minicard_mainui::desk::ID_TB_MAX => {
                        let z = IsZoomed(hwnd).as_bool();
                        let _ = ShowWindow(hwnd, if z { SW_RESTORE } else { SW_MAXIMIZE });
                    }
                    Some(v) if app.mainui && v == minicard_mainui::desk::ID_TB_CLOSE => {
                        let _ = DestroyWindow(hwnd);
                    }
                    Some(ID_TB_MIN) => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    Some(ID_TB_MAX) => {
                        let z = IsZoomed(hwnd).as_bool();
                        let _ = ShowWindow(hwnd, if z { SW_RESTORE } else { SW_MAXIMIZE });
                    }
                    Some(ID_TB_CLOSE) => {
                        let _ = DestroyWindow(hwnd);
                    }
                    Some(v) if (ID_ROW_EDIT0..=ID_ROW_EDIT0 + 19).contains(&v) => {
                        let i = (v - ID_ROW_EDIT0) as usize;
                        let scroll = app.scroll.clamp(0.0, 460.0);
                        app.edit_rect = row_edit_field_rect(i, scroll);
                        app.log(&format!("S1 行内改：row={i} scroll={scroll:.0}"));
                        if let Err(e) = app.open_edit(hwnd, Some(i)) {
                            app.log(&format!("打开行内 EDIT 失败：{e:?}"));
                        }
                    }
                    Some(ID_FIELD) => {
                        app.edit_rect = app.field_rect;
                        if let Err(e) = app.open_edit(hwnd, None) {
                            app.log(&format!("打开 EDIT 失败：{e:?}"));
                        }
                    }
                    _ => {}
                }
                app.persist_state();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                app.pressed = None;
                app.scroll_drag = None;
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                if app.mainui && app.mainui_state.page == minicard_mainui::Page::Settings {
                    let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32;
                    let max = (792.0f32 + 16.0 - (app.gfx.h - 30.0)).max(0.0);
                    app.mainui_state.settings_scroll =
                        (app.mainui_state.settings_scroll - delta / 120.0 * 40.0).clamp(0.0, max);
                    app.log(&format!(
                        "P1 设置滚动：{}",
                        app.mainui_state.settings_scroll
                    ));
                    app.paint(None);
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let dpi = app.dpi;
                let x = pt.x as f32 * 96.0 / dpi;
                let y = pt.y as f32 * 96.0 / dpi;
                if x >= 72.0 && x <= 752.0 && y >= 400.0 && y <= 620.0 {
                    let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32;
                    app.scroll = (app.scroll - delta / 120.0 * 60.0).clamp(0.0, 460.0);
                    // S1：EDIT 挂在滚动行上时，跟随或滚出关闭
                    if let Some(row) = app.edit.as_ref().and_then(|e| e.row) {
                        let vp = rect(72.0, 400.0, 680.0, 220.0);
                        let ry = vp.top + row as f32 * 34.0 - app.scroll;
                        if ry < vp.top || ry + 34.0 > vp.bottom {
                            app.log(&format!(
                                "S1 行滚出视口 → 关闭：row={row} scroll={:.0}",
                                app.scroll
                            ));
                            app.close_edit(false);
                        } else {
                            app.edit_rect = row_edit_field_rect(row, app.scroll);
                            app.reposition_edit(hwnd);
                            app.log(&format!(
                                "S1 滚动跟随：row={row} scroll={:.0} popup=({:.0},{:.0})",
                                app.scroll, app.edit_rect.left, app.edit_rect.top
                            ));
                        }
                    }
                    app.paint(None);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let p = app_ptr();
            if !p.is_null() && wp.0 as u32 == VK_F12.0 as u32 {
                let app = &mut *p;
                let path = app.out.join(format!("manual-{}.bgra", app.frame_count));
                app.paint(Some(path));
                app.log("F12 落盘一帧");
            }
            LRESULT(0)
        }
        WM_APP_CLOSE_EDIT => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                app.close_edit(lp.0 != 0);
                app.paint(None);
                let _ = SetFocus(Some(hwnd));
            }
            LRESULT(0)
        }
        WM_MOVE => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                if app.edit.is_some() {
                    app.reposition_edit(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                // 最小化时 WM_SIZE 会给 109×28 这类坏尺寸；不能拿它 resize Gfx
                if unsafe { IsIconic(hwnd).as_bool() } {
                    return LRESULT(0);
                }
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let nw = (cr.right - cr.left).max(1) as u32;
                let nh = (cr.bottom - cr.top).max(1) as u32;
                if nw < 200 || nh < 150 {
                    return LRESULT(0);
                }
                if (app.gfx.w * app.dpi / 96.0 - nw as f32).abs() > 4.0
                    || (app.gfx.h * app.dpi / 96.0 - nh as f32).abs() > 4.0
                {
                    let _ = app.resize_gfx(nw, nh);
                    app.paint(None);
                }
            }
            LRESULT(0)
        }
        WM_APP_FRAME => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                let now = Instant::now();
                let dt = (now - app.last_frame).as_secs_f32() * 1000.0;
                app.last_frame = now;
                app.paint(None);
                if app.sampling {
                    app.frame_times.push(dt);
                    app.paint_ms.push(app.last_paint_ms);
                    if app.frame_times.len() >= 60 {
                        app.sampling = false;
                        FRAME_ON.store(false, Ordering::Relaxed);
                        let mut v = app.frame_times.clone();
                        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                        let mut pv = app.paint_ms.clone();
                        pv.sort_by(|a, b| a.partial_cmp(b).unwrap());
                        let p50 = v[v.len() / 2];
                        let p95 = v[((v.len() - 1) as f32 * 0.95) as usize];
                        let max = *v.last().unwrap();
                        let pp50 = pv[pv.len() / 2];
                        app.log(&format!(
                            "S2 timer-queue 16ms：帧间隔 p50={p50:.1} p95={p95:.1} max={max:.1} ms；绘制 p50={pp50:.1} ms"
                        ));
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                match wp.0 {
                    1 => {
                        let elapsed = std::time::Duration::from_millis(t0_elapsed_ms() as u64);
                        app.tick(hwnd, elapsed);
                        if app.quit {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let p = app_ptr();
            if !p.is_null() {
                let mut app = Box::from_raw(p);
                if let Some(e) = app.edit.take() {
                    let _ = DestroyWindow(e.popup);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(app);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ───────────────────────────── main ─────────────────────────────
fn main() -> Result<()> {
    let t0 = Instant::now();
    T0.set(t0).ok();
    let mut out = std::env::temp_dir().join("minicard-ui-spike");
    let mut exit_after: Option<Duration> = None;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--out" => {
                i += 1;
                if let Some(s) = argv.get(i) {
                    out = PathBuf::from(s);
                }
            }
            "--exit-after" => {
                i += 1;
                if let Some(s) = argv.get(i) {
                    exit_after = s.parse::<u64>().ok().map(Duration::from_millis);
                }
            }
            _ => {}
        }
        i += 1;
    }
    std::fs::create_dir_all(&out)?;
    let log_path = out.join("ui-spike.log");
    let _ = std::fs::remove_file(&log_path);
    let log = Log::new(log_path);
    log.line("P0 ui-spike 启动");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();

        let cls = w!("MiniCardUiSpike");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: cls,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        let wc2 = WNDCLASSW {
            lpfnWndProc: Some(edit_wndproc),
            hInstance: hinst,
            lpszClassName: w!("MiniCardUiSpikeEdit"),
            hCursor: LoadCursorW(None, IDC_IBEAM)?,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 || RegisterClassW(&wc2) == 0 {
            log.line("RegisterClassW 失败");
            return Err(windows::core::Error::from_thread());
        }

        let dpi = std::env::var("MC_DPI")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or_else(|| GetDpiForSystem().max(96) as f32)
            .max(96.0);
        let w_px = (WIN_W * dpi / 96.0).round() as i32;
        let h_px = (WIN_H * dpi / 96.0).round() as i32;
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            cls,
            w!("MiniCard · UI Spike"),
            WS_OVERLAPPEDWINDOW,
            180,
            120,
            w_px,
            h_px,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &1i32 as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let dpi = std::env::var("MC_DPI")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or_else(|| GetDpiForWindow(hwnd).max(96) as f32)
            .max(96.0);
        // S5 扫档：MC_SS=1 对比 1× 原生分辨率；默认 2×
        let ss = std::env::var("MC_SS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(2)
            .clamp(1, 4);
        // 必须先触发一次 WM_NCCALCSIZE（SWP_FRAMECHANGED），否则 GetClientRect 还是
        // 带系统边框的 976×633，Gfx 会按错误尺寸建表面（P0 S2 实测）。
        let _ = SetWindowPos(
            hwnd,
            None,
            180,
            120,
            w_px,
            h_px,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let (cw, ch) = (
            (cr.right - cr.left).max(1) as u32,
            (cr.bottom - cr.top).max(1) as u32,
        );
        let gfx = match Gfx::new_scaled(hwnd, cw, ch, dpi, RADIUS, ss) {
            Ok(g) => g,
            Err(e) => {
                log.line(&format!("Gfx 创建失败：{e:?}"));
                return Err(e);
            }
        };
        log.line(&format!(
            "窗口建立 + Gfx（{ss}× SS）：{:.1} ms；client {cw}×{ch}px @ {dpi}dpi",
            t0_elapsed_ms()
        ));
        let te = TextEngine::from_system("Microsoft YaHei")?;
        log.line("TextEngine::from_system(\"Microsoft YaHei\") 就绪");
        let settings_te = match load_misans_engine() {
            Some(t) => {
                log.line("设置页字体：MiSans Regular/Medium/Semibold 就绪");
                t
            }
            None => {
                log.line("设置页字体：fonts/ 缺失，回落雅黑");
                TextEngine::from_system("Microsoft YaHei")?
            }
        };
        let app = Box::new(App {
            gfx,
            te,
            settings_te,
            dpi,
            log,
            out: out.clone(),
            hover: None,
            pressed: None,
            hits: Vec::new(),
            scroll: 0.0,
            scroll_drag: None,
            field_text: String::new(),
            field_rect: rect(472.0, 292.0, 190.0, 32.0),
            edit_rect: rect(472.0, 292.0, 190.0, 32.0),
            edit: None,
            frame_count: 0,
            first_frame_logged: false,
            frame_times: Vec::new(),
            paint_ms: Vec::new(),
            last_paint_ms: 0.0,
            sampling: false,
            last_frame: Instant::now(),
            resize_ms: 0.0,
            minimize_done: false,
            restore_done: false,
            resize_done: false,
            scroll_done: false,
            edit_done: false,
            hit_checks: 0,
            hit_pass: 0,
            exit_after: exit_after.map(|d| Instant::now() + d),
            quit: false,
            screen_done: false,
            mainui: std::env::var("MC_MAINUI").is_ok(),
            mainui_state: if std::env::var("MC_STATE").as_deref() == Ok("config") {
                let cfg = minicard_core::config::Config::load();
                minicard_mainui::MainState::from_config(&cfg)
            } else {
                minicard_mainui::MainState::default()
            },
            mainui_data: minicard_mainui::PreviewData::demo(),
            keep_edit: std::env::var("MC_KEEP_EDIT").is_ok(),
        });
        let ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        // 主界面预览区现在直接露 WUC 背板：σ 跟外观页同一档，台架也要一致。
        if (*ptr).mainui {
            (*ptr)
                .gfx
                .set_backdrop_sigma((*ptr).mainui_state.glass_blur as f32);
        }
        if (*ptr).mainui && std::env::var("MC_STATE").as_deref() == Ok("config") {
            let s = &(*ptr).mainui_state;
            (*ptr).log(&format!(
                "P1 配置注入：cards={} accent={:?} theme_dark={} dock={} size={} gap={} city={}",
                s.cards_on_desk, s.accent, s.theme_dark, s.dock_enabled, s.dock_size, s.gap, s.city
            ));
        }
        (*ptr).paint(Some(out.join("first-frame.bgra")));
        if let Ok(dir) = std::env::var("MC_MAINUI_SHOTS") {
            (*ptr).mainui_shots(std::path::Path::new(&dir));
        }
        // MC_NO_SHOW=1：只画不弹窗（验收落盘用；不会抢走当前窗口的焦点）。
        if std::env::var("MC_NO_SHOW").is_err() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        let _ = SetTimer(Some(hwnd), 1, 100, None);
        let mut tq = HANDLE::default();
        FRAME_ON.store(true, Ordering::Relaxed);
        match CreateTimerQueueTimer(
            &mut tq,
            None,
            Some(frame_cb),
            Some(hwnd.0 as *mut core::ffi::c_void),
            16,
            16,
            WT_EXECUTEDEFAULT,
        ) {
            Ok(()) => log_line(&(*ptr).log, "已建 CreateTimerQueueTimer（16ms 帧消息）"),
            Err(e) => log_line(&(*ptr).log, &format!("timer queue 失败：{e:?}")),
        }
        log_line(&(*ptr).log, "已 ShowWindow + SetTimer(100ms timeline)");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn log_line(log: &Log, s: &str) {
    log.line(s);
}
