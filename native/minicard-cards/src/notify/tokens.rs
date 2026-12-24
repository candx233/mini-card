//! 通知卡的视觉令牌（`Tokens`）与绘制选项（`Options`）。
//!
//! 从原 `notify.rs` 机械拆出：字段、默认值与注释保持原样。

pub struct Tokens {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub radius: f32,
    pub pad_t: f32,
    pub pad_l: f32,
    pub pad_b: f32,
    pub pad_r: f32,
    pub header_fs: f32,
    pub header_lh: f32,
    pub count_fs: f32,
    pub count_lh: f32,
    /// 正常态抬头下的 1px 分割线高度（固定物理 1px，不随 r 缩，避免亚像素糊成灰带）
    pub rule_h: f32,
    pub head_gap: f32,
    pub group_gh: f32,
    pub group_gap: f32,
    pub app_gap: f32,
    pub app_fs: f32,
    pub app_lh: f32,
    pub badge_fs: f32,
    pub badge_lh: f32,
    pub badge_h: f32,
    pub badge_pad: f32,
    pub time_fs: f32,
    pub time_lh: f32,
    /// 双行条目：标题行 / 正文行 / 整行高度
    pub title_fs: f32,
    pub title_lh: f32,
    pub item_h: f32,
    pub item_gap: f32,
    pub item_indent: f32,
    pub dot: f32,
    /// 条目右侧 × 关闭按钮：字号与命中列宽（2026-11-19 用户反馈偏小后加大）。
    /// 旧值硬编码在 tree() 里（0.625r / 0.875r = 10px / 14px @240）；提到 0.8125r / 1.125r
    /// （13px / 18px）：留出字号插值到 1.25× 的余量，且命中区不被裁。
    pub close_fs: f32,
    pub close_w: f32,
    /// × 命中列右缘到整行右缘的留缝（2026-11-19 用户反馈「× 底圈右缘与整行 hover 底色贴在一起」）。
    /// 加在行节点的右 padding 上，使圆底右缘停在整个 hover 行右缘内侧 close_gap_r。
    pub close_gap_r: f32,
    pub body_fs: f32,
    pub body_lh: f32,
    pub tile: f32,
    pub tile_radius: f32,
    pub tile_fs: f32,
    pub state_fs: f32,
    pub state_lh: f32,
    pub hint_fs: f32,
    pub hint_lh: f32,
    pub state_gap: f32,
    /// 组内「展开全部 N 条 / 收起」这一行：字号 / 行高（= 整行高 = 命中区）
    pub toggle_fs: f32,
    pub toggle_h: f32,
    /// 「展开 / 收起」文字左缘相对整行左缘的缩进（对齐到条目正文列：缩进 + 未读点 + 行内 gap）
    pub toggle_indent: f32,
}

impl Tokens {
    pub fn notify(w: f32, h: f32) -> Self {
        // BASE = 240×180；同样例 16px 圆角，k=1 时字号/间距与 03 稿逐项对齐。
        // BASE = 240×180；大卡不放大字号（避免 300×300 反而只剩 2 组），多出来的空间用来放行
        let k = (w / 240.0).min(h / 180.0).clamp(0.4, 1.0);
        let r = 16.0 * k;
        Self {
            w,
            h,
            r,
            radius: r,
            pad_t: 0.8125 * r,
            // 2026-11-19「正文显示宽一点 / 左右留空充裕」：左右内边距 0.8125r→0.625r
            // （13→10px @240），把空间让给正文。上下不动。
            pad_l: 0.625 * r,
            pad_b: 0.6875 * r,
            pad_r: 0.625 * r,
            header_fs: 0.875 * r,
            header_lh: 1.0 * r,
            count_fs: 0.75 * r,
            count_lh: 0.875 * r,
            rule_h: 1.0,
            // 抬头分割线上下留白（2026-11-29 用户「通知和下面的线、线和下面的消息都再松一点」）：
            // 桌面卡 240×300 以内高度紧张（`capacity()` 靠它算能放几行），保持 3px；
            // Dock 通知面板 h=460 有余量，放到 6px。`viewport_height` / `capacity` 都按同一个
            // 口径扣，所以间距与可放行数永远一致。
            head_gap: if h >= 360.0 { 0.375 * r } else { 0.1875 * r },
            group_gh: 1.5 * r,
            group_gap: 0.4375 * r,
            app_gap: 0.375 * r,
            app_fs: 0.75 * r,
            app_lh: 1.0 * r,
            badge_fs: 0.75 * r,
            badge_lh: 0.875 * r,
            badge_h: 0.8125 * r,
            badge_pad: 0.3125 * r,
            // 组头右侧「N 分钟前」：2026-11-15 用户两轮反馈后定为 12/15（0.75r / 0.9375r），
            // 字色另由 `time_color()` 提亮一档。1× 屏上 11→12 只多 1px 墨迹，提亮才是
            // 让「前」的笔画缝隙不糊在一起的关键。行高 15 仍远低于 group_gh=24 →
            // 组头高与 3 组/4 条容量不动；应用名 grow 槽位少约 8px（实测「59 分钟前」
            // 54px 时应用名仍余 106px）。
            time_fs: 0.75 * r,
            time_lh: 0.9375 * r,
            title_fs: 0.875 * r,
            title_lh: 1.0625 * r,
            item_h: 2.375 * r,
            item_gap: 0.1875 * r,
            // A（条目左缩进）1.5r→1.125r（24→18px @240），和 C（卡片左右 padding）各压缩一点，
            // 把省下的横向空间给正文；与右侧 close_gap_r 合计后正文净增约 8px。
            item_indent: 1.125 * r,
            dot: 0.28125 * r,
            close_fs: 0.75 * r,
            close_w: 1.125 * r,
            close_gap_r: 0.25 * r,
            body_fs: 0.75 * r,
            body_lh: 0.9375 * r,
            tile: 1.25 * r,
            tile_radius: 0.375 * r,
            tile_fs: 0.75 * r,
            state_fs: 0.75 * r,
            state_lh: 1.125 * r,
            hint_fs: 0.75 * r,
            hint_lh: 0.9375 * r,
            state_gap: 0.3125 * r,
            // 「展开全部 N 条 / 收起」：字号同 hint，行高 19px（@r=16）—— 比文字本身高 4px，
            // 点起来舒服，也不把行间距撑开
            toggle_fs: 0.75 * r,
            toggle_h: 1.1875 * r,
            // 条目正文列 = 条目左缩进 + 未读点 + 行内 gap(0.25r)
            toggle_indent: 1.125 * r + 0.28125 * r + 0.25 * r,
        }
    }
}

/// 通知卡绘制选项（来自 settings；probe/单测用默认）。
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub show_body: bool,
    pub per_app: usize,
    /// 抬头「清除」已点过一次，等待 3 秒内再点确认
    pub clear_armed: bool,
    /// 额外深色压底（0 = 不画）。Dock 通知面板浮在壁纸上，比桌面通知卡需要更稳的对比度。
    pub scrim: f32,
    /// Dock 面板弹入：整体缩放（1 = 正常），锚点 = 卡片右下角内缩 6px。
    /// 只有「Dock 通知面板」会传非 1 值；桌面通知卡恒为 1.0（旧样张逐像素不变）。
    pub pop_scale: f32,
    /// Dock 面板弹入：整体透明度（1 = 正常）。与 `pop_scale` 同一条时间基。
    pub pop_alpha: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            show_body: true,
            per_app: 2,
            clear_armed: false,
            scrim: 0.0,
            pop_scale: 1.0,
            pop_alpha: 1.0,
        }
    }
}
