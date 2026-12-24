//! JSON 投影与补丁小工具：意图规划（差量）与意图应用（patch）共用。

use serde::Serialize;

/// 浅层 JSON 差：`mine` 里与 `base` 不同的键。没差异返回 None。
pub(super) fn json_diff(
    base: &serde_json::Value,
    mine: &serde_json::Value,
) -> Option<serde_json::Value> {
    let (b, m) = (base.as_object()?, mine.as_object()?);
    let mut out = serde_json::Map::new();
    for (k, v) in m {
        if b.get(k) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(out))
    }
}

pub(super) fn to_json<T: Serialize>(v: &T) -> Result<serde_json::Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// id 是否**能唯一定位**：全部非空且两两不同。
///
/// 空 id / 重复 id 的配置是真实存在的（拖入 Dock 的旧代码一直生成空 id），
/// 这种配置下 `find(|it| it.id == x)` 会命中第一个同 id 的条目 —— 差量意图就会认错人。
pub(super) fn ids_resolvable<'a>(ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter().all(|id| !id.is_empty() && seen.insert(id))
}

/// 把 patch 盖到任意可序列化值上（只做顶层键覆盖）。
pub(super) fn apply_patch<T: Serialize + serde::de::DeserializeOwned>(
    target: &mut T,
    patch: &serde_json::Value,
) -> Result<(), String> {
    let mut v = to_json(target)?;
    let Some(obj) = v.as_object_mut() else {
        return Err("patch 目标不是对象".to_owned());
    };
    let Some(p) = patch.as_object() else {
        return Ok(());
    };
    for (k, val) in p {
        obj.insert(k.clone(), val.clone());
    }
    *target = serde_json::from_value(v).map_err(|e| format!("patch 应用失败: {e}"))?;
    Ok(())
}
