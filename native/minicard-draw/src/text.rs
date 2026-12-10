//! 文字层：DirectWrite + 私有字体集（AddFontFile → 自建 font collection，不写注册表、不装系统字体）。
//!
//! 行盒口径按 CSS 复刻：line-height = size × lh；内容区 = (ascent+descent)×size；
//! baseline = (lineHeight − 内容区)/2 + ascent×size（half-leading）。这样 1.15 这种紧行高
//! 的字会像浏览器一样「略微溢出自己的行盒」，而不是被 DWrite 的默认行距顶下去。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FONT_WEIGHT, IDWriteTextLayout1, IDWriteFactory, IDWriteFactory3, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteFontFamily, IDWriteFontSetBuilder, IDWriteFontSetBuilder1, IDWriteFontSetBuilder2,
    IDWriteTextFormat, IDWriteTextLayout, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_METRICS,
    DWRITE_TEXT_RANGE,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_WRAP,
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};

/// 排版模式：对应 CSS 的 `white-space` / `text-overflow` 组合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `white-space:nowrap`（不换行、不省略；溢出靠裁剪收）
    Clip = 0,
    /// `white-space:normal`（自动换行）
    Wrap = 1,
    /// `nowrap + text-overflow:ellipsis`（末尾三点）
    Ellipsis = 2,
}

// ─────────────────────── 小字补墨（超采样降采样的墨量补偿） ───────────────────────

/// 2× 超采样 + 盒式降采样会掉墨，且**字号越小掉得越多**（2026-11-14 实测，同一张卡
/// `--ss=1` 原生 vs `--ss=2` dump 盒式降采样，按文字行带统计墨量）：
///
/// | 卡 / 行 | 字高 | 掉墨 |
/// |---|---|---|
/// | clock 时间大字 | 49px | −1.4% |
/// | clock 农历 | 13px | −9.9% |
/// | todo 正文 | 15–17px | −8.3 ~ −12.3% |
/// | calendar 星期 / 日号 | 11–12px | −6.5 ~ −10.1% |
///
/// 根因：DWrite 在 2× 上就把 gamma 作用到覆盖率上，4 个采样点求均值 ≠ 1× 的 gamma 结果
/// （凹函数、均值偏低）。补偿路径已经用尽：gamma 钉在 DWrite 上限 2.2（给 2.6/3.0 逐字节
/// 相同）、`grayscaleEnhancedContrast` 0.5 以上也逐字节相同（实测 gs+1.0/1.5 与 gs+0.5
/// 同一帧）、`NATURAL_SYMMETRIC_DOWNSAMPLED` 在 2× 与默认逐项相同。
///
/// 还能加墨的只有**换真 Medium 面**：实测同串 15px 墨量 400→500 = +10~11%，正好抵消
/// 小字的掉墨（todo 卡 2×box 463 → 516，已追平 1× 原生的 506）。所以超采样时把
/// ≤[`SMALL_EMBOLD_MAX_PX`] 的 400 升到 500 面；大字不掉墨，不动。
///
/// `MC_SMALL_EMBOLD=0` 可关（A/B 用），`=1` 强制开。
static SMALL_EMBOLD: AtomicBool = AtomicBool::new(false);

/// 触发小字补墨的字号上限（DIP）：15px 覆盖待办正文（15）、通知正文（12）与抬头（14.5）、
/// 日历星期/日号（13）、音乐歌手（13）、磁盘标签（11–12）；时钟 72 / 天气 68 这类大字
/// 掉墨只 −1.4%，不参与。
pub const SMALL_EMBOLD_MAX_PX: f32 = 15.0;

/// 小粗体标题里拉丁字母优先用的字族。
///
/// 雅黑 Bold 的拉丁比它的中文粗体轻、窄一档；混排标题（通知「新邮件来自 Xiaomi
/// Corporation」）会像换了个字体。这里只覆盖 `weight >= 600 && size <= LATIN_TITLE_MAX_PX`
/// 的拉丁字母区间，正文、数字 tabular 宽度都不动。
pub const LATIN_TITLE_FAMILY: &str = "Segoe UI";
/// 拉丁字族生效的最大字号（DIP），与 [`SMALL_EMBOLD_MAX_PX`] 同口径。
pub const LATIN_TITLE_MAX_PX: f32 = 15.0;

/// 开关小字补墨（进程级，启动时设一次；`--ss>1` 时开）。
pub fn set_small_embold(on: bool) {
    SMALL_EMBOLD.store(on, Ordering::Relaxed);
}

/// 当前是否需要给 400 的小字换 500 面。
pub fn small_embold() -> bool {
    SMALL_EMBOLD.load(Ordering::Relaxed)
}

/// 400 → 500 的落点：只补 `weight <= 400` 的正文档；标题（500/600）本来就在更重的面上。
///
/// 2026-11-19 全栈换雅黑后这条补墨**自然失效**：雅黑无 500 面，`css_weight(500)`
/// 回到 400（Regular），升 500 等于没升。这是无害降级——雅黑自带 hinting + 笔画更实，
/// 小字掉墨已被部分抵消；且 500 声明档不会触发 DWrite 合成加粗（500 与 400 同一字面）。
/// 保留逻辑供 MiSans 历史稿/回退场景（`MC_SMALL_EMBOLD` 语义不变）。
#[inline]
fn embold_weight(size: f32, weight: u16) -> u16 {
    if weight <= 400 && size <= SMALL_EMBOLD_MAX_PX && small_embold() {
        500
    } else {
        weight
    }
}

pub struct TextEngine {
    pub factory: IDWriteFactory,
    pub collection: IDWriteFontCollection,
    pub family: HSTRING,
    /// 小粗体标题里拉丁字母用的字族（系统字集 = Segoe UI；私有字集 = None）。
    ///
    /// 雅黑 Bold 的拉丁字形比其中文粗体轻一档，通知标题「新邮件来自 Xiaomi Corporation」
    /// 这种中英混排会像换了字体。只在 `weight >= 600 && size <= 15` 的小标题上把
    /// 拉丁区间换到 Segoe UI，避开正文/数字的宽度重标。
    latin_family: Option<HSTRING>,
    /// 字体度量（单位 = em）
    pub ascent: f32,
    pub descent: f32,
    pub upem: u16,
    /// 字集里实际有的字面：`(声明的 CSS 字重, 字体内部的 OS/2 字重)`，按 CSS 档升序。
    ///
    /// 这两个数**不是一回事**：MiSans 三份 TTF 的内部值是 330 / 380 / 520，而浏览器
    /// 按 `@font-face` 的声明值 400 / 500 / 600 选面。DWrite 只认内部值，所以选面
    /// 必须先按 CSS 算法挑「声明档」，再翻译回它认识的那个内部值。
    faces: Vec<(u16, u16)>,
    /// 等宽数字（.num 的 font-variant-numeric: tabular-nums）
    typo: Option<IDWriteTypography>,
    /// 缓存：文本格式（size/lineBox/align/mode）与文本布局（align/text/宽/高/mode）
    /// —— 每帧重建 format/layout 是主要 CPU 开销
    fmt_cache: RefCell<HashMap<(u32, u32, u8, u8, u16), IDWriteTextFormat>>,
    lay_cache: RefCell<HashMap<(u8, String, u32, u32, u8, u16, u32), IDWriteTextLayout>>,
}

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
/// 浏览器只看 `@font-face` 的声明值来选面，DWrite 只看内部值 —— 之前直接拿内部值套
/// CSS 算法，`400` 就落到了 Medium（380）。这里把两个口径接上。
fn declared_css_weight(os2: u16) -> u16 {
    match os2 {
        // 标准刻度（系统字体、其它字族）：声明值就是内部值，原样返回
        100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900 => os2,
        // MiSans 的三个自定义档（340/390/530 这类微调值也落在同一档）
        301..=359 => 400,
        360..=469 => 500,
        470..=579 => 600,
        // 其余未知刻度：按最近的百位归档，落在 100–900 之间
        _ => ((os2 as f32 / 100.0).round() as u16 * 100).clamp(100, 900),
    }
}

