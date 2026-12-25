use super::*;

use std::sync::Once;

static REG: Once = Once::new();

fn hidden_window() -> Option<HWND> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
    let hinst = unsafe { GetModuleHandleW(None).ok()? };
    let cls = w!("MiniCardLiveTest");
    REG.call_once(|| unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    // 摆在所有显示器外面，别打扰正在用的桌面
    unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            cls,
            w!("mc-live-test"),
            WS_POPUP,
            -4000,
            -4000,
            240,
            180,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()
    }
}

fn test_win(hwnd: HWND, kind: CardKind, w: f32, h: f32) -> Option<CardWin> {
    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 {
            96
        } else {
            d
        }
    } as f32;
    let w_px = (w * dpi / 96.0).round() as u32;
    let h_px = (h * dpi / 96.0).round() as u32;
    let mut gfx =
        Gfx::new_scaled(hwnd, w_px, h_px, dpi, radius_of(kind, w, h), ss_factor()).ok()?;
    gfx.text_dx = 0.0;
    let state = match kind {
        CardKind::Weather => State::Weather { seen_at: i64::MIN },
        _ => State::Disks { warn90: true },
    };
    Some(CardWin {
        hwnd,
        gfx: Some(gfx),
        kind,
        w,
        h,
        state,
        panel: false,
        panel_anim: None,
        panel_sigma: 0.0,
        panel_bd_last: (1.0, 1.0),
        panel_anchor: (0.0, 0.0),
        panel_bd_anchor: (0.0, 0.0),
        next_draw: Instant::now(),
        refresh: Duration::from_millis(5000),
        timing: DisplayTiming::new(60, crate::display::TimingSource::Fallback),
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        fps: None,
        id: String::new(),
        cfg_idx: 0,
        dpi,
        cover_at: Instant::now(),
        covered: false,
        draw_err: None,
    })
}

fn test_engine() -> Option<TextEngine> {
    // 产品文字走系统字体集（微软雅黑），图形用例与线上口径保持一致。
    TextEngine::from_system("Microsoft YaHei").ok()
}

