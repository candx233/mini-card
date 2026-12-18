//! Dock 音频面板（0.1.7 E 段，goal §4 E3）：点 Dock 音频格弹出的独立面板。
//!
//! 独立组件，不复用通知面板（那是固定 360×460 的专用窗、靠离开收起、没有滑条/列表）；
//! 这里只按同一套交互与材质口径自绘：深色/浅色跟 Dock 同一 Palette 与玻璃模式由
//! live 侧建窗时决定，本模块只管**布局、绘制、命中**三件纯函数。
//!
//! 内容：当前输出设备名 + 大号百分比、音量滑条（拖手柄/点轨道）+ 静音钮、
//! 输出/输入两组设备列表（当前默认打勾，点行切换；多于一屏时列表区滚动）。
//! 设备切换不可用（E0 决策的降级）时不画设备行，只留当前设备名与
//! 「打开系统声音设置」按钮（`ms-settings:sound`），滑条/静音仍可用。
//! V1 不做滚轮调音量：滚轮只滚列表。

use minicard_core::sysstatus::AudioState;
use minicard_draw::color::Palette;
use minicard_draw::layout::{TextSpec};
use minicard_draw::paint::{fill_path, fill_round, set_color, stroke_path, stroke_round};
use minicard_draw::path::Path;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

/// 面板固定宽（逻辑 px）。
pub const PANEL_W: f32 = 340.0;
/// 面板圆角（与通知/Dock 面板同口径）。
pub const RADIUS: f32 = 18.0;
const PAD: f32 = 16.0;
const ROW_H: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
/// 列表区一屏最多露几行（设备多于 5 个时滚动，goal E3）。
const VIEW_ROWS: usize = 5;
/// 滑条手柄圆心的两端内缩（手柄最大半径 9 + 1px 余量）：100% 时手柄边不撞右侧静音钮
/// （轨道右缘到钮左缘只有 8px 间距，用户实报撞框，2026-12-16）。
const THUMB_INSET: f32 = 10.0;
/// 滚动条手柄高下限（内容再长也不至于拖不动）。
const SCROLL_THUMB_MIN: f32 = 24.0;
/// 头部右侧音量百分比保留的固定宽度：按最宽的「100%」留足，不随读数长短抖动。
const HEADER_PCT_W: f32 = 80.0;
/// 设备名与百分比之间的最小安全间距。
const HEADER_GAP: f32 = 10.0;
/// 头部当前输出设备名的字号档：默认 16px，最长设备名按宽度逐档缩到 11px，
/// 仍放不下才末尾省略。宽度 = 面板宽 − 左右内边距 − 百分比保留区 − 间距。
pub const DEVICE_NAME_MAX_SIZE: f32 = 16.0;
pub const DEVICE_NAME_MIN_SIZE: f32 = 11.0;
const DEVICE_NAME_LINE_H: f32 = 22.0;
const DEVICE_NAME_WEIGHT: u16 = 600;
const HEADER_TEXT_TOP: f32 = 12.0;
pub const DEVICE_NAME_MAX_W: f32 = PANEL_W - 2.0 * PAD - HEADER_PCT_W - HEADER_GAP;

/// 滚轮目标的平滑趋近（live 每拍调用）：τ≈70ms 临界阻尼式趋近，无过冲、静止自动停。
/// `dt_s` 为帧间隔秒；返回新滚动量（已向 target 靠拢一拍）。
pub fn scroll_approach(cur: f32, target: f32, dt_s: f32) -> f32 {
    let dt = dt_s.clamp(0.0, 0.1);
    let k = 1.0 - (-dt / 0.07).exp();
    let next = cur + (target - cur) * k;
    if (target - next).abs() < 0.05 {
        target
    } else {
        next
    }
}

/// 滚动条拖动换算（纯函数）：从按下时 `(y0, scroll0)` 出发，指针走 `y − y0` 像素 →
/// 滚动量走同比例：`dy × scroll_max / 手柄行程`（行程 = 视口高 − 手柄高，即手柄在轨道里
/// 能走的距离）。全程连续线性、无吸附、无取整（「无极拖动」：拖 1px 就动 1px 对应的量，
/// 不等松手、不跳到整行）；拖出两端钳到 `[0, scroll_max]`。
/// 与绘制端互逆：[`Layout`] 按 `scroll` 把手柄放在 `top + scroll/scroll_max × 行程`，
/// 抓着手柄拖 `dy` 后手柄中心正好跟移 `dy`（单测里钉死这条）。
pub fn scrollbar_drag_scroll(
    scroll0: f32,
    y0: f32,
    y: f32,
    scroll_max: f32,
    view_h: f32,
    thumb_h: f32,
) -> f32 {
    let range = (view_h - thumb_h).max(1.0);
    (scroll0 + (y - y0) * (scroll_max / range)).clamp(0.0, scroll_max)
}

