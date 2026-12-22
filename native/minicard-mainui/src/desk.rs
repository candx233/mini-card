//! 桌面卡片页与主窗共享绘制件。
//!
//! 所有主窗文字经 [`theme::TextRole`] 取字号/行高/400 字重/0em 字距；
//! 页面几何由 [`crate::rows`] 的行盒和五档间距推导，绘制/命中/壳层拖动共用同一份几何。
//! 本模块只画一帧，不 `g.begin()/end()`；命中表由 `HitTable` 带出。

use minicard_draw::color::srgb8;
use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two, Grad, Radial, Stop};
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use crate::anim;
use crate::data::PreviewData;
use crate::edit::EditTarget;
use crate::icons::{self, Icon};
use crate::layout::{Layout, PageHeader};
use crate::preview;
use crate::rows::{self, Separator, TextStack};
use crate::state::{MainState, Page, NAV_ITEMS};
use crate::theme::{self, Rgb, TextRole};

// ─── 稳定 id（先用常量；以后由页面注册表发号）───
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

// ─── 桌面卡片页几何（DIP）────────────────────────────────────────────────────
/// 卡堆轨道步长（沿用既有卡片预览视觉比例；卡片内部不归本规范管）。
pub const DECK_STEP: f32 = 280.0;
/// 非选中卡的减光幅度：旧 WebView 版（已删除）的 `.slide:not(.on)` 的 opacity .42 → 1 − .58。
pub const DECK_DIM: f32 = 0.58;
/// 舞台上下渐隐高度：邻居在边上被吃掉，看起来才像一条能上下滚的轨道。
pub const DECK_FADE_H: f32 = 56.0;
pub const DECK_X_W: f32 = 400.0;
pub const DECK_TOP: f32 = Layout::HEADER_BODY_TOP;
/// 舞台与右栏末行/末面板同底：98 + 528 = 626。
pub const DESK_STAGE_H: f32 = 528.0;
pub const DESK_CONTENT_BOTTOM: f32 = DECK_TOP + DESK_STAGE_H;
pub const DESK_RIGHT_HINT_Y: f32 = Layout::HEADER_BODY_TOP;
pub const DESK_CHIPS_Y: f32 = DESK_RIGHT_HINT_Y + theme::LH_HINT + theme::GAP_S;
pub const CHIP_W: f32 = 92.0;
pub const CHIP_H: f32 = 32.0;
/// 胶囊最小外边距 12 + 4 字组最大 66 + 右边距 12：宽度足够 92；相邻间隔只用 GAP_XS=4。
pub const CHIP_STEP: f32 = CHIP_W + theme::GAP_XS;
pub const DESK_CHIP_ROW2_Y: f32 = DESK_CHIPS_Y + CHIP_H + theme::GAP_S;
pub const DESK_DISPLAY_TOP: f32 = DESK_CHIP_ROW2_Y + CHIP_H + theme::GAP_L;
pub const DESK_DISPLAY_ROWS: usize = 4;
pub const DESK_POSITION_ROWS: usize = 3;
pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 23.0;
pub const INPUT_H: f32 = 30.0;
pub const POSITION_INPUT_W: f32 = 82.0;
pub const POSITION_LABEL_W: f32 = 28.0;
/// 滑块最大绘制半径为 hover 的 17/2；端点外沿要留在内容列内。
pub const THUMB_MAX_R: f32 = 8.5;
pub const STANDARD_BUTTON_H: f32 = 32.0;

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
pub const TB_CELL_W: f32 = 48.0;
pub const TB_CELL_H: f32 = 30.0;

/// 第 `i` 格（0=最小化，1=最大化，2=关闭）的左缘：三格右缘贴齐窗口。
pub fn titlebar_cell_x(w: f32, i: usize) -> f32 {
    w - TB_CELL_W * (3 - i.clamp(0, 2)) as f32
}

/// 卡堆舞台（DIP）：`(x, y, w, h)`。滚轮命中 / 窗口位置都用这一份。
pub fn deck_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.x, DECK_TOP, DECK_X_W, DESK_STAGE_H)
}

/// 桌面页右侧控制面板中的一条单行位置项。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionRowGeom {
    pub label: Rect,
    pub input: Rect,
    pub track: Rect,
    pub center_y: f32,
    pub hit: Rect,
    /// 本行之后的居中分割线（最后一行没有）。
    pub separator: Option<Separator>,
}

/// 桌面页全部行盒与控件几何；绘制、命中、EDIT 跟随与测试共用。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeskGeometry {
    pub header: PageHeader,
    pub stage: Rect,
    pub caption: Rect,
    pub right_hint: Rect,
    pub display_panel: Rect,
    pub display_rows: [TextStack; DESK_DISPLAY_ROWS],
    pub display_rules: [Separator; DESK_DISPLAY_ROWS - 1],
    pub display_switches: [Rect; 2],
    pub refresh_segments: [Rect; 3],
    pub size_value: Rect,
    pub position_panel: Rect,
    pub position_title: Rect,
    pub free_hint: Rect,
    pub locate_button: Rect,
    pub position_rows: [PositionRowGeom; DESK_POSITION_ROWS],
}

