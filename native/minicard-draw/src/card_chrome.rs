//! 卡片共用外壳：背板玻璃位图 → 白/黑纱 veil → 内缩半像素描边。
//!
//! 十张桌面卡共用同一条卡片皮口径；调用方只负责裁剪范围与后续内容树的绘制。
//! 颜色全部来自调用方传入的 [`Palette`]（`veil` / `border` / `fg30`），
//! 这里不重算玻璃浓度或主题，保证探针、预览与正式绘制仍由同一份调色板驱动。

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, D2D1_INTERPOLATION_MODE_LINEAR};

use minicard_shell::gfx::Gfx;

use crate::color::Palette;
use crate::paint::{fill_round, set_color, stroke_round};

/// 卡片外壳的纯几何：外轮廓、内缩半像素的 1px 描边以及各自半径。
///
/// 描边必须比外轮廓四边各内缩 0.5，圆角同步减 0.5，才不会被卡沿裁掉一半。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardChromeGeometry {
    pub full: D2D_RECT_F,
    pub border: D2D_RECT_F,
    pub radius: f32,
    pub border_radius: f32,
    pub border_width: f32,
}

impl CardChromeGeometry {
    pub fn for_card(size: (f32, f32), radius: f32) -> Self {
        let (w, h) = size;
        Self {
            full: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w,
                bottom: h,
            },
            border: D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: w - 0.5,
                bottom: h - 0.5,
            },
            radius,
            border_radius: (radius - 0.5).max(0.0),
            border_width: 1.0,
        }
    }
}

/// 描边颜色：悬停时用更亮的 `fg30`，静止用 `border`；两种都取当前 `Palette`。
pub fn card_chrome_border_color(pal: &Palette, hover: bool) -> D2D1_COLOR_F {
    if hover {
        pal.fg30
    } else {
        pal.border
    }
}

/// 画一张卡的外壳（背景位图、veil、描边），不画内容、不建裁剪层。
///
/// 调用方保持既有顺序：`g.push_clip()?` → `paint_card_chrome(...)` → 画内容 → `g.pop_clip()`。
/// `glass` 是 WUC/探针提供的整卡背板；`None` 时仅画 veil 与描边。
pub fn paint_card_chrome(
    g: &Gfx,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
    pal: &Palette,
    size: (f32, f32),
    radius: f32,
    hover: bool,
) -> Result<()> {
    paint_card_chrome_with_scrim(g, glass, pal, size, radius, hover, 0.0)
}

/// 与 [`paint_card_chrome`] 相同，但可在 veil 与描边之间叠一层黑色 scrim（通知面板压暗背板用）。
///
/// `scrim <= 0.001` 时不画第二层，保证普通卡片与旧路径完全一致；正值按旧口径 clamp 到 `[0, 0.6]`。
pub fn paint_card_chrome_with_scrim(
    g: &Gfx,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
    pal: &Palette,
    size: (f32, f32),
    radius: f32,
    hover: bool,
    scrim: f32,
) -> Result<()> {
    let chrome = CardChromeGeometry::for_card(size, radius);
    if let Some((bmp, rect)) = glass {
        // DrawBitmap 返回 void；参数沿用卡片旧的线性采样与 1.0 不透明度。
        unsafe {
            g.d2d.DrawBitmap(
                bmp,
                Some(&rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }
    if g.liquid_frame_active() {
        // 液态背景已是一整块玻璃材质（吸收/霜化/水线由 shader 产出）：经典 veil 与 1px 描边
        // 不再叠加，避免把液态底洗回灰白纱；前景文字/图标/命中完全照旧。
        return Ok(());
    }
    set_color(g, pal.veil)?;
    fill_round(g, chrome.full, chrome.radius)?;
    if scrim > 0.001 {
        set_color(
            g,
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: scrim.clamp(0.0, 0.6),
            },
        )?;
        fill_round(g, chrome.full, chrome.radius)?;
    }
    set_color(g, card_chrome_border_color(pal, hover))?;
    stroke_round(g, chrome.border, chrome.border_radius, chrome.border_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_insets_border_half_pixel_on_every_edge() {
        let c = CardChromeGeometry::for_card((240.0, 120.0), 16.0);
        assert_eq!(
            c.full,
            D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 240.0,
                bottom: 120.0
            }
        );
        assert_eq!(
            c.border,
            D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: 239.5,
                bottom: 119.5
            }
        );
        assert_eq!(c.radius, 16.0);
        assert_eq!(c.border_radius, 15.5);
        assert_eq!(c.border_width, 1.0);
    }

    #[test]
    fn border_radius_never_goes_negative_for_small_cards() {
        for r in [0.0, 0.2, 0.49, 0.5, 0.7] {
            let c = CardChromeGeometry::for_card((120.0, 60.0), r);
            assert_eq!(c.border_radius, (r - 0.5).max(0.0));
            assert!(c.border_radius >= 0.0);
            assert_eq!(c.border.left, 0.5);
            assert_eq!(c.border.right, 119.5);
            assert_eq!(c.border.top, 0.5);
            assert_eq!(c.border.bottom, 59.5);
        }
    }

    #[test]
    fn geometry_keeps_fractional_card_sizes_exactly() {
        let c = CardChromeGeometry::for_card((207.5, 103.25), 13.5);
        assert_eq!(c.full.right, 207.5);
        assert_eq!(c.full.bottom, 103.25);
        assert_eq!(c.border.right, 207.0);
        assert_eq!(c.border.bottom, 102.75);
        assert_eq!(c.border_radius, 13.0);
    }

    #[test]
    fn hover_selects_fg30_and_rest_selects_border() {
        for pal in [Palette::new(30.0, false), Palette::new(80.0, true)] {
            let rest = card_chrome_border_color(&pal, false);
            let hover = card_chrome_border_color(&pal, true);
            assert_eq!(
                (rest.r, rest.g, rest.b, rest.a),
                (pal.border.r, pal.border.g, pal.border.b, pal.border.a)
            );
            assert_eq!(
                (hover.r, hover.g, hover.b, hover.a),
                (pal.fg30.r, pal.fg30.g, pal.fg30.b, pal.fg30.a)
            );
            assert_ne!(rest.a, hover.a);
        }
    }
}
