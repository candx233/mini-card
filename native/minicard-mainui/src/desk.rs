//! 桌面卡片页（P1 第一屏）。
//!
//! 几何取自 `docs/verify/mainui/rects-0.1.5.json`（992×670 客户区）：
//! rail 64、左栏 x=84 / 右栏 x=504、deck 400×526、页标题 24/32/400、副标题 14/20/400（Hint 档，docs/typography-system.md）。
//! 真实卡片预览复用 `minicard_cards::perf::paint_body`（P0 已验证），1.4×。
//!
//! 这个模块只画一帧，不 `g.begin()/end()`；命中表由 `HitTable` 带出。

use minicard_draw::color::srgb8;
use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two, Grad, Radial, Stop};
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use crate::data::PreviewData;
use crate::edit::EditTarget;
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::preview;
use crate::state::{MainState, Page, NAV_ITEMS};
use crate::theme;

// ─── 稳定 id（P1 的 hit 先用常量；以后由页面注册表发号）───
pub const ID_NAV0: u32 = 10;
pub const ID_CHIP0: u32 = 20;
pub const ID_CARD: u32 = 30;
pub const ID_SHOW: u32 = 40;
pub const ID_PIN: u32 = 41;
pub const ID_RATE0: u32 = 50;
/// 三档刷新间隔（秒）。绘制高亮、点击换算、落盘（`rate_secs * 1000`）共用这一张表。
pub const RATE_SECS: [u32; 3] = [1, 2, 5];
pub const ID_X: u32 = 60;
pub const ID_Y: u32 = 61;
pub const ID_GAP: u32 = 62;
pub const ID_LOCATE: u32 = 63;
pub const ID_TB_MIN: u32 = 210;
pub const ID_TB_MAX: u32 = 211;
pub const ID_TB_CLOSE: u32 = 212;

// ─── 卡堆（桌面卡片页的预览）几何 ───────────────────────────────────────────
/// 轨道步长（DIP）：WebView 版 `.slide` 264 + `.deck-track` gap 16 = 280。
pub const DECK_STEP: f32 = 280.0;
/// 非选中卡的减光幅度：WebView 版 `.slide:not(.on)` 的 opacity .42 → 1 − .58。
pub const DECK_DIM: f32 = 0.58;
/// 舞台上下渐隐高度：邻居在边上被吃掉，看起来才像一条能上下滚的轨道。
pub const DECK_FADE_H: f32 = 56.0;

/// 卡堆里第 `index` 张卡的纵向中心（未减卡片半高）：选中卡落在舞台正中，
/// 上下邻居各差整数个 [`DECK_STEP`]。
pub fn deck_slide_center(deck_center_y: f32, pos: f32, index: usize) -> f32 {
    deck_center_y + (index as f32 - pos) * DECK_STEP
}

/// 卡堆里第 `index` 张卡的不透明度：正中 1.0，相邻 0.42，再远不再更淡。
pub fn deck_slide_alpha(pos: f32, index: usize) -> f32 {
    1.0 - DECK_DIM * (index as f32 - pos).abs().clamp(0.0, 1.0)
}

// ─── 标题栏三键几何 ─────────────────────────────────────────────────────────
/// 三键每格宽度：满高、无缝相接（0.1.5 WebView 版 `.tb-btn` 同值）。
pub const TB_CELL_W: f32 = 48.0;
/// 三格高度 = 顶栏高度；hover 底靠整窗圆角裁出右上角。
pub const TB_CELL_H: f32 = 30.0;

/// 第 `i` 格（0=最小化，1=最大化，2=关闭）的左缘：三格右缘贴齐窗口，最后一格
/// 正好吃住右上角。
pub fn titlebar_cell_x(w: f32, i: usize) -> f32 {
    w - TB_CELL_W * (3 - i.clamp(0, 2)) as f32
}

/// 卡堆舞台（DIP）：`(x, y, w, h)`。滚轮命中 / 窗口位置都用这一份，别再各写一遍。
pub fn deck_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.x, 97.8, 400.0, 526.0)
}

type Rgb = (u8, u8, u8);

const BG: Rgb = (244, 245, 247);
const RAIL: Rgb = (236, 237, 239);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (238, 240, 243);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

// 排版：角色常量统一在 `theme::FS_* / LH_*`（见 docs/typography-system.md）。
// 本文件不再写死字号；换档只改 theme.rs 一处。

/// 一帧里的过渡状态（S3 起步）：`page` 0→1 是新页淡入 + 6px 上移，`nav` 是侧栏选中块的浮点位置。
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub page: f32,
    pub nav: f32,
    /// 是否显示滚动条（滚轮后 0.8s 内、或鼠标停在右侧滚动条带里）。
    pub scroll_hot: bool,
    /// 窗口是否最大化（最大化时画「还原」双框，且窗口四角是直角）。
    pub maxed: bool,
}

impl Anim {
    pub fn done(st: &MainState) -> Self {
        Self {
            page: 1.0,
            nav: st.page.nav_index() as f32,
            scroll_hot: false,
            maxed: false,
        }
    }
}

impl Default for Anim {
    fn default() -> Self {
        Self {
            page: 1.0,
            nav: 0.0,
            scroll_hot: false,
            maxed: false,
        }
    }
}

/// 本帧是否还有补间在跑（外壳据此决定 15ms 动画 timer 的启停）。
pub fn anim_active() -> bool {
    crate::anim::active()
}

/// 切页时清空补间，避免旧页 hover 串到新页。
pub fn anim_reset() {
    crate::anim::reset();
}

/// 右侧 overlay 滚动条：位置跟显示值走，显隐按 hot 补间；内容不够高时不画。
fn scrollbar(
    g: &Gfx,
    spec: crate::scroll::ScrollSpec,
    offset: f32,
    hot: bool,
    key: u32,
) -> Result<()> {
    let viewport = spec.viewport;
    let view_h = viewport.h;
    let content_h = spec.content_bottom - viewport.y;
    let max = spec.max();
    if max <= 0.5 || view_h <= 1.0 {
        return Ok(());
    }
    let a = crate::anim::tween(key, if hot { 1.0 } else { 0.0 }, 0.20);
    if a < 0.01 {
        return Ok(());
    }
    let thumb_h = (view_h * view_h / content_h).clamp(28.0, view_h);
    let travel = view_h - thumb_h;
    let t = (offset / max).clamp(0.0, 1.0);
    let x = viewport.x + viewport.w - 10.0;
    theme::fill_a(
        g,
        d(x, viewport.y + travel * t, 6.0, thumb_h),
        3.0,
        (48, 56, 68),
        0.30 * a,
    )
}

/// 页面内容淡入 + 位移；只包内容，rail / 标题栏不参与。
fn page_layer(
    g: &Gfx,
    alpha: f32,
    dy: f32,
    f: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let shifted = dy.abs() > 0.01;
    if shifted {
        g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
    }
    let fading = alpha < 0.999;
    if fading {
        g.push_opacity(alpha.clamp(0.0, 1.0))?;
    }
    let r = f();
    if fading {
        g.pop_opacity();
    }
    if shifted {
        g.reset_transform();
    }
    r
}

