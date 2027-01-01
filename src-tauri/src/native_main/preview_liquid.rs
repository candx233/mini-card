//! Gate 7：主界面预览区的液态玻璃表面宿主。
//!
//! 设计边界（方案 Gate 7「不重写主窗」）：
//! - 主界面自身仍是不透明实色面板 + 原排版，不改成透明整窗；只有**预览区**接入液态：
//!   - `Desk` 页卡堆里当前可见的卡片（最多 3 张）各注册一个 `SurfaceRole::Preview` 表面
//!     （配方与真实卡片同源，按卡种密度分档）；
//!   - `Dock` 页的预览 Dock 条注册一个 `SurfaceRole::Dock` 表面（与真实 Dock 同配方）。
//! - 宿主复用壳进程按需 `LiquidGlassRuntime`（PreviewAll 作用域：`start()` 会 WDA 排除本进程
//!   可见顶层窗，避免主窗/预览自采样；离开预览页/隐藏/禁用角色即停运行时并撤销主窗 WDA）。
//! - 每个表面经 `Gfx::bind_preview_liquid(key, channel)` 挂到主窗 Gfx；主界面绘制时
//!   `preview::paint_card` / `dock::paint_content` 调用 `Gfx::draw_preview_liquid(key, rect)`，
//!   成功铺上后 `card_chrome` / `paint_inner` 自动跳过经典 veil/描边；失败/回退/禁用时
//!   `draw_preview_liquid` 返回 false，主界面完全保持原经典 WUC 预览路径。
//! - 预览区指针移动经 `set_interaction` 驱动同一套湿润光斑/高光（与真实表面同源）；
//!   40ms 预览定时器只做「运行时 serial / fallback 是否更新」检查，有新帧才重画主窗。

use std::sync::Arc;
use std::time::{Duration, Instant};

use minicard_core::liquid_glass::{
    default_policy, CardDensity, MaterialMode, QualityTier, SurfaceRole,
};
use minicard_mainui::{anim, desk, dock, preview as ui_preview, Layout, Page};
use minicard_shell::liquid::runtime::{LiquidGlassRuntime, LiquidSurfaceSpec, SurfaceChannel};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::ClientToScreen;

use super::*;

pub(super) const PREVIEW_TIMER: usize = 5;
pub(super) const PREVIEW_POLL_MS: u32 = 40;
const RETRY_BACKOFF: Duration = Duration::from_millis(800);

struct DesiredPreview {
    key: u64,
    /// 预览表面在窗口客户区内的 DIP 矩形 `[x, y, w, h]`。
    rect_dip: [f32; 4],
    spec: LiquidSurfaceSpec,
}

struct BoundPreview {
    key: u64,
    rect_dip: [f32; 4],
    channel: Arc<SurfaceChannel>,
    spec: LiquidSurfaceSpec,
    last_interaction: [f32; 5],
    last_serial_drawn: u64,
    last_fallback_drawn: bool,
}

pub(super) struct PreviewLiquidHost {
    runtime: Option<Arc<LiquidGlassRuntime>>,
    surfaces: Vec<BoundPreview>,
    retry_after: Option<Instant>,
    /// 最近一次表面/指针/新帧活动；活跃期 40ms 轮询，静置 1.5s 后降为 500ms（≤2 次/s 唤醒预算）。
    fast_until: Instant,
}

impl PreviewLiquidHost {
    pub(super) fn new() -> Self {
        Self {
            runtime: None,
            surfaces: Vec::new(),
            retry_after: None,
            fast_until: Instant::now(),
        }
    }

    fn boost(&mut self) {
        self.fast_until = Instant::now() + Duration::from_millis(1500);
    }

