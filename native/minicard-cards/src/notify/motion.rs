//! 通知卡动效状态机：滚动 / 入场 / 退出 / suppress / hover / 清除与四态切换。
//!
//! 时长、缓动与 `Motion` 状态从原 `notify.rs` 机械搬移；纯函数求值便于确定性单测。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use minicard_core::notify::{NotifyItem, NotifySnapshot};

use super::model::{group_key, CardState, GroupView};

// ── B 案动效状态机（0.1.4） ────────────────────────────────────────────────
//
// 时长/曲线（用户拍板：120 hover、180 arrive/exit/scroll、120 clear swap、160 state，
// 统一 easeOutQuart）。所有时刻都用 `Instant` 传进来，补间求值纯函数 —— 便于单测
// 用「t0 + 90ms」这种确定性时间点验中间帧。

/// 新条目行高入场 / 塌缩退出的时长（ms）
pub(super) const ENTER_ROW_MS: f32 = 180.0;
/// 新组组头入场（ms）
pub(super) const ENTER_GROUP_MS: f32 = 120.0;
/// 本地删除 / 清除的退场时长（ms）
pub(super) const EXIT_MS: f32 = 180.0;
/// 纯右滑退场（单条删除 / 清除全部）：整段只做水平平移，满高、满不透明；
/// 滑出卡外的那一帧直接塌掉（下方行瞬间顶上），**没有独立的「收高度补位」尾动画**。
/// 配额挤出等数据驱动的退出走旧的同拍塌缩（见 ExitRow.slide），不受此形态影响。

/// 滚轮连续滚动补间（ms）
const SCROLL_MS: f32 = 180.0;
/// 清除 / 确认两段文字交叉淡化（ms）
const CLEAR_SWAP_MS: f32 = 120.0;
/// 清除全部时相邻两行右滑出场的错开间隔（ms）：自下而上，第 i 行（i=0 最新/最顶）
/// 的 t0 = now + (n-1-i)×60ms —— 最底（i=n-1）先滑、最顶（i=0）最后。
pub(super) const CLEAR_STAGGER_MS: f32 = 60.0;
/// 空 / 授权 / 不可用态内容淡入（ms）
const STATE_FADE_MS: f32 = 160.0;
/// 行 hover 底色 / × 淡入淡出（ms）
pub(super) const HOVER_MS: f32 = 120.0;
/// × 自身 hover 的字号增量比例（1.0 → 1+CLOSE_HOVER_SCALE，120ms 补间）
pub(super) const CLOSE_HOVER_SCALE: f32 = 0.25;
/// 本地删除后快照预期 ≤1s 收敛；2s 还没收敛就撤销抑制、重放一次入场
const SUPPRESS_MS: f32 = 2000.0;
/// 新条目入场的初始上浮量（DIP，-4 → 0）
pub(super) const ENTER_DY: f32 = 4.0;
/// 滚轮一格 = 2 行（内容滚动距离 = 2 × item_h = 76px @240 宽）
pub const WHEEL_LINES: f32 = 2.0;

fn ease_out_quart(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let inv = 1.0 - u;
    1.0 - inv * inv * inv * inv
}

/// 标准减速曲线 `cubic-bezier(0.4, 0, 0.2, 1)`（Material / Fluent 的 standard 同款）：
/// 起步软、中段快、尾段长减速。**行高 / 位移 / 组头高度**用它——
/// `easeOutQuart` 在 180ms 的第一帧就吃掉 32% 距离（38px 的行一帧跳 12px），
/// 之后 8 帧只爬剩下的 4%，看起来是「弹一下再挪」，不是「滑进去」。
/// 这条第 1 帧只走 ~2%、半程 ~78%，位移摊在整段时间里。
pub(super) fn ease_standard(u: f32) -> f32 {
    const X1: f32 = 0.4;
    const Y1: f32 = 0.0;
    const X2: f32 = 0.2;
    const Y2: f32 = 1.0;
    let u = u.clamp(0.0, 1.0);
    if u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }
    let cx = 3.0 * X1;
    let bx = 3.0 * (X2 - X1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * Y1;
    let by = 3.0 * (Y2 - Y1) - cy;
    let ay = 1.0 - cy - by;
    // 牛顿法解 x(t) = u（单调区间内 6~8 次足够收敛到 1e-5）
    let mut t = u;
    for _ in 0..8 {
        let x = ((ax * t + bx) * t + cx) * t - u;
        let dx = (3.0 * ax * t + 2.0 * bx) * t + cx;
        if dx.abs() < 1e-6 {
            break;
        }
        t = (t - x / dx).clamp(0.0, 1.0);
    }
    ((ay * t + by) * t + cy) * t
}

