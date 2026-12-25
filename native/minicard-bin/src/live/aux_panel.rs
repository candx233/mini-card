use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// 网络 / 电量页面：与音频面板同源的独立弹层窗口（布局/绘制在 netpanel / powerpanel）。
// 两页共用一扇常驻隐藏窗（同一时刻只会开一页）：点 Dock 网络格或电量格打开对应页，
// 与音频面板/通知面板三方互斥；Esc、失焦、再点本格或点 Dock 其它位置收起并归还焦点。
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AuxKind {
    Network,
    Battery,
}

impl AuxKind {
    pub(super) fn code(self) -> u8 {
        match self {
            AuxKind::Network => 1,
            AuxKind::Battery => 2,
        }
    }

    pub(super) fn width(self) -> f32 {
        match self {
            AuxKind::Network => minicard_cards::netpanel::PANEL_W,
            AuxKind::Battery => minicard_cards::powerpanel::PANEL_W,
        }
    }
}

pub(super) enum AuxLayout {
    Net(minicard_cards::netpanel::Layout),
    Power,
}

pub(super) static AUX_HWND: AtomicIsize = AtomicIsize::new(0);
/// 当前打开的是哪一页：0 无 / 1 网络 / 2 电量（wndproc 只需知道是不是自己这扇窗）。
pub(super) static AUX_OPEN_KIND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// 网络页滚动条拖动中（捕获中）：wndproc 据此把 MOVE 转发成 AuxMove。
pub(super) static AUX_CAPTURED: AtomicBool = AtomicBool::new(false);

#[allow(clippy::too_many_arguments)]
pub(super) fn aux_create(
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
    // 与音频面板完全相同的窗样式：可激活、NOREDIRECTIONBITMAP；创建时不绑定层级，
    // 显示/热载时四个弹层统一按 cfg.dock.z（apply_overlay_z）决定置顶或桌面层。
    create_overlay_window(&OverlayWindowSpec {
        cls,
        hinst,
        title: "MiniCardLive · DockStatusPanel",
        ex_style: WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
        x,
        y,
        w,
        h,
        dpi_sys,
        radius_dip: minicard_cards::netpanel::RADIUS,
        material: BackdropMaterial::from_theme(cfg.settings.theme, blur, frost),
    })
}

pub(super) struct AuxPanel {
    pub(super) kind: AuxKind,
    pub(super) hwnd: HWND,
    pub(super) gfx: Option<Gfx>,
    pub(super) cls: PCWSTR,
    pub(super) hinst: windows::Win32::Foundation::HMODULE,
    pub(super) dpi: f32,
    /// 当前**显示**的逻辑高度（物理窗高 = round(h·dpi/96)；页面/数据补间逐帧更新它）
    pub(super) h: f32,
    /// 当前窗口物理尺寸（与 Gfx 同步；原地 resize 只在像素尺寸真的变了时做）
    pub(super) w_px: i32,
    pub(super) h_px: i32,
    pub(super) x_px: i32,
    pub(super) y_px: i32,
    pub(super) open: bool,
    pub(super) prev_fg: isize,
    /// 网络列表滚动：显示值/目标/拖动基点（与音频面板同一套趋近与跟手公式）
    pub(super) scroll: f32,
    pub(super) scroll_target: f32,
    pub(super) sb_drag: Option<(f32, f32)>,
    pub(super) last_tick: Instant,
    pub(super) hover: minicard_cards::netpanel::Hover,
    /// 正在连接的目标 Wi-Fi：(SSID, 发起时快照序号, 发起时刻)。成功/失败/超时后清掉
    pub(super) pending_wifi: Option<(String, u64, Instant)>,
    /// 已发「断开」，等快照落定：(SSID, 发起时刻)
    pub(super) pending_disconnect: Option<(String, Instant)>,
    /// 密码视图**活动**输入态（Some = 目标为密码页、可接受键盘/光标闪烁；明文只在内存，收起/提交/返回即释放）
    pub(super) password: Option<minicard_cards::netpanel::PasswordEdit>,
    /// 密码视图对应的目标网络（连接方式/认证算法从快照拷贝，提交时一起发给 worker）
    pub(super) password_target: Option<minicard_core::sysstatus::WifiNetwork>,
    /// 返回/提交后仍在向右滑出的密码页显示快照（活动输入已丢弃；滑出动画结束即释放）
    pub(super) form_ghost: Option<minicard_cards::netpanel::PasswordEdit>,
    /// 进入密码页前的列表滚动位置 `(scroll, scroll_target)`：返回/提交后恢复
    pub(super) scroll_saved: Option<(f32, f32)>,
    /// 已发「刷新扫描」，短暂显示「刷新中…」
    pub(super) refresh_sent: Option<Instant>,
    /// 密码输入光标闪烁状态
    pub(super) caret_on: bool,
    pub(super) caret_at: Instant,
    pub(super) last_seq: u64,
    /// 目标页布局：Network = 列表布局（目标 List）或密码页布局（目标 Password）；Battery = Power
    pub(super) layout: AuxLayout,
    /// Network 专用：列表页的最新自适应布局（即使当前目标为密码页也持续跟随 wifi/滚动更新）
    pub(super) list_layout: minicard_cards::netpanel::Layout,
    /// Network 专用：列表 ↔ 密码 的分页状态机（0 列表在位 … 1 密码页在位）
    pub(super) pager: minicard_cards::netpanel::Pager,
    /// Network 专用：当前分页这一段起步时的显示逻辑高度（折返连续性的起点）
    pub(super) page_from_h: f32,
    /// Network 专用：列表数据自身变化导致高度变化时的 160ms ease-out 补间
    pub(super) height_tw: minicard_cards::netpanel::HeightTween,
    pub(super) snap: Option<minicard_core::sysstatus::SysSnapshot>,
    pub(super) anim: Option<PanelAnim>,
    pub(super) pop_last: (f32, f32),
    pub(super) anchor: (f32, f32),
    pub(super) fog_k: f32,
    pub(super) last_sigma: f32,
    pub(super) relayout_deferred: bool,
    pub(super) paint_pending: bool,
    pub(super) timing: DisplayTiming,
    /// 当前统一锚点投放（Dock 实时槽位；改高度时用它保持底边固定）
    pub(super) place: Option<OverlayPlace>,
    /// 是否已经按最终矩形建过窗（首次 show 走 rebuild；之后只在原地搬运/Gfx::resize，不重建 HWND）
    pub(super) built: bool,
}

