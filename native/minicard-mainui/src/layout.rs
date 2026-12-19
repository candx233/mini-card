//! 主界面布局骨架：正文内容列、四页共用页头与两栏结构。
//!
//! 横向只从 `theme` 的五档间距取数：
//! - 主窗左侧 64 是导航 rail；内容区与窗口边缘/rail 的距离为 `GAP_L = 16`；
//! - 992 宽时内容列 x=80、宽 896；更宽时内容居中，最大宽 1180；
//! - 面板外框即内容列边界，文字/分割线离外框左右各 `GAP_L = 16`。
//!
//! 纵向页头与行模型见 [`crate::rows`]；页面几何统一由行盒高度 + token 推导。

use minicard_ui::Rect;

use crate::theme;

/// 四页共用的页头几何（窗口 DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageHeader {
    /// `PageTitle 24/32`：y=30..62。
    pub title: Rect,
    /// `Hint 14/20`：y=70..90。
    pub subtitle: Rect,
    /// 正文（面板 / 预览 / 卡片舞台 / 滚动视口）的统一起点。
    pub body_top: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    /// 内容区左边缘（rail 64 + 16 页边距，宽屏时居中后的位置）。
    pub x: f32,
    /// 内容区宽度。
    pub cw: f32,
}

impl Layout {
    pub const RAIL: f32 = 64.0;
    /// 页面外边距只用 token：与面板左右内边距同一档 `GAP_L = 16`。
    pub const PAGE_PAD: f32 = theme::GAP_L;
    pub const MAX_CONTENT: f32 = 1180.0;
    pub const TITLEBAR_H: f32 = 30.0;
    pub const HEADER_TITLE_Y: f32 = 30.0;
    pub const HEADER_SUBTITLE_Y: f32 = 70.0;
    pub const HEADER_BODY_TOP: f32 = 98.0;

    pub fn new(w: f32, h: f32) -> Self {
        let avail = (w - Self::RAIL - Self::PAGE_PAD * 2.0).max(0.0);
        let cw = avail.min(Self::MAX_CONTENT);
        // 992 时 avail=896，x=80；宽屏时内容居中，左右留白对称。
        let x = Self::RAIL + Self::PAGE_PAD + (avail - cw) * 0.5;
        Self { w, h, x, cw }
    }

    pub fn right(&self) -> f32 {
        self.x + self.cw
    }

    /// 四页共用的页头：PageTitle 30..62，副标题 70..90，正文统一起点 98。
    pub fn header(&self) -> PageHeader {
        PageHeader {
            title: Rect::new(self.x, Self::HEADER_TITLE_Y, self.cw, theme::LH_PAGE_TITLE),
            subtitle: Rect::new(self.x, Self::HEADER_SUBTITLE_Y, self.cw, theme::LH_HINT),
            body_top: Self::HEADER_BODY_TOP,
        }
    }

    /// 固定页头底色带：从标题栏下沿到正文视口上沿（y=30..98）。
    pub fn header_band(&self) -> Rect {
        Rect::new(
            Self::RAIL,
            Self::TITLEBAR_H,
            (self.w - Self::RAIL).max(0.0),
            Self::HEADER_BODY_TOP - Self::TITLEBAR_H,
        )
    }

    /// 页头之后可滚动/可绘制正文的视口（rail 右侧整列，y=98..窗口底）。
    pub fn body_viewport(&self) -> Rect {
        Rect::new(
            Self::RAIL,
            Self::HEADER_BODY_TOP,
            (self.w - Self::RAIL).max(0.0),
            (self.h - Self::HEADER_BODY_TOP).max(0.0),
        )
    }

    /// 全宽面板外框左沿：与内容列左缘重合。
    pub fn panel_x(&self) -> f32 {
        self.x
    }

    /// 全宽面板外框宽度。
    pub fn panel_w(&self) -> f32 {
        self.cw
    }

