//! 卡片库页（S1 接真数据 + 搜索/增删；S2 统一视觉）。
//!
//! 几何仍按 992 基线：3 列 tile 284.7×175.5，x=84/381.7/679.3，
//! y=97.8/285.3/472.8；搜索框 774,39.9,190×32。
//! 预览直接复用 `preview::paint_card`（与桌面上大卡同一份数据/绘制）。

use minicard_core::config::CardKind;
use minicard_draw::color::srgb8;
use minicard_draw::gradient::{fill_round as grad_fill_round, Grad, Radial, Stop};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::data::{kind_desc, CardView, PreviewData};
use crate::desk::{d, fill, r, stroke, text};
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::preview;
use crate::state::MainState;
use crate::theme;

pub const ID_SEARCH: u32 = 70;
pub const ID_TILE0: u32 = 80;
pub const ID_REMOVE0: u32 = 90;

type Rgb = (u8, u8, u8);
const PANEL: Rgb = theme::PANEL;
const LINE_SOFT: Rgb = theme::LINE_SOFT;
const FG: Rgb = theme::FG;
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

const ROWS: [f32; 3] = [97.8, 285.3, 472.8];
const TH: f32 = 175.5;
/// 预览区高度：0.1.5 的实测值是 112（97.8..209.8），footer 从 y+112 开始。
/// 之前用 124 把预览撑高 12px，标题/描述被顶到 footer 下沿、和「移除」按钮错行。
const PREV_H: f32 = 112.0;

/// 卡片库固定九项（与 0.1.5 一致；Notify 卡走 Dock 通知，不在卡片库单列）。
pub const KINDS: [CardKind; 9] = [
    CardKind::Performance,
    CardKind::Disks,
    CardKind::Clock,
    CardKind::Weather,
    CardKind::NetRate,
    CardKind::Pomodoro,
    CardKind::Music,
    CardKind::Calendar,
    CardKind::Todo,
];

/// 预览条的强调色光晕：底色现在是窗口 WUC 背板（当前桌面），光晕只负责给
/// 每类卡一点身份色；仍然裁在预览圆角里，不往浅色页面上漏。
fn preview_glow(
    g: &Gfx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    accent: Rgb,
) -> Result<()> {
    let mut a = srgb8(accent.0, accent.1, accent.2);
    a.a = 0.16;
    let mut z = a;
    z.a = 0.0;
    let rg = Grad::Radial(Radial {
        cx: x + w - 24.0,
        cy: y + 6.0,
        rx: 150.0,
        ry: 110.0,
        fx: 0.0,
        fy: 0.0,
    });
    let gs = [Stop { pos: 0.0, color: a }, Stop { pos: 1.0, color: z }];
    // 强调色光晕只留在预览内部：之前画到 tile 外面，浅底上会变成一圈粉白光斑。
    g.push_clip_round(d(x, y, w, h), 12.0)?;
    grad_fill_round(
        g,
        d(x + w - 174.0, y - 104.0, 220.0, 220.0),
        110.0,
        &rg,
        &gs,
    )?;
    g.pop_clip_round();
    Ok(())
}

fn synthetic(kind: &CardKind) -> CardView {
    CardView {
        config_index: usize::MAX,
        id: String::new(),
        kind: kind.clone(),
        title: kind.display_name().to_string(),
        desc: kind_desc(kind).to_string(),
        size: kind.default_size(),
        enabled: false,
        pinned: false,
        pos: [0.0, 0.0],
        refresh_ms: 1000,
        show_gpu: true,
        warn90: true,
        todo: Vec::new(),
    }
}

