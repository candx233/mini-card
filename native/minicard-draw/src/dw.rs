//! B 探针：DWrite 排版 + DWrite 自己的 A8 覆盖率 + 现役覆盖率 LUT。
//!
//! 和 `ft.rs` 的区别只在栅格源：
//! - FT：DWrite 给 advance/位置，FreeType 给字形位图；
//! - Dw：DWrite 给 advance/位置，`IDWriteGlyphRunAnalysis` 给字形位图。
//!
//! 后者是 Chromium/Skia 在 Windows 灰阶路径上实际调用的 API（见
//! `docs/text-rendering-architecture.md` §2.1）：同一个 face、同一套 grid fit、
//! 同一套 fallback，位图和 advance 不再来自两个解释器。
//!
//! 开关：`MC_TEXT_RASTER=dw`。默认仍是 ft，探针/回退用 `dwrite`（D2D 直画）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::slice;

use minicard_shell::gfx::Gfx;
use windows::core::{implement, Interface, BOOL, Ref, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_PROPERTIES,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory2, IDWriteInlineObject, IDWritePixelSnapping_Impl,
    IDWriteTextLayout, IDWriteTextRenderer, IDWriteTextRenderer_Impl, DWRITE_GLYPH_OFFSET,
    DWRITE_GLYPH_RUN, DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_STRIKETHROUGH,
    DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, DWRITE_UNDERLINE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

/// 字形缓存 key。`ppd` 也进来：同一个设备 px 在 96/144 DPI 下 grid fit 可能不同。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct GlyphKey {
    face: u64,
    glyph: u16,
    px: u32,
    ppd: u32,
    color: u32,
}

struct GlyphEntry {
    bmp: ID2D1Bitmap,
    /// 纹理左上角，相对字形 baseline 原点的设备像素（y 向下，通常 top < 0）。
    left: i32,
    top: i32,
    w: u32,
    h: u32,
}

thread_local! {
    static CACHE: RefCell<HashMap<GlyphKey, GlyphEntry>> = RefCell::new(HashMap::new());
}

