use super::*;

/// 显示器增删 / DPI 变化事件的合并去重（原 `handle_display_changed` 函数内 static）。
///
/// 每个窗口都会各收到一次 `WM_DPICHANGED` / `WM_DISPLAYCHANGE`，300ms 内只处理第一发；
/// 由 `run()` 经 `LiveRuntime` 持有并传入。
pub(super) struct DisplayDebounce {
    last: Option<Instant>,
}

impl DisplayDebounce {
    pub(super) fn new() -> Self {
        Self { last: None }
    }

    pub(super) fn accept(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(300))
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// 显示器增删 / DPI 变化后的保底处理（0.1.3）：
/// 逐卡按「当前窗口 DPI」重设物理尺寸 → 重建 Gfx（swapchain 跟 DPI 走）→
/// 位置夹回可见工作区；Dock 按 config 重建一次。逐像素重排留给后续版本，这里只保证不跑丢/不错位。
pub(super) fn handle_display_changed(
    wins: &mut [CardWin],
    dock_win: Option<&mut DockWin>,
    cfg: &Config,
    blur: f32,
    frost: f32,
    debounce: &mut DisplayDebounce,
) {
    // 每个窗口都会收到一次 WM_DPICHANGED / WM_DISPLAYCHANGE → 合并成一次处理
    if !debounce.accept(Instant::now()) {
        return;
    }
    for win in wins.iter_mut() {
        let new_dpi = win_dpi(win.hwnd);
        if new_dpi > 0.0 && (new_dpi - win.dpi).abs() > 0.01 {
            win.dpi = new_dpi;
            let s = new_dpi / 96.0;
            let (w_px, h_px) = ((win.w * s).round() as i32, (win.h * s).round() as i32);
            // 换尺寸必须先断开旧合成（同一 HWND 再 CreateTargetForHwnd 会报 WINDOW_ALREADY_COMPOSED）
            if let Some(old) = win.gfx.take() {
                old.detach();
            }
            unsafe {
                let _ = SetWindowPos(
                    win.hwnd,
                    None,
                    0,
                    0,
                    w_px,
                    h_px,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            match new_card_gfx(
                win.hwnd,
                win.w,
                win.h,
                new_dpi,
                win.kind,
                BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
            ) {
                Ok(g) => {
                    if win.panel {
                        // 通知面板：新 Gfx 从恒等变换起步，下一拍按当前弹入进度重新写入
                        // （不保留旧 Gfx 的缓存，否则会跳过同步）；σ 已是当前 blur，再按需起雾。
                        win.panel_bd_last = (1.0, 1.0);
                        win.panel_bd_anchor = (0.0, 0.0);
                        win.panel_sigma = 1.0;
                    }
                    win.gfx = Some(g)
                }
                Err(e) => minicard_shell::mlog!("DPI 变化后重建 Gfx 失败: {e:?}"),
            }
            minicard_shell::mlog!("卡 {:?} DPI → {new_dpi}，窗口 {w_px}×{h_px}", win.kind);
        }
        // 通知面板的位置/夹回由 Dock 锚定逻辑负责，不参与卡片的「工作区夹回」
        if win.panel {
            continue;
        }
        if let Some(work) = work_area(win.hwnd) {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(win.hwnd, &mut r) }.is_ok() {
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let (nx, ny) = clamp_pos((r.left, r.top), (w, h), work);
                if nx != r.left || ny != r.top {
                    unsafe {
                        let _ = SetWindowPos(
                            win.hwnd,
                            None,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    minicard_shell::mlog!("卡 {:?} 跑出工作区 → 夹回 ({nx},{ny})", win.kind);
                }
            }
        }
        // 显示器增删/改刷新率/跨屏之后，这张卡的节拍要按新屏重探
        retime_card(win);
        win.next_draw = Instant::now();
    }
    if let Some(dw) = dock_win {
        let new_dpi = win_dpi(dw.hwnd);
        if new_dpi > 0.0 {
            dw.dpi = new_dpi;
        }
        if let Err(e) = dock_rebuild(dw, cfg, blur, frost) {
            minicard_shell::mlog!("显示器变化后 Dock 重建失败: {e:?}");
        }
    }
    // 面板跟着 Dock 所在屏/DPI 重摆（打开中才需要；隐藏时下次 panel_show 会重算）
    if PANEL_OPEN.load(Ordering::Relaxed) {
        panel_show(wins, cfg);
    }
}

/// 按 z 档摆桌面卡片窗口：Top = 置顶带；Desktop = 插到 WorkerW 锚点正上方。
/// Dock 本体恒置顶；弹层统一走 [`apply_overlay_z`]（同样恒置顶，单独留日志口）。
pub(super) fn apply_z(hwnd: HWND, z: minicard_core::config::ZOrder) {
    use minicard_core::config::ZOrder;
    unsafe {
        match z {
            ZOrder::Top => {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            _ => {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                if let Err(e) = minicard_shell::desktop::insert_above_desktop(hwnd) {
                    minicard_shell::mlog!("桌面层插入失败: {e:?}");
                }
            }
        }
    }
}

pub(super) fn win_dpi(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) as f32 }
}

/// 窗口所在显示器的工作区（排除任务栏），物理 px
pub(super) fn work_area(hwnd: HWND) -> Option<crate::guide::R4> {
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        work_area_of(mon)
    }
}

/// 物理点所在显示器的工作区（物理 px；还没拿到 hwnd 时用，如面板建窗前夹位）
pub(super) fn work_area_at(px: i32, py: i32) -> Option<crate::guide::R4> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let mon = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
        work_area_of(mon)
    }
}

