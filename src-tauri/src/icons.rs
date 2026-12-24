//! 壳进程的图标资源（A1 去 Tauri 后从 `tauri::image` / bundle icon 接管）。
//!
//! `src-tauri/icons/` 八个文件的口径：
//! - `icon.ico`：多帧应用图标，交给 `build.rs` 的 winres 作 RT_GROUP_ICON（资源管理器/快捷方式）；
//! - `icon.png`：256px 源图，托盘回退链末级（解码后按目标像素尺寸缩小，不依赖 Tauri）；
//! - `icon16.ico`：16px 精确帧（`tray.png` 解码失败时的 16px 兜底）；
//! - `icon20.ico` / `icon24.ico` / `icon32.ico`：20/24/32px 精确 RT_ICON 帧；24 与 32
//!   同时供主窗任务栏按钮和 Alt+Tab 大图标使用（单帧裸数据 `[22..]`）；
//! - `tray.png`：像素网格绘制的 16px 托盘精确帧（**实测文件是 16×16 RGBA**；旧注释写 32px
//!   与文件不符，以实际尺寸为准）；
//! - `logo.svg`：设计源文件，不进运行时资源。
//!
//! 所有自建 HICON 都留在进程级缓存里（托盘、主窗、刷新线程可同时引用），统一在退出时
//! `destroy_all` 销毁；`LoadIconW(IDI_APPLICATION)` 的共享句柄不归我们销毁。

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BI_RGB, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateIconIndirect, DestroyIcon, GetWindowLongPtrW, LoadIconW,
    SendMessageW, SetWindowLongPtrW, GWL_EXSTYLE, HICON, ICON_BIG, ICON_SMALL, ICONINFO,
    IDI_APPLICATION, SM_CXSMICON, WM_SETICON, WS_EX_TOOLWINDOW,
};

const KEY_TASKBAR_SMALL: i64 = -1;
const KEY_TASKBAR_BIG: i64 = -2;
const KEY_RESAMPLE_BASE: i64 = 1000;

static CACHE: OnceLock<Mutex<HashMap<i64, isize>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<i64, isize>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_or_create(key: i64, make: impl FnOnce() -> Option<HICON>) -> Option<HICON> {
    if let Some(h) = cache().lock().unwrap().get(&key).copied() {
        if h != 0 {
            return Some(h as HICON);
        }
    }
    let h = make()?;
    if h.is_null() {
        return None;
    }
    cache().lock().unwrap().insert(key, h as isize);
    Some(h)
}

/// 单帧 ICO 文件 = 6 字节 ICONDIR + 16 字节 ICONDIRENTRY + RT_ICON 裸数据。
/// 取最后一段；`CreateIconFromResourceEx` 只吃这段裸数据，喂整个 .ico 会返回 NULL。
fn ico_frame_payload(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() <= 22 || &bytes[..4] != b"\x00\x00\x01\x00" {
        return None;
    }
    Some(&bytes[22..])
}

fn icon_from_ico_frame(bytes: &'static [u8]) -> Option<HICON> {
    let data = ico_frame_payload(bytes)?;
    let h = unsafe {
        CreateIconFromResourceEx(
            data.as_ptr(),
            data.len() as u32,
            1,
            0x0003_0000,
            0,
            0,
            0,
        )
    };
    (!h.is_null()).then_some(h)
}

