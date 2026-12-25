//! 玻璃体感刻度的唯一数值真源。
//!
//! 外观页的两个 0–100 档位在这里换算成实际材质参数：
//! - 模糊档位 → 高斯标准差 σ（DIP），低端细、上端仍能完全糊掉；
//! - 白纱厚度 → 霜白强度 m，同时驱动浅色 `Lift` 底层曲线与白色 veil 上层透明度；
//! - 深色玻璃的暖/暗门槛不在本模块重定标：veil 仍走旧厚度公式，合成器仍用 `Darken`。
//!
//! 这里只做纯计算，不碰 Windows API、不做 I/O；UI、调色板与合成器都从这里取公式。

use serde::{Deserialize, Serialize};

pub const GLASS_DEFAULT_THICKNESS: u8 = 30;
pub const GLASS_DEFAULT_BLUR: u8 = 30;
pub const FROST_MIN: f32 = 0.15;
pub const VEIL_ALPHA_MAX: f32 = 0.30;
pub const BLUR_SIGMA_MAX_DIP: f32 = 30.0;

/// 浅玻璃全量 `Lift` 曲线斜率（旧口径冻结值）：`C_out = amp·C + offset`。
pub const LIFT_AMPLITUDE: f32 = 0.12;
/// 浅玻璃 `Lift` 分通道冷白偏移（8 bit 口径；除 255 得归一化值）。
pub const LIFT_OFFSETS_8: [f32; 3] = [177.2, 179.8, 182.3];

fn clamp_unit_100(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 100.0)
    }
}

fn clamp_u8_100(value: i64) -> u8 {
    value.clamp(0, 100) as u8
}

/// 校准后的玻璃档位：`thickness` / `blur` 都是 0–100 的体感刻度，不是原始 σ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GlassProfile {
    pub thickness: u8,
    pub blur: u8,
}

impl Default for GlassProfile {
    fn default() -> Self {
        Self::new(GLASS_DEFAULT_THICKNESS, GLASS_DEFAULT_BLUR)
    }
}

impl GlassProfile {
    /// 构造时夹紧到 0–100；结构体字面量绕过构造时，读取方仍经 [`Self::clamped`] 规整。
    pub const fn new(thickness: u8, blur: u8) -> Self {
        Self {
            thickness: if thickness > 100 { 100 } else { thickness },
            blur: if blur > 100 { 100 } else { blur },
        }
    }

    pub const fn clamped(self) -> Self {
        Self::new(self.thickness, self.blur)
    }
}

impl<'de> Deserialize<'de> for GlassProfile {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawGlassProfile {
            #[serde(default = "default_thickness")]
            thickness: i64,
            #[serde(default = "default_blur")]
            blur: i64,
        }

        fn default_thickness() -> i64 {
            GLASS_DEFAULT_THICKNESS as i64
        }

        fn default_blur() -> i64 {
            GLASS_DEFAULT_BLUR as i64
        }

        let raw = RawGlassProfile::deserialize(deserializer)?;
        Ok(Self::new(
            clamp_u8_100(raw.thickness),
            clamp_u8_100(raw.blur),
        ))
    }
}

/// 霜白强度 `m(t) = 0.15 + 0.85 × clamp(t, 0, 100) / 100`。
///
/// 最低档仍保留 15% 的霜白底层强度，最高档精确等于旧全量 `Lift`。
pub fn frost_strength(thickness: f32) -> f32 {
    let t = clamp_unit_100(thickness);
    if t == 0.0 {
        FROST_MIN
    } else if t == 100.0 {
        1.0
    } else {
        FROST_MIN + (1.0 - FROST_MIN) * (t / 100.0)
    }
}

/// 上层 veil 的 alpha。
///
/// 浅色白纱：`0.30·m(t)`（0 档仍有约 4.5% 淡霜）；深色黑纱沿用旧口径
/// `0.30·t/100`（0 档精确为 0，不被淡霜起点带亮）。
pub fn light_veil_alpha(thickness: f32, dark: bool) -> f32 {
    if dark {
        VEIL_ALPHA_MAX * (clamp_unit_100(thickness) / 100.0)
    } else {
        VEIL_ALPHA_MAX * frost_strength(thickness)
    }
}

