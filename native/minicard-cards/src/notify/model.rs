//! 通知卡的可见模型：四态、按应用分组与行配额、可见组与视口行模型。
//!
//! 分组 / 配额的**单一真源**是 [`plan_groups`]：它先按应用把输入行分组，再调用唯一的
//! 行预算函数 [`take_rows`]，产出 [`PlannedGroup`]（组元信息 + 配额内可见行 + 仅视图
//! 需要的配额外退出行）。两个使用方都只消费这份计划、不再各自算配额：
//! - 名义模型：`group_items_limit_ex` / `content_height` 用 `nominal_rows(items)` 喂入，
//!   输出 `VisibleGroup` 或按 `PlannedGroup` 求和名义高度；
//! - 实际视图：`build_groups` 用 `view_rows(snap, motion, now)`（suppress 过滤 + 退出行
//!   插回原时间位置）喂入，再把同一份计划映射成 `GroupView` / `RowView`。
//!
//! 两个输入宇宙的差异都是有意保留的既有语义：高度/滚动上限按**名义**快照计算（不受
//! 入场/退场瞬时行影响，见 `content_height` 的注释），而视图需要把退出中、suppressed 的
//! 行动画地表现出来（见 `view_rows` / `build_groups` 的注释）。

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use minicard_core::notify::{NotifyAccess, NotifyItem, NotifySnapshot};

use super::motion::{ms_since, ExitRow, Motion, EXIT_MS};
use super::tokens::{Options, Tokens};

/// 卡面一屏的组数 / 行数（240×300 = 3 组 4 条）。只给 `capacity()` 与布局单测用；
/// 连续滚动不再按它分页（所有组都排进视口，滚动只是平移）。
pub const MAX_GROUPS: usize = 3;
pub const MAX_ROWS: usize = 8;
/// 滚动数据上限：先按应用分组，再按屏裁；超过 12 个应用/24 条时只保留前 12 组。
pub const ALL_GROUPS: usize = 12;
pub const ALL_ROWS: usize = 24;

/// 视口节点 id：分割线之后、grow 占满剩余高度；组列表整体平移到这个视口里。
pub const ID_VIEWPORT: u32 = 9007;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardState {
    Normal,
    Empty,
    Unauthorized,
    Unavailable,
    /// 全局开关关闭（settings.notify_card=false）：卡片保留，但不读通知
    Disabled,
}

pub fn card_state(access: NotifyAccess, item_count: usize) -> CardState {
    match access {
        NotifyAccess::Allowed if item_count == 0 => CardState::Empty,
        NotifyAccess::Allowed => CardState::Normal,
        NotifyAccess::Denied | NotifyAccess::Unspecified => CardState::Unauthorized,
        NotifyAccess::Unavailable => CardState::Unavailable,
    }
}

/// 快照 → 卡面四态（`None` = 全局关闭 = Disabled）。`Motion::observe` / `paint` 共用。
pub fn display_state(snap: Option<&NotifySnapshot>) -> CardState {
    match snap {
        Some(s) => card_state(s.access, s.items.len()),
        None => CardState::Disabled,
    }
}

pub fn state_texts(state: CardState) -> (&'static str, &'static str) {
    match state {
        CardState::Normal => ("", ""),
        CardState::Empty => ("最近没有新通知", ""),
        CardState::Unauthorized => ("需要授权读取通知", "点此打开设置"),
        CardState::Unavailable => ("通知读取暂不可用", "稍后自动重试"),
        CardState::Disabled => ("通知卡未启用", "在设置中开启"),
    }
}

/// 一组可见应用（供绘制/命中复用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleGroup {
    /// 分组 key（`aumid:` / `name:`）：展开状态按它记
    pub key: String,
    pub app: String,
    pub aumid: String,
    pub newest_ms: u64,
    /// 该应用的通知总数（含未显示的）
    pub total: usize,
    pub unread: usize,
    /// 在 `snap.items` 里的下标，按时间新→旧
    pub items: Vec<usize>,
    /// 组尾是否要画「展开全部 N 条 / 收起」（折叠时还有没显示的条目，或已展开）
    pub toggle: bool,
}

