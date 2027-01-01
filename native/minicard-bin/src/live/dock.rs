use super::*;

pub(super) static DOCK_SNAP: Mutex<
    Option<(minicard_cards::dock::Tokens, minicard_cards::dock::Geo)>,
> = Mutex::new(None);

/// Dock 点击派活 / 运行点扫描的共享状态（原 `dock.rs` 的 9 个模块级 static）。
///
/// 点击动作在**工作线程**跑（`ShellExecuteW` 会阻塞到目标进程真正起来，Steam/WeGame 那种
/// 能卡 1~3 秒），结果回传给主循环改气泡文案；`RUNNING_SET` 由后台线程每 2s 刷新一次
/// （枚举所有顶层窗口 + 逐个取 exe 路径在主线程要 30~150ms，不能占主循环）。
///
/// 由 `run()` 通过 `LiveRuntime` 以 `Arc` 持有，再克隆给两个常驻线程；字段仍是原来的
/// `Mutex`/`Atomic`，线程可见性与之前完全一致。
pub(super) struct DockTasks {
    /// 点击结果 `(图标下标, 结果文案)`：工作线程写，主循环 `take_click_result()` 取走。
    click_result: Mutex<Option<(usize, String)>>,
    /// 已经在启动/切换中：期间不再重复派活，避免连点起多份。
    click_busy: std::sync::atomic::AtomicBool,
    /// 常驻的「点击执行」线程：每次 `thread::spawn` 要 ~80ms（加载器锁 + 栈分配），
    /// 所以线程只起一次、用信道派活。
    click_tx: Mutex<Option<std::sync::mpsc::Sender<(usize, String, String, String)>>>,
    click_worker: std::sync::atomic::AtomicBool,
    /// 主循环上一拍的时刻 + 点击期间的最大停顿（判据：点了之后 UI 不该停）。
    iter_last: Mutex<Option<Instant>>,
    click_maxgap_us: std::sync::atomic::AtomicU64,
    /// 结果回填后置位，下一拍把「停顿」打出来（同一拍里刚点完还没量到）。
    click_report: std::sync::atomic::AtomicBool,
    /// 「哪些应用在跑」的快照。
    running_set: Mutex<Option<std::collections::HashSet<String>>>,
    running_watcher: std::sync::atomic::AtomicBool,
}

impl DockTasks {
    pub(super) fn new() -> Self {
        Self {
            click_result: Mutex::new(None),
            click_busy: std::sync::atomic::AtomicBool::new(false),
            click_tx: Mutex::new(None),
            click_worker: std::sync::atomic::AtomicBool::new(false),
            iter_last: Mutex::new(None),
            click_maxgap_us: std::sync::atomic::AtomicU64::new(0),
            click_report: std::sync::atomic::AtomicBool::new(false),
            running_set: Mutex::new(None),
            running_watcher: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(super) fn spawn_click_worker(self: &Arc<Self>) {
        if self.click_worker.swap(true, Ordering::Relaxed) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<(usize, String, String, String)>();
        *self.click_tx.lock().unwrap() = Some(tx);
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            for (i, name, path, args) in rx {
                let t0 = Instant::now();
                let r = crate::appwin::click(&path, &args);
                let ms = t0.elapsed().as_secs_f32() * 1000.0;
                minicard_shell::mlog!("dock 点击 [{i}] {name} → {r}（{ms:.0} ms）");
                if let Ok(mut g) = this.click_result.lock() {
                    *g = Some((i, r));
                }
            }
        });
    }