pub(super) fn work_area_of(
    mon: windows::Win32::Graphics::Gdi::HMONITOR,
) -> Option<crate::guide::R4> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            Some((w.left, w.top, w.right, w.bottom))
        } else {
            None
        }
    }
}

/// 屏幕点 → 窗内逻辑坐标（音频面板分支用；与 Dock 分支同一换算口径）。
pub(super) fn client_logical(hwnd: HWND) -> Option<(f32, f32)> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let dpi = GetDpiForWindow(hwnd) as f32;
        let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        Some(((pt.x - r.left) as f32 / s, (pt.y - r.top) as f32 / s))
    }
}

pub(super) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            if hwnd.0 as isize != DOCK_HWND.load(Ordering::Relaxed) {
                return LRESULT(HTCLIENT as isize);
            }
            // 下潜一开始即停止接受输入；隐藏/动画期间整窗穿透到下面的最大化软件或游戏。
            if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            {
                // lp = 屏幕像素坐标（低 16 位 x、高 16 位 y，带符号）
                let x = (lp.0 & 0xFFFF) as i16 as f32;
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let cx = (x - wr.left as f32) / s;
                let cy = (y - wr.top as f32) / s;
                if !dock_surface_at(cx, cy) {
                    // 透明预留、名字气泡、圆角外和放大余量带：都不是可点区域。
                    return LRESULT(HTTRANSPARENT as isize);
                }
                return LRESULT(HTCLIENT as isize);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed)
                && !DOCK_INTERACTIVE.load(Ordering::Relaxed)
            {
                return LRESULT(0);
            }
            // 音频面板滚轮只滚列表（走专用事件，不进通知卡的 Wheel 路径）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioWheel { delta });
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxWheel { delta });
                return LRESULT(0);
            }
            let _ = EVENTS.lock().unwrap().push(UiEvent::Wheel {
                hwnd: hwnd.0 as isize,
                delta,
            });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            // 音频面板失焦即收（点外口径由主循环执行收窗+归还焦点）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioFocusLost);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxFocusLost);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            // Dock 窗不拖整条（D3 再做），按下直接吞掉，抬手时才判断点了哪个图标
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let x = (pt.x - r.left) as f32 / s;
                let y = (pt.y - r.top) as f32 / s;
                let _ = SetCapture(hwnd);
                // 回收站固定在应用行末尾，不能拖走：按下它不算拖拽源（抬手仍按点击打开回收站）
                let drag_src = dock_hit_at(x, y)
                    .filter(|&i| i as isize != DOCK_RECYCLE_IDX.load(Ordering::Relaxed));
                *DOCK_PRESS.lock().unwrap() = drag_src.map(|i| (i, x, y));
                // 铃铛：按住时缩到 0.90（抬手再弹回）；它不是图标，不影响拖拽排序
                let bell_hit = DOCK_SNAP
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|(tk, geo)| minicard_cards::dock::hit_bell(tk, geo, x, y));
                BELL_PRESS.store(bell_hit, Ordering::Relaxed);
                return LRESULT(0);
            }
            // 音频面板：按下先抓捕获，滑条拖动全程跟手（MOVE 在捕获中转发）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AudioDown { x, y });
                }
                return LRESULT(0);
            }
            // 网络/电量页面：同样抓捕获；网络页按下由 AuxDown 分发到滚动条/列表行
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxDown { x, y });
                }
                return LRESULT(0);
            }
            // 通知面板：按下只抓鼠标，抬手按点击派活；**不走卡片拖动**（面板不该被拖走）
            if hwnd.0 as isize == PANEL_HWND.load(Ordering::Relaxed) {
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let _ = SetCapture(hwnd);
            *DRAG.lock().unwrap() = Some(Drag {
                hwnd: hwnd.0 as isize,
                cx: pt.x,
                cy: pt.y,
                wx: r.left,
                wy: r.top,
                moved: false,
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // 音频面板滑条拖动中：转发 MOVE（其余时候靠主循环轮询 hover，不入队刷屏）
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed)
                && APANEL_CAPTURED.load(Ordering::Relaxed)
            {
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AudioMove { x, y });
                }
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed)
                && AUX_CAPTURED.load(Ordering::Relaxed)
            {
                if let Some((x, y)) = client_logical(hwnd) {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxMove { x, y });
                }
                return LRESULT(0);
            }
            let mut g = DRAG.lock().unwrap();
            if let Some(d) = g.as_mut() {
                if d.hwnd == hwnd.0 as isize {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let (dx, dy) = (pt.x - d.cx, pt.y - d.cy);
                    if !d.moved && dx.abs() + dy.abs() > 4 {
                        // 固定位置的卡：算一次「拖过」但不移动，松手不当点击，
                        // 避免在卡上按住划一下误触待办/番茄钟按钮。
                        if is_pinned(hwnd) {
                            d.moved = true;
                            return LRESULT(0);
                        }
                        d.moved = true;
                    }
                    if d.moved && !is_pinned(hwnd) {
                        let (mut nx, mut ny) = (d.wx + dx, d.wy + dy);
                        // 磁吸（对齐 + 固定间距）：位移直接并进落点，跟手不抖
                        if SNAP_ON.load(std::sync::atomic::Ordering::Relaxed) {
                            let mut wr = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut wr);
                            let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
                            let dpi = win_dpi(hwnd);
                            let k = dpi / 96.0;
                            let tol = (SNAP_TOL.load(std::sync::atomic::Ordering::Relaxed) as f32
                                * k)
                                .round() as i32;
                            let gap = (SNAP_GAP.load(std::sync::atomic::Ordering::Relaxed) as f32
                                * k)
                                .round() as i32;
                            let others: Vec<crate::guide::R4> = CARD_RECTS
                                .lock()
                                .unwrap()
                                .iter()
                                .filter(|(id, _)| *id != hwnd.0 as isize)
                                .map(|(_, r)| *r)
                                .collect();
                            let work = work_area(hwnd);
                            let s = crate::guide::compute(
                                (nx, ny, nx + w, ny + h),
                                &others,
                                work,
                                tol,
                                gap,
                            );
                            nx += s.dx;
                            ny += s.dy;
                            if s.lines.is_empty() {
                                crate::guide::hide();
                            } else {
                                crate::guide::show_lines(&s.lines);
                            }
                        }
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    *DOCK_PRESS.lock().unwrap() = None;
                    BELL_PRESS.store(false, Ordering::Relaxed);
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                let _ = ReleaseCapture();
                BELL_PRESS.store(false, Ordering::Relaxed);
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let x = (pt.x - r.left) as f32 / s;
                let y = (pt.y - r.top) as f32 / s;
                // 按下时命中的是某个图标、且横向挪动超过 4px → 拖拽排序；否则算点击
                let moved = DOCK_PRESS
                    .lock()
                    .unwrap()
                    .map(|(_, px, py)| ((x - px).abs() + (y - py).abs()) > 4.0)
                    .unwrap_or(false);
                if moved {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DockDrop { x });
                } else {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DockClick { x, y });
                }
                *DOCK_PRESS.lock().unwrap() = None;
                return LRESULT(0);
            }
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                APANEL_CAPTURED.store(false, Ordering::Relaxed);
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioUp);
                return LRESULT(0);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                AUX_CAPTURED.store(false, Ordering::Relaxed);
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxUp);
                return LRESULT(0);
            }
            if hwnd.0 as isize == PANEL_HWND.load(Ordering::Relaxed) {
                let _ = ReleaseCapture();
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                    hwnd: hwnd.0 as isize,
                    x: pt.x,
                    y: pt.y,
                });
                return LRESULT(0);
            }
            let d = DRAG.lock().unwrap().take();
            let _ = ReleaseCapture();
            crate::guide::hide();
            if let Some(d) = d {
                if d.hwnd == hwnd.0 as isize {
                    if d.moved {
                        let _ = EVENTS.lock().unwrap().push(UiEvent::DragEnd {
                            hwnd: hwnd.0 as isize,
                        });
                    } else {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                            hwnd: hwnd.0 as isize,
                            x: pt.x,
                            y: pt.y,
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let dpi = GetDpiForWindow(hwnd) as f32;
                let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
                let _ = EVENTS.lock().unwrap().push(UiEvent::DockMenu {
                    x: (pt.x - r.left) as f32 / s,
                    y: (pt.y - r.top) as f32 / s,
                });
                return LRESULT(0);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // 音频面板拖滑条/滚动条途中捕获被系统或别的窗口抢走：按松手收口，
            // 清掉拖动标志并落定最后值，避免手柄悬在拖动态等下一次点击。
            if hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed)
                && APANEL_CAPTURED.swap(false, Ordering::Relaxed)
            {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AudioUp);
            }
            if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed)
                && AUX_CAPTURED.swap(false, Ordering::Relaxed)
            {
                let _ = EVENTS.lock().unwrap().push(UiEvent::AuxUp);
            }
            if let Some(d) = DRAG.lock().unwrap().take() {
                if d.hwnd == hwnd.0 as isize && d.moved {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::DragEnd {
                        hwnd: hwnd.0 as isize,
                    });
                }
            }
            // 鼠标被别处抢走：按下的铃铛不能一直保持回缩态
            if hwnd.0 as isize == DOCK_HWND.load(Ordering::Relaxed) {
                *DOCK_PRESS.lock().unwrap() = None;
            }
            BELL_PRESS.store(false, Ordering::Relaxed);
            crate::guide::hide();
            LRESULT(0)
        }
        WM_DESTROY => {
            // 卡窗现在会被 config 热载**动态销毁**（切换「显示在桌面」的增删）。
            // 以前这里无条件 PostQuitMessage：销毁任意一张卡都会让整个绘制进程退出，
            // 表现为「所有卡消失」。进程退出统一走 clean_exit()/ESC。
            crate::guide::hide();
            LRESULT(0)
        }
        // 显示器增删 / 每显示器 DPI 变化：只入队，真正的重采样在主循环做（能借用 wins/cfg）
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::DisplayChanged);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // 音频面板 Esc 只关面板（必须排在下面全局退出臂之前）
        WM_KEYDOWN if wp.0 == 0x1B && hwnd.0 as isize == APANEL_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AudioEsc);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == 0x1B && hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxEsc);
            LRESULT(0)
        }
        // 网络页密码输入：退格 / 回车 / Ctrl+V（其余可打印字符走下面的 WM_CHAR）
        WM_KEYDOWN if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            match wp.0 as u16 {
                0x08 => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxBackspace);
                    return LRESULT(0);
                }
                0x0D => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxEnter);
                    return LRESULT(0);
                }
                0x56 if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 => {
                    let _ = EVENTS.lock().unwrap().push(UiEvent::AuxPaste);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CHAR if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxChar(wp.0 as u32));
            LRESULT(0)
        }
        WM_PASTE if hwnd.0 as isize == AUX_HWND.load(Ordering::Relaxed) => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::AuxPaste);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == 0x1B => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // 验收钩子：外部脚本 PostMessage(card, MC_CLICK_MSG, 0x4D43, MAKELPARAM(x,y)) 注入一次
        // 客户区像素点击（游戏全屏时 SetCursorPos 会被 ClipCursor 吃掉，只能走这条）。
        // 入队的是与 WM_LBUTTONUP 完全相同的 UiEvent::Click，走同一套 hit/click 代码。
        // wParam 必须为 'MC'（0x4D43），防其他进程误触/误投。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        m if m == debug_click_msg() => {
            if wp.0 == 0x4D43 {
                let x = (lp.0 & 0xFFFF) as u16 as i16 as i32;
                let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                let _ = EVENTS.lock().unwrap().push(UiEvent::Click {
                    hwnd: hwnd.0 as isize,
                    x,
                    y,
                });
            }
            LRESULT(0)
        }
        // ── 关机 / 退出（P0 定下的退出握手）────────────────────────────────────
        // 会话结束前系统给每个顶层窗发 WM_QUERYENDSESSION，预算约 5 秒。这里只入队：
        // wndproc 拿不到 `cfg`（它是 `run()` 的局部量），主循环当拍（≤100ms）就写，
        // 远在预算之内。返回 TRUE = 同意结束会话（不要阻塞在这个消息里）。
        WM_QUERYENDSESSION => {
            let _ = EVENTS
                .lock()
                .unwrap()
                .push(UiEvent::Flush("系统要结束会话"));
            LRESULT(1)
        }
        // 会话真的结束了：先把落盘再排一遍（幂等），然后立刻退出，别等强杀
        WM_ENDSESSION if wp.0 != 0 => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("会话已结束"));
            let _ = EVENTS.lock().unwrap().push(UiEvent::Exit);
            LRESULT(0)
        }
        // 壳退出前发的「落盘并退出」：壳最多等 `FLUSH_EXIT_WAIT_MS`，超时才 kill
        m if m == flush_exit_msg() => {
            let _ = EVENTS.lock().unwrap().push(UiEvent::Flush("壳请求落盘"));
            let _ = EVENTS.lock().unwrap().push(UiEvent::Exit);
            LRESULT(0)
        }
        // 关机握手的**第一步**：只落盘、不退出 —— 会话结束可能被别的应用取消，
        // 取消了我们还得接着画，所以「落盘」和「退出」是两条消息（见 core 里的常量注释）。
        m if m == flush_msg() => {
            let _ = EVENTS
                .lock()
                .unwrap()
                .push(UiEvent::Flush("系统要结束会话"));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 验收钩子用的窗口消息（RegisterWindowMessageW；名字全系统唯一）
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn debug_click_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("MiniCardDebugClick")) })
}

