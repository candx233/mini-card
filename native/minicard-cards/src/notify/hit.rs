//! 通知卡命中测试：条目 / 删除 × / 抬头清除 / 授权引导 / 展开收起。

use std::time::Instant;

use minicard_core::notify::NotifySnapshot;
use minicard_draw::layout::{layout, Measurer};

use super::ids::{id_item, item_of, toggle_of, ID_CLEAR, ID_HINT, ID_STATE};
use super::layout::{display_scroll, find_placed_id, max_scroll_px, tree};
use super::model::{build_groups, card_state, content_height, resolve_row, CardState, ID_VIEWPORT};
use super::motion::Motion;
use super::tokens::{Options, Tokens};

/// 命中（D4 用）：条目 / 删除 / 授权引导 / 展开收起。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Item {
        id: u32,
        aumid: String,
    },
    Remove {
        id: u32,
    },
    /// 抬头「清除」：清空 Windows 通知中心里本卡看得到的通知
    ClearAll,
    Authorize,
    /// 组尾「展开全部 N 条 / 收起」：按组 key 切换（状态在 `Motion::expanded` 里）
    ToggleGroup {
        key: String,
    },
}

/// 命中：条目 / 删除 / 授权引导。
///
/// 视口内条目的几何要按 scroll 反算：屏幕 y 落在视口里才生效，内容坐标 = y + scroll。
/// 删除中（正在塌缩）的行不可命中 —— suppress 已经把它从快照列表里过滤掉了。
pub fn hit_at(
    m: &mut dyn Measurer,
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
    x: f32,
    y: f32,
) -> Option<Hit> {
    let snap = snap?;
    // hit 没有独立 now 参数：取当前时刻求动画几何（点击发生在两帧之间，误差 < 1 帧）
    let now = Instant::now();
    let state = card_state(snap.access, snap.items.len());
    let groups = build_groups(Some(snap), opts, motion, now);
    let content_h = content_height(t, Some(snap), opts, &motion.expanded);
    let tr = tree(t, Some(snap), state, &groups, content_h, opts, motion, now);
    let pl = layout(&tr, (t.w, t.h), m);

    // 抬头「清除」/ 授权引导在视口外，仍按绝对坐标
    let direct = minicard_draw::layout::hit_id(&pl, x, y);
    if state == CardState::Normal && direct == Some(ID_CLEAR) {
        return Some(Hit::ClearAll);
    }
    if state == CardState::Unauthorized && matches!(direct, Some(ID_STATE) | Some(ID_HINT)) {
        return Some(Hit::Authorize);
    }
    if state != CardState::Normal {
        return None;
    }

    // 条目：只对视口内生效；屏幕 y + scroll = 内容坐标
    let vp = find_placed_id(&pl, ID_VIEWPORT)?;
    if x < vp.rect.x || x >= vp.rect.right() || y < vp.rect.y || y >= vp.rect.bottom() {
        return None;
    }
    let max_scroll = max_scroll_px(t, Some(snap), opts, motion);
    let scroll = display_scroll(motion, now, max_scroll);
    let content_y = y + scroll;
    let mut id = None;
    for c in vp.children.iter().rev() {
        if let Some(found) = minicard_draw::layout::hit_id(c, x, content_y) {
            id = Some(found);
            break;
        }
    }
    let id = id?;
    // 「展开全部 N 条 / 收起」：命中返回组 key，由 live 调 `Motion::toggle_group`
    if let Some(gi) = toggle_of(id) {
        return groups.get(gi).map(|vg| Hit::ToggleGroup {
            key: vg.key.clone(),
        });
    }
    let (g, i) = item_of(id)?;
    let row = groups.get(g)?.rows.get(i)?;
    if row.exit.is_some() {
        return None;
    }
    if id - id_item(g, i) == 3 {
        return Some(Hit::Remove { id: row.uid });
    }
    let item = resolve_row(Some(snap), motion, row.r)?;
    Some(Hit::Item {
        id: item.id,
        aumid: item.aumid.clone(),
    })
}
