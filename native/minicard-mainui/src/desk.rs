//! 桌面卡片页（P1 第一屏）。
//!
//! 几何取自 `docs/verify/mainui/rects-0.1.5.json`（992×670 客户区）：
//! rail 64、左栏 x=84 / 右栏 x=504、deck 400×526、标题 18/600、副标题 14.5/500。
//! 真实卡片预览复用 `minicard_cards::perf::paint_body`（P0 已验证），1.4×。
//!
//! 这个模块只画一帧，不 `g.begin()/end()`；命中表由 `HitTable` 带出。

use minicard_draw::color::srgb8;
use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two, Grad, Radial, Stop};
use minicard_draw::image;
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use crate::data::PreviewData;
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::preview;
use crate::state::{MainState, Page};
use crate::theme;

// ─── 稳定 id（P1 的 hit 先用常量；以后由页面注册表发号）───
pub const ID_ADD: u32 = 1;
pub const ID_NAV0: u32 = 10;
pub const ID_CHIP0: u32 = 20;
pub const ID_CARD: u32 = 30;
pub const ID_SHOW: u32 = 40;
pub const ID_PIN: u32 = 41;
pub const ID_RATE0: u32 = 50;
pub const ID_X: u32 = 60;
pub const ID_Y: u32 = 61;
pub const ID_GAP: u32 = 62;
pub const ID_LOCATE: u32 = 63;
pub const ID_TB_MIN: u32 = 210;
pub const ID_TB_MAX: u32 = 211;
pub const ID_TB_CLOSE: u32 = 212;

type Rgb = (u8, u8, u8);

