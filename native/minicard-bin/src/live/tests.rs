use super::*;

#[test]
fn dock_hover_highlight_covers_expanded_area_and_clamps_into_bar() {
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
    let bar = D2D_RECT_F {
        left: 10.0,
        top: 172.0,
        right: 1330.0,
        bottom: 236.0,
    };
    // 悬停放大图标/条上方放开区（y 在条顶之上）也驱动指针高光，y 夹到条顶。
    let p = dock_liquid_pointer(false, 0.0, Some((820.0, 150.0)), bar, 204.0).unwrap();
    assert_eq!(p, (820.0, 172.0));
    // 横向夹到条内。
    let p = dock_liquid_pointer(false, 0.0, Some((5.0, 204.0)), bar, 204.0).unwrap();
    assert_eq!(p, (10.0, 204.0));
    // 拖拽跟随拖拽 x，无指针时 y 用图标中线。
    let p = dock_liquid_pointer(true, 2000.0, None, bar, 204.0).unwrap();
    assert_eq!(p, (1330.0, 204.0));
    // 不在 Dock 交互区不给高光。
    assert_eq!(dock_liquid_pointer(false, 0.0, None, bar, 204.0), None);
}

#[test]
fn dock_press_release_moved_uses_original_press_not_capture_state() {
    let press = Some((3usize, 100.0f32, 204.0f32));
    // 原位/阈值内仍算点击；>4 DIP 才算拖拽排序。
    assert!(!dock_press_moved(None, 100.0, 204.0));
    assert!(!dock_press_moved(press, 100.0, 204.0));
    assert!(!dock_press_moved(press, 103.0, 205.0), "曼哈顿位移 4 不算拖拽");
    assert!(dock_press_moved(press, 104.1, 204.0));
    assert!(dock_press_moved(press, 100.0, 204.0 - 4.5));
    assert!(dock_press_moved(press, 120.0, 204.0), "横向拖动换序必须判定为拖拽");
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn dock_rm_hook_fires_at_most_once() {
    let done = AtomicBool::new(false);
    assert_eq!(dock_rm_index(Some("0"), 1.99, &done, 2), None);
    assert_eq!(dock_rm_index(None, 2.1, &done, 2), None);
    assert_eq!(dock_rm_index(Some("x"), 2.1, &done, 2), None);
    assert_eq!(dock_rm_index(Some("2"), 2.1, &done, 2), None);
    assert!(!done.load(Ordering::Relaxed), "无效触发不应消耗这一次机会");

    assert_eq!(dock_rm_index(Some("1"), 2.01, &done, 2), Some(1));
    assert_eq!(
        dock_rm_index(Some("0"), 2.02, &done, 1),
        None,
        "后续帧即使剩余条目仍可删，也不能再次触发"
    );
    assert_eq!(dock_rm_index(Some("0"), 3.0, &done, 2), None);
    assert!(done.load(Ordering::Relaxed));
}

/// 拖拽换序后：配置里的条目顺序必须与所有随条目下标走的界面状态一致。
#[test]
fn 拖拽换序同步所有逐条状态() {
    let mut items: Vec<char> = "abcdefgh".chars().collect();
    let mut icons: Vec<i32> = (0..8).collect();
    let mut running: Vec<bool> = (0..8).map(|i| i == 5 || i == 7).collect();
    let mut badges: Vec<usize> = (0..8).collect();
    let mut badge_k: Vec<f32> = (0..8).map(|i| i as f32).collect();
    let mut badge_kind: Vec<u8> = (0..8).map(|i| i as u8).collect();

    let (from, to) = (5, 2);
    let item = items.remove(from);
    items.insert(to, item);
    move_vec_item(&mut icons, from, to);
    move_vec_item(&mut running, from, to);
    move_vec_item(&mut badges, from, to);
    move_vec_item(&mut badge_k, from, to);
    move_vec_item(&mut badge_kind, from, to);

    assert_eq!(items, vec!['a', 'b', 'f', 'c', 'd', 'e', 'g', 'h']);
    assert_eq!(icons, vec![0, 1, 5, 2, 3, 4, 6, 7]);
    // 运行点、角标跟着各自的应用走，不是留在原槽位
    assert_eq!(
        running,
        vec![false, false, true, false, false, false, false, true]
    );
    assert_eq!(badges, vec![0, 1, 5, 2, 3, 4, 6, 7]);
    assert_eq!(badge_k, vec![0.0, 1.0, 5.0, 2.0, 3.0, 4.0, 6.0, 7.0]);
    assert_eq!(badge_kind, vec![0, 1, 5, 2, 3, 4, 6, 7]);

    // 向右挪（含插到末尾）同样成立
    let mut right: Vec<i32> = (0..6).collect();
    assert!(move_vec_item(&mut right, 1, 5));
    assert_eq!(right, vec![0, 2, 3, 4, 5, 1]);
    // 越界源是 no-op，不 panic、不改数据
    assert!(!move_vec_item(&mut right, 99, 0));
    assert_eq!(right, vec![0, 2, 3, 4, 5, 1]);
}

#[test]
fn 换序后逐条附属状态的下标映射() {
    // 左移 5 → 2：原 2/3/4 顺次右移；5 到 2
    let old = [0, 1, 2, 3, 4, 5, 6, 7];
    let moved: Vec<usize> = old.iter().map(|&i| index_after_move(i, 5, 2)).collect();
    assert_eq!(moved, vec![0, 1, 3, 4, 5, 2, 6, 7]);
    // 逆映射是置换：每个旧下标仍恰好出现一次
    let mut sorted = moved.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, old);

    // 右移 1 → 5：原 2..=5 左移；1 到 5
    let moved: Vec<usize> = old.iter().map(|&i| index_after_move(i, 1, 5)).collect();
    assert_eq!(moved, vec![0, 5, 1, 2, 3, 4, 6, 7]);
    // 原位不动
    for i in 0..8 {
        assert_eq!(index_after_move(i, 3, 3), i);
    }
}

