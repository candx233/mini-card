//! Dock 页（P1 第三屏）。
//!
//! 几何取自 `rects-0.1.5.json`：stage 85,98.8,878×142；左控制卡 85..509、
//! 右滑杆卡 523..963；底部应用列表从 y=592 开始。视觉继续 self-drawn。

use minicard_draw::color::srgb8;
use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::data::DockView;
use crate::desk::{d, fill, mix, r, stroke, switch, text};
use crate::icons::{self, Icon};
use crate::imgcache;
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

pub const ID_DOCK_ADD: u32 = 300;
pub const ID_ENABLE: u32 = 301;
pub const ID_PIN: u32 = 302;
pub const ID_LAYER_TOP: u32 = 303;
pub const ID_LAYER_DESK: u32 = 304;
pub const ID_HIDE_ICONS: u32 = 305;
pub const ID_NOTIFY: u32 = 306;
pub const ID_SIZE: u32 = 307;
pub const ID_MAG: u32 = 308;
pub const ID_ICON0: u32 = 340;
pub const ID_ROW0: u32 = 320;
pub const ID_ROW_UP: u32 = 321;
pub const ID_ROW_DOWN: u32 = 322;
pub const ID_ROW_MORE: u32 = 323;
pub const ID_ROW_REMOVE: u32 = 324;

type Rgb = (u8, u8, u8);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (239, 241, 244);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

