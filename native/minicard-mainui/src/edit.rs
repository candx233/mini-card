//! 原生 EDIT 与自绘输入框的同一份显示几何。
//!
//! 静态框、命中框与外壳里的原生浮窗都从这里取矩形：目标滚动值先变成当前页
//! 真实使用的显示偏移，再加切页位移；滚出正文视口则 `visible=false`，由外壳
//! 提交并关闭原生框。外壳不再保存一份永远不会更新的 `edit_rect`。

use minicard_ui::Rect;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::layout::Layout;
use crate::state::{MainState, Page};
use crate::theme;

pub const SETTINGS_VIEWPORT_TOP: f32 = Layout::HEADER_BODY_TOP;
pub const BODY_FS: f32 = theme::FS_BODY;
pub const BODY_LH: f32 = theme::LH_BODY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditTarget {
    DeskX,
    DeskY,
    DeskGap,
    City,
}

impl EditTarget {
    pub fn page(self) -> Page {
        match self {
            EditTarget::DeskX | EditTarget::DeskY | EditTarget::DeskGap => Page::Desk,
            EditTarget::City => Page::Settings,
        }
    }

    pub fn is_numeric(self) -> bool {
        !matches!(self, EditTarget::City)
    }
}

/// 原生 EDIT 的外观契约；字段与静态框共享，GDI 只负责按 DPI 落成物理像素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditStyle {
    pub font_size_dip: f32,
    pub line_height_dip: f32,
    pub pad_x_dip: f32,
    pub align_right: bool,
    pub background: (u8, u8, u8),
    pub text: (u8, u8, u8),
    pub border: (u8, u8, u8),
    pub radius: f32,
}

impl EditStyle {
    pub const fn city() -> Self {
        Self {
            font_size_dip: BODY_FS,
            line_height_dip: BODY_LH,
            pad_x_dip: theme::GAP_M,
            align_right: false,
            background: theme::PANEL_SOFT,
            text: theme::FG,
            border: theme::LINE,
            radius: theme::R_BTN,
        }
    }

    pub const fn numeric() -> Self {
        Self {
            font_size_dip: BODY_FS,
            line_height_dip: BODY_LH,
            pad_x_dip: theme::GAP_S,
            align_right: true,
            background: theme::PANEL_SOFT,
            text: theme::FG,
            border: theme::LINE,
            radius: theme::R_BTN,
        }
    }
}

/// 所有信息都来自 `mainui`：哪个目标、当前显示矩形、静态一致的外观、是否仍可见。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditSpec {
    pub target: EditTarget,
    pub shown_rect: Rect,
    pub style: EditStyle,
    pub visible: bool,
}

impl EditSpec {
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.shown_rect.x,
            top: self.shown_rect.y,
            right: self.shown_rect.right(),
            bottom: self.shown_rect.bottom(),
        }
    }
}

/// 城市输入框在设置页**正文坐标**里的静态矩形。
pub fn city_box_rect(l: &Layout) -> Rect {
    crate::settings::geometry(l).city_input
}

/// 桌面数值输入框（X/Y/间距）在桌面页正文坐标里的静态矩形。
pub fn desk_number_rect(l: &Layout, target: EditTarget) -> Option<Rect> {
    let row = match target {
        EditTarget::DeskX => 0,
        EditTarget::DeskY => 1,
        EditTarget::DeskGap => 2,
        EditTarget::City => return None,
    };
    Some(crate::desk::geometry(l).position_rows[row].input)
}

pub fn base_rect(l: &Layout, target: EditTarget) -> Option<(Rect, EditStyle)> {
    match target {
        EditTarget::City => Some((city_box_rect(l), EditStyle::city())),
        _ => desk_number_rect(l, target).map(|r| (r, EditStyle::numeric())),
    }
}

pub fn settings_viewport(l: &Layout) -> Rect {
    l.body_viewport()
}

pub fn desk_viewport(l: &Layout) -> Rect {
    Rect::new(64.0, 30.0, (l.w - 64.0).max(0.0), (l.h - 30.0).max(0.0))
}

fn fully_inside(r: Rect, v: Rect) -> bool {
    r.x >= v.x - 0.01
        && r.y >= v.y - 0.01
        && r.right() <= v.right() + 0.01
        && r.bottom() <= v.bottom() + 0.01
        && r.w > 0.0
        && r.h > 0.0
}