/// 这张卡是不是**整块**被别的窗口盖住了（5 点采样：中心 + 四角内缩）。
///
/// 桌面层的卡被普通窗口盖住时，画出来的像素用户一行也看不到 —— 继续按 60fps 重绘
/// 纯属白烧 CPU 和 GPU。这里只做「看不看得见」的粗判：5 个点全都落在别的窗口上
/// 才算盖住；有一个点还是自己 → 当作可见（宁可多画，不要漏画）。
pub(super) fn card_fully_covered(hwnd: HWND, w: f32, h: f32) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{IsChild, WindowFromPoint};
    let w = w.round() as i32;
    let h = h.round() as i32;
    if w <= 2 || h <= 2 {
        return false;
    }
    let inset = 6.min(w / 4).max(1);
    let inset_y = 6.min(h / 4).max(1);
    let pts = [
        (w / 2, h / 2),
        (inset, inset_y),
        (w - inset, inset_y),
        (inset, h - inset_y),
        (w - inset, h - inset_y),
    ];
    for (x, y) in pts {
        let mut p = POINT { x, y };
        if !unsafe { ClientToScreen(hwnd, &mut p) }.as_bool() {
            return false;
        }
        let under = unsafe { WindowFromPoint(p) };
        if under == hwnd || unsafe { IsChild(hwnd, under) }.as_bool() {
            return false;
        }
    }
    true
}
