//! 自绘进程的图标入口：普通文件/`.lnk` 与 `shell:AppsFolder\<AUMID>` 都委托
//! `minicard_core::icon_cache` 的共享提取器，与外壳 `src-tauri/src/dock.rs::ensure_icon`
//! 共用同一缓存键、新鲜度/最小尺寸规则与原子写；自绘进程自己也能生成（拖入新条目时不必等外壳）。
//!
//! AUMID 通知图标与打包应用到 Dock 的图标共用 `aumid2-` 键空间与 shell:AppsFolder 提取器。

use std::path::PathBuf;

use minicard_core::dock_backend::is_url;
use minicard_core::icon_cache::{
    aumid_from_shell_path, ensure_aumid_icon, ensure_file_icon,
};
#[cfg(test)]
use minicard_core::icon_cache::{cache_path, normalize_path as normalize};

/// 确保有 AUMID 对应的应用图标；返回可加载的 PNG 路径。
/// 走 `shell:AppsFolder\<AUMID>` + `IShellItemImageFactory`，同时覆盖打包应用和 Win32 Start AppID。
pub fn ensure_aumid(aumid: &str) -> Option<PathBuf> {
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return None;
    }
    match ensure_aumid_icon(aumid) {
        Ok(out) => Some(out),
        Err(e) => {
            if e != "通用文件图标" {
                minicard_shell::mlog!("AUMID 图标提取失败（{aumid}）：{e}");
            }
            None
        }
    }
}

/// 确保有条目图标；返回可直接加载的 PNG 路径。
/// `shell:AppsFolder\<AUMID>` 走 AUMID 提取器，其余普通文件/`.lnk` 走共享
/// `minicard_core::icon_cache::ensure_file_icon`（缓存新鲜且 ≥96px、>4096 字节复用）。
pub fn ensure(path: &str) -> Option<PathBuf> {
    if path.trim().is_empty() || is_url(path) {
        return None;
    }
    if let Some(aumid) = aumid_from_shell_path(path) {
        return ensure_aumid(aumid);
    }
    match ensure_file_icon(path) {
        Ok(out) => Some(out),
        Err(e) => {
            minicard_shell::mlog!("图标提取失败（{path}）：{e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缓存名与外壳同口径() {
        // 反斜杠/小写/去尾斜杠之后哈希，正斜杠与大小写不能各算一份
        assert_eq!(normalize("C:/Windows/System32/notepad.exe"), "c:\\windows\\system32\\notepad.exe");
        assert_eq!(normalize("C:\\Windows\\"), "c:\\windows");
        assert_eq!(cache_path("C:/Windows/System32/notepad.exe"), cache_path("c:\\windows\\system32\\NOTEPAD.exe"));
        assert!(cache_path("a.exe").file_name().unwrap().to_string_lossy().ends_with(".png"));
    }

    #[test]
    fn ensure_rejects_empty_and_url_paths() {
        for p in ["", "   ", "https://example.com/a.exe", "HTTP://x/a.lnk"] {
            assert!(ensure(p).is_none(), "不应为 {p:?} 查找/提取文件图标");
        }
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use minicard_core::icon_cache::{extract_file_icon, png_side};
    use std::path::Path;

    /// 系统自带的 exe 一定带 256 帧；取到的 PNG 不能是小图（否则 Dock 里会被放大糊掉）
    #[test]
    fn exe取到高分辨率图标() {
        let exe = "C:\\Windows\\System32\\notepad.exe";
        if !Path::new(exe).exists() {
            return;
        }
        let out = std::env::temp_dir().join("mc_icon_exe_test.png");
        let _ = std::fs::remove_file(&out);
        extract_file_icon(exe, &out).expect("notepad 图标提取失败");
        let px = png_side(&out).expect("不是 PNG");
        let _ = std::fs::remove_file(&out);
        assert!(px >= 128, "取到的图标只有 {px}px，Dock 里放大必糊");
    }

    /// 快捷方式要先解析到目标 exe（直接喂 .lnk 系统返回 0）
    #[test]
    fn 快捷方式解析后取图标() {
        let lnk = "C:\\Users\\Public\\Desktop\\DaVinci Resolve.lnk";
        if !Path::new(lnk).exists() {
            return;
        }
        let out = std::env::temp_dir().join("mc_icon_lnk_test.png");
        let _ = std::fs::remove_file(&out);
        extract_file_icon(lnk, &out).expect("快捷方式图标提取失败");
        let px = png_side(&out).expect("不是 PNG");
        let _ = std::fs::remove_file(&out);
        assert!(px >= 128, "快捷方式只取到 {px}px");
    }

    /// 通知卡图标：从 AUMID 走 shell:AppsFolder；至少一个内置应用/QQ 能取到
    #[test]
    fn aumid取到图标() {
        let mut ok = 0;
        for aumid in [
            "Microsoft.Paint_8wekyb3d8bbwe!App",
            "QQ",
            "Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe!App",
            "OpenAI.Codex_2p2nqsd0c76g0!App",
        ] {
            if let Some(p) = ensure_aumid(aumid) {
                let px = png_side(&p).expect("不是 PNG");
                eprintln!("AUMID {aumid} → {}px", px);
                assert!(px >= 64, "{aumid} 图标只有 {px}px");
                ok += 1;
            }
        }
        assert!(ok >= 1, "Paint/QQ/Edge 都取不到 AUMID 图标");
    }
}
