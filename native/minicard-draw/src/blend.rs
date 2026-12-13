//! [S3 混合] 覆盖率 → 像素的曲线：Skia `SkMaskGamma`，按笔色亮度的 3-bit 桶取 8 张表。
//!
//! 2026-12-11 S1 已定：`dst = 1 − src`，`contrast = 1.0 × srgb_decode(dst)`，
//! 表输出 u8；再按笔色（含 alpha）预乘成 256 项 BGRA 查色表。
//! 证据：本地台账 `.engineering/font-render-20261211/s1/S1-RESULT.md`（不入库）。
//!
//! 公式与 Rune `rune-text/src/raster/windows/skia_gamma.rs` 逐行一致；`srgb_encode` /
//! `srgb_decode` 的分段口径与 Rune 该文件自带测试里对 `rune_core::color` 的逐位断言相同
//! （见本文件测试 `srgb_transfer_matches_rune_core_bit_for_bit`）。
//!
//! 本文件由 S3 负责人实现；`text.rs` 的接线由 lead 做。
//!
//! 全是纯函数、不带缓存：同一个桶的表只依赖桶号；S5（`quant.rs`）按
//! `(笔色, alpha, opacity)` 缓存预乘表即可，这里不重复做缓存。

/// Chromium 在 Windows 上配置给 Skia 的 `SK_GAMMA_CONTRAST`。
const CONTRAST: f32 = 1.0;

/// 笔色的 3-bit 亮度桶（0–7），与 Skia/Rune 同口径：8-bit sRGB 的整数 Rec.709 亮度取高 3 位。
///
/// 整数权重和为 256（0.2126×256≈54.4、0.7152×256≈183.1、0.0722×256≈18.5），
/// 所以 `[255,255,255] → 7`、`[0,0,0] → 0`。与 Rune 一样，alpha 不参与。
pub fn bucket(rgb: [u8; 3]) -> u8 {
    let lum = (rgb[0] as u32 * 54 + rgb[1] as u32 * 183 + rgb[2] as u32 * 19) >> 8;
    (lum >> 5) as u8
}

/// 某个亮度桶的 256 项覆盖率表（u8 → u8），即 `SkTMaskGamma_build_correcting_lut`。
///
/// 返回的 `table[i]` 是「在编码 sRGB 表面上做 src-over，才能得到线性光混合外观」的
/// 覆盖率：`dst = 1 − src` 是 Skia 对背景的猜测，`contrast` 随文字接近白色收敛到 0。
/// `bucket` 超出 0–7 时按 Rune 的 `& 7` 语义回绕（`bucket()` 只会给出 0–7）。
pub fn table(bucket: u8) -> [u8; 256] {
    let src = scale255(bucket) as f32 / 255.0;
    let dst = 1.0 - src;
    let (lin_src, lin_dst) = (srgb_decode(src), srgb_decode(dst));
    // 文字越接近白色，对比度补偿越弱；黑字（dst≈1）拿到满补偿。
    let contrast = CONTRAST * lin_dst;
    std::array::from_fn(|i| {
        let raw = i as f32 / 255.0;
        let a = raw + (1.0 - raw) * contrast * raw;
        let v = if (src - dst).abs() < 1.0 / 256.0 {
            a
        } else {
            // 线性光混完（这就是想要的外观），再按编码 sRGB 的反函数折算回
            // 「编码空间里该用多少覆盖率」——GPU/D2D 的混合发生在编码空间。
            let out = srgb_encode(lin_src * a + (1.0 - a) * lin_dst);
            (out - dst) / (src - dst)
        };
        // 与 Rune 逐位一致：round(255·v)，round-half-up，再 clamp 到字节。
        quantize_u8(255.0 * v) as u8
    })
}

