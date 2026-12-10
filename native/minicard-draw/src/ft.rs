//! FreeType 字形栅格化（Phase 1）：DWrite 继续排版，只把 `DrawGlyphRun` 里的字形
//! 换成 FreeType 的位图。
//!
//! 2026-12-09 起产品默认是 `dw.rs`（DWrite 自己的 A8 覆盖率 + 分档 LUT）；本模块
//! 保留为 `MC_TEXT_RASTER=ft` 的整条回退/对照路径。两者共用 DWrite 排版与行盒。
//!
//! 为什么这样做：DWrite 的 layout/shaping/fallback 已经是对的，重写排版风险很高；
//! FreeType 只负责 `glyph_id → alpha bitmap`，位置/advance 仍用 DWrite 给的。
//!
//! 开关：`MC_TEXT_RASTER=ft`；`MC_FT_HINT=none` 走无 hinting，默认 native hinting。
//! 失败（字体流取不到、FT 加载失败、彩色字体等）整段回退 DWrite。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::ptr;
use std::slice;

use freetype_sys::{
    FT_Done_Face, FT_Done_FreeType, FT_Face, FT_Init_FreeType, FT_Library, FT_Load_Glyph,
    FT_New_Memory_Face, FT_Render_Glyph, FT_Set_Char_Size, FT_LOAD_DEFAULT, FT_LOAD_NO_HINTING,
    FT_LOAD_TARGET_LIGHT,
    FT_PIXEL_MODE_GRAY, FT_RENDER_MODE_NORMAL,
};
use minicard_shell::gfx::Gfx;
use windows::core::{implement, Interface, BOOL, Ref, Result};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, ID2D1Bitmap,
    ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFontFace, IDWriteInlineObject, IDWritePixelSnapping_Impl, IDWriteTextRenderer,
    IDWriteTextRenderer_Impl, DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_MATRIX,
    DWRITE_MEASURING_MODE, DWRITE_STRIKETHROUGH, DWRITE_UNDERLINE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

/// 字形缓存 key：face 的 reference-key 哈希 + glyph + 像素大小 + hint 档。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct GlyphKey {
    face: u64,
    glyph: u16,
    px: u32,
    hint: u8,
    color: u32,
}

struct FaceEntry {
    _data: Vec<u8>,
    face: FT_Face,
}

impl Drop for FaceEntry {
    fn drop(&mut self) {
        unsafe {
            if !self.face.is_null() {
                FT_Done_Face(self.face);
            }
        }
    }
}

struct GlyphEntry {
    bmp: ID2D1Bitmap,
    left: i32,
    top: i32,
    w: u32,
    h: u32,
}

struct FtCache {
    lib: FT_Library,
    faces: HashMap<u64, FaceEntry>,
    glyphs: HashMap<GlyphKey, GlyphEntry>,
}

impl Drop for FtCache {
    fn drop(&mut self) {
        self.glyphs.clear();
        self.faces.clear();
        unsafe {
            if !self.lib.is_null() {
                FT_Done_FreeType(self.lib);
            }
        }
    }
}

impl FtCache {
    fn new() -> Option<Self> {
        let mut lib: FT_Library = ptr::null_mut();
        let err = unsafe { FT_Init_FreeType(&mut lib) };
        if err != 0 || lib.is_null() {
            return None;
        }
        Some(Self {
            lib,
            faces: HashMap::new(),
            glyphs: HashMap::new(),
        })
    }

    /// 按 DWrite 的 font face 取/建 FT face。字体字节来自 DWrite 的文件流，
    /// 不硬编码 `msyh.ttc`，fallback 字体也能走同一条路。
    fn face(&mut self, font_face: &IDWriteFontFace) -> Option<(u64, FT_Face)> {
        // 先只取 reference key 做缓存查找；字体字节很贵（msyh.ttc ~19MB），
        // 绝不能每次 draw_text 都读一遍。
        let (key_bytes, _index) = unsafe { font_face_key(font_face) }?;
        let key = hash_bytes(&key_bytes);
        if let Some(e) = self.faces.get(&key) {
            return Some((key, e.face));
        }
        let (key2, index, data) = unsafe { font_face_bytes(font_face) }?;
        let key = hash_bytes(&key2);
        if let Some(e) = self.faces.get(&key) {
            return Some((key, e.face));
        }
        let mut face: FT_Face = ptr::null_mut();
        let err = unsafe {
            FT_New_Memory_Face(
                self.lib,
                data.as_ptr(),
                data.len() as _,
                index as _,
                &mut face,
            )
        };
        if err != 0 || face.is_null() {
            return None;
        }
        self.faces.insert(key, FaceEntry { _data: data, face });
        Some((key, face))
    }
}

