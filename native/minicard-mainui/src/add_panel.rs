//! 桌面页「添加卡片」模态面板（0.1.7 B2，取代已删的卡片库页）。
//!
//! 入口仍是桌面页右上角的「添加卡片」按钮，但不再切页：当前页上弹一层模态，
//! 九行固定顺序（[`MANAGED_CARD_KINDS`]，无搜索、无 tile 预览），每行是
//! 通用卡片图标（`Icon::App`，不按卡种新增九套线稿）+ 名称 + `kind_desc` 一句
//! 描述 + 「添加/移除」状态按钮。
//!
//! 模态口径：整窗压一层半透明遮罩并铺满窗的命中（z 最高），面板本体再铺一层
//! 吸收命中——面板空白处、rail、标题栏三键都点不透底页；点遮罩或右上角 ✕
//! 关闭，Esc 由外壳处理（见 `native_main`）。行按钮的真实状态读 `PreviewData`
//! 的启用集合；待确认意图（`MainState::card_pending`）只把按钮置忙并保持目标态，
//! 不在这里猜盘上真值（真值永远归 `cards.toml`，确认后外壳重建预览）。

use minicard_core::config::{managed_index, MANAGED_CARD_KINDS};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::data::{kind_desc, PreviewData};
use crate::desk::{d, fill, mix, r, stroke, text, text_aligned};
use crate::icons::{self, Icon};
use crate::state::MainState;
use crate::theme;

pub const ID_PANEL_BACKDROP: u32 = 600;
pub const ID_PANEL_BODY: u32 = 601;
pub const ID_ADD0: u32 = 610;

pub const PANEL_W: f32 = 560.0;
pub const ROW_H: f32 = 52.0;
const FIELD_X: f32 = 20.0;
const ROWS_TOP: f32 = 84.0;
const BOTTOM_PAD: f32 = 16.0;
const BTN_W: f32 = 68.0;
const BTN_H: f32 = 30.0;

/// 面板高度：顶距 20 + 标题 24 + 副标题 20 + 行区起点 84 → 九行 → 底距 16。
pub fn panel_height() -> f32 {
    ROWS_TOP + MANAGED_CARD_KINDS.len() as f32 * ROW_H + BOTTOM_PAD
}

/// 面板在客户区居中：`(x, y, w, h)`（992×670 时为 216,51,560,568）。
pub fn panel_rect(win_w: f32, win_h: f32) -> (f32, f32, f32, f32) {
    let pw = PANEL_W.min(win_w);
    let ph = panel_height().min(win_h);
    let x = ((win_w - pw) * 0.5).max(0.0);
    let y = ((win_h - ph) * 0.5).max(0.0);
    (x, y, pw, ph)
}

fn row_top(panel_y: f32, idx: usize) -> f32 {
    panel_y + ROWS_TOP + idx as f32 * ROW_H
}

/// 第 `idx` 行的按钮矩形（与绘制共用同一份几何，测试也走它）。
pub fn btn_rect(panel_x: f32, panel_w: f32, panel_y: f32, idx: usize) -> (f32, f32, f32, f32) {
    let bx = panel_x + panel_w - FIELD_X - BTN_W;
    let by = row_top(panel_y, idx) + (ROW_H - BTN_H) * 0.5;
    (bx, by, BTN_W, BTN_H)
}

/// 某行按钮的命中 id；不在白名单返回 `None`（面板里不会发生，只供外壳复用）。
pub fn btn_id(idx: usize) -> Option<u32> {
    if idx < MANAGED_CARD_KINDS.len() {
        Some(ID_ADD0 + idx as u32)
    } else {
        None
    }
}

/// 供外壳按命中 id 反查卡种。
pub fn kind_at(idx: usize) -> Option<minicard_core::config::CardKind> {
    MANAGED_CARD_KINDS.get(idx).copied()
}

/// 供外壳按卡种取行号（延迟确认/置忙都按这个下标对齐 `card_pending`）。
pub fn row_index(kind: &minicard_core::config::CardKind) -> Option<usize> {
    managed_index(kind)
}

type Rgb = (u8, u8, u8);