/// 线性进度 0..1（曲线在调用处再套）。
pub(super) fn linear_progress(now: Instant, t0: Instant, ms: f32) -> f32 {
    let d = now.saturating_duration_since(t0).as_secs_f32() * 1000.0;
    (d / ms.max(1.0)).clamp(0.0, 1.0)
}

pub(super) fn ms_since(now: Instant, t0: Instant) -> f32 {
    now.saturating_duration_since(t0).as_secs_f32() * 1000.0
}

/// 单行 hover 补间：只动透明度（零位移）。多行各存一份，鼠标在行间移动时两份同时补。
#[derive(Clone, Copy)]
pub(super) struct HoverTween {
    from: f32,
    to: f32,
    t0: Instant,
}

impl HoverTween {
    fn value(&self, now: Instant) -> f32 {
        let u = linear_progress(now, self.t0, HOVER_MS);
        self.from + (self.to - self.from) * ease_out_quart(u)
    }
    fn active(&self, now: Instant) -> bool {
        (self.to - self.from).abs() > 0.0001 && linear_progress(now, self.t0, HOVER_MS) < 1.0
    }
}

/// 正在退出的条目：留着数据才能在 180ms 里把这一行画完退场。
pub(super) struct ExitRow {
    pub(super) item: NotifyItem,
    pub(super) t0: Instant,
    /// true = 纯水平右滑（单条删除 / 清除全部）：满高满透明滑出后再收空位；
    /// false = 旧的同拍塌缩（配额挤出 / 系统侧消失）：必须与入场行一增一减严格抵消，
    /// 否则整组高度会在交换中途鼓起来、下面那组先跳一下。
    pub(super) slide: bool,
}

/// 通知卡动效状态机（B 案）。live 只持有一个，跨帧传引用：
/// - 连续滚动：`scroll_by` 叠加 target，`paint` 里按 180ms easeOutQuart 求显示值；
/// - 新通知：`observe` 做 id diff（首次只种子 seen，不播 → 启动不整卡入场）；
/// - 本地删除：`mark_removed` 把 id 放进 suppress，快照过滤掉这一条，它同时走 180ms 退出；
/// - hover / clear_swap / state_swap：都只补透明度，不动几何。
pub struct Motion {
    /// 当前显示的滚动值（DIP；补间中间值也是它）
    pub scroll: f32,
    pub(super) scroll_from: f32,
    pub(super) scroll_to: f32,
    pub(super) scroll_t0: Option<Instant>,
    /// 首次 observe 只种子 seen / seen_groups，不播任何入场（启动/首帧静止）
    pub initialized: bool,
    /// 已见过的通知 id（含被 suppress 的本地删除项，直到快照收敛）
    pub(super) seen: HashSet<u32>,
    /// 已见过的组 key（aumid / name:应用名）
    pub(super) seen_groups: HashSet<String>,
    /// 新条目 → 入场起始时刻（180ms）
    pub(super) enter: HashMap<u32, Instant>,
    /// 新组 → 组头入场起始时刻（120ms）
    pub(super) group_enter: HashMap<String, Instant>,
    /// 本地删除中：id → 抑制起始时刻（命中过滤 + 2s 回滚判据）
    pub(super) suppressed: HashMap<u32, Instant>,
    /// 正在退出（塌缩）的条目：id → (数据, 起始时刻)
    pub(super) exiting: HashMap<u32, ExitRow>,
    /// 清除确认时各组组头的右滑起点（组 key → t0，取本组最后一条的错开 t0）。
    /// 记在 Motion 而非每帧从「整组都在退」重算：清除窗内同组来了新消息时，
    /// 组头仍按原 t0 滑完，不会 dx 瞬移回 0 + 重新淡入（闪烁）。
    pub(super) group_header_exit: HashMap<String, Instant>,
    /// 上一帧**进过配额**的条目 id（被新行顶出去的旧行要从这里比对出来，再走塌缩）
    pub(super) selected: HashSet<u32>,
    /// `mark_removed` 早于 `observe`（拿不到条目数据）时的兜底：下一次 observe 补上
    pub(super) exit_pending: HashMap<u32, Instant>,
    /// hover 补间：条目 id → 透明度（120ms）
    pub(super) hover: HashMap<u32, HoverTween>,
    /// × 按钮自身的 hover 补间：条目 id → 0..1（120ms，放大/变色/底圈）。
    /// 与整行 hover 分开存：鼠标从行内移到 × 上时，行 hover 保持 1，只有这份在补。
    pub(super) close_hover: HashMap<u32, HoverTween>,
    /// 清除 → 确认的交叉目标（false = 清除，true = 确认）
    pub(super) clear_armed: bool,
    pub(super) clear_from: f32,
    pub(super) clear_t0: Option<Instant>,
    /// 四态切换 → 新内容 160ms 淡入
    pub(super) state_t0: Option<Instant>,
    pub(super) prev_state: Option<CardState>,
    /// 上一版快照（检测消失做退出动画；mark_removed 从这取条目数据）
    pub(super) last_ids: Vec<u32>,
    pub(super) last_items: Vec<NotifyItem>,
    pub(super) last_at_ms: u64,
    /// 已展开「全部条目」的应用组 key（2026-11-29：单独一个应用多条消息的展开/收起）。
    /// 组消失时自动清掉（见 `observe`），免得同一个应用下次来消息时莫名其妙还是展开态。
    /// `pub` 只是给探针/单测读快照；要改请走 `toggle_group`（它会顺带安排行入场）。
    pub expanded: HashSet<String>,
}

