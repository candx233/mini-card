use super::*;

/// Dock 通知面板窗口（常驻、默认隐藏；由铃铛开合）
pub(super) static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
pub(super) static PANEL_OPEN: AtomicBool = AtomicBool::new(false);
/// 指针离开「面板 + Dock」区域后开始计时的收起时刻（400ms 后自动关）
pub(super) static PANEL_LEAVE: Mutex<Option<Instant>> = Mutex::new(None);
/// 建通知面板窗：常驻、默认隐藏，复用通知卡的 `State::Notify`（画/点/滚/四态全同源）。
pub(super) fn spawn_notify_panel(
    cls: windows::core::PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    cfg: &Config,
    blur: f32,
    frost: f32,
    dpi_sys: f32,
) -> Result<CardWin> {
    let w = NOTIFY_PANEL_W;
    let h = NOTIFY_PANEL_H;
    // 建窗位置也走统一锚点几何：按配置的静止 Dock 帧 + 系统 DPI 算最终物理矩形（含工作区夹紧），
    // 出生点就在最终 rect，不先建在 (0,0) 再搬（避免背板取样错位/顶角黑块）。
    let dpi0 = DOCK_ORIGIN
        .lock()
        .ok()
        .and_then(|g| g.map(|o| o.2))
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(dpi_sys);
    let s0 = dpi0 / 96.0;
    let ((ox, oy), _, _tk0, geo0) = dock_overlay::resting_frame(&cfg.dock, &sys_power(), dpi0);
    let probe = work_area_at(
        (ox as f32 + geo0.bell_cx * s0).round() as i32,
        (oy as f32 + geo0.bar.top * s0).round() as i32,
    )
    .unwrap_or((i32::MIN / 4, i32::MIN / 4, i32::MAX / 4, i32::MAX / 4));
    let rect0 =
        dock_overlay::overlay_rect(OverlayAnchor::Notify, (ox, oy), dpi0, &geo0, probe, w, h)
            .unwrap_or_else(|| {
                dock_overlay::rect_at(ox as f32, oy as f32 + geo0.bar.top * s0, dpi0, w, h, probe)
            });
    let (px, py, pw, ph) = (rect0.x, rect0.y, rect0.w, rect0.h);
    // 创建样式不绑定层级（四个弹层都在显示时由 `apply_overlay_z(cfg.dock.z)` 统一应用）；
    // 通知页保留 WS_EX_NOACTIVATE：点击不抢键盘焦点
    let (hwnd, gfx, dpi) = create_overlay_window(&OverlayWindowSpec {
        cls,
        hinst,
        title: "MiniCardLive · DockNotifyPanel",
        ex_style: WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        x: px,
        y: py,
        w: pw,
        h: ph,
        dpi_sys,
        radius_dip: radius_of(CardKind::Notify, w, h),
        material: BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
    })?;
    let now = Instant::now();
    let win = CardWin {
        hwnd,
        gfx: Some(gfx),
        kind: CardKind::Notify,
        w,
        h,
        state: State::Notify {
            motion: notify_card::Motion::new(),
            show_body: cfg.settings.notify_show_body,
            per_app: cfg.settings.notify_max_per_app.clamp(1, 3) as usize,
            clear_armed: None,
        },
        panel: true,
        panel_anim: None,
        panel_sigma: 0.0,
        panel_bd_last: (1.0, 1.0),
        panel_anchor: rect0.anchor,
        panel_bd_anchor: (0.0, 0.0),
        next_draw: now,
        refresh: Duration::from_millis(1000),
        timing: crate::display::detect(hwnd),
        // 面板也是卡窗口：`MC_FPS_LOG=1` 时同样采样它的动画帧间隔（量「200Hz 到底跑没跑到」用）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        fps: FpsProbe::enabled().then(FpsProbe::new),
        id: String::new(),
        cfg_idx: usize::MAX,
        dpi,
        cover_at: now,
        covered: false,
        draw_err: None,
    };
    // 面板默认隐藏：起雾动画从「清晰」起步，σ 归零
    if let Some(g) = win.gfx.as_ref() {
        g.set_backdrop_sigma(0.0);
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    PANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    minicard_shell::mlog!("通知面板已建（默认隐藏）：{}×{} @ ({px},{py})", pw, ph);
    Ok(win)
}

/// 打开面板：摆到 Dock 上方 → 显示（不抢焦点）→ 跟随 Dock 层级。
/// 显示后从「右下角锚点 0.80 倍 + 全透明」按两端零速度的弹簧形状长到 1.0（`PANEL_OPEN_S`），
/// 窗口几何全程不变；玻璃从「几乎不糊」按同一条弹簧连续起雾到目标 σ（见帧循环里的 k）。
pub(super) fn panel_show(wins: &mut [CardWin], cfg: &Config) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else {
        return;
    };
    // 面板盖在条上方，到达提醒改成淡出（不瞬消，否则两个浮层一起「跳」一下）
    if let Some(st) = TICKER.lock().unwrap().as_mut() {
        st.target = 0.0;
    }
    let now = Instant::now();
    // 初次摆放与逐帧跟随共用 dock_overlay：取 Dock 当前画面的槽中线/条顶（悬停展开已计入），
    // 整窗夹进工作区；目标槽缺失/被禁用（如铃铛关掉）就不该打开。
    let Some(rect) = overlay_rect_now(OverlayAnchor::Notify, cfg, win.w, win.h) else {
        return;
    };
    win.panel_anchor = rect.anchor;
    unsafe {
        let _ = SetWindowPos(
            win.hwnd,
            None,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    // 起点进度：隐藏 = 0（第一次弹出从零长）；已在收起中途 = 当前值（接着长大，不回跳）；
    // 已经开着 = 1（不重播动画，热载重摆位置时不闪）。
    let visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    // 从「隐藏」开始的一段新动画：把合成器背板 σ 归零，起雾从清晰起步（之后每帧由 k 推）
    if !visible {
        if let Some(g) = win.gfx.as_ref() {
            g.set_backdrop_sigma(0.0);
        }
        // 两层先锁步到弹入起点再 ShowWindow：否则合成器会先呈现一帧整窗
        // 大小的旧画面（固定框先闪一下，内容的第一帧还没跟上）。
        sync_panel_pop(win, panel_scale(0.0), PANEL_OPEN_ALPHA0);
    }
    // 起点透明度同理：隐藏 = `PANEL_OPEN_ALPHA0`（点下去就看得见，不是从全透明慢慢淡）、
    // 正在跑上一段 = 上一段此刻的值、静止开着 = 1
    let (cur, alpha_from) = panel_open_pose(visible, win.panel_anim.as_ref(), now);
    // 时间基从「现在」起：背板由合成器给，不再有切壁纸/糊底图的几十毫秒
    let anim_now = Instant::now();
    if cur < 0.999 {
        win.panel_anim = Some(PanelAnim {
            t0: anim_now,
            from: cur,
            to: 1.0,
            // 半途反转只差一点点时不再拖满 620ms（见 `panel_secs`）
            secs: panel_secs(cur, 1.0),
            alpha_from,
            anchored: false,
        });
    }
    win.next_draw = anim_now;
    // 遮挡缓存必须就地作废：面板隐藏时那一拍算出来的是 `covered=true`、`cover_at` 还压着
    // 最多 250ms，不清掉的话弹出动画的头几帧会被判「被盖住」直接跳过（见 `panel_pop_bypass`）。
    win.covered = false;
    win.cover_at = anim_now;
    // 取证：从这次开合动画的第一帧起逐帧读回（只设一次；配 `--exit-after` 收尾）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if let Ok(dir) = std::env::var("MC_DOCK_NOTIFY_DUMP_SEQ") {
        if win.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
            let p = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&p).ok();
            if let Some(g) = win.gfx.as_mut() {
                g.dump_seq = Some(p);
                g.dump_seq_left.set(400);
            }
            minicard_shell::mlog!("通知面板：逐帧读回已开启");
        }
    }
    unsafe {
        let _ = ShowWindow(win.hwnd, SW_SHOWNOACTIVATE);
    }
    apply_overlay_z(win.hwnd, cfg.dock.z);
    PANEL_OPEN.store(true, Ordering::Relaxed);
    *PANEL_LEAVE.lock().unwrap() = None;
    minicard_shell::mlog!(
        "通知面板：打开 @({},{}) {}×{} 层级 {:?}",
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        cfg.dock.z
    );
}

