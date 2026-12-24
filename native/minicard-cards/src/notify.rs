//! 通知卡（0.1.3 · 03「按应用分组」样式）—— 默认 240×240（4×4），D2D 自绘。
//!
//! 数据来自 `minicard_core::notify`（D2），这里只负责「怎么画」：
//! - 四态：正常（按应用分组）/ 空 / 未授权 / 不可用；
//! - 组头：18px 应用块 + 应用名 + 总数药丸 + 相对时间；
//! - 条目：双行（标题 600 fg / 正文 muted），各自单行省略；
//! - 未读：条目前 4px accent 圆点；抬头右侧「N 条未读 / 共 N 条」；
//! - 点击命中：`hit_at` 返回条目 id / AUMID / 删除 / 授权引导。
//!
//! B 案（0.1.4）：分割线以下是一个可连续滚动的「视口」节点（id=9007）——
//! 所有组由 `model::plan_groups` 统一分组/配额（名义高度与绘制视图共用同一计划），
//! `paint` 对视口做矩形 clip + `SetTransform(0,-scroll)`；滚轮一格 = 2 行（76px @240），180ms
//! easeOutQuart 补间。只有内容溢出视口时才出现 2px 细滚动条；默认样张 3 组 4 条
//! 刚好不溢出 → 静止态绘制顺序/坐标/颜色与旧版逐像素一致。
//!
//! 动效状态机在 [`Motion`] 里：scroll 连续滚动 + enter/exit/suppress + hover +
//! clear_swap + state_swap；**首次 `observe` 只种子 seen、不播动画**（启动不整卡入场）。
//!
//! 尺寸口径：BASE = 240×180（k = 1）算字号；双行骨架按 240×240 排版，字号不随大卡放大。

// ── 子模块（Batch 4 机械拆分：原 `notify.rs` 单文件的职责分区）────────────

mod hit;
mod ids;
mod layout;
mod model;
mod motion;
mod paint;
mod tokens;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod grouping_tests;

// ── 公开 API（保持 `minicard_cards::notify::*` 既有路径零改动）────────────

pub use hit::{hit_at, Hit};
pub use layout::{capacity, dump_layout, max_scroll_px, tree_hook, viewport_height, wheel_step_px};
pub use model::{
    card_state, content_height, display_state, group_items, group_items_limit,
    group_items_limit_ex, group_key, state_texts, CardState, VisibleGroup, ALL_GROUPS,
    ALL_ROWS, ID_VIEWPORT, MAX_GROUPS, MAX_ROWS,
};
pub use motion::{Motion, WHEEL_LINES};
pub use paint::paint;
pub use tokens::{Options, Tokens};
