use super::*;

pub(super) struct Drag {
    pub(super) hwnd: isize,
    pub(super) cx: i32,
    pub(super) cy: i32,
    pub(super) wx: i32,
    pub(super) wy: i32,
    pub(super) moved: bool,
}

pub(super) static DRAG: Mutex<Option<Drag>> = Mutex::new(None);
/// 所有卡片当前屏幕矩形（物理 px）——磁吸要拿邻居位置，窗口线程里查这张表
pub(super) static CARD_RECTS: Mutex<Vec<(isize, crate::guide::R4)>> = Mutex::new(Vec::new());
/// 磁吸参数（逻辑 px，按拖动窗口的 DPI 换算成物理 px）
pub(super) static SNAP_TOL: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(crate::guide::TOL);
pub(super) static SNAP_GAP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
pub(super) static SNAP_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// 点一下：按卡片类型派发
pub(super) fn click(
    wins: &mut [CardWin],
    cfg: &mut Config,
    te: &TextEngine,
    _pal: &Palette,
    hwnd: HWND,
    px: i32,
    py: i32,
) {
    let Some(win) = wins.iter_mut().find(|w| w.hwnd == hwnd) else {
        return;
    };
    // 客户区像素 → 逻辑点
    let k = 96.0 / win.dpi.max(1.0);
    let (x, y) = (px as f32 * k, py as f32 * k);
    minicard_shell::mlog!("click {:?} at ({x:.1},{y:.1})", win.kind);
    let now = Instant::now();
    let (yy, mo, dd, _, _, _) = now_parts();

    match &mut win.state {
        State::Todo(items) => {
            let tk = todo::Tokens::todo(win.w, win.h);
            if let Some(i) = todo::hit(te, &tk, items, x, y) {
                let old_order = todo::shown(items);
                if let Some(it) = items.get_mut(i) {
                    let done = !it.done;
                    it.set_done(done, now);
                    if let Some(card) = cfg.cards.get_mut(win.cfg_idx) {
                        if let Some(td) = card.todo.get_mut(i) {
                            td.done = done;
                        }
                    }
                    save_cfg(cfg);
                }
                // FLIP：勾完的顺序会变（完成沉底），给挪位的行记一个起始位移
                let new_order = todo::shown(items);
                let pitch = tk.row_h + tk.row_gap;
                for (new_row, &ii) in new_order.iter().enumerate() {
                    if let Some(orow) = old_order.iter().position(|&x| x == ii) {
                        if orow != new_row {
                            if let Some(it) = items.get_mut(ii) {
                                it.mv_from = (orow as f32 - new_row as f32) * pitch;
                                it.mv_t0 = Some(now);
                            }
                        }
                    }
                }
            }
        }
        State::Pomo(p) => {
            let tk = pomo::Tokens::pomo(win.w, win.h);
            if let Some(h) = pomo::hit(te, &tk, p, now, x, y) {
                match h {
                    pomo::Hit::Minus => {
                        p.dur = p.dur.saturating_sub(5).max(5);
                        p.reset();
                    }
                    pomo::Hit::Plus => {
                        p.dur = p.dur.saturating_add(5).min(120);
                        p.reset();
                    }
                    pomo::Hit::Act(k) => match k {
                        0 => p.start(now),
                        1 => p.toggle(now),
                        2 => p.reset(),
                        3 => p.reset(),
                        _ => {}
                    },
                }
                // 0.1.3：状态变化即时落盘（重启/电脑重启后计时不丢）
                save_pomo(p);
            }
        }
        State::Calendar(c, off, built_day) => {
            let tk = calendar::Tokens::cal(win.w, win.h);
            if let Some(h) = calendar::hit(te, &tk, c, x, y) {
                let dir = match h {
                    calendar::Hit::Prev => -1,
                    calendar::Hit::Next => 1,
                };
                // 建新页之前先记住旧标题/节日：头部要像滚轮一样「旧字滚出、新字滚入」
                let prev_title = c.title();
                let prev_holiday = c.holiday.clone();
                *off += dir;
                *c = calendar_for(yy, mo, *off, dd);
                *built_day = if *off == 0 { dd } else { 0 };
                // 只有用户点 ‹ › 才带动画（跨天刷新走 0，不重放）
                c.flip(dir);
                c.tap(dir);
                c.roll_header(prev_title, prev_holiday, dir);
            }
        }
        State::Music { flip_dir, .. } => {
            let m = media::snapshot();
            let mw = match &m {
                Some(s) => music::Music {
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    playing: s.status == "playing",
                    position_ms: s.position_ms as u64,
                    duration_ms: s.duration_ms as u64,
                },
                None => music::Music {
                    title: "歌名".into(),
                    artist: "歌手".into(),
                    playing: false,
                    position_ms: 0,
                    duration_ms: 0,
                },
            };
            let mk = music::Tokens::music(win.w, win.h);
            if let Some(h) = music::hit(te, &mk, &mw, x, y) {
                // 翻转方向跟着按钮走（CSS 里 d=−1 镜像）
                match h {
                    music::Hit::Prev => *flip_dir = -1.0,
                    music::Hit::Next => *flip_dir = 1.0,
                    music::Hit::Play => {}
                }
                let cmd = match h {
                    music::Hit::Prev => "previous",
                    music::Hit::Play => "toggle",
                    music::Hit::Next => "next",
                }
                .to_string();
                // 播放器不响应时 RequestAsync().join() 会阻塞；别冻住九张卡共用的消息循环
                std::thread::spawn(move || {
                    if let Err(e) = media::action(&cmd) {
                        minicard_shell::mlog!("音乐控制 {cmd} 失败: {e}");
                    }
                });
            }
        }
        State::Notify {
            motion,
            show_body,
            per_app,
            clear_armed,
        } => {
            if !notify_enabled() {
                return;
            }
            let snap = notify_service().snapshot();
            let tk = notify_card::Tokens::notify(win.w, win.h);
            let opts = notify_card::Options {
                show_body: *show_body,
                per_app: *per_app,
                clear_armed: clear_armed.is_some(),
                scrim: if win.panel { 0.12 } else { 0.0 },
                // 命中判定与弹入动画无关：坐标始终按满尺寸算
                ..Default::default()
            };
            let mut m: &TextEngine = te;
            if let Some(h) = notify_card::hit_at(&mut m, &tk, Some(&snap), opts, motion, x, y) {
                match h {
                    notify_card::Hit::Item { id, aumid } => {
                        notify_service().mark_read(id);
                        let app = snap
                            .items
                            .iter()
                            .find(|it| it.id == id)
                            .map(|it| it.app.clone())
                            .unwrap_or_default();
                        std::thread::spawn(move || {
                            // ① 复刻系统 toast 自己的激活：`activationType="protocol"` 时
                            //    Windows 点它只是 ShellExecute(launch)（QQ 邮件提醒就是这条，
                            //    打开的是那封邮件的页面）。比猜 hwnd 可靠，也不会点出空壳窗。
                            if let Some(act) = minicard_core::notify_launch::for_notification(id) {
                                if act.kind
                                    == minicard_core::notify_launch::ActivationKind::Protocol
                                {
                                    // 日志只记 app / 方式，URI（含邮箱与 mailid）不落盘
                                    minicard_shell::mlog!("通知打开：{app} → toast 协议激活");
                                    match crate::appwin::launch(&act.launch, "") {
                                        Ok(()) => return,
                                        Err(e) => minicard_shell::mlog!(
                                            "通知协议激活失败（回落窗口激活）：{e}"
                                        ),
                                    }
                                }
                            }
                            // ② 再按应用名/AUMID 切回**已在运行**的窗口（托盘隐藏也能拉起来）；
                            //    找到就绝不 ShellExecute，避免点通知又开第二个 QQ。
                            if crate::appwin::activate_app(&app, &aumid) {
                                // 日志只记 app / 路径，不含通知正文
                                minicard_shell::mlog!("通知打开：{app} → 激活已有窗口");
                                return;
                            }
                            let target = format!("shell:AppsFolder\\{aumid}");
                            if !aumid.trim().is_empty() {
                                minicard_shell::mlog!("通知打开：{app} → ShellExecute 启动");
                                if let Err(e) = crate::appwin::launch(&target, "") {
                                    minicard_shell::mlog!("通知打开发送方失败: {e}");
                                }
                            }
                        });
                    }
                    notify_card::Hit::Remove { id } => {
                        // 本地先退场（180ms 塌缩 + suppress 压住快照），Windows 删除是异步的
                        motion.mark_removed(id, Instant::now());
                        notify_service().remove(id);
                    }
                    notify_card::Hit::ClearAll => {
                        let armed =
                            clear_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
                        if armed {
                            // 立即本地退场：所有行同一帧进入 180ms 塌缩 + suppress（不等
                            // Windows 异步删除 / 下一次快照收敛的 ≤1.5s，见 AC1）
                            motion.mark_cleared(&snap.items, Instant::now());
                            // Windows 没有可靠的 ClearNotifications（0x80070490）→ 逐条 Remove
                            let svc = notify_service();
                            for it in &snap.items {
                                svc.remove(it.id);
                            }
                            *clear_armed = None;
                            motion.reset_scroll();
                            minicard_shell::mlog!("通知清除：{} 条", snap.items.len());
                        } else {
                            // 第一次点击先挂确认，3 秒内再点才真清；
                            // 150ms 交叉淡入由 paint 按 opts.clear_armed 同步给 Motion
                            *clear_armed = Some(Instant::now());
                            minicard_shell::mlog!("通知清除：等待确认");
                        }
                    }
                    notify_card::Hit::ToggleGroup { key } => {
                        // 「展开全部 N 条 / 收起」：整组进出配额，行高走既有的 180ms 入场/塌缩。
                        // 展开后视口内容变长，滚动上限由 `max_scroll_px` 下一帧按新展开集重算。
                        let expanded =
                            motion.toggle_group(&key, &snap.items, *per_app, Instant::now());
                        minicard_shell::mlog!(
                            "通知面板：{} 组 {}",
                            if expanded { "展开" } else { "收起" },
                            key
                        );
                    }
                    notify_card::Hit::Authorize => {
                        std::thread::spawn(|| {
                            if let Err(e) =
                                crate::appwin::launch("ms-settings:privacy-notifications", "")
                            {
                                minicard_shell::mlog!("打开通知设置失败: {e}");
                            }
                        });
                    }
                }
            }
        }
        _ => {}
    }
    // 立刻重绘一次（别等下一个节拍）
    win.next_draw = Instant::now();
}

/// 拖完：写回 config 的位置（背板由合成器按新窗口位置自动采样，不用重切任何东西）
pub(super) fn drag_end(wins: &mut [CardWin], cfg: &mut Config, hwnd: HWND) {
    let Some(win) = wins.iter_mut().find(|w| w.hwnd == hwnd) else {
        return;
    };
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return;
    }
    let (x, y) = (r.left, r.top);
    if let Some(card) = cfg.cards.get_mut(win.cfg_idx) {
        if card.pos != [x as f32, y as f32] {
            card.pos = [x as f32, y as f32];
            save_cfg(cfg);
        }
    }
    // 拖到另一块屏：动画节拍跟着那块屏的刷新率走
    retime_card(win);
    win.next_draw = Instant::now();
}