/// 收起面板：`PANEL_OPEN` 立即置 false（外部点击/热键/自动收起的语义不变），
/// 窗口再跑 `PANEL_CLOSE_S`（260ms）缩小淡出，进度归零才 `SW_HIDE` —— 收起后桌面同样不留东西。
pub(super) fn panel_hide(wins: &mut [CardWin]) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else {
        return;
    };
    let now = Instant::now();
    let visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    let (cur, alpha_from) = if !visible {
        (0.0, 0.0)
    } else {
        match win.panel_anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        }
    };
    if !visible || cur <= 0.001 {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
        win.panel_anim = None;
    } else {
        win.panel_anim = Some(PanelAnim {
            t0: now,
            from: cur,
            to: 0.0,
            secs: panel_secs(cur, 0.0),
            alpha_from,
            anchored: false,
        });
        win.next_draw = now;
    }
    PANEL_OPEN.store(false, Ordering::Relaxed);
    *PANEL_LEAVE.lock().unwrap() = None;
    minicard_shell::mlog!("通知面板：收起");
}

/// 进入沉浸让位时立即收掉通知面板（含正在进行收起动画的窗口），不留在全屏游戏上。
pub(super) fn panel_dismiss_now(wins: &mut [CardWin]) {
    let Some(win) = wins.iter_mut().find(|w| w.panel) else {
        return;
    };
    let was_visible = unsafe { IsWindowVisible(win.hwnd).as_bool() };
    let was = PANEL_OPEN.swap(false, Ordering::Relaxed) || win.panel_anim.is_some() || was_visible;
    *PANEL_LEAVE.lock().unwrap() = None;
    win.panel_anim = None;
    if was_visible {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
    }
    if was {
        win.next_draw = Instant::now();
        minicard_shell::mlog!("通知面板：沉浸让位立即收起");
    }
}

