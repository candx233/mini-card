use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use minicard_core::config::Config;
use minicard_mainui::edit::EditTarget;
use minicard_mainui::{app_dialog, appearance, desk, dock, settings, Layout, Page, NAV_ITEMS};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

use super::update_ui::{begin_update_check, begin_update_install};
use super::*;

/// 热键注册/录制失败的用户可见提示（开关/录制状态已由调用方回滚，config 未动）。
/// 只在用户主动操作（点开关/按录制组合）失败时弹一次；启动自愈同步失败只记日志不打扰。
fn hotkey_error_dialog(detail: &str) {
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let text = wide(&format!(
        "全局热键没有更改，仍保持原设置。\n\n{detail}\n\n请换一个组合，或关闭其它占用该热键的程序后重试。"
    ));
    let caption = wide("Mini Card · 全局热键");
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void,
            text.as_ptr(),
            caption.as_ptr(),
            0x0000_0000 | 0x0000_0030 | 0x0001_0000, // MB_OK | MB_ICONWARNING | MB_SETFOREGROUND
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    DeskX,
    DeskY,
    Gap,
    Thickness,
    Blur,
    DockSize,
    DockMag,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
    kind: DragKind,
    track_x: f32,
    track_w: f32,
}

impl NativeMain {
    pub(super) fn hit_at(&self, x: f32, y: f32) -> Option<u32> {
        self.hits.hit_at(x, y)
    }

    /// 鼠标是否停在右侧滚动条带（仅在页面确实可滚时算）。
    pub(super) fn is_scroll_strip(&self, x: f32, y: f32) -> bool {
        let (top, max) = match self.state.page {
            Page::Settings => (
                Layout::HEADER_BODY_TOP,
                settings_scroll_max(self.gfx.w, self.gfx.h),
            ),
            Page::Dock => {
                let spec = dock::scroll_spec(&Layout::new(self.gfx.w, self.gfx.h));
                (spec.viewport.y, spec.max())
            }
            _ => (0.0, 0.0),
        };
        max > 0.5 && x >= self.gfx.w - 18.0 && y >= top && y <= self.gfx.h
    }

    pub(super) fn clamp_settings_scroll(&mut self) {
        let max = settings_scroll_max(self.gfx.w, self.gfx.h);
        self.state.settings_scroll = self.state.settings_scroll.clamp(0.0, max);
        let dmax = dock_scroll_max(self.gfx.w, self.gfx.h);
        self.state.dock_scroll = self.state.dock_scroll.clamp(0.0, dmax);
    }

    /// 桌面卡片页的卡堆滚轮：累积到阈值才翻一张，翻完 460ms 内不再翻。
    ///
    /// 手感沿用已删除的旧 WebView 版（`index.html` 的 `wheelPush` / `deckStep`）：
    /// - **累积**：精密触控板一次手势是几十个 1~3 单位的小 delta，攒够 40 才走一步；
    /// - **不粘连**：120ms 没有新的滚轮就清零，两次手势不互相借力；
    /// - **反向清零**：来回搓不会正负抵消成「纹丝不动」；
    /// - **翻页锁**：一次手势只翻一张，让 460ms 的滑动播完；
    /// - **到头停住**（clamp，不循环），与已删除的旧 WebView 版 `goDeck` 的 clamp 一致。
    pub(super) fn deck_wheel(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        // 只认左侧卡堆舞台上的滚轮：右侧面板在本页没有可滚内容，
        // 在右栏滚动不该把预览卡换掉（顺手把累积量清掉，别让它带到下一次）。
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let (dx, dy, dw, dh) = desk::deck_stage(&l);
        let (mx, my) = self.mouse;
        if mx < dx || mx > dx + dw || my < dy || my > dy + dh {
            self.deck_acc = 0.0;
            return;
        }
        const LOCK: Duration = Duration::from_millis(460);
        const IDLE: Duration = Duration::from_millis(120);
        const TH: f32 = 40.0;
        let now = Instant::now();
        if self.deck_lock_until.is_some_and(|t| now < t) {
            self.deck_acc = 0.0;
            self.deck_wheel_at = Some(now);
            return;
        }
        if self
            .deck_wheel_at
            .is_none_or(|t| now.duration_since(t) > IDLE)
        {
            self.deck_acc = 0.0;
        }
        if self.deck_acc != 0.0 && (self.deck_acc > 0.0) != (delta > 0.0) {
            self.deck_acc = 0.0;
        }
        self.deck_wheel_at = Some(now);
        self.deck_acc += delta;
        if self.deck_acc.abs() < TH {
            return;
        }
        // 滚轮往前（delta > 0）= 上一张，往后 = 下一张。
        let dir = if self.deck_acc > 0.0 { -1i32 } else { 1i32 };
        self.deck_acc = 0.0;
        let n = self.preview.desk_cards().len();
        if n == 0 {
            return;
        }
        let cur = self.state.selected_card.min(n - 1);
        let next = (cur as i32 + dir).clamp(0, n as i32 - 1) as usize;
        if next == cur {
            return;
        }
        self.deck_lock_until = Some(now + LOCK);
        self.select_card(next);
    }

