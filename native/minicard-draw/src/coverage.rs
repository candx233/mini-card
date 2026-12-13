//! [S2 覆盖率] 一个字形在设备像素上的原始覆盖值：颜色前、gamma 前、gain 前。
//!
//! 2026-12-11 S1 已定：DWrite `CLEARTYPE_3x1` → 三通道平均成 A8；`rendering_mode` 按字体
//! `gasp` 表 × 设备 ppem 选 `NATURAL` / `NATURAL_SYMMETRIC`；`GRID_FIT_MODE_ENABLED` 恒开。
//! 证据：本地台账 `.engineering/font-render-20261211/s1/S1-RESULT.md`（不入库）。
//!
//! 两条容易踩的坑（S1 §3「实施注意」）：
//! 1. `CLEARTYPE_3x1` 的 bounds 与灰阶不是一套（左缘常多 1px），落点必须用**本次纹理类型
//!    自己的 bounds**，不能沿用 `ALIASED_1x1` 的。`Mask.left/top` 就是这个 bounds。
//! 2. 覆盖率层只回答「盖了多少」：不带颜色、不带 LUT、不带 gain，也不读字重。字重由选面层
//!    （S4）负责，混合曲线由 S3 负责，本模块只输出 0..255 的 alpha。
//!
//! 本文件由 S2 负责人实现；`text.rs` 的接线由 lead 做。

use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::core::{Interface, BOOL};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory2, IDWriteFontFace, IDWriteFontFace2, DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN,
    DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_MATRIX, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_RENDERING_MODE, DWRITE_RENDERING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    DWRITE_TEXTURE_CLEARTYPE_3x1, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
};

/// OpenType 表 tag：`'gasp'`（标准形式：首字节在最高位）。
///
/// **坑**：DWrite `TryGetFontTable` 在 Windows 上实际按内存字节序解析（'g' 在最低位，
/// 即 0x70736167）；实测 0x67617370 返回 `exists=false`。`font_table()` 两种都试，故常量
/// 保持标准形式即可。
const TAG_GASP: u32 = 0x6761_7370;
/// OpenType 表 tag：`'maxp'`。
const TAG_MAXP: u32 = 0x6d61_7870;

/// `gasp` flags 的 bit 3：对称平滑。置位 → `NATURAL_SYMMETRIC`，否则 `NATURAL`。
/// 与 Rune `raster/windows/direct_write.rs` 的 `SYMMETRIC_SMOOTHING` 同值。
const GASP_SYMMETRIC_SMOOTHING: u16 = 0x0008;
/// 没有 `gasp` 表时的兜底阈值：ppem > 20 一律对称平滑（GDI 在 20px 以下才关平滑）。
const FALLBACK_SYMMETRIC_ABOVE_PPEM: f32 = 20.0;

/// 提示档：`NATURAL`（GDI 兼容的 hint，小字用）。可直接进 `quant::GlyphKey::hint_tier`。
pub const HINT_NATURAL: u8 = 0;
/// 提示档：`NATURAL_SYMMETRIC`（对称平滑，大字用）。
pub const HINT_SYMMETRIC: u8 = 1;

/// 一个字形掩码（行优先 u8，未上色）。
#[derive(Clone, Debug, Default)]
pub struct Mask {
    pub w: u32,
    pub h: u32,
    /// 纹理左上角相对**笔位原点**（设备像素、y 向下）的偏移（可负）。
    pub left: i32,
    pub top: i32,
    /// `w * h` 个覆盖率字节（行优先，与 `left/top` 对齐）。
    pub a: Vec<u8>,
}

impl Mask {
    /// 空白字形（空格/控制符等没有墨迹的字形）：调用方直接跳过，不需要回退 D2D。
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// 覆盖率总和 `Σa`。与 S1 的「墨量」同口径，供诊断/单测做 A/B。
    pub fn ink(&self) -> u64 {
        self.a.iter().map(|&b| b as u64).sum()
    }
}