    pub(super) fn spawn_running_watcher(self: &Arc<Self>) {
        if self.running_watcher.swap(true, Ordering::Relaxed) {
            return;
        }
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            // 钩子必须装在「有消息循环的线程」上：这里就是
            let hooked = crate::winevent::install();
            let mut last = Instant::now() - Duration::from_secs(10);
            loop {
                // 抽 100ms 消息（钩子回调在这里跑），有事件或者超过 3s 就补扫一次
                let ev = crate::winevent::pump(100);
                let due = last.elapsed() > Duration::from_secs(3);
                if ev || due || !hooked {
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    let t0 = Instant::now();
                    let set = crate::appwin::running_set();
                    if let Ok(mut g) = this.running_set.lock() {
                        *g = Some(set);
                    }
                    last = Instant::now();
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if std::env::var("MC_DOCK_LOG").is_ok() {
                        minicard_shell::mlog!(
                            "运行点扫描：{} → {} ms（{}）",
                            if ev { "事件" } else { "兜底" },
                            t0.elapsed().as_millis(),
                            if hooked { "钩子" } else { "轮询" }
                        );
                    }
                }
            }
        });
    }

    /// 派发一次 Dock 图标点击（异步）：上一次未结束时忽略并记日志；派活失败清回忙标志。
    /// 返回是否成功把任务放进常驻线程的信道。
    pub(super) fn dispatch_click(
        &self,
        i: usize,
        name: String,
        path: String,
        args: String,
    ) -> bool {
        let busy = self.click_busy.swap(true, Ordering::Relaxed);
        if busy {
            minicard_shell::mlog!("dock 点击 [{i}] {name}：上一次还没结束，忽略");
            return false;
        }
        let job = (i, name, path, args);
        let sent = self
            .click_tx
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())
            .map(|tx| tx.send(job).is_ok())
            .unwrap_or(false);
        if !sent {
            self.click_busy.store(false, Ordering::Relaxed);
            minicard_shell::mlog!("dock 点击：[{i}] 派活失败（线程没起）");
        }
        sent
    }

    /// 验收钩子 `MC_DOCK_INLINE=1` 的主线程直跑路径：进入忙态并记下耗时/结果，
    /// 其它收口（`finish_click_result`）仍由下一拍主循环统一处理。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub(super) fn begin_inline_click(&self) {
        self.click_busy.store(true, Ordering::Relaxed);
    }

    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    pub(super) fn finish_inline_click(&self, i: usize, r: String, elapsed_us: u64) {
        // 主线程被这次调用整段占住，停顿就是它本身的耗时
        self.click_maxgap_us.store(elapsed_us, Ordering::Relaxed);
        let _ = self.click_result.lock().map(|mut g| *g = Some((i, r)));
    }

    /// 主循环取走工作线程回填的点击结果（没有则 None）。
    pub(super) fn take_click_result(&self) -> Option<(usize, String)> {
        self.click_result.lock().ok().and_then(|mut g| g.take())
    }

    /// 结果回填后清忙态并置报告位，下一拍把「点击期间最大停顿」打出来。
    pub(super) fn finish_click_result(&self) {
        self.click_busy.store(false, Ordering::Relaxed);
        self.click_report.store(true, Ordering::Relaxed);
    }

    /// 每帧记一次主循环间隔；点击忙态期间把最大停顿累计到 `click_maxgap_us`。
    pub(super) fn note_frame_gap(&self, now: Instant) {
        if let Ok(mut g) = self.iter_last.lock() {
            if let Some(prev) = *g {
                let us = now.duration_since(prev).as_micros() as u64;
                if self.click_busy.load(Ordering::Relaxed)
                    && us > self.click_maxgap_us.load(Ordering::Relaxed)
                {
                    self.click_maxgap_us.store(us, Ordering::Relaxed);
                }
            }
            *g = Some(now);
        }
    }

    /// 报告位被置起时取走并清零最大停顿（毫秒）；同一拍里刚点完还没量到则 None。
    pub(super) fn take_click_report_ms(&self) -> Option<f32> {
        if self.click_report.swap(false, Ordering::Relaxed) {
            Some(self.click_maxgap_us.swap(0, Ordering::Relaxed) as f32 / 1000.0)
        } else {
            None
        }
    }

    /// 后台线程最近一次扫描到的运行中应用集合（尚未扫过时为空集）。
    pub(super) fn running_set(&self) -> std::collections::HashSet<String> {
        self.running_set
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Dock 窗在屏幕上的原点 + dpi（菜单要按屏幕像素定位，窗口线程拿不到 `dw`）
pub(super) static DOCK_ORIGIN: Mutex<Option<(i32, i32, f32)>> = Mutex::new(None);

/// 按下但还没抬手：`(图标下标, 按下时的窗内坐标)`。超过 4px 才算拖拽（与卡片同阈值）
pub(super) static DOCK_PRESS: Mutex<Option<(usize, f32, f32)>> = Mutex::new(None);

/// 铃铛正被按住（抬手/失焦即复位）：Dock 每帧据此把铃铛缩到 0.90，弹出时再弹回来
pub(super) static BELL_PRESS: AtomicBool = AtomicBool::new(false);
/// 回收站状态需要立刻重查（清空线程返回后置位）：帧循环看到就重查项数并在空↔满翻转时换图标
pub(super) static RECYCLE_REFRESH: AtomicBool = AtomicBool::new(false);
/// 回收站清空流程进行中（系统确认/进度对话框还没关）：防止右键菜单重复派活
pub(super) static RECYCLE_CLEARING: AtomicBool = AtomicBool::new(false);
/// 内置回收站在 `dock.items` 里的下标（-1 = 没有）。它固定在应用行末尾：
/// 按下它不算拖拽源；外部拖入 / 内部拖拽排序 / 主界面「添加应用」都插在它前面。
pub(super) static DOCK_RECYCLE_IDX: AtomicIsize = AtomicIsize::new(-1);

/// 把最新的回收站下标记给 WndProc / DockDrop 用（建窗、重建窗时调）。
pub(super) fn dock_note_recycle_idx(items: &[minicard_core::config::DockItem]) {
    let idx = items
        .iter()
        .position(|it| it.is_recycle_bin())
        .map(|i| i as isize)
        .unwrap_or(-1);
    DOCK_RECYCLE_IDX.store(idx, Ordering::Relaxed);
}

/// 松手时判定是否构成拖拽排序：按下现场与松手坐标的曼哈顿位移 > 4 DIP。
/// 判定必须在 `ReleaseCapture` 之前用已取走的现场算，不能依赖捕获状态。
pub(super) fn dock_press_moved(press: Option<(usize, f32, f32)>, x: f32, y: f32) -> bool {
    press.is_some_and(|(_, px, py)| ((x - px).abs() + (y - py).abs()) > 4.0)
}

/// 窗内坐标 → 命中图标（走最近一次绘制的几何，与画面同源）
pub(super) fn dock_hit_at(x: f32, y: f32) -> Option<usize> {
    let snap = DOCK_SNAP.lock().unwrap().clone();
    snap.and_then(|(tk, geo)| minicard_cards::dock::hit(&tk, &geo, x, y))
}

/// 窗内逻辑坐标是否压在可见且可交互的 Dock 表面（圆角玻璃条 / 放大图标 / 到达提醒）。
/// 与 `DOCK_SNAP` 最近一帧画出来的几何同源；顶部透明预留、气泡和余量带一律不算。
pub(super) fn dock_surface_at(x: f32, y: f32) -> bool {
    let Some((tk, geo)) = DOCK_SNAP.lock().unwrap().clone() else {
        return false;
    };
    if minicard_cards::dock::hit_surface(&tk, &geo, x, y) {
        return true;
    }
    let g = TICKER.lock().unwrap();
    g.as_ref().is_some_and(|st| {
        let cx = st
            .icon_idx
            .and_then(|i| geo.cx.get(i).copied())
            .unwrap_or(geo.bell_cx);
        minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y)
    })
}