/// 面板开合动画每帧推进一步：没跑完就要求这一轮重绘（显示帧节拍），
/// 收起跑完才真正 `SW_HIDE`（在此之前窗口一直在，只是内容缩没了）。
/// 面板开合动画每帧推进一步：没跑完就要求这一轮重绘（显示帧节拍），
/// 收起跑完才真正 `SW_HIDE`（在此之前窗口一直在，只是内容缩没了）。
pub(super) fn panel_anim_step(
    win: &mut CardWin,
    now: Instant,
    z: minicard_core::config::ZOrder,
) -> bool {
    let Some(a) = win.panel_anim.as_mut() else {
        return false;
    };
    // 第一拍把时间基对到「当下 − 一帧」：`panel_show` 里 ShowWindow / 置顶层 / 重切玻璃
    // 都可能再压几十毫秒，t0 从那一刻起算的话观众看到的动画会短一截（下一拍再画时
    // 进度已经跑掉一截，就是「直接出来」）。
    // 减掉一帧（`PANEL_PREROLL_S`）是为了让**这一帧画出来就不是全透明**：
    // 若严格 t0 = now，第一帧 u 恒为 0 → alpha 0 → 观众先看到一帧空白。
    if !a.anchored {
        a.t0 = now
            .checked_sub(Duration::from_secs_f32(PANEL_PREROLL_S))
            .unwrap_or(now);
        a.anchored = true;
    }
    let p = panel_anim_progress(a, now);
    let opening = a.to >= 0.5;
    let done = if opening { p >= 0.999 } else { p <= 0.001 };
    if !done {
        win.next_draw = now;
        return true;
    }
    win.panel_anim = None;
    if !opening {
        unsafe {
            let _ = ShowWindow(win.hwnd, SW_HIDE);
        }
    }
    // 每次开、合到位后都按当前 cfg.dock.z 再应用一次层级（热载改了档位也不残留旧层级）
    apply_overlay_z(win.hwnd, z);
    win.next_draw = now;
    minicard_shell::mlog!(
        "通知面板：{}完成（层级 {:?}）",
        if opening { "展开" } else { "收起" },
        z
    );
    true
}

pub(super) fn panel_toggle(wins: &mut [CardWin], cfg: &Config) {
    if PANEL_OPEN.load(Ordering::Relaxed) {
        panel_hide(wins);
    } else {
        panel_show(wins, cfg);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 音频面板（E3）：独立窗口，不复用通知面板（专用 360×460、靠离开收起、没有滑条/列表）。
// 它是**可激活的前台临时弹层**：打开时记录原前台窗口，Esc/失焦关闭并归还焦点；
// 与通知面板互斥（开一个收另一个，互斥点在 DockClick 分支与 AudioPanel::show 里）。
// 布局/绘制/命中在 `minicard_cards::audiopanel`，这里只管窗口与命令。
// ─────────────────────────────────────────────────────────────────────────────