#[test]
fn 玻璃补间一帧只走一小步不会跳变() {
    let first = approach(30.0, 60.0, 0.02, 0.07);
    assert!(first > 30.0 && first < 40.0, "首帧 {first} 不该跳半程");
    assert!(first - 30.0 < (60.0 - 30.0) * 0.3, "首帧步长要小于 3/10");
}

#[test]
fn 玻璃补间多帧后收敛到目标并停住() {
    let mut v = 30.0f32;
    for _ in 0..25 {
        v = approach(v, 60.0, 0.02, 0.07);
    }
    assert_eq!(v, 60.0, "约 0.5s 后应精确吸附到目标");
    assert_eq!(approach(v, 60.0, 0.02, 0.07), v, "到位后不再变化");
}

/// 默认超采样 = 1×（2026-12-06 文字改 FreeType 1× + LUT；`MC_SS=2` 留给 A/B）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn 默认超采样1倍且可环境变量覆盖() {
    // RAII：断言中途 panic 也能恢复 MC_SS，不污染同进程并行测试
    struct EnvGuard(Option<std::ffi::OsString>);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("MC_SS", v),
                None => std::env::remove_var("MC_SS"),
            }
        }
    }
    let _guard = EnvGuard(std::env::var_os("MC_SS"));

    std::env::remove_var("MC_SS");
    assert_eq!(
        ss_factor(),
        1,
        "无 MC_SS 时必须默认 1×（FT 栅格已接管清晰度）"
    );
    std::env::set_var("MC_SS", "2");
    assert_eq!(ss_factor(), 2, "MC_SS=2 必须可回到 2× 做 A/B");
    std::env::set_var("MC_SS", "1");
    assert_eq!(ss_factor(), 1, "MC_SS=1 必须可退回原生 1×");
    std::env::set_var("MC_SS", "9");
    assert_eq!(ss_factor(), 4, "MC_SS 必须 clamp 到 4");
    std::env::set_var("MC_SS", "0");
    assert_eq!(ss_factor(), 1, "MC_SS 必须 clamp 到 1");
}

/// 0.1.3：显示器增删 / DPI 变化后，窗口位置必须夹回可见工作区（不跑丢）
#[test]
fn 显示器变化后窗口夹回工作区() {
    use crate::guide::R4;
    let work: R4 = (0, 0, 1920, 1040);
    // 完全在右侧屏外 → 贴右缘
    assert_eq!(clamp_pos((2500, 300), (240, 120), work), (1680, 300));
    // 负坐标（副屏被拔掉）→ 贴左/上缘
    assert_eq!(clamp_pos((-500, -200), (240, 120), work), (0, 0));
    // 正常位置不动
    assert_eq!(clamp_pos((100, 100), (240, 120), work), (100, 100));
    // 比工作区还大的窗口：对齐左上（不产生小于 min 的值）
    assert_eq!(clamp_pos((500, 500), (3000, 2000), work), (0, 0));
}