impl Motion {
    pub fn new() -> Self {
        Self {
            scroll: 0.0,
            scroll_from: 0.0,
            scroll_to: 0.0,
            scroll_t0: None,
            initialized: false,
            seen: HashSet::new(),
            seen_groups: HashSet::new(),
            enter: HashMap::new(),
            group_enter: HashMap::new(),
            suppressed: HashMap::new(),
            exiting: HashMap::new(),
            group_header_exit: HashMap::new(),
            selected: HashSet::new(),
            exit_pending: HashMap::new(),
            hover: HashMap::new(),
            close_hover: HashMap::new(),
            clear_armed: false,
            clear_from: 0.0,
            clear_t0: None,
            state_t0: None,
            prev_state: None,
            last_ids: Vec::new(),
            last_items: Vec::new(),
            last_at_ms: 0,
            expanded: HashSet::new(),
        }
    }

    /// 数据更新入口：id diff → 入场/退出；四态切换；suppress 收敛与 2s 回滚。
    /// 首次调用只种子（`initialized = true`），**不播动画**。
    pub fn observe(&mut self, snap: Option<&NotifySnapshot>, state: CardState, now: Instant) {
        let items: &[NotifyItem] = snap.map(|s| s.items.as_slice()).unwrap_or(&[]);
        if !self.initialized {
            self.seen = items.iter().map(|i| i.id).collect();
            self.seen_groups = items.iter().map(group_key).collect();
            self.last_ids = items.iter().map(|i| i.id).collect();
            self.last_items = items.to_vec();
            self.last_at_ms = snap.map(|s| s.at_ms).unwrap_or(0);
            self.prev_state = Some(state);
            self.initialized = true;
            return;
        }

        // ① 四态切换：新内容 160ms 淡入（旧内容即时移除；抬头/分割线/卡框不动）
        if self.prev_state != Some(state) {
            self.prev_state = Some(state);
            self.state_t0 = Some(now);
        }

        let present: HashSet<u32> = items.iter().map(|i| i.id).collect();

        // ② suppress 收敛 / 2s 回滚
        let mut converged: Vec<u32> = Vec::new();
        let mut revert: Vec<u32> = Vec::new();
        for (&id, &t0) in self.suppressed.iter() {
            if !present.contains(&id) {
                converged.push(id);
            } else if ms_since(now, t0) >= SUPPRESS_MS {
                revert.push(id);
            }
        }
        for id in converged {
            // 快照收敛（删成功）只撤销「过滤」；退出塌缩动画还在 180ms 里跑完，
            // 不能在这里把 exiting 清掉，否则数据侧删得快时行会闪一下消失。
            self.suppressed.remove(&id);
            self.seen.remove(&id);
            self.exit_pending.remove(&id);
        }
        for id in revert {
            // 删除没生效（2s 还在）：撤销抑制，重放一次 180ms 入场
            self.suppressed.remove(&id);
            self.exiting.remove(&id);
            self.exit_pending.remove(&id);
            self.enter.insert(id, now);
        }

        // ③ mark_removed 早于 observe 时，从当前快照补回退出动画的数据
        if !self.exit_pending.is_empty() {
            let pending: Vec<(u32, Instant)> =
                self.exit_pending.iter().map(|(&k, &v)| (k, v)).collect();
            for (id, t0) in pending {
                if let Some(it) = items.iter().find(|i| i.id == id) {
                    self.exiting.entry(id).or_insert(ExitRow {
                        item: it.clone(),
                        t0,
                        slide: true,
                    });
                    self.exit_pending.remove(&id);
                }
            }
        }

        // ④ 新 id → 180ms 行高入场（首次 observe 已 return，不会触发）
        for it in items {
            if self.suppressed.contains_key(&it.id) {
                continue;
            }
            if self.seen.insert(it.id) {
                self.enter.insert(it.id, now);
            }
        }

        // ⑤ 从快照里消失的 id（容量挤出 / 系统侧清理）→ 180ms 退出
        let ids: Vec<u32> = items.iter().map(|i| i.id).collect();
        let mut vanished: Vec<(u32, NotifyItem)> = Vec::new();
        for old in &self.last_items {
            if present.contains(&old.id) || self.suppressed.contains_key(&old.id) {
                continue;
            }
            if self.seen.remove(&old.id) {
                vanished.push((old.id, old.clone()));
            }
        }
        for (id, item) in vanished {
            self.exiting.insert(
                id,
                ExitRow {
                    item,
                    t0: now,
                    slide: false,
                },
            );
            self.enter.remove(&id);
        }

        // ⑥ 新组组头 → 120ms 入场（组消失后再出现也要重新入场）
        // 清除退场期：整组条目都被 suppress，但退出行还在 180ms 右滑。若此刻同组来了新消息，
        // 不能把该组当「新组」重播入场（组头会 dx 瞬移回 0 + 重新淡入，闪烁）。把还在退场的
        // 行所属组 key 也算进 keys，保住 seen_groups，让新消息在同一组里正常入场。
        let keys: HashSet<String> = items
            .iter()
            .filter(|i| !self.suppressed.contains_key(&i.id))
            .map(group_key)
            .chain(
                self.exiting
                    .values()
                    .filter(|e| ms_since(now, e.t0) < EXIT_MS)
                    .map(|e| group_key(&e.item)),
            )
            .collect();
        self.seen_groups.retain(|k| keys.contains(k));
        for k in &keys {
            if self.seen_groups.insert(k.clone()) {
                self.group_enter.insert(k.clone(), now);
            }
        }
        self.group_enter.retain(|k, _| keys.contains(k));
        // 组整个消失（清空 / 全删）→ 忘掉「展开」状态：同一个应用下次再来消息时是折叠态
        self.expanded.retain(|k| keys.contains(k));

        // ⑦ 记上一版（内容也刷新，mark_removed 才有条目数据可画）
        let at = snap.map(|s| s.at_ms).unwrap_or(0);
        if self.last_ids != ids || self.last_at_ms != at {
            self.last_ids = ids;
            self.last_items = items.to_vec();
            self.last_at_ms = at;
        }
    }