/// 文字栅格后端。
///
/// - `D2D`：Direct2D 直接画（DWrite 自带 gamma），探针默认、故障兜底；
/// - `Ft`：现役 DWrite 排版 + FreeType 栅格 + 覆盖率 LUT；
/// - `Dw`：B 探针——DWrite 排版 + `IDWriteGlyphRunAnalysis` 出 A8 + 同一个 LUT。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raster {
    D2D,
    Ft,
    Dw,
}

thread_local! {
    static FT_CACHE: RefCell<Option<FtCache>> = const { RefCell::new(None) };
    /// 临时覆盖：卡片预览等需要保持 DWrite 的路径用 `dwrite_scope()`。
    static ENABLE_OVERRIDE: std::cell::Cell<Option<Raster>> = const { std::cell::Cell::new(None) };
}

/// 在当前作用域内强制走 Direct2D（卡片预览与桌面真卡保持一致）。
pub struct DwriteScope {
    prev: Option<Raster>,
}

impl Drop for DwriteScope {
    fn drop(&mut self) {
        ENABLE_OVERRIDE.with(|c| c.set(self.prev));
    }
}

pub fn dwrite_scope() -> DwriteScope {
    ENABLE_OVERRIDE.with(|c| {
        let prev = c.get();
        c.set(Some(Raster::D2D));
        DwriteScope { prev }
    })
}

fn with_cache<R>(f: impl FnOnce(&mut FtCache) -> R) -> Option<R> {
    FT_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = FtCache::new();
        }
        slot.as_mut().map(f)
    })
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    // reference key 本身已经足够唯一；用默认 hasher 压成 u64 做 map key。
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// 字形缓存用的 face 身份：字体文件 reference key + TTC face index。
///
/// **必须带 index**：`msyh.ttc` 里同时有「雅黑」和「雅黑 UI」，只 hash 文件 key
/// 会让两个 face 共用同一份字形缓存。FT 路径的历史 key 只有文件 key（暂不动，
/// 避免改变现役基线）；Dw 探针从第一天就按正确口径来。
pub(crate) unsafe fn face_identity(font_face: &IDWriteFontFace) -> Option<u64> {
    let (key, index) = font_face_key(font_face)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    index.hash(&mut h);
    // 合成粗体/斜体是同一个 face 的不同栅格结果，必须进 key。
    font_face.GetSimulations().0.hash(&mut h);
    Some(h.finish())
}

/// 只取 DWrite 字体文件的 reference key + face index（不读字体字节）。
unsafe fn font_face_key(font_face: &IDWriteFontFace) -> Option<(Vec<u8>, u32)> {
    let mut count = 0u32;
    font_face.GetFiles(&mut count, None).ok()?;
    if count == 0 {
        return None;
    }
    let mut files: Vec<Option<windows::Win32::Graphics::DirectWrite::IDWriteFontFile>> =
        vec![None; count as usize];
    font_face
        .GetFiles(&mut count, Some(files.as_mut_ptr()))
        .ok()?;
    let file = files.into_iter().flatten().next()?;
    let mut key_ptr: *mut c_void = ptr::null_mut();
    let mut key_size = 0u32;
    file.GetReferenceKey(&mut key_ptr, &mut key_size).ok()?;
    if key_ptr.is_null() || key_size == 0 {
        return None;
    }
    let key = slice::from_raw_parts(key_ptr as *const u8, key_size as usize).to_vec();
    Some((key, font_face.GetIndex()))
}

