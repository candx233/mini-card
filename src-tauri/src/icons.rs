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
/// `CreateIconFromResourceEx` 只吃最后一段，喂整个 .ico 会返回 NULL。
fn icon_from_ico_frame(bytes: &'static [u8]) -> Option<HICON> {
    if bytes.len() <= 22 || &bytes[..4] != b"\x00\x00\x01\x00" {
        return None;
    }
    let data = &bytes[22..];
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

/// PNG → 32bpp 自上而下 DIB（BGRA、预乘 alpha）+ AND 掩码 → HICON。
fn hicon_from_rgba(img: &image::RgbaImage) -> Option<HICON> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w <= 0 || h <= 0 || w > 256 || h > 256 {
        return None;
    }
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for (dst, px) in pixels.chunks_exact_mut(4).zip(img.pixels()) {
        let [r, g, b, a] = px.0;
        let a16 = a as u16;
        dst[0] = ((b as u16 * a16 + 127) / 255) as u8;
        dst[1] = ((g as u16 * a16 + 127) / 255) as u8;
        dst[2] = ((r as u16 * a16 + 127) / 255) as u8;
        dst[3] = a;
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

        // 1bpp AND 掩码的每行按 WORD 对齐；alpha 近乎 0 的像素置 1 兼容旧式合成路径。
        let stride = (((w as usize) + 15) / 16) * 2;
        let mut mask = vec![0u8; stride * h as usize];
        for (y, row) in img.rows().enumerate() {
            for (x, px) in row.enumerate() {
                if px.0[3] < 8 {
                    mask[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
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