pub(crate) fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w, h)
}
pub(crate) fn d(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
pub(crate) fn fill(g: &Gfx, x: f32, y: f32, w: f32, h: f32, rad: f32, c: Rgb) -> Result<()> {
    g.set_color(srgb8(c.0, c.1, c.2))?;
    g.fill_round(d(x, y, w, h), rad)
}
pub(crate) fn stroke(
    g: &Gfx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rad: f32,
    c: Rgb,
    width: f32,
) -> Result<()> {
    g.set_color(srgb8(c.0, c.1, c.2))?;
    g.stroke_round(d(x, y, w, h), rad, width)
}
pub(crate) fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// 滑杆轨道高度：外观页 / 桌面卡片页 / Dock 页统一 4px。
pub(crate) const SLIDER_TRACK_H: f32 = 4.0;

/// 滑块圆圆心的 y = 轨道中心。滑块 top 必须用 [`slider_thumb_top`] 算，
/// 不要再手写 `track_y - d/2`：那样圆心会落在轨道上沿之上 2px（2026-12-06 反馈）。
pub(crate) fn slider_center_y(track_y: f32) -> f32 {
    track_y + SLIDER_TRACK_H * 0.5
}

/// 直径 `d` 的滑块 top-left y（圆心落在轨道中心）。
pub(crate) fn slider_thumb_top(track_y: f32, d: f32) -> f32 {
    slider_center_y(track_y) - d * 0.5
}

pub(crate) fn rgba(c: Rgb, a: f32) -> D2D1_COLOR_F {
    let mut x = srgb8(c.0, c.1, c.2);
    x.a = a;
    x
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn text(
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
    c: Rgb,
) -> Result<()> {
    text_aligned(g, te, s, size, line, weight, 0, x, y, w, h, c)
}

/// 带对齐方式的文字（0=左、1=右、2=居中）。分段控件这类「按格子居中」的
/// 文字必须用 2：以前按左对齐 + 固定 9px 内缩画，label 长短不同时视觉中心
/// 会偏左 3–6px（2026-12-06 用户：切换按钮里的字没有居中）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_aligned(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    line: f32,
    weight: u16,
    align: u8,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    c: Rgb,
) -> Result<()> {
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = weight;
    spec.align = align;
    let col = srgb8(c.0, c.1, c.2);
    // 只画真字形，不再做双描边补墨：设置页改用 MiSans 真 Medium/Semibold 字面，
    // 其他页保持单遍；1× 下的字形边缘不会再出现对称重影。
    draw_text(g, &spec, x, y, w, h, Mode::Clip, col, te)?;
    Ok(())
}

fn stroke_a(
    g: &Gfx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rad: f32,
    c: D2D1_COLOR_F,
    width: f32,
) -> Result<()> {
    g.set_color(c)?;
    g.stroke_round(d(x, y, w, h), rad, width)
}

pub(crate) fn switch(
    g: &Gfx,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    on: bool,
    accent: Rgb,
) -> Result<()> {
    switch_ex(g, st, id, x, y, on, accent, false)
}

/// `disabled=true` 时画灰态、忽略 hover/pressed 补间且不响应；调用方同时不注册命中。
#[allow(clippy::too_many_arguments)]
pub(crate) fn switch_ex(
    g: &Gfx,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    on: bool,
    accent: Rgb,
    disabled: bool,
) -> Result<()> {
    if disabled {
        fill(g, x, y, 38.0, 23.0, 11.5, (226, 230, 235))?;
        fill(g, x + 3.0, y + 3.0, 17.0, 17.0, 8.5, (249, 250, 251))?;
        return Ok(());
    }
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    // 轨道颜色和 knob 位置一起补间：0=关，1=开。
    let t = crate::anim::smooth(id + crate::anim::SWITCH_NS, if on { 1.0 } else { 0.0 });
    let mut track = mix((221, 225, 230), accent, t);
    if hovered {
        track = mix(track, (255, 255, 255), 0.10);
    }
    if pressed {
        track = mix(track, FG, 0.14);
    }
    fill(g, x, y, 38.0, 23.0, 11.5, track)?;
    let mut kx = x + 3.0 + 15.0 * t;
    if pressed {
        kx += if on { -1.0 } else { 1.0 };
    }
    fill(g, kx, y + 3.0, 17.0, 17.0, 8.5, (255, 255, 255))?;
    Ok(())
}

/// 分段控件：一个浅灰轨道 + 一块会滑动的白色选中块。
///
/// `group` 用首段的 id（同组内唯一），选中块位置/宽度各自补间；每段也保留独立 hit。
pub(crate) struct SegItem<'a> {
    pub id: u32,
    pub label: &'a str,
    pub on: bool,
    pub w: f32,
}

