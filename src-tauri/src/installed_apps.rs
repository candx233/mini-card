//! 已安装桌面应用扫描（只读）：「添加应用到 Dock」的数据源。
//!
//! 范围：**开始菜单 Programs（当前用户 + 所有用户）里可启动的 `.lnk`**，以及开始菜单
//! `shell:AppsFolder` 里带 AUMID 的打包应用（Appx / MSIX，例如 OpenAI.Codex）。
//! 不读卸载注册表、不扫全盘绿色软件；不启动任何条目，不写配置。扫描是阻塞纯函数，
//! 只在后台线程调用；图标由调用方在名称就绪后按需补。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{Dock, DockItem};

/// 一条已安装应用。`key` 优先取解析后的启动目标（规范化路径），打包应用取
/// `shell:appsfolder\<aumid>`；同 key 只保留一项。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InstalledApp {
    pub key: String,
    pub name: String,
    pub shortcut_path: PathBuf,
    pub target_path: Option<PathBuf>,
    pub args: String,
    /// 打包应用（Appx/MSIX）的 AppUserModelID；Some 时按 `shell:AppsFolder\<aumid>` 启动与取图标。
    pub aumid: Option<String>,
}

impl InstalledApp {
    /// 写进 DockItem.path 的启动路径：打包应用走 `shell:AppsFolder\<AUMID>`，
    /// 普通快捷方式优先解析后的 exe，测试/边界才退回快捷方式。
    pub fn launch_path(&self) -> String {
        if self.is_packaged() {
            let aumid = self.aumid.as_deref().unwrap_or_default().trim();
            return format!("shell:AppsFolder\\{aumid}");
        }
        self.target_path
            .as_deref()
            .unwrap_or(self.shortcut_path.as_path())
            .to_string_lossy()
            .replace('/', "\\")
    }

    /// 该条目是否来自 `shell:AppsFolder` 的打包应用。
    pub fn is_packaged(&self) -> bool {
        self.aumid.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

/// 纯读取结果（生产实现走 IShellLinkW；测试注入受控元数据）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LnkPayload {
    pub target: String,
    pub args: String,
}

/// 扫描报告：一个根目录不可读但另一个可读时仍返回可用 `apps`，同时记录降级。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub apps: Vec<InstalledApp>,
    pub failed_roots: Vec<String>,
}