/// 按应用分组 + 可见配额：先每组 1 条，再把剩余配额轮流加给前几组（组内最多 `per_app` 条）。
pub fn group_items(items: &[NotifyItem], max_groups: usize, max_rows: usize) -> Vec<VisibleGroup> {
    group_items_limit(items, max_groups, max_rows, 2)
}

pub fn group_items_limit(
    items: &[NotifyItem],
    max_groups: usize,
    max_rows: usize,
    per_app: usize,
) -> Vec<VisibleGroup> {
    group_items_limit_ex(items, max_groups, max_rows, per_app, &HashSet::new())
}

/// 分组 key（aumid 优先，空则按应用名）。
pub fn group_key(item: &NotifyItem) -> String {
    if item.aumid.trim().is_empty() {
        format!("name:{}", item.app)
    } else {
        format!("aumid:{}", item.aumid)
    }
}

/// 空应用名的展示兜底（沿用旧两套管线的同一口径）。
fn canonical_app(app: &str) -> String {
    if app.trim().is_empty() {
        "其他".to_owned()
    } else {
        app.to_owned()
    }
}

/// 行配额（全仓唯一实现，仅由 [`plan_groups`] 调用；两套管线不再各自算配额）：
///
/// ① 每组先给 1 条；
/// ② **展开中的组**在预算内优先吃满整组（2026-11-29「单独一个应用多条消息 + 展开」）；
/// ③ 剩余预算再轮流补到 `per_app` 条。
///
/// `take` 的长度是 `counts.len().min(max_rows)`；每个 slot 的取值恒在 `1..=counts[i]`。
pub(super) fn take_rows(
    counts: &[usize],
    keys: &[String],
    max_rows: usize,
    per_app: usize,
    expanded: &HashSet<String>,
) -> Vec<usize> {
    let n = counts.len().min(max_rows);
    let mut take = vec![0usize; n];
    let mut budget = max_rows;
    for slot in take.iter_mut() {
        if budget == 0 {
            break;
        }
        *slot = 1;
        budget -= 1;
    }
    // ② 展开组优先吃满：由上到下的顺序吃，预算用完为止
    for i in 0..n {
        if budget == 0 {
            break;
        }
        if expanded.contains(&keys[i]) && take[i] < counts[i] {
            let add = (counts[i] - take[i]).min(budget);
            take[i] += add;
            budget -= add;
        }
    }
    // ③ 其余组轮流补到 per_app
    while budget > 0 {
        let mut progressed = false;
        for i in 0..n {
            if budget == 0 {
                break;
            }
            if take[i] < counts[i].min(per_app) {
                take[i] += 1;
                budget -= 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    take
}

/// 统一分组/配额函数的输入行：一条快照条目（名义模型）或一条参与视图的行（含退出中）。
#[derive(Clone, Debug)]
pub(super) struct GroupSourceRow {
    /// 分组 key（`group_key(item)`）
    pub(super) key: String,
    /// 应用名（空名已兜底为「其他」）
    pub(super) app: String,
    pub(super) aumid: String,
    /// 该条目的创建时间（组 `newest_ms` 取组内首条的此值，与旧实现逐位一致）
    pub(super) created_ms: u64,
    pub(super) unread: bool,
    /// 在 `snap.items` 里的下标；仅退出动画中的行没有快照下标
    pub(super) snap_idx: Option<usize>,
    /// 视图行数据（`GroupView::rows` 直接使用）；名义模型不消费
    pub(super) view: RowView,
}

/// 单一分组/配额函数的输出：同时足够算名义内容高度与构建 `GroupView` / `VisibleGroup`。
#[derive(Clone, Debug)]
pub(super) struct PlannedGroup {
    pub(super) key: String,
    pub(super) app: String,
    pub(super) aumid: String,
    pub(super) newest_ms: u64,
    /// 组内总行数（含被配额折掉的行；视图口径下也含退出中的行）
    pub(super) total: usize,
    pub(super) unread: usize,
    pub(super) expanded: bool,
    /// 名义「展开全部 N 条 / 收起」行：已展开，或仍有被配额折掉的条目（`total > take`）。
    /// 视图层另加 `header_exit.is_none()` 条件（整组退场时不画这行）。
    pub(super) toggle: bool,
    /// 配额内的可见行（保持组内顺序：新→旧，退出行插回原位）
    pub(super) rows: Vec<GroupSourceRow>,
    /// 配额外**正在退出**的行（仅视图有；名义模型恒空）。留在组尾把 180ms 退场走完。
    pub(super) trailing_exits: Vec<GroupSourceRow>,
}

/// ★ 单一分组 / 配额函数（按应用分组 + 每 app 限额 + 展开优先 + 总行数/组数上限）。
///
/// 规则（顺序与旧两套管线逐位一致）：
/// 1. 行按出现顺序归入首次出现的应用组（组顺序 = 首次出现顺序；`HashMap` 只做查表，
///    输出顺序由 `order` 决定，不受随机哈希影响）；
/// 2. 每组的总数 / 未读数 / 首条创建时间 / 展示名只在首次建组时取首行，之后累加；
/// 3. 取前 `max_groups` 个组，调用唯一配额核 `take_rows(max_rows, per_app.clamp(1,3))`；
/// 4. 与 `take` zip 后只保留 `take > 0` 的组（实则前 `min(组数, max_groups, max_rows)` 组）；
/// 5. 每组：配额内前 `take` 行进 `rows`；其余行里 `exit.is_some()` 的进 `trailing_exits`；
///    `toggle = expanded || total > take`。
///
/// `max_groups == 0 || max_rows == 0` 返回空；`per_app` 统一夹到 `1..=3`。
pub(super) fn plan_groups(
    rows: Vec<GroupSourceRow>,
    max_groups: usize,
    max_rows: usize,
    per_app: usize,
    expanded: &HashSet<String>,
) -> Vec<PlannedGroup> {
    if max_groups == 0 || max_rows == 0 {
        return Vec::new();
    }
    let per_app = per_app.clamp(1, 3);

    struct Acc {
        key: String,
        app: String,
        aumid: String,
        newest_ms: u64,
        total: usize,
        unread: usize,
        rows: Vec<GroupSourceRow>,
    }

    let mut order: Vec<String> = Vec::new();
    let mut accs: HashMap<String, Acc> = HashMap::new();
    for row in rows {
        let key = row.key.clone();
        match accs.get_mut(&key) {
            Some(acc) => {
                acc.total += 1;
                acc.unread += usize::from(row.unread);
                acc.rows.push(row);
            }
            None => {
                order.push(key.clone());
                let created_ms = row.created_ms;
                let unread = usize::from(row.unread);
                let app = row.app.clone();
                let aumid = row.aumid.clone();
                accs.insert(
                    key.clone(),
                    Acc {
                        key,
                        app,
                        aumid,
                        newest_ms: created_ms,
                        total: 1,
                        unread,
                        rows: vec![row],
                    },
                );
            }
        }
    }

    let all: Vec<Acc> = order.into_iter().filter_map(|k| accs.remove(&k)).collect();
    let n = all.len().min(max_groups);
    let counts: Vec<usize> = all.iter().take(n).map(|a| a.rows.len()).collect();
    let keys: Vec<String> = all.iter().take(n).map(|a| a.key.clone()).collect();
    let take = take_rows(&counts, &keys, max_rows, per_app, expanded);

    all.into_iter()
        .take(n)
        .zip(take)
        .filter(|(_, take)| *take > 0)
        .map(|(acc, take)| {
            let expanded = expanded.contains(&acc.key);
            let total = acc.total;
            let mut rows = Vec::with_capacity(take);
            let mut trailing_exits = Vec::new();
            for (i, row) in acc.rows.into_iter().enumerate() {
                if i < take {
                    rows.push(row);
                } else if row.view.exit.is_some() {
                    // 配额外**正在塌缩**的行（被新行顶掉的旧行 / 清除中还没排进配额的行）：
                    // 留在组尾把退场动画走完，整组高度在交换期间保持恒定。
                    trailing_exits.push(row);
                }
            }
            PlannedGroup {
                key: acc.key,
                app: acc.app,
                aumid: acc.aumid,
                newest_ms: acc.newest_ms,
                total,
                unread: acc.unread,
                expanded,
                toggle: expanded || total > take,
                rows,
                trailing_exits,
            }
        })
        .collect()
}

/// 名义模型的输入行：直接取快照条目（不过滤 suppress、不插入退出行）。与旧
/// `group_items_limit_ex` 完全同口径，专供 `VisibleGroup` 与名义内容高度使用。
pub(super) fn nominal_rows(items: &[NotifyItem]) -> Vec<GroupSourceRow> {
    items
        .iter()
        .enumerate()
        .map(|(idx, it)| GroupSourceRow {
            key: group_key(it),
            app: canonical_app(&it.app),
            aumid: it.aumid.clone(),
            created_ms: it.created_ms,
            unread: it.unread,
            snap_idx: Some(idx),
            view: RowView {
                r: RowRef::Snap(idx),
                uid: it.id,
                enter: None,
                exit: None,
                exit_slide: false,
            },
        })
        .collect()
}

/// 同 `group_items_limit`，但支持「某几个组已展开」（组 key 见 `group_key`）。
/// 输出直接由 [`plan_groups`] 映射，不再自行分组或算配额。
pub fn group_items_limit_ex(
    items: &[NotifyItem],
    max_groups: usize,
    max_rows: usize,
    per_app: usize,
    expanded: &HashSet<String>,
) -> Vec<VisibleGroup> {
    plan_groups(nominal_rows(items), max_groups, max_rows, per_app, expanded)
        .into_iter()
        .map(|p| VisibleGroup {
            key: p.key,
            app: p.app,
            aumid: p.aumid,
            newest_ms: p.newest_ms,
            total: p.total,
            unread: p.unread,
            toggle: p.toggle,
            items: p.rows.iter().filter_map(|r| r.snap_idx).collect(),
        })
        .collect()
}

/// 内容总高（所有组按 `plan_groups(nominal_rows(snap.items), ALL_GROUPS, ALL_ROWS,
/// opts.per_app, expanded)` 的名义排布求和；与 `group_items_limit_ex` 同一份计划）。
///
/// 注意用**名义** item_h / group_gh：入场/退场的瞬时高度不让滚动 clamp 跟着抖，
/// 动画期间多出来的空白最多 180ms 且都在视口外。
pub fn content_height(
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    expanded: &HashSet<String>,
) -> f32 {
    let Some(snap) = snap else { return 0.0 };
    let all = plan_groups(
        nominal_rows(&snap.items),
        ALL_GROUPS,
        ALL_ROWS,
        opts.per_app,
        expanded,
    );
    let mut h = 0.0f32;
    for (i, pg) in all.iter().enumerate() {
        if i > 0 {
            h += t.group_gap;
        }
        h += group_height(t, pg);
    }
    h
}

/// 一组的名义高：组头 + 行 + （有「展开/收起」时）+ 展开行。
///
/// 行间距只算在「相邻两行之间」：组头与首行之间有一道 `item_gap`，展开行同理。
fn group_height(t: &Tokens, pg: &PlannedGroup) -> f32 {
    let n = pg.rows.len();
    let mut h =
        t.group_gh + t.item_gap + n as f32 * t.item_h + n.saturating_sub(1) as f32 * t.item_gap;
    if pg.toggle {
        h += t.item_gap + t.toggle_h;
    }
    h
}

// ── 视口内的行模型（含入场/退场的瞬时状态） ───────────────────────────────

/// 行数据来源：快照下标 / 正在退出的条目（数据存在 Motion 里）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowRef {
    Snap(usize),
    Exit(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowView {
    pub(super) r: RowRef,
    /// 条目 id（hover / 命中都按它对齐）
    pub(super) uid: u32,
    /// 入场起始时刻（180ms）
    pub(super) enter: Option<Instant>,
    /// 退出起始时刻（180ms）
    pub(super) exit: Option<Instant>,
    /// 退出形态：纯右滑（单条删除 / 清除全部） vs 同拍塌缩（配额挤出 / 系统消失）
    pub(super) exit_slide: bool,
}

/// 视口里的一组：组头 + 若干行（组顺序 / 行配额由 [`plan_groups`] 决定）。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GroupView {
    pub(super) key: String,
    pub(super) app: String,
    pub(super) aumid: String,
    pub(super) newest_ms: u64,
    pub(super) total: usize,
    /// 这一组是否处于「展开全部」状态（按组 key 记在 `Motion::expanded`）
    pub(super) expanded: bool,
    /// 组尾是否画「展开全部 N 条 / 收起」那一行
    pub(super) toggle: bool,
    pub(super) rows: Vec<RowView>,
    /// 组头（应用图标 + 名字）的右滑退场起点：取本组**最后一条**退出行的 t0。
    /// 只有整组所有行都在退出时才 Some —— 单条删除时组还在，组头不动。
    /// 这样组头随本组最后一条消息一起滑出，不会「消息没了、图标名字留到最后才清」。
    pub(super) header_exit: Option<Instant>,
    /// 组头退场形态：随本组最后一条（slide）一起纯右滑；配额挤出等则同拍塌缩。
    pub(super) header_exit_slide: bool,
}

pub(super) fn resolve_row<'a>(
    snap: Option<&'a NotifySnapshot>,
    motion: &'a Motion,
    r: RowRef,
) -> Option<&'a NotifyItem> {
    match r {
        RowRef::Snap(i) => snap?.items.get(i),
        RowRef::Exit(id) => motion.exiting.get(&id).map(|e| &e.item),
    }
}

/// 视图模型的输入行：快照（suppress 过滤）按时间序排，退出中的行按 `created_ms` 插回
/// 原位置（包括已不在快照里的退出行）。过滤 / 插回规则是既有动画语义，逐行保留。
fn view_rows(snap: &NotifySnapshot, motion: &Motion, now: Instant) -> Vec<GroupSourceRow> {
    struct Entry {
        uid: u32,
        created: u64,
        r: RowRef,
        enter: Option<Instant>,
        exit: Option<Instant>,
        exit_slide: bool,
    }

    let mut list: Vec<Entry> = Vec::new();
    for (idx, it) in snap.items.iter().enumerate() {
        if motion.suppressed.contains_key(&it.id) {
            continue;
        }
        // 正在退场的行（删除 / 被配额挤出）：即使还在快照里也按退出行画
        let ex = motion.exiting.get(&it.id);
        let exit = ex.map(|e| e.t0);
        list.push(Entry {
            uid: it.id,
            created: it.created_ms,
            r: if exit.is_some() {
                RowRef::Exit(it.id)
            } else {
                RowRef::Snap(idx)
            },
            enter: motion.enter.get(&it.id).copied(),
            exit,
            exit_slide: ex.map(|e| e.slide).unwrap_or(false),
        });
    }

    // 退出中的行按 created_ms 插回原位置：这一行原地塌缩，下面的行连续上移。
    let mut exits: Vec<(u32, &ExitRow)> = motion
        .exiting
        .iter()
        .filter(|(_, e)| ms_since(now, e.t0) < EXIT_MS)
        .map(|(&id, e)| (id, e))
        .collect();
    exits.sort_by(|a, b| b.1.item.created_ms.cmp(&a.1.item.created_ms));
    for (id, e) in exits {
        if list.iter().any(|x| x.uid == id) {
            continue;
        }
        let ent = Entry {
            uid: id,
            created: e.item.created_ms,
            r: RowRef::Exit(id),
            enter: None,
            exit: Some(e.t0),
            exit_slide: e.slide,
        };
        let pos = if ent.created == 0 {
            None
        } else {
            list.iter().position(|x| x.created < ent.created)
        };
        match pos {
            Some(p) => list.insert(p, ent),
            None => list.push(ent),
        }
    }

    let mut rows = Vec::new();
    for e in list {
        let Some(item) = resolve_row(Some(snap), motion, e.r) else {
            continue;
        };
        rows.push(GroupSourceRow {
            key: group_key(item),
            app: canonical_app(&item.app),
            aumid: item.aumid.clone(),
            created_ms: item.created_ms,
            unread: item.unread,
            snap_idx: match e.r {
                RowRef::Snap(idx) => Some(idx),
                RowRef::Exit(_) => None,
            },
            view: RowView {
                r: e.r,
                uid: e.uid,
                enter: e.enter,
                exit: e.exit,
                exit_slide: e.exit_slide,
            },
        });
    }
    rows
}

/// 生成视口内的组/行模型：视图输入行交给 [`plan_groups`] 做唯一一次分组 + 配额，
/// 再把同一份计划映射成 `GroupView`（配额内行 + 计划给出的配额外退出行），
/// 并补齐只属于视图的组头退场 / 展开行显示判定（不参与任何配额计算）。
pub(super) fn build_groups(
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
    now: Instant,
) -> Vec<GroupView> {
    let Some(snap) = snap else { return Vec::new() };
    let plans = plan_groups(
        view_rows(snap, motion, now),
        ALL_GROUPS,
        ALL_ROWS,
        opts.per_app,
        &motion.expanded,
    );

    plans
        .into_iter()
        .map(|p| {
            // 配额内的行 + 配额外**正在塌缩**的行（被新行顶掉的旧行）：后者留在末尾把
            // 180ms 走完，整组高度在交换期间保持恒定，下面的组不会被顶得先上跳再回落。
            let mut rows: Vec<RowView> = p.rows.iter().map(|r| r.view).collect();
            rows.extend(p.trailing_exits.iter().map(|r| r.view));
            // 组头退场：本组**所有**可见行都在退出时，组头随「最后一条（错开最晚）」一起右滑。
            // 用最大 t0（错开最晚 = 视觉最末那条）；单条删除仍有活动行 → 组头保持不动。
            // 注意退场行按 created_ms 从新到旧排序，视觉上第一条在最上，错开 t0 最小。
            // 组头退场：优先用 Motion 里记录的 clear 起点（清除窗内来了新消息也不变，避免闪回）；
            // 否则（单条删除删光了最后一行）按「整组都在退 → 取最大 t0」现算。
            let recorded = motion.group_header_exit.get(&p.key).copied();
            let header_exit = recorded.or_else(|| {
                if !rows.is_empty() && rows.iter().all(|r| r.exit.is_some()) {
                    rows.iter().filter_map(|r| r.exit).max()
                } else {
                    None
                }
            });
            // Motion 里记录的 clear 起点一律是纯右滑；现算的（单删最后一条 / 系统消失）
            // 则跟本组退出行的形态：全是 slide 才让组头也 slide，否则同拍塌缩。
            let header_exit_slide = recorded.is_some()
                || (!rows.is_empty() && rows.iter().all(|r| r.exit.is_some() && r.exit_slide));
            // 「展开全部 N 条」只在组内还有被折掉的条目时出现；展开后同一行变成「收起」。
            // 整组都在退场（header_exit）时不再画这一行，免得组头都滑走了还留个尾巴。
            let toggle = header_exit.is_none() && p.toggle;
            GroupView {
                key: p.key,
                app: p.app,
                aumid: p.aumid,
                newest_ms: p.newest_ms,
                total: p.total,
                expanded: p.expanded,
                toggle,
                rows,
                header_exit,
                header_exit_slide,
            }
        })
        .collect()
}
