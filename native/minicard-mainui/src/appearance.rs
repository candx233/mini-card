//! 外观页：玻璃/卡片深浅/强调色。全部几何来自 canonical v4 的行模型：
//! - 玻璃面板的两条滑杆行是「左标签+说明堆栈（44px） + 右侧滑轨/数值（居中 T+22）」；
//! - 卡片深浅两行是单行项（含线节奏 36）；强调色是 32px 色点控件行 + 说明；
//! - 面板上下 12、左右 16，相邻面板 16，标题/控件/数值全部 token 推导。

use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;

use crate::layout::{Layout, PageHeader};
use crate::rows::{self, Separator, TextStack};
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
/// 体感刻度说明：0 档不是清透而是淡霜，往右连续加厚直到厚白纱。
pub const GLASS_THICKNESS_HINT: &str = "最低档带一点淡霜，数值越大越白";
/// 体感刻度说明：低端细、50 仍保留大轮廓、100 完全糊掉。
pub const GLASS_BLUR_HINT: &str = "0 几乎不糊，50 明显有雾但保留轮廓，100 完全糊掉";

pub fn swatch(i: u32) -> [u8; 3] {
    let c = SWATCHES[(i as usize).min(SWATCHES.len() - 1)];
    [c.0, c.1, c.2]
}

/// 单行设置项：文字行盒与右侧控件共用中心线；带线的下一行顶 = 本行底 + 16。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SingleRow {
    pub label: Rect,
    pub center_y: f32,
    pub separator: Option<Separator>,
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
    /// 两条滑杆行的文字堆栈：label / hint / center_y / bottom。
    pub glass_rows: [TextStack; 2],
    /// 滑杆轨道：位于堆栈中心线 T+22，宽 300。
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
    pub accent_hint: Rect,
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

