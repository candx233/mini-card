//! 意图规划：把「自 load 以来本进程改了什么」按段差分成最小意图列表（含条目移动排序）。

use crate::config::{Config, Dock};

use super::json::{ids_resolvable, json_diff, to_json};
use super::op::Op;
use super::role::Section;

/// 某个段「自 load 以来被本进程改了什么」→ 意图列表。
pub(super) fn plan_intents(cfg: &Config, sec: Section) -> Result<Vec<Op>, String> {
    let mut ops = Vec::new();
    match sec {
        Section::Cards => {
            let base = &cfg.bases.cards;
            // id 不能唯一定位（空 id / 重复 id）时退化：否则按 id 反查会认错条目，
            // 把一个条目的字段写到另一个身上（真机踩过：Dock 的 OpenCode 被钉钉顶掉）。
            if !ids_resolvable(base.iter().map(|c| c.id.as_str()))
                || !ids_resolvable(cfg.cards.iter().map(|c| c.id.as_str()))
            {
                if to_json(base)? != to_json(&cfg.cards)? {
                    ops.push(Op::CardsReplace {
                        cards: cfg.cards.clone(),
                    });
                }
                return Ok(ops);
            }
            for b in base {
                if !cfg.cards.iter().any(|m| m.id == b.id) {
                    ops.push(Op::CardRemove { id: b.id.clone() });
                }
            }
            for (i, m) in cfg.cards.iter().enumerate() {
                match base.iter().find(|b| b.id == m.id) {
                    None => ops.push(Op::CardAdd {
                        card: m.clone(),
                        insert: Some(i),
                    }),
                    Some(b) => {
                        let mut patch = json_diff(&to_json(b)?, &to_json(m)?);
                        if let Some(o) = patch.as_mut().and_then(|p| p.as_object_mut()) {
                            if o.contains_key("enabled") {
                                o.remove("enabled");
                                ops.push(Op::CardEnable {
                                    id: Some(m.id.clone()),
                                    kind: None,
                                    enabled: m.enabled,
                                });
                                if o.is_empty() {
                                    patch = None;
                                }
                            }
                        }
                        if let Some(patch) = patch {
                            ops.push(Op::CardUpdate {
                                id: m.id.clone(),
                                patch,
                            });
                        }
                    }
                }
            }
        }
        Section::Dock => {
            let base = &cfg.bases.dock;
            let mine = &cfg.dock;
            // 同 Cards：id 不能唯一定位就整段替换（宁可粗一点，也不认错条目）。
            if !ids_resolvable(base.items.iter().map(|i| i.id.as_str()))
                || !ids_resolvable(mine.items.iter().map(|i| i.id.as_str()))
            {
                if to_json(base)? != to_json(mine)? {
                    ops.push(Op::DockReplace { dock: mine.clone() });
                }
                return Ok(ops);
            }
            // 1) 非条目字段：一个 patch
            let bv = to_json(base)?;
            let mv = to_json(mine)?;
            if let Some(mut patch) = json_diff(&bv, &mv) {
                if let Some(o) = patch.as_object_mut() {
                    o.remove("items");
                }
                if patch.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                    ops.push(Op::DockUpdate { patch });
                }
            }
            // 2) 条目：删 / 增 / 改 / 挪
            for b in &base.items {
                if !mine.items.iter().any(|m| m.id == b.id) {
                    ops.push(Op::DockItemRemove { id: b.id.clone() });
                }
            }
            for (i, m) in mine.items.iter().enumerate() {
                match base.items.iter().find(|b| b.id == m.id) {
                    None => ops.push(Op::DockItemAdd {
                        item: m.clone(),
                        insert: Some(i),
                    }),
                    Some(b) => {
                        if let Some(mut patch) = json_diff(&to_json(b)?, &to_json(m)?) {
                            if let Some(o) = patch.as_object_mut() {
                                // `id` 是定位键，不通过 patch 改
                                o.remove("id");
                            }
                            if patch.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                                ops.push(Op::DockItemUpdate {
                                    id: m.id.clone(),
                                    patch,
                                });
                            }
                        }
                    }
                }
            }
            ops.extend(plan_item_moves(base, mine));
        }
        Section::Runtime => {
            let b = to_json(&cfg.bases.pomodoro)?;
            let m = to_json(&cfg.pomodoro)?;
            if b != m {
                ops.push(Op::RuntimeSet {
                    pomodoro: cfg.pomodoro.clone(),
                });
            }
        }
        Section::Settings => {
            // 设置段 = `[settings]` + 版本位：两者都可能被非壳角色改动（版本位是迁移顶上去的）。
            // patch 形状：`{ "settings": {<改了的字段>}, "size_version": 4, ... }` —— 嵌套一层
            // 是为了让「设置字段」与「版本位」在意图里一眼能分开。
            let mut patch = serde_json::Map::new();
            if let Some(p) = json_diff(&to_json(&cfg.bases.settings)?, &to_json(&cfg.settings)?) {
                patch.insert("settings".into(), p);
            }
            let b = &cfg.bases.versions;
            for (key, was, now) in [
                ("size_version", b.size, cfg.size_version),
                ("ui_version", b.ui, cfg.ui_version),
                (
                    "notify_size_version",
                    b.notify_size,
                    cfg.notify_size_version,
                ),
                (
                    "notify_dock_version",
                    b.notify_dock,
                    cfg.notify_dock_version,
                ),
                (
                    "dock_item_ids_version",
                    b.dock_item_ids,
                    cfg.dock_item_ids_version,
                ),
            ] {
                if was != now {
                    patch.insert(key.into(), serde_json::json!(now));
                }
            }
            if !patch.is_empty() {
                ops.push(Op::SettingsUpdate {
                    patch: serde_json::Value::Object(patch),
                });
            }
        }
        Section::Window => {
            if cfg.bases.window != cfg.main_window || cfg.bases.window_maxed != cfg.main_maxed {
                let mut o = serde_json::Map::new();
                if cfg.bases.window != cfg.main_window {
                    o.insert("main_window".into(), to_json(&cfg.main_window)?);
                }
                if cfg.bases.window_maxed != cfg.main_maxed {
                    o.insert("main_maxed".into(), serde_json::json!(cfg.main_maxed));
                }
                ops.push(Op::WindowUpdate {
                    patch: serde_json::Value::Object(o),
                });
            }
        }
    }
    Ok(ops)
}

