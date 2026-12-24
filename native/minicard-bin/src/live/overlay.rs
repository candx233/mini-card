use super::*;

/// 四个弹层统一跟随当前帧 Dock（主循环在 Dock 画完/算完当前帧几何之后、各面板 tick 之前调）。
///
/// 只做纯搬窗：目标不同才 `SetWindowPos(SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE)`，同步弹入锚点
/// 与面板记录的锚点投放；不重画内容、不激活、不抢焦点。锚点消失/被禁用时对应弹层正常收起
/// （通知走 panel_hide、交互弹层走 hide() 归还焦点），不牵连其它弹层。
pub(super) fn follow_overlays(
    wins: &mut [CardWin],
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    origin: (i32, i32),
    dock_dpi: f32,
    geo: &minicard_cards::dock::Geo,
    work: OverlayWork,
) {
    // 通知面板（常驻隐藏窗，不抢焦点）
    if let Some(win) = wins.iter_mut().find(|w| w.panel) {
        let active = PANEL_OPEN.load(Ordering::Relaxed) || win.panel_anim.is_some();
        if active {
            match dock_overlay::place_at(OverlayAnchor::Notify, origin, dock_dpi, geo, work) {
                Some(place) => {
                    let rect = place.rect(win.w, win.h);
                    let mut wr = RECT::default();
                    let ok = unsafe { GetWindowRect(win.hwnd, &mut wr).is_ok() };
                    if ok && (wr.left != rect.x || wr.top != rect.y) {
                        unsafe {
                            let _ = SetWindowPos(
                                win.hwnd,
                                None,
                                rect.x,
                                rect.y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        if overlay_trace() {
                            minicard_shell::mlog!(
                                "overlay trace: notify follow hwnd={:?} -> ({},{})",
                                win.hwnd.0,
                                rect.x,
                                rect.y
                            );
                        }
                    }
                    win.panel_anchor = rect.anchor;
                }
                None => {
                    if PANEL_OPEN.load(Ordering::Relaxed) {
                        panel_hide(wins);
                    }
                }
            }
        }
    }
    // 音频面板
    if let Some(ap) = audio_panel.as_mut() {
        ap.follow(dock_overlay::place_at(
            OverlayAnchor::Audio,
            origin,
            dock_dpi,
            geo,
            work,
        ));
    }
    // 网络 / 电量共用窗：按当前打开页对应锚点
    if let Some(aux) = aux_panel.as_mut() {
        let anchor = match aux.kind {
            AuxKind::Network => OverlayAnchor::Network,
            AuxKind::Battery => OverlayAnchor::Battery,
        };
        aux.follow(dock_overlay::place_at(anchor, origin, dock_dpi, geo, work));
    }
}

/// 取证开关：`MC_OVERLAY_TRACE=1` 时把弹层跟随/层级/焦点变化打进日志（默认静默）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn overlay_trace() -> bool {
    std::env::var_os("MC_OVERLAY_TRACE").is_some()
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn aux_trace() -> bool {
    overlay_trace() || std::env::var_os("MC_AUX_TRACE").is_some()
}

/// 弹层层级映射（纯函数）：0.1.7 智能避让收口后，旧 `dock.z` 的 Top/Desktop/Normal 一律按置顶处理。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverlayZ {
    Topmost,
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn overlay_z_of(_z: minicard_core::config::ZOrder) -> OverlayZ {
    OverlayZ::Topmost
}

/// 四个弹层统一恒置顶：兼容旧 `dock.z=Desktop/Normal` 配置，不再把面板降到普通窗口之下。
/// 参数保留仅为日志可追踪旧配置；每次显示、收起动画完成与热载时都调它。
pub(super) fn apply_overlay_z(hwnd: HWND, z: minicard_core::config::ZOrder) {
    let _ = z;
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if overlay_trace() {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOPMOST,
            };
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let topmost = ex & WS_EX_TOPMOST.0 != 0;
            let fg = GetForegroundWindow();
            let focus_here = GetFocus() == hwnd;
            let class_of = |h: HWND| -> String {
                let mut buf = [0u16; 96];
                let n = GetClassNameW(h, &mut buf);
                if n <= 0 {
                    String::new()
                } else {
                    String::from_utf16_lossy(&buf[..n as usize])
                }
            };
            let above = GetWindow(hwnd, GW_HWNDPREV)
                .ok()
                .map(|h| class_of(h))
                .unwrap_or_default();
            let below = GetWindow(hwnd, GW_HWNDNEXT)
                .ok()
                .map(|h| class_of(h))
                .unwrap_or_default();
            minicard_shell::mlog!(
                "overlay trace: apply_overlay_z hwnd={:?} z={:?} action={:?} ex_topmost={topmost} fg_is_self={} focus={} z_above={above:?} z_below={below:?}",
                hwnd.0,
                z,
                overlay_z_of(z),
                fg == hwnd,
                focus_here
            );
        }
    }
}

/// 本线程创建的弹层窗口当前是否同时持有前台与键盘焦点。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn panel_owns_focus(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd && GetFocus() == hwnd }
}

/// 可交互弹层（音频/网络/电量）的显示激活：接管前台与焦点后统一落回置顶带。
/// 旧配置的 `dock.z=Desktop` 不再让面板退回桌面层；参数只用于日志。
pub(super) fn activate_panel_on_layer(hwnd: HWND, z: minicard_core::config::ZOrder) {
    activate_audio_panel(hwnd);
    apply_overlay_z(hwnd, z);
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if overlay_trace() {
        minicard_shell::mlog!(
            "overlay trace: activated hwnd={:?} legacy_dock_z={:?} owns_focus={}",
            hwnd.0,
            z,
            panel_owns_focus(hwnd)
        );
    }
}