fn visible_kinds(st: &MainState) -> Vec<CardKind> {
    let q = st.search_query.trim().to_lowercase();
    KINDS
        .iter()
        .filter(|k| {
            if q.is_empty() {
                return true;
            }
            k.display_name().to_lowercase().contains(&q)
                || kind_desc(k).to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

/// 只画内容；rail/标题栏已由 `desk::paint_body` 画好。
pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let ink = theme::accent_ink(accent);
    let soft = theme::accent_soft(accent);

    // 标题 / 副标题
    text(
        g,
        te,
        "卡片库",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        400,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        theme::FG,
    )?;
    let enabled_count = data.cards.len();
    text(
        g,
        te,
        &format!("九种桌面卡片 · {enabled_count} 张在桌面"),
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        64.0,
        360.0,
        theme::LH_HINT,
        theme::MUTED,
    )?;

    // 搜索
    let search_x = l.search_x();
    let search_v = crate::anim::hover(ID_SEARCH, st.hover == Some(ID_SEARCH));
    fill(g, search_x, 39.9, 190.0, 32.0, 8.0, theme::PANEL_SOFT)?;
    stroke(
        g,
        search_x,
        39.9,
        190.0,
        32.0,
        8.0,
        crate::desk::mix(theme::LINE, theme::accent_line(accent), search_v),
        1.0,
    )?;
    let (q, qc) = if st.search_query.is_empty() {
        ("搜索卡片…", MUTED2)
    } else {
        (st.search_query.as_str(), FG)
    };
    icons::draw(g, Icon::Search, search_x + 11.0, 48.0, 15.0, MUTED2, 1.5)?;
    text(
        g,
        te,
        q,
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        search_x + 32.0,
        46.0,
        150.0,
        theme::LH_LABEL,
        qc,
    )?;
    hits.push(Hit {
        id: ID_SEARCH,
        rect: r(search_x, 39.9, 190.0, 32.0),
        clip: None,
        z: 50,
    });

    let kinds = visible_kinds(st);
    if kinds.is_empty() {
        text(
            g,
            te,
            "没有匹配的卡片",
            theme::FS_SECTION,
            theme::LH_SECTION,
            400,
            l.x,
            180.0,
            l.cw,
            theme::LH_SECTION,
            theme::MUTED2,
        )?;
        text(
            g,
            te,
            "换个关键词，或清空搜索框",
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            l.x,
            204.0,
            l.cw,
            theme::LH_HINT,
            theme::MUTED2,
        )?;
        return Ok(());
    }

    let tw = l.tile_w();
    for (i, kind) in kinds.iter().enumerate() {
        let x = l.tile_x(i);
        let row = l.tile_row(i);
        if row >= ROWS.len() {
            break;
        }
        let y = ROWS[row];
        let exists = data.any_enabled(kind);
        let tile_id = ID_TILE0 + kind_index(kind) as u32;
        let hovered = st.hover == Some(tile_id);
        let tile_pressed = st.pressed == Some(tile_id);
        // 抬起 2px 也走补间：移入时缓慢浮起，移出时落回。
        let hover_v = crate::anim::hover(tile_id, hovered);
        let lift = 2.0 * hover_v;
        let active = hover_v > 0.01 || tile_pressed;
        if active {
            theme::shadow(
                g,
                d(x, y - lift, tw, TH),
                12.0,
                if tile_pressed { 1.5 } else { 2.0 },
                if tile_pressed { 3.0 } else { 5.0 },
                0.10 * hover_v.max(if tile_pressed { 0.6 } else { 0.0 }),
            )?;
            // 按下再缩 1.5%（绕 tile 中心），松手回弹；只影响绘制，不影响命中。
            g.set_anim_transform(
                (x + tw * 0.5, y + TH * 0.5),
                if tile_pressed { 0.985 } else { 1.0 },
                0.0,
                (0.0, -lift),
            );
        }
        // tile 白底只铺 footer：预览条是**透明洞**，透出主窗 WUC 背板
        // （窗口背后的当前桌面 + 同一档模糊），卡片预览叠在这块实时背景上。
        g.push_clip_round(d(x, y, tw, TH), 12.0)?;
        fill(g, x, y + PREV_H, tw, TH - PREV_H, 0.0, PANEL)?;
        g.pop_clip_round();
        // 挖洞必须在描边之前：挖完再把 tile 的外圈描边补上，顶部圆角才完整。
        g.punch_round(d(x, y, tw, PREV_H), 12.0)?;
        // 0.1.5 的 tile 预览是深蓝灰玻璃；现在底是当前桌面（实时），用同一档深纱
        // 把亮度压回设计值，浅壁纸上卡片里的白字才立得住。
        theme::fill_a(g, d(x, y, tw, PREV_H), 12.0, (12, 19, 28), 0.55)?;
        stroke(
            g,
            x,
            y,
            tw,
            TH,
            12.0,
            if exists { theme::LINE } else { theme::LINE_SOFT },
            1.0,
        )?;
        if active {
            let edge = hover_v.max(if tile_pressed { 1.0 } else { 0.0 });
            stroke(
                g,
                x,
                y,
                tw,
                TH,
                12.0,
                crate::desk::mix(theme::LINE, accent, edge),
                1.0 + 0.6 * edge,
            )?;
        }

        let meta = data
            .first_of_kind(kind)
            .cloned()
            .unwrap_or_else(|| synthetic(kind));
        let (cx, cy, cw, ch, scale) = preview::fit(&meta, x, y, tw, PREV_H, 1.0);
        // 光晕只留在卡片外侧：卡片自己的白纱要直接叠在 WUC 背板上。
        g.push_clip_round_hole(
            d(x, y, tw, PREV_H),
            12.0,
            d(cx, cy, cw, ch),
            preview::card_radius(scale),
        )?;
        preview_glow(g, x, y, tw, PREV_H, accent)?;
        g.pop_clip_round();
        // 卡面白纱要直接叠在 WUC 背板上，先把 tile 预览底下的深纱挖掉；
        // 否则白纱厚度/模糊都会被这层 0.55 深纱盖住（与桌面卡材质不一致）。
        preview::punch_card(g, cx, cy, cw, ch, scale)?;
        preview::paint_card(
            g,
            te,
            kind,
            data,
            Some(&meta),
            cx,
            cy,
            cw,
            ch,
            scale,
            st.glass_thickness as f32,
            accent,
            st.theme_dark,
        )?;

        // footer 分隔线
        fill(g, x + 1.0, y + PREV_H, tw - 2.0, 1.0, 0.0, LINE_SOFT)?;
        text(
            g,
            te,
            kind.display_name(),
            theme::FS_TILE_TITLE,
            theme::LH_TILE_TITLE,
            400,
            x + 14.0,
            y + PREV_H + 10.0,
            tw - 100.0,
            theme::LH_TILE_TITLE,
            FG,
        )?;
        text(
            g,
            te,
            kind_desc(kind),
            theme::FS_TINY,
            theme::LH_TINY,
            400,
            x + 14.0,
            y + PREV_H + 32.0,
            tw - 100.0,
            theme::LH_TINY,
            MUTED,
        )?;

        // 已添加/添加：同一命中，外壳按当前状态切换。
        // 「移除」= 这张卡现在显示在桌面上（config 里 enabled=true）；只是 config 里有
        // 一条 enabled=false 的记录不算 —— 用户 2026-12-10 反馈：关掉的卡还显示「移除」。
        let bx = x + tw - 60.0;
        let by = y + 129.2;
        let btn_id = ID_REMOVE0 + kind_index(kind) as u32;
        let btn_hot = crate::anim::hover(btn_id, st.hover == Some(btn_id));
        let btn_pressed = st.pressed == Some(btn_id);
        let (label, fg, border) = if exists {
            ("移除", ink, None)
        } else {
            ("添加", ink, Some(theme::accent_line(accent)))
        };
        let bg = if exists {
            let t = (0.10 * btn_hot).max(if btn_pressed { 0.18 } else { 0.0 });
            crate::desk::mix(soft, accent, t)
        } else {
            crate::desk::mix(PANEL, accent, 0.06 * btn_hot)
        };
        fill(g, bx, by, 47.0, 28.0, 7.0, bg)?;
        if let Some(b) = border {
            stroke(g, bx, by, 47.0, 28.0, 7.0, b, 1.0)?;
        }
        // 添加/移除是同一颗按钮的两种文案：按按钮整宽居中，不能按左对齐画
        // （「添加」「移除」等宽 2 字，但左右留白要等分；2026-12-06 用户反馈）。
        crate::desk::text_aligned(
            g,
            te,
            label,
            theme::FS_BUTTON,
            theme::LH_BUTTON,
            400,
            2,
            bx,
            by + 4.0,
            47.0,
            theme::LH_BUTTON,
            fg,
        )?;
        hits.push(Hit {
            id: ID_REMOVE0 + kind_index(kind) as u32,
            rect: r(bx, by, 47.0, 28.0),
            clip: None,
            z: 80,
        });
        hits.push(Hit {
            id: ID_TILE0 + kind_index(kind) as u32,
            rect: r(x, y, tw, TH),
            clip: None,
            z: 60,
        });
        if active {
            g.reset_transform();
        }
    }

    Ok(())
}

/// 固定 kind 的顺序号（0..8），与 ID_TILE0/ID_REMOVE0 对齐；搜索过滤后仍按原号发 hit。
pub fn kind_index(kind: &CardKind) -> usize {
    KINDS.iter().position(|k| k == kind).unwrap_or(0)
}

/// 供外壳按 ID 找 kind。
pub fn kind_at(idx: usize) -> Option<CardKind> {
    KINDS.get(idx).cloned()
}
