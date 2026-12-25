use super::*;

/// 一张卡窗口 + 它自己的绘制状态
pub(super) struct CardWin {
    pub(super) hwnd: HWND,
    /// `Option`：磁盘卡按盘数改窗口高度时要「先丢旧 Gfx 再建新的」
    /// （`CreateTargetForHwnd` 在旧合成目标还在时会报 WINDOW_ALREADY_COMPOSED），
    /// 中间那一瞬没有 Gfx —— 见 `set_card_height`。
    pub(super) gfx: Option<Gfx>,
    pub(super) kind: CardKind,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) state: State,
    /// 本卡是否是「Dock 通知面板」（不是 config 里的桌面卡）：不参与拖拽/磁吸/落盘
    pub(super) panel: bool,
    /// Dock 面板的开合动画（`None` = 没有在跑；不是面板的卡恒为 `None`）
    pub(super) panel_anim: Option<PanelAnim>,
    /// 面板玻璃当前的「起雾系数」（0..1，1 = 目标 σ）：和 `panel_fog_k` 比，变了才改合成器
    pub(super) panel_sigma: f32,
    /// 面板两层 sprite 已同步到的弹入 (缩放, 透明度)：动画期每帧和
    /// `panel_pop_at` 比对，没变就不重复打合成器（见 `sync_panel_pop`）。
    /// 建窗即整窗全透明度 1.0，占位 (1, 1) 与建窗的恒等变换一致。
    pub(super) panel_bd_last: (f32, f32),
    /// 面板弹入锚点（窗内 DIP）：铃铛中线在面板内的投影（x）+ 底边（y），
    /// `panel_show` 每次打开时按夹位结果重算——面板居中于铃铛、从铃铛中线长出
    /// （用户 2026-12-16：页面的出现以按钮中线为主），被工作区夹偏时锚自动跟着偏。
    /// 非面板卡恒为 (0, 0) 不用。
    pub(super) panel_anchor: (f32, f32),
    /// 上一次实际写给合成器的锚点：动画中途 Dock 伸缩导致投影变化时要补写，
    /// 不能因为 scale/alpha 没变就被 `sync_panel_pop` 的容差跳过。
    pub(super) panel_bd_anchor: (f32, f32),
    /// 下次重绘时刻（绝对 deadline：动画期按显示帧整步推进，静置按 refresh_ms）
    pub(super) next_draw: Instant,
    /// 静置节拍（config 的 refresh_ms，钳到 200ms..60s）
    pub(super) refresh: Duration,
    /// 这张卡所在显示器的刷新率与动画节拍（建窗 / 跨屏 / 显示器变化时重新探测）
    pub(super) timing: DisplayTiming,
    /// `MC_FPS_LOG=1` 时的动画帧间隔采样（默认 None：不分配、不动）
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub(super) fps: Option<FpsProbe>,
    /// 对应的 `config.cards[i].id`。config 热载时按 id 对齐窗口（增/删/换序都不错卡）；
    /// 面板窗为空串。
    pub(super) id: String,
    /// 在 config.cards 里的下标（拖动/勾选要回写）；热载时按 id 重排。
    pub(super) cfg_idx: usize,
    /// 该窗口的 DPI（客户区像素 → 逻辑点）
    pub(super) dpi: f32,
    /// 遮挡闸门：下次复查时刻 + 上次判定。整块被普通窗口盖住时画了也看不见，
    /// 直接跳过重绘（露出来立刻补一帧）。
    pub(super) cover_at: Instant,
    pub(super) covered: bool,
    /// 上一次绘制失败的 `(错误码, 上次打日志时刻, 连续失败次数)`：同一张卡连续失败
    /// 不每帧刷日志（同码 1 次/秒），错误码变了或恢复后再失败就立刻打。`None` = 没失败过。
    pub(super) draw_err: Option<(i32, Instant, u32)>,
}

/// (hwnd, pinned)：原生卡的「固定位置」只在主界面写 config，wndproc 得有个
/// 不读盘的查询表；建窗/热载时同步。
pub(super) static PINNED: Mutex<Vec<(isize, bool)>> = Mutex::new(Vec::new());

