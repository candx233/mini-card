//! 设计 token（S2）：颜色角色、文字角色、圆角/间距、阴影、accent 墨色。
//!
//! 颜色口径来自 `docs/mainui-native/P2-PLAN.md` §2.2：
//! - `FG #1C2027` / `MUTED #39414D` / `MUTED2 #4F5865`（13.5 档不再是浅灰）
//! - `accent` 只做开关/进度/描边/色点；文字与主按钮用 `accent_ink`（≥4.5:1）
//! - 选中底用 `accent_soft`（accent 12% 叠白）
//!
//! 排版唯一标准：`docs/typography-system.md`（canonical v4）。
//! 主窗文字只能经 [`TextRole`] 取字号/行高/字重/字距；页面不得再自带字号或墨色常量。

use minicard_draw::layout::TextSpec;
use minicard_draw::color::srgb8;
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

pub type Rgb = (u8, u8, u8);

// ── 表面 ────────────────────────────────────────────────────────────────────
pub const BG: Rgb = (244, 245, 247);
pub const RAIL: Rgb = (236, 237, 239);
pub const PANEL: Rgb = (255, 255, 255);
pub const PANEL_SOFT: Rgb = (250, 251, 252);
pub const LINE: Rgb = (227, 229, 233);
pub const LINE_SOFT: Rgb = (238, 240, 243);

// ── 墨色 ────────────────────────────────────────────────────────────────────
pub const FG: Rgb = (28, 32, 39);
pub const MUTED: Rgb = (57, 65, 77);
pub const MUTED2: Rgb = (79, 88, 101);
pub const DANGER: Rgb = (192, 57, 47);
/// 禁用/仅装饰图标的浅墨色；不替代表述性正文的 FG/MUTED/MUTED2。
pub const DISABLED_INK: Rgb = (178, 185, 196);
/// 滑杆轨道与滑块描边的统一色，避免各页各写一份 RGB。
pub const TRACK: Rgb = (229, 232, 237);
pub const THUMB_LINE: Rgb = (201, 207, 216);
/// 深色卡面（Dock 预览条 / 桌面模拟）用的墨色，不参与主界面正文。
pub const DARK_BG: Rgb = (30, 37, 47);
pub const DARK_LINE: Rgb = (82, 96, 112);
/// 深色预览区/空态上的浅墨色（不是白底主窗正文角色）。
pub const ON_DARK_FG: Rgb = (232, 237, 244);
pub const ON_DARK_MUTED: Rgb = (190, 202, 215);

// ── 字号 / 行高（主窗 4 档，canonical v4）───────────────────────────────────
//
// 主窗只有一个字族、一个字重：Microsoft YaHei Regular / 400，tracking 固定 0em。
// 层级只靠字号（12 / 14 / 16 / 24）与墨色（FG / MUTED / MUTED2）产生。
// 桌卡内部大数字、Dock 图标首字母等独立绘制不在此列；主窗页面/弹层/原生输入框必须用角色。
pub const FS_PAGE_TITLE: f32 = 24.0;
pub const LH_PAGE_TITLE: f32 = 32.0;
pub const FS_SECTION: f32 = 16.0;
pub const LH_SECTION: f32 = 24.0;
pub const FS_LABEL: f32 = 14.0;
pub const LH_LABEL: f32 = 20.0;
pub const FS_BODY: f32 = 14.0;
pub const LH_BODY: f32 = 20.0;
pub const FS_HINT: f32 = 14.0;
pub const LH_HINT: f32 = 20.0;
pub const FS_META: f32 = 12.0;
pub const LH_META: f32 = 18.0;
pub const FS_BUTTON: f32 = 14.0;
pub const LH_BUTTON: f32 = 20.0;
pub const FS_VERSION: f32 = 12.0;
/// 版本号行高（Meta 档）。
pub const LH_VERSION: f32 = 18.0;

/// 主窗文字的九个角色。字号、行高、字重、字距只从此表取，页面不能自带中间档。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    PageTitle,
    SectionTitle,
    Label,
    Body,
    Hint,
    Meta,
    Caption,
    Button,
    Version,
}

impl TextRole {
    pub const ALL: [Self; 9] = [
        Self::PageTitle,
        Self::SectionTitle,
        Self::Label,
        Self::Body,
        Self::Hint,
        Self::Meta,
        Self::Caption,
        Self::Button,
        Self::Version,
    ];