/// 由内容列宽与行高/token 推导桌面页全部几何。
pub fn geometry(l: &Layout) -> DeskGeometry {
    let rx = l.desk_rx();
    let rw = l.desk_rw();
    let inner_x = rx + theme::GAP_L;
    let inner_right = rx + rw - theme::GAP_L;
    let inner_w = (rw - theme::GAP_L * 2.0).max(0.0);
    let switch_x = inner_right - SWITCH_W;
    let text_w = (switch_x - theme::GAP_L - inner_x).max(0.0);

    let display_first = DESK_DISPLAY_TOP + rows::PANEL_PAD_Y;
    let display_rows = std::array::from_fn(|i| {
        rows::stack(
            inner_x,
            display_first + i as f32 * rows::TWO_LINE_PITCH,
            text_w,
        )
    });
    let display_rules = std::array::from_fn(|i| {
        rows::separator(inner_x, display_rows[i].bottom, inner_w)
    });
    let display_switches = std::array::from_fn(|i| {
        rows::centered(
            display_rows[i].center_y,
            SWITCH_W,
            SWITCH_H,
            switch_x,
        )
    });
    let refresh_w = 56.0;
    let refresh_x = inner_right - refresh_w * 3.0;
    let refresh_segments = std::array::from_fn(|i| {
        rows::centered(
            display_rows[2].center_y,
            refresh_w,
            STANDARD_BUTTON_H,
            refresh_x + i as f32 * refresh_w,
        )
    });
    let size_value = Rect::new(
        inner_right - 100.0,
        display_rows[3].label.y + 1.0,
        100.0,
        TextRole::Meta.line_h(),
    );
    let display_panel = Rect::new(
        rx,
        DESK_DISPLAY_TOP,
        rw,
        rows::panel_bottom(display_rows[DESK_DISPLAY_ROWS - 1].bottom) - DESK_DISPLAY_TOP,
    );

    let position_panel_top = display_panel.bottom() + theme::GAP_L;
    let position_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        position_panel_top + rows::PANEL_PAD_Y,
        200.0,
    );
    let title_center = position_title.y + theme::LH_SECTION * 0.5;
    let locate_button = rows::button32(inner_right - 132.0, title_center, 132.0);
    let free_hint = Rect::new(
        locate_button.x - theme::GAP_L - 56.0,
        title_center - theme::LH_HINT * 0.5,
        56.0,
        theme::LH_HINT,
    );
    let position_first = position_title.bottom() + theme::GAP_S;
    let input_x = inner_x + POSITION_LABEL_W + theme::GAP_M;
    let track_x = input_x + POSITION_INPUT_W + theme::GAP_L;
    let track_w = (inner_right - THUMB_MAX_R - track_x).max(8.0);
    let position_rows = std::array::from_fn(|i| {
        let top = position_first + i as f32 * rows::ONE_LINE_PITCH;
        let label = rows::line(TextRole::Label, inner_x, top, POSITION_LABEL_W);
        let input = rows::centered(top + theme::LH_LABEL * 0.5, POSITION_INPUT_W, INPUT_H, input_x);
        let center_y = top + theme::LH_LABEL * 0.5;
        let track = Rect::new(track_x, center_y - SLIDER_TRACK_H * 0.5, track_w, SLIDER_TRACK_H);
        let hit = Rect::new(input.x, input.y, (inner_right - input.x).max(0.0), INPUT_H);
        let separator = if i + 1 < DESK_POSITION_ROWS {
            Some(rows::separator(inner_x, label.bottom(), inner_w))
        } else {
            None
        };
        PositionRowGeom {
            label,
            input,
            track,
            center_y,
            hit,
            separator,
        }
    });
    let position_bottom = rows::panel_bottom(position_rows[DESK_POSITION_ROWS - 1].label.bottom());
    let position_panel = Rect::new(rx, position_panel_top, rw, position_bottom - position_panel_top);

    let stage = Rect::new(l.x, DECK_TOP, DECK_X_W, DESK_STAGE_H);
    DeskGeometry {
        header: l.header(),
        stage,
        caption: Rect::new(
            stage.x,
            stage.bottom() + theme::GAP_S,
            stage.w,
            theme::LH_HINT,
        ),
        right_hint: Rect::new(rx, DESK_RIGHT_HINT_Y, rw, theme::LH_HINT),
        display_panel,
        display_rows,
        display_rules,
        display_switches,
        refresh_segments,
        size_value,
        position_panel,
        position_title,
        free_hint,
        locate_button,
        position_rows,
    }
}

/// 第 `i` 颗卡片胶囊的窗口矩形：前五颗一行，其余第二行，相邻净距 `GAP_XS=4`。
pub fn chip_rect(l: &Layout, i: usize) -> Rect {
    let (col, y) = if i < 5 {
        (i, DESK_CHIPS_Y)
    } else {
        (i - 5, DESK_CHIP_ROW2_Y)
    };
    let x = l.desk_rx() + col as f32 * CHIP_STEP;
    Rect::new(x, y, CHIP_W, CHIP_H)
}

// ─── 共享绘制件（四页 + 弹层）───────────────────────────────────────────────

/// 一帧里的过渡状态：`page` 0→1 是新页淡入 + 6px 上移，`nav` 是侧栏选中块的浮点位置。
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub page: f32,
    pub nav: f32,
    pub scroll_hot: bool,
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
    anim::active()
}