/// 0.1.3 番茄钟持久化：run 态按绝对结束时刻补偿；paused 保剩余；end 已过 = 完成
#[test]
fn pomo_restore_from_config() {
    let now = Instant::now();
    let running = config::PomoState {
        mode: "run".into(),
        dur: 25,
        remain_ms: 25.0 * 60000.0,
        end_unix_ms: Some(unix_now_ms() + 120_000),
    };
    let p = pomo_from_state(Some(&running), now);
    assert_eq!(p.mode, pomo::PomoMode::Run);
    assert!(
        (p.remain(now) - 120_000.0).abs() < 1_500.0,
        "remain = {}",
        p.remain(now)
    );
    assert_eq!(
        p.mmss(now),
        [0, 2, 0, 0],
        "恢复后应立刻是 02:00 那一档，不是默认 25:00"
    );

    let paused = config::PomoState {
        mode: "paused".into(),
        dur: 30,
        remain_ms: 42_000.0,
        end_unix_ms: None,
    };
    let p2 = pomo_from_state(Some(&paused), now);
    assert_eq!(p2.mode, pomo::PomoMode::Paused);
    assert_eq!(p2.total_ms(), 30.0 * 60000.0);
    assert!((p2.remain(now) - 42_000.0).abs() < 1.0);

    // end 已过：仍记 run，但有效模式是「本轮完成」
    let expired = config::PomoState {
        mode: "run".into(),
        dur: 25,
        remain_ms: 0.0,
        end_unix_ms: Some(unix_now_ms() - 1_000),
    };
    let p3 = pomo_from_state(Some(&expired), now);
    assert_eq!(p3.eff_mode(now), pomo::PomoMode::Done);

    // 没有持久化字段 = 全新状态
    let fresh = pomo_from_state(None, now);
    assert_eq!(fresh.mode, pomo::PomoMode::Set);
    assert_eq!(fresh.dur, 25);
}

#[test]
fn short_animations_run_every_display_frame_continuous_ones_are_decimated() {
    let idle = Duration::from_millis(1000);
    let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
    let t60 = DisplayTiming::new(60, crate::display::TimingSource::Dwm);
    // 200Hz 屏：短动效每显示帧 5ms
    assert_eq!(
        anim_step(CardKind::Todo, true, idle, &t200),
        Duration::from_micros(5_000)
    );
    // 时钟是周期性翻位：200Hz 屏也收到 60fps 上限（别每秒白画 40 帧）
    assert_eq!(
        anim_step(CardKind::Clock, true, idle, &t200),
        Duration::from_nanos(16_666_666)
    );
    assert_eq!(
        anim_step(CardKind::Calendar, true, idle, &t200),
        Duration::from_micros(5_000)
    );
    // 通知卡短交互（到达/删除/hover/滚动/清除/状态）也走每显示帧（B 案 2026-11-09）
    assert_eq!(
        anim_step(CardKind::Notify, true, idle, &t200),
        Duration::from_micros(5_000)
    );
    // 连续补间 3 帧抽 1 → 15ms
    assert_eq!(
        anim_step(CardKind::Performance, true, idle, &t200),
        Duration::from_micros(15_000)
    );
    assert_eq!(
        anim_step(CardKind::Music, true, idle, &t200),
        Duration::from_micros(15_000)
    );
    // 60Hz 屏：短动效 16.6667ms；补间不抽帧也是 16.6667ms
    assert_eq!(
        anim_step(CardKind::Todo, true, idle, &t60),
        Duration::from_nanos(16_666_666)
    );
    // 时钟在 60Hz 屏上本来就只有 60fps，不再额外降档
    assert_eq!(
        anim_step(CardKind::Clock, true, idle, &t60),
        Duration::from_nanos(16_666_666)
    );
    assert_eq!(
        anim_step(CardKind::Performance, true, idle, &t60),
        Duration::from_nanos(16_666_666)
    );
    // 144Hz 屏：短动效 6.9444ms；补间 2 帧抽 1 → 13.8889ms
    let t144 = DisplayTiming::new(144, crate::display::TimingSource::Dwm);
    assert_eq!(
        anim_step(CardKind::Calendar, true, idle, &t144),
        Duration::from_nanos(6_944_444)
    );
    assert_eq!(
        anim_step(CardKind::NetRate, true, idle, &t144),
        Duration::from_nanos(13_888_888)
    );
}