pub fn programs_roots() -> Vec<PathBuf> {
    use windows::Win32::UI::Shell::{
        SHGetKnownFolderPath, FOLDERID_CommonPrograms, FOLDERID_Programs, KF_FLAG_DEFAULT,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    let mut out = Vec::new();
    for id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        unsafe {
            if let Ok(pw) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
                let s = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                if !s.is_empty() {
                    let p = PathBuf::from(s);
                    if !out.iter().any(|x: &PathBuf| normalize_ci(x) == normalize_ci(&p)) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

fn normalize_ci(p: &Path) -> String {
    crate::dock::normalize_path(&p.to_string_lossy())
}

fn is_executable_target(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "exe" | "com" | "bat" | "cmd"))
}

fn tokens(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 有限、可解释的排除规则：卸载器/帮助文档/商店协议占位，不按任意包含关系乱删。
pub fn is_excluded_shortcut(name: &str, target: &Path, args: &str) -> bool {
    let name_l = name.trim().to_lowercase();
    let stem_l = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let base_l = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let args_l = args.trim().to_lowercase();
    let nt = tokens(&name_l);
    let st = tokens(&stem_l);
    let at = tokens(&args_l);
    let any = |list: &[&str], words: &[&str]| list.iter().any(|t| words.contains(t));
    let uninstall_words = ["uninstall", "uninstaller", "uninst", "unins"];
    // 名称/目标文件名中明确的卸载器（含 NSIS 的 unins000、Inno 的 unins000）。
    let n_uninstall = any(&nt, &uninstall_words)
        || stem_l.starts_with("unins")
        || any(&st, &uninstall_words);
    let a_uninstall = args_l.contains("/uninstall") || args_l.contains("--uninstall") || any(&at, &["uninstall", "uninstaller"]);
    if n_uninstall || a_uninstall {
        return true;
    }
    // 中文卸载/帮助文档命名（仅这些明确语义，不泛化到普通应用）。
    for w in ["卸载", "帮助文档", "使用说明", "用户手册", "更新日志", "许可协议", "许可证"] {
        if name_l.contains(w) {
            return true;
        }
    }
    // 帮助查看器目标或显式帮助参数；"HelpDesk" 等正常应用词元不等，不会被删。
    let helper_target = matches!(base_l.as_str(), "hh.exe" | "winhlp32.exe" | "readme.exe");
    let doc_words = [
        "help", "readme", "manual", "userguide", "documentation", "docs", "doc", "license",
        "changelog", "releasenotes",
    ];
    if helper_target || any(&nt, &doc_words) || any(&st, &doc_words) {
        return true;
    }
    if matches!(args_l.as_str(), "--help" | "-h" | "/help" | "/?") || at.contains(&"help") && helper_target {
        return true;
    }
    // Win10/11 商店应用只剩 explorer.exe + shell:AppsFolder / 协议占位：首版不在范围。
    if base_l == "explorer.exe"
        && (args_l.contains("shell:") || args_l.contains("appsfolder") || args_l.starts_with("::{") || args_l.contains("ms-settings:"))
    {
        return true;
    }
    // 脚本宿主上的安装/配置引导（例如「Install Additional Tools for Node.js」的 .bat）：
    // 只在目标是 cmd/powershell/wscript 时按 install/setup 词元过滤，避免误删普通工具。
    let script_host = matches!(base_l.as_str(), "cmd.exe" | "powershell.exe" | "pwsh.exe" | "wscript.exe" | "cscript.exe");
    if script_host && (nt.contains(&"install") || nt.contains(&"setup") || args_l.contains("install_tools")) {
        return true;
    }
    false
}

fn collect_links(root: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > 12 {
        return Ok(());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    entries.sort_by_key(|p| normalize_ci(p));
    for p in entries {
        let meta = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(_) => continue,
        };
        // 循环/损坏链接不跟随；Windows junction 也带 reparse 标志，直接跳过防环。
        if meta.file_type().is_symlink() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
        }
        if meta.is_dir() {
            // 子目录读取失败属于局部降级：跳过该子树，但不抹掉其它可读结果。
            let _ = collect_links(root, &p, depth + 1, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            let _ = root;
            out.push(p);
        }
    }
    Ok(())
}

/// 可注入元数据的扫描核心：测试用临时根 + 假 payload，不依赖本机装了什么软件。
pub fn scan_roots_with<F>(roots: &[PathBuf], mut read_link: F) -> Result<ScanReport, String>
where
    F: FnMut(&Path) -> Option<LnkPayload>,
{
    if roots.is_empty() {
        return Err("未找到开始菜单 Programs 目录".into());
    }
    let mut failed_roots = Vec::new();
    let mut any_readable = false;
    let mut links = Vec::new();
    for root in roots {
        if !root.is_dir() {
            failed_roots.push(format!("{}: 目录不可读", root.display()));
            continue;
        }
        let mut found = Vec::new();
        match collect_links(root, root, 0, &mut found) {
            Ok(()) => {
                any_readable = true;
                links.extend(found);
            }
            Err(e) => failed_roots.push(e),
        }
    }
    if !any_readable {
        return Err(format!("开始菜单目录不可读：{}", failed_roots.join("；")));
    }
    let mut by_key: BTreeMap<String, InstalledApp> = BTreeMap::new();
    for link in links {
        let Some(payload) = read_link(&link) else { continue };
        let name = link
            .file_stem()
            .map(|s| s.to_string_lossy().trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let target = PathBuf::from(crate::dock::win_path(payload.target.trim()));
        if !is_executable_target(&target) || !target.is_file() || is_excluded_shortcut(&name, &target, &payload.args) {
            continue;
        }
        let key = normalize_ci(&target);
        let app = InstalledApp {
            key: key.clone(),
            name,
            shortcut_path: link,
            target_path: Some(target),
            args: payload.args.trim().to_string(),
            aumid: None,
        };
        by_key.entry(key).or_insert(app);
    }
    let mut apps: Vec<InstalledApp> = by_key.into_values().collect();
    sort_installed(&mut apps);
    Ok(ScanReport { apps, failed_roots })
}

fn sort_installed(apps: &mut [InstalledApp]) {
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.key.cmp(&b.key))
    });
}

/// 读取开始菜单 `shell:AppsFolder` 里的打包应用（AUMID 含 `!`），按 AUMID 去重。
///
/// 这条路径覆盖没有 Programs `.lnk` 的 Appx/MSIX 应用；Win32 项仍由 Programs 扫描负责，
/// 这里跳过无 `!` 的 AppID，避免同一 Win32 应用在列表里出现两份。
pub fn scan_apps_folder_packaged() -> Result<Vec<InstalledApp>, String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        IEnumShellItems, IShellItem, SHGetKnownFolderItem, BHID_EnumItems, FOLDERID_AppsFolder,
        KF_FLAG_DEFAULT, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
    };

    let _com = minicard_core::com_guard::ComSta::enter().ok_or("COM 初始化失败")?;
    unsafe fn display_text(item: &IShellItem, sigdn: SIGDN) -> Option<String> {
        let pw = item.GetDisplayName(sigdn).ok()?;
        let s = pw.to_string().unwrap_or_default();
        let _ = CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("无法打开开始菜单应用列表：{e}"))?;
        let items: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(|e| format!("无法枚举开始菜单应用：{e}"))?;
        let mut by_key: BTreeMap<String, InstalledApp> = BTreeMap::new();
        loop {
            let mut next: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if items.Next(&mut next, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = next[0].take() else { break };
            let Some(aumid) = display_text(&item, SIGDN_PARENTRELATIVEPARSING) else {
                continue;
            };
            if !aumid.contains('!') {
                continue;
            }
            let name = display_text(&item, SIGDN_NORMALDISPLAY)
                .or_else(|| aumid.split('!').next().map(str::to_string))
                .unwrap_or_else(|| aumid.clone());
            if is_excluded_shortcut(&name, Path::new(""), "") {
                continue;
            }
            let launch = format!("shell:AppsFolder\\{aumid}");
            let key = crate::dock::normalize_path(&launch);
            let app = InstalledApp {
                key: key.clone(),
                name,
                shortcut_path: PathBuf::new(),
                target_path: None,
                args: String::new(),
                aumid: Some(aumid),
            };
            by_key.entry(key).or_insert(app);
        }
        // 跳过系统壳自身/隐藏条目后仍可能有同名项；沿用统一排序。
        let mut apps: Vec<InstalledApp> = by_key.into_values().collect();
        sort_installed(&mut apps);
        Ok(apps)
    }
}