/// 从 DWrite 字体文件流读整份字体字节 + face index。
unsafe fn font_face_bytes(font_face: &IDWriteFontFace) -> Option<(Vec<u8>, u32, Vec<u8>)> {
    let mut count = 0u32;
    font_face.GetFiles(&mut count, None).ok()?;
    if count == 0 {
        return None;
    }
    let mut files: Vec<Option<windows::Win32::Graphics::DirectWrite::IDWriteFontFile>> =
        vec![None; count as usize];
    font_face
        .GetFiles(&mut count, Some(files.as_mut_ptr()))
        .ok()?;
    let file = files.into_iter().flatten().next()?;

    let mut key_ptr: *mut c_void = ptr::null_mut();
    let mut key_size = 0u32;
    file.GetReferenceKey(&mut key_ptr, &mut key_size).ok()?;
    if key_ptr.is_null() || key_size == 0 {
        return None;
    }
    let key = slice::from_raw_parts(key_ptr as *const u8, key_size as usize).to_vec();

    let loader = file.GetLoader().ok()?;
    let stream = loader.CreateStreamFromKey(key_ptr, key_size).ok()?;
    let size = stream.GetFileSize().ok()?;
    if size == 0 {
        return None;
    }
    let mut frag: *mut c_void = ptr::null_mut();
    let mut ctx: *mut c_void = ptr::null_mut();
    stream
        .ReadFileFragment(&mut frag, 0, size, &mut ctx)
        .ok()?;
    if frag.is_null() {
        stream.ReleaseFileFragment(ctx);
        return None;
    }
    let data = slice::from_raw_parts(frag as *const u8, size as usize).to_vec();
    stream.ReleaseFileFragment(ctx);
    Some((key, font_face.GetIndex(), data))
}

pub fn enabled() -> bool {
    raster() == Raster::Ft
}

/// 当前文字栅格后端（进程启动时定一次；`dwrite_scope()` 可临时覆盖）。
pub fn raster() -> Raster {
    if let Some(v) = ENABLE_OVERRIDE.with(|c| c.get()) {
        return v;
    }
    static MODE: std::sync::OnceLock<Raster> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("MC_TEXT_RASTER") {
        Ok(v) if v.eq_ignore_ascii_case("ft") => Raster::Ft,
        Ok(v) if v.eq_ignore_ascii_case("dw") => Raster::Dw,
        _ => Raster::D2D,
    })
}

/// hinting 档：0 = native（TrueType bytecode，双向 grid fit，默认）、
/// 1 = none（无 hinting）、2 = light（light autohinter，只对齐竖直主干、尽量保形）。
///
/// `light` 是 2026-12-06 的 A/B 新增：DWrite 的 `NATURAL_SYMMETRIC` 只做纵向
/// grid fit，FreeType 的 native 会连横向主干一起吸附，粗体 CJK 会明显变胖
/// （15px/700 实测墨量比 Chromium 高 16%）。light 是同口径的对照档。
fn hint_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("MC_FT_HINT") {
        Ok(v) if v.eq_ignore_ascii_case("none") => 1,
        Ok(v) if v.eq_ignore_ascii_case("light") => 2,
        _ => 0,
    })
}

fn load_flags_for(mode: u8) -> i32 {
    match mode {
        1 => FT_LOAD_NO_HINTING,
        2 => FT_LOAD_TARGET_LIGHT,
        _ => FT_LOAD_DEFAULT,
    }
}

/// 粗体（>=600）的 hinting 档：**按字号分两档**。
///
/// - 15px 及以上的粗体（设置页/外观页节标题）走 `light`：雅黑 Bold 在 15px 的横干
///   约 2.2px，native 双向 grid fit 会吸附成 2–3 整像素，字腔糊死（2026-12-06 反馈）。
/// - 14px 以下的小粗体（卡片库 tile 标题 13.5px/600）走 `native`：`light` 会把
///   「盘」顶上那一撇这类又短又细的笔画压没（实测 raw 覆盖率只剩 26/11，合成后
///   几乎不可见）；native 保住 3px 的撇，且「加」的口字框也仍然通透。
///
/// `MC_FT_HINT_BOLD=native|light|none` 仍可强制覆盖（A/B 与故障兜底）。
fn hint_mode_bold(em: f32) -> u8 {
    static MODE: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
    match *MODE.get_or_init(|| match std::env::var("MC_FT_HINT_BOLD") {
        Ok(v) if v.eq_ignore_ascii_case("native") => Some(0),
        Ok(v) if v.eq_ignore_ascii_case("none") => Some(1),
        Ok(v) if v.eq_ignore_ascii_case("light") => Some(2),
        _ => None,
    }) {
        Some(m) => m,
        None if em <= 14.0 => 0,
        None => 2,
    }
}

// ───────────────────── 覆盖率 LUT（Skia mask gamma 的最小实现） ─────────────────────