    pub const fn size(self) -> f32 {
        match self {
            Self::PageTitle => FS_PAGE_TITLE,
            Self::SectionTitle => FS_SECTION,
            Self::Label | Self::Body | Self::Hint | Self::Button => FS_LABEL,
            Self::Meta | Self::Caption | Self::Version => FS_META,
        }
    }

    pub const fn line_h(self) -> f32 {
        match self {
            Self::PageTitle => LH_PAGE_TITLE,
            Self::SectionTitle => LH_SECTION,
            Self::Label | Self::Body | Self::Hint | Self::Button => LH_LABEL,
            Self::Meta | Self::Caption | Self::Version => LH_META,
        }
    }

    /// 主窗文字字重恒为 400；不提供可覆盖字重的绘制入口。
    pub const fn weight(self) -> u16 {
        400
    }

    /// 主窗 tracking 恒为 0em；禁止用负字距或汉字间空格凑版式。
    pub const fn tracking_em(self) -> f32 {
        0.0
    }

    /// 该角色的默认墨色（按钮等按控件状态取色时可显式传色）。
    pub const fn ink(self) -> Rgb {
        match self {
            Self::PageTitle | Self::SectionTitle | Self::Label | Self::Body => FG,
            Self::Hint | Self::Caption | Self::Version => MUTED2,
            Self::Meta => MUTED,
            Self::Button => FG,
        }
    }

    pub fn spec(self, s: impl Into<String>) -> TextSpec {
        let mut spec = TextSpec::new(s, self.size(), self.line_h());
        spec.weight = self.weight();
        spec.spacing_em = self.tracking_em();
        spec
    }
}

// ── 圆角 / 间距 ──────────────────────────────────────────────────────────────
pub const R_CARD: f32 = 14.0;
pub const R_PANEL: f32 = 14.0;
pub const R_BTN: f32 = 8.0;
pub const R_CHIP: f32 = 99.0;
pub const GAP_XS: f32 = 4.0;
pub const GAP_S: f32 = 8.0;
pub const GAP_M: f32 = 12.0;
pub const GAP_L: f32 = 16.0;
pub const GAP_XL: f32 = 24.0;