/// 一次栅格请求。
///
/// `face`/`factory2` 与 `raster()` 的两个显式参数必须是**同一对对象**：`raster` 以显式参数
/// 为准，这里的字段只是让调用方能把一次请求整体持有/传递（缓存键、日志、诊断用）。
#[derive(Clone, Debug)]
pub struct RasterJob<'a> {
    pub face: &'a IDWriteFontFace,
    pub factory2: &'a IDWriteFactory2,
    pub glyph: u16,
    /// 设备像素字号（= DIP 字号 × ppd），不是 DIP。
    pub ppem: f32,
    /// 1/4 px 相位，v1 恒 0；进 `transform.dx` 与缓存键。
    pub phase_x: f32,
    /// 调用方已判定是彩色字形（COLR/CPAL、bitmap emoji）时置 true：直接 `None` 回退 D2D。
    /// 未判定也没关系，`raster` 自己还会查 `IDWriteFontFace2::IsColorFont`。
    pub color_glyph: bool,
    /// 仅诊断/日志用。覆盖率层不按字重分支（S4 的选面才是字重）。
    pub weight: u16,
}

/// 栅格一个字形，返回设备像素上的未上色 A8 覆盖率。
///
/// - 彩色字体 / 彩色字形返回 `None`，调用方回退 D2D（`TranslateColorGlyphRun` 是 S7 的事）；
/// - 空白字形返回 `Some(空 Mask)`（`is_empty()` 为真），**不是** `None`：避免调用方对空格
///   整段回退 D2D；
/// - 其它失败（COM 调用、纹理创建）返回 `None`，调用方回退 D2D。
///
/// 返回的 `left/top` 是 `CLEARTYPE_3x1` 自己的 bounds（相对笔位原点），调用方落点应为
/// `origin + (left, top)`；不要再用灰阶路径的 bounds 校正。
pub fn raster(
    face: &IDWriteFontFace,
    factory2: &IDWriteFactory2,
    job: &RasterJob<'_>,
) -> Option<Mask> {
    if job.color_glyph {
        return None;
    }
    if !job.ppem.is_finite() || job.ppem <= 0.0 || !job.phase_x.is_finite() {
        return None;
    }
    // 彩色字体（如 Segoe UI Emoji）：A8 路径产不出彩色，交给 D2D 直画。
    if is_color_face(face) {
        return None;
    }
    let mode = rendering_mode(face, job.ppem);
    raster_clear_type(face, factory2, job, mode)
}

/// 该字面在这一 ppem 下的模式档（0 = `NATURAL`，1 = `NATURAL_SYMMETRIC`）。
///
/// 与 `raster` 内部用同一套规则，供缓存键/日志使用。注意它会读字体表（`gasp`/`maxp`）：
/// 缓存键里已经含 `face + ppem` 时，模式档其实是它的函数，不必每帧对每个字形重算。
pub fn hint_tier(face: &IDWriteFontFace, ppem: f32) -> u8 {
    if symmetric_mode(face, ppem) {
        HINT_SYMMETRIC
    } else {
        HINT_NATURAL
    }
}

/// 按字体 `gasp` × 设备 ppem 选 `DWRITE_RENDERING_MODE`。
fn rendering_mode(face: &IDWriteFontFace, ppem: f32) -> DWRITE_RENDERING_MODE {
    if symmetric_mode(face, ppem) {
        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
    } else {
        DWRITE_RENDERING_MODE_NATURAL
    }
}

/// 是否该用 `NATURAL_SYMMETRIC`（true = 对称平滑）。
fn symmetric_mode(face: &IDWriteFontFace, ppem: f32) -> bool {
    let ranges = font_table(face, TAG_GASP)
        .map(|t| parse_gasp(&t))
        .unwrap_or_default();
    // 快路径：gasp 命中区间时不需要再读 maxp（常见字体最后一段是 0xFFFF，几乎总命中）。
    if let Some((_, flags)) = gasp_range(ppem, &ranges) {
        return flags & GASP_SYMMETRIC_SMOOTHING != 0;
    }
    let hinted = font_table(face, TAG_MAXP)
        .map(|t| maxp_hinted(&t))
        .unwrap_or(false);
    mode_for(ppem, &[], hinted)
}