/// 切页时清空补间，避免旧页 hover 串到新页。
pub fn anim_reset() {
    anim::reset();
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

/// 滑杆轨道高度：四个页面统一 4px。
pub(crate) const SLIDER_TRACK_H: f32 = 4.0;

/// 滑块圆圆心的 y = 轨道中心。滑块 top 必须用 [`slider_thumb_top`] 算。
pub(crate) fn slider_center_y(track_y: f32) -> f32 {
    track_y + SLIDER_TRACK_H * 0.5
}

pub(crate) fn slider_thumb_top(track_y: f32, dia: f32) -> f32 {
    slider_center_y(track_y) - dia * 0.5
}

pub(crate) fn rgba(c: Rgb, a: f32) -> D2D1_COLOR_F {
    let mut x = srgb8(c.0, c.1, c.2);
    x.a = a;
    x
}

/// 主窗唯一文字入口：字号/行高/400 字重/0em 字距全部来自 [`TextRole`]。
pub(crate) fn text_aligned(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    role: TextRole,
    align: u8,
    x: f32,
    y: f32,
    w: f32,
    col: Rgb,
) -> Result<()> {
    let mut spec = role.spec(s);
    spec.align = align;
    draw_text(g, &spec, x, y, w, role.line_h(), Mode::Clip, theme::color(col), te)
}

/// 左对齐的一行角色文字；行盒高度不可由调用方压缩。
pub(crate) fn text(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    role: TextRole,
    x: f32,
    y: f32,
    w: f32,
    col: Rgb,
) -> Result<()> {
    text_aligned(g, te, s, role, 0, x, y, w, col)
}

/// 动态摘要专用：真实末尾省略号，不用截断半个字或压字距过关。
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_aligned_ellipsis(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    role: TextRole,
    align: u8,
    x: f32,
    y: f32,
    w: f32,
    col: Rgb,
) -> Result<()> {
    let mut spec = role.spec(s);
    spec.align = align;
    draw_text(g, &spec, x, y, w, role.line_h(), Mode::Ellipsis, theme::color(col), te)
}

/// 四页同一模子的固定页头：底色带 y=30..98，标题 30..62，副标题 70..90。
pub(crate) fn paint_page_header(
    g: &Gfx,
    te: &TextEngine,
    l: &Layout,
    title: &str,
    subtitle: &str,
) -> Result<()> {
    let band = l.header_band();
    fill(g, band.x, band.y, band.w, band.h, 0.0, theme::BG)?;
    let h = l.header();
    text(g, te, title, TextRole::PageTitle, h.title.x, h.title.y, h.title.w, theme::FG)?;
    text(
        g,
        te,
        subtitle,
        TextRole::Hint,
        h.subtitle.x,
        h.subtitle.y,
        h.subtitle.w,
        theme::MUTED2,
    )
}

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
    if max <= 0.5 || view_h <= 1.0 || content_h <= 0.0 {
        return Ok(());
    }
    let a = anim::tween(key, if hot { 1.0 } else { 0.0 }, 0.20);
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
        fill(g, x, y, SWITCH_W, SWITCH_H, SWITCH_H * 0.5, theme::TRACK)?;
        fill(g, x + 3.0, y + 3.0, 17.0, 17.0, 8.5, theme::PANEL_SOFT)?;
        return Ok(());
    }
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    let t = anim::smooth(id + anim::SWITCH_NS, if on { 1.0 } else { 0.0 });
    let mut track = mix((221, 225, 230), accent, t);
    if hovered {
        track = mix(track, (255, 255, 255), 0.10);
    }
    if pressed {
        track = mix(track, theme::FG, 0.14);
    }
    fill(g, x, y, SWITCH_W, SWITCH_H, SWITCH_H * 0.5, track)?;
    let mut kx = x + 3.0 + 15.0 * t;
    if pressed {
        kx += if on { -1.0 } else { 1.0 };
    }
    fill(g, kx, y + 3.0, 17.0, 17.0, 8.5, theme::PANEL)?;
    Ok(())
}

/// 分段控件：浅灰轨道 + 会滑动的白色选中块。
pub(crate) struct SegItem<'a> {
    pub id: u32,
    pub label: &'a str,
    pub on: bool,
    pub w: f32,
}

