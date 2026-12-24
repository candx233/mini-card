//! 颜色：CSS `oklch()` → sRGB，以及卡片调色板（fg / 白纱 / 描边 / 拖拽影 / 条）。
//!
//! 0.1.7 D2 起产品路径只有一套调色板：墨色深浅（`with_dark_text`）与玻璃深浅
//! （`with_glass_dark`）各自独立可选。修订八起背板只跟玻璃深浅走：浅玻璃统一
//! WUC `Lift`（最暗底 Y≈0.4532），深玻璃 `Darken`；文字颜色只换墨色。
//! 下文「白纱/白字」段落是 D 段历史口径，读时以 `composition.rs` 的 `Lift` 常量为准。
//! 背板由 GammaTransfer 压顶（每通道 ≤0.42），白纱再把卡面浅化——在深色壁纸上
//! 是磨砂浅玻璃、在亮壁纸上是中灰玻璃。代价：纱越厚（α 越大）白字最坏对比度
//! 越低（玻璃=100 时对纯白 underlay 约 2.65:1），这是用户取舍的观感优先口径，
//! 单测按「纱 α=0 时曲线保 ≥4.5」钉住下限、另钉玻璃=100 的最坏地板。
//! 背板最坏亮度是纯白 underlay 经 GammaTransfer(A=0.42) 后的 Y≈0.147
//! （`minicard_shell::composition::ADAPTIVE_WORST_BG_Y`，D0 台架实测），
//! 本模块单测按这个最坏底逐 token 验对比度；`with_theme(false)` 仅剩探针
//! `--theme-light` 与旧测试在用（产品不再调用，见 D3）。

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
    /// 白纱：纯白低透明度（`glass_alpha` 映射），把限亮背板浅化成磨砂玻璃。
    /// 注意它会抬高最坏底亮度、压低白字对比度（α=0.30 时纯白 underlay 下
    /// fg 约 2.65:1）——观感取舍见模块头注，曲线保底在纱 α=0。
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
}

impl Palette {
    /// 当前调色板是否为深字（`with_dark_text(true)` 之后 fg 很暗）。
    /// 材质分支用它区分白字/深字：例如通知面板的黑色 scrim 只该压在白字下面。
    pub fn is_dark_ink(&self) -> bool {
        color_luminance(self.fg) < 0.5
    }