/// 纯几何版本：调用方给出本帧设置页正文的显示滚动偏移（Dock 有自己的视口，
/// 不参与输入框定位）和当前页补间 `page_dy`。绘制、命中、EDIT 共用这个结果。
pub fn spec_at(
    l: &Layout,
    st: &MainState,
    target: EditTarget,
    page_dy: f32,
    settings_scroll_display: f32,
) -> Option<EditSpec> {
    let (base, style) = base_rect(l, target)?;
    let scrolled = if target == EditTarget::City {
        -settings_scroll_display
    } else {
        0.0
    };
    let shown = Rect::new(base.x, base.y + scrolled + page_dy, base.w, base.h);
    let viewport = if target == EditTarget::City {
        settings_viewport(l)
    } else {
        desk_viewport(l)
    };
    let visible = st.page == target.page() && fully_inside(shown, viewport);
    Some(EditSpec {
        target,
        shown_rect: shown,
        style,
        visible,
    })
}

/// 本帧版本：设置页显示偏移直接读绘制层同一个 `anim::tween` key，避免外壳
/// 另起一份缓动。补间中每帧都会跟随；滚出视口时 `visible=false`。
pub fn spec_current(
    l: &Layout,
    st: &MainState,
    target: EditTarget,
    page_dy: f32,
) -> Option<EditSpec> {
    let sdisp = crate::anim::tween(crate::anim::SCROLL_NS + 1, st.settings_scroll, 0.18);
    spec_at(l, st, target, page_dy, sdisp)
}

/// 静态自绘文字是否让位给原生编辑框。
pub fn is_editing(st: &MainState, target: EditTarget) -> bool {
    st.edit_target == Some(target)
}

/// 原生浮窗的客户区物理像素矩形 `(x, y, w, h)`：静态框向内缩 1px（对外像素
/// 取整后左右各留 1px 边线）。96 DPI、100×50 的 160×30 框得到 158×28。
pub fn popup_rect_px(shown: Rect, dpi: f32) -> (i32, i32, i32, i32) {
    let s = dpi.max(96.0) / 96.0;
    (
        (shown.x * s).round() as i32,
        (shown.y * s).round() as i32,
        ((shown.w * s).round() as i32 - 2).max(1),
        ((shown.h * s).round() as i32 - 2).max(1),
    )
}

/// 外壳实际 `SetWindowPos` 的左上角（屏幕上由主窗客户区原点再平移）。
pub fn popup_origin_dip(shown: Rect) -> (f32, f32) {
    (shown.x + 1.0, shown.y + 1.0)
}