/// Dock 自绘窗口（D0：静态条；D1 接 hover 放大）
pub(super) struct DockWin {
    pub(super) hwnd: HWND,
    /// 换尺寸时要先断开旧合成再建新的，所以包一层 Option
    pub(super) gfx: Option<Gfx>,
    pub(super) t: minicard_cards::dock::Tokens,
    pub(super) icons: Vec<Option<ID2D1Bitmap1>>,
    /// 窗口左上角（屏幕物理 px）—— 指针换算用
    pub(super) origin: (i32, i32),
    /// 该窗的 DPI（指针/区域换算）
    pub(super) dpi: f32,
    /// 该窗所在显示器的刷新率（交互动画每个显示帧一步）
    pub(super) timing: DisplayTiming,
    /// 布局用的指针 x（窗内逻辑 px）；离场保留最后位置，收缩才不会往左吸
    pub(super) px: f32,
    /// 进场进度 0..1 与速度（临界阻尼 τ=50ms）
    pub(super) ease: f32,
    pub(super) ease_v: f32,
    /// 上一拍在往哪个目标积分（0 = 收、1 = 放）：用来识别「目标刚翻转」——
    /// 翻转那一拍动画才刚开始，不能把之前空闲的轮询间隔当成动画步长（见下方 ease 块注释）
    pub(super) ease_to: f32,
    /// 本条最后画的那一帧的几何指纹（避免静置时重复重绘）
    pub(super) last_sig: u64,
    /// 醒来的时刻（悬停时 60fps 轮询光标）
    pub(super) next_draw: Instant,
    /// 下一次「静置兜底重绘」的时刻（1s，与醒来节拍分开）
    pub(super) next_paint: Instant,
    /// 上一帧的时刻：动画的 dt 必须用它算（用 `next_draw` 会得到 0 → 退回 1/60，
    /// 在 120Hz 下会让 260ms 的进场变成 520ms）
    pub(super) last_t: Instant,
    /// 运行中指示点（每 2s 扫一次可见窗口）
    pub(super) running: Vec<bool>,
    pub(super) next_running: Instant,
    /// 内置回收站是否非空（决定 Dock 上是满桶还是空桶图标；1s 只读查一次，
    /// 清空线程结束后置脏立即查）。没有回收站条目时该字段无意义。
    pub(super) recycle_full: bool,
    /// 下一次查询回收站状态的时刻
    pub(super) next_recycle: Instant,
    /// 每个条目的未读数 + 总未读（300ms 刷一次；变了就强制重绘）
    pub(super) badges: Vec<usize>,
    pub(super) unread: usize,
    pub(super) badges_at: Instant,
    /// 铃铛：按住回缩 / 弹簧缩放 / 到达时摆动 / hover 放大
    pub(super) bell_press: bool,
    pub(super) bell_k: f32,
    pub(super) bell_k_v: f32,
    pub(super) bell_ring_t0: Option<Instant>,
    /// 角标弹出：最近一次未读数变化的时刻 + 这次每个角标是「新出现(1)」还是「数量变了(2)」
    pub(super) badge_t0: Option<Instant>,
    pub(super) badge_kind: Vec<u8>,
    /// 铃铛角标这次的档位（同上；0 = 没变）
    pub(super) bell_kind: u8,
    /// 画这一帧用的每个条目角标缩放（静止时全是 1.0，不新增绘制开销）
    pub(super) badge_k: Vec<f32>,
    /// 拖拽排序：被拖条目 + 指针 x；松手后 140ms 回弹（各图标从旧槽滑到新槽）
    pub(super) drag_from: Option<usize>,
    pub(super) drag_x: f32,
    pub(super) settle_from: Vec<f32>,
    pub(super) settle_t0: Option<Instant>,
    /// 名字气泡：进场进度 / 点击反馈文案（+ 显示时长）
    pub(super) bubble_a: f32,
    pub(super) flash: Option<Flash>,
    pub(super) flash_ms: f32,
    /// 智能避让：档位 + 底部热区唤出回差（AutoHide 内维护 auto_revealed）。
    pub(super) auto: autohide::AutoHideState,
    /// 最近一次 40ms 限频探测到的前台档位（与 auto.mode() 同步）。
    pub(super) observed_mode: autohide::DockMode,
    /// Dock 所在显示器的完整矩形（rcMonitor，物理 px）；热区用其物理底边。
    pub(super) mon: autohide::PixelRect,
    /// 上次/下次档位探测时刻（约 25Hz 上限）。
    pub(super) last_probe: Instant,
    pub(super) next_probe: Instant,
    /// 合成根下滑弹簧：进度 0=原位、1=完全下潜；速度与当前目标（用于首拍保护/反转）。
    pub(super) slide: f32,
    pub(super) slide_v: f32,
    pub(super) slide_to: f32,
    /// 上一次实际写给当前 Gfx 的根偏移（物理 px）；重建换 Gfx 后必须清空重写。
    pub(super) slide_offset_last: Option<f32>,
    /// 仅到位可见时才为 true；WM_NCHITTEST / 悬停 / 点击 / OLE 拖放都跟它走。
    pub(super) input_interactive: bool,
    pub(super) drop_registered: bool,
    /// 转不可交互时强制画一帧无气泡/ticker 的透明预留区，避免根平移把旧内容带到下面。
    pub(super) needs_clean_paint: bool,
    /// Gate 5 液态玻璃交互：指针在玻璃条内（或拖拽中）的窗内 DIP 坐标；None = 不驱动指针高光。
    pub(super) liquid_ptr_dip: Option<(f32, f32)>,
    /// 按住图标/状态格/铃铛或正在拖拽排序 → 液态水线/倒角/指针光按加压增益提亮。
    pub(super) liquid_press: bool,
}

