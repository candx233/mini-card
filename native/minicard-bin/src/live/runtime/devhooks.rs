//! 验收/台架钩子（仅自动启用 `dev-hooks` 的 debug 构建或显式 feature 构建）。
//!
//! 从 `run()` 事件循环机械提取：`MC_DOCK_RM` / `MC_DOCK_DROP` / `MC_DOCK_CLICK` /
//! `MC_AUDIO_PANEL` / `MC_AUX_PANEL` / `MC_AUX_SCRIPT` / 通知定时开收与到达提醒。
//! 不设这些环境变量时全部走空分支；返回是否需要重建 Dock 窗（原 `dock_need_rebuild = true`）。

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn run_event_hooks(
    cfg: &mut Config,
    wins: &mut [CardWin],
    dock_win: &mut Option<DockWin>,
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    t_start: Instant,
    blur: f32,
    frost: f32,
) -> bool {
    let mut need_rebuild = false;
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(raw) = std::env::var("MC_DOCK_RM") {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        static DONE: AtomicBool = AtomicBool::new(false);
        let t0 = *T0.get_or_init(Instant::now);
        if let Some(i) = dock_rm_index(
            Some(&raw),
            t0.elapsed().as_secs_f32(),
            &DONE,
            cfg.dock.items.len(),
        ) {
            let n = cfg.dock.items.remove(i);
            save_cfg(cfg);
            minicard_shell::mlog!(
                "dock 移除测试：条目 [{i}] {}，剩 {} 项",
                n.name,
                cfg.dock.items.len()
            );
            need_rebuild = true;
        }
    }
    // 验收钩子：MC_DOCK_DROP=<路径> 在 3s 后走一遍「拖入」的落库链路（不依赖真鼠标拖放）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(p) = std::env::var("MC_DOCK_DROP") {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        let t0 = *T0.get_or_init(Instant::now);
        if t0.elapsed().as_secs_f32() > 3.0 {
            let n = crate::drop::add_paths(&[p.clone()], cfg.dock.items.len());
            if n > 0 {
                minicard_shell::mlog!("MC_DOCK_DROP 生效：{p}");
                need_rebuild = true;
            }
        }
    }
    // 验收钩子：MC_DOCK_CLICK=<i> 在 3s 后按图标中心模拟一次点击（不依赖真鼠标）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Some(i) = std::env::var("MC_DOCK_CLICK")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        let t0 = *T0.get_or_init(Instant::now);
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if t0.elapsed().as_secs_f32() > 3.0
            && !DONE.swap(true, Ordering::Relaxed)
            && i < cfg.dock.items.len()
        {
            if let Some((tk, geo)) = DOCK_SNAP.lock().unwrap().clone() {
                let x = geo.cx.get(i).copied().unwrap_or(tk.w / 2.0);
                let y = tk.icon_bottom() - tk.size / 2.0;
                let _ = EVENTS.lock().unwrap().push(UiEvent::DockClick { x, y });
                minicard_shell::mlog!("MC_DOCK_CLICK：派发点击 [{i}]");
            }
        }
    }
    // 验收钩子：MC_AUDIO_PANEL=1 在 3s 后打开音频面板（真机截图取证用，不走真鼠标）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if std::env::var("MC_AUDIO_PANEL").is_ok() {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        let t0 = *T0.get_or_init(Instant::now);
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if t0.elapsed().as_secs_f32() > 3.0 && !DONE.swap(true, Ordering::Relaxed) {
            let has_audio = DOCK_SNAP
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(tk, _)| tk.sys_audio);
            if has_audio && dock_win.is_some() {
                if let Some(place) = overlay_place_now(OverlayAnchor::Audio, cfg) {
                    panel_hide(wins);
                    if let Some(ap) = audio_panel.as_mut() {
                        ap.show(place, cfg, blur, frost);
                        minicard_shell::mlog!("MC_AUDIO_PANEL：打开音频面板");
                    }
                }
            }
        }
    }
    // 验收钩子：MC_AUX_PANEL=network|battery 在 3s 后打开网络页/电量页（同音频面板口径）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(which) = std::env::var("MC_AUX_PANEL") {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        let t0 = *T0.get_or_init(Instant::now);
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if t0.elapsed().as_secs_f32() > 3.0 && !DONE.swap(true, Ordering::Relaxed) {
            let kind = match which.trim() {
                "network" => Some(AuxKind::Network),
                "battery" => Some(AuxKind::Battery),
                _ => None,
            };
            let enabled = match (kind, DOCK_SNAP.lock().unwrap().as_ref()) {
                (Some(k), Some((tk, _))) => match k {
                    AuxKind::Network => tk.sys_network,
                    AuxKind::Battery => tk.sys_battery,
                },
                _ => false,
            };
            if let Some(kind) = kind.filter(|_| enabled && dock_win.is_some()) {
                let anchor = match kind {
                    AuxKind::Network => OverlayAnchor::Network,
                    AuxKind::Battery => OverlayAnchor::Battery,
                };
                if let Some(place) = overlay_place_now(anchor, cfg) {
                    if let Some(ap) = audio_panel.as_mut() {
                        ap.hide();
                    }
                    panel_hide(wins);
                    if let Some(aux) = aux_panel.as_mut() {
                        aux.show(kind, place, cfg, blur, frost);
                        minicard_shell::mlog!("MC_AUX_PANEL：打开{which}页");
                    }
                }
            }
        }
    }
    // 验收钩子 `MC_DOCK_MENU="<x_dip>,<y_dip>[,<hold_ms>]"`：启动 1s 后向事件队列投递一次
    // Dock 右键菜单事件（窗内 DIP 坐标；x/y 为 Dock 条内命中点，空白/图标/回收站均可），
    // 菜单弹出 hold_ms（默认 900ms）后向菜单窗 PostMessage(WM_KEYDOWN, VK_ESCAPE) 自动收起；
    // 配 `MC_LIQUID_DUMP_DIR` 落 `menu_frame.bgra`，用于无人值守取证（不移动真实鼠标）。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(spec) = std::env::var("MC_DOCK_MENU") {
        use std::sync::OnceLock;
        static T0: OnceLock<Instant> = OnceLock::new();
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let t0 = *T0.get_or_init(Instant::now);
        if t0.elapsed().as_millis() >= 1000 && !DONE.swap(true, Ordering::Relaxed) {
            let parts: Vec<&str> = spec.split(',').map(|s| s.trim()).collect();
            let x = parts.first().and_then(|s| s.parse::<f32>().ok());
            let y = parts.get(1).and_then(|s| s.parse::<f32>().ok());
            let hold_ms = parts
                .get(2)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(900);
            if let (Some(x), Some(y)) = (x, y) {
                EVENTS.lock().unwrap().push(UiEvent::DockMenu { x, y });
                minicard_shell::mlog!("MC_DOCK_MENU：派发 Dock 右键 ({x:.1},{y:.1})，{hold_ms}ms 后 Esc 收起");
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(hold_ms));
                    use windows::Win32::UI::WindowsAndMessaging::{
                        FindWindowW, PostMessageW, WM_KEYDOWN,
                    };
                    unsafe {
                        if let Ok(h) = FindWindowW(windows::core::w!("MiniCardNativeMenu"), None) {
                            if !h.0.is_null() {
                                let _ = PostMessageW(
                                    Some(h),
                                    WM_KEYDOWN,
                                    WPARAM(0x1B),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                });
            }
        }
    }
    // 验收钩子 `MC_AUX_SCRIPT="<at_ms>:<动作>;..."`：在注入进程内按绝对时刻派发
    // 网络/电量页事件（不经过系统鼠标键盘，不打扰正在用的桌面；与 wndproc 投递的
    // UiEvent 完全相同入口）。动作：`down:x,y`、`up`、`click:x,y`、`move:x,y`、
    // `wheel:delta`、`char:ascii`、`text:ascii串`、`backspace`、`enter`、`esc`、`log:说明`。
    // 仅验收用：不设该环境变量时零开销、不解析。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if std::env::var_os("MC_AUX_SCRIPT").is_some() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::OnceLock;
        static STEPS: OnceLock<Vec<(u64, String)>> = OnceLock::new();
        static NEXT_STEP: AtomicUsize = AtomicUsize::new(0);
        let steps = STEPS.get_or_init(|| {
            std::env::var("MC_AUX_SCRIPT")
                .ok()
                .map(|spec| {
                    spec.split(';')
                        .filter_map(|tok| {
                            let tok = tok.trim();
                            if tok.is_empty() {
                                return None;
                            }
                            let (at, act) = tok.split_once(':')?;
                            Some((at.trim().parse::<u64>().ok()?, act.trim().to_string()))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        let elapsed = t_start.elapsed().as_millis() as u64;
        loop {
            let i = NEXT_STEP.load(Ordering::Relaxed);
            if i >= steps.len() || steps[i].0 > elapsed {
                break;
            }
            NEXT_STEP.store(i + 1, Ordering::Relaxed);
            let (_, act) = &steps[i];
            let (cmd, arg) = act.split_once(':').unwrap_or((act.as_str(), ""));
            let pt = || -> Option<(f32, f32)> {
                let (xs, ys) = arg.split_once(',')?;
                Some((xs.trim().parse().ok()?, ys.trim().parse().ok()?))
            };
            let mut ev = EVENTS.lock().unwrap();
            match cmd {
                "down" => {
                    if let Some((x, y)) = pt() {
                        ev.push(UiEvent::AuxDown { x, y });
                    }
                }
                "up" => ev.push(UiEvent::AuxUp),
                "click" => {
                    if let Some((x, y)) = pt() {
                        ev.push(UiEvent::AuxDown { x, y });
                        ev.push(UiEvent::AuxUp);
                    }
                }
                "move" => {
                    if let Some((x, y)) = pt() {
                        ev.push(UiEvent::AuxMove { x, y });
                    }
                }
                "wheel" => {
                    if let Ok(d) = arg.trim().parse::<i32>() {
                        ev.push(UiEvent::AuxWheel { delta: d });
                    }
                }
                "char" => {
                    if let Ok(c) = arg.trim().parse::<u32>() {
                        ev.push(UiEvent::AuxChar(c));
                    }
                }
                "text" => {
                    for c in arg.chars().filter(|c| c.is_ascii()) {
                        ev.push(UiEvent::AuxChar(c as u32));
                    }
                }
                "backspace" => ev.push(UiEvent::AuxBackspace),
                "enter" => ev.push(UiEvent::AuxEnter),
                "esc" => ev.push(UiEvent::AuxEsc),
                _ => {}
            }
            drop(ev);
            // 打开/切换弹层（与 Dock 状态格/铃铛点击同一路径：互斥隐藏 + 统一锚点 show）
            match cmd {
                "audio-open" => {
                    if let Some(aux) = aux_panel.as_mut() {
                        aux.hide();
                    }
                    panel_hide(wins);
                    if let Some(place) = overlay_place_now(OverlayAnchor::Audio, cfg) {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.show(place, cfg, blur, frost);
                            minicard_shell::mlog!("MC_AUX_SCRIPT：打开音频面板（at {elapsed}ms）");
                        }
                    }
                }
                "aux-open" => {
                    let kind = if arg.trim() == "battery" {
                        AuxKind::Battery
                    } else {
                        AuxKind::Network
                    };
                    let anchor = match kind {
                        AuxKind::Network => OverlayAnchor::Network,
                        AuxKind::Battery => OverlayAnchor::Battery,
                    };
                    if let Some(ap) = audio_panel.as_mut() {
                        ap.hide();
                    }
                    panel_hide(wins);
                    if let Some(place) = overlay_place_now(anchor, cfg) {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.show(kind, place, cfg, blur, frost);
                            minicard_shell::mlog!(
                                "MC_AUX_SCRIPT：打开{}（at {elapsed}ms）",
                                if kind == AuxKind::Battery {
                                    "电量页"
                                } else {
                                    "网络页"
                                }
                            );
                        }
                    }
                }
                "notify-open" => {
                    if let Some(ap) = audio_panel.as_mut() {
                        ap.hide();
                    }
                    if let Some(aux) = aux_panel.as_mut() {
                        aux.hide();
                    }
                    panel_show(wins, cfg);
                    minicard_shell::mlog!("MC_AUX_SCRIPT：打开通知面板（at {elapsed}ms）");
                }
                _ => {}
            }
            if cmd == "log" {
                minicard_shell::mlog!("MC_AUX_SCRIPT：{arg}（at {elapsed}ms）");
            }
        }
    }
    // 验收钩子：启动后固定时刻开/收面板、模拟一条到达提醒（动效逐帧取证用，
    // 不依赖真鼠标/真通知）。配 `MC_DOCK_NOTIFY_DUMP_SEQ=<dir>` +
    // `MC_DOCK_NOTIFY_FORCE=1` + `--exit-after`。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    {
        use std::sync::atomic::AtomicBool as AB;
        static DONE_OPEN: AB = AB::new(false);
        static DONE_CLOSE: AB = AB::new(false);
        static DONE_ARRIVE: AB = AB::new(false);
        let at_ms = |v: &str| {
            std::env::var(v)
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
        };
        let elapsed_ms = t_start.elapsed().as_millis() as u64;
        if let Some(at) = at_ms("MC_DOCK_NOTIFY_OPEN_AT_MS") {
            if elapsed_ms >= at && !DONE_OPEN.swap(true, Ordering::Relaxed) {
                panel_show(wins, cfg);
                minicard_shell::mlog!("MC_DOCK_NOTIFY_OPEN_AT_MS：打开面板（{elapsed_ms}ms）");
                if let Some(dw) = dock_win.as_mut() {
                    dw.last_sig = 0;
                    dw.next_draw = Instant::now();
                }
            }
        }
        if let Some(at) = at_ms("MC_DOCK_NOTIFY_CLOSE_AT_MS") {
            if elapsed_ms >= at && !DONE_CLOSE.swap(true, Ordering::Relaxed) {
                panel_hide(wins);
                minicard_shell::mlog!("MC_DOCK_NOTIFY_CLOSE_AT_MS：收起面板（{elapsed_ms}ms）");
                if let Some(dw) = dock_win.as_mut() {
                    dw.last_sig = 0;
                    dw.next_draw = Instant::now();
                }
            }
        }
        // 到达提醒的效果编排：ticker 从图标上方长出 + 铃铛摆动（角标弹出由真实未读数驱动）
        if let Some(at) = at_ms("MC_DOCK_NOTIFY_ARRIVE_AT_MS") {
            if elapsed_ms >= at && !DONE_ARRIVE.swap(true, Ordering::Relaxed) {
                let now_a = Instant::now();
                let icon_idx = dock_item_for_app(&cfg.dock.items, "微信");
                *TICKER.lock().unwrap() = Some(TickerState {
                    item_id: u32::MAX,
                    meta: "微信 · 刚刚".to_string(),
                    title: "文件传输助手".to_string(),
                    body: "周报.pdf 已收到，共 2 个文件".to_string(),
                    icon_idx,
                    until: now_a + Duration::from_secs(30),
                    a: 0.0,
                    target: 1.0,
                });
                TICKER_VISIBLE.store(true, Ordering::Relaxed);
                if let Some(dw) = dock_win.as_mut() {
                    dw.bell_ring_t0 = Some(now_a);
                    dw.last_sig = 0;
                    dw.next_draw = now_a;
                }
                minicard_shell::mlog!(
                "MC_DOCK_NOTIFY_ARRIVE_AT_MS：模拟到达提醒（{elapsed_ms}ms，图标 {icon_idx:?}）"
            );
            }
        }
    }
    need_rebuild
}
