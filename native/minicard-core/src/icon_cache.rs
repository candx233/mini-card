//! 图标缓存的共享底座与普通文件/`.lnk` 的唯一提取器。
//!
//! 外壳 `src-tauri::dock::ensure_icon`、自绘进程 `minicard-bin::icon::ensure` 与回收站系统图标
//! 共用这里的缓存目录/键、PNG 头校验、HICON → 预乘 BGRA、直通 alpha PNG 原子落盘：
//! · 普通文件/`.lnk`/文件夹/`.url`：统一走 [`extract_file_icon`]/[`ensure_file_icon`]。带嵌入图标的
//!   普通文件与默认快捷方式优先 `PrivateExtractIconsW` 要 256 档；自定义图标/带参数的快捷方式、
//!   文件夹/文档/`.url` 或嵌入提取失败时，统一回退 `SHGetFileInfoW + SHGetImageList` 三档覆盖率择优。
//!   缓存是否可复用统一由 [`cached_path_icon_usable`] 判定；
//! · AUMID（`aumid2-` 前缀）与回收站空/满桶（`recycle-{empty,full}.png`）属于不同键空间，
//!   提取器仍留在各自入口，但共享这里的 HICON 转换与原子写盘。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::com_guard::ComSta;
pub use crate::dock_backend::normalize_path;
use crate::dock_backend::{is_url, resolve_lnk, win_path};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
/// Shell 系统图像列表（`SHGetFileInfoW/SHGetImageList/IImageList::GetIcon`）不是并发安全的：
/// 两个线程同时对 JUMBO 列表取图标会出现 `SHGetFileInfoW` 失败甚至访问冲突。图标提取工作
/// 都在毫秒级，用一把进程级互斥把普通/自定义快捷方式回退与回收站双态图标串行化。
static SHELL_IMAGE_LIST_LOCK: Mutex<()> = Mutex::new(());

/// 所有 shell 图像列表调用的进程级临界区（中毒可恢复，避免一次 panic 永久拖垮图标提取）。
pub(crate) fn lock_shell_image_list() -> MutexGuard<'static, ()> {
    SHELL_IMAGE_LIST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 路径图标的目标边长（系统无 256 帧时由 `PrivateExtractIconsW` 退到能给的最高档；运行时还会降到 96 画）。
pub const ICON_TARGET: u32 = 256;
/// 路径图标缓存的最小可用边长：低于 96 的旧 32 档缓存必须重提（两进程同一门槛）。
pub const ICON_MIN_SIDE: u32 = 96;
/// 路径图标缓存的最小可用字节数：防止截断/近乎空白的同名缓存被另一进程复用（两进程同一门槛）。
pub const ICON_MIN_BYTES: u64 = 4096;

fn temp_sibling(path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("图标缓存路径非法")?;
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    Ok(path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), seq)))
}

/// 图标缓存目录：`%APPDATA%\mini-card\icons`；无 `APPDATA` 时退到系统临时目录。
pub fn icons_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("mini-card")
        .join("icons")
}