/// 与 `Dock::items` 的 reorder 同一口径：把 `from` 处的元素挪到最终下标 `to`。
///
/// Dock 的若干逐条状态（图标位图、运行点、角标…）都按同一下标与 `cfg.dock.items`
/// 绑定；`cfg` 里挪了一条，这些数组就必须跟着挪，否则下一帧会用新名字去配旧图标。
pub(super) fn move_vec_item<T>(v: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= v.len() {
        return false;
    }
    let item = v.remove(from);
    let at = to.min(v.len());
    v.insert(at, item);
    true
}

/// 按 `move_vec_item(from → to)` 的同一置换，算出旧下标 `i` 的新下标。
pub(super) fn index_after_move(i: usize, from: usize, to: usize) -> usize {
    if i == from {
        to
    } else if from < to {
        if i > from && i <= to {
            i - 1
        } else {
            i
        }
    } else if from > to {
        if i >= to && i < from {
            i + 1
        } else {
            i
        }
    } else {
        i
    }
}

/// Dock 的输入状态。**不能用 `SetWindowRgn`**：`WS_EX_NOREDIRECTIONBITMAP` + 合成窗一旦
/// 设了小于整窗的区域，DWM 会把整个合成内容裁没（历史实测）。`WM_NCHITTEST ->
/// HTTRANSPARENT` 又只对同线程窗口生效；跨进程穿透必须由 `WS_EX_TRANSPARENT` 完成。
/// 所以视觉窗常驻，按指针是否压在真实可交互表面逐拍切换整窗的透明样式。
pub(super) static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);
/// Dock 是否处于「原位且可交互」：wndproc 与主循环事件消费都读它，隐藏/动画中整窗穿透。
pub(super) static DOCK_INTERACTIVE: AtomicBool = AtomicBool::new(false);
/// Dock 底部唤出热区（全部物理 px）：纵向 = 所在显示器 rcMonitor 底边窄带，横向 = 静止玻璃条范围。
pub(super) fn dock_hotzone(dw: &DockWin, dock: &minicard_core::config::Dock) -> autohide::Hotzone {
    let bar = dw.t.geo(dock, None, 0.0).bar;
    let s = if dw.dpi > 0.0 { dw.dpi / 96.0 } else { 1.0 };
    let left = dw.origin.0 + (bar.left * s).floor() as i32;
    let right = dw.origin.0 + (bar.right * s).ceil() as i32;
    autohide::Hotzone {
        left,
        right,
        monitor_bottom: dw.mon.bottom,
        band: autohide::hotzone_height(dw.mon.height()),
    }
}