/// 条目顺序差 → `dock.item.move` 序列：模拟「删完、插完」之后的状态，做一遍选择排序。
///
/// 只发真正需要的挪动（顺序没变就一条都不发），消费方按顺序执行一定收敛。
fn plan_item_moves(base: &Dock, mine: &Dock) -> Vec<Op> {
    // 模拟：先按 base 顺序留下双方都有的条目，再把新条目按 mine 的位次插进来
    let mut cur: Vec<(String, String)> = base
        .items
        .iter()
        .filter(|b| mine.items.iter().any(|m| m.id == b.id))
        .map(|b| (b.id.clone(), b.path.clone()))
        .collect();
    for (i, m) in mine.items.iter().enumerate() {
        if !base.items.iter().any(|b| b.id == m.id) {
            let at = i.min(cur.len());
            cur.insert(at, (m.id.clone(), m.path.clone()));
        }
    }
    let mut ops = Vec::new();
    for i in 0..mine.items.len() {
        let want = &mine.items[i].id;
        if cur.get(i).map(|(id, _)| id.as_str()) == Some(want.as_str()) {
            continue;
        }
        let Some(j) = cur.iter().position(|(id, _)| id == want) else {
            continue;
        };
        let it = cur.remove(j);
        let at = i.min(cur.len());
        cur.insert(at, it);
        ops.push(Op::DockItemMove {
            id: want.clone(),
            to: i,
        });
    }
    ops
}
