use std::sync::Mutex;

use minicard_core::config::Config;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;

#[derive(Clone, Default)]
pub(super) struct UpdateUi {
    pub(super) checking: bool,
    pub(super) checked: bool,
    pub(super) has_new: bool,
    pub(super) can_update: bool,
    pub(super) latest: String,
    pub(super) error: String,
    pub(super) progress: f32,
    pub(super) phase: String,
}

pub(super) static UPDATE: Mutex<Option<UpdateUi>> = Mutex::new(None);

fn post_update() {
    let h = HWND_MAIN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut core::ffi::c_void)),
                WM_APP_UPDATE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub(super) fn begin_update_check() {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        x.checking = true;
        x.error.clear();
        x.phase = "正在检查更新…".into();
        x.progress = 0.0;
    }
    post_update();
    std::thread::spawn(move || {
        let res = crate::check_update();
        {
            let mut u = UPDATE.lock().unwrap();
            let x = u.get_or_insert_with(UpdateUi::default);
            x.checking = false;
            x.checked = true;
            match res {
                Ok(v) => {
                    x.has_new = v.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false);
                    x.can_update = v
                        .get("can_update")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    x.latest = v
                        .get("latest")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    x.error.clear();
                    x.phase = if x.has_new {
                        "发现新版本".into()
                    } else {
                        "已是最新版本".into()
                    };
                }
                Err(e) => {
                    x.error = e;
                    x.phase = "检查更新失败".into();
                }
            }
        }
        post_update();
    });
}

/// 把「有新版」的查询结果写进设置页共享态并唤醒主窗（自动检查线程/手动检查共用）。
fn apply_update_available(x: &mut UpdateUi, v: &serde_json::Value) {
    x.checking = false;
    x.checked = true;
    x.has_new = v.get("has_new").and_then(|x| x.as_bool()).unwrap_or(false);
    x.can_update = v
        .get("can_update")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    x.latest = v
        .get("latest")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
}

/// 启动后 8s 自动检查发现新版时由主线程调用（替代旧 `listen("update_available")`）。
pub(crate) fn report_update_available(v: &serde_json::Value) {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        apply_update_available(x, v);
        x.error.clear();
        x.phase = "发现新版本".into();
    }
    post_update();
}

pub(super) fn begin_update_install() {
    {
        let mut u = UPDATE.lock().unwrap();
        let x = u.get_or_insert_with(UpdateUi::default);
        x.checking = true;
        x.error.clear();
        x.phase = "正在下载并安装更新…".into();
        x.progress = 0.0;
    }
    post_update();
    std::thread::spawn(move || {
        // 进度回调替代旧 Tauri 的 update_progress 事件：在阻塞 IO 线程里同步写共享态并
        // PostMessage(WM_APP_UPDATE) 给主窗（UI 线程只读快照重绘，不被网络/解压占用）。
        let progress = |_phase: &str, text: &str, got: u64, total: u64| {
            let pct = if total > 0 {
                (got as f64) * 100.0 / (total as f64)
            } else {
                0.0
            };
            {
                let mut u = UPDATE.lock().unwrap();
                let x = u.get_or_insert_with(UpdateUi::default);
                x.checking = true;
                x.phase = text.to_owned();
                x.progress = ((pct * 10.0).round() / 10.0) as f32;
            }
            post_update();
        };
        let res = crate::update::install(&progress);
        match res {
            Ok(()) => {
                // 更新已装好、新版已拉起（--after-update 在新版里等旧进程释放单实例锁）：
                // 先清待更新标记，再走统一退出入口（落盘 → 移除托盘/热键 → 销毁 → PostQuit）。
                let mut cfg = Config::load();
                if cfg.settings.pending_update.is_some() {
                    cfg.settings.pending_update = None;
                    let _ = cfg.save();
                }
                // F0 台架钩子（仅 debug）：成功结果文件；release 完全忽略该环境变量。
                #[cfg(debug_assertions)]
                update_result_write("OK");
                crate::shell::request_exit();
            }
            Err(e) => {
                #[cfg(debug_assertions)]
                update_result_write(&e);
                let mut u = UPDATE.lock().unwrap();
                let x = u.get_or_insert_with(UpdateUi::default);
                x.checking = false;
                x.error = e;
                x.phase = "更新失败".into();
                post_update();
            }
        }
    });
}

/// F0 更新台架结果文件（仅 debug）：`MC_UPDATE_RESULT_FILE=<path>` 时把触发/最终结果写该文件：
/// 自动触发写 `STARTED`，安装 Err 写错误原文，Ok 写 `OK`（与退出竞速，可能来不及）。
/// release 构建里本函数与全部调用点被 `#[cfg(debug_assertions)]` 整段剔除，环境变量被完全忽略。
#[cfg(debug_assertions)]
fn update_result_write(text: &str) {
    if let Ok(p) = std::env::var("MC_UPDATE_RESULT_FILE") {
        let _ = std::fs::write(&p, format!("{text}\n"));
    }
}

/// F0 更新台架钩子（仅 debug）：`MC_UPDATE_AUTO_INSTALL=1` 时主窗建好后只自动触发一次
/// `begin_update_install()`（等价设置页更新按钮），之后不再重复。普通用户路径不可见。
#[cfg(debug_assertions)]
pub(super) fn maybe_auto_update_install() {
    static FIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var("MC_UPDATE_AUTO_INSTALL").as_deref() != Ok("1") {
        return;
    }
    if FIRED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    update_result_write("STARTED");
    log("F0 钩子：MC_UPDATE_AUTO_INSTALL=1 → 自动触发一次 begin_update_install()");
    begin_update_install();
}