/// 粗体小标题里连续拉丁字母的 UTF-16 区间 `(start, len)`。
///
/// 只收拉丁字母（含 Latin-1 Supplement / Extended-A-B），空格、数字、标点与中文都不进来：
/// 这样 `SetFontFamilyName` 只改字母的字形，不会动数字 tabular 宽度。
fn latin_word_ranges(s: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start: Option<u32> = None;
    let mut pos = 0u32;
    for ch in s.chars() {
        let latin = ch.is_ascii_alphabetic()
            || matches!(ch as u32, 0x00C0..=0x024F | 0x1E00..=0x1EFF);
        if latin {
            if start.is_none() {
                start = Some(pos);
            }
        } else if let Some(st) = start.take() {
            out.push((st, pos - st));
        }
        pos += ch.len_utf16() as u32;
    }
    if let Some(st) = start {
        out.push((st, pos - st));
    }
    out
}

/// 把 family 里的字面收成 `(声明的 CSS 字重, 内部 OS/2 字重)`，按声明档升序。
/// 同一档出现多个内部值时只留最小的那个（先到先得，稳定）。
fn collect_faces(family_obj: &IDWriteFontFamily) -> Vec<(u16, u16)> {
    let n = unsafe { family_obj.GetFontCount() };
    let mut v: Vec<(u16, u16)> = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Ok(f) = unsafe { family_obj.GetFont(i) } {
            let os2 = unsafe { f.GetWeight() }.0.clamp(1, 1000) as u16;
            v.push((declared_css_weight(os2), os2));
        }
    }
    v.sort_unstable();
    v.dedup_by_key(|f| f.0);
    v
}

