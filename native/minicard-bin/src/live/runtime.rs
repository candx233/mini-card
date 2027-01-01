use super::*;

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
mod devhooks;
mod dock_events;
mod dock_tick;
mod liquid_host;
mod setup;
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
use devhooks::*;
use dock_events::*;
use dock_tick::*;
use liquid_host::*;
use setup::*;

pub fn run(
    mut cfg: Config,
    te: Arc<TextEngine>,
    pal_in: Palette,
    blur_in: f32,
    topmost: bool,
    exit_after: Option<u64>,
) -> Result<()> {
    // 热载用：强调色/主题/玻璃厚度改完不必重启绘制进程
    let mut rt = LiveRuntime::new();
    // Gate 3 液态玻璃（默认 classic 关闭；[liquid_glass] mode=auto + enabled_roles 含 card 才启用）
    let mut liquid_host = LiquidHost::new();
    let mut pal = pal_in;
    let mut blur = blur_in;
    // 玻璃厚度 / 模糊的「当前值 → 目标值」补间：设置页滑块现在以 ~20Hz 流式写 config，
    // 原生进程不再一帧跳到新值（用户说的「卡片一帧变化」），而是按帧追过去。
    // 两套目标都读校准后的有效档位；blur 存的是由新档位换算后的实际 σ（DIP）。
    let initial_profile = cfg.settings.effective_glass_profile();
    let mut glass_target = initial_profile.thickness as f32;
    let mut glass_cur = glass_target;
    let mut frost_cur = glass::frost_strength(glass_cur);
    let mut blur_target = blur;
    let mut tween_t0: Option<Instant> = None;
    // 通知卡总开关：关着时即使 config 里有通知卡，也不启动轮询
    set_notify_enabled(notify_wanted(&cfg));
    // 验收钩子 `MC_TEST_DRAW_ERR=1`：让第一张要画的卡下一次绘制失败一次（见 `draw_one`）。
    // 只在启动时读一次环境变量；不设时后面每帧只是一次 Relaxed 原子读，行为与以前一致。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if std::env::var_os("MC_TEST_DRAW_ERR").is_some() {
        TEST_DRAW_ERR.store(true, Ordering::Relaxed);
    }
    // 层级以 config 的 z_order 为准；`--live-topmost` 只是取证覆盖
    let z = if topmost {
        minicard_core::config::ZOrder::Top
    } else {
        cfg.settings.z_order
    };
    minicard_shell::mlog!("live：层级 {:?}", z);

    // 单实例：两个 live 叠在同一位置时，点击会落到「上面那个进程」的窗口上，
    // 排查起来像「点了没反应」。用命名互斥量挡掉。
    {
        use windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        use windows::Win32::System::Threading::CreateMutexW;
        // 取证/沙箱实例可用 MC_LIVE_INSTANCE=<后缀> 起第二份，不动用户正在跑的 live；
        // 生产不设该变量 → 名字与以前完全一致。
        let mut instance = "MiniCardNativeLiveSingleInstance".to_owned();
        if let Ok(suffix) = std::env::var("MC_LIVE_INSTANCE") {
            let suffix = suffix.trim();
            if !suffix.is_empty() {
                instance.push('-');
                instance.push_str(suffix);
            }
        }
        let name: Vec<u16> = instance.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe { CreateMutexW(None, true, windows::core::PCWSTR(name.as_ptr())) };
        match h {
            Ok(m) => {
                if windows::core::Error::from_thread().code() == ERROR_ALREADY_EXISTS.to_hresult() {
                    let _ = unsafe { windows::Win32::Foundation::CloseHandle(m) };
                    minicard_shell::mlog!("已有 live 实例在跑，退出");
                    return Ok(());
                }
                // 句柄故意不关（HANDLE 没有 Drop），进程退出时由系统释放
                let _keep = m;
            }
            Err(e) => minicard_shell::mlog!("单实例互斥量创建失败: {e:?}"),
        }
    }

    // 启动清理：点通知时会把系统通知库拷到 `%TEMP%\minicard-wpn-<pid>-<stamp>`，正常读完即删；
    // 进程崩在点击路径才会残留。这里顺手清掉超过 1 小时的（正在点的那份 mtime 是新的，不动）。
    let stale = minicard_core::notify_launch::cleanup_stale_temp(Duration::from_secs(3600));
    if stale > 0 {
        minicard_shell::mlog!("启动清理：删掉 {stale} 个残留的临时通知库目录");
    }

    let snap: SharedSnap = data::spawn_sampler();
    let wshared = wx::SharedWeather::default();
    wx::seed(&wshared);
    spawn_background_refreshers(wshared.clone());

    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let cls = w!("MiniCardNativeLive");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            minicard_shell::mlog!(
                "RegisterClassW 失败: {:?}",
                windows::core::Error::from_thread()
            );
            return Err(windows::core::Error::from_thread());
        }
        let dpi_sys = GetDpiForSystem() as f32;
        // 通知融合进 Dock 时，不再单建通知卡窗（改由贴靠面板承载）
        // 启动日志去重：同一档刷新率只打一行（多屏不同档才各打一行）
        let mut timing_seen: Vec<(u32, &'static str)> = Vec::new();
        let mut wins = create_initial_cards(
            &cfg,
            cls,
            hinst,
            z,
            dpi_sys,
            blur,
            frost_cur,
            &wshared,
            &mut timing_seen,
        )?;
        // 磁吸参数 + 辅助线窗口
        SNAP_ON.store(
            cfg.settings.snap_on_drag,
            std::sync::atomic::Ordering::Relaxed,
        );
        SNAP_GAP.store(
            cfg.settings.card_gap.round() as i32,
            std::sync::atomic::Ordering::Relaxed,
        );
        let _ = crate::guide::ensure_overlay();
        // ── Dock 自绘（唯一路径：dock.enabled） ──
        minicard_shell::mlog!(
            "dock 配置：enabled={} items={} 配置目录={:?}",
            cfg.dock.enabled,
            cfg.dock.items.len(),
            minicard_core::config::dir()
        );
        let mut dock_win = create_initial_dock(&cfg, cls, hinst, dpi_sys, blur, frost_cur, &mut timing_seen)?;
        if dock_win.is_some() {
            rt.dock_tasks.spawn_running_watcher();
            rt.dock_tasks.spawn_click_worker();
        }

        minicard_shell::mlog!(
            "live：{} 张卡窗口（磁吸 {}，固定间距 {}px）",
            wins.len(),
            if cfg.settings.snap_on_drag {
                "开"
            } else {
                "关"
            },
            cfg.settings.card_gap
        );

        // 通知面板：常驻隐藏窗（铃铛点开）。窗口类名与卡相同 → 全局热键枚举得到，
        // 主程序那边会把它固定隐藏（见 src-tauri 的 toggle_cards）。
        // 只要走原生 Dock 就先建好（`dock.notify` 动态开关时不用重启）。
        {
            match spawn_notify_panel(cls, hinst, &cfg, blur, frost_cur, dpi_sys) {
                Ok(panel) => wins.push(panel),
                Err(e) => minicard_shell::mlog!("通知面板创建失败: {e:?}"),
            }
            // 音频面板（E3）：常驻隐藏窗，Dock 开着就先建好（点音频格才显示）。
            // sysstatus worker 只在 Dock 开着且任一状态开关开时起（采样只服务状态格）。
            if cfg.dock.enabled
                && (cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery)
            {
                sys_init();
            }
            // 验收钩子：启动即打开面板（离屏/真机截图用，正常路径靠点铃铛）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DOCK_NOTIFY_OPEN").is_ok() {
                panel_show(&mut wins, &cfg);
            }
            // 验收钩子：注入一条假到达提醒（不依赖真通知；只影响本次进程）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DOCK_TICKER_DEMO").is_ok() {
                let icon_idx = dock_item_for_app(&cfg.dock.items, "微信");
                *TICKER.lock().unwrap() = Some(TickerState {
                    item_id: 0,
                    meta: "微信 · 刚刚".to_string(),
                    title: "文件传输助手".to_string(),
                    body: "周报.pdf 已收到，共 2 个文件".to_string(),
                    icon_idx,
                    until: Instant::now() + Duration::from_secs(120),
                    a: 1.0,
                    target: 1.0,
                });
                TICKER_VISIBLE.store(true, Ordering::Relaxed);
            }
            // 验收钩子：把面板首帧读回成 BGRA（面板在桌面层被窗口盖住也能验内容）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Ok(path) = std::env::var("MC_DOCK_NOTIFY_DUMP") {
                if let Some(win) = wins.iter_mut().find(|w| w.panel) {
                    if let Some(g) = win.gfx.as_mut() {
                        g.dump = Some(std::path::PathBuf::from(path));
                    }
                }
            }
        }

        // 音频面板常驻隐藏窗（E3）：创建失败只是点音频格没反应，不拖垮整条 Dock
        let mut audio_panel: Option<AudioPanel> =
            match AudioPanel::spawn(cls, hinst, &cfg, blur, frost_cur, dpi_sys) {
                Ok(p) => Some(p),
                Err(e) => {
                    minicard_shell::mlog!("音频面板创建失败: {e:?}");
                    None
                }
            };
        // 网络 / 电量页面共用一扇常驻隐藏窗（创建失败只是这两格点不开，不影响音频与 Dock）
        let mut aux_panel: Option<AuxPanel> = match AuxPanel::spawn(cls, hinst, &cfg, blur, frost_cur, dpi_sys)
        {
            Ok(p) => Some(p),
            Err(e) => {
                minicard_shell::mlog!("状态面板创建失败: {e:?}");
                None
            }
        };

        // 帧循环：自节拍 16.667ms（与单窗模式同一套），消息循环与绘制交替
        let _timer = windows::Win32::Media::timeBeginPeriod(1);
        let t_start = Instant::now();
        // 上一拍的数据健康度（只在换档时唤醒卡片，别每帧都叫）
        let mut last_health = DataHealth::Empty;
        // 配置指纹：5 个段文件的 mtime/size + inbox 的最大 seq（P0 起不再是单一 config.toml）
        let mut cfg_stamp = Config::stamp();
        // 指纹查询要读 5 个文件 + 扫两遍 inbox：限到 ~40Hz。上游最快也就 25Hz
        // （壳拖玻璃滑杆时的落盘节拍），查得比它勤纯属白烧 CPU。
        let mut cfg_stamp_at = Instant::now();
        // 诊断（MC_DRAW_LOG=1）：帧循环的耗时账本，2 秒打一行 —— 用来区分
        // 「画得太多」和「单帧太贵」。只读不改变行为。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_last = Instant::now();
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_iters = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_busy_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_draws = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_draw_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_end_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_present_us = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_dock_draws = 0u64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_dock_us = 0f64;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_kind_draws = [0u64; 10];
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let mut st_cover_skips = 0u64;
        let mut rects_at = Instant::now();
        loop {
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                st_iters += 1;
            }
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let st_iter_t0 = Instant::now();
            // 先把消息吃完
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    // 退出前统一落盘：ESC / 壳关进程 / 会话结束都走这里。
                    flush_now(&mut cfg, "收到 WM_QUIT");
                    clean_exit();
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Some(limit) = exit_after {
                if t_start.elapsed().as_millis() as u64 >= limit {
                    flush_now(&mut cfg, "台架 --exit-after 到点");
                    clean_exit();
                }
            }
            // 窗口消息里只记事件；动作在这里做（能正常借用 wins/cfg/te）
            let events: Vec<UiEvent> = { EVENTS.lock().unwrap().drain(..).collect() };
            let mut dock_need_rebuild = false;
            for ev in events {
                match ev {
                    // 关机/退出：先落盘，`Exit` 排在 `Flush` 后面（入队顺序就是约定）。
                    // 关机时也把当前几何写一次 —— 拖到一半的卡不会丢在内存里。
                    UiEvent::Flush(why) => {
                        if rt.flush_dedupe.due(Instant::now()) {
                            flush_now(&mut cfg, why);
                        }
                    }
                    UiEvent::Exit => {
                        flush_now(&mut cfg, "落盘后退出");
                        clean_exit();
                    }
                    UiEvent::DisplayChanged => {
                        // 屏/DPI 变了：按当前窗口 DPI 重采样 + 重切玻璃 + 夹回工作区；Dock 在此重建
                        handle_display_changed(
                            &mut wins,
                            dock_win.as_mut(),
                            &cfg,
                            blur,
                            frost_cur,
                            &mut rt.display_debounce,
                        );
                        // 面板不再因换屏直接收起：只有像素密度真的变了才重建一次 Gfx（落新 DPI 的
                        // 最终矩形），保留已打开的页 / 密码输入 / 滚动位置，不重播打开动画；
                        // 同 DPI 仅换屏则原地搬窗+按需 resize。锚点已不存在（Dock 关了）才正常收起。
                        let ctx = dock_win.as_ref().map(|dw| {
                            let geo = dw.t.geo(&cfg.dock, None, dw.ease);
                            let work =
                                work_area(dw.hwnd).unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2));
                            ((dw.origin.0, dw.origin.1), dw.dpi, geo, work)
                        });
                        if let Some(ap) = audio_panel.as_mut() {
                            let place = ctx.as_ref().and_then(|(o, d, g, w)| {
                                dock_overlay::place_at(OverlayAnchor::Audio, *o, *d, g, *w)
                            });
                            ap.on_display_changed(place, &cfg, blur, frost_cur);
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            let anchor = match aux.kind {
                                AuxKind::Network => OverlayAnchor::Network,
                                AuxKind::Battery => OverlayAnchor::Battery,
                            };
                            let place = ctx.as_ref().and_then(|(o, d, g, w)| {
                                dock_overlay::place_at(anchor, *o, *d, g, *w)
                            });
                            aux.on_display_changed(place, &cfg, blur, frost_cur);
                        }
                    }
                    UiEvent::Click { hwnd, x, y } => {
                        click(&mut wins, &mut cfg, &te, &pal, HWND(hwnd as *mut _), x, y);
                    }
                    UiEvent::Wheel { hwnd, delta } => {
                        // 通知总开关关闭：滚轮不能把 NotifyService 再拉起来（隐私承诺：关掉立即停读）。
                        if !notify_enabled() {
                            continue;
                        }
                        let Some(win) = wins.iter_mut().find(|w| w.hwnd.0 as isize == hwnd) else {
                            continue;
                        };
                        if let State::Notify {
                            motion,
                            show_body,
                            per_app,
                            clear_armed,
                        } = &mut win.state
                        {
                            let tk = notify_card::Tokens::notify(win.w, win.h);
                            let snap = notify_service().snapshot();
                            let opts = notify_card::Options {
                                show_body: *show_body,
                                per_app: *per_app,
                                clear_armed: clear_armed.is_some(),
                                scrim: 0.0,
                                ..Default::default()
                            };
                            // 连续滚动（2026-11-09 用户拍板）：按像素补间，不再整页翻
                            let max = notify_card::max_scroll_px(&tk, Some(&snap), opts, motion);
                            let step = notify_card::wheel_step_px(&tk);
                            // WM_MOUSEWHEEL：delta > 0 = 向上滚 = 内容下移 = offset 减小
                            let dir = if delta > 0 { -1.0 } else { 1.0 };
                            motion.scroll_by(dir * step, max, Instant::now());
                            win.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AudioDown { x, y } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            // 收起动画的 260ms 里窗口还可见可点：那时不接单（点它等于点空气）
                            if ap.open {
                                ap.on_down(x, y);
                                ap.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AudioMove { x, y } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_move(x, y);
                            // 滑条拖动与滚动条拖动都要实时画：以前只认滑条，
                            // 拖滚动条时 on_move 改了布局却没人paint，内容/手柄全程不动、
                            // 松手才跳过去（用户实报「滚动条没做成无极拖动」）
                            if ap.dragging || ap.sb_drag.is_some() {
                                ap.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AudioUp => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_up();
                            ap.paint(&te, &pal);
                        }
                    }
                    UiEvent::AudioWheel { delta } => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.on_wheel(delta);
                            ap.paint(&te, &pal);
                        }
                    }
                    UiEvent::AudioEsc => {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.hide();
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AudioFocusLost => {
                        // 过期事件守卫：整窗重建（show/relayout）销毁旧窗时会排一发
                        // KillFocus，而新窗此刻已是前台——那一发不是真失焦，不收。
                        let fg = GetForegroundWindow().0 as isize;
                        let stale = fg != 0 && fg == APANEL_HWND.load(Ordering::Relaxed);
                        // 点 Dock 音频格：KillFocus 先到（按下时焦点切到 Dock），
                        // 抬手的 DockClick 还没处理——这一发不收、交给 DockClick 的
                        // 开关分支定夺。否则它的 hide 先跑，DockClick 再按「已关」
                        // 重新打开，用户实报「再点一下不收起」（运行日志时序实证：
                        // 收起 → 约 100ms（一次点击按下时长）→ 通知收起+音频打开，
                        // 正是 KillFocus / DockClick 两段在同一只手点击里先后到达）。
                        let to_dock = fg != 0 && fg == DOCK_HWND.load(Ordering::Relaxed);
                        if !stale && !to_dock {
                            if let Some(ap) = audio_panel.as_mut() {
                                // 用户已经点到别的窗口：收起即可，别再把焦点从他刚点的窗口抢走。
                                ap.hide_on_focus_lost();
                            }
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::AuxDown { x, y } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_down(x, y, &te, &pal, blur, &cfg);
                                aux.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxMove { x, y } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_move(x, y);
                            if aux.sb_drag.is_some() {
                                aux.paint(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxUp => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_up();
                        }
                    }
                    UiEvent::AuxWheel { delta } => {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.on_wheel(delta);
                        }
                    }
                    UiEvent::AuxEsc => {
                        let mut closed_panel = true;
                        if let Some(aux) = aux_panel.as_mut() {
                            // 目标为密码页 / 正在密码页：Esc 等同头部返回箭头（丢弃已输入、回到列表）；
                            // 其他情况（目标为列表页）仍收起整页并归还焦点。
                            let password_side = aux.pager.target()
                                == minicard_cards::netpanel::Page::Password
                                || aux.password.is_some();
                            if aux.open && password_side {
                                aux.back_to_list(&te, &pal, blur, &cfg);
                                closed_panel = false;
                            } else {
                                aux.hide();
                            }
                        }
                        if closed_panel {
                            if let Some(dw) = dock_win.as_mut() {
                                dw.last_sig = 0;
                                dw.next_draw = Instant::now();
                            }
                        }
                    }
                    UiEvent::AuxChar(code) => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_char(code, &te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxBackspace => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_backspace(&te, &pal);
                            }
                        }
                    }
                    UiEvent::AuxEnter => {
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                aux.on_enter(&te, &pal, blur, &cfg);
                            }
                        }
                    }
                    UiEvent::AuxPaste => {
                        if let Some(text) = clipboard_text() {
                            if let Some(aux) = aux_panel.as_mut() {
                                if aux.open {
                                    aux.on_paste(&text, &te, &pal);
                                }
                            }
                        }
                    }
                    UiEvent::AuxFocusLost => {
                        // 与音频面板同一条过期守卫：整窗重建销毁旧窗产生的 KillFocus 不算失焦
                        let fg = GetForegroundWindow().0 as isize;
                        let stale = fg != 0 && fg == AUX_HWND.load(Ordering::Relaxed);
                        let to_dock = fg != 0 && fg == DOCK_HWND.load(Ordering::Relaxed);
                        if !stale && !to_dock {
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide_on_focus_lost();
                            }
                        }
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                            dw.next_draw = Instant::now();
                        }
                    }
                    UiEvent::DockClick { x, y } => {
                        handle_dock_click(
                            &mut wins,
                            &cfg,
                            blur,
                            frost_cur,
                            &mut dock_win,
                            &mut audio_panel,
                            &mut aux_panel,
                            &rt.dock_tasks,
                            x,
                            y,
                        );
                    }
                    UiEvent::DockDrop { x } => {
                        handle_dock_drop(
                            &mut cfg,
                            &mut dock_win,
                            &mut audio_panel,
                            &mut aux_panel,
                            x,
                        );
                    }
                    UiEvent::DockMenu { x, y, .. } => {
                        if handle_dock_menu(
                            &mut cfg,
                            &te,
                            &pal,
                            blur,
                            frost_cur,
                            &mut dock_win,
                            &mut audio_panel,
                            &mut aux_panel,
                            x,
                            y,
                        ) {
                            dock_need_rebuild = true;
                        }
                    }
                    UiEvent::DragEnd { hwnd } => {
                        drag_end(&mut wins, &mut cfg, HWND(hwnd as *mut _));
                    }
                }
            }

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if run_event_hooks(
                &mut cfg,
                &mut wins,
                &mut dock_win,
                &mut audio_panel,
                &mut aux_panel,
                t_start,
                blur,
                frost_cur,
            ) {
                dock_need_rebuild = true;
            }
            // 工作线程跑完的点击结果 → 改气泡文案（与已删除的旧 WebView 版 `dock.html` 的
            // 「已最小化 / 已切到前台 / 失败：…」同口径）
            let click_done = rt.dock_tasks.take_click_result();
            if let Some((i, r)) = click_done {
                rt.dock_tasks.finish_click_result();
                if let Some(dw) = dock_win.as_mut() {
                    let opened = cfg.dock.items.get(i).is_some_and(|it| it.is_recycle_bin());
                    let (txt, ms) = match r.as_str() {
                        "launched" => (if opened { "已打开" } else { "已启动" }.to_string(), 1.5),
                        "minimized" => ("已最小化".to_string(), 1.2),
                        "activated" => ("已切到前台".to_string(), 1.2),
                        other => (format!("打开失败：{other}"), 2.2),
                    };
                    // 结果气泡继续挂在那条图标上（下标可能因中途重建越界 → 画的时候兜底）
                    dw.flash = Some(Flash {
                        text: txt,
                        t0: Instant::now(),
                        anchor: Some(i),
                    });
                    dw.flash_ms = ms;
                    dw.last_sig = 0;
                }
            }
            if crate::drop::take_dropped() {
                dock_need_rebuild = true;
            }
            if dock_need_rebuild {
                if let Some(dw) = dock_win.as_mut() {
                    if let Err(e) = dock_rebuild(dw, &cfg, blur, frost_cur) {
                        minicard_shell::mlog!("dock 重建失败：{e:?}");
                    }
                }
            }

            let now = Instant::now();
            // 点击期间主循环的最大停顿（判据：点了之后 UI 不该停）——真机验收用
            rt.dock_tasks.note_frame_gap(now);
            if let Some(ms) = rt.dock_tasks.take_click_report_ms() {
                minicard_shell::mlog!("点击期间主循环最大停顿 {ms:.1} ms");
            }
            let (y, mo, d, hh, mm, _) = now_parts();
            let date = date_text(y, mo, d, now_parts().5);
            let lunar_txt = lunar::lunar_text(y, mo, d).unwrap_or_default();

            // ── 采样健康度：性能/磁盘/网络三卡的「等待数据…／数据异常」都按它判 ──
            // 判据与已删除的旧 WebView 版浏览器同一条（`card.html::computeState`）：没有快照 = 空态，
            // 3.5s 没有新值 = 异常。`at` 由采样线程每拍打（`data::DataSnapshot::at`），
            // 不能拿「数值变了没有」去推 —— 空载机器的 CPU/内存/网速/盘占用能一连几秒一模一样。
            let health = {
                let s = snap.read().unwrap();
                DataHealth::of(s.at, unix_ms())
            };
            // 健康度换档（正常 ↔ 空/异常）的那一拍立刻重绘：数据断了以后不会再有
            // 采样事件叫醒卡片，光等 refresh 节拍最多要 60s 才看见「数据异常」。
            if health != last_health {
                last_health = health;
                for win in wins.iter_mut() {
                    if matches!(
                        win.kind,
                        CardKind::Performance | CardKind::Disks | CardKind::NetRate
                    ) {
                        win.next_draw = now;
                    }
                }
            }

            // ── 天气刷新后立刻重绘 ──
            // 天气卡的 refresh_ms 会被钳到 60s，而天气线程是 10 分钟一轮；不在这里唤醒的话，
            // 新天气最多要等 60s 才上屏（且「城市改了 → 立刻刷」也看不见）。
            {
                let cur = wshared
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|s| s.at)
                    .unwrap_or(i64::MIN);
                for win in wins.iter_mut() {
                    if let State::Weather { seen_at } = &win.state {
                        if *seen_at != cur {
                            win.next_draw = now;
                        }
                    }
                }
            }

            // ── 磁盘卡高度跟盘数走（派生值，绝不写回 config） ──
            // 1 盘 60 / 2–3 盘 120 / 4–5 盘 180，与 `config::disk_height_px` 同源。
            // 只在数据新鲜时跟随：采样没到、或中途断了，都保持当前高度
            // （不然启动瞬间会先缩成 180 的空档再弹回来）。拖动中跳过 ——
            // 换尺寸会跟磁吸/落点吸附打架（外壳 `sync_disk_height` 同一条规则）。
            {
                let disk_n = snap.read().unwrap().disks.len();
                let dragging = DRAG.lock().unwrap().is_some();
                for win in wins.iter_mut() {
                    let Some(want) = disk_height_for(win.kind, win.h, disk_n, health, dragging)
                    else {
                        continue;
                    };
                    match set_card_height(
                        win,
                        want,
                        BackdropMaterial::from_theme(cfg.settings.theme, blur, frost_cur),
                    ) {
                        Ok(()) => minicard_shell::mlog!(
                            "磁盘卡高度：{disk_n} 盘 → {want:.0}px（窗口 {:.0}×{:.0}）",
                            win.w,
                            win.h
                        ),
                        Err(e) => minicard_shell::mlog!("磁盘卡换高度失败：{e:?}"),
                    }
                }
            }

            // 悬停：指针在哪张卡上（卡片内坐标），变了就立刻重绘
            let mut cur_pt = POINT::default();
            let _ = GetCursorPos(&mut cur_pt);
            let under = WindowFromPoint(cur_pt);
            let dragging_hwnd = DRAG
                .lock()
                .unwrap()
                .as_ref()
                .filter(|d| d.moved)
                .map(|d| d.hwnd);
            for win in wins.iter_mut() {
                let hov = if dragging_hwnd == Some(win.hwnd.0 as isize) {
                    None
                } else if under == win.hwnd {
                    let mut r = RECT::default();
                    if GetWindowRect(win.hwnd, &mut r).is_ok() {
                        let k = 96.0 / win.dpi.max(1.0);
                        Some((
                            (cur_pt.x - r.left) as f32 * k,
                            (cur_pt.y - r.top) as f32 * k,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let Some(g) = win.gfx.as_mut() else { continue };
                if g.hover != hov {
                    g.hover = hov;
                    win.next_draw = now;
                }
            }

            // 本拍强调色/主题/文字色/玻璃厚度的调色板是否变了：可见的音频/状态面板内容层
            // 也在 tick 里按同一脏标记重画（不只 WUC 底层更新）。
            let mut palette_changed_now = false;
            // config 热载：设置/卡片选项改完不用重启绘制进程
            {
                let now_stamp = if cfg_stamp_at.elapsed().as_millis() >= 25 {
                    cfg_stamp_at = now;
                    Some(Config::stamp())
                } else {
                    None
                };
                if now_stamp.is_some_and(|s| s != cfg_stamp) {
                    // P0：先把壳投进来的意图吃掉（会反过来重写 cards/dock/runtime），再热载。
                    // 两件事必须在同一个判定里做 —— 「意图生效」本身就是一次「配置变了」。
                    let mut fresh = Config::load();
                    match fresh.poll_inbox() {
                        Ok(0) => {}
                        Ok(n) => minicard_shell::mlog!("inbox：应用 {n} 条意图"),
                        Err(e) => minicard_shell::mlog!("inbox 应用失败: {e}"),
                    }
                    cfg_stamp = Config::stamp();
                    let nc = Config::load();
                    // 卡片可能被增删/换序：先把窗口的 cfg_idx 按 id 对齐到新 config。
                    // 不先对齐的话，下面按 index 读 card.pinned/pos/refresh 会串到别的卡上。
                    remap_cfg_idx(&mut wins, &nc);
                    set_notify_enabled(notify_wanted(&nc));
                    SNAP_ON.store(
                        nc.settings.snap_on_drag,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    SNAP_GAP.store(
                        nc.settings.card_gap.round() as i32,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    // 强调色 / 玻璃深浅变了 → 立即重建调色板；玻璃厚度只更新目标值，按帧补间（见下方）。
                    // settings.theme 即玻璃深浅选择（Light=白纱浅玻璃 / Dark=黑纱深玻璃）。
                    let pal_changed = nc.settings.accent != cfg.settings.accent
                        || nc.settings.theme != cfg.settings.theme
                        || nc.settings.text_light != cfg.settings.text_light;
                    if pal_changed {
                        palette_changed_now = true;
                        pal = Palette::new(glass_cur, false)
                            .with_dark_text(!nc.settings.text_light)
                            .with_accent(nc.settings.accent)
                            .with_glass_dark(
                                nc.settings.theme != minicard_core::config::Theme::Light,
                            );
                        // 玻璃深浅变了：存量窗（卡片/Dock/通知面板）的背板曲线一并切
                        // （浅玻璃=Lift 统一档 / 深玻璃=Darken 限亮）。
                        // 文字深浅只换墨色、不换材质（修订八）。
                        if nc.settings.theme != cfg.settings.theme {
                            let m = glass_backdrop_mode(nc.settings.theme);
                            for w in wins.iter() {
                                if let Some(g) = w.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            if let Some(dw) = dock_win.as_mut() {
                                if let Some(g) = dw.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            // 隐藏/常驻的状态弹层也切模式；WucRoot 各自保留最后霜白强度，
                            // 切回浅色时按当前 m 显示，不退回 1.0 全亮。
                            if let Some(ap) = audio_panel.as_ref() {
                                if let Some(g) = ap.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            if let Some(aux) = aux_panel.as_ref() {
                                if let Some(g) = aux.gfx.as_ref() {
                                    g.set_backdrop_mode(m);
                                }
                            }
                            minicard_shell::mlog!("config 热载：背板模式切到 {}", m.label());
                        }
                        // 主界面改强调色/主题不再重启绘制进程：Dock 有自己 1s 的静置节拍，
                        // 这里显式作废签名，颜色当拍就跟上（卡片在下面统一 next_draw）。
                        if let Some(dw) = dock_win.as_mut() {
                            dw.last_sig = 0;
                        }
                        minicard_shell::mlog!(
                            "config 热载：强调色 rgb{:?} / 玻璃深浅 {:?} / 文字浅色 {}",
                            nc.settings.accent,
                            nc.settings.theme,
                            nc.settings.text_light
                        );
                    }
                    // 有效值只认 effective_glass_profile()：旧 glass_alpha / glass_blur 不参与。
                    let old_profile = cfg.settings.effective_glass_profile();
                    let new_profile = nc.settings.effective_glass_profile();
                    if new_profile.thickness != old_profile.thickness {
                        glass_target = new_profile.thickness as f32;
                        minicard_shell::mlog!(
                            "config 热载：白纱档位 {} → {}（目标 m={:.3}）",
                            old_profile.thickness,
                            new_profile.thickness,
                            glass::frost_strength(glass_target)
                        );
                    }
                    // 模糊档位 → 换算后的实际 σ（DIP）作为目标；调色板/霜白强度/各窗效果
                    // 在下方逐帧补间里同步追过去，重建路径不经过 swapchain。
                    let blur_changed = new_profile.blur != old_profile.blur;
                    if blur_changed {
                        blur_target = glass::blur_sigma_dip(new_profile.blur as f32);
                        minicard_shell::mlog!(
                            "config 热载：模糊档位 {} → {}（目标 σ={:.3} DIP）",
                            old_profile.blur,
                            new_profile.blur,
                            blur_target
                        );
                    }
                    // 层级档改了：就地重摆（以前要重启绘制进程）
                    if nc.settings.z_order != cfg.settings.z_order && !topmost {
                        for win in wins.iter() {
                            // 桌面卡片仍跟随 settings.z_order；通知面板跟 Dock 恒置顶，不再读旧 dock.z。
                            if win.panel {
                                apply_overlay_z(win.hwnd, nc.dock.z);
                            } else {
                                apply_z(win.hwnd, nc.settings.z_order);
                            }
                        }
                        minicard_shell::mlog!("config 热载：层级 {:?}", nc.settings.z_order);
                    }
                    let dragging_now = DRAG.lock().unwrap().is_some();
                    for win in wins.iter_mut() {
                        // 通知面板不是 config 卡片：只跟设置里的正文/每应用条数走
                        if win.panel {
                            if let State::Notify {
                                show_body, per_app, ..
                            } = &mut win.state
                            {
                                *show_body = nc.settings.notify_show_body;
                                *per_app = nc.settings.notify_max_per_app.clamp(1, 3) as usize;
                            }
                            win.next_draw = now;
                            continue;
                        }
                        if let Some(card) = nc.cards.get(win.cfg_idx) {
                            win.refresh = Duration::from_millis(card.refresh_ms.clamp(200, 60_000));
                            if let Some(e) = PINNED
                                .lock()
                                .unwrap()
                                .iter_mut()
                                .find(|(h, _)| *h == win.hwnd.0 as isize)
                            {
                                e.1 = card.pinned;
                            }
                            // 主界面位置面板 / 外部改 config：原生窗不在主进程里，
                            // 只能由绘制进程按盘上的 pos 自己搬；拖动中不动（磁吸在跟手）。
                            if !dragging_now {
                                let mut r = RECT::default();
                                if GetWindowRect(win.hwnd, &mut r).is_ok() {
                                    let tx = card.pos[0].round() as i32;
                                    let ty = card.pos[1].round() as i32;
                                    if r.left != tx || r.top != ty {
                                        let _ = SetWindowPos(
                                            win.hwnd,
                                            None,
                                            tx,
                                            ty,
                                            0,
                                            0,
                                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                        );
                                        // 位置热载可能把卡搬到另一块屏：刷新率跟着重探
                                        retime_card(win);
                                    }
                                }
                            }
                            match &mut win.state {
                                State::Perf { show_gpu, .. } => *show_gpu = card.show_gpu,
                                State::Disks { warn90 } => *warn90 = card.warn90,
                                State::Notify {
                                    show_body, per_app, ..
                                } => {
                                    *show_body = nc.settings.notify_show_body;
                                    *per_app = nc.settings.notify_max_per_app.clamp(1, 3) as usize;
                                }
                                _ => {}
                            }
                        }
                        win.next_draw = now;
                    }
                    // Dock 的尺寸/条目数/位置/圆角相关项变了 → 重建 Dock 窗
                    // （settings 页里改 48↔64 档、隐藏桌面图标、Dock 换边都在这里生效）
                    let dock_geom_changed = {
                        let a = &cfg.dock;
                        let b = &nc.dock;
                        a.size != b.size
                            // 条目增删、换序、改路径/图标/分隔线都重建：图标位图与条目下标绑定，
                            // 外部（主界面 / inbox）改了 items 而只重画不重建同样会串图标。
                            || a.items != b.items
                            || a.cx != b.cx
                            || a.y != b.y
                            || a.enabled != b.enabled
                            || a.notify != b.notify
                            || a.sys_audio != b.sys_audio
                            || a.sys_network != b.sys_network
                            || a.sys_battery != b.sys_battery
                    };
                    cfg = nc;
                    // 卡片增删：按 id 对齐窗口集合，只补/撤差集（不重启进程 → 不闪）。
                    // 桌面卡片页「显示在桌面」（含模板新建、同 id 恢复）都走这条。
                    reconcile_card_windows(
                        &mut wins,
                        &cfg,
                        blur,
                        frost_cur,
                        topmost,
                        cls,
                        hinst.into(),
                        dpi_sys,
                        &wshared,
                        &mut timing_seen,
                    );
                    // 只有尺寸/条目数/位置/圆角等几何项才重建 Dock 窗（含 Gfx）。
                    // 模糊/白纱变化绝不走这里 —— 重建 swapchain 会留一帧空档，就是「Dock 闪」。
                    if dock_geom_changed {
                        if cfg.dock.enabled {
                            if let Some(dw) = dock_win.as_mut() {
                                match dock_rebuild(dw, &cfg, blur, frost_cur) {
                                    Ok(()) => minicard_shell::mlog!("config 热载：Dock 重建"),
                                    Err(e) => {
                                        minicard_shell::mlog!("config 热载：Dock 重建失败 {e:?}")
                                    }
                                }
                            }
                        }
                        // Dock 层级热载：四个弹层中仍开着（含仍在收起动画中的）立即按新档位应用一次，
                        // 不关闭、不重建；随后本拍 Dock 帧的跟随器负责把它们的物理位置校正到新几何。
                        if let Some(p) = wins.iter().find(|w| w.panel) {
                            if PANEL_OPEN.load(Ordering::Relaxed) || p.panel_anim.is_some() {
                                apply_overlay_z(p.hwnd, cfg.dock.z);
                            }
                        }
                        if let Some(ap) = audio_panel.as_mut() {
                            if ap.open || ap.anim.is_some() {
                                apply_overlay_z(ap.hwnd, cfg.dock.z);
                            }
                        }
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open || aux.anim.is_some() {
                                apply_overlay_z(aux.hwnd, cfg.dock.z);
                            }
                        }
                        if !cfg.dock.enabled {
                            // Dock 被关掉：四个弹层按正常收起动画收起并归还焦点
                            if PANEL_OPEN.load(Ordering::Relaxed) {
                                panel_hide(&mut wins);
                            }
                            if let Some(ap) = audio_panel.as_mut() {
                                ap.hide();
                            }
                            if let Some(aux) = aux_panel.as_mut() {
                                aux.hide();
                            }
                        } else if !cfg.dock.notify && PANEL_OPEN.load(Ordering::Relaxed) {
                            // 只关了通知铃铛：通知面板正常收起；音频/网络/电量各自看自己的锚点
                            panel_hide(&mut wins);
                        }
                        // 其余几何变化（cx/y、图标尺寸、增删图标、状态格开关）不再无条件 hide 面板：
                        // 仍在打开/收起中的弹层由本拍主循环的 follow_overlays 按新 Dock 帧跟随；
                        // 只有当前打开页的锚点真的消失（对应状态格被关）才会被正常收起。
                        if cfg.dock.enabled
                            && (cfg.dock.sys_audio || cfg.dock.sys_network || cfg.dock.sys_battery)
                        {
                            sys_init();
                        }
                    }
                }
            }

            // ── 玻璃厚度 / 模糊的逐帧补间 ───────────────────────────────────
            // 白纱 alpha 直接重算调色板（廉价，每帧追）；模糊 σ 交给合成器（换 effect brush，0.02ms 级）。
            // 两者都追到目标后就完全静默，不额外烧 CPU。
            // 通知面板若在本拍补间开始时正处于开合动画，上面有意不写它的背板；
            // 同一拍稍后的绘制循环会把 σ×雾度与 frost 合并提交（仅一次）。
            let mut panel_material_deferred = false;
            let mut glass_tweening: bool;
            let palette_tweening: bool;
            let blur_tweening: bool;
            {
                // 静置时 tween_t0 会被清掉，第一帧按 1/60s 起步；之后用真实帧间隔并夹到
                // 16ms，避免偶发的长迭代把一帧推大半程（看起来还是「一帧一跳」）。
                let dt = tween_t0
                    .map(|t| now.duration_since(t).as_secs_f32().clamp(0.0, 0.016))
                    .unwrap_or(1.0 / 60.0);
                tween_t0 = Some(now);
                let tau = 0.07; // τ≈70ms，约 200ms 落位
                let glass_prev = glass_cur;
                glass_cur = approach(glass_cur, glass_target, dt, tau);
                glass_tweening = glass_cur != glass_prev;
                let frost_prev = frost_cur;
                let frost_new = glass::frost_strength(glass_cur);
                let frost_moved = frost_new != frost_prev;
                frost_cur = frost_new;
                let blur_prev = blur;
                blur = approach(blur, blur_target, dt, tau);
                let blur_moved = blur != blur_prev;
                let material_moved = glass_tweening || frost_moved;
                palette_tweening = material_moved;
                blur_tweening = blur_moved;
                if glass_tweening {
                    pal = Palette::new(glass_cur, false)
                        .with_dark_text(!cfg.settings.text_light)
                        .with_accent(cfg.settings.accent)
                        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
                }
                // 合成器背板：σ 或 m 一改就要换 effect brush；同帧两者都变时合并为一次更新。
                // 白纱厚度补间要逐帧重画卡面（palette 变了，不推 next_draw 会等到 refresh 才生效）。
                let sync_gfx = |g: &Gfx| {
                    if blur_moved && material_moved {
                        g.set_backdrop_sigma_and_frost(blur, frost_cur);
                    } else if blur_moved {
                        g.set_backdrop_sigma(blur);
                    } else if material_moved {
                        g.set_backdrop_frost(frost_cur);
                    }
                };
                if blur_moved || material_moved {
                    for win in wins.iter_mut() {
                        if let Some(g) = win.gfx.as_ref() {
                            // 通知面板正在弹入/收起时由下方逐帧起雾逻辑把
                            // (blur×fog, frost_cur) 合并成一次更新，这里不抢先写。
                            if win.panel && win.panel_anim.is_some() {
                                panel_material_deferred = true;
                            } else {
                                sync_gfx(g);
                            }
                        }
                        win.next_draw = now;
                    }
                }
                if material_moved || blur_moved {
                    if let Some(dw) = dock_win.as_mut() {
                        if let Some(g) = dw.gfx.as_ref() {
                            sync_gfx(g);
                        }
                        dw.last_sig = 0; // 强制重画（静置时 Dock 1s 才画一次）
                    }
                    // 音频/网络/电量弹层：静止/隐藏时把 σ,m 合并写入并同步缓存；
                    // 开合动画中由各自 anim_step 把 (blur×雾度, frost) 合并写入，这里不抢写，
                    // 保证同帧只提交一次背板更新。
                    if let Some(ap) = audio_panel.as_mut() {
                        if ap.anim.is_none() {
                            if let Some(g) = ap.gfx.as_ref() {
                                sync_gfx(g);
                                ap.last_sigma = blur;
                                ap.fog_k = 1.0;
                            }
                        }
                    }
                    if let Some(aux) = aux_panel.as_mut() {
                        if aux.anim.is_none() {
                            if let Some(g) = aux.gfx.as_ref() {
                                sync_gfx(g);
                                aux.last_sigma = blur;
                                aux.fog_k = 1.0;
                            }
                        }
                    }
                }
                glass_tweening |= blur_moved;
                // 彻底停住后清掉时基：下一次滑块动起来时第一帧只走一小步，不跳变。
                if !glass_tweening {
                    tween_t0 = None;
                }
            }

            // 刷新邻居矩形表（磁吸用）：拖动时每帧刷新；平时 250ms 一次就够，
            // 不必 60 次/秒白打 10 个 GetWindowRect。
            let drag_now = DRAG.lock().unwrap().is_some();
            if drag_now || now >= rects_at {
                rects_at = if drag_now {
                    now
                } else {
                    now + Duration::from_millis(250)
                };
                let mut rects = Vec::with_capacity(wins.len());
                for win in wins.iter() {
                    // 通知面板不是桌面卡：不参与磁吸/邻居计算
                    if win.panel {
                        continue;
                    }
                    let mut r = RECT::default();
                    if GetWindowRect(win.hwnd, &mut r).is_ok() {
                        rects.push((win.hwnd.0 as isize, (r.left, r.top, r.right, r.bottom)));
                    }
                }
                *CARD_RECTS.lock().unwrap() = rects;
            }

            // Dock：悬停放大 + 名字气泡（每帧算，指针不动就不重绘）
            let mut dock_stats = DockPaintStats::new();
            let dock_outcome = if let Some(dw) = dock_win.as_mut() {
                tick_dock(
                    dw,
                    &mut wins,
                    &cfg,
                    &te,
                    &pal,
                    blur,
                    frost_cur,
                    now,
                    t_start,
                    glass_tweening,
                    &mut audio_panel,
                    &mut aux_panel,
                    &rt.dock_tasks,
                    &mut rt.ticker_poll,
                    &mut dock_stats,
                )
            } else {
                DockTickOutcome::idle()
            };
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                st_dock_draws += dock_stats.draws;
                st_dock_us += dock_stats.us;
            }
            let dock_busy = dock_outcome.busy;
            let dock_paint_ms = dock_outcome.paint_ms;
            let dock_frame_step = dock_outcome.frame_step;
            if dock_outcome.skip_frame {
                continue;
            }

            // Dock 通知面板：指针离开「面板 + Dock」400ms 自动收起；
            // 被外部隐藏（全局热键）时同步状态，避免下次点铃铛「以为开着」。
            if PANEL_OPEN.load(Ordering::Relaxed) {
                let ph = PANEL_HWND.load(Ordering::Relaxed);
                let dh = DOCK_HWND.load(Ordering::Relaxed);
                let mut inside = false;
                let mut visible = false;
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                for h in [ph, dh] {
                    if h == 0 {
                        continue;
                    }
                    let hwnd = HWND(h as *mut _);
                    if !IsWindowVisible(hwnd).as_bool() {
                        continue;
                    }
                    visible = true;
                    let mut r = RECT::default();
                    if GetWindowRect(hwnd, &mut r).is_ok()
                        && pt.x >= r.left - 6
                        && pt.x <= r.right + 6
                        && pt.y >= r.top - 6
                        && pt.y <= r.bottom + 6
                    {
                        inside = true;
                    }
                }
                if !visible && ph != 0 {
                    PANEL_OPEN.store(false, Ordering::Relaxed);
                    *PANEL_LEAVE.lock().unwrap() = None;
                } else if inside {
                    *PANEL_LEAVE.lock().unwrap() = None;
                } else {
                    let mut leave = PANEL_LEAVE.lock().unwrap();
                    match *leave {
                        None => *leave = Some(now),
                        Some(t0) if now.duration_since(t0) >= Duration::from_millis(400) => {
                            drop(leave);
                            panel_hide(&mut wins);
                            if let Some(dw) = dock_win.as_mut() {
                                dw.last_sig = 0;
                                dw.next_draw = Instant::now();
                            }
                        }
                        _ => {}
                    }
                }
            }

            // 音频面板（E3）：每拍都调（tick 内部对关闭态早退、收起动画期照常推进）；
            // 开着时查快照（外部改音量 1s 内跟手靠它），静置零绘制（按 seq/hover 判脏）。
            if let Some(ap) = audio_panel.as_mut() {
                ap.tick(
                    &te,
                    &pal,
                    blur,
                    frost_cur,
                    &cfg,
                    palette_changed_now || palette_tweening,
                );
            }
            // 网络 / 电量页面：同一拍节拍（关闭态内部早退；开着时按快照/hover 判脏）
            if let Some(aux) = aux_panel.as_mut() {
                aux.tick(
                    &te,
                    &pal,
                    blur,
                    frost_cur,
                    &cfg,
                    palette_changed_now || palette_tweening,
                );
            }

            // Gate 3–6 液态玻璃：启停 / 注册卡片、Dock、面板表面 / 跟随主题与动态高度 / 菜单桥接 /
            // 新帧触发重画 / 回退。返回值 = 音频/网络/电量面板是否要立刻补画一拍（把 earliest 设 now）。
            let liquid_panel_repaint = liquid_host.sync(
                &cfg,
                &mut wins,
                dock_win.as_mut(),
                audio_panel.as_mut(),
                aux_panel.as_mut(),
                now,
            );
            // 静置时也要 50ms 醒一次查 config 的 mtime —— 以前 250ms 才查一次，
            // 滑块动完最多要等 1/4 秒绘制进程才知道，观感上就是「隔很久才动一下」。
            let mut earliest = if liquid_panel_repaint {
                now
            } else {
                now + Duration::from_millis(50)
            };
            // Dock 通知面板的开合动画：推进进度，收起跑完才真正 SW_HIDE。
            // 记住推进前是否正在动画：完成帧 panel_anim 已清空，但背板仍须在该拍回正 σ。
            let mut panel_was_animating = false;
            if let Some(win) = wins.iter_mut().find(|w| w.panel) {
                panel_was_animating = win.panel_anim.is_some();
                panel_anim_step(win, now, cfg.dock.z);
            }
            if glass_tweening {
                earliest = now + Duration::from_millis(8);
            }
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            let mut drawn = 0usize;
            for win in wins.iter_mut() {
                if now < win.next_draw {
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                // 面板开合动画期：**两道闸门都不吃**（弹出/收起必须每拍都画出来，见
                // `panel_pop_bypass` 的注释：点铃铛时指针就压在 Dock 上，Dock 让帧闸门
                // 会把整段弹出动画让掉；遮挡缓存还会带着「隐藏时的 covered=true」）。
                // 通知开合完成帧也必须绕过让帧/遮挡闸门：动画标记刚被清掉，但最终
                // σ 回正尚未提交；否则被 Dock 繁忙让掉这一拍后，下一拍再也无人补写。
                let pop = panel_pop_bypass(win.panel, win.panel_anim.is_some())
                    || panel_completion_bypasses_yield(
                        win.panel,
                        panel_was_animating,
                        win.panel_anim.is_some(),
                    );
                // Dock 正在跑显示帧、且上一帧已经吃掉一半帧预算：这一轮不画卡，下一轮再画
                // （卡只晚一个显示帧）。预算按 Dock 所在屏的帧长算：200Hz → 2.5ms，
                // 60Hz → 8.33ms（原写死 4ms 在 200Hz 下等于吃掉 80% 预算，所以跟着刷新率走）。
                let dock_yield_ms = (dock_frame_step.as_secs_f32() * 500.0).max(2.0);
                if !pop && dock_busy && dock_paint_ms > dock_yield_ms {
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                // 遮挡闸门：整块被别的窗口盖住 → 这一拍不画（4/s 复查）。
                // 露出来的那一拍 `covered=false`，会立刻补一帧当前状态。
                if !pop && now >= win.cover_at {
                    // 取证钩子：面板离屏 dump 时即使被窗口盖住也照画（正常路径不设）
                    let force_panel_dump = {
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        {
                            win.panel && std::env::var_os("MC_DOCK_NOTIFY_FORCE").is_some()
                        }
                        #[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
                        {
                            false
                        }
                    };
                    if force_panel_dump {
                        win.covered = false;
                    } else {
                        win.covered = card_fully_covered(win.hwnd, win.w, win.h);
                    }
                    win.cover_at = now + Duration::from_millis(250);
                }
                if !pop && win.covered {
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    {
                        st_cover_skips += 1;
                    }
                    win.next_draw = now + Duration::from_millis(250);
                    if win.next_draw < earliest {
                        earliest = win.next_draw;
                    }
                    continue;
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                {
                    drawn += 1;
                }
                // 面板开合动画：玻璃跟着进度「起雾 / 退雾」。
                // 现在背板在合成器里：每帧把 σ 设成 `目标 σ × 起雾系数` 就是连续雾化，
                // 换 effect brush 实测 0.0–0.2ms，不用节流、也不再有「一帧转换」的台阶。
                if win.panel {
                    let k = match win.panel_anim.as_ref() {
                        Some(a) => {
                            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4))
                                .clamp(0.0, 1.0);
                            // 开 = 时间正走（清晰→磨砂），收 = 反走（磨砂→清晰）
                            panel_fog_k(if a.to >= a.from { u } else { 1.0 - u })
                        }
                        None => 1.0,
                    };
                    if panel_backdrop_write_needed(
                        win.panel_anim.is_some(),
                        panel_was_animating,
                        panel_material_deferred,
                        palette_tweening || blur_tweening,
                        win.panel_sigma - k,
                    ) {
                        if let Some(g) = win.gfx.as_ref() {
                            // σ 的雾气进度与当前霜白强度同帧一次写入；m 在动也不能拆成
                            // set_backdrop_frost + set_backdrop_sigma 两次重建。
                            g.set_backdrop_sigma_and_frost(blur * k, frost_cur);
                        }
                        win.panel_sigma = k;
                    }
                    // 两层锁步变换（`panel_pop_at` 同一时刻同一把尺）：背板与
                    // 内容同 Scale/Opacity、同一次合成提交，不再分层（修订六）。
                    // 动画结束回 (1, 1)——收起跑完窗口已隐藏，无副作用。
                    let (pop_scale, pop_alpha) = match win.panel_anim.as_ref() {
                        Some(a) => panel_pop_at(a, now),
                        None => (1.0, 1.0),
                    };
                    sync_panel_pop(win, pop_scale, pop_alpha);
                }
                // 上次绘制失败、连 Gfx 都没重建回来（典型是整块 D3D 设备丢了；完整 device-lost
                // 恢复不在本版）：按 1s 节拍重试这一张，别留一张永远空白的卡。
                if win.gfx.is_none() {
                    match new_card_gfx(
                        win.hwnd,
                        win.w,
                        win.h,
                        win.dpi,
                        win.kind,
                        BackdropMaterial::from_theme(cfg.settings.theme, blur, frost_cur),
                    ) {
                        Ok(g) => win.gfx = Some(g),
                        Err(_) => {
                            // 第一次失败时 `recover_card_gfx` 已经打过一行；这里不重复刷日志
                            win.next_draw = now + Duration::from_secs(1);
                            if win.next_draw < earliest {
                                earliest = win.next_draw;
                            }
                            continue;
                        }
                    }
                }
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                let st_draw_t0 = Instant::now();
                let drew = draw_one(
                    win,
                    &snap,
                    &wshared,
                    &te,
                    &pal,
                    health,
                    now,
                    (y, mo, d, hh, mm),
                    &date,
                    &lunar_txt,
                );
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                {
                    st_draws += 1;
                    st_draw_us += st_draw_t0.elapsed().as_micros() as u64;
                }
                let animating = match drew {
                    Ok(animating) => {
                        // 上一次失败过 → 这拍画成了：记一行恢复（正常路径不写）
                        if win.draw_err.take().is_some() {
                            let id = if win.id.is_empty() {
                                "-"
                            } else {
                                win.id.as_str()
                            };
                            minicard_shell::mlog!(
                                "卡绘制恢复（id {id} kind {:?}），继续出帧",
                                win.kind
                            );
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        if let Some(g) = win.gfx.as_ref() {
                            st_end_us += (g.t_end_raw.get() * 1000.0) as u64;
                            st_present_us += (g.t_present.get() * 1000.0) as u64;
                        }
                        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                        {
                            st_kind_draws[kind_index(win.kind)] += 1;
                        }
                        animating
                    }
                    Err(e) => {
                        // 单卡绘制失败只影响这一张（P1-1）：重建它的 Gfx、下一拍继续画，
                        // 其他卡和 Dock 完全不受影响。以前这里是 `draw_one(...)?`：任意一张卡
                        // 报错都冒到 `run()`，整个 minicard-bin 退出、十张卡一起消失/闪一下。
                        recover_card_gfx(
                            win,
                            &e,
                            BackdropMaterial::from_theme(cfg.settings.theme, blur, frost_cur),
                            now,
                        );
                        // 连续失败时逐步拉长重试间隔（最多 2s）：既不让用户为一次错误等太久，
                        // 也不让「每次都失败」的坏状态把重建 Gfx 跑成热循环。
                        let fails = win.draw_err.map(|(_, _, n)| n).unwrap_or(1).min(10) as u64;
                        win.next_draw = now
                            + if win.gfx.is_some() {
                                // 建回来了就尽快补这一帧（第一次失败只等 200ms）
                                Duration::from_millis(200 * fails)
                            } else {
                                Duration::from_secs(1)
                            };
                        if win.next_draw < earliest {
                            earliest = win.next_draw;
                        }
                        continue;
                    }
                };
                // 动画中按显示器节拍：短动效（待办勾选/FLIP、翻月、时钟翻位）每显示帧一步；
                // 连续补间（性能/网络条、音乐播放、番茄钟进度）按 max(1,floor(hz/60)) 帧抽帧
                // （保证 ≥60fps，别让常驻卡白烧 CPU）；静置按卡片自己的 refresh。
                let anim_step = anim_step(win.kind, animating, win.refresh, &win.timing);
                // 绝对 deadline：从上一拍按整步推进（不是 now + step），落后跳帧、不累积漂移
                let (next, _skipped) = advance_deadline(win.next_draw, now, anim_step);
                win.next_draw = next;
                if win.next_draw < earliest {
                    earliest = win.next_draw;
                }
                // MC_FPS_LOG=1：按卡统计动画帧间隔（静置帧不计入）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if let Some(fps) = win.fps.as_mut() {
                    if animating {
                        fps.note(now, anim_step, _skipped);
                        fps.log_if_due(win.kind, win.timing.hz);
                    } else {
                        fps.reset();
                    }
                }
            }

            // 可见性位图：采样/轮询线程据此降频（卡片全被盖住时没必要 500ms 查一次 WinRT/PDH）
            {
                let mut vis = 0u64;
                for w in wins.iter() {
                    if !w.covered {
                        vis |= 1u64 << (w.kind as u64);
                    }
                }
                // 通知融合进 Dock 时没有通知卡窗口；铃铛角标/ticker 要 500ms 级轮询，
                // 所以通知这一位在「Dock 融合 + 总开关开」时恒置位（否则会被当不可见降频到 5s）。
                if dock_notify_integrated(&cfg) && notify_enabled() {
                    vis |= 1u64 << (CardKind::Notify as u64);
                }
                minicard_core::util::set_visible_mask(vis);
            }

            // Dock 的唤醒时刻也要算进等待（否则放大动画会被 100ms 的睡眠掐成 10fps）
            if let Some(dw) = dock_win.as_ref() {
                if dw.next_draw < earliest {
                    earliest = dw.next_draw;
                }
                // 档位探测的 40ms 限频同时作为唤醒上限：25Hz 轻量只读探测，前台切换不漏拍。
                if dw.next_probe < earliest {
                    earliest = dw.next_probe;
                }
            }

            // 音频面板的开合动画与滚动趋近同样要算进等待：以前只有卡与 Dock 的
            // next_draw，面板动画只能搭末尾 50ms 兜底节拍（~20fps），滚动发涩、
            // 滚轮动画一格一格（用户实报「滚动帧数很低」）
            if let Some(ap) = audio_panel.as_ref() {
                if ap.wants_frame() {
                    let t = now + ap.frame_step();
                    if t < earliest {
                        earliest = t;
                    }
                }
            }
            if let Some(aux) = aux_panel.as_ref() {
                if aux.wants_frame() {
                    let t = now + aux.frame_step();
                    if t < earliest {
                        earliest = t;
                    }
                }
            }

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var("MC_DRAW_LOG").is_ok() {
                use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
                static LAST: AtomicU64 = AtomicU64::new(0);
                static CNT: AtomicUsize = AtomicUsize::new(0);
                let n = CNT.fetch_add(drawn, Ordering::Relaxed) + drawn;
                let ms = t_start.elapsed().as_millis() as u64;
                if ms - LAST.load(Ordering::Relaxed) >= 1000 {
                    minicard_shell::mlog!("draw {} 次/秒", n);
                    LAST.store(ms, Ordering::Relaxed);
                    CNT.store(0, Ordering::Relaxed);
                }
                // 2 秒一行的耗时账本：迭代率 / 画卡率 / 单帧拆分 / 循环忙时
                let since = st_last.elapsed();
                if since >= Duration::from_secs(2) {
                    let s = since.as_secs_f64();
                    let d = st_draws.max(1) as f64;
                    let dock_avg = if st_dock_draws > 0 {
                        st_dock_us / st_dock_draws as f64
                    } else {
                        0.0
                    };
                    minicard_shell::mlog!(
                        "stat {s:.1}s：iter {:.0}/s busy {:.0} ms/s（{:>4.1}%）| 卡 {:.1}/s 单帧 {:.2} ms（EndDraw {:.2} + Present {:.2}）合计 {:.0} ms/s | dock {:.1}/s 单帧 {:.2} ms | 遮挡跳过 {:.0}/s | 分布 {:?}",
                        st_iters as f64 / s,
                        st_busy_us as f64 / (s * 1000.0),
                        st_busy_us as f64 / (s * 10_000.0),
                        st_draws as f64 / s,
                        st_draw_us as f64 / d / 1000.0,
                        st_end_us as f64 / d / 1000.0,
                        st_present_us as f64 / d / 1000.0,
                        st_draw_us as f64 / (s * 1000.0),
                        st_dock_draws as f64 / s,
                        dock_avg,
                        st_cover_skips as f64 / s,
                        st_kind_draws
                    );
                    st_last = Instant::now();
                    st_iters = 0;
                    st_busy_us = 0;
                    st_draws = 0;
                    st_draw_us = 0;
                    st_end_us = 0;
                    st_present_us = 0;
                    st_dock_draws = 0;
                    st_dock_us = 0.0;
                    st_kind_draws = [0u64; 10];
                    st_cover_skips = 0;
                }
            }
            // 注意：合成窗的 Present(1) **不等 vblank**（实测不睡会跑成 200fps），
            // 所以节拍必须自己用 deadline 控；`dock_painted` 只用来决定卡片要不要让路。

            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            {
                st_busy_us += st_iter_t0.elapsed().as_micros() as u64;
            }
            let now2 = Instant::now();
            if earliest > now2 {
                let wait = (earliest - now2).min(Duration::from_millis(100));
                std::thread::sleep(wait);
            }
        }
    }
}