    /// 是否还有动效在跑（live 用它决定 60fps 重绘还是静置节拍）。
    ///
    /// 注意：suppress 等待快照收敛期间**不算**动画 —— 收敛/2s 回滚由 1s 数据节拍里的
    /// `observe` 负责，没必要为此白烧 2 秒 60fps。
    pub fn animating(&self, now: Instant) -> bool {
        if self
            .scroll_t0
            .is_some_and(|t0| linear_progress(now, t0, SCROLL_MS) < 1.0)
        {
            return true;
        }
        if self
            .enter
            .values()
            .any(|t0| ms_since(now, *t0) < ENTER_ROW_MS)
        {
            return true;
        }
        if self
            .group_enter
            .values()
            .any(|t0| ms_since(now, *t0) < ENTER_GROUP_MS)
        {
            return true;
        }
        if self.exiting.values().any(|e| ms_since(now, e.t0) < EXIT_MS) {
            return true;
        }
        if self.hover.values().any(|h| h.active(now)) {
            return true;
        }
        if self.close_hover.values().any(|h| h.active(now)) {
            return true;
        }
        if self
            .clear_t0
            .is_some_and(|t0| ms_since(now, t0) < CLEAR_SWAP_MS)
        {
            return true;
        }
        if self
            .state_t0
            .is_some_and(|t0| ms_since(now, t0) < STATE_FADE_MS)
        {
            return true;
        }
        false
    }