impl TextEngine {
    fn from_collection(
        factory: IDWriteFactory,
        collection: IDWriteFontCollection,
        family: &str,
    ) -> Result<Self> {
        // 文字栅格化参数：每建一个 TextEngine 就把安装函数挂给外壳层，之后所有
        // `Gfx::new`（九张卡 / Dock / 菜单）都会自动套上，调用方不用管。
        minicard_shell::gfx::set_text_raster_hook(install_default_text_raster);
        unsafe {
            let fam = HSTRING::from(family);
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            let _ = collection.FindFamilyName(&fam, &mut idx, &mut exists);
            if !exists.as_bool() {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    format!("字体集里没有 family «{family}»"),
                ));
            }
            let family_obj = collection.GetFontFamily(idx)?;
            let font = family_obj.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?;
            let mut m = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut m);
            let typo = factory.CreateTypography().ok();
            if let Some(tp) = &typo {
                let _ = tp.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            }
            let upem = m.designUnitsPerEm.max(1);
            let faces = collect_faces(&family_obj);
            Ok(Self {
                factory,
                collection,
                family: fam,
                latin_family: None,
                faces,
                typo,
                fmt_cache: RefCell::new(HashMap::new()),
                lay_cache: RefCell::new(HashMap::new()),
                ascent: m.ascent as f32 / upem as f32,
                descent: m.descent as f32 / upem as f32,
                upem,
            })
        }
    }

    /// 用**系统字体集**加载 family（2026-11-19 全栈换微软默认字体，见
    /// `.engineering/font-swap-ms-default`）。与 [`Self::new_weights`] 的私有字集
    /// （AddFontFile 自建、无系统回退）不同，系统字体集自带 DWrite 的字体回退链：
    /// 字形缺失时由系统 fallback 映射，不再出豆腐块（历史文档多次建议、换系统字体后天然获得）。
    ///
    /// 字重：系统雅黑字面为标准 OS/2 值（Light 200 / Regular 400 / Bold 700），
    /// [`declared_css_weight`] 原样返回，[`Self::css_weight`] 按 CSS Fonts 4 选面：
    /// 400→Regular、500→Regular（雅黑无 500 真面，与浏览器一致）、600→Bold。
    pub fn from_system(family: &str) -> Result<Self> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut collection: Option<IDWriteFontCollection> = None;
            factory.GetSystemFontCollection(&mut collection, false)?;
            let collection = collection.ok_or_else(|| {
                windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "系统字体集为空",
                )
            })?;
            // family 兜底：目标字体不存在（英文版 / 精简版 / Server Core 无雅黑）时
            // 逐级回退，绝不因为找不到字体让绘制进程启动失败、九张卡全没（复核 D2）。
            // 顺序：调用方指定 → Microsoft YaHei UI（同样有中文字形，度量基准不会落到无 CJK 的字体）
            // → Segoe UI → Arial → 系统首个 family。
            let mut candidates: Vec<String> = vec![family.to_string()];
            for fb in ["Microsoft YaHei UI", "Segoe UI", "Arial"] {
                if !candidates.iter().any(|c| c.eq_ignore_ascii_case(fb)) {
                    candidates.push(fb.to_string());
                }
            }
            let mut last_err = None;
            for fam in &candidates {
                match Self::from_collection(factory.clone(), collection.clone(), fam) {
                    Ok(mut te) => {
                        te.latin_family = Some(HSTRING::from(LATIN_TITLE_FAMILY));
                        return Ok(te);
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            // 终极兜底：用系统字体集里第一个 family（几乎不可能走到）
            let n = collection.GetFontFamilyCount();
            if n > 0 {
                if let Ok(fam_obj) = collection.GetFontFamily(0) {
                    if let Ok(names) = fam_obj.GetFamilyNames() {
                        let mut buf = [0u16; 256];
                        if names.GetString(0, &mut buf).is_ok() {
                            let name = String::from_utf16_lossy(
                                &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                            );
                            if let Ok(mut te) = Self::from_collection(factory, collection, &name) {
                                te.latin_family = Some(HSTRING::from(LATIN_TITLE_FAMILY));
                                return Ok(te);
                            }
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| {
                windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "系统字体集里找不到可用字体",
                )
            }))
        }
    }

    /// 注册**多个字重**的字体文件（Regular / Medium / Semibold …）到同一个私有字集。
    ///
    /// 时钟的 4.5rem 时间用 600（Semibold）、歌名/日历标题也是 600；只装 Regular 时
    /// DWrite 会「合成加粗」（smear），字形与浏览器差一截，所以按字重装真字面。
    /// 2026-11-19 起产品不再走这条（改用 [`Self::from_system`]）；保留供历史稿与单测夹具。
    pub fn new_weights(files: &[&Path], family: &str) -> Result<Self> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let f5: IDWriteFactory5 = factory.cast()?;
            let b1: IDWriteFontSetBuilder1 = f5.CreateFontSetBuilder()?;
            let b2: IDWriteFontSetBuilder2 = b1.cast()?;
            for f in files {
                b2.AddFontFile(&HSTRING::from(f.to_string_lossy().as_ref()))?;
            }
            let b0: IDWriteFontSetBuilder = b2.cast()?;
            let set = b0.CreateFontSet()?;
            let f3: IDWriteFactory3 = factory.cast()?;
            let coll1: IDWriteFontCollection1 = f3.CreateFontCollectionFromFontSet(&set)?;
            let collection: IDWriteFontCollection = coll1.cast()?;
            Self::from_collection(factory, collection, family)
        }
    }

    pub fn new(font_path: &Path, family: &str) -> Result<Self> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let f5: IDWriteFactory5 = factory.cast()?;
            let b1: IDWriteFontSetBuilder1 = f5.CreateFontSetBuilder()?;
            let b2: IDWriteFontSetBuilder2 = b1.cast()?;
            b2.AddFontFile(&HSTRING::from(font_path.to_string_lossy().as_ref()))?;
            let b0: IDWriteFontSetBuilder = b2.cast()?;
            let set = b0.CreateFontSet()?;
            let f3: IDWriteFactory3 = factory.cast()?;
            let coll1: IDWriteFontCollection1 = f3.CreateFontCollectionFromFontSet(&set)?;
            let collection: IDWriteFontCollection = coll1.cast()?;

            let fam = HSTRING::from(family);
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            let _ = collection.FindFamilyName(&fam, &mut idx, &mut exists);
            if !exists.as_bool() {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    format!("字体集里没有 family «{family}»"),
                ));
            }
            let family_obj = collection.GetFontFamily(idx)?;
            let font = family_obj.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?;
            let mut m = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut m);
            let typo = factory.CreateTypography().ok();
            if let Some(tp) = &typo {
                let _ = tp.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            }
            let upem = m.designUnitsPerEm.max(1);
            let faces = collect_faces(&family_obj);
            Ok(Self {
                factory,
                collection,
                family: fam,
                latin_family: None,
                faces,
                typo,
                fmt_cache: RefCell::new(HashMap::new()),
                lay_cache: RefCell::new(HashMap::new()),
                ascent: m.ascent as f32 / upem as f32,
                descent: m.descent as f32 / upem as f32,
                upem,
            })
        }
    }

    /// 建一个「行盒高度 / baseline 已钉死」的文本格式（CSS 复刻的关键）。
    pub fn format(
        &self,
        size: f32,
        line_box: f32,
        align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<IDWriteTextFormat> {
        self.format_w(size, line_box, align, 400)
    }

    /// 按 CSS Fonts 4 的口径把「想要的字重」映射到**实际可用的字面**，返回的是
    /// 该字面在 TTF 里的内部 OS/2 值（`CreateTextFormat` 只认这个数）。
    ///
    /// 关键：CSS 的选面发生在**声明档**上，不是在内部值上。
    /// MiSans 的三份 TTF 内部是 330 / 380 / 520（见 `declared_css_weight`），但浏览器里
    /// 它们是 `@font-face` 声明的 400 / 500 / 600。拿内部值直接套 CSS 算法就会错：
    /// `400` 在内部值里「没有 ≥400 又 ≤500 的档」，于是往下落到 380（Medium）——
    /// 浏览器明明用的是 Regular（330）。Medium 的 tnum 数字每字宽 604/1000 em、Regular 是
    /// 594，长串「279 GB / 466 GB」因此宽出 1.4%（浏览器 111.23 / 自绘 112.78），
    /// 数字越往右错得越多。
    ///
    /// 所以这里先按声明档跑 CSS 算法（400→400、500→500、600→600），再翻译回内部值。
    fn css_weight(&self, want: u16) -> u16 {
        let fs = &self.faces;
        if fs.is_empty() {
            return want;
        }
        let w = want;
        // CSS Fonts 4 §5.2 的匹配顺序：
        //   <400 ：先 ≤w 降序，再 >w 升序
        //   400–500：先 [w,500] 升序，再 <w 降序，最后 >500 升序
        //   >500 ：先 ≥w 升序，再 <w 降序
        let pick = if (400..=500).contains(&w) {
            fs.iter()
                .filter(|f| f.0 >= w && f.0 <= 500)
                .min_by_key(|f| f.0)
                .or_else(|| fs.iter().filter(|f| f.0 < w).max_by_key(|f| f.0))
                .or_else(|| fs.iter().filter(|f| f.0 > 500).min_by_key(|f| f.0))
        } else if w < 400 {
            fs.iter()
                .filter(|f| f.0 <= w)
                .max_by_key(|f| f.0)
                .or_else(|| fs.iter().filter(|f| f.0 > w).min_by_key(|f| f.0))
        } else {
            fs.iter()
                .filter(|f| f.0 >= w)
                .min_by_key(|f| f.0)
                .or_else(|| fs.iter().filter(|f| f.0 < w).max_by_key(|f| f.0))
        };
        pick.map(|f| f.1).unwrap_or(w)
    }

    /// 带字重建格式（DWrite 的字重只能在 `CreateTextFormat` 时给，事后改不了）。
    pub fn format_w(
        &self,
        size: f32,
        line_box: f32,
        align: DWRITE_TEXT_ALIGNMENT,
        weight: u16,
    ) -> Result<IDWriteTextFormat> {
        unsafe {
            // 小字补墨（D4 处置）：只有「升 500 会真的落到更重的面」才升档。
            // 雅黑无 500 真面（css_weight(500)==css_weight(400)==400），升档是空操作
            // （真机 A/B：MC_SMALL_EMBOLD=0/1 两档 dump 逐字节相同、墨量差 0），
            // 故显式跳过；MiSans 私有集（500→380 Medium）照常升，历史稿不受影响。
            let wanted = embold_weight(size, weight);
            let effective = if wanted != weight && self.css_weight(wanted) == self.css_weight(weight) {
                weight // 升档落回同一字面 → 不升
            } else {
                wanted
            };
            let face_w = self.css_weight(effective);
            if std::env::var("MC_DBG_WEIGHT").is_ok() {
                eprintln!("want {} (eff {}) → face {} / 字面 {:?}", weight, effective, face_w, self.faces);
            }
            let fmt = self.factory.CreateTextFormat(
                &self.family,
                &self.collection,
                DWRITE_FONT_WEIGHT(face_w as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &HSTRING::from("zh-CN"),
            )?;
            let content = (self.ascent + self.descent) * size;
            let baseline = (line_box - content) / 2.0 + self.ascent * size;
            fmt.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line_box, baseline)?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            fmt.SetTextAlignment(align)?;
            Ok(fmt)
        }
    }

    #[allow(dead_code)]
    pub fn leading(&self, size: f32, line_box: f32) -> Result<IDWriteTextFormat> {
        self.format(size, line_box, DWRITE_TEXT_ALIGNMENT_LEADING)
    }

    #[allow(dead_code)]
    pub fn layout(
        &self,
        fmt: &IDWriteTextFormat,
        text: &str,
        width: f32,
        height: f32,
    ) -> Result<IDWriteTextLayout> {
        self.layout_num(fmt, text, width, height, false)
    }

    /// tabular = 数字等宽（对应 CSS 的 font-variant-numeric: tabular-nums）
    pub fn layout_num(
        &self,
        fmt: &IDWriteTextFormat,
        text: &str,
        width: f32,
        height: f32,
        tabular: bool,
    ) -> Result<IDWriteTextLayout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let lay = self.factory.CreateTextLayout(&wide, fmt, width, height)?;
            if tabular {
                if let Some(tp) = &self.typo {
                    let _ = lay.SetTypography(tp, DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: wide.len() as u32,
                    });
                }
            }
            Ok(lay)
        }
    }

    /// 带缓存的格式（同尺寸同对齐只建一次）
    pub fn format_cached(&self, size: f32, line_box: f32, align: u8) -> Result<IDWriteTextFormat> {
        self.format_mode(size, line_box, align, Mode::Clip)
    }

    /// 按 CSS 的 `white-space` / `text-overflow` 组合取格式：
    /// - `Clip`：`white-space:nowrap`（溢出画出去，靠裁剪收）
    /// - `Wrap`：`white-space:normal`
    /// - `Ellipsis`：`nowrap + text-overflow:ellipsis`（末尾三点，粒度 = 字符）
    pub fn format_mode(
        &self,
        size: f32,
        line_box: f32,
        align: u8,
        mode: Mode,
    ) -> Result<IDWriteTextFormat> {
        self.format_weight(size, line_box, align, mode, 400)
    }

    /// 带**字重**的格式。真字面必须在字集里（见 `new_weights`），否则 DWrite 会合成加粗。
    pub fn format_weight(
        &self,
        size: f32,
        line_box: f32,
        align: u8,
        mode: Mode,
        weight: u16,
    ) -> Result<IDWriteTextFormat> {
        let key = (size.to_bits(), line_box.to_bits(), align, mode as u8, weight);
        if let Some(f) = self.fmt_cache.borrow().get(&key) {
            return Ok(f.clone());
        }
        let a = match align {
            1 => DWRITE_TEXT_ALIGNMENT_TRAILING,
            2 => DWRITE_TEXT_ALIGNMENT_CENTER,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        };
        let f = self.format_w(size, line_box, a, weight)?;
        unsafe {
            match mode {
                Mode::Clip => {}
                Mode::Wrap => f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?,
                Mode::Ellipsis => {
                    // 粒度用「字符」而不是「词」：中文没有空格，按词粒度会整段消失
                    let sign = self.factory.CreateEllipsisTrimmingSign(&f)?;
                    f.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        },
                        &sign,
                    )?;
                }
            }
        }
        self.fmt_cache.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    /// 按 `TextSpec` 建格式（含字重）。
    pub fn format_spec(&self, t: &crate::layout::TextSpec, mode: Mode) -> Result<IDWriteTextFormat> {
        self.format_weight(t.size, t.line_h, t.align, mode, t.weight)
    }

    /// 按 `TextSpec` 建布局（含字重与**字距**）。字距走 `IDWriteTextLayout1::SetCharacterSpacing`，
    /// 单位是 DIP（CSS 的 `letter-spacing: -0.02em` = -0.02 × fontSize）。
    pub fn layout_spec(
        &self,
        t: &crate::layout::TextSpec,
        width: f32,
        height: f32,
        mode: Mode,
    ) -> Result<IDWriteTextLayout> {
        // 键里必须带字号/行高/tabular：同串同盒不同字号会串（日历 35 格最易命中）。
        // 这里拼进字符串而不是扩元组，避免动到 layout_mode/layout_cached 共用的缓存类型。
        let composite = format!("{}|{}|{}|{}", t.s, t.size, t.line_h, t.tabular as u8);
        let key = (
            t.align,
            composite,
            width.to_bits(),
            height.to_bits(),
            mode as u8,
            t.weight,
            t.spacing_em.to_bits(),
        );
        if let Some(l) = self.lay_cache.borrow().get(&key) {
            return Ok(l.clone());
        }
        let fmt = self.format_spec(t, mode)?;
        let l = self.layout_num(&fmt, &t.s, width, height, t.tabular)?;
        // 小粗体标题的拉丁字母换到 Segoe UI；字重对齐雅黑的实际描边（600/700 都落 Bold）。
        // 雅黑 Bold 的拉丁比中文轻一档，混排会像换了字体；只覆盖字母区间，数字/中文不动。
        if t.weight >= 600 && t.size <= LATIN_TITLE_MAX_PX {
            if let Some(fam) = &self.latin_family {
                for (start, len) in latin_word_ranges(&t.s) {
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: start,
                        length: len,
                    };
                    unsafe {
                        let _ = l.SetFontFamilyName(fam, range);
                        // 600 在雅黑上落 Bold(700)；Segoe UI 有真 Semibold(600)，直接用 600 会
                        // 比中文轻半档。这里跟雅黑的实际描边对齐，统一用 700。
                        let _ = l.SetFontWeight(DWRITE_FONT_WEIGHT(700), range);
                    }
                }
            }
        }
        if t.spacing_em != 0.0 {
            let px = t.spacing_em * t.size;
            let l1: IDWriteTextLayout1 = l.cast()?;
            unsafe {
                // CSS 的 letter-spacing 是「每个字符后面加」→ leading 0 / trailing px。
                // 两边都给 px 会少掉一整个字距（单字符宽度差 1.2px，整串差一倍）。
                l1.SetCharacterSpacing(
                    0.0,
                    px,
                    0.0,
                    DWRITE_TEXT_RANGE { startPosition: 0, length: t.s.encode_utf16().count() as u32 },
                )?;
            }
        }
        {
            let mut c = self.lay_cache.borrow_mut();
            if c.len() > 256 {
                c.clear();
            }
            c.insert(key, l.clone());
        }
        Ok(l)
    }

    /// 带模式的布局（缓存键含模式与包围盒，缺一个都会串——见 `布局缓存键必须含宽度`）。
    #[allow(clippy::too_many_arguments)]
    pub fn layout_mode(
        &self,
        align: u8,
        fmt: &IDWriteTextFormat,
        text: &str,
        width: f32,
        height: f32,
        tabular: bool,
        mode: Mode,
    ) -> Result<IDWriteTextLayout> {
        let key = (
            align,
            text.to_owned(),
            width.to_bits(),
            height.to_bits(),
            mode as u8,
            400u16,
            0u32,
        );
        if let Some(l) = self.lay_cache.borrow().get(&key) {
            return Ok(l.clone());
        }
        let l = self.layout_num(fmt, text, width, height, tabular)?;
        let mut c = self.lay_cache.borrow_mut();
        if c.len() > 64 {
            c.clear();
        }
        c.insert(key, l.clone());
        Ok(l)
    }

    /// 带缓存的布局（文本没变就复用；表满就整表清空，避免每秒新文本把表撑爆）
    pub fn layout_cached(
        &self,
        align: u8,
        fmt: &IDWriteTextFormat,
        text: &str,
        width: f32,
        height: f32,
        tabular: bool,
    ) -> Result<IDWriteTextLayout> {
        // 旧调用点没有 TextSpec：包一个最小 spec 走同一条路径（字重 400、字距 0）
        let spec = crate::layout::TextSpec {
            s: text.to_string(),
            size: 0.0,
            line_h: 0.0,
            weight: 400,
            wrap: false,
            align,
            tabular,
            spacing_em: 0.0,
        };
        let _ = spec;
        let key = (align, text.to_owned(), width.to_bits(), height.to_bits(), Mode::Clip as u8, 400u16, 0u32);
        if let Some(l) = self.lay_cache.borrow().get(&key) {
            return Ok(l.clone());
        }
        let l = self.layout_num(fmt, text, width, height, tabular)?;
        let mut c = self.lay_cache.borrow_mut();
        if c.len() > 64 {
            c.clear();
        }
        c.insert(key, l.clone());
        Ok(l)
    }

    pub fn family_pcwstr(&self) -> PCWSTR {
        PCWSTR(self.family.as_ptr())
    }
}