    /// glass: 0..100（config 的 glass_alpha）→ 白纱 alpha 0..0.30；
    /// blur 走固定 token。次级 token（muted/warn/fill）在最坏亮底
    /// （Y≈0.147、纱 α=0）下于单测里逐个验过，取值见下方各行注释。
    pub fn new(glass: f32, debug_alpha: bool) -> Self {
        let fg = oklch(0.966, 0.005, 258.3, 1.0);
        let veil_a = (glass.clamp(0.0, 100.0) / 100.0 * 0.30).clamp(0.0, 0.30);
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
        }
    }

    /// 文字深浅（外观页「文字颜色」选择，0.1.7 D 段修订三）：只翻墨色，
    /// 玻璃纱色/alpha 不动。深字 = 深墨全套 token（fg 0.24/muted 0.35/
    /// 深琥珀 warn/深红 danger/黑描边/浅气泡），对浅玻璃最暗底
    /// （Y≈0.6655，修订六）fg 对比度 ≈11.2；白字保持 `new()` 本体不动。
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

    /// 玻璃深浅（外观页「卡片深浅」选择，0.1.7 D 段修订）：只翻 veil 黑白，
    /// 白墨与全部次级 token 不变。深=黑纱压暗（暗壁纸上近黑玻璃，曲线保底
    /// 对比度全程成立）；浅=白纱浅化（磨砂浅玻璃，白字对比度随纱厚下降，
    /// 口径见模块头注）。alpha 保留（来自 `glass_alpha`）。
    pub fn with_glass_dark(mut self, dark: bool) -> Self {
        let a = self.veil.a;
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
    /// 白墨版往 fg 提亮到限亮最坏底（Y≈0.147）可读；深墨版往 fg 压暗到
    /// 浅玻璃最暗底（Y≈0.4532，修订八）可读。方向由当前 fg 亮度决定，故须在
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

    /// 最坏亮底（纯白 underlay 经 A=0.42 曲线后 sRGB 107、Y≈0.147，纱 α=0）
    /// 之上的逐 token 对比度。半透明 token 先按 source-over 合成到该底上再算。
    /// 目标口径（D2 定的对比度目标）：
    /// fg/fill ≥4.5（正文级，纱 α=0 时由曲线保证），muted ≥4.2，
    /// warn/accent_mix/danger ≥图形级（饱和色在中灰底上的物理上限，典型暗底另验）。
    /// 白纱 α>0 时白字对比度下降是已声明取舍（见模块头注与下方地板断言）。
    #[test]
    fn 最坏亮底逐token对比度达标() {
        let worst_y = minicard_shell::composition::ADAPTIVE_WORST_BG_Y;
        let worst_srgb = [0.42f32, 0.42, 0.42]; // 107/255
        assert!(
            (worst_y - relative_luminance(worst_srgb)).abs() < 0.01,
            "常量与 107 灰的亮度应对上"
        );
        // 半透明色合成到最坏底（sRGB 空间 source-over，与 D2D 8bit 面同口径）
        let over = |c: D2D1_COLOR_F, bg: [f32; 3]| -> f32 {
            let rgb = [
                c.r * c.a + bg[0] * (1.0 - c.a),
                c.g * c.a + bg[1] * (1.0 - c.a),
                c.b * c.a + bg[2] * (1.0 - c.a),
            ];
            relative_luminance(rgb)
        };
        let vs = |y: f32| contrast_ratio(y, worst_y);
        let p = Palette::new(0.0, false);
        assert!(vs(color_luminance(p.fg)) >= 4.5, "fg {} ", vs(color_luminance(p.fg)));
        assert!(vs(over(p.fill, worst_srgb)) >= 4.5, "fill {}", vs(over(p.fill, worst_srgb)));
        assert!(vs(color_luminance(p.muted)) >= 4.2, "muted {}", vs(color_luminance(p.muted)));
        // 白纱把最坏底浅化（玻璃 30 → α=0.09 白纱盖在 107 灰上）：muted 还剩约 3.5。
        // 这是用户取舍的观感优先口径（浅玻璃+白字）：保证只在纱 α=0 由曲线承担，
        // 纱越厚对比度越低；玻璃=100（α=0.30）时 fg 对纯白 underlay 约 2.65:1，
        // 下方钉住这条地板防止日后无声地再滑下去。
        let veiled_bg = [
            worst_srgb[0] * (1.0 - 0.09) + 0.09,
            worst_srgb[1] * (1.0 - 0.09) + 0.09,
            worst_srgb[2] * (1.0 - 0.09) + 0.09,
        ];
        assert!(
            contrast_ratio(color_luminance(p.muted), relative_luminance(veiled_bg)) >= 3.4,
            "默认白纱下 muted 约 3.5（观感取舍地板）"
        );
        let frosted_bg = [
            worst_srgb[0] * (1.0 - 0.30) + 0.30,
            worst_srgb[1] * (1.0 - 0.30) + 0.30,
            worst_srgb[2] * (1.0 - 0.30) + 0.30,
        ];
        assert!(
            contrast_ratio(color_luminance(p.fg), relative_luminance(frosted_bg)) >= 2.5,
            "玻璃=100 白纱全开时 fg 最坏应 ≥2.5（用户取舍地板）"
        );
        assert!(vs(color_luminance(p.warn)) >= 2.9, "warn {}", vs(color_luminance(p.warn)));
        // danger 在典型暗底（黑）上是正文级告警；见字段注释的口径
        assert!(contrast_ratio(color_luminance(p.danger), 0.0) >= 7.0, "danger 对黑");
        // accent_mix：默认蓝与暗红两种 accent 都被提到图形线以上
        for acc in [[76, 154, 255], [180, 40, 40], [241, 151, 194]] {
            let pa = Palette::new(0.0, false).with_accent(acc);
            assert!(
                vs(color_luminance(pa.accent_mix)) >= 2.9,
                "accent {acc:?} 的 accent_mix CR={}",
                vs(color_luminance(pa.accent_mix))
            );
        }
    }

    #[test]
    fn veil_恒白且只浅化() {
        let p = Palette::new(30.0, false);
        assert_eq!((p.veil.r, p.veil.g, p.veil.b), (1.0, 1.0, 1.0), "白纱必须纯白");
        assert!(p.veil.a > 0.08 && p.veil.a < 0.10, "玻璃30 → α0.09，实际 {}", p.veil.a);
        assert_eq!(Palette::new(0.0, false).veil.a, 0.0);
    }

    #[test]
    fn glass_dark_只翻veil黑白且保留alpha() {
        let light = Palette::new(45.0, false);
        let dark = Palette::new(45.0, false).with_glass_dark(true);
        assert_eq!((dark.veil.r, dark.veil.g, dark.veil.b), (0.0, 0.0, 0.0));
        assert_eq!(dark.veil.a, light.veil.a, "深浅切换不许改玻璃厚度");
        // 白墨与次级 token 不随深浅变（两版都是白字）
        assert_eq!(dark.fg.r, light.fg.r);
        assert_eq!(dark.muted.r, light.muted.r);
        let back = dark.with_glass_dark(false);
        assert_eq!((back.veil.r, back.veil.g, back.veil.b), (1.0, 1.0, 1.0));
    }

    /// 深字版对浅玻璃最暗底（纯黑 underlay、纱 α=0 → RGB≈(177,180,182)，
    /// Y≈0.4532）：fg/fill ≥4.5，muted ≥3.5，warn/danger/accent_mix ≥图形级，
    /// danger 对纯白底另验 ≥4.5。veil 不随文字翻转（深浅由玻璃档决定）。
    #[test]
    fn 深字最坏底对比度达标() {
        let min_y = minicard_shell::composition::LIFT_MIN_BG_Y;
        let offs = minicard_shell::composition::LIFT_OFFSETS_8;
        let floor_srgb = [offs[0] / 255.0, offs[1] / 255.0, offs[2] / 255.0];
        assert!((min_y - relative_luminance(floor_srgb)).abs() < 0.01);
        let over = |c: D2D1_COLOR_F| -> f32 {
            let rgb = [
                c.r * c.a + floor_srgb[0] * (1.0 - c.a),
                c.g * c.a + floor_srgb[1] * (1.0 - c.a),
                c.b * c.a + floor_srgb[2] * (1.0 - c.a),
            ];
            relative_luminance(rgb)
        };
        let vs = |y: f32| contrast_ratio(y, min_y);
        let p = Palette::new(0.0, false).with_dark_text(true);
        assert!(vs(color_luminance(p.fg)) >= 4.5, "fg {}", vs(color_luminance(p.fg)));
        assert!(vs(over(p.fill)) >= 4.5, "fill {}", vs(over(p.fill)));
        assert!(vs(color_luminance(p.muted)) >= 3.5, "muted {}", vs(color_luminance(p.muted)));
        assert!(vs(color_luminance(p.warn)) >= 2.0, "warn {}", vs(color_luminance(p.warn)));
        assert!(contrast_ratio(color_luminance(p.danger), 1.0) >= 4.5, "danger 对白");
        for acc in [[76, 154, 255], [255, 40, 40], [241, 151, 194]] {
            let pa = Palette::new(0.0, false).with_dark_text(true).with_accent(acc);
            assert!(
                vs(color_luminance(pa.accent_mix)) >= 2.9,
                "accent {acc:?} accent_mix CR={}",
                vs(color_luminance(pa.accent_mix))
            );
        }
        // 文字翻转不碰 veil：玻璃档（黑纱）保持，alpha 保持
        let g = Palette::new(45.0, false).with_glass_dark(true).with_dark_text(true);
        assert_eq!((g.veil.r, g.veil.g, g.veil.b), (0.0, 0.0, 0.0));
        assert!(g.veil.a > 0.13 && g.veil.a < 0.14, "α 应为玻璃45→0.135，实际 {}", g.veil.a);
        // 浅玻璃最暗底上的深字对比度（修订八口径）：正文 ≥7.0:1、次级 ≥5.0:1。
        assert!(vs(color_luminance(p.fg)) >= 7.0, "fg on Light {}", vs(color_luminance(p.fg)));
        assert!(vs(color_luminance(p.muted)) >= 5.0, "muted on Light {}", vs(color_luminance(p.muted)));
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
