//! [S4 字重] 请求字重 → 真实字面。CSS Fonts 4 选面，只选真实 face，不做合成加粗/补墨。
//!
//! 输入是字体集里的 `(声明 CSS 字重, 内部 OS/2 字重)` 列表（`text.rs::collect_faces` 的结果），
//! 输出该用的内部 OS/2 值。迁移时 `TextEngine::css_weight` 直接调这里。
//!
//! 两个口径不能混：**CSS 选面发生在「声明档」上**，而 DWrite 只认字体内部的 OS/2 值。
//! MiSans 三份 TTF 内部是 330 / 380 / 520，浏览器却按 `@font-face` 声明的 400 / 500 / 600
//! 选面（见 [`declared_css_weight`] 的映射表）。所以顺序必须是
//! 「声明档 → CSS 算法 → 翻译回内部值」；直接拿内部值套 CSS 算法，400 会落到
//! Medium(380)（tnum 数字每字宽 604 vs Regular 594/1000 em，长数字串会宽出 1.4%）。
//!
//! 本文件由 S4 负责人实现；`text.rs` 的接线与旧分支删除由 lead 做。

/// 字体内部的 OS/2 字重 → **声明**的 CSS 字重（浏览器 `@font-face` 里写的那一档）。
///
/// MiSans 的三份 TTF 是自定义刻度，不是标准的 400/500/600：
///
/// | 文件                  | OS/2 usWeightClass | 浏览器里声明的档 |
/// |-----------------------|--------------------|------------------|
/// | `MiSans-Regular.ttf`  | 330                | 400              |
/// | `MiSans-Medium.ttf`   | 380                | 500              |
/// | `MiSans-Semibold.ttf` | 520                | 600              |
///
/// 规则：标准百位刻度（100–900）原样返回；MiSans 三段自定义区间各归到 400/500/600
/// （340/390/530 这类微调值落在同一档）；其余未知刻度按最近的百位归档并 clamp 到 100–900。
pub fn declared_css_weight(os2: u16) -> u16 {
    match os2 {
        // 标准刻度（系统字体、其它字族）：声明值就是内部值，原样返回
        100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900 => os2,
        // MiSans 的三个自定义档
        301..=359 => 400,
        360..=469 => 500,
        470..=579 => 600,
        // 其余未知刻度：按最近的百位归档，落在 100–900 之间
        _ => ((os2 as f32 / 100.0).round() as u16 * 100).clamp(100, 900),
    }
}

/// CSS Fonts 4 §5.2 的选面顺序，返回选中的内部 OS/2 值。
///
/// `faces` 是 `(声明的 CSS 字重, 内部 OS/2 字重)`，按声明档升序、同档只留一个
/// （`collect_faces` 的产物）。匹配顺序严格照规范：
///
/// - `want < 400`：先 ≤want 的最大档，再 >want 的最小档；
/// - `400 ≤ want ≤ 500`：先 `[want, 500]` 内最小档，再 <want 的最大档，最后 >500 的最小档；
/// - `want > 500`：先 ≥want 的最小档，再 <want 的最大档。
///
/// 命中后返回该声明档对应项的**内部 OS/2 值**；`faces` 为空（没有可用字面）时原样返回
/// `want`，交给 DWrite 自己的兜底匹配。本函数只返回字集里真实存在的字面，不做任何
/// 合成加粗 —— 请求 600 在雅黑上落 Bold(700)、请求 500 落 Regular(400)，与浏览器一致。
///
/// 输入不要求真有序（用 min/max 而非二分）；同一声明档万一有多个内部值，取最小的那个，
/// 与 `collect_faces` 排序去重后的结果一致。
pub fn pick_face(faces: &[(u16, u16)], want: u16) -> u16 {
    let Some(css) = pick_declared(faces, want) else {
        return want;
    };
    faces
        .iter()
        .filter(|&&(declared, _)| declared == css)
        .map(|&(_, os2)| os2)
        .min()
        .unwrap_or(want)
}

/// 请求的字重档在字集里是否有**恰好同档的真面**（声明的 CSS 字重 == `want`）。
///
/// 只用于断言「这次请求是精确命中还是降级选面」（例如雅黑没有 500/600 面），不影响绘制：
/// [`pick_face`] 对任何 `want` 都只会返回字集里真实存在的内部值，从不合成。
/// `faces` 为空时返回 `false`（无法确认）。
pub fn is_real_face(faces: &[(u16, u16)], want: u16) -> bool {
    faces.iter().any(|&(declared, _)| declared == want)
}

