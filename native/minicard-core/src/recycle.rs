//! Windows 回收站（2026-12-15，原生 Dock 常驻条目用）。
//!
//! 壳与绘制两边共用这一份：
//! · [`query`] / [`count`] / [`is_full`]：`SHQueryRecycleBinW(NULL, …)` **只读**查整机（所有驱动器）的项数/字节数；
//! · [`empty`]：`SHEmptyRecycleBinW(owner, NULL, 0)` —— flags=0 走系统自带的确认框 + 进度条 + 提示音，
//!   是**用户确认后**才真正永久删除，不要在 UI 线程直接调（会阻塞到对话框关闭），调用方放工作线程；
//!   返回值区分「已清空 / 用户取消（E_CANCELLED）/ 本来就是空（E_UNEXPECTED/S_FALSE 复查确认）」，取消不算失败；
//! · [`open`]：ShellExecute 打开 `shell:RecycleBinFolder`（与 Dock 左键走同一条路）；
//! · [`ensure_icon`]：取 Windows 11 回收站系统图标的 **256 档 Jumbo 帧**（空桶 `SIID_RECYCLER` /
//!   满桶 `SIID_RECYCLERFULL`，与真实回收站桌面图标同一套矢量资源），编码成 PNG 缓存到
//!   `%APPDATA%\mini-card\icons\recycle-{empty,full}.png`，与 Dock 其它图标缓存同目录、不同命名。
//!
//! 图标按 `full` 参数决定空/满，与回收站**当前**状态无关：两张都可以随时预取/单测，
//! Dock 只在回收站空↔满翻转时按真实状态选用其中一张（满桶不是把空桶染蓝，系统原图本就不同）。

use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO};

/// 系统图标的目标档位（逻辑 48px 图标 × 2 倍屏也够；Dock 运行时还会再降到 96 画）。
pub const TARGET: u32 = 256;

/// 回收站只读统计（整机合计）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub items: u64,
    pub bytes: u64,
}

/// `SHEmptyRecycleBinW` 的结果分类（都是正常业务结果，只有 `Err` 才是真失败）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyOutcome {
    /// 用户确认并清空了。
    Cleared,
    /// 用户在系统确认框里点了取消 / 关闭（E_CANCELLED）——什么都没删。
    Cancelled,
    /// 发起时/返回时复查发现本来就是空的（E_UNEXPECTED 或 S_FALSE）。
    AlreadyEmpty,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 当前线程按 STA 初始化 COM 的 RAII 守卫：只有 `CoInitializeEx` 成功（含 S_FALSE 已初始化）才配对反初始化；
/// 线程已是别的套间（RPC_E_CHANGED_MODE）时什么都不做，不改变既有状态。
struct ComSta(bool);

impl ComSta {
    fn enter() -> Self {
        let hr = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        Self(hr.is_ok())
    }
}

impl Drop for ComSta {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// 只读查询整机回收站（`pszRootPath = NULL` = 所有驱动器）。失败返回 `None`（调用方按空处理）。
pub fn query() -> Option<Info> {
    unsafe {
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        SHQueryRecycleBinW(PCWSTR::null(), &mut info).ok()?;
        Some(Info {
            items: info.i64NumItems.max(0) as u64,
            bytes: info.i64Size.max(0) as u64,
        })
    }
}

/// 回收站当前项数（查询失败按 0）。
pub fn count() -> u64 {
    query().map(|i| i.items).unwrap_or(0)
}

/// 回收站是否非空（决定 Dock 图标用满桶还是空桶、「清空回收站」菜单是否可用）。
pub fn is_full() -> bool {
    count() > 0
}

/// 清空回收站（整机所有驱动器）。
///
/// `flags = 0`：系统自带确认对话框（「确定要永久删除这些项目吗？」）+ 进度 UI + 提示音；用户取消不会删除任何东西。
/// ⚠️ 同步阻塞到对话框关闭，**不要**在消息循环线程调用。`owner` 传 Dock 窗口句柄让对话框以它为 owner 显示。
/// 工作线程入口会自行按 STA 初始化/反初始化 COM。
pub fn empty(owner: Option<HWND>) -> Result<EmptyOutcome, String> {
    let _com = ComSta::enter();
    // 已经是空的：不弹任何 UI（也避免走 S_FALSE / E_UNEXPECTED 的歧义路径）
    if matches!(query(), Some(info) if info.items == 0) {
        return Ok(EmptyOutcome::AlreadyEmpty);
    }
    match unsafe { SHEmptyRecycleBinW(owner, PCWSTR::null(), 0) } {
        // HRESULT 成功（含 S_FALSE）
        Ok(()) => {
            if matches!(query(), Some(info) if info.items > 0) {
                // 成功码但复查还在：保守按未清空处理，交上层提示
                Err("SHEmptyRecycleBinW 返回成功但回收站复查仍非空".into())
            } else {
                Ok(EmptyOutcome::Cleared)
            }
        }
        Err(e) => {
            let code = e.code().0 as u32;
            // E_CANCELLED = HRESULT_FROM_WIN32(ERROR_CANCELLED=1223)：用户点了取消/关确认框
            if code == 0x8007_04C7 {
                return Ok(EmptyOutcome::Cancelled);
            }
            // E_UNEXPECTED = 0x8000FFFF：Win11 上对「本来就空 / 并发被清空」的常见返回；复查为空才当正常
            if code == 0x8000_FFFF && matches!(query(), Some(info) if info.items == 0) {
                return Ok(EmptyOutcome::AlreadyEmpty);
            }
            Err(format!("SHEmptyRecycleBinW: {e}"))
        }
    }
}

/// 用系统外壳打开回收站（Explorer 的「回收站」窗口）。
pub fn open() -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op = wide("open");
    let file = wide(crate::config::RECYCLE_BIN_PATH);
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = r.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW 返回 {code}（≤32 = 失败）"))
    }
}

