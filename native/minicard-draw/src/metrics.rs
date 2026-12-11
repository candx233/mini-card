//! [S6 度量] 排版几何 → 栅格几何：设备 ppem、pen/baseline 吸附、1/4 相位。
//!
//! DWrite 的 advance/行盒/换行不动；本模块只回答「字形放哪、基线在哪、怎么吸」。
//! 125%/150% 下 `ppem = size × ppd`（不是 DIP），gasp 阈值按 ppem 现算。
//!
//! 口径逐条对齐（改这里等于改全仓口径，勿动）：
//! - [`half_leading`] / [`baseline_from_top`] 与 `text.rs::format_w` 里
//!   `SetLineSpacing(UNIFORM, line_box, baseline)` 的算式同源，
//!   也就是 `text.rs::ascent_of` 那一条；
//! - 吸附一律在**设备像素**上做：`f32::round` = 四舍五入、**半数远离零**
//!   （`-17.5 → -18`，`17.5 → 18`），不是 `+0.5` 后截断（那样负数会往零偏）；
//! - `ppem` 进缓存键前先过 [`to_26_6`]，用 26.6 定点吸收 f32 抖动（PLAN §3.4）。
//!
//! 相位：v1 只用整像素吸附（S1-RESULT §3 D5：本轮落点全是整像素、未验证相位）；
//! [`phase_quarter`] 属 v2，提前把 Rune 的 `floor((x+0.125)×4)/4` 口径钉住，
//! 等「长数字串相邻字形墨距 p90 ≤0.15px」不达标时再上（缓存 ×4）。
//!
//! 本文件由 S6 负责人实现；`text.rs` 的接线由 lead 做。

/// 设备像素字号。
///
/// 缓存键、gasp 分档（`NATURAL` / `NATURAL_SYMMETRIC`）与覆盖率栅格都必须按**这个**
/// 值算，不是 DIP 字号：125% 下 14 DIP = 17.5ppem，跨的正是雅黑 Regular 21ppem /
/// Bold 16ppem 那几个分界（S1-RESULT §4）。
#[inline]
pub fn device_ppem(size_dip: f32, ppd: f32) -> f32 {
    size_dip * ppd
}

/// half-leading：行盒顶到内容区顶的距离（DIP，**可为负**）。
///
/// `(line_box − (ascent+descent)×size) / 2`，与 `text.rs::format_w` 的
/// `(line_box - content) / 2.0` 逐字同式（`content = (ascent+descent)×size`）。
/// `line-height:1` 这类紧行高下字面框比行盒高，结果是负值 —— `text.rs::ascent_of`
/// 文档里「漏掉这一项会让基线对齐的兄弟节点整体下移 6.2px」就是它。
#[inline]
pub fn half_leading(line_box: f32, ascent: f32, descent: f32, size: f32) -> f32 {
    (line_box - (ascent + descent) * size) / 2.0
}

/// 首行**基线到行盒顶**的距离（DIP）。
///
/// `half_leading + ascent×size`，与 `text.rs::ascent_of` 同式，也是
/// `format_w` 里 `SetLineSpacing` 的 baseline 参数。
#[inline]
pub fn baseline_from_top(line_box: f32, ascent: f32, descent: f32, size: f32) -> f32 {
    half_leading(line_box, ascent, descent, size) + ascent * size
}

/// 把笔位/基线吸到设备像素（1× 下即整像素）。返回设备像素坐标。
///
/// `f32::round` 是**半数远离零**：`17.5 → 18`、`-17.5 → -18`。不能用
/// `(v + 0.5) as i32`（负数的 `.5` 会吸成 0，字形左移一列）。
#[inline]
pub fn snap_origin(x_dip: f32, y_dip: f32, ppd: f32) -> (i32, i32) {
    ((x_dip * ppd).round() as i32, (y_dip * ppd).round() as i32)
}

