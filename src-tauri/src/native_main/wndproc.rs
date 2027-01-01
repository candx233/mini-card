use std::sync::atomic::Ordering;
use std::time::Instant;

use minicard_core::config::Config;
use minicard_mainui::edit::EditTarget;
use minicard_mainui::{app_dialog, appearance, desk, dock, settings, Layout, Page, NAV_ITEMS};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetActiveWindow, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ESCAPE,
};

use super::edit_ime::should_close_edit_on_deactivate;
use super::paint::PAGE_TIMER;
use super::update_ui::UPDATE;
use super::*;

const TOP_H: f32 = 30.0;

/// 把主窗带到前台（托盘单击、单实例唤醒、菜单「显示主窗口」共用）。
///
/// `SetForegroundWindow` 受前台锁限制：后台第一实例被第二实例唤醒时，第二实例已尝试
/// `AllowSetForegroundWindow(ASFW_ANY)`；这里再临时把 UI 线程输入队列附到当前前台线程
/// （AttachThreadInput）后置前/激活，最后立刻解除，避免依赖「谁是当前前台进程」。
fn bring_to_front(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let this = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != this && AttachThreadInput(this, fg_tid, true).as_bool();
        let _ = ShowWindow(
            hwnd,
            if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(this, fg_tid, false);
        }
    }
}

/// 滚轮停止后再等 850ms，让滚动条淡出（淡出本身由 PAGE_TIMER 的补间驱动）。
const SCROLL_TIMER: usize = 4;

/// 主界面 WndProc 的 FFI 守卫：catch_unwind 必须在 WndProc 内层，DispatchMessage 外层包不住。
pub(super) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wndproc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("主窗 WndProc panic 已拦截（msg=0x{msg:04x}）"));
            match msg {
                WM_NCCALCSIZE | WM_NCHITTEST | WM_PAINT | WM_ERASEBKGND | WM_SIZE | WM_TIMER
                | WM_CLOSE | WM_DESTROY => LRESULT(0),
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
}