/// 正式扫描入口（阻塞，只允许后台线程调）。用户/公共 Programs 两个根；
/// 一个根出错但另一个可读时仍返回可用结果，降级写日志。
pub fn scan_installed_apps(roots: &[PathBuf]) -> Result<Vec<InstalledApp>, String> {
    let report = scan_installed_apps_report(roots)?;
    for e in &report.failed_roots {
        crate::mlog(&format!("installed_apps 降级：{e}"));
    }
    Ok(report.apps)
}

pub fn scan_installed_apps_report(roots: &[PathBuf]) -> Result<ScanReport, String> {
    let lnk = scan_lnk_roots_report(roots);
    let packaged = scan_apps_folder_packaged();
    if lnk.is_err() && packaged.is_err() {
        let mut errors = Vec::new();
        if let Err(e) = lnk {
            errors.push(e);
        }
        if let Err(e) = packaged {
            errors.push(format!("AppsFolder: {e}"));
        }
        return Err(format!("开始菜单应用扫描失败：{}", errors.join("；")));
    }
    let mut failed_roots = Vec::new();
    let mut apps = Vec::new();
    match lnk {
        Ok(report) => {
            apps.extend(report.apps);
            failed_roots.extend(report.failed_roots);
        }
        Err(e) => failed_roots.push(e),
    }
    match packaged {
        Ok(list) => apps.extend(list),
        Err(e) => failed_roots.push(format!("AppsFolder: {e}")),
    }
    // 统一按 key 去重（Programs 与 AppsFolder 即使出现同一启动目标也只留一项）并稳定排序。
    let mut by_key: BTreeMap<String, InstalledApp> = BTreeMap::new();
    for app in apps {
        by_key.entry(app.key.clone()).or_insert(app);
    }
    let mut apps: Vec<InstalledApp> = by_key.into_values().collect();
    sort_installed(&mut apps);
    Ok(ScanReport { apps, failed_roots })
}

