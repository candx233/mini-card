//! Gate 3 液态玻璃在 live 进程里的接线层。
//!
//! 职责（保持 `live/runtime.rs` 主循环改动最小）：
//!   - 读 `[liquid_glass]` 配置：仅当 `mode=auto` 且角色灰度包含 `card` 且版本匹配时启用；
//!     其余情况（默认 classic / 显式关闭）完全不启动运行时，窗口行为与旧版一致。
//!   - Gate 3 只接入**第一张启用的 weather 卡**（其它九卡/Dock/面板/菜单仍走经典 WUC）；
//!     角色灰度扩到其它卡由 Gate 4+ 另行打开。
//!   - 运行时健康时：注册表面、把 `SurfaceChannel` 挂到该窗的 `Gfx`（`attach_liquid`），
//!     跟随主题 → Clear/Deep、hover → 指针湿润光斑、Gfx 重建或运行时重启后重新挂接、
//!     窗口销毁后撤销；适配器 LUID 与中央设备不一致时整类回退经典。
//!   - 新帧到达（`channel.serial` 增加）时把该卡 `next_draw = now`，让现有绘制循环立即重画
//!     （前景仍由原 D2D 内容层绘制；`card_chrome` 在液态帧激活时跳过经典 veil/描边）。
//!   - 失败（启动失败 / 运行时线程退出 / WGC 关闭 / 设备丢失 / 共享超时 / 挂接失败 / LUID 不同）→
//!     摘掉旧 `Gfx` 消费者 + 通道回退 + 强制重画露出经典 WUC 背板；按 5s 退避重试，不阻塞、不黑窗。