/// 分段项文字在自己的格子里水平、垂直居中（行盒为 Button 14/20）。
pub(crate) fn seg_label_rect(cell_x: f32, cell_w: f32, y: f32, h: f32) -> (f32, f32, f32, f32) {
    let line_h = TextRole::Button.line_h();
    (cell_x, y + (h - line_h) * 0.5, cell_w, line_h)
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

/// 禁用分段：同一几何与文案角色，整体退灰、不注册命中。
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

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
    if items.is_empty() {
        return Ok(());
    }
    let total: f32 = items.iter().map(|i| i.w).sum();
    let sel = items.iter().position(|i| i.on).unwrap_or(0);
    let off: f32 = items[..sel].iter().map(|i| i.w).sum();
    let px = anim::smooth(group + anim::SEG_X_NS, x + off);
    let pw = anim::smooth(group + anim::SEG_W_NS, items[sel].w);
    let rad = theme::R_BTN;

    fill(g, x, y, total, h, rad, mix(theme::PANEL, theme::LINE_SOFT, 0.55))?;
    stroke(g, x, y, total, h, rad, theme::LINE_SOFT, 1.0)?;
    let mut cx = x;
    for it in items {
        if !it.on && !disabled {
            let f = anim::hover(it.id, st.hover == Some(it.id));
            let p = if st.pressed == Some(it.id) { 1.0 } else { 0.0 };
            let amt = (f * 0.55).max(p);
            if amt > 0.01 {
                fill(
                    g,
                    cx + 2.0,
                    y + 2.0,
                    it.w - 4.0,
                    h - 4.0,
                    rad - 2.0,
                    mix(theme::LINE_SOFT, accent, 0.12 * amt),
                )?;
            }
        }
        cx += it.w;
    }
    theme::shadow(
        g,
        d(px + 2.0, y + 2.0, (pw - 4.0).max(8.0), h - 4.0),
        rad - 3.0,
        0.6,
        0.6,
        0.05,
    )?;
    fill(g, px + 2.0, y + 2.0, (pw - 4.0).max(8.0), h - 4.0, rad - 3.0, theme::PANEL)?;
    stroke(g, px + 2.0, y + 2.0, (pw - 4.0).max(8.0), h - 4.0, rad - 3.0, theme::LINE, 1.0)?;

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
                rad - 3.0,
                mix(theme::PANEL, accent, if pressed { 0.22 } else { 0.10 }),
            )?;
        }
        let (lx, ly, lw, _) = seg_label_rect(cx, it.w, y, h);
        text_aligned(
            g,
            te,
            it.label,
            TextRole::Button,
            2,
            lx,
            ly,
            lw,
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

/// 胶囊内「圆点 + 标签」整组的起始 x：居中，但左右可用留白不得小于 `GAP_M=12`。
fn chip_group_x(x: f32, w: f32, group: f32) -> f32 {
    (x + (w - group) * 0.5).max(x + theme::GAP_M)
}

#[allow(clippy::too_many_arguments)]
fn chip(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    rect: Rect,
    label: &str,
    on: bool,
    enabled: bool,
    accent: Rgb,
) -> Result<()> {
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;
    let pressed = st.pressed == Some(id);
    let hv = anim::hover(id, st.hover == Some(id));
    let tint = (0.16 * hv).max(if pressed { 0.30 } else { 0.0 });
    let bg = if enabled {
        mix(theme::PANEL, accent, tint)
    } else {
        mix(theme::PANEL_SOFT, accent, 0.08 * tint)
    };
    let rad = h * 0.5;
    fill(g, x, y, w, h, rad, bg)?;
    let border = if on && enabled {
        accent
    } else if on {
        theme::accent_line(accent)
    } else if !enabled {
        mix(theme::LINE_SOFT, theme::accent_line(accent), hv.max(if pressed { 1.0 } else { 0.0 }))
    } else {
        mix(theme::LINE, theme::accent_line(accent), hv.max(if pressed { 1.0 } else { 0.0 }))
    };
    stroke(g, x, y, w, h, rad, border, if on && !enabled { 1.5 } else { 1.0 })?;
    let spec = TextRole::Body.spec(label);
    let (tw, _) = te.measure(&spec, w - theme::GAP_XL);
    let dot = 6.0;
    let gap = theme::GAP_XS;
    let group = dot + gap + tw;
    let sx = chip_group_x(x, w, group);
    fill(
        g,
        sx,
        y + h * 0.5 - dot * 0.5,
        dot,
        dot,
        dot * 0.5,
        if enabled { accent } else { theme::LINE },
    )?;
    text(
        g,
        te,
        label,
        TextRole::Body,
        sx + dot + gap,
        y + (h - TextRole::Body.line_h()) * 0.5,
        tw + 1.0,
        if on && enabled {
            theme::accent_ink(accent)
        } else if enabled {
            theme::MUTED
        } else {
            theme::MUTED2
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
        crate::app_dialog::paint_overlay(g, te, st, hits)?;
    }
    out
}

#[allow(clippy::too_many_lines)]
fn paint_pages(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
    anim: Anim,
) -> Result<()> {
    anim::begin_frame();
    let w = g.w;
    let h = g.h;
    let accent = (st.accent[0], st.accent[1], st.accent[2]);

    fill(g, 0.0, 0.0, w, h, 0.0, theme::BG)?;
    fill(g, 0.0, 0.0, Layout::RAIL, h, 0.0, theme::RAIL)?;
    fill(g, Layout::RAIL - 1.0, 0.0, 1.0, h, 0.0, theme::LINE)?;

    // logo：白卡 + 深边 + 固定品牌蓝点（不跟随 accent）。
    fill(g, 17.0, 17.0, 30.0, 30.0, 8.0, theme::PANEL)?;
    stroke(g, 17.0, 17.0, 30.0, 30.0, 8.0, (39, 43, 51), 2.0)?;
    fill(g, 26.0, 26.0, 12.0, 12.0, 3.0, (76, 154, 255))?;

    let nav_y0 = 68.0;
    let nav_step = 45.0;
    let sel = st.page.nav_index();
    let pill_y = nav_y0 + anim.nav.clamp(0.0, (NAV_ITEMS.len() - 1) as f32) * nav_step;
    theme::shadow(g, d(11.5, pill_y, 40.0, 40.0), 10.0, 1.0, 0.5, 0.05)?;
    fill(g, 11.5, pill_y, 40.0, 40.0, 10.0, theme::PANEL)?;
    stroke(g, 11.5, pill_y, 40.0, 40.0, 10.0, theme::LINE, 1.0)?;
    for (i, item) in NAV_ITEMS.iter().enumerate() {
        let y = nav_y0 + i as f32 * nav_step;
        let nav_id = ID_NAV0 + i as u32;
        if i != sel {
            let nh = anim::hover(nav_id, st.hover == Some(nav_id));
            if nh > 0.01 {
                let bg = mix(theme::RAIL, (246, 247, 249), nh);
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
            theme::MUTED2
        };
        icons::draw(g, item.icon, 21.5, y + 10.0, 20.0, color, 1.6)?;
        hits.push(Hit {
            id: ID_NAV0 + i as u32,
            rect: r(11.5, y, 40.0, 40.0),
            clip: None,
            z: 10 + i as u32,
        });
    }
    // 版本号：Version 12/18，左下角离底/离栏左都用 GAP_L。
    let version = TextRole::Version;
    text(
        g,
        te,
        &data.version,
        version,
        16.0,
        h - theme::GAP_L - version.line_h(),
        40.0,
        theme::MUTED2,
    )?;

    // 标题栏三键（保留原形；不属排版规则范围）。
    const TB_HOVER: Rgb = (228, 230, 234);
    let tb_x0 = |i: usize| titlebar_cell_x(w, i);
    let mut tb_h = [0.0f32; 3];
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        let on = st.hover == Some(*id) || st.pressed == Some(*id);
        tb_h[i] = anim::hover(*id, on);
        if tb_h[i] > 0.004 {
            let close = *id == ID_TB_CLOSE;
            let bg = if close { theme::DANGER } else { TB_HOVER };
            let bg = if st.pressed == Some(*id) {
                mix(bg, (0, 0, 0), if close { 0.16 } else { 0.10 })
            } else {
                bg
            };
            theme::fill_a(g, d(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H), 0.0, bg, tb_h[i])?;
        }
    }
    let tb_ink = |i: usize, hot: Rgb| mix(theme::MUTED2, hot, tb_h[i]);
    let tb_y = 8.0;
    icons::draw(g, Icon::Minimize, tb_x0(0) + 17.0, tb_y, 14.0, tb_ink(0, theme::FG), 1.5)?;
    icons::draw(
        g,
        if anim.maxed { Icon::Restore } else { Icon::Maximize },
        tb_x0(1) + 17.0,
        tb_y,
        14.0,
        tb_ink(1, theme::FG),
        1.5,
    )?;
    icons::draw(
        g,
        Icon::Close,
        tb_x0(2) + 17.0,
        tb_y,
        14.0,
        tb_ink(2, theme::PANEL),
        1.5,
    )?;
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        hits.push(Hit {
            id: *id,
            rect: r(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H),
            clip: None,
            z: 95,
        });
    }

    let l = Layout::new(w, h);
    let page_p = anim.page.clamp(0.0, 1.0);
    let page_dy = 6.0 * (1.0 - page_p);

    if st.page == Page::Dock {
        let m = crate::dock::metrics(&l, st.dock_scroll);
        let spec = m.spec;
        let viewport = spec.viewport;
        let sdisp = m.display_offset;
        let dy = spec.display_dy(sdisp, page_dy);
        let stage = crate::dock::preview_stage(&l);
        let sy = stage.1 + dy;
        // 透明洞只挖正文视口内的预览舞台；边框/文字仍在下方正常绘制。
        g.push_clip_rect(d(viewport.x, viewport.y, viewport.w, viewport.h));
        g.punch_round(d(stage.0, sy, stage.2, stage.3), theme::R_PANEL)?;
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
            let strength = spec.fade_strength(sdisp);
            if strength > 0.001 {
                let band = 44.0_f32.min(viewport.h);
                let fade = d(viewport.x, viewport.y + viewport.h - band, viewport.w, band);
                let (fg, stops) = linear_two(180.0, fade, rgba(theme::BG, 0.0), rgba(theme::BG, 0.94 * strength));
                grad_fill_round(g, fade, 0.0, &fg, &stops)?;
            }
            scrollbar(g, spec, sdisp, anim.scroll_hot, anim::SCROLLBAR_NS)?;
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
            let spec = crate::settings::scroll_spec(&l);
            let viewport = spec.viewport;
            let sdisp = anim::tween(anim::SCROLL_NS + 1, st.settings_scroll, 0.18);
            let dy = -sdisp + page_dy;
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(viewport));
            let body = crate::settings::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            body?;
            if page_dy.abs() > 0.01 {
                g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, page_dy));
            }
            let header = crate::settings::paint_header(g, te, &l);
            if page_dy.abs() > 0.01 {
                g.reset_transform();
            }
            header?;
            scrollbar(g, spec, sdisp, anim.scroll_hot, anim::SCROLLBAR_NS + 1)
        });
    }

    // 桌面卡片页（四页表保证没有第五页）。
    hits.set_offset(0.0, page_dy);
    let page_ret = page_layer(g, page_p, page_dy, || paint_desktop(g, te, st, data, &l, hits, accent));
    hits.clear_offset();
    page_ret
}