impl TextEngine {
    /// 度量一段文字（按 `max_w` 换行后的宽高）。`Measurer` 的两个 impl 都走这里，
    /// 免得「只读引用」与「可变引用」两套实现漂移。
    pub fn measure(&self, t: &crate::layout::TextSpec, max_w: f32) -> (f32, f32) {
        let mode = if t.wrap && max_w > 0.0 { Mode::Wrap } else { Mode::Clip };
        let fmt = match self.format_spec(t, mode) {
            Ok(f) => f,
            Err(_) => return (0.0, t.line_h),
        };
        let (w, h) = if max_w > 0.0 { (max_w, 4096.0) } else { (4096.0, t.line_h * 1.5) };
        let _ = &fmt;
        match self.layout_spec(t, w, h, mode) {
            Ok(l) => unsafe {
                let mut m = DWRITE_TEXT_METRICS::default();
                match l.GetMetrics(&mut m) {
                    Ok(()) => (m.width, m.height),
                    Err(_) => (0.0, t.line_h),
                }
            },
            Err(_) => (0.0, t.line_h),
        }
    }

    /// 自定义文字栅格化参数：`gamma` 与 `enhanced_contrast` 决定抗锯齿的中间调曲线。
    ///
    /// 出图默认走 [`DEFAULT_TEXT_GAMMA`]（见 `install_default_text_raster`），这里留给
    /// `--gamma/--contrast/--rmode` 做量化扫档用。
    pub fn rendering_params(
        &self,
        gamma: f32,
        enhanced_contrast: f32,
        rmode: u8,
    ) -> windows::core::Result<windows::Win32::Graphics::DirectWrite::IDWriteRenderingParams> {
        unsafe { custom_rendering_params(&self.factory, gamma, enhanced_contrast, rmode) }
    }