    fn set_z_order(&mut self, mode: u8) {
        self.state.z_desktop = mode == 0;
        self.state.z_top = mode == 2;
    }

    pub(super) fn record_hotkey(&mut self, vk: u32) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
        };
        let state = |vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| unsafe {
            (GetKeyState(vk.0 as i32) as u16 & 0x8000) != 0
        };
        let ctrl = state(VK_CONTROL);
        let alt = state(VK_MENU);
        let shift = state(VK_SHIFT);
        let key = match vk {
            0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(|c| c.to_string()),
            0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
            _ => None,
        };
        let Some(key) = key else { return };
        let mut combo = Vec::new();
        if ctrl {
            combo.push("Ctrl".to_string());
        }
        if alt {
            combo.push("Alt".to_string());
        }
        if shift {
            combo.push("Shift".to_string());
        }
        combo.push(key);
        let combo = combo.join("+");
        // 注册成功才算数：失败时保持录制前状态（旧键仍有效），并留在录制里等换个组合 / ESC。
        let ok = match crate::hotkey_set(combo.clone()) {
            Ok(()) => {
                log(&format!("hotkey: {combo}"));
                true
            }
            Err(e) => {
                log(&format!("hotkey ERR {e}（保持录制，ESC 取消）"));
                hotkey_error_dialog(&e);
                false
            }
        };
        if ok {
            self.state.hotkey = true;
            self.state.hotkey_recording = false;
            self.baseline.hotkey = true;
        }
        let _ = self.paint();
    }

    fn drag_for(&self, id: u32, x: f32) -> Option<Drag> {
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let dock_controls = dock::controls(&l);
        let (kind, tx, tw) = match id {
            desk::ID_X | desk::ID_Y | desk::ID_GAP => {
                let row = match id {
                    desk::ID_X => 0,
                    desk::ID_Y => 1,
                    _ => 2,
                };
                let track = desk::position_slider_track(&l, row)?;
                if x < track.x {
                    return None; // 数字输入框及其前置净距：交给原生 EDIT
                }
                let kind = match id {
                    desk::ID_X => DragKind::DeskX,
                    desk::ID_Y => DragKind::DeskY,
                    _ => DragKind::Gap,
                };
                (kind, track.x, track.w)
            }
            appearance::ID_THICKNESS => {
                let track = appearance::controls(&l).thickness;
                (DragKind::Thickness, track.x, track.w)
            }
            appearance::ID_BLUR => {
                let track = appearance::controls(&l).blur;
                (DragKind::Blur, track.x, track.w)
            }
            dock::ID_SIZE => {
                let s = dock_controls.size_slider;
                if x < s.hit.x || x > s.hit.right() {
                    return None;
                }
                (DragKind::DockSize, s.track.x, s.track.w)
            }
            dock::ID_MAG => {
                let s = dock_controls.mag_slider;
                if x < s.hit.x || x > s.hit.right() {
                    return None;
                }
                (DragKind::DockMag, s.track.x, s.track.w)
            }
            _ => return None,
        };
        Some(Drag {
            kind,
            track_x: tx,
            track_w: tw.max(1.0),
        })
    }

    pub(super) fn begin_drag(&mut self, id: u32, x: f32) -> bool {
        let Some(d) = self.drag_for(id, x) else {
            return false;
        };
        self.drag = Some(d);
        self.apply_drag(x);
        true
    }

    pub(super) fn apply_drag(&mut self, x: f32) {
        let Some(d) = self.drag else { return };
        let t = ((x - d.track_x) / d.track_w).clamp(0.0, 1.0);
        let old_glass = (self.state.glass_thickness, self.state.glass_blur);
        match d.kind {
            DragKind::DeskX => self.state.x = (t * 1920.0).round() as i32,
            DragKind::DeskY => self.state.y = (t * 1080.0).round() as i32,
            DragKind::Gap => self.state.gap = (t * 40.0).round() as i32,
            DragKind::Thickness => self.state.glass_thickness = (t * 100.0).round() as u32,
            DragKind::Blur => self.state.glass_blur = (t * 100.0).round() as u32,
            DragKind::DockSize => {
                let vals = [32u32, 40, 48, 56];
                self.state.dock_size = vals[((t * 3.0).round() as usize).min(3)];
            }
            DragKind::DockMag => self.state.dock_mag = (t * 100.0).round() as u32,
        }
        // 白纱/模糊：拖动过程中就流式写盘，绘制进程热载 + 补间实时跟手。
        if matches!(d.kind, DragKind::Thickness | DragKind::Blur)
            && (self.state.glass_thickness, self.state.glass_blur) != old_glass
        {
            self.stream_glass_live();
        }
        let _ = self.paint();
    }

    /// 把当前白纱厚度 / 模糊档位写回 `glass_profile`（节流 ~25Hz）。
    ///
    /// 只改 `settings.glass_profile = Some(...)`，不碰旧兼容字段与页面状态；绘制进程
    /// （`minicard-bin --live`）看到 mtime 变化会把调色板、霜白强度和合成器 σ 逐帧补间到
    /// 目标值 —— 松手不再重启进程，卡片不闪。
    fn stream_glass_live(&mut self) {
        const STREAM_MS: u128 = 40;
        let now = Instant::now();
        if self
            .last_glass_save
            .is_some_and(|t| now.duration_since(t).as_millis() < STREAM_MS)
        {
            return;
        }
        self.last_glass_save = Some(now);
        let mut cfg = Config::load();
        let want = glass_profile_for_ui(self.state.glass_thickness, self.state.glass_blur);
        if cfg.settings.effective_glass_profile() == want {
            return;
        }
        cfg.settings.glass_profile = Some(want);
        match cfg.save() {
            Ok(()) => {
                self.config = cfg;
                // 流式写盘也是已持久化的状态：baseline 的白纱/模糊必须跟上。否则拖离初值后
                // 在 STREAM_MS 内拖回并松手，save_state 会因 state==旧 baseline 提前返回，
                // 磁盘与 live 停在流式中途值，主窗却显示已回到初值。
                remember_streamed_glass(&mut self.baseline, want);
            }
            Err(e) => log(&format!("stream glass ERR {e}")),
        }
    }

    pub(super) fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            self.last_glass_save = None;
            self.save_state();
            let _ = self.paint();
        }
    }

    pub(super) fn handle_hit(&mut self, id: u32) {
        match id {
            x if (app_dialog::ID_APP_BTN_BASE..app_dialog::ID_APP_BTN_BASE + 100_000)
                .contains(&x) =>
            {
                self.add_installed_app_at((x - app_dialog::ID_APP_BTN_BASE) as usize);
                return;
            }
            app_dialog::ID_APP_BACKDROP | app_dialog::ID_APP_CLOSE => {
                self.close_app_dialog();
                return;
            }
            app_dialog::ID_APP_DIALOG => return,
            app_dialog::ID_APP_RETRY => {
                self.retry_app_dialog();
                return;
            }
            x if (desk::ID_NAV0..desk::ID_NAV0 + NAV_ITEMS.len() as u32).contains(&x) => {
                // 页序唯一来源是 mainui 的 NAV_ITEMS：删中间页后这里不会再错位。
                if let Some(page) = Page::from_nav_index((x - desk::ID_NAV0) as usize) {
                    self.go_page(page);
                    if page == Page::Settings {
                        self.clamp_settings_scroll();
                    }
                }
            }
            desk::ID_TB_MIN => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            desk::ID_TB_MAX => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = ShowWindow(
                    hwnd,
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            },
            desk::ID_TB_CLOSE => unsafe {
                let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            // 胶囊序 = PreviewData::desk_chips()（九种受管卡全量 + 可能的通知卡尾巴，
            // 共至多 10 颗）：亮、灰、模板都只改变选中，不打开任何模态、不写配置。
            x if (desk::ID_CHIP0..desk::ID_CHIP0 + 10).contains(&x) => {
                let idx = (x - desk::ID_CHIP0) as usize;
                let chips = self.preview.desk_chips();
                if let Some(pos) = chips.get(idx).and_then(|c| c.select_pos) {
                    self.select_card(pos);
                }
                return;
            }
            desk::ID_SHOW => {
                self.toggle_visibility();
                return;
            }
            desk::ID_PIN => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                self.state.pin = !self.state.pin;
            }
            desk::ID_CARD | desk::ID_LOCATE => {
                if let Some(card) = self.preview.selected_card().filter(|c| c.enabled()) {
                    let id = card.view.id.clone();
                    let ok = crate::card_locate(id);
                    log(&format!("locate {ok}"));
                }
                return;
            }
            desk::ID_X => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.x.to_string();
                self.open_edit(EditTarget::DeskX, &initial);
                return;
            }
            desk::ID_Y => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.y.to_string();
                self.open_edit(EditTarget::DeskY, &initial);
                return;
            }
            desk::ID_GAP => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                let initial = self.state.gap.to_string();
                self.open_edit(EditTarget::DeskGap, &initial);
                return;
            }
            x if (desk::ID_RATE0..desk::ID_RATE0 + desk::RATE_SECS.len() as u32).contains(&x) => {
                if !self.state.selected_controls_enabled() {
                    return;
                }
                self.state.rate_secs = desk::RATE_SECS[(x - desk::ID_RATE0) as usize];
            }
            dock::ID_DOCK_ADD => {
                // 固定页头入口：打开后台扫描的本机开始菜单桌面应用列表；绝不打开路径 EDIT。
                self.open_app_dialog();
                return;
            }
            x if (dock::ID_ICON0..dock::ID_ICON0 + dock::MAX_ICONS).contains(&x) => {
                self.launch_dock((x - dock::ID_ICON0) as usize);
                return;
            }
            dock::ID_ENABLE => self.state.dock_enabled = !self.state.dock_enabled,
            dock::ID_PIN => self.state.dock_pin = !self.state.dock_pin,
            dock::ID_HIDE_ICONS => {
                self.state.dock_hide_icons = !self.state.dock_hide_icons;
                let _ = crate::dock::set_desktop_icons(self.state.dock_hide_icons);
            }
            dock::ID_NOTIFY => self.state.dock_notify = !self.state.dock_notify,
            dock::ID_SYS_AUDIO => self.state.dock_sys_audio = !self.state.dock_sys_audio,
            dock::ID_SYS_NETWORK => self.state.dock_sys_network = !self.state.dock_sys_network,
            dock::ID_SYS_BATTERY => self.state.dock_sys_battery = !self.state.dock_sys_battery,
            appearance::ID_LIQUID_CLASSIC => self.state.liquid_glass = false,
            appearance::ID_LIQUID_AUTO => self.state.liquid_glass = true,
            appearance::ID_THEME_LIGHT => self.state.theme_dark = false,
            appearance::ID_THEME_DARK => self.state.theme_dark = true,
            appearance::ID_TEXT_LIGHT => self.state.text_light = true,
            appearance::ID_TEXT_DARK => self.state.text_light = false,
            x if (appearance::ID_SW0..=appearance::ID_SW0 + 8).contains(&x) => {
                self.state.accent = appearance::swatch(x - appearance::ID_SW0);
            }
            appearance::ID_RESET_ACCENT => self.state.accent = [241, 151, 194],
            appearance::ID_RESET_GLASS => {
                reset_glass_defaults(&mut self.state);
            }
            settings::ID_AUTOSTART => {
                self.state.autostart = !self.state.autostart;
                if let Err(e) = crate::autostart_set(self.state.autostart) {
                    log(&format!("autostart ERR {e}"));
                }
            }
            settings::ID_CLOSE_TRAY => self.state.close_to_tray = true,
            settings::ID_CLOSE_QUIT => self.state.close_to_tray = false,
            settings::ID_Z_DESKTOP => self.set_z_order(0),
            settings::ID_Z_NORMAL => self.set_z_order(1),
            settings::ID_Z_TOP => self.set_z_order(2),
            settings::ID_NOTIFY => self.state.notify = !self.state.notify,
            settings::ID_NOTIFY_BODY => self.state.notify_body = !self.state.notify_body,
            x if (settings::ID_PERAPP1..=settings::ID_PERAPP3).contains(&x) => {
                self.state.notify_per_app = x - settings::ID_PERAPP1 + 1;
            }
            settings::ID_HOTKEY => {
                let want = !self.state.hotkey;
                // 注册/注销失败（占用等）就回弹：状态不改，config 也没落盘。
                match crate::hotkey_enable(want) {
                    Ok(()) => self.state.hotkey = want,
                    Err(e) => {
                        log(&format!("hotkey switch ERR {e}"));
                        hotkey_error_dialog(&e);
                    }
                }
            }
            settings::ID_CITY_INPUT => {
                let initial = self.state.city_input.clone();
                self.open_edit(EditTarget::City, &initial);
                return;
            }
            settings::ID_CITY_SEARCH => {
                self.city_search();
                return;
            }
            settings::ID_CITY_AUTO => {
                self.city_auto();
                return;
            }
            settings::ID_HOTKEY_RESET => {
                // 不预置开关位置：录制成功才置开，失败/ESC 保持原状态。
                self.state.hotkey_recording = true;
                unsafe {
                    let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
                    let _ = SetFocus(Some(hwnd));
                }
                log("hotkey: 等待组合键");
            }
            settings::ID_UPDATE_AUTO => self.state.update_auto = !self.state.update_auto,
            settings::ID_UPDATE_CHECK => {
                begin_update_check();
                return;
            }
            settings::ID_UPDATE_INSTALL => {
                begin_update_install();
                return;
            }
            _ => return,
        }
        self.save_state();
        let _ = self.paint();
    }
}