/// 按可用宽度给设备名挑字号（纯逻辑，宽度测量由调用方注入）：
/// 从 [`DEVICE_NAME_MAX_SIZE`] 往下半磅一档缩到 [`DEVICE_NAME_MIN_SIZE`]；
/// 先用「宽度 ∝ 字号」估一个候选档再逐档实测，最多十次测量。
/// 返回能放下（或已到最小档）的最大字号；最小档仍超宽时由绘制端末尾省略兜底。
pub fn fit_device_name_size(avail_w: f32, mut width_at: impl FnMut(f32) -> f32) -> f32 {
    if avail_w <= 0.0 {
        return DEVICE_NAME_MIN_SIZE;
    }
    let w_max = width_at(DEVICE_NAME_MAX_SIZE);
    if w_max <= avail_w {
        return DEVICE_NAME_MAX_SIZE;
    }
    // 半磅档位：估出来的字号向下取到 0.5 的整数倍，绝不比估算值更大（宁小勿撞）
    let est = (DEVICE_NAME_MAX_SIZE * avail_w / w_max.max(1.0)).clamp(DEVICE_NAME_MIN_SIZE, DEVICE_NAME_MAX_SIZE);
    let mut size = ((est * 2.0).floor() / 2.0).max(DEVICE_NAME_MIN_SIZE);
    loop {
        if width_at(size) <= avail_w || size <= DEVICE_NAME_MIN_SIZE + 0.001 {
            return size;
        }
        size = (size - 0.5).max(DEVICE_NAME_MIN_SIZE);
    }
}

/// 面板当前交互态（live 每帧喂进来；绘制只读不存）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hover {
    None,
    Slider,
    Mute,
    Settings,
    /// 右侧滚动条（手柄可拖、轨道可翻页，live 侧处理）
    Scrollbar,
    Row { is_input: bool, idx: usize },
}

/// 滚动条命中分发（live 侧按下时决定拖手柄还是翻页）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarHit {
    Thumb,
    PageUp,
    PageDown,
}

#[derive(Clone)]
pub struct Ui {
    pub hover: Hover,
    /// 滑条拖动中（手柄显示拖动值，松手以快照实际值为准）
    pub dragging: bool,
    pub drag_value: f32,
    /// 已发送、等待 worker 回读确认的音量：松手后的几毫秒里先按它画，
    /// 避免立刻退回旧快照让手柄/百分比「弹回去再跳回来」。
    pub pending_volume: Option<f32>,
    /// 静音钮的乐观态（None = 跟快照）：「点了没反应、要等一下才亮」时先按目标态画。
    pub muted_override: Option<bool>,
    /// 正在等 worker 确认的切换目标（行 id + 是否输入）：该行显示「切换中…」
    pub pending: Option<(bool, usize)>,
    /// 最近命令失败提示（worker 给的固定文案，如「切换失败」；成功命令后由 worker 清掉）
    pub error: Option<String>,
}

