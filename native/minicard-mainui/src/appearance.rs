//! 外观页：玻璃/卡片深浅/强调色。全部几何来自行槽模型：
//! - 玻璃面板：标题（带 32px 恢复默认按钮）+ 液态玻璃开关 + 两条滑杆，整组单行项统一 32 行槽；
//! - 卡片深浅：标题 24 行槽 + 两条 32px 分段控件行（分隔线从行槽算 8/7）；
//! - 强调色：标题（带恢复默认按钮）+ 32px 色点，去掉了说明文字；
//! - 面板上下 12 从行槽算，左右 16，相邻面板 16，标题/控件/数值全部 token 推导。

use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;

use crate::layout::{Layout, PageHeader};
use crate::rows::{self, Separator};
use crate::state::MainState;
use crate::theme::{self, Rgb, TextRole};
use crate::widgets::{
    fill, mix, segmented, slider_thumb, slider_track, stroke, text, text_aligned, SegItem,
    SLIDER_TRACK_H, THUMB_MAX_R,
};

pub const ID_RESET_GLASS: u32 = 400;
pub const ID_THICKNESS: u32 = 401;
pub const ID_BLUR: u32 = 402;
pub const ID_LIQUID_CLASSIC: u32 = 403;
pub const ID_LIQUID_AUTO: u32 = 404;
pub const ID_THEME_LIGHT: u32 = 410;
pub const ID_THEME_DARK: u32 = 411;
pub const ID_TEXT_LIGHT: u32 = 412;
pub const ID_TEXT_DARK: u32 = 413;
pub const ID_RESET_ACCENT: u32 = 420;
pub const ID_SW0: u32 = 430;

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

pub const RESET_W: f32 = 80.0;
pub const STANDARD_BUTTON_H: f32 = 32.0;
pub const SLIDER_TRACK_W: f32 = 300.0;
pub const SLIDER_VALUE_W: f32 = 32.0;
pub const SEG_W: f32 = 52.0;
pub const SWATCH_D: f32 = 32.0;
pub const SWATCH_STEP: f32 = SWATCH_D + theme::GAP_S;
pub const SWATCH_INNER_D: f32 = 26.0;

pub fn swatch(i: u32) -> [u8; 3] {
    let c = SWATCHES[(i as usize).min(SWATCHES.len() - 1)];
    [c.0, c.1, c.2]
}

/// 单行设置项：行槽（控件最高外框）决定上下留白；文字行盒与右侧控件共用中心线。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SingleRow {
    pub slot: Rect,
    pub label: Rect,
    pub center_y: f32,
    pub separator: Option<Separator>,
}

fn single_row(
    x: f32,
    slot_top: f32,
    slot_h: f32,
    label_w: f32,
    separator_from_slot: bool,
    sep_w: f32,
) -> SingleRow {
    let slot = Rect::new(x, slot_top, sep_w, slot_h);
    let label = rows::slot_line(TextRole::Label, x, slot_top, slot_h, label_w);
    let center_y = rows::center_of(slot_top, slot_h);
    let separator = separator_from_slot.then(|| rows::separator(x, slot.bottom(), sep_w));
    SingleRow { slot, label, center_y, separator }
}

/// 外观页全部几何（绘制/命中/壳层拖动共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppearanceGeometry {
    pub header: PageHeader,
    pub glass_panel: Rect,
    pub glass_title: Rect,
    pub glass_title_rule: Separator,
    pub glass_reset: Rect,
    /// 玻璃面板首行：液态玻璃开关（经典 / 液态两段），下接一条分隔线。
    pub liquid_row: SingleRow,
    pub liquid_segments: [Rect; 2],
    /// 两条滑杆行：单行 32 行槽（与同面板控件行统一节奏），无说明。
    pub glass_rows: [SingleRow; 2],
    /// 滑杆轨道：位于行槽中心线，宽 300。
    pub glass_tracks: [Rect; 2],
    /// 数值 Meta 行盒：与轨道同一几何中心。
    pub glass_values: [Rect; 2],
    pub glass_hits: [Rect; 2],
    pub tone_panel: Rect,
    pub tone_title: Rect,
    pub tone_title_rule: Separator,
    pub tone_rows: [SingleRow; 2],
    pub tone_segments: [[Rect; 2]; 2],
    pub accent_panel: Rect,
    pub accent_title: Rect,
    pub accent_reset: Rect,
    pub swatches: [Rect; 9],
}