const BG: Rgb = (244, 245, 247);
const RAIL: Rgb = (236, 237, 239);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (238, 240, 243);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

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
    viewport: Rect,
    content_bottom: f32,
    offset: f32,
    hot: bool,
    key: u32,
) -> Result<()> {
    let view_h = viewport.h;
    let content_h = content_bottom - viewport.y;
    let max = (content_h - view_h).max(0.0);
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

pub(crate) fn rgba(c: Rgb, a: f32) -> D2D1_COLOR_F {
    let mut x = srgb8(c.0, c.1, c.2);
    x.a = a;
    x
}

fn text_a(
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
    c: D2D1_COLOR_F,
) -> Result<()> {
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = weight;
    draw_text(g, &spec, x, y, w, h, Mode::Clip, c, te)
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
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = weight;
    let col = srgb8(c.0, c.1, c.2);
    draw_text(g, &spec, x, y, w, h, Mode::Clip, col, te)?;
    // 分级补墨（P2 §2.1）：13.5 档 0.18/50%，14–15.5 档 0.22/55%，标题/粗体不补。
    let (dx, alpha) = if size < 14.0 {
        (0.18, 0.50)
    } else if size <= 15.5 && weight < 600 {
        (0.22, 0.55)
    } else {
        (0.0, 0.0)
    };
    if dx > 0.0 {
        let mut c2 = col;
        c2.a = alpha;
        draw_text(g, &spec, x + dx, y, w, h, Mode::Clip, c2, te)?;
        draw_text(g, &spec, x - dx, y, w, h, Mode::Clip, c2, te)?;
    }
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    accent: Rgb,
    group: u32,
    x: f32,
    y: f32,
    h: f32,
    items: &[SegItem<'_>],
    hits: &mut HitTable,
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
        if !it.on {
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
        text(
            g,
            te,
            it.label,
            13.0,
            20.0,
            500,
            cx + 9.0,
            y + (h - 21.0) * 0.5 + 0.5,
            it.w - 14.0,
            21.0,
            if it.on { theme::accent_ink(accent) } else { MUTED },
        )?;
        hits.push(Hit {
            id: it.id,
            rect: r(cx, y, it.w, h),
            clip: None,
            z: 90,
        });
        cx += it.w;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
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
    accent: Rgb,
) -> Result<()> {
    let pressed = st.pressed == Some(id);
    let hv = crate::anim::hover(id, st.hover == Some(id));
    let tint = (0.16 * hv).max(if pressed { 0.30 } else { 0.0 });
    fill(g, x, y, w, h, h * 0.5, mix(PANEL, accent, tint))?;
    stroke(
        g,
        x,
        y,
        w,
        h,
        h * 0.5,
        if on {
            accent
        } else {
            mix(LINE, theme::accent_line(accent), hv.max(if pressed { 1.0 } else { 0.0 }))
        },
        1.0,
    )?;
    // 0.1.5 的 chip 左侧有一个小圆点（强调色）
    fill(g, x + 10.0, y + h * 0.5 - 3.0, 6.0, 6.0, 3.0, accent)?;
    text(
        g,
        te,
        label,
        13.0,
        18.0,
        500,
        x + 20.0,
        y + 6.0,
        w - 28.0,
        18.0,
        if on { theme::accent_ink(accent) } else { MUTED },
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
    crate::anim::begin_frame();
    let w = g.w;
    let h = g.h;
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let ink = theme::accent_ink(accent);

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
    let pill_y = nav_y0 + anim.nav.clamp(0.0, 4.0) * nav_step;
    theme::shadow(g, d(11.5, pill_y, 40.0, 40.0), 10.0, 1.0, 0.5, 0.05)?;
    fill(g, 11.5, pill_y, 40.0, 40.0, 10.0, PANEL)?;
    stroke(g, 11.5, pill_y, 40.0, 40.0, 10.0, LINE, 1.0)?;
    for i in 0..5usize {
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
        let icon = [
            Icon::Desk,
            Icon::Library,
            Icon::Dock,
            Icon::Appearance,
            Icon::Settings,
        ][i];
        icons::draw(g, icon, 21.5, y + 10.0, 20.0, color, 1.6)?;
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
        12.0,
        17.0,
        400,
        16.0,
        h - 24.0,
        40.0,
        17.0,
        MUTED2,
    )?;

    // 标题栏按钮（最小化 / 最大化 / 关闭）
    // 位置对齐 0.1.5：三键中心 x = w−120 / w−71.5 / w−24，图标中心 y=15。
    let tb_y = 8.0;
    let tb_x = [w - 127.0, w - 79.0, w - 31.0];
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        if st.hover == Some(*id) || st.pressed == Some(*id) {
            let pressed = st.pressed == Some(*id);
            let bg = if *id == ID_TB_CLOSE {
                if pressed {
                    (242, 210, 210)
                } else {
                    (250, 232, 232)
                }
            } else if pressed {
                (226, 229, 234)
            } else {
                (238, 240, 243)
            };
            fill(g, tb_x[i] - 7.0, 1.0, 28.0, 28.0, 6.0, bg)?;
        }
    }
    icons::draw(g, Icon::Minimize, tb_x[0], tb_y, 14.0, MUTED2, 1.5)?;
    icons::draw(
        g,
        if anim.maxed {
            Icon::Restore
        } else {
            Icon::Maximize
        },
        tb_x[1],
        tb_y,
        13.0,
        MUTED2,
        1.4,
    )?;
    let close_color = if st.hover == Some(ID_TB_CLOSE) {
        theme::DANGER
    } else {
        MUTED2
    };
    icons::draw(g, Icon::Close, tb_x[2], tb_y, 14.0, close_color, 1.5)?;
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        hits.push(Hit {
            id: *id,
            rect: r(tb_x[i] - 7.0, 1.0, 28.0, 28.0),
            clip: None,
            z: 95,
        });
    }

    // 页面分发：rail/标题栏已画完，内容交给各页
    let l = Layout::new(w, h);
    let page_p = anim.page.clamp(0.0, 1.0);
    let page_dy = 6.0 * (1.0 - page_p);
    if st.page == Page::Lib {
        return page_layer(g, page_p, page_dy, || {
            crate::library::paint_content(g, te, st, data, &l, hits)
        });
    }
    if st.page == Page::Dock {
        return page_layer(g, page_p, 0.0, || {
            let viewport = r(64.0, 30.0, w - 64.0, h - 30.0);
            let sdisp = crate::anim::tween(crate::anim::SCROLL_NS, st.dock_scroll, 0.18);
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, -sdisp + page_dy));
            hits.set_offset(0.0, -sdisp);
            hits.set_clip(Some(viewport));
            let r = crate::dock::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            if h < 740.0 {
                // 底部渐隐：Dock 页内容比 670 高一点，提示可滚（文案在「Dock 上的应用」行尾）。
                let fade = d(64.0, h - 44.0, w - 64.0, 44.0);
                let (fg, stops) = linear_two(180.0, fade, rgba(BG, 0.0), rgba(BG, 0.94));
                grad_fill_round(g, fade, 0.0, &fg, &stops)?;
            }
            scrollbar(
                g,
                viewport,
                712.0,
                sdisp,
                anim.scroll_hot,
                crate::anim::SCROLLBAR_NS,
            )?;
            r
        });
    }
    if st.page == Page::Appearance {
        return page_layer(g, page_p, page_dy, || {
            crate::appearance::paint_content(g, te, st, data, &l, hits)
        });
    }
    if st.page == Page::Settings {
        return page_layer(g, page_p, 0.0, || {
            let viewport = r(64.0, 90.0, w - 64.0, h - 90.0);
            let sdisp = crate::anim::tween(crate::anim::SCROLL_NS + 1, st.settings_scroll, 0.18);
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, -sdisp + page_dy));
            hits.set_offset(0.0, -sdisp);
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
            scrollbar(
                g,
                viewport,
                808.0,
                sdisp,
                anim.scroll_hot,
                crate::anim::SCROLLBAR_NS + 1,
            )?;
            r
        });
    }
    if st.page != Page::Desk {
        text(
            g,
            te,
            "此页 P1 施工中",
            18.0,
            27.0,
            600,
            l.x,
            120.0,
            400.0,
            27.0,
            FG,
        )?;
        text(
            g,
            te,
            "Dock / 外观 / 设置 页还没装；先看桌面卡片与卡片库。",
            13.5,
            20.0,
            500,
            l.x,
            156.0,
            600.0,
            20.0,
            MUTED2,
        )?;
        return Ok(());
    }

    page_layer(g, page_p, page_dy, || {
    // 标题 / 副标题
    text(
        g,
        te,
        "桌面卡片",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        600,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        theme::FG,
    )?;
    let current = data
        .selected_card()
        .map(|c| c.title.clone())
        .unwrap_or_else(|| "暂无卡片".into());
    text(
        g,
        te,
        &format!("{} 张在桌面 · 当前编辑：{}", st.cards_on_desk, current),
        theme::FS_SECTION,
        theme::LH_SECTION,
        500,
        l.x,
        60.0,
        520.0,
        theme::LH_SECTION,
        theme::MUTED,
    )?;

    // 添加卡片（hover 提亮、按下压暗）
    let add_x = l.add_btn_x();
    let add_h = crate::anim::hover(ID_ADD, st.hover == Some(ID_ADD));
    let add_bg = mix(theme::primary_bg(accent), (255, 255, 255), 0.10 * add_h);
    let add_bg = if st.pressed == Some(ID_ADD) {
        mix(add_bg, FG, 0.18)
    } else {
        add_bg
    };
    fill(g, add_x, 38.9, 109.0, 34.0, 8.0, add_bg)?;
    icons::draw(
        g,
        Icon::Plus,
        add_x + 12.0,
        48.9,
        14.0,
        (255, 255, 255),
        1.6,
    )?;
    text(
        g,
        te,
        "添加卡片",
        theme::FS_BUTTON,
        theme::LH_BUTTON,
        500,
        add_x + 32.0,
        46.0,
        72.0,
        theme::LH_BUTTON,
        (255, 255, 255),
    )?;
    hits.push(Hit {
        id: ID_ADD,
        rect: r(add_x, 38.9, 109.0, 34.0),
        clip: None,
        z: 90,
    });

    // deck stage：壁纸切片优先，取不到用中性深蓝灰材质。
    let deck = (l.x, 97.8, 400.0, 526.0);
    let deck_rect = d(deck.0, deck.1, deck.2, deck.3);
    if let Some(wall) = data.wallpaper.as_ref() {
        g.push_clip_round(deck_rect, 14.0)?;
        if let Ok(bmp) = image::bitmap(g, wall) {
            let src = image::cover_src(wall, deck.2, deck.3);
            let _ = image::draw(g, &bmp, src, deck_rect);
        }
        theme::fill_a(g, deck_rect, 14.0, (12, 18, 26), 0.52)?;
        g.pop_clip_round();
    } else {
        let (grad, stops) = linear_two(
            180.0,
            deck_rect,
            srgb8(36, 48, 62),
            srgb8(18, 26, 36),
        );
        grad_fill_round(g, deck_rect, 14.0, &grad, &stops)?;
    }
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
    // 卡堆背景：真实时间的虚化时钟（装饰层，不是假数据卡）
    let hhmm = format!("{:02}:{:02}", data.clock.hour, data.clock.minute);
    let clock_blur = rgba((205, 218, 232), 0.045);
    for (dx, dy) in [
        (-3.0, 0.0),
        (3.0, 0.0),
        (0.0, 3.0),
        (2.0, 2.0),
        (-2.0, -2.0),
        (0.0, -3.0),
    ] {
        text_a(
            g,
            te,
            &hhmm,
            96.0,
            110.0,
            600,
            deck.0 + 36.0 + dx,
            deck.1 + 360.0 + dy,
            deck.2 - 72.0,
            110.0,
            clock_blur,
        )?;
    }
    text_a(
        g,
        te,
        &hhmm,
        96.0,
        110.0,
        600,
        deck.0 + 36.0,
        deck.1 + 360.0,
        deck.2 - 72.0,
        110.0,
        rgba((205, 218, 232), 0.17),
    )?;
    text_a(
        g,
        te,
        &data.clock.date_text,
        12.0,
        18.0,
        500,
        deck.0 + 56.0,
        deck.1 + 470.0,
        deck.2 - 112.0,
        18.0,
        rgba((205, 218, 232), 0.30),
    )?;

    // 选中卡：真实数据 + 真实尺寸，按 1.4× 命中舞台；
    // 无卡时给出空态，不再拿性能卡占位。
    let selected = data.selected_card().cloned();
    let (cx, cy, cw, ch, scale) = if let Some(card) = selected.as_ref() {
        preview::fit(card, deck.0 + 20.0, deck.1 + 20.0, deck.2 - 40.0, deck.3 - 40.0, 1.4)
    } else {
        (deck.0 + 100.0, deck.1 + 200.0, 200.0, 120.0, 1.0)
    };
    g.push_clip_round(deck_rect, 14.0)?;
    if let Some(card) = selected.as_ref() {
        // 卡后强调色辉光 + 软阴影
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
            accent,
            st.theme_dark,
        )?;
    } else {
        text(
            g,
            te,
            "桌面上还没有卡片",
            theme::FS_SECTION,
            theme::LH_SECTION,
            500,
            deck.0 + 40.0,
            deck.1 + 230.0,
            deck.2 - 80.0,
            theme::LH_SECTION,
            (220, 228, 238),
        )?;
        text(
            g,
            te,
            "点右上角「添加卡片」去卡片库挑一张",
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
    if selected.is_some() {
        hits.push(Hit {
            id: ID_CARD,
            rect: r(cx, cy, cw, ch),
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
                card.size[0] as i32, card.size[1] as i32, scale
            ),
            theme::FS_HINT,
            theme::LH_HINT,
            500,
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
        "桌面上的卡片  点一张，或在左边直接上下滚",
        13.5,
        20.0,
        500,
        rx,
        96.0,
        rw,
        20.0,
        MUTED2,
    )?;

    // 右侧：chips（两行，按真实启用卡；超过 9 张只显示前 9）
    let chips: Vec<&crate::data::CardView> = data.cards.iter().take(9).collect();
    let first_n = chips.len().min(5);
    for i in 0..first_n {
        let x = chip_start + i as f32 * 95.0;
        let c = chips[i];
        chip(
            g,
            te,
            st,
            ID_CHIP0 + i as u32,
            x,
            130.0,
            88.0,
            30.0,
            &c.title,
            i == data.selected,
            accent,
        )?;
        hits.push(Hit {
            id: ID_CHIP0 + i as u32,
            rect: r(x, 130.0, 88.0, 30.0),
            clip: None,
            z: 20 + i as u32,
        });
    }
    for i in first_n..chips.len() {
        let j = i - first_n;
        let x = chip_start + j as f32 * 118.75;
        let c = chips[i];
        chip(
            g,
            te,
            st,
            ID_CHIP0 + i as u32,
            x,
            166.0,
            111.8,
            30.0,
            &c.title,
            i == data.selected,
            accent,
        )?;
        hits.push(Hit {
            id: ID_CHIP0 + i as u32,
            rect: r(x, 166.0, 111.8, 30.0),
            clip: None,
            z: 30 + j as u32,
        });
    }
    if chips.is_empty() {
        text(
            g,
            te,
            "还没有启用卡片 · 去卡片库添加",
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            rx,
            134.0,
            rw,
            theme::LH_HINT,
            theme::MUTED2,
        )?;
    }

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
        13.5,
        20.0,
        500,
        inner_x,
        215.0,
        300.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "关掉后卡片从桌面消失，尺寸与位置保留",
        13.5,
        20.0,
        500,
        inner_x,
        237.0,
        360.0,
        18.0,
        MUTED2,
    )?;
    switch(g, st, ID_SHOW, switch_x, 224.3, st.show_on_desk, accent)?;
    hits.push(Hit {
        id: ID_SHOW,
        rect: r(switch_x, 224.3, 38.0, 23.0),
        clip: None,
        z: 91,
    });
    text(
        g,
        te,
        "固定位置",
        13.5,
        20.0,
        500,
        inner_x,
        270.0,
        300.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "固定后拖动不会移动它",
        13.5,
        20.0,
        500,
        inner_x,
        292.0,
        300.0,
        18.0,
        MUTED2,
    )?;
    switch(g, st, ID_PIN, switch_x, 279.0, st.pin, accent)?;
    hits.push(Hit {
        id: ID_PIN,
        rect: r(switch_x, 279.0, 38.0, 23.0),
        clip: None,
        z: 91,
    });

    // 刷新间隔（分段控件）
    fill(g, rx + rw - 169.0, 329.0, 152.0, 32.0, 7.0, (242, 243, 245))?;
    text(
        g,
        te,
        "刷新间隔",
        13.5,
        20.0,
        500,
        inner_x,
        324.0,
        260.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "每秒读一次本机传感器",
        13.5,
        19.0,
        500,
        inner_x,
        347.0,
        260.0,
        19.0,
        MUTED2,
    )?;
    let rates = ["1 秒", "2 秒", "5 秒"];
    let rate_x = rx + rw - 169.0;
    for (i, s) in rates.iter().enumerate() {
        let x = rate_x + 2.1 + i as f32 * 49.3;
        let on = (i + 1) as u32 == st.rate_secs;
        if on {
            fill(g, x, 331.1, 49.3, 28.0, 6.0, PANEL)?;
            stroke(g, x, 331.1, 49.3, 28.0, 6.0, LINE, 1.0)?;
        }
        text(
            g,
            te,
            s,
            13.5,
        20.0,
        500,
            x + 10.0,
            334.5,
            30.0,
            21.0,
            if on { ink } else { MUTED },
        )?;
        hits.push(Hit {
            id: ID_RATE0 + i as u32,
            rect: r(x, 331.1, 49.3, 28.0),
            clip: None,
            z: 92,
        });
    }
    // 尺寸
    text(
        g, te, "尺寸", 14.5, 21.0, 500, inner_x, 379.0, 200.0, 21.0, FG,
    )?;
    text(
        g,
        te,
        "按卡片类型定死，不单独调",
        13.5,
        19.0,
        500,
        inner_x,
        401.0,
        300.0,
        19.0,
        MUTED2,
    )?;
    text(
        g,
        te,
        &selected
            .as_ref()
            .map(|c| format!("{} × {}", c.size[0] as i32, c.size[1] as i32))
            .unwrap_or_else(|| "—".into()),
        theme::FS_LABEL,
        theme::LH_LABEL,
        500,
        rx + rw - 77.0,
        389.6,
        60.0,
        theme::LH_LABEL,
        theme::MUTED,
    )?;

    // 面板 3：位置（0.1.5 实测 440..649.5，行界 486.5；对比度/文案位置不动）
    fill(g, rx, 440.0, rw, 209.5, 14.0, PANEL)?;
    stroke(g, rx, 440.0, rw, 209.5, 14.0, LINE, 1.0)?;
    fill(g, rx + 1.0, 486.5, rw - 2.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g, te, "位置", 18.0, 27.0, 600, inner_x, 454.0, 200.0, 27.0, FG,
    )?;
    text(
        g,
        te,
        "自由摆放",
        13.5,
        20.0,
        500,
        rx + rw - 79.0,
        454.3,
        70.0,
        20.0,
        MUTED2,
    )?;
    let slider_x = rx + 155.0;
    let slider_w = rw - 172.0;
    let rows = [
        ("X", 498.3, st.x.to_string(), 516.8, (st.x as f32 / 1920.0).clamp(0.0, 1.0)),
        ("Y", 536.3, st.y.to_string(), 554.8, (st.y as f32 / 1080.0).clamp(0.0, 1.0)),
        ("间距", 574.3, st.gap.to_string(), 592.8, (st.gap as f32 / 40.0).clamp(0.0, 1.0)),
    ];
    for (i, (lab, y, val, ry, frac)) in rows.iter().enumerate() {
        text(
            g,
            te,
            lab,
            13.5,
            20.0,
            500,
            inner_x,
            *y + 5.0,
            40.0,
            20.0,
            MUTED,
        )?;
        fill(g, rx + 62.0, *y, 82.0, 30.0, 7.0, (246, 247, 249))?;
        stroke(g, rx + 62.0, *y, 82.0, 30.0, 7.0, LINE, 1.0)?;
        text(
            g,
            te,
            val,
            13.5,
            20.0,
            400,
            rx + 72.0,
            *y + 5.0,
            62.0,
            20.0,
            FG,
        )?;
        // 滑轨 + 白 thumb（S0 仍沿用 0.1.5 的视觉比例；拖动逻辑在 S1 接）
        let fill_w = slider_w * frac;
        let thumb_x = slider_x + fill_w - 7.5;
        fill(g, slider_x, *ry, slider_w, 4.0, 2.0, (229, 232, 237))?;
        fill(g, slider_x, *ry, fill_w.max(4.0), 4.0, 2.0, accent)?;
        fill(g, thumb_x, *ry - 5.5, 15.0, 15.0, 7.5, PANEL)?;
        stroke(g, thumb_x, *ry - 5.5, 15.0, 15.0, 7.5, (201, 207, 216), 1.0)?;
        let id = [ID_X, ID_Y, ID_GAP][i];
        hits.push(Hit {
            id,
            rect: r(rx + 62.0, *y, rw - 79.0, 30.0),
            clip: None,
            z: 93,
        });
    }
    // ◇ + 在桌面上高亮（hover/按下时整条提到 accent 墨色）
    let locate_h = crate::anim::hover(ID_LOCATE, st.hover == Some(ID_LOCATE));
    icons::draw(
        g,
        Icon::Diamond,
        rx + rw - 112.0,
        616.0,
        14.0,
        mix(theme::accent_line(accent), accent, locate_h),
        1.4,
    )?;
    text(
        g,
        te,
        "在桌面上高亮",
        theme::FS_HINT,
        theme::LH_HINT,
        500,
        rx + rw - 94.0,
        614.3,
        90.0,
        theme::LH_HINT,
        mix(theme::MUTED, theme::accent_ink(accent), locate_h),
    )?;
    hits.push(Hit {
        id: ID_LOCATE,
        rect: r(rx + rw - 114.0, 614.3, 97.0, 21.0),
        clip: None,
        z: 93,
    });

    Ok(())
    })
}