    /// 首行**基线到行盒顶**的距离。
    ///
    /// 不能直接用字体 ascent：行盒顶不等于 em 顶，中间隔着 half-leading
    /// `(line_height - (ascent+descent)·size) / 2`。`line-height:1` 时它是**负的**
    /// （MiSans 的字面框 1.326em 比行盒高），漏掉这一项会让基线对齐的兄弟节点
    /// 整体下移 6.2px（网络卡单位「MB/s」就是这么偏的）。
    pub fn ascent_of(&self, t: &crate::layout::TextSpec) -> f32 {
        let box_em = self.ascent + self.descent;
        let half_leading = (t.line_h - box_em * t.size) / 2.0;
        half_leading + self.ascent * t.size
    }

    /// **ink 中心相对布局盒中心的水平偏差**（正 = 墨迹偏右，单位 px）。
    ///
    /// 居中对齐（`align=2`）居的是 **advance 盒**：等宽数字的每字 advance 一样宽，
    /// 但「1」的字形在 advance 里明显偏左、右留白多，所以「10」这类串的墨迹整体
    /// 偏 +0.5px 左右，压在色块里就变成「左边松、右边紧」。日历的今日块要的是
    /// **视觉居中**，调用方按 `-bias` 微移即可（实测与像素测量差 <0.05px）。
    ///
    /// 口径来自 `IDWriteTextLayout::GetOverhangMetrics`：left/right 是墨迹相对
    /// 布局盒的溢出量（负数 = 缩进），ink 中心偏差 = (right − left) / 2。
    pub fn ink_center_bias(&self, t: &crate::layout::TextSpec, width: f32) -> f32 {
        // 高度只要够装一行（GetOverhangMetrics 的水平量与盒高无关）
        let h = t.line_h + 6.0;
        match self.layout_spec(t, width, h, Mode::Clip) {
            Ok(l) => unsafe {
                match l.GetOverhangMetrics() {
                    Ok(o) => (o.right - o.left) / 2.0,
                    Err(_) => 0.0,
                }
            },
            Err(_) => 0.0,
        }
    }

    /// **ink 中心相对布局盒中心的 (水平, 垂直) 偏差**（正 = 墨迹偏右/偏下，单位 px）。
    /// 水平口径与 [`Self::ink_center_bias`] 完全一致；垂直同理用 `GetOverhangMetrics`
    /// 的 top/bottom：`ink 中心 = 盒中心 + ((right−left)/2, (bottom−top)/2)`。
    /// 调用方要把字形墨迹精确压到色块圆心时，按 `-bias` 微移绘制原点即可。
    /// `width/height` 必须与 `draw_text` 实际用的布局盒一致，否则 overhang 盒口径不同。
    pub fn ink_center_bias_2d(
        &self,
        t: &crate::layout::TextSpec,
        width: f32,
        height: f32,
    ) -> (f32, f32) {
        match self.layout_spec(t, width, height, Mode::Clip) {
            Ok(l) => unsafe {
                match l.GetOverhangMetrics() {
                    Ok(o) => ((o.right - o.left) / 2.0, (o.bottom - o.top) / 2.0),
                    Err(_) => (0.0, 0.0),
                }
            },
            Err(_) => (0.0, 0.0),
        }
    }

    /// 文字**墨迹底边相对基线**的距离（DIP，正 = 墨迹在基线下方）。
    ///
    /// 用途：基线对齐只能保证两段文字的 baseline 相同；字号/字面不同时，字形在基线以下
    /// 的下探量不同（雅黑 16px/600 的「月」下探 2.164，13px/500 的「节」1.720），肉眼看到
    /// 的就是「底边没在一条线上」。按本函数量出两者差值、把小的那段下移即可共线。
    ///
    /// 口径与 [`Self::ink_center_bias_2d`] 一致：布局盒高取 `line_h + 6`，overhang.bottom
    /// 相对盒底（盒内为负），再减首行基线的偏移。调用方必须用与绘制相同的 `TextSpec`
    /// （字号/行高/字重/字距），否则量的不是同一枚字形。
    pub fn ink_descent(&self, t: &crate::layout::TextSpec, width: f32) -> f32 {
        let h = t.line_h + 6.0;
        match self.layout_spec(t, width, h, Mode::Clip) {
            Ok(l) => unsafe {
                match l.GetOverhangMetrics() {
                    Ok(o) => h + o.bottom - self.ascent_of(t),
                    Err(_) => 0.0,
                }
            },
            Err(_) => 0.0,
        }
    }

    /// 字体字面框（ascent, descent）的 em 比例 —— 行内元素（如单位 `<i>`）的盒子
    /// 高度是字面框而不是行高，卡片算度量时需要。
    pub fn font_box(&self) -> (f32, f32) {
        (self.ascent, self.descent)
    }
}

/// 绘制层手里只有 `&TextEngine`（没有所有权），没必要为「可变性」把所有调用点改 `&mut`。
impl crate::layout::Measurer for &TextEngine {
    fn text(&mut self, t: &crate::layout::TextSpec, max_w: f32) -> (f32, f32) {
        TextEngine::measure(self, t, max_w)
    }
    fn ascent(&mut self, t: &crate::layout::TextSpec) -> f32 {
        TextEngine::ascent_of(self, t)
    }
}