/// sRGB 编/解码（与 Skia 同口径的分段函数）。
fn srgb_encode(x: f32) -> f32 {
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_decode(x: f32) -> f32 {
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// 深色卡面的名义背板（#1E2026）的 sRGB 编码亮度。
const DARK_BG_ENC: f32 = (0.299 * 30.0 + 0.587 * 32.0 + 0.114 * 38.0) / 255.0;

/// 把 FreeType 的线性覆盖率弯成「在 sRGB 编码表面上做线性混合后看起来正确」的覆盖率。
///
/// 背景是猜测值（Skia 同样靠猜）：浅字 → 假设深背板；深字 → 假设白底。
/// 2026-12-06 实测（`--probe text-specimen`）：FT native 1× 的原始覆盖率比
/// Chromium 灰阶少 18%，过这张表后 12–17px 与 400 字重落在 ±3% 内。
/// 粗体覆盖率微调（`MC_TEXT_BOLD_TRIM`，默认 **0.10**）：对 LUT 输出做 `out^(1+t)`，`t>0` 收细。
/// 15px 雅黑 Bold 在浅色页上偏厚（设置页「玻璃/卡片明暗/强调色」2026-12-06 用户反馈），
/// 0.10 ≈ −2~4% 覆盖率；`=0` 可关，取值上限 0.4。
fn bold_trim() -> f32 {
    static TRIM: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *TRIM.get_or_init(|| {
        std::env::var("MC_TEXT_BOLD_TRIM")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.10)
            .clamp(0.0, 0.4)
    })
}

fn build_lut(light_text: bool, trim: f32) -> [u8; 256] {
    let mut t = [0u8; 256];
    let bg_lin = srgb_decode(DARK_BG_ENC);
    // Skia 的对比度项随「猜的背板亮度」缩放：白字压深底时趋近 0，黑字压白底时取满。
    // 卡片（浅字）不加，主界面浅色页（深字）加满——否则深字的边缘会被 sRGB 校压得过淡。
    let c = if light_text { 0.0 } else { 1.0 };
    for (i, slot) in t.iter_mut().enumerate() {
        let a = i as f32 / 255.0;
        let a1 = a + c * a * (1.0 - a);
        let out = if light_text {
            let lin = a1 + (1.0 - a1) * bg_lin;
            let target = srgb_encode(lin);
            (target - DARK_BG_ENC) / (1.0 - DARK_BG_ENC)
        } else {
            1.0 - srgb_encode(1.0 - a1)
        };
        // 粗体微调：雅黑 Bold 在 15px 下一档本身偏厚，按需再收一点覆盖率
        let out = out.clamp(0.0, 1.0).powf(1.0 + trim);
        *slot = (out * 255.0 + 0.5) as u8;
    }
    t
}

pub(crate) fn ink_lut(light_text: bool, bold: bool) -> &'static [u8; 256] {
    static LIGHT: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    static DARK: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    static IDENTITY: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    static LIGHT_BOLD: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    static DARK_BOLD: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    if std::env::var("MC_TEXT_LUT").map(|v| v == "0").unwrap_or(false) {
        return IDENTITY.get_or_init(|| {
            let mut t = [0u8; 256];
            for (i, v) in t.iter_mut().enumerate() {
                *v = i as u8;
            }
            t
        });
    }
    let trim = if bold { bold_trim() } else { 0.0 };
    if light_text {
        if bold { LIGHT_BOLD.get_or_init(|| build_lut(true, trim)) } else { LIGHT.get_or_init(|| build_lut(true, 0.0)) }
    } else if bold {
        DARK_BOLD.get_or_init(|| build_lut(false, trim))
    } else {
        DARK.get_or_init(|| build_lut(false, 0.0))
    }
}

/// 用 FreeType 画一次 DWrite layout。`x/y` 是 layout 原点（DIP）。
pub fn draw_layout(g: &Gfx, layout: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout, x: f32, y: f32, weight: u16) -> Result<()> {
    let renderer: IDWriteTextRenderer = Renderer { gfx: g, weight }.into();
    unsafe { layout.Draw(None, &renderer, x, y) }
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    gfx: *const Gfx,
    /// 本次 draw_text 请求的字重（决定 hinting 档；glyph run 本身不带字重）
    weight: u16,
}

impl Renderer {
    unsafe fn fallback(&self, baseline_x: f32, baseline_y: f32, glyphrun: *const DWRITE_GLYPH_RUN, mode: DWRITE_MEASURING_MODE) -> Result<()> {
        let g = &*self.gfx;
        g.d2d.DrawGlyphRun(
            Vector2 { X: baseline_x, Y: baseline_y },
            glyphrun,
            None,
            &g.brush,
            mode,
        );
        Ok(())
    }
}

#[allow(non_snake_case)]
impl IDWritePixelSnapping_Impl for Renderer_Impl {
    fn IsPixelSnappingDisabled(&self, _clientdrawingcontext: *const c_void) -> Result<BOOL> {
        Ok(BOOL(1))
    }

