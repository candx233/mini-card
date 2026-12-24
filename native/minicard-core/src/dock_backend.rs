//! Dock 后端纯逻辑（外壳与自绘进程共用的单一真源）。
//!
//! 只放与窗口枚举、绘制无关的规则：
//! · 路径/URL：[`win_path`]、[`is_url`]、[`normalize_path`]；
//! · 应用匹配：[`same_app`]（系统别名与同一安装树）、[`item_running`]；
//! · `.lnk` 解析：IShellLinkW 读目标与启动参数（进程内缓存），[`resolve_lnk`]/[`lnk_target`]；
//! · 运行态键：[`match_key`]/[`match_key_with`]（`.lnk` 先解析到目标，再做路径规范化）。
//!
//! 普通文件/`.lnk` 的图标提取与缓存见 [`crate::icon_cache`]，那里的唯一提取器复用本模块的
//! `.lnk` 解析。窗口枚举、激活、启动和 FFI 守卫仍由各进程自己的 Win32 胶水负责。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// `C:/a/b` → `C:\a\b`（Win32/外壳 API 只吃反斜杠；不改变大小写与尾部）。
pub fn win_path(p: &str) -> String {
    p.replace('/', "\\")
}

/// 是否 http/https 网址（忽略首尾空白与大小写）。
pub fn is_url(p: &str) -> bool {
    let l = p.trim().to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Dock 路径键的规范化：反斜杠 + 去尾部反斜杠 + 小写（与外壳旧口径逐字节一致）。
pub fn normalize_path(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn base(p: &str) -> &str {
    p.rsplit('\\').next().unwrap_or(p)
}

/// 同一应用判定。输入应为已规范化的条目键（[`match_key`]）与小写 exe 路径。
///
/// · 完整路径相等即同一应用；
/// · 系统应用别名（Win11 记事本：System32 转发器 ↔ WindowsApps 真身）只认文件名；
/// · 同一安装树：launcher 型应用（Steam.exe ↔ bin\cef\…\steamwebhelper.exe）判据是
///   条目 exe 的目录为窗口 exe 的路径前缀且下一字符是反斜杠；系统目录不参与（否则 System32
///   下任何进程都能认成记事本）。普通目录下同名 exe 一律不算。
pub fn same_app(item_key: &str, exe: &str) -> bool {
    if item_key == exe {
        return true;
    }
    let sys_like =
        |p: &str| p.starts_with("c:\\windows\\system32\\") || p.contains("\\windowsapps\\");
    // ② 系统应用别名：只认文件名。
    if sys_like(item_key) && base(item_key) == base(exe) {
        return true;
    }
    // ③ 同一安装树：目录前缀必须落在目录边界上，且目录长度 > 6（排除 `c:\a` 这类短目录）。
    if !sys_like(item_key) {
        if let Some((dir, _)) = item_key.rsplit_once('\\') {
            if dir.len() > 6
                && exe.len() > dir.len() + 1
                && exe.starts_with(dir)
                && exe.as_bytes().get(dir.len()) == Some(&b'\\')
            {
                return true;
            }
        }
    }
    false
}

/// 该条目现在算「运行中」吗（拿一份 running 集合问，省得每条都重扫窗口）。
pub fn item_running(item_key: &str, running: &std::collections::HashSet<String>) -> bool {
    !item_key.is_empty()
        && running
            .iter()
            .any(|exe| exe == item_key || same_app(item_key, exe))
}

/// `.lnk` 解析结果：启动目标 + 参数（同一次 IShellLinkW 读取拿到两者）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LnkInfo {
    pub target: String,
    pub args: String,
    /// 快捷方式自带的自定义图标位置（`GetIconLocation` 的非空路径）；None = 沿用目标默认图标。
    pub icon_location: Option<String>,
}

impl LnkInfo {
    pub fn has_custom_icon(&self) -> bool {
        self.icon_location
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 一次成对的 COM 套间进入；`Drop` 只对本次成功初始化的引用计数做 `CoUninitialize`。
pub(crate) struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// 进入 STA。线程已是别的套间（`RPC_E_CHANGED_MODE`）时返回无配对的 guard（仍可读 ShellLink）；
/// 其它失败返回 None，绝不把失败缓存成“已初始化”。
pub(crate) fn enter_com() -> Option<ComGuard> {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_ok() {
            Some(ComGuard(true))
        } else if hr.0 == 0x8001_0106u32 as i32 {
            Some(ComGuard(false))
        } else {
            None
        }
    }
}

struct LnkCacheEntry {
    modified: Option<std::time::SystemTime>,
    info: LnkInfo,
}

/// `.lnk` → 启动目标 + 参数（IShellLinkW；失败/非 lnk = None），按规范化路径做进程内缓存。
/// 只读快捷方式，不启动、不访问文档内容。
pub fn resolve_lnk(path: &str) -> Option<LnkInfo> {
    static CACHE: OnceLock<Mutex<HashMap<String, LnkCacheEntry>>> = OnceLock::new();
    let p = win_path(path.trim());
    if !p.to_lowercase().ends_with(".lnk") {
        return None;
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = p.to_lowercase();
    let modified = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
    if let Some(entry) = cache.lock().unwrap().get(&key) {
        // 源快捷方式被替换（mtime 变化）时重新解析；文件已删除时沿用最后一次成功解析（卸载应用后图标仍可定位）。
        if modified.is_none() || entry.modified == modified {
            return Some(entry.info.clone());
        }
    }
    let _com = enter_com()?;
    let resolved = unsafe {
        use windows::core::{Interface, PCWSTR};
        use windows::Win32::System::Com::{
            CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

        let w = wide(&p);
        let link: Option<IShellLinkW> =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok();
        link.and_then(|l| {
            let pf: Option<IPersistFile> = l.cast().ok();
            pf.and_then(|pf| {
                pf.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
                let mut buf = [0u16; 1024];
                l.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
                    .ok()?;
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                if n == 0 {
                    return None;
                }
                let target = String::from_utf16_lossy(&buf[..n]);
                let mut abuf = [0u16; 2048];
                let args = l
                    .GetArguments(&mut abuf)
                    .ok()
                    .map(|_| {
                        let an = abuf.iter().position(|&c| c == 0).unwrap_or(abuf.len());
                        String::from_utf16_lossy(&abuf[..an])
                    })
                    .unwrap_or_default();
                let mut ibuf = [0u16; 1024];
                let mut icon_index = 0i32;
                let icon_location =
                    l.GetIconLocation(&mut ibuf, &mut icon_index)
                        .ok()
                        .and_then(|_| {
                            let in_n = ibuf.iter().position(|&c| c == 0).unwrap_or(ibuf.len());
                            let s = String::from_utf16_lossy(&ibuf[..in_n]);
                            (!s.trim().is_empty()).then_some(s)
                        });
                Some(LnkInfo {
                    target,
                    args,
                    icon_location,
                })
            })
        })
    };
    if let Some(info) = &resolved {
        cache.lock().unwrap().insert(
            key,
            LnkCacheEntry {
                modified,
                info: info.clone(),
            },
        );
    }
    resolved
}

/// `.lnk` → 目标路径（兼容旧调用）。失败/非 lnk = None。
pub fn lnk_target(path: &str) -> Option<String> {
    resolve_lnk(path).map(|x| x.target)
}

/// 运行态比对键的核心规则；`resolve_link` 由调用方注入 `.lnk` 解析器（测试或已带缓存的调用方）。
///
/// · 空路径/回收站占位 → `""`；
/// · http/https 网址 → 小写原文（不按路径改写斜杠）；
/// · 其余 `.lnk` 先解析到目标 exe（解析失败退回原路径），再统一成反斜杠 + 去尾斜杠 + 小写。
pub fn match_key_with<F>(path: &str, resolve_link: F) -> String
where
    F: FnOnce(&str) -> Option<String>,
{
    let p = path.trim();
    if p.is_empty() || p.eq_ignore_ascii_case(crate::config::RECYCLE_BIN_PATH) {
        return String::new();
    }
    if is_url(p) {
        return p.to_lowercase();
    }
    let target = if p.to_ascii_lowercase().ends_with(".lnk") {
        resolve_link(p).unwrap_or_else(|| p.to_string())
    } else {
        p.to_string()
    };
    normalize_path(&target)
}

/// 运行态比对用的键：`.lnk` 先解析到目标 exe，再统一成反斜杠 + 去尾斜杠 + 小写。
/// （`normalize_path` 是纯路径归一，不动 lnk —— 图标缓存名依赖它的稳定性）
pub fn match_key(path: &str) -> String {
    match_key_with(path, lnk_target)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "mc_dock_backend_test_{tag}_{}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            n
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 用系统 IShellLinkW 写一个真实 `.lnk` fixture（只落临时目录，不依赖网络/已装软件）。
    pub(crate) fn make_lnk(path: &Path, target: &str, args: &str) {
        make_lnk_with_icon(path, target, args, None)
    }

    /// 同上，可选写入自定义图标位置（`IShellLinkW::SetIconLocation`）。
    pub(crate) fn make_lnk_with_icon(
        path: &Path,
        target: &str,
        args: &str,
        icon: Option<(&str, i32)>,
    ) {
        let _com = super::enter_com();
        unsafe {
            use windows::core::{Interface, PCWSTR};
            use windows::Win32::System::Com::{
                CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER,
            };
            use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).expect("创建 ShellLink");
            let tw = wide(target);
            link.SetPath(PCWSTR(tw.as_ptr()))
                .expect("IShellLinkW::SetPath");
            let aw = wide(args);
            link.SetArguments(PCWSTR(aw.as_ptr()))
                .expect("IShellLinkW::SetArguments");
            if let Some((icon_path, index)) = icon {
                let iw = wide(icon_path);
                link.SetIconLocation(PCWSTR(iw.as_ptr()), index)
                    .expect("IShellLinkW::SetIconLocation");
            }
            let pf: IPersistFile = link.cast().expect("IShellLinkW → IPersistFile");
            let pw = wide(&path.to_string_lossy());
            pf.Save(PCWSTR(pw.as_ptr()), true)
                .expect("IPersistFile::Save");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{make_lnk, make_lnk_with_icon, temp_dir};
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn path_url_normalization_boundaries() {
        assert_eq!(win_path("C:/a/b.exe"), r"C:\a\b.exe");
        assert_eq!(win_path(r"C:\a\b.exe"), r"C:\a\b.exe");
        assert_eq!(win_path("C:/a/"), r"C:\a\");

        assert_eq!(normalize_path("C:/A/B.exe"), r"c:\a\b.exe");
        assert_eq!(normalize_path(r"C:\A\B.exe\"), r"c:\a\b.exe");
        assert_eq!(normalize_path(r"C:\Windows\\\"), r"c:\windows");
        assert_eq!(normalize_path(""), "");

        assert!(is_url("https://example.com"));
        assert!(is_url("HTTP://x"));
        assert!(is_url("  Https://Example.COM/a.exe  "));
        assert!(!is_url("C:\\x.exe"));
        assert!(!is_url("C:/x.exe"));
        assert!(!is_url("ftp://example.com/a.exe"));
        assert!(!is_url("shell:AppsFolder\\Foo!Bar"));
        assert!(!is_url("httphelper.exe"));
        assert!(!is_url(""));
    }

    #[test]
    fn same_app_preserves_system_alias_and_install_tree_rules() {
        // 普通应用：完整路径相等；不同驱动器/目录的同名 exe 不算。
        assert!(same_app(r"c:\a\b.exe", r"c:\a\b.exe"));
        assert!(!same_app(r"c:\a\b.exe", r"d:\a\b.exe"));
        assert!(!same_app(r"d:\tools\a\app.exe", r"d:\tools\b\app.exe"));

        // 系统应用别名（Win11 记事本：System32 转发器 vs WindowsApps 真身）按文件名认。
        assert!(same_app(
            r"c:\windows\system32\notepad.exe",
            r"c:\program files\windowsapps\microsoft.windowsnotepad_x\notepad\notepad.exe"
        ));
        assert!(same_app(
            r"c:\program files\windowsapps\x\app.exe",
            r"c:\program files\windowsapps\y\app.exe"
        ));
        // 系统目录只认文件名（cmd 不能认成记事本），且不参与同一安装树。
        assert!(!same_app(
            r"c:\windows\system32\notepad.exe",
            r"c:\windows\system32\cmd.exe"
        ));
        assert!(!same_app(
            r"c:\program files\windowsapps\x\a.exe",
            r"c:\program files\windowsapps\x\sub\b.exe"
        ));
        assert!(same_app(
            r"c:\windows\system32\notepad.exe",
            r"c:\windows\system32\notepad.exe"
        ));

        // 同一安装树：launcher（Steam 条目 Steam.exe，窗口是 bin\cef\…\steamwebhelper.exe）。
        assert!(same_app(
            r"g:\steam\steam.exe",
            r"g:\steam\bin\cef\cef.win64\steamwebhelper.exe"
        ));
        // 前缀必须落在目录边界上（d:\ab 不能认成 d:\a 里的）。
        assert!(!same_app(r"d:\a\b.exe", r"d:\ab\c.exe"));
        // 目录长度必须 > 6：`c:\a` 不参与安装树匹配，`c:\apps` 参与。
        assert!(!same_app(r"c:\a\b.exe", r"c:\a\x\c.exe"));
        assert!(same_app(r"c:\apps\a.exe", r"c:\apps\sub\b.exe"));
        assert!(!same_app(r"c:\apps\a.exe", r"c:\apps2\sub\b.exe"));
    }

    #[test]
    fn item_running_requires_nonempty_key_and_uses_same_app() {
        let mut set = HashSet::new();
        set.insert(r"c:\program files\wechat\wechat.exe".to_string());
        set.insert(r"c:\program files\windowsapps\x\notepad\notepad.exe".to_string());
        assert!(item_running(r"c:\program files\wechat\wechat.exe", &set));
        assert!(item_running(r"c:\windows\system32\notepad.exe", &set));
        assert!(!item_running(r"c:\other\wechat.exe", &set));
        assert!(!item_running(r"c:\other\notepad.exe", &set));
        assert!(!item_running("", &set));
        assert!(!item_running(
            r"c:\program files\wechat\wechat.exe",
            &HashSet::new()
        ));
    }

    #[test]
    fn match_key_handles_empty_recycle_url_and_path_forms() {
        assert_eq!(match_key(""), "");
        assert_eq!(match_key("   "), "");
        assert_eq!(match_key(crate::config::RECYCLE_BIN_PATH), "");
        assert_eq!(match_key("  SHELL:recyclebinfolder  "), "");

        assert_eq!(match_key("C:/A/B.exe"), r"c:\a\b.exe");
        assert_eq!(match_key(r"C:\A\B.exe\"), r"c:\a\b.exe");
        assert_eq!(match_key("  C:/A/B.exe  "), r"c:\a\b.exe");
        assert_eq!(
            match_key("HTTPS://Example.COM/Path?Q=1"),
            "https://example.com/path?q=1"
        );
        assert_eq!(match_key("  http://Example.COM  "), "http://example.com");
        // 不存在/损坏的 .lnk 解析失败时退回规范化后的原路径。
        assert_eq!(
            match_key(r"C:\Missing\Folder\Shortcut.LNK"),
            r"c:\missing\folder\shortcut.lnk"
        );
    }

    #[test]
    fn match_key_with_injected_resolver_only_touches_lnk_paths() {
        let mut calls = 0;
        let got = match_key_with(r"C:\Users\Me\Desktop\TOOL.LNK", |p| {
            calls += 1;
            assert_eq!(p, r"C:\Users\Me\Desktop\TOOL.LNK");
            Some(r"C:/Program Files/Vendor/Tool.exe".into())
        });
        assert_eq!(calls, 1);
        assert_eq!(got, r"c:\program files\vendor\tool.exe");

        let upper = match_key_with(r"C:\X\Y.LNK", |p| {
            assert_eq!(p, r"C:\X\Y.LNK");
            Some(r"D:\Apps\Z.exe".into())
        });
        assert_eq!(upper, r"d:\apps\z.exe");

        let fallback = match_key_with("C:/Users/Me/Desktop/Missing.lnk", |_| None);
        assert_eq!(fallback, r"c:\users\me\desktop\missing.lnk");

        let called = std::cell::Cell::new(false);
        let mut probe = |_: &str| {
            called.set(true);
            Some("unused".to_string())
        };
        assert_eq!(
            match_key_with(r"C:/Apps/Tool.exe", &mut probe),
            r"c:\apps\tool.exe"
        );
        assert!(!called.get(), "普通路径不应调用 .lnk 解析器");
        assert_eq!(
            match_key_with("HTTPS://Example.COM/A.LNK", &mut probe),
            "https://example.com/a.lnk"
        );
        assert!(!called.get(), "URL 不应被当作 .lnk 解析");
        assert_eq!(match_key_with("  shell:RecycleBinFolder  ", &mut probe), "");
        assert!(!called.get(), "回收站占位不应调用 .lnk 解析器");
        assert_eq!(match_key_with("   ", &mut probe), "");
        assert!(!called.get(), "空路径不应调用 .lnk 解析器");
    }

    #[test]
    fn resolve_lnk_fixture_returns_target_args_and_caches() {
        let d = temp_dir("lnk_fixture");
        let lnk = d.join("Demo App Shortcut.lnk");
        let target = r"C:\Program Files\Demo App\demo.exe";
        let args = r#"--profile "work space" --flag"#;
        make_lnk(&lnk, target, args);
        let shown = lnk.to_string_lossy().into_owned();

        let info = resolve_lnk(&shown).expect("IShellLinkW 应能解析 fixture lnk");
        assert_eq!(info.target.to_lowercase(), target.to_lowercase());
        assert_eq!(info.args, args, "启动参数必须与 fixture 写入的一致");
        assert_eq!(
            lnk_target(&format!("  {shown}  "))
                .expect("首尾空白可忽略")
                .to_lowercase(),
            target.to_lowercase()
        );

        // 正斜杠 + 大写扩展名：规范化后命中同一缓存，且 match_key 解析到目标 exe。
        let alt = shown.replace('\\', "/").to_uppercase();
        assert_eq!(resolve_lnk(&alt).as_ref(), Some(&info));
        assert_eq!(match_key(&shown), normalize_path(target));

        // 删掉 fixture 后再次解析：必须来自进程内缓存（同一份 target/args）。
        std::fs::remove_file(&lnk).unwrap();
        assert_eq!(resolve_lnk(&shown).as_ref(), Some(&info));
        assert_eq!(
            lnk_target(&shown).map(|t| t.to_lowercase()),
            Some(target.to_lowercase())
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn resolve_lnk_returns_none_for_non_lnk_and_corrupt_fixture_without_caching_failure() {
        let d = temp_dir("lnk_corrupt");
        let lnk = d.join("Broken.LNK");
        std::fs::write(&lnk, b"not a real shell link").unwrap();
        let shown = lnk.to_string_lossy().into_owned();

        assert_eq!(
            resolve_lnk(&shown),
            None,
            "损坏的 lnk 不应 panic / 返回半截数据"
        );
        assert_eq!(resolve_lnk(&shown), None, "损坏文件重试仍稳定返回 None");
        assert_eq!(match_key(&shown), normalize_path(&shown));
        assert_eq!(resolve_lnk(r"C:\Windows\System32\notepad.exe"), None);
        assert_eq!(lnk_target(""), None);
        assert_eq!(lnk_target("   "), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn resolve_lnk_refreshes_when_shortcut_is_replaced_and_reports_custom_icon() {
        use std::time::Duration;
        let notepad = r"C:\Windows\System32\notepad.exe";
        let cmd = r"C:\Windows\System32\cmd.exe";
        let shell32 = r"C:\Windows\System32\shell32.dll";
        if ![notepad, cmd, shell32]
            .iter()
            .all(|p| std::path::Path::new(p).exists())
        {
            return;
        }
        let d = temp_dir("lnk_refresh");
        let lnk = d.join("Replaced.lnk");
        let shown = lnk.to_string_lossy().into_owned();
        make_lnk(&lnk, notepad, "--first");
        let first = resolve_lnk(&shown).expect("首次解析");
        assert_eq!(first.target.to_lowercase(), notepad.to_lowercase());
        assert_eq!(first.args, "--first");
        assert!(!first.has_custom_icon());

        std::thread::sleep(Duration::from_millis(30));
        make_lnk_with_icon(&lnk, cmd, "--second", Some((shell32, 7)));
        let second = resolve_lnk(&shown).expect("替换后的快捷方式应重新解析");
        assert_eq!(
            second.target.to_lowercase(),
            cmd.to_lowercase(),
            "不能沿用旧目标的永久缓存"
        );
        assert_eq!(second.args, "--second");
        assert!(second.has_custom_icon(), "SetIconLocation 应被解析出来");
        assert_eq!(
            second.icon_location.as_deref().map(str::to_lowercase),
            Some(shell32.to_lowercase())
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
