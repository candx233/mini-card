//! 意图模型（磁盘 JSON 形状）：`Intent` / `Op` 的编解码（name/body/parse）与应用语义。

use serde::{Deserialize, Serialize};

use crate::config::{CardInstance, CardKind, Config, Dock, DockItem, PomoState};

use super::dock_ids::dock_item_id;
use super::json::apply_patch;
use super::role::Section;

/// 一条意图（磁盘上的形状，也是 P3 管道的消息体）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Intent {
    #[serde(default)]
    pub schema_version: u32,
    pub seq: u64,
    pub op: String,
    #[serde(default)]
    pub body: serde_json::Value,
}

/// 意图的语义（`op` 字符串 ↔ 枚举，一一对应）。
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// `card.enable`：按绝对目标值设卡片的启用状态（主界面「显示在桌面」）
    CardEnable {
        id: Option<String>,
        kind: Option<CardKind>,
        enabled: bool,
    },
    /// `card.add`：新建一张卡（模板预览打开「显示在桌面」时用；同 id 重放只替换不重复建）
    CardAdd {
        card: CardInstance,
        insert: Option<usize>,
    },
    /// `card.remove`：物理删除一条卡片记录（当前主界面不会发，留给后续）
    CardRemove {
        id: String,
    },
    /// `card.update`：改卡片字段（位置 / 固定 / 刷新秒数 / 待办…）
    CardUpdate {
        id: String,
        patch: serde_json::Value,
    },
    /// `cards.replace`：整段替换卡片列表。
    ///
    /// 只在「id 不能唯一定位」时用（空 id / 重复 id）：那种配置下按 id 反查会认错条目，
    /// 差量意图会把 A 的字段写到 B 身上。宁可整段替换，也不认错人。
    CardsReplace {
        cards: Vec<CardInstance>,
    },
    /// `dock.update`：改 Dock 的非条目字段（开关 / 尺寸 / 放大 / 层级 / 位置…）
    DockUpdate {
        patch: serde_json::Value,
    },
    /// `dock.replace`：整段替换 Dock（含条目）—— 同样只在 id 不能唯一定位时用。
    DockReplace {
        dock: Dock,
    },
    /// `dock.item.add`：加一个 Dock 条目（主界面「添加应用」/ 拖入）
    DockItemAdd {
        item: DockItem,
        insert: Option<usize>,
    },
    DockItemRemove {
        id: String,
    },
    DockItemUpdate {
        id: String,
        patch: serde_json::Value,
    },
    DockItemMove {
        id: String,
        to: usize,
    },
    /// `settings.update`：绘制进程改到壳owned的设置（罕见，但通道要完整）
    SettingsUpdate {
        patch: serde_json::Value,
    },
    WindowUpdate {
        patch: serde_json::Value,
    },
    /// `runtime.set`：番茄钟运行态
    RuntimeSet {
        pomodoro: Option<PomoState>,
    },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::CardEnable { .. } => "card.enable",
            Op::CardAdd { .. } => "card.add",
            Op::CardRemove { .. } => "card.remove",
            Op::CardUpdate { .. } => "card.update",
            Op::CardsReplace { .. } => "cards.replace",
            Op::DockUpdate { .. } => "dock.update",
            Op::DockReplace { .. } => "dock.replace",
            Op::DockItemAdd { .. } => "dock.item.add",
            Op::DockItemRemove { .. } => "dock.item.remove",
            Op::DockItemUpdate { .. } => "dock.item.update",
            Op::DockItemMove { .. } => "dock.item.move",
            Op::SettingsUpdate { .. } => "settings.update",
            Op::WindowUpdate { .. } => "window.update",
            Op::RuntimeSet { .. } => "runtime.set",
        }
    }

    pub fn body(&self) -> serde_json::Value {
        match self {
            Op::CardEnable { id, kind, enabled } => {
                serde_json::json!({ "id": id, "kind": kind, "enabled": enabled })
            }
            Op::CardAdd { card, insert } => serde_json::json!({ "card": card, "insert": insert }),
            Op::CardRemove { id } => serde_json::json!({ "id": id }),
            Op::CardUpdate { id, patch } => serde_json::json!({ "id": id, "patch": patch }),
            Op::CardsReplace { cards } => serde_json::json!({ "cards": cards }),
            Op::DockUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::DockReplace { dock } => serde_json::json!({ "dock": dock }),
            Op::DockItemAdd { item, insert } => {
                serde_json::json!({ "item": item, "insert": insert })
            }
            Op::DockItemRemove { id } => serde_json::json!({ "id": id }),
            Op::DockItemUpdate { id, patch } => serde_json::json!({ "id": id, "patch": patch }),
            Op::DockItemMove { id, to } => serde_json::json!({ "id": id, "to": to }),
            Op::SettingsUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::WindowUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::RuntimeSet { pomodoro } => serde_json::json!({ "pomodoro": pomodoro }),
        }
    }

    /// 这条意图改的是哪个段 —— 决定**哪个角色**该吃它。
    ///
    /// 壳只吃 settings/window 的意图，绘制只吃 cards/dock/runtime 的：不是自己的段就
    /// 留在队列里别动（碰了就会变成「壳替绘制写卡片」→ 又要发新意图 → 死循环）。
    pub fn section(&self) -> Section {
        match self {
            Op::CardEnable { .. }
            | Op::CardAdd { .. }
            | Op::CardRemove { .. }
            | Op::CardUpdate { .. }
            | Op::CardsReplace { .. } => Section::Cards,
            Op::DockUpdate { .. }
            | Op::DockItemAdd { .. }
            | Op::DockItemRemove { .. }
            | Op::DockItemUpdate { .. }
            | Op::DockItemMove { .. }
            | Op::DockReplace { .. } => Section::Dock,
            Op::SettingsUpdate { .. } => Section::Settings,
            Op::WindowUpdate { .. } => Section::Window,
            Op::RuntimeSet { .. } => Section::Runtime,
        }
    }

    pub(super) fn parse(name: &str, body: &serde_json::Value) -> Result<Op, String> {
        let need = |f: &str| format!("{name} 缺少字段 {f}");
        let opt_str = |f: &str| body.get(f).and_then(|v| v.as_str()).map(str::to_owned);
        let patch = |f: &str| {
            body.get(f).cloned().ok_or_else(|| need(f)).and_then(|v| {
                if v.is_object() {
                    Ok(v)
                } else {
                    Err(need(f))
                }
            })
        };
        Ok(match name {
            "card.enable" => Op::CardEnable {
                id: opt_str("id"),
                kind: body
                    .get("kind")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| format!("{name}.kind 非法: {e}"))?,
                enabled: body
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| need("enabled"))?,
            },
            "card.add" => Op::CardAdd {
                card: serde_json::from_value(
                    body.get("card").cloned().ok_or_else(|| need("card"))?,
                )
                .map_err(|e| format!("{name}.card 非法: {e}"))?,
                insert: body
                    .get("insert")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize),
            },
            "card.remove" => Op::CardRemove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
            },
            "card.update" => Op::CardUpdate {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                patch: patch("patch")?,
            },
            "cards.replace" => Op::CardsReplace {
                cards: serde_json::from_value(
                    body.get("cards").cloned().ok_or_else(|| need("cards"))?,
                )
                .map_err(|e| format!("{name}.cards 非法: {e}"))?,
            },
            "dock.update" => Op::DockUpdate {
                patch: patch("patch")?,
            },
            "dock.replace" => Op::DockReplace {
                dock: serde_json::from_value(
                    body.get("dock").cloned().ok_or_else(|| need("dock"))?,
                )
                .map_err(|e| format!("{name}.dock 非法: {e}"))?,
            },
            "dock.item.add" => Op::DockItemAdd {
                item: serde_json::from_value(
                    body.get("item").cloned().ok_or_else(|| need("item"))?,
                )
                .map_err(|e| format!("{name}.item 非法: {e}"))?,
                insert: body
                    .get("insert")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize),
            },
            "dock.item.remove" => Op::DockItemRemove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
            },
            "dock.item.update" => Op::DockItemUpdate {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                patch: patch("patch")?,
            },
            "dock.item.move" => Op::DockItemMove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                to: body
                    .get("to")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| need("to"))? as usize,
            },
            "settings.update" => Op::SettingsUpdate {
                patch: patch("patch")?,
            },
            "window.update" => Op::WindowUpdate {
                patch: patch("patch")?,
            },
            "runtime.set" => Op::RuntimeSet {
                pomodoro: serde_json::from_value(
                    body.get("pomodoro")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null),
                )
                .map_err(|e| format!("{name}.pomodoro 非法: {e}"))?,
            },
            other => return Err(format!("未知 op: {other}")),
        })
    }

    /// 把这条意图应用到一个聚合配置上（消费方的唯一入口）。
    pub fn apply(&self, cfg: &mut Config) -> Result<(), String> {
        match self {
            Op::CardEnable { id, kind, enabled } => {
                let pos = match id {
                    Some(id) => cfg.cards.iter().position(|c| &c.id == id),
                    None => None,
                }
                .or_else(|| {
                    kind.as_ref()
                        .and_then(|k| cfg.cards.iter().position(|c| &c.kind == k))
                });
                match pos {
                    Some(i) => cfg.cards[i].enabled = *enabled,
                    // 卡片记录不存在（比如壳首次启动还没建卡）：不报错，等建卡后按默认启用
                    None => {}
                }
            }
            Op::CardAdd { card, insert } => {
                if let Some(i) = cfg.cards.iter().position(|c| c.id == card.id) {
                    cfg.cards[i] = card.clone();
                } else {
                    let at = insert.unwrap_or(cfg.cards.len()).min(cfg.cards.len());
                    cfg.cards.insert(at, card.clone());
                }
            }
            Op::CardRemove { id } => cfg.cards.retain(|c| &c.id != id),
            Op::CardUpdate { id, patch } => {
                let card = cfg
                    .cards
                    .iter_mut()
                    .find(|c| &c.id == id)
                    .ok_or_else(|| format!("card.update: 找不到卡片 {id}"))?;
                apply_patch(card, patch)?;
            }
            Op::CardsReplace { cards } => cfg.cards = cards.clone(),
            Op::DockUpdate { patch } => {
                // items 只走 dock.item.*：这里先摘掉，免得整数组覆盖掉对方刚做的增删
                let mut p = patch.clone();
                if let Some(o) = p.as_object_mut() {
                    o.remove("items");
                }
                apply_patch(&mut cfg.dock, &p)?;
            }
            Op::DockReplace { dock } => cfg.dock = dock.clone(),
            Op::DockItemAdd { item, insert } => {
                // 幂等两层：
                // ① 非空稳定 id 已存在（应用列表按启动目标派生 id，双击/过期视图重放）；
                // ② 同路径已存在——斜杠/大小写/尾部分隔符不影响比较。
                let norm = |p: &str| {
                    p.trim()
                        .replace('/', "\\")
                        .trim_end_matches('\\')
                        .to_lowercase()
                };
                let want = norm(&item.path);
                if cfg
                    .dock
                    .items
                    .iter()
                    .any(|it| (!item.id.is_empty() && it.id == item.id) || norm(&it.path) == want)
                {
                    return Ok(());
                }
                let mut it = item.clone();
                if it.id.is_empty() {
                    it.id = dock_item_id(&it, cfg.dock.items.len());
                }
                let at = insert
                    .unwrap_or(cfg.dock.items.len())
                    .min(cfg.dock.items.len());
                cfg.dock.items.insert(at, it);
            }
            Op::DockItemRemove { id } => cfg.dock.items.retain(|it| &it.id != id),
            Op::DockItemUpdate { id, patch } => {
                // `id` == ""（老 config 的空 id 条目，主界面按 index 定位）：按 id 找不到就跳过，
                // 不报错 —— 它不是「失败」，只是这条意图与当前盘上状态已经对不上。
                if let Some(it) = cfg.dock.items.iter_mut().find(|it| &it.id == id) {
                    apply_patch(it, patch)?;
                }
            }
            Op::DockItemMove { id, to } => {
                if let Some(i) = cfg.dock.items.iter().position(|it| &it.id == id) {
                    let it = cfg.dock.items.remove(i);
                    let at = (*to).min(cfg.dock.items.len());
                    cfg.dock.items.insert(at, it);
                }
            }
            Op::SettingsUpdate { patch } => {
                // patch 里混着两类键：`[settings]` 的字段 + 一次性版本位（迁移顶上去的）。
                // 版本位不能塞进 `Settings`（会被 serde 忽略掉），所以先摘出来单独盖。
                let mut rest = patch.as_object().cloned().unwrap_or_default();
                if let Some(s) = rest.remove("settings") {
                    apply_patch(&mut cfg.settings, &s)?;
                }
                let mut take_u32 = |key: &str| -> Option<u32> {
                    rest.remove(key)
                        .and_then(|v| v.as_u64())
                        .map(|v| v.min(u32::MAX as u64) as u32)
                };
                if let Some(v) = take_u32("size_version") {
                    cfg.size_version = v;
                }
                if let Some(v) = take_u32("ui_version") {
                    cfg.ui_version = v;
                }
                if let Some(v) = take_u32("notify_size_version") {
                    cfg.notify_size_version = v;
                }
                if let Some(v) = take_u32("notify_dock_version") {
                    cfg.notify_dock_version = v;
                }
                if let Some(v) = take_u32("dock_item_ids_version") {
                    cfg.dock_item_ids_version = v;
                }
                apply_patch(&mut cfg.settings, &serde_json::Value::Object(rest))?;
            }
            Op::WindowUpdate { patch } => {
                if let Some(v) = patch.get("main_window") {
                    cfg.main_window = serde_json::from_value(v.clone())
                        .map_err(|e| format!("window.update.main_window 非法: {e}"))?;
                }
                if let Some(v) = patch.get("main_maxed").and_then(|v| v.as_bool()) {
                    cfg.main_maxed = v;
                }
            }
            Op::RuntimeSet { pomodoro } => cfg.pomodoro = pomodoro.clone(),
        }
        Ok(())
    }
}
