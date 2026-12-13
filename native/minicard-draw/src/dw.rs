//! 现役 DWrite 文字栅格：DWrite 排版（`text.rs`）+ 新高覆盖率/混合/量化五段式。
//!
//! 2026-12-11 S1 定案后，本文件不再自己做 LUT/gain：
//! - `coverage.rs`：`CLEARTYPE_3x1` → 三通道平均，渲染模式按 `gasp` × 设备 ppem 选；
//! - `blend.rs`：Skia 8 桶 mask gamma → 预乘查色表；
//! - `quant.rs`：掩码只缓存 alpha（键不含颜色），shade 只取整一次。
//!
//! 证据：本地台账 `.engineering/font-render-20261211/s1/S1-RESULT.md`（不入库）。
//! 单 run 失败（彩色字体 / COM 失败）回退 D2D 直画；没有第二套栅格路径。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};

use std::slice;

use minicard_shell::gfx::Gfx;
use windows::core::{implement, Interface, BOOL, Ref, Result};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_PROPERTIES,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory2, IDWriteFontFace, IDWriteInlineObject, IDWritePixelSnapping_Impl,
    IDWriteTextLayout, IDWriteTextRenderer, IDWriteTextRenderer_Impl, DWRITE_GLYPH_RUN,
    DWRITE_MEASURING_MODE, DWRITE_STRIKETHROUGH, DWRITE_UNDERLINE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

use crate::blend;
use crate::coverage::{self, RasterJob};
use crate::quant::{self, GlyphKey, MaskCache};

struct GlyphEntry {
    bmp: ID2D1Bitmap,
    /// 纹理左上角，相对字形 baseline 原点的设备像素（y 向下，通常 top < 0）。
    left: i32,
    top: i32,
    w: u32,
    h: u32,
}

thread_local! {
    /// 掩码只存 alpha；键不含颜色/透明度。
    static MASKS: RefCell<MaskCache> = RefCell::new(MaskCache::new());
    /// 上屏位图按 **(目标上下文, 掩码键, 笔色)** 缓存。
    ///
    /// 目标上下文身份不能省：live 一个进程里每张卡 / Dock / 通知面板各有一个 `Gfx`
    /// （各自独立的 D2D 设备上下文），位图是**设备资源**，跨窗口复用会在 `EndDraw`
    /// 报 `D2DERR_WRONG_FACTORY`（0x88990012）。2026-12-11 全面接 v4 后第一次暴露，
    /// 因为此前同一进程里只有通知面板用这套缓存。
    /// 键 = (Gfx 代号, D2D 上下文地址, 字形, 笔色)。Gfx 重建后代号变了，旧设备的位图不会被复用。
static BITMAPS: RefCell<HashMap<(u64, usize, GlyphKey, u32), GlyphEntry>> = RefCell::new(HashMap::new());
    /// `hint_tier` 只依赖 (face, ppem)，读 gasp/maxp，算一次。
    static TIERS: RefCell<HashMap<(u64, u32), u8>> = RefCell::new(HashMap::new());
    /// 只量不画的那一趟（[`ink_center`]）累积的墨迹重心：(覆盖权重, x, y)。
    static INK_ACC: RefCell<Option<(f64, f32, f32)>> = const { RefCell::new(None) };
}

/// 用 DWrite 画一次 layout。`x/y` 是 layout 原点（DIP）。
pub fn draw_layout(
    g: &Gfx,
    layout: &IDWriteTextLayout,
    x: f32,
    y: f32,
    weight: u16,
    factory: &IDWriteFactory,
) -> Result<()> {
    let renderer: IDWriteTextRenderer = Renderer {
        gfx: g,
        factory: factory.clone(),
        weight,
        measure: false,
    }
    .into();
    unsafe { layout.Draw(None, &renderer, x, y) }
}