// ─────────────────────────────── 图标 ───────────────────────────────

/// 图标缓存目录：与 `minicard-bin::icon::icons_dir` / `src-tauri::dock::icons_dir` 同口径。
pub fn icons_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("mini-card")
        .join("icons")
}

/// 空桶/满桶的 PNG 缓存路径（固定两个槽位，各自只存对应状态的系统图标）。
pub fn cache_path(full: bool) -> PathBuf {
    icons_dir().join(if full { "recycle-full.png" } else { "recycle-empty.png" })
}

/// 读 PNG 头里的宽（只认 PNG，别的格式当没有）。
fn png_side(p: &Path) -> Option<u32> {
    let b = std::fs::read(p).ok()?;
    if b.len() < 24 || &b[12..16] != b"IHDR" {
        return None;
    }
    Some(u32::from_be_bytes([b[16], b[17], b[18], b[19]]))
}

/// 确保回收站系统图标（`full = true` 满桶 / `false` 空桶）已经缓存，返回 PNG 路径。
/// 与回收站当前实际状态无关：两张是系统原生的不同图标，可随时预取。
pub fn ensure_icon(full: bool) -> Option<PathBuf> {
    let out = cache_path(full);
    if let Some(px) = png_side(&out) {
        if px >= 96 && out.metadata().map(|m| m.len() > 1024).unwrap_or(false) {
            return Some(out);
        }
    }
    match extract_stock_icon(full, &out) {
        Ok(()) => Some(out),
        Err(_) => None,
    }
}

/// 取系统回收站图标 → 写 PNG。
///
/// 路径：`SHGetStockIconInfo(SIID_RECYCLER / SIID_RECYCLERFULL, SYSICONINDEX)` 拿系统图像列表下标
/// → `SHGetImageList(SHIL_JUMBO)`（256 档）→ `IImageList::GetIcon(index, ILD_TRANSPARENT)` → DIB → PNG。
/// 为什么不直接 `SHGSI_ICON | SHGSI_LARGEICON`：那只给 32×32，Dock 放大到 84 会糊；
/// 也不走 `shell:RecycleBinFolder` 的 `IShellItemImageFactory`：它只按**当前**桶状态出图，
/// 没法得到另一态的样张/缓存。两者满桶画面实测一致，Jumbo 档实测 256×256。
fn extract_stock_icon(full: bool, out: &Path) -> Result<(), String> {
    use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
    use windows::Win32::UI::Shell::{
        SHGetImageList, SHGetStockIconInfo, SHGSI_FLAGS, SHGSI_LARGEICON, SHGSI_SYSICONINDEX,
        SHIL_JUMBO, SHSTOCKICONINFO, SIID_RECYCLER, SIID_RECYCLERFULL,
    };
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let _com = ComSta::enter();
    unsafe {
        let id = if full { SIID_RECYCLERFULL } else { SIID_RECYCLER };
        let mut sii = SHSTOCKICONINFO {
            cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32,
            ..Default::default()
        };
        SHGetStockIconInfo(
            id,
            SHGSI_FLAGS(SHGSI_SYSICONINDEX.0 | SHGSI_LARGEICON.0),
            &mut sii,
        )
        .map_err(|e| format!("SHGetStockIconInfo: {e}"))?;
        let list: IImageList = SHGetImageList(SHIL_JUMBO as i32)
            .map_err(|e| format!("SHGetImageList(SHIL_JUMBO): {e}"))?;
        let hicon = list
            .GetIcon(sii.iSysImageIndex, ILD_TRANSPARENT.0)
            .map_err(|e| format!("IImageList::GetIcon: {e}"))?;
        let (size, buf) = icon_to_bgra(hicon);
        let _ = DestroyIcon(hicon);
        if size == 0 || buf.is_empty() {
            return Err("回收站图标位图取不到像素".into());
        }
        save_png(out, size, size, &buf)
    }
}