/// 分段控件格子的文字盒：宽度 = 整格、水平居中，垂直仍按 21px 行盒在 `h` 内居中
/// （与改动前的 y 不变）。旧实现是 `cx + 9 / it.w - 14` 的左对齐，短标签会偏左 3–6px。
pub(crate) fn seg_label_rect(cell_x: f32, cell_w: f32, y: f32, h: f32) -> (f32, f32, f32, f32) {
    (cell_x, y + (h - theme::LH_LABEL) * 0.5, cell_w, theme::LH_LABEL)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    accent: Rgb,
    muted: Rgb,
    group: u32,
    x: f32,
    y: f32,
    h: f32,
    items: &[SegItem<'_>],
    hits: &mut HitTable,
) -> Result<()> {
    segmented_impl(g, te, st, accent, muted, group, x, y, h, items, Some(hits), false)
}

/// 只读模板的禁用分段：保留同一几何与点击目标形状，但整体退灰、不注册命中。
#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented_disabled(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    accent: Rgb,
    muted: Rgb,
    group: u32,
    x: f32,
    y: f32,
    h: f32,
    items: &[SegItem<'_>],
) -> Result<()> {
    segmented_impl(g, te, st, accent, muted, group, x, y, h, items, None, true)
}

#[allow(clippy::too_many_arguments)]
fn segmented_impl(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    accent: Rgb,
    muted: Rgb,
    group: u32,
    x: f32,
    y: f32,
    h: f32,
    items: &[SegItem<'_>],
    mut hits: Option<&mut HitTable>,
    disabled: bool,
) -> Result<()> {
    let total: f32 = items.iter().map(|i| i.w).sum();
    let sel = items.iter().position(|i| i.on).unwrap_or(0);
    let off: f32 = items[..sel].iter().map(|i| i.w).sum();
    let px = crate::anim::smooth(group + crate::anim::SEG_X_NS, x + off);
    let pw = crate::anim::smooth(group + crate::anim::SEG_W_NS, items[sel].w);

    fill(g, x, y, total, h, 6.0, (244, 246, 248))?;
    stroke(g, x, y, total, h, 6.0, LINE_SOFT, 1.0)?;
    // 非选中段的 hover/按下底色先画，选中白块盖在上面。
    let mut cx = x;
    for it in items {
        if !it.on && !disabled {
            let f = crate::anim::hover(it.id, st.hover == Some(it.id));
            let p = if st.pressed == Some(it.id) { 1.0 } else { 0.0 };
            let amt = (f * 0.55).max(p);
            if amt > 0.01 {
                fill(
                    g,
                    cx + 2.0,
                    y + 2.0,
                    it.w - 4.0,
                    h - 4.0,
                    5.0,
                    mix((244, 246, 248), accent, 0.12 * amt),
                )?;
            }
        }
        cx += it.w;
    }
    theme::shadow(
        g,
        d(px + 2.0, y + 2.0, (pw - 4.0).max(8.0), h - 4.0),
        5.0,
        0.6,
        0.6,
        0.05,
    )?;
    fill(
        g,
        px + 2.0,
        y + 2.0,
        (pw - 4.0).max(8.0),
        h - 4.0,
        5.0,
        PANEL,
    )?;
    stroke(
        g,
        px + 2.0,
        y + 2.0,
        (pw - 4.0).max(8.0),
        h - 4.0,
        5.0,
        LINE,
        1.0,
    )?;

    let mut cx = x;
    for it in items {
        let pressed = st.pressed == Some(it.id);
        let hovered = st.hover == Some(it.id);
        if it.on && (pressed || hovered) {
            fill(
                g,
                cx + 2.0,
                y + 2.0,
                it.w - 4.0,
                h - 4.0,
                5.0,
                mix(PANEL, accent, if pressed { 0.22 } else { 0.10 }),
            )?;
        }
        // 每段文字在**自己的格子**里居中（以前左对齐 + 9px 内缩，短标签整体偏左）。
        let (lx, ly, lw, lh) = seg_label_rect(cx, it.w, y, h);
        text_aligned(
            g,
            te,
            it.label,
            theme::FS_LABEL,
            theme::LH_LABEL,
            400,
            2,
            lx,
            ly,
            lw,
            lh,
            if it.on { theme::accent_ink(accent) } else { muted },
        )?;
        if let Some(hit_table) = hits.as_deref_mut() {
            if !disabled {
                hit_table.push(Hit {
                    id: it.id,
                    rect: r(cx, y, it.w, h),
                    clip: None,
                    z: 90,
                });
            }
        }
        cx += it.w;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// 胶囊 chip 的统一宽度与行内步长。
///
/// 2026-12-10 用户反馈「有些胶囊太长了」：第二行 4 颗原来按 118.75 的步长横向拉宽到
/// 111.8（仿 WebView 的 flex-grow），比第一行 88 宽一截。现在两行统一 88×30、步长 95，
/// 文字按「圆点 + 字」整组在胶囊里居中（见 [`chip`]）。
const CHIP_W: f32 = 88.0;
const CHIP_STEP: f32 = 95.0;

/// 「圆点 + 标签」整组在胶囊里的起始 x：组宽已知时整组居中，但左右至少留 10px。
///
/// 2 字标签（音乐/天气/日历/待办）组宽约 40，会落在 x+24；4 字标签（性能监控…）
/// 组宽约 68，正好 x+10。两种都视觉居中（2026-12-10 用户：胶囊里的字没居中）。
fn chip_group_x(x: f32, w: f32, group: f32) -> f32 {
    (x + (w - group) * 0.5).max(x + 10.0)
}

fn chip(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    on: bool,
    // 这张卡是否已启用：未启用走灰态；选中未启用项用强调系描边但保持灰点/灰字/灰底，
    // 明确“正在预览它”而不冒充“已在桌面显示”。
    enabled: bool,
    accent: Rgb,
) -> Result<()> {
    let pressed = st.pressed == Some(id);
    let hv = crate::anim::hover(id, st.hover == Some(id));
    let tint = (0.16 * hv).max(if pressed { 0.30 } else { 0.0 });
    let bg = if enabled {
        mix(PANEL, accent, tint)
    } else {
        mix(theme::PANEL_SOFT, accent, 0.08 * tint)
    };
    fill(g, x, y, w, h, h * 0.5, bg)?;
    let border = if on && enabled {
        accent
    } else if on {
        theme::accent_line(accent)
    } else if !enabled {
        mix(LINE_SOFT, theme::accent_line(accent), hv.max(if pressed { 1.0 } else { 0.0 }))
    } else {
        mix(LINE, theme::accent_line(accent), hv.max(if pressed { 1.0 } else { 0.0 }))
    };
    stroke(
        g,
        x,
        y,
        w,
        h,
        h * 0.5,
        border,
        if on && !enabled { 1.5 } else { 1.0 },
    )?;
    // 0.1.5 的 chip 左侧有一个小圆点（强调色）。文字不再固定从 x+18 左对齐：
    // 「音乐」这类 2 字标签会右边空一大截（用户 2026-12-10：字没有居中）。
    // 圆点和文字作为一个整体在胶囊里水平居中。
    let mut spec = TextSpec::new(label, theme::FS_BODY, theme::LH_BODY);
    spec.weight = 400;
    let (tw, _) = te.measure(&spec, w - 20.0);
    let dot = 6.0;
    let gap = 6.0;
    let group = dot + gap + tw;
    let sx = chip_group_x(x, w, group);
    fill(
        g,
        sx,
        y + h * 0.5 - dot * 0.5,
        dot,
        dot,
        dot * 0.5,
        if enabled { accent } else { (178, 185, 196) },
    )?;
    text(
        g,
        te,
        label,
        theme::FS_BODY,
        theme::LH_BODY,
        400,
        sx + dot + gap,
        y + (h - theme::LH_BODY) * 0.5,
        tw + 1.0,
        theme::LH_BODY,
        if on && enabled {
            theme::accent_ink(accent)
        } else if enabled {
            MUTED
        } else {
            MUTED2
        },
    )?;
    Ok(())
}

/// 画桌面卡片页的一帧（调用方已 `g.begin()`）。
pub fn paint_body(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
    anim: Anim,
) -> Result<()> {
    let out = paint_pages(g, te, st, data, hits, anim);
    if out.is_ok() && st.app_dialog.open {
        // 模态最上层：在任何页面（含 rail/标题栏）之上画；高 z 遮罩吸收底页命中。
        crate::app_dialog::paint_overlay(g, te, st, hits)?;
    }
    out
}

fn paint_pages(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
    anim: Anim,
) -> Result<()> {
    crate::anim::begin_frame();
    let w = g.w;
    let h = g.h;
    let accent = (st.accent[0], st.accent[1], st.accent[2]);

    // 背景 + rail
    fill(g, 0.0, 0.0, w, h, 0.0, BG)?;
    fill(g, 0.0, 0.0, 64.0, h, 0.0, RAIL)?;
    fill(g, 63.0, 0.0, 1.0, h, 0.0, LINE)?;

    // logo：白卡 + 深边 + 固定品牌蓝点（不跟随 accent）
    fill(g, 17.0, 17.0, 30.0, 30.0, 8.0, PANEL)?;
    stroke(g, 17.0, 17.0, 30.0, 30.0, 8.0, (39, 43, 51), 2.0)?;
    fill(g, 26.0, 26.0, 12.0, 12.0, 3.0, (76, 154, 255))?;

    // nav：选中块单独画（切页时在图标之间滑动），图标位置不动。
    let nav_y0 = 68.0;
    let nav_step = 45.0;
    let sel = st.page.nav_index();
    let pill_y =
        nav_y0 + anim.nav.clamp(0.0, (NAV_ITEMS.len() - 1) as f32) * nav_step;
    theme::shadow(g, d(11.5, pill_y, 40.0, 40.0), 10.0, 1.0, 0.5, 0.05)?;
    fill(g, 11.5, pill_y, 40.0, 40.0, 10.0, PANEL)?;
    stroke(g, 11.5, pill_y, 40.0, 40.0, 10.0, LINE, 1.0)?;
    for (i, item) in NAV_ITEMS.iter().enumerate() {
        let y = nav_y0 + i as f32 * nav_step;
        let nav_id = ID_NAV0 + i as u32;
        if i != sel {
            let nh = crate::anim::hover(nav_id, st.hover == Some(nav_id));
            if nh > 0.01 {
                let bg = mix(RAIL, (246, 247, 249), nh);
                let bg = if st.pressed == Some(nav_id) {
                    mix(bg, (30, 34, 40), 0.05)
                } else {
                    bg
                };
                fill(g, 11.5, y, 40.0, 40.0, 10.0, bg)?;
            }
        }
        let color = if i == sel {
            theme::accent_ink(accent)
        } else {
            MUTED2
        };
        icons::draw(g, item.icon, 21.5, y + 10.0, 20.0, color, 1.6)?;
        hits.push(Hit {
            id: ID_NAV0 + i as u32,
            rect: r(11.5, y, 40.0, 40.0),
            clip: None,
            z: 10 + i as u32,
        });
    }
    text(
        g,
        te,
        &data.version,
        theme::FS_META,
        theme::LH_META,
        400,
        16.0,
        h - 24.0,
        40.0,
        theme::LH_META,
        MUTED2,
    )?;

    // 标题栏三键（最小化 / 最大化 / 关闭）
    //
    // 几何对齐 0.1.5（WebView 版 `index.html` 的 .tb-btn）：三格 **48×30 满高、彼此无缝、
    // 右缘贴齐窗口**，图标中心 x = w−120 / w−72 / w−24、y = 15。整窗 18px 圆角由外壳
    // `gfx.push_clip()` 裁出来，所以关闭键的底会顺着窗口圆角把右上角「填满」——
    // 不再是三颗各自浮着、离右缘还差 10px 的 28×28 小胶囊（那样圆角处还会被斜切一刀）。
    //
    // 风格统一：三键同一套「hover 实底 + 图标反色」规则，只有关闭键按 Windows 习惯用
    // 危险色（红底白叉）。
    const TB_HOVER: Rgb = (228, 230, 234);
    let tb_x0 = |i: usize| titlebar_cell_x(w, i);
    let mut tb_h = [0.0f32; 3];
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        let on = st.hover == Some(*id) || st.pressed == Some(*id);
        tb_h[i] = crate::anim::hover(*id, on);
        if tb_h[i] > 0.004 {
            let close = *id == ID_TB_CLOSE;
            let bg = if close { theme::DANGER } else { TB_HOVER };
            let bg = if st.pressed == Some(*id) {
                mix(bg, (0, 0, 0), if close { 0.16 } else { 0.10 })
            } else {
                bg
            };
            theme::fill_a(
                g,
                d(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H),
                0.0,
                bg,
                tb_h[i],
            )?;
        }
    }
    // 图标：三键同尺寸同线宽（14 / 1.5）；hover 时墨色跟着抬高（关闭键反白）。
    let tb_ink = |i: usize, hot: Rgb| mix(MUTED2, hot, tb_h[i]);
    let min_ink = tb_ink(0, FG);
    let max_ink = tb_ink(1, FG);
    let close_ink = tb_ink(2, (255, 255, 255));
    let tb_y = 8.0;
    icons::draw(g, Icon::Minimize, tb_x0(0) + 17.0, tb_y, 14.0, min_ink, 1.5)?;
    icons::draw(
        g,
        if anim.maxed {
            Icon::Restore
        } else {
            Icon::Maximize
        },
        tb_x0(1) + 17.0,
        tb_y,
        14.0,
        max_ink,
        1.5,
    )?;
    icons::draw(g, Icon::Close, tb_x0(2) + 17.0, tb_y, 14.0, close_ink, 1.5)?;
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        hits.push(Hit {
            id: *id,
            rect: r(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H),
            clip: None,
            z: 95,
        });
    }

    // 页面分发：rail/标题栏已画完，内容交给各页
    let l = Layout::new(w, h);
    let page_p = anim.page.clamp(0.0, 1.0);
    let page_dy = 6.0 * (1.0 - page_p);
    if st.page == Page::Dock {
        let m = crate::dock::metrics(&l, st.dock_scroll);
        let spec = m.spec;
        let viewport = spec.viewport;
        let sdisp = m.display_offset;
        let dy = spec.display_dy(sdisp, page_dy);
        // 预览舞台的透明洞必须在滚动图层 / 淡入图层外面挖，并严格夹在正文视口内，
        // 绝不压进固定页头。
        let stage = crate::dock::preview_stage(&l);
        let sy = stage.1 + dy;
        g.push_clip_rect(d(viewport.x, viewport.y, viewport.w, viewport.h));
        g.punch_round(d(stage.0, sy, stage.2, stage.3), 12.0)?;
        g.pop_clip_rect();
        return page_layer(g, page_p, 0.0, || {
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(viewport));
            let body = crate::dock::paint_content(g, te, st, data, &l, hits, dy);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            body?;
            // 渐隐只表示「下面还有」：强度由剩余未滚距离算，到 max 精确为 0；
            // 内容装得下时也不画。只铺在正文视口内，不影响固定页头/末行开关。
            let strength = spec.fade_strength(sdisp);
            if strength > 0.001 {
                let band = 44.0_f32.min(viewport.h);
                let fade = d(viewport.x, viewport.y + viewport.h - band, viewport.w, band);
                let (fg, stops) = linear_two(180.0, fade, rgba(BG, 0.0), rgba(BG, 0.94 * strength));
                grad_fill_round(g, fade, 0.0, &fg, &stops)?;
            }
            scrollbar(g, spec, sdisp, anim.scroll_hot, crate::anim::SCROLLBAR_NS)?;
            // 固定页头：只跟切页的 6px 入场位移，不跟正文滚动。
            let header_shifted = page_dy.abs() > 0.01;
            if header_shifted {
                g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, page_dy));
                hits.set_offset(0.0, page_dy);
            }
            let header = crate::dock::paint_header(g, te, st, &l, hits);
            if header_shifted {
                hits.clear_offset();
                g.reset_transform();
            }
            header
        });
    }
    if st.page == Page::Appearance {
        return page_layer(g, page_p, page_dy, || {
            hits.set_offset(0.0, page_dy);
            let out = crate::appearance::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            out
        });
    }
    if st.page == Page::Settings {
        return page_layer(g, page_p, 0.0, || {
            let viewport = r(64.0, 90.0, w - 64.0, h - 90.0);
            let sdisp = crate::anim::tween(crate::anim::SCROLL_NS + 1, st.settings_scroll, 0.18);
            let dy = -sdisp + page_dy;
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(viewport));
            let r = crate::settings::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            if page_dy.abs() > 0.01 {
                g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, page_dy));
            }
            let _ = crate::settings::paint_header(g, te, &l);
            if page_dy.abs() > 0.01 {
                g.reset_transform();
            }
            let spec = crate::scroll::ScrollSpec::new(viewport, 90.0, 808.0);
            scrollbar(g, spec, sdisp, anim.scroll_hot, crate::anim::SCROLLBAR_NS + 1)?;
            r
        });
    }
    // 到这里只剩桌面页：Dock / 外观 / 设置 都在上面早返回了（四页表保证没有第五页）。
    hits.set_offset(0.0, page_dy);
    let page_ret = page_layer(g, page_p, page_dy, || {
    // 标题 / 副标题
    text(
        g,
        te,
        "桌面卡片",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        400,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        theme::FG,
    )?;
    let current = data
        .selected_card()
        .map(|c| c.view.title.clone())
        .unwrap_or_else(|| "暂无卡片".into());
    text(
        g,
        te,
        &format!("{} 张在桌面 · 当前编辑：{}", st.cards_on_desk, current),
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        64.0,
        520.0,
        theme::LH_HINT,
        theme::MUTED,
    )?;

    // deck stage：**透明洞 + 窗口 WUC 背板** —— 舞台里看到的是当前桌面（实时合成），
    // 不再铺静态壁纸切片。背板模糊 σ 由外壳按外观页 `glass_blur` 同步到合成器；
    // 这一层深纱把舞台压回 0.1.5 的暗玻璃调，保证卡堆里白字的对比。
    let deck = deck_stage(&l);
    let deck_rect = d(deck.0, deck.1, deck.2, deck.3);
    g.punch_round(deck_rect, 14.0)?;
    theme::fill_a(g, deck_rect, 14.0, (10, 16, 24), 0.55)?;
    // 玻璃顶部反光
    let (sheen, sheen_stops) = linear_two(
        180.0,
        d(deck.0, deck.1, deck.2, 190.0),
        rgba((255, 255, 255), 0.075),
        rgba((255, 255, 255), 0.0),
    );
    grad_fill_round(
        g,
        d(deck.0, deck.1, deck.2, 190.0),
        14.0,
        &sheen,
        &sheen_stops,
    )?;
    // 背景就是窗口背后的实时桌面（WUC 背板），不再叠虚化时钟/日期装饰
    // （用户 2026-12-05：预览背景里那块「19:23 + 日期」要去掉）。

    // ─── 卡堆：上下滚切换 ────────────────────────────────────────────────────
    // 轨道位置是一个**浮点下标**：滚轮/点右侧芯片只改 `st.selected_card`，这里 460ms
    // 缓出追上去，整条轨道一起上下推 —— 与 WebView 版 `.deck-track` 的 translateY 同款。
    // 非选中卡按离中心的距离减光（1 → 0.42），滑走的那张边滑边淡，滑进来的边进边亮。
    let deck_pos = crate::anim::tween(crate::anim::DECK_NS, st.selected_card as f32, 0.46);
    let deck_center = deck.1 + deck.3 * 0.5;
    // 选中卡（命中框 / 底部说明都用它；位置跟着轨道走）。
    let selected = data.selected_card().cloned();
    let (scx, scy, scw, sch, sscale) = match selected.as_ref() {
        Some(card) => {
            let (cx, _, cw, ch, scale) =
                preview::fit(&card.view, deck.0 + 20.0, deck.1 + 20.0, deck.2 - 40.0, deck.3 - 40.0, 1.4);
            let cy = deck_slide_center(deck_center, deck_pos, data.selected) - ch * 0.5;
            (cx, cy, cw, ch, scale)
        }
        None => (deck.0 + 100.0, deck.1 + 200.0, 200.0, 120.0, 1.0),
    };
    // 本帧要画的卡：只取 |i − pos| < 2.05（最多上下各两张），远的没必要付绘制钱。
    let mut slides: Vec<(usize, f32, f32, f32, f32, f32)> = Vec::with_capacity(3);
    for (i, entry) in data.desk_cards().iter().enumerate() {
        let dist = i as f32 - deck_pos;
        if dist.abs() >= 2.05 {
            continue;
        }
        let (cx, _, cw, ch, scale) =
            preview::fit(&entry.view, deck.0 + 20.0, deck.1 + 20.0, deck.2 - 40.0, deck.3 - 40.0, 1.4);
        let cy = deck_slide_center(deck_center, deck_pos, i) - ch * 0.5;
        if cy > deck.1 + deck.3 || cy + ch < deck.1 {
            continue;
        }
        slides.push((i, cx, cy, cw, ch, scale));
    }
    // 远 → 近：选中卡最后画，永远压在邻居上面（WebView 版靠 DOM 顺序，这里靠排序）。
    slides.sort_by(|a, b| {
        let da = (a.0 as f32 - deck_pos).abs();
        let db = (b.0 as f32 - deck_pos).abs();
        db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
    });

    // 把每张卡下面的舞台深纱挖掉：卡自己的白纱要直接叠在 WUC 背板上。
    // 不挖的话舞台 0.55 深纱会从半透明卡面透上来，白纱厚度滑到 0 卡面还是黑的，
    // 模糊也被这层深纱压得看不出来（用户 2026-12-05：预览白纱/模糊跟设置不统一）。
    // 洞必须在下面 `push_clip_round` 图层外面挖；用**矩形轴对齐裁剪**把挖洞限制在
    // 舞台内：上下邻居有一部分在舞台外，整卡挖会把标题/「实际大小」那行挖穿；
    // 但不能把洞改成直角 —— 卡片自己的圆角要和洞对齐，否则上下两张卡会露直角。
    g.push_clip_rect(deck_rect);
    for &(_, cx, cy, cw, ch, scale) in &slides {
        preview::punch_card(g, cx, cy, cw, ch, scale)?;
    }
    g.pop_clip_rect();

    g.push_clip_round(deck_rect, 14.0)?;
    if slides.is_empty() {
        text(
            g,
            te,
            "桌面上还没有卡片",
            theme::FS_SECTION,
            theme::LH_SECTION,
            400,
            deck.0 + 40.0,
            deck.1 + 230.0,
            deck.2 - 80.0,
            theme::LH_SECTION,
            (220, 228, 238),
        )?;
        text(
            g,
            te,
            "点上方灰色的胶囊挑一张",
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            deck.0 + 40.0,
            deck.1 + 256.0,
            deck.2 - 80.0,
            theme::LH_HINT,
            (190, 202, 215),
        )?;
    }
    for (i, cx, cy, cw, ch, scale) in slides.iter().copied() {
        let card = &data.desk_cards()[i].view;
        let alpha = deck_slide_alpha(deck_pos, i);
        let dim = alpha < 0.999;
        if dim {
            g.push_opacity(alpha)?;
        }
        if i == data.selected {
            // 卡后强调色辉光 + 软阴影（只给选中这张）。
            // 必须裁掉卡片自己的矩形：这两层是「卡片外的景」，不能从半透明卡面
            // 透进来（否则白纱又会被染深，和桌面卡材质不一致）。
            g.push_clip_round_hole(
                deck_rect,
                14.0,
                d(cx, cy, cw, ch),
                preview::card_radius(scale),
            )?;
            let rg = Grad::Radial(Radial {
                cx: cx + cw * 0.5,
                cy: cy + ch * 0.42,
                rx: cw * 0.95,
                ry: ch * 1.5,
                fx: 0.0,
                fy: 0.0,
            });
            let glow_stops = [
                Stop {
                    pos: 0.0,
                    color: rgba(accent, 0.11),
                },
                Stop {
                    pos: 1.0,
                    color: rgba(accent, 0.0),
                },
            ];
            grad_fill_round(
                g,
                d(cx - 150.0, cy - 160.0, cw + 300.0, ch + 320.0),
                120.0,
                &rg,
                &glow_stops,
            )?;
            theme::shadow(g, d(cx, cy, cw, ch), 16.0 * scale, 6.0, 12.0, 0.22)?;
            g.pop_clip_round();
        }
        preview::paint_card(
            g,
            te,
            &card.kind,
            data,
            Some(card),
            cx,
            cy,
            cw,
            ch,
            scale,
            st.glass_thickness as f32,
            st.theme_dark,
            !st.text_light,
            accent,
        )?;
        if dim {
            g.pop_opacity();
        }
    }
    // 上下渐隐：邻居在舞台边缘「被吃掉」，才像一条能滚的轨道（WebView 版 .deck::after 同款）。
    let fade_h = DECK_FADE_H.min(deck.3 * 0.5);
    let (ftop, ftop_stops) = linear_two(
        180.0,
        d(deck.0, deck.1, deck.2, fade_h),
        rgba((10, 15, 22), 0.50),
        rgba((10, 15, 22), 0.0),
    );
    grad_fill_round(
        g,
        d(deck.0, deck.1, deck.2, fade_h),
        0.0,
        &ftop,
        &ftop_stops,
    )?;
    let fbot_y = deck.1 + deck.3 - fade_h;
    let (fbot, fbot_stops) = linear_two(
        180.0,
        d(deck.0, fbot_y, deck.2, fade_h),
        rgba((10, 15, 22), 0.0),
        rgba((10, 15, 22), 0.50),
    );
    grad_fill_round(
        g,
        d(deck.0, fbot_y, deck.2, fade_h),
        0.0,
        &fbot,
        &fbot_stops,
    )?;
    g.pop_clip_round();
    stroke_a(
        g,
        deck.0,
        deck.1,
        deck.2,
        deck.3,
        14.0,
        rgba((255, 255, 255), 0.10),
        1.0,
    )?;
    if selected.as_ref().is_some_and(|c| c.enabled()) {
        hits.push(Hit {
            id: ID_CARD,
            rect: r(scx, scy, scw, sch),
            clip: Some(r(deck.0, deck.1, deck.2, deck.3)),
            z: 80,
        });
    }
    if let Some(card) = selected.as_ref() {
        text(
            g,
            te,
            &format!(
                "实际大小 {} × {} · 这里放大 {:.1} 倍",
                card.view.size[0] as i32, card.view.size[1] as i32, sscale
            ),
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            l.x + 56.0,
            633.8,
            340.0,
            theme::LH_HINT,
            theme::MUTED,
        )?;
    }

    // 右侧：chips 上方的说明
    let rx = l.desk_rx();
    let rw = l.desk_rw();
    let inner_x = rx + 17.0;
    let switch_x = rx + rw - 55.0;
    let chip_group_w = 468.0;
    let chip_start = rx + (rw - chip_group_w) * 0.5;
    text(
        g,
        te,
        "点选卡片进行设置 · 亮色为正在桌面显示",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        rx,
        96.0,
        rw,
        24.0,
        MUTED2,
    )?;

    // 右侧：chips（两行全量：九种受管卡每张一颗常驻，启用的亮、未启用的灰；
    // 通知卡启用时尾随最后一颗。见 PreviewData::desk_chips 单一名单源。）
    // 两行都用同一个 88 宽、95 步长（见 CHIP_W / CHIP_STEP）；第二行不再拉宽。
    let chips = data.desk_chips();
    let first_n = chips.len().min(5);
    for i in 0..first_n {
        let x = chip_start + i as f32 * CHIP_STEP;
        let c = chips[i];
        chip(
            g,
            te,
            st,
            ID_CHIP0 + i as u32,
            x,
            130.0,
            CHIP_W,
            30.0,
            c.kind.display_name(),
            c.select_pos == Some(data.selected),
            c.enabled,
            accent,
        )?;
        hits.push(Hit {
            id: ID_CHIP0 + i as u32,
            rect: r(x, 130.0, CHIP_W, 30.0),
            clip: None,
            z: 20 + i as u32,
        });
    }
    for i in first_n..chips.len() {
        let j = i - first_n;
        let x = chip_start + j as f32 * CHIP_STEP;
        let c = chips[i];
        chip(
            g,
            te,
            st,
            ID_CHIP0 + i as u32,
            x,
            166.0,
            CHIP_W,
            30.0,
            c.kind.display_name(),
            c.select_pos == Some(data.selected),
            c.enabled,
            accent,
        )?;
        hits.push(Hit {
            id: ID_CHIP0 + i as u32,
            rect: r(x, 166.0, CHIP_W, 30.0),
            clip: None,
            z: 30 + j as u32,
        });
    }
    // 胶囊恒有九颗（见 desk_chips），不再有「一张都没启用」的空态分支。

    // 右侧主卡：显示/固定/刷新间隔/尺寸（一张卡，行间分隔，和 0.1.5 一致）
    // 面板与行界按 0.1.5 的实测几何：208..429.5，行界 263.5 / 317.5 / 372.5。
    fill(g, rx, 208.0, rw, 221.5, 14.0, PANEL)?;
    stroke(g, rx, 208.0, rw, 221.5, 14.0, LINE, 1.0)?;
    for y in [263.5, 317.5, 372.5] {
        fill(g, rx + 1.0, y, rw - 2.0, 1.0, 0.0, LINE_SOFT)?;
    }
    text(
        g,
        te,
        "显示在桌面",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner_x,
        211.0,
        300.0,
        24.0,
        FG,
    )?;
    text(
        g,
        te,
        "关掉后卡片从桌面消失，尺寸与位置保留",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner_x,
        237.0,
        360.0,
        24.0,
        MUTED2,
    )?;
    // 唯一卡片显隐开关：模板/禁用记录/启用记录都永远有明确对象，点它只投绝对目标意图。
    switch_ex(g, st, ID_SHOW, switch_x, 220.3, st.show_on_desk, accent, false)?;
    hits.push(Hit {
        id: ID_SHOW,
        rect: r(switch_x, 220.3, 38.0, 23.0),
        clip: None,
        z: 91,
    });
    text(
        g,
        te,
        "固定位置",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner_x,
        266.0,
        300.0,
        24.0,
        FG,
    )?;
    text(
        g,
        te,
        "固定后拖动不会移动它",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner_x,
        292.0,
        300.0,
        24.0,
        MUTED2,
    )?;
    let template = st.selected_is_template;
    let on_desk = selected.as_ref().is_some_and(|c| c.enabled());
    // 固定位置：仅模板禁用；已有禁用记录仍可改自己的字段。
    switch_ex(g, st, ID_PIN, switch_x, 275.0, st.pin, accent, template)?;
    if !template {
        hits.push(Hit {
            id: ID_PIN,
            rect: r(switch_x, 275.0, 38.0, 23.0),
            clip: None,
            z: 91,
        });
    }

    // 刷新间隔（共享 segmented，与设置页/外观页同一组件）
    text(
        g,
        te,
        "刷新间隔",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner_x,
        320.0,
        260.0,
        24.0,
        FG,
    )?;
    text(
        g,
        te,
        if template { "显示到桌面后可调整" } else { "每秒读一次本机传感器" },
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner_x,
        347.0,
        260.0,
        24.0,
        MUTED2,
    )?;
    let rate_x = rx + rw - 169.0;
    let rate_items = [
        SegItem { id: ID_RATE0, label: "1 秒", on: st.rate_secs == RATE_SECS[0], w: 49.3 },
        SegItem { id: ID_RATE0 + 1, label: "2 秒", on: st.rate_secs == RATE_SECS[1], w: 49.3 },
        SegItem { id: ID_RATE0 + 2, label: "5 秒", on: st.rate_secs == RATE_SECS[2], w: 49.3 },
    ];
    if template {
        segmented_disabled(g, te, st, accent, MUTED2, ID_RATE0, rate_x, 331.1, 28.0, &rate_items)?;
    } else {
        segmented(g, te, st, accent, MUTED2, ID_RATE0, rate_x, 331.1, 28.0, &rate_items, hits)?;
    }
    // 尺寸
    text(
        g, te, "尺寸", theme::FS_LABEL, theme::LH_LABEL, 400, inner_x, 375.0, 200.0, theme::LH_LABEL, FG,
    )?;
    text(
        g,
        te,
        "按卡片类型定死，不单独调",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner_x,
        401.0,
        300.0,
        24.0,
        MUTED2,
    )?;
    text_aligned(
        g,
        te,
        &selected
            .as_ref()
            .map(|c| format!("{} × {}", c.view.size[0] as i32, c.view.size[1] as i32))
            .unwrap_or_else(|| "—".into()),
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        1,
        rx + rw - 16.0 - 100.0,
        385.6,
        100.0,
        theme::LH_LABEL,
        if template { MUTED2 } else { theme::MUTED },
    )?;

    // 面板 3：位置（0.1.5 实测 440..649.5，行界 486.5；对比度/文案位置不动）
    fill(g, rx, 440.0, rw, 209.5, 14.0, PANEL)?;
    stroke(g, rx, 440.0, rw, 209.5, 14.0, LINE, 1.0)?;
    fill(g, rx + 1.0, 486.5, rw - 2.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g, te, "位置", theme::FS_SECTION, theme::LH_SECTION, 400, inner_x, 454.0, 200.0, theme::LH_SECTION, FG,
    )?;
    text(
        g,
        te,
        "自由摆放",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        rx + rw - 79.0,
        454.3,
        70.0,
        24.0,
        MUTED2,
    )?;
    let slider_x = rx + 155.0;
    let slider_w = rw - 172.0;
    let rows = [
        ("X", EditTarget::DeskX, 498.3, 516.8, (st.x as f32 / 1920.0).clamp(0.0, 1.0)),
        ("Y", EditTarget::DeskY, 536.3, 554.8, (st.y as f32 / 1080.0).clamp(0.0, 1.0)),
        ("间距", EditTarget::DeskGap, 574.3, 592.8, (st.gap as f32 / 40.0).clamp(0.0, 1.0)),
    ];
    for (i, (lab, target, y, ry, frac)) in rows.iter().enumerate() {
        let val = match target {
            EditTarget::DeskX => st.x.to_string(),
            EditTarget::DeskY => st.y.to_string(),
            _ => st.gap.to_string(),
        };
        text(
            g,
            te,
            lab,
            theme::FS_LABEL,
            theme::LH_LABEL,
            400,
            inner_x,
            *y + 5.0,
            40.0,
            24.0,
            if template { MUTED2 } else { MUTED },
        )?;
        fill(g, rx + 62.0, *y, 82.0, 30.0, 7.0, (246, 247, 249))?;
        stroke(g, rx + 62.0, *y, 82.0, 30.0, 7.0, LINE, 1.0)?;
        if !crate::edit::is_editing(st, *target) {
            let boxr = crate::edit::desk_number_rect(&Layout::new(l.w, l.h), *target)
                .unwrap_or_else(|| r(rx + 62.0, *y, 82.0, 30.0));
            let style = crate::edit::EditStyle::numeric();
            let shown = if template { "—".to_string() } else { val };
            text_aligned(
                g,
                te,
                &shown,
                style.font_size_dip,
                style.line_height_dip,
                400,
                1,
                boxr.x + style.pad_x_dip,
                boxr.y + (boxr.h - style.line_height_dip) * 0.5,
                boxr.w - style.pad_x_dip * 2.0,
                style.line_height_dip,
                if template { MUTED2 } else { FG },
            )?;
        }
        // 滑轨 + 白 thumb（S0 仍沿用 0.1.5 的视觉比例；拖动逻辑在 S1 接）
        let fill_w = slider_w * frac;
        let thumb_x = slider_x + fill_w - 7.5;
        fill(g, slider_x, *ry, slider_w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
        if !template {
            fill(g, slider_x, *ry, fill_w.max(4.0), SLIDER_TRACK_H, 2.0, accent)?;
            fill(
                g,
                thumb_x,
                slider_thumb_top(*ry, 15.0),
                15.0,
                15.0,
                7.5,
                PANEL,
            )?;
            stroke(
                g,
                thumb_x,
                slider_thumb_top(*ry, 15.0),
                15.0,
                15.0,
                7.5,
                (201, 207, 216),
                1.0,
            )?;
        }
        let id = [ID_X, ID_Y, ID_GAP][i];
        if !template {
            hits.push(Hit {
                id,
                rect: r(rx + 62.0, *y, rw - 79.0, 30.0),
                clip: None,
                z: 93,
            });
        }
    }
    // ◇ + 在桌面上高亮（hover/按下时整条提到 accent 墨色）
    let locate_h = if on_desk { crate::anim::hover(ID_LOCATE, st.hover == Some(ID_LOCATE)) } else { 0.0 };
    icons::draw(
        g,
        Icon::Diamond,
        rx + rw - 112.0,
        616.0,
        14.0,
        if on_desk { mix(theme::accent_line(accent), accent, locate_h) } else { (178, 185, 196) },
        1.4,
    )?;
    text(
        g,
        te,
        "在桌面上高亮",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        rx + rw - 94.0,
        614.3,
        90.0,
        theme::LH_HINT,
        if on_desk { mix(theme::MUTED, theme::accent_ink(accent), locate_h) } else { (178, 185, 196) },
    )?;
    if on_desk {
        hits.push(Hit {
            id: ID_LOCATE,
            rect: r(rx + rw - 114.0, 614.3, 97.0, 21.0),
            clip: None,
            z: 93,
        });
    }

    Ok(())
    });
    hits.clear_offset();
    page_ret
}


