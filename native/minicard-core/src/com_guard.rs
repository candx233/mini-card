//! 每线程 COM 单线程套间（STA）守卫：所有触及 Shell/COM 的入口共用这一份所有权规则。
//!
//! COM 要求使用它的线程自行初始化套间，并且每个成功的 `CoInitializeEx`（含 `S_FALSE`）都要在
//! **同一线程** 配对一次 `CoUninitialize`。Shell 调用链可能加载 `urlmon`/`iertutil` 等进程级
//! 组件；若调用线程没有自己的套间引用，其它线程结束时的一次 `CoUninitialize` 就可能把这些
//! DLL 卸掉，而该线程仍在其中执行（BUG-002 的 `ntdll` 访问冲突）。
//!
//! 因此每个可能进入 Shell 的入口都要在调用期间持有 [`ComSta`]，并让它先于所有 COM 对象析构。
//! 线程已是别的套间（`RPC_E_CHANGED_MODE`）时返回空操作守卫，不改变调用方已有的初始化。

use std::marker::PhantomData;

/// 当前线程本次成功进入 STA 的凭据；`Drop` 只对本次成功初始化的引用计数做 `CoUninitialize`。
pub(crate) struct ComSta {
    uninit: bool,
    /// 套间归属是线程本地的：守卫不得跨线程发送/释放。
    _thread_owned: PhantomData<*const ()>,
}

impl ComSta {
    /// 进入 STA。`None` 仅表示 `CoInitializeEx` 以非 `RPC_E_CHANGED_MODE` 的方式失败。
    pub(crate) fn enter() -> Option<Self> {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Some(Self {
                uninit: true,
                _thread_owned: PhantomData,
            })
        } else if hr.0 == 0x8001_0106u32 as i32 {
            // 线程已在别的套间：不配对反初始化，但线程已有的套间引用仍然有效。
            Some(Self {
                uninit: false,
                _thread_owned: PhantomData,
            })
        } else {
            None
        }
    }
}

