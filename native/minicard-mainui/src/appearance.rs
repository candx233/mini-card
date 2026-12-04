//! 外观页（P1 第四屏）：玻璃/明暗/强调色。

use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::desk::{d, fill, r, stroke, text};
use crate::imgcache;
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

pub const ID_RESET_GLASS: u32 = 400;
pub const ID_THICKNESS: u32 = 401;
pub const ID_BLUR: u32 = 402;
pub const ID_THEME_LIGHT: u32 = 410;
pub const ID_THEME_DARK: u32 = 411;
pub const ID_RESET_ACCENT: u32 = 420;
pub const ID_SW0: u32 = 430;

type Rgb = (u8, u8, u8);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (239, 241, 244);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

const SWATCHES: [Rgb; 9] = [
    (76, 154, 255),
    (139, 111, 224),
    (241, 151, 194),
    (63, 169, 122),
    (217, 138, 43),
    (47, 165, 184),
    (210, 80, 75),
    (138, 144, 153),
    (255, 255, 255),
];

pub fn swatch(i: u32) -> [u8; 3] {
    let c = SWATCHES[(i as usize).min(SWATCHES.len() - 1)];
    [c.0, c.1, c.2]
}

fn panel(g: &Gfx, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
    fill(g, x, y, w, h, 14.0, PANEL)?;
    stroke(g, x, y, w, h, 14.0, LINE, 1.0)
}

