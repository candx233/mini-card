//! Phase -1 文字隔离探针。
//!
//! 不创建窗口、不碰 WUC/DComp/玻璃：Direct2D + WIC 离屏位图，DWrite 画一行。
//! 输出 `.bgra`（预乘 BGRA）+ `.txt`（尺寸/DPI），由 `render.py` 转 PNG 并统计。
//!
//! 目的：把“DWrite 1× 本身细”与“我们的 2×/透明合成/坐标”分开。

use std::fs;
use std::path::{Path, PathBuf};

use windows::core::{Interface, Result, HSTRING};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Factory, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_PIXEL_GEOMETRY_FLAT,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory,
    IDWriteFactory1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad,
    WICRect,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows_numerics::Vector2;

const TEXT: &str = "开机自动启动 登录 Windows 后自动运行 卡片层级 桌面卡片显示在哪一层";

struct Probe {
    name: &'static str,
    dpi: f32,
    weight: u16,
    transparent: bool,
    x: f32,
}

fn main() -> Result<()> {
    let out = PathBuf::from(r"F:\mini-card\.engineering\text-probe\out");
    fs::create_dir_all(&out).ok();

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d2d: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

        let probes = [
            Probe { name: "opaque_1x_400", dpi: 96.0, weight: 400, transparent: false, x: 20.0 },
            Probe { name: "opaque_1x_700", dpi: 96.0, weight: 700, transparent: false, x: 20.0 },
            Probe { name: "opaque_2x_400", dpi: 192.0, weight: 400, transparent: false, x: 20.0 },
            Probe { name: "opaque_2x_700", dpi: 192.0, weight: 700, transparent: false, x: 20.0 },
            Probe { name: "transparent_1x_400", dpi: 96.0, weight: 400, transparent: true, x: 20.0 },
            Probe { name: "transparent_2x_400", dpi: 192.0, weight: 400, transparent: true, x: 20.0 },
            Probe { name: "subpixel_x200", dpi: 96.0, weight: 400, transparent: false, x: 20.0 },
            Probe { name: "subpixel_x205", dpi: 96.0, weight: 400, transparent: false, x: 20.5 },
            Probe { name: "dpi120_1x_400", dpi: 120.0, weight: 400, transparent: false, x: 20.0 },
            Probe { name: "dpi144_1x_400", dpi: 144.0, weight: 400, transparent: false, x: 20.0 },
        ];

        for p in probes {
            match draw(&d2d, &dwrite, &out, &p) {
                Ok(()) => println!("ok   {}", p.name),
                Err(e) => println!("FAIL {}: {e:?}", p.name),
            }
        }
        CoUninitialize();
    }
    Ok(())
}

unsafe fn draw(
    d2d: &ID2D1Factory,
    dwrite: &IDWriteFactory,
    out: &Path,
    p: &Probe,
) -> Result<()> {
    // 800×44 DIP 的离屏面；DPI 决定物理像素。
    let w_dip = 800.0f32;
    let h_dip = 44.0f32;
    let scale = p.dpi / 96.0;
    let w = (w_dip * scale).round() as u32;
    let h = (h_dip * scale).round() as u32;

    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let bitmap = wic.CreateBitmap(
        w,
        h,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapCacheOnLoad,
    )?;

    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: p.dpi,
        dpiY: p.dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let rt: ID2D1RenderTarget = d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
    rt.SetDpi(p.dpi, p.dpi);
    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

    // 和主界面一致：DWrite gamma 2.2。
    let f1: IDWriteFactory1 = dwrite.cast()?;
    let rp = f1.CreateCustomRenderingParams(
        2.2,
        0.0,
        0.0,
        0.0,
        DWRITE_PIXEL_GEOMETRY_FLAT,
        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    )?;
    rt.SetTextRenderingParams(&rp);

    let bg = if p.transparent {
        D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }
    } else {
        D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
    };
    let fg = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };

    rt.BeginDraw();
    rt.Clear(Some(&bg));
    let brush = rt.CreateSolidColorBrush(&fg, None)?;

    let family = HSTRING::from("Microsoft YaHei");
    let locale = HSTRING::from("zh-CN");
    let fmt = dwrite.CreateTextFormat(
        &family,
        None,
        DWRITE_FONT_WEIGHT(p.weight as i32),
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        15.0,
        &locale,
    )?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    let utf16: Vec<u16> = TEXT.encode_utf16().collect();
    let layout = dwrite.CreateTextLayout(&utf16, &fmt, w_dip, h_dip)?;
    rt.DrawTextLayout(
        Vector2 { X: p.x, Y: 10.0 },
        &layout,
        &brush,
        D2D1_DRAW_TEXT_OPTIONS_NONE,
    );
    rt.EndDraw(None, None)?;

    let rect = WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
    let stride = w * 4;
    let mut buf = vec![0u8; (stride * h) as usize];
    bitmap.CopyPixels(&rect, stride, &mut buf)?;
    fs::write(out.join(format!("{}.bgra", p.name)), &buf)?;
    fs::write(
        out.join(format!("{}.txt", p.name)),
        format!(
            "{} {} {} {} {} {}",
            w, h, p.dpi, p.weight, p.transparent as u8, p.x
        ),
    )?;
    Ok(())
}