impl AuxPanel {
    pub(super) fn spawn(
        cls: PCWSTR,
        hinst: windows::Win32::Foundation::HMODULE,
        cfg: &Config,
        blur: f32,
        frost: f32,
        dpi_sys: f32,
    ) -> Result<Self> {
        use minicard_cards::netpanel;
        let lay0 =
            netpanel::Layout::compute(&minicard_core::sysstatus::WifiState::default(), 0.0, false);
        let h0 = lay0.h;
        let s0 = dpi_sys / 96.0;
        let pw = (netpanel::PANEL_W * s0).round() as i32;
        let ph = (h0 * s0).round() as i32;
        let (hwnd, gfx, dpi) = aux_create(cls, hinst, cfg, blur, frost, 0, 0, pw, ph, dpi_sys)?;
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        Ok(Self {
            kind: AuxKind::Network,
            hwnd,
            gfx: Some(gfx),
            cls,
            hinst,
            dpi,
            h: h0,
            w_px: pw,
            h_px: ph,
            x_px: 0,
            y_px: 0,
            open: false,
            prev_fg: 0,
            scroll: 0.0,
            scroll_target: 0.0,
            sb_drag: None,
            last_tick: Instant::now(),
            hover: netpanel::Hover::None,
            pending_wifi: None,
            pending_disconnect: None,
            password: None,
            password_target: None,
            form_ghost: None,
            scroll_saved: None,
            refresh_sent: None,
            caret_on: true,
            caret_at: Instant::now(),
            last_seq: 0,
            layout: AuxLayout::Net(lay0.clone()),
            list_layout: lay0,
            pager: netpanel::Pager::new(),
            page_from_h: h0,
            height_tw: netpanel::HeightTween::new(h0),
            snap: None,
            anim: None,
            pop_last: (1.0, 1.0),
            anchor: (netpanel::PANEL_W - 6.0, h0),
            fog_k: 1.0,
            last_sigma: blur,
            relayout_deferred: false,
            paint_pending: false,
            timing: crate::display::detect(hwnd),
            place: None,
            built: false,
        })
    }

    pub(super) fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    /// 当前物理窗高对应的显示逻辑高度（按设备像素取整后的真实落地值）。
    pub(super) fn displayed_h(&self) -> f32 {
        self.h_px as f32 * 96.0 / self.dpi.max(1.0)
    }

    /// 目标页布局高度：列表页 = 自适应列表高；密码页 = 固定 FORM_H；电量页 = 108。
    pub(super) fn target_page_h(&self) -> f32 {
        match self.kind {
            AuxKind::Battery => minicard_cards::powerpanel::PANEL_H,
            AuxKind::Network => match self.pager.target() {
                minicard_cards::netpanel::Page::List => self.list_layout.h,
                minicard_cards::netpanel::Page::Password => minicard_cards::netpanel::FORM_H,
            },
        }
    }

    /// 整窗新建到最终 rect（首次显示 / 换屏 DPI 变化专用）：新窗出生即最终位置/尺寸。
    /// 不碰逻辑状态（打开页、密码输入、滚动、pager 进度由调用方保留）。
    pub(super) fn rebuild(
        &mut self,
        rect: OverlayRect,
        place: OverlayPlace,
        cfg: &Config,
        blur: f32,
        frost: f32,
    ) -> bool {
        let Ok((hwnd, gfx, dpi)) = aux_create(
            self.cls, self.hinst, cfg, blur, frost, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("状态面板：重建窗口失败，保留旧窗");
            return false;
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
        self.anchor = rect.anchor;
        self.built = true;
        self.last_sigma = blur;
        self.fog_k = 1.0;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.timing = crate::display::detect(self.hwnd);
        self.sb_drag = None;
        self.hover = minicard_cards::netpanel::Hover::None;
        self.relayout_deferred = false;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        true
    }

    /// 已建好的窗口原地搬到新矩形：`SetWindowPos` 改外框（保持底边/布局）→ 尺寸真的变了才
    /// `Gfx::resize` 原地调整交换链缓冲、D2D 目标、合成 surface 与圆角裁剪。
    /// 不销毁 HWND、不建新 Gfx、不重排/重建内容；逻辑状态原样保留。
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
            "状态面板原地",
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
        if aux_trace() {
            minicard_shell::mlog!(
                "overlay trace: aux {:?} {source} hwnd={:?} rect=({},{},{}×{}) h={logical_h:.2} size_changed={size_changed}",
                self.kind, self.hwnd.0, rect.x, rect.y, rect.w, rect.h
            );
        }
    }

    /// 按当前 `place` 把窗口调到显示高度 `new_h`（原地；用于分页/数据高度补间逐帧）。
    pub(super) fn apply_height_now(&mut self, new_h: f32, source: &str) -> bool {
        let Some(place) = self.place else {
            self.h = new_h;
            return false;
        };
        if !self.built || (self.dpi - place.dpi).abs() > 0.01 {
            self.h = new_h;
            return false;
        }
        let rect = place.rect(self.kind.width(), new_h);
        self.apply_geometry(rect, new_h, source);
        true
    }

    /// Dock 实时跟随（主循环每拍、tick 之前调）：开着或仍在收起动画中的都按统一锚点移动；
    /// 只 `SWP_NOSIZE` 搬窗并同步弹入锚点，不重画内容、不动焦点。锚点消失 → 正常收起（归焦点）。
    pub(super) fn follow(&mut self, place: Option<OverlayPlace>) {
        if !self.open && self.anim.is_none() {
            return;
        }
        let Some(place) = place else {
            self.hide();
            return;
        };
        self.place = Some(place);
        let rect = place.rect(self.kind.width(), self.h);
        let moved = move_overlay_nosize(self.hwnd, rect, self.x_px, self.y_px);
        if moved {
            self.x_px = rect.x;
            self.y_px = rect.y;
        }
        self.anchor = rect.anchor;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if moved && overlay_trace() {
            minicard_shell::mlog!(
                "overlay trace: aux {:?} follow hwnd={:?} -> ({},{}) h={:.2} anchor=({:.2},{:.2})",
                self.kind,
                self.hwnd.0,
                rect.x,
                rect.y,
                self.h,
                self.anchor.0,
                self.anchor.1
            );
        }
    }