/// 把基线吸到设备像素（y 轴向下，返回值即 D2D 位图落点的整数 y）。
///
/// 与 [`snap_origin`] 的 y 分量同口径（半边远离零）；单独成函数是因为
/// 「基线吸整、advance 保持分数」是度量层的契约（PLAN §3.5），调用点要能一眼看出。
#[inline]
pub fn snap_baseline(baseline_dip: f32, ppd: f32) -> i32 {
    (baseline_dip * ppd).round() as i32
}

/// 1/4 px 相位吸附（v2；v1 不用，但口径先钉住）。
///
/// 口径 = `floor((x + 0.125) × 4) / 4`（Rune `raster/windows.rs:19-26` 的
/// `glyph_x`）。`+0.125` 使两档中点（`.125 / .375 / .625 / .875`）向上（+∞）取整，
/// 即「最近 1/4 px、中点偏上」，再拆成 `(整数设备像素, 相位 0..=3)` 两段 ——
/// 前者是落点，后者进掩码缓存键（×4 桶）。
///
/// 输入是 DIP，内部先乘 `ppd` 换成设备像素再做相位；负坐标用欧几里得拆分，
/// `(-0.2, 1.0) → (-1, 3)` 表示 −0.25（整数 + 相位/4 = 实数）。
#[inline]
pub fn phase_quarter(x_dip: f32, ppd: f32) -> (i32, u8) {
    let x = x_dip * ppd;
    // floor((x + 0.125) * 4)：乘 4 是 2 的幂，不会额外丢精度。
    let q = ((x + 0.125) * 4.0).floor() as i32;
    (q.div_euclid(4), q.rem_euclid(4) as u8)
}

