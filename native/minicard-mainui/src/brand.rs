//! Mini Card 品牌标志（主界面 rail 左上角）。
//!
//! 标志的规范来源是 `src-tauri/icons/logo.svg`（应用图标 `icon.ico` 的 256 档同形）：
//! - 大卡：`currentColor` 8% 淡填充 + 同色描边，圆角方框；
//! - 迷你卡：固定品牌天蓝 `#4C9AFF`，压在大卡右下角，**同时探出大卡的右边和下边**。
//!
//! 它不是单色线图标，不能塞进 `icons` 的单色字形表。坐标按官方 SVG 的 64×64 网格书写，
//! 这里只做一次等比缩放；主界面是浅色 rail，`currentColor` 取主窗墨色 `theme::FG`。

use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::theme::{self, Rgb};

/// 官方 `logo.svg` 的画布边长。
pub const VIEWBOX: f32 = 64.0;

/// rail 内为标志预留的正方框：左上角 `(10, 10)`、边长 44 DIP，水平居中于 64 DIP rail。
/// 只决定整枚标志放多大、放哪儿；轮廓比例全部由下面的官方网格常量决定。
pub const BOX_X: f32 = 10.0;
pub const BOX_Y: f32 = 10.0;
pub const BOX_SIZE: f32 = 44.0;

/// 大卡：`<rect x="7" y="7" width="38" height="38" rx="10.5">`。
pub const OUTER_X: f32 = 7.0;
pub const OUTER_Y: f32 = 7.0;
pub const OUTER_W: f32 = 38.0;
pub const OUTER_H: f32 = 38.0;
pub const OUTER_RADIUS: f32 = 10.5;
/// 大卡描边宽 4、填充不透明度 0.08（均相对于 64 网格 / currentColor）。
pub const OUTER_STROKE: f32 = 4.0;
pub const OUTER_FILL_ALPHA: f32 = 0.08;

/// 迷你卡：`<rect x="35" y="35" width="24" height="24" rx="7">`。
pub const MINI_X: f32 = 35.0;
pub const MINI_Y: f32 = 35.0;
pub const MINI_W: f32 = 24.0;
pub const MINI_H: f32 = 24.0;
pub const MINI_RADIUS: f32 = 7.0;

/// 大卡描边与淡填充的 `currentColor`：主界面浅色底上的主墨色。
pub const LOGO_INK: Rgb = theme::FG;
/// 迷你卡的固定品牌蓝，不跟随 accent / 墨色变化。
pub const BRAND_BLUE: Rgb = (76, 154, 255);

fn scaled_rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    let s = BOX_SIZE / VIEWBOX;
    D2D_RECT_F {
        left: BOX_X + x * s,
        top: BOX_Y + y * s,
        right: BOX_X + (x + w) * s,
        bottom: BOX_Y + (y + h) * s,
    }
}