    /// 页面/数据动画在途时换屏：先让**目标页**精确落位（保留打开页/密码输入/滚动位置，不重播开合），
    /// 再重建一次 Gfx 到新 DPI 的最终矩形。开合弹入/收起动画（`PanelAnim`）保持原进度继续。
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
        if self.kind == AuxKind::Network {
            // 页面切换若在途：直接让逻辑目标页落位（目标页 = 用户已选定的页，不丢密码输入态）。
            // `finish` 把位置精确落到当前 leg 的目标；不重播打开/分页动画。
            if self.pager.is_animating() {
                self.pager.finish();
            }
            // 滑出用的旧密码页快照不再需要：落位后只剩目标页（目标 Password 时活动密码仍在 password）
            self.form_ghost = None;
            // 用当前快照重算目标页布局（新工作区/新 DPI 下的最终布局）
            if let Some(snap) = self.snap.clone() {
                self.relayout(&snap, blur, cfg);
            }
            // 直接落在最终高度（不走数据补间；尺寸变化由下面的原地 resize/重建一次完成）
            let target_h = self.target_page_h();
            self.layout = AuxLayout::Net(match self.pager.target() {
                minicard_cards::netpanel::Page::List => self.list_layout.clone(),
                minicard_cards::netpanel::Page::Password => match self.snap.as_ref() {
                    Some(s) => minicard_cards::netpanel::Layout::compute(&s.wifi, 0.0, true),
                    None => minicard_cards::netpanel::Layout::compute(
                        &minicard_core::sysstatus::WifiState::default(),
                        0.0,
                        true,
                    ),
                },
            });
            self.h = target_h;
            self.height_tw.snap(target_h);
        } else {
            self.layout = AuxLayout::Power;
            self.h = minicard_cards::powerpanel::PANEL_H;
            self.height_tw.snap(self.h);
        }
        self.relayout_deferred = false;
        if (place.dpi - self.dpi).abs() <= 0.01 && self.built {
            // 同 DPI（仅换屏/工作区变化）：不重建 Gfx，原地应用最终矩形即可
            self.place = Some(place);
            let rect = place.rect(self.kind.width(), self.h);
            self.apply_geometry(rect, self.h, "display");
            return;
        }
        let rect = place.rect(self.kind.width(), self.h);
        self.recreate_for_dpi_rect(rect, place, cfg, blur, frost, now);
    }

    /// 真正的一次性 DPI 重建：新 Gfx 在新 DPI 的最终矩形上，保留逻辑态与开合动画进度。
    pub(super) fn recreate_for_dpi_rect(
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
        let old_anim = self.anim.clone();
        let old_hwnd = self.hwnd.0;
        let Ok((hwnd, gfx, dpi)) = aux_create(
            self.cls, self.hinst, cfg, blur, frost, rect.x, rect.y, rect.w, rect.h, place.dpi,
        ) else {
            minicard_shell::mlog!("状态面板：DPI 变化重建失败，保留旧窗");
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
        self.anchor = rect.anchor;
        self.built = true;
        self.timing = crate::display::detect(self.hwnd);
        self.sb_drag = None;
        self.pop_last = (1.0, 1.0);
        self.paint_pending = true;
        self.relayout_deferred = false;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        AUX_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        self.anim = old_anim;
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
            self.sync_aux_pop(scale, alpha);
        } else {
            self.last_sigma = blur;
            self.fog_k = 1.0;
        }
        minicard_shell::mlog!(
            "状态面板：DPI/换屏重建 {:?} hwnd={:?} → {:?} rect=({},{},{}×{}) dpi={} 保留 open={} pager_target={:?} pos={:.2}",
            self.kind, old_hwnd, self.hwnd.0, rect.x, rect.y, rect.w, rect.h, self.dpi, self.open,
            self.pager.target(), self.pager.position()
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

    /// 按新快照重算布局并更新目标高度：
    /// * 目标为密码页：窗口高固定 FORM_H，不随 wifi 数据变化；
    /// * 目标为列表页：数据变化导致高度变化时启动 160ms ease-out 高度补间（原地 resize）；
    /// * 开合弹入/收起动画期间不做 resize，记 `relayout_deferred`，落定后 tick 补做；
    /// * 页面切换动画期间高度由 Pager 的同一条 leg 驱动（tick 里做），这里只更新目标布局。
    pub(super) fn relayout(
        &mut self,
        snap: &minicard_core::sysstatus::SysSnapshot,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        match self.kind {
            AuxKind::Battery => {
                self.layout = AuxLayout::Power;
                let desired = minicard_cards::powerpanel::PANEL_H;
                if (desired - self.h).abs() >= 0.5 && self.open && self.anim.is_none() {
                    self.height_tw.retarget(desired, netpanel::DATA_HEIGHT_MS);
                } else if !self.height_tw.animating() {
                    self.h = desired;
                    self.height_tw.snap(desired);
                }
            }
            AuxKind::Network => {
                let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
                self.scroll = list.scroll;
                self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
                self.list_layout = list;
                let target = self.pager.target();
                self.layout = AuxLayout::Net(match target {
                    Page::List => self.list_layout.clone(),
                    Page::Password => netpanel::Layout::compute(&snap.wifi, 0.0, true),
                });
                let desired = match target {
                    Page::List => self.list_layout.h,
                    Page::Password => netpanel::FORM_H,
                };
                self.relayout_deferred = false;
                if !self.open {
                    self.h = desired;
                    self.height_tw.snap(desired);
                    return;
                }
                // 页面切换动画在途：高度由 tick 的 page_height_at 驱动，目标页高取最新布局
                if self.pager.is_animating() {
                    self.height_tw.snap(self.h);
                    return;
                }
                // 开合弹入/收起动画期间沿用推迟策略，等开合结束再补做（避免打断合成变换）
                if self.anim.is_some() && (desired - self.h).abs() >= 0.5 {
                    self.relayout_deferred = true;
                    return;
                }
                if self.height_tw.animating() {
                    if (self.height_tw.target() - desired).abs() < 0.01 {
                        return; // 正在追同一个目标：不重启补间
                    }
                } else if (desired - self.h).abs() < 0.5 {
                    self.h = desired;
                    self.height_tw.snap(desired);
                    return;
                }
                // 从当前显示高度出发平滑追到新目标（同目标不重复起播；半途改目标连续折返）
                self.height_tw.retarget(desired, netpanel::DATA_HEIGHT_MS);
            }
        }
    }

    /// 打开指定页：按统一锚点投放（当前 Dock 帧的对应状态格中线/条顶 + 工作区夹紧），
    /// 首次显示整窗新建在最终 rect，之后复用同一 HWND/Gfx 原地摆放/resize。
    /// 弹出动画/玻璃起雾与音频面板同一条曲线；与通知/音频面板互斥由调用方保证。
    pub(super) fn show(
        &mut self,
        kind: AuxKind,
        place: OverlayPlace,
        cfg: &Config,
        blur: f32,
        frost: f32,
    ) {
        use minicard_cards::netpanel;
        sys_init();
        self.kind = kind;
        // 打开即取新鲜数据：网络页发 Wi-Fi 扫描 + 立刻重采网络/电量；电量页立刻重采一次电量
        let before_seq = sys_snapshot().map(|s| s.seq).unwrap_or(0);
        let _ = sys_with(|h| {
            h.refresh_net_power();
            if kind == AuxKind::Network {
                h.refresh_wifi();
            }
        });
        let wait_until = Instant::now() + Duration::from_millis(140);
        let snap = loop {
            let s = sys_snapshot().unwrap_or_default();
            let ready = match kind {
                AuxKind::Network => {
                    s.wifi.loaded && (s.seq != before_seq || Instant::now() >= wait_until)
                }
                AuxKind::Battery => s.seq != before_seq,
            };
            if ready || Instant::now() >= wait_until {
                break s;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        self.snap = Some(snap.clone());
        self.last_seq = snap.seq;
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.sb_drag = None;
        self.pending_wifi = None;
        self.pending_disconnect = None;
        self.password = None;
        self.password_target = None;
        self.form_ghost = None;
        self.scroll_saved = None;
        self.refresh_sent = None;
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.hover = netpanel::Hover::None;
        self.pager.reset();
        self.relayout_deferred = false;
        // 每次打开从列表页开始（电量页则是固定 Power 布局）
        let shown_h = match kind {
            AuxKind::Network => {
                let list = netpanel::Layout::compute(&snap.wifi, 0.0, false);
                self.list_layout = list.clone();
                self.layout = AuxLayout::Net(list.clone());
                self.page_from_h = list.h;
                self.height_tw.snap(list.h);
                list.h
            }
            AuxKind::Battery => {
                self.layout = AuxLayout::Power;
                self.h = minicard_cards::powerpanel::PANEL_H;
                self.page_from_h = self.h;
                self.height_tw.snap(self.h);
                self.h
            }
        };
        self.h = shown_h;
        let rect = place.rect(kind.width(), shown_h);
        self.place = Some(place);
        self.anchor = rect.anchor;
        // 起点进度/透明度（必须在可能的整窗重建前读）：隐藏 = 0/0.18；收起途中反向 = 当前值；已开着 = 1/1
        let now = Instant::now();
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (cur, alpha_from) = panel_open_pose(was_visible, self.anim.as_ref(), now);
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        if fg != AUX_HWND.load(Ordering::Relaxed) && fg != APANEL_HWND.load(Ordering::Relaxed) {
            self.prev_fg = fg;
        }
        let need_rebuild = !self.built || (self.dpi - place.dpi).abs() > 0.01;
        if need_rebuild {
            if !self.rebuild(rect, place, cfg, blur, frost) {
                return;
            }
            self.pop_last = (1.0, 1.0);
            self.anchor = rect.anchor;
        } else {
            self.apply_geometry(rect, shown_h, "show");
        }
        // 开合动画：先锁步落到起位再 ShowWindow；新开时玻璃 σ 归零起雾
        if cur < 0.999 {
            self.anim = Some(PanelAnim {
                t0: now,
                from: cur,
                to: 1.0,
                secs: panel_secs(cur, 1.0),
                alpha_from,
                anchored: false,
            });
            self.sync_aux_pop(panel_scale(cur), alpha_from);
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
        // 显示/激活后统一按 cfg.dock.z 定位层级，并在桌面层下确认焦点仍在面板上
        activate_panel_on_layer(self.hwnd, cfg.dock.z);
        self.open = true;
        self.paint_pending = true;
        AUX_OPEN_KIND.store(kind.code(), Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        // 验收取证（仅设了环境变量时）：从打开起逐帧读回 BGRA 序列（配 --exit-after 收尾）
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Ok(dir) = std::env::var("MC_AUX_DUMP_SEQ") {
            if self.gfx.as_ref().is_some_and(|g| g.dump_seq.is_none()) {
                let p = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&p).ok();
                let n = std::env::var("MC_AUX_DUMP_SEQ_N")
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(260);
                if let Some(g) = self.gfx.as_mut() {
                    g.dump_seq = Some(p);
                    g.dump_seq_idx.set(0);
                    g.dump_seq_left.set(n);
                }
                minicard_shell::mlog!("状态面板：逐帧读回已开启（{n} 帧）");
            }
        }
        minicard_shell::mlog!(
            "状态面板：打开{} hwnd={:?} rect=({},{},{}×{}) h={shown_h:.1} dpi={} 重建={} 层级={:?}",
            if kind == AuxKind::Network {
                "网络页"
            } else {
                "电量页"
            },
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

    pub(super) fn hide(&mut self) {
        self.close(true);
    }

    pub(super) fn hide_on_focus_lost(&mut self) {
        self.close(false);
    }

    /// 沉浸让位：开着或正在收起动画中都立即藏窗，避免网络/电量页悬浮在游戏上。
    pub(super) fn dismiss_now(&mut self) {
        let was_visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let was = self.open || self.anim.is_some() || was_visible;
        if self.open {
            self.close(false);
        }
        self.open = false;
        self.anim = None;
        AUX_OPEN_KIND.store(0, Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
        if was_visible || was {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was {
            self.paint_pending = false;
            minicard_shell::mlog!(
                "状态面板：沉浸让位立即收起{}",
                if self.kind == AuxKind::Network {
                    "网络页"
                } else {
                    "电量页"
                }
            );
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
        self.sb_drag = None;
        self.pending_wifi = None;
        self.pending_disconnect = None;
        self.password = None;
        self.password_target = None;
        self.form_ghost = None;
        self.scroll_saved = None;
        self.refresh_sent = None;
        self.relayout_deferred = false;
        self.pager.reset();
        self.height_tw.snap(self.h);
        AUX_OPEN_KIND.store(0, Ordering::Relaxed);
        AUX_CAPTURED.store(false, Ordering::Relaxed);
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
        minicard_shell::mlog!(
            "状态面板：收起{}",
            if self.kind == AuxKind::Network {
                "网络页"
            } else {
                "电量页"
            }
        );
    }

    pub(super) fn ui_state(&self) -> minicard_cards::netpanel::Ui {
        let disconnecting = self.pending_disconnect.as_ref().is_some_and(|(ssid, _)| {
            self.snap.as_ref().is_some_and(|s| {
                let net_hit = matches!(
                    &s.net,
                    minicard_core::sysstatus::NetState::Wifi { ssid: Some(cur) } if cur == ssid
                );
                net_hit
                    || s.wifi
                        .networks
                        .iter()
                        .any(|n| n.connected && &n.ssid == ssid)
            })
        });
        minicard_cards::netpanel::Ui {
            hover: self.hover,
            pending_ssid: self.pending_wifi.as_ref().map(|(s, _, _)| s.clone()),
            disconnecting,
            caret_on: self.caret_on,
            refresh_busy: self
                .refresh_sent
                .is_some_and(|t| t.elapsed() < Duration::from_millis(1500)),
        }
    }

    pub(super) fn paint(&self, te: &TextEngine, pal: &Palette) {
        use minicard_cards::netpanel;
        let Some(g) = &self.gfx else { return };
        let Some(snap) = &self.snap else { return };
        if self.kind == AuxKind::Network {
            let ui = self.ui_state();
            // 密码页要画的内容：活动输入态；返回/提交后滑出动画期间用暂存快照
            let form_edit: Option<&minicard_cards::netpanel::PasswordEdit> =
                self.password.as_ref().or(self.form_ghost.as_ref());
            let form_layout = netpanel::password_layout();
            let (list_dx, form_dx) = self.pager.offsets();
            let view = netpanel::View {
                ui: &ui,
                list: &self.list_layout,
                form: form_edit.map(|e| (&form_layout, e)),
                height: self.h,
                list_dx,
                form_dx,
            };
            let _ = netpanel::paint(g, te, pal, &snap.net, &snap.wifi, &view);
        } else {
            let _ = minicard_cards::powerpanel::paint(g, te, pal, &snap.power);
        }
    }

    pub(super) fn sync_aux_pop(&mut self, scale: f32, alpha: f32) {
        sync_overlay_pop(&self.gfx, self.anchor, &mut self.pop_last, scale, alpha);
    }

    /// 开合动画推进（与 AudioPanel::anim_step 同一口径：到点精确复位 σ 与变换，并按 cfg.dock.z 复套层级）。
    pub(super) fn anim_step(
        &mut self,
        now: Instant,
        blur: f32,
        frost: f32,
        z: minicard_core::config::ZOrder,
    ) {
        let Some(step) = step_panel_anim(&mut self.anim, now) else {
            return;
        };
        // 与音频面板同口径：到点展开帧把雾度直接取精确1.0，σ 与 frost 只提交一次。
        let fog = panel_fog_for_update(step.opening, step.done, step.fog);
        apply_panel_fog(
            &self.gfx,
            &mut self.fog_k,
            &mut self.last_sigma,
            blur,
            fog,
            frost,
        );
        self.sync_aux_pop(step.scale, step.alpha);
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
        self.sync_aux_pop(1.0, 1.0);
        apply_overlay_z(self.hwnd, z);
        minicard_shell::mlog!(
            "状态面板：{}完成{}（层级 {:?}）",
            if step.opening { "展开" } else { "收起" },
            if self.kind == AuxKind::Network {
                "（网络页）"
            } else {
                "（电量页）"
            },
            z
        );
    }

    pub(super) fn wants_frame(&self) -> bool {
        self.anim.is_some()
            || self.kind == AuxKind::Network
                && (self.pager.is_animating()
                    || self.height_tw.animating()
                    || (self.open
                        && ((self.scroll - self.scroll_target).abs() > 0.05
                            || self.password.is_some())))
    }

    pub(super) fn frame_step(&self) -> Duration {
        self.timing.frame_step()
    }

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

    /// 每循环一拍调用：快照变/hover 变/材质调色板变了才重绘；分页与高度补间按显示帧推进；
    /// 高度变化只原地 SetWindowPos + Gfx::resize + 重绘，不重建 HWND。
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
        use minicard_cards::netpanel::{self, Page};
        use minicard_core::sysstatus::NetState;
        if !self.open && self.anim.is_none() {
            self.last_tick = Instant::now();
            return false;
        }
        let now = Instant::now();
        // 可见（含收起淡出）状态下 Palette 变了必须重绘内容层的 veil/墨色，不能只换底层。
        let mut dirty = panel_content_palette_dirty(palette_dirty, self.open, self.anim.is_some());
        let dt_s = self.last_tick.elapsed().as_secs_f32();
        let dt_ms = dt_s * 1000.0;
        self.last_tick = now;

        // ── 分页 / 高度补间推进（只在打开态；关闭/收起中冻结内容，仅跑 pop 收起）────────
        if self.open && self.kind == AuxKind::Network {
            if self.pager.is_animating() {
                self.pager.advance(dt_ms);
                if self.pager.is_animating() {
                    // 高度与水平进度共用同一条 leg 的 ease-out cubic；中点连续、底边固定
                    let target_h = self.target_page_h();
                    let e = self.pager.leg_eased();
                    let new_h = netpanel::page_height_at(self.page_from_h, target_h, e);
                    self.h = new_h;
                    let _ = self.apply_height_now(new_h, "page");
                } else {
                    // 完成帧：目标页在窗内、位移精确 0/±W、高度精确等于目标布局高度
                    let target = self.pager.target();
                    if target == Page::List {
                        self.form_ghost = None;
                    }
                    let target_h = self.target_page_h();
                    self.h = target_h;
                    self.height_tw.snap(target_h);
                    let _ = self.apply_height_now(target_h, "page-done");
                    // 终态精确复位绘制变换（滑动位移/缩放一律归恒等；弹入合成层若已结束也确认为恒等）
                    if let Some(g) = self.gfx.as_ref() {
                        g.reset_transform();
                    }
                    if self.anim.is_none() {
                        self.sync_aux_pop(1.0, 1.0);
                    }
                    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                    if aux_trace() {
                        minicard_shell::mlog!(
                            "状态面板：分页完成 target={:?} h={target_h:.1} hwnd={:?} offsets={:?}",
                            target,
                            self.hwnd.0,
                            self.pager.offsets()
                        );
                    }
                }
                dirty = true;
            } else if self.height_tw.animating() {
                self.height_tw.advance(dt_ms);
                let new_h = self.height_tw.value();
                self.h = new_h;
                let _ = self.apply_height_now(new_h, "data");
                dirty = true;
            }
        }

        if self.open {
            let snap = sys_snapshot().unwrap_or_default();
            if snap.seq != self.last_seq {
                self.last_seq = snap.seq;
                if let Some((target, _, sent_at)) = self.pending_wifi.clone() {
                    let connected = match &snap.net {
                        NetState::Wifi { ssid: Some(cur) } => cur == &target,
                        _ => false,
                    } || snap
                        .wifi
                        .networks
                        .iter()
                        .any(|n| n.connected && n.ssid == target);
                    let failed = snap.wifi.action_error.is_some();
                    if connected
                        || failed
                        || sent_at.elapsed()
                            > Duration::from_secs(
                                minicard_core::sysstatus::WIFI_CONNECT_TIMEOUT_SECS + 1,
                            )
                    {
                        self.pending_wifi = None;
                    }
                }
                if let Some((target, sent_at)) = self.pending_disconnect.clone() {
                    let still = match &snap.net {
                        NetState::Wifi { ssid: Some(cur) } => cur == &target,
                        _ => false,
                    } || snap
                        .wifi
                        .networks
                        .iter()
                        .any(|n| n.connected && n.ssid == target);
                    let failed = snap.wifi.action_error.is_some();
                    if !still || failed || sent_at.elapsed() > Duration::from_secs(6) {
                        self.pending_disconnect = None;
                    }
                }
                self.snap = Some(snap.clone());
                self.relayout(&snap, blur, cfg);
                dirty = true;
            } else if self.pending_wifi.as_ref().is_some_and(|(_, _, t)| {
                t.elapsed()
                    > Duration::from_secs(minicard_core::sysstatus::WIFI_CONNECT_TIMEOUT_SECS + 1)
            }) {
                self.pending_wifi = None;
                dirty = true;
            }
            if self
                .pending_disconnect
                .as_ref()
                .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(6))
            {
                self.pending_disconnect = None;
                dirty = true;
            }
            if self.kind == AuxKind::Network {
                // 「刷新中…」只做短暂状态提示，到点恢复可点
                if self
                    .refresh_sent
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(1500))
                {
                    self.refresh_sent = None;
                    dirty = true;
                }
                // 密码输入光标闪烁（目标为密码页 / 活动密码输入时才走帧节拍）
                if self.password.is_some()
                    && now.duration_since(self.caret_at) >= Duration::from_millis(530)
                {
                    self.caret_at = now;
                    self.caret_on = !self.caret_on;
                    dirty = true;
                }
                // 列表滚动只在目标为列表页且没有页面滑动时进行（密码页冻结滚动；返回/提交恢复原位）
                let on_list = self.pager.target() == Page::List;
                let can_scroll = on_list && !self.pager.is_animating();
                if can_scroll {
                    let smax = self.list_layout.scroll_max;
                    self.scroll_target = self.scroll_target.clamp(0.0, smax);
                    let mut lay_changed = false;
                    if self.sb_drag.is_none() && (self.scroll - self.scroll_target).abs() > 0.05 {
                        let next = ap::scroll_approach(self.scroll, self.scroll_target, dt_s);
                        if (next - self.scroll).abs() > 0.01 {
                            self.scroll = next;
                            if let Some(s) = self.snap.clone() {
                                let lay = netpanel::Layout::compute(&s.wifi, self.scroll, false);
                                self.scroll = lay.scroll;
                                self.list_layout = lay;
                                lay_changed = true;
                            }
                        }
                    } else if self.sb_drag.is_none()
                        && (self.scroll - self.scroll_target).abs() > 0.0
                    {
                        self.scroll = self.scroll_target;
                        if let Some(s) = self.snap.clone() {
                            let lay = netpanel::Layout::compute(&s.wifi, self.scroll, false);
                            self.scroll = lay.scroll;
                            self.list_layout = lay;
                            lay_changed = true;
                        }
                    }
                    if lay_changed {
                        self.layout = AuxLayout::Net(self.list_layout.clone());
                        dirty = true;
                    }
                }
                if self.sb_drag.is_some() {
                    if self.hover != netpanel::Hover::Scrollbar {
                        self.hover = netpanel::Hover::Scrollbar;
                        dirty = true;
                    }
                } else if let Some((x, y)) = self.cursor_logical() {
                    let ui = self.ui_state();
                    let h = match (&self.layout, self.snap.as_ref()) {
                        (AuxLayout::Net(lay), Some(snap)) => lay.hover_at(x, y, &snap.wifi, &ui),
                        _ => netpanel::Hover::None,
                    };
                    if h != self.hover {
                        self.hover = h;
                        dirty = true;
                    }
                }
            }
            if self.paint_pending {
                dirty = true;
            }
        }
        if self.anim.is_some() {
            self.anim_step(now, blur, frost, cfg.dock.z);
        }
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

    pub(super) fn on_down(
        &mut self,
        x: f32,
        y: f32,
        te: &TextEngine,
        pal: &Palette,
        blur: f32,
        cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        use minicard_core::sysstatus::WifiConnectKind;
        if self.kind != AuxKind::Network {
            return;
        }
        let Some(snap) = self.snap.clone() else {
            return;
        };
        // 滑动期间禁用按钮点击（避免点到运动中的控件）；目标页决定命中哪一页的控件
        if self.pager.is_animating() {
            return;
        }
        let editing = self.password.is_some();
        let (hover, sb_hit) = {
            let AuxLayout::Net(lay) = &self.layout else {
                return;
            };
            let ui = self.ui_state();
            (lay.hover_at(x, y, &snap.wifi, &ui), lay.scrollbar_at(x, y))
        };
        // ── 密码视图：只认显示/隐藏、头部返回、连接；点输入框重置光标闪烁 ──
        if editing && self.pager.target() == Page::Password {
            if self.password.is_none() {
                return;
            }
            match hover {
                netpanel::Hover::PasswordReveal => {
                    if let Some(e) = self.password.as_mut() {
                        e.reveal = !e.reveal;
                    }
                    self.caret_at = Instant::now();
                    self.caret_on = true;
                    self.paint(te, pal);
                }
                netpanel::Hover::PasswordBack => self.back_to_list(te, pal, blur, cfg),
                netpanel::Hover::PasswordSubmit => self.submit_password(te, pal, blur, cfg),
                _ => {
                    self.caret_at = Instant::now();
                    self.caret_on = true;
                    self.paint(te, pal);
                }
            }
            return;
        }
        // ── 列表视图（目标为列表页）──
        match hover {
            // 滚动条优先：拖手柄 / 点轨道翻页（连接中也可滚动看其它网络）
            netpanel::Hover::Scrollbar => {
                self.hover = netpanel::Hover::Scrollbar;
                let Some(hit) = sb_hit else { return };
                match hit {
                    netpanel::ScrollbarHit::Thumb => {
                        self.sb_drag = Some((y, self.scroll));
                        AUX_CAPTURED.store(true, Ordering::Relaxed);
                    }
                    netpanel::ScrollbarHit::PageUp | netpanel::ScrollbarHit::PageDown => {
                        let (page, smax) = (
                            (self.list_layout.rows_view.bottom - self.list_layout.rows_view.top)
                                * 0.9,
                            self.list_layout.scroll_max,
                        );
                        let dir = if matches!(hit, netpanel::ScrollbarHit::PageUp) {
                            -1.0
                        } else {
                            1.0
                        };
                        self.scroll_target = (self.scroll_target + dir * page).clamp(0.0, smax);
                    }
                }
            }
            netpanel::Hover::Refresh => {
                if self
                    .refresh_sent
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
                {
                    self.refresh_sent = Some(Instant::now());
                    let _ = sys_with(|h| h.refresh_wifi());
                }
            }
            netpanel::Hover::Disconnect => {
                let Some(n) = snap.wifi.networks.iter().find(|n| n.connected) else {
                    return;
                };
                if self.pending_wifi.is_none() && self.pending_disconnect.is_none() {
                    self.pending_disconnect = Some((n.ssid.clone(), Instant::now()));
                    self.hover = netpanel::Hover::None;
                    let _ = sys_with(|h| h.disconnect_wifi());
                }
            }
            netpanel::Hover::Row(idx) => {
                let Some(n) = snap.wifi.networks.get(idx) else {
                    return;
                };
                let pending = self.pending_wifi.as_ref().map(|(s, _, _)| s.as_str());
                if !netpanel::row_actionable(n, pending) {
                    return;
                }
                match minicard_core::sysstatus::wifi_connect_kind(n.has_profile, n.secured) {
                    WifiConnectKind::NeedPassword => {
                        // 个人认证：进入密码页（企业认证 hover_at 已判不可点）
                        if minicard_core::sysstatus::wifi_password_supported(n.auth) {
                            self.open_password(n.clone(), te, pal, blur, cfg);
                        }
                    }
                    _ => {
                        // 已保存配置的网络用系统返回的 profile 名连接（用户可改名，不一定等于 SSID）；
                        // 拿不到 profile 名时才退回 SSID；开放无配置网络走发现连接。不换页，原地变「连接中…」。
                        let profile = if n.has_profile {
                            Some(n.profile.as_deref().unwrap_or(n.ssid.as_str()))
                        } else {
                            None
                        };
                        self.pending_wifi = Some((n.ssid.clone(), self.last_seq, Instant::now()));
                        self.hover = netpanel::Hover::None;
                        let _ = sys_with(|h| h.connect_wifi(&n.ssid, profile, n.secured));
                    }
                }
            }
            _ => {}
        }
    }

    /// 进入密码页：记下目标网络与进入前列表滚动位置，目标立即切到密码页；
    /// 启动 0→1 分页（列表左滑出、密码页从右滑入），高度与水平进度共用同一条 240ms ease-out cubic。
    pub(super) fn open_password(
        &mut self,
        net: minicard_core::sysstatus::WifiNetwork,
        _te: &TextEngine,
        _pal: &Palette,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        let Some(snap) = self.snap.clone() else {
            return;
        };
        if self.password.is_some() {
            return;
        }
        // 进入前列表滚动位置：返回 / 提交后恢复
        self.scroll_saved = Some((self.scroll, self.scroll_target));
        self.form_ghost = None;
        self.password = Some(netpanel::PasswordEdit {
            ssid: net.ssid.clone(),
            password: String::new(),
            reveal: false,
            error: None,
        });
        self.password_target = Some(net.clone());
        self.hover = netpanel::Hover::None;
        self.sb_drag = None;
        self.caret_on = true;
        self.caret_at = Instant::now();
        // 目标页立刻切到密码页（键盘输入自此刻起接受；滑动期间点击禁用）
        self.layout = AuxLayout::Net(netpanel::Layout::compute(&snap.wifi, 0.0, true));
        // 折返起点 = 当前屏幕上真正显示的高度（取整后的窗高），保证不跳
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::Password);
        // 分页第一帧的 dt 从「开始换页此刻」起算：空闲时主循环可能隔了几十毫秒才被点击唤醒，
        // 若把这段睡眠算进 240ms 缓动，第一帧就会直接跳过 20%+ 进度（高度/位移跳一大格）。
        self.last_tick = Instant::now();
        self.paint_pending = true;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if aux_trace() {
            minicard_shell::mlog!(
                "状态面板：进入密码页 ssid={} hwnd={:?} from_h={:.2} pos={:.3}",
                net.ssid,
                self.hwnd.0,
                self.page_from_h,
                self.pager.position()
            );
        }
    }

    /// 返回列表（头部返回箭头 / Esc / 提交成功）：立即丢弃活动密码（暂存一份仅供滑出动画绘制），
    /// 恢复进入前列表滚动位置；启动 1→0（密码页右滑出、列表从左滑回）。
    pub(super) fn back_to_list(
        &mut self,
        _te: &TextEngine,
        _pal: &Palette,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        if self.password.is_none() && self.pager.target() != Page::Password {
            return;
        }
        self.form_ghost = self.password.take();
        self.password_target = None;
        if let Some((sc, st)) = self.scroll_saved.take() {
            self.scroll = sc;
            self.scroll_target = st;
        }
        self.hover = netpanel::Hover::None;
        self.sb_drag = None;
        self.caret_on = true;
        if let Some(snap) = self.snap.clone() {
            let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
            self.scroll = list.scroll;
            self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
            self.list_layout = list.clone();
            self.layout = AuxLayout::Net(list);
        }
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::List);
        // 折返段同样从此刻重新计 dt（不把空闲睡眠算进第一帧）
        self.last_tick = Instant::now();
        self.paint_pending = true;
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if aux_trace() {
            minicard_shell::mlog!(
                "状态面板：返回列表（丢弃密码）hwnd={:?} from_h={:.2} pos={:.3} target={:?}",
                self.hwnd.0,
                self.page_from_h,
                self.pager.position(),
                self.pager.target()
            );
        }
    }

    /// 提交密码：先在本地校验格式；失败留在密码页显示错误行（固定高度，不换页）。
    /// 通过后关闭密码视图、记 pending、发命令，并启动 1→0 回列表在对应行显示「连接中…」。
    /// 密码明文不写日志、不进快照；失败提示只来自本地校验或 worker 的固定文案。
    pub(super) fn submit_password(
        &mut self,
        _te: &TextEngine,
        _pal: &Palette,
        _blur: f32,
        _cfg: &Config,
    ) {
        use minicard_cards::netpanel::{self, Page};
        let (Some(edit), Some(target)) = (self.password.as_ref(), self.password_target.as_ref())
        else {
            return;
        };
        let password = edit.password.clone();
        let ssid = target.ssid.clone();
        let auth = target.auth;
        let cipher = target.cipher;
        if let Err(msg) = minicard_core::sysstatus::validate_wifi_password(&password, auth) {
            if let Some(e) = self.password.as_mut() {
                e.error = Some(msg.to_string());
            }
            self.caret_on = true;
            self.caret_at = Instant::now();
            self.paint_pending = true;
            return;
        }
        let Some(snap) = self.snap.clone() else {
            return;
        };
        self.form_ghost = self.password.take();
        self.password_target = None;
        self.pending_wifi = Some((ssid.clone(), self.last_seq, Instant::now()));
        self.hover = netpanel::Hover::None;
        self.caret_on = true;
        let _ = sys_with(|h| h.connect_wifi_with_password(&ssid, &password, auth, cipher));
        drop(password);
        if let Some((sc, st)) = self.scroll_saved.take() {
            self.scroll = sc;
            self.scroll_target = st;
        }
        let list = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
        self.scroll = list.scroll;
        self.scroll_target = self.scroll_target.clamp(0.0, list.scroll_max);
        self.list_layout = list.clone();
        self.layout = AuxLayout::Net(list);
        self.page_from_h = self.displayed_h();
        self.height_tw.snap(self.page_from_h);
        self.pager.go(Page::List);
        self.last_tick = Instant::now();
        self.paint_pending = true;
        minicard_shell::mlog!(
            "状态面板：密码已提交，回到列表显示连接中 hwnd={:?} from_h={:.2}",
            self.hwnd.0,
            self.page_from_h
        );
    }

    /// 密码输入：只收可打印 ASCII；超长/非 ASCII 给固定提示并保留原输入。
    pub(super) fn on_char(&mut self, code: u32, te: &TextEngine, pal: &Palette) {
        if self.password.is_none() || code < 0x20 || code == 0x7f {
            return;
        }
        let Some(ch) = char::from_u32(code) else {
            return;
        };
        if let Some(edit) = self.password.as_mut() {
            if !(ch.is_ascii() && !ch.is_ascii_control()) {
                edit.error = Some("仅支持英文、数字和符号".into());
            } else if edit.password.len() >= 64 {
                edit.error = Some("密码最多 63 位".into());
            } else {
                edit.password.push(ch);
                edit.error = None;
            }
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    pub(super) fn on_backspace(&mut self, te: &TextEngine, pal: &Palette) {
        let Some(edit) = self.password.as_mut() else {
            return;
        };
        if edit.password.pop().is_some() {
            edit.error = None;
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    /// 粘贴：去掉换行等控制符后按字符追加；超长截到 64 位并提示，非 ASCII 不写入。
    pub(super) fn on_paste(&mut self, text: &str, te: &TextEngine, pal: &Palette) {
        let Some(edit) = self.password.as_mut() else {
            return;
        };
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        if !clean.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
            edit.error = Some("仅支持英文、数字和符号".into());
        } else {
            let mut overflow = false;
            for ch in clean.chars() {
                if edit.password.len() >= 64 {
                    overflow = true;
                    break;
                }
                edit.password.push(ch);
            }
            edit.error = if overflow {
                Some("密码最多 63 位".into())
            } else {
                None
            };
        }
        self.caret_on = true;
        self.caret_at = Instant::now();
        self.paint(te, pal);
    }

    pub(super) fn on_enter(&mut self, te: &TextEngine, pal: &Palette, blur: f32, cfg: &Config) {
        if self.password.is_some() {
            self.submit_password(te, pal, blur, cfg);
        }
    }

    pub(super) fn on_move(&mut self, _x: f32, y: f32) {
        use minicard_cards::audiopanel as ap;
        use minicard_cards::netpanel;
        if self.kind != AuxKind::Network {
            return;
        }
        let Some((y0, scroll0)) = self.sb_drag else {
            return;
        };
        let AuxLayout::Net(lay) = &self.layout else {
            return;
        };
        let rv = lay.rows_view;
        let vh = rv.bottom - rv.top;
        let th_h = lay.scroll_thumb.map(|t| t.bottom - t.top).unwrap_or(vh);
        let v = ap::scrollbar_drag_scroll(scroll0, y0, y, lay.scroll_max, vh, th_h);
        self.scroll_target = v;
        self.scroll = v;
        if let Some(snap) = self.snap.clone() {
            let l2 = netpanel::Layout::compute(&snap.wifi, self.scroll, false);
            self.scroll = l2.scroll;
            self.scroll_target = l2.scroll;
            self.list_layout = l2.clone();
            self.layout = AuxLayout::Net(l2);
        }
    }

    pub(super) fn on_up(&mut self) {
        self.sb_drag = None;
        AUX_CAPTURED.store(false, Ordering::Relaxed);
    }

    pub(super) fn on_wheel(&mut self, delta: i32) {
        use minicard_cards::netpanel::Page;
        if self.kind != AuxKind::Network
            || self.password.is_some()
            || self.pager.is_animating()
            || self.pager.target() != Page::List
        {
            return;
        }
        let smax = self.list_layout.scroll_max;
        let step = if delta > 0 { -90.0 } else { 90.0 };
        self.scroll_target = (self.scroll_target + step).clamp(0.0, smax);
    }
}