    pub(super) fn poll_interval_ms(&self) -> u32 {
        if Instant::now() < self.fast_until {
            PREVIEW_POLL_MS
        } else {
            500
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.runtime.is_none() && self.surfaces.is_empty()
    }

    pub(super) fn has_surfaces(&self) -> bool {
        !self.surfaces.is_empty()
    }

    pub(super) fn wants_timer(&self) -> bool {
        !self.surfaces.is_empty() || self.retry_after.is_some()
    }

    pub(super) fn retry_due(&self) -> bool {
        self.retry_after.is_some_and(|t| Instant::now() >= t) && self.surfaces.is_empty()
    }

    /// 运行时已有新帧/回退状态变化，或还没有拿到首帧（serial=0 保持定时轮询直到出帧）。
    pub(super) fn needs_repaint(&self) -> bool {
        self.surfaces.iter().any(|s| {
            let serial = s.channel.serial.load(Ordering::Acquire);
            let fallback = s.channel.fallback.load(Ordering::Acquire);
            serial != s.last_serial_drawn || fallback != s.last_fallback_drawn
        })
    }

    /// 清空所有预览表面并摘掉 Gfx 上的预览消费者（不动共享壳运行时）。
    pub(super) fn clear(&mut self, gfx: &Gfx) {
        if let Some(rt) = self.runtime.take() {
            for s in self.surfaces.drain(..) {
                rt.unregister(&s.channel);
            }
        }
        self.surfaces.clear();
        gfx.clear_preview_liquids();
        self.retry_after = None;
    }



    fn add_surface(&mut self, gfx: &Gfx, hwnd: HWND, rt: &LiquidGlassRuntime, d: &DesiredPreview) {
        let channel = match rt.register(hwnd, d.spec) {
            Ok(c) => c,
            Err(e) => {
                log(&format!(
                    "preview liquid: 注册预览表面失败（key=0x{:x}，本次保持经典）：{e}",
                    d.key
                ));
                return;
            }
        };
        if let Err(e) = gfx.bind_preview_liquid(d.key, channel.clone()) {
            rt.unregister(&channel);
            log(&format!(
                "preview liquid: 绑定预览表面失败（key=0x{:x}，本次保持经典）：{e:?}",
                d.key
            ));
            return;
        }
        self.surfaces.push(BoundPreview {
            key: d.key,
            rect_dip: d.rect_dip,
            channel,
            spec: d.spec,
            last_interaction: [0.0; 5],
            last_serial_drawn: 0,
            last_fallback_drawn: false,
        });
    }

    fn sync(
        &mut self,
        gfx: &Gfx,
        hwnd: HWND,
        rt: Arc<LiquidGlassRuntime>,
        desired: &[DesiredPreview],
    ) {
        if self
            .runtime
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &rt))
        {
            if let Some(old) = self.runtime.take() {
                for s in self.surfaces.drain(..) {
                    old.unregister(&s.channel);
                }
            }
            gfx.clear_preview_liquids();
            self.surfaces.clear();
            self.runtime = Some(rt.clone());
            self.boost();
            log(&format!("preview liquid: 新运行时接入，期望 {} 个预览表面", desired.len()));
        }

        // 1) 移除不再需要的表面（换页/切卡/滚出视野）。
        let mut removed: Vec<BoundPreview> = Vec::new();
        self.surfaces.retain(|s| {
            if desired.iter().any(|d| d.key == s.key) {
                true
            } else {
                removed.push(BoundPreview {
                    key: s.key,
                    rect_dip: s.rect_dip,
                    channel: s.channel.clone(),
                    spec: s.spec,
                    last_interaction: s.last_interaction,
                    last_serial_drawn: s.last_serial_drawn,
                    last_fallback_drawn: s.last_fallback_drawn,
                });
                false
            }
        });
        for s in removed {
            gfx.unbind_preview_liquid(s.key);
            rt.unregister(&s.channel);
        }

