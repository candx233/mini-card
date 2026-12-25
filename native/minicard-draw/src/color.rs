//! 颜色：CSS `oklch()` → sRGB，以及卡片调色板（fg / 白纱 / 描边 / 拖拽影 / 条）。
//!
//! 产品路径只有一套调色板：墨色深浅（`with_dark_text`）与玻璃深浅（`with_glass_dark`）
//! 各自独立可选。文字颜色只换墨色，不改白纱/黑纱。
//!
//! 玻璃体感刻度（2026-12-19 定案）起，`Palette::new(thickness, ..)` 的厚度参数是
//! **新档位 0–100**，浅色白纱的 alpha 由 `minicard_core::glass::light_veil_alpha` 给出
//! （`0.30·m(t)`，最低档仍有 4.5% 淡霜）；深色黑纱沿用旧口径 `0.30·t/100`，0 档仍为全透。
//! 浅色底层 `Lift` 也随霜白强度变化：越薄越接近壁纸原色，文字对比度因此更依赖壁纸，
//! 这是已确认的取舍。对比度保证只在明确的档位/材质下成立：深色 `Darken` 限亮仍是白字保底，
//! 浅色全厚（t=100，m=1）仍是旧 `Lift` 最亮底。薄档不再承诺旧的最坏底对比度。
//! `with_theme(false)` 仅剩探针 `--theme-light` 等历史用途（产品不再调用），不改已算好的 veil alpha。

use minicard_core::glass::light_veil_alpha;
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