/// RGBA（直通 alpha）单像素 → 32bpp 自上而下 DIB 的 BGRA（预乘 alpha，四舍五入 +127）。
fn premultiplied_bgra([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let a16 = a as u16;
    [
        ((b as u16 * a16 + 127) / 255) as u8,
        ((g as u16 * a16 + 127) / 255) as u8,
        ((r as u16 * a16 + 127) / 255) as u8,
        a,
    ]
}

/// 1bpp AND 掩码的每一行按 WORD 对齐；alpha 近乎 0（<8）的像素置 1 兼容旧式合成路径。
fn and_mask_bitmap(img: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let stride = ((w + 15) / 16) * 2;
    let mut mask = vec![0u8; stride * h];
    for (y, row) in img.rows().enumerate() {
        for (x, px) in row.enumerate() {
            if px.0[3] < 8 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    mask
}

/// PNG → 32bpp 自上而下 DIB（BGRA、预乘 alpha）+ AND 掩码 → HICON。
fn hicon_from_rgba(img: &image::RgbaImage) -> Option<HICON> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w <= 0 || h <= 0 || w > 256 || h > 256 {
        return None;
    }
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for (dst, px) in pixels.chunks_exact_mut(4).zip(img.pixels()) {
        dst.copy_from_slice(&premultiplied_bgra(px.0));
    }
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let mut bi: BITMAPINFOHEADER = std::mem::zeroed();
        bi.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.biWidth = w;
        bi.biHeight = -h;
        bi.biPlanes = 1;
        bi.biBitCount = 32;
        bi.biCompression = BI_RGB;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(
            hdc,
            &bi as *const BITMAPINFOHEADER as *const BITMAPINFO,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if color.is_null() || bits.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc);
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());

        let mask = and_mask_bitmap(img);
        let hbm_mask = CreateBitmap(w, h, 1, 1, mask.as_ptr() as *const c_void);
        let mut hicon: HICON = std::ptr::null_mut();
        if !hbm_mask.is_null() {
            let ii = ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: color,
            };
            hicon = CreateIconIndirect(&ii);
            DeleteObject(hbm_mask as HGDIOBJ);
        }
        DeleteObject(color as HGDIOBJ);
        ReleaseDC(std::ptr::null_mut(), hdc);
        (!hicon.is_null()).then_some(hicon)
    }
}

fn decoded_png(bytes: &'static [u8]) -> Option<image::RgbaImage> {
    image::load_from_memory(bytes).ok().map(|img| img.to_rgba8())
}

fn resampled_png(bytes: &'static [u8], size: i32) -> Option<HICON> {
    let src = decoded_png(bytes)?;
    let resized = image::imageops::resize(
        &src,
        size as u32,
        size as u32,
        image::imageops::FilterType::Lanczos3,
    );
    hicon_from_rgba(&resized)
}

/// 当前系统 DPI 下托盘小图标的目标物理像素尺寸（96dpi→16，144dpi→24）。
pub fn tray_icon_px() -> i32 {
    unsafe {
        let dpi = GetDpiForSystem().max(96);
        let px = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
        px.clamp(16, 64)
    }
}

/// 第一级：按尺寸给精确帧。16=托盘 PNG 像素网格；20/24/32=单帧 ICO；16 的 ICO 仅在 PNG
/// 解码失败时兜底。第二级：解码内嵌 icon.png 重采样；第三级：系统默认应用图标（共享，不销毁）。
fn tray_size_class(size: i32) -> Option<&'static str> {
    match size {
        16 => Some("tray"),
        20 => Some("ico20"),
        24 => Some("ico24"),
        32 => Some("ico32"),
        _ => None,
    }
}

pub fn tray_icon(size: i32) -> Option<HICON> {
    if let Some(kind) = tray_size_class(size) {
        if let Some(h) = get_or_create(size as i64, || match kind {
            "tray" => {
                let img = decoded_png(include_bytes!("../icons/tray.png"))?;
                if img.width() == size as u32 && img.height() == size as u32 {
                    hicon_from_rgba(&img)
                } else {
                    icon_from_ico_frame(include_bytes!("../icons/icon16.ico"))
                }
            }
            "ico20" => icon_from_ico_frame(include_bytes!("../icons/icon20.ico")),
            "ico24" => icon_from_ico_frame(include_bytes!("../icons/icon24.ico")),
            "ico32" => icon_from_ico_frame(include_bytes!("../icons/icon32.ico")),
            _ => None,
        }) {
            return Some(h);
        }
    }
    if let Some(h) = get_or_create(KEY_RESAMPLE_BASE + size as i64, || {
        resampled_png(include_bytes!("../icons/icon.png"), size)
    }) {
        return Some(h);
    }
    // LoadIcon 的共享句柄不得 DestroyIcon，因此不入缓存。
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }.is_null().then_some(()).map_or_else(
        || unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }.into(),
        |_| None,
    )
}

