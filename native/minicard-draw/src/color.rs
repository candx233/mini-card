//! 颜色：CSS `oklch()` → sRGB，以及卡片调色板（fg / 白纱 / 描边 / 拖拽影 / 条）。

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// oklch → sRGB（CSS Color 4 口径：OKLab 矩阵 → 线性 sRGB → 传输曲线）
/// 8 bit sRGB → D2D 颜色（直通 alpha 1.0）。强调色来自 config，可能是任意 RGB。
pub fn srgb8(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

pub fn oklch(l: f32, c: f32, h_deg: f32, a: f32) -> D2D1_COLOR_F {
    let h = h_deg.to_radians();
    let (aa, bb) = (c * h.cos(), c * h.sin());
    let l_ = l + 0.396_337_78 * aa + 0.215_803_76 * bb;
    let m_ = l - 0.105_561_35 * aa - 0.063_854_17 * bb;
    let s_ = l - 0.089_484_18 * aa - 1.291_485_55 * bb;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let lin = [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_9 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3,
        -0.004_196 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ];
    let enc = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    };
    D2D1_COLOR_F { r: enc(lin[0]), g: enc(lin[1]), b: enc(lin[2]), a }
}

pub struct Palette {
    pub debug_alpha: bool,
    pub fg: D2D1_COLOR_F,
    pub veil: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    /// Dock 拖拽图标的落地阴影色（2026-11-13 起文字不再用阴影，这里只剩这一处）
    pub shadow: D2D1_COLOR_F,
    pub track: D2D1_COLOR_F,
    pub fill: D2D1_COLOR_F,
    /// `--muted`：次级文字（徽标字母、歌手名、单位说明）
    pub muted: D2D1_COLOR_F,
    /// `--warn`：告警（磁盘超阈值、天气异常）
    pub warn: D2D1_COLOR_F,
    /// 进度条底轨的「淡」档（磁盘卡用 12%，性能卡用 25%）
    pub track12: D2D1_COLOR_F,
    /// 徽标底色 / 描边（CSS `color-mix(fg 7%/24%)`）
    pub badge_bg: D2D1_COLOR_F,
    pub badge_border: D2D1_COLOR_F,
    /// `color-mix(in oklch, var(--fg) 55%, transparent)`：番茄钟的 −/+ 与禁用态
    pub fg55: D2D1_COLOR_F,
    /// `--accent`：强调色（待办勾选底、日历今天）。由调用方按 config 的 accent 传进来。
    pub accent: D2D1_COLOR_F,
    /// `color-mix(in oklch, var(--accent) 66%, var(--fg))`：日历节日标签
    pub accent_mix: D2D1_COLOR_F,
    /// `--fg-soft`：控件 hover 底（fg 6%）
    pub fg_soft: D2D1_COLOR_F,
    /// hover 时的卡片描边（fg 30%）
    pub fg30: D2D1_COLOR_F,
    /// hover 时的控件描边（fg 44%）
    pub fg44: D2D1_COLOR_F,
    /// Dock 名字气泡：底色/字色（深色主题 = 深底浅字，浅色主题反过来）。
    /// CSS 口径是 `--bubble-bg: bg 84%` —— 不能用 `veil`（veil 是 fg 的低透明度版，
    /// 94% 会变成一块白板，白字压上去等于没字）。
    pub bubble_bg: D2D1_COLOR_F,
    pub bubble_fg: D2D1_COLOR_F,
    /// `--on-accent`：压在强调色上的字色
    pub on_accent: D2D1_COLOR_F,
}

