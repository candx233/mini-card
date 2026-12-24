//! Batch 3 回归：分组 / 配额单一模型的黄金测试、冻结旧实现 oracle 等价性，以及
//! 「名义高度 / 可见行 / 实际绘制列表」一致性。既有 `tests` 模块保持原样。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use minicard_core::notify::{NotifyAccess, NotifyItem, NotifySnapshot};
use minicard_draw::layout::{layout, Measurer, Node, Placed, TextSpec};

use super::ids::*;
use super::layout::*;
use super::model::*;
use super::motion::*;
use super::*;

// ── 测试夹具（与 `tests.rs` 同口径的独立小工具）────────────────────────────

struct Fake;
impl Measurer for Fake {
    fn text(&mut self, t: &TextSpec, max_w: f32) -> (f32, f32) {
        let natural = 0.6 * t.size * t.s.chars().count() as f32;
        let w = if max_w > 0.0 {
            natural.min(max_w)
        } else {
            natural
        };
        (w, t.line_h)
    }
    fn ascent(&mut self, t: &TextSpec) -> f32 {
        t.line_h * 0.8
    }
}

fn item(id: u32, app: &str, aumid: &str, created: u64, unread: bool) -> NotifyItem {
    NotifyItem {
        id,
        app: app.into(),
        aumid: aumid.into(),
        title: format!("发送者{id}"),
        body: format!("正文{id}"),
        created_ms: created,
        unread,
    }
}

fn sample() -> Vec<NotifyItem> {
    // 新→旧：微信 3、邮件 2、QQ 1
    vec![
        item(6, "微信", "wechat", 6000, true),
        item(5, "微信", "wechat", 5000, false),
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(2, "邮件", "mail", 2000, false),
        item(1, "QQ", "qq", 1000, false),
    ]
}

fn sample_four() -> Vec<NotifyItem> {
    vec![
        item(6, "微信", "wechat", 6000, true),
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(1, "QQ", "qq", 1000, false),
    ]
}

fn snap_of(items: Vec<NotifyItem>) -> NotifySnapshot {
    NotifySnapshot {
        access: NotifyAccess::Allowed,
        items,
        at_ms: 1,
    }
}

fn empty_expanded() -> HashSet<String> {
    HashSet::new()
}

fn expanded_of(keys: &[&str]) -> HashSet<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

/// 单应用「画图」5 条（新→旧）。
fn single_app_five() -> Vec<NotifyItem> {
    (0..5u32)
        .map(|i| item(50 - i, "画图", "paint", 5000 - i as u64 * 100, i == 0))
        .collect()
}

/// 12 组 × 2 行 = 24 行（数据上限），内容远高于 240×300 视口。
fn many_items() -> Vec<NotifyItem> {
    let mut out = Vec::new();
    for gi in 0..ALL_GROUPS as u32 {
        for j in 0..2u32 {
            out.push(item(
                500 + gi * 2 + j,
                &format!("应用{gi}"),
                &format!("app{gi}"),
                100_000 - (gi * 2 + j) as u64 * 100,
                j == 0,
            ));
        }
    }
    out
}

/// 15 个应用、每个 1..4 条（合计 46 条），用来压 ALL_GROUPS / ALL_ROWS 的全局边界。
fn many_apps_varied() -> Vec<NotifyItem> {
    let mut out = Vec::new();
    let mut id = 2000u32;
    let mut created = 200_000u64;
    for gi in 0..15u32 {
        let count = 1 + (gi % 4);
        for j in 0..count {
            id += 1;
            created -= 37;
            out.push(item(
                id,
                &format!("应用{gi}"),
                &format!("app{gi}"),
                created,
                (gi + j) % 3 == 0,
            ));
        }
    }
    out
}

fn layout_of(node: &Node, t: &Tokens) -> Placed {
    let mut fake = Fake;
    layout(node, (t.w, t.h), &mut fake)
}

fn find_node(p: &Placed, id: u32) -> Option<&Placed> {
    if p.id == id {
        return Some(p);
    }
    p.children.iter().find_map(|c| find_node(c, id))
}

/// 视口内所有内容的实际底边（内容坐标），与 `tests.rs` 同口径。
fn content_bottom(pl: &Placed) -> f32 {
    let vp = find_node(pl, ID_VIEWPORT).expect("视口");
    let mut bottom = vp.children.first().map(|c| c.rect.y).unwrap_or(vp.rect.y);
    vp.walk(&mut |p: &Placed| {
        if group_of(p.id).is_some() || item_of(p.id).is_some() || toggle_of(p.id).is_some() {
            bottom = bottom.max(p.rect.y + p.rect.h);
        }
    });
    bottom
}