impl Drop for ComSta {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::dock_backend::test_support::{make_lnk, make_lnk_with_icon, temp_dir};
    use crate::icon_cache::extract_file_icon;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// 压力复现：未初始化 COM 的回收站查询线程，与反复 CoInitialize/CoUninitialize 的
    /// ShellLink 及多种图标提取线程并发。修复前该组合会稳定读到已卸载的 urlmon/iertutil
    /// 并在 ntdll 或卸载模块中触发 0xc0000005；修复后每个 Shell 入口都持有自己的套间引用。
    #[test]
    fn concurrent_recycle_queries_and_icon_extraction_do_not_access_unloaded_shell_components() {
        let sysroot = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let notepad = sysroot.join(r"System32\notepad.exe");
        let shell32 = sysroot.join(r"System32\shell32.dll");
        let doc = sysroot.join("win.ini");
        if !notepad.is_file() || !shell32.is_file() || !doc.is_file() || !sysroot.is_dir() {
            return;
        }
        let root = temp_dir("shell_com_stress");
        let args_dir = root.join("args-fixtures");
        let default_dir = root.join("default-fixtures");
        let custom_dir = root.join("custom-fixtures");
        for d in [&args_dir, &default_dir, &custom_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let notepad = notepad.to_string_lossy().into_owned();
        let shell32 = shell32.to_string_lossy().into_owned();

        // 每种形状只写一个真实 ShellLink 模板；大量唯一副本用于绕过进程内解析缓存。
        let args_seed = root.join("seed-args.lnk");
        make_lnk_with_icon(&args_seed, &notepad, "--bug002 fixture", None);
        let mut args_fixtures = Vec::new();
        for i in 0..160 {
            let p = args_dir.join(format!("fixture-{i:03}.lnk"));
            std::fs::copy(&args_seed, &p).unwrap();
            args_fixtures.push(p.to_string_lossy().into_owned());
        }
        let default_seed = root.join("seed-default.lnk");
        make_lnk(&default_seed, &notepad, "");
        let custom_seed = root.join("seed-custom.lnk");
        make_lnk_with_icon(&custom_seed, &notepad, "", Some((&shell32, 3)));
        let mut default_fixtures = Vec::new();
        let mut custom_fixtures = Vec::new();
        for i in 0..24 {
            let p = default_dir.join(format!("fixture-{i:03}.lnk"));
            std::fs::copy(&default_seed, &p).unwrap();
            default_fixtures.push(p.to_string_lossy().into_owned());
            let p = custom_dir.join(format!("fixture-{i:03}.lnk"));
            std::fs::copy(&custom_seed, &p).unwrap();
            custom_fixtures.push(p.to_string_lossy().into_owned());
        }
        let args_fixtures = Arc::new(args_fixtures);
        let default_fixtures = Arc::new(default_fixtures);
        let custom_fixtures = Arc::new(custom_fixtures);

        let stop = Arc::new(AtomicBool::new(false));
        // 任何断言失败/线程 panic 时也要让查询线程尽快退出，不能泄漏到同进程的其它测试。
        struct StopOnDrop(Arc<AtomicBool>);
        impl Drop for StopOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _stop_guard = StopOnDrop(stop.clone());
        let mut query_threads = Vec::new();
        for _ in 0..8 {
            let stop = stop.clone();
            query_threads.push(std::thread::spawn(move || {
                let mut completed = 0u64;
                while !stop.load(Ordering::Acquire) {
                    let _ = crate::recycle::query();
                    completed += 1;
                }
                completed
            }));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));

        let mut icon_threads = Vec::new();
        for w in 0..8usize {
            let root = root.clone();
            let sysroot = sysroot.clone();
            let doc = doc.clone();
            let defaults = default_fixtures.clone();
            let customs = custom_fixtures.clone();
            icon_threads.push(std::thread::spawn(move || {
                let out_dir = root.join(format!("icon-out-w{w}"));
                std::fs::create_dir_all(&out_dir).unwrap();
                let exe = sysroot.join(r"System32\notepad.exe");
                let folder = sysroot.to_string_lossy().into_owned();
                let doc = doc.to_string_lossy().into_owned();
                let exe_s = exe.to_string_lossy().into_owned();
                let mut completed = 0usize;
                for r in 0..12usize {
                    // 之所以轮换 0..=4 而不是只测一种提取：进程级 Shell DLL 的加载/卸载组合
                    // 才是原崩溃的触发面；余数 5 跳过（回收站图标写真实 %APPDATA%，不在单测里动）。
                    let out = match (w + r) % 6 {
                        0 => {
                            let out = out_dir.join(format!("folder-{r}.png"));
                            extract_file_icon(&folder, &out).expect("提取文件夹 Shell 图标失败");
                            out
                        }
                        1 => {
                            let out = out_dir.join(format!("doc-{r}.png"));
                            extract_file_icon(&doc, &out).expect("提取文档 Shell 图标失败");
                            out
                        }
                        2 => {
                            let out = out_dir.join(format!("exe-{r}.png"));
                            extract_file_icon(&exe_s, &out).expect("提取 exe 嵌入图标失败");
                            out
                        }
                        3 => {
                            let unique = root.join(format!("work-default-w{w}-r{r}.lnk"));
                            std::fs::copy(&defaults[(w + r) % defaults.len()], &unique).unwrap();
                            let out = out_dir.join(format!("default-{r}.png"));
                            extract_file_icon(&unique.to_string_lossy(), &out)
                                .expect("提取默认快捷方式图标失败");
                            let _ = std::fs::remove_file(&unique);
                            out
                        }
                        4 => {
                            let unique = root.join(format!("work-custom-w{w}-r{r}.lnk"));
                            std::fs::copy(&customs[(w + r) % customs.len()], &unique).unwrap();
                            let out = out_dir.join(format!("custom-{r}.png"));
                            extract_file_icon(&unique.to_string_lossy(), &out)
                                .expect("提取自定义快捷方式图标失败");
                            let _ = std::fs::remove_file(&unique);
                            out
                        }
                        _ => continue,
                    };
                    assert!(out.is_file(), "缺少图标输出：{}", out.display());
                    completed += 1;
                }
                completed
            }));
        }

        let mut resolves = 0usize;
        for round in 1..=2usize {
            let mut handles = Vec::new();
            for w in 0..2usize {
                let root = root.clone();
                let fixtures = args_fixtures.clone();
                handles.push(std::thread::spawn(move || {
                    let mut completed = 0usize;
                    for (i, p) in fixtures.iter().enumerate() {
                        if i % 2 != w {
                            continue;
                        }
                        let unique = root.join(format!("work-resolve-w{w}-r{round}-i{i}.lnk"));
                        std::fs::copy(p, &unique).unwrap();
                        let info = crate::dock_backend::resolve_lnk(&unique.to_string_lossy())
                            .expect("解析快捷方式 fixture 失败");
                        assert!(info.target.to_lowercase().contains("notepad.exe"));
                        completed += 1;
                        let _ = std::fs::remove_file(&unique);
                    }
                    completed
                }));
            }
            for h in handles {
                resolves += h.join().unwrap();
            }
        }
        let icons: usize = icon_threads.into_iter().map(|h| h.join().unwrap()).sum();
        stop.store(true, Ordering::Release);
        let queries: u64 = query_threads.into_iter().map(|h| h.join().unwrap()).sum();

        assert_eq!(resolves, 320, "两轮应各解析全部 160 个唯一快捷方式");
        assert_eq!(icons, 80, "8 个图标线程各自应完成 10 次真实提取");
        assert!(queries > 0, "回收站查询线程应实际执行");
        let _ = std::fs::remove_dir_all(&root);
    }
}
