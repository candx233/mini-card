//! 主窗共享绘制小工具：矩形/颜色换算、文字对齐、开关、分段控件、胶囊、滑杆与卡片调色板。
//!
//! 所有主窗文字经 [`theme::TextRole`] 取字号/行高/400 字重/0em 字距；本模块是混色、
//! 透明度、滑杆几何与调色板构造的单点实现，页面不要各写一份。

use minicard_draw::color::Palette;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use crate::anim;
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme::{self, Rgb, TextRole};

/// 颜色混合与半透明色统一收口到 [`theme`]：这里只保留原 `desk` 内部调用名。
pub use crate::theme::color_a as rgba;
pub use crate::theme::mix;

pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 23.0;
/// 滑块最大绘制半径为 hover 的 17/2；端点外沿要留在内容列内。
pub const THUMB_MAX_R: f32 = 8.5;

pub fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w, h)
}

pub fn d(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub fn fill(g: &Gfx, x: f32, y: f32, w: f32, h: f32, rad: f32, c: Rgb) -> Result<()> {
    g.set_color(theme::color(c))?;
    g.fill_round(d(x, y, w, h), rad)
}

pub fn stroke(g: &Gfx, x: f32, y: f32, w: f32, h: f32, rad: f32, c: Rgb, width: f32) -> Result<()> {
    g.set_color(theme::color(c))?;
    g.stroke_round(d(x, y, w, h), rad, width)
}

/// 滑杆轨道高度：四个页面统一 4px。
pub const SLIDER_TRACK_H: f32 = 4.0;

/// 滑块圆圆心的 y = 轨道中心。滑块 top 必须用 [`slider_thumb_top`] 算。
pub fn slider_center_y(track_y: f32) -> f32 {
    track_y + SLIDER_TRACK_H * 0.5
}

pub fn slider_thumb_top(track_y: f32, dia: f32) -> f32 {
    slider_center_y(track_y) - dia * 0.5
}

/// 轨道内强调色进度的绘制宽度：先夹到 `[0, track_w]`；只有 >0 时才画（最小可见 4px，
/// 由 [`slider_track`] 处理）。外观/Dock/桌面三页滑杆共用这一条几何规则。
pub fn slider_fill_width(track_w: f32, frac: f32) -> f32 {
    (track_w * frac).clamp(0.0, track_w)
}

/// 滑杆底轨 + 强调色进度（外观页两条、Dock 大小/放大、桌面 X/Y/间距共用）。
/// 返回已绘制的进度宽度，供滑块圆心定位；`frac <= 0` 时只画底轨。
pub fn slider_track(g: &Gfx, track: Rect, frac: f32, accent: Rgb) -> Result<f32> {
    fill(g, track.x, track.y, track.w, track.h, 2.0, theme::TRACK)?;
    let fill_w = slider_fill_width(track.w, frac);
    if fill_w > 0.0 {
        fill(g, track.x, track.y, fill_w.max(4.0), track.h, 2.0, accent)?;
    }
    Ok(fill_w)
}

/// 圆形滑块：`cx` 是滑块圆心 x，垂直中心恒为轨道中心；边框色由调用方按 hover/选中态给。
pub fn slider_thumb(g: &Gfx, track: Rect, cx: f32, dia: f32, border: Rgb) -> Result<()> {
    let ty = slider_thumb_top(track.y, dia);
    fill(g, cx - dia * 0.5, ty, dia, dia, dia * 0.5, theme::PANEL)?;
    stroke(g, cx - dia * 0.5, ty, dia, dia, dia * 0.5, border, 1.0)
}

/// 主窗唯一文字入口：字号/行高/400 字重/0em 字距全部来自 [`TextRole`]。
pub fn text_aligned(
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
    draw_text(
        g,
        &spec,
        x,
        y,
        w,
        role.line_h(),
        Mode::Clip,
        theme::color(col),
        te,
    )
}

/// 一行角色文字墨迹中心相对布局盒顶的距离（DIP）。
///
/// 主窗排版仍按 canonical v4 的行盒计算；只有需要把字形墨迹（而非含上下留白的行盒）
/// 视觉对齐到控件/同排标题中心时，才用这个量反推绘制原点。宽度需与最终 `draw_text`
/// 的布局盒一致，垂直偏差与文本内容/字面有关。
pub fn ink_mid_y(te: &TextEngine, s: &str, role: TextRole, w: f32) -> f32 {
    let spec = role.spec(s);
    let h = role.line_h();
    h * 0.5 + te.ink_center_bias_2d(&spec, w.max(1.0), h).1
}

/// 一行角色文字按 `align` 水平对齐，并让墨迹的垂直中心落在 `center_y`。
#[allow(clippy::too_many_arguments)]
pub fn text_aligned_ink_y(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    role: TextRole,
    align: u8,
    x: f32,
    center_y: f32,
    w: f32,
    col: Rgb,
) -> Result<()> {
    let mut spec = role.spec(s);
    spec.align = align;
    let h = role.line_h();
    let (_, by) = te.ink_center_bias_2d(&spec, w.max(1.0), h);
    draw_text(
        g,
        &spec,
        x,
        center_y - h * 0.5 - by,
        w,
        h,
        Mode::Clip,
        theme::color(col),
        te,
    )
}

/// 左对齐的一行角色文字；行盒高度不可由调用方压缩。
pub fn text(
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
pub fn text_aligned_ellipsis(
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
    draw_text(
        g,
        &spec,
        x,
        y,
        w,
        role.line_h(),
        Mode::Ellipsis,
        theme::color(col),
        te,
    )
}

/// 四页同一模子的固定页头：底色带 y=30..98，标题 30..62，副标题 70..90。
pub fn paint_page_header(
    g: &Gfx,
    te: &TextEngine,
    l: &Layout,
    title: &str,
    subtitle: &str,
) -> Result<()> {
    let band = l.header_band();
    fill(g, band.x, band.y, band.w, band.h, 0.0, theme::BG)?;
    let h = l.header();
    text(
        g,
        te,
        title,
        TextRole::PageTitle,
        h.title.x,
        h.title.y,
        h.title.w,
        theme::FG,
    )?;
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

pub fn stroke_a(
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

pub fn switch(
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
pub fn switch_ex(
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
pub struct SegItem<'a> {
    pub id: u32,
    pub label: &'a str,
    pub on: bool,
    pub w: f32,
}

/// 分段项文字在自己的格子里水平、垂直居中（行盒为 Button 14/20）。
pub fn seg_label_rect(cell_x: f32, cell_w: f32, y: f32, h: f32) -> (f32, f32, f32, f32) {
    let line_h = TextRole::Button.line_h();
    (cell_x, y + (h - line_h) * 0.5, cell_w, line_h)
}

#[allow(clippy::too_many_arguments)]
pub fn segmented(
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
    segmented_impl(
        g,
        te,
        st,
        accent,
        muted,
        group,
        x,
        y,
        h,
        items,
        Some(hits),
        false,
    )
}

/// 禁用分段：同一几何与文案角色，整体退灰、不注册命中。
#[allow(clippy::too_many_arguments)]
pub fn segmented_disabled(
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

    fill(
        g,
        x,
        y,
        total,
        h,
        rad,
        mix(theme::PANEL, theme::LINE_SOFT, 0.55),
    )?;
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
    fill(
        g,
        px + 2.0,
        y + 2.0,
        (pw - 4.0).max(8.0),
        h - 4.0,
        rad - 3.0,
        theme::PANEL,
    )?;
    stroke(
        g,
        px + 2.0,
        y + 2.0,
        (pw - 4.0).max(8.0),
        h - 4.0,
        rad - 3.0,
        theme::LINE,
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
            if it.on {
                theme::accent_ink(accent)
            } else {
                muted
            },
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
pub fn chip(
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
        mix(
            theme::LINE_SOFT,
            theme::accent_line(accent),
            hv.max(if pressed { 1.0 } else { 0.0 }),
        )
    } else {
        mix(
            theme::LINE,
            theme::accent_line(accent),
            hv.max(if pressed { 1.0 } else { 0.0 }),
        )
    };
    stroke(
        g,
        x,
        y,
        w,
        h,
        rad,
        border,
        if on && !enabled { 1.5 } else { 1.0 },
    )?;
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
    // 胶囊用字形墨迹（而非行盒）对齐视觉中心：水平消掉 advance 盒与墨迹的重心偏差，
    // 垂直把墨迹中心压到胶囊中心线；行高与字号仍只取 TextRole::Body。
    let line_h = TextRole::Body.line_h();
    let box_w = tw + 1.0;
    let (bx, by) = te.ink_center_bias_2d(&spec, box_w, line_h);
    let ink = if on && enabled {
        theme::accent_ink(accent)
    } else if enabled {
        theme::MUTED
    } else {
        theme::MUTED2
    };
    draw_text(
        g,
        &spec,
        sx + dot + gap - bx,
        y + h * 0.5 - line_h * 0.5 - by,
        box_w,
        line_h,
        Mode::Clip,
        theme::color(ink),
        te,
    )?;
    Ok(())
}

/// 与桌面卡同源的调色板：玻璃厚度 + 文字深浅 + 强调色 + 玻璃深浅（D2/D3）。
///
/// `PreviewData` 桌面卡堆与 Dock 页预览共用这一份构造链；`glass` 是新厚度档位 0–100，
/// `Palette::new` 按统一刻度算出浅/深纱透明度，不在页面各自拼装。
pub fn card_palette(glass: f32, dark_glass: bool, dark_text: bool, accent: Rgb) -> Palette {
    Palette::new(glass, false)
        .with_dark_text(dark_text)
        .with_accent([accent.0, accent.1, accent.2])
        .with_glass_dark(dark_glass)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::{CHIP_STEP, CHIP_W};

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

    /// 合并到 `theme::mix` 后，对合法颜色与 `t∈[0,1]` 逐点等于旧 `desk::mix` 公式。
    #[test]
    fn mix_matches_legacy_desk_formula() {
        let legacy = |a: Rgb, b: Rgb, t: f32| {
            let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
            (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
        };
        let colors = [
            (0, 0, 0),
            (28, 32, 39),
            (221, 225, 230),
            (241, 151, 194),
            (255, 255, 255),
        ];
        for a in colors {
            for b in colors {
                for t in [
                    0.0, 0.05, 0.10, 0.14, 0.16, 0.18, 0.25, 0.30, 0.5, 0.55, 0.6, 0.75, 1.0,
                ] {
                    assert_eq!(mix(a, b, t), legacy(a, b, t), "{a:?} -> {b:?} @ {t}");
                }
            }
        }
    }

    /// 半透明色统一走 `theme::color_a`：0..=1 的 alpha（主窗全部调用点）与旧 `desk::rgba` 逐通道一致。
    #[test]
    fn rgba_matches_legacy_desk_and_theme_color_a() {
        for c in [
            (10u8, 16, 24),
            (76, 154, 255),
            (244, 245, 247),
            (255, 255, 255),
        ] {
            for a in [0.0, 0.05, 0.075, 0.10, 0.11, 0.24, 0.30, 0.50, 0.94, 1.0] {
                let got = rgba(c, a);
                let want = theme::color_a(c, a);
                assert_eq!(
                    (got.r, got.g, got.b, got.a),
                    (want.r, want.g, want.b, want.a)
                );
                assert_eq!(
                    (got.r, got.g, got.b),
                    (c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0)
                );
                assert_eq!(got.a, a);
            }
        }
    }

    #[test]
    fn d_and_r_build_the_same_rect_from_origin_and_size() {
        let dd = d(10.0, 20.0, 30.0, 40.0);
        assert_eq!(
            (dd.left, dd.top, dd.right, dd.bottom),
            (10.0, 20.0, 40.0, 60.0)
        );
        let rr = r(10.0, 20.0, 30.0, 40.0);
        assert_eq!(
            (rr.x, rr.y, rr.w, rr.h),
            (dd.left, dd.top, dd.right - dd.left, dd.bottom - dd.top)
        );
        assert_eq!(rr, Rect::new(10.0, 20.0, 30.0, 40.0));
    }

    /// 三页（外观、Dock、桌面）旧滑杆进度公式在相同输入下与共享几何一致。
    #[test]
    fn slider_fill_width_matches_legacy_page_formulas() {
        for track_w in [20.0_f32, 120.0, 300.0, 400.0] {
            for frac in [-0.2_f32, 0.0, 0.001, 0.01, 0.25, 0.5, 0.99, 1.0, 1.5] {
                let clamped = frac.clamp(0.0, 1.0);
                // 外观页：(track.w * frac).clamp(0, track.w)；Dock：track.w * frac（frac 已夹紧）；桌面：track.w * frac。
                let appearance = (track_w * clamped).clamp(0.0, track_w);
                let dock = track_w * clamped;
                let desk = track_w * clamped;
                let got = slider_fill_width(track_w, frac);
                assert!((got - appearance).abs() < 1e-4);
                assert!((got - dock).abs() < 1e-4);
                assert!((got - desk).abs() < 1e-4);
                assert!(got >= 0.0 && got <= track_w);
            }
        }
    }

    fn c4(c: D2D1_COLOR_F) -> [f32; 4] {
        [c.r, c.g, c.b, c.a]
    }

    /// 卡片调色板单点构造：预览卡堆与 Dock 页旧调用链在相同参数下逐字段一致。
    #[test]
    fn card_palette_matches_legacy_preview_and_dock_chain() {
        for glass in [0.0_f32, 30.0, 45.0, 100.0] {
            for dark_glass in [false, true] {
                for dark_text in [false, true] {
                    for accent in [(76u8, 154, 255), (241, 151, 194), (63, 169, 122)] {
                        let want = Palette::new(glass, false)
                            .with_dark_text(dark_text)
                            .with_accent([accent.0, accent.1, accent.2])
                            .with_glass_dark(dark_glass);
                        let got = card_palette(glass, dark_glass, dark_text, accent);
                        assert_eq!(got.debug_alpha, want.debug_alpha);
                        assert_eq!(c4(got.fg), c4(want.fg));
                        assert_eq!(c4(got.veil), c4(want.veil));
                        assert_eq!(c4(got.border), c4(want.border));
                        assert_eq!(c4(got.shadow), c4(want.shadow));
                        assert_eq!(c4(got.track), c4(want.track));
                        assert_eq!(c4(got.fill), c4(want.fill));
                        assert_eq!(c4(got.muted), c4(want.muted));
                        assert_eq!(c4(got.warn), c4(want.warn));
                        assert_eq!(c4(got.danger), c4(want.danger));
                        assert_eq!(c4(got.accent), c4(want.accent));
                        assert_eq!(c4(got.accent_mix), c4(want.accent_mix));
                        assert_eq!(c4(got.on_accent), c4(want.on_accent));
                        // 玻璃深浅只翻 veil 色相，alpha 来自厚度。
                        assert_eq!(got.veil.a, want.veil.a);
                        assert!(got.veil.r == got.veil.g && got.veil.g == got.veil.b);
                    }
                }
            }
        }
    }

    /// `app_dialog` 旧本地省略号绘制未改 align，等价于 `text_aligned_ellipsis(..., 0, ...)`。
    #[test]
    fn ellipsis_left_align_matches_textspec_default() {
        for role in TextRole::ALL {
            assert_eq!(role.spec("测试").align, 0, "{role:?}");
        }
    }
}