/// 字节版 FNV-1a 64（16 位小写十六进制）。字符串键与自定义图标内容指纹共用同一实现。
pub fn fnv1a_hex_bytes(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn fnv1a_hex(s: &str) -> String {
    fnv1a_hex_bytes(s.as_bytes())
}

/// 条目的普通图标缓存路径（Dock 文件路径键）。
pub fn cache_path(path: &str) -> PathBuf {
    icons_dir().join(format!("{}.png", fnv1a_hex(&normalize_path(path))))
}

/// 通知卡 AUMID 图标缓存路径：`aumid2-` 前缀与文件路径键隔离，避免 `aumid:` 和 `C:\` 撞键。
pub fn aumid_cache_path(aumid: &str) -> PathBuf {
    // v2：早期缓存可能把 shell 的「通用文件图标」也存了，换前缀让旧缓存自然失效。
    icons_dir().join(format!("aumid2-{}.png", fnv1a_hex(&aumid.to_lowercase())))
}

/// 读 PNG 头里的宽（只认 PNG，别的格式或截断文件当没有）。
pub fn png_side(p: &Path) -> Option<u32> {
    let b = std::fs::read(p).ok()?;
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const IEND: &[u8; 12] = b"\x00\x00\x00\x00IEND\xaeB`\x82";
    if b.len() < 8 + 25 + IEND.len() || &b[..8] != SIG || &b[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    let height = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
    if width == 0 || height == 0 || &b[b.len() - IEND.len()..] != IEND {
        return None;
    }
    Some(width)
}

/// 缓存文件是否可直接复用：PNG 宽度 ≥ `min_side` 且文件大小 > `min_bytes`。
pub fn cache_usable(path: &Path, min_side: u32, min_bytes: u64) -> bool {
    match png_side(path) {
        Some(px) => {
            px >= min_side
                && path
                    .metadata()
                    .map(|m| m.len() > min_bytes)
                    .unwrap_or(false)
        }
        None => false,
    }
}

/// 缓存是否不旧于源文件：缓存 mtime ≥ 源 mtime 才算新鲜；源已不存在时只要缓存存在即接受
/// （与外壳旧口径一致，避免卸载/移动源文件后已有图标立刻失效）。时间不可读时保守按新鲜处理。
pub fn cache_fresh(cache: &Path, source: &Path) -> bool {
    match (std::fs::metadata(source), std::fs::metadata(cache)) {
        (Ok(s), Ok(c)) => match (s.modified(), c.modified()) {
            (Ok(sm), Ok(cm)) => cm >= sm,
            _ => true,
        },
        (Ok(_), Err(_)) => false,
        _ => cache.exists(),
    }
}

/// 路径键缓存是否可直接复用：同一规则同时要求新鲜度（相对源路径）与最小边长/字节数。
/// 两进程都只通过 [`ensure_file_icon`] 读写路径键缓存，所以谁先写都得到同一份可用性判断。
pub fn cached_path_icon_usable(path: &str, cache: &Path) -> bool {
    if !cache_usable(cache, ICON_MIN_SIDE, ICON_MIN_BYTES)
        || !cache_fresh(cache, Path::new(&win_path(path)))
    {
        return false;
    }
    // 默认快捷方式：解析目标 exe 升级后旧图标也要失效；自定义图标/UWP 快捷方式由 shell 解析原路径。
    if path.to_lowercase().ends_with(".lnk") {
        if let Some(info) = resolve_lnk(path) {
            if !info.has_custom_icon() && !cache_fresh(cache, Path::new(&win_path(&info.target))) {
                return false;
            }
        }
    }
    true
}

/// HICON → `(边长, 预乘 BGRA)`：DrawIconEx 到 32bpp top-down DIB。
///
/// # Safety
/// `hicon` 必须是当前线程可用的有效图标句柄；函数只读取它并释放自己创建的 GDI 对象。
pub unsafe fn icon_to_bgra(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
) -> (u32, Vec<u8>) {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, SelectObject,
        BITMAP, BITMAPINFO, BITMAPV5HEADER, BI_BITFIELDS, DIB_RGB_COLORS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, GetIconInfo, DI_NORMAL, ICONINFO};

    let mut ii = ICONINFO::default();
    if GetIconInfo(hicon, &mut ii).is_err() {
        return (0, Vec::new());
    }
    /// `GetIconInfo` 会为 color/mask 各复制一份 bitmap；用 RAII 保证后续任何早退都释放它们。
    struct IconInfoGuard(ICONINFO);
    impl Drop for IconInfoGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.hbmColor.0.is_null() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(self.0.hbmColor.into());
                }
                if !self.0.hbmMask.0.is_null() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(self.0.hbmMask.into());
                }
            }
        }
    }
    let ii = IconInfoGuard(ii);
    let mut bm = BITMAP::default();
    GetObjectW(
        ii.0.hbmColor.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut std::ffi::c_void),
    );
    let size = bm.bmWidth.max(bm.bmHeight).clamp(16, 512) as u32;
    if size == 0 {
        return (0, Vec::new());
    }

    let mut bmi = BITMAPV5HEADER::default();
    bmi.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
    bmi.bV5Width = size as i32;
    bmi.bV5Height = -(size as i32);
    bmi.bV5Planes = 1;
    bmi.bV5BitCount = 32;
    bmi.bV5Compression = BI_BITFIELDS;
    bmi.bV5RedMask = 0x00FF_0000;
    bmi.bV5GreenMask = 0x0000_FF00;
    bmi.bV5BlueMask = 0x0000_00FF;
    bmi.bV5AlphaMask = 0xFF00_0000;

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let Ok(hbmp) = CreateDIBSection(
        None,
        &bmi as *const _ as *const BITMAPINFO,
        DIB_RGB_COLORS,
        &mut bits,
        None,
        0,
    ) else {
        return (0, Vec::new());
    };
    let hdc = CreateCompatibleDC(None);
    let old = SelectObject(hdc, hbmp.into());
    let draw = DrawIconEx(
        hdc,
        0,
        0,
        hicon,
        size as i32,
        size as i32,
        0,
        None,
        DI_NORMAL,
    );
    let n = (size * size * 4) as usize;
    let buf = if draw.is_ok() && !bits.is_null() {
        std::slice::from_raw_parts(bits as *const u8, n).to_vec()
    } else {
        Vec::new()
    };
    SelectObject(hdc, old);
    let _ = DeleteObject(hbmp.into());
    let _ = DeleteDC(hdc);
    (size, buf)
}

/// DIB 是**预乘** BGRA；PNG 要直通 alpha，按 alpha 反预乘成 RGBA（`a == 255` 或 `a == 0` 不反算）。
pub fn premultiplied_bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.chunks_exact(4) {
        let a = px[3] as u32;
        let un = |c: u8| -> u8 {
            if a > 0 && a < 255 {
                (((c as u32) * 255 + a / 2) / a).min(255) as u8
            } else {
                c
            }
        };
        rgba.extend_from_slice(&[un(px[2]), un(px[1]), un(px[0]), px[3]]);
    }
    rgba
}