    /// 当前滚动显示值（补间求值；不动状态，tree_hook/hit_at 只读用）。
    pub fn scroll_at(&self, now: Instant) -> f32 {
        match self.scroll_t0 {
            Some(t0) => {
                let u = linear_progress(now, t0, SCROLL_MS);
                self.scroll_from + (self.scroll_to - self.scroll_from) * ease_out_quart(u)
            }
            None => self.scroll,
        }
    }

    /// 滚轮 / 触控板：`delta_px > 0` = 内容向上滚（看更旧，offset 增大）。
    /// 连滚时在当前 **target** 上叠加，并从当前显示值重新起跑 180ms 补间。
    pub fn scroll_by(&mut self, delta_px: f32, max_px: f32, now: Instant) {
        let max = max_px.max(0.0);
        let current = self.scroll_at(now);
        let base = if self.scroll_t0.is_some() {
            self.scroll_to
        } else {
            current
        };
        let target = (base + delta_px).clamp(0.0, max);
        self.scroll = current;
        if (target - current).abs() <= 0.01 {
            self.scroll = target;
            self.scroll_from = target;
            self.scroll_to = target;
            self.scroll_t0 = None;
            return;
        }
        self.scroll_from = current;
        self.scroll_to = target;
        self.scroll_t0 = Some(now);
    }

    /// 立刻跳到某个滚动值（probe / 取证用：不播补间，出图就是目标位置）。
    pub fn jump_scroll(&mut self, offset_px: f32, max_px: f32) {
        let v = offset_px.clamp(0.0, max_px.max(0.0));
        self.scroll = v;
        self.scroll_from = v;
        self.scroll_to = v;
        self.scroll_t0 = None;
    }

    pub fn reset_scroll(&mut self) {
        self.scroll = 0.0;
        self.scroll_from = 0.0;
        self.scroll_to = 0.0;
        self.scroll_t0 = None;
    }

    /// 本地删除一条（live 在 `Hit::Remove` 里调用）：
    /// 立刻把 id 放进 suppress（快照过滤掉它、命中不认它），同时开始 180ms 塌缩退出。
    pub fn mark_removed(&mut self, id: u32, now: Instant) {
        if self.suppressed.contains_key(&id) {
            return;
        }
        self.suppressed.insert(id, now);
        self.enter.remove(&id);
        if let Some(item) = self.last_items.iter().find(|i| i.id == id).cloned() {
            self.exiting.insert(
                id,
                ExitRow {
                    item,
                    t0: now,
                    slide: true,
                },
            );
        } else {
            // 还没 observe 过这一版：先记下，下次 observe 从快照里补条目数据
            self.exit_pending.insert(id, now);
        }
    }