fn scan_lnk_roots_report(roots: &[PathBuf]) -> Result<ScanReport, String> {
    scan_roots_with(roots, |p| {
        crate::dock::resolve_lnk(&p.to_string_lossy()).map(|x| LnkPayload {
            target: x.target,
            args: x.args,
        })
    })
}

fn dock_item_key_with<F>(path: &str, mut resolve_link: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    crate::dock::match_key_with(path, |p| resolve_link(p))
}

/// 「已添加」按当前 Dock 真值计算：Dock 里存 exe 或指向同一 exe 的 lnk 都算已添加，
/// 路径大小写/斜杠不影响。`resolve_link` 仅供受控测试注入 .lnk 解析结果。
pub fn is_app_in_dock_with<F>(app: &InstalledApp, dock: &Dock, mut resolve_link: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    dock.items.iter().any(|it| !it.is_recycle_bin() && dock_item_key_with(&it.path, &mut resolve_link) == app.key)
}

pub fn is_app_in_dock(app: &InstalledApp, dock: &Dock) -> bool {
    is_app_in_dock_with(app, dock, |p| crate::dock::lnk_target(p))
}

/// 结构化应用 → 现有 DockItem（不新增配置字段）；id 由启动目标稳定派生，
/// 后端 `Op::DockItemAdd` 按同 id/同路径幂等，双击/陈旧视图不会插第二条。
pub fn dock_item_for(app: &InstalledApp) -> DockItem {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in app.key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    DockItem {
        id: format!("app-{h:016x}"),
        name: app.name.clone(),
        path: app.launch_path(),
        args: app.args.clone(),
        icon: String::new(),
        divider_before: false,
    }
}