fn app_icon(
    g: &Gfx,
    te: &TextEngine,
    entry: Option<&DockView>,
    x: f32,
    y: f32,
    size: f32,
) -> Result<()> {
    if let Some(p) = entry.and_then(|e| e.icon_path.as_ref()) {
        if imgcache::draw_file_cover(g, p, d(x, y, size, size), size * 0.26) {
            return Ok(());
        }
    }
    // 没有图标：首字母占位（不冒充品牌图标）
    let initial = entry
        .and_then(|e| e.name.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let bg = (72, 82, 96);
    fill(g, x, y, size, size, size * 0.26, bg)?;
    text(
        g,
        te,
        &initial,
        size * 0.42,
        size * 0.56,
        600,
        x + size * 0.28,
        y + size * 0.20,
        size * 0.5,
        size * 0.56,
        (255, 255, 255),
    )?;
    Ok(())
}

fn bell(g: &Gfx, x: f32, y: f32) -> Result<()> {
    icons::draw(g, Icon::Bell, x, y, 20.0, (218, 226, 236), 1.6)
}

#[allow(clippy::too_many_arguments)]
fn row(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    x: f32,
    y: f32,
    title: &str,
    hint: &str,
    on: bool,
    accent: Rgb,
    switch_x: f32,
    id: u32,
    hits: &mut HitTable,
) -> Result<()> {
    text(g, te, title, 14.5, 21.0, 500, x, y, 340.0, 21.0, FG)?;
    text(
        g,
        te,
        hint,
        13.5,
        20.0,
        500,
        x,
        y + 23.0,
        360.0,
        18.0,
        MUTED2,
    )?;
    switch(g, st, id, switch_x, y + 7.8, on, accent)?;
    hits.push(Hit {
        id,
        rect: r(switch_x, y + 7.8, 38.0, 23.0),
        clip: None,
        z: 100,
    });
    fill(g, x - 16.0, y + 48.0, 392.0, 1.0, 0.0, LINE_SOFT)?;
    Ok(())
}

/// 只画内容；rail/标题栏已由 `desk::paint_body` 画好。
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

    text(g, te, "Dock", 18.0, 27.0, 600, l.x, 30.0, 300.0, 27.0, FG)?;
    text(
        g,
        te,
        "桌面底部的一条玻璃启动栏",
        13.5,
        20.0,
        500,
        l.x,
        60.0,
        360.0,
        21.0,
        MUTED,
    )?;
    let add_x = l.dock_add_btn_x();
    let add_bg = match (st.hover == Some(ID_DOCK_ADD), st.pressed == Some(ID_DOCK_ADD)) {
        (_, true) => mix(theme::primary_bg(accent), (20, 26, 34), 0.18),
        (true, false) => mix(theme::primary_bg(accent), (255, 255, 255), 0.10),
        _ => theme::primary_bg(accent),
    };
    fill(g, add_x, 38.9, 109.0, 34.0, 8.0, add_bg)?;
    icons::draw(g, Icon::Plus, add_x + 12.0, 48.9, 14.0, (255, 255, 255), 1.6)?;
    text(
        g,
        te,
        "添加应用",
        13.5,
        20.0,
        500,
        add_x + 32.0,
        46.0,
        72.0,
        20.0,
        (255, 255, 255),
    )?;
    hits.push(Hit {
        id: ID_DOCK_ADD,
        rect: r(add_x, 38.9, 109.0, 34.0),
        clip: None,
        z: 90,
    });

    // 预览面板：白底 + stage + 底部 meta
    fill(g, px, 88.0, dw, 182.0, 14.0, PANEL)?;
    stroke(g, px, 88.0, dw, 182.0, 14.0, LINE, 1.0)?;
    let stage = (px, 98.8, dw, 142.0);
    if let Some(wall) = data.wallpaper.as_ref() {
        g.push_clip_round(d(stage.0, stage.1, stage.2, stage.3), 12.0)?;
        let _ = crate::imgcache::draw_cover(g, wall, d(stage.0, stage.1, stage.2, stage.3), 12.0);
        theme::fill_a(
            g,
            d(stage.0, stage.1, stage.2, stage.3),
            12.0,
            (245, 248, 252),
            0.42,
        )?;
        g.pop_clip_round();
    } else {
        let (sg, ss) = linear_two(
            160.0,
            d(stage.0, stage.1, stage.2, stage.3),
            srgb8(238, 244, 250),
            srgb8(214, 226, 238),
        );
        grad_fill_round(g, d(stage.0, stage.1, stage.2, stage.3), 12.0, &sg, &ss)?;
    }
    stroke(g, stage.0, stage.1, stage.2, stage.3, 12.0, LINE, 1.0)?;
    // 玻璃 Dock 条：高度按真实 Dock 的 64，图标按条目数整体缩放以放下全部应用。
    let bar = (px + 20.0, 148.0, dw - 40.0, 64.0);
    let (bg, bs) = linear_two(
        180.0,
        d(bar.0, bar.1, bar.2, bar.3),
        srgb8(50, 55, 64),
        srgb8(26, 30, 37),
    );
    grad_fill_round(g, d(bar.0, bar.1, bar.2, bar.3), 22.0, &bg, &bs)?;
    stroke(g, bar.0, bar.1, bar.2, bar.3, 22.0, (78, 84, 94), 1.0)?;
    // 顶部一条弱高光
    fill(
        g,
        bar.0 + 14.0,
        bar.1 + 2.0,
        bar.2 - 28.0,
        1.0,
        0.0,
        (112, 120, 132),
    )?;
    let icon_max = (st.dock_size as f32).clamp(32.0, 56.0);
    let shown = data.dock.len().min(24);
    let gap = 8.0;
    let avail = (bar.2 - 32.0).max(40.0);
    let icon_sz = if shown > 1 {
        ((avail - (shown as f32 - 1.0) * gap) / shown as f32)
            .clamp(20.0, icon_max)
    } else {
        icon_max
    };
    let step = if shown > 1 {
        ((avail - icon_sz) / (shown as f32 - 1.0)).min(icon_max + 26.0)
    } else {
        0.0
    };
    let total = step * (shown.max(1) as f32 - 1.0) + icon_sz;
    let start_x = bar.0 + ((bar.2 - total) * 0.5).max(16.0);
    for (i, entry) in data.dock.iter().take(shown).enumerate() {
        let x = start_x + i as f32 * step;
        let y = bar.1 + (bar.3 - icon_sz) * 0.5;
        app_icon(g, te, Some(entry), x, y, icon_sz)?;
        hits.push(Hit {
            id: ID_ICON0 + i as u32,
            rect: r(x, y, icon_sz, icon_sz),
            clip: None,
            z: 40 + i as u32,
        });
    }
    if data.dock.is_empty() {
        text(
            g,
            te,
            "把应用拖进来，或点右上角「添加应用」",
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            bar.0 + 24.0,
            bar.1 + 17.0,
            bar.2 - 100.0,
            theme::LH_HINT,
            (180, 190, 202),
        )?;
    }
    bell(g, bar.0 + bar.2 - 44.0, bar.1 + 22.0)?;
    text(
        g,
        te,
        "预览",
        15.0,
        22.0,
        600,
        px + 16.0,
        246.5,
        80.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        &format!(
            "玻璃条 64 + 放大余量 28 · {} 个应用",
            data.dock.len()
        ),
        13.5,
        20.0,
        500,
        px + dw - 288.0,
        246.5,
        280.0,
        20.0,
        MUTED2,
    )?;

    // 左控制卡
    let left_x = l.dock_left_x();
    fill(g, left_x, 280.0, 424.0, 289.0, 14.0, PANEL)?;
    stroke(g, left_x, 280.0, 424.0, 289.0, 14.0, LINE, 1.0)?;
    let switch_x = left_x + 378.0;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        310.0,
        "启用 Dock",
        "在桌面底部显示玻璃启动栏",
        st.dock_enabled,
        accent,
        switch_x,
        ID_ENABLE,
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        365.0,
        "固定位置",
        "固定后拖动不会移动 Dock",
        st.dock_pin,
        accent,
        switch_x,
        ID_PIN,
        hits,
    )?;
    text(
        g,
        te,
        "层级",
        13.5,
        20.0,
        500,
        left_x + 16.0,
        410.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "桌面层只在看桌面时出现",
        13.5,
        20.0,
        500,
        left_x + 16.0,
        432.0,
        260.0,
        18.0,
        MUTED2,
    )?;
    // 层级 opts
    let top = st.dock_layer_top;
    let (ox1, ox2) = (left_x + 297.5f32, left_x + 348.5f32);
    for (i, (label, ox, w, on, id)) in [
        ("置顶", ox1, 51.0, top, ID_LAYER_TOP),
        ("桌面层", ox2, 65.5, !top, ID_LAYER_DESK),
    ]
    .iter()
    .enumerate()
    {
        let hovered = st.hover == Some(*id);
        let pressed = st.pressed == Some(*id);
        let bg = if *on {
            if pressed {
                mix(accent, (255, 255, 255), 0.70)
            } else if hovered {
                mix(accent, (255, 255, 255), 0.78)
            } else {
                mix(accent, (255, 255, 255), 0.86)
            }
        } else if pressed {
            (232, 236, 241)
        } else if hovered {
            (240, 242, 246)
        } else {
            (246, 247, 249)
        };
        fill(g, *ox, 424.6, *w, 28.0, 6.0, bg)?;
        text(
            g,
            te,
            label,
            13.5,
        20.0,
        500,
            *ox + 10.0,
            428.0,
            *w - 16.0,
            21.0,
            if *on { theme::accent_ink(accent) } else { MUTED },
        )?;
        hits.push(Hit {
            id: *id,
            rect: r(*ox, 424.6, *w, 28.0),
            clip: None,
            z: 101,
        });
        let _ = i;
    }
    row(
        g,
        te,
        st,
        left_x + 16.0,
        474.0,
        "隐藏系统桌面图标",
        "让 Dock 代替桌面那堆快捷方式",
        st.dock_hide_icons,
        accent,
        switch_x,
        ID_HIDE_ICONS,
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        529.0,
        "通知融合",
        "右端常驻铃铛；新通知在 Dock 上方提示，点铃铛查看",
        st.dock_notify,
        accent,
        switch_x,
        ID_NOTIFY,
        hits,
    )?;

    // 右滑杆卡
    let rx2 = l.dock_right_x();
    let rw2 = l.dock_right_w();
    let track_x = rx2 + 24.0;
    let track_w = rw2 - 40.0;
    fill(g, rx2, 280.0, rw2, 289.0, 14.0, PANEL)?;
    stroke(g, rx2, 280.0, rw2, 289.0, 14.0, LINE, 1.0)?;
    text(
        g,
        te,
        "图标大小",
        13.5,
        20.0,
        500,
        track_x,
        306.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_size.to_string(),
        12.5,
        19.0,
        500,
        rx2 + rw2 - 30.0,
        315.3,
        30.0,
        19.0,
        FG,
    )?;
    fill(g, track_x, 345.8, track_w, 4.0, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        345.8,
        track_w * (st.dock_size.saturating_sub(32) as f32 / 24.0),
        4.0,
        2.0,
        accent,
    )?;
    let size_hot = st.hover == Some(ID_SIZE) || st.pressed == Some(ID_SIZE);
    for (i, v) in [32u32, 40, 48, 56].iter().enumerate() {
        let fx = track_x + track_w * i as f32 / 3.0;
        let selected = *v == st.dock_size;
        let d = if selected && size_hot { 10.0 } else { 8.0 };
        fill(
            g,
            fx - d * 0.5,
            339.8 + 8.0 + 4.0 - d * 0.5,
            d,
            d,
            d * 0.5,
            if selected { PANEL } else { (205, 211, 219) },
        )?;
        stroke(
            g,
            fx - d * 0.5,
            339.8 + 8.0 + 4.0 - d * 0.5,
            d,
            d,
            d * 0.5,
            if selected { accent } else { (205, 211, 219) },
            1.0,
        )?;
    }
    hits.push(Hit {
        id: ID_SIZE,
        rect: r(track_x - 8.0, 338.0, track_w + 16.0, 24.0),
        clip: None,
        z: 95,
    });
    text(
        g,
        te,
        "放大强度",
        13.5,
        20.0,
        500,
        track_x,
        366.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_mag.to_string(),
        12.5,
        19.0,
        500,
        rx2 + rw2 - 30.0,
        375.5,
        30.0,
        19.0,
        FG,
    )?;
    fill(g, track_x, 408.0, track_w, 4.0, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        408.0,
        track_w * st.dock_mag as f32 / 100.0,
        4.0,
        2.0,
        accent,
    )?;
    let mag_hot = st.hover == Some(ID_MAG) || st.pressed == Some(ID_MAG);
    let md = if mag_hot { 17.0 } else { 15.0 };
    let mx = track_x + track_w * st.dock_mag as f32 / 100.0 - md * 0.5;
    fill(g, mx, 410.0 - md * 0.5, md, md, md * 0.5, PANEL)?;
    stroke(
        g,
        mx,
        410.0 - md * 0.5,
        md,
        md,
        md * 0.5,
        if mag_hot { accent } else { (201, 207, 216) },
        1.0,
    )?;
    hits.push(Hit {
        id: ID_MAG,
        rect: r(track_x - 8.0, 400.0, track_w + 16.0, 24.0),
        clip: None,
        z: 95,
    });
    text(
        g,
        te,
        "0 = 关闭放大；50 时中心图标约 1.5 倍",
        13.5,
        20.0,
        500,
        track_x,
        430.0,
        track_w,
        18.0,
        MUTED2,
    )?;
    fill(g, rx2 + 16.0, 460.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "尺寸预览",
        13.5,
        20.0,
        500,
        track_x,
        474.0,
        200.0,
        20.0,
        FG,
    )?;
    let sz = (st.dock_size as f32).clamp(32.0, 56.0);
    for (i, entry) in data.dock.iter().take(4).enumerate() {
        app_icon(
            g,
            te,
            Some(entry),
            track_x + i as f32 * (sz + 18.0),
            507.0,
            sz,
        )?;
    }
    if data.dock.is_empty() {
        text(
            g,
            te,
            "还没有 Dock 应用",
            13.5,
        20.0,
        500,
            track_x,
            520.0,
            track_w,
            18.0,
            MUTED2,
        )?;
    }

    // 底部应用列表
    fill(g, px, 592.0, dw, 120.0, 14.0, PANEL)?;
    stroke(g, px, 592.0, dw, 120.0, 14.0, LINE, 1.0)?;
    text(
        g,
        te,
        "Dock 上的应用",
        15.0,
        22.0,
        600,
        px + 16.0,
        602.0,
        260.0,
        22.0,
        FG,
    )?;
    let count_line = if l.h < 740.0 {
        format!("{} 个应用 · 滚轮查看全部", data.dock.len())
    } else {
        format!("{} 个应用", data.dock.len())
    };
    text(
        g,
        te,
        &count_line,
        13.5,
        20.0,
        500,
        px + dw - 263.0,
        606.0,
        260.0,
        18.0,
        MUTED2,
    )?;
    if let Some(first) = data.dock.first() {
        app_icon(g, te, Some(first), px + 16.0, 642.0, 30.0)?;
        text(
            g,
            te,
            &first.name,
            14.0,
            20.0,
            500,
            px + 60.0,
            644.0,
            200.0,
            20.0,
            FG,
        )?;
        text(
            g,
            te,
            &first.path,
            11.0,
            16.0,
            400,
            px + 60.0,
            664.0,
            380.0,
            16.0,
            MUTED2,
        )?;
        for (i, icon) in [Icon::ArrowUp, Icon::ArrowDown, Icon::More, Icon::Trash]
            .into_iter()
            .enumerate()
        {
            let x = px + dw - 134.0 + i as f32 * 30.0;
            let act_id = ID_ROW_UP + i as u32;
            let hovered = st.hover == Some(act_id);
            let pressed = st.pressed == Some(act_id);
            fill(
                g,
                x,
                653.1,
                28.0,
                28.0,
                6.0,
                if pressed {
                    (232, 235, 240)
                } else if hovered {
                    (242, 244, 247)
                } else {
                    (246, 247, 249)
                },
            )?;
            icons::draw(
                g,
                icon,
                x + 7.0,
                660.0,
                14.0,
                if hovered || pressed { FG } else { MUTED },
                1.5,
            )?;
            hits.push(Hit {
                id: ID_ROW_UP + i as u32,
                rect: r(x, 653.1, 28.0, 28.0),
                clip: None,
                z: 85,
            });
        }
    } else {
        text(
            g,
            te,
            "Dock 还是空的",
            14.0,
            20.0,
            500,
            px + 16.0,
            640.0,
            300.0,
            20.0,
            MUTED,
        )?;
        text(
            g,
            te,
            "点右上角添加应用，或把 exe / 快捷方式拖到 Dock 上",
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            px + 16.0,
            660.0,
            dw - 32.0,
            theme::LH_HINT,
            MUTED2,
        )?;
    }
    hits.push(Hit {
        id: ID_ROW0,
        rect: r(px, 635.5, dw, 52.0),
        clip: None,
        z: 70,
    });

    Ok(())
}