/// 拥有所有权的 `TextEngine` 也能当度量器（测试与需要 `&mut dyn Measurer` 的场合）。
impl crate::layout::Measurer for TextEngine {
    fn text(&mut self, t: &crate::layout::TextSpec, max_w: f32) -> (f32, f32) {
        self.measure(t, max_w)
    }
    fn ascent(&mut self, t: &crate::layout::TextSpec) -> f32 {
        self.ascent_of(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Option<TextEngine> {
        let p = std::path::Path::new("../assets/fonts/MiSans-Regular.ttf");
        if !p.exists() {
            eprintln!("跳过：字体不在 {}（先跑 assets/fonts/build_misans_ttf.py）", p.display());
            return None;
        }
        Some(TextEngine::new(p, "MiSans").unwrap())
    }

    /// 装齐三个字面（Regular 330 / Medium 380 / Semibold 520）的引擎 —— 选面口径的用例要用。
    fn engine3() -> Option<TextEngine> {
        let dir = std::path::Path::new("../assets/fonts");
        let files: Vec<std::path::PathBuf> =
            ["MiSans-Regular.ttf", "MiSans-Medium.ttf", "MiSans-Semibold.ttf"]
                .iter()
                .map(|n| dir.join(n))
                .filter(|p| p.exists())
                .collect();
        if files.len() < 3 {
            eprintln!("跳过：三个字面不全（{}）", dir.display());
            return None;
        }
        let refs: Vec<&std::path::Path> = files.iter().map(|p| p.as_path()).collect();
        Some(TextEngine::new_weights(&refs, "MiSans").unwrap())
    }

    /// 小粗体标题只换拉丁字母区间：中文、空格、数字、标点都留给雅黑。
    #[test]
    fn 拉丁区间按_utf16_切分且不动中文数字() {
        assert_eq!(
            latin_word_ranges("新邮件来自 Xiaomi Corporation"),
            vec![(6, 6), (13, 11)]
        );
        // 非 BMP 字符占 2 个 UTF-16 单元，后续拉丁起点要跟着走。
        assert_eq!(latin_word_ranges("😀Ab 中文"), vec![(2, 2)]);
        assert_eq!(latin_word_ranges("123 % 中文"), Vec::<(u32, u32)>::new());
        assert_eq!(latin_word_ranges(""), Vec::<(u32, u32)>::new());
        // 带重音的拉丁扩展也归入同一条。
        assert_eq!(latin_word_ranges("café"), vec![(0, 4)]);
    }

    /// CSS 字重必须落到浏览器会用的那一面：400 → Regular(330)、500 → Medium(380)、
    /// 600 → Semibold(520)。400 若落到 Medium，tnum 数字每字宽就从 595 变 604/1000 em。
    #[test]
    fn css_字重映射到正确的内部字面() {
        let Some(te) = engine3() else { return };
        let pic = |w: u16| te.css_weight(w);
        assert_eq!(pic(400), 330, "CSS 400 应取 Regular(330)，字面表 {:?}", te.faces);
        assert_eq!(pic(500), 380, "CSS 500 应取 Medium(380)，字面表 {:?}", te.faces);
        assert_eq!(pic(600), 520, "CSS 600 应取 Semibold(520)，字面表 {:?}", te.faces);
        // 往下没有更细的面时取最近的 Regular（CSS：<400 先查 ≤w 降序，再 >w 升序）
        assert_eq!(pic(300), 330, "CSS 300 应取 Regular(330)");
        // 往上没有更粗的面时不能反而变细
        assert!(pic(700) >= pic(600), "CSS 700 不该比 600 更细");
    }

    /// 系统字体集（雅黑）路径：字面表 = 标准 OS/2 值（Light200/Regular400/Bold700），
    /// `declared_css_weight` 原样返回；CSS 选面 400→Regular、500→Regular（无 500 真面，
    /// 与浏览器一致）、600→Bold。这是 2026-11-19 全栈换字体的核心字典（AC2）。
    #[test]
    fn 系统雅黑字面表与字重映射() {
        let Ok(te) = TextEngine::from_system("Microsoft YaHei") else {
            eprintln!("跳过：系统无微软雅黑（非 Windows 或精简版）");
            return;
        };
        // 字面表必须含标准 400 / 700（雅黑 Regular / Bold）
        assert!(te.faces.iter().any(|f| f.0 == 400), "雅黑应有 400 面，实得 {:?}", te.faces);
        assert!(te.faces.iter().any(|f| f.0 == 700), "雅黑应有 700 面，实得 {:?}", te.faces);
        // 400 → Regular(400)；500 → Regular（雅黑无 500 真面）；600 → Bold(700)
        assert_eq!(te.css_weight(400), 400, "CSS 400 应取 Regular(400)，实得 {}", te.css_weight(400));
        assert_eq!(te.css_weight(500), 400, "CSS 500 在雅黑应落 Regular(400)，实得 {}", te.css_weight(500));
        assert_eq!(te.css_weight(600), 700, "CSS 600 应取 Bold(700)，实得 {}", te.css_weight(600));
    }

    /// AC4 缺字探针：20 个 GB2312 外汉字（含扩展 A/B、CJK 兼容、生僻字），
    /// 在**系统字体集**里逐个查 glyph，要求每个字至少有一个系统字体能渲染（非 0 字形）。
    /// 这是「换系统字体后天然解决豆腐块」的可复跑证据（旧 MiSans GB2312 子集会全部缺字）。
    #[test]
    fn 系统字体集覆盖_gb2312_外汉字() {
        let factory = match unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) } {
            Ok(f) => f,
            Err(_) => { eprintln!("跳过：建不了 DWrite factory"); return; }
        };
        let mut coll: Option<IDWriteFontCollection> = None;
        if unsafe { factory.GetSystemFontCollection(&mut coll, false) }.is_err() {
            eprintln!("跳过：拿不到系统字体集"); return;
        }
        let coll = match coll { Some(c) => c, None => { eprintln!("跳过：系统字体集为空"); return; } };
        // 建一个「系统字体集里所有 font face」的列表（覆盖雅黑 + 宋体 + 扩展字库等）
        let mut faces: Vec<windows::Win32::Graphics::DirectWrite::IDWriteFontFace> = Vec::new();
        let n = unsafe { coll.GetFontFamilyCount() };
        for fi in 0..n {
            if let Ok(fam) = unsafe { coll.GetFontFamily(fi) } {
                let cnt = unsafe { fam.GetFontCount() };
                for gi in 0..cnt {
                    if let Ok(font) = unsafe { fam.GetFont(gi) } {
                        if let Ok(face) = unsafe { font.CreateFontFace() } {
                            faces.push(face);
                        }
                    }
                }
            }
        }
        // GB2312 之外的 20 字：扩展 A（䶮/㐀）、扩展 B（𠀀）、繁体/生僻、日文/韩文汉字等
        let chars = ['䶮','㐀','龘','靐','麤','鑫','淼','焱','垚','犇','骉','羴','鱻','掱','舙','瞐','𠀀','㙓','嘦','巭'];
        let mut miss = Vec::new();
        for ch in chars {
            let cp = ch as u32;
            let mut glyph = [0u16; 1];
            let mut covered = false;
            for face in &faces {
                let ok = unsafe { face.GetGlyphIndices(&cp, 1, glyph.as_mut_ptr()) }.is_ok();
                if ok && glyph[0] != 0 { covered = true; break; }
            }
            if !covered { miss.push(ch); }
        }
        assert!(miss.is_empty(), "系统字体集未覆盖这些 GB2312 外汉字：{:?}（共 {} faces）", miss, faces.len());
    }

    /// 选面的**后果**：400 的等宽数字是 Regular 的 594/1000 em（Medium 是 604）。
    /// 只断言 `css_weight` 的返回值不够 —— DWrite 拿到真值才真的换了面。
    #[test]
    fn css_400_的等宽数字是_regular_的宽度() {
        let Some(te) = engine3() else { return };
        let size = 100.0;
        let w = |weight: u16| {
            let spec = crate::layout::TextSpec {
                s: "0123456789".into(),
                size,
                line_h: size,
                weight,
                wrap: false,
                align: 0,
                tabular: true,
                spacing_em: 0.0,
            };
            te.measure(&spec, 4096.0).0
        };
        let w400 = w(400);
        let w500 = w(500);
        // 10 位 × 0.594 em × 100px = 594px（Medium 是 604）
        assert!(
            (w400 - 594.0).abs() < 0.5,
            "CSS 400 的 10 位 tnum 数字宽 {w400:.2}，应 = 594（Regular 594/1000 em）；\
             落到 Medium 会是 604 —— 说明选面又错了"
        );
        assert!(
            (w500 - 604.0).abs() < 1.0,
            "CSS 500（Medium）的 10 位 tnum 数字宽 {w500:.2}，应 ≈ 604"
        );
    }

