//! Dock 帧 tick（悬停放大、避让、角标/铃铛、落点、绘制门控与动画节拍）。
//!
//! 从 `run()` 机械提取：执行顺序、缓存字段、绘制门控与唤醒时刻逐行保持；唯一的结构变化是
//! 原先 `gfx` 暂缺时的 `continue`（跳过整帧）改为返回 `skip_frame=true`，由主循环 `continue`。

use super::*;

/// Dock 每帧 tick 的返回值：主循环据此给卡片让帧、算睡眠时限与是否跳过本帧。
pub(super) struct DockTickOutcome {
    pub(super) busy: bool,
    pub(super) paint_ms: f32,
    pub(super) frame_step: Duration,
    /// 绘制门控里 `gfx` 暂缺（旧代码 `continue` 到下一拍，跳过本帧其余面板/卡片 tick）。
    pub(super) skip_frame: bool,
}

impl DockTickOutcome {
    pub(super) fn idle() -> Self {
        Self {
            busy: false,
            paint_ms: 0.0,
            frame_step: Duration::from_micros(16_667),
            skip_frame: false,
        }
    }
}

/// 开发/台架统计（仅 debug/dev-hooks 累积；release 下为零大小占位）。
pub(super) struct DockPaintStats {
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub(super) draws: u64,
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub(super) us: f64,
}

