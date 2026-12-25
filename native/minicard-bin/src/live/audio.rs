use super::*;

/// 系统状态采样句柄（绘制进程内单例；worker 在 core::sysstatus）。
pub(super) static SYS: Mutex<Option<minicard_core::sysstatus::SysHandle>> = Mutex::new(None);
/// 音频面板窗口（常驻、默认隐藏；与通知面板同一套「先建好再开合」）
pub(super) static APANEL_HWND: AtomicIsize = AtomicIsize::new(0);
pub(super) static APANEL_OPEN: AtomicBool = AtomicBool::new(false);
/// 滑条拖动中（捕获中）：wndproc 据此决定要不要把 MOVE 转发成事件
pub(super) static APANEL_CAPTURED: AtomicBool = AtomicBool::new(false);

pub(super) fn sys_init() {
    let mut g = SYS.lock().unwrap();
    if g.is_none() {
        *g = Some(minicard_core::sysstatus::SysHandle::start());
    }
}

pub(super) fn sys_snapshot() -> Option<minicard_core::sysstatus::SysSnapshot> {
    SYS.lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.snapshot()))
}

pub(super) fn sys_power() -> minicard_core::sysstatus::PowerState {
    sys_snapshot().map(|s| s.power).unwrap_or_default()
}

pub(super) fn sys_with<T>(f: impl FnOnce(&minicard_core::sysstatus::SysHandle) -> T) -> Option<T> {
    let g = SYS.lock().ok()?;
    g.as_ref().map(f)
}

/// 面板窗出生即在最终 rect（同通知面板建法）：先在 (0,0) 建窗再搬动/改尺寸，
/// 背板取样区域会错位、顶角留黑块（2026-12-16 实测：12×12 黑角）；整窗新建无此问题。
/// 创建失败返回 Err，调用方保留旧窗。
#[allow(clippy::too_many_arguments)]
pub(super) fn ap_create(
    cls: PCWSTR,
    hinst: windows::Win32::Foundation::HMODULE,
    cfg: &Config,
    blur: f32,
    frost: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi_sys: f32,
) -> Result<(HWND, Gfx, f32)> {
    // 可激活：不能带 WS_EX_NOACTIVATE（那是通知面板不抢焦点的路子，这里要接管焦点）。
    // NOREDIRECTIONBITMAP 与通知/卡片同一套 WUC 直呈口径：带重定向表面时 DWM 会先呈现
    // 整窗旧画面，合成器对两层 sprite 的缩放/淡入既慢一拍又可能被盖住。
    // 创建时不绑定层级：与另外三个弹层一样，显示时统一按 `cfg.dock.z`（apply_overlay_z）。
    create_overlay_window(&OverlayWindowSpec {
        cls,
        hinst,
        title: "MiniCardLive · DockAudioPanel",
        ex_style: WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
        x,
        y,
        w,
        h,
        dpi_sys,
        radius_dip: minicard_cards::audiopanel::RADIUS,
        material: BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
    })
}