fn unique_group_keys(items: &[NotifyItem]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for it in items {
        let key = group_key(it);
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

// ── 冻结的旧实现（仅作测试 oracle；生产代码不再有这两套分组/配额逻辑）────────

fn legacy_take_rows(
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

/// 旧 `group_items_limit_ex` 的逐行冻结副本（事件顺序 / 边界都按原实现）。
fn legacy_group_items_limit_ex(
    items: &[NotifyItem],
    max_groups: usize,
    max_rows: usize,
    per_app: usize,
    expanded: &HashSet<String>,
) -> Vec<VisibleGroup> {
    if max_groups == 0 || max_rows == 0 {
        return Vec::new();
    }
    let per_app = per_app.clamp(1, 3);

    struct Acc {
        key: String,
        app: String,
        aumid: String,
        items: Vec<usize>,
        newest_ms: u64,
        unread: usize,
    }

    let mut order: Vec<String> = Vec::new();
    let mut accs: std::collections::HashMap<String, Acc> = std::collections::HashMap::new();
    for (idx, it) in items.iter().enumerate() {
        let key = group_key(it);
        match accs.get_mut(&key) {
            Some(acc) => {
                acc.items.push(idx);
                acc.unread += usize::from(it.unread);
            }
            None => {
                order.push(key.clone());
                accs.insert(
                    key.clone(),
                    Acc {
                        key,
                        app: if it.app.trim().is_empty() {
                            "其他".to_owned()
                        } else {
                            it.app.clone()
                        },
                        aumid: it.aumid.clone(),
                        newest_ms: it.created_ms,
                        unread: usize::from(it.unread),
                        items: vec![idx],
                    },
                );
            }
        }
    }

    let all: Vec<Acc> = order.into_iter().filter_map(|k| accs.remove(&k)).collect();
    let n = all.len().min(max_groups);
    let counts: Vec<usize> = all.iter().take(n).map(|a| a.items.len()).collect();
    let keys: Vec<String> = all.iter().take(n).map(|a| a.key.clone()).collect();
    let take = legacy_take_rows(&counts, &keys, max_rows, per_app, expanded);

    all.into_iter()
        .take(n)
        .zip(take)
        .filter(|(_, take)| *take > 0)
        .map(|(acc, take)| VisibleGroup {
            key: acc.key.clone(),
            app: acc.app,
            aumid: acc.aumid,
            newest_ms: acc.newest_ms,
            total: acc.items.len(),
            unread: acc.unread,
            toggle: expanded.contains(&acc.key) || acc.items.len() > take,
            items: acc.items.into_iter().take(take).collect(),
        })
        .collect()
}

/// 旧 `build_groups` 的冻结副本（含 suppress / 退出行插回 / 配额外退出行 / 组头退场判定）。
fn legacy_build_groups(
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
    now: Instant,
) -> Vec<GroupView> {
    let Some(snap) = snap else { return Vec::new() };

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

    struct Acc {
        key: String,
        app: String,
        aumid: String,
        newest_ms: u64,
        total: usize,
        rows: Vec<RowView>,
    }

    let mut order: Vec<String> = Vec::new();
    let mut accs: std::collections::HashMap<String, Acc> = std::collections::HashMap::new();
    for e in list {
        let Some(item) = resolve_row(Some(snap), motion, e.r) else {
            continue;
        };
        let key = group_key(item);
        let row = RowView {
            r: e.r,
            uid: e.uid,
            enter: e.enter,
            exit: e.exit,
            exit_slide: e.exit_slide,
        };
        match accs.get_mut(&key) {
            Some(acc) => {
                acc.total += 1;
                acc.rows.push(row);
            }
            None => {
                order.push(key.clone());
                accs.insert(
                    key.clone(),
                    Acc {
                        key,
                        app: if item.app.trim().is_empty() {
                            "其他".to_owned()
                        } else {
                            item.app.clone()
                        },
                        aumid: item.aumid.clone(),
                        newest_ms: item.created_ms,
                        total: 1,
                        rows: vec![row],
                    },
                );
            }
        }
    }

    let all: Vec<Acc> = order.into_iter().filter_map(|k| accs.remove(&k)).collect();
    let n = all.len().min(ALL_GROUPS);
    let per_app = opts.per_app.clamp(1, 3);
    let counts: Vec<usize> = all.iter().take(n).map(|a| a.rows.len()).collect();
    let keys: Vec<String> = all.iter().take(n).map(|a| a.key.clone()).collect();
    let take = legacy_take_rows(&counts, &keys, ALL_ROWS, per_app, &motion.expanded);

    all.into_iter()
        .take(n)
        .zip(take)
        .filter(|(_, take)| *take > 0)
        .map(|(acc, take)| {
            let mut rows: Vec<RowView> = acc.rows.iter().take(take).copied().collect();
            for r in acc.rows.iter().skip(take) {
                if r.exit.is_some() {
                    rows.push(*r);
                }
            }
            let recorded = motion.group_header_exit.get(&acc.key).copied();
            let header_exit = recorded.or_else(|| {
                if !rows.is_empty() && rows.iter().all(|r| r.exit.is_some()) {
                    rows.iter().filter_map(|r| r.exit).max()
                } else {
                    None
                }
            });
            let header_exit_slide = recorded.is_some()
                || (!rows.is_empty() && rows.iter().all(|r| r.exit.is_some() && r.exit_slide));
            let expanded = motion.expanded.contains(&acc.key);
            let shown = take.min(acc.rows.len());
            let toggle = header_exit.is_none() && (expanded || acc.total > shown);
            GroupView {
                key: acc.key,
                app: acc.app,
                aumid: acc.aumid,
                newest_ms: acc.newest_ms,
                total: acc.total,
                expanded,
                toggle,
                rows,
                header_exit,
                header_exit_slide,
            }
        })
        .collect()
}

fn nominal_group_height(t: &Tokens, rows: usize, toggle: bool) -> f32 {
    let mut h = t.group_gh
        + t.item_gap
        + rows as f32 * t.item_h
        + rows.saturating_sub(1) as f32 * t.item_gap;
    if toggle {
        h += t.item_gap + t.toggle_h;
    }
    h
}

fn legacy_content_height(
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    expanded: &HashSet<String>,
) -> f32 {
    let Some(snap) = snap else { return 0.0 };
    let all =
        legacy_group_items_limit_ex(&snap.items, ALL_GROUPS, ALL_ROWS, opts.per_app, expanded);
    let mut h = 0.0f32;
    for (i, vg) in all.iter().enumerate() {
        if i > 0 {
            h += t.group_gap;
        }
        h += nominal_group_height(t, vg.items.len(), vg.toggle);
    }
    h
}

fn model_content_height(t: &Tokens, groups: &[VisibleGroup], expanded: &HashSet<String>) -> f32 {
    let mut h = 0.0f32;
    for (i, vg) in groups.iter().enumerate() {
        if i > 0 {
            h += t.group_gap;
        }
        h += nominal_group_height(
            t,
            vg.items.len(),
            expanded.contains(&vg.key) || vg.total > vg.items.len(),
        );
    }
    h
}

// ── 1. 黄金表：单 app / 多 app、限额边界、expanded、空输入 ──────────────────

struct GoldenCase {
    name: &'static str,
    max_groups: usize,
    max_rows: usize,
    per_app: usize,
    expanded: &'static [&'static str],
    keys: &'static [&'static str],
    rows: &'static [usize],
    toggles: &'static [bool],
}

#[test]
fn golden_grouping_shapes_multi_app() {
    let items = sample(); // 微信 3 / 邮件 2 / QQ 1
    let cases: &[GoldenCase] = &[
        GoldenCase {
            name: "sample_collapsed_3x4",
            max_groups: 3,
            max_rows: 4,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 1, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_collapsed_3x8",
            max_groups: 3,
            max_rows: 8,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 2, 1],
            toggles: &[true, false, false],
        },
        GoldenCase {
            name: "sample_per_app_3",
            max_groups: 3,
            max_rows: 8,
            per_app: 3,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[3, 2, 1],
            toggles: &[false, false, false],
        },
        GoldenCase {
            name: "sample_per_app_1",
            max_groups: 3,
            max_rows: 8,
            per_app: 1,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[1, 1, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_per_app_0_clamps_to_1",
            max_groups: 3,
            max_rows: 8,
            per_app: 0,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[1, 1, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_per_app_4_clamps_to_3",
            max_groups: 3,
            max_rows: 8,
            per_app: 4,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[3, 2, 1],
            toggles: &[false, false, false],
        },
        GoldenCase {
            name: "sample_max_groups_2",
            max_groups: 2,
            max_rows: 8,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail"],
            rows: &[2, 2],
            toggles: &[true, false],
        },
        GoldenCase {
            name: "sample_max_rows_below_group_count",
            max_groups: 3,
            max_rows: 2,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail"],
            rows: &[1, 1],
            toggles: &[true, true],
        },
        GoldenCase {
            name: "sample_max_rows_1",
            max_groups: 3,
            max_rows: 1,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat"],
            rows: &[1],
            toggles: &[true],
        },
        GoldenCase {
            name: "sample_two_groups_budget_3",
            max_groups: 2,
            max_rows: 3,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail"],
            rows: &[2, 1],
            toggles: &[true, true],
        },
        GoldenCase {
            name: "sample_global_limits",
            max_groups: 12,
            max_rows: 24,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 2, 1],
            toggles: &[true, false, false],
        },
        GoldenCase {
            name: "sample_expand_first_global",
            max_groups: 12,
            max_rows: 24,
            per_app: 2,
            expanded: &["aumid:wechat"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[3, 2, 1],
            toggles: &[true, false, false],
        },
        GoldenCase {
            name: "sample_expand_first_budget_5",
            max_groups: 3,
            max_rows: 5,
            per_app: 2,
            expanded: &["aumid:wechat"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[3, 1, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_expand_first_budget_4",
            max_groups: 3,
            max_rows: 4,
            per_app: 2,
            expanded: &["aumid:wechat"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 1, 1],
            toggles: &[true, true, false],
        },
        // 展开第二组时它先于 round-robin 抢到剩余预算：第一组仍是 1 条。
        GoldenCase {
            name: "sample_expand_second_budget_4",
            max_groups: 3,
            max_rows: 4,
            per_app: 2,
            expanded: &["aumid:mail"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[1, 2, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_expand_second_budget_5",
            max_groups: 3,
            max_rows: 5,
            per_app: 2,
            expanded: &["aumid:mail"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 2, 1],
            toggles: &[true, true, false],
        },
        GoldenCase {
            name: "sample_expand_unknown_key_is_ignored",
            max_groups: 3,
            max_rows: 8,
            per_app: 2,
            expanded: &["aumid:not-present"],
            keys: &["aumid:wechat", "aumid:mail", "aumid:qq"],
            rows: &[2, 2, 1],
            toggles: &[true, false, false],
        },
        GoldenCase {
            name: "sample_max_groups_0",
            max_groups: 0,
            max_rows: 4,
            per_app: 2,
            expanded: &[],
            keys: &[],
            rows: &[],
            toggles: &[],
        },
        GoldenCase {
            name: "sample_max_rows_0",
            max_groups: 3,
            max_rows: 0,
            per_app: 2,
            expanded: &[],
            keys: &[],
            rows: &[],
            toggles: &[],
        },
    ];

    for case in cases {
        let expanded = expanded_of(case.expanded);
        let groups = group_items_limit_ex(
            &items,
            case.max_groups,
            case.max_rows,
            case.per_app,
            &expanded,
        );
        let keys: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        let rows: Vec<usize> = groups.iter().map(|g| g.items.len()).collect();
        let toggles: Vec<bool> = groups.iter().map(|g| g.toggle).collect();
        assert_eq!(keys, case.keys, "{}: keys", case.name);
        assert_eq!(rows, case.rows, "{}: rows", case.name);
        assert_eq!(toggles, case.toggles, "{}: toggles", case.name);
        // 组元数据与可见下标按时间新→旧、升序，且都在输入范围内。
        for g in &groups {
            let indices = &g.items;
            assert!(
                indices.windows(2).all(|w| w[0] < w[1]),
                "{}: 下标应升序",
                case.name
            );
            assert!(indices.iter().all(|&i| i < items.len()));
            assert_eq!(
                g.total,
                items.iter().filter(|it| group_key(it) == g.key).count()
            );
        }
    }
}

#[test]
fn golden_grouping_shapes_single_app() {
    let items = single_app_five(); // 单应用「画图」5 条
    let cases: &[GoldenCase] = &[
        GoldenCase {
            name: "single_collapsed",
            max_groups: 1,
            max_rows: 8,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:paint"],
            rows: &[2],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_expanded",
            max_groups: 1,
            max_rows: 8,
            per_app: 2,
            expanded: &["aumid:paint"],
            keys: &["aumid:paint"],
            rows: &[5],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_expanded_budget_3",
            max_groups: 1,
            max_rows: 3,
            per_app: 2,
            expanded: &["aumid:paint"],
            keys: &["aumid:paint"],
            rows: &[3],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_expanded_budget_2",
            max_groups: 1,
            max_rows: 2,
            per_app: 2,
            expanded: &["aumid:paint"],
            keys: &["aumid:paint"],
            rows: &[2],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_expanded_max_rows_1",
            max_groups: 1,
            max_rows: 1,
            per_app: 2,
            expanded: &["aumid:paint"],
            keys: &["aumid:paint"],
            rows: &[1],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_per_app_3",
            max_groups: 1,
            max_rows: 8,
            per_app: 3,
            expanded: &[],
            keys: &["aumid:paint"],
            rows: &[3],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_per_app_0_clamps_to_1",
            max_groups: 1,
            max_rows: 8,
            per_app: 0,
            expanded: &[],
            keys: &["aumid:paint"],
            rows: &[1],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_max_groups_2_only_one_exists",
            max_groups: 2,
            max_rows: 8,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:paint"],
            rows: &[2],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_max_rows_1",
            max_groups: 1,
            max_rows: 1,
            per_app: 2,
            expanded: &[],
            keys: &["aumid:paint"],
            rows: &[1],
            toggles: &[true],
        },
        GoldenCase {
            name: "single_max_rows_0",
            max_groups: 1,
            max_rows: 0,
            per_app: 2,
            expanded: &[],
            keys: &[],
            rows: &[],
            toggles: &[],
        },
        GoldenCase {
            name: "single_max_groups_0",
            max_groups: 0,
            max_rows: 8,
            per_app: 2,
            expanded: &[],
            keys: &[],
            rows: &[],
            toggles: &[],
        },
    ];

    for case in cases {
        let expanded = expanded_of(case.expanded);
        let groups = group_items_limit_ex(
            &items,
            case.max_groups,
            case.max_rows,
            case.per_app,
            &expanded,
        );
        let keys: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        let rows: Vec<usize> = groups.iter().map(|g| g.items.len()).collect();
        let toggles: Vec<bool> = groups.iter().map(|g| g.toggle).collect();
        assert_eq!(keys, case.keys, "{}: keys", case.name);
        assert_eq!(rows, case.rows, "{}: rows", case.name);
        assert_eq!(toggles, case.toggles, "{}: toggles", case.name);
        // 单应用展开时前 N 条就是输入前 N 条（新→旧）。
        if let Some(g) = groups.first() {
            let want: Vec<usize> = (0..g.items.len()).collect();
            assert_eq!(g.items, want, "{}: 单应用可见下标应为 0..n", case.name);
            assert_eq!(g.total, 5);
            assert_eq!(g.unread, 1);
        }
    }
}

#[test]
fn grouping_fallback_key_and_canonical_app_label_are_stable() {
    // aumid 空白走 name: 分组（保留原 app 字符串作 key）；空/纯空白 app 的展示名兜底「其他」。
    let items = vec![
        item(1, "", "", 3000, true),
        item(2, "  ", "   ", 2000, false),
        item(3, "系统", "", 1000, true),
    ];
    let got = group_items_limit_ex(&items, ALL_GROUPS, ALL_ROWS, 2, &empty_expanded());
    let keys: Vec<&str> = got.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(keys, vec!["name:", "name:  ", "name:系统"]);
    let apps: Vec<&str> = got.iter().map(|g| g.app.as_str()).collect();
    assert_eq!(apps, vec!["其他", "其他", "系统"]);
    let unread: Vec<usize> = got.iter().map(|g| g.unread).collect();
    assert_eq!(unread, vec![1, 0, 1]);
    assert_eq!(
        got.iter().map(|g| g.total).collect::<Vec<_>>(),
        vec![1, 1, 1]
    );
    assert_eq!(
        got.iter().map(|g| g.newest_ms).collect::<Vec<_>>(),
        vec![3000, 2000, 1000]
    );
    assert!(got
        .iter()
        .all(|g| g.aumid.trim().is_empty() && !g.toggle && g.items.len() == 1));
    assert_eq!(
        got,
        legacy_group_items_limit_ex(&items, ALL_GROUPS, ALL_ROWS, 2, &empty_expanded())
    );
}

#[test]
fn empty_input_and_zero_capacity_are_empty_and_stable() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let empty = snap_of(vec![]);
    let ex = empty_expanded();

    // 空输入：名义模型 / 高度 / 视图 / 命中树都为空。
    assert!(group_items(&[], MAX_GROUPS, MAX_ROWS).is_empty());
    assert!(group_items_limit(&[], ALL_GROUPS, ALL_ROWS, 2).is_empty());
    assert!(group_items_limit_ex(&[], ALL_GROUPS, ALL_ROWS, 2, &ex).is_empty());
    assert!(plan_groups(nominal_rows(&[]), ALL_GROUPS, ALL_ROWS, 2, &ex).is_empty());
    assert_eq!(content_height(&t, Some(&empty), opts, &ex), 0.0);
    assert_eq!(content_height(&t, None, opts, &ex), 0.0);
    assert_eq!(legacy_content_height(&t, Some(&empty), opts, &ex), 0.0);
    let motion = Motion::new();
    let now = Instant::now();
    assert!(build_groups(None, opts, &motion, now).is_empty());
    assert!(build_groups(Some(&empty), opts, &motion, now).is_empty());
    assert_eq!(max_scroll_px(&t, Some(&empty), opts, &motion), 0.0);
    assert_eq!(max_scroll_px(&t, None, opts, &motion), 0.0);
    let pl = layout_of(&tree_hook(&t, Some(&empty), opts, &motion, now), &t);
    assert!(find_node(&pl, ID_VIEWPORT).is_none(), "空态不画视口");
    assert!(find_node(&pl, ID_STATE).is_some(), "空态应有状态文案");

    // 零上限：即使有数据也不可见、不出组；build_groups 只认全局上限，不受其影响。
    let items = sample();
    for &(mg, mr) in &[(0usize, 0usize), (0, 4), (3, 0)] {
        assert!(group_items_limit_ex(&items, mg, mr, 2, &ex).is_empty());
        assert!(plan_groups(nominal_rows(&items), mg, mr, 2, &ex).is_empty());
        assert!(legacy_group_items_limit_ex(&items, mg, mr, 2, &ex).is_empty());
    }
    let snap = snap_of(items);
    let view = build_groups(Some(&snap), opts, &motion, now);
    assert_eq!(view.len(), 3, "视图配额固定走 ALL_GROUPS / ALL_ROWS");
    assert!(!tree_hook(&t, Some(&snap), opts, &motion, now)
        .children
        .is_empty());
}

// ── 2. 冻结旧实现的等价性 oracle ───────────────────────────────────────────

fn dataset_variants() -> Vec<(&'static str, Vec<NotifyItem>)> {
    vec![
        ("empty", vec![]),
        ("single", vec![item(1, "微信", "wechat", 1000, true)]),
        ("sample", sample()),
        ("sample_four", sample_four()),
        (
            "single_app_7",
            (0..7u32)
                .map(|i| item(70 - i, "画图", "paint", 7000 - i as u64 * 10, i % 2 == 0))
                .collect(),
        ),
        (
            "fallback_keys",
            vec![
                item(1, "", "", 3000, true),
                item(2, "  ", "   ", 2000, false),
                item(3, "系统", "", 1000, true),
            ],
        ),
        ("many_items_12_apps", many_items()),
        ("many_apps_varied_46_items", many_apps_varied()),
    ]
}

#[test]
fn legacy_group_items_limit_ex_oracle_equivalence() {
    let limit_cases: &[(usize, usize)] = &[
        (0, 0),
        (0, 1),
        (1, 0),
        (1, 1),
        (1, 2),
        (2, 1),
        (2, 2),
        (2, 3),
        (3, 2),
        (3, 3),
        (3, 4),
        (3, 5),
        (3, 8),
        (4, 8),
        (5, 10),
        (8, 4),
        (12, 1),
        (12, 2),
        (12, 4),
        (12, 24),
        (24, 24),
        (100, 100),
        (ALL_GROUPS, ALL_ROWS),
        (MAX_GROUPS, MAX_ROWS),
    ];
    for (name, items) in dataset_variants() {
        let keys = unique_group_keys(&items);
        let mut expanded_sets: Vec<HashSet<String>> = vec![
            empty_expanded(),
            expanded_of(&["aumid:not-present"]),
            expanded_of(&["name:not-present"]),
        ];
        if let Some(first) = keys.first() {
            expanded_sets.push([first.clone()].into_iter().collect());
            expanded_sets.push([keys[keys.len() - 1].clone()].into_iter().collect());
        }
        if keys.len() >= 2 {
            expanded_sets.push(
                [keys[0].clone(), keys[keys.len() - 1].clone()]
                    .into_iter()
                    .collect(),
            );
        }
        expanded_sets.push(keys.iter().cloned().collect());

        for &(mg, mr) in limit_cases {
            for pa in 0..=4usize {
                for ex in &expanded_sets {
                    let got = group_items_limit_ex(&items, mg, mr, pa, ex);
                    let want = legacy_group_items_limit_ex(&items, mg, mr, pa, ex);
                    assert_eq!(
                        got, want,
                        "group_items_limit_ex mismatch: data={name} limits=({mg},{mr}) per_app={pa} expanded={ex:?}"
                    );
                }
                assert_eq!(
                    group_items_limit(&items, mg, mr, pa),
                    legacy_group_items_limit_ex(&items, mg, mr, pa, &empty_expanded()),
                    "group_items_limit mismatch: data={name} limits=({mg},{mr}) per_app={pa}"
                );
                assert_eq!(
                    group_items(&items, mg, mr),
                    legacy_group_items_limit_ex(&items, mg, mr, 2, &empty_expanded()),
                    "group_items mismatch: data={name} limits=({mg},{mr})"
                );
            }
        }
    }
}

#[test]
fn plan_is_single_quota_source_and_respects_limits() {
    let limit_cases: &[(usize, usize)] = &[
        (0, 4),
        (4, 0),
        (1, 1),
        (1, 3),
        (2, 2),
        (2, 3),
        (3, 2),
        (3, 4),
        (3, 8),
        (5, 7),
        (12, 2),
        (12, 5),
        (12, 24),
        (40, 40),
    ];
    for (name, items) in dataset_variants() {
        let keys = unique_group_keys(&items);
        let mut expanded_sets = vec![empty_expanded()];
        if let Some(first) = keys.first() {
            expanded_sets.push([first.clone()].into_iter().collect());
        }
        expanded_sets.push(keys.iter().cloned().collect());
        for &(mg, mr) in limit_cases {
            for pa in [0usize, 1, 2, 3, 4, 9] {
                let clamped = pa.clamp(1, 3);
                for ex in &expanded_sets {
                    let plan = plan_groups(nominal_rows(&items), mg, mr, pa, ex);
                    let visible = group_items_limit_ex(&items, mg, mr, pa, ex);
                    assert_eq!(
                        plan.len(),
                        visible.len(),
                        "plan/VisibleGroup len: {name} ({mg},{mr}) pa={pa}"
                    );
                    if mg == 0 || mr == 0 {
                        assert!(plan.is_empty());
                        continue;
                    }
                    assert!(plan.len() <= mg.min(mr), "组数超限: {name} ({mg},{mr})");
                    let rows_total: usize = plan.iter().map(|g| g.rows.len()).sum();
                    assert!(
                        rows_total <= mr,
                        "行数超过 max_rows: {name} ({mg},{mr}) rows={rows_total}"
                    );
                    assert!(rows_total <= items.len());
                    for (p, v) in plan.iter().zip(&visible) {
                        assert!(!p.rows.is_empty(), "不应产出空组");
                        assert!(p.trailing_exits.is_empty(), "名义计划无退出行");
                        assert_eq!(p.key, v.key);
                        assert_eq!(p.app, v.app);
                        assert_eq!(p.aumid, v.aumid);
                        assert_eq!(p.newest_ms, v.newest_ms);
                        assert_eq!(p.total, v.total);
                        assert_eq!(p.unread, v.unread);
                        assert_eq!(p.toggle, v.toggle);
                        assert_eq!(p.expanded, ex.contains(&p.key));
                        assert_eq!(p.toggle, p.expanded || p.total > p.rows.len());
                        let indices: Vec<usize> =
                            p.rows.iter().map(|r| r.snap_idx.unwrap()).collect();
                        assert_eq!(indices, v.items);
                        assert_eq!(
                            p.rows.iter().map(|r| r.view.uid).collect::<Vec<_>>(),
                            v.items.iter().map(|&i| items[i].id).collect::<Vec<_>>()
                        );
                        assert!(
                            p.rows.windows(2).all(|w| w[0].snap_idx < w[1].snap_idx),
                            "组内可见行应保持输入顺序"
                        );
                        if !p.expanded {
                            assert!(
                                p.rows.len() <= clamped,
                                "折叠组不得超过 per_app: {name} pa={pa}"
                            );
                        }
                        // 组元数据与输入直接统计一致。
                        let members: Vec<&NotifyItem> =
                            items.iter().filter(|it| group_key(it) == p.key).collect();
                        assert_eq!(p.total, members.len());
                        assert_eq!(p.unread, members.iter().filter(|it| it.unread).count());
                        assert_eq!(p.newest_ms, members[0].created_ms);
                        let want_app = if members[0].app.trim().is_empty() {
                            "其他"
                        } else {
                            members[0].app.as_str()
                        };
                        assert_eq!(p.app, want_app);
                        assert_eq!(p.aumid, members[0].aumid);
                        assert_eq!(
                            p.rows.len(),
                            v.items.len(),
                            "计划行数应与 VisibleGroup 可见条目数一致"
                        );
                    }
                }
            }
        }
    }
}

fn assert_view_matches_legacy(
    label: &str,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
    now: Instant,
) {
    let got = build_groups(snap, opts, motion, now);
    let want = legacy_build_groups(snap, opts, motion, now);
    assert_eq!(got, want, "build_groups 与旧实现 oracle 不一致: {label}");
}

#[test]
fn legacy_build_groups_oracle_equivalence_across_animation_states() {
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let opts = Options::default(); // per_app = 2
    let four = snap_of(sample_four()); // 微信[6,4] 邮件[3] QQ[1]
    let sample_snap = snap_of(sample());
    let many = snap_of(many_items());

    // 0) 空快照 / None / 未 observe 的 Motion::new()。
    assert_view_matches_legacy("none-uninitialized", None, opts, &Motion::new(), t0);
    let empty = snap_of(vec![]);
    assert_view_matches_legacy(
        "empty-uninitialized",
        Some(&empty),
        opts,
        &Motion::new(),
        t0,
    );
    assert_view_matches_legacy("four-uninitialized", Some(&four), opts, &Motion::new(), t0);
    assert_view_matches_legacy("many-uninitialized", Some(&many), opts, &Motion::new(), t0);

    // 1) 静止态：observe 只种子，不播动画。
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    for at in [t0, ms(50), ms(500)] {
        assert_view_matches_legacy("static-four", Some(&four), opts, &m, at);
        assert_view_matches_legacy("static-sample", Some(&sample_snap), opts, &m, at);
        assert_view_matches_legacy("static-many", Some(&many), opts, &m, at);
        assert_view_matches_legacy("static-none", None, opts, &m, at);
    }

    // 2) 展开 / 再展开 / 收起：入场中的行与展开行 toggle 判定。
    let mut m = Motion::new();
    m.observe(Some(&sample_snap), CardState::Normal, t0);
    assert!(m.toggle_group("aumid:wechat", &sample_snap.items, opts.per_app, ms(10)));
    for at_ms in [10u64, 20, 60, 100, 190, 400] {
        assert_view_matches_legacy("expanded-wechat", Some(&sample_snap), opts, &m, ms(at_ms));
    }
    assert!(m.toggle_group("aumid:mail", &sample_snap.items, opts.per_app, ms(20)));
    for at_ms in [20u64, 80, 200, 500] {
        assert_view_matches_legacy(
            "expanded-wechat-mail",
            Some(&sample_snap),
            opts,
            &m,
            ms(at_ms),
        );
    }
    assert!(!m.toggle_group("aumid:wechat", &sample_snap.items, opts.per_app, ms(30)));
    for at_ms in [30u64, 90, 210, 430, 600] {
        assert_view_matches_legacy("collapsed-wechat", Some(&sample_snap), opts, &m, ms(at_ms));
    }
    // 不同 per_app（含越界 clamp）在视图里也必须与旧实现一致。
    for pa in [0usize, 1, 2, 3, 4] {
        let o = Options {
            per_app: pa,
            ..Default::default()
        };
        assert_view_matches_legacy(
            "expanded-per-app-variants",
            Some(&sample_snap),
            o,
            &m,
            ms(220),
        );
    }

    // 3) 配额挤出：adopt_squeezed 认领被顶掉的旧行为 exiting，配额外退出行留在组尾。
    let before = snap_of(vec![
        item(3, "微信", "wechat", 3000, true),
        item(2, "微信", "wechat", 2000, false),
        item(1, "微信", "wechat", 1000, false),
        item(9, "邮件", "mail", 900, false),
    ]);
    let after = snap_of(vec![
        item(4, "微信", "wechat", 4000, true),
        item(3, "微信", "wechat", 3000, true),
        item(2, "微信", "wechat", 2000, false),
        item(1, "微信", "wechat", 1000, false),
        item(9, "邮件", "mail", 900, false),
    ]);
    let mut m = Motion::new();
    m.observe(Some(&before), CardState::Normal, t0);
    // 首帧静止态：paint 会先调一次 adopt_squeezed 记下「上一帧进过配额」的行。
    let before_groups = build_groups(Some(&before), opts, &m, t0);
    assert!(
        !m.adopt_squeezed(&before_groups, Some(&before), t0),
        "静止首帧不该认领退出行"
    );
    m.observe(Some(&after), CardState::Normal, ms(200));
    let groups = build_groups(Some(&after), opts, &m, ms(200));
    assert!(
        m.adopt_squeezed(&groups, Some(&after), ms(200)),
        "新行应顶掉旧行"
    );
    assert!(m.exiting.contains_key(&2));
    for at_ms in [200u64, 216, 260, 320, 379, 380, 400] {
        assert_view_matches_legacy("squeezed", Some(&after), opts, &m, ms(at_ms));
    }
    m.prune(ms(400));
    for at_ms in [400u64, 500] {
        assert_view_matches_legacy("squeezed-pruned", Some(&after), opts, &m, ms(at_ms));
    }

    // 4) 单条删除 + 快照提前收敛（suppress 撤销但退出动画继续）。
    let fast = snap_of(vec![
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(1, "QQ", "qq", 1000, false),
    ]);
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    m.mark_removed(6, ms(200));
    for at_ms in [200u64, 230, 260, 290, 350, 379, 380, 400] {
        assert_view_matches_legacy("removed", Some(&four), opts, &m, ms(at_ms));
    }
    m.observe(Some(&fast), CardState::Normal, ms(300));
    for at_ms in [300u64, 320, 350, 370, 379, 380, 400] {
        assert_view_matches_legacy("removed-converged", Some(&fast), opts, &m, ms(at_ms));
    }
    m.prune(ms(400));
    assert_view_matches_legacy("removed-pruned", Some(&fast), opts, &m, ms(400));

    // 5) 系统侧消失（没有 mark_removed）：快照差分产生 slide=false 的退出行，含仅退出行插回原位。
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    m.observe(Some(&fast), CardState::Normal, ms(200));
    for at_ms in [200u64, 230, 300, 350, 379, 380, 400] {
        assert_view_matches_legacy("vanished", Some(&fast), opts, &m, ms(at_ms));
    }
    let empty_after = snap_of(vec![]);
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    m.observe(Some(&empty_after), CardState::Empty, ms(200));
    for at_ms in [200u64, 260, 379, 380, 400] {
        assert_view_matches_legacy("vanished-all", Some(&empty_after), opts, &m, ms(at_ms));
    }

    // 6) 清除全部（错开 60ms 自下而上）+ 旧快照仍滞留 + 2s 回滚重放入场。
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    m.mark_cleared(&four.items, ms(200));
    for at_ms in [
        200u64, 215, 230, 260, 290, 320, 350, 379, 380, 400, 419, 420, 440, 500,
    ] {
        assert_view_matches_legacy("cleared", Some(&four), opts, &m, ms(at_ms));
    }
    m.observe(Some(&four), CardState::Normal, ms(500)); // 旧快照未收敛：suppress 仍压住
    assert_view_matches_legacy("cleared-stale", Some(&four), opts, &m, ms(500));
    m.observe(Some(&four), CardState::Normal, ms(2200)); // >2s：撤销 suppress、重放入场
    for at_ms in [2200u64, 2300, 2400] {
        assert_view_matches_legacy("cleared-reverted", Some(&four), opts, &m, ms(at_ms));
    }

    // 7) 清除错开期内同组来新消息：组头退场 t0 保留、新消息正常入场。
    let mut m = Motion::new();
    m.observe(Some(&four), CardState::Normal, t0);
    m.mark_cleared(&four.items, ms(200));
    let mut items = four.items.clone();
    items.insert(0, item(99, "微信", "wechat", 9000, true));
    let with_new = snap_of(items);
    m.observe(Some(&with_new), CardState::Normal, ms(250));
    for at_ms in [250u64, 260, 300, 360, 420, 500, 600, 700] {
        assert_view_matches_legacy("cleared-new-arrival", Some(&with_new), opts, &m, ms(at_ms));
    }

    // 8) 多应用 / 全局上限 / 同时展开首尾组。
    let mut m = Motion::new();
    m.observe(Some(&many), CardState::Normal, t0);
    m.toggle_group("aumid:app0", &many.items, opts.per_app, t0);
    m.toggle_group("aumid:app11", &many.items, opts.per_app, t0);
    for at_ms in [0u64, 50, 150, 500] {
        assert_view_matches_legacy("many-expanded", Some(&many), opts, &m, ms(at_ms));
    }

    // 9) created_ms == 0 的仅退出行：插回规则走「追加到末尾」分支。
    let zero_snap = snap_of(vec![
        item(50, "旧应用", "old", 0, false),
        item(51, "微信", "wechat", 5000, true),
        item(52, "邮件", "mail", 4000, false),
    ]);
    let only_wx = snap_of(vec![item(51, "微信", "wechat", 5000, true)]);
    let mut m = Motion::new();
    m.observe(Some(&zero_snap), CardState::Normal, t0);
    m.mark_removed(50, ms(100));
    m.mark_removed(52, ms(100));
    m.observe(Some(&only_wx), CardState::Normal, ms(120));
    for at_ms in [120u64, 150, 200, 279, 280, 300] {
        assert_view_matches_legacy("zero-created-exit", Some(&only_wx), opts, &m, ms(at_ms));
    }
}

#[test]
fn content_height_matches_legacy_nominal_model_for_all_sizes() {
    let sizes = [
        (240.0f32, 120.0f32),
        (240.0, 180.0),
        (240.0, 240.0),
        (240.0, 300.0),
        (300.0, 300.0),
        (360.0, 460.0),
        (420.0, 520.0),
    ];
    // 现有注释钉死的静态容量口径。
    assert_eq!(capacity(&Tokens::notify(240.0, 300.0)), (3, 4));
    assert_eq!(capacity(&Tokens::notify(240.0, 240.0)), (2, 3));
    assert_eq!(capacity(&Tokens::notify(240.0, 180.0)), (1, 2));
    for &(w, h) in &sizes {
        let t = Tokens::notify(w, h);
        let (groups, rows) = capacity(&t);
        assert!(
            groups >= 1 && groups <= MAX_GROUPS,
            "{w}x{h} capacity groups={groups}"
        );
        assert!(
            rows >= groups && rows <= MAX_ROWS,
            "{w}x{h} capacity rows={rows}"
        );
    }

    for (name, items) in dataset_variants() {
        let snap = snap_of(items.clone());
        let keys = unique_group_keys(&items);
        let mut expanded_sets = vec![empty_expanded()];
        if let Some(first) = keys.first() {
            expanded_sets.push([first.clone()].into_iter().collect());
        }
        expanded_sets.push(keys.iter().cloned().collect());
        for &(w, h) in &sizes {
            let t = Tokens::notify(w, h);
            let vp = viewport_height(&t);
            for pa in 0..=4usize {
                let opts = Options {
                    per_app: pa,
                    ..Default::default()
                };
                for ex in &expanded_sets {
                    let h_model = content_height(&t, Some(&snap), opts, ex);
                    let h_legacy = legacy_content_height(&t, Some(&snap), opts, ex);
                    let visible = group_items_limit_ex(&snap.items, ALL_GROUPS, ALL_ROWS, pa, ex);
                    let h_visible = model_content_height(&t, &visible, ex);
                    assert!(
                        (h_model - h_legacy).abs() < 0.001,
                        "content_height 与旧实现不一致: data={name} size={w}x{h} pa={pa}: {h_model} vs {h_legacy}"
                    );
                    assert!(
                        (h_model - h_visible).abs() < 0.001,
                        "content_height 与可见组名义高不一致: data={name} size={w}x{h} pa={pa}"
                    );
                    let mut motion = Motion::new();
                    motion.expanded = ex.clone();
                    let max = max_scroll_px(&t, Some(&snap), opts, &motion);
                    let want_max = (h_model - vp).max(0.0);
                    assert!(
                        (max - want_max).abs() < 0.001,
                        "max_scroll 应=content_h-viewport_h: data={name} size={w}x{h} pa={pa}: {max} vs {want_max}"
                    );
                }
                assert_eq!(content_height(&t, None, opts, &empty_expanded()), 0.0);
            }
        }
    }
}

// ── 3. 模型高度 / 可见行 / 实际绘制列表 / 命中树一致性 ─────────────────────

fn assert_model_view_drawing_agree(
    label: &str,
    t: &Tokens,
    snap: &NotifySnapshot,
    opts: Options,
    expanded: &HashSet<String>,
) {
    let now = Instant::now();
    let mut motion = Motion::new();
    // 静态展示：展开状态记在 Motion::expanded（与生产路径一致），视图与高度共用同一份集合。
    motion.expanded = expanded.clone();
    let items = &snap.items;

    let plan = plan_groups(
        nominal_rows(items),
        ALL_GROUPS,
        ALL_ROWS,
        opts.per_app,
        expanded,
    );
    let model = group_items_limit_ex(items, ALL_GROUPS, ALL_ROWS, opts.per_app, expanded);
    let view = build_groups(Some(snap), opts, &motion, now);

    // 1) 单一 plan 同时喂名义模型与视图：三者逐组逐行对齐。
    assert_eq!(plan.len(), model.len(), "{label}: plan/model 组数");
    assert_eq!(view.len(), model.len(), "{label}: view/model 组数");
    for (i, ((p, m), v)) in plan.iter().zip(&model).zip(&view).enumerate() {
        assert_eq!(
            (p.key.as_str(), p.app.as_str(), p.aumid.as_str()),
            (m.key.as_str(), m.app.as_str(), m.aumid.as_str()),
            "{label}: 组{i} 元数据"
        );
        assert_eq!(
            (p.newest_ms, p.total, p.unread, p.expanded, p.toggle),
            (
                m.newest_ms,
                m.total,
                m.unread,
                expanded.contains(&m.key),
                m.toggle
            ),
            "{label}: 组{i} 名义元数据"
        );
        assert_eq!(
            (
                p.key.as_str(),
                p.app.as_str(),
                p.aumid.as_str(),
                p.newest_ms,
                p.total,
                p.expanded,
                p.toggle
            ),
            (
                v.key.as_str(),
                v.app.as_str(),
                v.aumid.as_str(),
                v.newest_ms,
                v.total,
                v.expanded,
                v.toggle
            ),
            "{label}: 组{i} 视图元数据"
        );
        assert!(p.trailing_exits.is_empty(), "{label}: 静态名义计划无退出行");
        assert!(
            v.header_exit.is_none() && !v.header_exit_slide,
            "{label}: 静态视图无组头退场"
        );

        let plan_indices: Vec<usize> = p
            .rows
            .iter()
            .map(|r| r.snap_idx.expect("快照下标"))
            .collect();
        let plan_uids: Vec<u32> = p.rows.iter().map(|r| r.view.uid).collect();
        let view_uids: Vec<u32> = v.rows.iter().map(|r| r.uid).collect();
        let model_uids: Vec<u32> = m.items.iter().map(|&idx| items[idx].id).collect();
        assert_eq!(
            plan_indices, m.items,
            "{label}: 组{i} plan 可见行 != VisibleGroup.items"
        );
        assert_eq!(
            plan_uids, model_uids,
            "{label}: 组{i} plan uid != 模型可见条目"
        );
        assert_eq!(
            view_uids, model_uids,
            "{label}: 组{i} 视图行 != 模型可见条目"
        );
        assert_eq!(view_uids, plan_uids, "{label}: 组{i} 视图行 != plan 可见行");
        assert!(v.rows.len() >= p.rows.len());
        for (j, r) in v.rows.iter().enumerate() {
            assert_eq!(
                r.r,
                RowRef::Snap(m.items[j]),
                "{label}: 组{i} 行{j} 应指向对应快照下标"
            );
            assert!(r.enter.is_none() && r.exit.is_none() && !r.exit_slide);
        }
    }

    // 2) 实际布局树：画出来的组 / 行 / 展开行与模型一致。
    let node = tree_hook(t, Some(snap), opts, &motion, now);
    let pl = layout_of(&node, t);
    let mut drawn_groups: Vec<usize> = Vec::new();
    let mut drawn_rows: Vec<Vec<u32>> = vec![Vec::new(); ALL_GROUPS];
    let mut drawn_toggles: Vec<usize> = Vec::new();
    pl.walk(&mut |p: &Placed| {
        if let Some(g) = group_of(p.id) {
            if p.id == id_group(g) {
                drawn_groups.push(g);
            }
        }
        if let Some((g, i)) = item_of(p.id) {
            if p.id == id_item(g, i) {
                drawn_rows[g].push(i as u32);
            }
        }
        if let Some(g) = toggle_of(p.id) {
            if p.id == id_toggle(g) {
                drawn_toggles.push(g);
            }
        }
    });
    let expected_groups: Vec<usize> = (0..model.len()).collect();
    assert_eq!(
        drawn_groups, expected_groups,
        "{label}: 绘制组头序列 != 模型组序列"
    );
    for (g, m) in model.iter().enumerate() {
        let expected_rows: Vec<u32> = (0..m.items.len() as u32).collect();
        assert_eq!(
            drawn_rows[g], expected_rows,
            "{label}: 组{g} 实际绘制行索引 != 模型可见行数"
        );
    }
    let expected_toggles: Vec<usize> = model
        .iter()
        .enumerate()
        .filter(|(_, m)| m.toggle)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        drawn_toggles, expected_toggles,
        "{label}: 实际绘制的展开行 != 模型 toggle"
    );
    let drawn_row_total: usize = drawn_rows.iter().map(|r| r.len()).sum();
    assert_eq!(
        drawn_row_total,
        model.iter().map(|m| m.items.len()).sum::<usize>(),
        "{label}: 总绘制行数"
    );
    assert!(
        drawn_rows.iter().skip(model.len()).all(|r| r.is_empty()),
        "{label}: 不应绘制模型外的组行"
    );
    assert!(drawn_toggles.iter().all(|&g| g < model.len()));

    // 3) 名义高度：= 同一份 plan 逐组求和，且覆盖实际内容底边（历史组头量高少 4px/组）。
    let content_h = content_height(t, Some(snap), opts, expanded);
    let mut want_h = 0.0f32;
    for (i, p) in plan.iter().enumerate() {
        if i > 0 {
            want_h += t.group_gap;
        }
        want_h += nominal_group_height(t, p.rows.len(), p.toggle);
    }
    assert!(
        (content_h - want_h).abs() < 0.001,
        "{label}: content_height {content_h} != plan 求和 {want_h}"
    );
    let vp = find_node(&pl, ID_VIEWPORT).expect("正常态应有视口");
    let actual = content_bottom(&pl) - vp.rect.y;
    assert!(
        content_h + 0.01 >= actual,
        "{label}: content_height={content_h} 低估实际内容底边 {actual}（会切掉最后一行）"
    );
    let slack_per_group = 4.0f32;
    assert!(
        content_h - actual <= slack_per_group * model.len() as f32 + 0.05,
        "{label}: content_height={content_h} 比实际底边 {actual} 多算超过 {slack_per_group}px/组（{} 组）",
        model.len()
    );
    let max = max_scroll_px(t, Some(snap), opts, &motion);
    let want_max = (content_h - viewport_height(t)).max(0.0);
    assert!(
        (max - want_max).abs() < 0.001,
        "{label}: max_scroll {max} != {want_max}"
    );
    assert!(
        (viewport_height(t) - vp.rect.h).abs() < 0.01,
        "{label}: viewport_height != 实际视口高"
    );
}

#[test]
fn model_height_visible_rows_and_drawn_list_agree_across_capacity_changes() {
    let sizes = [
        (240.0f32, 120.0f32),
        (240.0, 180.0),
        (240.0, 240.0),
        (240.0, 300.0),
        (300.0, 300.0),
        (360.0, 460.0),
        (420.0, 520.0),
    ];
    let mut datasets: Vec<(&'static str, Vec<NotifyItem>)> = vec![
        ("single", vec![item(1, "微信", "wechat", 1000, true)]),
        ("single_app_5", single_app_five()),
        ("sample", sample()),
        ("sample_four", sample_four()),
        ("many_items_12_apps", many_items()),
        ("many_apps_46_items", many_apps_varied()),
        (
            "fallback_keys",
            vec![
                item(1, "", "", 3000, true),
                item(2, "  ", "   ", 2000, false),
                item(3, "系统", "", 1000, true),
            ],
        ),
    ];
    datasets.push(("empty", vec![]));

    let mut checked_normal = 0usize;
    for (name, items) in &datasets {
        let snap = snap_of(items.clone());
        let keys = unique_group_keys(items);
        let mut expanded_sets = vec![empty_expanded()];
        if let Some(first) = keys.first() {
            expanded_sets.push([first.clone()].into_iter().collect());
        }
        if keys.len() >= 2 {
            expanded_sets.push(
                [keys[0].clone(), keys[keys.len() - 1].clone()]
                    .into_iter()
                    .collect(),
            );
        }
        expanded_sets.push(keys.iter().cloned().collect());

        for &(w, h) in &sizes {
            let t = Tokens::notify(w, h);
            for pa in 0..=4usize {
                let opts = Options {
                    per_app: pa,
                    ..Default::default()
                };
                for ex in &expanded_sets {
                    if items.is_empty() {
                        let now = Instant::now();
                        let motion = Motion::new();
                        assert!(build_groups(Some(&snap), opts, &motion, now).is_empty());
                        assert_eq!(content_height(&t, Some(&snap), opts, ex), 0.0);
                        let pl = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, now), &t);
                        assert!(find_node(&pl, ID_VIEWPORT).is_none());
                        assert!(find_node(&pl, ID_STATE).is_some());
                        let mut any_row = false;
                        pl.walk(&mut |p: &Placed| {
                            if let Some((g, i)) = item_of(p.id) {
                                if p.id == id_item(g, i) {
                                    any_row = true;
                                }
                            }
                        });
                        assert!(!any_row, "空态不应绘制条目行");
                        continue;
                    }
                    let label = format!("data={name} size={w}x{h} per_app={pa} expanded={ex:?}");
                    assert_model_view_drawing_agree(&label, &t, &snap, opts, ex);
                    checked_normal += 1;
                }
            }
        }
    }
    assert!(
        checked_normal >= 500,
        "一致性矩阵覆盖过少: {checked_normal}"
    );
}