/// 外观页整数档位 → 待落盘的新刻度档位（超界经 `GlassProfile::new` 夹到 0–100）。
fn glass_profile_for_ui(thickness: u32, blur: u32) -> minicard_core::glass::GlassProfile {
    minicard_core::glass::GlassProfile::new(
        thickness.min(u8::MAX as u32) as u8,
        blur.min(u8::MAX as u32) as u8,
    )
}

/// 「恢复默认」归位玻璃面板：液态玻璃关闭（经典）且白纱/模糊两档回 30/30；
/// 写盘与重绘由普通改动路径接手。
fn reset_glass_defaults(state: &mut minicard_mainui::MainState) {
    state.liquid_glass = false;
    state.glass_thickness = minicard_core::glass::GLASS_DEFAULT_THICKNESS as u32;
    state.glass_blur = minicard_core::glass::GLASS_DEFAULT_BLUR as u32;
}

/// 流式写盘成功后，把 baseline 中已落盘的玻璃两档推进到刚保存的值（其余字段不变）。
fn remember_streamed_glass(
    baseline: &mut minicard_mainui::MainState,
    saved: minicard_core::glass::GlassProfile,
) {
    baseline.glass_thickness = saved.thickness as u32;
    baseline.glass_blur = saved.blur as u32;
}