/// 把当前 slide 进度映射到根 Offset.Y 并写给合成器；新 Gfx 用 force=true 立即补写。
pub(super) fn sync_dock_root_offset(dw: &mut DockWin, force: bool) {
    let offset = autohide::slide_offset_px(dw.t.bar_h, dw.dpi, dw.slide);
    if !force && dw.slide_offset_last == Some(offset) {
        return;
    }
    let Some(g) = dw.gfx.as_ref() else {
        dw.slide_offset_last = None;
        return;
    };
    g.set_root_offset_y(offset);
    dw.slide_offset_last = Some(offset);
}

/// 不可交互态的真实跨进程点击穿透：`WM_NCHITTEST` 返回 HTTRANSPARENT 只对同线程窗口生效，
/// 这里同时切 `WS_EX_LAYERED | WS_EX_TRANSPARENT`（真机实测 WUC 渲染不变、点击落到下层应用）。
pub(super) fn set_dock_clickthrough(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let bits = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let next = if on { ex | bits } else { ex & !bits };
        if next != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// 交互状态唯一写入口：下潜目标一变立即撤销 OLE/输入；回浮精确到位才恢复并强制刷新一帧。
pub(super) fn sync_dock_interaction(
    dw: &mut DockWin,
    dock: &minicard_core::config::Dock,
    want: bool,
    now: Instant,
) {
    let changed = dw.input_interactive != want;
    dw.input_interactive = want;
    DOCK_INTERACTIVE.store(want, Ordering::Relaxed);
    // 下潜/隐藏立即整窗穿透；回浮时先保持穿透，等主循环按真实指针位置判定是否落在交互面。
    if !want {
        set_dock_clickthrough(dw.hwnd, true);
    }
    if !changed {
        return;
    }
    if want {
        dw.needs_clean_paint = false;
        if !dw.drop_registered {
            dw.drop_registered = crate::drop::install(dw.hwnd, dock.clone(), dw.origin, dw.dpi);
        }
        dw.last_sig = 0;
        dw.next_paint = now;
        dw.next_draw = now;
    } else {
        if dw.drop_registered {
            crate::drop::uninstall(dw.hwnd);
            dw.drop_registered = false;
        }
        *DOCK_PRESS.lock().unwrap() = None;
        BELL_PRESS.store(false, Ordering::Relaxed);
        dw.bell_press = false;
        if unsafe { GetCapture() == dw.hwnd } {
            let _ = unsafe { ReleaseCapture() };
        }
        dw.drag_from = None;
        dw.drag_x = 0.0;
        dw.settle_t0 = None;
        // 立即退出悬停放大：静止几何的图标都在条内，整树下移「条高+2px」才足以完全离窗。
        // 若保留放大态去画清理帧，最大 1.75× 的图标会伸出条顶，滑到底时反而在底边露出圆顶。
        dw.ease = 0.0;
        dw.ease_v = 0.0;
        dw.ease_to = 0.0;
        dw.bell_k = 1.0;
        dw.bell_k_v = 0.0;
        dw.bubble_a = 0.0;
        dw.flash = None;
        // 到达提醒属于 Dock 的浮动内容；让位时立即收掉，不能跟着整树滑进旧条带。
        if let Ok(mut t) = TICKER.lock() {
            *t = None;
        }
        TICKER_VISIBLE.store(false, Ordering::Relaxed);
        dw.needs_clean_paint = true;
        dw.last_sig = 0;
        dw.next_draw = now;
    }
}

/// Dock 液态交互指针：非拖拽时只要指针处于 Dock 交互区（含放大图标/条上方悬停区）就返回
/// 夹到玻璃条内的坐标；拖拽时跟随 `drag_x`，y 用当前指针或图标中线并夹到条内。
pub(super) fn dock_liquid_pointer(
    dragging: bool,
    drag_x: f32,
    pointer: Option<(f32, f32)>,
    bar: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    icon_mid_y: f32,
) -> Option<(f32, f32)> {
    if dragging {
        let x = drag_x.clamp(bar.left, bar.right);
        let y = pointer
            .map(|p| p.1)
            .unwrap_or(icon_mid_y)
            .clamp(bar.top, bar.bottom);
        Some((x, y))
    } else {
        pointer.map(|(x, y)| (x.clamp(bar.left, bar.right), y.clamp(bar.top, bar.bottom)))
    }
}

impl DockWin {
    /// 指针（屏幕 px）→ 窗内逻辑坐标；返回是否落在「激活区」内
    pub(super) fn pointer(&self, dpi: f32) -> Option<(f32, f32)> {
        let mut pt = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let s = dpi / 96.0;
        let x = (pt.x - self.origin.0) as f32 / s;
        let y = (pt.y - self.origin.1) as f32 / s;
        // 激活区：条本身；进场后往上放开 HOVER_EXTRA。到达提醒可见时再往上多放一截
        // （ticker 顶比常态激活区高），否则鼠标压到提醒上 Dock 不进场、点不到。
        let grow = if self.ease > 0.002 {
            minicard_core::config::Dock::HOVER_EXTRA
        } else {
            0.0
        };
        let grow = if TICKER_VISIBLE.load(Ordering::Relaxed) {
            grow.max(minicard_core::config::Dock::HOVER_EXTRA + 32.0)
        } else {
            grow
        };
        let in_bar = x >= 0.0 && x <= self.t.w && y >= self.t.top - grow && y <= self.t.h;
        if in_bar {
            Some((x.clamp(0.0, self.t.w), y))
        } else {
            None
        }
    }
}

/// `MC_DOCK_RM=<index>` 验收钩子：启动满 2 秒后只移除一次指定 Dock 条目。
///
/// 缺失、非法或越界下标不算一次有效触发；一旦成功选中下标，`done` 保证后续帧不再删条目。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn dock_rm_index(
    raw: Option<&str>,
    elapsed_s: f32,
    done: &AtomicBool,
    item_count: usize,
) -> Option<usize> {
    if elapsed_s <= 2.0 {
        return None;
    }
    let i = raw?.parse::<usize>().ok()?;
    if i >= item_count {
        return None;
    }
    if done
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }
    Some(i)
}