fn slider(g: &Gfx, x: f32, y: f32, w: f32, frac: f32, accent: Rgb, active: bool) -> Result<()> {
    fill(g, x, y, w, 4.0, 2.0, (229, 232, 237))?;
    let fill_w = (w * frac).clamp(4.0, w);
    fill(g, x, y, fill_w, 4.0, 2.0, accent)?;
    // hover/拖动时滑块放大 2px，拖动中再加深描边。
    let d = if active { 17.0 } else { 15.0 };
    let tx = x + fill_w - d * 0.5;
    let ty = y - d * 0.5;
    fill(g, tx, ty, d, d, d * 0.5, PANEL)?;
    stroke(
        g,
        tx,
        ty,
        d,
        d,
        d * 0.5,
        if active { theme::accent_line(accent) } else { (201, 207, 216) },
        1.0,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn opt(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    on: bool,
    accent: Rgb,
) -> Result<()> {
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    let bg = if on {
        if pressed {
            crate::desk::mix(PANEL, accent, 0.34)
        } else if hovered {
            crate::desk::mix(PANEL, accent, 0.18)
        } else {
            PANEL
        }
    } else if pressed {
        (232, 236, 241)
    } else if hovered {
        (240, 242, 246)
    } else {
        (246, 247, 249)
    };
    fill(g, x, y, w, 28.0, 6.0, bg)?;
    if on {
        stroke(g, x, y, w, 28.0, 6.0, LINE, 1.0)?;
    }
    text(
        g,
        te,
        label,
        13.5,
        20.0,
        500,
        x + 10.0,
        y + 3.5,
        w - 16.0,
        21.0,
        if on { theme::accent_ink(accent) } else { MUTED },
    )
}

pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let px = l.panel_x();
    let dw = l.panel_w();
    let inner = px + 16.0;
    let right = px + dw;
    // 玻璃面板：左侧两条滑杆，右侧一块壁纸 + 白纱的实时样本（标题行不被压住）。
    let pv_w = 252.0;
    let pv_h = 150.0;
    let pv_x = right - 16.0 - pv_w;
    let pv_y = 150.0;
    let slider_w = (pv_x - inner - 24.0).max(180.0);
    let reset_x = right - 84.0;
    text(g, te, "外观", 18.0, 27.0, 600, l.x, 30.0, 300.0, 27.0, FG)?;
    text(
        g,
        te,
        "玻璃厚度、卡片明暗与强调色",
        13.5,
        20.0,
        500,
        l.x,
        60.0,
        360.0,
        21.0,
        MUTED,
    )?;

    // 玻璃
    panel(g, px, 97.8, dw, 239.0)?;
    text(
        g, te, "玻璃", 15.0, 22.0, 600, inner, 108.0, 200.0, 22.0, FG,
    )?;
    text(
        g,
        te,
        "恢复默认",
        14.0,
        20.0,
        500,
        reset_x,
        111.8,
        76.0,
        20.0,
        if st.hover == Some(ID_RESET_GLASS) || st.pressed == Some(ID_RESET_GLASS) {
            theme::accent_ink(accent)
        } else {
            MUTED
        },
    )?;
    hits.push(Hit {
        id: ID_RESET_GLASS,
        rect: r(reset_x, 111.8, 76.0, 34.0),
        clip: None,
        z: 90,
    });

    // 实时玻璃样本：壁纸 + 一块玻璃面板；白纱厚度直接作用在面板上。
    fill(g, pv_x, pv_y, pv_w, pv_h, 12.0, (30, 38, 50))?;
    g.push_clip_round(d(pv_x, pv_y, pv_w, pv_h), 12.0)?;
    if let Some(wall) = data.wallpaper.as_ref() {
        let _ = imgcache::draw_cover(g, wall, d(pv_x, pv_y, pv_w, pv_h), 12.0);
    } else {
        let (sg, ss) = linear_two(
            150.0,
            d(pv_x, pv_y, pv_w, pv_h),
            minicard_draw::color::srgb8(52, 62, 78),
            minicard_draw::color::srgb8(28, 34, 44),
        );
        grad_fill_round(g, d(pv_x, pv_y, pv_w, pv_h), 12.0, &sg, &ss)?;
    }
    // 玻璃板：168×92，圆角 16；白纱越厚越白，外加 1px 方向性高光。
    let pane_w = 168.0;
    let pane_h = 92.0;
    let pane_x = pv_x + (pv_w - pane_w) * 0.5;
    let pane_y = pv_y + (pv_h - pane_h) * 0.5;
    theme::fill_a(
        g,
        d(pane_x, pane_y + 2.0, pane_w, pane_h),
        16.0,
        (10, 16, 24),
        0.18,
    )?;
    theme::fill_a(
        g,
        d(pane_x, pane_y, pane_w, pane_h),
        16.0,
        (255, 255, 255),
        st.glass_thickness as f32 / 100.0 * 0.46,
    )?;
    theme::inner_highlight(g, d(pane_x, pane_y, pane_w, pane_h), 16.0)?;
    stroke(
        g,
        pane_x,
        pane_y,
        pane_w,
        pane_h,
        16.0,
        (255, 255, 255),
        1.0,
    )?;
    // 玻璃里的内容骨架：三条浅色横条，让「玻璃盖在内容上」一眼可读。
    fill(g, pane_x + 18.0, pane_y + 24.0, 84.0, 8.0, 4.0, (255, 255, 255))?;
    fill(g, pane_x + 18.0, pane_y + 40.0, 56.0, 8.0, 4.0, (238, 242, 248))?;
    fill(g, pane_x + 18.0, pane_y + 58.0, 118.0, 6.0, 3.0, (232, 238, 246))?;
    fill(
        g,
        pane_x + pane_w - 40.0,
        pane_y + pane_h - 30.0,
        24.0,
        8.0,
        4.0,
        (255, 255, 255),
    )?;
    g.pop_clip_round();
    stroke(g, pv_x, pv_y, pv_w, pv_h, 12.0, theme::LINE, 1.0)?;
    text(
        g,
        te,
        "壁纸 + 白纱 · 拖动实时生效",
        12.5,
        18.0,
        500,
        pv_x,
        pv_y + pv_h + 8.0,
        pv_w,
        18.0,
        MUTED2,
    )?;

    let val_x = inner + slider_w - 20.0;
    text(
        g,
        te,
        "白纱厚度",
        13.5,
        20.0,
        500,
        inner,
        163.0,
        240.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.glass_thickness.to_string(),
        12.5,
        19.0,
        500,
        val_x,
        164.5,
        24.0,
        19.0,
        FG,
    )?;
    slider(
        g,
        inner,
        203.0,
        slider_w,
        st.glass_thickness as f32 / 100.0,
        accent,
        st.hover == Some(ID_THICKNESS) || st.pressed == Some(ID_THICKNESS),
    )?;
    text(
        g,
        te,
        "数值越大卡片越白",
        13.5,
        20.0,
        500,
        inner,
        220.0,
        360.0,
        20.0,
        MUTED2,
    )?;
    hits.push(Hit {
        id: ID_THICKNESS,
        rect: r(inner, 190.0, slider_w, 32.0),
        clip: None,
        z: 80,
    });
    fill(g, inner, 250.0, slider_w, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "毛玻璃模糊强度",
        13.5,
        20.0,
        500,
        inner,
        258.0,
        300.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.glass_blur.to_string(),
        12.5,
        19.0,
        500,
        val_x,
        259.5,
        24.0,
        19.0,
        FG,
    )?;
    slider(
        g,
        inner,
        298.0,
        slider_w,
        st.glass_blur as f32 / 100.0,
        accent,
        st.hover == Some(ID_BLUR) || st.pressed == Some(ID_BLUR),
    )?;
    text(
        g,
        te,
        "卡片按壁纸切片自绘模糊，滑块实时生效",
        13.5,
        20.0,
        500,
        inner,
        315.0,
        slider_w,
        20.0,
        MUTED2,
    )?;
    hits.push(Hit {
        id: ID_BLUR,
        rect: r(inner, 286.0, slider_w, 32.0),
        clip: None,
        z: 80,
    });

    // 卡片明暗
    panel(g, px, 350.0, dw, 113.0)?;
    text(
        g,
        te,
        "卡片明暗",
        15.0,
        22.0,
        600,
        inner,
        360.0,
        200.0,
        22.0,
        FG,
    )?;
    fill(g, inner, 382.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "文字颜色",
        13.5,
        20.0,
        500,
        inner,
        411.5,
        200.0,
        21.0,
        FG,
    )?;
    let light_x = px + dw - 112.0;
    let dark_x = px + dw - 61.0;
    opt(
        g,
        te,
        st,
        ID_THEME_LIGHT,
        light_x,
        408.5,
        51.0,
        "浅色",
        !st.theme_dark,
        accent,
    )?;
    opt(
        g,
        te,
        st,
        ID_THEME_DARK,
        dark_x,
        408.5,
        51.0,
        "深色",
        st.theme_dark,
        accent,
    )?;
    hits.push(Hit {
        id: ID_THEME_LIGHT,
        rect: r(light_x, 408.5, 51.0, 28.0),
        clip: None,
        z: 90,
    });
    hits.push(Hit {
        id: ID_THEME_DARK,
        rect: r(dark_x, 408.5, 51.0, 28.0),
        clip: None,
        z: 90,
    });

    // 强调色
    panel(g, px, 473.0, dw, 154.0)?;
    text(
        g,
        te,
        "强调色",
        15.0,
        22.0,
        600,
        inner,
        483.0,
        200.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "恢复默认",
        14.0,
        20.0,
        500,
        reset_x,
        504.0,
        76.0,
        20.0,
        if st.hover == Some(ID_RESET_ACCENT) || st.pressed == Some(ID_RESET_ACCENT) {
            theme::accent_ink(accent)
        } else {
            MUTED
        },
    )?;
    hits.push(Hit {
        id: ID_RESET_ACCENT,
        rect: r(reset_x, 504.0, 76.0, 34.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 522.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    for (i, c) in SWATCHES.iter().enumerate() {
        let x = inner + i as f32 * 38.0;
        let selected = *c == accent;
        if selected {
            fill(g, x - 3.0, 535.5, 32.0, 32.0, 16.0, (255, 255, 255))?;
            stroke(g, x - 3.0, 535.5, 32.0, 32.0, 16.0, accent, 2.0)?;
        }
        fill(g, x, 538.5, 26.0, 26.0, 13.0, *c)?;
        stroke(
            g,
            x,
            538.5,
            26.0,
            26.0,
            13.0,
            if i == 8 { LINE } else { (255, 255, 255) },
            1.0,
        )?;
        hits.push(Hit {
            id: ID_SW0 + i as u32,
            rect: r(x - 4.0, 534.5, 34.0, 34.0),
            clip: None,
            z: 90,
        });
    }
    text(
        g,
        te,
        "影响开关、选中态、进度条与桌面卡片",
        13.5,
        20.0,
        500,
        inner,
        570.0,
        500.0,
        20.0,
        MUTED2,
    )?;

    Ok(())
}