/// 解析 `gasp` 表，返回 `(max_ppem, flags)` 列表（按原表顺序）。
///
/// 表结构：`version: u16` + `numRanges: u16` + `numRanges × (max_ppem: u16, flags: u16)`，
/// 大端。与 Rune `gasp()` 一致：`version < 1` 视为无效；区间截断时只返回已完整解析的部分。
pub fn parse_gasp(data: &[u8]) -> Vec<(u16, u16)> {
    if data.len() < 4 {
        return Vec::new();
    }
    let version = u16::from_be_bytes([data[0], data[1]]);
    if version < 1 {
        return Vec::new();
    }
    let count = u16::from_be_bytes([data[2], data[3]]) as usize;
    let mut ranges = Vec::with_capacity(count);
    for i in 0..count {
        let at = 4 + i * 4;
        let Some(chunk) = data.get(at..at + 4) else {
            break;
        };
        ranges.push((
            u16::from_be_bytes([chunk[0], chunk[1]]),
            u16::from_be_bytes([chunk[2], chunk[3]]),
        ));
    }
    ranges
}

/// 由 `gasp` 分档决定用不用 `NATURAL_SYMMETRIC`（true = 用）。
///
/// 规则与 Rune `rendering_mode()` 一致：
/// 1. ppem 先按 1/64 圆整（`(ppem * 64).round() / 64`），再四舍五入成整数去比 `max_ppem`；
/// 2. 取第一个 `round(gdi_ppem) <= max_ppem` 的区间，看 `flags & 0x0008`；
/// 3. 没命中任何区间 → 按 Rune 兜底：`ppem > 20.0 || 无 TrueType 指令` → 对称平滑。
///
/// `ranges` 为空即「字体没有可用 gasp」。
pub fn mode_for(ppem: f32, ranges: &[(u16, u16)], hinted: bool) -> bool {
    match gasp_range(ppem, ranges) {
        Some((_, flags)) => flags & GASP_SYMMETRIC_SMOOTHING != 0,
        None => ppem > FALLBACK_SYMMETRIC_ABOVE_PPEM || !hinted,
    }
}

/// 在 `gasp` 区间里找第一个覆盖该 ppem 的区间；没有 gasp 或 ppem 超出所有区间返回 `None`。
///
/// ppem 先按 1/64 圆整（`(ppem * 64).round() / 64`），再四舍五入成整数去比 `max_ppem`，
/// 与 Rune 的 `gdi` 口径一致。
fn gasp_range(ppem: f32, ranges: &[(u16, u16)]) -> Option<(u16, u16)> {
    let gdi = ((ppem * 64.0).round() / 64.0).max(1.0);
    ranges
        .iter()
        .copied()
        .find(|&(max_ppem, _)| gdi.round() as i32 <= max_ppem as i32)
}

/// 把 `CLEARTYPE_3x1` 的 `3 × w × h` 个字节（每像素 3 个通道）平均成 `w × h` 个 A8。
///
/// 与 Skia `kGenA8FromLCD` / Rune 的取法一致：每个像素的三通道相加整除 3；尾部不足一个
/// 像素的字节直接忽略。
pub fn avg3(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks_exact(3)
        .map(|px| ((px[0] as u32 + px[1] as u32 + px[2] as u32) / 3) as u8)
        .collect()
}

/// 读字体表的原始字节（`TryGetFontTable` + `ReleaseFontTable`）。
///
/// 返回前已经把表数据拷出并释放了 table context；取不到（表不存在/调用失败）返回 `None`。
fn font_table(face: &IDWriteFontFace, tag: u32) -> Option<Vec<u8>> {
    // DWrite 的 opentype tag 字节序在文档/实现间有过歧义：两种都试，先按首个字节在最高位。
    for t in [tag, tag.swap_bytes()] {
        if let Some(data) = font_table_tag(face, t) {
            return Some(data);
        }
    }
    None
}