/// 回收站（内置条目）的当前状态图标：走 `minicard_core::recycle` 取系统外壳按**当前桶状态**
/// 画出的 256 档图标，缓存到 `%APPDATA%\mini-card\icons\recycle-{full,empty}.png`。
/// `full` 必须等于调用这一刻的真实状态；取不到返回 None（退回首字母色块）。
pub(super) fn recycle_icon_path(full: bool) -> Option<std::path::PathBuf> {
    let p = minicard_core::recycle::ensure_icon(full);
    if p.is_none() {
        minicard_shell::mlog!("回收站系统图标提取失败（full={full}）");
    }
    p
}

/// Dock 条目图标缓存路径：与 `src-tauri/src/dock.rs::ensure_icon` 同一套命名
/// （FNV-1a over 小写、反斜杠、去尾斜杠的路径）。缓存没有就返回 None（落首字母色块）。
/// 内置回收站不走普通路径：`shell:RecycleBinFolder` 不是磁盘文件，改取系统回收站图标。
pub(super) fn dock_icon_path(it: &minicard_core::config::DockItem) -> Option<std::path::PathBuf> {
    if it.is_recycle_bin() {
        return recycle_icon_path(minicard_core::recycle::is_full());
    }
    if !it.icon.is_empty() {
        let p = std::path::PathBuf::from(&it.icon);
        if p.exists() {
            return Some(p);
        }
    }
    // 统一走 icon::ensure：缓存里是很小的旧 PNG（32 档）时会自动重提一次
    crate::icon::ensure(&it.path)
}