/// canonical v4 推导：页头正文 y=98 → 面板1 → 16 → 面板2 → 16 → 面板3。
pub fn geometry(l: &Layout) -> AppearanceGeometry {
    let header = l.header();
    let px = l.panel_x();
    let pw = l.panel_w();
    let inner_x = l.inner_x();
    let inner_right = l.inner_right();
    let inner_w = l.inner_w();
    let top = header.body_top;

    // ── 面板 1：玻璃 ───────────────────────────────────────────────────────
    let glass_title = rows::line(TextRole::SectionTitle, inner_x, top + rows::PANEL_PAD_Y, 200.0);
    let title_center = glass_title.y + theme::LH_SECTION * 0.5;
    let glass_reset = rows::button32(inner_right - RESET_W, title_center, RESET_W);
    let glass_title_rule = rows::separator(inner_x, glass_title.bottom(), inner_w);
    let track_x = inner_right - SLIDER_TRACK_W - theme::GAP_L - SLIDER_VALUE_W;
    // 右栏最左伸到轨道心之外 hover 半径 8.5；文本可用宽度为它再留 GAP_L 纯净距。
    let text_w = (track_x - THUMB_MAX_R - theme::GAP_L - inner_x).max(120.0);
    // 首行单行项：液态玻璃 [经典 | 液态]，右侧分段控件与行盒中心对齐。
    let liquid_label = rows::line(TextRole::Label, inner_x, glass_title_rule.next_top, inner_w);
    let liquid_center = liquid_label.y + theme::LH_LABEL * 0.5;
    let liquid_separator = rows::separator(inner_x, liquid_label.bottom(), inner_w);
    let liquid_row = SingleRow {
        label: liquid_label,
        center_y: liquid_center,
        separator: Some(liquid_separator),
    };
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
    let sliders_top = liquid_separator.next_top;
    let glass_rows = [
        rows::stack(inner_x, sliders_top, text_w),
        rows::stack(inner_x, sliders_top + rows::TWO_LINE_PITCH, text_w),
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
            glass_rows[i].center_y - theme::GAP_L,
            glass_tracks[i].w + THUMB_MAX_R * 2.0,
            theme::GAP_L * 2.0,
        )
    });
    let glass_bottom = rows::panel_bottom(glass_rows[1].bottom);
    let glass_panel = Rect::new(px, top, pw, glass_bottom - top);

    // ── 面板 2：卡片深浅（两条单行项，各带右侧两段控件）────────────────────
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
        let top_i = tone_first + i as f32 * rows::ONE_LINE_PITCH;
        let label = rows::line(TextRole::Label, inner_x, top_i, inner_w);
        let center_y = top_i + theme::LH_LABEL * 0.5;
        let separator = if i == 0 {
            Some(rows::separator(inner_x, label.bottom(), inner_w))
        } else {
            None
        };
        SingleRow { label, center_y, separator }
    });
    let seg_total = SEG_W * 2.0;
    let seg_x = inner_right - seg_total;
    let tone_segments = std::array::from_fn(|i| {
        let y = tone_rows[i].center_y - STANDARD_BUTTON_H * 0.5;
        [Rect::new(seg_x, y, SEG_W, STANDARD_BUTTON_H), Rect::new(seg_x + SEG_W, y, SEG_W, STANDARD_BUTTON_H)]
    });
    let tone_bottom = rows::panel_bottom(tone_rows[1].label.bottom());
    let tone_panel = Rect::new(px, tone_top, pw, tone_bottom - tone_top);

    // ── 面板 3：强调色（标题无分隔 → 8px；色点 32px 控件行 → 8px → 说明）────
    let accent_top = tone_panel.bottom() + theme::GAP_L;
    let accent_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        accent_top + rows::PANEL_PAD_Y,
        200.0,
    );
    let accent_center = accent_title.y + theme::LH_SECTION * 0.5;
    let accent_reset = rows::button32(inner_right - RESET_W, accent_center, RESET_W);
    let swatch_y = accent_title.bottom() + theme::GAP_S;
    let swatches = std::array::from_fn(|i| {
        Rect::new(
            inner_x + i as f32 * SWATCH_STEP,
            swatch_y,
            SWATCH_D,
            SWATCH_D,
        )
    });
    let accent_hint = rows::line(
        TextRole::Hint,
        inner_x,
        swatches[8].bottom() + theme::GAP_S,
        500.0,
    );
    let accent_bottom = rows::panel_bottom(accent_hint.bottom());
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
        accent_hint,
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
        ("白纱厚度", GLASS_THICKNESS_HINT, st.glass_thickness.to_string(), (st.glass_thickness as f32 / 100.0).clamp(0.0, 1.0), ID_THICKNESS),
        ("毛玻璃模糊强度", GLASS_BLUR_HINT, st.glass_blur.to_string(), (st.glass_blur as f32 / 100.0).clamp(0.0, 1.0), ID_BLUR),
    ];
    for (i, (label, hint, value, frac, id)) in glass_copy.iter().enumerate() {
        let row = geo.glass_rows[i];
        text(g, te, label, TextRole::Label, row.label.x, row.label.y, row.label.w, theme::FG)?;
        text(g, te, hint, TextRole::Hint, row.hint.x, row.hint.y, row.hint.w, theme::MUTED2)?;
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
    let h = geo.accent_hint;
    text(g, te, "影响开关、选中态、进度条与桌面卡片", TextRole::Hint, h.x, h.y, h.w, theme::MUTED2)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_two_line_row(row: TextStack, label: &str) {
        assert_eq!(row.hint.y - row.label.y, 24.0, "{label} 说明顶必须=标签顶+24");
        assert_eq!(row.center_y - row.label.y, 22.0, "{label} 堆栈中心必须=标签顶+22");
        assert_eq!(row.bottom - row.label.y, 44.0, "{label} 堆栈高必须44");
    }

    #[test]
    fn appearance_geometry_follows_canonical_v4_on_992_and_wide() {
        for width in [992.0_f32, 1280.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let g = geometry(&l);
            assert_eq!(g.header.title.y, 30.0);
            assert_eq!(g.header.subtitle.y, 70.0);
            assert_eq!(g.glass_panel.y, 98.0);
            assert_eq!(g.glass_panel.x, l.x);
            assert_eq!(g.glass_panel.w, l.cw);

            // 面板 1：上下 12、左右 16；标题→线→单行开关→线→两条两行滑杆项（节奏 60）。
            assert_eq!(g.glass_title.y - g.glass_panel.y, 12.0);
            assert_eq!(g.glass_title.x - g.glass_panel.x, 16.0);
            assert_eq!(g.glass_title_rule.prev_bottom, g.glass_title.bottom());
            assert_eq!(g.glass_title_rule.gap_above, 8.0);
            assert_eq!(g.glass_title_rule.gap_below, 7.0);
            assert_eq!(g.liquid_row.label.y, g.glass_title_rule.next_top);
            assert_eq!(g.liquid_row.label.h, 20.0);
            let liquid_sep = g.liquid_row.separator.expect("开关行下方必须有居中分隔线");
            assert_eq!(liquid_sep.prev_bottom, g.liquid_row.label.bottom());
            assert_eq!(liquid_sep.rule.y, g.liquid_row.label.bottom() + 8.0);
            assert_eq!(liquid_sep.next_top, g.liquid_row.label.bottom() + 16.0);
            for seg in g.liquid_segments {
                assert_eq!(seg.h, 32.0);
                assert_eq!(seg.y + seg.h * 0.5, g.liquid_row.center_y);
            }
            assert_eq!(g.liquid_segments[0].x, g.liquid_segments[1].x - SEG_W);
            assert_eq!(g.liquid_segments[1].right(), g.glass_panel.right() - 16.0);
            assert_eq!(g.glass_rows[0].label.y, liquid_sep.next_top);
            assert_eq!(g.glass_rows[0].label.y - g.glass_title_rule.next_top, 36.0);
            assert_two_line_row(g.glass_rows[0], "白纱厚度");
            assert_two_line_row(g.glass_rows[1], "毛玻璃模糊强度");
            assert_eq!(g.glass_rows[1].label.y - g.glass_rows[0].label.y, 60.0);
            assert_eq!(g.glass_panel.bottom() - g.glass_rows[1].bottom, 12.0);
            for i in 0..2 {
                // 右侧控件/数值的中心 = 整条 44px 堆栈中心，不单独对标签中心。
                assert_eq!(g.glass_tracks[i].y + g.glass_tracks[i].h * 0.5, g.glass_rows[i].center_y);
                assert_eq!(g.glass_values[i].y + g.glass_values[i].h * 0.5, g.glass_rows[i].center_y);
                assert!(g.glass_hits[i].y < g.glass_rows[i].center_y && g.glass_hits[i].bottom() > g.glass_rows[i].center_y);
                // 左文字与右控件外沿至少 GAP_L 纯净距（按 hover 最大滑块半径计）。
                assert!(g.glass_rows[i].hint.right() + 16.0 <= g.glass_tracks[i].x - THUMB_MAX_R + 0.001);
                // 尾部数值右缘贴同一右内边线（面板右-16）。
                assert!((g.glass_values[i].right() - (g.glass_panel.right() - 16.0)).abs() < 0.001);
            }
            assert_eq!(g.glass_values[0].y, g.glass_rows[0].label.y + 13.0);
            // 32px 标准按钮，文字居中，左右内边距 >=12。
            assert_eq!(g.glass_reset.h, 32.0);
            assert_eq!(g.glass_reset.y + 16.0, g.glass_title.y + 12.0);
            assert!(g.glass_reset.w - 4.0 * 14.0 >= 24.0);
            assert_eq!(g.glass_reset.right(), g.glass_panel.right() - 16.0);

            // 面板间隔 16；面板 2 两行单行项节奏 36，右侧分段高 32、中心对齐行盒中心。
            assert_eq!(g.tone_panel.y - g.glass_panel.bottom(), 16.0);
            assert_eq!(g.tone_title.y - g.tone_panel.y, 12.0);
            assert_eq!(g.tone_title_rule.rule.y - g.tone_title.bottom(), 8.0);
            assert_eq!(g.tone_title_rule.next_top, g.tone_rows[0].label.y);
            for i in 0..2 {
                assert_eq!(g.tone_rows[i].label.h, 20.0);
                for seg in g.tone_segments[i] {
                    assert_eq!(seg.h, 32.0);
                    assert_eq!(seg.y + seg.h * 0.5, g.tone_rows[i].center_y);
                }
                assert_eq!(g.tone_segments[i][1].right(), g.tone_panel.right() - 16.0);
            }
            let sep = g.tone_rows[0].separator.expect("两行之间必须有居中分隔线");
            assert_eq!(sep.rule.y - g.tone_rows[0].label.bottom(), 8.0);
            assert_eq!(g.tone_rows[1].label.y - (sep.rule.y + 1.0), 7.0);
            assert_eq!(g.tone_rows[1].label.y - g.tone_rows[0].label.y, 36.0);
            assert_eq!(g.tone_panel.bottom() - g.tone_rows[1].label.bottom(), 12.0);

            // 面板 3：标题后无线 → GAP_S=8；色点 32、间隔 8；说明在控件后 8；底部 12。
            assert_eq!(g.accent_panel.y - g.tone_panel.bottom(), 16.0);
            assert_eq!(g.accent_title.y - g.accent_panel.y, 12.0);
            assert_eq!(g.swatches[0].y - g.accent_title.bottom(), 8.0);
            assert_eq!(g.swatches[0].w, 32.0);
            assert_eq!(g.swatches[0].h, 32.0);
            for i in 0..8 {
                assert_eq!(g.swatches[i + 1].x - g.swatches[i].right(), 8.0);
            }
            assert_eq!(g.accent_hint.y - g.swatches[0].bottom(), 8.0);
            assert_eq!(g.accent_panel.bottom() - g.accent_hint.bottom(), 12.0);
            assert_eq!(g.accent_reset.h, 32.0);
            assert_eq!(g.accent_reset.y + 16.0, g.accent_title.y + 12.0);
            assert_eq!(g.accent_reset.right(), g.accent_panel.right() - 16.0);
        }
        // 992 的固定值对账。
        let g = geometry(&Layout::new(992.0, 672.0));
        assert_eq!(g.glass_panel, Rect::new(80.0, 98.0, 896.0, 204.0));
        assert_eq!(g.tone_panel, Rect::new(80.0, 318.0, 896.0, 120.0));
        assert_eq!(g.accent_panel, Rect::new(80.0, 454.0, 896.0, 116.0));
        assert_eq!(g.swatches[8].right(), 448.0);
        assert!(
            g.accent_panel.bottom() <= Layout::new(992.0, 672.0).h,
            "外观页全部面板仍须放进最小主窗，不依赖滚动"
        );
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

    /// 新提示文案必须完整放入最小主窗（992 DIP）的左侧文字列，不靠缩字号或压缩间距。
    #[test]
    fn calibrated_glass_hints_fit_min_width_text_column() {
        let Ok(te) = TextEngine::from_system("Microsoft YaHei") else {
            return;
        };
        let g = geometry(&Layout::new(992.0, 672.0));
        for (i, hint) in [GLASS_THICKNESS_HINT, GLASS_BLUR_HINT].into_iter().enumerate() {
            let (tw, th) = te.measure(&TextRole::Hint.spec(hint), 0.0);
            let col = g.glass_rows[i].hint;
            assert!(
                tw <= col.w - theme::GAP_L,
                "玻璃说明「{hint}」实测宽 {tw:.2}px，左侧列仅 {:.2}px（须留 ≥16px 到右侧控件）",
                col.w
            );
            assert!(th <= theme::LH_HINT + 0.5, "说明必须保持单行 Hint 行盒：{th:.2}px");
        }
    }
}
