//! 菜单盒的纯绘制：不建窗、不跑消息循环，只往一个 `Gfx` 上画。
//!
//! - 模态窗（[`crate::show`]）每帧调 [`paint_sheet`]；
//! - 探针（`minicard-bin --probe menu/menu-hover`）也调它，保证「探针出图 = 真菜单」。
//!
//! 坐标全是 **DIP**：`Gfx` 的 DPI 决定物理像素，圆角/行高/描边不需要再逐项乘。
//! 与旧 WebView 版（已删除）的 `web/menu.html` 的对应：盒 = 168×80 的 `.menu`（宽可被文案撑开）、行 = 32、
//! 左右文字留白 10、字号 13.5、1px 描边、danger hover 红。

use minicard_draw::color::Palette;
use minicard_draw::paint::{fill_round, set_color, stroke_round};
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use crate::{spec, Item, BORDER, HOVER_RADIUS, LINE_H, PAD, RADIUS, ROW_H, TEXT_PAD};

/// 一帧菜单的取色（全部从 `Palette` 派生，暗/亮主题自动跟着翻）。
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    /// 菜单盒暗纱：`bubble_bg` 的不透明度 62%（模糊桌面由 WUC 垫在窗口下面）。
    pub scrim: D2D1_COLOR_F,
    /// 常规文字。
    pub fg: D2D1_COLOR_F,
    /// 禁用项文字（fg 38%）。
    pub fg_disabled: D2D1_COLOR_F,
    /// 1px 描边（fg 22%）。
    pub border: D2D1_COLOR_F,
    /// 普通项 hover 底（accent 16%）。
    pub hover: D2D1_COLOR_F,
    /// danger 项 hover 底（红 22%）。
    pub hover_danger: D2D1_COLOR_F,
    /// danger 项常规字色。
    pub danger_fg: D2D1_COLOR_F,
    /// danger 项 hover 字色（红底红字看不清 → 提亮到浅红）。
    pub danger_fg_hover: D2D1_COLOR_F,
}

/// 从 `Palette` 取菜单一帧的所有颜色。
///
/// 暗主题 = 深底浅字（`bubble_bg` 深、`fg` 浅）；亮主题 = 白底深字（`with_theme(false)`
/// 把 `bubble_bg`/`fg` 一起翻）。danger 红沿用 0.1.5 的固定取值（`Palette` 没有 danger 档）。
pub fn colors(pal: &Palette) -> Colors {
    Colors {
        // 背板（模糊后的桌面）由合成器垫在窗口下面，这里只压一层暗纱把文字托起来
        scrim: D2D1_COLOR_F { a: 0.62, ..pal.bubble_bg },
        fg: pal.fg,
        fg_disabled: D2D1_COLOR_F { a: 0.38, ..pal.fg },
        border: D2D1_COLOR_F { a: 0.22, ..pal.fg },
        hover: D2D1_COLOR_F { a: 0.16, ..pal.accent },
        hover_danger: D2D1_COLOR_F {
            r: 0.95,
            g: 0.30,
            b: 0.30,
            a: 0.22,
        },
        danger_fg: D2D1_COLOR_F {
            r: 0.95,
            g: 0.36,
            b: 0.36,
            a: 1.0,
        },
        danger_fg_hover: D2D1_COLOR_F {
            r: 1.0,
            g: 0.58,
            b: 0.58,
            a: 1.0,
        },
    }
}

/// 第 `i` 行 hover 块的顶边（DIP，含顶部内边距）。
pub fn row_top(i: usize) -> f32 {
    PAD + i as f32 * ROW_H
}

/// 第 `i` 行文字的绘制原点 y（DIP）：文字行盒在 32 高的行里垂直居中。
pub fn text_y(i: usize) -> f32 {
    row_top(i) + (ROW_H - LINE_H) / 2.0
}