    /// 清除确认：所有当前可见行**立即**本地退场，不等 Windows 异步删除 / 下一次快照收敛
    /// （≤1.5s）。先放进 suppress（快照没更新前行不会闪回、命中也不认），再放进 exiting
    /// 走右滑出场（整行全程满高满不透明水平平移出卡外、不淡出；滑完瞬间塌掉、下方立即补位，
    /// 没有独立的收高度补位尾动画）。
    ///
    /// 「一个个」用**未来 t0** 实现，`linear_progress` 在到点前恒为 0（行原地不动），
    /// 到点后才滑出。`animating` / `prune` 对未来 t0 的 `ms_since` 饱和为 0，因此自动覆盖
    /// 整段错开窗口，无需额外字段。行数据取 `items`（live 传当前快照），这样即使 `last_items`
    /// 还是旧版也能拿到正确的时间序位置。
    ///
    /// **顺序：自下而上**（用户拍板）。items 按新→旧排列（i=0 最新=视觉最上），
    /// 第 i 行的错开序号 = n-1-i —— 最旧（视觉最底）序号 0 → t0=now 先滑，最新（最顶）
    /// 序号 n-1 → t0=now+(n-1)×60ms 最后滑。每行都是整段满高右滑、滑完瞬间补位（无尾巴）。
    ///
    /// 快照收敛后 `observe` 把 id 从 suppress 摘掉，但退出动画继续跑完，避免行闪一下消失；
    /// >2s 没收敛则按既有 suppress 回滚机制重放入场。
    pub fn mark_cleared(&mut self, items: &[NotifyItem], now: Instant) {
        if items.is_empty() {
            return; // 空快照无可退场内容，别白烧错开窗口 + 60fps 续帧
        }
        let n = items.len();
        for (i, it) in items.iter().enumerate() {
            if self.suppressed.contains_key(&it.id) {
                continue;
            }
            self.suppressed.insert(it.id, now);
            self.enter.remove(&it.id);
            // 自下而上：i=0（最新/最顶）最后，i=n-1（最旧/最底）最先
            let order = n - 1 - i;
            let start = now + Duration::from_secs_f32(order as f32 * CLEAR_STAGGER_MS / 1000.0);
            // 组头起点 = 本组最后一条（snapshot 下标最大）的错开时刻；记在 Motion 里，
            // 清除窗内同组来了新消息也不重算（避免组头 dx 瞬移 + 重新淡入）。
            let key = group_key(it);
            let last = self.group_header_exit.entry(key).or_insert(start);
            if start > *last {
                *last = start;
            }
            self.exiting.insert(
                it.id,
                ExitRow {
                    item: it.clone(),
                    t0: start,
                    slide: true,
                },
            );
        }
    }

    /// 配额挤出的行：上一帧进了可见配额、这一帧被新行顶掉的条目（还在快照里、只是排不进
    /// `per_app` 配额）。它们必须走和删除同一条 180ms 塌缩——否则会在入场那一帧瞬消，
    /// 整列先上跳一格（38 DIP）再随新行长高滑回来。`--probe notify-motion` 实测过这个抖动。
    ///
    /// 返回 `true` 表示这次新认领了退出行，调用方要重算一次 `build_groups`。
    pub(super) fn adopt_squeezed(
        &mut self,
        groups: &[GroupView],
        snap: Option<&NotifySnapshot>,
        now: Instant,
    ) -> bool {
        let Some(snap) = snap else {
            self.selected.clear();
            return false;
        };
        let mut selected: HashSet<u32> = HashSet::new();
        for g in groups {
            for r in &g.rows {
                if r.exit.is_none() {
                    selected.insert(r.uid);
                }
            }
        }
        let mut changed = false;
        for id in self
            .selected
            .difference(&selected)
            .copied()
            .collect::<Vec<u32>>()
        {
            if self.exiting.contains_key(&id) || self.suppressed.contains_key(&id) {
                continue;
            }
            let Some(item) = snap.items.iter().find(|i| i.id == id).cloned() else {
                continue;
            };
            self.enter.remove(&id);
            self.exiting.insert(
                id,
                ExitRow {
                    item,
                    t0: now,
                    slide: false,
                },
            );
            changed = true;
        }
        self.selected = selected;
        changed
    }

