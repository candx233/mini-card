//! 主窗行模型的唯一几何运算：行盒、两行文字堆栈、居中控件、分隔带与面板安全留白。
//!
//! 所有数值都从 `theme` 的角色行高与五档间距推导；页面只消费这里算出的矩形，
//! 绘制、命中、滚动上限和测试共用同一结果。定位只用行盒，不做墨迹/基线微调。

use minicard_ui::Rect;

use crate::theme::{self, TextRole};

/// 两行项堆栈：Label 20 + GAP_XS 4 + Hint 20。
pub const TWO_LINE_H: f32 = theme::LH_LABEL + theme::GAP_XS + theme::LH_HINT;
/// 带一条居中分割线的两行项节奏：44 + 16。
pub const TWO_LINE_PITCH: f32 = TWO_LINE_H + theme::GAP_L;
/// 带一条居中分割线的单行文字项节奏：20 + 16。
pub const ONE_LINE_PITCH: f32 = theme::LH_LABEL + theme::GAP_L;
/// 面板上下内边距 / 左右内边距（与 canonical §3.5 对应）。
pub const PANEL_PAD_Y: f32 = theme::GAP_M;
pub const PANEL_PAD_X: f32 = theme::GAP_L;

/// 两行项：主标签与自己的说明组成一个文本堆栈。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStack {
    pub label: Rect,
    pub hint: Rect,
    /// 整个 44px 堆栈的几何中心线；同行右侧控件以它为垂直中心。
    pub center_y: f32,
    pub bottom: f32,
}

/// `top` 是主标签行盒顶边；返回的说明顶边恒为 `top + 24`，中心恒为 `top + 22`。
pub fn stack(x: f32, top: f32, w: f32) -> TextStack {
    let hint_top = top + theme::LH_LABEL + theme::GAP_XS;
    TextStack {
        label: Rect::new(x, top, w, theme::LH_LABEL),
        hint: Rect::new(x, hint_top, w, theme::LH_HINT),
        center_y: top + TWO_LINE_H * 0.5,
        bottom: top + TWO_LINE_H,
    }
}

/// 单行文字行盒：顶边即 `top`，高度取角色行高。
pub fn line(role: TextRole, x: f32, top: f32, w: f32) -> Rect {
    Rect::new(x, top, w, role.line_h())
}

/// 与某条中心线几何居中的文字/控件盒。主窗角色的行高都是偶数，中心取整数时 top 仍为整数。
pub fn centered(center_y: f32, w: f32, h: f32, x: f32) -> Rect {
    Rect::new(x, center_y - h * 0.5, w, h)
}

/// 两行堆栈中居中的 32px 标准按钮：top = 标签顶 + 6，文字行盒顶 = 按钮顶 + 6。
pub fn button32(x: f32, center_y: f32, w: f32) -> Rect {
    centered(center_y, w, 32.0, x)
}

/// 一行文字与下一条分割线组成的 16px 分隔带。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Separator {
    /// 1px 线盒，`y = prev_bottom + 8`。
    pub rule: Rect,
    /// 从上一行盒底到下一行盒顶的 16px 带。
    pub band: Rect,
    pub prev_bottom: f32,
    pub next_top: f32,
    /// 线到上一行盒底的净空（几何 8px）。
    pub gap_above: f32,
    /// 线到下一行盒顶的净空（几何 7px；半像素取整统一向上取整方向）。
    pub gap_below: f32,
}

/// 紧接在 `prev_bottom` 之后的分隔线：居中取整为 `prev_bottom + 8`，下一行顶为 `prev_bottom + 16`。
pub fn separator(x: f32, prev_bottom: f32, w: f32) -> Separator {
    let line_y = prev_bottom + theme::GAP_S;
    Separator {
        rule: Rect::new(x, line_y, w, 1.0),
        band: Rect::new(x, prev_bottom, w, theme::GAP_L),
        prev_bottom,
        next_top: prev_bottom + theme::GAP_L,
        gap_above: line_y - prev_bottom,
        gap_below: prev_bottom + theme::GAP_L - (line_y + 1.0),
    }
}

/// 面板外框顶：第一行行盒顶向上 `GAP_M = 12`。
pub fn panel_top(first_line_top: f32) -> f32 {
    first_line_top - PANEL_PAD_Y
}

/// 面板外框底：最后一行行盒底向下 `GAP_M = 12`。
pub fn panel_bottom(last_line_bottom: f32) -> f32 {
    last_line_bottom + PANEL_PAD_Y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_line_stack_is_always_24_and_centered_at_22() {
        for top in [98.0, 110.0, 360.0, 684.0] {
            let s = stack(96.0, top, 354.0);
            assert_eq!(s.hint.y - s.label.y, 24.0);
            assert_eq!(s.center_y - s.label.y, 22.0);
            assert_eq!(s.bottom - s.label.y, 44.0);
            assert_eq!(s.label.h, theme::LH_LABEL);
            assert_eq!(s.hint.h, theme::LH_HINT);
            assert_eq!(s.label.x, s.hint.x);
        }
    }

    #[test]
    fn separator_uses_the_integer_pixel_rule_not_ink() {
        let sep = separator(96.0, 154.0, 848.0);
        assert_eq!(sep.rule.y, 162.0);
        assert_eq!(sep.rule.h, 1.0);
        assert_eq!(sep.gap_above, 8.0);
        assert_eq!(sep.gap_below, 7.0);
        assert_eq!(sep.next_top, 170.0);
        assert_eq!(sep.next_top - sep.prev_bottom, theme::GAP_L);
        assert_eq!(sep.band, Rect::new(96.0, 154.0, 848.0, 16.0));
    }

    #[test]
    fn panel_and_rhythm_tokens_are_derived_not_magic_numbers() {
        let first = 110.0;
        assert_eq!(panel_top(first), 98.0);
        assert_eq!(panel_bottom(first + TWO_LINE_H), first + 56.0);
        assert_eq!(TWO_LINE_PITCH, 60.0);
        assert_eq!(ONE_LINE_PITCH, 36.0);
        for pitch in [TWO_LINE_PITCH, ONE_LINE_PITCH] {
            let bottom = first + pitch - theme::GAP_L;
            let sep = separator(96.0, bottom, 848.0);
            assert_eq!(sep.next_top - first, pitch);
            assert_eq!(sep.gap_above, theme::GAP_S);
            assert_eq!(sep.gap_below, theme::GAP_S - 1.0);
        }
    }
}