pub(super) fn is_pinned(hwnd: HWND) -> bool {
    PINNED
        .lock()
        .unwrap()
        .iter()
        .any(|(h, p)| *h == hwnd.0 as isize && *p)
}
pub(super) enum State {
    Perf {
        show_gpu: bool,
        /// 三行条的补间（时长 ≈ 采样间隔，否则一秒一格地跳）
        tweens: [net::Tween; 3],
    },
    Disks {
        warn90: bool,
    },
    Clock(clock::Clock),
    Net(net::NetState),
    Pomo(pomo::Pomo),
    Todo(Vec<todo::Item>),
    /// 通知卡（0.1.3）：数据在 `NotifyService` 全局服务里，绘制时读快照。
    Notify {
        /// 连续滚动 / 到达 / 删除 / hover / 清除确认 / 状态淡入的时间基（B 案 Motion）
        motion: notify_card::Motion,
        show_body: bool,
        per_app: usize,
        /// 抬头「清除」第一次点击后的确认截止时刻（3 秒内再点才真清）
        clear_armed: Option<Instant>,
    },
    /// `seen_at` = 上一帧画上去的 `WeatherSnap.at`。快照换了一版就立刻重绘：
    /// 天气卡的 refresh_ms 被钳到 60s，光等节拍最多要 60s 才看到新天气。
    Weather {
        seen_at: i64,
    },
    Music {
        /// (封面 dataURL, 位图)：**屏上正在显示的那张**；换图才重解码
        cover: Option<(String, ID2D1Bitmap1)>,
        /// 翻转中的旧封面（屏上换下来那张）+ 起始时刻（0.22s 转出 + 0.26s 转回）
        prev: Option<ID2D1Bitmap1>,
        flip_t0: Option<Instant>,
        /// 下一次翻转要用的方向：+1 = 下一首（向左翻），−1 = 上一首。
        /// 由卡上 ⏮/⏭ 点击写入，**起翻那一刻**才用掉并复位 —— 不能每帧复位：
        /// 新封面可能晚到 1~2s，复位早了方向就丢了（0.1.3 前的老问题）。
        flip_dir: f32,
        /// 正在跑的那次翻转的方向（起翻时从 `flip_dir` 拷贝，动画期间不再变）
        flip_dir_run: f32,
        /// 仅 `MC_FLIP_DEMO=1` 用：下一次自动翻转的时刻（没有真换曲时也能看动画）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        demo_t0: Option<Instant>,
        /// 换曲 → 换图判定：缩略图常比歌名晚到，晚到时要补翻（2026-11-15 用户报）
        plan: music::FlipPlan,
        /// 解码/上传失败过的封面 URL：同一张别每帧重试（下一首/换图自然会清）
        bad_cover: Option<String>,
    },
    Calendar(calendar::Calendar, i32, u32),
}

/// 本地时间的一小块：年/月/日/时/分/秒/星期（0=周日）
pub(super) fn now_parts() -> (i32, u32, u32, u8, u8, u32) {
    let st = unsafe { GetLocalTime() };
    (
        st.wYear as i32,
        st.wMonth as u32,
        st.wDay as u32,
        st.wHour as u8,
        st.wMinute as u8,
        st.wDayOfWeek as u32,
    )
}

pub(super) const WEEK_CN: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];

pub(super) fn wmo_u8(code: i32) -> u8 {
    // -1 / 缺字段在 core 里用 unwrap_or(-1) 兜底；直接 as u8 会变 255 → 雷暴
    if (0..=99).contains(&code) {
        code as u8
    } else {
        3
    }
}

pub(super) fn date_text(y: i32, m: u32, d: u32, wd: u32) -> String {
    format!("{}年{}月{}日 周{}", y, m, d, WEEK_CN[(wd as usize) % 7])
}

pub(super) fn mem_ratio(snap: &data::DataSnapshot) -> f32 {
    if snap.mem_total == 0 {
        0.0
    } else {
        (snap.mem_used as f64 / snap.mem_total as f64 * 100.0) as f32
    }
}

/// 性能卡的行（CPU / RAM / GPU），关掉 GPU 选项时只留两行
pub(super) fn perf_rows(snap: &data::DataSnapshot, show_gpu: bool) -> Vec<perf::Row> {
    // 口径同已删除的旧 WebView 版 `card.html` 的 `perfRows()`：三行都是**百分比**，GPU 缺数据时写「未检测到」（不带 .num）
    let cpu = snap.cpu.round();
    let ram = mem_ratio(snap).round();
    let mut rows = vec![
        perf::Row {
            label: "CPU".into(),
            text: format!("{cpu:.0}%"),
            pct: Some(snap.cpu),
        },
        perf::Row {
            label: "RAM".into(),
            text: format!("{ram:.0}%"),
            pct: Some(mem_ratio(snap)),
        },
    ];
    if show_gpu {
        match snap.gpus.first() {
            Some(g) => {
                let usage = g.usage;
                rows.push(perf::Row {
                    label: "GPU".into(),
                    text: format!("{:.0}%", usage.round()),
                    pct: Some(usage),
                })
            }
            None => rows.push(perf::Row {
                label: "GPU".into(),
                text: "未检测到".into(),
                pct: None,
            }),
        }
    }
    rows
}

