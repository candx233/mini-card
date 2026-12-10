//! Dock 页（P1 第三屏）。
//!
//! 几何取自 `rects-0.1.5.json`：stage 85,98.8,878×142；左控制卡 85..509、
//! 右滑杆卡 523..963；底部应用列表从 y=592 开始。视觉继续 self-drawn。

use minicard_draw::color::Palette;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::data::DockView;
use crate::desk::{
    d, fill, mix, r, segmented, slider_thumb_top, stroke, switch, text, SegItem, SLIDER_TRACK_H,
};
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
/// 主界面 Dock 页最多画/命中/可点击的图标数。绘制、命中、native 点击共用这一张表；
/// 24 个图标占 `340..364`，与 `ID_ROW0(320..324)`、`ID_DOCK_ADD(300..308)`、设置页 500+ 不重叠。
pub const MAX_ICONS: u32 = 24;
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
    // 没有图标：首字母占位（不冒充品牌图标）。
    // 字重跟主窗统一 400：这是「图标里的一个字」，不是文字层级；白字压深底，
    // 400 在 20px 仍然清楚，不再为它保留粗体渲染路径。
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
        400,
        x + size * 0.28,
        y + size * 0.20,
        size * 0.5,
        size * 0.56,
        (255, 255, 255),
    )?;
    Ok(())
}