#[cfg(test)]
mod tests {
    use super::*;

    /// 三键必须是「满宽 48 + 无缝 + 右缘贴齐窗口」：hover 底才能顺着右上角圆角填满。
    #[test]
    fn titlebar_three_cells_fill_the_right_corner() {
        let w = 992.0;
        let xs: Vec<f32> = (0..3).map(|i| titlebar_cell_x(w, i)).collect();
        assert_eq!(xs, vec![848.0, 896.0, 944.0]);
        assert!((xs[1] - (xs[0] + TB_CELL_W)).abs() < 1e-3);
        assert!((xs[2] + TB_CELL_W - w).abs() < 1e-3, "右缘没贴齐窗口");
        assert_eq!(TB_CELL_H, 30.0);
        // 图标中心 x = w−120 / w−72 / w−24（0.1.5 对齐的位置没动）
        for (i, x) in xs.iter().enumerate() {
            let center = x + (TB_CELL_W - 14.0) * 0.5 + 7.0;
            let want = w - 120.0 + 48.0 * i as f32;
            assert!((center - want).abs() < 1e-3, "i={i} center={center} want={want}");
        }
    }

    /// 轨道：选中卡永远落在舞台正中，邻居各差整数个步长；动画中途按浮点下标插值。
    #[test]
    fn deck_keeps_selected_centered_and_neighbours_one_step_away() {
        let center = 100.0 + 526.0 * 0.5;
        assert!((deck_slide_center(center, 2.0, 2) - center).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 3) - (center + DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 1) - (center - DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 2) - (center - DECK_STEP * 0.5)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 3) - (center + DECK_STEP * 0.5)).abs() < 1e-3);
    }

    /// 减光口径与 WebView 版一致：选中 1.0、邻居 .42，再远不再更淡；中途平滑过渡。
    #[test]
    fn deck_dim_matches_webview_opacity() {
        assert!((deck_slide_alpha(2.0, 2) - 1.0).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 1) - 0.42).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 3) - 0.42).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 5) - 0.42).abs() < 1e-6);
        let mid = deck_slide_alpha(2.5, 3);
        assert!(mid > 0.42 && mid < 1.0, "mid={mid}");
        let leaving = deck_slide_alpha(2.5, 2);
        assert!(leaving > 0.42 && leaving < 1.0, "leaving={leaving}");
    }

    /// 滑杆小球圆心必须在轨道中心。
    ///
    /// 0.1.5 的 `<input type=range>` 轨道 4px 高，浏览器把 15px thumb 垂直居中；
    /// 以前外观页写 `track_y - d/2`（偏上 2px）、Dock 四档点写 `347.8 + 4 - d/2`
    /// （偏下 4px），肉眼就是「小球没在条上」。
    #[test]
    fn slider_thumb_centers_on_track() {
        for track_y in [203.0, 345.8, 408.0, 498.3, 536.3, 574.3] {
            for d in [8.0, 10.0, 15.0, 17.0] {
                let top = slider_thumb_top(track_y, d);
                let center = top + d * 0.5;
                assert!(
                    (center - (track_y + SLIDER_TRACK_H * 0.5)).abs() < 1e-6,
                    "track_y={track_y} d={d} center={center}"
                );
            }
        }
    }

    /// 分段控件每格的标签盒必须占满整格、中心与格子中心重合。
    /// 旧实现 `cx + 9 / it.w - 14` 是左对齐，短标签（浅色/深色）偏左 4px 左右。
    #[test]
    fn segmented_label_is_centered_in_cell() {
        for (x, w) in [
            (851.0, 51.0),  // 外观页：浅色
            (523.0, 94.5),  // 设置页：隐藏到托盘
            (646.0, 80.0),  // 设置页：退出程序
            (737.0, 65.5),  // 设置页：桌面层
        ] {
            let (lx, _, lw, _) = seg_label_rect(x, w, 415.5, 28.0);
            assert!((lx - x).abs() < 1e-6, "x={x} lx={lx}");
            assert!((lw - w).abs() < 1e-6, "w={w} lw={lw}");
            assert!(
                ((lx + lw * 0.5) - (x + w * 0.5)).abs() < 1e-6,
                "格中心没有对齐：x={x} w={w}"
            );
        }
    }

    /// 胶囊里的「圆点 + 字」整组居中：左留白 == 右留白（2/3/4 字标签都成立）。
    #[test]
    fn chip_group_is_centered_in_pill() {
        let x = 506.0;
        let w = CHIP_W;
        for group in [40.0, 54.0, 68.0] {
            let sx = chip_group_x(x, w, group);
            let left = sx - x;
            let right = x + w - (sx + group);
            assert!((left - right).abs() < 1e-5, "group={group} left={left} right={right}");
        }
        // 组太宽时至少留 10px，不贴左缘。
        assert!((chip_group_x(x, w, 80.0) - (x + 10.0)).abs() < 1e-6);
        // 两行同一宽度、同一步长，第二行不再被拉宽。
        assert!(CHIP_W < CHIP_STEP);
    }
}
