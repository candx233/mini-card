//! 轻量补间：每帧 `begin_frame()`，控件用 `smooth(key, target)` 取平滑值。
//!
//! 目的不是做一套动画框架，而是让**已经存在的 hover / 选中 / 开关状态**有 120–200ms
//! 的过渡，而不是一帧跳变。无第三方依赖；空闲时没有任何计时器（推进靠外壳的 15ms
//! 动画 timer，见 `desk::anim_active`）。
//!
//! key 约定：控件 id + 命名空间常量（同一控件不同属性用不同命名空间）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

pub const HOVER_NS: u32 = 1_000_000;
pub const SWITCH_NS: u32 = 2_000_000;
pub const TILE_NS: u32 = 3_000_000;
pub const SEG_X_NS: u32 = 4_000_000;
pub const SEG_W_NS: u32 = 5_000_000;
pub const MISC_NS: u32 = 6_000_000;
/// 滚动跟随：0=设置页，1=Dock 页。
pub const SCROLL_NS: u32 = 7_000_000;
/// 滚动条显隐：0=设置页，1=Dock 页。
pub const SCROLLBAR_NS: u32 = 8_000_000;
/// 卡堆轨道位置（桌面卡片页）：选中卡变了，整条轨道 460ms 缓出追上去。
pub const DECK_NS: u32 = 9_000_000;

/// 时间常数：约 95% 在 220ms 内到位。
const TAU: f32 = 0.075;

struct Entry {
    value: f32,
    target: f32,
    last_frame: u64,
}

struct State {
    map: HashMap<u32, Entry>,
    frame: u64,
    now: Instant,
    prev: Instant,
    dt: f32,
}

impl State {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            map: HashMap::new(),
            frame: 0,
            now,
            prev: now,
            dt: 1.0 / 60.0,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::new());
}

/// 定长补间（滚动跟随/滚动条淡入淡出用）：到点精确落在目标值，不留指数尾巴。
/// 条目常驻（记住上次落点），`active=false` 时不计入动画。
struct Tween {
    from: f32,
    to: f32,
    value: f32,
    t0: Instant,
    active: bool,
}

thread_local! {
    static TWEENS: RefCell<HashMap<u32, Tween>> = RefCell::new(HashMap::new());
}

fn ease_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

/// 定长缓出补间：`secs` 秒内从当前值走到 `target`；中途改目标会从当前显示值重新起步。
pub fn tween(key: u32, target: f32, secs: f32) -> f32 {
    TWEENS.with(|t| {
        let mut m = t.borrow_mut();
        let now = Instant::now();
        let e = m.entry(key).or_insert(Tween {
            from: target,
            to: target,
            value: target,
            t0: now,
            active: false,
        });
        if secs <= 0.0001 {
            e.value = target;
            e.to = target;
            e.active = false;
            return target;
        }
        if (e.to - target).abs() > f32::EPSILON || !e.active {
            if !e.active && (e.value - target).abs() <= 1e-6 {
                return target;
            }
            e.from = e.value;
            e.to = target;
            e.t0 = now;
            e.active = true;
        }
        let p = (now - e.t0).as_secs_f32() / secs;
        if p >= 1.0 {
            e.value = target;
            e.active = false;
            target
        } else {
            e.value = e.from + (e.to - e.from) * ease_out(p);
            e.value
        }
    })
}

/// 每帧最开始调一次：推进帧号、计算 dt、偶尔清掉久未使用的 key。
pub fn begin_frame() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.prev = s.now;
        s.now = Instant::now();
        s.frame += 1;
        // 空闲很久后的第一帧（例如点击前静置几秒）不能拿整段空闲当 dt，
        // 否则补间第一帧就跳掉一半；按 1/60s 处理。
        let raw = (s.now - s.prev).as_secs_f32();
        s.dt = if raw > 0.12 {
            1.0 / 60.0
        } else {
            raw.clamp(0.001, 0.05)
        };
        if s.frame % 240 == 0 {
            let cut = s.frame.saturating_sub(240);
            s.map.retain(|_, e| e.last_frame >= cut);
        }
    });
}

/// 把 `key` 的显示值向 `target` 平滑推进，返回当前值（0..1 或任意标量）。
///
/// 第一次见到 key 时直接落在 target（切页/首帧不应播放动画）。
pub fn smooth(key: u32, target: f32) -> f32 {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let dt = s.dt;
        let frame = s.frame;
        let e = s.map.entry(key).or_insert(Entry {
            value: target,
            target,
            last_frame: frame,
        });
        if e.target != target {
            e.target = target;
        }
        let k = 1.0 - (-dt / TAU).exp();
        e.value += (e.target - e.value) * k;
        if (e.target - e.value).abs() < 0.0008 {
            e.value = e.target;
        }
        e.last_frame = frame;
        e.value
    })
}

/// 本帧是否还有没收敛的补间（外壳据此决定要不要继续 15ms timer）。
pub fn active() -> bool {
    let easing = STATE.with(|s| {
        let s = s.borrow();
        s.map
            .values()
            .any(|e| e.last_frame == s.frame && (e.target - e.value).abs() > 0.0008)
    });
    easing || TWEENS.with(|t| t.borrow().values().any(|e| e.active))
}

/// 切页时清掉所有补间：旧页的 hover 不该带到新页。
pub fn reset() {
    STATE.with(|s| s.borrow_mut().map.clear());
    TWEENS.with(|t| t.borrow_mut().clear());
}

/// 便捷：hover 0/1 的平滑值。
pub fn hover(id: u32, on: bool) -> f32 {
    smooth(id + HOVER_NS, if on { 1.0 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn first_sight_lands_on_target() {
        reset();
        begin_frame();
        assert!((smooth(1, 1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn converges_and_reports_active() {
        reset();
        begin_frame();
        let _ = smooth(2, 0.0);
        sleep(Duration::from_millis(16));
        begin_frame();
        let v = smooth(2, 1.0);
        assert!(v > 0.0 && v < 1.0, "v={v}");
        assert!(active());
        // dt 在 smooth 里上限 50ms：用 60ms 间隔推 10 帧（≈0.5s 墙钟）确保收敛。
        for _ in 0..12 {
            sleep(Duration::from_millis(60));
            begin_frame();
            let _ = smooth(2, 1.0);
        }
        begin_frame();
        let v = smooth(2, 1.0);
        assert!(v > 0.99, "v={v}");
        assert!(!active());
    }

    #[test]
    fn tween_lands_exactly_after_duration() {
        reset();
        begin_frame();
        assert!((tween(9, 0.0, 0.05) - 0.0).abs() < 1e-6);
        let v = tween(9, 12.0, 0.05);
        assert!(v >= 0.0 && v < 12.0, "v={v}");
        assert!(active());
        sleep(Duration::from_millis(80));
        begin_frame();
        let v = tween(9, 12.0, 0.05);
        assert!((v - 12.0).abs() < 1e-6, "v={v}");
        assert!(!active());
    }

    #[test]
    fn reset_clears() {
        reset();
        begin_frame();
        let _ = smooth(3, 0.0);
        sleep(Duration::from_millis(16));
        begin_frame();
        let _ = smooth(3, 1.0);
        assert!(active());
        reset();
        begin_frame();
        assert!(!active());
    }
}