/// 某笔色（straight RGBA）的 256 项预乘 BGRA 表；`opacity` 与 alpha 一起折进去。
///
/// `pm[i]` 是覆盖率 `i` 对应的、已预乘的 `DXGI_FORMAT_B8G8R8A8_UNORM` 像素，
/// 内存字节序 `B, G, R, A`，按 Windows 小端打包成
/// `B | G << 8 | R << 16 | A << 24`。直接喂给 D2D 的预乘位图。
///
/// 覆盖率、alpha、opacity 与笔色在浮点里一次乘完，每个通道只取整一次，
/// 不经过「覆盖率 u8 → 再乘 alpha → 再乘颜色」的二道量化。`opacity` 夹在 0–1。
pub fn premul_table(rgba: [u8; 4], opacity: f32) -> [u32; 256] {
    let cov = table(bucket([rgba[0], rgba[1], rgba[2]]));
    let alpha_scale = rgba[3] as f32 / 255.0 * opacity.clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        // 0–255 单位的混合 alpha（覆盖率 × 笔色 alpha × opacity）；取整只在这里发生。
        let a = cov[i] as f32 * alpha_scale;
        let b = quantize_u8(rgba[2] as f32 * a / 255.0);
        let g = quantize_u8(rgba[1] as f32 * a / 255.0);
        let r = quantize_u8(rgba[0] as f32 * a / 255.0);
        let alpha = quantize_u8(a);
        b | (g << 8) | (r << 16) | (alpha << 24)
    })
}