    fn GetCurrentTransform(&self, _clientdrawingcontext: *const c_void, transform: *mut DWRITE_MATRIX) -> Result<()> {
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _clientdrawingcontext: *const c_void) -> Result<f32> {
        Ok(unsafe { (*self.gfx).dpi / 96.0 })
    }
}

#[allow(non_snake_case)]
impl IDWriteTextRenderer_Impl for Renderer_Impl {
    fn DrawGlyphRun(
        &self,
        _clientdrawingcontext: *const c_void,
        baselineoriginx: f32,
        baselineoriginy: f32,
        measuringmode: DWRITE_MEASURING_MODE,
        glyphrun: *const DWRITE_GLYPH_RUN,
        _glyphrundescription: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        let g = unsafe { &*self.gfx };
        let ok = unsafe { draw_run_ft(g, baselineoriginx, baselineoriginy, glyphrun, self.weight) };
        if ok {
            Ok(())
        } else {
            if std::env::var_os("MC_FT_LOG").is_some() {
                let run = unsafe { &*glyphrun };
                minicard_shell::mlog!(
                    "FT fallback: glyphCount={} fontEmSize={:.2} firstGlyph={}",
                    run.glyphCount,
                    run.fontEmSize,
                    unsafe { *run.glyphIndices }
                );
            }
            unsafe { self.fallback(baselineoriginx, baselineoriginy, glyphrun, measuringmode) }
        }
    }

    fn DrawUnderline(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_UNDERLINE, _: Ref<windows::core::IUnknown>) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_STRIKETHROUGH, _: Ref<windows::core::IUnknown>) -> Result<()> {
        Ok(())
    }

    fn DrawInlineObject(&self, _: *const c_void, _: f32, _: f32, _: Ref<IDWriteInlineObject>, _: BOOL, _: BOOL, _: Ref<windows::core::IUnknown>) -> Result<()> {
        Ok(())
    }
}

fn draw_glyph(
    g: &Gfx,
    bmp: &ID2D1Bitmap,
    left: i32,
    top: i32,
    w: u32,
    h: u32,
    ppd: f32,
    baseline_x: f32,
    baseline_y: f32,
    off: DWRITE_GLYPH_OFFSET,
    pen: f32,
) {
    let x = baseline_x + off.advanceOffset + pen + (left as f32) / ppd;
    let y = baseline_y + off.ascenderOffset - (top as f32) / ppd;
    // 字形位图按整数像素生成；必须把目标原点也吸到物理像素网格。否则 DWrite 的
    // 分数 advance 会让相邻字形在 1× 下共用/压掉一列像素（「加」的右口被「卡」吃掉）。
    let x = (x * ppd).round() / ppd;
    let y = (y * ppd).round() / ppd;
    let dw = w as f32 / ppd;
    let dh = h as f32 / ppd;
    let dest = D2D_RECT_F { left: x, top: y, right: x + dw, bottom: y + dh };
    let src = D2D_RECT_F { left: 0.0, top: 0.0, right: dw, bottom: dh };
    unsafe {
        g.d2d.DrawBitmap(
            bmp,
            Some(&dest),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&src),
            None,
        );
    }
}