        // 2) 新增 / 更新（几何只变偏移与样式走 update_style；只有纹理尺寸变化才重建通道）。
        for d in desired {
            if let Some(pos) = self.surfaces.iter().position(|s| s.key == d.key) {
                let need_rebuild = {
                    let s = &self.surfaces[pos];
                    s.spec.w_px != d.spec.w_px || s.spec.h_px != d.spec.h_px
                };
                if need_rebuild {
                    let old = self.surfaces.remove(pos);
                    gfx.unbind_preview_liquid(old.key);
                    rt.unregister(&old.channel);
                    self.add_surface(gfx, hwnd, &rt, d);
                } else {
                    let s = &mut self.surfaces[pos];
                    if s.spec != d.spec {
                        rt.update_style(&s.channel, d.spec);
                        s.spec = d.spec;
                    }
                    s.rect_dip = d.rect_dip;
                }
            } else {
                self.add_surface(gfx, hwnd, &rt, d);
            }
        }
        self.boost();
    }

    /// 预览区指针交互：指针在哪个预览矩形里就给该表面送 `pointer_on/hover` 与纹理 px 坐标。
    /// 只有值真的变化才调 `set_interaction`（不空转、不无谓唤醒）。返回是否有变化。
    fn update_interactions(&mut self, mouse: (f32, f32), inside_window: bool) -> bool {
        let Some(rt) = self.runtime.clone() else {
            return false;
        };
        let mut any = false;
        for s in &mut self.surfaces {
            let x0 = s.rect_dip[0];
            let y0 = s.rect_dip[1];
            let inside = inside_window
                && mouse.0 >= x0
                && mouse.0 <= x0 + s.rect_dip[2]
                && mouse.1 >= y0
                && mouse.1 <= y0 + s.rect_dip[3];
            let (px, py) = if inside {
                ((mouse.0 - x0) * s.spec.scale, (mouse.1 - y0) * s.spec.scale)
            } else {
                (0.0, 0.0)
            };
            let on = if inside { 1.0 } else { 0.0 };
            let want = [px, py, on, on, 0.0];
            let changed = (s.last_interaction[0] - want[0]).abs() > 0.25
                || (s.last_interaction[1] - want[1]).abs() > 0.25
                || (s.last_interaction[2] - want[2]).abs() > 0.02
                || (s.last_interaction[3] - want[3]).abs() > 0.02;
            if changed {
                rt.set_interaction(&s.channel, [px, py], want[2], want[3], 0.0);
                s.last_interaction = want;
                any = true;
            }
        }
        if any {
            self.boost();
        }
        any
    }

    fn mark_drawn(&mut self) {
        let mut any_new = false;
        for s in &mut self.surfaces {
            let serial = s.channel.serial.load(Ordering::Acquire);
            let fallback = s.channel.fallback.load(Ordering::Acquire);
            if serial != s.last_serial_drawn || fallback != s.last_fallback_drawn {
                any_new = true;
            }
            s.last_serial_drawn = serial;
            s.last_fallback_drawn = fallback;
        }
        if any_new {
            self.boost();
        }
    }
}

