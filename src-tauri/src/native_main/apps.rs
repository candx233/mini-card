use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use minicard_core::config::Config;
use minicard_draw::image::Image;
use minicard_mainui::app_dialog::{self, AppDialogPhase, AppDialogRow, AppDialogView};
use minicard_mainui::Layout;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;

/// 「添加应用到 Dock」外壳异步状态：扫描/图标 worker 只投事件，不碰窗口状态；
/// 代次不符/弹层已关的事件直接丢弃。绘制走只读的 `AppDialogView`。
pub(super) struct AppDialogState {
    pub(super) open: bool,
    pub(super) generation: u64,
    pub(super) phase: AppDialogPhase,
    pub(super) items: Vec<crate::installed_apps::InstalledApp>,
    pub(super) icons: HashMap<String, Option<Arc<Image>>>,
    pub(super) pending_key: Option<String>,
    pub(super) row_errors: HashMap<String, String>,
    pub(super) error: String,
    pub(super) scroll: f32,
}

impl Default for AppDialogState {
    fn default() -> Self {
        Self {
            open: false,
            generation: 0,
            phase: AppDialogPhase::Loading,
            items: Vec::new(),
            icons: HashMap::new(),
            pending_key: None,
            row_errors: HashMap::new(),
            error: String::new(),
            scroll: 0.0,
        }
    }
}

enum AppBackendEvent {
    Scanned {
        generation: u64,
        result: Result<Vec<crate::installed_apps::InstalledApp>, String>,
    },
    Icon {
        generation: u64,
        key: String,
        icon: Option<Arc<Image>>,
    },
}

static APP_EVENTS: Mutex<Vec<AppBackendEvent>> = Mutex::new(Vec::new());
static APP_ACTIVE_GEN: AtomicU64 = AtomicU64::new(0);

fn push_app_event(ev: AppBackendEvent) {
    if let Ok(mut q) = APP_EVENTS.lock() {
        q.push(ev);
    }
    let main = HWND_MAIN.load(Ordering::Relaxed);
    if main != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(main as *mut core::ffi::c_void)),
                WM_APP_APPS_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn spawn_installed_scan(generation: u64) {
    APP_ACTIVE_GEN.store(generation, Ordering::SeqCst);
    std::thread::spawn(move || {
        let result = match crate::installed_apps::programs_roots() {
            roots if roots.is_empty() => Err("未找到开始菜单 Programs 目录".to_string()),
            roots => crate::installed_apps::scan_installed_apps(&roots),
        };
        if APP_ACTIVE_GEN.load(Ordering::SeqCst) == generation {
            push_app_event(AppBackendEvent::Scanned { generation, result });
        }
    });
}

fn spawn_app_icon_load(generation: u64, apps: Vec<crate::installed_apps::InstalledApp>) {
    std::thread::spawn(move || {
        for app in apps {
            if APP_ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                break;
            }
            let item = crate::installed_apps::app_icon_request(&app);
            let icon = crate::dock::ensure_icon(&item)
                .and_then(|p| minicard_mainui::imgcache::load_file(&p))
                .map(|img| Arc::new(minicard_draw::image::downscale(&img, 64)));
            if APP_ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                break;
            }
            push_app_event(AppBackendEvent::Icon {
                generation,
                key: app.key.clone(),
                icon,
            });
        }
    });
}

impl NativeMain {
    pub(super) fn sync_app_dialog_view(&mut self) {
        if !self.app_dialog.open {
            self.state.app_dialog.open = false;
            return;
        }
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let count = self.app_dialog.items.len();
        self.app_dialog.scroll = app_dialog::clamp_scroll(self.app_dialog.scroll, count, &l);
        // 「已添加」永远按当前 Dock 真值重算（外壳内存配置随保存/刷新更新），不是按钮记忆。
        let added_keys: std::collections::HashSet<String> = self
            .app_dialog
            .items
            .iter()
            .filter(|a| crate::installed_apps::is_app_in_dock(a, &self.config.dock))
            .map(|a| a.key.clone())
            .collect();
        let rows = self
            .app_dialog
            .items
            .iter()
            .map(|a| AppDialogRow {
                key: a.key.clone(),
                name: a.name.clone(),
                icon: self.app_dialog.icons.get(&a.key).and_then(|o| o.clone()),
            })
            .collect();
        self.state.app_dialog = AppDialogView {
            open: true,
            phase: self.app_dialog.phase,
            items: rows,
            added_keys,
            pending_key: self.app_dialog.pending_key.clone(),
            row_errors: self.app_dialog.row_errors.clone(),
            error: self.app_dialog.error.clone(),
            scroll: self.app_dialog.scroll,
        };
    }

    fn begin_app_scan(&mut self, generation: u64) {
        self.app_dialog.open = true;
        self.app_dialog.generation = generation;
        self.app_dialog.phase = AppDialogPhase::Loading;
        self.app_dialog.items.clear();
        self.app_dialog.icons.clear();
        self.app_dialog.pending_key = None;
        self.app_dialog.row_errors.clear();
        self.app_dialog.error.clear();
        self.app_dialog.scroll = 0.0;
        spawn_installed_scan(generation);
    }

