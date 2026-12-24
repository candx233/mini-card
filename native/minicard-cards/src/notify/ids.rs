//! 通知卡节点 id 编码：抬头 / 组头 / 条目 / 展开行 / 视口。

use super::model::ALL_GROUPS;

// ── 节点 id ────────────────────────────────────────────────────────────────
// 组头：9100 + g*10 + {0 行,1 应用块,2 名称,3 药丸,4 药丸字,5 时间}
// 条目：10000 + g*100 + i*10 + {0 行,1 未读点,2 文本行,3 ×}
// 展开行：9400 + g*10 + {0 行(命中区),1 文字}
// 视口：9007（见上）；分割线 9006。
pub(super) const ID_HEADER: u32 = 9001;
pub(super) const ID_COUNT: u32 = 9002;
pub(super) const ID_STATE: u32 = 9003;
pub(super) const ID_HINT: u32 = 9004;
pub(super) const ID_CLEAR: u32 = 9005;
/// 正常态抬头下的 1px 分割线（不参与点击：hit_at 只认 9002/9003/9004/条目/展开行）
pub(super) const ID_DIVIDER: u32 = 9006;

pub(super) fn id_group(g: usize) -> u32 {
    9100 + g as u32 * 10
}
pub(super) fn id_item(g: usize, i: usize) -> u32 {
    10_000 + g as u32 * 100 + i as u32 * 10
}
pub(super) fn id_toggle(g: usize) -> u32 {
    9400 + g as u32 * 10
}
pub(super) fn group_of(id: u32) -> Option<usize> {
    // 连续滚动后组数上限是 ALL_GROUPS（不再是一屏 3 组）
    if (9100..9100 + ALL_GROUPS as u32 * 10).contains(&id) {
        Some(((id - 9100) / 10) as usize)
    } else {
        None
    }
}
pub(super) fn toggle_of(id: u32) -> Option<usize> {
    if (9400..9400 + ALL_GROUPS as u32 * 10).contains(&id) {
        Some(((id - 9400) / 10) as usize)
    } else {
        None
    }
}
pub(super) fn item_of(id: u32) -> Option<(usize, usize)> {
    if (10_000..10_000 + ALL_GROUPS as u32 * 100).contains(&id) {
        let x = id - 10_000;
        Some(((x / 100) as usize, ((x % 100) / 10) as usize))
    } else {
        None
    }
}