/// 线性光 → sRGB 编码，分段函数；与 `rune_core::color::srgb_encode` 同口径
/// （Rune `skia_gamma.rs` 的测试对 0–255 全字节逐位断言过）。
fn srgb_encode(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB 编码 → 线性光，分段函数；与 `rune_core::color::srgb_decode` 同口径。
fn srgb_decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// 3-bit 桶展宽到字节：`sk_t_scale255<3>`，把 3 个 bit 重复拼回去（0→0、1→36、…、7→255）。
fn scale255(bucket: u8) -> u32 {
    let base = (bucket as u32 & 7) << 5;
    base | base >> 3 | base >> 6
}

/// `round(clamp(v, 0, 255))`，取整规则与 Rune 相同：`floor(v + 0.5)`（round-half-up）。
fn quantize_u8(v: f32) -> u32 {
    (v.clamp(0.0, 255.0) + 0.5).floor() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Rune `skia_gamma.rs` 的独立转写：测试里用同一公式再算一遍，不跨 crate 依赖 ----

    /// Rune `skia_gamma.rs` 测试断言与 `rune_core::color::srgb_decode` 逐位相等的分段式。
    fn rune_decode(v: f32) -> f32 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Rune `skia_gamma.rs` 测试断言与 `rune_core::color::srgb_encode` 逐位相等的分段式。
    fn rune_encode(v: f32) -> f32 {
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    }

    /// Rune `skia_gamma.rs::table` 的逐行转写（只差变量名与结构）。
    fn rune_table(bucket: u8) -> [u8; 256] {
        const RUNE_CONTRAST: f32 = 1.0;
        let base = (bucket as u32 & 7) << 5;
        let src = (base | base >> 3 | base >> 6) as f32 / 255.0;
        let dst = 1.0 - src;
        let (lin_src, lin_dst) = (rune_decode(src), rune_decode(dst));
        let contrast = RUNE_CONTRAST * lin_dst;
        std::array::from_fn(|i| {
            let raw = i as f32 / 255.0;
            let a = raw + (1.0 - raw) * contrast * raw;
            let v = if (src - dst).abs() < 1.0 / 256.0 {
                a
            } else {
                let out = rune_encode(lin_src * a + (1.0 - a) * lin_dst);
                (out - dst) / (src - dst)
            };
            (255.0 * v + 0.5).floor().clamp(0.0, 255.0) as u8
        })
    }

    #[test]
    fn srgb_transfer_matches_rune_core_bit_for_bit() {
        for v in 0..=255u8 {
            let x = v as f32 / 255.0;
            assert_eq!(
                srgb_decode(x).to_bits(),
                rune_decode(x).to_bits(),
                "decode byte {v}"
            );
            assert_eq!(
                srgb_encode(x).to_bits(),
                rune_encode(x).to_bits(),
                "encode byte {v}"
            );
        }
        for x in [
            0.0, 0.0031307, 0.0031308, 0.0031309, 0.04044, 0.04045, 0.04046, 0.5, 1.0,
        ] {
            assert_eq!(
                srgb_decode(x).to_bits(),
                rune_decode(x).to_bits(),
                "decode {x}"
            );
            assert_eq!(
                srgb_encode(x).to_bits(),
                rune_encode(x).to_bits(),
                "encode {x}"
            );
        }
        // Rec.709 整数权重和为 256（与 Rune 测试同一条不变量）。
        assert_eq!(54 + 183 + 19, 256);
    }

    /// 8 个桶 × 256 项，与 Rune `skia_gamma.rs::table` 的转写逐项相等。
    #[test]
    fn tables_match_rune_skia_gamma_entry_for_entry() {
        for bucket in 0..=7u8 {
            assert_eq!(table(bucket), rune_table(bucket), "bucket {bucket}");
        }
    }

    #[test]
    fn bucket_matches_skia_and_s1_samples() {
        assert_eq!(bucket([0, 0, 0]), 0);
        assert_eq!(bucket([255, 255, 255]), 7);
        // S1 实测：`#4F5865` on `#F7F8FA` 走 bucket 2。
        assert_eq!(bucket([0x4F, 0x58, 0x65]), 2);
        // 中间灰：luma 128 → 128 >> 5 = 4。
        assert_eq!(bucket([128, 128, 128]), 4);
        // 桶边界：luma 95 属 bucket 2，96 属 bucket 3。
        assert_eq!(bucket([95, 95, 95]), 2);
        assert_eq!(bucket([96, 96, 96]), 3);
        // 权重序：红 54→1、绿 183→5、蓝 19→0。
        assert_eq!(bucket([255, 0, 0]), 1);
        assert_eq!(bucket([0, 255, 0]), 5);
        assert_eq!(bucket([0, 0, 255]), 0);
    }

    #[test]
    fn table_endpoints_and_monotonic_for_all_buckets() {
        for bucket in 0..=7u8 {
            let t = table(bucket);
            assert_eq!(t[0], 0, "bucket {bucket}: 覆盖率 0 必须是 0");
            assert_eq!(t[255], 255, "bucket {bucket}: 覆盖率 255 必须是 255");
            assert!(
                t.windows(2).all(|w| w[0] <= w[1]),
                "bucket {bucket}: 表必须单调不减"
            );
        }
        // Rune 的 scale255 对桶号 & 7：越界桶按回绕处理。
        assert_eq!(table(8), table(0));
        assert_eq!(table(255), table(7));
    }

    /// `table(0)[128]` 手算（f32 口径，与 Rune 相同）：
    /// - bucket 0 → `scale255 = 0`，`src = 0`、`dst = 1`、`lin_src = 0`、`lin_dst = 1`、
    ///   `contrast = 1×1 = 1`；
    /// - `i = 128`：`raw = 128/255 ≈ 0.5019608`，
    ///   `a1 = raw + (1−raw)·1·raw = 2raw − raw² ≈ 0.7519569`，`1 − a1 ≈ 0.2480431`；
    /// - `out = srgb_encode(0.2480431) = 1.055·0.2480431^(1/2.4) − 0.055 ≈ 0.5351631`；
    /// - `v = (out − dst)/(src − dst) = (0.5351631 − 1)/(0 − 1) ≈ 0.4648369`；
    /// - `floor(255·v + 0.5) = floor(119.0334) = 119`。
    #[test]
    fn table_bucket0_mid_coverage_is_hand_computed_119() {
        assert_eq!(table(0)[128], 119);
    }

    /// 白字桶（`dst = 0`）没有对比度补偿：`a1 = raw`，
    /// `table[i] = round(255·srgb_encode(i/255))`。`i = 128` 时
    /// `srgb_encode(128/255) ≈ 0.7367447`，`255× ≈ 187.87` → `floor(188.37) = 188`。
    #[test]
    fn table_bucket7_mid_coverage_is_plain_srgb_encode() {
        assert_eq!(table(7)[128], 188);
    }

    /// alpha=255、opacity=1：A 通道就是覆盖率表；全覆时 A = 表示色 alpha，颜色原样。
    /// 通道值用整数精确期望 `(fill·cov + 127)/255`（cov 为整数时与 round-half-up 等价）。
    #[test]
    fn premul_opaque_full_alpha_is_premultiplied_bgra() {
        let fill = [0x4F, 0x58, 0x65, 255];
        let pm = premul_table(fill, 1.0);
        let t = table(bucket([0x4F, 0x58, 0x65]));

        // 全覆 + 不透明：A = rgba[3] = 255，BGRA 即表示色。
        assert_eq!(
            pm[255],
            (255u32 << 24) | (0x4Fu32 << 16) | (0x58u32 << 8) | 0x65
        );
        assert_eq!(pm[255] >> 24, 255);

        for i in 0..256 {
            let px = pm[i];
            let (b, g, r, a) = (
                px as u8,
                (px >> 8) as u8,
                (px >> 16) as u8,
                (px >> 24) as u8,
            );
            assert_eq!(a, t[i], "coverage {i}: A 应等于覆盖率表值");
            assert_eq!(
                b,
                ((0x65u32 * t[i] as u32 + 127) / 255) as u8,
                "coverage {i}: B"
            );
            assert_eq!(
                g,
                ((0x58u32 * t[i] as u32 + 127) / 255) as u8,
                "coverage {i}: G"
            );
            assert_eq!(
                r,
                ((0x4Fu32 * t[i] as u32 + 127) / 255) as u8,
                "coverage {i}: R"
            );
            // 预乘位图要求 RGB ≤ A。
            assert!(b <= a && g <= a && r <= a, "coverage {i}: 未预乘");
        }
    }

    #[test]
    fn premul_zero_alpha_or_zero_opacity_is_fully_transparent() {
        assert!(premul_table([0x4F, 0x58, 0x65, 0], 1.0)
            .iter()
            .all(|&p| p == 0));
        assert!(premul_table([0x4F, 0x58, 0x65, 255], 0.0)
            .iter()
            .all(|&p| p == 0));
        assert!(premul_table([0xFF, 0xFF, 0xFF, 0], 0.5)
            .iter()
            .all(|&p| p == 0));
    }

    /// opacity=0.5：`round(255×0.5) = round(127.5) = 128`（round-half-up）。
    #[test]
    fn premul_half_opacity_yields_alpha_128() {
        let fill = [0x4F, 0x58, 0x65, 255];
        let pm = premul_table(fill, 0.5);
        assert_eq!(pm[255] >> 24, 128);
        // 每个覆盖值的 A = round(cov/2)，整数式 `(cov+1)/2` 独立于浮点实现。
        let t = table(bucket([0x4F, 0x58, 0x65]));
        for i in 0..256 {
            assert_eq!(
                (pm[i] >> 24) as u8,
                ((t[i] as u32 + 1) / 2) as u8,
                "coverage {i}"
            );
        }
        // 半透明全覆：B/G/R 都按 0.5 预乘，且仍满足 RGB ≤ A。
        let px = pm[255];
        assert_eq!(px as u8, 51); // round(0x65 × 127.5 / 255) = round(50.5) = 51
        assert_eq!((px >> 8) as u8, 44); // round(0x58 × 0.5) = 44
        assert_eq!((px >> 16) as u8, 40); // round(0x4F × 0.5) = round(39.5) = 40
        assert_eq!((px >> 24) as u8, 128);
    }

    /// 笔色 BGRA 打包顺序：取一个每通道都不同的笔色，全覆时不透明像素必须按内存序
    /// B|G<<8|R<<16|A<<24 打包（D2D 的 B8G8R8A8）。
    #[test]
    fn premul_packs_bgra_byte_order() {
        let fill = [1, 2, 3, 255];
        let pm = premul_table(fill, 1.0);
        assert_eq!(pm[255], 3u32 | (2u32 << 8) | (1u32 << 16) | (255u32 << 24));
        // 小端内存字节序即 B, G, R, A。
        assert_eq!(pm[255].to_le_bytes(), [3, 2, 1, 255]);
    }
}