/// HICON → (边长, 预乘 BGRA)。DrawIconEx 到 32bpp top-down DIB（与 `minicard-bin::icon` 同一套）。
unsafe fn icon_to_bgra(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
) -> (u32, Vec<u8>) {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, SelectObject,
        BITMAP, BITMAPINFO, BITMAPV5HEADER, BI_BITFIELDS, DIB_RGB_COLORS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DrawIconEx, GetIconInfo, DI_NORMAL, ICONINFO,
    };

    let mut ii = ICONINFO::default();
    if GetIconInfo(hicon, &mut ii).is_err() {
        return (0, Vec::new());
    }
    let mut bm = BITMAP::default();
    GetObjectW(
        ii.hbmColor.into(),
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
    let draw = DrawIconEx(hdc, 0, 0, hicon, size as i32, size as i32, 0, None, DI_NORMAL);
    let n = (size * size * 4) as usize;
    let buf = if draw.is_ok() && !bits.is_null() {
        std::slice::from_raw_parts(bits as *const u8, n).to_vec()
    } else {
        Vec::new()
    };
    SelectObject(hdc, old);
    let _ = DeleteObject(hbmp.into());
    let _ = DeleteDC(hdc);
    if !ii.hbmColor.0.is_null() {
        let _ = DeleteObject(ii.hbmColor.into());
    }
    if !ii.hbmMask.0.is_null() {
        let _ = DeleteObject(ii.hbmMask.into());
    }
    (size, buf)
}

/// DIB 是**预乘** BGRA → PNG 要直通 alpha（按 a 反预乘）。
/// 先写同目录临时文件再 rename：壳与绘制两个进程可能同时发现缓存缺失并各自提取，
/// 读方要么看到旧/无文件，要么看到写完整的 PNG，不会读到半截图标。
fn save_png(path: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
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
    let img = ::image::RgbaImage::from_raw(w, h, rgba).ok_or("图标缓冲尺寸不符")?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("图标缓存路径非法")?;
    let tmp = path.with_file_name(format!("{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    img.save_with_format(&tmp, ::image::ImageFormat::Png)
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只读查询：整机汇总必须能问到，且字段自洽（空回收站 → 0 项 0 字节；非空 → 项数/字节数 > 0）。
    #[test]
    fn 只读查询返回自洽的整机汇总() {
        let info = query().expect("SHQueryRecycleBinW 失败");
        if info.items == 0 {
            assert_eq!(info.bytes, 0, "0 项却报告占字节");
        } else {
            assert!(info.bytes > 0, "有项却报告 0 字节");
        }
        assert_eq!(is_full(), info.items > 0);
        assert_eq!(count(), info.items);
    }

    /// 空桶 / 满桶两张系统图标都要能取到：真 PNG、至少 96px、不透明覆盖像一枚图标，且两态画面不同。
    #[test]
    fn 回收站空满双态图标都能取到高分辨率png() {
        let mut decoded = Vec::new();
        for full in [false, true] {
            let p = ensure_icon(full).unwrap_or_else(|| panic!("回收站图标提取失败（full={full}）"));
            assert_eq!(p, cache_path(full), "空/满必须各用各的缓存槽");
            let px = png_side(&p).expect("不是 PNG");
            assert!(px >= 96, "回收站图标只有 {px}px");
            let img = ::image::open(&p).expect("PNG 解码失败").to_rgba8();
            assert_eq!((img.width(), img.height()), (px, px), "图标应为正方形");
            let opaque = img.pixels().filter(|q| q[3] > 8).count();
            let cover = opaque as f32 * 100.0 / (img.width() * img.height()) as f32;
            assert!((20.0..90.0).contains(&cover), "回收站图标覆盖异常（{cover:.1}%）");
            decoded.push(img);
        }
        // 两态必须是不同的系统图标（满桶有纸团、空桶没有），不能复制同一张
        let (a, b) = (&decoded[0], &decoded[1]);
        let diff = a
            .pixels()
            .zip(b.pixels())
            .filter(|(p, q)| p.0 != q.0)
            .count();
        let ratio = diff as f32 * 100.0 / (a.width() * a.height()) as f32;
        assert!(ratio > 5.0, "空桶/满桶图标几乎一样（差异只有 {ratio:.2}%）");
    }
}