impl Palette {
    /// glass: 0..100（config 的 glass_alpha）→ 白纱 alpha 0..0.30；blur 走固定 token。
    pub fn new(glass: f32, debug_alpha: bool) -> Self {
        let fg = oklch(0.966, 0.005, 258.3, 1.0);
        let veil_a = (glass.clamp(0.0, 100.0) / 100.0 * 0.30).clamp(0.0, 0.30);
        Self {
            debug_alpha,
            fg,
            veil: D2D1_COLOR_F { a: veil_a, ..fg },
            border: oklch(1.0, 0.0, 0.0, 0.10),
            shadow: D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.45 },
            track: D2D1_COLOR_F { a: 0.25, ..fg },
            fill: D2D1_COLOR_F { a: 0.90, ..fg },
            muted: oklch(0.85, 0.02, 261.1, 1.0),
            warn: oklch(0.740, 0.155, 60.0, 1.0),
            track12: D2D1_COLOR_F { a: 0.12, ..fg },
            badge_bg: D2D1_COLOR_F { a: 0.07, ..fg },
            fg55: D2D1_COLOR_F { a: 0.55, ..fg },
            accent: srgb8(76, 154, 255),
            accent_mix: oklch(0.781, 0.113, 256.0, 1.0),
            on_accent: oklch(0.985, 0.0, 0.0, 1.0),
            badge_border: D2D1_COLOR_F { a: 0.24, ..fg },
            fg_soft: D2D1_COLOR_F { a: 0.06, ..fg },
            fg30: D2D1_COLOR_F { a: 0.30, ..fg },
            fg44: D2D1_COLOR_F { a: 0.44, ..fg },
            bubble_bg: D2D1_COLOR_F { r: 0.09, g: 0.09, b: 0.11, a: 0.88 },
            bubble_fg: fg,
        }
    }

    /// 厚玻璃（Frost）专用：次级文字在「近不透明浅表面」上要比薄玻璃更暗一档。
    ///
    /// 原因：薄玻璃的浅主题底下是「深色 veil + 深墨字」，次级字 0.47 够用；
    /// 厚玻璃的表面是近白（透光 8–15%），最坏壁纸（纯黑）下 0.47 的次级字
    /// 只有 ≈4.5:1 边缘值，拉到 15% 透光就跌破（见 `material::tests::worst_case_contrast_interior`）。
    /// 暗主题的次级字（0.85）在近黑表面上余量充足，不动。
    pub fn frosted(mut self, dark: bool) -> Self {
        if dark {
            return self;
        }
        self.muted = oklch(0.44, 0.02, 261.0, 1.0);
        self
    }

    /// 浅色主题（主界面「深色字」）：照 card.html::__setTheme(false) 的四个 token
    /// 换 fg/muted/border，其余由 fg 派生的色一并重算。
    pub fn with_theme(mut self, dark: bool) -> Self {
        if dark {
            return self;
        }
        let fg = oklch(0.28, 0.02, 258.0, 1.0);
        let veil_a = self.veil.a;
        self.fg = fg;
        self.muted = oklch(0.47, 0.02, 261.0, 1.0);
        self.border = oklch(0.0, 0.0, 0.0, 0.10);
        self.shadow = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.60 };
        self.veil = D2D1_COLOR_F { a: veil_a, ..fg };
        self.track = D2D1_COLOR_F { a: 0.25, ..fg };
        self.fill = D2D1_COLOR_F { a: 0.90, ..fg };
        self.track12 = D2D1_COLOR_F { a: 0.12, ..fg };
        self.badge_bg = D2D1_COLOR_F { a: 0.07, ..fg };
        self.fg55 = D2D1_COLOR_F { a: 0.55, ..fg };
        self.badge_border = D2D1_COLOR_F { a: 0.24, ..fg };
        self.fg_soft = D2D1_COLOR_F { a: 0.06, ..fg };
        self.fg30 = D2D1_COLOR_F { a: 0.30, ..fg };
        self.fg44 = D2D1_COLOR_F { a: 0.44, ..fg };
        // Dock 气泡在浅色主题下翻成浅底深字
        self.bubble_bg = D2D1_COLOR_F { r: 0.98, g: 0.98, b: 0.99, a: 0.94 };
        self.bubble_fg = fg;
        self
    }

    /// 按 config 的强调色覆盖 `--accent` / `--on-accent`（口径同 `card.html:paintOnAccent()`）：
    /// 只有「近白强调色」或浅色主题才把压在强调色上的字翻成深色，粉/蓝/绿一律白字。
    pub fn with_accent(mut self, rgb: [u8; 3], dark_theme: bool) -> Self {
        self.accent = srgb8(rgb[0], rgb[1], rgb[2]);
        self.accent_mix = D2D1_COLOR_F {
            r: self.accent.r * 0.66 + self.fg.r * 0.34,
            g: self.accent.g * 0.66 + self.fg.g * 0.34,
            b: self.accent.b * 0.66 + self.fg.b * 0.34,
            a: 1.0,
        };
        // sRGB → 线性 → 相对亮度（WCAG 口径）
        let lin: Vec<f32> = rgb
            .iter()
            .map(|&c| {
                let v = c as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            })
            .collect();
        let lum = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
        let dark_ink = lum > 0.72 || !dark_theme;
        self.on_accent = if dark_ink {
            oklch(0.22, 0.02, 258.0, 1.0)
        } else {
            oklch(0.985, 0.0, 0.0, 1.0)
        };
        self
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_theme_recomputes_fg_derived_colors() {
        let p = Palette::new(30.0, false).with_theme(false);
        // 浅色主题是深字（card.html --fg 0.28），所有由 fg 派生出来的色也要跟着暗
        assert!(p.fg.r < 0.40, "fg 应翻成深色，实际 {}", p.fg.r);
        assert!(p.muted.r < 0.60, "muted 应翻成深色，实际 {}", p.muted.r);
        assert!(p.fill.r < 0.45, "fill 应跟 fg 一起暗，实际 {}", p.fill.r);
        assert!(p.track.r < 0.45, "track 应跟 fg 一起暗，实际 {}", p.track.r);
        assert!(p.border.r < 0.01 && p.border.a <= 0.10);
        assert!(p.veil.a > 0.0, "glass alpha 不能被主题改掉");
    }

    /// `shadow`（Dock 拖拽图标的落地阴影）必须跟主题走 —— 深色黑 45% / 浅色白 60%。
    /// 文字阴影已在 2026-11-13 全部删除，这里只剩 Dock 拖拽态在用。
    #[test]
    fn 拖拽阴影色跟主题走() {
        let dark = Palette::new(30.0, false);
        assert_eq!((dark.shadow.r, dark.shadow.g, dark.shadow.b), (0.0, 0.0, 0.0));
        assert!((dark.shadow.a - 0.45).abs() < 1e-6);
        let light = Palette::new(30.0, false).with_theme(false);
        assert_eq!((light.shadow.r, light.shadow.g, light.shadow.b), (1.0, 1.0, 1.0));
        assert!((light.shadow.a - 0.60).abs() < 1e-6);
    }

    #[test]
    fn accent_mix_follows_accent() {
        let p = Palette::new(30.0, false).with_accent([255, 0, 0], true);
        assert!(p.accent_mix.r > p.accent_mix.b);
        assert!(p.accent_mix.r < 1.0);
    }
}