use super::*;
use minicard_core::config::Theme;
use minicard_core::liquid_glass::{
    default_policy, LiquidGlassMode, MaterialMode, QualityTier, SurfaceRole,
};
use minicard_shell::liquid::runtime::{
    LiquidGlassRuntime, LiquidRuntimeStats, LiquidSurfaceSpec, SurfaceChannel,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(super) struct LiquidHost {
    runtime: Option<LiquidGlassRuntime>,
    surfaces: Vec<HostSurface>,
    /// 失败后的重试时刻（启动失败/不健康/挂接失败/配置不足时跳过重试）。
    retry_after: Option<Instant>,
    /// 通道 `fallback` 自何时起持续为真：越界临时回退或消费端硬错误超过 3s 仍不恢复时，
    /// 重建整套运行时/通道（独立验收 R-3：越界 + 待消费 key=1 的环形等待兜底）。
    fallback_since: Option<Instant>,
}

struct HostSurface {
    hwnd: isize,
    channel: Arc<SurfaceChannel>,
    seen_serial: u64,
    last_hover: Option<(f32, f32)>,
    last_pointer_px: [f32; 2],
    pointer_on: f32,
    spec: LiquidSurfaceSpec,
}

impl LiquidHost {
    pub(super) fn new() -> Self {
        Self { runtime: None, surfaces: Vec::new(), retry_after: None, fallback_since: None }
    }

    #[allow(dead_code)]
    pub(super) fn runtime_stats(&self) -> Option<LiquidRuntimeStats> {
        self.runtime.as_ref().map(|r| r.stats())
    }

    /// 停止运行时并回退全部已注册表面：摘掉目标窗口 `Gfx` 上的旧消费者（否则旧通道
    /// `fallback=true` 会永久阻塞下次重挂），并立即请求重画让经典 WUC 背板马上露出来。
    fn stop_all(&mut self, wins: &mut [CardWin], now: Instant, why: &str) {
        self.fallback_since = None;
        let had = self.runtime.take();
        let hwnds: Vec<isize> = self.surfaces.iter().map(|s| s.hwnd).collect();
        for win in wins.iter_mut() {
            if hwnds.contains(&(win.hwnd.0 as isize)) {
                if let Some(g) = win.gfx.as_mut() {
                    g.detach_liquid();
                }
                win.next_draw = now;
            }
        }
        if let Some(rt) = had {
            for s in self.surfaces.drain(..) {
                rt.unregister(&s.channel);
            }
            drop(rt);
            minicard_shell::mlog!("液态玻璃：{why} → 已回退经典 WUC 背板（窗口/前景/交互不变）");
        }
        self.surfaces.clear();
    }

    /// 每拍调用（放在 `now` 已取、热载已完成、绘制选择之前）。只做轻量状态比对；
    /// 实际 GPU 工作都在运行时的独立线程里。
    pub(super) fn sync(&mut self, cfg: &Config, wins: &mut [CardWin], now: Instant) {
        let want = cfg.liquid_glass.effective_mode() == LiquidGlassMode::Auto
            && cfg.liquid_glass.role_enabled(SurfaceRole::Card);
        if !want {
            self.stop_all(wins, now, "配置为 classic / 未启用 card 角色");
            self.retry_after = None;
            return;
        }
        // 失败退避：启动失败 / 运行时不健康 / 挂接失败后 5s 内不再重试。
        if let Some(t) = self.retry_after {
            if now < t {
                return;
            }
            self.retry_after = None;
        }
        if self.runtime.is_none() {
            match LiquidGlassRuntime::start() {
                Ok(rt) => {
                    minicard_shell::mlog!("液态玻璃运行时启动（Gate 3：仅 weather 卡；WGC 采集 + 共享纹理）");
                    self.runtime = Some(rt);
                }
                Err(e) => {
                    minicard_shell::mlog!("液态玻璃启动失败（保持经典背板，5s 后重试）：{e}");
                    self.retry_after = Some(now + Duration::from_secs(5));
                    return;
                }
            }
        }
        let rt = self.runtime.as_ref().expect("刚确保存在");
        if !rt.is_healthy() {
            let msg = rt.stats().last_error;
            self.stop_all(wins, now, &format!("运行时线程不健康（{msg}）"));
            self.retry_after = Some(now + Duration::from_secs(5));
            return;
        }
        // Gate 3 只接入第一张启用的 weather 卡
        let target_idx = wins.iter().position(|w| !w.panel && w.kind == CardKind::Weather);
        let target_hwnd = target_idx.map(|i| wins[i].hwnd.0 as isize);
        for s in self.surfaces.iter() {
            if Some(s.hwnd) != target_hwnd {
                rt.unregister(&s.channel);
            }
        }
        self.surfaces.retain(|s| Some(s.hwnd) == target_hwnd);
        let Some(wi) = target_idx else {
            return;
        };
        let Some(spec) = surface_spec(cfg, &wins[wi]) else {
            if let Some(s) = self.surfaces.pop() {
                rt.unregister(&s.channel);
            }
            return;
        };
        let hwnd = wins[wi].hwnd;
        // 适配器一致性：中央采集/着色设备与窗口 Gfx 设备必须同 LUID，否则共享纹理不可用。
        // 读不到 Gfx LUID 也按不成立处理（整类回退经典，5s 后重试），不冒险挂接。
        if let Some(g) = wins[wi].gfx.as_ref() {
            if g.adapter_luid() != Some(rt.adapter_luid()) {
                self.stop_all(wins, now, "中央设备与窗口 Gfx 适配器 LUID 不一致或读不到");
                self.retry_after = Some(now + Duration::from_secs(5));
                return;
            }
        }
        let needs_new = match self.surfaces.first() {
            Some(s) => s.spec.w_px != spec.w_px || s.spec.h_px != spec.h_px || s.spec.scale != spec.scale,
            None => true,
        };
        if needs_new {
            if let Some(s) = self.surfaces.pop() {
                rt.unregister(&s.channel);
            }
            match rt.register(hwnd, spec) {
                Ok(channel) => self.surfaces.push(HostSurface {
                    hwnd: hwnd.0 as isize,
                    channel,
                    seen_serial: 0,
                    last_hover: None,
                    last_pointer_px: [0.0, 0.0],
                    pointer_on: -1.0,
                    spec,
                }),
                Err(e) => {
                    minicard_shell::mlog!("液态玻璃注册 weather 卡失败（保持经典，5s 后重试）：{e}");
                    self.stop_all(wins, now, "注册表面失败");
                    self.retry_after = Some(now + Duration::from_secs(5));
                    return;
                }
            }
        } else if let Some(s) = self.surfaces.first_mut() {
            if s.spec != spec {
                rt.update_style(&s.channel, spec);
                s.spec = spec;
            }
        }
        let Some(s) = self.surfaces.first_mut() else {
            return;
        };
        // 挂接/重挂：只有当 Gfx 挂的正是当前通道时才跳过；旧运行时/旧通道（身份不同）或
        // 消费者已摘除时一律重挂（修复 classic→auto 与失败重试后旧消费者阻塞重挂）。
        let want_ptr = Arc::as_ptr(&s.channel) as usize;
        if let Some(g) = wins[wi].gfx.as_mut() {
            if g.liquid_channel_id() != Some(want_ptr) {
                if let Err(e) = g.attach_liquid(s.channel.clone()) {
                    minicard_shell::mlog!("液态玻璃挂接 weather 卡失败（保持经典，5s 后重试）：{e:?}");
                    self.stop_all(wins, now, "挂接共享纹理失败");
                    self.retry_after = Some(now + Duration::from_secs(5));
                    return;
                }
            }
        }
        let win = &mut wins[wi];
        // dev-hooks 取证：显式设 MC_LIQUID_DUMP_DIR 时，把 weather 卡每个呈现帧落一份 BGRA
        // （Gfx::dump 既有能力；生产/未设环境变量时不写任何东西）。
        #[cfg(any(debug_assertions, feature = "dev-hooks"))]
        if let Some(dir) = std::env::var_os("MC_LIQUID_DUMP_DIR") {
            if let Some(g) = win.gfx.as_mut() {
                if g.dump.is_none() {
                    g.dump = Some(std::path::PathBuf::from(dir).join("card_frame.bgra"));
                }
            }
        }
        // hover → 指针湿润光斑（前景按压/悬停反馈仍由既有 D2D 层处理）
        let hover = win.gfx.as_ref().and_then(|g| g.hover);
        let pointer_on = if hover.is_some() { 1.0f32 } else { 0.0f32 };
        if let Some((x, y)) = hover {
            s.last_pointer_px = [x * spec.scale, y * spec.scale];
        }
        if hover != s.last_hover || (s.pointer_on - pointer_on).abs() > 0.01 {
            s.last_hover = hover;
            s.pointer_on = pointer_on;
            rt.set_interaction(&s.channel, s.last_pointer_px, pointer_on, pointer_on * 0.75, 0.0);
        }
        // 消费端硬错误兜底（R-3）：只有 `consumer_failed`（Gfx 的 Acquire/Release 非超时失败）
        // 持续 3s 才重建运行时/通道；卡片合法越界只置 `fallback`（临时经典回退，移回屏内自动恢复），
        // 不触发周期性重建。
        if s.channel.consumer_failed.load(Ordering::Acquire) {
            let since = *self.fallback_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_secs(3) {
                self.fallback_since = None;
                self.stop_all(wins, now, "消费端硬错误持续 3s → 重建运行时/通道");
                self.retry_after = Some(now + Duration::from_secs(5));
                return;
            }
        } else {
            self.fallback_since = None;
        }
        // 新背景帧 → 立刻让该卡重画（前景文字照旧由 draw_one 画）
        let serial = s.channel.serial.load(Ordering::Acquire);
        if serial > s.seen_serial {
            s.seen_serial = serial;
            win.next_draw = now;
        }
    }
}

impl Drop for LiquidHost {
    fn drop(&mut self) {
        // Drop 时没有 wins 可用：仅摘运行时（通道回退），窗口随进程退出。
        if let Some(rt) = self.runtime.take() {
            for s in self.surfaces.drain(..) {
                rt.unregister(&s.channel);
            }
            drop(rt);
        }
    }
}

fn theme_mode(theme: Theme) -> MaterialMode {
    match theme {
        Theme::Light => MaterialMode::Clear,
        _ => MaterialMode::Deep,
    }
}

fn surface_spec(cfg: &Config, win: &CardWin) -> Option<LiquidSurfaceSpec> {
    if win.panel || win.kind != CardKind::Weather {
        return None;
    }
    let scale = if win.dpi > 0.0 { win.dpi / 96.0 } else { 1.0 };
    let w_px = (win.w * scale).round().max(1.0) as u32;
    let h_px = (win.h * scale).round().max(1.0) as u32;
    Some(LiquidSurfaceSpec {
        role: SurfaceRole::Card,
        mode: theme_mode(cfg.settings.theme),
        policy: default_policy(SurfaceRole::Card),
        tier: QualityTier::Balanced,
        intensity: cfg.liquid_glass.safe_intensity(),
        radius_dip: radius_of(CardKind::Weather, win.w, win.h),
        scale,
        w_px,
        h_px,
    })
}