fn font_table_tag(face: &IDWriteFontFace, tag: u32) -> Option<Vec<u8>> {
    unsafe {
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut size: u32 = 0;
        let mut context: *mut c_void = std::ptr::null_mut();
        let mut exists = BOOL(0);
        let hr = face.TryGetFontTable(tag, &mut data, &mut size, &mut context, &mut exists);
        hr.ok()?;
        let table = if exists.as_bool() && !data.is_null() && size > 0 {
            Some(std::slice::from_raw_parts(data as *const u8, size as usize).to_vec())
        } else {
            None
        };
        // 成功返回的 context 必须配对释放，否则每次读表泄漏一个引用。
        if !context.is_null() {
            face.ReleaseFontTable(context);
        }
        table
    }
}

/// 字体是否带 TrueType 指令：`maxp` 版本 1.0 且 `maxSizeOfInstructions > 0`。
///
/// 与 Rune `hinted()` 一致。`maxp` 缺失/太短/CFF 轮廓 → 视为没有指令。
fn maxp_hinted(data: &[u8]) -> bool {
    if data.len() < 32 || data[0..4] != [0, 1, 0, 0] {
        return false;
    }
    u16::from_be_bytes([data[26], data[27]]) > 0
}

/// `IDWriteFontFace2::IsColorFont`；拿不到 Face2（Win7）时按非彩色处理。
fn is_color_face(face: &IDWriteFontFace) -> bool {
    match face.cast::<IDWriteFontFace2>() {
        Ok(face2) => unsafe { face2.IsColorFont().as_bool() },
        Err(_) => false,
    }
}

/// 真正调 DWrite 的栅格：`CLEARTYPE_3x1` + `GRID_FIT_ENABLED`，em = 设备 ppem，transform 只带相位。
fn raster_clear_type(
    face: &IDWriteFontFace,
    factory2: &IDWriteFactory2,
    job: &RasterJob<'_>,
    mode: DWRITE_RENDERING_MODE,
) -> Option<Mask> {
    let glyph = job.glyph;
    let advance = 0.0f32;
    let offset = DWRITE_GLYPH_OFFSET::default();
    let mut run = DWRITE_GLYPH_RUN {
        fontFace: ManuallyDrop::new(Some(face.clone())),
        fontEmSize: job.ppem,
        glyphCount: 1,
        glyphIndices: &glyph,
        glyphAdvances: &advance,
        glyphOffsets: &offset,
        isSideways: false.into(),
        bidiLevel: 0,
    };
    // em 已经是设备像素，所以这里只留相位；dy 恒 0（v1 只做 x 相位）。
    let transform = DWRITE_MATRIX {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        dx: job.phase_x,
        dy: 0.0,
    };
    let out = unsafe { glyph_mask(factory2, &run, &transform, mode) };
    // `DWRITE_GLYPH_RUN.fontFace` 是 ManuallyDrop：clone 进来的引用必须自己放。
    unsafe { ManuallyDrop::drop(&mut run.fontFace) };
    out
}

unsafe fn glyph_mask(
    factory2: &IDWriteFactory2,
    run: &DWRITE_GLYPH_RUN,
    transform: &DWRITE_MATRIX,
    mode: DWRITE_RENDERING_MODE,
) -> Option<Mask> {
    let analysis = factory2
        .CreateGlyphRunAnalysis(
            run,
            Some(transform),
            mode,
            DWRITE_MEASURING_MODE_NATURAL,
            DWRITE_GRID_FIT_MODE_ENABLED,
            DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
            0.0,
            0.0,
        )
        .ok()?;
    // bounds 必须用 CLEARTYPE_3x1 自己的；灰阶那套常窄 1px（S1 §3）。
    let bounds = analysis
        .GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)
        .ok()?;
    let w = (bounds.right - bounds.left).max(0) as u32;
    let h = (bounds.bottom - bounds.top).max(0) as u32;
    if w == 0 || h == 0 {
        return Some(Mask::default());
    }
    let mut rgb = vec![0u8; w as usize * h as usize * 3];
    analysis
        .CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &bounds, &mut rgb)
        .ok()?;
    Some(Mask {
        w,
        h,
        left: bounds.left,
        top: bounds.top,
        a: avg3(&rgb),
    })
}