/// 给主窗设精确任务栏小图标（24px）与 Alt+Tab 大图标（32px），并让任务栏按钮重建。
/// 句柄由进程级缓存持有，退出统一销毁（原实现每窗新建且从不 Destroy）。
pub fn set_exact_window_icons(hwnd: HWND) {
    let small = get_or_create(KEY_TASKBAR_SMALL, || {
        icon_from_ico_frame(include_bytes!("../icons/icon24.ico"))
    });
    let big = get_or_create(KEY_TASKBAR_BIG, || {
        icon_from_ico_frame(include_bytes!("../icons/icon32.ico"))
    });
    unsafe {
        if let Some(h) = small {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, h as isize);
        }
        if let Some(h) = big {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, h as isize);
        }
    }
    // Explorer 不会因后续 WM_SETICON 重建已有任务栏按钮：等窗口显示、按钮建好后
    // 临时给 WS_EX_TOOLWINDOW 再摘掉，让按钮重新取当前 HICON。
    let raw = hwnd as isize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let h = raw as HWND;
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW as isize);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
        }
    });
}

/// 退出时（已 NIM_DELETE 托盘、已 DestroyWindow 主窗后）统一销毁自建 HICON。
pub fn destroy_all() {
    let Some(cache) = CACHE.get() else { return };
    let handles: Vec<isize> = cache.lock().unwrap().drain().map(|(_, h)| h).collect();
    for h in handles {
        if h != 0 {
            unsafe {
                DestroyIcon(h as HICON);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const SINGLE_FRAME_ICOS: [&[u8]; 4] = [
        include_bytes!("../icons/icon16.ico"),
        include_bytes!("../icons/icon20.ico"),
        include_bytes!("../icons/icon24.ico"),
        include_bytes!("../icons/icon32.ico"),
    ];

    #[test]
    fn tray_size_class_maps_only_exact_icon_sizes() {
        assert_eq!(tray_size_class(16), Some("tray"));
        assert_eq!(tray_size_class(20), Some("ico20"));
        assert_eq!(tray_size_class(24), Some("ico24"));
        assert_eq!(tray_size_class(32), Some("ico32"));
        for size in [-64, -1, 0, 1, 15, 17, 18, 19, 21, 23, 25, 31, 33, 40, 48, 64, 256] {
            assert_eq!(tray_size_class(size), None, "size {size} 不应命中精确帧");
        }
    }

    #[test]
    fn ico_frame_payload_requires_single_frame_header_and_skips_22_bytes() {
        assert_eq!(ico_frame_payload(&[]), None);
        assert_eq!(ico_frame_payload(b"\x00\x00\x01\x00"), None);

        let mut header_only = vec![0u8; 22];
        header_only[..4].copy_from_slice(b"\x00\x00\x01\x00");
        assert_eq!(ico_frame_payload(&header_only), None, "恰好 22 字节没有帧数据");

        let mut one_byte_payload = vec![0u8; 23];
        one_byte_payload[..4].copy_from_slice(b"\x00\x00\x01\x00");
        one_byte_payload[22] = 0xab;
        assert_eq!(ico_frame_payload(&one_byte_payload), Some(&[0xab][..]));

        let mut wrong_resource_type = vec![0u8; 64];
        wrong_resource_type[..4].copy_from_slice(b"\x00\x00\x02\x00");
        assert_eq!(ico_frame_payload(&wrong_resource_type), None);

        let mut png = vec![0u8; 64];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert_eq!(ico_frame_payload(&png), None);
    }

    #[test]
    fn embedded_ico_assets_are_single_frame_with_icon_payload() {
        for bytes in SINGLE_FRAME_ICOS {
            assert_eq!(&bytes[..4], b"\x00\x00\x01\x00");
            assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 1, "必须是单帧 ICO");
            let payload = ico_frame_payload(bytes).expect("单帧 ICO 应有 RT_ICON 数据");
            assert!(!payload.is_empty());
        }
        // 应用资源图标是多帧 ICO，只交给 winres；运行时精确帧走上面四个单帧文件。
        let multi = include_bytes!("../icons/icon.ico");
        assert_eq!(&multi[..4], b"\x00\x00\x01\x00");
        assert!(u16::from_le_bytes([multi[4], multi[5]]) > 1);
    }

    #[test]
    fn premultiplied_bgra_rounds_half_up_and_keeps_alpha() {
        // 不透明 / 全透明边界。
        assert_eq!(premultiplied_bgra([255, 255, 255, 255]), [255, 255, 255, 255]);
        assert_eq!(premultiplied_bgra([255, 255, 255, 0]), [0, 0, 0, 0]);
        assert_eq!(premultiplied_bgra([12, 34, 56, 0]), [0, 0, 0, 0]);
        // 输出顺序是 BGRA：(b*a+127)/255, (g*a+127)/255, (r*a+127)/255, a。
        assert_eq!(premultiplied_bgra([200, 100, 50, 128]), [25, 50, 100, 128]);
        // 低 alpha 的舍入边界：b=32,a=1 → (32+127)/255 = 0；r=128,a=1 → 255/255 = 1。
        assert_eq!(premultiplied_bgra([128, 64, 32, 1]), [0, 0, 1, 1]);
    }

    #[test]
    fn and_mask_bitmap_is_msb_first_word_aligned_and_thresholds_alpha_at_8() {
        // 宽 10：每行 2 字节（ceil(10/8)=2 已经 WORD 对齐）。row0: x=0(a=0) bit0、x=1(a=7) bit1、
        // x=9(a=7) → 第二字节 bit1；x=2(a=8) 与 x=3(a=255) 不置位。row1: 只有 x=7(a=0) → 0x01。
        let mut img = image::RgbaImage::from_pixel(10, 2, image::Rgba([10, 20, 30, 255]));
        for &(x, y, a) in &[
            (0usize, 0usize, 0u8),
            (1, 0, 7),
            (2, 0, 8),
            (9, 0, 7),
            (7, 1, 0),
            (2, 1, 8),
        ] {
            img.put_pixel(x as u32, y as u32, image::Rgba([10, 20, 30, a]));
        }
        assert_eq!(and_mask_bitmap(&img), vec![0xC0, 0x40, 0x01, 0x00]);

        // 宽 16：stride=2；最右像素 x=15 落在第二字节最高位。
        let mut w16 = image::RgbaImage::from_pixel(16, 1, image::Rgba([0, 0, 0, 255]));
        w16.put_pixel(15, 0, image::Rgba([0, 0, 0, 0]));
        assert_eq!(and_mask_bitmap(&w16), vec![0x00, 0x01]);

        // 宽 17：行尾补到 4 字节；x=16 落在第三字节 bit0。
        let mut w17 = image::RgbaImage::from_pixel(17, 1, image::Rgba([0, 0, 0, 255]));
        w17.put_pixel(16, 0, image::Rgba([0, 0, 0, 0]));
        assert_eq!(and_mask_bitmap(&w17), vec![0x00, 0x00, 0x80, 0x00]);
    }

    #[test]
    fn embedded_png_assets_decode_to_documented_sizes() {
        let tray = decoded_png(include_bytes!("../icons/tray.png")).expect("tray.png 应可解码");
        assert_eq!((tray.width(), tray.height()), (16, 16));
        let icon = decoded_png(include_bytes!("../icons/icon.png")).expect("icon.png 应可解码");
        assert_eq!((icon.width(), icon.height()), (256, 256));
        assert!(decoded_png(b"not a png").is_none());
    }

    #[test]
    fn get_or_create_does_not_cache_failed_icon_creation() {
        let key = 9_000_001;
        let calls = AtomicUsize::new(0);
        assert!(get_or_create(key, || {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        })
        .is_none());
        assert!(get_or_create(key, || {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        })
        .is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 2, "失败结果不得写入缓存");
        assert!(!cache().lock().unwrap().contains_key(&key));
    }
}