#[test]
fn idle_cards_use_their_refresh_interval() {
    let refresh = Duration::from_millis(1000);
    let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
    assert_eq!(anim_step(CardKind::Todo, false, refresh, &t200), refresh);
    assert_eq!(
        anim_step(CardKind::Performance, false, refresh, &t200),
        refresh
    );
}

/// MC_DOCK_HZ 覆盖只影响 Dock；默认跟显示器走（200Hz → 5ms）
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn dock_step_follows_display_unless_overridden() {
    let t200 = DisplayTiming::new(200, crate::display::TimingSource::Dwm);
    // 测试进程里没设 MC_DOCK_HZ → 走显示帧
    if std::env::var("MC_DOCK_HZ").is_err() {
        assert_eq!(dock_step_of(&t200), Duration::from_micros(5_000));
        let t60 = DisplayTiming::new(60, crate::display::TimingSource::Fallback);
        assert_eq!(dock_step_of(&t60), Duration::from_nanos(16_666_666));
    }
}

/// 三态判据与已删除的旧 WebView 版浏览器同一条（`card.html::computeState`）：
/// 没采到 → 空态；3.5s 没新值 → 异常；其余正常。
#[test]
fn data_health_matches_browser_thresholds() {
    assert_eq!(
        DataHealth::of(0, 1_000_000),
        DataHealth::Empty,
        "at=0 = 还没采到"
    );
    assert_eq!(DataHealth::of(1_000, 1_000), DataHealth::Fresh);
    assert_eq!(
        DataHealth::of(1_000, 1_000 + 3_500),
        DataHealth::Fresh,
        "整 3500ms 还算新鲜"
    );
    assert_eq!(DataHealth::of(1_000, 1_001 + 3_500), DataHealth::Stale);
    // 系统时钟回拨（at 在未来）：不能误报异常
    assert_eq!(DataHealth::of(2_000, 1_000), DataHealth::Fresh);
    // 文案就是浏览器那两句
    assert_eq!(DataHealth::Empty.text(), Some("等待数据…"));
    assert_eq!(DataHealth::Stale.text(), Some("数据异常"));
    assert_eq!(DataHealth::Fresh.text(), None);
}

/// 磁盘卡高度按盘数派生（浏览器/外壳同口径），且只在「数据新鲜 + 不是拖动中 + 真的变了」时动手。
#[test]
fn disk_card_height_follows_disk_count() {
    // 1 盘 60 / 2–3 盘 120 / 4–5 盘 180
    // 起点故意用「另一个档」，否则目标 == 当前高度时会按幂等规则返回 None
    for (n, cur, want) in [
        (1usize, 180.0f32, 60.0f32),
        (2, 60.0, 120.0),
        (3, 180.0, 120.0),
        (4, 120.0, 180.0),
        (5, 60.0, 180.0),
    ] {
        assert_eq!(
            disk_height_for(CardKind::Disks, cur, n, DataHealth::Fresh, false),
            Some(want),
            "{n} 块盘应给 {want}px"
        );
        assert_eq!(
            config::disk_height_px(n),
            want,
            "{n} 块盘的高度必须与 config::disk_height_px 同源"
        );
    }
    // 采样还没到（0 块盘只是「未知」）：保持默认档 180，别先缩成空态
    assert_eq!(config::disk_height_px(0), 180.0);
    assert_eq!(
        disk_height_for(CardKind::Disks, 180.0, 0, DataHealth::Fresh, false),
        None,
        "默认档本身就是 180，不该动"
    );
    // 已经是目标高度：不动（否则每秒 SetWindowPos 会让窗口抖）
    assert_eq!(
        disk_height_for(CardKind::Disks, 120.0, 3, DataHealth::Fresh, false),
        None
    );
    // 拖动中：不动（改尺寸会跟磁吸打架）
    assert_eq!(
        disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Fresh, true),
        None
    );
    // 采样没到 / 断了：保持当前高度
    assert_eq!(
        disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Empty, false),
        None
    );
    assert_eq!(
        disk_height_for(CardKind::Disks, 180.0, 1, DataHealth::Stale, false),
        None
    );
    // 其它卡尺寸由 config 定死，绝不跟着盘数变
    assert_eq!(
        disk_height_for(CardKind::Performance, 120.0, 5, DataHealth::Fresh, false),
        None
    );
}