/// 一个 Dock 条目 → 可直接画的 D2D 位图（CPU 先降到 96：> 最大视觉尺寸 84，逐帧线性采样就够干净）。
pub(super) fn dock_item_bitmap(
    gfx: &Gfx,
    it: &minicard_core::config::DockItem,
) -> Option<ID2D1Bitmap1> {
    dock_icon_path(it)
        .and_then(|p| minicard_draw::image::decode_file(&p).ok())
        .and_then(|img| {
            let small = minicard_draw::image::downscale(&img, 96);
            minicard_draw::image::bitmap(gfx, &small).ok()
        })
}

/// 条目增减（右键「从 Dock 移除」/改分隔线）后重建 Dock 窗：
/// 尺寸变了 → SetWindowPos + 换一份 Gfx（swapchain 跟着尺寸）+ 重载图标。
pub(super) fn dock_rebuild(dw: &mut DockWin, cfg: &Config, blur: f32, frost: f32) -> Result<()> {
    use minicard_core::config::Dock;
    let d = cfg.dock.clone();
    if d.sys_audio || d.sys_network || d.sys_battery {
        sys_init();
    }
    let dk = minicard_cards::dock::Tokens::dock_with_power(&d, &sys_power());
    let s = dw.dpi / 96.0;
    let w_px = (dk.w * s).round() as i32;
    let h_px = (dk.h * s).round() as i32;
    let x = (d.cx - dk.w / 2.0).round() as i32;
    let y = (d.y + Dock::MARGIN - dk.top).round() as i32;
    unsafe {
        let _ = SetWindowPos(
            dw.hwnd,
            None,
            x,
            y,
            w_px,
            h_px,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    dw.t = dk;
    crate::drop::uninstall(dw.hwnd);
    dw.drop_registered = false;
    if let Some(old) = &dw.gfx {
        old.detach();
    }
    dw.gfx = None; // 先把旧 Gfx 丢干净，否则 CreateTargetForHwnd 会报 WINDOW_ALREADY_COMPOSED
    dw.slide_offset_last = None;
    {
        // 背板先不显示：条几何下面再补（与建窗同一口径）
        let g = new_dock_gfx(
            dw.hwnd,
            w_px as u32,
            h_px as u32,
            dw.dpi,
            minicard_cards::dock::RADIUS,
            BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
        )?;
        // 新 Gfx 的根偏移默认 0：显示背板前按保留的 slide 进度立即补写，隐藏中重建不露馅。
        let offset = autohide::slide_offset_px(dk.bar_h, dw.dpi, dw.slide);
        g.set_root_offset_y(offset);
        let geo0 = dk.geo(&d, None, 0.0);
        g.set_backdrop_dip(
            geo0.bar.left,
            geo0.bar.top,
            geo0.bar.right - geo0.bar.left,
            geo0.bar.bottom - geo0.bar.top,
            dk.radius,
        );
        dw.gfx = Some(g);
        dw.slide_offset_last = Some(offset);
    }
    // 玻璃：与建窗时同一口径（Gfx 刚重建完，这里只补一份玻璃位图）
    // 图标重载（下标全变了）；内置回收站按当前空/满状态重取系统图标
    dw.icons.clear();
    for it in &d.items {
        let bmp = dw.gfx.as_ref().and_then(|g| dock_item_bitmap(g, it));
        dw.icons.push(bmp);
    }
    dw.recycle_full = minicard_core::recycle::is_full();
    dw.next_recycle = Instant::now() + Duration::from_millis(1000);
    dock_note_recycle_idx(&d.items);
    dw.origin = (x, y);
    *DOCK_ORIGIN.lock().unwrap() = Some((x, y, dw.dpi));
    if let Some((mon, _work)) = autohide::monitor_rects(dw.hwnd) {
        dw.mon = mon;
    }
    // Dock 可能换了屏/换了刷新率：交互动画节拍跟着重探（没变就静默）
    retime_dock(dw);
    // 隐藏/滑移途中重建只保持撤销；精确回浮到位后由交互同步器重装 OLE。
    dw.drop_registered = if dw.input_interactive {
        crate::drop::install(dw.hwnd, d.clone(), (x, y), dw.dpi)
    } else {
        false
    };
    dw.running = vec![false; d.items.len()];
    dw.drag_from = None;
    dw.settle_t0 = None;
    dw.bubble_a = 0.0;
    // 条目下标全变了：点击反馈的锚点不能再指向旧图标
    dw.flash = None;
    dw.last_sig = 0;
    dw.needs_clean_paint = true;
    *DOCK_SNAP.lock().unwrap() = None;
    minicard_shell::mlog!("dock 重建：{} 项，窗口 {}×{}", d.items.len(), w_px, h_px);
    Ok(())
}

/// 菜单锚点：图标中心（空白区就用指针 x）+ 条顶往上 6px，全是屏幕像素。
pub(super) fn dock_anchor(
    tk: &minicard_cards::dock::Tokens,
    geo: &minicard_cards::dock::Geo,
    hit: Option<usize>,
    fallback_dip: f32,
) -> crate::menu::Anchor {
    let (ox, oy, dpi) = DOCK_ORIGIN
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or((0, 0, 96.0));
    let s = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
    // 有命中就对齐图标中心；空白区就对齐指针 x（再让 place() 做屏幕夹紧）
    let cx_dip = hit.map(|i| geo.cx[i]).unwrap_or(fallback_dip);
    crate::menu::Anchor {
        cx: ox + (cx_dip * s).round() as i32,
        bottom: oy + (tk.top * s).round() as i32 - (6.0 * s).round() as i32,
    }
}