/// 壳层拖动只需轨道；返回值与绘制/命中同源。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppearanceControls {
    pub thickness: Rect,
    pub blur: Rect,
}

pub fn controls(l: &Layout) -> AppearanceControls {
    let g = geometry(l);
    AppearanceControls {
        thickness: g.glass_tracks[0],
        blur: g.glass_tracks[1],
    }
}

/// 行槽模型推导：页头正文 y=98 → 面板1 → 16 → 面板2 → 16 → 面板3。
pub fn geometry(l: &Layout) -> AppearanceGeometry {
    let header = l.header();
    let px = l.panel_x();
    let pw = l.panel_w();
    let inner_x = l.inner_x();
    let inner_right = l.inner_right();
    let inner_w = l.inner_w();
    let top = header.body_top;

    // ── 面板 1：玻璃 ───────────────────────────────────────────────────────
    // 标题行带 32px「恢复默认」按钮 → 标题槽 32；下面四条单行项同属一个列表，
    // 最高控件是 32px 分段/滑杆命中区 → 整组统一 32 行槽。
    let glass_title_slot_top = top + rows::PANEL_PAD_Y;
    let glass_title = rows::slot_line(
        TextRole::SectionTitle,
        inner_x,
        glass_title_slot_top,
        rows::ROW_CTRL_H,
        200.0,
    );
    let title_center = rows::center_of(glass_title_slot_top, rows::ROW_CTRL_H);
    let glass_reset = rows::button32(inner_right - RESET_W, title_center, RESET_W);
    let glass_title_rule = rows::separator(
        inner_x,
        glass_title_slot_top + rows::ROW_CTRL_H,
        inner_w,
    );
    let track_x = inner_right - SLIDER_TRACK_W - theme::GAP_L - SLIDER_VALUE_W;
    // 右栏最左伸到轨道心之外 hover 半径 8.5；文本可用宽度为它再留 GAP_L 纯净距。
    let text_w = (track_x - THUMB_MAX_R - theme::GAP_L - inner_x).max(120.0);
    let liquid_row = single_row(
        inner_x,
        glass_title_rule.next_top,
        rows::ROW_CTRL_H,
        inner_w,
        true,
        inner_w,
    );
    let liquid_center = liquid_row.center_y;
    let seg_total = SEG_W * 2.0;
    let seg_x = inner_right - seg_total;
    let liquid_segments = std::array::from_fn(|i| {
        rows::centered(
            liquid_center,
            SEG_W,
            STANDARD_BUTTON_H,
            seg_x + i as f32 * SEG_W,
        )
    });
    let sliders_top = liquid_row.separator.expect("开关行下方必须有居中分隔线").next_top;
    let slider_row_h = rows::ROW_CTRL_H;
    let glass_rows = [
        single_row(inner_x, sliders_top, slider_row_h, text_w, false, inner_w),
        single_row(
            inner_x,
            sliders_top + slider_row_h + theme::GAP_L,
            slider_row_h,
            text_w,
            false,
            inner_w,
        ),
    ];
    let glass_tracks = std::array::from_fn(|i| {
        Rect::new(
            track_x,
            glass_rows[i].center_y - SLIDER_TRACK_H * 0.5,
            SLIDER_TRACK_W,
            SLIDER_TRACK_H,
        )
    });
    let glass_values = std::array::from_fn(|i| {
        Rect::new(
            inner_right - SLIDER_VALUE_W,
            glass_rows[i].center_y - TextRole::Meta.line_h() * 0.5,
            SLIDER_VALUE_W,
            TextRole::Meta.line_h(),
        )
    });
    let glass_hits = std::array::from_fn(|i| {
        Rect::new(
            glass_tracks[i].x - THUMB_MAX_R,
            glass_rows[i].slot.y,
            glass_tracks[i].w + THUMB_MAX_R * 2.0,
            glass_rows[i].slot.h,
        )
    });
    let glass_bottom = rows::panel_bottom(glass_rows[1].slot.bottom());
    let glass_panel = Rect::new(px, top, pw, glass_bottom - top);

    // ── 面板 2：卡片深浅（标题无控件 24 槽；两条 32 行槽单行项，各带右侧两段控件）──
    let tone_top = glass_panel.bottom() + theme::GAP_L;
    let tone_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        tone_top + rows::PANEL_PAD_Y,
        200.0,
    );
    let tone_title_rule = rows::separator(inner_x, tone_title.bottom(), inner_w);
    let tone_first = tone_title_rule.next_top;
    let tone_rows = std::array::from_fn(|i| {
        let top_i = tone_first + i as f32 * (rows::ROW_CTRL_H + theme::GAP_L);
        single_row(inner_x, top_i, rows::ROW_CTRL_H, inner_w, i == 0, inner_w)
    });
    let seg_total = SEG_W * 2.0;
    let seg_x = inner_right - seg_total;
    let tone_segments = std::array::from_fn(|i| {
        let y = tone_rows[i].center_y - STANDARD_BUTTON_H * 0.5;
        [Rect::new(seg_x, y, SEG_W, STANDARD_BUTTON_H), Rect::new(seg_x + SEG_W, y, SEG_W, STANDARD_BUTTON_H)]
    });
    let tone_bottom = rows::panel_bottom(tone_rows[1].slot.bottom());
    let tone_panel = Rect::new(px, tone_top, pw, tone_bottom - tone_top);

    // ── 面板 3：强调色（标题槽 32 → GAP_S 8 → 色点 32；无说明）──────────────
    let accent_top = tone_panel.bottom() + theme::GAP_L;
    let accent_title_slot_top = accent_top + rows::PANEL_PAD_Y;
    let accent_title = rows::slot_line(
        TextRole::SectionTitle,
        inner_x,
        accent_title_slot_top,
        rows::ROW_CTRL_H,
        200.0,
    );
    let accent_center = rows::center_of(accent_title_slot_top, rows::ROW_CTRL_H);
    let accent_reset = rows::button32(inner_right - RESET_W, accent_center, RESET_W);
    let swatch_y = accent_title_slot_top + rows::ROW_CTRL_H + theme::GAP_S;
    let swatches = std::array::from_fn(|i| {
        Rect::new(
            inner_x + i as f32 * SWATCH_STEP,
            swatch_y,
            SWATCH_D,
            SWATCH_D,
        )
    });
    let accent_bottom = rows::panel_bottom(swatches[0].bottom());
    let accent_panel = Rect::new(px, accent_top, pw, accent_bottom - accent_top);

    AppearanceGeometry {
        header,
        glass_panel,
        glass_title,
        glass_title_rule,
        glass_reset,
        liquid_row,
        liquid_segments,
        glass_rows,
        glass_tracks,
        glass_values,
        glass_hits,
        tone_panel,
        tone_title,
        tone_title_rule,
        tone_rows,
        tone_segments,
        accent_panel,
        accent_title,
        accent_reset,
        swatches,
    }
}