    /// 面板内文字/分割线的左边：外框左沿 + `GAP_L`。
    pub fn inner_x(&self) -> f32 {
        self.x + theme::GAP_L
    }

    /// 面板内文字/分割线的右边：外框右沿 - `GAP_L`。
    pub fn inner_right(&self) -> f32 {
        self.right() - theme::GAP_L
    }

    /// 面板内文字/分割线可用的净宽。
    pub fn inner_w(&self) -> f32 {
        self.cw - theme::GAP_L * 2.0
    }

    /// 桌面卡片页右栏：deck 固定 400，栏间 `GAP_L = 16`。
    pub fn desk_rx(&self) -> f32 {
        self.x + 400.0 + theme::GAP_L
    }

    pub fn desk_rw(&self) -> f32 {
        (self.cw - 400.0 - theme::GAP_L).max(0.0)
    }

    /// Dock 页两张控制卡等宽、间隔 `GAP_L = 16`。
    pub fn dock_left_x(&self) -> f32 {
        self.x
    }

    pub fn dock_left_w(&self) -> f32 {
        ((self.cw - theme::GAP_L) * 0.5).max(0.0)
    }

    pub fn dock_right_x(&self) -> f32 {
        self.dock_left_x() + self.dock_left_w() + theme::GAP_L
    }

    pub fn dock_right_w(&self) -> f32 {
        (self.right() - self.dock_right_x()).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_992_uses_only_tokens_and_derives_columns() {
        let l = Layout::new(992.0, 670.0);
        assert_eq!(l.x, 80.0);
        assert_eq!(l.cw, 896.0);
        assert_eq!(l.right(), 976.0);
        assert_eq!(l.panel_x(), 80.0);
        assert_eq!(l.panel_w(), 896.0);
        assert_eq!(l.inner_x() - l.panel_x(), theme::GAP_L);
        assert_eq!(l.panel_x() + l.panel_w() - l.inner_right(), theme::GAP_L);
        assert_eq!(l.inner_x(), 96.0);
        assert_eq!(l.inner_right(), 960.0);
        assert_eq!(l.inner_w(), 864.0);
        assert_eq!(l.desk_rx(), 496.0);
        assert_eq!(l.desk_rx() - (l.x + 400.0), theme::GAP_L);
        assert_eq!(l.desk_rw(), 480.0);
        assert_eq!(l.dock_left_x(), l.x);
        assert_eq!(l.dock_left_w(), 440.0);
        assert_eq!(l.dock_right_w(), 440.0);
        assert_eq!(l.dock_right_x() - (l.dock_left_x() + l.dock_left_w()), theme::GAP_L);
    }

    #[test]
    fn wide_window_uses_integer_geometry() {
        let l = Layout::new(1920.0, 1080.0);
        assert_eq!(l.cw, 1180.0);
        assert_eq!(l.x, 402.0);
        assert_eq!(l.right(), 1582.0);
        // 可用区是 x=80..1904；内容 1180 居中，左右各留 322。
        assert_eq!(l.x - 80.0, 1904.0 - l.right());
        assert_eq!(l.dock_left_w(), 582.0);
        assert_eq!(l.dock_right_w(), 582.0);
        assert_eq!(l.dock_right_x(), 1000.0);
    }

    #[test]
    fn four_pages_share_one_header_template() {
        for h in [670.0, 672.0, 1080.0] {
            let l = Layout::new(992.0, h);
            let header = l.header();
            assert_eq!(header.title, Rect::new(80.0, 30.0, 896.0, 32.0));
            assert_eq!(header.subtitle, Rect::new(80.0, 70.0, 896.0, 20.0));
            assert_eq!(header.subtitle.y - header.title.bottom(), theme::GAP_S);
            assert_eq!(header.body_top - header.subtitle.bottom(), theme::GAP_S);
            assert_eq!(header.body_top, 98.0);
            assert_eq!(l.header_band(), Rect::new(64.0, 30.0, 928.0, 68.0));
            assert_eq!(l.body_viewport().y, header.body_top);
        }
    }
}