/// 画一帧模态面板（调用方已 `g.begin()`，且本页内容已画完；画在最上面）。
pub fn paint_panel(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let ink = theme::accent_ink(accent);
    let soft = theme::accent_soft(accent);

    // 遮罩 + 全窗拦截命中：z 压过 rail / 标题栏 / 底页全部控件，点空白即关闭。
    theme::fill_a(g, d(0.0, 0.0, g.w, g.h), 0.0, (20, 28, 38), 0.35)?;
    hits.push(Hit {
        id: ID_PANEL_BACKDROP,
        rect: r(0.0, 0.0, g.w, g.h),
        clip: None,
        z: 300,
    });

    let (px, py, pw, ph) = panel_rect(g.w, g.h);
    theme::shadow(g, d(px, py, pw, ph), 14.0, 3.0, 6.0, 0.18)?;
    fill(g, px, py, pw, ph, 14.0, theme::PANEL)?;
    stroke(g, px, py, pw, ph, 14.0, theme::LINE, 1.0)?;
    // 面板本体吸收命中：点行间空白不穿透、也不误关（只有遮罩/✕ 关）。
    hits.push(Hit {
        id: ID_PANEL_BODY,
        rect: r(px, py, pw, ph),
        clip: None,
        z: 310,
    });

    // 标题 + 副标题 + 右上角关闭叉（命中与遮罩同级处理：点了就是关面板）
    text(
        g,
        te,
        "添加卡片",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        px + FIELD_X,
        py + 20.0,
        200.0,
        theme::LH_SECTION,
        theme::FG,
    )?;
    text(
        g,
        te,
        "点「添加」放到桌面，点「移除」从桌面隐藏（位置和设置都保留）",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        px + FIELD_X,
        py + 50.0,
        pw - FIELD_X * 2.0 - 44.0,
        theme::LH_HINT,
        theme::MUTED,
    )?;
    let close_x = px + pw - FIELD_X - 24.0;
    let close_y = py + 16.0;
    icons::draw(
        g,
        Icon::Close,
        close_x + 5.0,
        close_y + 5.0,
        14.0,
        theme::MUTED2,
        1.5,
    )?;
    hits.push(Hit {
        id: ID_PANEL_BACKDROP,
        rect: r(close_x, close_y, 24.0, 24.0),
        clip: None,
        z: 320,
    });

    // 九行：图标框 + 名称/描述 + 状态按钮
    for (idx, kind) in MANAGED_CARD_KINDS.iter().enumerate() {
        let ry = row_top(py, idx);
        let enabled = data.any_enabled(kind);
        let pending = st.pending_at(idx);
        let btn = ID_ADD0 + idx as u32;

        // 通用卡片图标框：已添加的用强调色软底，未添加的用浅灰底（V1 不按卡种分图标）
        let (box_bg, box_border, icon_color): (Rgb, Rgb, Rgb) = if pending.is_some() {
            (
                mix(theme::PANEL_SOFT, accent, 0.06),
                theme::accent_line(accent),
                ink,
            )
        } else if enabled {
            (soft, theme::LINE, ink)
        } else {
            (theme::PANEL_SOFT, theme::LINE_SOFT, theme::MUTED2)
        };
        fill(g, px + FIELD_X, ry + 12.0, 28.0, 28.0, 8.0, box_bg)?;
        stroke(g, px + FIELD_X, ry + 12.0, 28.0, 28.0, 8.0, box_border, 1.0)?;
        icons::draw(
            g,
            Icon::App,
            px + FIELD_X + 5.0,
            ry + 12.0 + 5.0,
            18.0,
            icon_color,
            1.5,
        )?;

        let text_x = px + FIELD_X + 44.0;
        let text_w = pw - FIELD_X * 2.0 - 44.0 - BTN_W - 16.0;
        text(
            g,
            te,
            kind.display_name(),
            theme::FS_LABEL,
            theme::LH_LABEL,
            400,
            text_x,
            ry + 6.0,
            text_w,
            theme::LH_LABEL,
            theme::FG,
        )?;
        text(
            g,
            te,
            kind_desc(kind),
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            text_x,
            ry + 26.0,
            text_w,
            theme::LH_HINT,
            theme::MUTED,
        )?;

        // 状态按钮：pending 时保持目标态置忙（不响应重复点，外壳侧也拦）
        let (bx, by, bw, bh) = btn_rect(px, pw, py, idx);
        let (label, bg, border, fg): (&str, Rgb, Option<Rgb>, Rgb) = if pending.is_some() {
            (
                "处理中",
                mix(theme::PANEL_SOFT, theme::FG, 0.05),
                Some(theme::LINE),
                theme::MUTED2,
            )
        } else if enabled {
            let hv = crate::anim::hover(btn, st.hover == Some(btn));
            let pr = if st.pressed == Some(btn) { 0.18 } else { 0.0 };
            ("移除", mix(soft, accent, 0.10 * hv + pr), None, ink)
        } else {
            let hv = crate::anim::hover(btn, st.hover == Some(btn));
            let pr = if st.pressed == Some(btn) { 0.18 } else { 0.0 };
            (
                "添加",
                mix(theme::PANEL, accent, 0.06 * hv + pr),
                Some(theme::accent_line(accent)),
                ink,
            )
        };
        fill(g, bx, by, bw, bh, 8.0, bg)?;
        if let Some(b) = border {
            stroke(g, bx, by, bw, bh, 8.0, b, 1.0)?;
        }
        text_aligned(
            g,
            te,
            label,
            theme::FS_BUTTON,
            theme::LH_BUTTON,
            400,
            2,
            bx,
            by + (bh - theme::LH_BUTTON) * 0.5,
            bw,
            theme::LH_BUTTON,
            fg,
        )?;
        if pending.is_none() {
            hits.push(Hit {
                id: btn,
                rect: r(bx, by, bw, bh),
                clip: None,
                z: 320,
            });
        } else {
            // 置忙的行不发按钮命中：点它只会被面板本体吸收，不会重复投意图
            hits.push(Hit {
                id: ID_PANEL_BODY,
                rect: r(bx, by, bw, bh),
                clip: None,
                z: 320,
            });
        }

        if idx + 1 < MANAGED_CARD_KINDS.len() {
            fill(
                g,
                px + FIELD_X,
                ry + ROW_H,
                pw - FIELD_X * 2.0,
                1.0,
                0.0,
                theme::LINE_SOFT,
            )?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::CardKind;

    /// 992×670 默认窗：面板 560×568 居中（x=216,y=51），九行全在面板内、不越底。
    #[test]
    fn panel_centers_at_default_size_and_rows_stay_inside() {
        let (px, py, pw, ph) = panel_rect(992.0, 670.0);
        assert!((pw - 560.0).abs() < 1e-4);
        assert!((ph - panel_height()).abs() < 1e-4);
        assert!((px - (992.0 - pw) * 0.5).abs() < 1e-4, "横向居中：{px}");
        assert!((py - (670.0 - ph) * 0.5).abs() < 1e-4, "纵向居中：{py}");
        for i in 0..MANAGED_CARD_KINDS.len() {
            let (bx, by, bw, bh) = btn_rect(px, pw, py, i);
            assert!(bx >= px && bx + bw <= px + pw, "第 {i} 行按钮横向越出面板");
            assert!(
                by >= py && by + bh <= py + ph - BOTTOM_PAD + 1e-4,
                "第 {i} 行按钮纵向越出面板底：by={by} bh={bh} 面板底={}",
                py + ph
            );
            if i > 0 {
                let (_, prev_by, _, _) = btn_rect(px, pw, py, i - 1);
                assert!((by - prev_by - ROW_H).abs() < 1e-4, "行距必须恒定 ROW_H");
            }
        }
    }

    /// 窗口拉宽/拉高时面板仍居中且尺寸不变（宽屏不拉宽面板）。
    #[test]
    fn panel_keeps_size_on_wide_window() {
        let (px, _, pw, ph) = panel_rect(1920.0, 1080.0);
        assert_eq!(pw, PANEL_W);
        assert_eq!(ph, panel_height());
        assert!((px - (1920.0 - pw) * 0.5).abs() < 1e-4);
    }

    /// 命中 id：九行按钮连号、与遮罩/本体不撞；`kind_at`/`row_index` 互逆。
    #[test]
    fn row_ids_are_contiguous_and_roundtrip() {
        assert_ne!(ID_ADD0, ID_PANEL_BACKDROP);
        assert_ne!(ID_ADD0, ID_PANEL_BODY);
        for (i, kind) in MANAGED_CARD_KINDS.iter().enumerate() {
            assert_eq!(btn_id(i), Some(ID_ADD0 + i as u32));
            assert_eq!(kind_at(i), Some(*kind));
            assert_eq!(row_index(kind), Some(i));
        }
        assert_eq!(btn_id(MANAGED_CARD_KINDS.len()), None);
        assert_eq!(row_index(&CardKind::Notify), None, "Notify 不进添加面板");
        assert_eq!(kind_at(99), None);
    }
}