fn bell(g: &Gfx, x: f32, y: f32, ink: Rgb) -> Result<()> {
    icons::draw(g, Icon::Bell, x, y, 20.0, ink, 1.6)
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
    sep_y: Option<f32>,
    hits: &mut HitTable,
) -> Result<()> {
    text(g, te, title, theme::FS_LABEL, theme::LH_LABEL, 400, x, y, 340.0, theme::LH_LABEL, FG)?;
    text(
        g,
        te,
        hint,
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        x,
        y + 21.0,
        360.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    switch(g, st, id, switch_x, y + 9.0, on, accent)?;
    hits.push(Hit {
        id,
        rect: r(switch_x, y + 9.0, 38.0, 23.0),
        clip: None,
        z: 100,
    });
    if let Some(sy) = sep_y {
        fill(g, x - 16.0, sy, 392.0, 1.0, 0.0, LINE_SOFT)?;
    }
    Ok(())
}

/// 预览舞台（页内坐标）：`(x, y, w, h)`。
///
/// `desk::paint_body` 进滚动图层**之前**要用它把这块挖成透明洞，让主窗 WUC 背板
/// （当前桌面 + 同一档 blur）透上来；`paint_content` 自己不再挖洞 —— 在
/// `push_clip_round` 图层里用 COPY 只会清图层，合成时又被页面底色盖回去。
pub fn preview_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.panel_x(), 98.8, l.panel_w(), 142.0)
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

    text(
        g,
        te,
        "Dock",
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
        "桌面底部的一条玻璃启动栏",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        60.0,
        360.0,
        21.0,
        MUTED,
    )?;
    let add_x = l.dock_add_btn_x();
    let add_h = crate::anim::hover(ID_DOCK_ADD, st.hover == Some(ID_DOCK_ADD));
    let add_bg = mix(
        theme::primary_bg(accent),
        (255, 255, 255),
        0.10 * add_h,
    );
    let add_bg = if st.pressed == Some(ID_DOCK_ADD) {
        mix(add_bg, (20, 26, 34), 0.18)
    } else {
        add_bg
    };
    fill(g, add_x, 38.9, 109.0, 34.0, 8.0, add_bg)?;
    icons::draw(g, Icon::Plus, add_x + 12.0, 48.9, 14.0, (255, 255, 255), 1.6)?;
    text(
        g,
        te,
        "添加应用",
        theme::FS_BUTTON,
        theme::LH_BUTTON,
        400,
        add_x + 32.0,
        46.0,
        72.0,
        theme::LH_BUTTON,
        (255, 255, 255),
    )?;
    hits.push(Hit {
        id: ID_DOCK_ADD,
        rect: r(add_x, 38.9, 109.0, 34.0),
        clip: None,
        z: 90,
    });

    // 预览面板：0.1.5 实测 98.8..292（stage 98.8..240.8 + 底部 meta 行）。
    // stage 是**透明洞**：透出主窗 WUC 背板（窗口背后的当前桌面 + 同一档模糊），
    // 不再铺静态壁纸切片；面板白底只铺 stage 以下的 meta 区。
    // 洞由 `desk::paint_body` 在滚动图层外挖（见 `preview_stage`），这里只补一层浅纱。
    let stage = preview_stage(l);
    g.push_clip_round(d(px, 98.8, dw, 193.2), 14.0)?;
    fill(g, px, 98.8 + 142.0, dw, 193.2 - 142.0, 0.0, PANEL)?;
    g.pop_clip_round();
    // 浅色白纱：Dock 页是浅色稿，舞台保持浅玻璃观感；纱要薄，
    // 不然当前桌面只剩一片白（0.1.5 的舞台本来就是浅色渐变）。
    // **避开 Dock 条**：条自己走真 Dock 的玻璃渲染（WUC 背板 + `pal.veil`），
    // 若再垫一层舞台白纱，白纱会叠成双倍、模糊也被冲淡，和桌面上的真条对不上。
    let bar = (px + 20.0, 148.0, dw - 40.0, 64.0);
    g.push_clip_round_hole(
        d(stage.0, stage.1, stage.2, stage.3),
        12.0,
        d(bar.0, bar.1, bar.2, bar.3),
        20.0,
    )?;
    theme::fill_a(
        g,
        d(stage.0, stage.1, stage.2, stage.3),
        12.0,
        (245, 248, 252),
        0.24,
    )?;
    g.pop_clip_round();
    stroke(g, px, 98.8, dw, 193.2, 14.0, LINE, 1.0)?;
    stroke(g, stage.0, stage.1, stage.2, stage.3, 12.0, LINE, 1.0)?;
    // 玻璃 Dock 条：与桌面上的真 Dock 同一档材质（背板透出 + 白纱 + 1px 边），
    // 条高 64、圆角 20 照真 Dock；图标仍按条目数整体缩放以放下全部应用。
    let pal = Palette::new(st.glass_thickness as f32, false)
        .with_theme(st.theme_dark)
        .with_accent([accent.0, accent.1, accent.2], st.theme_dark);
    g.set_color(pal.veil)?;
    g.fill_round(d(bar.0, bar.1, bar.2, bar.3), 20.0)?;
    g.set_color(pal.border)?;
    g.stroke_round(d(bar.0, bar.1, bar.2, bar.3), 20.0, 1.0)?;
    let icon_max = (st.dock_size as f32).clamp(32.0, 56.0);
    let shown = data.dock.len().min(MAX_ICONS as usize);
    let gap = 8.0;
    // 铃铛槽与真 Dock 同口径：开着「通知融合」时右端留 36px，图标行在剩余区域居中，
    // 不能把铃铛直接压在最后一个图标上。
    let bell_w = if st.dock_notify { 36.0 } else { 0.0 };
    let avail = (bar.2 - 32.0 - bell_w).max(40.0);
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
    let start_x = bar.0 + ((bar.2 - bell_w - total) * 0.5).max(16.0);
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
    if st.dock_notify {
        let ink = (
            (pal.fg.r * 255.0).round() as u8,
            (pal.fg.g * 255.0).round() as u8,
            (pal.fg.b * 255.0).round() as u8,
        );
        bell(g, bar.0 + bar.2 - 44.0, bar.1 + 22.0, ink)?;
    }
    text(
        g,
        te,
        "预览",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        px + 16.0,
        255.5,
        80.0,
        theme::LH_SECTION,
        FG,
    )?;
    text(
        g,
        te,
        &format!(
            "玻璃条 64 + 放大余量 28 · {} 个应用",
            data.dock.len()
        ),
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        px + dw - 288.0,
        255.5,
        280.0,
        theme::LH_HINT,
        MUTED2,
    )?;

    // 左控制卡（0.1.5：302..578.5；标题行 y 与分隔线全部按实测）
    let left_x = l.dock_left_x();
    fill(g, left_x, 302.0, 424.0, 276.5, 14.0, PANEL)?;
    stroke(g, left_x, 302.0, 424.0, 276.5, 14.0, LINE, 1.0)?;
    let switch_x = left_x + 378.0;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        309.0,
        "启用 Dock",
        "在桌面底部显示玻璃启动栏",
        st.dock_enabled,
        accent,
        switch_x,
        ID_ENABLE,
        Some(356.0),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        363.0,
        "固定位置",
        "固定后拖动不会移动 Dock",
        st.dock_pin,
        accent,
        switch_x,
        ID_PIN,
        Some(411.0),
        hits,
    )?;
    text(
        g,
        te,
        "层级",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        left_x + 16.0,
        418.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "桌面层只在看桌面时出现",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        left_x + 16.0,
        440.0,
        260.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    // 层级：与设置页同一套分段控件（选中块会滑动）
    let top = st.dock_layer_top;
    let ox1 = left_x + 297.5;
    segmented(
        g,
        te,
        st,
        accent,
        theme::MUTED,
        ID_LAYER_TOP,
        ox1,
        424.6,
        28.0,
        &[
            SegItem {
                id: ID_LAYER_TOP,
                label: "置顶",
                on: top,
                w: 51.0,
            },
            SegItem {
                id: ID_LAYER_DESK,
                label: "桌面层",
                on: !top,
                w: 65.5,
            },
        ],
        hits,
    )?;
    fill(g, left_x + 16.0, 465.0, 392.0, 1.0, 0.0, LINE_SOFT)?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        472.0,
        "隐藏系统桌面图标",
        "让 Dock 代替桌面那堆快捷方式",
        st.dock_hide_icons,
        accent,
        switch_x,
        ID_HIDE_ICONS,
        Some(520.0),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        527.0,
        "通知融合",
        "右端常驻铃铛；新通知在 Dock 上方提示，点铃铛查看",
        st.dock_notify,
        accent,
        switch_x,
        ID_NOTIFY,
        None,
        hits,
    )?;

    // 右滑杆卡（与左卡同高 302..578.5；0.1.5 的控件 y 全部保留）
    let rx2 = l.dock_right_x();
    let rw2 = l.dock_right_w();
    let track_x = rx2 + 24.0;
    let track_w = rw2 - 40.0;
    fill(g, rx2, 302.0, rw2, 276.5, 14.0, PANEL)?;
    stroke(g, rx2, 302.0, rw2, 276.5, 14.0, LINE, 1.0)?;
    text(
        g,
        te,
        "图标大小",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        315.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_size.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        rx2 + rw2 - 30.0,
        315.3,
        30.0,
        theme::LH_META,
        FG,
    )?;
    fill(g, track_x, 345.8, track_w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        345.8,
        track_w * (st.dock_size.saturating_sub(32) as f32 / 24.0),
        SLIDER_TRACK_H,
        2.0,
        accent,
    )?;
    let size_hot = st.hover == Some(ID_SIZE) || st.pressed == Some(ID_SIZE);
    for (i, v) in [32u32, 40, 48, 56].iter().enumerate() {
        let fx = track_x + track_w * i as f32 / 3.0;
        let selected = *v == st.dock_size;
        let d = if selected && size_hot { 10.0 } else { 8.0 };
        // 圆心落在轨道中心（以前多加了 4px，圆点整体压在条下方）。
        let fy = slider_thumb_top(345.8, d);
        fill(
            g,
            fx - d * 0.5,
            fy,
            d,
            d,
            d * 0.5,
            if selected { PANEL } else { (205, 211, 219) },
        )?;
        stroke(
            g,
            fx - d * 0.5,
            fy,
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
    // 0.1.5 在两档滑杆之间有一条分隔线
    fill(g, rx2 + 16.0, 362.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "放大强度",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        375.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_mag.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        rx2 + rw2 - 30.0,
        375.5,
        30.0,
        theme::LH_META,
        FG,
    )?;
    fill(g, track_x, 408.0, track_w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        408.0,
        track_w * st.dock_mag as f32 / 100.0,
        SLIDER_TRACK_H,
        2.0,
        accent,
    )?;
    let mag_hot = st.hover == Some(ID_MAG) || st.pressed == Some(ID_MAG);
    let md = if mag_hot { 17.0 } else { 15.0 };
    let mx = track_x + track_w * st.dock_mag as f32 / 100.0 - md * 0.5;
    fill(g, mx, slider_thumb_top(408.0, md), md, md, md * 0.5, PANEL)?;
    stroke(
        g,
        mx,
        slider_thumb_top(408.0, md),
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
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        track_x,
        425.0,
        track_w,
        theme::LH_HINT,
        MUTED2,
    )?;
    fill(g, rx2 + 16.0, 460.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "尺寸预览",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        474.0,
        200.0,
        theme::LH_LABEL,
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
            theme::FS_HINT,
        theme::LH_HINT,
        400,
            track_x,
            520.0,
            track_w,
            theme::LH_HINT,
            MUTED2,
        )?;
    }

    // 底部应用列表（0.1.5：588.8 起）
    fill(g, px, 588.8, dw, 123.2, 14.0, PANEL)?;
    stroke(g, px, 588.8, dw, 123.2, 14.0, LINE, 1.0)?;
    text(
        g,
        te,
        "Dock 上的应用",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        px + 16.0,
        602.0,
        260.0,
        theme::LH_SECTION,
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
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        px + dw - 263.0,
        606.0,
        260.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    if let Some(first) = data.dock.first() {
        app_icon(g, te, Some(first), px + 16.0, 642.0, 30.0)?;
        text(
            g,
            te,
            &first.name,
            theme::FS_LABEL,
            theme::LH_LABEL,
            400,
            px + 60.0,
            644.0,
            200.0,
            theme::LH_LABEL,
            FG,
        )?;
        text(
            g,
            te,
            &first.path,
            theme::FS_TINY,
            theme::LH_TINY,
            400,
            px + 60.0,
            664.0,
            380.0,
            theme::LH_TINY,
            MUTED2,
        )?;
        for (i, icon) in [Icon::ArrowUp, Icon::ArrowDown, Icon::More, Icon::Trash]
            .into_iter()
            .enumerate()
        {
            let x = px + dw - 134.0 + i as f32 * 30.0;
            let act_id = ID_ROW_UP + i as u32;
            let pressed = st.pressed == Some(act_id);
            let h = crate::anim::hover(act_id, st.hover == Some(act_id));
            let bg = mix((246, 247, 249), (242, 244, 247), h);
            let bg = if pressed { (232, 235, 240) } else { bg };
            fill(g, x, 653.1, 28.0, 28.0, 6.0, bg)?;
            icons::draw(
                g,
                icon,
                x + 7.0,
                660.0,
                14.0,
                mix(MUTED, FG, if pressed { 1.0 } else { h }),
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
            theme::FS_LABEL,
            theme::LH_LABEL,
            400,
            px + 16.0,
            640.0,
            300.0,
            theme::LH_LABEL,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 图标 ID 段不能撞其它控件：行（320..324）、添加/开关（300..308）、设置页（500+）。
    #[test]
    fn icon_ids_do_not_overlap_other_controls() {
        let icon_end = ID_ICON0 + MAX_ICONS;
        assert!(ID_ICON0 > ID_ROW_REMOVE, "图标段必须排在行操作之后");
        assert!(ID_ICON0 > ID_MAG, "图标段必须排在 Dock 开关之后");
        assert!(icon_end <= 500, "图标段 {ID_ICON0}..{icon_end} 不能进设置页 ID 段");
        assert_eq!(MAX_ICONS, 24);
        assert_eq!(icon_end, 364);
    }
}
