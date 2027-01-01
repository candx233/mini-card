//! live 启动初始化（从 `run()` 机械提取）：后台刷新线程、首屏卡片窗口、Dock 窗口。
//!
//! 不改变创建顺序/参数与首拍前的状态同步；`run()` 仍负责单实例、配置加载与主循环。

use super::*;

/// 启动天气刷新线程与 SMTC 音乐采样线程（原 `run()` 启动段内联块）。
pub(super) fn spawn_background_refreshers(wshared: wx::SharedWeather) {
    // 天气：起一个刷新线程。以前只有 `seed` —— 卡上那张是启动那一刻的缓存，一整天不动。
    // 现在：城市改了立刻刷，否则 10 分钟一轮（失败 30 秒后重试）。
    {
        let ws = wshared.clone();
        std::thread::spawn(move || {
            let mut seen = String::new();
            let mut last = Instant::now() - Duration::from_secs(3600);
            loop {
                let cfg = Config::load();
                let city = cfg.settings.weather_city.clone();
                let city_changed = city != seen;
                let due = last.elapsed() >= Duration::from_secs(600);
                if city_changed || due {
                    match wx::refresh_local(&ws) {
                        Ok(s) => {
                            seen = city;
                            last = Instant::now();
                            if s.days.is_empty() {
                                minicard_shell::mlog!(
                                    "天气已刷新：{} {}°（三日预报为空，源不可达）",
                                    s.city,
                                    s.temp
                                );
                            } else {
                                minicard_shell::mlog!(
                                    "天气已刷新：{} {}° 预报 {} 天",
                                    s.city,
                                    s.temp,
                                    s.days.len()
                                );
                            }
                        }
                        Err(e) => {
                            last = Instant::now() - Duration::from_secs(570);
                            minicard_shell::mlog!("天气刷新失败: {e}");
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }

    // SMTC 音乐：core 的 Sampler 每拍更新内部快照，这里只负责起线程 + 读。
    // 音乐卡不可见时降到 5s 一拍（SMTC 的 WinRT 查询不便宜）；200ms 一片的短睡保证
    // 「切回桌面」那拍 200ms 内就补一次，不会挂着上一首。
    std::thread::spawn(|| {
        let mut s = media::Sampler::new();
        let mut last = Instant::now() - Duration::from_secs(60);
        loop {
            let visible = minicard_core::util::kind_visible(CardKind::Music);
            let interval = if visible {
                Duration::from_millis(media::TICK_MS)
            } else {
                Duration::from_secs(5)
            };
            if last.elapsed() >= interval {
                let _ = s.tick();
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

/// 启动时按 `cfg.cards` 建桌面卡窗口（Dock 承接通知时跳过独立通知卡）。
/// 从 `run()` 启动段机械提取：窗口样式、层级、首帧状态与 PINNED 同步保持原样。
#[allow(clippy::too_many_arguments)]
pub(super) fn create_initial_cards(
    cfg: &Config,
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    z: minicard_core::config::ZOrder,
    dpi_sys: f32,
    blur: f32,
    frost: f32,
    wshared: &wx::SharedWeather,
    timing_seen: &mut Vec<(u32, &'static str)>,
) -> Result<Vec<CardWin>> {
    unsafe {
        let dock_notify = dock_notify_integrated(&cfg);
        let mut wins: Vec<CardWin> = Vec::new();
        // 启动日志去重：同一档刷新率只打一行（多屏不同档才各打一行）
        for (cfg_idx, card) in cfg
            .cards
            .iter()
            .enumerate()
            .filter(|(_, c)| c.enabled && !(dock_notify && c.kind == CardKind::Notify))
        {
            let (win_w, win_h) = (card.size[0], card.size[1]);
            let w_px = (win_w * dpi_sys / 96.0).round() as i32;
            let h_px = (win_h * dpi_sys / 96.0).round() as i32;
            let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            if matches!(z, minicard_core::config::ZOrder::Top) {
                ex |= WS_EX_TOPMOST;
            }
            let title: Vec<u16> = format!("MiniCardLive · {:?}", card.kind)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let hwnd = CreateWindowExW(
                ex,
                cls,
                windows::core::PCWSTR(title.as_ptr()),
                WS_POPUP,
                card.pos[0].round() as i32,
                card.pos[1].round() as i32,
                w_px,
                h_px,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;
            let dpi = {
                let d = GetDpiForWindow(hwnd);
                if d == 0 {
                    dpi_sys as u32
                } else {
                    d
                }
            } as f32;
            let gfx = new_card_gfx(
                hwnd,
                win_w,
                win_h,
                dpi,
                card.kind,
                BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
            )?;

            // 玻璃缓存：建窗后由 reslice 一次切好（固定 pad + 1/6 降采样），
            // 之后模糊滑条逐帧只糊小图，不再重切壁纸（见 reblur）。

            let now = Instant::now();
            let state = match card.kind {
                CardKind::Performance => State::Perf {
                    show_gpu: card.show_gpu,
                    tweens: [
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                        net::Tween::with_ms(0.0, 0.0, now, 950.0),
                    ],
                },
                CardKind::Disks => State::Disks {
                    warn90: card.warn90,
                },
                CardKind::Clock => {
                    let mut c = clock::Clock::new();
                    let (_, _, _, hh, mm, _) = now_parts();
                    c.snap(hh, mm);
                    State::Clock(c)
                }
                CardKind::NetRate => State::Net(net::NetState::new(0.0, 0.0, now)),
                CardKind::Pomodoro => State::Pomo(pomo_from_state(cfg.pomodoro.as_ref(), now)),
                CardKind::Todo => State::Todo(todo_items(&card.todo)),
                CardKind::Weather => State::Weather {
                    // 初值就取当前快照的 at：首次绘制之后只有「换了一版」才触发额外重绘
                    seen_at: wshared
                        .read()
                        .unwrap()
                        .as_ref()
                        .map(|s| s.at)
                        .unwrap_or(i64::MIN),
                },
                CardKind::Music => State::Music {
                    cover: None,
                    prev: None,
                    flip_t0: None,
                    flip_dir: 1.0,
                    flip_dir_run: 1.0,
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    demo_t0: None,
                    plan: music::FlipPlan::new(),
                    bad_cover: None,
                },
                CardKind::Calendar => {
                    let (y, m, d, _, _, _) = now_parts();
                    State::Calendar(calendar_of(y, m, d), 0, d)
                }
                CardKind::Notify => State::Notify {
                    motion: notify_card::Motion::new(),
                    show_body: cfg.settings.notify_show_body,
                    per_app: cfg.settings.notify_max_per_app.clamp(1, 3) as usize,
                    clear_armed: None,
                },
            };
            // Desktop 档：插到 Progman/WorkerW 锚点正上方（被普通窗口压住 = 与真卡同层）
            if matches!(z, minicard_core::config::ZOrder::Desktop) {
                if let Err(e) = minicard_shell::desktop::insert_above_desktop(hwnd) {
                    minicard_shell::mlog!("桌面层插入失败: {e:?}");
                }
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            PINNED.lock().unwrap().push((hwnd.0 as isize, card.pinned));
            // 显示同步：按这张卡所在显示器探测刷新率（多屏可以不同档）
            let timing = crate::display::detect(hwnd);
            log_timing_once(&timing, timing_seen);
            wins.push(CardWin {
                hwnd,
                gfx: Some(gfx),
                kind: card.kind,
                w: win_w,
                h: win_h,
                state,
                panel: false,
                panel_anim: None,
                panel_sigma: 0.0,
                panel_bd_last: (1.0, 1.0),
                panel_anchor: (0.0, 0.0),
                panel_bd_anchor: (0.0, 0.0),
                next_draw: Instant::now(),
                refresh: Duration::from_millis(card.refresh_ms.clamp(200, 60_000)),
                timing,
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                fps: FpsProbe::enabled().then(FpsProbe::new),
                id: card.id.clone(),
                cfg_idx,
                dpi,
                cover_at: Instant::now(),
                covered: false,
                draw_err: None,
            });
        }
        Ok(wins)
    }
}

/// 按配置创建 Dock 自绘窗口并完成首拍前探测（`dock.enabled=false` 返回 None）。
/// 从 `run()` 启动段机械提取；点击/运行点常驻线程由调用方在成功后启动。
#[allow(clippy::too_many_arguments)]
pub(super) fn create_initial_dock(
    cfg: &Config,
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    dpi_sys: f32,
    blur: f32,
    frost: f32,
    timing_seen: &mut Vec<(u32, &'static str)>,
) -> Result<Option<DockWin>> {
    if !cfg.dock.enabled {
        return Ok(None);
    }
    let mut dock_win: Option<DockWin> = None;
    unsafe {
        let d = cfg.dock.clone();
        // 状态格按当前采样解析（首次采样未落时电量槽先不占位，落了再由帧内对齐重建一次）
        if d.sys_audio || d.sys_network || d.sys_battery {
            sys_init();
        }
        let dk = minicard_cards::dock::Tokens::dock_with_power(&d, &sys_power());
        let w_px = (dk.w * dpi_sys / 96.0).round() as i32;
        let h_px = (dk.h * dpi_sys / 96.0).round() as i32;
        // 窗口 = 条 + 两侧预留（悬停外扩）/ 条高 + 顶部预留（气泡、菜单）；
        // `d.y` 的口径是「虚拟 92 框的上边缘」= 条顶 − 28（与外壳 dock_window_rect 一致）
        let x = (d.cx - dk.w / 2.0).round() as i32;
        let y = (d.y + minicard_core::config::Dock::MARGIN - dk.top).round() as i32;
        // 0.1.7 智能避让：Dock 恒置顶；旧的 dock.z 只保留配置兼容，不再参与运行时层级。
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let title: Vec<u16> = "MiniCardLive · Dock"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        match CreateWindowExW(
            ex,
            cls,
            windows::core::PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w_px,
            h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(hwnd) => {
                let dpi = {
                    let d = GetDpiForWindow(hwnd);
                    if d == 0 {
                        dpi_sys as u32
                    } else {
                        d
                    }
                } as f32;
                let w_p = (dk.w * dpi / 96.0).round() as u32;
                let h_p = (dk.h * dpi / 96.0).round() as u32;
                // 背板先不显示：Dock 的玻璃只盖「条」，等下面算出条的几何再交给合成器
                let gfx = new_dock_gfx(
                    hwnd,
                    w_p,
                    h_p,
                    dpi,
                    minicard_cards::dock::RADIUS,
                    BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
                )?;
                {
                    let geo0 = dk.geo(&d, None, 0.0);
                    gfx.set_backdrop_dip(
                        geo0.bar.left,
                        geo0.bar.top,
                        geo0.bar.right - geo0.bar.left,
                        geo0.bar.bottom - geo0.bar.top,
                        dk.radius,
                    );
                }
                // 图标：与外壳同一套缓存命名；内置回收站取系统回收站图标（满桶/空桶随当前状态）
                let mut icons: Vec<Option<ID2D1Bitmap1>> = Vec::new();
                for it in &d.items {
                    icons.push(dock_item_bitmap(&gfx, it));
                }
                let now0 = Instant::now();
                let mon = autohide::monitor_rects(hwnd)
                    .map(|(m, _)| m)
                    .unwrap_or_else(|| autohide::PixelRect::new(x, y, x + w_px, y + h_px));
                *DOCK_ORIGIN.lock().unwrap() = Some((x, y, dpi));
                let dk_dpi = dpi;
                let timing = crate::display::detect(hwnd);
                log_timing_once(&timing, timing_seen);
                let mut dw = DockWin {
                    hwnd,
                    gfx: Some(gfx),
                    t: dk,
                    icons,
                    origin: (x, y),
                    dpi: dk_dpi,
                    timing,
                    px: dk.w / 2.0,
                    ease: 0.0,
                    ease_v: 0.0,
                    ease_to: 0.0,
                    last_sig: 0,
                    next_draw: Instant::now(),
                    next_paint: Instant::now(),
                    last_t: Instant::now(),
                    running: vec![false; d.items.len()],
                    next_running: Instant::now(),
                    recycle_full: minicard_core::recycle::is_full(),
                    next_recycle: Instant::now() + Duration::from_millis(1000),
                    badges: vec![0; d.items.len()],
                    unread: 0,
                    badges_at: Instant::now(),
                    bell_press: false,
                    bell_k: 1.0,
                    bell_k_v: 0.0,
                    bell_ring_t0: None,
                    badge_t0: None,
                    badge_kind: vec![0; d.items.len()],
                    bell_kind: 0,
                    badge_k: vec![1.0; d.items.len()],
                    drag_from: None,
                    drag_x: 0.0,
                    settle_from: Vec::new(),
                    settle_t0: None,
                    bubble_a: 0.0,
                    flash: None,
                    flash_ms: 1.2,
                    auto: autohide::AutoHideState::default(),
                    observed_mode: autohide::DockMode::Normal,
                    mon,
                    last_probe: now0,
                    next_probe: now0,
                    slide: 0.0,
                    slide_v: 0.0,
                    slide_to: 0.0,
                    slide_offset_last: None,
                    input_interactive: false,
                    drop_registered: false,
                    needs_clean_paint: true,
                    liquid_ptr_dip: None,
                    liquid_press: false,
                };
                DOCK_HWND.store(dw.hwnd.0 as isize, Ordering::Relaxed);
                dock_note_recycle_idx(&d.items);
                // 首帧显示前先探测：若启动时前台已是最大化/全屏窗口，根偏移先就位，不闪露一条。
                dw.observed_mode = autohide::probe(dw.hwnd);
                let mut pt0 = POINT::default();
                let _ = GetCursorPos(&mut pt0);
                let hz0 = dock_hotzone(&dw, &d);
                let sig0 = autohide::DockSignals {
                    hotzone: autohide::cursor_in_bottom_hotzone((pt0.x, pt0.y), hz0),
                    on_dock: dw.pointer(dpi).is_some(),
                    dragging: false,
                    overlay_open: false,
                };
                let upd0 = dw.auto.update(dw.observed_mode, sig0);
                if upd0.mode_changed() {
                    minicard_shell::mlog!(
                        "Dock 避让：{} → {}",
                        upd0.previous.as_str(),
                        upd0.mode.as_str()
                    );
                }
                let target0 = autohide::slide_target(dw.auto.mode(), dw.auto.revealed());
                dw.slide = target0;
                dw.slide_to = target0;
                dw.slide_v = 0.0;
                dw.last_probe = Instant::now();
                dw.next_probe = dw.last_probe + autohide::PROBE_INTERVAL;
                let init_at = dw.last_probe;
                sync_dock_interaction(&mut dw, &d, target0 == 0.0, init_at);
                // 首拍按真实指针判定前先保持跨进程穿透，避免透明预留盖住启动瞬间的点击。
                set_dock_clickthrough(dw.hwnd, true);
                sync_dock_root_offset(&mut dw, true);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                minicard_shell::mlog!("Dock 自绘：{} 项，窗口 {}×{}", d.items.len(), w_px, h_px);
                dw.next_draw = Instant::now();
                dw.next_paint = dw.next_draw;
                dw.last_t = dw.next_draw;
                // 验收钩子：把 Dock 首帧读回成 BGRA（真机角标/铃铛取证，不依赖截图）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Ok(path) = std::env::var("MC_DOCK_DUMP") {
                    if let Some(gfx) = dw.gfx.as_mut() {
                        gfx.dump = Some(std::path::PathBuf::from(path));
                    }
                }
                // 验收钩子：Dock 逐帧序列（验 ticker 长大 / 铃铛摆动 / 角标弹出）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Ok(dir) = std::env::var("MC_DOCK_DUMP_SEQ") {
                    let p = std::path::PathBuf::from(dir);
                    std::fs::create_dir_all(&p).ok();
                    if let Some(gfx) = dw.gfx.as_mut() {
                        gfx.dump_seq = Some(p);
                        gfx.dump_seq_left.set(400);
                    }
                }
                dock_win = Some(dw);
            }
            Err(e) => minicard_shell::mlog!("Dock 窗口创建失败: {e:?}"),
        }
    }
    Ok(dock_win)
}