/// 这段 layout **按 v4 栅格实际落盘**的墨迹重心 `(x, y)`（DIP，相对 layout 原点）。
///
/// 与 [`draw_layout`] 走同一条 renderer 通路，只是把「建位图/画」换成「按字形覆盖率算一阶矩」：
/// 笔位吸附（`snap_origin`）与字形掩码都是真值，所以量出来的就是屏幕上那团墨的重心 ——
/// `GetOverhangMetrics` 是**未栅格**的外框、而且只给外框不给重心，1× 下差得更多
/// （2026-12-11 日历今日块「框偏左」就是这半个像素）。
pub fn ink_center(
    g: &Gfx,
    layout: &IDWriteTextLayout,
    x: f32,
    y: f32,
    weight: u16,
    factory: &IDWriteFactory,
) -> Option<(f32, f32)> {
    INK_ACC.with(|c| *c.borrow_mut() = None);
    let renderer: IDWriteTextRenderer = Renderer {
        gfx: g,
        factory: factory.clone(),
        weight,
        measure: true,
    }
    .into();
    unsafe { layout.Draw(None, &renderer, x, y).ok()?; }
    INK_ACC.with(|c| c.borrow().map(|(_, cx, cy)| (cx, cy)))
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    gfx: *const Gfx,
    factory: IDWriteFactory,
    /// 本次 draw_text 请求的字重（raster job / 诊断用）
    weight: u16,
    /// true = 只量不画（[`ink_box`]）：把字形位图边界并进 [`INK_ACC`]，不建位图。
    measure: bool,
}

impl Renderer {
    unsafe fn fallback(
        &self,
        baseline_x: f32,
        baseline_y: f32,
        glyphrun: *const DWRITE_GLYPH_RUN,
        mode: DWRITE_MEASURING_MODE,
    ) -> Result<()> {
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
        // 和 ft.rs 一致：DWrite 给分数 origin，再由我们吸到整像素。
        Ok(BOOL(1))
    }