pub fn app_icon_request(app: &InstalledApp) -> DockItem {
    DockItem {
        path: app.launch_path(),
        ..DockItem::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree(PathBuf);
    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fn temp_tree(tag: &str) -> TempTree {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mc-installed-apps-{tag}-{}-{}-{n}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempTree(dir)
    }
    fn touch(path: &Path) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(path, b"fixture").unwrap();
    }
    fn payload(target: &Path, args: &str) -> LnkPayload {
        LnkPayload { target: target.to_string_lossy().into(), args: args.into() }
    }

    #[test]
    fn dedupes_same_target_across_user_and_common_roots() {
        let t = temp_tree("dedupe");
        let user = t.0.join("user");
        let common = t.0.join("common");
        let exe = t.0.join("apps").join("Alpha.exe");
        touch(&exe);
        let lnk1 = user.join("Alpha.lnk");
        let lnk2 = common.join("Vendor").join("Alpha App.lnk");
        touch(&lnk1);
        touch(&lnk2);
        let report = scan_roots_with(&[user.clone(), common.clone()], |p| {
            Some(payload(&exe, if p == lnk1 { "--a" } else { "--b" }))
        })
        .unwrap();
        assert!(report.failed_roots.is_empty());
        assert_eq!(report.apps.len(), 1);
        let app = &report.apps[0];
        assert_eq!(app.name, "Alpha");
        assert_eq!(app.key, normalize_ci(&exe));
        assert_eq!(app.shortcut_path, lnk1, "用户根先扫，重复项保留第一份");
        assert_eq!(app.target_path.as_deref(), Some(exe.as_path()));
        assert_eq!(app.args, "--a");
    }

    #[test]
    fn same_display_name_different_targets_are_not_merged() {
        let t = temp_tree("same-name");
        let root = t.0.join("programs");
        let a = t.0.join("A").join("Editor.exe");
        let b = t.0.join("B").join("Editor.EXE");
        touch(&a);
        touch(&b);
        touch(&root.join("Editor.lnk"));
        touch(&root.join("Editor (x64).lnk"));
        let report = scan_roots_with(&[root], |p| {
            let n = p.file_stem().unwrap().to_string_lossy();
            Some(payload(if n == "Editor" { &a } else { &b }, ""))
        })
        .unwrap();
        assert_eq!(report.apps.len(), 2);
        assert_ne!(report.apps[0].key, report.apps[1].key);
    }

    #[test]
    fn uninstallers_help_and_unresolved_links_filtered_normal_tools_kept() {
        let t = temp_tree("filter");
        let root = t.0.join("programs");
        let bin = t.0.join("bin");
        let names = [
            ("MyApp Uninstall", "unins000.exe"),
            ("帮助文档", "MyApp.exe"),
            ("Readme", "hh.exe"),
            ("Old Docs", "manual.pdf"),
            ("HelpDesk Pro", "HelpDesk.exe"),
            ("Uninstall Tool", "uninstall.exe"),
            ("Store App", "explorer.exe"),
            ("Install Additional Tools for Node.js", "cmd.exe"),
            ("Repair Studio", "repair.exe"),
            ("Broken", "missing.exe"),
            ("Normal Tool", "normal.exe"),
        ];
        let mut all = Vec::new();
        for (name, file) in names {
            let p = root.join(format!("{name}.lnk"));
            touch(&p);
            all.push((name, p, file));
        }
        let report = scan_roots_with(&[root], |p| {
            let (name, _, file) = all.iter().find(|(_, link, _)| link == p).unwrap();
            if *name == "Broken" {
                return None;
            }
            if *name == "Normal Tool" {
                let exe = bin.join(file);
                touch(&exe);
                return Some(payload(&exe, ""));
            }
            if *name == "Store App" {
                return Some(payload(&bin.join("explorer.exe"), "shell:AppsFolder\\Foo!Bar"));
            }
            if *name == "Install Additional Tools for Node.js" {
                touch(&bin.join("cmd.exe"));
                return Some(payload(&bin.join("cmd.exe"), "/d /c install_tools.bat"));
            }
            let exe = bin.join(file);
            if file.ends_with(".exe") {
                touch(&exe);
            } else {
                touch(&exe);
            }
            Some(payload(&exe, ""))
        })
        .unwrap();
        let got: Vec<&str> = report.apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(got, vec!["HelpDesk Pro", "Normal Tool", "Repair Studio"]);
        assert!(report.apps.iter().all(|a| a.target_path.as_ref().is_some_and(|p| p.is_file())));
    }

    #[test]
    fn results_are_stably_sorted_by_name_and_every_key_unique() {
        let t = temp_tree("sort");
        let root = t.0.join("programs");
        let exe_dir = t.0.join("exes");
        let names = ["zeta", "Alpha", "中文应用", "beta", "Alpha2"];
        let mut mapping = Vec::new();
        for n in names {
            let lnk = root.join(format!("{n}.lnk"));
            let exe = exe_dir.join(format!("{n}.exe"));
            touch(&lnk);
            touch(&exe);
            mapping.push((lnk, exe));
        }
        let read = |p: &Path| {
            mapping.iter().find(|(l, _)| l == p).map(|(_, e)| payload(e, ""))
        };
        let first: Vec<_> = scan_roots_with(std::slice::from_ref(&root), read).unwrap().apps;
        let again: Vec<_> = scan_roots_with(std::slice::from_ref(&root), read).unwrap().apps;
        assert_eq!(first, again);
        let names: Vec<_> = first.iter().map(|a| a.name.to_lowercase()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        let keys: std::collections::HashSet<_> = first.iter().map(|a| &a.key).collect();
        assert_eq!(keys.len(), first.len());
    }

    #[test]
    fn unreadable_root_degrades_with_report_and_all_bad_returns_error() {
        let t = temp_tree("roots");
        let good = t.0.join("programs");
        let exe = t.0.join("Tool.exe");
        touch(&exe);
        let lnk = good.join("Tool.lnk");
        touch(&lnk);
        let missing = t.0.join("does-not-exist");
        let file_root = t.0.join("not-a-dir");
        touch(&file_root);
        let report = scan_roots_with(&[missing.clone(), good.clone(), file_root.clone()], |_| Some(payload(&exe, ""))).unwrap();
        assert_eq!(report.apps.len(), 1);
        assert_eq!(report.apps[0].name, "Tool");
        assert_eq!(report.failed_roots.len(), 2);
        assert!(report.failed_roots.iter().any(|e| e.contains("does-not-exist")));
        assert!(scan_roots_with(&[missing.clone(), file_root.clone()], |_| None).is_err());
        assert!(scan_roots_with(&[], |_| None).is_err());
    }

    #[test]
    fn unreadable_subdirectory_is_skipped_without_losing_readable_entries() {
        let t = temp_tree("subdir");
        let root = t.0.join("programs");
        let exe = t.0.join("Good.exe");
        touch(&exe);
        let lnk = root.join("Good.lnk");
        touch(&lnk);
        std::fs::create_dir_all(root.join("EmptySub")).unwrap();
        let report = scan_roots_with(&[root], |_| Some(payload(&exe, ""))).unwrap();
        assert_eq!(report.apps.len(), 1);
    }

    #[test]
    fn corrupt_real_lnk_in_temp_root_is_skipped_without_panic() {
        let t = temp_tree("corrupt-lnk");
        let root = t.0.join("programs");
        touch(&root.join("Broken.lnk"));
        let report = scan_lnk_roots_report(&[root]).unwrap();
        assert!(report.apps.is_empty());
        assert!(report.failed_roots.is_empty());
    }

    #[test]
    fn already_added_recognizes_exe_and_lnk_case_and_slashes() {
        let exe = PathBuf::from(r"C:\Program Files\Vendor\Tool.exe");
        let app = InstalledApp {
            key: normalize_ci(&exe),
            name: "Tool".into(),
            shortcut_path: PathBuf::from(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Tool.lnk"),
            target_path: Some(exe.clone()),
            args: "--x".into(),
            aumid: None,
        };
        let mut dock = Dock::default();
        dock.items = vec![
            DockItem { path: r"c:/program files/vendor/tool.exe".into(), ..Default::default() },
            DockItem { id: crate::config::RECYCLE_BIN_ID.into(), path: crate::config::RECYCLE_BIN_PATH.into(), ..Default::default() },
        ];
        assert!(is_app_in_dock_with(&app, &dock, |_| None));
        // Dock 里是 .lnk：解析后指向同一 exe（大小写/斜杠不同）也算已添加。
        dock.items[0].path = r"C:\Users\Me\Desktop\TOOL.LNK".into();
        assert!(is_app_in_dock_with(&app, &dock, |p| {
            assert!(p.to_ascii_lowercase().ends_with(".lnk"));
            Some(r"c:/program files/vendor/TOOL.EXE".into())
        }));
        // 不同目标/不同文件名不误认。
        assert!(!is_app_in_dock_with(&app, &dock, |_| Some(r"C:\Other\Tool.exe".into())));
        let other = InstalledApp { key: normalize_ci(Path::new(r"C:\Program Files\Vendor\Tool2.exe")), ..app.clone() };
        dock.items[0].path = r"C:\Program Files\Vendor\Tool.exe".into();
        assert!(!is_app_in_dock_with(&other, &dock, |_| None));
    }

    #[test]
    fn structured_item_keeps_name_launch_args_and_stable_id() {
        let exe = PathBuf::from(r"C:\Apps\Demo.exe");
        let app = InstalledApp {
            key: normalize_ci(&exe),
            name: "演示应用".into(),
            shortcut_path: PathBuf::from(r"C:\Programs\Demo.lnk"),
            target_path: Some(exe.clone()),
            args: "--profile work".into(),
            aumid: None,
        };
        let a = dock_item_for(&app);
        let b = dock_item_for(&app);
        assert_eq!(a, b);
        assert_eq!(a.name, "演示应用");
        assert_eq!(a.path, r"C:\Apps\Demo.exe");
        assert_eq!(a.args, "--profile work");
        assert!(a.id.starts_with("app-"));
        assert_eq!(app_icon_request(&app).path, a.path);
    }

    #[test]
    fn packaged_app_uses_aumid_launch_path_and_stable_identity() {
        let aumid = "OpenAI.Codex_2p2nqsd0c76g0!App".to_string();
        let launch = format!("shell:AppsFolder\\{aumid}");
        let app = InstalledApp {
            key: crate::dock::normalize_path(&launch),
            name: "ChatGPT".into(),
            shortcut_path: PathBuf::new(),
            target_path: None,
            args: String::new(),
            aumid: Some(aumid.clone()),
        };
        assert!(app.is_packaged());
        assert_eq!(app.launch_path(), launch);
        let item = dock_item_for(&app);
        assert_eq!(item.path, launch);
        assert_eq!(item.args, "");
        assert_eq!(item.name, "ChatGPT");
        assert_eq!(app_icon_request(&app).path, launch);
        // 已在 Dock 里存了同一个 shell:AppsFolder 路径（大小写/斜杠不同）也算已添加。
        let mut dock = Dock::default();
        dock.items = vec![DockItem {
            path: format!("shell:appsfolder/{}", aumid.to_lowercase()),
            ..Default::default()
        }];
        assert!(is_app_in_dock_with(&app, &dock, |_| None));
    }

    #[test]
    fn packaged_scan_includes_aumid_entries_when_shell_has_them() {
        // 本机开始菜单存在任意打包应用（Appx/MSIX）时，扫描结果应带出其 AUMID 条目；
        // 不硬编码具体应用名，只验证 AppsFolder 枚举已接通且 key/路径一致。
        let Ok(list) = scan_apps_folder_packaged() else {
            return; // 无 shell 会话的环境跳过
        };
        for app in &list {
            assert!(app.is_packaged());
            assert!(app.aumid.as_deref().is_some_and(|id| id.contains('!')));
            assert!(app.launch_path().starts_with("shell:AppsFolder\\"));
            assert!(app.key.starts_with("shell:appsfolder\\"));
        }
    }

    /// 真实开始菜单只作本机只读冒烟（不算单测前提）；`--ignored --nocapture` 时打印
    /// 根目录、耗时、数量与抽样名称供人工核对来源边界。
    #[test]
    #[ignore]
    fn real_machine_start_menu_smoke() {
        let roots = programs_roots();
        let t0 = std::time::Instant::now();
        let report = scan_installed_apps_report(&roots).expect("本机 Programs 应可读");
        eprintln!("roots={roots:?}");
        eprintln!(
            "count={} failed_roots={} elapsed_ms={}",
            report.apps.len(),
            report.failed_roots.len(),
            t0.elapsed().as_millis()
        );
        for a in report.apps.iter().take(40) {
            eprintln!("  {} <= {} {:?}", a.name, a.launch_path(), a.args);
        }
        assert!(!report.apps.is_empty(), "真实机冒烟应至少列出一个桌面应用");
        assert!(report.apps.iter().all(|a| {
            if a.is_packaged() {
                a.key == crate::dock::normalize_path(&a.launch_path())
            } else {
                a.key == normalize_ci(a.target_path.as_ref().unwrap())
            }
        }));
    }
}