/// WCAG 相对亮度：输入 sRGB 0..1（RGB 顺序），输出 0..1。
pub fn relative_luminance(rgb: [f32; 3]) -> f32 {
    let lin = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// 两个相对亮度的 WCAG 对比度（1..21）。
pub fn contrast_ratio(y_a: f32, y_b: f32) -> f32 {
    let (hi, lo) = if y_a >= y_b { (y_a, y_b) } else { (y_b, y_a) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn color_luminance(c: D2D1_COLOR_F) -> f32 {
    relative_luminance([c.r, c.g, c.b])
}

/// 在原颜色的现有 alpha 上再乘一层不透明度系数，并夹到 `[0,1]`；RGB 通道不动。
///
/// 半透明态（hover/禁用/轨道等）一律走这里，避免各面板各自决定是否 clamp。
pub fn with_alpha(c: D2D1_COLOR_F, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        a: c.a * alpha.clamp(0.0, 1.0),
        ..c
    }
}

pub struct Palette {
    pub debug_alpha: bool,
    pub fg: D2D1_COLOR_F,
    /// 纱层：浅色时纯白、深色时纯黑；alpha 由 `thickness` 经 core 的同一公式算出。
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
    /// 危险/告警图形色（鲑红）：E 段 Dock 低电量/静音格用。对典型暗底
    /// 对比度 ≥7（数值/百分比仍由 `fg` 承担可读性）；对最坏亮底（Y=0.147）
    /// 约 2.2，只能作图形级提示 —— 这是饱和红色相对亮度的物理上限，
    /// 不靠把红色洗成近白来换数字（D2 验收口径，见单测）。
    pub danger: D2D1_COLOR_F,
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
    /// 新厚度档位（0–100，可带补间小数）；切换玻璃深浅时重新计算 veil alpha。
    thickness: f32,
}

impl Palette {
    /// 当前调色板是否为深字（`with_dark_text(true)` 之后 fg 很暗）。
    /// 材质分支用它区分白字/深字：例如通知面板的黑色 scrim 只该压在白字下面。
    pub fn is_dark_ink(&self) -> bool {
        color_luminance(self.fg) < 0.5
    }

    /// `glass`: 新白纱厚度档位 0–100（`glass_profile.thickness`，补间时可为小数）。
    /// 浅色 veil alpha = `0.30·m(glass)`，最低档仍有淡霜；深色真实 alpha 由
    /// `with_glass_dark(true)` 按旧口径重算。次级 token 的取值与适用对比度档位见模块头注。
    pub fn new(glass: f32, debug_alpha: bool) -> Self {
        let fg = oklch(0.966, 0.005, 258.3, 1.0);
        let thickness = if glass.is_nan() { 0.0 } else { glass.clamp(0.0, 100.0) };
        let veil_a = light_veil_alpha(thickness, false);
        Self {
            debug_alpha,
            fg,
            // 白纱：把限亮背板浅化（深壁纸上呈磨砂浅玻璃）。初版 D2 用黑纱把卡面
            // 压得近黑，用户反馈深色不好看，2026-12-15 翻白纱（浅玻璃+白字）。
            veil: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: veil_a },
            border: oklch(1.0, 0.0, 0.0, 0.10),
            shadow: D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.45 },
            track: D2D1_COLOR_F { a: 0.25, ..fg },
            // 0.95 而非 0.90：半透明填充合成到最坏底上仍能 ≥4.5:1（单测钉住）
            fill: D2D1_COLOR_F { a: 0.95, ..fg },
            // 0.85 → 0.92：最坏底纱 α=0 时 CR≈4.2，默认纱（玻璃 30 → α0.09）后 ≈4.9
            muted: oklch(0.92, 0.02, 261.1, 1.0),
            // 0.740/0.155 → 0.83/0.14：最坏底 CR≈3.0（图形/状态级），
            // 暗底上仍是醒目的橙（CR≈11.6 对黑）
            warn: oklch(0.83, 0.14, 60.0, 1.0),
            danger: oklch(0.75, 0.16, 24.0, 1.0),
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
            thickness,
        }
    }

    /// 文字深浅（外观页「文字颜色」选择，0.1.7 D 段修订三）：只翻墨色，
    /// 玻璃纱色/alpha 不动。深字 = 深墨全套 token（fg 0.24/muted 0.35/
    /// 深琥珀 warn/深红 danger/黑描边/浅气泡）；白字保持 `new()` 本体不动。
    /// 浅色玻璃越薄越接近壁纸原色，深墨在暗壁纸上的对比度不再有旧最坏底保证。
    /// 调用顺序：先 `with_dark_text` 再 `with_accent`（accent_mix 按墨色方向提亮）。
    pub fn with_dark_text(mut self, dark_text: bool) -> Self {
        if !dark_text {
            return self;
        }
        let fg = oklch(0.24, 0.02, 258.0, 1.0);
        self.fg = fg;
        self.muted = oklch(0.35, 0.02, 261.0, 1.0);
        self.warn = oklch(0.50, 0.17, 52.0, 1.0);
        self.danger = oklch(0.50, 0.19, 24.0, 1.0);
        self.border = oklch(0.0, 0.0, 0.0, 0.10);
        self.shadow = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.60 };
        self.track = D2D1_COLOR_F { a: 0.25, ..fg };
        self.fill = D2D1_COLOR_F { a: 0.95, ..fg };
        self.track12 = D2D1_COLOR_F { a: 0.12, ..fg };
        self.badge_bg = D2D1_COLOR_F { a: 0.07, ..fg };
        self.fg55 = D2D1_COLOR_F { a: 0.55, ..fg };
        self.badge_border = D2D1_COLOR_F { a: 0.24, ..fg };
        self.fg_soft = D2D1_COLOR_F { a: 0.06, ..fg };
        self.fg30 = D2D1_COLOR_F { a: 0.30, ..fg };
        self.fg44 = D2D1_COLOR_F { a: 0.44, ..fg };
        self.bubble_bg = D2D1_COLOR_F { r: 0.98, g: 0.98, b: 0.99, a: 0.94 };
        self.bubble_fg = fg;
        self
    }

    /// 玻璃深浅（外观页「卡片深浅」选择）：翻 veil 黑白并按当前厚度重算 alpha，
    /// 白墨与全部次级 token 不变。深=旧口径黑纱 `0.30·t/100`（恒等 Darken 限亮，
    /// t=0 仍全透）；浅=新刻度白纱 `0.30·m(t)`（最薄也带淡霜，随 Lift 强度一起变）。
    pub fn with_glass_dark(mut self, dark: bool) -> Self {
        let a = light_veil_alpha(self.thickness, dark);
        self.veil = if dark {
            D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a }
        } else {
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a }
        };
        self
    }

    /// 浅色主题（主界面「深色字」）：沿用已删除的旧 WebView 版 `card.html::__setTheme(false)` 的四个 token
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

    /// 按 config 的强调色覆盖 `--accent` / `--on-accent`（口径同已删除的旧 WebView 版 `card.html:paintOnAccent()`）：
    /// 只有「近白强调色」才把压在强调色上的字翻成深色，粉/蓝/绿一律白字。
    ///
    /// `accent_mix`（accent 66% + fg 34%，日历节日标签用）在混合后按墨色方向
    /// 步进提亮/压暗到图形级对比度 ≥3.0（步进上限 60%，保色相）：
    /// 白墨版以深色 `Darken` 限亮最坏底（Y≈0.147）为参照；深墨版以浅色全厚
    /// 旧 `Lift` 最暗底（Y≈0.4532）为参照。这两条只覆盖对应的材质档位：深色全档或
    /// 浅色全厚档；浅色薄档不在此保证内。方向由当前 fg 亮度决定，故须在
    /// `with_dark_text` 之后调用。
    pub fn with_accent(mut self, rgb: [u8; 3]) -> Self {
        self.accent = srgb8(rgb[0], rgb[1], rgb[2]);
        let base = D2D1_COLOR_F {
            r: self.accent.r * 0.66 + self.fg.r * 0.34,
            g: self.accent.g * 0.66 + self.fg.g * 0.34,
            b: self.accent.b * 0.66 + self.fg.b * 0.34,
            a: 1.0,
        };
        let white_ink = color_luminance(self.fg) > 0.5;
        let mut t = 0.0f32;
        let mut mix = base;
        while t < 0.60 {
            let y = color_luminance(mix);
            let ok = if white_ink {
                let worst_y = minicard_shell::composition::ADAPTIVE_WORST_BG_Y;
                y >= 3.0 * (worst_y + 0.05) - 0.05
            } else {
                let min_y = minicard_shell::composition::LIFT_MIN_BG_Y;
                y <= (min_y + 0.05) / 3.0 - 0.05
            };
            if ok {
                break;
            }
            t = (t + 0.05).min(0.60);
            mix = D2D1_COLOR_F {
                r: base.r + (self.fg.r - base.r) * t,
                g: base.g + (self.fg.g - base.g) * t,
                b: base.b + (self.fg.b - base.b) * t,
                a: 1.0,
            };
        }
        self.accent_mix = mix;
        let lum = relative_luminance([
            rgb[0] as f32 / 255.0,
            rgb[1] as f32 / 255.0,
            rgb[2] as f32 / 255.0,
        ]);
        self.on_accent = if lum > 0.72 {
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
        // 浅色主题是深字（已删除的旧 WebView 版 `card.html` 的 --fg 0.28），所有由 fg 派生出来的色也要跟着暗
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
        let p = Palette::new(30.0, false).with_accent([255, 0, 0]);
        assert!(p.accent_mix.r > p.accent_mix.b);
        assert!(p.accent_mix.r < 1.0);
    }

    fn approx(a: f32, b: f32, tol: f32, what: &str) {
        assert!((a - b).abs() <= tol, "{what}: got {a}, want {b} (tol {tol})");
    }

    /// 半透明色按 sRGB source-over 合成到给定底色，返回相对亮度。
    fn over(c: D2D1_COLOR_F, bg: [f32; 3]) -> f32 {
        relative_luminance([
            c.r * c.a + bg[0] * (1.0 - c.a),
            c.g * c.a + bg[1] * (1.0 - c.a),
            c.b * c.a + bg[2] * (1.0 - c.a),
        ])
    }

    /// 深色玻璃全档位：`Darken` 把纯白 underlay 限到 sRGB 107（Y≈0.147），
    /// 黑纱按旧口径 `0.30·t/100` 只会再压暗，因此白墨的旧最坏底保证在所有厚度都成立。
    /// 半透明 token 先按 source-over 合成到「107 × (1−α)」的实际上限底上再算。
    #[test]
    fn 深色最坏亮底逐token对比度全档保持旧保证() {
        let worst_y = minicard_shell::composition::ADAPTIVE_WORST_BG_Y;
        let worst_srgb = [0.42f32, 0.42, 0.42]; // 107/255
        assert!(
            (worst_y - relative_luminance(worst_srgb)).abs() < 0.01,
            "常量与 107 灰的亮度应对上"
        );
        for thickness in [0.0f32, 30.0, 50.0, 100.0] {
            let p = Palette::new(thickness, false).with_glass_dark(true);
            let a = minicard_core::glass::light_veil_alpha(thickness, true);
            approx(p.veil.a, a, 1e-6, "深色 veil alpha");
            let bg = [
                worst_srgb[0] * (1.0 - a),
                worst_srgb[1] * (1.0 - a),
                worst_srgb[2] * (1.0 - a),
            ];
            let floor = relative_luminance(bg);
            // 0.147 是台架标定近似值；实算 sRGB 0.42 亮度与它相差在 1e-3 内。
            assert!(floor <= worst_y + 1e-3);
            let vs = |y: f32| contrast_ratio(y, floor);
            assert!(vs(color_luminance(p.fg)) >= 4.5, "t={thickness} fg {}", vs(color_luminance(p.fg)));
            assert!(vs(over(p.fill, bg)) >= 4.5, "t={thickness} fill {}", vs(over(p.fill, bg)));
            // 旧测试还按未乘黑纱的最坏底 107 验 muted ≥4.2、warn/accent_mix ≥2.9；
            // 黑纱只降低底亮度，这些下限继续成立。
            assert!(vs(color_luminance(p.muted)) >= 4.2, "t={thickness} muted {}", vs(color_luminance(p.muted)));
            assert!(vs(color_luminance(p.warn)) >= 2.9, "t={thickness} warn {}", vs(color_luminance(p.warn)));
            assert!(contrast_ratio(color_luminance(p.danger), 0.0) >= 7.0, "danger 对黑");
            for acc in [[76, 154, 255], [180, 40, 40], [241, 151, 194]] {
                let pa = Palette::new(thickness, false).with_glass_dark(true).with_accent(acc);
                assert!(
                    vs(color_luminance(pa.accent_mix)) >= 2.9,
                    "t={thickness} accent {acc:?} 的 accent_mix CR={}",
                    vs(color_luminance(pa.accent_mix))
                );
            }
        }
    }

    /// 浅色白纱新刻度：0 档不是清透而是 4.5% 淡霜白，30 默认 12.15%，100 到 30%；
    /// veil 恒纯白 / 纯黑，且 `with_theme(false)` 历史入口不改已算好的 alpha。
    #[test]
    fn veil_按新厚度分层且浅色恒白深色旧口径() {
        for (t, want_a) in [
            (0.0f32, 0.045f32),
            (30.0, 0.1215),
            (50.0, 0.1725),
            (100.0, 0.30),
        ] {
            let p = Palette::new(t, false);
            assert_eq!((p.veil.r, p.veil.g, p.veil.b), (1.0, 1.0, 1.0), "浅色白纱必须纯白");
            approx(p.veil.a, want_a, 1e-6, &format!("浅色 t={t}"));
            let dark = Palette::new(t, false).with_glass_dark(true);
            assert_eq!((dark.veil.r, dark.veil.g, dark.veil.b), (0.0, 0.0, 0.0));
            approx(dark.veil.a, 0.30 * t / 100.0, 1e-6, &format!("深色 t={t}"));
        }
        assert_eq!(Palette::new(0.0, false).with_glass_dark(true).veil.a, 0.0);
        assert_eq!(
            Palette::new(30.0, false).with_theme(false).veil.a,
            Palette::new(30.0, false).veil.a,
            "历史 with_theme(false) 入口只能沿用已算好的 veil alpha"
        );
        // 0 档含霜但必须弱于默认/上端；中间补间单调变白。
        assert!(Palette::new(0.0, false).veil.a < Palette::new(30.0, false).veil.a);
        assert!(Palette::new(30.0, false).veil.a < Palette::new(100.0, false).veil.a);
        assert!(Palette::new(12.5, false).veil.a > Palette::new(12.0, false).veil.a);
    }

    #[test]
    fn glass_dark_切换黑白并重算深浅两套alpha() {
        let light = Palette::new(45.0, false);
        let dark = Palette::new(45.0, false).with_glass_dark(true);
        assert_eq!((dark.veil.r, dark.veil.g, dark.veil.b), (0.0, 0.0, 0.0));
        approx(dark.veil.a, 0.135, 1e-6, "深色 t45 旧公式");
        approx(light.veil.a, 0.30 * (0.15 + 0.85 * 0.45), 1e-6, "浅色 t45 新刻度");
        assert_ne!(dark.veil.a, light.veil.a, "同一厚度在深浅模式不再共享 alpha");
        // 墨色与次级 token 不随玻璃深浅变（两版都是白字）。
        assert_eq!(dark.fg.r, light.fg.r);
        assert_eq!(dark.muted.r, light.muted.r);
        // 翻回浅色必须恢复新口径，而不是沿用深色旧 alpha。
        let back = dark.with_glass_dark(false);
        assert_eq!((back.veil.r, back.veil.g, back.veil.b), (1.0, 1.0, 1.0));
        approx(back.veil.a, light.veil.a, 1e-6, "翻回浅色恢复新 alpha");
        // 文字颜色只翻墨色，不改白纱/黑纱的 RGB 或 alpha。
        let white_text = Palette::new(45.0, false).with_glass_dark(true);
        let dark_text = Palette::new(45.0, false).with_glass_dark(true).with_dark_text(true);
        assert_eq!((dark_text.veil.r, dark_text.veil.g, dark_text.veil.b), (0.0, 0.0, 0.0));
        assert_eq!(dark_text.veil.a, white_text.veil.a);
        assert!(dark_text.is_dark_ink());
    }

    /// 深字在浅玻璃上的对比度：只对 **全厚档 t=100（m=1，旧 `Lift` 最暗底 + 30% 白纱）**
    /// 保持旧结论；新刻度的薄档更接近壁纸本色，暗壁纸上深字不再有旧最坏底保证。
    #[test]
    fn 浅色深字对比度只对全厚旧lift承诺() {
        let ton = minicard_core::glass::lift_tone(1.0);
        let p = Palette::new(100.0, false).with_dark_text(true);
        approx(p.veil.a, 0.30, 1e-6, "全厚白纱 alpha");
        // 最暗底 = 纯黑 underlay 经旧 Lift 后，再被 30% 纯白 veil 覆盖。
        let floor_srgb = std::array::from_fn(|c| ton.off[c] * (1.0 - p.veil.a) + p.veil.a);
        let floor = relative_luminance(floor_srgb);
        assert!((floor - minicard_shell::composition::LIFT_MIN_BG_Y).abs() > 0.10,
            "全厚的新实际底含白纱，应比旧 α=0 地板亮（旧 Lift 最暗底仍由 core 冻结）");
        let vs = |y: f32| contrast_ratio(y, floor);
        assert!(vs(color_luminance(p.fg)) >= 4.5, "fg {}", vs(color_luminance(p.fg)));
        assert!(vs(over(p.fill, floor_srgb)) >= 4.5, "fill {}", vs(over(p.fill, floor_srgb)));
        assert!(vs(color_luminance(p.muted)) >= 3.5, "muted {}", vs(color_luminance(p.muted)));
        assert!(vs(color_luminance(p.warn)) >= 2.0, "warn {}", vs(color_luminance(p.warn)));
        assert!(contrast_ratio(color_luminance(p.danger), 1.0) >= 4.5, "danger 对白");
        for acc in [[76, 154, 255], [255, 40, 40], [241, 151, 194]] {
            let pa = Palette::new(100.0, false).with_dark_text(true).with_accent(acc);
            assert!(
                vs(color_luminance(pa.accent_mix)) >= 2.9,
                "accent {acc:?} accent_mix CR={}",
                vs(color_luminance(pa.accent_mix))
            );
        }
        // 薄档反例：t=0 在同样纯黑 underlay 上只剩淡霜，深字对比度明显低于旧保证。
        let thin = Palette::new(0.0, false).with_dark_text(true);
        let m = minicard_core::glass::frost_strength(0.0);
        let ton0 = minicard_core::glass::lift_tone(m);
        let thin_bg = std::array::from_fn(|c| ton0.off[c] * (1.0 - thin.veil.a) + thin.veil.a);
        let thin_cr = contrast_ratio(color_luminance(thin.fg), relative_luminance(thin_bg));
        assert!(thin_cr < 2.0, "薄档 t=0 暗壁纸深字不得伪装成仍有旧最坏底保证：CR={thin_cr}");
        // 白字在浅色最亮底（纯白 underlay，经全量 Lift + 30% 白纱）也按实际新材料如实记录：
        // 白墨浅玻璃本来就靠暗壁纸，亮壁纸不承诺正文可读；不为此把曲线钉回全亮上限。
        let white_ink = Palette::new(100.0, false);
        let bright_bg = std::array::from_fn(|c| (ton.amp[c] + ton.off[c]) * (1.0 - white_ink.veil.a) + white_ink.veil.a);
        let bright_cr = contrast_ratio(color_luminance(white_ink.fg), relative_luminance(bright_bg));
        assert!(bright_cr < 1.5, "全厚白墨在纯白壁纸的对比度应如实低于可读线：CR={bright_cr}");
    }

    #[test]
    fn with_alpha_multiplies_existing_alpha_and_preserves_rgb() {
        let c = D2D1_COLOR_F { r: 0.2, g: 0.4, b: 0.6, a: 0.5 };
        let half = with_alpha(c, 0.5);
        assert_eq!((half.r, half.g, half.b), (0.2, 0.4, 0.6));
        assert!((half.a - 0.25).abs() < 1e-7);
        let full = with_alpha(c, 1.0);
        assert_eq!(full.a, 0.5);
    }

    #[test]
    fn with_alpha_clamps_factor_to_unit_interval() {
        let c = D2D1_COLOR_F { r: 0.2, g: 0.4, b: 0.6, a: 0.8 };
        assert_eq!(with_alpha(c, -0.5).a, 0.0);
        assert_eq!(with_alpha(c, 0.0).a, 0.0);
        assert_eq!(with_alpha(c, 2.0).a, 0.8);
        assert!((with_alpha(c, 0.25).a - 0.2).abs() < 1e-7);
        // 原色本身的 alpha 不另行缩放，只乘传入的系数。
        let translucent = D2D1_COLOR_F { r: 0.1, g: 0.2, b: 0.3, a: 0.4 };
        assert!((with_alpha(translucent, 0.5).a - 0.2).abs() < 1e-7);
    }
}