#[cfg(test)]
mod tests {
    use super::{avg3, maxp_hinted, mode_for, parse_gasp, Mask};

    /// 构造 `gasp` 表：4 字节头 + 每个区间 4 字节。
    fn gasp_table(version: u16, ranges: &[(u16, u16)]) -> Vec<u8> {
        let mut t = Vec::with_capacity(4 + ranges.len() * 4);
        t.extend_from_slice(&version.to_be_bytes());
        t.extend_from_slice(&(ranges.len() as u16).to_be_bytes());
        for &(max_ppem, flags) in ranges {
            t.extend_from_slice(&max_ppem.to_be_bytes());
            t.extend_from_slice(&flags.to_be_bytes());
        }
        t
    }

    #[test]
    fn parse_gasp_reads_version_1_ranges() {
        // 8 字节：版本 1、1 个区间（雅黑 Regular 的 21ppem 分界）。
        let one = gasp_table(1, &[(21, 0x0000)]);
        assert_eq!(one.len(), 8);
        assert_eq!(parse_gasp(&one), vec![(21, 0x0000)]);

        // 12 字节：版本 1、2 个区间（16ppem 分界 + 65535 兜底，带对称平滑位）。
        let two = gasp_table(1, &[(16, 0x0000), (0xFFFF, 0x0008)]);
        assert_eq!(two.len(), 12);
        assert_eq!(
            parse_gasp(&two),
            vec![(16, 0x0000), (0xFFFF, 0x0008)]
        );

        // version >= 1 都接受（Rune 只拒绝 <1）。
        assert_eq!(
            parse_gasp(&gasp_table(2, &[(0xFFFF, 0x0008)])),
            vec![(0xFFFF, 0x0008)]
        );
    }

    #[test]
    fn parse_gasp_rejects_version_0_and_stops_at_truncation() {
        assert!(parse_gasp(&gasp_table(0, &[(21, 0)])).is_empty());
        assert!(parse_gasp(&[]).is_empty());
        assert!(parse_gasp(&[0, 1]).is_empty());
        // 头声明 1 个区间但一个字节都没有：不越界，返回空。
        assert!(parse_gasp(&[0, 1, 0, 1]).is_empty());
        // 声明 2 个区间、只给到第 1 个：返回已完整的 1 个。
        let mut truncated = gasp_table(1, &[(21, 0x0000), (0xFFFF, 0x0008)]);
        truncated.truncate(10);
        assert_eq!(parse_gasp(&truncated), vec![(21, 0x0000)]);
    }

    /// 雅黑 Regular：≤21ppem → NATURAL，以上 → NATURAL_SYMMETRIC。
    const YAHEI_REGULAR: [(u16, u16); 2] = [(21, 0x0000), (0xFFFF, 0x0008)];
    /// 雅黑 Bold：分界在 16ppem。
    const YAHEI_BOLD: [(u16, u16); 2] = [(16, 0x0000), (0xFFFF, 0x0008)];

    #[test]
    fn mode_for_picks_gasp_band() {
        for ppem in [11.0, 13.0, 14.5, 16.0, 21.0] {
            assert!(
                !mode_for(ppem, &YAHEI_REGULAR, true),
                "regular {ppem} expect NATURAL"
            );
        }
        for ppem in [21.5, 22.0, 36.0, 72.0] {
            assert!(
                mode_for(ppem, &YAHEI_REGULAR, true),
                "regular {ppem} expect NATURAL_SYMMETRIC"
            );
        }
        for ppem in [13.5, 16.0] {
            assert!(
                !mode_for(ppem, &YAHEI_BOLD, true),
                "bold {ppem} expect NATURAL"
            );
        }
        for ppem in [17.0, 22.0] {
            assert!(
                mode_for(ppem, &YAHEI_BOLD, true),
                "bold {ppem} expect NATURAL_SYMMETRIC"
            );
        }
    }