// ── accent 角色 ─────────────────────────────────────────────────────────────
fn lum(c: Rgb) -> f32 {
    fn ch(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
}

pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (lum(a), lum(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// accent 50% 混 FG，再按需压暗，保证在白底/浅底上 ≥4.5:1。
pub fn accent_ink(accent: Rgb) -> Rgb {
    let mut c = mix(accent, FG, 0.5);
    for _ in 0..24 {
        if contrast(c, (255, 255, 255)) >= 4.5 && contrast(c, PANEL_SOFT) >= 4.5 {
            break;
        }
        c = mix(c, FG, 0.08);
    }
    c
}

/// 选中底：accent 12% 叠白。
pub fn accent_soft(accent: Rgb) -> Rgb {
    mix(PANEL, accent, 0.12)
}

/// 选中描边（比 accent 略深，避免 1px 白底上看不清）。
pub fn accent_line(accent: Rgb) -> Rgb {
    mix(accent, FG, 0.18)
}

// ── 颜色绘制 ───────────────────────────────────────────────────────────────
pub fn color(c: Rgb) -> D2D1_COLOR_F {
    srgb8(c.0, c.1, c.2)
}

pub fn color_a(c: Rgb, alpha: f32) -> D2D1_COLOR_F {
    let a = alpha.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: c.0 as f32 / 255.0,
        g: c.1 as f32 / 255.0,
        b: c.2 as f32 / 255.0,
        a,
    }
}

/// 半透明圆角填充（hover / accent-soft / scrim）。
pub fn fill_a(g: &Gfx, rect: D2D_RECT_F, radius: f32, c: Rgb, alpha: f32) -> Result<()> {
    g.set_color(color_a(c, alpha))?;
    g.fill_round(rect, radius)
}

/// 半透明圆角描边。
pub fn stroke_a(g: &Gfx, rect: D2D_RECT_F, radius: f32, c: Rgb, alpha: f32, width: f32) -> Result<()> {
    g.set_color(color_a(c, alpha))?;
    g.stroke_round(rect, radius, width)
}

/// 软阴影：多层放大 + 递减 alpha 的圆角块。`spread` 是每层外扩，`dy` 整体下沉。
pub fn shadow(g: &Gfx, rect: D2D_RECT_F, radius: f32, spread: f32, dy: f32, alpha: f32) -> Result<()> {
    const LAYERS: usize = 5;
    for i in (1..=LAYERS).rev() {
        let k = i as f32;
        let grow = spread * k;
        let a = alpha * (1.0 - k / (LAYERS as f32 + 1.0)) * 0.55;
        let r = D2D_RECT_F {
            left: rect.left - grow,
            top: rect.top - grow + dy,
            right: rect.right + grow,
            bottom: rect.bottom + grow + dy,
        };
        fill_a(g, r, radius + grow, (20, 28, 38), a)?;
    }
    Ok(())
}

/// 玻璃内沿高光：顶部 1px 白 40%，不画外圈深边。
pub fn inner_highlight(g: &Gfx, rect: D2D_RECT_F, radius: f32) -> Result<()> {
    let r = D2D_RECT_F {
        left: rect.left + 0.5,
        top: rect.top + 0.5,
        right: rect.right - 0.5,
        bottom: rect.bottom - 0.5,
    };
    stroke_a(g, r, (radius - 0.5).max(0.0), (255, 255, 255), 0.40, 1.0)
}

/// 主按钮底：accent_ink；文字用白。
pub fn primary_bg(accent: Rgb) -> Rgb {
    accent_ink(accent)
}

/// 次按钮/描边按钮的文字色。
pub fn secondary_ink(accent: Rgb) -> Rgb {
    accent_ink(accent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_ink_meets_contrast() {
        let samples = [
            (241u8, 151u8, 194u8),
            (235, 180, 120),
            (110, 200, 190),
            (150, 170, 240),
            (245, 210, 100),
        ];
        for a in samples {
            let ink = accent_ink(a);
            assert!(
                contrast(ink, (255, 255, 255)) >= 4.5,
                "accent {a:?} -> ink {ink:?} contrast {}",
                contrast(ink, (255, 255, 255))
            );
        }
    }

    #[test]
    fn soft_and_line_are_distinct() {
        let a = (241, 151, 194);
        assert_ne!(accent_soft(a), PANEL);
        assert!(contrast(accent_line(a), PANEL) > 1.15);
    }

    /// canonical v4 §1/§7.2.6：四个字号档、九种角色、400 字重、tracking 0em。
    #[test]
    fn text_roles_match_canonical_v4() {
        use std::collections::BTreeSet;
        let expected = [
            (TextRole::PageTitle, 24.0, 32.0),
            (TextRole::SectionTitle, 16.0, 24.0),
            (TextRole::Label, 14.0, 20.0),
            (TextRole::Body, 14.0, 20.0),
            (TextRole::Hint, 14.0, 20.0),
            (TextRole::Meta, 12.0, 18.0),
            (TextRole::Caption, 12.0, 18.0),
            (TextRole::Button, 14.0, 20.0),
            (TextRole::Version, 12.0, 18.0),
        ];
        assert_eq!(TextRole::ALL.len(), expected.len());
        let mut sizes = BTreeSet::new();
        for (role, size, line_h) in expected {
            assert_eq!((role.size(), role.line_h()), (size, line_h), "{role:?}");
            assert_eq!(role.weight(), 400, "{role:?}");
            assert_eq!(role.tracking_em(), 0.0, "{role:?}");
            let spec = role.spec("测试 Test 123");
            assert_eq!((spec.size, spec.line_h, spec.weight, spec.spacing_em), (size, line_h, 400, 0.0));
            sizes.insert(size as u32);
        }
        assert_eq!(sizes.into_iter().collect::<Vec<_>>(), vec![12, 14, 16, 24], "只允许四档字号");
        // 墨色角色：Hint/Caption/Version=MUTED2，Meta=MUTED，标题/标签/正文=FG。
        assert_eq!(TextRole::PageTitle.ink(), FG);
        assert_eq!(TextRole::Label.ink(), FG);
        assert_eq!(TextRole::Hint.ink(), MUTED2);
        assert_eq!(TextRole::Meta.ink(), MUTED);
        assert_eq!(TextRole::Version.ink(), MUTED2);
    }
}