#[cfg(test)]
mod glass_input_tests {
    use super::*;

    #[test]
    fn reset_glass_targets_calibrated_30_30_and_is_a_normal_persisted_diff() {
        let mut cfg = Config::default();
        cfg.settings.glass_alpha = 123;
        cfg.settings.glass_blur = 77;
        cfg.settings.glass_profile = Some(minicard_core::glass::GlassProfile::new(80, 20));
        cfg.liquid_glass.mode = minicard_core::liquid_glass::LiquidGlassMode::Auto;
        let base = minicard_mainui::MainState::from_config(&cfg);
        let mut state = base.clone();
        reset_glass_defaults(&mut state);
        assert_eq!((state.glass_thickness, state.glass_blur), (30, 30));
        assert!(!state.liquid_glass, "恢复默认同时关回经典 WUC");
        assert!(state.persisted_diff(&base));
        state.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(
            cfg.settings.effective_glass_profile(),
            minicard_core::glass::GlassProfile::default()
        );
        assert_eq!((cfg.settings.glass_alpha, cfg.settings.glass_blur), (123, 77));
        assert_eq!(
            cfg.liquid_glass.mode,
            minicard_core::liquid_glass::LiquidGlassMode::Classic
        );
    }

    #[test]
    fn stream_profile_only_changes_when_effective_value_differs() {
        let mut legacy = Config::default();
        legacy.settings.glass_profile = None;
        legacy.settings.glass_alpha = 123;
        legacy.settings.glass_blur = 77;
        let same = glass_profile_for_ui(30, 30);
        assert_eq!(legacy.settings.effective_glass_profile(), same);
        assert_eq!(glass_profile_for_ui(300, 120), minicard_core::glass::GlassProfile::new(100, 100));
        let changed = glass_profile_for_ui(30, 64);
        assert_ne!(legacy.settings.effective_glass_profile(), changed);
        legacy.settings.glass_profile = Some(changed);
        assert_eq!(legacy.settings.effective_glass_profile(), changed);
        assert_eq!((legacy.settings.glass_alpha, legacy.settings.glass_blur), (123, 77));
    }