impl DockPaintStats {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            draws: 0,
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            us: 0.0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn tick_dock(
    dw: &mut DockWin,
    wins: &mut [CardWin],
    cfg: &Config,
    te: &TextEngine,
    pal: &Palette,
    blur: f32,
    frost: f32,
    now: Instant,
    t_start: Instant,
    glass_tweening: bool,
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    dock_tasks: &DockTasks,
    ticker_poll: &mut TickerPollState,
    dock_stats: &mut DockPaintStats,
) -> DockTickOutcome {
    #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
    let _ = (t_start, dock_stats);
    // 原 `run()` 整段在 `unsafe {}` 中执行；这里保留同一安全边界（Win32 调用集中在本函数）。
    unsafe {
        let mut dock_busy;
        let mut dock_paint_ms = 0.0f32;
        // Dock 的显示帧长（无 Dock 时给个无害的 60Hz；dock_busy=false 时不会用到）
        let dock_frame_step;
        let dpi = dw.dpi;
        // 回收站：空桶/满桶是两张不同的系统图标。1s 只读查一次项数（清空线程返回后置脏立即查），
        // 状态真的翻转了才重新取缓存 PNG 并换位图——平时零开销、不动 swapchain（不闪 Dock）。
        let recycle_dirty = RECYCLE_REFRESH.swap(false, Ordering::Relaxed);
        if recycle_dirty || now >= dw.next_recycle {
            dw.next_recycle = now + Duration::from_millis(1000);
            if let Some(idx) = cfg.dock.items.iter().position(|it| it.is_recycle_bin()) {
                // 只读查询失败（None）时保持上一次已知状态，不把「查不到」误判成空桶
                if let Some(full) = minicard_core::recycle::query().map(|i| i.items > 0) {
                    if full != dw.recycle_full {
                        let DockWin {
                            gfx,
                            icons,
                            recycle_full,
                            last_sig,
                            ..
                        } = dw;
                        *recycle_full = full;
                        let bmp = gfx.as_ref().and_then(|g| {
                            recycle_icon_path(full)
                                .and_then(|p| minicard_draw::image::decode_file(&p).ok())
                                .and_then(|img| {
                                    let small = minicard_draw::image::downscale(&img, 96);
                                    minicard_draw::image::bitmap(g, &small).ok()
                                })
                        });
                        if let Some(slot) = icons.get_mut(idx) {
                            *slot = bmp;
                            *last_sig = 0; // 强制重画这一帧
                        }
                        minicard_shell::mlog!(
                            "dock 回收站：{} → 图标 {}",
                            if full { "非空" } else { "已清空" },
                            if icons.get(idx).and_then(|o| o.as_ref()).is_some() {
                                "已换"
                            } else {
                                "缺失（退回色块）"
                            }
                        );
                    }
                }
            }
        }
        // Dock 交互/放大动画：每个显示帧一步（200Hz → 5ms）；MC_DOCK_HZ 只留给台架覆盖
        let dock_step = dock_step_of(&dw.timing);
        dock_frame_step = dock_step;
        // ── 智能避让：25Hz 限频读前台档位；热区回差与滑移每拍沿主循环推进 ──
        if now >= dw.next_probe {
            dw.last_probe = now;
            dw.observed_mode = autohide::probe(dw.hwnd);
            dw.next_probe = now + autohide::PROBE_INTERVAL;
        }
        if let Some((mon, _work)) = autohide::monitor_rects(dw.hwnd) {
            dw.mon = mon;
        }
        let mut cursor_pt = POINT::default();
        let _ = GetCursorPos(&mut cursor_pt);
        let hz = dock_hotzone(dw, &cfg.dock);
        let ptr_raw = dw.pointer(dpi);
        let hotzone_hit = autohide::cursor_in_bottom_hotzone((cursor_pt.x, cursor_pt.y), hz);
        let bar_bottom_px =
            dw.origin.1 + (dw.t.h * if dpi > 0.0 { dpi / 96.0 } else { 1.0 }).round() as i32;
        // 已唤出后，条底到屏幕底边之间的通道保持唤出，避免鼠标沿 Dock 上下移动穿过
        // 十几像素空隙时被采到“既不在热区也不在条内”而抖落；隐藏态它不参与唤出。
        let bridge_hit = dw.auto.revealed()
            && autohide::cursor_in_reveal_bridge((cursor_pt.x, cursor_pt.y), hz, bar_bottom_px);
        let overlay_open = PANEL_OPEN.load(Ordering::Relaxed)
            || audio_panel.as_ref().is_some_and(|p| p.open)
            || aux_panel.as_ref().is_some_and(|p| p.open);
        let upd = dw.auto.update(
            dw.observed_mode,
            autohide::DockSignals {
                hotzone: hotzone_hit,
                on_dock: ptr_raw.is_some() || bridge_hit,
                dragging: dw.drag_from.is_some(),
                overlay_open,
            },
        );
        if upd.mode_changed() {
            minicard_shell::mlog!(
                "Dock 避让：{} → {}",
                upd.previous.as_str(),
                upd.mode.as_str()
            );
        }
        if dw.auto.mode() == autohide::DockMode::Immersive {
            // 全屏应用/游戏优先：通知、音频、网络、电量面板连正在跑的收起动画也立即藏窗。
            panel_dismiss_now(wins);
            if let Some(ap) = audio_panel.as_mut() {
                ap.dismiss_now();
            }
            if let Some(aux) = aux_panel.as_mut() {
                aux.dismiss_now();
            }
        }
        let slide_target_now = autohide::slide_target(dw.auto.mode(), dw.auto.revealed());
        let gap_s = (now - dw.last_t).as_secs_f32();
        dw.last_t = now;
        let slide_flipped = slide_target_now != dw.slide_to;
        dw.slide_to = slide_target_now;
        let slide_dt = dock_anim_dt(gap_s, dock_step.as_secs_f32(), slide_flipped);
        let slide_was_moving = dw.slide != slide_target_now || dw.slide_v != 0.0;
        if slide_was_moving {
            let (p, v) = autohide::step_slide(dw.slide, dw.slide_v, slide_target_now, slide_dt);
            dw.slide = p;
            dw.slide_v = v;
        } else {
            dw.slide = slide_target_now;
            dw.slide_v = 0.0;
        }
        let dock_slide_moving = dw.slide != slide_target_now || dw.slide_v != 0.0;
        // 下潜目标出现即失去输入；回浮（含 Normal 恢复）必须精确归 0 才恢复交互。
        let want_interactive = slide_target_now == 0.0 && dw.slide == 0.0 && dw.slide_v == 0.0;
        sync_dock_interaction(dw, &cfg.dock, want_interactive, now);
        sync_dock_root_offset(dw, false);
        // 验收用：`MC_DOCK_DEMO=<窗内 x>` 把指针钉死，不依赖真鼠标（截图取证）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let demo_x = std::env::var("MC_DOCK_DEMO")
            .ok()
            .and_then(|s| s.parse::<f32>().ok());
        #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
        let demo_x: Option<f32> = None;
        // 性能台架：`MC_DOCK_SWEEP=1` 让指针在条上来回扫（真鼠标会被抢走，量不了帧率）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let sweep_x = if std::env::var("MC_DOCK_SWEEP").is_ok() {
            use std::sync::OnceLock;
            static T0: OnceLock<Instant> = OnceLock::new();
            let t0 = T0.get_or_init(Instant::now);
            let s = t0.elapsed().as_secs_f32();
            // 扫掠幅度不出条：旧的 380 比条半宽还大（条宽 520 → 半宽 260），
            // 约 47% 时间指针被 clamp 停在条外、内容不变 → 合法跳帧，会把
            // 「两次 paint 的间隔」拉成 ~150 ms 的假停顿（2026-11-05 已归因）
            let amp = (dw.t.w / 2.0 - 60.0).max(40.0);
            Some((dw.t.w / 2.0 + amp * (s * 1.4).sin()).clamp(0.0, dw.t.w))
        } else {
            None
        };
        #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
        let sweep_x: Option<f32> = None;
        // 未到位/隐藏时不接受任何悬停命中（原始 ptr_raw 只用于热区回差判定）。
        let ptr = if dw.input_interactive { ptr_raw } else { None };
        let px_in = if dw.input_interactive {
            match (demo_x, sweep_x) {
                (Some(x), _) => Some(x),
                (None, Some(x)) => Some(x),
                _ => ptr.map(|p| p.0),
            }
        } else {
            None
        };
        let hit = px_in;
        // 进出场：临界阻尼（τ=50ms），与已删除的旧 WebView 版 `dock.html` 同一个时钟感
        let target = if hit.is_some() { 1.0 } else { 0.0 };
        if let Some(x) = px_in {
            dw.px = x;
        }
        // ⚠️ 动画的时间基（2026-11-27 修「鼠标一移上去，图标一帧就变大」）：
        // 静置时这个循环 50ms 才醒一次（循环末尾 `earliest = now + 50ms`，Dock 自己的
        // `next_draw` 更是 1s 一拍），所以「上一拍到现在」在起播那一拍是 50ms —— 可动画
        // 一个像素都还没长。旧代码直接拿它当 dt（clamp 上界又正好是 50ms），τ=50ms 的
        // 临界阻尼一步就把 0→1 走完（显式欧拉：v=τ⁻²·dt=20、x=v·dt=1.0）→ 一帧变大。
        // 目标一翻转（指针进 / 出条）= 动画从这一拍才开始：起播帧只按一个显示帧推进。
        let flipped = target != dw.ease_to;
        dw.ease_to = target;
        let frame_dt = dock_anim_dt(gap_s, dock_step.as_secs_f32(), flipped);
        let moving = (dw.ease - target).abs() > 0.0015 || dw.ease_v.abs() > 0.01;
        if moving {
            let dt = frame_dt;
            let (e, v) = minicard_cards::dock::step_ease(dw.ease, dw.ease_v, target, dt, 0.05);
            dw.ease = e;
            dw.ease_v = v;
        } else if target == 0.0 {
            dw.ease = 0.0;
            dw.ease_v = 0.0;
        } else {
            dw.ease = 1.0;
            dw.ease_v = 0.0;
        }
        dock_busy = moving || hit.is_some() || dock_slide_moving;
        // 输入表面改由真实指针位置逐拍判定：放大时也只让可见玻璃条/图标/提醒吃鼠标。
        // 运行点：2s 一轮（可见顶层窗口 → exe），变了就强制重绘一次
        if now >= dw.next_running {
            let set = dock_tasks.running_set();
            let want: Vec<bool> = cfg
                .dock
                .items
                .iter()
                .map(|it| {
                    // 内置回收站不是应用：不亮运行点（哪怕资源管理器正开着）
                    !it.is_recycle_bin()
                        && crate::appwin::item_running(&crate::appwin::match_key(&it.path), &set)
                })
                .collect();
            if want != dw.running {
                let n_on = want.iter().filter(|b| **b).count();
                minicard_shell::mlog!("dock 运行点：{n_on}/{}", want.len());
                dw.running = want;
                dw.last_sig = 0;
            }
            dw.next_running = now + Duration::from_millis(120);
        }
        // 验收钩子 `MC_DOCK_DRAG=<from>:<窗内 x>`：一次跑完「按下 → 拖 → 松手」，
        // 不依赖真鼠标（用户鼠标一动，注入的拖拽就被抢走，量不了）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Ok(spec) = std::env::var("MC_DOCK_DRAG") {
            use std::sync::atomic::{AtomicBool, Ordering as AO};
            use std::sync::OnceLock;
            static FIRED: AtomicBool = AtomicBool::new(false);
            static T0: OnceLock<Instant> = OnceLock::new();
            if !FIRED.load(AO::Relaxed) {
                let t0 = *T0.get_or_init(Instant::now);
                let el = t0.elapsed().as_secs_f32();
                if let Some((from_s, to_s)) = spec.split_once(':') {
                    let from: usize = from_s.parse().unwrap_or(0);
                    let to: f32 = to_s.parse().unwrap_or(0.0);
                    if el > 0.4 && el < 0.8 {
                        let cx = dw.t.side + cfg.dock.item_center_x(from);
                        *DOCK_PRESS.lock().unwrap() = Some((from, cx, 204.0));
                    } else if el >= 0.8 && el < 1.6 {
                        if dw.drag_from.is_none() {
                            dw.drag_from = Some(from);
                            minicard_shell::mlog!("dock 拖拽开始：from={from} → x={to}");
                        }
                        dw.drag_x = to;
                        dw.last_sig = 0;
                    } else if el >= 1.6 && dw.drag_from.is_some() {
                        let _ = EVENTS.lock().unwrap().push(UiEvent::DockDrop { x: to });
                        *DOCK_PRESS.lock().unwrap() = None;
                        FIRED.store(true, AO::Relaxed);
                    }
                }
            }
        }
        // 拖着走：按下时命中的图标 + 挪动超过 4px → 进入拖拽排序
        if dw.drag_from.is_none() {
            if let (Some((i, px0, py0)), Some((x, y))) = (*DOCK_PRESS.lock().unwrap(), ptr) {
                if (x - px0).abs() + (y - py0).abs() > 4.0 {
                    dw.drag_from = Some(i);
                    dw.drag_x = x;
                    dw.bubble_a = 0.0;
                    dw.flash = None;
                    dw.last_sig = 0;
                }
            }
        }
        if dw.drag_from.is_some() {
            if let Some((x, _)) = ptr {
                dw.drag_x = x.clamp(0.0, dw.t.w);
            }
        }
        // 系统状态（E2）：快照先到手（电量几何对齐要用）；开关全关时多一次
        // 内存 clone 的成本可忽略（worker 不在时直接 None，不起线程）
        let sys_snap = if cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery {
            sys_snapshot()
        } else {
            None
        };
        // 电量槽可见性与当前 Tokens 不一致（首次采样落定/设备变更）→ 重建一次 Dock 窗。
        // 台式机：未知→确认无电池时 desired 恒 false，永不触发；笔记本：只触发一次。
        {
            let want_bat = cfg.dock.sys_battery
                && sys_snap
                    .as_ref()
                    .map(|s| s.power.has_battery == Some(true))
                    .unwrap_or(false);
            if want_bat != dw.t.sys_battery {
                // 只收起「正开着且锚点就是电量槽」的电量页；音频页/网络页的锚点仍在，
                // 不牵连关闭——重建后本拍下面的跟随器会把它们移到新 Dock 几何上。
                if let Some(aux) = aux_panel.as_mut() {
                    if aux.open && aux.kind == AuxKind::Battery {
                        aux.hide();
                    }
                }
                match dock_rebuild(dw, &cfg, blur, frost) {
                    Ok(()) => {
                        dw.last_sig = 0;
                        minicard_shell::mlog!("dock 电量槽可见性变化：重建");
                    }
                    Err(e) => minicard_shell::mlog!("dock 电量槽重建失败: {e:?}"),
                }
            }
        }
        // 几何每帧算一份：命中与绘制必须同源
        let tk = dw.t;
        let dragging = dw.drag_from.is_some();
        let mut geo = tk.geo(
            &cfg.dock,
            if dragging { None } else { Some(dw.px) },
            dw.ease,
        );
        // 松手回弹：各槽从「旧位置」滑到「新位置」（140ms easeOutCubic）
        if let Some(t0) = dw.settle_t0 {
            let u = now.duration_since(t0).as_secs_f32() / 0.14;
            if u < 1.0 {
                let e = 1.0 - (1.0 - u).powi(3);
                for (i, c) in geo.cx.iter_mut().enumerate() {
                    if let Some(old) = dw.settle_from.get(i) {
                        *c += (old - *c) * (1.0 - e);
                    }
                }
            } else {
                dw.settle_t0 = None;
            }
        }
        // demo/sweep 时用钉住的 x（否则真鼠标在哪气泡就去哪，截图不可复现）
        let hover_pt = if demo_x.is_some() || sweep_x.is_some() {
            px_in.map(|x| (x, tk.icon_bottom() - tk.size / 2.0))
        } else {
            ptr
        };
        // 指针压在铃铛上：不开图标放大（否则只有最后一个图标被吸大）；
        // 区域仍按 ease 放开，铃铛可点。
        let bell_hover = hover_pt
            .map(|(x, y)| minicard_cards::dock::hit_bell(&tk, &geo, x, y))
            .unwrap_or(false);
        // 状态格同理（E2）：指针落在任一状态格时整体按 px=None 重算 geo，
        // 抑制最后一个图标被吸大；命中优先级 状态格 > 图标/铃铛 在点击侧保证。
        let sys_hover = hover_pt.and_then(|(x, y)| minicard_cards::dock::hit_sys(&tk, &geo, x, y));
        if bell_hover || sys_hover.is_some() {
            geo = tk.geo(&cfg.dock, None, dw.ease);
        }
        let hover_i = hover_pt.and_then(|(x, y)| minicard_cards::dock::hit(&tk, &geo, x, y));
        // 四个弹层统一跟随当前帧 Dock：通知 / 音频 / 网络 / 电量都按 dock_overlay 的
        // 槽中线 + 条顶 − PANEL_GAP 算目标物理矩形；正在显示或仍在收起动画中的都要跟。
        // 只搬窗（SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE）并同步弹入锚点，不重画、不动焦点。
        let overlay_work = work_area(dw.hwnd).unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2));
        follow_overlays(
            wins,
            audio_panel,
            aux_panel,
            (dw.origin.0, dw.origin.1),
            dw.dpi,
            &geo,
            overlay_work,
        );

        // ── 通知融合：未读数 / 铃铛 / 到达提醒 ──
        // 未读数 300ms 刷一次（快照是 20 条内存拷贝，别每帧锁）；变了强制重绘
        if now >= dw.badges_at {
            dw.badges_at = now + Duration::from_millis(300);
            let (b, u) = if notify_enabled() {
                let snap = notify_service().snapshot();
                unread_badges(&cfg.dock.items, &snap)
            } else {
                (vec![0; cfg.dock.items.len()], 0)
            };
            if b != dw.badges || u != dw.unread {
                // 这 240ms 里：0→N 的角标「从无到有」长出来，N→M 的角标轻鼓一下；
                // 没变的角标不动（别让整条 Dock 的角标一起跳）
                if dw.badge_kind.len() != b.len() {
                    dw.badge_kind = vec![0; b.len()];
                    dw.badge_k = vec![1.0; b.len()];
                }
                for i in 0..b.len() {
                    let old = dw.badges.get(i).copied().unwrap_or(0);
                    let new = b[i];
                    dw.badge_kind[i] = if new == old {
                        0
                    } else if old == 0 {
                        1
                    } else {
                        2
                    };
                }
                dw.bell_kind = if u == dw.unread {
                    0
                } else if dw.unread == 0 {
                    1
                } else {
                    2
                };
                if dw.bell_kind > 0 || dw.badge_kind.iter().any(|k| *k > 0) {
                    dw.badge_t0 = Some(now);
                }
                dw.badges = b;
                dw.unread = u;
                dw.last_sig = 0;
            }
        }
        // 到达提醒：新消息 → 铃铛摆一下（ticker 自己走 alpha 进场）
        let arrived = poll_ticker(ticker_poll, &cfg, now);
        if arrived {
            dw.bell_ring_t0 = Some(now);
        }
        if !dw.input_interactive {
            // 隐藏/滑移途中不保留任何会落进顶部预留的浮动内容（包括验收注入的提醒）。
            if let Ok(mut g) = TICKER.lock() {
                *g = None;
            }
            TICKER_VISIBLE.store(false, Ordering::Relaxed);
        }
        // ticker 压在指针下就续命（4s → 每次 +0.8s），点它由 DockClick 分支处理
        let ticker_hover = {
            let g = TICKER.lock().unwrap();
            match g.as_ref() {
                Some(st) => {
                    let cx = st
                        .icon_idx
                        .and_then(|i| geo.cx.get(i).copied())
                        .unwrap_or(geo.bell_cx);
                    hover_pt
                        .map(|(x, y)| minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y))
                        .unwrap_or(false)
                }
                None => false,
            }
        };
        tick_ticker(now, frame_dt, ticker_hover);
        let (ticker_a, ticker_animating) = {
            let g = TICKER.lock().unwrap();
            match g.as_ref() {
                Some(st) => (st.a, (st.a - st.target).abs() > 0.01),
                None => (0.0, false),
            }
        };
        if ticker_animating {
            dock_busy = true;
        }
        // 跨进程点击穿透：WS_EX_TRANSPARENT 是整窗开关，而视觉窗常驻整块 1468×236
        // 预留区。只有真实 OS 指针压在可见交互面（圆角条/放大图标/到达提醒），或正在
        // 按住拖拽时，才撤掉透明样式接鼠标；透明预留、气泡、放大余量带一律放给下层应用。
        // 悬停仍由全局 GetCursorPos 驱动，所以穿透状态不影响放大动画。
        let on_surface = if dw.input_interactive {
            let s = if dw.dpi > 0.0 { dw.dpi / 96.0 } else { 1.0 };
            let lx = (cursor_pt.x - dw.origin.0) as f32 / s;
            let ly = (cursor_pt.y - dw.origin.1) as f32 / s;
            let surface_hit = minicard_cards::dock::hit_surface(&tk, &geo, lx, ly)
                || TICKER.lock().unwrap().as_ref().is_some_and(|st| {
                    let cx = st
                        .icon_idx
                        .and_then(|i| geo.cx.get(i).copied())
                        .unwrap_or(geo.bell_cx);
                    minicard_cards::dock::hit_ticker(&tk, cx, ticker_a, lx, ly)
                });
            surface_hit
        } else {
            false
        };
        let holding = dw.drag_from.is_some()
            || DOCK_PRESS.lock().unwrap().is_some()
            || GetCapture() == dw.hwnd;
        set_dock_clickthrough(dw.hwnd, !dw.input_interactive || !(on_surface || holding));
        // Gate 5 液态玻璃交互输入（由 `liquid_host.sync` 写到该表面的 shader 指针光/水线 boost）：
        // 指针压在玻璃条内（或拖拽中，跟随拖拽 x 并夹到条内）才给指针光；按住/拖拽 = 加压。
        dw.liquid_ptr_dip = if dragging {
            let x = dw.drag_x.clamp(geo.bar.left, geo.bar.right);
            let y = ptr
                .map(|p| p.1)
                .unwrap_or(tk.icon_bottom() - tk.size * 0.5)
                .clamp(geo.bar.top, geo.bar.bottom);
            Some((x, y))
        } else {
            ptr.and_then(|(x, y)| {
                let in_bar = x >= geo.bar.left
                    && x <= geo.bar.right
                    && y >= geo.bar.top
                    && y <= geo.bar.bottom;
                in_bar.then_some((x, y))
            })
        };
        dw.liquid_press = holding && dw.liquid_ptr_dip.is_some();

        // ── 铃铛/角标的交互动效（与 ticker 同一条帧时间基） ──
        // 按下 0.90 / hover 1.07 / 静止 1.0：临界阻尼弹簧（τ=45ms，无过冲）
        dw.bell_press = BELL_PRESS.load(Ordering::Relaxed);
        let bell_target = if dw.bell_press {
            0.90
        } else if bell_hover {
            1.07
        } else {
            1.0
        };
        let (bk, bv) = spring_step(dw.bell_k, dw.bell_k_v, bell_target, frame_dt, 0.045);
        dw.bell_k = bk;
        dw.bell_k_v = bv;
        let bell_moving = (dw.bell_k - bell_target).abs() > 0.002 || dw.bell_k_v.abs() > 0.01;
        if !bell_moving {
            dw.bell_k = bell_target;
            dw.bell_k_v = 0.0;
        }
        let bell_rot = dw
            .bell_ring_t0
            .map(|t0| minicard_cards::dock::bell_ring_deg(now.duration_since(t0).as_secs_f32()))
            .unwrap_or(0.0);
        if dw.bell_ring_t0.is_some_and(|t0| {
            now.duration_since(t0).as_secs_f32() >= minicard_cards::dock::BELL_RING_S
        }) {
            dw.bell_ring_t0 = None;
        }
        // 角标弹出：0→N 用 easeOutBack（0 → 1，过冲 ~10%），N→M 轻鼓 1.12 → 1.0
        let badge_p = dw
            .badge_t0
            .map(|t0| now.duration_since(t0).as_secs_f32() / minicard_cards::dock::BADGE_POP_S)
            .unwrap_or(2.0);
        let badge_animating = badge_p < 1.0;
        if !badge_animating && dw.badge_t0.is_some() {
            dw.badge_t0 = None;
            dw.badge_kind.iter_mut().for_each(|k| *k = 0);
            dw.bell_kind = 0;
        }
        if dw.badge_k.len() != dw.badges.len() {
            dw.badge_k = vec![1.0; dw.badges.len()];
        }
        for i in 0..dw.badge_k.len() {
            dw.badge_k[i] = match dw.badge_kind.get(i).copied().unwrap_or(0) {
                1 if badge_animating => minicard_cards::dock::badge_pop_scale(badge_p),
                2 if badge_animating => minicard_cards::dock::badge_bump_scale(badge_p),
                _ => 1.0,
            };
        }
        let bell_badge_k = match dw.bell_kind {
            1 if badge_animating => minicard_cards::dock::badge_pop_scale(badge_p),
            2 if badge_animating => minicard_cards::dock::badge_bump_scale(badge_p),
            _ => 1.0,
        };
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if std::env::var("MC_DOCK_LOG").is_ok() {
            use std::sync::atomic::{AtomicU64, Ordering as O};
            static LAST: AtomicU64 = AtomicU64::new(0);
            let ms = t_start.elapsed().as_millis() as u64;
            if ms - LAST.load(O::Relaxed) >= 900 {
                LAST.store(ms, O::Relaxed);
                minicard_shell::mlog!(
                "dock 状态：px_in={:?} hover={:?} a={:.2} ease={:.2} cx8={:?} k8={:?} bottom={:.1} pt={:?}",
                px_in, hover_i, dw.bubble_a, dw.ease,
                geo.cx.get(8).copied(), geo.ks.get(8).copied(),
                tk.icon_bottom(), hover_pt
            );
            }
        }

        // 气泡：点击反馈（"启动中…"）优先，其次悬停的名字；120ms 淡入淡出
        let flash_left = dw
            .flash
            .as_ref()
            .map(|f| dw.flash_ms - now.duration_since(f.t0).as_secs_f32())
            .unwrap_or(-1.0);
        if flash_left <= 0.0 {
            dw.flash = None;
        }
        // 四个自有格子（音频/网络/电量/铃铛）悬停**不弹气泡**（2026-12-16 用户拍板：
        // 状态格的文字信息留给点击后的面板/气泡闪报，hover 只做高亮）；
        // 图标气泡（hover_i）与点击反馈（flash）不受影响
        let bubble_target = if dragging || ticker_a > 0.01 {
            0.0
        } else if flash_left > 0.0 || hover_i.is_some() {
            1.0
        } else {
            0.0
        };
        let dt_b = frame_dt;
        let bubble_moving = (dw.bubble_a - bubble_target).abs() > 0.001;
        if bubble_moving {
            let dv = dt_b / 0.12;
            dw.bubble_a = if bubble_target > dw.bubble_a {
                (dw.bubble_a + dv).min(1.0)
            } else {
                (dw.bubble_a - dv).max(0.0)
            };
        }
        let bubble_txt: Option<String> = if flash_left > 0.0 {
            dw.flash.as_ref().map(|f| f.text.clone())
        } else if dw.bubble_a > 0.01 {
            hover_i.and_then(|i| cfg.dock.items.get(i).map(|it| it.name.clone()))
        } else {
            None
        };
        // 锚点：点击反馈挂在**被点的那条图标**上（指针移到别的图标 / 移出条也不换锚），
        // 其余情况跟悬停图标；最后才退回指针位置。每帧重算 = 气泡跟着图标缩小、平移。
        let flash_anchor = if flash_left > 0.0 {
            dw.flash.as_ref().and_then(|f| f.anchor)
        } else {
            None
        };
        let (bubble_cx, bubble_icon_top) = bubble_geom(&geo, &tk, flash_anchor, hover_i, dw.px);
        let bubble = bubble_txt.as_ref().map(|s| minicard_cards::dock::Bubble {
            text: s.as_str(),
            cx: bubble_cx,
            // 图标视觉顶边：图标缩小/放大时气泡跟着上下走（用户：启动中气泡定在原地）
            icon_top: bubble_icon_top,
            alpha: dw.bubble_a,
        });

        // 外部拖进来的落点线优先（拖放时条不放大，用静止态几何）
        let ext_drop = crate::drop::ui();
        let drag_draw = ext_drop
            .map(|u| minicard_cards::dock::DragDraw {
                from: usize::MAX,
                x: u.x,
                insert: u.insert,
            })
            .or_else(|| {
                dw.drag_from.map(|from| {
                    // 插入位次：落在第 i 个槽中心右侧 → 插到 i+1；走到自己左边那半算原位
                    let mut insert = geo.cx.iter().filter(|&&c| c < dw.drag_x).count();
                    if insert > from {
                        insert -= 1;
                    }
                    minicard_cards::dock::DragDraw {
                        from,
                        x: dw.drag_x,
                        insert,
                    }
                })
            });
        let sig = (dw.ease * 4096.0) as u64 * 1_000_003
        + (dw.px * 8.0) as u64
        + hit.is_some() as u64
        + (dw.bubble_a * 1024.0) as u64 * 7919
        + hover_i.unwrap_or(999) as u64 * 31
        + flash_left.max(0.0) as u64 * 104_729
        + dw.drag_from.unwrap_or(999) as u64 * 31_337
        + (dw.drag_x * 8.0) as u64
        + dw.settle_t0.is_some() as u64 * 7
        + ext_drop.map(|u| u.insert as u64 + 1).unwrap_or(0) * 1_009
        + dw.unread as u64 * 3_337
        + dw.badges.iter().sum::<usize>() as u64 * 37
        + (ticker_a * 1024.0) as u64 * 17
        // 铃铛弹簧 / 摆动 / 角标弹出：不进去的话动画帧会被 sig 挡掉
        + (dw.bell_k * 4096.0) as u64 * 211
        + (bell_rot.abs() * 64.0) as u64 * 1_009
        + (badge_p.min(1.0) * 4096.0) as u64 * 53
        + (bell_badge_k * 4096.0) as u64 * 7
        + PANEL_OPEN.load(Ordering::Relaxed) as u64 * 1_003
        // 系统状态（E2）：快照序号变了（音量/网络/电量更新）就得重画状态格；
        // 外部改音量走回调即时到，1s 内跟手的节拍由它保证（sig 每拍都算）
        + sys_snap.as_ref().map(|s| s.seq).unwrap_or(0) * 972_663
        + APANEL_OPEN.load(Ordering::Relaxed) as u64 * 5_009
        // 网络/电量页打开时对应状态格描边加深，关掉立刻恢复
        + AUX_OPEN_KIND.load(Ordering::Relaxed) as u64 * 7_919;
        // 静置兜底 1s 一回；悬停但指针不动**不重绘**（否则白烧 60fps）
        let idle_due = now >= dw.next_paint;
        let bell_anim = bell_moving || bell_rot.abs() > 0.01;
        let clean_pending = dw.needs_clean_paint && !dw.input_interactive;
        // Gate 5：液态激活时，自动避让滑入/滑出期间玻璃背景要跟着真实屏幕位置重采样，
        // 不能只靠根 Offset 平移旧画面（那样会短暂带着滑出前/屏外采样的旧背景）。
        // 未挂接/回退时保持原逻辑（滑动期间不重画 D2D）。
        let liquid_sliding = dw.slide > 0.0
            && dw.slide < 1.0
            && dw.gfx.as_ref().is_some_and(|g| g.liquid_attached());
        let allow_dock_paint = dw.input_interactive || clean_pending || liquid_sliding;
        // 隐藏时零 D2D 重绘；只在转不可交互的第一帧画一帧无气泡/无 ticker 的干净内容，
        // 清空交换链顶部 172 DIP 预留，根树下移后旧条带位置才是真透明。
        if allow_dock_paint
            && (clean_pending
                || moving
                || bubble_moving
                || sig != dw.last_sig
                || idle_due
                || dw.settle_t0.is_some()
                || glass_tweening
                || bell_anim
                || badge_animating)
        {
            dw.next_paint = now + Duration::from_millis(1000);
            let DockWin {
                gfx,
                t: tk,
                icons,
                badges,
                unread,
                badge_k,
                ..
            } = dw;
            let refs: Vec<Option<&ID2D1Bitmap1>> = icons.iter().map(|o| o.as_ref()).collect();
            let running = dw.running.clone();
            // 背板由合成器采样 + GPU 模糊，内容层不画壁纸切片
            let gg: Option<(&ID2D1Bitmap1, D2D_RECT_F)> = None;
            // 背板矩形跟着条的几何走（hover 时条会变宽/变高）
            if let Some(g) = gfx.as_ref() {
                g.set_backdrop_dip(
                    geo.bar.left,
                    geo.bar.top,
                    geo.bar.right - geo.bar.left,
                    geo.bar.bottom - geo.bar.top,
                    tk.radius,
                );
            }
            let paint_t0 = Instant::now();
            *DOCK_SNAP.lock().unwrap() = Some((*tk, geo.clone()));
            // 通知层：铃铛 hover 由当前指针判；ticker 锁要活到 paint 返回
            let paint_interactive = dw.input_interactive;
            let bell_hover = if paint_interactive {
                hover_pt
                    .map(|(x, y)| minicard_cards::dock::hit_bell(tk, &geo, x, y))
                    .unwrap_or(false)
            } else {
                false
            };
            let ticker_guard = TICKER.lock().unwrap();
            let ticker_draw = if paint_interactive {
                ticker_guard
                    .as_ref()
                    .map(|st| minicard_cards::dock::Ticker {
                        meta: st.meta.as_str(),
                        title: st.title.as_str(),
                        body: st.body.as_str(),
                        icon: st.icon_idx.and_then(|i| refs.get(i).and_then(|o| *o)),
                        cx: st
                            .icon_idx
                            .and_then(|i| geo.cx.get(i).copied())
                            .unwrap_or(geo.bell_cx),
                        alpha: st.a,
                    })
            } else {
                None
            };
            let notify_draw = minicard_cards::dock::NotifyDraw {
                badges,
                badge_k: badge_k.as_slice(),
                unread: *unread,
                bell_k: dw.bell_k,
                bell_rot,
                bell_badge_k,
                bell_hover,
                bell_active: paint_interactive && PANEL_OPEN.load(Ordering::Relaxed),
                ticker: ticker_draw,
            };
            // 系统状态格的绘制数据（E2）：快照引用直接借出（sys_snap 活到 paint 返回）
            let sys_draw = sys_snap.as_ref().and_then(|s| {
                if !(tk.sys_audio || tk.sys_network || tk.sys_battery) {
                    return None;
                }
                Some(minicard_cards::dock::SysDraw {
                    volume: s.audio.volume,
                    muted: s.audio.muted,
                    net: &s.net,
                    power: &s.power,
                    hover: if paint_interactive { sys_hover } else { None },
                    audio_active: paint_interactive && APANEL_OPEN.load(Ordering::Relaxed),
                    net_active: paint_interactive
                        && AUX_OPEN_KIND.load(Ordering::Relaxed) == AuxKind::Network.code(),
                    bat_active: paint_interactive
                        && AUX_OPEN_KIND.load(Ordering::Relaxed) == AuxKind::Battery.code(),
                })
            });
            let Some(gfx) = gfx.as_ref() else {
                return DockTickOutcome {
                    busy: dock_busy,
                    paint_ms: dock_paint_ms,
                    frame_step: dock_frame_step,
                    skip_frame: true,
                };
            };
            let bubble_draw = if paint_interactive {
                bubble.as_ref()
            } else {
                None
            };
            let drag_draw_opt = if paint_interactive {
                drag_draw.as_ref()
            } else {
                None
            };
            let r = minicard_cards::dock::paint(
                gfx,
                &te,
                &pal,
                tk,
                &cfg.dock,
                &geo,
                &refs,
                &running,
                gg,
                bubble_draw,
                drag_draw_opt,
                Some(&notify_draw),
                sys_draw.as_ref(),
            );
            drop(ticker_guard);
            let _ = r;
            dock_paint_ms = paint_t0.elapsed().as_secs_f32() * 1000.0;
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                dock_stats.draws += 1;
                dock_stats.us += dock_paint_ms as f64;
            }
            dw.last_sig = sig;
            dw.needs_clean_paint = false;
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DOCK_LOG").is_ok() {
                static LAST_PAINT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
                static DTS: std::sync::Mutex<Vec<f32>> = std::sync::Mutex::new(Vec::new());
                static DROPPED: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(0);
                let prev = *LAST_PAINT.lock().unwrap();
                *LAST_PAINT.lock().unwrap() = Some(now);
                if let Some(pv) = prev {
                    let d = (now - pv).as_secs_f32() * 1000.0;
                    if d > 0.0 && d < 500.0 {
                        DTS.lock().unwrap().push(d);
                    } else if d >= 500.0 {
                        // 静置/跳帧（paint gating）造成的长间隔单独计数：
                        // 它们是「没变化所以没画」，不是卡顿，不该混进 max
                        DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                let mut v = DTS.lock().unwrap();
                if v.len() >= 120 {
                    let n = v.len();
                    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let p50 = v[n / 2];
                    let p95 = v[n * 95 / 100];
                    let mx = v[n - 1];
                    let dropped = DROPPED.swap(0, std::sync::atomic::Ordering::Relaxed);
                    minicard_shell::mlog!(
                    "dock 帧间隔 p50 {p50:.1} / p95 {p95:.1} / max {mx:.1} ms（{n} 帧，跳帧 {dropped} 次）绘制 {dock_paint_ms:.2} ms"
                );
                    v.clear();
                }
            }
        }
        // 悬停/动画中：**每个显示帧**（绝对节拍 `next = prev + step`，不是 `now + step`），
        // 落后整帧就跳到下一个显示帧。刷新率来自所在显示器（MC_DOCK_HZ 只做台架覆盖）。
        if moving
            || hit.is_some()
            || bubble_moving
            || dragging
            || dw.settle_t0.is_some()
            || glass_tweening
            || ticker_animating
            || bell_anim
            || badge_animating
            || dock_slide_moving
        {
            let (next, _) = advance_deadline(dw.next_draw, now, dock_step);
            dw.next_draw = next;
        } else {
            dw.next_draw = now + Duration::from_millis(1000);
        }

        DockTickOutcome {
            busy: dock_busy,
            paint_ms: dock_paint_ms,
            frame_step: dock_frame_step,
            skip_frame: false,
        }
    }
}