/// 写 PNG 到缓存：先写同目录唯一临时件，完整编码后原子 rename 到目标，读方不会看到半截图标。
///
/// `bgra` 为预乘 alpha 的 BGRA 像素；失败时清理临时件且不破坏原目标文件。
pub fn save_png_atomic(path: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    let w_usize = usize::try_from(w).map_err(|_| "图标宽度过大".to_string())?;
    let h_usize = usize::try_from(h).map_err(|_| "图标高度过大".to_string())?;
    let expected = w_usize
        .checked_mul(h_usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图标尺寸溢出".to_string())?;
    if w == 0 || h == 0 || bgra.len() != expected {
        return Err("图标缓冲尺寸不符".into());
    }
    let rgba = premultiplied_bgra_to_rgba(bgra);
    save_rgba_png_atomic(path, w, h, &rgba)
}

/// 直通 alpha RGBA 的原子写盘（`save_png_atomic` 与图标白底补丁共用）。
fn save_rgba_png_atomic(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let w_usize = usize::try_from(w).map_err(|_| "图标宽度过大".to_string())?;
    let h_usize = usize::try_from(h).map_err(|_| "图标高度过大".to_string())?;
    let expected = w_usize
        .checked_mul(h_usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图标尺寸溢出".to_string())?;
    if w == 0 || h == 0 || rgba.len() != expected {
        return Err("图标缓冲尺寸不符".into());
    }
    let img = ::image::RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("图标缓冲尺寸不符")?;
    let parent = path.parent().ok_or("图标缓存路径非法")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = temp_sibling(path)?;
    let _ = std::fs::remove_file(&tmp);
    if let Err(e) = img.save_with_format(&tmp, ::image::ImageFormat::Png) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// 白底图标的字形缩放比例（四周留白）与圆角比例。
const GLYPH_PLATE_SCALE: f32 = 0.72;
const GLYPH_PLATE_RADIUS_K: f32 = 0.225;

/// 透明底深色单色字形图标（例如 ChatGPT/Codex 的黑色结形图标）直接叠在 Dock 玻璃上
/// 对比度很低、显得“透明”。判据：透明区域占相当比例、可见像素覆盖率不高、且可见像素
/// 低饱和且偏暗。已垫过白底的图标覆盖率会升到接近整块，因此本判据天然幂等。
fn needs_white_plate(img: &::image::RgbaImage) -> bool {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return false;
    }
    let total = w as u64 * h as u64;
    let (mut transparent, mut opaque, mut sat, mut lum) = (0u64, 0u64, 0u64, 0u64);
    for px in img.pixels() {
        let a = px[3];
        if a < 16 {
            transparent += 1;
        }
        if a > 200 {
            opaque += 1;
            let (r, g, b) = (px[0] as u64, px[1] as u64, px[2] as u64);
            sat += r.max(g).max(b) - r.min(g).min(b);
            lum += (r * 299 + g * 587 + b * 114) / 1000;
        }
    }
    if opaque == 0 {
        return false;
    }
    let coverage = opaque as f32 / total as f32;
    let transparent = transparent as f32 / total as f32;
    let avg_sat = sat as f32 / opaque as f32;
    let avg_lum = lum as f32 / opaque as f32;
    (0.05..=0.65).contains(&coverage)
        && transparent >= 0.25
        && avg_sat <= 24.0
        && avg_lum <= 90.0
}

/// 圆角矩形的 1px 解析抗锯齿覆盖率；坐标以像素中心传入。
fn rounded_rect_coverage(x: f32, y: f32, w: f32, h: f32, radius: f32) -> f32 {
    let r = radius.clamp(0.0, w * 0.5).min(h * 0.5);
    let qx = (x - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (y - h * 0.5).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// 取直通 alpha RGBA 的预乘双线性样本；越界返回全透明。
fn sample_premul(img: &::image::RgbaImage, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if u < -0.5 || v < -0.5 || u > w as f32 - 0.5 || v > h as f32 - 0.5 {
        return [0.0; 4];
    }
    let x0 = u.floor() as i32;
    let y0 = v.floor() as i32;
    let tx = u - x0 as f32;
    let ty = v - y0 as f32;
    let mut acc = [0.0f32; 4];
    for (dy, wy) in [(0, 1.0 - ty), (1, ty)] {
        for (dx, wx) in [(0, 1.0 - tx), (1, tx)] {
            let (x, y) = (x0 + dx, y0 + dy);
            if x < 0 || y < 0 || x >= w || y >= h {
                continue;
            }
            let px = img.get_pixel(x as u32, y as u32);
            let a = px[3] as f32 / 255.0;
            let k = wx * wy * a;
            acc[0] += px[0] as f32 / 255.0 * k;
            acc[1] += px[1] as f32 / 255.0 * k;
            acc[2] += px[2] as f32 / 255.0 * k;
            acc[3] += k;
        }
    }
    acc
}

/// 把透明底深色字形缩进白色圆角底板：字形缩到 72% 居中，底板圆角 22.5% 带 1px 抗锯齿。
fn compose_white_plate(src: &::image::RgbaImage) -> ::image::RgbaImage {
    let (w, h) = src.dimensions();
    let wf = w as f32;
    let hf = h as f32;
    let radius = wf.min(hf) * GLYPH_PLATE_RADIUS_K;
    let mut out = ::image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let px = (x as f32 + 0.5, y as f32 + 0.5);
            let plate = rounded_rect_coverage(px.0, px.1, wf, hf, radius);
            // 字形：按比例缩小并居中，目标像素中心映射回源图像素中心坐标。
            let left = (wf * (1.0 - GLYPH_PLATE_SCALE)) * 0.5;
            let top = (hf * (1.0 - GLYPH_PLATE_SCALE)) * 0.5;
            let u = (px.0 - left) / GLYPH_PLATE_SCALE - 0.5;
            let v = (px.1 - top) / GLYPH_PLATE_SCALE - 0.5;
            let s = sample_premul(src, u, v);
            let a = s[3];
            let out_a = a + plate * (1.0 - a);
            if out_a <= 0.0 {
                out.put_pixel(x, y, ::image::Rgba([0, 0, 0, 0]));
                continue;
            }
            // 白色底板（1,1,1）衬在预乘字形下，再反预乘回直通 alpha。
            let r = (s[0] + plate * (1.0 - a)) / out_a;
            let g = (s[1] + plate * (1.0 - a)) / out_a;
            let b = (s[2] + plate * (1.0 - a)) / out_a;
            out.put_pixel(
                x,
                y,
                ::image::Rgba([
                    (r * 255.0).round().clamp(0.0, 255.0) as u8,
                    (g * 255.0).round().clamp(0.0, 255.0) as u8,
                    (b * 255.0).round().clamp(0.0, 255.0) as u8,
                    (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
                ]),
            );
        }
    }
    out
}

/// 透明底深色字形图标补白底（幂等）。返回是否实际改写了 PNG。
pub fn ensure_glyph_white_plate(path: &Path) -> Result<bool, String> {
    let img = ::image::open(path)
        .map_err(|e| format!("图标解码失败：{e}"))?
        .to_rgba8();
    if !needs_white_plate(&img) {
        return Ok(false);
    }
    let plated = compose_white_plate(&img);
    let (w, h) = plated.dimensions();
    save_rgba_png_atomic(path, w, h, plated.as_raw())?;
    Ok(true)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 嵌入图标优先：`PrivateExtractIconsW` 直接要 256 档（无则系统自行退到能给的最高档）。
fn private_icon_bgra(src: &str) -> Result<(u32, Vec<u8>), String> {
    use windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW;
    // 嵌入图标提取也会经 Shell 扩展加载进程级组件：调用线程必须持有自己的套间引用。
    let _com = ComSta::enter().ok_or("COM 初始化失败")?;
    unsafe {
        // win_path 只统一反斜杠，保留原大小写（大小写敏感目录也能解析）；API 缓冲上限 260。
        let w = wide(&win_path(src));
        let mut name = [0u16; 260];
        let n_chars = w.len().min(259);
        name[..n_chars].copy_from_slice(&w[..n_chars]);
        let mut icons = [windows::Win32::UI::WindowsAndMessaging::HICON::default(); 1];
        let n = PrivateExtractIconsW(
            &name,
            0,
            ICON_TARGET as i32,
            ICON_TARGET as i32,
            Some(&mut icons),
            None,
            0,
        );
        if n == 0 || icons[0].is_invalid() {
            return Err("PrivateExtractIconsW 没取到图标".into());
        }
        let (size, buf) = icon_to_bgra(icons[0]);
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icons[0]);
        if size == 0 || buf.is_empty() {
            return Err("图标位图取不到像素".into());
        }
        Ok((size, buf))
    }
}

/// shell 通用图标兜底：`SHGetFileInfoW` → `SHGetImageList`（Jumbo/ExtraLarge/Large 三档覆盖率择优）。
/// 覆盖文件夹、`.url`/普通文档、自定义图标或带参数（含 UWP）的快捷方式；与嵌入提取结果走同一缓存键。
fn shell_icon_bgra(path: &str) -> Result<(u32, Vec<u8>), String> {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_SYSICONINDEX, SHIL_EXTRALARGE,
        SHIL_JUMBO, SHIL_LARGE,
    };
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
    const MIN_COVER: f32 = 8.0;
    let _com = ComSta::enter().ok_or("COM 初始化失败")?;
    let _shell_guard = lock_shell_image_list();
    unsafe {
        let mut sfi = SHFILEINFOW::default();
        let p = wide(&win_path(path));
        let r = SHGetFileInfoW(
            windows::core::PCWSTR(p.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        );
        if r == 0 {
            return Err(format!(
                "SHGetFileInfoW 返回 0（err={}）",
                windows::Win32::Foundation::GetLastError().0
            ));
        }
        let mut got: Vec<(u32, Vec<u8>, f32)> = Vec::new();
        for shil in [SHIL_JUMBO, SHIL_EXTRALARGE, SHIL_LARGE] {
            let Ok(il) = SHGetImageList(shil as i32) else {
                continue;
            };
            let il: IImageList = il;
            let Ok(hicon) = il.GetIcon(sfi.iIcon, ILD_TRANSPARENT.0) else {
                continue;
            };
            let (size, buf) = icon_to_bgra(hicon);
            let _ = DestroyIcon(hicon);
            if size == 0 || buf.is_empty() {
                continue;
            }
            let opaque = buf.chunks_exact(4).filter(|px| px[3] > 8).count();
            let cov = opaque as f32 * 100.0 / (size * size) as f32;
            got.push((size, buf, cov));
        }
        let pick = got
            .iter()
            .find(|(_, _, cov)| *cov >= MIN_COVER)
            .or_else(|| got.iter().max_by(|a, b| a.2.total_cmp(&b.2)))
            .ok_or_else(|| "三档 shell 图标全部提取失败".to_string())?;
        Ok((pick.0, pick.1.clone()))
    }
}

/// 普通文件/快捷方式/文件夹/`.url` 的唯一共享提取器：
/// - 嵌入式有图标资源的普通文件、以及目标明确的默认 `.lnk`：先走 [`private_icon_bgra`]（256 档优先）；
/// - 带自定义图标/参数（含 UWP）的 `.lnk`、文件夹/文档/`.url` 或嵌入提取失败：走 [`shell_icon_bgra`]；
/// - 结果统一 HICON → 预乘 BGRA → 直通 alpha PNG 原子写，缓存键始终是原路径。
pub fn extract_file_icon(path: &str, out: &Path) -> Result<(), String> {
    let is_lnk = path.to_lowercase().ends_with(".lnk");
    let embedded_src = if is_lnk {
        resolve_lnk(path).and_then(|info| {
            if info.has_custom_icon() || !info.args.trim().is_empty() {
                None
            } else {
                Some(info.target)
            }
        })
    } else {
        Some(path.to_string())
    };
    if let Some(src) = embedded_src {
        if let Ok((size, buf)) = private_icon_bgra(&src) {
            save_png_atomic(out, size, size, &buf)?;
            let _ = ensure_glyph_white_plate(out);
            return Ok(());
        }
    }
    let (size, buf) = shell_icon_bgra(path)?;
    save_png_atomic(out, size, size, &buf)?;
    let _ = ensure_glyph_white_plate(out);
    Ok(())
}

/// 从 `shell:AppsFolder\<AUMID>` 形式的路径里取出 AUMID（大小写不敏感，兼容正/反斜杠）。
pub fn aumid_from_shell_path(path: &str) -> Option<&str> {
    let p = path.trim();
    let head = p.get(..16)?;
    if !head.eq_ignore_ascii_case("shell:AppsFolder") {
        return None;
    }
    let tail = &p[16..];
    let rest = tail.strip_prefix('\\').or_else(|| tail.strip_prefix('/'))?;
    let rest = rest.trim();
    (!rest.is_empty()).then_some(rest)
}

/// 确保 AUMID 对应应用图标可用；返回缓存的 PNG 路径（`aumid2-` 键空间）。
///
/// 走 `shell:AppsFolder\<AUMID>` + `IShellItemImageFactory`，覆盖 MSIX/Store 打包应用与
/// Win32 Start AppID；普通文件/`.lnk` 仍走 [`ensure_file_icon`]。
pub fn ensure_aumid_icon(aumid: &str) -> Result<PathBuf, String> {
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return Err("AUMID 为空".into());
    }
    let out = aumid_cache_path(aumid);
    let cached = png_side(&out).is_some_and(|px| {
        px >= 96 && out.metadata().map(|m| m.len() > 1024).unwrap_or(false)
    });
    if cached {
        // 旧缓存里透明底深色字形（ChatGPT/Codex 等）在首次命中时就地补白底；
        // 已补过的图标覆盖率很高，`ensure_glyph_white_plate` 直接 no-op。
        let _ = ensure_glyph_white_plate(&out);
        return Ok(out);
    }
    extract_aumid_icon(aumid, &out)?;
    let _ = ensure_glyph_white_plate(&out);
    Ok(out)
}

/// AUMID → shell 图标：`shell:AppsFolder\<AUMID>` 对打包应用和 Win32 Start AppID 都有效。
fn extract_aumid_icon(aumid: &str, out: &Path) -> Result<(), String> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    };

    let _com = ComSta::enter().ok_or("COM 初始化失败")?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    unsafe {
        let shell_path = format!("shell:AppsFolder\\{aumid}");
        let w = wide(&shell_path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(windows::core::PCWSTR(w.as_ptr()), None)
                .map_err(|e| format!("SHCreateItemFromParsingName: {e}"))?;
        let flags = windows::Win32::UI::Shell::SIIGBF(
            SIIGBF_ICONONLY.0 | SIIGBF_BIGGERSIZEOK.0,
        );
        let hbmp: HBITMAP = factory
            .GetImage(
                SIZE {
                    cx: ICON_TARGET as i32,
                    cy: ICON_TARGET as i32,
                },
                flags,
            )
            .map_err(|e| format!("GetImage: {e}"))?;
        let (w, h, buf) = hbmp_to_bgra(hbmp);
        let _ = DeleteObject(hbmp.into());
        if w == 0 || h == 0 || buf.is_empty() {
            return Err("AUMID 图标位图取不到像素".into());
        }
        if looks_generic(&buf) {
            return Err("通用文件图标".into());
        }
        save_png_atomic(out, w, h, &buf)
    }
}

/// shell 对没注册图标的 AppID 会返回一张白纸/空文档；这种图不如首字母块，直接拒绝。
fn looks_generic(bgra: &[u8]) -> bool {
    let mut n = 0u64;
    let mut sat = 0u64;
    let mut lum = 0u64;
    for px in bgra.chunks_exact(4) {
        if px[3] < 128 {
            continue;
        }
        let (b, g, r) = (px[0] as u32, px[1] as u32, px[2] as u32);
        let mx = b.max(g).max(r);
        let mn = b.min(g).min(r);
        sat += (mx - mn) as u64;
        lum += ((r * 299 + g * 587 + b * 114) / 1000) as u64;
        n += 1;
    }
    n > 0 && sat / n < 18 && lum / n > 170
}

/// HBITMAP → (宽, 高, 预乘 BGRA)。`IShellItemImageFactory` 给的是 32bpp 位图。
unsafe fn hbmp_to_bgra(hbmp: windows::Win32::Graphics::Gdi::HBITMAP) -> (u32, u32, Vec<u8>) {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPV5HEADER,
        BI_BITFIELDS, DIB_RGB_COLORS,
    };

    let mut bm = BITMAP::default();
    if GetObjectW(
        hbmp.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut std::ffi::c_void),
    ) == 0
    {
        return (0, 0, Vec::new());
    }
    let w = bm.bmWidth.max(0) as u32;
    let h = bm.bmHeight.max(0) as u32;
    if w == 0 || h == 0 {
        return (0, 0, Vec::new());
    }
    let mut bmi = BITMAPV5HEADER::default();
    bmi.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
    bmi.bV5Width = w as i32;
    bmi.bV5Height = -(h as i32);
    bmi.bV5Planes = 1;
    bmi.bV5BitCount = 32;
    bmi.bV5Compression = BI_BITFIELDS;
    bmi.bV5RedMask = 0x00FF_0000;
    bmi.bV5GreenMask = 0x0000_FF00;
    bmi.bV5BlueMask = 0x0000_00FF;
    bmi.bV5AlphaMask = 0xFF00_0000;

    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    let got = GetDIBits(
        hdc,
        hbmp,
        0,
        h,
        Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
        &mut bmi as *mut _ as *mut BITMAPINFO,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);
    if got == 0 {
        return (0, 0, Vec::new());
    }
    (w, h, buf)
}