/// 把临时弹层可靠地提到前台并接住键盘焦点。
///
/// 仅 `SetForegroundWindow` 在 Windows 前台锁下可能静默失败（调用进程刚被别的应用抢过
/// 焦点时）：窗口虽显示出来，Esc 仍发给身后的应用，失焦收起也收不到。
/// 先走正常激活；被前台锁拒绝时补一次真实的 Alt 轻敲——系统把这次输入记到本进程后，
/// 再 SetForegroundWindow 就能走正常的激活/焦点消息链。不用 AttachThreadInput：
/// 那会改变线程输入队列的归属，解绑后本窗收不到后续 WM_KILLFOCUS。
pub(super) fn activate_audio_panel(hwnd: HWND) {
    unsafe {
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            let vk = VK_MENU.0 as u8;
            keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
            let _ = SetForegroundWindow(hwnd);
        }
        if GetForegroundWindow() == hwnd {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

pub(super) struct AudioPanel {
    pub(super) hwnd: HWND,
    pub(super) gfx: Option<Gfx>,
    /// 建窗参数（show/relayout 时按最终 rect 整窗新建，见 ap_create 的注释）
    pub(super) cls: PCWSTR,
    pub(super) hinst: windows::Win32::Foundation::HMODULE,
    pub(super) dpi: f32,
    /// 当前窗高（逻辑 px；宽恒 audiopanel::PANEL_W）
    pub(super) h: f32,
    /// 当前窗左上（物理 px）
    pub(super) x_px: i32,
    pub(super) y_px: i32,
    pub(super) open: bool,
    pub(super) prev_fg: isize,
    /// 当前显示滚动量（动画值）与目标（滚轮/翻页改目标，tick 逐帧趋近——连贯动画）
    pub(super) scroll: f32,
    pub(super) scroll_target: f32,
    /// 滚动条拖拽中：(按下时 y, 按下时目标滚动量)
    pub(super) sb_drag: Option<(f32, f32)>,
    pub(super) last_tick: Instant,
    pub(super) hover: minicard_cards::audiopanel::Hover,
    pub(super) dragging: bool,
    pub(super) drag_value: f32,
    pub(super) last_send: Instant,
    /// 最近一次实际发给 worker 的音量（节流期可落后于 `drag_value`）
    pub(super) last_sent_volume: f32,
    /// 那次发送时已看到的快照序号：只有更新的快照才拿来确认落定
    pub(super) last_send_seq: u64,
    /// 松手后待回读确认的乐观音量（None = 直接按快照画）
    pub(super) pending_volume: Option<f32>,
    /// 静音钮乐观态：(目标态, 发起时快照序号, 发起时刻)
    pub(super) pending_mute: Option<(bool, u64, Instant)>,
    pub(super) last_sigma: f32,
    /// 开合动画中收到的布局变高（设备列表刚到）推迟到动画结束再整窗重排，
    /// 避免动画中途重建合成根导致缩放重置/闪整窗。
    pub(super) relayout_deferred: bool,
    /// 等确认的切换：(is_input, 行下标, 目标 id, 发起时刻)
    pub(super) pending: Option<(bool, usize, String, Instant)>,
    pub(super) last_seq: u64,
    pub(super) layout: minicard_cards::audiopanel::Layout,
    pub(super) snap: Option<minicard_core::sysstatus::SysSnapshot>,
    pub(super) devices_refresh_sent: bool,
    /// 开合动画（与通知面板同一套 `PanelAnim`：打开 440ms 从按钮长大、收起 260ms
    /// 缩小淡出，窗口几何不动、合成器两层锁步，见 `sync_ap_pop`）
    pub(super) anim: Option<PanelAnim>,
    /// 上一次写给合成器的 (缩放, 透明度)；整窗重建后回 (1, 1)（新窗恒等变换）
    pub(super) pop_last: (f32, f32),
    /// 弹入锚点（窗内逻辑 DIP）：x = 音频格中心在面板内的投影、y = 面板底边——
    /// 面板从 Dock 音频钮「长」出来，与通知面板锚铃铛中线同一手法
    pub(super) anchor: (f32, f32),
    /// 玻璃起雾系数（`panel_fog_k` 上次实际写入的档位；静止恒为 1）
    pub(super) fog_k: f32,
    /// 有一帧必须画（整窗重建后新表面空白、刚 show）：tick 见到就画并清除，
    /// 不等快照序号变化（序号没变时旧逻辑要等设备刷新回执才画得出第一帧）
    pub(super) paint_pending: bool,
    /// 面板所在显示器的刷新率（滚动趋近/开合动画按显示帧唤醒主循环用）
    pub(super) timing: DisplayTiming,
    /// 当前在屏幕上的统一锚点投放（Dock 实时槽位；改高度时用它保持底边不动）
    pub(super) place: Option<OverlayPlace>,
    /// 是否已经按最终矩形建过窗：首次 show 走 rebuild；之后显示/改高只原地 SetWindowPos + Gfx::resize
    pub(super) built: bool,
    /// 当前窗口物理尺寸（与 Gfx 同步，用来判断原地 resize 是否真需要）
    pub(super) w_px: i32,
    pub(super) h_px: i32,
}

impl AudioPanel {
    pub(super) fn spawn(
        cls: PCWSTR,
        hinst: windows::Win32::Foundation::HMODULE,
        cfg: &Config,
        blur: f32,
        frost: f32,
        dpi_sys: f32,
    ) -> Result<Self> {
        use minicard_cards::audiopanel as ap;
        let lay0 = ap::Layout::compute(&minicard_core::sysstatus::AudioState::default(), 0.0);
        let s0 = dpi_sys / 96.0;
        let pw = (ap::PANEL_W * s0).round() as i32;
        let ph = (lay0.h * s0).round() as i32;
        // 初始窗只是占位（首次 show 会按最终 rect 整窗新建，见 ap_create 注释）
        let (hwnd, gfx, dpi) = ap_create(cls, hinst, cfg, blur, frost, 0, 0, pw, ph, dpi_sys)?;
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        let h0 = lay0.h;
        Ok(Self {
            hwnd,
            gfx: Some(gfx),
            cls,
            hinst,
            dpi,
            h: lay0.h,
            x_px: 0,
            y_px: 0,
            open: false,
            prev_fg: 0,
            scroll: 0.0,
            scroll_target: 0.0,
            sb_drag: None,
            last_tick: Instant::now(),
            hover: ap::Hover::None,
            dragging: false,
            drag_value: 0.0,
            last_send: Instant::now(),
            last_sent_volume: 0.0,
            last_send_seq: 0,
            pending_volume: None,
            pending_mute: None,
            last_sigma: blur,
            relayout_deferred: false,
            pending: None,
            last_seq: 0,
            layout: lay0,
            snap: None,
            devices_refresh_sent: false,
            anim: None,
            pop_last: (1.0, 1.0),
            anchor: (ap::PANEL_W - 6.0, h0),
            fog_k: 1.0,
            paint_pending: false,
            timing: crate::display::detect(hwnd),
            place: None,
            built: false,
            w_px: pw,
            h_px: ph,
        })
    }

    pub(super) fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    /// 整窗新建到指定 rect（旧窗销毁在后）：新窗出生即最终位置/尺寸，避开
    /// 「先建后搬」造成的背板顶角黑块。新窗建失败 → 保留旧窗不动。
    pub(super) fn rebuild(
        &mut self,
        x: i32,
        y: i32,
        w_px: i32,
        h_px: i32,
        cfg: &Config,
        blur: f32,
        frost: f32,
    ) -> bool {
        let Ok((hwnd, gfx, dpi)) =
            ap_create(self.cls, self.hinst, cfg, blur, frost, x, y, w_px, h_px, self.dpi)
        else {
            minicard_shell::mlog!("音频面板：重建窗口失败，保留旧窗");
            return false;
        };
        retire_overlay_surface(&mut self.gfx, self.hwnd);
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = x;
        self.y_px = y;
        self.w_px = w_px;
        self.h_px = h_px;
        self.built = true;
        self.last_sigma = blur;
        // 新窗是恒等变换 + 配置 σ（ap_create 里设的）：动画缓存回静止档，
        // 动画中途被重建时下一 tick 的 anim_step 会把当前帧重新同步上去
        self.fog_k = 1.0;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.timing = crate::display::detect(self.hwnd);
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.relayout_deferred = false;
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        true
    }

    /// 已建好的窗口原地搬到新矩形（同一 DPI）：SetWindowPos 改外框 → `Gfx::resize` 原地换
    /// 交换链缓冲 / D2D 目标 / 合成 surface 与圆角裁剪。不销毁 HWND、不重置开合变换与输入态。
    pub(super) fn apply_geometry(&mut self, rect: OverlayRect, logical_h: f32, source: &str) {
        let _ = source;
        let update = apply_overlay_geometry(
            self.hwnd,
            &mut self.gfx,
            self.dpi,
            rect,
            self.x_px,
            self.y_px,
            self.w_px,
            self.h_px,
            "音频面板",
        );
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        let size_changed = update.size_changed;
        let _ = update.moved;
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.h = logical_h;
        self.anchor = rect.anchor;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: audio {source} hwnd={:?} rect=({},{},{}×{}) h={logical_h:.2} size_changed={size_changed}",
                self.hwnd.0, rect.x, rect.y, rect.w, rect.h
            );
        }
    }

    /// Dock 实时跟随（主循环每拍调）：开着或仍在收起动画中都按统一锚点移动；
    /// 只 `SWP_NOSIZE` 搬窗并同步弹入锚点，不重画内容、不动焦点。锚点消失 → 正常收起。
    pub(super) fn follow(&mut self, place: Option<OverlayPlace>) {
        if !self.open && self.anim.is_none() {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        self.place = Some(place);
        let rect = place.rect(minicard_cards::audiopanel::PANEL_W, self.h);
        let moved = move_overlay_nosize(self.hwnd, rect, self.x_px, self.y_px);
        if moved {
            self.x_px = rect.x;
            self.y_px = rect.y;
        }
        self.anchor = rect.anchor;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if moved && overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: audio follow hwnd={:?} -> ({},{}) anchor=({:.2},{:.2})",
                self.hwnd.0,
                rect.x,
                rect.y,
                self.anchor.0,
                self.anchor.1
            );
        }
    }

    /// 显示器增删 / DPI 变化：只有像素密度真的变了才整窗重建一次 Gfx（落新 DPI 的最终矩形、
    /// 保留进度/滚动/拖动状态、不重播打开动画）；同 DPI 换屏只需搬位置。
    pub(super) fn on_display_changed(
        &mut self,
        place: Option<OverlayPlace>,
        cfg: &Config,
        blur: f32,
        frost: f32,
    ) {
        let active = self.open || self.anim.is_some();
        if !active {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        let now = Instant::now();
        let lay = match self.snap.as_ref() {
            Some(s) => minicard_cards::audiopanel::Layout::compute(&s.audio, self.scroll),
            None => minicard_cards::audiopanel::Layout::compute(
                &minicard_core::sysstatus::AudioState::default(),
                self.scroll,
            ),
        };
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, lay.scroll_max);
        self.layout = lay;
        let new_h = self.layout.h;
        self.h = new_h;
        self.relayout_deferred = false;
        if (place.dpi - self.dpi).abs() <= 0.01 && self.built {
            // 同 DPI：沿用同一 HWND/Gfx，只把外框原地调到新投放矩形（底边固定）
            self.place = Some(place);
            let rect = place.rect(minicard_cards::audiopanel::PANEL_W, new_h);
            self.apply_geometry(rect, new_h, "display");
            return;
        }
        let rect = place.rect(minicard_cards::audiopanel::PANEL_W, new_h);
        self.recreate_for_dpi(rect, place, cfg, blur, frost, now);
    }

    /// DPI 变化时的一次性重建：新窗出生在新 DPI 的最终矩形；保留 `open`/`anim`/滚动/拖动等逻辑态。
    pub(super) fn recreate_for_dpi(
        &mut self,
        rect: OverlayRect,
        place: OverlayPlace,
        cfg: &Config,
        blur: f32,
        frost: f32,
        now: Instant,
    ) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was_fg = unsafe { GetForegroundWindow() == self.hwnd };
        let (old_anim, old_anchor) = (self.anim.clone(), self.anchor);
        let Ok((hwnd, gfx, dpi)) = ap_create(
            self.cls, self.hinst, cfg, blur, frost, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("音频面板：DPI 变化重建失败，保留旧窗");
            return;
        };
        retire_overlay_surface(&mut self.gfx, self.hwnd);
        self.hwnd = hwnd;
        self.gfx = Some(gfx);
        self.dpi = dpi;
        self.x_px = rect.x;
        self.y_px = rect.y;
        self.w_px = rect.w;
        self.h_px = rect.h;
        self.place = Some(place);
        self.built = true;
        self.anchor = rect.anchor;
        self.timing = crate::display::detect(self.hwnd);
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.relayout_deferred = false;
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        APANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        // 新 Gfx 是恒等变换 + 配置 σ；若开合动画还在跑，把当前帧的变换/雾度重新写上去
        // （不重播：anim 的 t0/from/to 原样沿用，锚点换到新矩形的投影）。
        self.anim = old_anim;
        let _ = old_anchor;
        if let Some(a) = self.anim.as_ref() {
            let opening = a.to >= 0.5;
            let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
            let fog = panel_fog_k(if opening { u } else { 1.0 - u });
            let (scale, alpha) = panel_pop_at(a, now);
            if let Some(g) = self.gfx.as_ref() {
                g.set_backdrop_sigma(blur * fog);
            }
            self.last_sigma = blur * fog;
            self.fog_k = fog;
            self.pop_last = (1.0, 1.0);
            self.sync_ap_pop(scale, alpha);
        } else {
            self.last_sigma = blur;
            self.fog_k = 1.0;
        }
        minicard_shell::mlog!(
            "音频面板：DPI/换屏重建 hwnd={:?} → {:?} rect=({},{},{}×{}) dpi={} 保留状态 open={} pin={}",
            old_anchor, self.hwnd.0, rect.x, rect.y, rect.w, rect.h, self.dpi, self.open, self.prev_fg
        );
        if was_visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            if was_fg {
                activate_panel_on_layer(self.hwnd, cfg.dock.z);
            } else {
                apply_overlay_z(self.hwnd, cfg.dock.z);
            }
        }
    }

    /// 按当前快照重算布局；高度变了就**原地**改窗高并 `Gfx::resize`（底边钉在条顶上方，不重建窗）。
    pub(super) fn relayout(
        &mut self,
        snap: &minicard_core::sysstatus::SysSnapshot,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::audiopanel as ap;
        let want_h = ap::Layout::compute(&snap.audio, self.scroll).h;
        // 开合动画中不做原地 resize（打断合成变换）：先记下，动画落定后按最终高度补做
        // （tick 里补做）。
        if self.open && self.anim.is_some() && (want_h - self.h).abs() >= 0.5 {
            self.relayout_deferred = true;
            return;
        }
        let lay = ap::Layout::compute(&snap.audio, self.scroll);
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, lay.scroll_max);
        let new_h = lay.h;
        self.layout = lay;
        self.relayout_deferred = false;
        if !self.open || (new_h - self.h).abs() < 0.5 {
            self.h = new_h;
            return;
        }
        let Some(place) = self.place else {
            self.h = new_h;
            return;
        };
        let rect = place.rect(ap::PANEL_W, new_h);
        if self.built && (self.dpi - place.dpi).abs() <= 0.01 {
            self.apply_geometry(rect, new_h, "relayout");
        } else {
            self.h = new_h;
        }
    }

    /// 打开：按统一锚点投放（当前 Dock 帧的音频槽中线/条顶 + 工作区夹紧）→ 显示并抢焦点。
    /// 首次显示整窗新建在最终 rect；之后复用同一 HWND/Gfx 原地摆放+resize，不闪。
    /// 与通知面板同一套开合动画：显示前把锁步变换落到起位（0.80 倍 + 0.18 透明度，
    /// 锚在音频钮中线上），随后 440ms 弹簧长到整窗、玻璃同步起雾。
    pub(super) fn show(&mut self, place: OverlayPlace, cfg: &Config, blur: f32, frost: f32) {
        use minicard_cards::audiopanel as ap;
        sys_init();
        // 端点列表只在面板打开时重建。首次打开时先发刷新并等它落进快照
        // （通常几毫秒，最多 150ms），让窗口一出生就是带完整设备列表的最终高度：
        // 否则首帧只有标题+滑条，列表晚到会在 440ms 开场动画中途触发整窗重建，动画直接断掉。
        let _ = sys_with(|h| h.refresh_devices());
        let wait_until = Instant::now() + Duration::from_millis(150);
        let snap = loop {
            let snap = sys_snapshot().unwrap_or_default();
            if snap.audio.endpoints_loaded || Instant::now() >= wait_until {
                break snap;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        self.snap = Some(snap.clone());
        self.last_seq = snap.seq;
        let lay = ap::Layout::compute(&snap.audio, self.scroll);
        self.scroll = lay.scroll;
        self.scroll_target = self.scroll;
        self.sb_drag = None;
        let shown_h = lay.h;
        self.layout = lay;
        // 统一锚点几何：中线对齐音频槽、底边贴条顶、整窗夹进工作区；弹入锚点 x 投影回槽中心
        let rect = place.rect(ap::PANEL_W, shown_h);
        self.place = Some(place);
        self.h = shown_h;
        self.anchor = rect.anchor;
        // 起点进度/透明度（必须在可能的整窗重建前读，重建换窗会丢动画态）：隐藏 = 0/0.18
        //（点下去就看得见）；收起途中 = 当前值接着长（不回跳）；已经开着 = 1/1（不重播）
        let now = Instant::now();
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (cur, alpha_from) = panel_open_pose(was_visible, self.anim.as_ref(), now);
        // 打开前的焦点窗口（收起时归还）：当前前台就是面板自己时别覆盖（重复 show 会把
        // prev_fg 记成面板自己，收起时把焦点还给已隐藏的窗 = 焦点丢失）
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        // 焦点若还在任一弹层自己身上（刚收起/切页的过渡拍），不要把「上一个前台」记成弹层
        if fg != APANEL_HWND.load(Ordering::Relaxed) && fg != AUX_HWND.load(Ordering::Relaxed) {
            self.prev_fg = fg;
        }
        // 仅首次显示（或 DPI 变了）整窗新建在最终 rect；之后复用同一 HWND/Gfx 原地摆放/resize。
        let need_rebuild = !self.built || (self.dpi - place.dpi).abs() > 0.01;
        if need_rebuild {
            if !self.rebuild(rect.x, rect.y, rect.w, rect.h, cfg, blur, frost) {
                return;
            }
            self.place = Some(place);
            self.anchor = rect.anchor;
            self.pop_last = (1.0, 1.0);
        } else {
            // 原地复用：保留合成变换缓存（收起途中反向长大时从当前透明度/缩放接上）
            self.apply_geometry(rect, shown_h, "show");
        }
        // 开合动画：锁步变换先落到起位再 ShowWindow（否则合成器先呈现一帧整窗旧画面）；
        // 新开时玻璃 σ 归零起雾从清晰起步，收起途中反向长大则接住当前雾度不跳变
        if cur < 0.999 {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 1.0,
                secs: panel_secs(cur, 1.0),
                alpha_from,
                anchored: false,
            });
            self.sync_ap_pop(panel_scale(cur), alpha_from);
            if !was_visible {
                if let Some(g) = self.gfx.as_ref() {
                    g.set_backdrop_sigma(0.0);
                }
                self.last_sigma = 0.0;
                self.fog_k = 0.0;
            }
        } else {
            self.anim = None;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
        }
        // 显示/激活后统一按 cfg.dock.z 定位层级：Top=置顶；Desktop=激活后再用 SWP_NOACTIVATE
        // 放回桌面锚点上方、普通窗口之下，并确认键盘焦点仍在面板上。
        activate_panel_on_layer(self.hwnd, cfg.dock.z);
        self.open = true;
        self.dragging = false;
        self.pending = None;
        self.relayout_deferred = false;
        self.pending_volume = None;
        self.pending_mute = None;
        // 本轮刷新已经发过；worker 回执晚到也由 relayout 的动画期延后保护。
        self.devices_refresh_sent = true;
        self.paint_pending = true;
        APANEL_OPEN.store(true, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        // 验收取证（仅设了环境变量时）：从打开起逐帧读回 BGRA 序列
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Ok(dir) = std::env::var("MC_AUDIO_DUMP_SEQ") {
            if self.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
                let p = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&p).ok();
                let n = std::env::var("MC_AUDIO_DUMP_SEQ_N")
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(260);
                if let Some(g) = self.gfx.as_mut() {
                    g.dump_seq = Some(p);
                    g.dump_seq_idx.set(0);
                    g.dump_seq_left.set(n);
                }
                minicard_shell::mlog!("音频面板：逐帧读回已开启（{n} 帧）");
            }
        }
        minicard_shell::mlog!(
            "音频面板：打开 hwnd={:?} rect=({},{},{}×{}) dpi={} 重建={} 层级={:?}",
            self.hwnd.0,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            self.dpi,
            need_rebuild,
            cfg.dock.z
        );
    }

    /// 收起：先把焦点还给打开前的窗口（已不存在就只藏窗），窗口再跑一遍缩小淡出
    /// （与通知面板同一条收起曲线，260ms 后才真正 SW_HIDE）。`open` 立即置 false：
    /// 期间再点音频格 = 从当前进度反向长大（`show` 接住，不跳变）；重复收起
    ///（失焦/点外紧跟着到）在动画跑完前直接 no-op，不会接着又弹出来。
    pub(super) fn hide(&mut self) {
        self.close(true);
    }

    /// 失焦收起：焦点已经被用户点到别的窗口了，不再把它抢回旧窗口。
    pub(super) fn hide_on_focus_lost(&mut self) {
        self.close(false);
    }

    /// 沉浸让位：无论正在打开还是在关闭动画中，都立即藏窗（不把淡出残影留在全屏应用上）。
    pub(super) fn dismiss_now(&mut self) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was = self.open || self.anim.is_some() || was_visible;
        if self.open {
            self.close(false);
        }
        self.open = false;
        self.anim = None;
        APANEL_OPEN.store(false, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        if was_visible || was {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was {
            self.paint_pending = false;
            minicard_shell::mlog!("音频面板：沉浸让位立即收起");
        }
    }

    pub(super) fn close(&mut self, restore_focus: bool) {
        if !self.open {
            return;
        }
        let now = Instant::now();
        let (cur, alpha_from) = match self.anim.as_ref() {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        };
        self.open = false;
        self.dragging = false;
        self.sb_drag = None;
        self.pending_volume = None;
        self.pending_mute = None;
        self.relayout_deferred = false;
        APANEL_OPEN.store(false, Ordering::Relaxed);
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
        if restore_focus {
            restore_previous_foreground(self.prev_fg, self.hwnd);
        }
        if cur <= 0.001 {
            self.anim = None;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        } else {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 0.0,
                secs: panel_secs(cur, 0.0),
                alpha_from,
                anchored: false,
            });
            self.last_tick = now;
        }
        minicard_shell::mlog!("音频面板：收起");
    }

    pub(super) fn send_volume(&mut self, v: f32, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_send) < Duration::from_millis(30) {
            return;
        }
        let v = v.clamp(0.0, 1.0);
        self.last_send = now;
        self.last_sent_volume = v;
        // `last_seq` 是本拍已消化的快照序号：只有比它新的回读才算这次写入的确认。
        self.last_send_seq = self.last_seq;
        self.pending_volume = Some(v);
        let _ = sys_with(|h| h.set_volume(v));
    }

    pub(super) fn ui_state(&self) -> minicard_cards::audiopanel::Ui {
        use minicard_cards::audiopanel as ap;
        ap::Ui {
            hover: self.hover,
            dragging: self.dragging,
            drag_value: self.drag_value,
            pending_volume: if self.dragging {
                None
            } else {
                self.pending_volume
            },
            muted_override: self.pending_mute.map(|(m, _, _)| m),
            pending: self
                .pending
                .as_ref()
                .map(|(is_input, idx, _, _)| (*is_input, *idx)),
            error: self.snap.as_ref().and_then(|s| s.last_error.clone()),
        }
    }

    pub(super) fn paint(&self, te: &TextEngine, pal: &Palette) {
        let Some(g) = &self.gfx else { return };
        let Some(snap) = &self.snap else { return };
        let _ = minicard_cards::audiopanel::paint(
            g,
            te,
            pal,
            &snap.audio,
            &self.layout,
            &self.ui_state(),
        );
    }

    /// 把弹入变换锁步写进合成器（背板+内容同 Scale/Opacity、同一提交生效；
    /// 与通知面板的 `sync_panel_pop` 同一口径，宿主换成 AudioPanel、锚点换到音频钮）。
    /// 终态 (1, 1) 精确复位恒等变换（残余缩放会让合成器持续重采样、文字发虚）。
    pub(super) fn sync_ap_pop(&mut self, scale: f32, alpha: f32) {
        sync_overlay_pop(&self.gfx, self.anchor, &mut self.pop_last, scale, alpha);
    }

    /// 开合动画推进一步（通知面板 `panel_anim_step` 的同源版）：首拍把时间基预跑一帧
    ///（第一帧就不是全透明）、同步合成器变换与玻璃起雾；收起跑完才真正 SW_HIDE 并复位。
    pub(super) fn anim_step(
        &mut self,
        now: Instant,
        blur: f32,
        frost: f32,
        z: minicard_core::config::ZOrder,
    ) {
        // 先把这一拍要用的量算完（借用 anim），再动 self 其他字段（避借用打架）
        let Some(step) = step_panel_anim(&mut self.anim, now) else {
            return;
        };
        // 展开到点帧直接以精确雾度1.0提交：σ=配置值，且与 frost 合并为一次更新，
        // 不再先写近似的 blur×step.fog 再单独 set_backdrop_sigma 触发第二次重建。
        let fog = panel_fog_for_update(step.opening, step.done, step.fog);
        apply_panel_fog(
            &self.gfx,
            &mut self.fog_k,
            &mut self.last_sigma,
            blur,
            fog,
            frost,
        );
        self.sync_ap_pop(step.scale, step.alpha);
        if !step.done {
            return;
        }
        self.anim = None;
        if !step.opening {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.fog_k = 1.0;
        // 开、收到点都必须无条件把合成器变换精确归一回恒等（Scale=1/CenterPoint=0/Opacity=1）。
        //
        // 到点判定是 p≥0.999：200Hz 实测机到点那一拍 p≈0.99925、scale≈0.99985，
        // `panel_pop_target` 的 1e-6 吸附接不住；而最后一拍与上一拍差 <0.002 又被
        // `panel_pop_should_apply` 的中间帧容差跳过——不复位的话 `pop_last` 会停在
        // 约 0.9985×，合成器此后一直对 1× 栅格的交换链（文字）做双线性重采样，
        // 小字号发虚，和通知面板修订六补上的「残余 Scale」是同一个病。
        // `sync_ap_pop(1,1)` 在缓存已是精确恒等时是空操作，可以每段到点都调。
        self.sync_ap_pop(1.0, 1.0);
        // 每次显示/收起完成后都按当前 cfg.dock.z 再应用一次层级（桌面层下收起动画结束隐藏后
        // 重插到桌面锚点上方不残留任何置顶属性；置顶档则保持置顶）
        apply_overlay_z(self.hwnd, z);
        minicard_shell::mlog!(
            "音频面板：{}完成（层级 {:?}）",
            if step.opening { "展开" } else { "收起" },
            z
        );
    }

    /// 这几拍主循环还得按显示帧尽快醒来吗：开合动画中、或列表滚动还在趋近目标。
    /// 静置零唤醒（tick 内按脏判绘）；以前这里没有登记，循环末尾只搭 50ms 兜底
    /// 节拍，滚动动画每秒只走 ~20 帧——用户实报「滚动帧数很低」就是这个。
    pub(super) fn wants_frame(&self) -> bool {
        self.anim.is_some() || (self.open && (self.scroll - self.scroll_target).abs() > 0.05)
    }

    pub(super) fn frame_step(&self) -> Duration {
        self.timing.frame_step()
    }

    /// 每循环一拍调用（面板开着时）：快照变了/hover 变了/材质调色板变了才重绘（静置零绘制）。
    /// 收起动画期间 `open` 已是 false 但窗还可见，照样推进动画；刚 show/重建后
    /// 有一帧必须要画（`paint_pending`），不等快照序号变化。
    /// 返回 true = 这一拍画了（调用方据此别让 Dock 长睡，面板跟手优先）。
    pub(super) fn tick(
        &mut self,
        te: &TextEngine,
        pal: &Palette,
        blur: f32,
        frost: f32,
        cfg: &Config,
        palette_dirty: bool,
    ) -> bool {
        use minicard_cards::audiopanel as ap;
        if !self.open && self.anim.is_none() {
            self.last_tick = Instant::now();
            return false;
        }
        let now = Instant::now();
        // 白纱补间/主题/强调色/文字色改了 Palette：可见（含正在收起淡出）的面板内容层
        // 必须按新 pal.veil / 墨色重绘，不能只换合成器底层而让上层 veil 停旧 α。
        let mut dirty = panel_content_palette_dirty(palette_dirty, self.open, self.anim.is_some());
        let dt = self.last_tick.elapsed().as_secs_f32();
        self.last_tick = now;
        if self.open {
            // 拖动期间被 30ms 节流吞掉的中间值：指针停住也要补发最后一次，系统音量才会跟上手柄。
            if self.dragging
                && (self.last_sent_volume - self.drag_value).abs() > 0.001
                && now.duration_since(self.last_send) >= Duration::from_millis(30)
            {
                self.send_volume(self.drag_value, false);
            }
            let snap = sys_snapshot().unwrap_or_default();
            if snap.seq != self.last_seq {
                self.last_seq = snap.seq;
                self.snap = Some(snap.clone());
                self.relayout(&snap, blur, cfg);
                dirty = true;
            }
            // 乐观值的收口：只有「发送之后到的更新快照」且已经等于目标（或明确报错/超时）
            // 才撤掉覆盖；旧快照恰好等于目标不能当作确认，否则会先闪回旧值再跳到新值。
            if let Some(pending) = self.pending_volume {
                let fresh = self.last_seq > self.last_send_seq;
                let snap_ref = self.snap.as_ref();
                if !self.dragging {
                    let confirmed = fresh
                        && snap_ref
                            .and_then(|s| s.audio.volume)
                            .is_some_and(|a| (a - pending).abs() <= 0.02);
                    let failed = fresh && snap_ref.is_some_and(|s| s.last_error.is_some());
                    if confirmed
                        || failed
                        || now.duration_since(self.last_send) > Duration::from_secs(1)
                    {
                        self.pending_volume = None;
                        dirty = true;
                    }
                }
            }
            if let Some((want_muted, sent_seq, sent_at)) = self.pending_mute {
                let fresh = self.last_seq > sent_seq;
                let snap_ref = self.snap.as_ref();
                let confirmed = fresh && snap_ref.is_some_and(|s| s.audio.muted == want_muted);
                let failed = fresh && snap_ref.is_some_and(|s| s.last_error.is_some());
                if confirmed || failed || now.duration_since(sent_at) > Duration::from_secs(1) {
                    self.pending_mute = None;
                    dirty = true;
                }
            }
            // 滚动动画：目标由滚轮/翻页改，显示值逐帧趋近（拖滚动条时直接跟手，不走动画）
            self.scroll_target = self.scroll_target.clamp(0.0, self.layout.scroll_max);
            if self.sb_drag.is_none() && (self.scroll - self.scroll_target).abs() > 0.05 {
                let next = minicard_cards::audiopanel::scroll_approach(
                    self.scroll,
                    self.scroll_target,
                    dt,
                );
                if (next - self.scroll).abs() > 0.01 {
                    self.scroll = next;
                    let lay = minicard_cards::audiopanel::Layout::compute(&snap.audio, self.scroll);
                    self.scroll = lay.scroll;
                    self.layout = lay;
                    dirty = true;
                }
            } else if self.sb_drag.is_none() {
                self.scroll = self.scroll_target;
            }
            if !snap.audio.endpoints_loaded && !self.devices_refresh_sent {
                self.devices_refresh_sent = true;
                let _ = sys_with(|h| h.refresh_devices());
            }
            // pending 收口：目标已成默认 / 超时 6s / 出错（错误文案由快照带）
            if let Some((is_input, idx, id, since)) = self.pending.clone() {
                let list = if is_input {
                    &snap.audio.inputs
                } else {
                    &snap.audio.outputs
                };
                let done = list
                    .get(idx)
                    .map(|e| e.is_default && &e.id == &id)
                    .unwrap_or(false);
                if done || since.elapsed() > Duration::from_secs(6) || snap.last_error.is_some() {
                    self.pending = None;
                    dirty = true;
                }
            }
            // hover 轮询（静止时鼠标不动也要在设备切换后刷新格子高亮位置；
            // 滚动条拖动中手柄保持高亮，不按光标位置改）
            if self.sb_drag.is_some() {
                if self.hover != ap::Hover::Scrollbar {
                    self.hover = ap::Hover::Scrollbar;
                    dirty = true;
                }
            } else if let Some((x, y)) = self.cursor_logical() {
                let h = self.layout.hover_at(x, y);
                if h != self.hover {
                    self.hover = h;
                    dirty = true;
                }
            }
            if self.paint_pending {
                dirty = true;
            }
        }
        // 开合动画每拍推进：σ×雾度与当前霜白强度由 anim_step 合并成一次背板更新。
        // 静止时的 σ/m 由主循环补间段统一写入并同步下面两个缓存，这里不再重复写。
        // 收起途中不碰快照/布局，relayout 只会在开合动画落定后原地改高，不在收起中途抢焦点/换窗。
        if self.anim.is_some() {
            self.anim_step(now, blur, frost, cfg.dock.z);
        }
        // 开场动画结束后再处理动画期延后的「设备列表刚到、面板需变高」：
        // 此时从完整缩放置回恒等不会被打断，重排后保持底边贴条顶。
        if self.open && self.anim.is_none() && self.relayout_deferred {
            if let Some(snap) = self.snap.clone() {
                self.relayout(&snap, blur, cfg);
                dirty = true;
            }
        }
        let visible = self.open || self.anim.is_some();
        if dirty && visible {
            self.paint(te, pal);
            self.paint_pending = false;
        }
        dirty && visible
    }

    /// 光标 → 窗内逻辑坐标（物理差 / DPI 比例）。
    pub(super) fn cursor_logical(&self) -> Option<(f32, f32)> {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return None;
            }
            let s = self.scale();
            Some(((pt.x - self.x_px) as f32 / s, (pt.y - self.y_px) as f32 / s))
        }
    }

    pub(super) fn on_down(&mut self, x: f32, y: f32) {
        use minicard_cards::audiopanel as ap;
        // 静音钮先判（与 Layout::hover_at 同序）：钮与滑条带在右缘外交叠，
        // 先判滑条会把「点钮静音」吃成「拉满音量」（2026-12-16 用户实报钮没反应）。
        if self.layout.mute_at(x, y) {
            // 以「当前画出来的态」（含尚未确认的乐观态）取反：快速连点两下能立刻翻回去，
            // 而不是两次都读旧快照、连发同一个 true。
            let muted = self
                .pending_mute
                .map(|(m, _, _)| m)
                .unwrap_or_else(|| self.snap.as_ref().map(|s| s.audio.muted).unwrap_or(false));
            let want = !muted;
            self.pending_mute = Some((want, self.last_seq, Instant::now()));
            let _ = sys_with(|h| h.set_muted(want));
            return;
        }
        if let Some(v) = self.layout.slider_value_at(x, y) {
            self.dragging = true;
            self.drag_value = v;
            self.send_volume(v, true);
            APANEL_CAPTURED.store(true, Ordering::Relaxed);
            return;
        }
        if self.layout.settings_at(x, y) {
            // 降级兜底：系统声音设置页（launch 是带参 ShellExecute 的现成路）
            if let Err(e) = crate::appwin::launch("ms-settings:sound", "") {
                minicard_shell::mlog!("打开系统声音设置失败: {e}");
            }
            return;
        }
        // 滚动条：手柄按下开始拖动（捕获跟手）；轨道点击翻页（目标动画过去）
        if let Some(hit) = self.layout.scrollbar_at(x, y) {
            self.hover = ap::Hover::Scrollbar;
            match hit {
                ap::ScrollbarHit::Thumb => {
                    // 基点用当前显示值而非目标值：滚动动画在途时按下，
                    // 手柄可视位置 = scroll 处而不是 target 处，按 target 起步第一下就跳变
                    self.sb_drag = Some((y, self.scroll));
                    APANEL_CAPTURED.store(true, Ordering::Relaxed);
                }
                ap::ScrollbarHit::PageUp => {
                    let page = (self.layout.list_view.bottom - self.layout.list_view.top) * 0.9;
                    self.scroll_target =
                        (self.scroll_target - page).clamp(0.0, self.layout.scroll_max);
                }
                ap::ScrollbarHit::PageDown => {
                    let page = (self.layout.list_view.bottom - self.layout.list_view.top) * 0.9;
                    self.scroll_target =
                        (self.scroll_target + page).clamp(0.0, self.layout.scroll_max);
                }
            }
            return;
        }
        if let ap::Hover::Row { is_input, idx } = self.layout.hover_at(x, y) {
            self.switch_to(is_input, idx);
        }
    }

    pub(super) fn switch_to(&mut self, is_input: bool, idx: usize) {
        let Some(snap) = &self.snap else { return };
        if !snap.audio.switch_supported {
            return;
        }
        let list = if is_input {
            &snap.audio.inputs
        } else {
            &snap.audio.outputs
        };
        let Some(ep) = list.get(idx) else { return };
        if ep.is_default {
            return;
        }
        if self
            .pending
            .as_ref()
            .map(|(_, _, id, _)| id == &ep.id)
            .unwrap_or(false)
        {
            return;
        }
        self.pending = Some((is_input, idx, ep.id.clone(), Instant::now()));
        let id = ep.id.clone();
        let _ = sys_with(|h| h.set_default(&id, is_input));
    }

    pub(super) fn on_move(&mut self, x: f32, y: f32) {
        // 滚动条拖动：无极跟手（当前值与目标同步、跳过趋近动画），
        // 按手柄行程比例连续换算（scrollbar_drag_scroll，与绘制端手柄位置互逆）
        if let Some((y0, scroll0)) = self.sb_drag {
            let lv = self.layout.list_view;
            let vh = lv.bottom - lv.top;
            let th_h = self
                .layout
                .scroll_thumb
                .map(|t| t.bottom - t.top)
                .unwrap_or(vh);
            let v = minicard_cards::audiopanel::scrollbar_drag_scroll(
                scroll0,
                y0,
                y,
                self.layout.scroll_max,
                vh,
                th_h,
            );
            self.scroll_target = v;
            self.scroll = self.scroll_target;
            if let Some(snap) = self.snap.clone() {
                let lay = minicard_cards::audiopanel::Layout::compute(&snap.audio, self.scroll);
                self.scroll = lay.scroll;
                self.scroll_target = lay.scroll;
                self.layout = lay;
            }
            return;
        }
        if !self.dragging {
            return;
        }
        // 拖动只认横坐标：指针纵向飘出轨道带（或拖出窗口左右）时继续跟手/钳位，
        // 不再用「点击命中带」把拖动卡在半路。
        let v = self.layout.slider_value_at_x(x);
        self.drag_value = v;
        self.send_volume(v, false);
    }

    pub(super) fn on_up(&mut self) {
        self.sb_drag = None;
        if self.dragging {
            self.dragging = false;
            // 松手落定值再写一次（节流可能吞了拖动尾巴）；失败时 worker 回读实际值，
            // 面板按快照画，自然回弹并带错误提示——不假装成功。
            self.send_volume(self.drag_value, true);
        }
        APANEL_CAPTURED.store(false, Ordering::Relaxed);
    }

    pub(super) fn on_wheel(&mut self, delta: i32) {
        // 滚轮只滚列表（V1 不做滚轮调音量）；只改目标，显示值由 tick 平滑趋近
        let step = if delta > 0 { -90.0 } else { 90.0 };
        self.scroll_target = (self.scroll_target + step).clamp(0.0, self.layout.scroll_max);
    }
}
