use super::*;

/// 诊断用：把卡型映射到固定下标（`st_kind_draws` 的分布列）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn kind_index(k: CardKind) -> usize {
    match k {
        CardKind::Performance => 0,
        CardKind::Disks => 1,
        CardKind::Clock => 2,
        CardKind::Weather => 3,
        CardKind::NetRate => 4,
        CardKind::Pomodoro => 5,
        CardKind::Music => 6,
        CardKind::Calendar => 7,
        CardKind::Todo => 8,
        CardKind::Notify => 9,
    }
}

/// 动画重绘间隔（显示同步后）：短动效每个显示帧一步，连续补间按整数帧抽帧。
///
/// 短动效（待办勾选/FLIP、时钟翻位、日历翻月）只有 200~420ms，60fps 在 200Hz 屏上会明显跳，
/// 所以按显示器刷新率每帧走；连续补间（性能/网络条、音乐播放、番茄钟进度等）是常驻的，
/// 按 `max(1, floor(hz/60))` 个显示帧抽一帧，保证 ≥60fps 又不让常驻卡白烧 CPU。
/// 静置仍用卡片自己的 `refresh`（数据刷新节拍）。
pub(super) fn anim_step(
    kind: CardKind,
    animating: bool,
    refresh: Duration,
    timing: &DisplayTiming,
) -> Duration {
    if !animating {
        return refresh;
    }
    match kind {
        // 时钟：每秒翻一次位，是**周期性**短动效 —— 200Hz 屏上每帧一步等于每秒白画
        // ~40 帧。收到 60fps 足够（一次翻位 200~420ms，仍有 12~25 帧）。
        CardKind::Clock => timing.frame_step().max(Duration::from_nanos(16_666_666)),
        // 通知卡的到达/删除/hover/滚动/清除/状态淡入都是短交互（120~180ms）：
        // 与翻月/勾选同一档，每显示帧一步（B 案 2026-11-09）
        CardKind::Todo | CardKind::Calendar | CardKind::Notify => timing.frame_step(),
        _ => timing.ambient_step(),
    }
}

/// Dock 交互动画的一步：默认每个显示帧；`MC_DOCK_HZ` 只给台架覆盖（30..=1000）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn dock_step_of(timing: &DisplayTiming) -> Duration {
    static OVERRIDE: OnceLock<Option<u64>> = OnceLock::new();
    let hz = OVERRIDE.get_or_init(|| {
        std::env::var("MC_DOCK_HZ")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    match *hz {
        Some(hz) => Duration::from_micros(1_000_000 / hz.clamp(30, 1000)),
        None => timing.frame_step(),
    }
}

#[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
pub(super) fn dock_step_of(timing: &DisplayTiming) -> Duration {
    timing.frame_step()
}

/// 启动日志去重：同一档刷新率只打一行（多屏不同档才各打一行）。
/// 行文格式见 `DisplayTiming::summary`，复核脚本按 `显示同步：` 开头抓。
pub(super) fn log_timing_once(t: &DisplayTiming, seen: &mut Vec<(u32, &'static str)>) {
    let key = (t.hz, t.source.as_str());
    if seen.contains(&key) {
        return;
    }
    seen.push(key);
    minicard_shell::mlog!("{}", t.summary());
}

/// 卡片跨屏 / 显示器变化后重探刷新率；只有真的变了才打日志（避免拖动时刷屏）。
pub(super) fn retime_card(win: &mut CardWin) {
    let t = crate::display::detect(win.hwnd);
    if t.hz != win.timing.hz || t.source != win.timing.source {
        win.timing = t;
        minicard_shell::mlog!("卡 {:?}：{}", win.kind, t.summary());
    }
}

/// Dock 跨屏 / 显示器变化后重探刷新率。
pub(super) fn retime_dock(dw: &mut DockWin) {
    let t = crate::display::detect(dw.hwnd);
    if t.hz != dw.timing.hz || t.source != dw.timing.source {
        dw.timing = t;
        minicard_shell::mlog!("Dock：{}", t.summary());
    }
}

/// `MC_FPS_LOG=1` 的按卡动画帧间隔采样。
///
/// 只在动画连续绘制期间采样：静置那一拍之后的第一帧、或间隔 >500ms 的断档不计入；
/// 攒够 60 帧打一次 p50/p95/max + 期望帧长（台架验证「200Hz → 5ms 档」用）。
/// 阈值不能太高：300~420ms 的短动效在 200Hz 只有 64~84 帧，按 120 帧永远打不出来。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) struct FpsProbe {
    pub(super) last: Option<Instant>,
    pub(super) dts: Vec<f32>,
    pub(super) expected: Duration,
    pub(super) skipped: u32,
}

#[cfg(any(debug_assertions, feature = "dev-hooks"))]
impl FpsProbe {
    pub(super) fn enabled() -> bool {
        std::env::var_os("MC_FPS_LOG").is_some()
    }

    pub(super) fn new() -> Self {
        Self {
            last: None,
            dts: Vec::new(),
            expected: Duration::from_millis(16),
            skipped: 0,
        }
    }

    /// 动画停下（或这一拍是静置帧）：结束当前采样窗口，下一段动画重新起算
    pub(super) fn reset(&mut self) {
        self.last = None;
    }

    pub(super) fn note(&mut self, now: Instant, expected: Duration, skipped: u32) {
        self.expected = expected;
        if let Some(last) = self.last {
            let dt = now.duration_since(last).as_secs_f32() * 1000.0;
            // >500ms = 中间是静置节拍（不是动画帧），不混进统计
            if dt > 0.0 && dt < 500.0 {
                self.dts.push(dt);
                self.skipped += skipped;
            }
        }
        self.last = Some(now);
    }

    pub(super) fn log_if_due(&mut self, kind: CardKind, hz: u32) {
        if self.dts.len() < 60 {
            return;
        }
        let mut dts = std::mem::take(&mut self.dts);
        let skipped = std::mem::take(&mut self.skipped);
        dts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f32| dts[((dts.len() - 1) as f32 * q) as usize];
        let expected_ms = self.expected.as_secs_f32() * 1000.0;
        minicard_shell::mlog!(
            "卡 {kind:?} 动画帧间隔：{} 帧 p50 {:.2} / p95 {:.2} / max {:.2} ms（期望 {:.2} ms ≈ {:.1} fps，{hz}Hz 屏，跳帧 {}）",
            dts.len(),
            p(0.50),
            p(0.95),
            dts[dts.len() - 1],
            expected_ms,
            if expected_ms > 0.0 { 1000.0 / expected_ms } else { 0.0 },
            skipped
        );
    }
}

/// 台架钩子：`MC_CAL_DEMO_MS=800` → 日历卡每 800ms 自翻一页（默认关；只用于测短动效帧率）。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) fn cal_demo_period() -> Option<Duration> {
    static V: OnceLock<Option<Duration>> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("MC_CAL_DEMO_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|ms| *ms >= 50)
            .map(Duration::from_millis)
    })
}
