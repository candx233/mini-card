//! Dock 条目确定性 id 生成与空 id 自愈（保证差量意图能按 id 唯一定位）。

use crate::config::{Config, DockItem};

/// 给空 id 的 Dock 条目生成一个确定性 id（与 config::normalize_dock_item_ids 同风格）。
pub(super) fn dock_item_id(it: &DockItem, idx: usize) -> String {
    let h = crate::config::fnv1a64(format!("{}\0{}\0{}", it.path, it.name, idx).as_bytes());
    format!("{:08x}", (h ^ (h >> 32)) as u32)
}

/// 生成一个确定性、不与 `taken` 冲突的 8 位 id（同 path/name 靠盐值区分）。
fn gen_dock_item_id<'a>(taken: impl Iterator<Item = &'a str>, path: &str, name: &str) -> String {
    let set: std::collections::HashSet<&str> = taken.collect();
    let mut salt = 0u32;
    loop {
        let h = crate::config::fnv1a64(format!("{path}\0{name}\0{salt}").as_bytes());
        let cand = format!("{:08x}", (h ^ (h >> 32)) as u32);
        if !set.contains(cand.as_str()) {
            return cand;
        }
        salt = salt.saturating_add(1);
    }
}

/// 给**新加**的 Dock 条目生成一个确定性、不撞车的 id。
///
/// 拖入 / 右键「添加应用」原来直接用 `DockItem::default()` 的空 id，而
/// `dock_item_ids_version` 那次一次性迁移不会为后来新增的条目补 id ——
/// 空 id 一多，意图里的 `dock.item.*` 就再也定位不到具体条目了（真机踩过）。
pub fn new_dock_item_id(existing: &[DockItem], path: &str, name: &str) -> String {
    gen_dock_item_id(existing.iter().map(|i| i.id.as_str()), path, name)
}

/// 给空的 Dock 条目补 id（**不覆盖已有 id**，也不去重）：只做「空 → 非空」这一件事。
///
/// 与 `config::normalize_dock_item_ids` 的区别：那个是版本位驱动的一次性迁移，
/// 这里是每次启动都能跑的自愈 —— 只要盘上还有空 id 就补上，补完之后的差量意图
/// 就能按 id 唯一定位，不用退化到整段替换。
pub fn heal_dock_item_ids(cfg: &mut Config) -> bool {
    let mut taken: std::collections::HashSet<String> = cfg
        .dock
        .items
        .iter()
        .filter(|i| !i.id.is_empty())
        .map(|i| i.id.clone())
        .collect();
    let mut changed = false;
    for i in 0..cfg.dock.items.len() {
        if !cfg.dock.items[i].id.is_empty() {
            continue;
        }
        let id = gen_dock_item_id(
            taken.iter().map(|s| s.as_str()),
            &cfg.dock.items[i].path,
            &cfg.dock.items[i].name,
        );
        taken.insert(id.clone());
        cfg.dock.items[i].id = id;
        changed = true;
    }
    changed
}
