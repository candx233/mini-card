//! 页面滚动的唯一几何来源：视口、内容顶/底、夹取、当前补间偏移、渐隐强度与命中变换。
//! 绘制、命中、壳的滚轮/滚动条/EDIT 跟随都从这里取，页面不再各写 `CONTENT_BOTTOM - h`。

use minicard_ui::Rect;

/// 固定页头之后的可滚动正文。`viewport`/`content_top`/`content_bottom` 都是窗口 DIP。
/// `content_top` 是正文起点的内容坐标；`max()` 只由真实内容底超出窗口底多少决定。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollSpec {
    pub viewport: Rect,
    pub content_top: f32,
    pub content_bottom: f32,
}

impl ScrollSpec {
    pub const fn new(viewport: Rect, content_top: f32, content_bottom: f32) -> Self {
        Self {
            viewport,
            content_top,
            content_bottom,
        }
    }

    /// 可滚距离：内容底滚到正文视口底时恰好为 0 剩余。内容装得下时为 0。
    pub fn max(&self) -> f32 {
        (self.content_bottom - self.viewport.bottom()).max(0.0)
    }

    pub fn overflow(&self) -> bool {
        self.max() > 0.5
    }

    /// 非有限值归 0，其余夹到 `[0,max]`。
    pub fn clamp(&self, offset: f32) -> f32 {
        if offset.is_finite() {
            offset.clamp(0.0, self.max())
        } else {
            0.0
        }
    }

    /// 内容坐标 → 窗口坐标的纵向位移（含显示滚动与页补间）。
    pub fn display_dy(&self, display_offset: f32, page_dy: f32) -> f32 {
        -self.clamp(display_offset) + page_dy
    }

    /// 底部渐隐强度由**剩余未滚距离**决定：装得下为 0，滚到 max 精确为 0；
    /// 只有下面确实还有内容时才从 1 随剩余距离线性衰减。
    pub fn fade_strength(&self, display_offset: f32) -> f32 {
        let max = self.max();
        if max <= 0.5 {
            return 0.0;
        }
        let remaining = (max - self.clamp(display_offset)).max(0.0);
        (remaining / max).clamp(0.0, 1.0)
    }

    /// 正文内容盒经显示偏移后的窗口矩形；命中用同一变换后再与视口求交。
    pub fn map_rect(&self, content: Rect, display_dy: f32) -> Rect {
        Rect::new(content.x, content.y + display_dy, content.w, content.h)
    }

    pub fn hit_rect(&self, content: Rect, display_dy: f32) -> Rect {
        self.map_rect(content, display_dy).intersect(self.viewport)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(h: f32) -> ScrollSpec {
        ScrollSpec::new(Rect::new(64.0, 92.0, 928.0, h - 92.0), 98.0, 768.0)
    }

    #[test]
    fn clamp_and_max_cover_short_and_tall_windows() {
        assert_eq!(spec(670.0).max(), 98.0);
        assert_eq!(spec(672.0).max(), 96.0);
        assert_eq!(spec(1000.0).max(), 0.0);
        let s = spec(672.0);
        assert_eq!(s.clamp(-5.0), 0.0);
        assert_eq!(s.clamp(40.0), 40.0);
        assert_eq!(s.clamp(999.0), 96.0);
        assert_eq!(s.clamp(f32::NAN), 0.0);
        assert_eq!(s.clamp(f32::INFINITY), 0.0);
    }

    #[test]
    fn fade_is_driven_by_remaining_distance_and_exact_at_max() {
        let s = spec(670.0);
        assert!((s.fade_strength(0.0) - 1.0).abs() < 1e-6);
        assert!(s.fade_strength(49.0) > 0.0);
        assert_eq!(s.fade_strength(s.max()), 0.0);
        assert_eq!(s.fade_strength(9999.0), 0.0);
        assert_eq!(spec(900.0).fade_strength(0.0), 0.0, "一开始就装得下不画渐隐");
    }

    #[test]
    fn mapping_and_hit_clip_share_the_display_offset() {
        let s = spec(670.0);
        let control = Rect::new(101.0, 698.0, 38.0, 23.0);
        for off in [0.0, 17.3, s.max()] {
            let dy = s.display_dy(off, 0.0);
            let drawn = s.map_rect(control, dy);
            let hit = s.hit_rect(control, dy);
            assert_eq!(hit, drawn.intersect(s.viewport));
        }
        // 到 max 时末行控件仍整盒位于窗口/视口内，不被渐隐藏掉。
        let at_max = s.map_rect(control, s.display_dy(s.max(), 0.0));
        assert!(at_max.y >= s.viewport.y && at_max.bottom() <= s.viewport.bottom());
        assert!(at_max.bottom() <= 670.0);
    }
}