/// 按官方 SVG 的层级画整枚标志：先大卡淡填充，再大卡描边，最后迷你卡实心压住右下角。
pub fn paint_logo(g: &Gfx) -> Result<()> {
    let s = BOX_SIZE / VIEWBOX;
    let outer = scaled_rect(OUTER_X, OUTER_Y, OUTER_W, OUTER_H);
    g.set_color(theme::color_a(LOGO_INK, OUTER_FILL_ALPHA))?;
    g.fill_round(outer, OUTER_RADIUS * s)?;
    g.set_color(theme::color(LOGO_INK))?;
    g.stroke_round(outer, OUTER_RADIUS * s, OUTER_STROKE * s)?;
    g.set_color(theme::color(BRAND_BLUE))?;
    g.fill_round(scaled_rect(MINI_X, MINI_Y, MINI_W, MINI_H), MINI_RADIUS * s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;

    /// `logo.svg` 是品牌几何的唯一规范来源；常量一旦与它漂移，这里直接失败。
    #[test]
    fn 标志常量与官方_logo_svg_同源() {
        let canonical: String = include_str!("../../../src-tauri/icons/logo.svg")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let outer = format!(
            "<rect x=\"{OUTER_X}\" y=\"{OUTER_Y}\" width=\"{OUTER_W}\" height=\"{OUTER_H}\" rx=\"{OUTER_RADIUS}\" fill=\"currentColor\" fill-opacity=\"{OUTER_FILL_ALPHA}\" stroke=\"currentColor\" stroke-width=\"{OUTER_STROKE}\"/>"
        )
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
        let blue = format!(
            "#{:02X}{:02X}{:02X}",
            BRAND_BLUE.0, BRAND_BLUE.1, BRAND_BLUE.2
        );
        let mini = format!(
            "<rect x=\"{MINI_X}\" y=\"{MINI_Y}\" width=\"{MINI_W}\" height=\"{MINI_H}\" rx=\"{MINI_RADIUS}\" fill=\"{blue}\"/>"
        )
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
        assert!(
            canonical.contains(&outer),
            "大卡几何与 logo.svg 不一致：{outer}"
        );
        assert!(
            canonical.contains(&mini),
            "迷你卡几何/品牌蓝与 logo.svg 不一致：{mini}"
        );
    }

    /// 品牌辨识点：小卡在大卡右下角，既与大卡重叠，又探出大卡的外边界（旧 bug 是把蓝块缩在框内居中）。
    #[test]
    fn 迷你卡压在右下角并探出大卡边界() {
        let s = BOX_SIZE / VIEWBOX;
        // 大卡是居中对齐的 4 单位描边：可见外边界 = 中心线矩形向外扩半个描边。
        let outer_left = BOX_X + (OUTER_X - OUTER_STROKE * 0.5) * s;
        let outer_top = BOX_Y + (OUTER_Y - OUTER_STROKE * 0.5) * s;
        let outer_right = BOX_X + (OUTER_X + OUTER_W + OUTER_STROKE * 0.5) * s;
        let outer_bottom = BOX_Y + (OUTER_Y + OUTER_H + OUTER_STROKE * 0.5) * s;
        let mini = scaled_rect(MINI_X, MINI_Y, MINI_W, MINI_H);

        assert!(
            mini.left < outer_right && mini.top > outer_top && mini.top < outer_bottom,
            "迷你卡必须压住大卡右下角：mini={mini:?} outer=({outer_top},{outer_bottom})"
        );
        assert!(
            mini.right > outer_right + 4.0 && mini.bottom > outer_bottom + 4.0,
            "迷你卡必须明显探出大卡右/下边界：mini={mini:?} outer=({outer_right},{outer_bottom})"
        );
        assert!(
            mini.left > outer_left + (outer_right - outer_left) * 0.5,
            "迷你卡应位于右下象限，不能回到框内居中"
        );
        assert!(
            mini.right - mini.left > 15.0,
            "迷你卡在 44 DIP 画布下应足够大：{}",
            mini.right - mini.left
        );
    }

    /// rail 左上角的落位：整枚标志水平居中、完整落在 rail 内，且大卡视觉宽度接近旧标志（避免越修越大/越小）。
    #[test]
    fn 标志居中于_rail_且大卡保持原有视觉宽度() {
        let s = BOX_SIZE / VIEWBOX;
        let ink_left = BOX_X + (OUTER_X - OUTER_STROKE * 0.5) * s;
        let ink_right = BOX_X + (MINI_X + MINI_W) * s;
        let ink_top = BOX_Y + (OUTER_Y - OUTER_STROKE * 0.5) * s;
        let ink_bottom = BOX_Y + (MINI_Y + MINI_H) * s;
        let big_width = (OUTER_W + OUTER_STROKE) * s;
        assert!(
            (ink_left + ink_right) * 0.5 - Layout::RAIL * 0.5 < 0.01,
            "整枚标志应水平居中于 rail"
        );
        assert!(
            ink_left > 8.0 && ink_right < Layout::RAIL - 8.0,
            "标志不得碰 rail 边线"
        );
        assert!(
            ink_top > 8.0 && ink_bottom < 68.0,
            "标志应留在第一个导航选中底之上"
        );
        assert!(
            (28.0..=32.0).contains(&big_width),
            "大卡可见宽度应与 30px 旧框同量级：{big_width}"
        );
        assert!(BRAND_BLUE == (76, 154, 255), "品牌蓝固定为 #4C9AFF");
        assert_eq!(LOGO_INK, theme::FG, "浅色主窗 currentColor 取 FG");
    }
}
