//! 「显示在桌面」待确认意图槽位：`MainState.card_pending` 的索引、查询与计数。
//!
//! 这里只做纯内存的目标态记账（不落盘、不写 Config）；真正的意图规划在
//! `crate::data::plan_visibility_intent`，槽位的清除由壳在确认/失败/超时后完成。

use minicard_core::config::{managed_index, CardKind};

use super::MainState;

/// 「显示在桌面」按卡种记下的待确认绝对目标态。壳投出 `card.add`/`card.enable`
/// 后写入；绘制进程消费（渲染游标越过 seq）或意图进 `inbox/failed/` 后清除。
/// 确认前开关保持目标态并吸收重复点击，配置刷新也不能把它改回；确认、失败或
/// 超时后一律按盘上真值重建预览。`since` 只用于超时兜底。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPending {
    pub target_enabled: bool,
    pub seq: u64,
    pub since: std::time::Instant,
}

/// 待确认槽位：九种受管卡按 [`minicard_core::config::MANAGED_CARD_KINDS`] 顺序，
/// 第 9 槽固定给 `Notify`（它不是受管模板，但启用记录也要有同样的显隐确认语义）。
pub const PENDING_SLOTS: usize = 10;
pub const NOTIFY_PENDING_SLOT: usize = 9;

pub fn pending_slot_for(kind: &CardKind) -> Option<usize> {
    managed_index(kind).or_else(|| (*kind == CardKind::Notify).then_some(NOTIFY_PENDING_SLOT))
}

impl MainState {
    /// 某行（[`minicard_core::config::MANAGED_CARD_KINDS`] 下标）的待确认意图。
    pub fn pending_at(&self, idx: usize) -> Option<CardPending> {
        self.card_pending.get(idx).copied().flatten()
    }

    pub fn pending_for(&self, kind: &CardKind) -> Option<CardPending> {
        pending_slot_for(kind).and_then(|i| self.card_pending.get(i).copied().flatten())
    }

    /// 是否还有任何卡种在等绘制进程确认（壳据此决定要不要查游标）。
    pub fn has_pending(&self) -> bool {
        self.card_pending.iter().any(|p| p.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_is_keyed_by_kind_including_notify() {
        let mut s = MainState::default();
        assert_eq!(pending_slot_for(&CardKind::Performance), Some(0));
        assert_eq!(pending_slot_for(&CardKind::Todo), Some(8));
        assert_eq!(
            pending_slot_for(&CardKind::Notify),
            Some(NOTIFY_PENDING_SLOT)
        );
        s.card_pending[0] = Some(CardPending {
            target_enabled: false,
            seq: 1,
            since: std::time::Instant::now(),
        });
        s.card_pending[NOTIFY_PENDING_SLOT] = Some(CardPending {
            target_enabled: true,
            seq: 2,
            since: std::time::Instant::now(),
        });
        assert_eq!(s.pending_for(&CardKind::Performance).unwrap().seq, 1);
        assert_eq!(s.pending_for(&CardKind::Notify).unwrap().seq, 2);
        assert!(s.pending_for(&CardKind::Weather).is_none());
        assert!(s.has_pending());
        assert_eq!(s.pending_at(0), s.pending_for(&CardKind::Performance));
        assert_eq!(
            s.pending_at(NOTIFY_PENDING_SLOT),
            s.pending_for(&CardKind::Notify)
        );
        assert!(
            s.pending_at(PENDING_SLOTS).is_none(),
            "越界槽位按无待确认处理"
        );
    }
}