    fn metrics(l: &IDWriteTextLayout) -> (f32, f32, u32) {
        unsafe {
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m).unwrap();
            (m.width, m.height, m.lineCount)
        }
    }

    /// 缓存键必须含宽度：同一段文字在同一对齐下，两个可用宽度要拿到各自的布局。
    ///
    /// 这条不是理论洁癖 —— `align=1`（trailing）的绘制是「按布局盒右缘右对齐」，
    /// 性能卡的百分比就是这么画的：先被度量按 4096 宽建过一次，再按 220 宽绘制时若
    /// 命中旧布局，数字会被右对齐到 4096 的位置，整块飞出卡片（看着像「数值消失了」）。
    #[test]
    fn 布局缓存键必须含宽度() {
        let Some(te) = engine() else { return };
        let fmt = te.format_cached(13.125, 15.09375, 1).unwrap();
        let wide = te.layout_cached(1, &fmt, "27%", 4096.0, 20.0, true).unwrap();
        let narrow = te.layout_cached(1, &fmt, "27%", 60.0, 20.0, true).unwrap();
        let (w_wide, w_narrow) = unsafe { (wide.GetMaxWidth(), narrow.GetMaxWidth()) };
        assert!((w_wide - 4096.0).abs() < 0.01, "宽盒子布局宽 = {w_wide}");
        assert!(
            (w_narrow - 60.0).abs() < 0.01,
            "窄盒子拿到旧布局（宽 {w_narrow}）= 缓存键漏了宽度"
        );
    }

    const LONG: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const SIZE: f32 = 13.125;
    const LH: f32 = 15.09375;

    #[test]
    fn 不换行模式永远单行且宽度溢出() {
        let Some(te) = engine() else { return };
        let fmt = te.format_mode(SIZE, LH, 0, Mode::Clip).unwrap();
        let l = te.layout_mode(0, &fmt, LONG, 60.0, LH, false, Mode::Clip).unwrap();
        let (w, _, lines) = metrics(&l);
        assert_eq!(lines, 1, "nowrap 必须单行");
        assert!(w > 60.0, "溢出时报告的自然宽应大于盒宽，实得 {w}");
    }

    #[test]
    fn 换行模式按盒宽折行且高等于行数乘行高() {
        let Some(te) = engine() else { return };
        let fmt = te.format_mode(SIZE, LH, 0, Mode::Wrap).unwrap();
        let l = te.layout_mode(0, &fmt, LONG, 60.0, 400.0, false, Mode::Wrap).unwrap();
        let (w, h, lines) = metrics(&l);
        assert!(lines >= 2, "60px 宽的盒子装不下 26 个字母，行数 {lines}");
        assert!(w <= 60.5, "换行后宽度不能超出盒宽，实得 {w}");
        assert!(
            (h - lines as f32 * LH).abs() < 0.6,
            "高 {h} 应 ≈ 行数 {lines} × 行高 {LH}"
        );
    }

    #[test]
    fn 中文按字符折行() {
        let Some(te) = engine() else { return };
        let fmt = te.format_mode(SIZE, LH, 0, Mode::Wrap).unwrap();
        // 中文没有空格：按词粒度会整段不折，必须按字符
        let l = te.layout_mode(0, &fmt, "迷你卡片测试歌名", 40.0, 400.0, false, Mode::Wrap).unwrap();
        let (_, _, lines) = metrics(&l);
        assert!(lines >= 2, "40px 宽装不下 8 个汉字，行数 {lines}");
    }

    #[test]
    fn 省略号把宽度收进盒内且比裁剪模式窄() {
        let Some(te) = engine() else { return };
        let clip_fmt = te.format_mode(SIZE, LH, 0, Mode::Clip).unwrap();
        let ell_fmt = te.format_mode(SIZE, LH, 0, Mode::Ellipsis).unwrap();
        let clip = te.layout_mode(0, &clip_fmt, LONG, 60.0, LH, false, Mode::Clip).unwrap();
        let ell = te.layout_mode(0, &ell_fmt, LONG, 60.0, LH, false, Mode::Ellipsis).unwrap();
        let (wc, _, lc) = metrics(&clip);
        let (we, _, le) = metrics(&ell);
        assert_eq!(lc, 1);
        assert_eq!(le, 1, "省略号不换行");
        assert!(we <= 60.5, "省略号后的宽度必须收在盒内，实得 {we}");
        assert!(we < wc - 8.0, "省略号版 {we} 应明显窄于裁剪版 {wc}（至少省一个字符宽）");
    }

    #[test]
    fn 放得下时不加省略号() {
        let Some(te) = engine() else { return };
        let clip_fmt = te.format_mode(SIZE, LH, 0, Mode::Clip).unwrap();
        let ell_fmt = te.format_mode(SIZE, LH, 0, Mode::Ellipsis).unwrap();
        let clip = te.layout_mode(0, &clip_fmt, "AB", 200.0, LH, false, Mode::Clip).unwrap();
        let ell = te.layout_mode(0, &ell_fmt, "AB", 200.0, LH, false, Mode::Ellipsis).unwrap();
        let (wc, _, _) = metrics(&clip);
        let (we, _, _) = metrics(&ell);
        assert!((wc - we).abs() < 0.01, "放得下时两模式同宽：{wc} vs {we}");
        assert!(wc < 60.0, "AB 自然宽应远小于 200，实得 {wc}");
    }

    #[test]
    fn 度量区分_nowrap_与_wrap() {
        let Some(mut te) = engine() else { return };
        use crate::layout::Measurer;
        // nowrap：宽度就是自然宽（父容器负责裁），高恒为一行
        let nowrap = crate::layout::TextSpec::new(LONG, SIZE, LH);
        let (w_clip, h_clip) = Measurer::text(&mut te, &nowrap, 60.0);
        assert!(w_clip > 200.0, "nowrap 不该被盒宽压窄，实得 {w_clip}");
        assert!((h_clip - LH).abs() < 0.6, "nowrap 高应是一行，实得 {h_clip}");
        // wrap：宽收在盒内，高按行数长上去
        let mut wrap = crate::layout::TextSpec::new(LONG, SIZE, LH);
        wrap.wrap = true;
        let (w_wrap, h_wrap) = Measurer::text(&mut te, &wrap, 60.0);
        assert!(w_wrap <= 60.5, "wrap 宽应收到盒内，实得 {w_wrap}");
        assert!(h_wrap > LH * 1.5, "wrap 高应长到多行，实得 {h_wrap}");
    }

    /// 今日块视觉居中的 ink 偏差：口径必须和真像素对得上。
    /// 参考值来自 `minicard-bin --probe calendar --ss 3`（240×180 卡、14px/600 等宽数字），
    /// 用今天块（19 宽）量左右留白反推：10 → 左 2.0 / 右 1.0（偏右 +0.50）；31 → 左 1.33 / 右 3.0（偏左 −0.83）。
    /// 之所以不直接信"居中"：DWrite 居的是 advance 盒，「1」的字形在 advance 里偏左。
    #[test]
    fn ink_偏差与像素测量同口径() {
        let Some(te) = engine3() else { return };
        let mut spec = crate::layout::TextSpec::new("10", 14.0, 17.5);
        spec.weight = 600;
        spec.tabular = true;
        spec.align = 2;
        let w = 30.857; // 240 卡去掉左右 pad 后的一个日期列宽
        let b10 = te.ink_center_bias(&spec, w);
        assert!((b10 - 0.50).abs() < 0.12, "「10」墨迹应偏右 +0.50px，实得 {b10}");
        spec.s = "31".into();
        let b31 = te.ink_center_bias(&spec, w);
        assert!((b31 + 0.83).abs() < 0.15, "「31」墨迹应偏左 −0.83px，实得 {b31}");
        spec.s = "20".into();
        let b20 = te.ink_center_bias(&spec, w);
        assert!((b20 - 0.15).abs() < 0.12, "「20」接近居中，实得 {b20}");
    }
}