/// 确保路径键（普通文件/`.lnk`）的图标缓存已可用，返回缓存 PNG 路径。
///
/// 统一的缓存规则：[`cached_path_icon_usable`]（新鲜 + ≥96px + >4096 字节）命中即复用，
/// 否则调用 [`extract_file_icon`] 原子重写同一键。URL/空路径没有文件图标，直接返回错误。
pub fn ensure_file_icon(path: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() || is_url(path) {
        return Err("不是可提取图标的文件路径".into());
    }
    let out = cache_path(path);
    if cached_path_icon_usable(path, &out) {
        return Ok(out);
    }
    extract_file_icon(path, &out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "mc_icon_cache_test_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn normalize_handles_case_slashes_and_trailing_separator() {
        assert_eq!(
            normalize_path("C:/Windows/System32/notepad.exe"),
            "c:\\windows\\system32\\notepad.exe"
        );
        assert_eq!(normalize_path("C:\\Windows\\"), "c:\\windows");
        assert_eq!(normalize_path("C:\\Windows\\\\\\"), "c:\\windows");
    }

    #[test]
    fn aumid_from_shell_path_parses_appsfolder_entries() {
        assert_eq!(
            aumid_from_shell_path(r"shell:AppsFolder\OpenAI.Codex_2p2nqsd0c76g0!App"),
            Some("OpenAI.Codex_2p2nqsd0c76g0!App")
        );
        assert_eq!(
            aumid_from_shell_path("SHELL:APPSFOLDER/QQ"),
            Some("QQ")
        );
        assert_eq!(
            aumid_from_shell_path("  shell:appsFolder\\Microsoft.Paint_8wekyb3d8bbwe!App  "),
            Some("Microsoft.Paint_8wekyb3d8bbwe!App")
        );
        for p in ["", "C:\\Apps\\Demo.exe", "shell:AppsFolder", "shell:AppsFolder\\"] {
            assert_eq!(aumid_from_shell_path(p), None, "{p:?}");
        }
    }

    #[test]
    fn fnv_matches_known_vectors_and_cache_keys_are_stable() {
        assert_eq!(fnv1a_hex(""), "cbf29ce484222325");
        assert_eq!(fnv1a_hex("a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a_hex_bytes(b"foobar"), "85944171f73967e8");
        assert_eq!(
            cache_path("C:/Windows/System32/notepad.exe"),
            cache_path("c:\\windows\\system32\\NOTEPAD.exe")
        );
        let p = cache_path("a.exe");
        assert_eq!(p.parent().unwrap(), icons_dir());
        assert!(p.file_name().unwrap().to_string_lossy().ends_with(".png"));
        let a = aumid_cache_path("Microsoft.Paint_8wekyb3d8bbwe!App");
        assert_eq!(a.parent().unwrap(), icons_dir());
        assert!(a
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("aumid2-"));
        assert_eq!(aumid_cache_path("QQ"), aumid_cache_path("qq"));
    }

    #[test]
    fn png_side_only_accepts_real_png_headers() {
        let d = temp_dir("png_side");
        let p = d.join("tiny.png");
        image::RgbaImage::from_pixel(7, 3, image::Rgba([1, 2, 3, 255]))
            .save_with_format(&p, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(png_side(&p), Some(7));
        let bad = d.join("bad.png");
        std::fs::write(&bad, b"not a png at all, but long enough").unwrap();
        assert_eq!(png_side(&bad), None);
        // 真图截掉 IEND / 后半段：只读头部宽度的旧实现会误当可用，必须拒绝。
        let valid = std::fs::read(&p).unwrap();
        let truncated = d.join("truncated.png");
        std::fs::write(&truncated, &valid[..valid.len() - 12]).unwrap();
        assert_eq!(png_side(&truncated), None, "截断 PNG 不应被当成有效缓存");
        let with_trailing_junk = d.join("junk.png");
        let mut junk = valid.clone();
        junk.extend_from_slice(&[0xAA; 64]);
        std::fs::write(&with_trailing_junk, &junk).unwrap();
        assert_eq!(png_side(&with_trailing_junk), None, "尾部非 PNG 数据应拒绝");
        // 伪造合法签名 + IHDR(96×96) + 垃圾补到 >4096 字节：无 IEND 也不得判为可用。
        let fake = d.join("fake.png");
        let mut forged = Vec::new();
        forged.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        forged.extend_from_slice(&13u32.to_be_bytes());
        forged.extend_from_slice(b"IHDR");
        forged.extend_from_slice(&96u32.to_be_bytes());
        forged.extend_from_slice(&96u32.to_be_bytes());
        forged.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        forged.resize(5000, 0x5A);
        std::fs::write(&fake, &forged).unwrap();
        assert_eq!(png_side(&fake), None);
        assert!(
            !cache_usable(&fake, 96, 4096),
            "伪造头部的大文件不能命中缓存"
        );
        assert_eq!(png_side(&d.join("missing.png")), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn premultiplied_bgra_unpremultiplies_to_straight_rgba() {
        // 半透明蓝：预乘后 b=32,g=64,r=96,a=128 → 直通 R=191,G=128,B=64,A=128
        let rgba = premultiplied_bgra_to_rgba(&[32, 64, 96, 128]);
        assert_eq!(rgba, vec![191, 128, 64, 128]);
        // 全透明与全不透明保持原值；半透明时反算夹到 255。
        assert_eq!(
            premultiplied_bgra_to_rgba(&[12, 34, 56, 0]),
            vec![56, 34, 12, 0]
        );
        assert_eq!(
            premultiplied_bgra_to_rgba(&[1, 2, 3, 255]),
            vec![3, 2, 1, 255]
        );
        assert_eq!(
            premultiplied_bgra_to_rgba(&[255, 255, 255, 1]),
            vec![255, 255, 255, 1]
        );
    }

    #[test]
    fn save_png_atomic_replaces_target_and_leaves_no_tmp_or_partial_file() {
        let d = temp_dir("atomic");
        let dst = d.join("icon.png");
        // 先放一份旧内容，确保替换成功。
        std::fs::write(&dst, b"old").unwrap();
        // 2×1：左像素为半透明预乘蓝，右像素为不透明白。
        let pixels = [32u8, 64, 96, 128, 255, 255, 255, 255];
        save_png_atomic(&dst, 2, 1, &pixels).unwrap();
        let decoded = image::open(&dst).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.get_pixel(0, 0).0, [191, 128, 64, 128]);
        assert_eq!(decoded.get_pixel(1, 0).0, [255, 255, 255, 255]);
        let names: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["icon.png".to_string()]);

        // 坏输入不覆盖已有完整文件，也不遗留临时件。
        let before = std::fs::read(&dst).unwrap();
        assert!(save_png_atomic(&dst, 2, 1, &pixels[..4]).is_err());
        assert_eq!(std::fs::read(&dst).unwrap(), before);
        let names: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["icon.png".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn transparent_dark_glyph_icon_gets_white_rounded_plate_once() {
        let d = temp_dir("glyph_plate");
        let p = d.join("glyph.png");
        // 96×96 透明底 + 中央黑色字形，模拟 ChatGPT/Codex 的透明底黑色图标。
        let mut img = image::RgbaImage::from_pixel(96, 96, image::Rgba([0, 0, 0, 0]));
        for y in 24..72 {
            for x in 24..72 {
                if (x + y) % 3 != 0 {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                }
            }
        }
        img.save_with_format(&p, image::ImageFormat::Png).unwrap();
        assert!(needs_white_plate(&image::open(&p).unwrap().to_rgba8()));
        assert!(ensure_glyph_white_plate(&p).unwrap(), "首次应补白底");
        let out = image::open(&p).unwrap().to_rgba8();
        // 底板内部为不透明白色，圆角外仍透明。
        assert_eq!(out.get_pixel(12, 48).0, [255, 255, 255, 255]);
        assert_eq!(out.get_pixel(0, 0).0[3], 0);
        let cov = out.pixels().filter(|px| px[3] > 200).count() as f32 / (96.0 * 96.0);
        assert!(cov > 0.85, "补底后覆盖率应接近整块，实际 {cov}");
        assert!(!needs_white_plate(&out));
        assert!(!ensure_glyph_white_plate(&p).unwrap(), "幂等：第二次不应重写");

        // 满底/彩色图标不误伤。
        let full_dark = image::RgbaImage::from_pixel(96, 96, image::Rgba([40, 40, 40, 255]));
        assert!(!needs_white_plate(&full_dark));
        let color = image::RgbaImage::from_pixel(96, 96, image::Rgba([30, 120, 220, 255]));
        assert!(!needs_white_plate(&color));
        let mut colorful = image::RgbaImage::from_pixel(96, 96, image::Rgba([0, 0, 0, 0]));
        for y in 24..72 {
            for x in 24..72 {
                colorful.put_pixel(x, y, image::Rgba([30, 120, 220, 255]));
            }
        }
        assert!(!needs_white_plate(&colorful), "彩色透明图标不应套白底");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_usable_requires_minimum_side_and_size() {
        let d = temp_dir("usable");
        let p = d.join("icon.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]))
            .save_with_format(&p, image::ImageFormat::Png)
            .unwrap();
        assert!(cache_usable(&p, 4, 0));
        assert!(!cache_usable(&p, 5, 0));
        assert!(!cache_usable(&p, 4, 1_000_000));
        assert!(!cache_usable(&d.join("missing.png"), 1, 0));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 写一张边长 `side` 的确定性噪声 PNG（体积足够大，用于验证最小字节门槛）。
    fn write_noisy_png(path: &Path, side: u32, salt: u64) {
        let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ salt;
        let mut rgba = Vec::with_capacity((side * side * 4) as usize);
        for _ in 0..(side * side) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            rgba.extend_from_slice(&[state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
        }
        image::RgbaImage::from_raw(side, side, rgba)
            .unwrap()
            .save_with_format(path, image::ImageFormat::Png)
            .unwrap();
    }

    fn set_mtime(path: &Path, t: std::time::SystemTime) {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    #[test]
    fn cached_path_icon_usable_requires_fresh_wide_and_nontruncated_cache() {
        use std::time::{Duration, SystemTime};

        let d = temp_dir("path_usable");
        let src = d.join("App.exe");
        let cache = d.join("icon.png");
        std::fs::write(&src, b"fixture exe").unwrap();
        let src_str = src.to_string_lossy().into_owned();
        let now = SystemTime::now();

        // 96px 噪声 PNG：宽高与体积门槛都满足，且比源文件新。
        write_noisy_png(&cache, ICON_MIN_SIDE, 1);
        assert_eq!(png_side(&cache), Some(ICON_MIN_SIDE));
        assert!(std::fs::metadata(&cache).unwrap().len() > ICON_MIN_BYTES);
        set_mtime(&src, now - Duration::from_secs(120));
        set_mtime(&cache, now - Duration::from_secs(60));
        assert!(cached_path_icon_usable(&src_str, &cache));
        // 正斜杠路径形式也必须命中同一个源文件判定。
        assert!(cached_path_icon_usable(&src_str.replace('\\', "/"), &cache));

        // 缓存比源文件旧（源文件后来变了）→ 必须重提。
        set_mtime(&cache, now - Duration::from_secs(300));
        assert!(!cached_path_icon_usable(&src_str, &cache));
        // mtime 相同也视为新鲜（旧外壳口径 cm >= sm）。
        set_mtime(&cache, now - Duration::from_secs(120));
        assert!(cached_path_icon_usable(&src_str, &cache));

        // 源文件不存在时，只要缓存本身质量合格仍可复用（旧外壳口径）。
        std::fs::remove_file(&src).unwrap();
        assert!(cached_path_icon_usable(&src_str, &cache));

        // 边长不足（旧 32/48 档）：即便体积大且新鲜也不能复用。
        write_noisy_png(&cache, 64, 2);
        assert!(std::fs::metadata(&cache).unwrap().len() > ICON_MIN_BYTES);
        assert!(!cached_path_icon_usable(&src_str, &cache));

        // 边长够但体积过小（例如近空白/截断的旧缓存）也不能复用。
        image::RgbaImage::from_pixel(ICON_MIN_SIDE, ICON_MIN_SIDE, image::Rgba([0, 0, 0, 0]))
            .save_with_format(&cache, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(png_side(&cache), Some(ICON_MIN_SIDE));
        assert!(std::fs::metadata(&cache).unwrap().len() <= ICON_MIN_BYTES);
        assert!(!cached_path_icon_usable(&src_str, &cache));

        // 同尺寸但根本不是 PNG（半写/损坏）也不能复用。
        std::fs::write(&cache, vec![0xAB; 8192]).unwrap();
        assert_eq!(png_side(&cache), None);
        assert!(!cached_path_icon_usable(&src_str, &cache));

        // 缓存缺失。
        assert!(!cached_path_icon_usable(&src_str, &d.join("missing.png")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cached_default_shortcut_is_invalidated_when_target_exe_is_updated() {
        use std::time::{Duration, SystemTime};
        let d = crate::dock_backend::test_support::temp_dir("lnk_target_fresh");
        let target = d.join("Target App.exe");
        std::fs::write(&target, b"fixture target exe").unwrap();
        let lnk = d.join("Target App.lnk");
        crate::dock_backend::test_support::make_lnk(&lnk, &target.to_string_lossy(), "");
        let shown = lnk.to_string_lossy().into_owned();
        let cache = d.join("icon.png");
        write_noisy_png(&cache, ICON_MIN_SIDE, 3);
        let now = SystemTime::now();
        set_mtime(&lnk, now - Duration::from_secs(180));
        set_mtime(&target, now - Duration::from_secs(150));
        set_mtime(&cache, now - Duration::from_secs(60));
        assert!(
            cached_path_icon_usable(&shown, &cache),
            ".lnk 与目标均旧于缓存"
        );

        // 应用升级替换目标 exe（.lnk 本身没变）：旧图标必须失效重提。
        set_mtime(&target, now - Duration::from_secs(30));
        assert!(
            !cached_path_icon_usable(&shown, &cache),
            "目标 exe 更新晚于缓存时应失效"
        );
        // 目标仍旧、但快捷方式本身被改动 → 同样失效。
        set_mtime(&target, now - Duration::from_secs(150));
        set_mtime(&lnk, now - Duration::from_secs(10));
        assert!(!cached_path_icon_usable(&shown, &cache));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ensure_file_icon_rejects_empty_and_url_paths() {
        for p in [
            "",
            "   ",
            "https://example.com/a.exe",
            " HTTP://Example.COM/a.lnk ",
            "https://example.com/icon.png",
        ] {
            assert!(ensure_file_icon(p).is_err(), "不应为 {p:?} 提取文件图标");
        }
    }

    #[test]
    fn extract_file_icon_real_system_exe_fixture() {
        let exe = r"C:\Windows\System32\notepad.exe";
        if !Path::new(exe).exists() {
            return;
        }
        let d = temp_dir("extract_exe");
        let out = d.join("notepad.png");
        extract_file_icon(exe, &out).expect("notepad 图标提取失败");
        let px = png_side(&out).expect("不是 PNG");
        assert!(px >= 128, "取到的图标只有 {px}px，Dock 里放大必糊");
        let img = image::open(&out).expect("PNG 解码失败").to_rgba8();
        assert_eq!((img.width(), img.height()), (px, px));
        assert!(img.pixels().any(|p| p[3] > 8), "图标全透明");
        eprintln!(
            "notepad icon: {px}px, {} bytes",
            std::fs::metadata(&out).unwrap().len()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn extract_file_icon_resolves_real_lnk_fixture_to_target_exe() {
        let exe = r"C:\Windows\System32\notepad.exe";
        if !Path::new(exe).exists() {
            return;
        }
        let d = crate::dock_backend::test_support::temp_dir("icon_lnk");
        let lnk = d.join("Notepad Fixture.lnk");
        crate::dock_backend::test_support::make_lnk(&lnk, exe, "");
        let shown = lnk.to_string_lossy().into_owned();

        // 运行态 key 解析到目标 exe；图标缓存键仍是快捷方式原路径（不同键空间）。
        assert_eq!(
            crate::dock_backend::match_key(&shown),
            crate::dock_backend::normalize_path(exe)
        );
        assert_ne!(cache_path(&shown), cache_path(exe));

        let out = d.join("lnk-icon.png");
        extract_file_icon(&shown, &out).expect("快捷方式解析后应能取到目标 exe 图标");
        let px = png_side(&out).expect("不是 PNG");
        assert!(px >= 128, "快捷方式图标只有 {px}px");
        let img = image::open(&out).expect("PNG 解码失败").to_rgba8();
        assert!(img.pixels().any(|p| p[3] > 8), "快捷方式图标全透明");
        // 同一份共享缓存规则：刚写出的目标 exe 图标（lnk 源文件仍在）可被另一进程直接复用。
        assert!(cached_path_icon_usable(&shown, &out));
        eprintln!(
            "lnk icon: {px}px, {} bytes",
            std::fs::metadata(&out).unwrap().len()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shell_fallback_handles_folders_plain_documents_and_custom_shortcut_icons() {
        use crate::dock_backend::test_support::{make_lnk, make_lnk_with_icon};
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let folder = root.clone();
        let doc = root.join("win.ini");
        let notepad = root.join(r"System32\notepad.exe");
        let shell32 = root.join(r"System32\shell32.dll");
        if !folder.is_dir() || !doc.exists() || !notepad.exists() || !shell32.exists() {
            return;
        }
        let d = crate::dock_backend::test_support::temp_dir("icon_fallback");
        let folder_str = folder.to_string_lossy().into_owned();
        let doc_str = doc.to_string_lossy().into_owned();
        let exe_str = notepad.to_string_lossy().into_owned();
        let icon_dll = shell32.to_string_lossy().into_owned();

        // 文件夹和普通文档：PrivateExtractIconsW 取不到，shell 通用图标兜底必须成功。
        for (tag, path) in [("folder", folder_str.as_str()), ("doc", doc_str.as_str())] {
            let out = d.join(format!("{tag}.png"));
            extract_file_icon(path, &out)
                .unwrap_or_else(|e| panic!("shell 通用图标 {tag} 提取失败: {e}"));
            let px = png_side(&out).expect("shell 回退不是有效 PNG");
            let img = image::open(&out).expect("PNG 解码失败").to_rgba8();
            assert!(
                px >= 32 && img.pixels().any(|q| q[3] > 8),
                "{tag} 图标为空或过小 px={px}"
            );
        }

        // 同一个目标 exe：默认快捷方式走目标嵌入图标；自定义图标位置必须被尊重，两者画面应不同。
        let default_lnk = d.join("Default Notepad.lnk");
        make_lnk(&default_lnk, &exe_str, "");
        let custom_lnk = d.join("Custom Icon.lnk");
        make_lnk_with_icon(&custom_lnk, &exe_str, "", Some((icon_dll.as_str(), 3)));
        let custom_shown = custom_lnk.to_string_lossy().into_owned();
        let info = resolve_lnk(&custom_shown).expect("自定义快捷方式应可解析");
        assert!(
            info.has_custom_icon(),
            "fixture 应带自定义图标位置: {info:?}"
        );
        let a = d.join("default.png");
        let b = d.join("custom.png");
        extract_file_icon(&default_lnk.to_string_lossy(), &a).expect("默认快捷方式提取失败");
        extract_file_icon(&custom_shown, &b).expect("自定义快捷方式应回退 shell 图标");
        let ia = image::open(&a).unwrap().to_rgba8();
        let ib = image::open(&b).unwrap().to_rgba8();
        assert!(ib.pixels().any(|q| q[3] > 8), "自定义快捷方式图标全透明");
        assert_ne!(
            ia.as_raw(),
            ib.as_raw(),
            "自定义图标位置被忽略：提取结果与目标 exe 默认图标完全相同"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
