//! 主界面布局骨架（S0）。
//!
//! 五页仍按 992×670 的视觉设计，但横向不再把坐标钉死在 992：
//! - 内容区宽 = min(窗口宽 - rail 64 - 左右各 20, 980)；
//! - 窗口更宽时内容居中，右侧栏随内容区变宽（deck 固定 400，右栏吃剩余）；
//! - 992×670 时所有派生值必须与旧坐标逐位相同。
//!
//! 小于 992×670 的紧凑档（单列/两列重排）留到 S1；S0 先由窗口最小尺寸挡住。

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    /// 内容区左边缘（rail 64 + 20 页边距，宽屏时居中后的位置）。
    pub x: f32,
    /// 内容区宽度。
    pub cw: f32,
}

impl Layout {
    pub const RAIL: f32 = 64.0;
    pub const PAGE_PAD: f32 = 20.0;
    pub const MAX_CONTENT: f32 = 1180.0;

    pub fn new(w: f32, h: f32) -> Self {
        let avail = (w - Self::RAIL - Self::PAGE_PAD * 2.0).max(0.0);
        let cw = avail.min(Self::MAX_CONTENT);
        // 992 时 avail=888，x=84；宽屏时内容居中，左右留白对称。
        let x = Self::RAIL + Self::PAGE_PAD + (avail - cw) * 0.5;
        Self { w, h, x, cw }
    }

    pub fn right(&self) -> f32 {
        self.x + self.cw
    }

    /// 页面卡片（panel）左边缘：1px 描边内缩。
    pub fn panel_x(&self) -> f32 {
        self.x + 1.0
    }

    /// 页面卡片宽度；992 时为 878，与旧版一致。
    pub fn panel_w(&self) -> f32 {
        self.cw - 10.0
    }

    /// 卡片内文字/分隔线的左边：992 时为 101。
    pub fn inner_x(&self) -> f32 {
        self.x + 17.0
    }

    /// 卡片内文字/分隔线的宽度：992 时为 846。
    pub fn inner_w(&self) -> f32 {
        self.cw - 42.0
    }

    /// 桌面卡片页右栏（deck 400 + 20 间距）。
    pub fn desk_rx(&self) -> f32 {
        self.x + 420.0
    }

    pub fn desk_rw(&self) -> f32 {
        (self.cw - 420.0).max(360.0)
    }

    pub fn add_btn_x(&self) -> f32 {
        self.right() - 109.0
    }

    pub fn dock_add_btn_x(&self) -> f32 {
        self.right() - 117.0
    }

    pub fn search_x(&self) -> f32 {
        self.right() - 198.0
    }

    /// 卡片库列数：宽屏 4 列，992 仍 3 列（tile 仍是 ~285）。
    pub fn tile_cols(&self) -> usize {
        if self.cw >= 1080.0 {
            4
        } else {
            3
        }
    }

    /// 卡片库列宽；992 时 284.67（基线 284.7）。
    pub fn tile_w(&self) -> f32 {
        let cols = self.tile_cols() as f32;
        (self.cw - 8.0 - (cols - 1.0) * 13.0) / cols
    }

    pub fn tile_x(&self, i: usize) -> f32 {
        let cols = self.tile_cols();
        self.x + (i % cols) as f32 * (self.tile_w() + 13.0)
    }

    pub fn tile_row(&self, i: usize) -> usize {
        i / self.tile_cols()
    }

    /// Dock 页左右两张控制卡：左卡宽 424，右卡吃剩余（992 时 440）。
    pub fn dock_left_x(&self) -> f32 {
        self.x + 1.0
    }

    pub fn dock_right_x(&self) -> f32 {
        self.dock_left_x() + 438.0
    }

    pub fn dock_right_w(&self) -> f32 {
        self.panel_x() + self.panel_w() - self.dock_right_x()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_992_matches_legacy_geometry() {
        let l = Layout::new(992.0, 670.0);
        assert!((l.x - 84.0).abs() < 1e-4);
        assert!((l.cw - 888.0).abs() < 1e-4);
        assert!((l.right() - 972.0).abs() < 1e-4);
        assert!((l.panel_x() - 85.0).abs() < 1e-4);
        assert!((l.panel_w() - 878.0).abs() < 1e-4);
        assert!((l.inner_x() - 101.0).abs() < 1e-4);
        assert!((l.inner_w() - 846.0).abs() < 1e-4);
        assert!((l.desk_rx() - 504.0).abs() < 1e-4);
        assert!((l.desk_rw() - 468.0).abs() < 1e-4);
        assert!((l.add_btn_x() - 863.0).abs() < 1e-4);
        assert!((l.dock_add_btn_x() - 855.0).abs() < 1e-4);
        assert!((l.search_x() - 774.0).abs() < 1e-4);
        assert!((l.tile_w() - 284.6667).abs() < 0.01);
        assert!((l.tile_x(1) - 381.6667).abs() < 0.01);
        assert!((l.tile_x(2) - 679.3333).abs() < 0.01);
    }

    #[test]
    fn wide_window_centers_content_and_caps_width() {
        let l = Layout::new(1920.0, 1080.0);
        assert!((l.cw - 1180.0).abs() < 1e-4);
        assert!((l.x - 402.0).abs() < 1e-4);
        // 可用区是 x=84..1900；内容 1180 居中，左右各留 318。
        assert!((l.right() - 1582.0).abs() < 1e-4);
        assert!(((l.x - 84.0) - (1900.0 - l.right())).abs() < 1e-4);
        assert_eq!(l.tile_cols(), 4);
    }
}