/// 一进程多窗（每窗一个 `Gfx`）：文字位图缓存不能跨窗口复用。
///
/// 2026-12-11 十张卡全接 v4 后 live 第一次暴露：`dw.rs` 的上屏位图缓存键只有
/// (字形, 颜色)，位图却绑在某个窗口的 D2D 上下文上；下一个窗口复用它，
/// `EndDraw` 报 `D2DERR_WRONG_FACTORY`（0x88990012），整个绘制进程退出。
#[test]
fn 两个窗口交替画字不复用别的窗口的字形位图() {
    let Some(h1) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let Some(h2) = hidden_window() else {
        eprintln!("跳过：建不了第二个窗口");
        unsafe {
            let _ = DestroyWindow(h1);
        }
        return;
    };
    let mk = |hwnd: HWND| Gfx::new_scaled(hwnd, 240, 120, 96.0, 16.0, 1).ok();
    let (Some(g1), Some(g2)) = (mk(h1), mk(h2)) else {
        eprintln!("跳过：D3D/D2D 不可用");
        unsafe {
            let _ = DestroyWindow(h1);
            let _ = DestroyWindow(h2);
        }
        return;
    };
    let te = TextEngine::from_system("Microsoft YaHei").expect("系统雅黑");
    let spec = minicard_draw::layout::TextSpec {
        s: "12:34".into(),
        size: 32.0,
        line_h: 38.0,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: true,
        spacing_em: 0.0,
    };
    let fg = D2D1_COLOR_F {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    // 交替画两轮：第二轮若命中「另一个窗口」的位图缓存，就是这次 live 退出的那个 bug。
    for round in 0..2 {
        for (i, g) in [&g1, &g2].iter().enumerate() {
            g.begin().expect("begin");
            minicard_draw::text::draw_text(
                g,
                &spec,
                8.0,
                8.0,
                200.0,
                40.0,
                minicard_draw::text::Mode::Clip,
                fg,
                &te,
            )
            .unwrap_or_else(|e| panic!("第 {round} 轮窗口 {i} 画字失败: {e:?}"));
            g.end().unwrap_or_else(|e| {
                panic!("第 {round} 轮窗口 {i} EndDraw 失败（跨窗复用字形位图？）: {e:?}")
            });
        }
    }
    unsafe {
        let _ = DestroyWindow(h1);
        let _ = DestroyWindow(h2);
    }
}

/// 磁盘卡：1 / 3 / 5 盘 → 窗口 60 / 120 / 180（逻辑点），且每次都重造了 Gfx。
#[test]
fn 磁盘卡换高度真的改窗口尺寸并重建绘图() {
    let Some(hwnd) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let Some(mut win) = test_win(hwnd, CardKind::Disks, 240.0, 180.0) else {
        eprintln!("跳过：D3D/WUC 不可用");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    for (n, want) in [(1usize, 60.0f32), (3, 120.0), (5, 180.0)] {
        let target = disk_height_for(win.kind, win.h, n, DataHealth::Fresh, false)
            .unwrap_or_else(|| panic!("{n} 盘应该换高度"));
        assert_eq!(target, want, "{n} 盘的目标高度");
        set_card_height(
            &mut win,
            target,
            BackdropMaterial::from_theme(minicard_core::config::Theme::Dark, 7.0, 1.0),
        )
        .expect("换高度");
        let mut r = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut r) }.expect("GetWindowRect");
        let got = (r.bottom - r.top) as f32 * 96.0 / win.dpi;
        eprintln!(
            "{n} 盘 → 窗口 {}×{} 物理 px = {got:.1} 逻辑点（目标 {want:.0}）",
            r.right - r.left,
            r.bottom - r.top
        );
        assert!(
            (got - want).abs() <= 1.0,
            "{n} 盘：窗口 {got} 逻辑点，应为 {want}"
        );
        assert!((win.h - want).abs() < 0.5, "win.h 应同步成 {want}");
        assert!(win.gfx.is_some(), "换完高度必须还有一份能画的 Gfx");
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// 空态 / 异常态：整卡一行字，且**居中**（取字墨迹包围盒的中心）。
/// dump 出来的 BGRA 留在 `MC_EVIDIR`（默认临时目录），便于人眼复核。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn 空态与异常态各画出一行居中的字() {
    let Some(hwnd) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let Some(mut win) = test_win(hwnd, CardKind::Disks, 240.0, 60.0) else {
        eprintln!("跳过：D3D/WUC 不可用");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let Some(te) = test_engine() else {
        eprintln!("跳过：没有字体");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let pal = Palette::new(30.0, false);
    let dir = std::env::var("MC_EVIDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let tk = status_tokens(win.kind, win.w, win.h);
    for (txt, name) in [("等待数据…", "empty"), ("数据异常", "error")] {
        let path = dir.join(format!("live-status-{name}.bgra"));
        win.gfx.as_mut().unwrap().dump = Some(path.clone());
        paint_status(
            win.gfx.as_ref().unwrap(),
            &te,
            &pal,
            &tk,
            win.w,
            win.h,
            txt,
            None,
        )
        .expect("画空态");
        win.gfx.as_mut().unwrap().dump = None;

        let pix = std::fs::read(&path).expect("dump 文件");
        let dims = std::fs::read_to_string(path.with_extension("txt")).expect("dump 尺寸");
        let (w, h) = {
            // .txt = `宽x高 时刻ms`（动效取证要时刻），这里只取尺寸
            let head = dims.split_whitespace().next().unwrap_or("");
            let mut it = head.split('x').filter_map(|v| v.parse::<usize>().ok());
            (it.next().expect("w"), it.next().expect("h"))
        };
        assert_eq!(pix.len(), w * h * 4, "{name}: 读回的像素数与尺寸不符");

        // ① 卡片铺满（白纱 alpha 很低但不是 0）：四个角之外都该有像素
        let a = |x: usize, y: usize| pix[(y * w + x) * 4 + 3];
        assert!(
            a(w / 2, h / 2) > 0 || a(w / 2, 4) > 0,
            "{name}: 卡片没画出来"
        );

        // ② 中间那一带必须有「字」（muted 是不透明的，白纱只有 ~9% alpha）
        let mut ink = 0usize;
        let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0usize, usize::MAX, 0usize);
        for yy in (h / 4)..(h * 3 / 4) {
            for xx in 0..w {
                if a(xx, yy) > 150 {
                    ink += 1;
                    x0 = x0.min(xx);
                    x1 = x1.max(xx);
                    y0 = y0.min(yy);
                    y1 = y1.max(yy);
                }
            }
        }
        assert!(ink > 40, "{name}: 中间带只有 {ink} 个字墨迹像素");
        let cx = (x0 + x1) as f32 / 2.0;
        let cy = (y0 + y1) as f32 / 2.0;
        assert!(
            (cx - w as f32 / 2.0).abs() <= 4.0,
            "{name}: 字没水平居中（墨迹中心 {cx:.1}，卡片中心 {:.1}）",
            w as f32 / 2.0
        );
        assert!(
            (cy - h as f32 / 2.0).abs() <= 4.0,
            "{name}: 字没垂直居中（墨迹中心 {cy:.1}，卡片中心 {:.1}）",
            h as f32 / 2.0
        );
        eprintln!(
            "{name}: {w}×{h}, 墨迹 {ink}px 中心 ({cx:.1},{cy:.1}) → {}",
            path.display()
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// 天气刷新线程只写共享值，重绘得靠这条链路：draw_one 记下画的是哪一版 `at`，
/// 主循环发现 `at` 变了就把 `next_draw` 提到当下（不然最多等 60s 的 refresh 节拍）。
#[test]
fn 天气换版后记下新的_at() {
    let Some(hwnd) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let Some(mut win) = test_win(hwnd, CardKind::Weather, 240.0, 180.0) else {
        eprintln!("跳过：D3D/WUC 不可用");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let Some(te) = test_engine() else {
        eprintln!("跳过：没有字体");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    win.state = State::Weather { seen_at: 100 };
    let wsnap = wx::WeatherSnap {
        at: 200,
        city: "北京".into(),
        temp: 21.0,
        code: 0,
        humidity: 40,
        air: "优".into(),
        aqi: 42.0,
        ..Default::default()
    };
    let ws: wx::SharedWeather = Arc::new(std::sync::RwLock::new(Some(wsnap)));
    let snap = data::spawn_sampler();
    let pal = Palette::new(30.0, false);
    draw_one(
        &mut win,
        &snap,
        &ws,
        &te,
        &pal,
        DataHealth::Fresh,
        Instant::now(),
        (2026, 11, 4, 10, 30),
        "2026年11月4日 周三",
        "",
    )
    .expect("画天气卡");
    match win.state {
        State::Weather { seen_at } => assert_eq!(seen_at, 200, "应记下画上去的那一版 at"),
        _ => panic!("状态变了"),
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// D5：只有「总开关开 + 至少一张启用中的通知卡」才允许轮询通知。
#[test]
fn notify_wanted_requires_switch_and_enabled_card() {
    let mut cfg = Config::default();
    cfg.cards.clear();
    cfg.settings.notify_card = true;
    assert!(!notify_wanted(&cfg), "没有通知卡时不应轮询");

    let mut card = config::CardInstance::default();
    card.kind = CardKind::Notify;
    card.enabled = true;
    cfg.cards.push(card);
    assert!(notify_wanted(&cfg));

    cfg.cards[0].enabled = false;
    assert!(!notify_wanted(&cfg), "卡片在桌面关掉时不应轮询");
    cfg.cards[0].enabled = true;
    cfg.settings.notify_card = false;
    assert!(!notify_wanted(&cfg), "总开关关掉时不应轮询");
}

// ── Dock 通知交互动效（纯函数；规格来自当时未入库的本地动效记录） ──

/// 测试用：`from → to` 这一段（透明度从 `alpha_from` 起）在归一化 u 处的 (缩放, 透明度)
fn seg(from: f32, to: f32, alpha_from: f32, u: f32) -> (f32, f32) {
    let u = u.clamp(0.0, 1.0);
    (
        panel_scale(from + (to - from) * panel_spring_ease(u)),
        panel_alpha_seg(alpha_from, to >= from, u),
    )
}

/// 面板弹入：起点 0.80 + **一层看得见的淡影**（不是全透明），终点正好 1/1
/// （静止态与旧路径逐位一致）。
#[test]
fn 面板弹入起止点与静止态一致() {
    let (s0, a0) = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.0);
    assert!((s0 - PANEL_POP_FROM).abs() < 1e-5, "{s0}");
    assert!(
        (a0 - PANEL_OPEN_ALPHA0).abs() < 1e-6 && a0 > 0.10,
        "起点就该看得见：{a0}"
    );
    let (s1, a1) = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 1.0);
    assert!(
        (s1 - 1.0).abs() < 1e-6 && (a1 - 1.0).abs() < 1e-6,
        "终态必须是 1/1"
    );
    // 单调：越到后面越大、越不透明（不回头、不闪）
    let mut last = (0.0, 0.0);
    for i in 0..=200 {
        let v = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, i as f32 / 200.0);
        assert!(
            v.0 >= last.0 - 1e-6 && v.1 >= last.1 - 1e-6,
            "{v:?} < {last:?}"
        );
        last = v;
    }
}

/// 锁步锚点钉在按钮中线上（用户 2026-12-16）：面板中线对齐钮中线时锚点是底边正中
/// (w/2, h)；被工作区夹偏时投影跟着偏、全程夹进 [6, w−6]。锚点恒在窗内时视觉层
/// 缩放任何一帧都不出窗——左缘 = ax(1-k) ≥ 0、右缘 = ax(1-k)+w·k ≤ w、底缘 = h 恒贴窗底。
/// 两层同锚点同缩放由 `WucRoot::set_pop_transform` 结构保证（同一组 Visual 属性
/// 写两层 sprite），这里只钉投影与不出窗本身别被顺手改走样。
#[test]
fn 面板锁步锚点在按钮中线且不越窗界() {
    let (w, h) = (360.0f32, 460.0f32);
    // 未被夹：面板左缘 = 钮中线 − w/2 → 锚点底边正中
    let (ax, ay) = panel_pop_anchor(1000.0, 1000.0 - w / 2.0, w, h);
    assert_eq!((ax, ay), (w / 2.0, h));
    // 被工作区夹偏：钮中线跑到面板外侧 → 投影夹到 [6, w−6]，锚还在钮那侧
    assert_eq!(panel_pop_anchor(500.0, 900.0, w, h).0, 6.0);
    assert_eq!(panel_pop_anchor(2000.0, 900.0, w, h).0, w - 6.0);
    for (bd_x, px) in [(1000.0, 820.0), (1000.0, 1000.0 - w / 2.0), (1000.0, 990.0)] {
        let (ax, ay) = panel_pop_anchor(bd_x, px, w, h);
        for i in 0..=100 {
            let k = PANEL_POP_FROM + (1.0 - PANEL_POP_FROM) * i as f32 / 100.0;
            let left = ax * (1.0 - k);
            let top = ay * (1.0 - k);
            let right = left + w * k;
            let bottom = top + h * k;
            assert!(
                left >= 0.0 && top >= 0.0 && right <= w && bottom <= h,
                "k={k} 越窗"
            );
            assert!((bottom - h).abs() < 1e-3, "底缘恒贴窗底 k={k}");
        }
    }
}

/// 通知页对齐的是「此刻画面上的铃铛中线」：指针压在 Dock 上时条展开，右端槽会整体
/// 右移（本机 24px）。只按静止态几何摆面板就会偏在按钮左侧；展开态也必须正中对齐。
#[test]
fn 通知面板中线跟随悬停展开后的铃铛且夹在工作区() {
    use minicard_cards::dock::Tokens;
    use minicard_core::config::{Dock, DockItem};
    use minicard_core::sysstatus::PowerState;

    let mut d = Dock::default();
    d.size = 48;
    d.mag = 50;
    d.cx = 960.0;
    d.y = 975.0;
    d.notify = true;
    d.sys_audio = true;
    d.sys_network = true;
    d.sys_battery = true;
    d.items = (0..17)
        .map(|i| DockItem {
            name: format!("app{i}"),
            ..Default::default()
        })
        .collect();
    let mut cfg = Config::default();
    cfg.dock = d.clone();
    let power = PowerState {
        has_battery: Some(true),
        ..Default::default()
    };
    let tk = Tokens::dock_with_power(&d, &power);
    let rest = tk.geo(&d, None, 0.0);
    // 指针在右端状态格/铃铛上：live 抑制图标放大（px=None），但条宽仍按 ease 展开到最大。
    let hot = tk.geo(&d, None, 1.0);
    let screen_bell = |inside: f32| 960.0 - tk.w / 2.0 + inside;
    let bell_rest = screen_bell(rest.bell_cx);
    let bell_hot = screen_bell(hot.bell_cx);
    assert!(
        bell_hot - bell_rest > 1.0,
        "悬停展开应把铃铛向右推：rest={bell_rest} hot={bell_hot}"
    );
    let w = NOTIFY_PANEL_W;
    let h = NOTIFY_PANEL_H;
    let work = (0, 0, 1920, 1040);
    // 统一锚点几何（与 live 跟随同一条函数）：96 DPI 下 Dock 原点 = round(cx − w/2), round(y+MARGIN−top)
    let origin = (
        (960.0 - tk.w / 2.0).round() as i32,
        ((975.0 + minicard_core::config::Dock::MARGIN) - tk.top).round() as i32,
    );
    let rect_rest =
        dock_overlay::overlay_rect(OverlayAnchor::Notify, origin, 96.0, &rest, work, w, h)
            .expect("悬停静止态应可投放通知面板");
    let rect_hot =
        dock_overlay::overlay_rect(OverlayAnchor::Notify, origin, 96.0, &hot, work, w, h)
            .expect("悬停展开态应可投放通知面板");
    assert!(
        rect_hot.x > rect_rest.x,
        "悬停展开把铃铛右推 → 面板也应右移：rest {} hot {}",
        rect_rest.x,
        rect_hot.x
    );
    for (geo, rect) in [(&rest, &rect_rest), (&hot, &rect_hot)] {
        let bell_px = origin.0 as f32 + geo.bell_cx;
        let got_cx = rect.x as f32 + rect.w as f32 / 2.0;
        assert!(
            (got_cx - bell_px).abs() <= 0.5 + 1e-4,
            "面板中线 {got_cx} 应等于铃铛中线 {bell_px}"
        );
        let bar_top_px = (origin.1 as f32 + geo.bar.top).round() as i32;
        assert_eq!(
            rect.y + rect.h,
            bar_top_px - minicard_cards::dock::PANEL_GAP as i32
        );
        assert_eq!(rect.anchor.1, h);
    }
    // 靠屏幕右缘：整窗夹回工作区，但弹入缩放锚点仍投影回真实铃铛中线（夹在窗内不越界）
    let edge_px = 1900.0f32;
    let bar_top_px = origin.1 as f32 + rest.bar.top;
    let r = dock_overlay::rect_at(edge_px, bar_top_px, 96.0, w, h, work);
    assert_eq!(r.x, 1920 - w as i32);
    assert!((r.x as f32 + r.anchor.0 - edge_px).abs() < 0.01);
    assert!(r.anchor.0 >= 6.0 && r.anchor.0 <= w - 6.0 && r.anchor.1 == h);
    // 贴左缘：夹到工作区左缘、锚点仍在 [6, w−6]
    let r_left = dock_overlay::rect_at(10.0, bar_top_px, 96.0, w, h, work);
    assert_eq!(r_left.x, 0);
    assert!(r_left.anchor.0 >= 6.0 && r_left.anchor.0 <= w - 6.0);
    // 走配置静止兜底（建窗/尚无绘制帧）也得到同一口径的铃铛槽矩形
    let ((ox, oy), dpi0, tk0, geo0) = dock_overlay::resting_frame(&cfg.dock, &power, 96.0);
    let r0 = dock_overlay::overlay_rect(OverlayAnchor::Notify, (ox, oy), dpi0, &geo0, work, w, h)
        .expect("静止兜底可投放");
    assert_eq!(
        (r0.x, r0.y, r0.w, r0.h),
        (rect_rest.x, rect_rest.y, rect_rest.w, rect_rest.h)
    );
    assert_eq!(tk0.w, tk.w);
}

/// 弹层层级映射纯函数 —— 智能避让收口后，旧 dock.z 三档一律恒置顶。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn 四个弹层层级忽略旧dock_z恒置顶() {
    use minicard_core::config::ZOrder;
    for legacy in [ZOrder::Top, ZOrder::Desktop, ZOrder::Normal] {
        assert_eq!(overlay_z_of(legacy), OverlayZ::Topmost, "{legacy:?}");
    }
}

/// 缓动形状（用户选回来的一版）：两端零速度（不硬拐）、单调、偏「快出后稳」。
#[test]
fn 面板缓动两端零速度且单调() {
    let e = panel_spring_ease;
    assert!(
        e(0.0).abs() < 1e-6 && (e(1.0) - 1.0).abs() < 1e-6,
        "起止点必须是 0/1"
    );
    let mut last = 0.0f32;
    for i in 0..=1000 {
        let v = e(i as f32 / 1000.0);
        assert!(
            v >= last - 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&v),
            "进度回头：{v} < {last}"
        );
        last = v;
    }
    // 起步不硬拉：前 5% 时间只走掉不到 10%（easeOutCubic 在这里是 14%，且一上手就满速）
    assert!(e(0.05) < 0.10, "起步太硬：{}", e(0.05));
    // 落点不硬停：最后 5% 时间几乎不再移动
    assert!(1.0 - e(0.95) < 0.02, "收尾太硬：{}", 1.0 - e(0.95));
    // 中段：比线性早（这一版的手感就是「中段一口气长出来」），但不至于一瞬间全出来
    let mid = e(0.5);
    assert!((0.60..0.92).contains(&mid), "中点应在 0.60~0.92：{mid}");
}

/// 打开 440ms / 收起 260ms：到点必须恰好到终态，且打开比收起慢（进慢出快）。
#[test]
fn 面板开合按时到点且能半途反转() {
    let t0 = Instant::now();
    let open = PanelAnim {
        t0,
        from: 0.0,
        to: 1.0,
        secs: panel_secs(0.0, 1.0),
        alpha_from: PANEL_OPEN_ALPHA0,
        anchored: true,
    };
    assert!(
        (open.secs - PANEL_OPEN_S).abs() < 1e-6,
        "整段打开就是标称时长"
    );
    assert!(panel_anim_progress(&open, t0) < 1e-5);
    let half = panel_anim_progress(&open, t0 + Duration::from_secs_f32(PANEL_OPEN_S * 0.5));
    assert!(half > 0.5, "中点应过半（比线性早看到东西），实测 {half}");
    assert!(
        (panel_anim_progress(&open, t0 + Duration::from_secs_f32(PANEL_OPEN_S)) - 1.0).abs() < 1e-5
    );
    let close = PanelAnim {
        t0,
        from: 1.0,
        to: 0.0,
        secs: panel_secs(1.0, 0.0),
        alpha_from: 1.0,
        anchored: true,
    };
    assert!((close.secs - PANEL_CLOSE_S).abs() < 1e-6);
    let ch = panel_anim_progress(&close, t0 + Duration::from_secs_f32(PANEL_CLOSE_S * 0.5));
    assert!(
        (0.05..0.5).contains(&ch),
        "收起中点应已缩回一半以上，实测 {ch}"
    );
    assert!(panel_anim_progress(&close, t0 + Duration::from_secs_f32(PANEL_CLOSE_S)).abs() < 1e-5);
    assert!(PANEL_CLOSE_S < PANEL_OPEN_S, "收比开快");
    // 时长兜底：440/260 是用户对比过三版后选回来的值（620「有点慢」/ 500 试过），
    // 别在后续改动里又悄悄变成 600+ 那种拖沓，也别回到 280ms 的一闪而过。
    assert!(
        (0.40..=0.48).contains(&PANEL_OPEN_S),
        "打开时长偏离用户拍板值：{PANEL_OPEN_S}"
    );
    assert!(
        (0.22..=0.30).contains(&PANEL_CLOSE_S),
        "收起时长偏离拍板值：{PANEL_CLOSE_S}"
    );
    // 半途反转（收起没跑完又点开）：从当前值接着长大，不回跳到 0
    let mid = 0.4;
    let back = PanelAnim {
        t0,
        from: mid,
        to: 1.0,
        secs: panel_secs(mid, 1.0),
        alpha_from: 0.4,
        anchored: true,
    };
    assert!((panel_anim_progress(&back, t0) - mid).abs() < 1e-5);
}

/// 时长按「还要走多远」缩短：反复点铃铛时只差一点点不会拖满整段（但最短收在 35%）。
#[test]
fn 面板反转时时长按距离缩短() {
    assert!((panel_secs(0.0, 1.0) - PANEL_OPEN_S).abs() < 1e-6);
    assert!((panel_secs(1.0, 0.0) - PANEL_CLOSE_S).abs() < 1e-6);
    // 中途反转：0.5 → 1 只走一半距离 → 一半时长
    assert!((panel_secs(0.5, 1.0) - PANEL_OPEN_S * 0.5).abs() < 1e-6);
    // 已经 95% 了：不再拖满，收在 35% 的下限
    assert!((panel_secs(0.95, 1.0) - PANEL_OPEN_S * PANEL_MIN_SPAN).abs() < 1e-6);
    assert!(
        panel_secs(0.5, 0.0) < panel_secs(1.0, 0.0),
        "收一半该比收整段快"
    );
}

/// 淡入比缩放早收尾：点下去先显形（不能「半天不出来」），大小再慢慢稳住。
#[test]
fn 面板淡入早于缩放收尾() {
    let a_half = seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.5);
    assert!(a_half.1 > 0.999, "中点就该全不透明，实测 {}", a_half.1);
    assert!(a_half.0 < 0.999, "缩放此时还没到位，实测 {}", a_half.0);
    // 段内 30%（440ms 时约 132ms，与旧版 124ms 同档）就全不透明：后半程只剩「长大」
    assert!(seg(0.0, 1.0, PANEL_OPEN_ALPHA0, PANEL_FADE_U).1 > 0.999);
    assert!(
        seg(0.0, 1.0, PANEL_OPEN_ALPHA0, 0.15).1 > 0.55,
        "15% 时就该看清了"
    );
    // 收起方向：整段匀速淡出（260ms 里掉干净，不在最后一帧「啪」地消失）
    assert!(
        (seg(1.0, 0.0, 1.0, 0.5).1 - 0.5).abs() < 0.01,
        "收起中点该淡到一半"
    );
    assert!(seg(1.0, 0.0, 1.0, 0.9).1 < 0.15, "收起尾段要落干净");
    assert!(seg(1.0, 0.0, 1.0, 1.0).1.abs() < 1e-6);
}

/// 点下去第一帧就得看得见（用户：「点击后出现的时间可以早一点」）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn 面板首帧就有淡影并逐帧加深() {
    // 首帧：透明度从 PANEL_OPEN_ALPHA0 起跳（预跑一帧 → 约 0.23），不是从 0 慢慢淡进来
    let (_, a_first) = panel_pop_seq(0);
    assert!(
        a_first >= 0.20,
        "首帧只有 {a_first} 的可见度，用户会看成「没出来」"
    );
    // 之后单调加深（到 1 就停），段内 30% 收满
    let mut last = -1.0f32;
    for frame in 0..10u32 {
        let (_, a) = panel_pop_seq(frame);
        assert!(a >= last - 1e-6, "第 {frame} 帧倒退：{a} < {last}");
        if a < 1.0 {
            assert!(a > last, "第 {frame} 帧没在涨：{a} <= {last}");
        }
        last = a;
    }
    assert!(panel_pop_seq(1).1 > panel_pop_seq(0).1, "前两帧就该在变深");
    let full = (PANEL_FADE_U * PANEL_OPEN_S * 60.0).ceil() as u32;
    assert!(
        panel_pop_seq(full).1 > 0.99,
        "第 {full} 帧（段内 {}%）就该满不透明：{}",
        PANEL_FADE_U * 100.0,
        panel_pop_seq(full).1
    );
    // 缩放第 1→2 帧只挪 1% 出头（这一版曲线中段本来就快，但首帧不能一下跳到位）
    let (s0, _) = panel_pop_seq(0);
    let (s1, _) = panel_pop_seq(1);
    assert!((s1 - s0).abs() < 0.02, "首帧缩放跳变 {s0} -> {s1}");
}

/// 半途改方向时**缩放与透明度都接着上一帧**（不跳回 0.80/全透明，否则反复点击会闪一下）。
#[test]
fn 面板反转时缩放与透明度连续() {
    // 收起跑到一半（p=0.42、透明度 0.7）时又点开：新一段必须从 (0.42, 0.7) 起步
    let p = 0.42f32;
    let a_now = 0.7f32;
    let (s_open, a_open) = seg(p, 1.0, a_now, 0.0);
    let (s_close, a_close) = seg(p, 0.0, a_now, 0.0);
    assert!((s_open - s_close).abs() < 1e-6, "改方向缩放不许跳变");
    assert!((a_open - a_close).abs() < 1e-6, "改方向透明度不许跳变");
    assert!((a_open - a_now).abs() < 1e-6, "透明度必须从上一帧的值接上");
    assert!((s_open - panel_scale(p)).abs() < 1e-6, "{s_open}");
    // 接着往上走，不会先掉回 0 再淡入
    let (_, a_later) = seg(p, 1.0, a_now, 0.2);
    assert!(
        a_later > a_now,
        "接上之后应继续变不透明：{a_later} <= {a_now}"
    );
}

/// 起雾曲线：进度 0 → 0（几乎不糊）、1 → 1（配置值），单调，且「一长出来就带薄雾」。
#[test]
fn 面板起雾跟着时间均匀走() {
    // 起点就压在「开始有雾」的门槛上（再低会被降采样噪声吃掉、白白浪费前 70ms），
    // 终点正好是配置的目标模糊 —— 中间线性，整段 440ms 均匀起雾。
    assert!((panel_fog_k(0.0) - 0.25).abs() < 1e-6, "起点该在起雾门槛上");
    assert!((panel_fog_k(1.0) - 1.0).abs() < 1e-6, "终点该是配置值");
    let mut last = -1.0f32;
    for i in 0..=100 {
        let v = panel_fog_k(i as f32 / 100.0);
        assert!(
            v >= last - 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&v),
            "回头：{v} < {last}"
        );
        last = v;
    }
    // 线性：等间隔抽样时每一步的增量相等（观感「整段均匀起雾」，不是前两帧糊满）
    let d = |a: f32, b: f32| panel_fog_k(b) - panel_fog_k(a);
    let step = d(0.0, 0.1);
    for i in 0..9 {
        let (a, b) = (i as f32 / 10.0, (i + 1) as f32 / 10.0);
        assert!(
            (d(a, b) - step).abs() < 1e-5,
            "{a}→{b} 的雾量不均匀：{} vs {step}",
            d(a, b)
        );
    }
    // 头 1/4 时间还远没糊满：前 100ms 只走掉三成
    assert!(
        (panel_fog_k(0.25) - 0.4375).abs() < 1e-6,
        "四分之一处的雾量不对：{}",
        panel_fog_k(0.25)
    );
}

/// 探针序列（60fps）与 live 共用同一套数学：首帧已有淡影、440ms 后到 1。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
#[test]
fn 面板探针序列与动画同源() {
    // 首帧不是 (0.80, 0)：live 第一拍也预跑了一帧、且从 PANEL_OPEN_ALPHA0 起
    let (s0, a0) = panel_pop_seq(0);
    assert!(
        s0 >= PANEL_POP_FROM - 1e-6 && s0 <= PANEL_POP_FROM + 0.01,
        "首帧缩放应停在 0.80 附近（预跑一帧）: {s0}"
    );
    assert!(a0 > 0.20, "探针首帧也该看得见：{a0}");
    let end = (PANEL_OPEN_S * 60.0).ceil() as u32;
    let (s, a) = panel_pop_seq(end);
    assert!(
        (s - 1.0).abs() < 1e-4 && (a - 1.0).abs() < 1e-4,
        "第 {end} 帧应到终态"
    );
}
/// 弹出动画不许被「遮挡闸门 / 给 Dock 让帧」跳过（2026-11-27 回归：点铃铛时指针
/// 正压在 Dock 上，`dock_busy` 恒真，这两条闸门会把整段弹出动画让掉）。
#[test]
fn 面板动效不被遮挡闸门与让帧跳过() {
    assert!(panel_pop_bypass(true, true), "面板动效期必须每拍都画");
    assert!(!panel_pop_bypass(true, false), "静止的面板照常走遮挡闸门");
    assert!(!panel_pop_bypass(false, true), "桌面卡没有这层豁免");
    assert!(!panel_pop_bypass(false, false));
}

/// 修订六补丁回归：弹入终态必须精确回到恒等变换，不能被中间帧的 0.002 容差吞掉。
/// 旧实现里最后一帧落在 (0.998, 1.0) 附近时 `sync_panel_pop(1.0, 1.0)` 直接 return，
/// 面板永久停在残余 Scale 下被合成器双线性重采样（1× 黑字发虚）。
#[test]
fn 面板弹入终态精确归一转恒等变换() {
    // 终态：就算上次只差 0.0018（在旧容差内）也必须再写一次，且写成精确 1.0。
    for residual in [0.9975f32, 0.9982, 0.9990, 0.9998, 0.99999] {
        assert!(
            panel_pop_should_apply((residual, 1.0), (1.0, 1.0)),
            "残余 Scale={residual} 时终态被吞"
        );
    }
    // 已精确归一则不再重复打合成器。
    assert!(!panel_pop_should_apply((1.0, 1.0), (1.0, 1.0)));
    assert!(!panel_pop_should_apply((1.0, 1.0), (0.9999995, 1.0)));
    // 贴近 1 的动画帧按终态归一。
    assert_eq!(panel_pop_target(0.9999995, 1.0), (1.0, 1.0));
    assert_eq!(panel_pop_target(1.0, 0.9999995), (1.0, 1.0));
    // 中间帧容差仍生效：小于 0.002 的抖动不写，超过才写。
    assert!(!panel_pop_should_apply((0.900, 1.0), (0.9015, 1.0)));
    assert!(panel_pop_should_apply((0.900, 1.0), (0.9025, 1.0)));
    assert!(!panel_pop_should_apply((0.900, 1.0), (0.900, 0.9985)));
    assert!(panel_pop_should_apply((0.900, 1.0), (0.900, 0.9975)));

    // 200Hz 实测机 + 60/120/144/240：从隐藏起点起逐帧按生产同一套 apply 策略模拟，
    // 到点后帧循环传精确 (1.0, 1.0) 的那一拍必须写入，写入值必须是精确恒等。
    for hz in [60u32, 120, 144, 200, 240] {
        let t0 = Instant::now();
        let anim = PanelAnim {
            t0,
            from: 0.0,
            to: 1.0,
            secs: panel_secs(0.0, 1.0),
            alpha_from: PANEL_OPEN_ALPHA0,
            anchored: true,
        };
        // panel_show 隐藏起点：先锁步到 (0.80, 0.18)。
        let first = panel_pop_target(panel_scale(0.0), PANEL_OPEN_ALPHA0);
        assert!(panel_pop_should_apply((1.0, 1.0), first));
        let mut last = first;
        let dt = Duration::from_secs_f64(1.0 / hz as f64);
        let mut t = t0;
        loop {
            t += dt;
            if t.duration_since(t0) >= Duration::from_secs_f32(PANEL_OPEN_S) {
                break;
            }
            let target = panel_pop_target(panel_pop_at(&anim, t).0, panel_pop_at(&anim, t).1);
            if panel_pop_should_apply(last, target) {
                last = target;
            }
        }
        let done = panel_pop_target(1.0, 1.0);
        assert_eq!(done, (1.0, 1.0));
        assert!(
            panel_pop_should_apply(last, done),
            "{hz}Hz：终态被容差吞掉（残余 Scale={} / alpha={}）",
            last.0,
            last.1
        );
        // 写完终态后下一拍不再重复。
        assert!(!panel_pop_should_apply(done, done));
    }
}

/// 音频面板回归：它与通知面板共用 `PanelAnim` / `panel_pop_*`，但到点只看进度
/// `p≥0.999`，且到点那一拍以后 `anim_step` 不再被调用。200Hz 到点时 p≈0.99925、
/// scale≈0.99985，既不在 `panel_pop_target` 的 1e-6 吸附范围，又可能被 0.002
/// 中间帧容差跳过；所以到点**必须**像生产代码那样无条件再写一次精确 (1,1)，
/// 否则合成器永久停在残余缩放下对文字做双线性重采样（实报「有些字体像被加了模糊」）。
#[test]
fn 音频面板到点必须无条件精确复位变换() {
    for hz in [60u32, 120, 144, 180, 200, 240] {
        let t0 = Instant::now();
        let anim = PanelAnim {
            t0,
            from: 0.0,
            to: 1.0,
            secs: panel_secs(0.0, 1.0),
            alpha_from: PANEL_OPEN_ALPHA0,
            anchored: true,
        };
        // panel_show 新建后先落到起点。
        let mut last = panel_pop_target(panel_scale(0.0), PANEL_OPEN_ALPHA0);
        let dt = Duration::from_secs_f64(1.0 / hz as f64);
        let mut t = t0;
        let done_frame;
        loop {
            t += dt;
            let p = panel_anim_progress(&anim, t);
            let (s, a) = panel_pop_at(&anim, t);
            let target = panel_pop_target(s, a);
            if panel_pop_should_apply(last, target) {
                last = target;
            }
            if p >= 0.999 {
                done_frame = (p, s, a);
                break;
            }
        }
        let (p, s, a) = done_frame;
        assert!(
            p >= 0.999 && p <= 1.0 && s <= 1.0,
            "{hz}Hz 到点帧异常：p={p} s={s}"
        );
        if p < 1.0 {
            // 提前到点（200Hz 实测机正是这一档）：scale 还差 1.5e-4，吸附接不住。
            assert_ne!(
                panel_pop_target(s, a),
                (1.0, 1.0),
                "{hz}Hz 提前到点的 scale 不该被误当成精确恒等"
            );
            if hz == 200 {
                // 实测机：上一拍写入的是 0.4s 的 0.998487，到点这一拍被容差跳过。
                assert!(
                    (last.0 - 0.998487).abs() < 5e-6,
                    "200Hz 残余 Scale={}",
                    last.0
                );
            }
            assert_ne!(last, (1.0, 1.0), "{hz}Hz 不显式复位就会留下残余缩放");
        } else {
            // 帧边界正好跨过 440ms 的刷新率：到点前最后一拍已经写入精确恒等。
            assert_eq!(last, (1.0, 1.0), "{hz}Hz p=1 时不该还有残余");
        }
        // 修复后的到点动作：无条件写精确 (1,1)。
        let done = panel_pop_target(1.0, 1.0);
        assert_eq!(done, (1.0, 1.0));
        if last != done {
            assert!(
                panel_pop_should_apply(last, done),
                "{hz}Hz 到点复位被容差吞掉（残余 Scale={}）",
                last.0
            );
        }
        last = done;
        assert_eq!(last, (1.0, 1.0), "{hz}Hz 到点后必须是精确恒等");
        // 已恒等时再调一次复位是空操作，不重复打合成器。
        assert!(!panel_pop_should_apply(last, done));
    }
}

/// 修订八：背板只按玻璃深浅选，文字深浅不再参与（否则切文字颜色时浅色底整块换色）。
#[test]
fn 背板模式只按玻璃深浅选择() {
    use minicard_core::config::Theme;
    assert_eq!(glass_backdrop_mode(Theme::Light), BackdropMode::Lift);
    for theme in [Theme::Dark, Theme::System] {
        assert_eq!(glass_backdrop_mode(theme), BackdropMode::Darken);
    }
}

/// 铃铛弹簧：临界阻尼 → 收敛到目标、不过冲（hover 1.07 / 按下 0.90 都适用）。
#[test]
fn 铃铛弹簧收敛且不过冲() {
    let dt = 1.0 / 60.0;
    let x0 = 1.0f32;
    for target in [0.90f32, 1.07, 1.0] {
        let (mut k, mut v) = (x0, 0.0f32);
        // 越过目标的幅度（起点不算）：target 在起点下方就看「往下冲过头多少」，反之亦然
        let mut overshoot = 0.0f32;
        for _ in 0..60 {
            let (nk, nv) = spring_step(k, v, target, dt, 0.045);
            k = nk;
            v = nv;
            if target < x0 {
                overshoot = overshoot.max(target - k);
            } else {
                overshoot = overshoot.max(k - target);
            }
        }
        assert!(
            (k - target).abs() < 1e-3,
            "1s 内应收敛到 {target}，实测 {k}"
        );
        assert!(
            overshoot < 0.02,
            "过冲应很小：{overshoot:.4}（target {target}）"
        );
    }
}

/// Dock 进场起播那一拍不许吃「静置空转」的间隔（2026-11-27 回归：
/// 用户报「鼠标一移上去，图标一帧变大」——实测起播帧 gap=50.3ms 被当成 dt，
/// 显式欧拉一步 0→1.0，图标根本看不见「长上去」的过程）。
#[test]
fn dock进场起播不吃空闲间隔() {
    let step = 1.0 / 200.0; // 200Hz 显示帧
                            // 起播帧：静置 50ms 的间隔只按一个显示帧推进
    let dt = dock_anim_dt(0.05, step, true);
    assert!((dt - step).abs() < 1e-9, "起播步长应是 {step}，实测 {dt}");
    let (e, _) = minicard_cards::dock::step_ease(0.0, 0.0, 1.0, dt, 0.05);
    assert!(e < 0.01, "起播一帧就长到 {e}（应 ≈0.005）");
    // 60Hz：起播一帧 ≈4.5%，同样不是「一帧到位」
    let dt60 = dock_anim_dt(0.05, 1.0 / 60.0, true);
    let (e60, _) = minicard_cards::dock::step_ease(0.0, 0.0, 1.0, dt60, 0.05);
    assert!(e60 < 0.05, "60Hz 起播一帧长到 {e60}");
    // 收场同理：从 1.0 起播一帧只掉到 0.95 以上
    let (back, _) = minicard_cards::dock::step_ease(1.0, 0.0, 0.0, dt60, 0.05);
    assert!(back > 0.95, "收起起播一帧就掉到 {back}");
    // 平时照吃真实帧间隔（不被钳成固定步长，掉帧时动画不变慢）
    assert!((dock_anim_dt(0.006, step, false) - 0.006).abs() < 1e-9);
    // 极端卡顿仍夹到 50ms 上界（守恒，别让 dt 无限大）
    assert!((dock_anim_dt(2.0, step, false) - 0.05).abs() < 1e-9);
    assert!((dock_anim_dt(0.0001, step, false) - 1.0 / 240.0).abs() < 1e-9);
}

/// 点击反馈气泡必须**每帧**跟着被点的那条图标走：指针离开后整条从放大布局收回，
/// 图标视觉中心/顶边都会动，锚点写死一次就是用户报的「启动中定在原地不动」。
#[test]
fn 启动气泡跟着被点图标中心走() {
    use minicard_cards::dock::{Geo, Tokens};
    use minicard_core::config::{Dock, DockItem};
    let mut d = Dock::default();
    d.items = (0..3)
        .map(|i| DockItem {
            name: format!("app{i}"),
            ..Default::default()
        })
        .collect();
    d.size = 48;
    let tk = Tokens::dock(&d);
    let rect = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: 10.0,
        bottom: 10.0,
    };
    let geo = Geo {
        ks: vec![1.0, 1.5, 1.0],
        cx: vec![100.0, 300.0, 500.0],
        bar: rect,
        bell_cx: 0.0,
        bell_rect: rect,
        audio_rect: None,
        net_rect: None,
        bat_rect: None,
        audio_cx: 0.0,
        net_cx: 0.0,
        bat_cx: 0.0,
    };
    // 点击反馈：指针已经离开（hover=None）、最后位置 520 —— 仍然钉在被点的 [1] 上
    let (cx, top) = bubble_geom(&geo, &tk, Some(1), None, 520.0);
    assert_eq!(cx, 300.0);
    assert_eq!(top, Some(tk.icon_bottom() - tk.size * 1.5));
    // 同一图标收缩到 1×（中心 280、顶边下移）：气泡 x/顶边都跟着变（每帧重算，不是缓存值）
    let shrunk = Geo {
        ks: vec![1.0, 1.0, 1.0],
        cx: vec![90.0, 280.0, 470.0],
        ..geo.clone()
    };
    let (cx2, top2) = bubble_geom(&shrunk, &tk, Some(1), None, 520.0);
    assert_eq!(cx2, 280.0);
    assert_eq!(top2, Some(tk.icon_bottom() - tk.size));
    assert!(
        top2.unwrap() > top.unwrap(),
        "图标缩小时气泡顶边必须下移（{top:?} → {top2:?}）"
    );
    // 没有点击反馈时退回悬停图标；都没有才用指针位置（顶边 None = 设计高度）
    let (cx3, top3) = bubble_geom(&shrunk, &tk, None, Some(2), 520.0);
    assert_eq!(cx3, 470.0);
    assert!(top3.is_some());
    assert_eq!(bubble_geom(&shrunk, &tk, None, None, 520.0), (520.0, None));
    // 重建后条目变少（锚点越界）→ 逐级退回，不 panic
    let (cx4, _) = bubble_geom(&shrunk, &tk, Some(9), Some(0), 520.0);
    assert_eq!(cx4, 90.0);
    assert_eq!(
        bubble_geom(&shrunk, &tk, Some(9), None, 520.0),
        (520.0, None)
    );
}

/// 重建路径必须使用**当前**材质：旧 Gfx 是默认 Darken，换高度时按当前浅玻璃主题传入
/// Light 材质，重建后应为 Lift 且采用传入的 σ（不能沿用旧 Gfx 或退回默认 σ=7）。
#[test]
fn 换高度重建沿用传入的当前背板材质() {
    use minicard_core::config::Theme;
    let Some(hwnd) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let Some(mut win) = test_win(hwnd, CardKind::Disks, 240.0, 180.0) else {
        eprintln!("跳过：D3D/WUC 不可用");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    assert_eq!(
        win.gfx.as_ref().unwrap().backdrop_mode(),
        BackdropMode::Darken,
        "test_win 初值应为默认 Darken"
    );
    let frost = minicard_core::glass::frost_strength(30.0);
    let material = BackdropMaterial::from_theme(Theme::Light, 3.5, frost);
    assert_eq!(
        (material.mode, material.sigma_dip, material.frost),
        (BackdropMode::Lift, 3.5, frost)
    );
    set_card_height(&mut win, 120.0, material).expect("换高度");
    assert_eq!(
        win.gfx.as_ref().unwrap().backdrop_mode(),
        BackdropMode::Lift,
        "重建应使用当前 Light 材质，不能沿用旧 Gfx 的 Darken 或退回默认值"
    );
    let light_sigma = win.gfx.as_ref().unwrap().backdrop_sigma();
    assert!(
        (light_sigma - 3.5).abs() < 0.01,
        "Light 重建应带上传入 σ=3.5，实得 {light_sigma}"
    );
    let light_frost = win.gfx.as_ref().unwrap().backdrop_frost();
    assert!(
        (light_frost - frost).abs() < 1e-4,
        "Light 重建应带上传入 m={frost:.3}，实得 {light_frost}"
    );

    // 再切回深玻璃且用非默认 σ：新 Gfx 必须是 Darken + 9.0，不能退回初始 σ=7。
    let dark_frost = minicard_core::glass::frost_strength(75.0);
    let dark = BackdropMaterial::from_theme(Theme::Dark, 9.0, dark_frost);
    set_card_height(&mut win, 180.0, dark).expect("再次换高度");
    let g = win.gfx.as_ref().unwrap();
    assert_eq!(g.backdrop_mode(), BackdropMode::Darken);
    let dark_sigma = g.backdrop_sigma();
    assert!(
        (dark_sigma - 9.0).abs() < 0.01,
        "Dark 重建应带上传入 σ=9.0，实得 {dark_sigma}"
    );
    assert!(
        (g.backdrop_frost() - dark_frost).abs() < 1e-4,
        "非 Lift 模式也要记录最后霜白强度，切回 Lift 不能退回 1.0"
    );
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// overlay host 的真实窗口路径：统一建窗应用材质 → 原地改尺寸（Gfx::resize）→ 退役 detach+销毁。
/// 无桌面/WUC 能力的机器沿用本套件的跳过约定；能用时必须真实走通三条路径。
#[test]
fn 弹层宿主建窗应用材质原地调整并退役() {
    use minicard_core::config::Theme;
    let Some(warm) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    unsafe {
        let _ = DestroyWindow(warm);
    }
    let Some(hinst) = (unsafe { GetModuleHandleW(None).ok() }) else {
        eprintln!("跳过：拿不到模块实例");
        return;
    };
    let spec = OverlayWindowSpec {
        cls: w!("MiniCardLiveTest"),
        hinst,
        title: "mc-overlay-host-test",
        ex_style: WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        x: -4000,
        y: -4000,
        w: 240,
        h: 120,
        dpi_sys: 96.0,
        radius_dip: 16.0,
        material: BackdropMaterial::from_theme(Theme::Dark, 9.0, 0.7),
    };
    let Ok((hwnd, gfx, dpi)) = create_overlay_window(&spec) else {
        eprintln!("跳过：D3D/WUC 不可用");
        return;
    };
    assert_eq!(gfx.backdrop_mode(), BackdropMode::Darken);
    assert!(
        (gfx.backdrop_sigma() - 9.0).abs() < 0.01,
        "overlay 建窗应带传入 σ=9.0，实得 {}",
        gfx.backdrop_sigma()
    );
    assert!(
        (gfx.backdrop_frost() - 0.7).abs() < 1e-4,
        "overlay 建窗应带传入 m=0.7，实得 {}",
        gfx.backdrop_frost()
    );
    assert!(
        unsafe { IsWindow(Some(hwnd)).as_bool() },
        "建窗后 HWND 应有效"
    );
    let mut gfx = Some(gfx);
    let next = OverlayRect {
        x: -3980,
        y: -3990,
        w: 260,
        h: 130,
        anchor: (130.0, 130.0),
    };
    let upd = apply_overlay_geometry(hwnd, &mut gfx, dpi, next, -4000, -4000, 240, 120, "test");
    assert!(upd.moved && upd.size_changed);
    assert!(
        unsafe { IsWindow(Some(hwnd)).as_bool() },
        "原地 resize 不应销毁 HWND"
    );
    let mut rc = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rc);
    }
    assert_eq!(
        (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top),
        (-3980, -3990, 260, 130)
    );
    assert!(
        !move_overlay_nosize(hwnd, next, next.x, next.y),
        "相同位置不重复搬窗"
    );
    let moved = OverlayRect {
        x: next.x + 10,
        ..next
    };
    assert!(move_overlay_nosize(hwnd, moved, next.x, next.y));

    retire_overlay_surface(&mut gfx, hwnd);
    assert!(gfx.is_none(), "退役必须释放 Gfx");
    assert!(
        !unsafe { IsWindow(Some(hwnd)).as_bool() },
        "退役必须销毁 HWND"
    );
}

/// 真实 WUC effect brush 更新：只改 m、只改 σ、σ+m 合并更新、切换深浅模式都保持状态自洽；
/// 非 Lift 模式也记录最新 m，切回 Lift 时不退回 1.0。
#[test]
fn 霜白与sigma更新可往返且切模式保留最后记录() {
    use minicard_core::config::Theme;
    let Some(hwnd) = hidden_window() else {
        eprintln!("跳过：建不了窗口");
        return;
    };
    let sigma = minicard_core::glass::blur_sigma_dip(30.0);
    let frost30 = minicard_core::glass::frost_strength(30.0);
    let material = BackdropMaterial::from_theme(Theme::Light, sigma, frost30);
    let Ok(g) = new_full_gfx(hwnd, 240, 180, 96.0, 16.0, material) else {
        eprintln!("跳过：D3D/WUC 不可用");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    assert_eq!(g.backdrop_mode(), BackdropMode::Lift);
    assert!((g.backdrop_sigma() - sigma).abs() < 0.01);
    assert!((g.backdrop_frost() - frost30).abs() < 1e-4);

    // 只改白度：σ 不变、m 生效；再用同一个值调用应被容差视为静止。
    g.set_backdrop_frost(1.0);
    assert_eq!(g.backdrop_mode(), BackdropMode::Lift);
    assert!((g.backdrop_sigma() - sigma).abs() < 0.01);
    assert!((g.backdrop_frost() - 1.0).abs() < 1e-6);
    g.set_backdrop_frost(1.000_05);
    assert!((g.backdrop_frost() - 1.0).abs() < 1e-6, "静止后的容差内微抖动不重置参数");

    // 只改 σ：模式与 m 保留。
    g.set_backdrop_sigma(8.0);
    assert!((g.backdrop_sigma() - 8.0).abs() < 0.01);
    assert!((g.backdrop_frost() - 1.0).abs() < 1e-6);

    // 切到深色：σ / m 记录不丢；深色里只改 m 不报错也不改 σ。
    g.set_backdrop_mode(BackdropMode::Darken);
    assert_eq!(g.backdrop_mode(), BackdropMode::Darken);
    assert!((g.backdrop_frost() - 1.0).abs() < 1e-6);
    g.set_backdrop_frost(0.25);
    assert!((g.backdrop_frost() - 0.25).abs() < 1e-4);
    assert!((g.backdrop_sigma() - 8.0).abs() < 0.01);

    // 切回浅色：沿用最后记录的 m=0.25，不能退回全亮 1.0。
    g.set_backdrop_mode(BackdropMode::Lift);
    assert_eq!(g.backdrop_mode(), BackdropMode::Lift);
    assert!((g.backdrop_frost() - 0.25).abs() < 1e-4);
    assert!((g.backdrop_sigma() - 8.0).abs() < 0.01);

    // 同一次同时改 σ 与 m：一个调用落定两项。
    let sigma50 = minicard_core::glass::blur_sigma_dip(50.0);
    let frost50 = minicard_core::glass::frost_strength(50.0);
    g.set_backdrop_sigma_and_frost(sigma50, frost50);
    assert!((g.backdrop_sigma() - sigma50).abs() < 0.01);
    assert!((g.backdrop_frost() - frost50).abs() < 1e-4);
    // 更新后仍能正常画一帧，证明新 brush 可用。
    g.begin().expect("新 m 的 Lift brush 应可绘制");
    g.end().expect("EndDraw 应成功");
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