/// 空态/异常态那行字的盒子沿用已删除的旧 WebView 版 `card.html` 的 `.empty`：
/// 字号 0.78125rem、居中盒 = 各卡自己的 padding box（`.card-*` 原文）。
#[test]
fn status_tokens_match_browser_empty_box() {
    let cases = [
        // (卡, 宽, 高, 圆角, 字号, 左右内边距, 上下内边距)
        (
            CardKind::Performance,
            240.0,
            120.0,
            10.0,
            7.8125,
            10.0,
            4.375,
        ),
        (CardKind::Disks, 240.0, 60.0, 15.0, 11.71875, 11.25, 7.5),
        (CardKind::NetRate, 120.0, 120.0, 16.0, 12.5, 8.0, 0.0),
    ];
    for (kind, w, h, radius, fs, pad_lr, pad_tb) in cases {
        let t = status_tokens(kind, w, h);
        assert!(
            (t.radius - radius).abs() < 1e-4,
            "{kind:?} 圆角 {:.4}",
            t.radius
        );
        assert!((t.fs - fs).abs() < 1e-4, "{kind:?} 字号 {:.4}", t.fs);
        assert!(
            (t.pad_lr - pad_lr).abs() < 1e-4,
            "{kind:?} 左右 {:.4}",
            t.pad_lr
        );
        assert!(
            (t.pad_tb - pad_tb).abs() < 1e-4,
            "{kind:?} 上下 {:.4}",
            t.pad_tb
        );
        // body { line-height:1.55 }
        assert!((t.line_h - fs * 1.55).abs() < 1e-4);
        // 圆角必须与正常态那张卡自己的一致，否则空态会露出硬边
        assert!((t.radius - radius_of(kind, w, h)).abs() < 1e-4);
    }
}

/// 弹层标题编码：非 ASCII 也要按 UTF-16 编码且恰好一个结尾 NUL（建窗传 PCWSTR 的契约）。
#[test]
fn overlay_window_title_is_nul_terminated_utf16() {
    let title = "MiniCardLive · DockAudioPanel";
    let units = window_title_utf16(title);
    assert_eq!(*units.last().unwrap(), 0);
    assert_eq!(
        units[..units.len() - 1].iter().filter(|&&u| u == 0).count(),
        0
    );
    assert_eq!(
        String::from_utf16(&units[..units.len() - 1]).unwrap(),
        title
    );
}

/// 打开起点姿态：隐藏从 0/0.18 起播；收起途中反向接当前进度/透明度；静止打开是 (1, 1)。
#[test]
fn overlay_open_pose_covers_hidden_reversing_and_open_states() {
    let now = Instant::now();
    assert_eq!(panel_open_pose(false, None, now), (0.0, PANEL_OPEN_ALPHA0));
    assert_eq!(panel_open_pose(true, None, now), (1.0, 1.0));

    let closing = PanelAnim {
        t0: now,
        from: 1.0,
        to: 0.0,
        secs: PANEL_CLOSE_S,
        alpha_from: 1.0,
        anchored: true,
    };
    let later = now + Duration::from_millis(80);
    let (cur, alpha) = panel_open_pose(true, Some(&closing), later);
    assert!(cur > 0.0 && cur < 1.0, "反向开应从当前进度接上，cur={cur}");
    assert!(alpha > 0.0 && alpha < 1.0, "透明度也应接上，alpha={alpha}");
    assert_eq!(cur, panel_anim_progress(&closing, later));
    assert_eq!(alpha, panel_alpha_now(&closing, later));
}