#[allow(clippy::too_many_lines)]
fn paint_desktop(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    l: &Layout,
    hits: &mut HitTable,
    accent: Rgb,
) -> Result<()> {
    let geo = geometry(l);
    let current = data
        .selected_card()
        .map(|c| c.view.title.clone())
        .unwrap_or_else(|| "暂无卡片".into());
    let subtitle = format!("{} 张在桌面 · 当前编辑：{}", st.cards_on_desk, current);
    paint_page_header(g, te, l, "桌面卡片", &subtitle)?;

    // ─── 卡堆舞台：透明洞 + WUC 背板 + 深纱/反光 ──────────────────────────────
    let deck = (
        geo.stage.x,
        geo.stage.y,
        geo.stage.w,
        geo.stage.h,
    );
    let deck_rect = d(deck.0, deck.1, deck.2, deck.3);
    g.punch_round(deck_rect, theme::R_CARD)?;
    theme::fill_a(g, deck_rect, theme::R_CARD, (10, 16, 24), 0.55)?;
    let (sheen, sheen_stops) = linear_two(
        180.0,
        d(deck.0, deck.1, deck.2, 190.0),
        rgba((255, 255, 255), 0.075),
        rgba((255, 255, 255), 0.0),
    );
    grad_fill_round(g, d(deck.0, deck.1, deck.2, 190.0), theme::R_CARD, &sheen, &sheen_stops)?;

    let deck_pos = anim::tween(anim::DECK_NS, st.selected_card as f32, 0.46);
    let deck_center = deck.1 + deck.3 * 0.5;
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
    slides.sort_by(|a, b| {
        let da = (a.0 as f32 - deck_pos).abs();
        let db = (b.0 as f32 - deck_pos).abs();
        db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
    });
    g.push_clip_rect(deck_rect);
    for &(_, cx, cy, cw, ch, scale) in &slides {
        preview::punch_card(g, cx, cy, cw, ch, scale)?;
    }
    g.pop_clip_rect();

    g.push_clip_round(deck_rect, theme::R_CARD)?;
    if slides.is_empty() {
        // 空态：标题 16/24 + GAP_S + 说明 14/20，整块在舞台内居中，周边留白用 GAP_XL。
        let block_h = TextRole::SectionTitle.line_h() + theme::GAP_S + TextRole::Hint.line_h();
        let top = deck.1 + (deck.3 - block_h) * 0.5;
        text_aligned(
            g,
            te,
            "桌面上还没有卡片",
            TextRole::SectionTitle,
            2,
            deck.0 + theme::GAP_XL,
            top,
            deck.2 - theme::GAP_XL * 2.0,
            theme::ON_DARK_FG,
        )?;
        text_aligned(
            g,
            te,
            "点上方灰色的胶囊挑一张",
            TextRole::Hint,
            2,
            deck.0 + theme::GAP_XL,
            top + TextRole::SectionTitle.line_h() + theme::GAP_S,
            deck.2 - theme::GAP_XL * 2.0,
            theme::ON_DARK_MUTED,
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
            g.push_clip_round_hole(
                deck_rect,
                theme::R_CARD,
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
                Stop { pos: 0.0, color: rgba(accent, 0.11) },
                Stop { pos: 1.0, color: rgba(accent, 0.0) },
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
    let fade_h = DECK_FADE_H.min(deck.3 * 0.5);
    let (ftop, ftop_stops) = linear_two(
        180.0,
        d(deck.0, deck.1, deck.2, fade_h),
        rgba((10, 15, 22), 0.50),
        rgba((10, 15, 22), 0.0),
    );
    grad_fill_round(g, d(deck.0, deck.1, deck.2, fade_h), 0.0, &ftop, &ftop_stops)?;
    let fbot_y = deck.1 + deck.3 - fade_h;
    let (fbot, fbot_stops) = linear_two(
        180.0,
        d(deck.0, fbot_y, deck.2, fade_h),
        rgba((10, 15, 22), 0.0),
        rgba((10, 15, 22), 0.50),
    );
    grad_fill_round(g, d(deck.0, fbot_y, deck.2, fade_h), 0.0, &fbot, &fbot_stops)?;
    g.pop_clip_round();
    stroke_a(g, deck.0, deck.1, deck.2, deck.3, theme::R_CARD, rgba((255, 255, 255), 0.10), 1.0)?;
    if selected.as_ref().is_some_and(|c| c.enabled()) {
        hits.push(Hit {
            id: ID_CARD,
            rect: r(scx, scy, scw, sch),
            clip: Some(r(deck.0, deck.1, deck.2, deck.3)),
            z: 80,
        });
    }
    if let Some(card) = selected.as_ref() {
        let caption = format!(
            "实际大小 {} × {} · 这里放大 {:.1} 倍",
            card.view.size[0] as i32,
            card.view.size[1] as i32,
            sscale
        );
        text_aligned_ellipsis(
            g,
            te,
            &caption,
            TextRole::Hint,
            2,
            geo.caption.x,
            geo.caption.y,
            geo.caption.w,
            theme::MUTED2,
        )?;
    }

    // ─── 右栏：说明 → 胶囊 → 两个控制面板 ───────────────────────────────────
    text(g, te, "点选卡片进行设置 · 亮色为正在桌面显示", TextRole::Hint, geo.right_hint.x, geo.right_hint.y, geo.right_hint.w, theme::MUTED2)?;
    let chips = data.desk_chips();
    for (i, c) in chips.iter().enumerate() {
        let rect = chip_rect(l, i);
        let id = ID_CHIP0 + i as u32;
        chip(
            g,
            te,
            st,
            id,
            rect,
            c.kind.display_name(),
            c.select_pos == Some(data.selected),
            c.enabled,
            accent,
        )?;
        hits.push(Hit { id, rect, clip: None, z: 20 + i as u32 });
    }

    fill(g, geo.display_panel.x, geo.display_panel.y, geo.display_panel.w, geo.display_panel.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, geo.display_panel.x, geo.display_panel.y, geo.display_panel.w, geo.display_panel.h, theme::R_PANEL, theme::LINE, 1.0)?;
    for sep in &geo.display_rules {
        fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)?;
    }
    let display_copy = [
        ("显示在桌面", "关掉后卡片从桌面消失，尺寸与位置保留"),
        ("固定位置", "固定后拖动不会移动它"),
        ("刷新间隔", "每秒读一次本机传感器"),
        ("尺寸", "按卡片类型定死，不单独调"),
    ];
    for (i, (label, hint)) in display_copy.iter().enumerate() {
        let s = geo.display_rows[i];
        text(g, te, label, TextRole::Label, s.label.x, s.label.y, s.label.w, theme::FG)?;
        if i != 2 {
            text(g, te, hint, TextRole::Hint, s.hint.x, s.hint.y, s.hint.w, theme::MUTED2)?;
        }
    }
    switch_ex(g, st, ID_SHOW, geo.display_switches[0].x, geo.display_switches[0].y, st.show_on_desk, accent, false)?;
    hits.push(Hit { id: ID_SHOW, rect: geo.display_switches[0], clip: None, z: 91 });
    let template = st.selected_is_template;
    let on_desk = selected.as_ref().is_some_and(|c| c.enabled());
    switch_ex(g, st, ID_PIN, geo.display_switches[1].x, geo.display_switches[1].y, st.pin, accent, template)?;
    if !template {
        hits.push(Hit { id: ID_PIN, rect: geo.display_switches[1], clip: None, z: 91 });
    }
    let rate_items = [
        SegItem { id: ID_RATE0, label: "1 秒", on: st.rate_secs == RATE_SECS[0], w: 56.0 },
        SegItem { id: ID_RATE0 + 1, label: "2 秒", on: st.rate_secs == RATE_SECS[1], w: 56.0 },
        SegItem { id: ID_RATE0 + 2, label: "5 秒", on: st.rate_secs == RATE_SECS[2], w: 56.0 },
    ];
    let seg = geo.refresh_segments[0];
    let rate_hint = if template { "显示到桌面后可调整" } else { display_copy[2].1 };
    text(g, te, rate_hint, TextRole::Hint, geo.display_rows[2].hint.x, geo.display_rows[2].hint.y, geo.display_rows[2].hint.w, theme::MUTED2)?;
    if template {
        segmented_disabled(g, te, st, accent, theme::MUTED2, ID_RATE0, seg.x, seg.y, seg.h, &rate_items)?;
    } else {
        segmented(g, te, st, accent, theme::MUTED2, ID_RATE0, seg.x, seg.y, seg.h, &rate_items, hits)?;
    }
    let size_text = selected
        .as_ref()
        .map(|c| format!("{} × {}", c.view.size[0] as i32, c.view.size[1] as i32))
        .unwrap_or_else(|| "—".into());
    text_aligned(
        g,
        te,
        &size_text,
        TextRole::Meta,
        1,
        geo.size_value.x,
        geo.size_value.y,
        geo.size_value.w,
        if template { theme::MUTED2 } else { theme::MUTED },
    )?;

    fill(g, geo.position_panel.x, geo.position_panel.y, geo.position_panel.w, geo.position_panel.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, geo.position_panel.x, geo.position_panel.y, geo.position_panel.w, geo.position_panel.h, theme::R_PANEL, theme::LINE, 1.0)?;
    text(g, te, "位置", TextRole::SectionTitle, geo.position_title.x, geo.position_title.y, geo.position_title.w, theme::FG)?;
    text(g, te, "自由摆放", TextRole::Hint, geo.free_hint.x, geo.free_hint.y, geo.free_hint.w, theme::MUTED2)?;

    let locate_h = if on_desk { anim::hover(ID_LOCATE, st.hover == Some(ID_LOCATE)) } else { 0.0 };
    if locate_h > 0.001 {
        fill(g, geo.locate_button.x, geo.locate_button.y, geo.locate_button.w, geo.locate_button.h, theme::R_BTN, mix(theme::PANEL, accent, 0.10 * locate_h))?;
    }
    let locate_icon = if on_desk {
        mix(theme::accent_line(accent), accent, locate_h)
    } else {
        theme::DISABLED_INK
    };
    let locate_ink = if on_desk {
        mix(theme::MUTED2, theme::accent_ink(accent), locate_h)
    } else {
        theme::DISABLED_INK
    };
    let b = geo.locate_button;
    icons::draw(g, Icon::Diamond, b.x + 13.0, b.y + 9.0, 14.0, locate_icon, 1.4)?;
    text(g, te, "在桌面上高亮", TextRole::Button, b.x + 35.0, b.y + 6.0, 84.0, locate_ink)?;
    if on_desk {
        hits.push(Hit { id: ID_LOCATE, rect: b, clip: None, z: 93 });
    }

    let row_copy = [("X", EditTarget::DeskX), ("Y", EditTarget::DeskY), ("间距", EditTarget::DeskGap)];
    let style = crate::edit::EditStyle::numeric();
    for (i, (lab, target)) in row_copy.iter().enumerate() {
        let row = geo.position_rows[i];
        if let Some(sep) = row.separator {
            fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)?;
        }
        text(g, te, lab, TextRole::Label, row.label.x, row.label.y, row.label.w, if template { theme::MUTED2 } else { theme::FG })?;
        fill(g, row.input.x, row.input.y, row.input.w, row.input.h, style.radius, style.background)?;
        stroke(g, row.input.x, row.input.y, row.input.w, row.input.h, style.radius, style.border, 1.0)?;
        if !crate::edit::is_editing(st, *target) {
            let val = match target {
                EditTarget::DeskX => st.x.to_string(),
                EditTarget::DeskY => st.y.to_string(),
                _ => st.gap.to_string(),
            };
            let shown = if template { "—".to_string() } else { val };
            text_aligned(
                g,
                te,
                &shown,
                TextRole::Body,
                1,
                row.input.x + style.pad_x_dip,
                row.input.y + (row.input.h - TextRole::Body.line_h()) * 0.5,
                row.input.w - style.pad_x_dip * 2.0,
                if template { theme::MUTED2 } else { theme::FG },
            )?;
        }
        let frac = match target {
            EditTarget::DeskX => (st.x as f32 / 1920.0).clamp(0.0, 1.0),
            EditTarget::DeskY => (st.y as f32 / 1080.0).clamp(0.0, 1.0),
            _ => (st.gap as f32 / 40.0).clamp(0.0, 1.0),
        };
        fill(g, row.track.x, row.track.y, row.track.w, row.track.h, 2.0, theme::TRACK)?;
        if !template {
            let fill_w = row.track.w * frac;
            if fill_w > 0.0 {
                fill(g, row.track.x, row.track.y, fill_w.max(4.0), row.track.h, 2.0, accent)?;
            }
            let dia = 15.0;
            let tx = row.track.x + fill_w - dia * 0.5;
            let ty = slider_thumb_top(row.track.y, dia);
            fill(g, tx, ty, dia, dia, dia * 0.5, theme::PANEL)?;
            stroke(g, tx, ty, dia, dia, dia * 0.5, theme::THUMB_LINE, 1.0)?;
        }
        if !template {
            let id = [ID_X, ID_Y, ID_GAP][i];
            hits.push(Hit { id, rect: row.hit, clip: None, z: 93 });
        }
    }
    Ok(())
}

/// 桌面页位置滑杆的轨道（绘制/壳层拖动共用）；`row`：0=X，1=Y，2=间距。
pub fn position_slider_track(l: &Layout, row: usize) -> Option<Rect> {
    geometry(l)
        .position_rows
        .get(row)
        .map(|r| r.track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::TWO_LINE_PITCH;

    #[test]
    fn titlebar_three_cells_fill_the_right_corner() {
        let w = 992.0;
        let xs: Vec<f32> = (0..3).map(|i| titlebar_cell_x(w, i)).collect();
        assert_eq!(xs, vec![848.0, 896.0, 944.0]);
        assert!((xs[1] - (xs[0] + TB_CELL_W)).abs() < 1e-3);
        assert!((xs[2] + TB_CELL_W - w).abs() < 1e-3);
        assert_eq!(TB_CELL_H, 30.0);
    }

    #[test]
    fn deck_keeps_selected_centered_and_neighbours_one_step_away() {
        let center = 100.0 + 526.0 * 0.5;
        assert!((deck_slide_center(center, 2.0, 2) - center).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 3) - (center + DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 1) - (center - DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 2) - (center - DECK_STEP * 0.5)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 3) - (center + DECK_STEP * 0.5)).abs() < 1e-3);
    }

    #[test]
    fn deck_dim_matches_webview_opacity() {
        assert!((deck_slide_alpha(2.0, 2) - 1.0).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 1) - 0.42).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 3) - 0.42).abs() < 1e-6);
        let mid = deck_slide_alpha(2.5, 3);
        assert!(mid > 0.42 && mid < 1.0);
    }

    #[test]
    fn slider_thumb_centers_on_track() {
        for track_y in [203.0, 345.8, 408.0, 498.3, 536.3, 574.3] {
            for dia in [8.0, 10.0, 15.0, 17.0] {
                let top = slider_thumb_top(track_y, dia);
                let center = top + dia * 0.5;
                assert!((center - (track_y + SLIDER_TRACK_H * 0.5)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn segmented_label_is_centered_in_cell() {
        for (x, w) in [(790.185_f32, 56.0_f32), (828.0, 88.0), (922.0, 94.3)] {
            let (lx, ly, lw, lh) = seg_label_rect(x, w, 352.0, 32.0);
            assert_eq!((lx, lw, lh), (x, w, TextRole::Button.line_h()));
            assert_eq!(ly, 352.0 + 6.0);
            assert!(((lx + lw * 0.5) - (x + w * 0.5)).abs() < 1e-6);
            assert!(((ly + lh * 0.5) - (352.0 + 16.0)).abs() < 1e-6);
        }
    }

    #[test]
    fn chip_group_is_centered_and_keeps_token_padding() {
        for (group, w) in [(38.0, 92.5_f32), (52.0, 92.0), (66.26, 92.0)] {
            let x = 496.0;
            let sx = chip_group_x(x, w, group);
            let left = sx - x;
            let right = x + w - (sx + group);
            assert!((left - right).abs() < 1e-5);
            assert!(left >= theme::GAP_M && right >= theme::GAP_M);
        }
        // 组宽过大时保底 GAP_M=12，仅返回最小正内边距；真实四字组不会走到这里。
        assert_eq!(chip_group_x(496.0, CHIP_W, 90.0), 496.0 + theme::GAP_M);
        assert_eq!(CHIP_STEP - CHIP_W, theme::GAP_XS);
    }

    #[test]
    fn desktop_geometry_derives_from_stack_and_tokens() {
        let l = Layout::new(992.0, 672.0);
        let g = geometry(&l);
        assert_eq!(g.header.title, Rect::new(80.0, 30.0, 896.0, 32.0));
        assert_eq!(g.header.subtitle, Rect::new(80.0, 70.0, 896.0, 20.0));
        assert_eq!(g.stage, Rect::new(80.0, 98.0, 400.0, 528.0));
        assert_eq!(g.right_hint.y, 98.0);
        assert_eq!(g.display_panel.y, 214.0);
        assert_eq!(g.display_panel.x, 496.0);
        assert_eq!(g.display_panel.w, 480.0);
        // 第一个面板首行上留白与末行下留白。
        assert_eq!(g.display_rows[0].label.y - g.display_panel.y, 12.0);
        assert_eq!(g.display_panel.bottom() - g.display_rows[3].bottom, 12.0);
        assert_eq!(g.display_rows[0].label.x - g.display_panel.x, 16.0);
        assert_eq!(g.display_panel.right() - g.display_switches[0].right(), 16.0);
        // 两行项节奏 60，规则在 16px 带内居中。
        for i in 0..3 {
            let s = g.display_rows[i];
            assert_eq!(s.hint.y - s.label.y, 24.0);
            assert_eq!(g.display_rows[i + 1].label.y - s.label.y, TWO_LINE_PITCH);
            assert_eq!(g.display_rules[i].prev_bottom, s.bottom);
            assert_eq!(g.display_rules[i].rule.y - s.bottom, 8.0);
            assert_eq!(g.display_rows[i + 1].label.y - (g.display_rules[i].rule.y + 1.0), 7.0);
        }
        assert_eq!(g.display_switches[0].y + g.display_switches[0].h * 0.5, g.display_rows[0].center_y);
        assert_eq!(g.display_switches[1].y + g.display_switches[1].h * 0.5, g.display_rows[1].center_y);
        for seg in g.refresh_segments {
            assert_eq!(seg.y + seg.h * 0.5, g.display_rows[2].center_y);
            assert_eq!(seg.h, 32.0);
        }
        assert_eq!(g.size_value.y, g.display_rows[3].label.y + 1.0);
        assert_eq!(g.size_value.right(), g.display_panel.right() - 16.0);
        // 面板间 16；位置面板 = SectionTitle + GAP_S + 三条单行项（含线节奏 36）。
        assert_eq!(g.position_panel.y - g.display_panel.bottom(), 16.0);
        assert_eq!(g.position_title.y - g.position_panel.y, 12.0);
        assert_eq!(g.position_rows[0].label.y - g.position_title.bottom(), 8.0);
        for i in 0..2 {
            let a = g.position_rows[i];
            let b = g.position_rows[i + 1];
            assert_eq!(b.label.y - a.label.y, rows::ONE_LINE_PITCH);
            let sep = a.separator.expect("前两行必须有分割线");
            assert_eq!(sep.rule.y - a.label.bottom(), 8.0);
            assert_eq!(b.label.y - (sep.rule.y + 1.0), 7.0);
        }
        for r in g.position_rows {
            assert_eq!(r.input.y + r.input.h * 0.5, r.center_y);
            assert_eq!(r.track.y + r.track.h * 0.5, r.center_y);
            assert_eq!(r.label.y + r.label.h * 0.5, r.center_y);
            assert!(r.track.right() + THUMB_MAX_R <= g.position_panel.right() - 16.0 + 0.001);
        }
        assert_eq!(g.position_panel.bottom(), g.stage.bottom());
        assert_eq!(g.caption.y - g.stage.bottom(), 8.0);
        assert_eq!(g.caption.bottom(), 654.0);
        assert!(g.caption.bottom() <= l.h);
        // 按钮32高，图标/文字组与标题行盒中心同高且左右内边距 >= 12。
        assert_eq!(g.locate_button.h, 32.0);
        assert_eq!(g.locate_button.y + g.locate_button.h * 0.5, g.position_title.y + 12.0);
        assert_eq!(g.locate_button.right(), g.position_panel.right() - 16.0);
        assert!(g.free_hint.right() + 16.0 <= g.locate_button.x);
        assert_eq!(g.position_panel.bottom(), g.position_rows[2].label.bottom() + 12.0);
    }

    #[test]
    fn desktop_wide_expands_right_column_without_breaking_end_lines() {
        for width in [992.0, 1200.0, 1440.0, 1920.0] {
            let l = Layout::new(width, 720.0);
            let g = geometry(&l);
            assert_eq!(g.stage.right() + 16.0, g.right_hint.x);
            assert_eq!(g.caption.y, 634.0);
            assert_eq!(g.display_panel.bottom(), 462.0);
            assert_eq!(g.position_panel.bottom(), 626.0);
            assert!(g.refresh_segments[2].right() <= g.display_panel.right() - 16.0 + 0.01);
        }
    }

    #[test]
    fn desktop_chips_fill_five_columns_per_row_with_token_gap() {
        for width in [992.0_f32, 1440.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let rx = l.desk_rx();
            let first: Vec<Rect> = (0..5).map(|i| chip_rect(&l, i)).collect();
            let second: Vec<Rect> = (5..10).map(|i| chip_rect(&l, i)).collect();
            assert_eq!(first[0], Rect::new(rx, 126.0, 92.0, 32.0));
            assert_eq!(second[0], Rect::new(rx, 166.0, 92.0, 32.0), "第二行必须回到内容列左缘");
            for row in [&first, &second] {
                for i in 0..4 {
                    assert_eq!(row[i + 1].x - row[i].right(), theme::GAP_XS);
                }
                assert!(row[4].right() <= l.right(), "row right {} > {}", row[4].right(), l.right());
            }
            assert_eq!(second[0].y - first[0].bottom(), theme::GAP_S);
            assert_eq!(geometry(&l).display_panel.y - second[0].bottom(), theme::GAP_L);
        }
    }
}