pub(super) fn todo_items(items: &[TodoItem]) -> Vec<todo::Item> {
    items
        .iter()
        .map(|t| todo::Item::new(t.text.clone(), t.done))
        .collect()
}

/// 当月日历（本月 1 号是周几 + 天数 + 今天）
pub(super) fn calendar_of(y: i32, m: u32, today: u32) -> calendar::Calendar {
    let days = calendar::days_in_month_of(y, m);
    // 1 号的星期：用 Sakamoto 公式（0=周日），再转成「周一起始」
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let wd0 = (yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + 1) % 7; // 0=周日
    let mut c = calendar::Calendar::build(y, m, wd0 as u32, days, today);
    c.holiday = calendar::holiday(y, m, today);
    c
}

/// 卡片自己的圆角半径 —— **必须**从对应卡的 `Tokens` 取。
/// 曾经统一按性能卡的公式算（`min(w/240, h/120)`），而网络/番茄钟的基准是 120×120
/// （k=1 → 半径 16），于是窗口裁剪半径只有 8，比卡片本身还紧，圆角里多出一块硬边。
pub fn radius_of(kind: CardKind, w: f32, h: f32) -> f32 {
    match kind {
        CardKind::Performance => perf::Tokens::perf(w, h).radius,
        CardKind::Disks => disks::Tokens::disks(w, h, 1).radius,
        CardKind::Clock => clock::Tokens::clock(w, h).radius,
        CardKind::NetRate => net::Tokens::net(w, h, 1.044, 0.282).radius,
        CardKind::Pomodoro => pomo::Tokens::pomo(w, h).radius,
        CardKind::Todo => todo::Tokens::todo(w, h).radius,
        CardKind::Weather => weather::Tokens::weather(w, h).radius,
        CardKind::Music => music::Tokens::music(w, h).radius,
        CardKind::Calendar => calendar::Tokens::cal(w, h).radius,
        CardKind::Notify => notify_card::Tokens::notify(w, h).radius,
    }
}

/// 采样多久没有新值算「数据异常」。
/// 与已删除的旧 WebView 版浏览器 `card.html::computeState` 的 `Date.now() - lastAt > 3500` 同一个口径。
pub(super) const DATA_STALE_MS: u64 = 3500;

/// 采样健康度：性能 / 磁盘 / 网络三张卡的空态、异常态都由它决定。
///
/// 旧 WebView 版（已删除）的浏览器是「没收到过快照 → `empty`」「3.5s 没新值 → `error`」两档；原生这边
/// 快照自带 `at`（采样线程每拍打的 unix 毫秒，见 `data::DataSnapshot::at`），
/// `at == 0` 就是还没采到。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DataHealth {
    Empty,
    Fresh,
    Stale,
}

impl DataHealth {
    pub(super) fn of(at: u64, now_ms: u64) -> Self {
        if at == 0 {
            Self::Empty
        } else if now_ms.saturating_sub(at) > DATA_STALE_MS {
            Self::Stale
        } else {
            Self::Fresh
        }
    }

    /// 整卡文案（`None` = 正常态，画各自的内容）
    pub(super) fn text(self) -> Option<&'static str> {
        match self {
            Self::Empty => Some("等待数据…"),
            Self::Stale => Some("数据异常"),
            Self::Fresh => None,
        }
    }
}

/// 磁盘卡此刻该不该换高度、换成多少（`None` = 不动）。
///
/// 三个「不动」的条件都很重要：
/// - 不是磁盘卡（其它卡尺寸由 config 定死）；
/// - 拖动中（改窗口尺寸会跟 guide.rs 的磁吸 / 落点吸附打架，外壳同一条规则）；
/// - 采样不是新鲜态（没到 / 断了都保持当前高度，别先缩成 180 的空档再弹回来）。
///
/// 高度是**派生值**，只用于建窗 / SetWindowPos，**绝不写回 config**：
/// 写回去的话，3 盘机器上跑一次就把 180 存成 120，换到 5 盘机器就是 5 行塞进 120 高。
pub(super) fn disk_height_for(
    kind: CardKind,
    cur_h: f32,
    disk_n: usize,
    health: DataHealth,
    dragging: bool,
) -> Option<f32> {
    if !matches!(kind, CardKind::Disks) || dragging || health != DataHealth::Fresh {
        return None;
    }
    let want = config::disk_height_px(disk_n);
    // 幂等：已经是目标高度就别每秒 SetWindowPos（会抖）
    if (cur_h - want).abs() < 0.5 {
        None
    } else {
        Some(want)
    }
}