unsafe fn wndproc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::ffi_test::hit("native.wndproc");
    let p = ptr(hwnd);
    match msg {
        WM_NCCALCSIZE => {
            if wp.0 != 0 {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_NCHITTEST => {
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let edge = (4.0 * dpi / 96.0).round() as i32;
            if pt.x < wr.left + edge {
                return LRESULT(HTLEFT as isize);
            }
            if pt.x >= wr.right - edge {
                return LRESULT(HTRIGHT as isize);
            }
            if pt.y < wr.top + edge {
                return LRESULT(HTTOP as isize);
            }
            if pt.y >= wr.bottom - edge {
                return LRESULT(HTBOTTOM as isize);
            }
            let top = wr.top + (TOP_H * dpi / 96.0).round() as i32;
            if pt.y < top && pt.x < wr.right - (144.0 * dpi / 96.0).round() as i32 {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            // 四页当前按 992×670 设计；低于这个尺寸不重排，直接不给缩，
            // 免得把右侧开关/滑杆裁到窗外。860×600 的紧凑档留给 S1。
            mmi.ptMinTrackSize.x = (992.0 * dpi / 96.0).round() as i32;
            mmi.ptMinTrackSize.y = (670.0 * dpi / 96.0).round() as i32;
            LRESULT(0)
        }
        WM_PAINT => {
            if !p.is_null() {
                let _ = (*p).paint();
            }
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if !p.is_null() && !IsIconic(hwnd).as_bool() {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let (w, h) = (
                    (cr.right - cr.left).max(1) as u32,
                    (cr.bottom - cr.top).max(1) as u32,
                );
                let nm = &mut *p;
                // 最大化：直角（和已删除的旧 WebView 版 CSS 一致）；还原回 18。
                let _ = nm.gfx.set_radius(if IsZoomed(hwnd).as_bool() {
                    0.0
                } else {
                    WIN_RADIUS
                });
                if nm.gfx.resize(w, h, dpi).is_ok() {
                    nm.dpi = dpi;
                    nm.clamp_settings_scroll();
                    let _ = nm.paint();
                    nm.reposition_edit();
                }
                nm.save_bounds();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if !p.is_null() {
                if wp.0 == PAGE_TIMER {
                    let _ = (*p).paint();
                    // 滚动/切页补间每帧同步原生浮窗：不分离、不漂移；滚出视口即提交关闭。
                    (*p).reposition_edit();
                } else if wp.0 == SCROLL_TIMER {
                    // 滚轮停下 850ms：补一帧让滚动条开始淡出（之后由动画 timer 接管）。
                    let _ = KillTimer(Some(hwnd), SCROLL_TIMER);
                    let _ = (*p).paint();
                } else if wp.0 == 2 {
                    (*p).data_tick(hwnd);
                } else if wp.0 == super::preview_liquid::PREVIEW_TIMER {
                    (*p).preview_liquid_tick();
                }
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            if !p.is_null() {
                (*p).save_bounds();
            }
            LRESULT(0)
        }
        WM_MOVE => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.reposition_edit();
                if !IsIconic(hwnd).as_bool() {
                    nm.save_bounds();
                }
                // Gate 7：主窗移动后预览表面屏幕坐标跟着变，重画让宿主 update_style 更新 offset。
                if nm.preview_liquid_is_engaged() && !IsIconic(hwnd).as_bool() {
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !p.is_null() {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let nm = &mut *p;
                let _ = nm.gfx.resize(
                    (cr.right - cr.left).max(1) as u32,
                    (cr.bottom - cr.top).max(1) as u32,
                    dpi,
                );
                nm.dpi = dpi;
                nm.reposition_edit();
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if !p.is_null() && (wp.0 & 0xffff) == WA_INACTIVE as usize {
                let nm = &mut *p;
                let own = nm.edit.as_ref().map(|e| (e.popup, e.edit));
                if let Some((popup, edit)) = own {
                    let next = HWND(lp.0 as *mut core::ffi::c_void);
                    if should_close_edit_on_deactivate(next, popup, edit) {
                        nm.close_edit(true);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            if !p.is_null() {
                let nm = &mut *p;
                if nm.edit.is_some() {
                    nm.close_edit(true);
                }
                let dpi = nm.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                nm.pressed = nm.hit_at(x, y);
                nm.state.pressed = nm.pressed;
                if nm.pressed.is_some() {
                    // 抓住鼠标：拖到窗外松手也能收到 WM_LBUTTONUP，按下滑杆/按钮不会「卡住」。
                    let _ = SetCapture(hwnd);
                }
                if let Some(id) = nm.pressed {
                    if !nm.begin_drag(id, x) {
                        nm.handle_hit(id);
                    }
                }
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.pressed = None;
                nm.state.pressed = None;
                let _ = ReleaseCapture();
                nm.end_drag();
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !p.is_null() {
                let nm = &mut *p;
                if nm.pressed.is_some() || nm.drag.is_some() {
                    nm.pressed = None;
                    nm.state.pressed = None;
                    nm.end_drag();
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if !p.is_null() {
                let nm = &mut *p;
                let delta = ((wp.0 >> 16) as i16) as f32;
                // 应用选择弹层自己持有滚动状态：滚轮只滚它的列表，底页不滚/不换 hover。
                if nm.app_dialog.open {
                    let l = Layout::new(nm.gfx.w, nm.gfx.h);
                    let count = nm.app_dialog.items.len();
                    nm.app_dialog.scroll =
                        app_dialog::scroll_by_wheel(nm.app_dialog.scroll, delta, count, &l);
                    nm.pressed = None;
                    nm.state.pressed = None;
                    nm.sync_app_dialog_view();
                    let _ = nm.paint();
                    return LRESULT(0);
                }
                if nm.state.page == Page::Settings {
                    let max = settings_scroll_max(nm.gfx.w, nm.gfx.h);
                    nm.state.settings_scroll =
                        (nm.state.settings_scroll - delta / 120.0 * 40.0).clamp(0.0, max);
                    nm.last_scroll = Some(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), SCROLL_TIMER, 850, None);
                    }
                    let _ = nm.paint();
                } else if nm.state.page == Page::Dock {
                    let spec = dock::scroll_spec(&Layout::new(nm.gfx.w, nm.gfx.h));
                    nm.state.dock_scroll = spec.clamp(nm.state.dock_scroll - delta / 120.0 * 40.0);
                    nm.last_scroll = Some(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), SCROLL_TIMER, 850, None);
                    }
                    let _ = nm.paint();
                } else if nm.state.page == Page::Desk && !nm.preview.desk_cards().is_empty() {
                    // 卡堆：在左边舞台上上下滚 = 前一张 / 后一张，整条轨道 460ms 滑过去。
                    nm.deck_wheel(delta);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !p.is_null() {
                let nm = &mut *p;
                if !nm.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    nm.tracking_mouse = true;
                }
                let dpi = nm.dpi;
                let x = (lp.0 & 0xffff) as i16 as f32 * 96.0 / dpi;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 * 96.0 / dpi;
                nm.mouse = (x, y);
                // Gate 7：同一张预览卡内移动也要更新指针位置，驱动预览液态表面的湿润光斑/高光。
                nm.preview_liquid_pointer_moved();
                let strip = nm.is_scroll_strip(x, y);
                if strip != nm.scroll_strip_hot {
                    nm.scroll_strip_hot = strip;
                    let _ = nm.paint();
                }
                if nm.drag.is_some() {
                    nm.apply_drag(x);
                    return LRESULT(0);
                }
                let id = nm.hit_at(x, y);
                if id != nm.hover {
                    nm.hover = id;
                    nm.state.hover = id;
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !p.is_null() {
                let nm = &mut *p;
                nm.tracking_mouse = false;
                nm.preview_liquid_pointer_left();
                if nm.hover.is_some() {
                    nm.hover = None;
                    nm.state.hover = None;
                    let _ = nm.paint();
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if !p.is_null() {
                let nm = &*p;
                let id = nm.hover;
                let hand = id.is_some_and(|v| {
                    (desk::ID_NAV0..desk::ID_NAV0 + NAV_ITEMS.len() as u32).contains(&v)
                        || (desk::ID_TB_MIN..=desk::ID_TB_CLOSE).contains(&v)
                        || v == dock::ID_ENABLE
                        || v == appearance::ID_THEME_LIGHT
                        || v == appearance::ID_TEXT_LIGHT
                });
                let cursor = if id == Some(settings::ID_CITY_INPUT) {
                    LoadCursorW(None, IDC_IBEAM)
                } else if hand {
                    LoadCursorW(None, IDC_HAND)
                } else {
                    LoadCursorW(None, IDC_ARROW)
                };
                if let Ok(c) = cursor {
                    let _ = SetCursor(Some(c));
                }
            }
            LRESULT(1)
        }
        WM_KEYDOWN => {
            if !p.is_null() {
                let nm = &mut *p;
                // Esc 只关应用选择弹层：不退出主界面、不触碰底页滚动。
                if nm.app_dialog.open && wp.0 as u32 == VK_ESCAPE.0 as u32 {
                    nm.close_app_dialog();
                    return LRESULT(0);
                }
                if nm.state.hotkey_recording {
                    if wp.0 as u32 == VK_ESCAPE.0 as u32 {
                        // ESC 取消录制：状态不变（旧键仍有效），别再吞后续按键。
                        nm.state.hotkey_recording = false;
                        let _ = nm.paint();
                    } else {
                        nm.record_hotkey(wp.0 as u32);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_APP_SHOW => {
            bring_to_front(hwnd);
            if !p.is_null() {
                let _ = (*p).paint();
            }
            LRESULT(0)
        }
        WM_APP_APPS_EVENT => {
            if !p.is_null() {
                (*p).handle_app_events();
            }
            LRESULT(0)
        }
        WM_APP_WEATHER_EVENT => {
            if !p.is_null() {
                (*p).handle_weather_events();
            }
            LRESULT(0)
        }
        WM_APP_UPDATE => {
            if !p.is_null() {
                let u = UPDATE.lock().unwrap().clone().unwrap_or_default();
                let nm = &mut *p;
                nm.state.update_checking = u.checking;
                nm.state.update_checked = u.checked;
                nm.state.update_has_new = u.has_new;
                nm.state.update_can_update = u.can_update;
                nm.state.update_latest = u.latest;
                nm.state.update_error = u.error;
                nm.state.update_progress = u.progress;
                nm.state.update_phase = u.phase;
                let _ = nm.paint();
            }
            LRESULT(0)
        }
        WM_APP_CLOSE_EDIT => {
            if !p.is_null() {
                let nm = &mut *p;
                let target = nm.edit.as_ref().map(|e| e.target);
                let mode = lp.0;
                nm.close_edit(mode != 0);
                // 原生 EDIT 内按 Enter：提交草稿后立刻发起同一个城市查询；失焦只留草稿。
                if mode == 2 && target == Some(EditTarget::City) {
                    nm.city_search();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if !p.is_null() {
                (*p).close_edit(true);
                (*p).save_bounds();
            }
            if Config::load().settings.close_to_tray {
                if !p.is_null() {
                    // Gate 7：主窗隐藏即释放 PreviewAll 运行时（停 WGC/恢复主窗 WDA），下次显示重建。
                    (*p).preview_liquid_shutdown();
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                // 统一退出入口（异步投到壳窗）：不在此 WndProc 里忙等绘制进程。
                crate::shell::request_exit();
            }
            LRESULT(0)
        }
        // ── 关机 / 重启（退出握手）────────────────────────────────────────────
        // 系统的预算是 5 秒量级、超时直接强杀，所以这里**同步**把壳自己的段写完：
        // 设置页里改过但还没落盘的值 + 主窗几何（绕过节流），再让绘制进程落盘退出。
        // 两个进程各写各的段（P0 的所有权），互不踩。
        WM_QUERYENDSESSION => {
            if !p.is_null() {
                (*p).close_edit(true);
                (*p).save_state();
                (*p).save_bounds_now();
            }
            crate::flush_native_cards();
            LRESULT(1) // TRUE = 同意结束会话
        }
        // 会话真结束了：等绘制进程落完盘并自己退（超时才强杀），然后放行。
        WM_ENDSESSION if wp.0 != 0 => {
            crate::stop_native_cards();
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 2);
            if !p.is_null() {
                (*p).preview_liquid_shutdown();
                let _ = Box::from_raw(p);
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            HWND_MAIN.store(0, Ordering::Relaxed);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
