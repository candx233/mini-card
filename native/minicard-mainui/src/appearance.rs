//! 外观页（P1 第四屏）：玻璃/深浅/强调色。0.1.7 D 段：「卡片深浅」两行选择——
//! 玻璃深浅（白纱浅玻璃+上提背板 / 黑纱深玻璃+限亮背板）与文字深浅（白字/深字），
//! 分别落 settings.theme / settings.text_light。推荐搭配：浅玻璃+深字、深玻璃+白字。

use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::desk::{
    fill, r, segmented, slider_thumb_top, stroke, text, SegItem, SLIDER_TRACK_H,
};
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

pub const ID_RESET_GLASS: u32 = 400;
pub const ID_THICKNESS: u32 = 401;
pub const ID_BLUR: u32 = 402;
pub const ID_THEME_LIGHT: u32 = 410;
pub const ID_THEME_DARK: u32 = 411;
pub const ID_TEXT_LIGHT: u32 = 412;
pub const ID_TEXT_DARK: u32 = 413;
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
    fill(g, x, y, w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    let fill_w = (w * frac).clamp(4.0, w);
    fill(g, x, y, fill_w, SLIDER_TRACK_H, 2.0, accent)?;
    // hover/拖动时滑块放大 2px，拖动中再加深描边。
    // 竖直中心必须落在轨道中心（y + 2）：以前用 y，看起来小球「浮」在条上 2px。
    let d = if active { 17.0 } else { 15.0 };
    let tx = x + fill_w - d * 0.5;
    let ty = slider_thumb_top(y, d);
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



pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    // 外观页不再有玻璃样本；保留参数是为了四页统一签名。
    let _ = data;
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let px = l.panel_x();
    let dw = l.panel_w();
    let inner = px + 16.0;
    let right = px + dw;
    // 玻璃面板：原先右侧那块「壁纸 + 白纱」样本按用户决定去掉，两条滑杆占满整行。
    let slider_w = dw - 32.0;
    let reset_x = right - 84.0;
    text(
        g,
        te,
        "外观",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        400,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        FG,
    )?;
    text(
        g,
        te,
        "玻璃厚度、卡片深浅与强调色",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        60.0,
        360.0,
        21.0,
        MUTED,
    )?;

    // 玻璃（0.1.5 实测：面板 97.8..349.5，标题行下边线 157，两条滑杆行的行界 252.8）
    panel(g, px, 97.8, dw, 251.7)?;
    text(
        g, te, "玻璃", theme::FS_SECTION, theme::LH_SECTION, 400, inner, 117.0, 200.0, theme::LH_SECTION, FG,
    )?;
    text(
        g,
        te,
        "恢复默认",
        theme::FS_BUTTON,
        theme::LH_BUTTON,
        400,
        reset_x,
        117.8,
        76.0,
        theme::LH_BUTTON,
        crate::desk::mix(
            MUTED,
            theme::accent_ink(accent),
            crate::anim::hover(ID_RESET_GLASS, st.hover == Some(ID_RESET_GLASS)),
        ),
    )?;
    hits.push(Hit {
        id: ID_RESET_GLASS,
        rect: r(reset_x, 111.8, 76.0, 34.0),
        clip: None,
        z: 90,
    });

    // 标题行下边线（0.1.5 有这一条，滑杆行才分开）
    fill(g, inner, 157.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    let val_x = inner + slider_w - 20.0;
    text(
        g,
        te,
        "白纱厚度",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        170.0,
        240.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.glass_thickness.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        val_x,
        171.5,
        24.0,
        theme::LH_META,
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
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        220.0,
        360.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    hits.push(Hit {
        id: ID_THICKNESS,
        rect: r(inner, 190.0, slider_w, 32.0),
        clip: None,
        z: 80,
    });
    fill(g, inner, 252.8, slider_w, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "毛玻璃模糊强度",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        265.0,
        300.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.glass_blur.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        val_x,
        266.5,
        24.0,
        theme::LH_META,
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
        "合成器采样窗口背后的实时画面并做高斯模糊，滑块实时生效",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        315.0,
        slider_w,
        theme::LH_HINT,
        MUTED2,
    )?;
    hits.push(Hit {
        id: ID_BLUR,
        rect: r(inner, 286.0, slider_w, 32.0),
        clip: None,
        z: 80,
    });

    // 卡片深浅（D 段修订恢复选择）：面板 360..500，标题行下边线 408；
    // 两行分段：玻璃深浅（浅=白纱+上提背板 / 深=黑纱+限亮背板）、文字深浅（白字/深字）。
    panel(g, px, 360.0, dw, 140.0)?;
    text(
        g,
        te,
        "卡片深浅",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        inner,
        373.0,
        200.0,
        theme::LH_SECTION,
        FG,
    )?;
    fill(g, inner, 408.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "玻璃深浅",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        418.5,
        200.0,
        21.0,
        FG,
    )?;
    let light_x = px + dw - 112.0;
    segmented(
        g,
        te,
        st,
        accent,
        theme::MUTED,
        ID_THEME_LIGHT,
        light_x,
        415.5,
        28.0,
        &[
            SegItem {
                id: ID_THEME_LIGHT,
                label: "浅色",
                on: !st.theme_dark,
                w: 51.0,
            },
            SegItem {
                id: ID_THEME_DARK,
                label: "深色",
                on: st.theme_dark,
                w: 51.0,
            },
        ],
        hits,
    )?;
    fill(g, inner, 452.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "文字颜色",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        462.5,
        200.0,
        21.0,
        FG,
    )?;
    segmented(
        g,
        te,
        st,
        accent,
        theme::MUTED,
        ID_TEXT_LIGHT,
        light_x,
        459.5,
        28.0,
        &[
            SegItem {
                id: ID_TEXT_LIGHT,
                label: "白字",
                on: st.text_light,
                w: 51.0,
            },
            SegItem {
                id: ID_TEXT_DARK,
                label: "深字",
                on: !st.text_light,
                w: 51.0,
            },
        ],
        hits,
    )?;

    // 强调色（面板 511.8..651.6，标题行下边线 570.5；恢复默认在标题行右端）
    panel(g, px, 511.8, dw, 139.8)?;
    text(
        g,
        te,
        "强调色",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        inner,
        529.0,
        200.0,
        theme::LH_SECTION,
        FG,
    )?;
    text(
        g,
        te,
        "恢复默认",
        theme::FS_BUTTON,
        theme::LH_BUTTON,
        400,
        reset_x,
        530.5,
        76.0,
        theme::LH_BUTTON,
        crate::desk::mix(
            MUTED,
            theme::accent_ink(accent),
            crate::anim::hover(ID_RESET_ACCENT, st.hover == Some(ID_RESET_ACCENT)),
        ),
    )?;
    hits.push(Hit {
        id: ID_RESET_ACCENT,
        rect: r(reset_x, 524.5, 76.0, 34.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 570.5, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    for (i, c) in SWATCHES.iter().enumerate() {
        let x = inner + i as f32 * 38.0;
        let selected = *c == accent;
        if selected {
            fill(g, x - 3.0, 581.5, 32.0, 32.0, 16.0, (255, 255, 255))?;
            stroke(g, x - 3.0, 581.5, 32.0, 32.0, 16.0, accent, 2.0)?;
        }
        fill(g, x, 584.5, 26.0, 26.0, 13.0, *c)?;
        stroke(
            g,
            x,
            584.5,
            26.0,
            26.0,
            13.0,
            if i == 8 { LINE } else { (255, 255, 255) },
            1.0,
        )?;
        hits.push(Hit {
            id: ID_SW0 + i as u32,
            rect: r(x - 4.0, 580.5, 34.0, 34.0),
            clip: None,
            z: 90,
        });
    }
    text(
        g,
        te,
        "影响开关、选中态、进度条与桌面卡片",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        616.0,
        500.0,
        theme::LH_HINT,
        MUTED2,
    )?;

    Ok(())
}
