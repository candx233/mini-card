//! 三方合并（沿用 0.1.6）：legacy 回退、Standalone 工具并发写、手改半截文件时的兜底。

// ─────────────────────────── 三方合并（沿用 0.1.6）───────────────────────────
//
// 拆文件后理论上每个文件只有一个写者，合并只剩三种情况在用：
//   · `legacy_config` 回退模式；
//   · 迁移/工具（Standalone）与运行中的进程同时写；
//   · 手改成半截文件的用户。
// 保留它比丢掉便宜：丢字段的代价远大于几十行合并代码。

/// 三方合并的叶子规则：
/// 我没改 → 用盘上的；盘上没改 → 用我的；两边都改了同一个值 → 用我的（唯一会丢的一侧，无法仲裁）。
fn merge3_value(base: &toml::Value, mine: &toml::Value, cur: &toml::Value) -> toml::Value {
    if base == mine {
        return cur.clone();
    }
    if base == cur {
        return mine.clone();
    }
    match (base, mine, cur) {
        (toml::Value::Table(b), toml::Value::Table(m), toml::Value::Table(c)) => {
            toml::Value::Table(merge3_table(b, m, c))
        }
        (toml::Value::Array(b), toml::Value::Array(m), toml::Value::Array(c)) => {
            merge3_array(b, m, c)
        }
        _ => mine.clone(),
    }
}

/// 「带 `id` 的表数组」按 id 合并：卡片列表、Dock 条目都是这个形状。
/// 形状不满足（元素不是表 / 缺 id / id 重复）就整体取 `mine`，与旧行为一致。
fn merge3_array(base: &[toml::Value], mine: &[toml::Value], cur: &[toml::Value]) -> toml::Value {
    fn by_id(vals: &[toml::Value]) -> Option<std::collections::HashMap<&str, &toml::Value>> {
        let mut m = std::collections::HashMap::new();
        for v in vals {
            let id = v.get("id")?.as_str()?;
            if m.insert(id, v).is_some() {
                return None; // id 重复：无法唯一定位，整体退化
            }
        }
        Some(m)
    }
    let (Some(b), Some(m), Some(c)) = (by_id(base), by_id(mine), by_id(cur)) else {
        return toml::Value::Array(mine.to_vec());
    };
    let mut out: Vec<toml::Value> = Vec::with_capacity(mine.len().max(cur.len()));
    for v in mine {
        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
        match (b.get(id), c.get(id)) {
            (Some(bv), Some(cv)) => out.push(merge3_value(bv, v, cv)),
            (None, _) => out.push(v.clone()), // 新增的条目（双方都新增也算我的）
            (Some(bv), None) => {
                if *bv != v {
                    out.push(v.clone()); // 我改了、对方删了 → 保我的；我没改则尊重删除
                }
            }
        }
    }
    for v in cur {
        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
        if !m.contains_key(id) && !b.contains_key(id) {
            out.push(v.clone()); // 对方新增、我没有 → 保留
        }
    }
    toml::Value::Array(out)
}

/// 表级合并：逐键递归；数组按 `merge3_array`（带 id 才逐条合并）。
pub(super) fn merge3_table(
    base: &toml::Table,
    mine: &toml::Table,
    cur: &toml::Table,
) -> toml::Table {
    let mut out = toml::Table::new();
    for (k, m) in mine {
        match (base.get(k), cur.get(k)) {
            (Some(b), Some(c)) => {
                out.insert(k.clone(), merge3_value(b, m, c));
            }
            (None, Some(_)) => {
                out.insert(k.clone(), m.clone());
            }
            (None, None) => {
                out.insert(k.clone(), m.clone());
            }
            (Some(b), None) => {
                if b != m {
                    out.insert(k.clone(), m.clone());
                }
            }
        }
    }
    for (k, c) in cur {
        if !mine.contains_key(k) && !base.contains_key(k) {
            out.insert(k.clone(), c.clone()); // 对方新增、我这边没有 → 保留
        }
    }
    out
}