/// 原生 EDIT 子窗在圆角浮窗客户区里的物理矩形 `(x, y, w, h)`。
///
/// 单行 GDI EDIT 把文字/选区贴在子窗顶边，不会自己在更高的宿主框里居中。
/// 宿主仍保持静态输入框的 158×28 外框；子窗只取实际文本行高（`tmHeight`），
/// 上下各留等量空白，于是光标、选区、候选窗和原生文字一起居中。
pub fn edit_text_rect_px(popup_w: i32, popup_h: i32, line_h_px: i32) -> (i32, i32, i32, i32) {
    let w = popup_w.max(1);
    let popup_h = popup_h.max(1);
    let h = line_h_px.clamp(1, popup_h);
    (0, (popup_h - h) / 2, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(page: Page) -> MainState {
        MainState {
            page,
            ..MainState::default()
        }
    }

    #[test]
    fn city_rect_matches_static_layout_at_zero_mid_and_max() {
        let l = Layout::new(992.0, 672.0);
        let mut st = state(Page::Settings);
        let base = city_box_rect(&l);
        assert_eq!((base.x, base.y, base.w, base.h), (628.0, 524.0, 160.0, 32.0));
        assert_eq!(base.y + base.h * 0.5, 540.0, "输入框以天气城市两行堆栈中心 T+22 居中");
        for sdisp in [0.0, 17.25, 50.0, 138.0] {
            let spec = spec_at(&l, &st, EditTarget::City, 0.0, sdisp).unwrap();
            assert_eq!(spec.shown_rect, Rect::new(base.x, base.y - sdisp, base.w, base.h));
            assert_eq!(spec.style, EditStyle::city());
            assert!(spec.visible);
        }
        // 宽屏改宽：右锚跟着 Layout，输入框自身宽高不变。
        let wide = Layout::new(1440.0, 900.0);
        let spec = spec_at(&wide, &st, EditTarget::City, 0.0, 138.0).unwrap();
        assert_eq!(spec.shown_rect.x, crate::settings::geometry(&wide).city_input.x);
        assert_eq!((spec.shown_rect.w, spec.shown_rect.h), (160.0, 32.0));

        // page_dy 同时进入显示矩形；目标页不匹配不可见。
        let spec = spec_at(&l, &st, EditTarget::City, 4.5, 12.0).unwrap();
        assert!((spec.shown_rect.y - (524.0 - 12.0 + 4.5)).abs() < 1e-4);
        st.page = Page::Desk;
        assert!(!spec_at(&l, &st, EditTarget::City, 0.0, 0.0).unwrap().visible);
    }

    #[test]
    fn city_clips_out_once_part_or_all_leaves_viewport() {
        let l = Layout::new(992.0, 670.0);
        let st = state(Page::Settings);
        let v = settings_viewport(&l);
        // 继续向下滚到输入框上沿贴住视口上沿仍可见；再越过 0.1px 即不可见，
        // 外壳必须提交并关闭，不能把原生框悬到标题区。
        let inside = 524.0 - v.y;
        assert!(spec_at(&l, &st, EditTarget::City, 0.0, inside).unwrap().visible);
        assert!(!spec_at(&l, &st, EditTarget::City, 0.0, inside + 0.1).unwrap().visible);
        // 标题区不是输入框可悬浮的地方。
        assert!(!spec_at(&l, &st, EditTarget::City, 0.0, 700.0).unwrap().visible);
    }

    #[test]
    fn desk_numeric_targets_share_rects_and_track_page_dy() {
        let l = Layout::new(992.0, 670.0);
        let st = state(Page::Desk);
        for (t, y) in [
            (EditTarget::DeskX, 517.0),
            (EditTarget::DeskY, 553.0),
            (EditTarget::DeskGap, 589.0),
        ] {
            let s = spec_at(&l, &st, t, 3.0, 999.0).unwrap();
            assert_eq!(s.shown_rect, Rect::new(552.0, y + 3.0, 82.0, 30.0));
            assert_eq!(s.style, EditStyle::numeric());
            assert!(s.visible);
            let center = s.shown_rect.y + s.shown_rect.h * 0.5;
            let row = crate::desk::geometry(&l).position_rows[match t {
                EditTarget::DeskX => 0,
                EditTarget::DeskY => 1,
                _ => 2,
            }];
            assert_eq!(center, row.center_y + 3.0, "输入框以位置单行项中心线居中对齐");
        }
    }

    #[test]
    fn popup_pixel_rect_rounding_is_consistent_across_real_dpis() {
        let r = Rect::new(100.0, 50.0, 160.0, 30.0);
        assert_eq!(popup_rect_px(r, 96.0), (100, 50, 158, 28));
        // 120/144/150 DPI 都是同一个 DIP 矩形 → 同一物理外框（仅取整一次）。
        for dpi in [120.0_f32, 144.0, 150.0] {
            let (x, y, w, h) = popup_rect_px(r, dpi);
            let s = dpi / 96.0;
            assert_eq!(x, (r.x * s).round() as i32);
            assert_eq!(y, (r.y * s).round() as i32);
            assert_eq!(w, (r.w * s).round() as i32 - 2);
            assert_eq!(h, (r.h * s).round() as i32 - 2);
        }
        assert_eq!(popup_origin_dip(r), (101.0, 51.0));
    }

    /// 回归：GDI 单行 EDIT 的文字/选区贴顶。宿主框保持 14/20 的静态几何，
    /// 子窗必须只占真实行高并上下等距留白（96 DPI 实测旧状态选区 y=0..20，
    /// 在 28px 内上偏 4px；修复后应为 y=4..24）。
    #[test]
    fn native_edit_text_line_is_vertically_centered_in_popup() {
        // 各档：popup 物理框（popup_rect_px）+ 该档微软雅黑 GDI tmHeight。
        for (dpi, popup_h, line_h) in [
            (96.0, 28, 20),
            (120.0, 38, 24),
            (144.0, 46, 28),
            (150.0, 48, 30),
            (192.0, 62, 36),
        ] {
            let (x, y, w, h) = edit_text_rect_px(158, popup_h, line_h);
            assert_eq!(x, 0, "dpi={dpi}");
            assert_eq!(w, 158, "dpi={dpi}");
            assert_eq!(h, line_h, "dpi={dpi}");
            assert_eq!(y, (popup_h - line_h) / 2, "dpi={dpi}");
            assert_eq!(y * 2 + h, popup_h, "48/96 DPI 奇数余量落到下沿: dpi={dpi}");
        }
        // 极端字体度量由宿主框夹住，绝不把子窗撑出浮窗。
        assert_eq!(edit_text_rect_px(10, 8, 80), (0, 0, 10, 8));
        assert_eq!(edit_text_rect_px(10, 8, 0), (0, 3, 10, 1));
    }
}