    /// 回归：30 按下→流式写 35→40ms 内拖回 30 松手。baseline 应跟着流式写前进到 35，
    /// 回到 30 时才会被 save_state 当成真实差异并写回 30，而不是被误判“没改”。
    #[test]
    fn streamed_glass_updates_baseline_so_returning_inside_throttle_window_persists() {
        let mut cfg = Config::default();
        let base = minicard_mainui::MainState::from_config(&cfg);
        let mut state = base.clone();
        state.glass_thickness = 35;
        let streamed = glass_profile_for_ui(35, state.glass_blur);
        cfg.settings.glass_profile = Some(streamed);
        let mut baseline = base;
        remember_streamed_glass(&mut baseline, streamed);
        assert_eq!((baseline.glass_thickness, baseline.glass_blur), (35, 30));
        assert!(!state.persisted_diff(&baseline), "停在35：流式写已是终态，松手无需重复写");
        assert_eq!(
            cfg.settings.effective_glass_profile(),
            minicard_core::glass::GlassProfile::new(35, 30)
        );

        // 回到初值30并松手：旧实现这里会 persisted_diff==false，磁盘停在35。
        state.glass_thickness = 30;
        assert!(state.persisted_diff(&baseline), "回到30相对已落盘的35是真实差异");
        state.apply_diff_to_config(&baseline, &mut cfg);
        assert_eq!(
            cfg.settings.effective_glass_profile(),
            minicard_core::glass::GlassProfile::new(30, 30)
        );
        baseline = state.clone();
        assert!(!state.persisted_diff(&baseline));
    }
}