/// f32 → 26.6 定点（缓存键用，PLAN §3.4「ppem/ppd 按 26.6 定点存」）。
///
/// 26.6 = 1/64 px 精度，`17.5 → 1120`、`1.25 → 80`；先 round 再转，避免
/// `17.499999` 与 `17.5` 在键里分成两条。负值/NaN 钳到 0（ppem/ppd 本就不该为负）。
#[inline]
pub fn to_26_6(v: f32) -> u32 {
    (v * 64.0).round().max(0.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 雅黑口径的 em 比例（`DWRITE_FONT_METRICS.ascent/descent ÷ designUnitsPerEm`）。
    const ASCENT: f32 = 1.0581;
    const DESCENT: f32 = 0.2617;

    /// 14px / 行高 20 的基线手算 —— 与 `text.rs::format_w` 的 `SetLineSpacing` 同式。
    ///
    /// 内容区 = (ascent + descent) × size = (1.0581 + 0.2617) × 14 = 18.4772
    /// half-leading = (line_box − 内容区) / 2 = (20 − 18.4772) / 2 = 0.7614
    /// baseline = half-leading + ascent × size = 0.7614 + 1.0581 × 14
    ///          = 0.7614 + 14.8134 = **15.5748**
    #[test]
    fn 十四号字行高二十的基线手算值() {
        let hl = half_leading(20.0, ASCENT, DESCENT, 14.0);
        let baseline = baseline_from_top(20.0, ASCENT, DESCENT, 14.0);
        assert!(
            (hl - 0.7614).abs() < 1e-4,
            "half-leading = (20 − (1.0581+0.2617)×14)/2 = 0.7614，实得 {hl}"
        );
        assert!(
            (baseline - 15.5748).abs() < 1e-4,
            "baseline = 0.7614 + 1.0581×14 = 15.5748，实得 {baseline}"
        );
        // 逐项复算，防止有人把 half_leading 写成「×line_box」之类
        let content = (ASCENT + DESCENT) * 14.0;
        assert!((content - 18.4772).abs() < 1e-4, "内容区 = 1.3198×14 = 18.4772，实得 {content}");
        assert!(
            (baseline - (hl + ASCENT * 14.0)).abs() < 1e-6,
            "baseline 必须 = half-leading + ascent×size"
        );
    }

    /// 紧行高（line-height:1）下 half-leading 为负、baseline 仍落在行盒内 ——
    /// 这是 `text.rs::ascent_of` 文档里「不能直接用字体 ascent」那条的回归。
    #[test]
    fn 紧行高半行距为负但基线仍在行盒内() {
        // (14 − 18.4772)/2 = −2.2386；baseline = −2.2386 + 14.8134 = 12.5748
        let hl = half_leading(14.0, ASCENT, DESCENT, 14.0);
        let baseline = baseline_from_top(14.0, ASCENT, DESCENT, 14.0);
        assert!((hl + 2.2386).abs() < 1e-4, "line-height:1 时 half-leading 应为 −2.2386，实得 {hl}");
        assert!(hl < 0.0, "紧行高下 half-leading 必须为负，实得 {hl}");
        assert!(
            (baseline - 12.5748).abs() < 1e-4,
            "line-height:1 的 baseline = −2.2386 + 14.8134 = 12.5748，实得 {baseline}"
        );
        assert!(
            baseline > 0.0 && baseline < 14.0,
            "baseline {baseline} 应仍在行盒 [0, 14] 内"
        );
    }

    /// 125%：14 DIP → 17.5ppem；17.5 吸到 18（半数远离零）。
    #[test]
    fn 一百二十五缩放_ppem_十七点五吸到十八() {
        let ppem = device_ppem(14.0, 1.25);
        assert!((ppem - 17.5).abs() < 1e-6, "14 DIP × 1.25 = 17.5ppem，实得 {ppem}");
        assert_eq!(snap_baseline(17.5, 1.0), 18, "17.5 设备 px 半数远离零 → 18");
        assert_eq!(snap_origin(14.0, 0.0, 1.25), (18, 0), "125% 下 14 DIP = 17.5px → 18");
        // 150%：14 × 1.5 = 21 整数 ppem，不能被吸走
        assert_eq!(device_ppem(14.0, 1.5), 21.0, "150% 下 14 DIP = 21ppem");
        // ppem 进键前转 26.6：17.5 → 1120，1.25 → 80
        assert_eq!(to_26_6(ppem), 1120, "17.5 × 64 = 1120");
        assert_eq!(to_26_6(1.25), 80, "1.25 × 64 = 80");
        // 预览 0.9 缩放：12 DIP → 10.8ppem → 691/64
        assert_eq!(to_26_6(device_ppem(12.0, 0.9)), 691, "12 × 0.9 × 64 = 691.2 → 691");
    }

    /// 基线吸附：同一 DIP 基线在 1×/1.25×/1.5× 下各落各的整像素。
    #[test]
    fn 基线吸附按设备像素取整() {
        // baseline_from_top(20, 1.0581, 0.2617, 14) = 15.5748
        let b = baseline_from_top(20.0, ASCENT, DESCENT, 14.0);
        assert_eq!(snap_baseline(b, 1.0), 16, "15.5748 → 16");
        assert_eq!(snap_baseline(b, 1.25), 19, "15.5748 × 1.25 = 19.4685 → 19");
        assert_eq!(snap_baseline(b, 1.5), 23, "15.5748 × 1.5 = 23.3622 → 23");
        // 与 snap_origin 的 y 分量同口径
        assert_eq!(snap_baseline(b, 1.25), snap_origin(0.0, b, 1.25).1);
    }

    /// 1/4 相位：`floor((x+0.125)×4)/4` 拆成（整数设备 px, 相位 0..=3）。
    ///
    /// 该式等价于「最近 1/4 px，恰在 `.125` 处向上（朝 +∞）取」，所以：
    /// 10.0 → 10.00（0）、10.24 → 10.25（1）、10.5 → 10.50（2）、
    /// 10.75 → 10.75（3）、10.99 → 11.00（0）。
    #[test]
    fn 四分之一相位落点与相位() {
        assert_eq!(phase_quarter(10.0, 1.0), (10, 0), "10.0 已在网格上");
        assert_eq!(phase_quarter(10.24, 1.0), (10, 1), "(10.24+0.125)×4 = 41.46 → 41 → 10.25");
        assert_eq!(phase_quarter(10.5, 1.0), (10, 2), "(10.5+0.125)×4 = 42.5 → 42 → 10.50");
        assert_eq!(phase_quarter(10.75, 1.0), (10, 3), "(10.75+0.125)×4 = 43.5 → 43 → 10.75");
        assert_eq!(phase_quarter(10.99, 1.0), (11, 0), "(10.99+0.125)×4 = 44.46 → 44 → 11.00");
        // 恰在两档中点：向上（+∞）取 —— 10.125 是 10.00/10.25 的中点 → 10.25
        assert_eq!(phase_quarter(10.125, 1.0), (10, 1), "(10.125+0.125)×4 = 41.0 → 10.25");
        assert_eq!(phase_quarter(10.375, 1.0), (10, 2), "(10.375+0.125)×4 = 42.0 → 10.50");
        // 换算在设备像素上做：10.4 DIP × 1.25 = 13.0px（整）
        assert_eq!(phase_quarter(10.4, 1.25), (13, 0), "10.4×1.25 = 13.0 设备 px");
        // 10.0 DIP × 1.25 = 12.5px → 相位 2
        assert_eq!(phase_quarter(10.0, 1.25), (12, 2), "12.5 设备 px 落在 1/2 相位");
        // 升采样不会造出相位：设备 px 整点必须相位 0
        for x in [0.0f32, 1.0, 12.0, 13.0, 100.0] {
            assert_eq!(phase_quarter(x, 2.0), ((x * 2.0) as i32, 0), "{x} DIP @2.0 = {}px", x * 2.0);
        }
        // 负坐标：欧几里得拆分，(-1, 3) 表示 −0.25
        assert_eq!(phase_quarter(-0.2, 1.0), (-1, 3), "−0.2 → −0.25 = −1 + 3/4");
        assert_eq!(phase_quarter(-0.1, 1.0), (0, 0), "−0.1 → 0.0（最近 1/4）");
    }

    /// 原点吸附：半数**远离零**（不是 `+0.5` 截断）；负数不得截成 0。
    #[test]
    fn 原点吸附半数远离零且负数不截断() {
        assert_eq!(snap_origin(10.0, 20.0, 1.0), (10, 20));
        // 正负对称：±2.5 → ±3（+0.5 截断会让 −2.5 → −2）
        assert_eq!(snap_origin(2.5, -2.5, 1.0), (3, -3), ".5 必须远离零");
        // 125%：±14 DIP = ±17.5px → ±18
        assert_eq!(snap_origin(14.0, -14.0, 1.25), (18, -18));
        // 小于半像素的负数归零（正确吸附），恰好半像素的负数向负无穷 ——
        // 都不是 `as i32` 的「向零截断」
        assert_eq!(snap_origin(-0.4, -0.5, 1.0), (0, -1));
        assert_eq!(snap_origin(-0.0, 0.0, 1.0), (0, 0), "−0.0 也必须是 0");
        // 1.5 倍：14 DIP → 21px；13.5 DIP → 20.25 → 20
        assert_eq!(snap_origin(14.0, 13.5, 1.5), (21, 20));
    }

    /// 26.6 定点：四舍五入且负值/NaN 钳 0（缓存键不能出现两条只差浮点尾数的键）。
    #[test]
    fn 定点二十六点六转换() {
        assert_eq!(to_26_6(0.0), 0);
        assert_eq!(to_26_6(17.5), 1120);
        assert_eq!(to_26_6(14.0), 896);
        assert_eq!(to_26_6(1.25), 80);
        assert_eq!(to_26_6(-3.0), 0, "负值钳 0");
        assert_eq!(to_26_6(f32::NAN), 0, "NaN 钳 0（缓存键不能有 NaN 语义）");
        // 同一 ppem 的不同 f32 表达必须进同一条键
        assert_eq!(
            to_26_6(device_ppem(14.0, 1.25)),
            to_26_6(17.5),
            "17.5 与 14×1.25 必须同键"
        );
    }
}