fn reset_action(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    rect: Rect,
    accent: Rgb,
) -> Result<()> {
    let h = crate::anim::hover(id, st.hover == Some(id));
    if h > 0.001 {
        fill(
            g,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            theme::R_BTN,
            mix(theme::PANEL, accent, 0.08 * h),
        )?;
    }
    let ink = mix(theme::MUTED, theme::accent_ink(accent), h);
    text_aligned(
        g,
        te,
        "恢复默认",
        TextRole::Button,
        2,
        rect.x,
        rect.y + (rect.h - TextRole::Button.line_h()) * 0.5,
        rect.w,
        ink,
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
    let _ = data;
    let geo = geometry(l);
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let title = "外观";
    let subtitle = "液态玻璃、玻璃厚度、卡片深浅与强调色";
    let header_title = l.header();
    text(g, te, title, TextRole::PageTitle, header_title.title.x, header_title.title.y, header_title.title.w, theme::FG)?;
    text(g, te, subtitle, TextRole::Hint, header_title.subtitle.x, header_title.subtitle.y, header_title.subtitle.w, theme::MUTED2)?;

    // ── 玻璃 ────────────────────────────────────────────────────────────────
    for panel in [geo.glass_panel, geo.tone_panel, geo.accent_panel] {
        fill(g, panel.x, panel.y, panel.w, panel.h, theme::R_PANEL, theme::PANEL)?;
        stroke(g, panel.x, panel.y, panel.w, panel.h, theme::R_PANEL, theme::LINE, 1.0)?;
    }
    let t = geo.glass_title;
    text(g, te, "玻璃", TextRole::SectionTitle, t.x, t.y, t.w, theme::FG)?;
    reset_action(g, te, st, ID_RESET_GLASS, geo.glass_reset, accent)?;
    hits.push(Hit { id: ID_RESET_GLASS, rect: geo.glass_reset, clip: None, z: 90 });
    fill(g, geo.glass_title_rule.rule.x, geo.glass_title_rule.rule.y, geo.glass_title_rule.rule.w, geo.glass_title_rule.rule.h, 0.0, theme::LINE_SOFT)?;

    // 液态玻璃开关（经典 / 液态）：放在玻璃面板首行，沿用单行项 + 右侧分段控件。
    let lr = geo.liquid_row.label;
    text(g, te, "液态玻璃", TextRole::Label, lr.x, lr.y, lr.w, theme::FG)?;
    if let Some(sep) = geo.liquid_row.separator {
        fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)?;
    }
    let seg = geo.liquid_segments[0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_LIQUID_CLASSIC, seg.x, seg.y, seg.h,
        &[
            SegItem { id: ID_LIQUID_CLASSIC, label: "经典", on: !st.liquid_glass, w: SEG_W },
            SegItem { id: ID_LIQUID_AUTO, label: "液态", on: st.liquid_glass, w: SEG_W },
        ],
        hits,
    )?;

    let glass_copy = [
        ("白纱厚度", st.glass_thickness.to_string(), (st.glass_thickness as f32 / 100.0).clamp(0.0, 1.0), ID_THICKNESS),
        ("毛玻璃模糊强度", st.glass_blur.to_string(), (st.glass_blur as f32 / 100.0).clamp(0.0, 1.0), ID_BLUR),
    ];
    for (i, (label, value, frac, id)) in glass_copy.iter().enumerate() {
        let row = geo.glass_rows[i];
        text(g, te, label, TextRole::Label, row.label.x, row.label.y, row.label.w, theme::FG)?;
        let v = geo.glass_values[i];
        text_aligned(g, te, value, TextRole::Meta, 1, v.x, v.y, v.w, theme::MUTED)?;
        let active = st.hover == Some(*id) || st.pressed == Some(*id);
        let track = geo.glass_tracks[i];
        let fill_w = slider_track(g, track, *frac, accent)?;
        let d = if active { 17.0 } else { 15.0 };
        let border = if active { theme::accent_line(accent) } else { theme::THUMB_LINE };
        slider_thumb(g, track, track.x + fill_w, d, border)?;
        hits.push(Hit { id: *id, rect: geo.glass_hits[i], clip: None, z: 80 });
    }

    // ── 卡片深浅 ────────────────────────────────────────────────────────────
    let t = geo.tone_title;
    text(g, te, "卡片深浅", TextRole::SectionTitle, t.x, t.y, t.w, theme::FG)?;
    let rule = geo.tone_title_rule.rule;
    fill(g, rule.x, rule.y, rule.w, rule.h, 0.0, theme::LINE_SOFT)?;
    if let Some(sep) = geo.tone_rows[0].separator {
        fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)?;
    }
    let labels = ["玻璃深浅", "文字颜色"];
    for (i, label) in labels.iter().enumerate() {
        let r = geo.tone_rows[i].label;
        text(g, te, label, TextRole::Label, r.x, r.y, r.w, theme::FG)?;
    }
    let seg = geo.tone_segments[0][0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_THEME_LIGHT, seg.x, seg.y, seg.h,
        &[
            SegItem { id: ID_THEME_LIGHT, label: "浅色", on: !st.theme_dark, w: SEG_W },
            SegItem { id: ID_THEME_DARK, label: "深色", on: st.theme_dark, w: SEG_W },
        ],
        hits,
    )?;
    let seg = geo.tone_segments[1][0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_TEXT_LIGHT, seg.x, seg.y, seg.h,
        &[
            SegItem { id: ID_TEXT_LIGHT, label: "白字", on: st.text_light, w: SEG_W },
            SegItem { id: ID_TEXT_DARK, label: "深字", on: !st.text_light, w: SEG_W },
        ],
        hits,
    )?;

    // ── 强调色 ──────────────────────────────────────────────────────────────
    let t = geo.accent_title;
    text(g, te, "强调色", TextRole::SectionTitle, t.x, t.y, t.w, theme::FG)?;
    reset_action(g, te, st, ID_RESET_ACCENT, geo.accent_reset, accent)?;
    hits.push(Hit { id: ID_RESET_ACCENT, rect: geo.accent_reset, clip: None, z: 90 });
    for (i, c) in SWATCHES.iter().enumerate() {
        let slot = geo.swatches[i];
        let selected = *c == accent;
        if selected {
            fill(g, slot.x, slot.y, slot.w, slot.h, slot.w * 0.5, theme::PANEL)?;
            stroke(g, slot.x, slot.y, slot.w, slot.h, slot.w * 0.5, accent, 2.0)?;
        }
        let inset = (SWATCH_D - SWATCH_INNER_D) * 0.5;
        let cx = slot.x + inset;
        let cy = slot.y + inset;
        fill(g, cx, cy, SWATCH_INNER_D, SWATCH_INNER_D, SWATCH_INNER_D * 0.5, *c)?;
        stroke(
            g,
            cx,
            cy,
            SWATCH_INNER_D,
            SWATCH_INNER_D,
            SWATCH_INNER_D * 0.5,
            if i == 8 { theme::LINE } else { theme::PANEL },
            1.0,
        )?;
        hits.push(Hit { id: ID_SW0 + i as u32, rect: slot, clip: None, z: 90 });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_geometry_follows_row_slot_model_on_992_and_wide() {
        for width in [992.0_f32, 1280.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let g = geometry(&l);
            assert_eq!(g.header.title.y, 30.0);
            assert_eq!(g.header.subtitle.y, 70.0);
            assert_eq!(g.glass_panel.y, 98.0);
            assert_eq!(g.glass_panel.x, l.x);
            assert_eq!(g.glass_panel.w, l.cw);

            // 面板 1：标题带 32px 恢复默认 → 32 槽；四条单行项统一 32 槽；线居中 8/7。
            assert_eq!(g.glass_reset.y - g.glass_panel.y, 12.0);
            assert_eq!(g.glass_title.y + 12.0, g.glass_reset.y + 16.0);
            assert_eq!(g.glass_title.x - g.glass_panel.x, 16.0);
            assert_eq!(g.glass_title_rule.prev_bottom, g.glass_reset.bottom());
            assert_eq!(g.glass_title_rule.gap_above, 8.0);
            assert_eq!(g.glass_title_rule.gap_below, 7.0);
            assert_eq!(g.liquid_row.slot.y, g.glass_title_rule.next_top);
            assert_eq!(g.liquid_row.slot.h, 32.0);
            assert_eq!(g.liquid_row.label.h, 20.0);
            assert_eq!(g.liquid_row.label.y, g.liquid_row.slot.y + 6.0);
            let liquid_sep = g.liquid_row.separator.expect("开关行下方必须有居中分隔线");
            assert_eq!(liquid_sep.prev_bottom, g.liquid_row.slot.bottom());
            assert_eq!(liquid_sep.rule.y, g.liquid_row.slot.bottom() + 8.0);
            assert_eq!(liquid_sep.next_top, g.liquid_row.slot.bottom() + 16.0);
            for seg in g.liquid_segments {
                assert_eq!(seg.h, 32.0);
                assert_eq!(seg.y + seg.h * 0.5, g.liquid_row.center_y);
            }
            assert_eq!(g.liquid_segments[0].x, g.liquid_segments[1].x - SEG_W);
            assert_eq!(g.liquid_segments[1].right(), g.glass_panel.right() - 16.0);
            assert_eq!(g.glass_rows[0].slot.y, liquid_sep.next_top);
            assert_eq!(g.glass_rows[0].slot.h, 32.0);
            assert_eq!(g.glass_rows[1].slot.y - g.glass_rows[0].slot.y, 48.0);
            assert!(g.glass_rows[0].separator.is_none() && g.glass_rows[1].separator.is_none());
            assert_ctrl_row(g.glass_rows[0], "白纱厚度");
            assert_ctrl_row(g.glass_rows[1], "毛玻璃模糊强度");
            assert_eq!(g.glass_panel.bottom() - g.glass_rows[1].slot.bottom(), 12.0);
            for i in 0..2 {
                // 右侧控件/数值的中心 = 整条行槽中心。
                assert_eq!(g.glass_tracks[i].y + g.glass_tracks[i].h * 0.5, g.glass_rows[i].center_y);
                assert_eq!(g.glass_values[i].y + g.glass_values[i].h * 0.5, g.glass_rows[i].center_y);
                assert_eq!(g.glass_hits[i].y, g.glass_rows[i].slot.y);
                assert_eq!(g.glass_hits[i].h, g.glass_rows[i].slot.h);
                // 左文字与右控件外沿至少 GAP_L 纯净距（按 hover 最大滑块半径计）。
                assert!(g.glass_rows[i].label.right() + 16.0 <= g.glass_tracks[i].x - THUMB_MAX_R + 0.001);
                // 尾部数值右缘贴同一右内边线（面板右-16）。
                assert!((g.glass_values[i].right() - (g.glass_panel.right() - 16.0)).abs() < 0.001);
            }
            assert_eq!(g.glass_values[0].y, g.glass_rows[0].center_y - 9.0);
            // 32px 标准按钮，文字居中，左右内边距 >=12。
            assert_eq!(g.glass_reset.h, 32.0);
            assert!(g.glass_reset.w - 4.0 * 14.0 >= 24.0);
            assert_eq!(g.glass_reset.right(), g.glass_panel.right() - 16.0);

            // 面板间隔 16；面板 2 标题 24 槽 + 两条 32 槽单行项，线从行槽 8/7。
            assert_eq!(g.tone_panel.y - g.glass_panel.bottom(), 16.0);
            assert_eq!(g.tone_title.y - g.tone_panel.y, 12.0);
            assert_eq!(g.tone_title_rule.rule.y - g.tone_title.bottom(), 8.0);
            assert_eq!(g.tone_title_rule.next_top, g.tone_rows[0].slot.y);
            for i in 0..2 {
                assert_eq!(g.tone_rows[i].slot.h, 32.0);
                assert_eq!(g.tone_rows[i].label.h, 20.0);
                assert_eq!(g.tone_rows[i].label.y, g.tone_rows[i].slot.y + 6.0);
                for seg in g.tone_segments[i] {
                    assert_eq!(seg.h, 32.0);
                    assert_eq!(seg.y + seg.h * 0.5, g.tone_rows[i].center_y);
                    assert_eq!(seg.y, g.tone_rows[i].slot.y);
                }
                assert_eq!(g.tone_segments[i][1].right(), g.tone_panel.right() - 16.0);
            }
            let sep = g.tone_rows[0].separator.expect("两行之间必须有居中分隔线");
            assert_eq!(sep.prev_bottom, g.tone_rows[0].slot.bottom());
            assert_eq!(sep.rule.y - g.tone_rows[0].slot.bottom(), 8.0);
            assert_eq!(g.tone_rows[1].slot.y - (sep.rule.y + 1.0), 7.0);
            assert_eq!(g.tone_rows[1].slot.y - g.tone_rows[0].slot.y, 48.0);
            assert_eq!(g.tone_panel.bottom() - g.tone_rows[1].slot.bottom(), 12.0);

            // 面板 3：标题 32 槽（带恢复默认）→ GAP_S 8 → 色点 32；底部 12。
            assert_eq!(g.accent_panel.y - g.tone_panel.bottom(), 16.0);
            assert_eq!(g.accent_reset.y - g.accent_panel.y, 12.0);
            assert_eq!(g.accent_title.y + 12.0, g.accent_reset.y + 16.0);
            assert_eq!(g.swatches[0].y - g.accent_reset.bottom(), 8.0);
            assert_eq!(g.swatches[0].w, 32.0);
            assert_eq!(g.swatches[0].h, 32.0);
            for i in 0..8 {
                assert_eq!(g.swatches[i + 1].x - g.swatches[i].right(), 8.0);
            }
            assert_eq!(g.accent_panel.bottom() - g.swatches[0].bottom(), 12.0);
            assert_eq!(g.accent_reset.h, 32.0);
            assert_eq!(g.accent_reset.right(), g.accent_panel.right() - 16.0);
        }
        // 992 的固定值对账。
        let g = geometry(&Layout::new(992.0, 672.0));
        assert_eq!(g.glass_panel, Rect::new(80.0, 98.0, 896.0, 200.0));
        assert_eq!(g.tone_panel, Rect::new(80.0, 314.0, 896.0, 144.0));
        assert_eq!(g.accent_panel, Rect::new(80.0, 474.0, 896.0, 96.0));
        assert_eq!(g.swatches[8].right(), 448.0);
        assert_eq!(g.glass_rows[0].slot, Rect::new(96.0, 206.0, 864.0, 32.0));
        assert_eq!(g.glass_rows[1].slot, Rect::new(96.0, 254.0, 864.0, 32.0));
        assert!(
            g.accent_panel.bottom() <= Layout::new(992.0, 672.0).h,
            "外观页全部面板仍须放进最小主窗，不依赖滚动"
        );
    }

    /// 单行行项（由页内 helper 构造）：槽高 32、标签居中、无说明。
    fn assert_ctrl_row(row: SingleRow, label: &str) {
        assert_eq!(row.slot.h, 32.0, "{label} 行槽高必须 32");
        assert_eq!(row.label.y, row.slot.y + 6.0, "{label} 标签顶 = 槽顶 + 6");
        assert_eq!(row.center_y, row.slot.y + 16.0, "{label} 中心 = 槽顶 + 16");
        assert_eq!(row.label.h, theme::LH_LABEL, "{label} 标签行高 20");
    }

    #[test]
    fn color_swatches_stay_inside_panel_and_hit_boxes_own_index() {
        let l = Layout::new(992.0, 672.0);
        let g = geometry(&l);
        let mut hits = HitTable::default();
        for (i, slot) in g.swatches.iter().enumerate() {
            assert!(slot.x >= g.accent_panel.x + 16.0);
            assert!(slot.right() <= g.accent_panel.right() - 16.0);
            hits.push(Hit { id: ID_SW0 + i as u32, rect: *slot, clip: None, z: 90 });
        }
        for i in 0..9u32 {
            let r = g.swatches[i as usize];
            assert_eq!(hits.hit_at(r.x + r.w * 0.5, r.y + r.h * 0.5), Some(ID_SW0 + i));
        }
    }
}
