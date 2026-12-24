//! 存储文件 I/O 原语：原子写、残留临时文件清理、坏文件取证、跨进程命名互斥锁。

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

/// 原子写：同目录临时文件 → sync → rename 替换。读者永远看不到写了一半的文件。
pub(super) fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let dir = match p.parent() {
        Some(d) => d,
        None => Path::new("."),
    };
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    cleanup_stale_tmp(dir);
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("cfg.toml");
    let tmp = p.with_file_name(format!(".{}.{}.{}.tmp", name, std::process::id(), seq));
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp).map_err(|e| format!("创建临时配置失败: {e}"))?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    // rename 在 Windows 上是「替换」语义；被杀软 / 编辑器短暂占用时重试，仍失败就报错（不降级成非原子写）。
    let mut last = String::new();
    for i in 0..6 {
        match fs::rename(&tmp, p) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(10 * (i + 1) as u64));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!("原子替换失败（{}）: {last}", p.display()))
}

/// 清掉进程被杀时残留的 `.<名>.<pid>.<seq>.tmp`（只清 60 秒前的，避免误删别的进程正在写的）。
fn cleanup_stale_tmp(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.starts_with('.') && name.ends_with(".tmp")) {
            continue;
        }
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() > 60)
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// 磁盘上是坏文件时的取证副本（只留第一份；下一次 save 会覆盖它）。
pub(super) fn backup_broken(p: &Path) {
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("cfg");
    let bad = p.with_file_name(format!("{name}.bad"));
    if !bad.exists() {
        let _ = fs::copy(p, bad);
    }
}

const CFG_LOCK_TIMEOUT_MS: u32 = 3000;

/// 跨进程配置/意图写锁（命名互斥量，RAII 释放）。非 Windows 直接放行。
pub(super) struct CfgLock {
    #[cfg(windows)]
    h: windows_sys::Win32::Foundation::HANDLE,
}

impl CfgLock {
    pub(super) fn acquire() -> Result<Self, String> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{
                CloseHandle, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
            };
            use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
            let name: Vec<u16> = "Local\\MiniCard.Config\0".encode_utf16().collect();
            let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if h.is_null() {
                return Err(format!("CreateMutexW 失败: {}", unsafe {
                    GetLastError()
                }));
            }
            let w = unsafe { WaitForSingleObject(h, CFG_LOCK_TIMEOUT_MS) };
            if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
                Ok(Self { h })
            } else {
                unsafe {
                    let _ = CloseHandle(h);
                }
                Err(if w == WAIT_TIMEOUT {
                    "配置写锁等待超时".to_owned()
                } else {
                    format!("等待配置写锁失败: {w}")
                })
            }
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }
}

impl Drop for CfgLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::ReleaseMutex;
            let _ = ReleaseMutex(self.h);
            let _ = CloseHandle(self.h);
        }
    }
}