    #[test]
    fn mode_for_rounds_ppem_to_1_64_then_integer() {
        // 21.4 → (21.4*64).round()/64 = 21.40625 → 21 → NATURAL。
        assert!(!mode_for(21.4, &YAHEI_REGULAR, false));
        // 21.5 → 整数 22（.round() 半数远离零）→ SYMMETRIC。
        assert!(mode_for(21.5, &YAHEI_REGULAR, false));
        // 1/128 的抖动在 1/64 圆整后仍是 21 → NATURAL。
        assert!(!mode_for(21.0 + 1.0 / 128.0, &YAHEI_REGULAR, false));
    }

    #[test]
    fn mode_for_only_reads_symmetric_smoothing_bit() {
        assert!(!mode_for(13.0, &[(0xFFFF, 0x0000)], false));
        assert!(mode_for(13.0, &[(0xFFFF, 0x0008)], true));
        assert!(mode_for(13.0, &[(0xFFFF, 0x0009)], true));
        assert!(!mode_for(13.0, &[(0xFFFF, 0x0004)], true));
    }

    #[test]
    fn mode_for_falls_back_like_rune() {
        // 没有 gasp：≤20ppem 且带 TT 指令 → NATURAL。
        for ppem in [9.0, 13.0, 20.0] {
            assert!(!mode_for(ppem, &[], true), "hinted {ppem} expect NATURAL");
        }
        // >20ppem → SYMMETRIC。
        assert!(mode_for(20.5, &[], true));
        // 没有 TT 指令（CFF/缺 maxp）→ SYMMETRIC。
        assert!(mode_for(13.0, &[], false));
        // 有 gasp 但 ppem 超出所有区间：同样落回兜底。
        assert!(mode_for(17.0, &[(16, 0x0000)], false));
    }

    #[test]
    fn avg3_averages_three_channels_per_pixel() {
        assert_eq!(avg3(&[0, 0, 0]), vec![0]);
        assert_eq!(avg3(&[255, 255, 255]), vec![255]);
        assert_eq!(avg3(&[255, 0, 0]), vec![85]);
        assert_eq!(avg3(&[1, 2, 3]), vec![2]);
        assert_eq!(avg3(&[127, 128, 129]), vec![128]);
        // 逐像素独立，不跨像素累加。
        assert_eq!(
            avg3(&[0, 0, 0, 255, 255, 255, 10, 20, 30]),
            vec![0, 255, 20]
        );
    }

    #[test]
    fn avg3_ignores_incomplete_tail() {
        assert_eq!(avg3(&[1, 2, 3, 200]), vec![2]);
        assert!(avg3(&[1, 2]).is_empty());
        assert!(avg3(&[]).is_empty());
    }

    fn maxp_table(max_size_of_instructions: u16) -> Vec<u8> {
        let mut t = vec![0u8; 32];
        t[0..4].copy_from_slice(&[0, 1, 0, 0]);
        t[26..28].copy_from_slice(&max_size_of_instructions.to_be_bytes());
        t
    }

    #[test]
    fn maxp_hinted_requires_version_1_and_instructions() {
        assert!(maxp_hinted(&maxp_table(32)));
        assert!(!maxp_hinted(&maxp_table(0)));
        assert!(!maxp_hinted(&[0, 1, 0, 0])); // 太短
        let mut cff = maxp_table(32);
        cff[3] = 1; // 版本 0.0.0.1：不是 TrueType 轮廓
        assert!(!maxp_hinted(&cff));
    }

    #[test]
    fn mask_helpers() {
        let empty = Mask::default();
        assert!(empty.is_empty());
        assert_eq!(empty.ink(), 0);

        let mask = Mask {
            w: 2,
            h: 1,
            left: -1,
            top: -3,
            a: vec![0, 255],
        };
        assert!(!mask.is_empty());
        assert_eq!(mask.ink(), 255);
    }
}