/// 画一帧菜单盒（含 `begin/end`），左上角在 `(0, 0)`，盒子尺寸 `w_dip × h_dip`。
///
/// 调用方负责窗口尺寸 = 盒子尺寸（0.1.5 起 Dock 菜单没有投影余量，观感基线不能动）；
/// 探针把盒子画在更大的画布左上角时也传盒子尺寸（`--probe menu` 传 208×108）。
/// `hover` 是鼠标行下标；越界/禁用项不画 hover 底。
#[allow(clippy::too_many_arguments)]
pub fn paint_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    items: &[Item],
    hover: Option<usize>,
    w_dip: f32,
    h_dip: f32,
) -> windows::core::Result<()> {
    let c = colors(pal);
    let w = w_dip.max(1.0);
    let h = h_dip.max(1.0);
    let full = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: w,
        bottom: h,
    };
    unsafe {
        g.begin()?;
        // Gate 6：液态帧已铺整块菜单玻璃（吸收/霜化/水线/倒角由 surface shader 产出），
        // 经典暗纱与 1px 描边必须让位，否则会把液态底盖成灰板；未挂接/回退时逐像素不变。
        let liquid = g.liquid_frame_active();
        if !liquid {
            // 暗纱压在 WUC 背板上，裁成菜单盒圆角
            g.push_clip_round(full, RADIUS)?;
            set_color(g, c.scrim)?;
            g.d2d.FillRectangle(&full, &g.brush);
            g.pop_clip();
        }

        // 每个 hover 项垫一层底色（禁用项不亮）
        if let Some(i) = hover.filter(|i| items.get(*i).is_some_and(|it| !it.disabled)) {
            let top = row_top(i);
            let hover_c = if items[i].danger { c.hover_danger } else { c.hover };
            set_color(g, hover_c)?;
            fill_round(
                g,
                D2D_RECT_F {
                    left: PAD,
                    top,
                    right: w - PAD,
                    bottom: top + ROW_H,
                },
                HOVER_RADIUS,
            )?;
        }

        // 文字走 v4（`draw_text`）：字重 400、字号 13.5、文字行盒 20
        let text_w = (w - (PAD + TEXT_PAD) * 2.0).max(1.0);
        for (i, it) in items.iter().enumerate() {
            let hovered = hover == Some(i);
            let color = if it.disabled {
                c.fg_disabled
            } else if it.danger && hovered {
                c.danger_fg_hover
            } else if it.danger {
                c.danger_fg
            } else {
                c.fg
            };
            draw_text(
                g,
                &spec(&it.label),
                PAD + TEXT_PAD,
                text_y(i),
                text_w,
                LINE_H,
                Mode::Clip,
                color,
                te,
            )?;
        }

        // 1px 描边画在最上面，压住圆角外沿的亚像素；液态帧由 shader 水线替代。
        if !liquid {
            set_color(g, c.border)?;
            stroke_round(g, full, RADIUS, BORDER)?;
        }
        g.end()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Item, ROW_H};

    /// 行几何：首行顶 = 6、第二行 = 38、第三行 = 70；文字原点再各下移 6（32 − 20）/2。
    #[test]
    fn 行几何与菜单盒内边距一致() {
        assert_eq!(row_top(0), 6.0);
        assert_eq!(row_top(1), 6.0 + ROW_H);
        assert_eq!(row_top(2), 6.0 + 2.0 * ROW_H);
        assert_eq!(text_y(0), 12.0);
        assert_eq!(text_y(1), 44.0);
        assert_eq!(text_y(2), 76.0);
    }

    /// 暗/亮主题取色：暗 = 深底浅字，亮 = 白底深字；danger 红两套一致（0.1.5 基线）。
    #[test]
    fn 暗亮主题取色() {
        let dark = Palette::new(30.0, false);
        let light = Palette::new(30.0, false).with_theme(false);
        let cd = colors(&dark);
        let cl = colors(&light);

        // 暗纱 = bubble_bg 62%
        assert!((cd.scrim.a - 0.62).abs() < 1e-6);
        assert!(cd.scrim.r < 0.2 && cd.scrim.g < 0.2 && cd.scrim.b < 0.25, "暗主题底色应深: {cd:?}");
        // 暗主题浅字
        assert!(cd.fg.r > 0.9, "暗主题文字应浅: {cd:?}");

        // 亮主题：白底深字
        assert!(cl.scrim.r > 0.9 && cl.scrim.g > 0.9 && cl.scrim.b > 0.9, "亮主题底色应浅: {cl:?}");
        assert!(cl.fg.r < 0.4, "亮主题文字应深: {cl:?}");
        assert!((cl.scrim.a - 0.62).abs() < 1e-6, "暗纱浓度两套主题一致");
        // 描边/禁用色都从各自 fg 派生
        assert!((cd.border.a - 0.22).abs() < 1e-6 && (cl.border.a - 0.22).abs() < 1e-6);
        assert!(cd.border.r > 0.9 && cl.border.r < 0.4, "描边应跟 fg 翻: {cd:?} / {cl:?}");
        assert!((cd.fg_disabled.a - 0.38).abs() < 1e-6);

        // hover 强调色 16%；danger hover 红 22%，两套主题一致
        assert!((cd.hover.a - 0.16).abs() < 1e-6);
        assert!((cl.hover.a - 0.16).abs() < 1e-6);
        for c in [cd.hover_danger, cl.hover_danger] {
            assert!((c.a - 0.22).abs() < 1e-6 && c.r > c.g && c.g >= c.b);
        }
        // danger 字色：常规浅红 / hover 更亮
        for c in [cd.danger_fg, cl.danger_fg] {
            assert!((c.r - 0.95).abs() < 1e-6 && (c.g - 0.36).abs() < 1e-6);
        }
        assert!(cd.danger_fg_hover.r > cd.danger_fg.r && cd.danger_fg_hover.g > cd.danger_fg.g);
    }

    /// 菜单项数据是普通结构体，方便 bin/src-tauri 直接构造。
    #[test]
    fn item_构造() {
        let mut it = Item::new("从 Dock 移除");
        it.danger = true;
        assert_eq!(it.label, "从 Dock 移除");
        assert!(it.danger && !it.disabled);
        assert_eq!(Box::<Item>::default().label, "");
    }
}
