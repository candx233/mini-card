//! FreeType 字形栅格化（Phase 1）：DWrite 继续排版，只把 `DrawGlyphRun` 里的字形
//! 换成 FreeType 的位图。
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
    no_hint: bool,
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

thread_local! {
    static FT_CACHE: RefCell<Option<FtCache>> = const { RefCell::new(None) };
    /// 临时覆盖：卡片预览等需要保持 DWrite 的路径用 `dwrite_scope()`。
    static ENABLE_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// 在当前作用域内强制走 DWrite（卡片预览与桌面真卡保持一致）。
pub struct DwriteScope {
    prev: Option<bool>,
}

impl Drop for DwriteScope {
    fn drop(&mut self) {
        ENABLE_OVERRIDE.with(|c| c.set(self.prev));
    }
}

pub fn dwrite_scope() -> DwriteScope {
    ENABLE_OVERRIDE.with(|c| {
        let prev = c.get();
        c.set(Some(false));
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
    if let Some(v) = ENABLE_OVERRIDE.with(|c| c.get()) {
        return v;
    }
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("MC_TEXT_RASTER")
            .map(|v| v.eq_ignore_ascii_case("ft"))
            .unwrap_or(false)
    })
}

fn no_hint() -> bool {
    static NO_HINT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NO_HINT.get_or_init(|| {
        std::env::var("MC_FT_HINT")
            .map(|v| v.eq_ignore_ascii_case("none"))
            .unwrap_or(false)
    })
}

/// 用 FreeType 画一次 DWrite layout。`x/y` 是 layout 原点（DIP）。
pub fn draw_layout(g: &Gfx, layout: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout, x: f32, y: f32) -> Result<()> {
    let renderer: IDWriteTextRenderer = Renderer { gfx: g }.into();
    unsafe { layout.Draw(None, &renderer, x, y) }
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    gfx: *const Gfx,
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
        let ok = unsafe { draw_run_ft(g, baselineoriginx, baselineoriginy, glyphrun) };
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

unsafe fn draw_run_ft(g: &Gfx, baseline_x: f32, baseline_y: f32, glyphrun: *const DWRITE_GLYPH_RUN) -> bool {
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
    let hint_flag = if no_hint() { FT_LOAD_NO_HINTING } else { FT_LOAD_DEFAULT };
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
        let color_key = ((col.r * 255.0).round() as u32) << 24
            | ((col.g * 255.0).round() as u32) << 16
            | ((col.b * 255.0).round() as u32) << 8
            | ((col.a * 255.0).round() as u32);
        let mut pen = 0.0f32;
        for i in 0..run.glyphCount as usize {
            let gid = *run.glyphIndices.add(i);
            let key = GlyphKey { face: face_key, glyph: gid, px: px_u, no_hint: no_hint(), color: color_key };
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
                            let a = src[xx] as f32 / 255.0;
                            // DrawBitmap 需要预乘颜色；alpha 单独保留。
                            dst[xx * 4] = (col.b * a * 255.0).round() as u8;
                            dst[xx * 4 + 1] = (col.g * a * 255.0).round() as u8;
                            dst[xx * 4 + 2] = (col.r * a * 255.0).round() as u8;
                            dst[xx * 4 + 3] = src[xx];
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