impl NativeMain {
    fn collect_preview_desired(&self) -> Vec<DesiredPreview> {
        let cfg = &self.config;
        if !cfg.liquid_glass.role_enabled(SurfaceRole::Preview) {
            return Vec::new();
        }
        let l = Layout::new(self.gfx.w, self.gfx.h);
        let mode = if self.state.theme_dark {
            MaterialMode::Deep
        } else {
            MaterialMode::Clear
        };
        let intensity = cfg.liquid_glass.safe_intensity();
        let tier = QualityTier::Balanced;
        let dpi_scale = (self.dpi / 96.0).max(0.5);
        let mut out = Vec::new();
        match self.state.page {
            Page::Desk => {
                let (dx, dy0, dw, dh) = desk::deck_stage(&l);
                let page_dy = self.current_page_dy();
                let deck_pos = anim::tween(anim::DECK_NS, self.state.selected_card as f32, 0.46);
                let deck_center = dy0 + dh * 0.5;
                for (i, entry) in self.preview.desk_cards().iter().enumerate() {
                    let dist = i as f32 - deck_pos;
                    if dist.abs() >= 2.05 {
                        continue;
                    }
                    let (cx, _, cw, ch, card_scale) = ui_preview::fit(
                        &entry.view,
                        dx + 20.0,
                        dy0 + 20.0,
                        dw - 40.0,
                        dh - 40.0,
                        1.4,
                    );
                    let cy = desk::deck_slide_center(deck_center, deck_pos, i) - ch * 0.5;
                    if cy > dy0 + dh || cy + ch < dy0 {
                        continue;
                    }
                    let radius_dip = ui_preview::card_radius(card_scale);
                    let spec = LiquidSurfaceSpec {
                        role: SurfaceRole::Preview,
                        mode,
                        policy: default_policy(SurfaceRole::Preview),
                        tier,
                        intensity,
                        radius_dip,
                        scale: dpi_scale,
                        w_px: (cw * dpi_scale).round().max(8.0) as u32,
                        h_px: (ch * dpi_scale).round().max(8.0) as u32,
                        card_density: Some(CardDensity::of_kind(entry.view.kind.clone())),
                        offset_px: [0, 0],
                        active_rect_px: None,
                        capture_shift_px: [0.0, 0.0],
                    };
                    out.push(DesiredPreview {
                        key: ui_preview::liquid_key_card(i),
                        rect_dip: [cx, cy + page_dy, cw, ch],
                        spec,
                    });
                }
            }
            Page::Dock => {
                let page_dy = self.current_page_dy();
                let m = dock::metrics(&l, self.state.dock_scroll);
                let dy = m.spec.display_dy(m.display_offset, page_dy);
                let stage = dock::preview_stage(&l);
                let lay = dock::preview_layout(
                    &self.preview.dock,
                    self.state.dock_size,
                    self.state.dock_mag,
                    self.state.dock_notify,
                    self.state.dock_sys_audio,
                    self.state.dock_sys_network,
                    self.state.dock_sys_battery,
                    (stage.0, stage.1, stage.2, stage.3),
                );
                let bar = lay.bar;
                let w = bar.right - bar.left;
                let h = bar.bottom - bar.top;
                let x = bar.left;
                let y = bar.top + dy;
                let vp = m.spec.viewport;
                if w > 1.0 && h > 1.0 && y + h > vp.y && y < vp.y + vp.h {
                    let radius_dip = (lay.t.radius * lay.scale).max(0.0);
                    let spec = LiquidSurfaceSpec {
                        role: SurfaceRole::Dock,
                        mode,
                        policy: default_policy(SurfaceRole::Dock),
                        tier,
                        intensity,
                        radius_dip,
                        scale: dpi_scale,
                        w_px: (w * dpi_scale).round().max(8.0) as u32,
                        h_px: (h * dpi_scale).round().max(8.0) as u32,
                        card_density: None,
                        offset_px: [0, 0],
                        active_rect_px: None,
                        capture_shift_px: [0.0, 0.0],
                    };
                    out.push(DesiredPreview {
                        key: ui_preview::LIQUID_KEY_DOCK,
                        rect_dip: [x, y, w, h],
                        spec,
                    });
                }
            }
            _ => {}
        }
        out
    }