/// 用 DWrite A8 画一次 layout。`x/y` 是 layout 原点（DIP）。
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
    }
    .into();
    unsafe { layout.Draw(None, &renderer, x, y) }
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    gfx: *const Gfx,
    factory: IDWriteFactory,
    /// 本次 draw_text 请求的字重（决定 LUT 的粗体分支；glyph run 本身不带字重）
    weight: u16,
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
        // 和 ft.rs 一致：DWrite 给我们分数 origin，再由我们吸到整像素。
        Ok(BOOL(1))
    }

    fn GetCurrentTransform(
        &self,
        _clientdrawingcontext: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> Result<()> {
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
        _glyphrundescription: *const windows::Win32::Graphics::DirectWrite::DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<windows::core::IUnknown>,
    ) -> Result<()> {
        let g = unsafe { &*self.gfx };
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
    ppd: f32,
) {
    let x = left_px / ppd;
    let y = top_px / ppd;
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

/// B 专属覆盖率增益。
///
/// DWrite 的 A8 覆盖率分布比 FT native 窄：直接套 FT 的 LUT，13px/400 会轻 7.6%、
/// 14.5px/400 轻 6.6%、15px/700 反而重 13.8%。这里按**设备像素 × 字重**给覆盖率
/// 一个乘性 gain（比 gamma 更直接），目标是回到 Chromium 灰阶的 ±3%。
///
/// 分段来自 `text-specimen` 11 行实测（`.engineering/text-dw-probe/RESULT.md`），
/// 不是拍脑袋的全局 gain；换字体/DPI 需要重新标。
fn dw_gain(em_px: f32, weight: u16, light_text: bool) -> f32 {
    if weight >= 600 {
        if em_px <= 14.0 {
            // 13.5px/600 tile 标题：B 只比 FT 轻 1%，不再加。
            1.00
        } else if em_px <= 16.0 {
            // 15px/700 节标题：B 比 Chromium 重 13.8%，收一档。
            0.88
        } else {
            // 72px 大字：B 轻 2.4%，补一点。
            1.045
        }
    } else if !light_text && em_px <= 12.5 {
        // 浅底 12px 说明文字：B 比 Chromium 轻 10.7%，比白字分支多补一点。
        1.18
    } else if em_px <= 11.5 {
        1.15
    } else if em_px <= 12.5 {
        1.09
    } else if em_px <= 13.5 {
        // 13px 正文是 B 与 Chromium 差最大的一档（−7.6%）。
        1.11
    } else if em_px <= 14.8 {
        // 14.5px 正文：−6.6%，单独一档。
        1.10
    } else if em_px <= 15.5 {
        // 15px 正文：−4.2%，增益弱一点。
        1.065
    } else {
        // 16/17/68px：−2~3%，补 2~3%。
        1.03
    }
}

fn dw_lut(light_text: bool, bold: bool, em_px: f32) -> [u8; 256] {
    let base = crate::ft::ink_lut(light_text, bold);
    let gain = dw_gain(em_px, if bold { 700 } else { 400 }, light_text);
    if (gain - 1.0).abs() < 0.001 {
        return *base;
    }
    let mut out = [0u8; 256];
    for (i, &v) in base.iter().enumerate() {
        out[i] = ((v as f32 * gain).min(255.0) + 0.5) as u8;
    }
    out
}

/// 诊断/调参用渲染模式：`MC_DW_RMODE=natural|gdi-natural|gdi-classic`。
/// 默认 `NATURAL_SYMMETRIC`（Chromium 在雅黑 `gasp` 下的选择）。
///
/// 13.5px 的「移」曾试过 `NATURAL`，只能略好、不能根治；字号规则定下来之前
/// 不要用它给单句打补丁，见 `.engineering/typography-rule/PROPOSAL.md`。
fn dw_rmode() -> windows::Win32::Graphics::DirectWrite::DWRITE_RENDERING_MODE {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_RENDERING_MODE_GDI_CLASSIC, DWRITE_RENDERING_MODE_GDI_NATURAL,
        DWRITE_RENDERING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    };
    match std::env::var("MC_DW_RMODE").ok().as_deref() {
        Some(v) if v.eq_ignore_ascii_case("natural") => DWRITE_RENDERING_MODE_NATURAL,
        Some(v) if v.eq_ignore_ascii_case("gdi-natural") => DWRITE_RENDERING_MODE_GDI_NATURAL,
        Some(v) if v.eq_ignore_ascii_case("gdi-classic") => DWRITE_RENDERING_MODE_GDI_CLASSIC,
        _ => DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    }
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
    // 彩色字形（COLR/CPAL、bitmap emoji）不走这条 A8 路径：否则会像 FT 一样
    // 静默丢字。整 run 回退 D2D；正式切换前再接 TranslateColorGlyphRun。
    if let Ok(face2) = face.cast::<windows::Win32::Graphics::DirectWrite::IDWriteFontFace2>() {
        if face2.IsColorFont().as_bool() {
            return false;
        }
    }
    let Some(face_key) = crate::ft::face_identity(face) else {
        return false;
    };
    let ppd = (g.dpi / 96.0) * g.scale;
    if !ppd.is_finite() || ppd <= 0.0 {
        return false;
    }
    let px = run.fontEmSize * ppd;
    let px_u = (px * 64.0).round().max(64.0) as u32;
    let ppd_u = (ppd * 64.0).round().max(1.0) as u32;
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

    let col = g.brush.GetColor();
    let luma = 0.2126 * col.r + 0.7152 * col.g + 0.0722 * col.b;
    let lut = dw_lut(luma > 0.5, weight >= 600, px);
    let color_key = ((col.r * 255.0).round() as u32) << 24
        | ((col.g * 255.0).round() as u32) << 16
        | ((col.b * 255.0).round() as u32) << 8
        | ((col.a * 255.0).round() as u32);

    let rt: ID2D1RenderTarget = match g.d2d.cast() {
        Ok(r) => r,
        Err(_) => return false,
    };

    // Factory2 才能显式指定 grayscale A8。transform 负责 DPI 缩放；baseline 原点由
    // 我们按 DIP 传入，纹理 bounds 是相对该原点的设备像素。
    let f2: Option<IDWriteFactory2> = factory.cast().ok();
    let matrix = DWRITE_MATRIX {
        m11: ppd,
        m12: 0.0,
        m21: 0.0,
        m22: ppd,
        dx: 0.0,
        dy: 0.0,
    };
    let log = std::env::var_os("MC_DW_LOG").is_some();
    let rmode = dw_rmode();

    let mut pen = 0.0f32;
    for i in 0..run.glyphCount as usize {
        let gid = *run.glyphIndices.add(i);
        let key = GlyphKey {
            face: face_key,
            glyph: gid,
            px: px_u,
            ppd: ppd_u,
            color: color_key,
        };
        let off = offsets.map(|o| o[i]).unwrap_or_default();
        let ox = baseline_x + off.advanceOffset + pen;
        let oy = baseline_y + off.ascenderOffset;
        // 先和现役 FT 路径同口径：origin 吸到整像素。B 先只换栅格源，不引入相位变量。
        let ox_px = (ox * ppd).round();
        let oy_px = (oy * ppd).round();

        if let Some(e) = CACHE.with(|c| c.borrow().get(&key).map(|e| {
            // 只借用位图接口，不把 entry 借出去；DrawBitmap 会 AddRef。
            (e.bmp.clone(), e.left, e.top, e.w, e.h)
        })) {
            draw_bmp(g, &e.0, ox_px + e.1 as f32, oy_px + e.2 as f32, e.3, e.4, ppd);
            pen += advances[i];
            continue;
        }

        let advance0 = 0.0f32;
        let offset0 = DWRITE_GLYPH_OFFSET::default();
        let mut glyph_run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(face.clone())),
            fontEmSize: run.fontEmSize,
            glyphCount: 1,
            glyphIndices: &gid,
            glyphAdvances: &advance0,
            glyphOffsets: &offset0,
            isSideways: run.isSideways,
            bidiLevel: run.bidiLevel,
        };
        // `DWRITE_GLYPH_RUN.fontFace` 是 ManuallyDrop：clone 进来后必须自己放。
        macro_rules! bail {
            () => {{
                unsafe { ManuallyDrop::drop(&mut glyph_run.fontFace) };
                return false;
            }};
        }

        let analysis = if let Some(f2) = &f2 {
            f2.CreateGlyphRunAnalysis(
                &glyph_run,
                Some(&matrix),
                rmode,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                0.0,
                0.0,
            )
        } else {
            factory.CreateGlyphRunAnalysis(
                &glyph_run,
                ppd,
                None,
                rmode,
                DWRITE_MEASURING_MODE_NATURAL,
                0.0,
                0.0,
            )
        };
        let analysis = match analysis {
            Ok(a) => a,
            Err(e) => {
                if log {
                    minicard_shell::mlog!("DW analysis ERR glyph={gid}: {e:?}");
                }
                bail!();
            }
        };
        let bounds: RECT = match analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1) {
            Ok(b) => b,
            Err(e) => {
                if log {
                    minicard_shell::mlog!("DW bounds ERR glyph={gid}: {e:?}");
                }
                bail!();
            }
        };
        let w = bounds.right - bounds.left;
        let h = bounds.bottom - bounds.top;
        if w <= 0 || h <= 0 {
            // 空格/纯空白字形：没有纹理，但 advance 照走。
            unsafe { ManuallyDrop::drop(&mut glyph_run.fontFace) };
            pen += advances[i];
            continue;
        }
        if log {
            minicard_shell::mlog!(
                "DW glyph={gid} px={px:.2} bounds=({}, {}, {}, {}) size={}x{}",
                bounds.left,
                bounds.top,
                bounds.right,
                bounds.bottom,
                w,
                h
            );
        }
        let mut alpha = vec![0u8; (w * h) as usize];
        if let Err(e) = analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &bounds, &mut alpha) {
            if log {
                minicard_shell::mlog!("DW texture ERR glyph={gid}: {e:?}");
            }
            bail!();
        }

        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for (idx, &a8) in alpha.iter().enumerate() {
            // LUT 输出的是覆盖率；颜色必须和 col.a 一起预乘，否则通知淡入/ghost
            // 的 alpha 会像 FT 现役路径一样被吞掉。
            let a = lut[a8 as usize] as f32 / 255.0 * col.a;
            bgra[idx * 4] = (col.b * a * 255.0).round() as u8;
            bgra[idx * 4 + 1] = (col.g * a * 255.0).round() as u8;
            bgra[idx * 4 + 2] = (col.r * a * 255.0).round() as u8;
            bgra[idx * 4 + 3] = (a * 255.0).round() as u8;
        }

        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: g.dpi * g.scale,
            dpiY: g.dpi * g.scale,
        };
        let bmp = match rt.CreateBitmap(
            D2D_SIZE_U { width: w as u32, height: h as u32 },
            Some(bgra.as_ptr() as *const c_void),
            (w * 4) as u32,
            &props,
        ) {
            Ok(b) => b,
            Err(e) => {
                if log {
                    minicard_shell::mlog!("DW bitmap ERR glyph={gid}: {e:?}");
                }
                bail!();
            }
        };
        let entry = GlyphEntry { bmp, left: bounds.left, top: bounds.top, w: w as u32, h: h as u32 };
        draw_bmp(
            g,
            &entry.bmp,
            ox_px + entry.left as f32,
            oy_px + entry.top as f32,
            entry.w,
            entry.h,
            ppd,
        );
        CACHE.with(|c| {
            c.borrow_mut().insert(key, entry);
        });
        unsafe { ManuallyDrop::drop(&mut glyph_run.fontFace) };
        pen += advances[i];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{dw_gain, dw_lut};

    #[test]
    fn b_gain_covers_ui_size_bands() {
        // 小字加墨、15px 粗体收墨、13.5px 粗体不动。
        assert!(dw_gain(13.0, 400, false) > 1.05);
        assert!(dw_gain(11.0, 400, false) > dw_gain(13.0, 400, false));
        assert!(dw_gain(15.0, 700, false) < 0.95);
        assert_eq!(dw_gain(13.5, 700, false), 1.0);
        // 浅底 12px 说明文字比白字分支多加一点。
        assert!(dw_gain(12.0, 400, false) > dw_gain(12.0, 400, true));
    }

    #[test]
    fn b_lut_preserves_endpoints() {
        let lut = dw_lut(true, false, 13.0);
        assert_eq!(lut[0], 0);
        assert_eq!(lut[255], 255);
    }
}