/// 一帧布局（全部是**窗内**逻辑坐标；行 rect 已扣滚动偏移）。
pub struct Layout {
    /// 面板高（宽恒 [`PANEL_W`]）
    pub h: f32,
    pub slider_track: D2D_RECT_F,
    pub mute_btn: D2D_RECT_F,
    /// 「打开系统声音设置」按钮（仅降级模式有）
    pub settings_btn: Option<D2D_RECT_F>,
    /// 输出/输入行：(下标, 已滚动后的 rect)；在 clip 外的行 rect 仍给出（命中先查 clip）
    pub out_rows: Vec<(usize, D2D_RECT_F)>,
    pub in_rows: Vec<(usize, D2D_RECT_F)>,
    /// 列表视口（绘制裁剪 + 命中先验范围）
    pub list_view: D2D_RECT_F,
    /// 滚动上限（内容高 − 视口高）
    pub scroll_max: f32,
    /// 当前滚动量（已钳位；行 rect 与标签坐标都由它推导，保证同源）
    pub scroll: f32,
    /// 滚动条手柄 rect（仅溢出时有；绘制与拖拽命中同源）
    pub scroll_thumb: Option<D2D_RECT_F>,
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

fn in_rect(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

impl Layout {
    /// 由当前快照算布局（纯函数）。`scroll` 会被钳到 [0, scroll_max]。
    pub fn compute(audio: &AudioState, scroll: f32) -> Self {
        let show_lists = audio.switch_supported;
        // 内容流：标签(18) + 行组标题与行… 高度先按未滚动内容算
        let mut content_h = 0.0f32;
        let n_out = if show_lists { audio.outputs.len() } else { 0 };
        let n_in = if show_lists { audio.inputs.len() } else { 0 };
        if show_lists {
            content_h += 18.0 + n_out as f32 * (ROW_H + ROW_GAP);
            if n_in > 0 {
                content_h += 8.0 + 18.0 + n_in as f32 * (ROW_H + ROW_GAP);
            }
        }
        let view_h = if show_lists {
            content_h.min(VIEW_ROWS as f32 * (ROW_H + ROW_GAP) + 18.0 + 26.0)
        } else {
            0.0
        };
        let scroll_max = (content_h - view_h).max(0.0);
        let scroll = scroll.clamp(0.0, scroll_max);

        let list_top = 104.0;
        let footer_h = if audio.switch_supported { 12.0 } else { 48.0 };
        let h = list_top + view_h + footer_h + PAD;

        let slider_track = rect(PAD, 58.0, PANEL_W - 2.0 * PAD - 40.0, 6.0);
        let mute_btn = rect(PANEL_W - PAD - 32.0, 45.0, 32.0, 32.0);
        let settings_btn = if audio.switch_supported {
            None
        } else {
            Some(rect(PAD, list_top + view_h + 4.0, PANEL_W - 2.0 * PAD, 32.0))
        };

        // 行 rect（内容坐标 → 扣滚动 → 落到视口内）
        let mut out_rows = Vec::new();
        let mut in_rows = Vec::new();
        if show_lists {
            let mut cy = list_top + 18.0 - scroll;
            for i in 0..n_out {
                out_rows.push((i, rect(PAD, cy, PANEL_W - 2.0 * PAD, ROW_H)));
                cy += ROW_H + ROW_GAP;
            }
            if n_in > 0 {
                cy += 8.0 + 18.0;
                for i in 0..n_in {
                    in_rows.push((i, rect(PAD, cy, PANEL_W - 2.0 * PAD, ROW_H)));
                    cy += ROW_H + ROW_GAP;
                }
            }
        }

        let scroll_thumb = if scroll_max > 0.0 && view_h > 0.0 {
            let th = (view_h * view_h / (view_h + scroll_max)).clamp(SCROLL_THUMB_MIN, view_h);
            let ty = list_top + scroll / scroll_max * (view_h - th);
            Some(rect(PANEL_W - 10.0, ty, 4.0, th))
        } else {
            None
        };

        Self {
            h,
            slider_track,
            mute_btn,
            settings_btn,
            out_rows,
            in_rows,
            list_view: rect(PAD, list_top, PANEL_W - 2.0 * PAD, view_h),
            scroll_max,
            scroll,
            scroll_thumb,
        }
    }

    /// 滑条命中 → 目标音量（0..1）；只认轨道上下 10px 带（手够得着又不误触行）。
    /// 映射与手柄位置同源（两端内缩 THUMB_INSET）：点轨道最右端即 100%，但手柄圆心
    /// 不越过内缩线，手柄边不撞右侧静音钮。
    pub fn slider_value_at(&self, x: f32, y: f32) -> Option<f32> {
        let t = self.slider_track;
        if y < t.top - 10.0 || y > t.bottom + 10.0 {
            return None;
        }
        // 横向限轨道 ±10：静音钮就在轨道右缘外 8px 处，不限横向会把点钮吃成拉满（2026-12-16 实报）
        if x < t.left - 10.0 || x > t.right + 10.0 {
            return None;
        }
        Some(self.slider_value_at_x(x))
    }

    /// 拖拽中的目标音量：只认横坐标，出轨道左右就钳到 0% / 100%。
    /// 拖动开始后不要求指针一直留在轨道上下 10px 的命中带里，也不因离开轨道而停更：
    /// 鼠标抓着圆点往上/下飘一点很常见，之前沿用 `slider_value_at` 会让音量在带上沿卡死。
    pub fn slider_value_at_x(&self, x: f32) -> f32 {
        let t = self.slider_track;
        let span = (t.right - t.left - 2.0 * THUMB_INSET).max(1.0);
        ((x - (t.left + THUMB_INSET)) / span).clamp(0.0, 1.0)
    }

    /// 手柄圆心 x（拖动值或快照值）；两端内缩，满档不撞钮。
    pub fn thumb_x(&self, v: f32) -> f32 {
        let t = self.slider_track;
        t.left + THUMB_INSET + (t.right - t.left - 2.0 * THUMB_INSET).max(1.0) * v.clamp(0.0, 1.0)
    }

    /// 鼠标在滚动条带上（手柄本体或轨道）：返回滚动条命中供 hover/拖拽分发。
    /// 带宽取 10px（x ≥ PANEL_W−14，含手柄本体 ± 左右余量），纵向限列表视口。
    pub fn scrollbar_at(&self, x: f32, y: f32) -> Option<ScrollbarHit> {
        if self.scroll_thumb.is_none() {
            return None;
        }
        let lv = self.list_view;
        if x < PANEL_W - 14.0 || y < lv.top || y > lv.bottom {
            return None;
        }
        let th = self.scroll_thumb.unwrap();
        if y >= th.top && y <= th.bottom {
            Some(ScrollbarHit::Thumb)
        } else if y < th.top {
            Some(ScrollbarHit::PageUp)
        } else {
            Some(ScrollbarHit::PageDown)
        }
    }

    pub fn row_at(&self, x: f32, y: f32) -> Option<(bool, usize)> {
        if !in_rect(&self.list_view, x, y) {
            return None;
        }
        for &(i, r) in &self.out_rows {
            if in_rect(&r, x, y) {
                return Some((false, i));
            }
        }
        for &(i, r) in &self.in_rows {
            if in_rect(&r, x, y) {
                return Some((true, i));
            }
        }
        None
    }

    pub fn mute_at(&self, x: f32, y: f32) -> bool {
        in_rect(&self.mute_btn, x, y)
    }

    pub fn settings_at(&self, x: f32, y: f32) -> bool {
        self.settings_btn.map(|r| in_rect(&r, x, y)).unwrap_or(false)
    }

    /// 统一 hover 判定（live 轮询光标时用，与三个具体判定同源）。
    /// 静音钮先于滑条：钮与滑条命中带在右缘外有 8px 交叠区，先判钮保证点/悬停都落到钮上。
    pub fn hover_at(&self, x: f32, y: f32) -> Hover {
        if self.mute_at(x, y) {
            return Hover::Mute;
        }
        if self.slider_value_at(x, y).is_some() {
            return Hover::Slider;
        }
        if self.settings_at(x, y) {
            return Hover::Settings;
        }
        if self.scrollbar_at(x, y).is_some() {
            return Hover::Scrollbar;
        }
        match self.row_at(x, y) {
            Some((is_input, idx)) => Hover::Row { is_input, idx },
            None => Hover::None,
        }
    }
}

fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

/// 头部右侧的大号百分比文案。静音只由喇叭叉号表达，**不改写音量值**：
/// 点静音后仍然显示原来的数字（例如 60%），不再变成「已静音」。
pub fn volume_label(volume: Option<f32>, muted: bool) -> String {
    let _ = muted;
    match volume {
        Some(v) => format!("{}%", (v.clamp(0.0, 1.0) * 100.0).round() as i32),
        None => "—".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn text_mode(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    lh: f32,
    weight: u16,
    x: f32,
    y: f32,
    w: f32,
    align: u8,
    color: D2D1_COLOR_F,
    mode: Mode,
) -> Result<()> {
    let spec = TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align,
        tabular: false,
        spacing_em: 0.0,
    };
    draw_text(g, &spec, x, y, w, lh, mode, color, te)
}

#[allow(clippy::too_many_arguments)]
fn text(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    lh: f32,
    weight: u16,
    x: f32,
    y: f32,
    w: f32,
    align: u8,
    color: D2D1_COLOR_F,
) -> Result<()> {
    text_mode(g, te, s, size, lh, weight, x, y, w, align, color, Mode::Clip)
}

/// 设备名在指定字号下的行盒（与绘制同源，便于量宽与算基线）。
fn device_name_spec(s: &str, size: f32) -> TextSpec {
    TextSpec {
        s: s.to_string(),
        size,
        line_h: DEVICE_NAME_LINE_H,
        weight: DEVICE_NAME_WEIGHT,
        wrap: false,
        align: 0,
        tabular: false,
        spacing_em: 0.0,
    }
}

/// 静音钮里的小喇叭：与 Dock 音频格共用 `glyphs::paint_audio_glyph` 同一份像素吸附画法。
fn paint_speaker_mini(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    volume: Option<f32>,
    muted: bool,
) -> Result<()> {
    crate::glyphs::paint_audio_glyph(g, pal, cx, cy, 19.0, volume, muted)
}

/// 画整面板（**含** begin/end，与 `dock::paint` 同一口径）。
pub fn paint(g: &Gfx, te: &TextEngine, pal: &Palette, audio: &AudioState, lay: &Layout, ui: &Ui) -> Result<()> {
    g.begin()?;
    let drawn = paint_inner(g, te, pal, audio, lay, ui);
    let ended = g.end();
    drawn?;
    ended?;
    Ok(())
}

fn paint_inner(g: &Gfx, te: &TextEngine, pal: &Palette, audio: &AudioState, lay: &Layout, ui: &Ui) -> Result<()> {
    let full = D2D_RECT_F { left: 0.0, top: 0.0, right: PANEL_W, bottom: lay.h };
    set_color(g, pal.veil)?;
    fill_round(g, full, RADIUS)?;

    let shown_v = if ui.dragging {
        Some(ui.drag_value)
    } else {
        ui.pending_volume.or(audio.volume)
    };
    let muted = ui.muted_override.unwrap_or(audio.muted);
    // 头部：当前输出设备名（左，字号放大到 16px 便于一眼看清当前设备）+ 大号百分比（右）。
    // 文字与分隔线都用卡片的调色板 token（fg / muted / border）：
    // 正文和百分比是 `fg`、小标题/忙碌提示是 `muted`，不再把 `fg` 调低透明度当次级文字，
    // 否则压在浅玻璃上对比度明显低于卡片。
    let pct = volume_label(shown_v, muted);
    text(g, te, &pct, 20.0, 26.0, 600, PANEL_W - PAD - HEADER_PCT_W, 10.0, HEADER_PCT_W, 1, pal.fg)?;
    // 设备名按长度自适应字号：在百分比保留区左侧的固定宽度里实测，从 16px 逐档缩到 11px；
    // 缩到最小仍放不下的超长名末尾省略，绝不画进右侧百分比区域。
    let dev_name = audio.out_name.as_deref().unwrap_or("输出设备");
    let name_size = fit_device_name_size(DEVICE_NAME_MAX_W, |size| {
        te.measure(&device_name_spec(dev_name, size), 0.0).0
    });
    // 缩字号时垫高行盒顶，让基线和小字号保持同一水平线，不随字号变化上下跳
    let baseline_at_max = te.ascent_of(&device_name_spec(dev_name, DEVICE_NAME_MAX_SIZE));
    let baseline_now = te.ascent_of(&device_name_spec(dev_name, name_size));
    let name_y = HEADER_TEXT_TOP + (baseline_at_max - baseline_now);
    text_mode(
        g, te, dev_name, name_size, DEVICE_NAME_LINE_H, DEVICE_NAME_WEIGHT,
        PAD, name_y, DEVICE_NAME_MAX_W, 0, pal.fg, Mode::Ellipsis,
    )?;
    if let Some(e) = &ui.error {
        text(g, te, e, 11.0, 15.0, 400, PAD, 35.0, 200.0, 0, pal.danger)?;
    }

    // 滑条：轨道底 + 已填段（强调色）+ 手柄（白芯描边）
    let t = lay.slider_track;
    let cy = (t.top + t.bottom) / 2.0;
    let thumb_x = lay.thumb_x(shown_v.unwrap_or(0.0));
    set_color(g, with_alpha(pal.fg, 0.18))?;
    fill_round(g, t, 3.0)?;
    if thumb_x > t.left {
        set_color(g, pal.accent)?;
        fill_round(g, rect(t.left, t.top, thumb_x - t.left, t.bottom - t.top), 3.0)?;
    }
    let tr = if ui.dragging || ui.hover == Hover::Slider { 9.0 } else { 8.0 };
    let thumb = Path::circle(thumb_x, cy, tr);
    set_color(g, pal.fill)?;
    fill_path(g, &thumb)?;
    set_color(g, with_alpha(pal.fg, 0.35))?;
    stroke_path(g, &thumb, 1.0, true)?;

    // 静音钮
    let mb = lay.mute_btn;
    let mb_hover = ui.hover == Hover::Mute;
    set_color(g, with_alpha(pal.fg, if mb_hover { 0.22 } else { 0.12 }))?;
    fill_round(g, mb, 9.0)?;
    set_color(g, with_alpha(pal.muted, if mb_hover { 0.7 } else { 0.45 }))?;
    stroke_round(g, mb, 9.0, 1.0)?;
    paint_speaker_mini(
        g,
        pal,
        (mb.left + mb.right) / 2.0,
        (mb.top + mb.bottom) / 2.0,
        shown_v,
        muted,
    )?;

    // 分隔线（有错误提示时错误行占位，避免两条文本撞在一起）
    // 与卡片内容分隔线同一口径：调色板 `border` 原样（fg 10% / 深字黑 10%），不再二次减淡。
    if ui.error.is_none() {
        set_color(g, pal.border)?;
        let line = Path::polyline(&[(PAD, 92.0), (PANEL_W - PAD, 92.0)]);
        stroke_path(g, &line, 1.0, false)?;
    }

    if audio.switch_supported {
        // 列表区（裁剪到视口；标签跟内容一起滚，坐标全部由 lay.scroll 推导）
        g.push_clip_round(lay.list_view, 0.0)?;
        let label_out_y = lay.list_view.top - lay.scroll;
        text(g, te, "输出设备", 11.0, 15.0, 400, PAD, label_out_y, 160.0, 0, pal.muted)?;
        paint_section_rows(g, te, pal, audio, lay, ui, false)?;
        if !audio.inputs.is_empty() {
            let label_in_y = label_out_y
                + 18.0
                + audio.outputs.len() as f32 * (ROW_H + ROW_GAP)
                + 8.0;
            text(g, te, "输入设备", 11.0, 15.0, 400, PAD, label_in_y, 160.0, 0, pal.muted)?;
            paint_section_rows(g, te, pal, audio, lay, ui, true)?;
        }
        g.pop_clip_round();
        // 滚动条手柄（仅溢出时；rect 由 Layout 同源给出，hover/拖动时提亮）
        if let Some(th) = lay.scroll_thumb {
            let hot = ui.hover == Hover::Scrollbar;
            set_color(g, with_alpha(pal.fg, if hot { 0.5 } else { 0.25 }))?;
            fill_round(g, th, 2.0)?;
        }
    } else {
        // 降级：只留当前设备名（在头部）+ 打开系统声音设置
        text(g, te, "切换设备请到系统设置里选择", 11.5, 16.0, 400, PAD, lay.list_view.top + 6.0, PANEL_W - 2.0 * PAD, 0, pal.muted)?;
        if let Some(b) = lay.settings_btn {
            let hot = ui.hover == Hover::Settings;
            set_color(g, with_alpha(pal.fg, if hot { 0.22 } else { 0.12 }))?;
            fill_round(g, b, 9.0)?;
            set_color(g, with_alpha(pal.muted, if hot { 0.7 } else { 0.45 }))?;
            stroke_round(g, b, 9.0, 1.0)?;
            text(g, te, "打开系统声音设置", 12.5, 18.0, 400, b.left, b.top + 7.0, b.right - b.left, 2, pal.fg)?;
        }
    }

    // 描边（与卡面同一口径，落整像素）
    set_color(g, pal.border)?;
    stroke_round(
        g,
        D2D_RECT_F { left: full.left + 0.5, top: full.top + 0.5, right: full.right - 0.5, bottom: full.bottom - 0.5 },
        (RADIUS - 0.5).max(0.0),
        1.0,
    )?;
    Ok(())
}

fn paint_section_rows(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    audio: &AudioState,
    lay: &Layout,
    ui: &Ui,
    is_input: bool,
) -> Result<()> {
    let (list, rows) = if is_input {
        (&audio.inputs, &lay.in_rows)
    } else {
        (&audio.outputs, &lay.out_rows)
    };
    for &(idx, r) in rows {
        let Some(ep) = list.get(idx) else { continue };
        let hot = ui.hover == Hover::Row { is_input, idx };
        let pending = ui.pending == Some((is_input, idx));
        if hot {
            set_color(g, with_alpha(pal.fg, 0.10))?;
            fill_round(g, r, 8.0)?;
        }
        text_mode(
            g, te, &ep.name, 12.5, 18.0, 400,
            r.left + 10.0, r.top + 5.0, r.right - r.left - 52.0, 0,
            pal.fg, Mode::Ellipsis,
        )?;
        if pending {
            text(g, te, "切换中…", 11.0, 15.0, 400, r.right - 84.0, r.top + 6.5, 74.0, 1, pal.muted)?;
        } else if ep.is_default {
            text(g, te, "✓", 13.0, 18.0, 400, r.right - 40.0, r.top + 5.0, 30.0, 2, pal.accent)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::sysstatus::{AudioEndpoint, AudioState};

    fn ep(name: &str, is_input: bool, is_default: bool) -> AudioEndpoint {
        AudioEndpoint {
            id: format!("id-{name}"),
            name: name.into(),
            is_input,
            is_default,
        }
    }

    fn audio_with(n_out: usize, n_in: usize, supported: bool) -> AudioState {
        let mut a = AudioState {
            switch_supported: supported,
            volume: Some(0.6),
            ..Default::default()
        };
        a.outputs = (0..n_out).map(|i| ep(&format!("输出{i}"), false, i == 0)).collect();
        a.inputs = (0..n_in).map(|i| ep(&format!("输入{i}"), true, i == 0)).collect();
        a
    }

    #[test]
    fn 高度随设备数增长且溢出可滚() {
        let small = Layout::compute(&audio_with(2, 1, true), 0.0);
        let big = Layout::compute(&audio_with(9, 4, true), 0.0);
        assert!(big.h > small.h, "设备多面板高不得更小");
        assert!(small.scroll_max <= 0.0, "一屏装得下不滚");
        assert!(big.scroll_max > 0.0, "13 个设备必须溢出（视口只露一屏）");
        // 一屏视口行数上限：视口高 ≤ 5 行 + 两标签
        assert!(big.list_view.bottom - big.list_view.top <= 5.0 * (ROW_H + ROW_GAP) + 18.0 + 26.0 + 0.01);
    }

    #[test]
    fn 静音仍显示原来的音量数字() {
        // 点静音只改变喇叭字形与系统静音态；右侧读数保持原数字，绝不改成「已静音」
        assert_eq!(volume_label(Some(0.6), false), "60%");
        assert_eq!(volume_label(Some(0.6), true), "60%");
        assert_eq!(volume_label(Some(1.0), true), "100%");
        assert_eq!(volume_label(Some(0.0), true), "0%");
        assert_eq!(volume_label(None, true), "—");
    }

    #[test]
    fn 设备名字号按可用宽度从小到大自适应() {
        // 设备名区右缘 = 百分比保留区左缘 − 间距：两段文字天生不相交
        assert_eq!(
            PAD + DEVICE_NAME_MAX_W + HEADER_GAP + HEADER_PCT_W,
            PANEL_W - PAD,
            "设备名区 + 间距 + 百分比区必须正好填满头部内宽"
        );
        assert!(HEADER_GAP >= 8.0, "两段文字之间至少留 8px 呼吸区");
        let avail = DEVICE_NAME_MAX_W;
        // 16px 量出来 160px：放得下就不缩字号
        assert_eq!(fit_device_name_size(avail, |s| s * 10.0), 16.0);
        // 16px 量出来 240px：按比例估 14.53 → 取半磅档 14.5（217.5px ≤ 218px）
        let fitted = fit_device_name_size(avail, |s| s * 15.0);
        assert!((fitted - 14.5).abs() < 1e-4, "应缩到 14.5px，实得 {fitted}");
        assert!(fitted * 15.0 <= avail + 0.001);
        // 超长名字等比缩到下限 11px；仍超宽由绘制端 Mode::Ellipsis 收尾
        assert_eq!(fit_device_name_size(avail, |s| s * 40.0), DEVICE_NAME_MIN_SIZE);
        // 宽度非线性（缩到某档突然变宽）：逐档实测兜底，最终一定落在能放下的最大档
        let chosen = fit_device_name_size(avail, |s| if s > 13.0 { s * 18.0 } else { s * 16.0 });
        assert!(chosen <= 13.0, "13px 以上实测都会超宽，应退回 13px 或更小：{chosen}");
        assert!(chosen * 16.0 <= avail + 0.001);
        assert_eq!(fit_device_name_size(0.0, |s| s), DEVICE_NAME_MIN_SIZE);
        assert_eq!(fit_device_name_size(-5.0, |s| s), DEVICE_NAME_MIN_SIZE);
    }

    #[test]
    fn 降级模式只有设置按钮没有行() {
        let lay = Layout::compute(&audio_with(3, 2, false), 0.0);
        assert!(lay.settings_btn.is_some());
        assert!(lay.out_rows.is_empty() && lay.in_rows.is_empty());
        assert_eq!(lay.scroll_max, 0.0);
        let some = Layout::compute(&audio_with(3, 2, true), 0.0);
        assert!(some.settings_btn.is_none());
    }

    #[test]
    fn 滑条值钳位与手柄同源() {
        let lay = Layout::compute(&audio_with(1, 0, true), 0.0);
        let t = lay.slider_track;
        assert_eq!(lay.slider_value_at(t.left, (t.top + t.bottom) / 2.0), Some(0.0));
        assert_eq!(lay.slider_value_at(t.right, (t.top + t.bottom) / 2.0), Some(1.0));
        assert_eq!(lay.slider_value_at(t.left - 5.0, (t.top + t.bottom) / 2.0), Some(0.0));
        assert_eq!(lay.slider_value_at(t.right + 5.0, (t.top + t.bottom) / 2.0), Some(1.0));
        assert_eq!(lay.slider_value_at(t.left - 50.0, (t.top + t.bottom) / 2.0), None, "轨道横向 ±10 之外不算滑条");
        assert_eq!(lay.slider_value_at(t.right + 50.0, (t.top + t.bottom) / 2.0), None);
        assert_eq!(lay.slider_value_at(t.left, t.top - 30.0), None, "轨道带之外不算滑条");
        assert!((lay.thumb_x(0.5) - (t.left + t.right) / 2.0).abs() < 0.01);
    }

    #[test]
    fn 拖动音量只跟横坐标走且出界钳位() {
        let lay = Layout::compute(&audio_with(1, 0, true), 0.0);
        let t = lay.slider_track;
        // 拖起来之后不依赖纵坐标：横向扫过轨道，对应值单调连续；左右出界钳到 0/1。
        assert_eq!(lay.slider_value_at_x(t.left - 80.0), 0.0);
        assert_eq!(lay.slider_value_at_x(t.right + 80.0), 1.0);
        let mut last = -1.0f32;
        for i in 0..=100 {
            let x = t.left + (t.right - t.left) * i as f32 / 100.0;
            let v = lay.slider_value_at_x(x);
            assert!(v >= last - 1e-6, "x={x} 往回跳：{v} < {last}");
            last = v;
        }
        // 命中带之外不算「点滑条」（竖滑仍不能误触），但拖动求值本身没有纵向门槛。
        let (tx, ty) = ((t.left + t.right) / 2.0, (t.top + t.bottom) / 2.0);
        assert_eq!(lay.slider_value_at(tx, ty), Some(lay.slider_value_at_x(tx)));
        assert_eq!(lay.slider_value_at(tx, ty + 80.0), None);
        assert!(lay.slider_value_at_x(tx) > 0.4 && lay.slider_value_at_x(tx) < 0.6);
    }

    #[test]
    fn 行命中跟滚动走且给30px命中() {
        let a = audio_with(8, 0, true);
        let l0 = Layout::compute(&a, 0.0);
        let (_, r0) = l0.out_rows[0];
        assert_eq!(l0.row_at((r0.left + r0.right) / 2.0, (r0.top + r0.bottom) / 2.0), Some((false, 0)));
        // 滚到底：首行被滚出视口，第 0 行命中应消失，末行可命中
        let lb = Layout::compute(&a, l0.scroll_max);
        let (_, rl) = lb.out_rows[7];
        assert_eq!(lb.row_at((rl.left + rl.right) / 2.0, (rl.top + rl.bottom) / 2.0), Some((false, 7)));
        let (_, r_first) = lb.out_rows[0];
        assert_eq!(lb.row_at((r_first.left + r_first.right) / 2.0, (r_first.top + r_first.bottom) / 2.0), None);
        // 滚动量钳位：传超大值等同 scroll_max
        let lz = Layout::compute(&a, 99999.0);
        assert_eq!(lz.out_rows[7].1.top, lb.out_rows[7].1.top);
    }

    #[test]
    fn 手柄满档不撞静音钮且映射同源() {
        let lay = Layout::compute(&audio_with(1, 0, true), 0.0);
        let t = lay.slider_track;
        // 100% 时手柄右缘（最大半径 9）不得越过静音钮左缘
        let edge = lay.thumb_x(1.0) + 9.0;
        assert!(edge <= lay.mute_btn.left, "手柄边 {edge} 不得撞钮左缘 {}", lay.mute_btn.left);
        // 0% 时手柄左缘不越出轨道左缘内缩线
        assert!(lay.thumb_x(0.0) - 9.0 >= t.left - 0.01);
        // 映射互逆：任意 x 命中值再算回手柄位置，误差 < 半像素
        for v in [0.0f32, 0.25, 0.5, 0.77, 1.0] {
            let x = lay.thumb_x(v);
            let back = lay.slider_value_at(x, (t.top + t.bottom) / 2.0).unwrap();
            assert!((back - v).abs() < 0.01, "v={v} back={back}");
        }
    }

    #[test]
    fn 静音钮优先于滑条命中() {
        // 钮与滑条带在右缘外交叠：钮心必须判 Mute 而非 Slider（点一下静音的前提）
        let lay = Layout::compute(&audio_with(1, 0, true), 0.0);
        let mb = lay.mute_btn;
        let (cx, cy) = ((mb.left + mb.right) / 2.0, (mb.top + mb.bottom) / 2.0);
        assert_eq!(lay.hover_at(cx, cy), Hover::Mute);
        assert_eq!(lay.slider_value_at(cx, cy), None, "钮心不得被吃成滑条");
        // 钮上方/下方不归滑条管也不误判（y 带外归 None）
        assert_eq!(lay.hover_at(cx, mb.top - 4.0), Hover::None);
    }

    #[test]
    fn 滚动条手柄随滚动移动且命中条带() {
        let a = audio_with(9, 4, true);
        let l0 = Layout::compute(&a, 0.0);
        let th0 = l0.scroll_thumb.expect("溢出时应有手柄");
        assert!((th0.top - l0.list_view.top).abs() < 0.01, "顶部时手柄贴顶");
        let lb = Layout::compute(&a, l0.scroll_max);
        let thb = lb.scroll_thumb.unwrap();
        assert!((thb.bottom - lb.list_view.bottom).abs() < 0.5, "滚到底手柄贴底");
        assert_eq!(lb.scrollbar_at(PANEL_W - 8.0, (thb.top + thb.bottom) / 2.0), Some(ScrollbarHit::Thumb));
        assert_eq!(lb.scrollbar_at(PANEL_W - 8.0, lb.list_view.top + 2.0), Some(ScrollbarHit::PageUp));
        assert_eq!(l0.scrollbar_at(100.0, (th0.top + th0.bottom) / 2.0), None, "条带以外不算滚动条");
    }

    #[test]
    fn 平滑滚动趋近无过冲() {
        let mut cur = 0.0f32;
        let target = 90.0f32;
        for _ in 0..120 {
            cur = scroll_approach(cur, target, 1.0 / 60.0);
            assert!(cur <= target + 0.001, "不得过冲：{cur}");
        }
        assert!((cur - target).abs() < 0.05, "120 帧后应到位：{cur}");
        // dt=0 不动；大 dt 钳位不跳变过头
        assert_eq!(scroll_approach(10.0, 90.0, 0.0), 10.0);
        let big = scroll_approach(0.0, 90.0, 5.0);
        assert!(big > 0.0 && big < 90.0, "钳位后单步不一步到位：{big}");
    }

    #[test]
    fn 滚动条拖动连续跟手且与手柄位置同源() {
        let a = audio_with(9, 4, true);
        let l0 = Layout::compute(&a, 0.0);
        let th0 = l0.scroll_thumb.expect("溢出时应有手柄");
        let vh = l0.list_view.bottom - l0.list_view.top;
        let th_h = th0.bottom - th0.top;
        // 抓在手柄上拖 dy：新滚动量应让手柄中心正好跟着下移 dy（无极、等比，
        // 与 Layout 的 scroll→thumb 互逆；1px 小步不吸附到整行）
        for dy in [1.0f32, 7.5, 40.0] {
            let s = scrollbar_drag_scroll(0.0, 100.0, 100.0 + dy, l0.scroll_max, vh, th_h);
            let l1 = Layout::compute(&a, s);
            let th1 = l1.scroll_thumb.unwrap();
            let moved = (th1.top + th1.bottom) / 2.0 - (th0.top + th0.bottom) / 2.0;
            assert!((moved - dy).abs() < 0.6, "dy={dy} 手柄中心实际移 {moved}");
        }
        // 两端钳位：拖出轨道就停在 0 / scroll_max，不越界
        assert_eq!(scrollbar_drag_scroll(0.0, 100.0, -500.0, l0.scroll_max, vh, th_h), 0.0);
        assert_eq!(
            scrollbar_drag_scroll(0.0, 100.0, 900.0, l0.scroll_max, vh, th_h),
            l0.scroll_max
        );
        // 1px 的增量是连续小步（不是 0、不是一格行高）
        let one = scrollbar_drag_scroll(10.0, 100.0, 101.0, l0.scroll_max, vh, th_h);
        let expect = 10.0 + l0.scroll_max / (vh - th_h).max(1.0);
        assert!((one - expect).abs() < 0.01, "1px 应走 {expect}：{one}");
    }

    #[test]
    fn 输入段出现在输出段之后() {
        let a = audio_with(2, 2, true);
        let lay = Layout::compute(&a, 0.0);
        assert_eq!(lay.in_rows.len(), 2);
        let (_, last_out) = lay.out_rows[1];
        let (_, first_in) = lay.in_rows[0];
        assert!(first_in.top > last_out.bottom, "输入行必须在输出行之下");
    }
}