    /// 每帧绘制前调用：对齐预览表面 / 运行时 / 指针交互；不满足条件时整类回退经典预览。
    pub(super) fn preview_liquid_sync(&mut self) {
        let visible =
            unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() };
        let want = self.config.liquid_glass.role_enabled(SurfaceRole::Preview)
            && visible
            && matches!(self.state.page, Page::Desk | Page::Dock);
        if !want {
            if !self.preview_liquid.is_idle() {
                let gfx = &self.gfx;
                self.preview_liquid.clear(gfx);
            }
            crate::tray_menu_native::preview_runtime_release();
            return;
        }
        let mut desired = self.collect_preview_desired();
        if desired.is_empty() {
            if !self.preview_liquid.is_idle() {
                let gfx = &self.gfx;
                self.preview_liquid.clear(gfx);
            }
            crate::tray_menu_native::preview_runtime_release();
            return;
        }
        let Some(rt) = crate::tray_menu_native::preview_runtime_acquire(&self.config) else {
            if !self.preview_liquid.is_idle() {
                let gfx = &self.gfx;
                self.preview_liquid.clear(gfx);
            }
            self.preview_liquid.retry_after = Some(Instant::now() + RETRY_BACKOFF);
            return;
        };
        // 客户区原点相对窗口矩形（GetWindowRect）的物理 px 偏移：runtime 用 window_rect + offset
        // 定位纹理屏幕区域，自定义标题栏窗口的 GetWindowRect 与客户区可能差不可见边框。
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut origin);
        }
        let dx = (origin.x - wr.left) as f32;
        let dy = (origin.y - wr.top) as f32;
        let scale = (self.dpi / 96.0).max(0.5);
        for d in &mut desired {
            d.spec.scale = scale;
            d.spec.w_px = (d.rect_dip[2] * scale).round().max(8.0) as u32;
            d.spec.h_px = (d.rect_dip[3] * scale).round().max(8.0) as u32;
            d.spec.offset_px = [
                (dx + d.rect_dip[0] * scale).round() as i32,
                (dy + d.rect_dip[1] * scale).round() as i32,
            ];
        }
        self.preview_liquid.retry_after = None;
        let gfx = &self.gfx;
        let hwnd = self.hwnd;
        self.preview_liquid.sync(gfx, hwnd, rt, &desired);
        let _ = self.preview_liquid.update_interactions(self.mouse, true);
    }

    pub(super) fn preview_liquid_wants_timer(&self) -> bool {
        self.preview_liquid.wants_timer()
    }

    /// 绘制结束后记录本次实际消费到的 serial/fallback（定时器据此发现新帧再重画）。
    pub(super) fn preview_liquid_after_paint(&mut self) {
        self.preview_liquid.mark_drawn();
    }

    /// 预览轮询 timer 自适应节拍：活跃期 40ms，静置 ≥1.5s 降到 500ms（2 次/s）；
    /// 无表面/无重试时停表。只在节拍或启停状态变化时才调 SetTimer/KillTimer。
    pub(super) fn update_preview_timer(&mut self) {
        let want = self.preview_liquid_wants_timer();
        let interval = if want {
            self.preview_liquid.poll_interval_ms()
        } else {
            0
        };
        if want && (!self.preview_timer_on || self.preview_timer_ms != interval) {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), PREVIEW_TIMER, interval, None);
            }
            self.preview_timer_on = true;
            self.preview_timer_ms = interval;
        } else if !want && self.preview_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), PREVIEW_TIMER);
            }
            self.preview_timer_on = false;
            self.preview_timer_ms = 0;
        }
    }

    /// 鼠标移动：即使主界面 hit 没变（同一张预览卡内移动），也要把指针位置送给预览表面。
    pub(super) fn preview_liquid_pointer_moved(&mut self) {
        self.preview_liquid.update_interactions(self.mouse, true);
    }

    pub(super) fn preview_liquid_pointer_left(&mut self) {
        self.mouse = (-1.0e6, -1.0e6);
        self.preview_liquid.update_interactions(self.mouse, false);
    }

    pub(super) fn preview_liquid_is_engaged(&self) -> bool {
        self.preview_liquid.has_surfaces()
    }

    /// 40ms 预览轮询：有新帧/回退/重试到点才重画主窗；静置零重绘。
    pub(super) fn preview_liquid_tick(&mut self) {
        let visible =
            unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() };
        if !visible {
            return;
        }
        if self.preview_liquid.needs_repaint() || self.preview_liquid.retry_due() {
            let _ = self.paint();
        }
        self.update_preview_timer();
    }

    /// 窗口隐藏/销毁/退出时彻底释放预览表面与壳进程 PreviewAll 运行时（恢复主窗 WDA）。
    pub(super) fn preview_liquid_shutdown(&mut self) {
        if !self.preview_liquid.is_idle() {
            let gfx = &self.gfx;
            self.preview_liquid.clear(gfx);
        }
        crate::tray_menu_native::preview_runtime_release();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), PREVIEW_TIMER);
        }
        self.preview_timer_on = false;
        self.preview_timer_ms = 0;
    }
}
