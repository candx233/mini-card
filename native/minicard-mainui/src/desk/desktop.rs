//! 桌面卡片页（`Page::Desk`）的一帧绘制：卡堆舞台、右栏显示/位置控制面板与命中。
//!
//! 从 `desk.rs` 原样搬出；几何统一走 [`super::geometry`]，命中 id 与常量来自 [`super`]，
//! 绘制顺序/坐标/文案保持拆出前原样。入口 [`paint_desktop`] 只由 `desk::pages` 调用。

use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two, Grad, Radial, Stop};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::anim;
use crate::data::PreviewData;
use crate::edit::EditTarget;
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::preview;
use crate::state::MainState;
use crate::theme::{self, Rgb, TextRole};

use super::{
    chip, chip_rect, d, deck_slide_alpha, deck_slide_center, fill, geometry, mix,
    paint_page_header, r, rgba, segmented, segmented_disabled, slider_thumb, slider_track, stroke,
    stroke_a, switch_ex, text, text_aligned, text_aligned_ellipsis, SegItem, DECK_FADE_H, ID_CARD,
    ID_CHIP0, ID_GAP, ID_LOCATE, ID_PIN, ID_RATE0, ID_SHOW, ID_X, ID_Y, RATE_SECS,
};

#[allow(clippy::too_many_lines)]
pub(super) fn paint_desktop(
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
    let deck = (geo.stage.x, geo.stage.y, geo.stage.w, geo.stage.h);
    let deck_rect = d(deck.0, deck.1, deck.2, deck.3);
    g.punch_round(deck_rect, theme::R_CARD)?;
    theme::fill_a(g, deck_rect, theme::R_CARD, (10, 16, 24), 0.55)?;
    let (sheen, sheen_stops) = linear_two(
        180.0,
        d(deck.0, deck.1, deck.2, 190.0),
        rgba((255, 255, 255), 0.075),
        rgba((255, 255, 255), 0.0),
    );
    grad_fill_round(
        g,
        d(deck.0, deck.1, deck.2, 190.0),
        theme::R_CARD,
        &sheen,
        &sheen_stops,
    )?;

    let deck_pos = anim::tween(anim::DECK_NS, st.selected_card as f32, 0.46);
    let deck_center = deck.1 + deck.3 * 0.5;
    let selected = data.selected_card().cloned();
    let (scx, scy, scw, sch, sscale) = match selected.as_ref() {
        Some(card) => {
            let (cx, _, cw, ch, scale) = preview::fit(
                &card.view,
                deck.0 + 20.0,
                deck.1 + 20.0,
                deck.2 - 40.0,
                deck.3 - 40.0,
                1.4,
            );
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
        let (cx, _, cw, ch, scale) = preview::fit(
            &entry.view,
            deck.0 + 20.0,
            deck.1 + 20.0,
            deck.2 - 40.0,
            deck.3 - 40.0,
            1.4,
        );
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
        theme::R_CARD,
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
        let caption = format!(
            "实际大小 {} × {} · 这里放大 {:.1} 倍",
            card.view.size[0] as i32, card.view.size[1] as i32, sscale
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
    text(
        g,
        te,
        "点选卡片进行设置 · 亮色为正在桌面显示",
        TextRole::Hint,
        geo.right_hint.x,
        geo.right_hint.y,
        geo.right_hint.w,
        theme::MUTED2,
    )?;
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
        hits.push(Hit {
            id,
            rect,
            clip: None,
            z: 20 + i as u32,
        });
    }

    fill(
        g,
        geo.display_panel.x,
        geo.display_panel.y,
        geo.display_panel.w,
        geo.display_panel.h,
        theme::R_PANEL,
        theme::PANEL,
    )?;
    stroke(
        g,
        geo.display_panel.x,
        geo.display_panel.y,
        geo.display_panel.w,
        geo.display_panel.h,
        theme::R_PANEL,
        theme::LINE,
        1.0,
    )?;
    for sep in &geo.display_rules {
        fill(
            g,
            sep.rule.x,
            sep.rule.y,
            sep.rule.w,
            sep.rule.h,
            0.0,
            theme::LINE_SOFT,
        )?;
    }
    let display_copy = [
        ("显示在桌面", "关掉后卡片从桌面消失，尺寸与位置保留"),
        ("固定位置", "固定后拖动不会移动它"),
        ("刷新间隔", "每秒读一次本机传感器"),
        ("尺寸", "按卡片类型定死，不单独调"),
    ];
    for (i, (label, hint)) in display_copy.iter().enumerate() {
        let s = geo.display_rows[i];
        text(
            g,
            te,
            label,
            TextRole::Label,
            s.label.x,
            s.label.y,
            s.label.w,
            theme::FG,
        )?;
        if i != 2 {
            text(
                g,
                te,
                hint,
                TextRole::Hint,
                s.hint.x,
                s.hint.y,
                s.hint.w,
                theme::MUTED2,
            )?;
        }
    }
    switch_ex(
        g,
        st,
        ID_SHOW,
        geo.display_switches[0].x,
        geo.display_switches[0].y,
        st.show_on_desk,
        accent,
        false,
    )?;
    hits.push(Hit {
        id: ID_SHOW,
        rect: geo.display_switches[0],
        clip: None,
        z: 91,
    });
    let template = st.selected_is_template;
    let on_desk = selected.as_ref().is_some_and(|c| c.enabled());
    switch_ex(
        g,
        st,
        ID_PIN,
        geo.display_switches[1].x,
        geo.display_switches[1].y,
        st.pin,
        accent,
        template,
    )?;
    if !template {
        hits.push(Hit {
            id: ID_PIN,
            rect: geo.display_switches[1],
            clip: None,
            z: 91,
        });
    }
    let rate_items = [
        SegItem {
            id: ID_RATE0,
            label: "1 秒",
            on: st.rate_secs == RATE_SECS[0],
            w: 56.0,
        },
        SegItem {
            id: ID_RATE0 + 1,
            label: "2 秒",
            on: st.rate_secs == RATE_SECS[1],
            w: 56.0,
        },
        SegItem {
            id: ID_RATE0 + 2,
            label: "5 秒",
            on: st.rate_secs == RATE_SECS[2],
            w: 56.0,
        },
    ];
    let seg = geo.refresh_segments[0];
    let rate_hint = if template {
        "显示到桌面后可调整"
    } else {
        display_copy[2].1
    };
    text(
        g,
        te,
        rate_hint,
        TextRole::Hint,
        geo.display_rows[2].hint.x,
        geo.display_rows[2].hint.y,
        geo.display_rows[2].hint.w,
        theme::MUTED2,
    )?;
    if template {
        segmented_disabled(
            g,
            te,
            st,
            accent,
            theme::MUTED2,
            ID_RATE0,
            seg.x,
            seg.y,
            seg.h,
            &rate_items,
        )?;
    } else {
        segmented(
            g,
            te,
            st,
            accent,
            theme::MUTED2,
            ID_RATE0,
            seg.x,
            seg.y,
            seg.h,
            &rate_items,
            hits,
        )?;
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
        if template {
            theme::MUTED2
        } else {
            theme::MUTED
        },
    )?;

    fill(
        g,
        geo.position_panel.x,
        geo.position_panel.y,
        geo.position_panel.w,
        geo.position_panel.h,
        theme::R_PANEL,
        theme::PANEL,
    )?;
    stroke(
        g,
        geo.position_panel.x,
        geo.position_panel.y,
        geo.position_panel.w,
        geo.position_panel.h,
        theme::R_PANEL,
        theme::LINE,
        1.0,
    )?;
    text(
        g,
        te,
        "位置",
        TextRole::SectionTitle,
        geo.position_title.x,
        geo.position_title.y,
        geo.position_title.w,
        theme::FG,
    )?;
    text(
        g,
        te,
        "自由摆放",
        TextRole::Hint,
        geo.free_hint.x,
        geo.free_hint.y,
        geo.free_hint.w,
        theme::MUTED2,
    )?;

    let locate_h = if on_desk {
        anim::hover(ID_LOCATE, st.hover == Some(ID_LOCATE))
    } else {
        0.0
    };
    if locate_h > 0.001 {
        fill(
            g,
            geo.locate_button.x,
            geo.locate_button.y,
            geo.locate_button.w,
            geo.locate_button.h,
            theme::R_BTN,
            mix(theme::PANEL, accent, 0.10 * locate_h),
        )?;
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
    icons::draw(
        g,
        Icon::Diamond,
        b.x + 13.0,
        b.y + 9.0,
        14.0,
        locate_icon,
        1.4,
    )?;
    text(
        g,
        te,
        "在桌面上高亮",
        TextRole::Button,
        b.x + 35.0,
        b.y + 6.0,
        84.0,
        locate_ink,
    )?;
    if on_desk {
        hits.push(Hit {
            id: ID_LOCATE,
            rect: b,
            clip: None,
            z: 93,
        });
    }

    let row_copy = [
        ("X", EditTarget::DeskX),
        ("Y", EditTarget::DeskY),
        ("间距", EditTarget::DeskGap),
    ];
    let style = crate::edit::EditStyle::numeric();
    for (i, (lab, target)) in row_copy.iter().enumerate() {
        let row = geo.position_rows[i];
        if let Some(sep) = row.separator {
            fill(
                g,
                sep.rule.x,
                sep.rule.y,
                sep.rule.w,
                sep.rule.h,
                0.0,
                theme::LINE_SOFT,
            )?;
        }
        text(
            g,
            te,
            lab,
            TextRole::Label,
            row.label.x,
            row.label.y,
            row.label.w,
            if template { theme::MUTED2 } else { theme::FG },
        )?;
        fill(
            g,
            row.input.x,
            row.input.y,
            row.input.w,
            row.input.h,
            style.radius,
            style.background,
        )?;
        stroke(
            g,
            row.input.x,
            row.input.y,
            row.input.w,
            row.input.h,
            style.radius,
            style.border,
            1.0,
        )?;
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
        let fill_w = slider_track(g, row.track, if template { 0.0 } else { frac }, accent)?;
        if !template {
            let dia = 15.0;
            slider_thumb(g, row.track, row.track.x + fill_w, dia, theme::THUMB_LINE)?;
        }
        if !template {
            let id = [ID_X, ID_Y, ID_GAP][i];
            hits.push(Hit {
                id,
                rect: row.hit,
                clip: None,
                z: 93,
            });
        }
    }
    Ok(())
}