    pub(super) fn open_app_dialog(&mut self) {
        if self.app_dialog.open {
            return;
        }
        self.hover = None;
        self.pressed = None;
        self.state.hover = None;
        self.state.pressed = None;
        let generation = self.app_dialog.generation.wrapping_add(1).max(1);
        self.begin_app_scan(generation);
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    pub(super) fn retry_app_dialog(&mut self) {
        if !self.app_dialog.open || self.app_dialog.phase != AppDialogPhase::Error {
            return;
        }
        let generation = self.app_dialog.generation.wrapping_add(1).max(1);
        self.begin_app_scan(generation);
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    pub(super) fn close_app_dialog(&mut self) {
        if !self.app_dialog.open {
            return;
        }
        self.app_dialog.open = false;
        APP_ACTIVE_GEN.store(0, Ordering::SeqCst);
        self.hover = None;
        self.pressed = None;
        self.state.hover = None;
        self.state.pressed = None;
        // 只关弹层：底页 dock_scroll / settings_scroll 原样保留，不退出主界面。
        self.sync_app_dialog_view();
        let _ = self.paint();
    }

    pub(super) fn handle_app_events(&mut self) {
        let events: Vec<AppBackendEvent> = match APP_EVENTS.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };
        let mut changed = false;
        for ev in events {
            match ev {
                AppBackendEvent::Scanned { generation, result } => {
                    if !self.app_dialog.open || generation != self.app_dialog.generation {
                        continue;
                    }
                    self.app_dialog.pending_key = None;
                    match result {
                        Ok(apps) => {
                            self.app_dialog.phase = if apps.is_empty() {
                                AppDialogPhase::Empty
                            } else {
                                AppDialogPhase::Ready
                            };
                            self.app_dialog.icons.clear();
                            self.app_dialog.row_errors.clear();
                            self.app_dialog.scroll = 0.0;
                            let load = apps.clone();
                            self.app_dialog.items = apps;
                            if !load.is_empty() {
                                spawn_app_icon_load(generation, load);
                            }
                        }
                        Err(e) => {
                            log(&format!("installed-apps scan ERR {e}"));
                            self.app_dialog.phase = AppDialogPhase::Error;
                            self.app_dialog.error = e;
                            self.app_dialog.items.clear();
                            self.app_dialog.icons.clear();
                        }
                    }
                }
                AppBackendEvent::Icon {
                    generation,
                    key,
                    icon,
                } => {
                    if !self.app_dialog.open
                        || generation != self.app_dialog.generation
                        || !self.app_dialog.items.iter().any(|a| a.key == key)
                    {
                        continue;
                    }
                    self.app_dialog.icons.insert(key, icon);
                }
            }
            changed = true;
        }
        if changed && self.app_dialog.open {
            self.sync_app_dialog_view();
            let _ = self.paint();
        }
    }

    /// 结构化添加唯一提交：重新读盘 → 按解析后的启动目标真值再去重 → 构造现有
    /// DockItem 插在回收站之前 → 走既有 Config::save 意图/通知语义并更新内存预览。
    fn commit_installed_app(
        &mut self,
        app: &crate::installed_apps::InstalledApp,
    ) -> Result<(), String> {
        let fresh = Config::load();
        if crate::installed_apps::is_app_in_dock(app, &fresh.dock) {
            self.config = fresh;
            self.rebuild_preview();
            return Ok(());
        }
        let item = crate::installed_apps::dock_item_for(app);
        let mut candidate = fresh;
        match candidate
            .dock
            .items
            .iter()
            .position(|it| it.is_recycle_bin())
        {
            Some(i) => candidate.dock.items.insert(i, item),
            None => candidate.dock.items.push(item),
        }
        candidate.save()?;
        self.config = candidate;
        self.rebuild_preview();
        Ok(())
    }

    pub(super) fn add_installed_app_at(&mut self, idx: usize) {
        if !self.app_dialog.open || self.app_dialog.phase != AppDialogPhase::Ready {
            return;
        }
        let Some(app) = self.app_dialog.items.get(idx).cloned() else {
            return;
        };
        if self.app_dialog.pending_key.is_some() {
            log("添加应用：已有条目在添加中，吸收重复触发");
            return;
        }
        if crate::installed_apps::is_app_in_dock(&app, &self.config.dock) {
            let _ = self.paint();
            return;
        }
        self.app_dialog.pending_key = Some(app.key.clone());
        self.app_dialog.row_errors.remove(&app.key);
        match self.commit_installed_app(&app) {
            Ok(()) => {
                self.app_dialog.pending_key = None;
                self.app_dialog.row_errors.remove(&app.key);
                log(&format!("添加应用：{} → {}", app.name, app.launch_path()));
            }
            Err(e) => {
                log(&format!("添加应用失败 {}：{e}", app.name));
                self.app_dialog.pending_key = None;
                self.app_dialog
                    .row_errors
                    .insert(app.key.clone(), format!("添加失败：{e}"));
            }
        }
        self.sync_app_dialog_view();
        let _ = self.paint();
    }
}