/// 开合动画公共步骤：开、收到点判定与雾度/弹入两端值；首拍预跑一帧后 anchored=true。
#[test]
fn overlay_anim_step_endpoints_are_exact() {
    let now = Instant::now();
    let mut none: Option<PanelAnim> = None;
    assert!(step_panel_anim(&mut none, now).is_none());

    let mut opening = Some(PanelAnim {
        t0: now,
        from: 0.0,
        to: 1.0,
        secs: PANEL_OPEN_S,
        alpha_from: PANEL_OPEN_ALPHA0,
        anchored: false,
    });
    let first = step_panel_anim(&mut opening, now).expect("opening tick");
    assert!(opening.as_ref().unwrap().anchored);
    assert!(first.opening && !first.done);
    assert!(
        first.fog > panel_fog_k(0.0) && first.fog < 1.0,
        "首拍应已有起雾进度"
    );
    assert!(first.scale > PANEL_POP_FROM && first.scale < 1.0);
    assert!(first.alpha > PANEL_OPEN_ALPHA0 && first.alpha < 1.0);
    let end = step_panel_anim(&mut opening, now + Duration::from_secs(1)).expect("open end");
    assert!(end.opening && end.done);
    assert_eq!(end.fog, 1.0);
    assert_eq!((end.scale, end.alpha), (1.0, 1.0));

    let mut closing = Some(PanelAnim {
        t0: now,
        from: 1.0,
        to: 0.0,
        secs: PANEL_CLOSE_S,
        alpha_from: 1.0,
        anchored: true,
    });
    let mid = step_panel_anim(&mut closing, now).expect("closing mid tick");
    assert!(!mid.opening && !mid.done);
    assert_eq!(mid.fog, 1.0);
    let down = step_panel_anim(&mut closing, now + Duration::from_secs(1)).expect("close end");
    assert!(!down.opening && down.done);
    assert_eq!(down.fog, panel_fog_k(0.0));
    assert_eq!((down.scale, down.alpha), (PANEL_POP_FROM, 0.0));
}

/// 面板开合动画：每拍把 (σ×雾度, 当前 frost) 作为一个合并物料提交，并同步两个缓存。
/// 无 Gfx（重建间隙）仍推进缓存；有 Gfx 时由 WucRoot 按容差决定是否真的重建。
/// 这里验证即使雾度只动了一点、或霜白/模糊在动而雾度没动，缓存也跟随同一拍的目标。
#[test]
fn overlay_anim_material_tracks_combined_target_and_cache() {
    let no_gfx: Option<Gfx> = None;
    let mut fog_k = 1.0f32;
    let mut last_sigma = 7.0f32;
    apply_panel_fog(&no_gfx, &mut fog_k, &mut last_sigma, 10.0, 1.001, 0.405);
    assert_eq!(fog_k, 1.001);
    assert!((last_sigma - 10.01).abs() < 1e-5);
    apply_panel_fog(&no_gfx, &mut fog_k, &mut last_sigma, 10.0, 0.5, 0.575);
    assert_eq!(fog_k, 0.5);
    assert_eq!(last_sigma, 5.0, "缓存按 blur × fog 更新，不变量是 0.5×10");
    // 模糊/霜白目标变了、动画雾度恰好没动：动画分支仍须以下一拍的新 blur 重算并随同 frost 提交。
    apply_panel_fog(&no_gfx, &mut fog_k, &mut last_sigma, 14.0, 0.5, 0.788);
    assert_eq!(last_sigma, 7.0);
}

/// 白纱补间/主题/文字色改了 Palette：可见的音频/状态面板内容层必须重绘；
/// 打开中、正在收起淡出都算可见，隐藏静置不唤醒。
#[test]
fn overlay_palette_change_redraws_open_or_closing_panels_only() {
    assert!(panel_content_palette_dirty(true, true, false));
    assert!(panel_content_palette_dirty(true, true, true));
    assert!(panel_content_palette_dirty(true, false, true));
    assert!(!panel_content_palette_dirty(true, false, false));
    assert!(!panel_content_palette_dirty(false, true, false));
    assert!(!panel_content_palette_dirty(false, false, true));
}

/// 音频/状态面板展开到点那一拍：雾度直接取精确1.0，合并提交一次同时把
/// last_sigma 落到配置 blur；不再出现“先写 blur×0.9915 再单独回写 blur”的第二次重建。
#[test]
fn overlay_opening_completion_submits_exact_full_material_once() {
    let no_gfx: Option<Gfx> = None;
    let blur = 2.594_793_8f32;
    let frost = 0.405f32;
    assert_eq!(panel_fog_for_update(true, true, 0.98875), 1.0);
    assert_eq!(panel_fog_for_update(true, false, 0.98875), 0.98875);
    assert_eq!(panel_fog_for_update(false, true, 0.003), 0.003);

    let mut fog_k = 0.98875f32;
    let mut last_sigma = blur * 0.98875;
    let fog = panel_fog_for_update(true, true, 0.98875);
    apply_panel_fog(&no_gfx, &mut fog_k, &mut last_sigma, blur, fog, frost);
    assert_eq!(fog_k, 1.0);
    assert_eq!(last_sigma, blur, "到点帧唯一一次合并提交已把 σ 精确落到目标");
}