    /// 展开 / 收起一个应用组（2026-11-29）：组内还有被 `per_app` 配额折掉的条目时，
    /// 组尾那行「展开全部 N 条」点下去就把**整组**都排进视口，再点变回「收起」。
    ///
    /// 入场/塌缩沿用现成的两条 180ms 通道，不新写动画：
    /// - 展开：把原本被折掉的那几条 `id` 记进 `enter` → 行高 0→item_h 长出来；
    /// - 收起：不用在这里做，下一帧 `adopt_squeezed` 会把掉出配额的行认领成 `exiting`
    ///   （和删除、配额挤出同一条塌缩）。
    ///
    /// 返回切换后是否处于展开态。
    pub fn toggle_group(
        &mut self,
        key: &str,
        items: &[NotifyItem],
        per_app: usize,
        now: Instant,
    ) -> bool {
        let expanding = if self.expanded.contains(key) {
            self.expanded.remove(key);
            false
        } else {
            self.expanded.insert(key.to_owned());
            true
        };
        // 折叠时本来就可见的条数（配额乐观口径：组内最少 1 条、最多 per_app 条）
        let collapsed = per_app.clamp(1, 3);
        let group: Vec<&NotifyItem> = items.iter().filter(|i| group_key(i) == key).collect();
        if expanding {
            for it in group.iter().skip(collapsed) {
                self.enter.insert(it.id, now);
            }
        } else {
            // 收起：把「展开排队中的入场」撤掉，视觉交给 adopt_squeezed 的塌缩
            for it in group.iter() {
                self.enter.remove(&it.id);
            }
        }
        expanding
    }

    /// 清除按钮「清除 ↔ 确认」状态变化（live 在 3s 确认窗开关时调用；paint 也会按
    /// `Options.clear_armed` 自动同步）。两段文字同 rect 交叉淡化 120ms。
    pub fn set_clear_armed(&mut self, armed: bool, now: Instant) {
        if self.clear_armed == armed {
            return;
        }
        if !self.initialized {
            // 启动首帧就是确认态：直接落位，不播交叉
            self.clear_armed = armed;
            self.clear_from = if armed { 1.0 } else { 0.0 };
            self.clear_t0 = None;
            return;
        }
        self.clear_from = self.clear_swap_alpha(now);
        self.clear_armed = armed;
        self.clear_t0 = Some(now);
    }

    /// 清除 → 确认的交叉进度：0 = 全「清除」，1 = 全「确认」。
    pub fn clear_swap_alpha(&self, now: Instant) -> f32 {
        let target = if self.clear_armed { 1.0 } else { 0.0 };
        match self.clear_t0 {
            Some(t0) => {
                let u = linear_progress(now, t0, CLEAR_SWAP_MS);
                self.clear_from + (target - self.clear_from) * ease_out_quart(u)
            }
            None => target,
        }
    }

    /// 四态内容淡入进度（只在非正常态用；正常态的行动画走 enter/exit）。
    pub fn state_alpha(&self, now: Instant) -> f32 {
        match self.state_t0 {
            Some(t0) => ease_out_quart(linear_progress(now, t0, STATE_FADE_MS)),
            None => 1.0,
        }
    }

    /// 读 hover 透明度（0..1）。paint 每帧先算当前悬停行再更新。
    pub fn hover_alpha(&self, id: u32, now: Instant) -> f32 {
        self.hover
            .get(&id)
            .map(|h| h.value(now).clamp(0.0, 1.0))
            .unwrap_or(0.0)
    }

    /// 更新 hover 目标：新行淡入、其余行淡出（120ms，零位移，可多行同时补）。
    pub fn update_hover(&mut self, target: Option<u32>, now: Instant) {
        for (&id, h) in self.hover.iter_mut() {
            if Some(id) != target && h.to != 0.0 {
                let from = h.value(now);
                *h = HoverTween {
                    from,
                    to: 0.0,
                    t0: now,
                };
            }
        }
        if let Some(id) = target {
            match self.hover.get_mut(&id) {
                Some(h) => {
                    if h.to != 1.0 {
                        let from = h.value(now);
                        *h = HoverTween {
                            from,
                            to: 1.0,
                            t0: now,
                        };
                    }
                }
                None => {
                    self.hover.insert(
                        id,
                        HoverTween {
                            from: 0.0,
                            to: 1.0,
                            t0: now,
                        },
                    );
                }
            }
        }
    }