/// CSS 算法只挑**声明档**；返回的就是那个声明档（内部值翻译在 [`pick_face`] 里做）。
fn pick_declared(faces: &[(u16, u16)], want: u16) -> Option<u16> {
    if (400..=500).contains(&want) {
        lowest_declared(faces, |css| (want..=500).contains(&css))
            .or_else(|| highest_declared(faces, |css| css < want))
            .or_else(|| lowest_declared(faces, |css| css > 500))
    } else if want < 400 {
        highest_declared(faces, |css| css <= want)
            .or_else(|| lowest_declared(faces, |css| css > want))
    } else {
        lowest_declared(faces, |css| css >= want)
            .or_else(|| highest_declared(faces, |css| css < want))
    }
}

fn lowest_declared(faces: &[(u16, u16)], keep: impl Fn(u16) -> bool) -> Option<u16> {
    faces
        .iter()
        .map(|&(css, _)| css)
        .filter(|&css| keep(css))
        .min()
}

fn highest_declared(faces: &[(u16, u16)], keep: impl Fn(u16) -> bool) -> Option<u16> {
    faces
        .iter()
        .map(|&(css, _)| css)
        .filter(|&css| keep(css))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 系统雅黑：标准 OS/2 刻度，只有 Regular(400) / Bold(700) 两面。
    const YAHEI: &[(u16, u16)] = &[(400, 400), (700, 700)];
    /// MiSans：声明档 400/500/600，内部 330/380/520。
    const MISANS: &[(u16, u16)] = &[(400, 330), (500, 380), (600, 520)];

    /// `pick_face` 返回内部值，这里反查它对应的声明档，供单调性断言用。
    fn picked_css(faces: &[(u16, u16)], want: u16) -> u16 {
        let os2 = pick_face(faces, want);
        faces
            .iter()
            .find_map(|&(css, internal)| (internal == os2).then_some(css))
            .unwrap_or_else(|| panic!("want {want} 选中了不存在的内部值 {os2}（字面表 {faces:?}）"))
    }

    /// 雅黑两档：400/300 → Regular(400)；500 无真面 → Regular；600/700/900 → Bold(700)。
    #[test]
    fn 雅黑两档_500_降到_400_600_升到_700() {
        for (want, face) in [
            (400, 400),
            (500, 400),
            (600, 700),
            (700, 700),
            (900, 700),
            (300, 400),
        ] {
            assert_eq!(
                pick_face(YAHEI, want),
                face,
                "want {want} 应落内部 {face}，字面表 {YAHEI:?}"
            );
        }
    }

    /// MiSans 必须「先按声明档选面，再翻译回内部值」：
    /// 400→Regular(330)、500→Medium(380)、600→Semibold(520)；300/700 落最近真面。
    #[test]
    fn misans_按声明档选面再翻译回内部值() {
        for (want, face) in [(400, 330), (500, 380), (600, 520), (300, 330), (700, 520)] {
            assert_eq!(
                pick_face(MISANS, want),
                face,
                "want {want} 应落内部 {face}，字面表 {MISANS:?}"
            );
        }
    }

    /// 声明档翻译：MiSans 自定义刻度、标准百位原样、其余按最近百位 clamp。
    #[test]
    fn 内部值翻译成声明档() {
        // MiSans 三个自定义档
        assert_eq!(declared_css_weight(330), 400);
        assert_eq!(declared_css_weight(380), 500);
        assert_eq!(declared_css_weight(520), 600);
        // 同一档里的微调值也归到该档
        assert_eq!(declared_css_weight(340), 400);
        assert_eq!(declared_css_weight(359), 400);
        assert_eq!(declared_css_weight(360), 500);
        assert_eq!(declared_css_weight(469), 500);
        assert_eq!(declared_css_weight(470), 600);
        assert_eq!(declared_css_weight(579), 600);
        // 标准刻度原样返回
        for w in [100, 200, 300, 400, 500, 600, 700, 800, 900] {
            assert_eq!(declared_css_weight(w), w, "标准刻度 {w} 应原样返回");
        }
        // 其余：最近百位 + clamp 到 100–900（150 恰在中间，按远离零取整到 200）
        assert_eq!(declared_css_weight(150), 200);
        assert_eq!(declared_css_weight(250), 300);
        assert_eq!(declared_css_weight(950), 900);
        assert_eq!(declared_css_weight(0), 100);
        assert_eq!(declared_css_weight(1000), 900);
        assert_eq!(declared_css_weight(u16::MAX), 900);
    }

    /// 从内部值建表的口径：声明档升序、同档只留一个 —— 与 `collect_faces` 一致。
    #[test]
    fn 从内部值建字面表与常量一致() {
        let mut faces: Vec<(u16, u16)> = [520, 330, 380]
            .iter()
            .map(|&os2| (declared_css_weight(os2), os2))
            .collect();
        faces.sort_unstable();
        faces.dedup_by_key(|f| f.0);
        assert_eq!(faces.as_slice(), MISANS);
    }

    /// `want` 单调递增时，落到的声明档不能下降（CSS 选面表的基本不变量）。
    #[test]
    fn 选面单调_扫描_100_到_900() {
        let tables: [&[(u16, u16)]; 6] = [
            YAHEI,
            MISANS,
            &[(200, 200), (400, 400), (700, 700)],
            &[(100, 100), (900, 900)],
            &[(300, 300), (400, 400), (500, 500), (600, 600), (700, 700)],
            &[(400, 400), (600, 600)],
        ];
        for faces in tables {
            let mut prev = 0;
            for want in 100..=900u16 {
                let css = picked_css(faces, want);
                assert!(
                    css >= prev,
                    "字面表 {faces:?} 在 want {want} 时从声明档 {prev} 降到 {css}"
                );
                prev = css;
            }
        }
    }

    /// 三分支的优先级：400–500 档先看 `[want,500]`，再看 <want，最后才兜底 >500。
    #[test]
    fn css_选面三分支的优先级() {
        // 400–500：600 面不参与前两轮，只在第三轮兜底
        let faces = [(400, 400), (600, 600)];
        assert_eq!(pick_face(&faces, 450), 400);
        assert_eq!(pick_face(&faces, 500), 400);
        assert_eq!(pick_face(&faces, 501), 600);
        // 只有比 want 重的面：走 400–500 档的第三轮
        assert_eq!(pick_face(&[(600, 600)], 450), 600);
        // <400：先 ≤want 降序，没有再 >want 升序（取最近的，不是最重的）
        assert_eq!(pick_face(&[(300, 300), (600, 600)], 399), 300);
        assert_eq!(pick_face(&[(300, 300), (600, 600)], 100), 300);
        // >500：先 ≥want 升序，没有再 <want 降序
        assert_eq!(pick_face(&[(300, 300), (700, 700)], 800), 700);
        assert_eq!(pick_face(&[(300, 300), (700, 700)], 501), 700);
    }

    /// 空字面表（无字体/无 family）不选面：原样返回请求值，由 DWrite 兜底。
    #[test]
    fn 空字面表原样返回请求值() {
        for want in [100, 400, 500, 600, 700, 900] {
            assert_eq!(pick_face(&[], want), want);
        }
        assert!(!is_real_face(&[], 400));
    }

    /// 「落到真面」= 字集里恰有该声明档：雅黑缺 500/600，MiSans 缺 700。
    #[test]
    fn 真面判定() {
        assert!(is_real_face(YAHEI, 400));
        assert!(!is_real_face(YAHEI, 500));
        assert!(!is_real_face(YAHEI, 600));
        assert!(is_real_face(YAHEI, 700));
        assert!(!is_real_face(YAHEI, 900));
        assert!(is_real_face(MISANS, 400));
        assert!(is_real_face(MISANS, 500));
        assert!(is_real_face(MISANS, 600));
        assert!(!is_real_face(MISANS, 700));
    }

    /// 选面结果与输入顺序无关；同一声明档重复时取最小内部值（与 `collect_faces` 去重一致）。
    #[test]
    fn 选面与输入顺序无关() {
        assert_eq!(pick_face(&[(700, 700), (400, 400)], 600), 700);
        assert_eq!(pick_face(&[(700, 700), (400, 400)], 500), 400);
        assert_eq!(pick_face(&[(400, 420), (400, 400)], 400), 400);
    }
}