    fn GetCurrentTransform(
        &self,
        _clientdrawingcontext: *const c_void,
        transform: *mut windows::Win32::Graphics::DirectWrite::DWRITE_MATRIX,
    ) -> Result<()> {
        unsafe {
            *transform = windows::Win32::Graphics::DirectWrite::DWRITE_MATRIX {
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
        _glyphrundescription: *const windows::Win32::Graphics::DirectWrite::DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        let g = unsafe { &*self.gfx };
        if self.measure {
            unsafe {
                if let Some((w, cx, cy)) = run_ink_center(g, baselineoriginx, baselineoriginy, glyphrun, self.weight, &self.factory) {
                    INK_ACC.with(|c| {
                        let mut slot = c.borrow_mut();
                        *slot = Some(match *slot {
                            None => (w, cx, cy),
                            Some((w0, x0, y0)) => (
                                w0 + w,
                                (((x0 as f64) * w0 + (cx as f64) * w) / (w0 + w)) as f32,
                                (((y0 as f64) * w0 + (cy as f64) * w) / (w0 + w)) as f32,
                            ),
                        });
                    });
                }
            }
            return Ok(());
        }
        let ok = unsafe {
            draw_run_dw(
                g,
                baselineoriginx,
                baselineoriginy,
                glyphrun,
                self.weight,
                &self.factory,
            )
        };
        if ok {
            Ok(())
        } else {
            unsafe { self.fallback(baselineoriginx, baselineoriginy, glyphrun, measuringmode) }
        }
    }

    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: Ref<IDWriteInlineObject>,
        _: BOOL,
        _: BOOL,
        _: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
}

fn draw_bmp(
    g: &Gfx,
    bmp: &ID2D1Bitmap,
    left_px: f32,
    top_px: f32,
    w: u32,
    h: u32,
    dest_ppd: f32,
    bitmap_ppd: f32,
) {
    // 目标位置/尺寸用**有效** ppd（含动画缩放），源矩形用位图自身 ppd：
    // 预览 1.4× 时按 1.4× 栅格、1:1 上屏，不再让 D2D 重采样。
    let x = left_px / dest_ppd;
    let y = top_px / dest_ppd;
    let dw = w as f32 / dest_ppd;
    let dh = h as f32 / dest_ppd;
    let sw = w as f32 / bitmap_ppd;
    let sh = h as f32 / bitmap_ppd;
    let dest = D2D_RECT_F { left: x, top: y, right: x + dw, bottom: y + dh };
    let src = D2D_RECT_F { left: 0.0, top: 0.0, right: sw, bottom: sh };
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

/// 只量不画：把一个 glyph run 的**墨迹覆盖率质心**（DIP，相对 layout 原点）算出来。
///
/// 与 [`draw_run_dw`] 逐行同口径（同 ppem/ppd、同 `snap_origin` 笔位吸附、同掩码缓存键），
/// 区别只在于不建位图、不上屏。用 alpha 加权的一阶矩而不是外框中心：等宽数字里
/// 「1」的撇很淡、竖笔很重，外框中心会把整串往撇那边带偏 —— 眼睛看的其实是墨的
/// 重心（2026-12-11「框偏左」就是这个：外框中心 151.00，墨重心 151.66）。
unsafe fn run_ink_center(
    g: &Gfx,
    baseline_x: f32,
    baseline_y: f32,
    glyphrun: *const DWRITE_GLYPH_RUN,
    weight: u16,
    factory: &IDWriteFactory,
) -> Option<(f64, f32, f32)> {
    let run = &*glyphrun;
    if run.glyphCount == 0 || run.fontEmSize <= 0.0 || run.isSideways.as_bool() {
        return None;
    }
    let face = (&*run.fontFace).as_ref()?;
    let face_key = face_identity(face)?;
    let bitmap_ppd = (g.dpi / 96.0) * g.scale;
    let ppd = bitmap_ppd * g.text_scale();
    if !ppd.is_finite() || ppd <= 0.0 {
        return None;
    }
    let ppem = run.fontEmSize * ppd;
    if run.glyphAdvances.is_null() {
        return None;
    }
    let advances = slice::from_raw_parts(run.glyphAdvances, run.glyphCount as usize);
    let offsets = if run.glyphOffsets.is_null() {
        None
    } else {
        Some(slice::from_raw_parts(run.glyphOffsets, run.glyphCount as usize))
    };
    let f2: IDWriteFactory2 = factory.cast().ok()?;
    let tier = hint_tier_cached(face, face_key, ppem);

    let (mut wsum, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64);
    let mut pen = 0.0f32;
    for i in 0..run.glyphCount as usize {
        let gid = *run.glyphIndices.add(i);
        let off = offsets.map(|o| o[i]).unwrap_or_default();
        let ox = baseline_x + off.advanceOffset + pen;
        let oy = baseline_y + off.ascenderOffset;
        let (ox_px, oy_px) = crate::metrics::snap_origin(ox, oy, ppd);
        let (ox_px, oy_px) = (ox_px as f32, oy_px as f32);
        let key = GlyphKey::new(face_key, gid, ppem, ppd, tier, 0);
        let mask = MASKS.with(|c| c.borrow_mut().get(&key)).or_else(|| {
            let job = RasterJob {
                face,
                factory2: &f2,
                glyph: gid,
                ppem,
                phase_x: 0.0,
                color_glyph: false,
                weight,
            };
            let m = coverage::raster(face, &f2, &job)?;
            Some(MASKS.with(|c| c.borrow_mut().insert(key, m)))
        })?;
        if mask.is_empty() {
            pen += advances[i];
            continue;
        }
        for (j, &alpha) in mask.a.iter().enumerate() {
            if alpha == 0 {
                continue;
            }
            let mx = (j as u32 % mask.w) as f32 + 0.5;
            let my = (j as u32 / mask.w) as f32 + 0.5;
            let w = alpha as f64;
            wsum += w;
            sx += w * ((ox_px + mask.left as f32 + mx) as f64);
            sy += w * ((oy_px + mask.top as f32 + my) as f64);
        }
        pen += advances[i];
    }
    if wsum <= 0.0 {
        return None;
    }
    Some((
        wsum,
        (sx / wsum) as f32 / ppd,
        (sy / wsum) as f32 / ppd,
    ))
}

fn color_key(rgba: [u8; 4]) -> u32 {
    (rgba[0] as u32) << 24 | (rgba[1] as u32) << 16 | (rgba[2] as u32) << 8 | rgba[3] as u32
}

fn hint_tier_cached(face: &windows::Win32::Graphics::DirectWrite::IDWriteFontFace, face_key: u64, ppem: f32) -> u8 {
    let px_u = (ppem * 64.0).round().max(64.0) as u32;
    if let Some(t) = TIERS.with(|c| c.borrow().get(&(face_key, px_u)).copied()) {
        return t;
    }
    let t = coverage::hint_tier(face, ppem);
    TIERS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 512 {
            c.clear();
        }
        c.insert((face_key, px_u), t);
    });
    t
}

unsafe fn draw_run_dw(
    g: &Gfx,
    baseline_x: f32,
    baseline_y: f32,
    glyphrun: *const DWRITE_GLYPH_RUN,
    weight: u16,
    factory: &IDWriteFactory,
) -> bool {
    let run = &*glyphrun;
    if run.glyphCount == 0 || run.fontEmSize <= 0.0 || run.isSideways.as_bool() {
        return false;
    }
    let Some(face) = (&*run.fontFace).as_ref() else {
        return false;
    };
    // 彩色字形（COLR/CPAL、bitmap emoji）不走 A8 路径：整 run 回退 D2D。
    if let Ok(face2) = face.cast::<windows::Win32::Graphics::DirectWrite::IDWriteFontFace2>() {
        if face2.IsColorFont().as_bool() {
            return false;
        }
    }
    let Some(face_key) = face_identity(face) else {
        return false;
    };
    // 位图自身 ppd（D2D 位图 DPI）与文字有效 ppd（含动画缩放 k）分开：
    // 预览/通知 pop 这类缩放内容按有效设备像素栅格，上屏 1:1。
    let bitmap_ppd = (g.dpi / 96.0) * g.scale;
    let ppd = bitmap_ppd * g.text_scale();
    if !ppd.is_finite() || ppd <= 0.0 || !bitmap_ppd.is_finite() || bitmap_ppd <= 0.0 {
        return false;
    }
    // 设备像素字号：coverage 内部按 device px 栅格（em=ppem、identity matrix）。
    let ppem = run.fontEmSize * ppd;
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

    let f2: Option<IDWriteFactory2> = factory.cast().ok();
    let Some(f2) = f2 else {
        return false;
    };
    let rt: ID2D1RenderTarget = match g.d2d.cast() {
        Ok(r) => r,
        Err(_) => return false,
    };
    // 位图绑在具体设备上下文上：缓存键必须带目标身份，否则窗口之间会串资源。
    // COM 地址会被复用（单卡失败重建 Gfx 后可能撞回同一地址），所以再带上实例代号。
    let target = (g.generation(), g.d2d.as_raw() as usize);

    let col = g.brush.GetColor();
    let rgba = [
        (col.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (col.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (col.b * 255.0).round().clamp(0.0, 255.0) as u8,
        (col.a * 255.0).round().clamp(0.0, 255.0) as u8,
    ];
    let key_color = color_key(rgba);
    let table = blend::premul_table(rgba, 1.0);
    let tier = hint_tier_cached(face, face_key, ppem);

    let mut pen = 0.0f32;
    for i in 0..run.glyphCount as usize {
        let gid = *run.glyphIndices.add(i);
        let off = offsets.map(|o| o[i]).unwrap_or_default();
        let ox = baseline_x + off.advanceOffset + pen;
        let oy = baseline_y + off.ascenderOffset;
        // 设备像素吸附（S6）：pen/baseline 取整，advance 仍是 DWrite 的分数值。
        let (ox_px, oy_px) = crate::metrics::snap_origin(ox, oy, ppd);
        let (ox_px, oy_px) = (ox_px as f32, oy_px as f32);
        let key = GlyphKey::new(face_key, gid, ppem, ppd, tier, 0);

        // 1) 已上屏的 (掩码, 笔色) 位图（键含目标上下文，不跨窗口复用）
        let hit = BITMAPS.with(|c| {
            c.borrow().get(&(target.0, target.1, key, key_color)).map(|e| {
                (e.bmp.clone(), e.left, e.top, e.w, e.h)
            })
        });
        if let Some((bmp, left, top, w, h)) = hit {
            draw_bmp(g, &bmp, ox_px + left as f32, oy_px + top as f32, w, h, ppd, bitmap_ppd);
            pen += advances[i];
            continue;
        }

        // 2) 掩码缓存（无颜色）
        let mask = MASKS.with(|c| c.borrow_mut().get(&key)).or_else(|| {
            let job = RasterJob {
                face,
                factory2: &f2,
                glyph: gid,
                ppem,
                phase_x: 0.0,
                color_glyph: false,
                weight,
            };
            let m = coverage::raster(face, &f2, &job)?;
            let arc = MASKS.with(|c| c.borrow_mut().insert(key, m));
            Some(arc)
        });
        let Some(mask) = mask else {
            // 栅格失败：整 run 回退 D2D（可能重画已画字形，罕见，可接受）。
            return false;
        };
        if mask.is_empty() {
            pen += advances[i];
            continue;
        }

        // 3) 一次查表上色 + 建位图
        let shaded = quant::shade(&mask, &table);
        let mut bgra = vec![0u8; shaded.len() * 4];
        for (j, v) in shaded.iter().enumerate() {
            bgra[j * 4..j * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let (w, h) = (mask.w, mask.h);
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: g.dpi * g.scale,
            dpiY: g.dpi * g.scale,
        };
        let bmp = match rt.CreateBitmap(
            D2D_SIZE_U { width: w, height: h },
            Some(bgra.as_ptr() as *const c_void),
            (w * 4) as u32,
            &props,
        ) {
            Ok(b) => b,
            Err(_) => return false,
        };
        let entry = GlyphEntry { bmp, left: mask.left, top: mask.top, w, h };
        draw_bmp(
            g,
            &entry.bmp,
            ox_px + entry.left as f32,
            oy_px + entry.top as f32,
            entry.w,
            entry.h,
            ppd,
            bitmap_ppd,
        );
        BITMAPS.with(|c| {
            let mut c = c.borrow_mut();
            // 每窗一套：9 个窗口 × 几百字形 × 颜色档，上限放到 16k 再清
            if c.len() > 16384 {
                c.clear();
            }
            c.insert((target.0, target.1, key, key_color), entry);
        });
        pen += advances[i];
    }
    true
}

/// 字形缓存用的 face 身份：字体文件 reference key + TTC face index + 合成位。
///
/// **必须带 index**：`msyh.ttc` 里同时有「雅黑」和「雅黑 UI」，只 hash 文件 key
/// 会让两个 face 共用同一份字形缓存。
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
    let mut key_ptr: *mut c_void = std::ptr::null_mut();
    let mut key_size = 0u32;
    file.GetReferenceKey(&mut key_ptr, &mut key_size).ok()?;
    if key_ptr.is_null() || key_size == 0 {
        return None;
    }
    let key = slice::from_raw_parts(key_ptr as *const u8, key_size as usize).to_vec();
    Some((key, font_face.GetIndex()))
}