    /// 读 × 按钮自身 hover 进度（0..1）。paint 每帧先算当前鼠标是否落在 × 节点内再更新。
    pub fn close_hover_alpha(&self, id: u32, now: Instant) -> f32 {
        self.close_hover
            .get(&id)
            .map(|h| h.value(now).clamp(0.0, 1.0))
            .unwrap_or(0.0)
    }

    /// 更新 × 的 hover 目标：进入的节点 0→1、离开的 1→0（120ms，可多行同时补）。
    /// 与整行 hover 独立，鼠标在行内但不在 × 上时这份始终为 0。
    pub fn update_close_hover(&mut self, target: Option<u32>, now: Instant) {
        for (&id, h) in self.close_hover.iter_mut() {
            if Some(id) != target && h.to != 0.0 {
                let from = h.value(now);
                *h = HoverTween {
                    from,
                    to: 0.0,
                    t0: now,
                };
            }
        }
        if let Some(id) = target {
            match self.close_hover.get_mut(&id) {
                Some(h) => {
                    if h.to != 1.0 {
                        let from = h.value(now);
                        *h = HoverTween {
                            from,
                            to: 1.0,
                            t0: now,
                        };
                    }
                }
                None => {
                    self.close_hover.insert(
                        id,
                        HoverTween {
                            from: 0.0,
                            to: 1.0,
                            t0: now,
                        },
                    );
                }
            }
        }
    }

    /// 把过期补间清掉，并结算滚动（paint 每帧调一次；tree_hook 只读不调）。
    pub(super) fn prune(&mut self, now: Instant) {
        if let Some(t0) = self.scroll_t0 {
            if linear_progress(now, t0, SCROLL_MS) >= 1.0 {
                self.scroll = self.scroll_to;
                self.scroll_t0 = None;
            }
        }
        self.enter.retain(|_, t0| ms_since(now, *t0) < ENTER_ROW_MS);
        self.group_enter
            .retain(|_, t0| ms_since(now, *t0) < ENTER_GROUP_MS);
        self.exiting.retain(|_, e| ms_since(now, e.t0) < EXIT_MS);
        // 组头退场记录保留到「最后一个错开 t0 + EXIT_MS」之后；同组新消息在窗内到达也不会
        // 让组头闪回。到点时若该组仍有活动行（seen_groups 里），让它走一次正常 120ms 组头
        // 入场淡入，避免组头从「已滑出（alpha≈0）」一帧满血复位到 alpha=1 的突兀跳变。
        let expired: Vec<String> = self
            .group_header_exit
            .iter()
            .filter(|(_, t0)| ms_since(now, **t0) >= EXIT_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            self.group_header_exit.remove(&key);
            if self.seen_groups.contains(&key) {
                self.group_enter.insert(key, now);
            }
        }
        self.exit_pending
            .retain(|_, t0| ms_since(now, *t0) < SUPPRESS_MS);
        self.hover.retain(|_, h| h.to > 0.0 || h.active(now));
        self.close_hover.retain(|_, h| h.to > 0.0 || h.active(now));
        if self
            .clear_t0
            .is_some_and(|t0| ms_since(now, t0) >= CLEAR_SWAP_MS)
        {
            self.clear_from = if self.clear_armed { 1.0 } else { 0.0 };
            self.clear_t0 = None;
        }
        if self
            .state_t0
            .is_some_and(|t0| ms_since(now, t0) >= STATE_FADE_MS)
        {
            self.state_t0 = None;
        }
    }

    /// 内容变短（删除/清除）时把补间目标夹回合法区间，避免一直追一个够不到的值。
    pub(super) fn clamp_scroll(&mut self, max_px: f32) {
        let max = max_px.max(0.0);
        self.scroll_to = self.scroll_to.clamp(0.0, max);
        self.scroll_from = self.scroll_from.clamp(0.0, max);
        if self.scroll > max {
            self.scroll = max;
        }
    }
}

impl Default for Motion {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn group_enter_alpha(motion: &Motion, key: &str, now: Instant) -> f32 {
    match motion.group_enter.get(key) {
        Some(&t0) => ease_standard(linear_progress(now, t0, ENTER_GROUP_MS)),
        None => 1.0,
    }
}