/// 回归：通知面板普通展开到点前，panel_anim_step 已清空 panel_anim；完成拍仍须
/// 放行一次 σ=blur×1.0 的合并写入，不能停在最后一帧的 blur×k 而持续欠糊。
#[test]
fn overlay_notify_completion_frame_still_writes_final_material() {
    // 普通展开完成拍：animating_now=false，但 was_animating=true，上一拍 k≈0.985。
    assert!(panel_backdrop_write_needed(
        false, true, false, false, 0.985 - 1.0
    ));
    // 到点截断误差很小但材质/模糊同拍变化，也必须写。
    assert!(panel_backdrop_write_needed(
        false, true, false, true, -0.0005
    ));
    // 开合进行中：雾度系数在动就写；恰好不动且无材质变化则省掉。
    assert!(panel_backdrop_write_needed(
        true, true, false, false, 0.02
    ));
    assert!(!panel_backdrop_write_needed(
        true, true, false, false, 0.001
    ));
    assert!(panel_backdrop_write_needed(
        true, true, false, true, 0.001
    ));
    // 静止的通知面板由主循环非动画分支写；tick 的绘制循环不重复写。
    assert!(!panel_backdrop_write_needed(
        false, false, false, true, 0.04
    ));
    // 补间时因动画延后写，完成同一拍仍要补交合并更新。
    assert!(panel_backdrop_write_needed(
        false, true, true, true, 0.0
    ));
    // 完成帧即使 Dock 正忙也必须绕过让帧闸门，保证上面的最终写入真的能执行。
    assert!(panel_completion_bypasses_yield(true, true, false));
    // 普通静止帧不冒充完成帧；进行中的动画仍由原有 pop 条件绕过，不靠此标志。
    assert!(!panel_completion_bypasses_yield(true, false, false));
    assert!(!panel_completion_bypasses_yield(true, true, true));
    assert!(!panel_completion_bypasses_yield(false, true, false));
}

/// 弹入变换写合成器：没有 Gfx 时不推进 pop_last（重建完下一帧再补写），
/// 终态 (1,1) 与中间帧都走同一判定。
#[test]
fn overlay_pop_sync_waits_for_gfx_before_advancing_cache() {
    let no_gfx: Option<Gfx> = None;
    let mut pop_last = (1.0f32, 1.0f32);
    sync_overlay_pop(&no_gfx, (12.0, 34.0), &mut pop_last, 0.9, 0.5);
    assert_eq!(pop_last, (1.0, 1.0));
    assert!(
        panel_pop_should_apply(pop_last, (0.9, 0.5)),
        "缓存未推进，下一帧有 Gfx 时必须仍会写入"
    );
}

#[test]
fn live_start_sigma_uses_profile_when_flag_omitted_and_keeps_explicit_actual_sigma() {
    use minicard_core::glass::{blur_sigma_dip, GlassProfile};

    // 直接 `--live` 省略 `--blur`：必须按有效档位换算，不能落回旧默认 σ=30。
    assert_eq!(startup_sigma_dip(None, GlassProfile::new(30, 0)), 0.0);
    assert_eq!(startup_sigma_dip(None, GlassProfile::new(30, 50)), 6.0);
    assert_eq!(startup_sigma_dip(None, GlassProfile::new(30, 75)), 14.0);
    let default = startup_sigma_dip(None, GlassProfile::default());
    assert!((default - blur_sigma_dip(30.0)).abs() < 1e-6);
    assert!((default - 2.594_793_8).abs() < 1e-6, "默认应是 σ≈2.595 而不是旧 30");

    // 壳/探针显式传的是实际 σ（DIP），合法值保持原义，即使与配置档位不同。
    assert_eq!(
        startup_sigma_dip(Some(6.0), GlassProfile::new(30, 50)),
        6.0
    );
    assert_eq!(
        startup_sigma_dip(Some(30.0), GlassProfile::new(30, 0)),
        30.0
    );

    // 非法值不能覆盖配置有效档位。
    for bad in [-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            startup_sigma_dip(Some(bad), GlassProfile::new(30, 50)),
            6.0,
            "bad={bad}"
        );
    }
}