/// 磁盘卡的窗口高度 = **派生值**：1 盘 60 / 2–3 盘 120 / 4–5 盘 180（`config::disk_height_px`）。
///
/// 只改窗口和 Gfx，**不写回 config**（写回去就成了「3 盘机器上跑一次 → 5 盘机器按 3 盘高显示」）。
/// 换尺寸必须重造 Gfx：swapchain / D2D 目标位图都是按窗口像素建的，
/// 旧的得先 `detach` 再丢掉，否则同一 HWND 上再建 `DesktopWindowTarget` 会撞车
/// （`dock_rebuild` 同一条路）。
pub(super) fn set_card_height(
    win: &mut CardWin,
    new_h: f32,
    material: BackdropMaterial,
) -> Result<()> {
    let old_h = win.h;
    let w_px = (win.w * win.dpi / 96.0).round().max(1.0) as i32;
    let old_h_px = (old_h * win.dpi / 96.0).round().max(1.0) as i32;
    let h_px = (new_h * win.dpi / 96.0).round().max(1.0) as i32;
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
    if let Some(old) = win.gfx.take() {
        old.detach();
    }
    match new_card_gfx(win.hwnd, win.w, new_h, win.dpi, win.kind, material) {
        Ok(g) => {
            win.gfx = Some(g);
            win.h = new_h;
        }
        Err(e) => {
            // 回滚：窗口退回旧高度，尽量重造一份能画的 Gfx（至少别留一块空白卡）
            unsafe {
                let _ = SetWindowPos(
                    win.hwnd,
                    None,
                    0,
                    0,
                    w_px,
                    old_h_px,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            win.gfx = new_card_gfx(win.hwnd, win.w, old_h, win.dpi, win.kind, material).ok();
            return Err(e);
        }
    }
    // 背板由合成器按窗口实际位置采样：高度变了不用重切任何东西
    win.next_draw = Instant::now();
    Ok(())
}
/// 建一张桌面卡窗口。
///
/// 启动建窗与 config 热载「新启用一张卡」共用这一份，避免两套初始化漂移。
/// 返回的 `CardWin` 已经显示、已经写进 `PINNED`；失败时已销毁半成品窗口。
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn create_card_window(
    cfg: &Config,
    cfg_idx: usize,
    card: &config::CardInstance,
    blur: f32,
    frost: f32,
    topmost: bool,
    cls: PCWSTR,
    hinst: HINSTANCE,
    dpi_sys: f32,
    wshared: &wx::SharedWeather,
    timing_seen: &mut Vec<(u32, &'static str)>,
) -> Result<CardWin> {
    let (win_w, win_h) = (card.size[0], card.size[1]);
    let w_px = (win_w * dpi_sys / 96.0).round() as i32;
    let h_px = (win_h * dpi_sys / 96.0).round() as i32;
    let z = if topmost {
        minicard_core::config::ZOrder::Top
    } else {
        cfg.settings.z_order
    };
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
        PCWSTR(title.as_ptr()),
        WS_POPUP,
        card.pos[0].round() as i32,
        card.pos[1].round() as i32,
        w_px,
        h_px,
        None,
        None,
        Some(hinst),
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
    let gfx = match new_card_gfx(
        hwnd,
        win_w,
        win_h,
        dpi,
        card.kind,
        BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
    ) {
        Ok(g) => g,
        Err(e) => {
            let _ = DestroyWindow(hwnd);
            return Err(e);
        }
    };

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
    Ok(CardWin {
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
    })
}

/// 把每个卡窗的 `cfg_idx` 按 `id` 对到当前 config。
///
/// config 增删卡会移动后续下标；窗口必须按 id 认卡，否则「写回 pinned/pos/refresh」
/// 会落到别的卡上（2026-12-10 起卡窗可以热增删）。
pub(super) fn remap_cfg_idx(wins: &mut [CardWin], cfg: &Config) {
    for w in wins.iter_mut().filter(|w| !w.panel) {
        if let Some((idx, _)) = cfg.cards.iter().enumerate().find(|(_, c)| c.id == w.id) {
            w.cfg_idx = idx;
        }
    }
}

/// config 热载：让卡窗集合与 `cfg.cards` 里「启用且需要独立窗」的卡对齐。
///
/// 只增删差集、按 `id` 对齐：桌面卡片页「显示在桌面」的显隐意图
/// 改的是同一条 config，绘制进程下一拍就补/撤对应窗口。
///
/// **不能退化成重启进程**：2026-12-10 用户反馈点一下开关「所有卡消失一下」——旧实现
/// 在 `sync_cards` 里 stop+spawn，全部窗口重建期间桌面是空的。这里只动变化的那几张。
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn reconcile_card_windows(
    wins: &mut Vec<CardWin>,
    cfg: &Config,
    blur: f32,
    frost: f32,
    topmost: bool,
    cls: PCWSTR,
    hinst: HINSTANCE,
    dpi_sys: f32,
    wshared: &wx::SharedWeather,
    timing_seen: &mut Vec<(u32, &'static str)>,
) {
    let dock_notify = dock_notify_integrated(cfg);
    let desired: Vec<(usize, &config::CardInstance)> = cfg
        .cards
        .iter()
        .enumerate()
        .filter(|(_, c)| c.enabled && !(dock_notify && c.kind == CardKind::Notify))
        .collect();

    let unchanged = desired.len() == wins.iter().filter(|w| !w.panel).count()
        && desired
            .iter()
            .all(|(_, c)| wins.iter().any(|w| !w.panel && w.id == c.id));
    if unchanged {
        // 只重排下标（config 里卡片的顺序可能变了：删中间一张、再加一张）。
        remap_cfg_idx(wins, cfg);
        return;
    }

    // 先撤掉不再需要显示的卡（按 id 判断，不按 index）。
    let mut i = 0;
    while i < wins.len() {
        if wins[i].panel || desired.iter().any(|(_, c)| c.id == wins[i].id) {
            i += 1;
            continue;
        }
        let dead = wins.remove(i);
        PINNED
            .lock()
            .unwrap()
            .retain(|(h, _)| *h != dead.hwnd.0 as isize);
        // 先放掉 Gfx（WUC 合成目标绑在 HWND 上）再销毁窗口，避免对已销毁窗口做合成清理。
        let (dead_hwnd, dead_id, dead_kind) = (dead.hwnd, dead.id.clone(), dead.kind);
        drop(dead);
        let _ = DestroyWindow(dead_hwnd);
        minicard_shell::mlog!("config 热载：撤下卡片窗 {dead_id} ({dead_kind:?})");
    }

    // 再补上新启用的；同时按 id 修正已有窗口的 cfg_idx。
    for (idx, card) in desired {
        if let Some(w) = wins.iter_mut().find(|w| !w.panel && w.id == card.id) {
            w.cfg_idx = idx;
            continue;
        }
        match create_card_window(
            cfg,
            idx,
            card,
            blur,
            frost,
            topmost,
            cls,
            hinst,
            dpi_sys,
            wshared,
            timing_seen,
        ) {
            Ok(w) => {
                minicard_shell::mlog!("config 热载：补上卡片窗 {} ({:?})", w.id, w.kind);
                wins.push(w);
            }
            Err(e) => minicard_shell::mlog!(
                "config 热载：补卡片窗失败 {:?} ({:?}): {e:?}",
                card.id,
                card.kind
            ),
        }
    }

    // 拖拽中的窗口被撤掉：清掉拖拽态，别让 SetCapture 留在一个已销毁的 HWND 上。
    let dragging_gone = DRAG
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|d| !wins.iter().any(|w| w.hwnd.0 as isize == d.hwnd));
    if dragging_gone {
        *DRAG.lock().unwrap() = None;
        let _ = ReleaseCapture();
        crate::guide::hide();
    }
}

/// 目标月份（相对本月偏移）
pub(super) fn month_with_offset(y: i32, m: u32, off: i32) -> (i32, u32) {
    let total = y * 12 + m as i32 - 1 + off;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// 建某个月的日历（off==0 时把今天高亮，其它月不亮）
pub(super) fn calendar_for(y: i32, m: u32, off: i32, today: u32) -> calendar::Calendar {
    let (cy, cm) = month_with_offset(y, m, off);
    let days = calendar::days_in_month_of(cy, cm);
    let wd1 = calendar::weekday(cy, cm, 1);
    let mut c = calendar::Calendar::build(cy, cm, wd1, days, if off == 0 { today } else { 0 });
    // 只在本月视图显示今天的节日；翻到别的月标题行留空（别拿 1 号的节日冒充今天）
    c.holiday = if off == 0 {
        calendar::holiday(cy, cm, today)
    } else {
        String::new()
    };
    c
}