/// 模糊档位 → 高斯标准差（DIP）：`σ(s) = 2 × (4^(s/50) − 1)`。
///
/// 低档每走一档都有可感知的细粒度，50 为一般雾感，100 到达 30 DIP 的完全糊化上限。
pub fn blur_sigma_dip(strength: f32) -> f32 {
    let s = clamp_unit_100(strength);
    if s == 0.0 {
        return 0.0;
    }
    // 4^(s/50) = 2^(s/25)；25/50/75/100 处分别精确落在 2/4/8/16。
    2.0 * ((s / 25.0).exp2() - 1.0)
}

/// 浅色 `Lift` 曲线的三层参数（GammaTransfer 与 ColorMatrix 兜底共用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiftTone {
    pub amp: [f32; 3],
    pub exp: f32,
    pub off: [f32; 3],
}

/// 按霜白强度生成浅色 `Lift` 曲线参数。
///
/// `C_out = amp(m)·C_in + offset(m)`：
/// - `amp(m) = 1 − m·(1 − 0.12)`，强度降低时斜率回到 1（更接近壁纸原色）；
/// - `offset(m) = m × LIFT_OFFSETS_8[c] / 255`；
/// - `m=1` 精确等于旧全量 `Lift` 冻结常量；指数始终为 1。
pub fn lift_tone(frost_strength_value: f32) -> LiftTone {
    let m = if frost_strength_value.is_nan() {
        FROST_MIN
    } else {
        frost_strength_value.clamp(FROST_MIN, 1.0)
    };
    if m == 1.0 {
        return LiftTone {
            amp: [LIFT_AMPLITUDE; 3],
            exp: 1.0,
            off: [
                LIFT_OFFSETS_8[0] / 255.0,
                LIFT_OFFSETS_8[1] / 255.0,
                LIFT_OFFSETS_8[2] / 255.0,
            ],
        };
    }
    let amp = 1.0 - m * (1.0 - LIFT_AMPLITUDE);
    LiftTone {
        amp: [amp; 3],
        exp: 1.0,
        off: [
            m * LIFT_OFFSETS_8[0] / 255.0,
            m * LIFT_OFFSETS_8[1] / 255.0,
            m * LIFT_OFFSETS_8[2] / 255.0,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32, what: &str) {
        assert!(
            (a - b).abs() <= tol,
            "{what}: got {a}, want {b} (tol {tol})"
        );
    }

    #[test]
    fn blur_sigma_matches_calibration_anchors() {
        for (s, want) in [
            (0.0, 0.0),
            (5.0, 0.297_4),
            (10.0, 0.639_0),
            (25.0, 2.0),
            (30.0, 2.594_8),
            (50.0, 6.0),
            (75.0, 14.0),
            (100.0, 30.0),
        ] {
            close(blur_sigma_dip(s), want, 1e-4, &format!("σ({s})"));
        }
    }

    #[test]
    fn blur_sigma_is_strictly_increasing_and_clamped() {
        let mut prev = blur_sigma_dip(0.0);
        for s in 1..=100 {
            let cur = blur_sigma_dip(s as f32);
            assert!(cur > prev, "σ({s}) 必须严格大于 σ({})", s - 1);
            prev = cur;
        }
        assert_eq!(blur_sigma_dip(-20.0), 0.0);
        assert_eq!(blur_sigma_dip(100.0), BLUR_SIGMA_MAX_DIP);
        assert_eq!(blur_sigma_dip(250.0), BLUR_SIGMA_MAX_DIP);
        assert_eq!(blur_sigma_dip(f32::NAN), 0.0);
        assert_eq!(blur_sigma_dip(f32::INFINITY), BLUR_SIGMA_MAX_DIP);
    }

    #[test]
    fn frost_and_veil_alpha_match_anchors() {
        for (t, m) in [(0.0, 0.15), (30.0, 0.405), (50.0, 0.575), (100.0, 1.0)] {
            close(frost_strength(t), m, 1e-6, &format!("m({t})"));
            close(
                light_veil_alpha(t, false),
                0.30 * m,
                1e-6,
                &format!("浅色 α({t})"),
            );
            close(
                light_veil_alpha(t, true),
                0.30 * t / 100.0,
                1e-6,
                &format!("深色 α({t})"),
            );
        }
        assert_eq!(frost_strength(-10.0), FROST_MIN);
        assert_eq!(frost_strength(400.0), 1.0);
        assert_eq!(
            light_veil_alpha(0.0, true),
            0.0,
            "深色 0 档必须仍是全透黑纱"
        );
        assert!(light_veil_alpha(0.0, false) > 0.04);
        close(light_veil_alpha(30.0, false), 0.1215, 1e-6, "默认浅色霜白");
        close(light_veil_alpha(30.0, true), 0.09, 1e-6, "默认深色旧口径");
        assert!((light_veil_alpha(30.0, false) - light_veil_alpha(30.0, true)).abs() > 0.03);
    }

    #[test]
    fn frost_strength_is_monotonic_over_0_to_100() {
        let mut prev = frost_strength(0.0);
        for t in 1..=100 {
            let cur = frost_strength(t as f32);
            assert!(cur > prev, "m({t}) 必须严格递增");
            prev = cur;
        }
        for dark in [false, true] {
            let mut prev = light_veil_alpha(0.0, dark);
            for t in 1..=100 {
                let cur = light_veil_alpha(t as f32, dark);
                assert!(cur > prev, "dark={dark} α({t}) 必须严格递增");
                prev = cur;
            }
        }
    }

    #[test]
    fn lift_tone_full_frost_is_frozen_legacy_curve() {
        let t = lift_tone(1.0);
        assert_eq!(t.amp, [0.12; 3]);
        assert_eq!(t.exp, 1.0);
        assert_eq!(
            t.off,
            [
                LIFT_OFFSETS_8[0] / 255.0,
                LIFT_OFFSETS_8[1] / 255.0,
                LIFT_OFFSETS_8[2] / 255.0,
            ]
        );
        assert_eq!(lift_tone(frost_strength(100.0)), t);
    }

    #[test]
    fn lift_tone_scales_slope_and_each_cold_channel_offset() {
        for (thickness, m) in [(0.0, 0.15), (30.0, 0.405), (50.0, 0.575), (100.0, 1.0)] {
            let t = lift_tone(frost_strength(thickness));
            let want_amp = 1.0 - m * (1.0 - 0.12);
            close(t.amp[0], want_amp, 1e-6, "amp");
            assert_eq!(t.amp, [t.amp[0]; 3]);
            assert_eq!(t.exp, 1.0);
            for c in 0..3 {
                close(
                    t.off[c],
                    m * LIFT_OFFSETS_8[c] / 255.0,
                    1e-6,
                    &format!("offset[{c}] @ m={m}"),
                );
            }
            // 冷白偏移保持 B>G>R；最低档也至少有少量霜白。
            assert!(t.off[2] > t.off[1] && t.off[1] > t.off[0]);
        }
        let min = lift_tone(FROST_MIN);
        close(min.amp[0], 0.868, 1e-6, "m=0.15 amp");
        close(
            min.off[0],
            0.15 * LIFT_OFFSETS_8[0] / 255.0,
            1e-6,
            "m=0.15 off R",
        );
        // 输入越界时夹到标定边界，不出现负偏移或过度放大斜率。
        assert_eq!(lift_tone(-2.0), min);
        assert_eq!(lift_tone(3.0), lift_tone(1.0));
    }

    #[test]
    fn glass_profile_default_clamps_and_roundtrips() {
        assert_eq!(
            GlassProfile::default(),
            GlassProfile {
                thickness: 30,
                blur: 30
            }
        );
        assert_eq!(
            GlassProfile::new(255, 120),
            GlassProfile {
                thickness: 100,
                blur: 100
            }
        );
        let mut p = GlassProfile {
            thickness: 180,
            blur: 240,
        };
        assert_eq!(
            p.clamped(),
            GlassProfile {
                thickness: 100,
                blur: 100
            }
        );
        p = GlassProfile {
            thickness: 12,
            blur: 64,
        };
        let text = toml::to_string(&p).unwrap();
        assert_eq!(toml::from_str::<GlassProfile>(&text).unwrap(), p);
        let high: GlassProfile = toml::from_str("thickness = 250\nblur = 101").unwrap();
        assert_eq!(
            high,
            GlassProfile {
                thickness: 100,
                blur: 100
            }
        );
        let low: GlassProfile = toml::from_str("thickness = -8\nblur = 0").unwrap();
        assert_eq!(
            low,
            GlassProfile {
                thickness: 0,
                blur: 0
            }
        );
    }
}