unsafe fn draw_run_ft(g: &Gfx, baseline_x: f32, baseline_y: f32, glyphrun: *const DWRITE_GLYPH_RUN, weight: u16) -> bool {
    let run = &*glyphrun;
    if run.glyphCount == 0 || run.fontEmSize <= 0.0 || run.isSideways.as_bool() {
        return false;
    }
    let Some(font_face) = (&*run.fontFace).as_ref() else {
        return false;
    };
    let ppd = (g.dpi / 96.0) * g.scale;
    let px = run.fontEmSize * ppd;
    let px_u = (px * 64.0).round().max(64.0) as u32;
    // 粗体分档：≤14px 走 native（保住「盘」顶撇、口字框），≥15px 走 light（保住字腔）。
    let hint = if weight >= 600 { hint_mode_bold(run.fontEmSize) } else { hint_mode() };
    let hint_flag = load_flags_for(hint);
    let advances = if run.glyphAdvances.is_null() {
        return false;
    } else {
        slice::from_raw_parts(run.glyphAdvances, run.glyphCount as usize)
    };
    let offsets = if run.glyphOffsets.is_null() {
        None
    } else {
        Some(slice::from_raw_parts(run.glyphOffsets, run.glyphCount as usize))
    };

    with_cache(|cache| {
        let Some((face_key, face)) = cache.face(font_face) else {
            return false;
        };
        let rt: ID2D1RenderTarget = match g.d2d.cast() {
            Ok(r) => r,
            Err(_) => return false,
        };
        if FT_Set_Char_Size(face, 0, px_u as i32, 72, 72) != 0 {
            return false;
        }
        let col = g.brush.GetColor();
        // 覆盖率曲线：浅字压深底 / 深字压浅底两档（Skia mask gamma 的最小实现）
        let luma = 0.2126 * col.r + 0.7152 * col.g + 0.0722 * col.b;
        let lut = ink_lut(luma > 0.5, weight >= 600);
        let color_key = ((col.r * 255.0).round() as u32) << 24
            | ((col.g * 255.0).round() as u32) << 16
            | ((col.b * 255.0).round() as u32) << 8
            | ((col.a * 255.0).round() as u32);
        let mut pen = 0.0f32;
        for i in 0..run.glyphCount as usize {
            let gid = *run.glyphIndices.add(i);
            let key = GlyphKey { face: face_key, glyph: gid, px: px_u, hint, color: color_key };
            let off = offsets.map(|o| o[i]).unwrap_or_default();
            if let Some(e) = cache.glyphs.get(&key) {
                draw_glyph(g, &e.bmp, e.left, e.top, e.w, e.h, ppd, baseline_x, baseline_y, off, pen);
                pen += advances[i];
                continue;
            }

            if FT_Load_Glyph(face, gid as _, hint_flag) != 0 {
                return false;
            }
            if FT_Render_Glyph((*face).glyph, FT_RENDER_MODE_NORMAL) != 0 {
                return false;
            }
            let slot = &*(*face).glyph;
            let bm = &slot.bitmap;
            if bm.width > 0 && bm.rows > 0 && bm.pixel_mode == FT_PIXEL_MODE_GRAY as i8 && !bm.buffer.is_null() {
                let w = bm.width as usize;
                let h = bm.rows as usize;
                let pitch = bm.pitch.unsigned_abs() as usize;
                if pitch >= w {
                    let mut bgra = vec![0u8; w * h * 4];
                    for yy in 0..h {
                        let src = slice::from_raw_parts(bm.buffer.add(yy * pitch), w);
                        let dst = &mut bgra[yy * w * 4..(yy + 1) * w * 4];
                        for xx in 0..w {
                            let a = lut[src[xx] as usize] as f32 / 255.0;
                            // DrawBitmap 需要预乘颜色；alpha 单独保留。
                            dst[xx * 4] = (col.b * a * 255.0).round() as u8;
                            dst[xx * 4 + 1] = (col.g * a * 255.0).round() as u8;
                            dst[xx * 4 + 2] = (col.r * a * 255.0).round() as u8;
                            dst[xx * 4 + 3] = lut[src[xx] as usize];
                        }
                    }
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: g.dpi * g.scale,
                        dpiY: g.dpi * g.scale,
                    };
                    let b = match rt.CreateBitmap(
                        D2D_SIZE_U { width: w as u32, height: h as u32 },
                        Some(bgra.as_ptr() as *const c_void),
                        (w * 4) as u32,
                        &props,
                    ) {
                        Ok(b) => b,
                        Err(_) => return false,
                    };
                    let e = GlyphEntry {
                        bmp: b,
                        left: slot.bitmap_left,
                        top: slot.bitmap_top,
                        w: w as u32,
                        h: h as u32,
                    };
                    draw_glyph(g, &e.bmp, e.left, e.top, e.w, e.h, ppd, baseline_x, baseline_y, off, pen);
                    cache.glyphs.insert(key, e);
                }
            }
            pen += advances[i];
        }
        true
    })
    .unwrap_or(false)
}

/// 给外部（诊断/测试）用的最小的 FT 状态检查。
pub fn self_check() -> bool {
    with_cache(|c| {
        let mut face: FT_Face = ptr::null_mut();
        // 用系统雅黑做一次最小加载，只验证 lib/face 能建。
        let data = std::fs::read(r"C:\Windows\Fonts\msyh.ttc").ok();
        let Some(data) = data else { return false };
        let err = unsafe { FT_New_Memory_Face(c.lib, data.as_ptr(), data.len() as _, 0, &mut face) };
        if err != 0 || face.is_null() {
            return false;
        }
        unsafe { FT_Done_Face(face) };
        true
    })
    .unwrap_or(false)
}