/// 画一段文字：布局 → 上色 → 按 `MC_TEXT_RASTER` 走 Dw / FT / D2D。
///
/// 默认 `dw`（DWrite A8 + 分档 LUT）；`ft` 回退 FreeType，`dwrite` 回退 D2D 直画。
///
/// 2026-11-13 用户「全部都不要阴影，也不要叠模糊副本」：卡片文字不再画
/// `text-shadow`（那套「偏移 0.833px + 3×3 高斯核 9 遍低透明度副本」已整体删除）。
/// 这里只负责把正文画一遍，不再有任何影子/重影层。
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    g: &minicard_shell::gfx::Gfx,
    spec: &crate::layout::TextSpec,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    mode: Mode,
    color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    te: &TextEngine,
) -> Result<()> {
    use windows_numerics::Vector2;
    let lay = te.layout_spec(spec, w, h, mode)?;
    crate::paint::set_color(g, color)?;
    match crate::ft::raster() {
        crate::ft::Raster::Ft => {
            // DWrite 只负责排版；如果 FT 里任何一步失败，draw_layout 会把该 run 回退
            // DWrite（见 ft::Renderer），这里再兜一层布局级失败。
            if crate::ft::draw_layout(g, &lay, x, y, spec.weight).is_ok() {
                return Ok(());
            }
        }
        crate::ft::Raster::Dw => {
            // B 探针：DWrite 自己的 A8 覆盖率 + 同一个 LUT；单 run 失败回退 D2D。
            if crate::dw::draw_layout(g, &lay, x, y, spec.weight, &te.factory).is_ok() {
                return Ok(());
            }
        }
        crate::ft::Raster::D2D => {}
    }
    unsafe {
        g.d2d.DrawTextLayout(
            Vector2 { X: x, Y: y },
            &lay,
            &g.brush,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
    Ok(())
}

// ─────────────────────────── 文字栅格化参数（出图默认值） ───────────────────────────

/// 出图用的 gamma。
///
/// 实测（`--probe clock` 240×120、`--glass 0 --no-glass`，对 `_card_ref.py` 的真
/// WebView2 参考图；判据见 `docs/verify/minicard_center/_aa_edge.py`）：
///
/// | gamma | 平均差 | p95 | 墨量 | 边缘 10–90 宽度 p50 |
/// |-------|--------|-----|------|--------------------|
/// | 1.0   | 4.30   | 33  | 3614 | 1.419 |
/// | 1.4   | 3.82   | 27  | 3710 | 1.358 |
/// | 1.8（系统默认）| 3.56 | 24 | 3787 | 1.368 |
/// | **2.2** | **3.42** | **22** | **3848** | **1.330** |
///
/// DWrite 把 gamma 钳在 `[1.0, 2.2]`：给 2.6 / 3.0 得到与 2.2 **逐字节相同**的帧。
/// 参考图（Chrome/Skia）墨量 3995，2.2 比系统默认多 1.6% 墨，是这条路上能拿到的最肥一档。
pub const DEFAULT_TEXT_GAMMA: f32 = 2.2;

/// 出图用的渲染模式档位（0 = `NATURAL_SYMMETRIC`）。
///
/// 同一张卡实测：`NATURAL_SYMMETRIC` 3.42/22、`NATURAL` 4.24/28、`GDI_NATURAL` 4.50/33、
/// `OUTLINE` 4.05/28、`CLEARTYPE_*` 4.24~4.50/28~33 —— 灰阶抗锯齿下后者要么等价于
/// `NATURAL`，要么把边缘压得更硬（p50 1.33 → 1.12）。
pub const DEFAULT_TEXT_RMODE: u8 = 0;

/// 按档位建 `IDWriteRenderingParams`（gamma 与对比度都走 `IDWriteFactory1`）。
///
/// `enhanced_contrast` 只对 ClearType 有意义：GRAYSCALE 下扫 0 / 0.5 / 1.0 三档，
/// 墨量差 0.06%、边缘宽度差 0.002px（帧字节不同但肉眼与判据都不可见），所以出图不启用。
unsafe fn custom_rendering_params(
    factory: &IDWriteFactory,
    gamma: f32,
    enhanced_contrast: f32,
    rmode: u8,
) -> Result<windows::Win32::Graphics::DirectWrite::IDWriteRenderingParams> {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE_ALIASED,
        DWRITE_RENDERING_MODE_CLEARTYPE_GDI_CLASSIC, DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL,
        DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL_SYMMETRIC, DWRITE_RENDERING_MODE_GDI_NATURAL,
        DWRITE_RENDERING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
        DWRITE_RENDERING_MODE_OUTLINE,
    };
    let mode = match rmode {
        1 => DWRITE_RENDERING_MODE_NATURAL,
        2 => DWRITE_RENDERING_MODE_GDI_NATURAL,
        3 => DWRITE_RENDERING_MODE_ALIASED,
        4 => DWRITE_RENDERING_MODE_OUTLINE,
        5 => DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL,
        6 => DWRITE_RENDERING_MODE_CLEARTYPE_GDI_CLASSIC,
        7 => DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL_SYMMETRIC,
        _ => DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    };
    let f1: windows::Win32::Graphics::DirectWrite::IDWriteFactory1 = factory.cast()?;
    let p1 = f1.CreateCustomRenderingParams(
        gamma,
        enhanced_contrast,
        enhanced_contrast,
        0.0,
        DWRITE_PIXEL_GEOMETRY_FLAT,
        mode,
    )?;
    p1.cast()
}

/// 超采样时给文字加的灰阶对比度补偿：2× 盒式降采样会把字压瘦 ~3–6%，
/// 这个参数把灰阶 AA 的中间调抬回来（spike 实测 w50 1.333→1.434，接近参考 1.495）。
const SS_GRAYSCALE_CONTRAST: f32 = 0.5;

/// `IDWriteRenderingParams3`：比 v1 多出 `grayscaleEnhancedContrast` 与 `gridFitMode`。
unsafe fn install_params3(
    d2d: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    gc: f32,
    downsampled: bool,
) -> Result<()> {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_PIXEL_GEOMETRY_FLAT,
        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC,
        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC_DOWNSAMPLED,
    };
    let f: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
    let f3: IDWriteFactory3 = f.cast()?;
    let rmode = if downsampled {
        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC_DOWNSAMPLED
    } else {
        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC
    };
    let rp3 = f3.CreateCustomRenderingParams(
        DEFAULT_TEXT_GAMMA,
        0.0,
        gc,
        0.0,
        DWRITE_PIXEL_GEOMETRY_FLAT,
        rmode,
        DWRITE_GRID_FIT_MODE_DEFAULT,
    )?;
    let rp: windows::Win32::Graphics::DirectWrite::IDWriteRenderingParams = rp3.cast()?;
    d2d.SetTextRenderingParams(&rp);
    Ok(())
}

/// 把出图默认参数套到一个 D2D 设备上下文上（由 `Gfx::new` 通过钩子调用）。
fn install_default_text_raster(
    d2d: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    ss: u32,
) {
    // 实验钩子（默认不生效）：MC_TEXT_MODE=ds[+gc] / gs[+gc]
    //   ds = NATURAL_SYMMETRIC_DOWNSAMPLED（DWrite 为「高分辨率渲染后再降采样」准备的档）
    //   gs = NATURAL_SYMMETRIC + grayscaleEnhancedContrast（只影响灰阶 AA 的中间调）
    if let Ok(mode) = std::env::var("MC_TEXT_MODE") {
        if mode.starts_with("ds") || mode.starts_with("gs") {
            let downsampled = mode.starts_with("ds");
            let gc: f32 = mode[2..].trim_start_matches('+').parse().unwrap_or(0.0);
            match unsafe { install_params3(d2d, gc, downsampled) } {
                Ok(()) => minicard_shell::mlog!(
                    "文字栅格化：MC_TEXT_MODE={mode}（downsampled={downsampled}, gc={gc}）"
                ),
                Err(e) => minicard_shell::mlog!("MC_TEXT_MODE 失败（回落默认）: {e:?}"),
            }
            return;
        }
    }
    // 超采样：默认改用 params3 + 灰阶对比度补偿（不然 2× 降采样会让字变瘦）
    if ss > 1 {
        match unsafe { install_params3(d2d, SS_GRAYSCALE_CONTRAST, false) } {
            Ok(()) => minicard_shell::mlog!(
                "文字栅格化：超采样 ss={ss} → grayscaleEnhancedContrast={SS_GRAYSCALE_CONTRAST}"
            ),
            Err(e) => minicard_shell::mlog!("超采样文字参数失败（回落默认）: {e:?}"),
        }
        return;
    }
    // COM 指针不 Send，用 thread_local 缓存：每线程建一次参数对象，之后每窗只是套一遍。
    thread_local! {
        static RP: std::cell::RefCell<
            Option<windows::Win32::Graphics::DirectWrite::IDWriteRenderingParams>,
        > = const { std::cell::RefCell::new(None) };
    }
    RP.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let built = unsafe {
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .and_then(|f| custom_rendering_params(&f, DEFAULT_TEXT_GAMMA, 0.0, DEFAULT_TEXT_RMODE))
            };
            match built {
                Ok(rp) => *slot = Some(rp),
                Err(e) => {
                    minicard_shell::mlog!("文字栅格化参数创建失败（用系统默认）: {e:?}");
                    return;
                }
            }
        }
        if let Some(rp) = slot.as_ref() {
            unsafe {
                let _ = d2d.SetTextRenderingParams(rp);
            }
        }
    });
}
