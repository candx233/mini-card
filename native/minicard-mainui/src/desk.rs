//! 桌面卡片页几何、桌面页动效状态与 `desk::*` 公共路径门面。
//!
//! 所有主窗文字经 [`theme::TextRole`] 取字号/行高/400 字重/0em 字距；
//! 页面几何由 [`crate::rows`] 的行盒和五档间距推导，绘制/命中/壳层拖动共用同一份几何。
//! 本模块只画一帧，不 `g.begin()/end()`；命中表由 `HitTable` 带出。
//! 通用绘制件（矩形/颜色/文字对齐/开关/分段/胶囊/滑杆/调色板）在 [`crate::widgets`]；
//! 整窗外壳/四页路由在子模块 `desk::pages`（[`paint_body`]），桌面卡片页绘制在
//! `desk::desktop`（`paint_desktop`）。本模块保留几何、动效状态与原有 `desk::*`
//! 公共路径（见下方 `pub use`）。

use minicard_ui::Rect;

use crate::anim;
use crate::layout::{Layout, PageHeader};
use crate::rows::{self, Separator};
use crate::state::MainState;
use crate::theme::{self, TextRole};
pub use crate::widgets::{
    chip, d, fill, mix, paint_page_header, r, rgba, segmented, segmented_disabled, slider_thumb,
    slider_thumb_top, slider_track, stroke, stroke_a, switch, switch_ex, text, text_aligned,
    text_aligned_ellipsis, text_aligned_ink_y, SegItem, SLIDER_TRACK_H,
};

pub use crate::widgets::{SWITCH_H, SWITCH_W, THUMB_MAX_R};

mod desktop;
mod pages;

// 整窗路由/桌面页绘制在子模块；对外路径保持 `desk::paint_body` 不变。
pub use pages::paint_body;

// ─── 稳定 id（先用常量；以后由页面注册表发号）───
pub const ID_NAV0: u32 = 10;
pub const ID_CHIP0: u32 = 20;
pub const ID_CARD: u32 = 30;
pub const ID_SHOW: u32 = 40;
pub const ID_PIN: u32 = 41;
pub const ID_RATE0: u32 = 50;
/// 三档刷新间隔（秒）。绘制高亮、点击换算、落盘（`rate_secs * 1000`）共用这一张表。
pub const RATE_SECS: [u32; 3] = [1, 2, 5];
pub const ID_X: u32 = 60;
pub const ID_Y: u32 = 61;
pub const ID_GAP: u32 = 62;
pub const ID_LOCATE: u32 = 63;
pub const ID_TB_MIN: u32 = 210;
pub const ID_TB_MAX: u32 = 211;
pub const ID_TB_CLOSE: u32 = 212;

// ─── 桌面卡片页几何（DIP）────────────────────────────────────────────────────
/// 卡堆轨道步长（沿用既有卡片预览视觉比例；卡片内部不归本规范管）。
pub const DECK_STEP: f32 = 280.0;
/// 非选中卡的减光幅度：旧 WebView 版（已删除）的 `.slide:not(.on)` 的 opacity .42 → 1 − .58。
pub const DECK_DIM: f32 = 0.58;
/// 舞台上下渐隐高度：邻居在边上被吃掉，看起来才像一条能上下滚的轨道。
pub const DECK_FADE_H: f32 = 56.0;
pub const DECK_X_W: f32 = 400.0;
pub const DECK_TOP: f32 = Layout::HEADER_BODY_TOP;
/// 舞台与右栏末行/末面板同底：98 + 528 = 626。
pub const DESK_STAGE_H: f32 = 528.0;
pub const DESK_CONTENT_BOTTOM: f32 = DECK_TOP + DESK_STAGE_H;
pub const DESK_RIGHT_HINT_Y: f32 = Layout::HEADER_BODY_TOP;
pub const DESK_CHIPS_Y: f32 = DESK_RIGHT_HINT_Y + theme::LH_HINT + theme::GAP_S;
pub const CHIP_W: f32 = 92.0;
pub const CHIP_H: f32 = 32.0;
/// 胶囊最小外边距 12 + 4 字组最大 66 + 右边距 12：宽度足够 92；相邻间隔只用 GAP_XS=4。
pub const CHIP_STEP: f32 = CHIP_W + theme::GAP_XS;
pub const DESK_CHIP_ROW2_Y: f32 = DESK_CHIPS_Y + CHIP_H + theme::GAP_S;
pub const DESK_DISPLAY_TOP: f32 = DESK_CHIP_ROW2_Y + CHIP_H + theme::GAP_L;
pub const DESK_DISPLAY_ROWS: usize = 4;
pub const DESK_POSITION_ROWS: usize = 3;
pub const INPUT_H: f32 = 30.0;
pub const POSITION_INPUT_W: f32 = 82.0;
pub const POSITION_LABEL_W: f32 = 28.0;
pub const STANDARD_BUTTON_H: f32 = 32.0;

/// 卡堆里第 `index` 张卡的纵向中心（未减卡片半高）：选中卡落在舞台正中，
/// 上下邻居各差整数个 [`DECK_STEP`]。
pub fn deck_slide_center(deck_center_y: f32, pos: f32, index: usize) -> f32 {
    deck_center_y + (index as f32 - pos) * DECK_STEP
}

/// 卡堆里第 `index` 张卡的不透明度：正中 1.0，相邻 0.42，再远不再更淡。
pub fn deck_slide_alpha(pos: f32, index: usize) -> f32 {
    1.0 - DECK_DIM * (index as f32 - pos).abs().clamp(0.0, 1.0)
}

// ─── 标题栏三键几何 ─────────────────────────────────────────────────────────
pub const TB_CELL_W: f32 = 48.0;
pub const TB_CELL_H: f32 = 30.0;

/// 第 `i` 格（0=最小化，1=最大化，2=关闭）的左缘：三格右缘贴齐窗口。
pub fn titlebar_cell_x(w: f32, i: usize) -> f32 {
    w - TB_CELL_W * (3 - i.clamp(0, 2)) as f32
}

/// 卡堆舞台（DIP）：`(x, y, w, h)`。滚轮命中 / 窗口位置都用这一份。
pub fn deck_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.x, DECK_TOP, DECK_X_W, DESK_STAGE_H)
}

/// 桌面页右侧控制面板中的一条单行设置项（去掉说明后的行槽 + 居中标签）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeskDisplayRow {
    pub slot: Rect,
    pub label: Rect,
    pub center_y: f32,
    /// 本行之后的居中分割线（最后一行没有）。
    pub separator: Option<Separator>,
}

/// 桌面页右侧控制面板中的一条单行位置项。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionRowGeom {
    pub slot: Rect,
    pub label: Rect,
    pub input: Rect,
    pub track: Rect,
    pub center_y: f32,
    pub hit: Rect,
    /// 本行之后的居中分割线（最后一行没有）。
    pub separator: Option<Separator>,
}

/// 桌面页全部行盒与控件几何；绘制、命中、EDIT 跟随与测试共用。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeskGeometry {
    pub header: PageHeader,
    pub stage: Rect,
    pub caption: Rect,
    pub right_hint: Rect,
    pub display_panel: Rect,
    pub display_rows: [DeskDisplayRow; DESK_DISPLAY_ROWS],
    pub display_switches: [Rect; 2],
    pub refresh_segments: [Rect; 3],
    pub size_value: Rect,
    pub position_panel: Rect,
    pub position_title: Rect,
    pub locate_button: Rect,
    pub position_rows: [PositionRowGeom; DESK_POSITION_ROWS],
}

/// 由内容列宽与行高/token 推导桌面页全部几何。
pub fn geometry(l: &Layout) -> DeskGeometry {
    let rx = l.desk_rx();
    let rw = l.desk_rw();
    let inner_x = rx + theme::GAP_L;
    let inner_right = rx + rw - theme::GAP_L;
    let inner_w = (rw - theme::GAP_L * 2.0).max(0.0);
    let switch_x = inner_right - SWITCH_W;
    let text_w = (switch_x - theme::GAP_L - inner_x).max(0.0);

    let display_first = DESK_DISPLAY_TOP + rows::PANEL_PAD_Y;
    // 显示面板四行同属一个列表，最高控件是刷新间隔 32px 分段 → 统一 32 行槽。
    let display_rows = std::array::from_fn(|i| {
        let top = display_first + i as f32 * (rows::ROW_CTRL_H + theme::GAP_L);
        let slot = Rect::new(inner_x, top, inner_w, rows::ROW_CTRL_H);
        let label = rows::slot_line(TextRole::Label, inner_x, top, rows::ROW_CTRL_H, text_w);
        let center_y = rows::center_of(top, rows::ROW_CTRL_H);
        let separator = if i + 1 < DESK_DISPLAY_ROWS {
            Some(rows::separator(inner_x, slot.bottom(), inner_w))
        } else {
            None
        };
        DeskDisplayRow { slot, label, center_y, separator }
    });
    let display_switches = std::array::from_fn(|i| {
        rows::centered(display_rows[i].center_y, SWITCH_W, SWITCH_H, switch_x)
    });
    let refresh_w = 56.0;
    let refresh_x = inner_right - refresh_w * 3.0;
    let refresh_segments = std::array::from_fn(|i| {
        rows::centered(
            display_rows[2].center_y,
            refresh_w,
            STANDARD_BUTTON_H,
            refresh_x + i as f32 * refresh_w,
        )
    });
    let size_value = Rect::new(
        inner_right - 100.0,
        display_rows[3].center_y - TextRole::Label.line_h() * 0.5,
        100.0,
        TextRole::Label.line_h(),
    );
    let display_panel = Rect::new(
        rx,
        DESK_DISPLAY_TOP,
        rw,
        rows::panel_bottom(display_rows[DESK_DISPLAY_ROWS - 1].slot.bottom()) - DESK_DISPLAY_TOP,
    );

    let position_panel_top = display_panel.bottom() + theme::GAP_L;
    // 标题带 32px「在桌面上高亮」按钮 → 标题槽 32；标题文字在槽内居中。
    let position_title_slot_top = position_panel_top + rows::PANEL_PAD_Y;
    let position_title = rows::slot_line(
        TextRole::SectionTitle,
        inner_x,
        position_title_slot_top,
        rows::ROW_CTRL_H,
        200.0,
    );
    let title_center = rows::center_of(position_title_slot_top, rows::ROW_CTRL_H);
    let locate_button = rows::button32(inner_right - 132.0, title_center, 132.0);
    let position_first = position_title_slot_top + rows::ROW_CTRL_H + theme::GAP_S;
    let input_x = inner_x + POSITION_LABEL_W + theme::GAP_M;
    let track_x = input_x + POSITION_INPUT_W + theme::GAP_L;
    let track_w = (inner_right - THUMB_MAX_R - track_x).max(8.0);
    // 位置三行：30px 输入框是最高控件 → 统一 30 行槽（轨道/滑块居中在槽中心）。
    let position_rows = std::array::from_fn(|i| {
        let top = position_first + i as f32 * (rows::ROW_INPUT_H + theme::GAP_L);
        let slot = Rect::new(inner_x, top, inner_w, rows::ROW_INPUT_H);
        let label = rows::slot_line(TextRole::Label, inner_x, top, rows::ROW_INPUT_H, POSITION_LABEL_W);
        let center_y = rows::center_of(top, rows::ROW_INPUT_H);
        let input = rows::centered(center_y, POSITION_INPUT_W, INPUT_H, input_x);
        let track = Rect::new(
            track_x,
            center_y - SLIDER_TRACK_H * 0.5,
            track_w,
            SLIDER_TRACK_H,
        );
        let hit = Rect::new(input.x, input.y, (inner_right - input.x).max(0.0), INPUT_H);
        let separator = if i + 1 < DESK_POSITION_ROWS {
            Some(rows::separator(inner_x, slot.bottom(), inner_w))
        } else {
            None
        };
        PositionRowGeom {
            slot,
            label,
            input,
            track,
            center_y,
            hit,
            separator,
        }
    });
    let position_bottom = rows::panel_bottom(position_rows[DESK_POSITION_ROWS - 1].slot.bottom());
    let position_panel = Rect::new(
        rx,
        position_panel_top,
        rw,
        position_bottom - position_panel_top,
    );

    let stage = Rect::new(l.x, DECK_TOP, DECK_X_W, DESK_STAGE_H);
    DeskGeometry {
        header: l.header(),
        stage,
        caption: Rect::new(
            stage.x,
            stage.bottom() + theme::GAP_S,
            stage.w,
            theme::LH_HINT,
        ),
        right_hint: Rect::new(rx, DESK_RIGHT_HINT_Y, rw, theme::LH_HINT),
        display_panel,
        display_rows,
        display_switches,
        refresh_segments,
        size_value,
        position_panel,
        position_title,
        locate_button,
        position_rows,
    }
}

/// 第 `i` 颗卡片胶囊的窗口矩形：前五颗一行，其余第二行，相邻净距 `GAP_XS=4`。
pub fn chip_rect(l: &Layout, i: usize) -> Rect {
    let (col, y) = if i < 5 {
        (i, DESK_CHIPS_Y)
    } else {
        (i - 5, DESK_CHIP_ROW2_Y)
    };
    let x = l.desk_rx() + col as f32 * CHIP_STEP;
    Rect::new(x, y, CHIP_W, CHIP_H)
}

// ─── 页面动效状态 ───────────────────────────────────────────────────────────

/// 一帧里的过渡状态：`page` 0→1 是新页淡入 + 6px 上移，`nav` 是侧栏选中块的浮点位置。
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub page: f32,
    pub nav: f32,
    pub scroll_hot: bool,
    pub maxed: bool,
}

impl Anim {
    pub fn done(st: &MainState) -> Self {
        Self {
            page: 1.0,
            nav: st.page.nav_index() as f32,
            scroll_hot: false,
            maxed: false,
        }
    }
}

impl Default for Anim {
    fn default() -> Self {
        Self {
            page: 1.0,
            nav: 0.0,
            scroll_hot: false,
            maxed: false,
        }
    }
}

/// 本帧是否还有补间在跑（外壳据此决定 15ms 动画 timer 的启停）。
pub fn anim_active() -> bool {
    anim::active()
}

/// 切页时清空补间，避免旧页 hover 串到新页。
pub fn anim_reset() {
    anim::reset();
}

/// 桌面页位置滑杆的轨道（绘制/壳层拖动共用）；`row`：0=X，1=Y，2=间距。
pub fn position_slider_track(l: &Layout, row: usize) -> Option<Rect> {
    geometry(l).position_rows.get(row).map(|r| r.track)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_three_cells_fill_the_right_corner() {
        let w = 992.0;
        let xs: Vec<f32> = (0..3).map(|i| titlebar_cell_x(w, i)).collect();
        assert_eq!(xs, vec![848.0, 896.0, 944.0]);
        assert!((xs[1] - (xs[0] + TB_CELL_W)).abs() < 1e-3);
        assert!((xs[2] + TB_CELL_W - w).abs() < 1e-3);
        assert_eq!(TB_CELL_H, 30.0);
    }

    #[test]
    fn deck_keeps_selected_centered_and_neighbours_one_step_away() {
        let center = 100.0 + 526.0 * 0.5;
        assert!((deck_slide_center(center, 2.0, 2) - center).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 3) - (center + DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.0, 1) - (center - DECK_STEP)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 2) - (center - DECK_STEP * 0.5)).abs() < 1e-3);
        assert!((deck_slide_center(center, 2.5, 3) - (center + DECK_STEP * 0.5)).abs() < 1e-3);
    }

    #[test]
    fn deck_dim_matches_webview_opacity() {
        assert!((deck_slide_alpha(2.0, 2) - 1.0).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 1) - 0.42).abs() < 1e-6);
        assert!((deck_slide_alpha(2.0, 3) - 0.42).abs() < 1e-6);
        let mid = deck_slide_alpha(2.5, 3);
        assert!(mid > 0.42 && mid < 1.0);
    }

    #[test]
    fn desktop_geometry_derives_from_stack_and_tokens() {
        let l = Layout::new(992.0, 672.0);
        let g = geometry(&l);
        assert_eq!(g.header.title, Rect::new(80.0, 30.0, 896.0, 32.0));
        assert_eq!(g.header.subtitle, Rect::new(80.0, 70.0, 896.0, 20.0));
        assert_eq!(g.stage, Rect::new(80.0, 98.0, 400.0, 528.0));
        assert_eq!(g.right_hint.y, 98.0);
        assert_eq!(g.display_panel.y, 214.0);
        assert_eq!(g.display_panel.x, 496.0);
        assert_eq!(g.display_panel.w, 480.0);
        // 四行列表含 32px 分段控件 → 统一 32 行槽 + 16 分隔带 = 48 节奏，线从行槽 8/7。
        assert_eq!(g.display_panel.bottom() - g.display_rows[3].slot.bottom(), 12.0);
        assert_eq!(g.display_rows[0].slot.y - g.display_panel.y, 12.0);
        assert_eq!(g.display_rows[0].label.x - g.display_panel.x, 16.0);
        assert_eq!(
            g.display_panel.right() - g.display_switches[0].right(),
            16.0
        );
        for i in 0..3 {
            let s = g.display_rows[i];
            assert_eq!(s.slot.h, 32.0);
            assert_eq!(s.label.h, theme::LH_LABEL);
            assert_eq!(s.label.y, s.slot.y + 6.0);
            assert_eq!(s.center_y, s.slot.y + 16.0);
            assert_eq!(g.display_rows[i + 1].slot.y - s.slot.y, 48.0);
            let sep = s.separator.expect("前三行必须有分割线");
            assert_eq!(sep.prev_bottom, s.slot.bottom());
            assert_eq!(sep.rule.y - s.slot.bottom(), 8.0);
            assert_eq!(g.display_rows[i + 1].slot.y - (sep.rule.y + 1.0), 7.0);
        }
        assert_eq!(g.display_rows[3].slot.h, 32.0);
        assert!(g.display_rows[3].separator.is_none());
        assert_eq!(
            g.display_switches[0].y + g.display_switches[0].h * 0.5,
            g.display_rows[0].center_y
        );
        assert_eq!(
            g.display_switches[1].y + g.display_switches[1].h * 0.5,
            g.display_rows[1].center_y
        );
        for seg in g.refresh_segments {
            assert_eq!(seg.y + seg.h * 0.5, g.display_rows[2].center_y);
            assert_eq!(seg.h, 32.0);
        }
        assert_eq!(g.size_value.y + g.size_value.h * 0.5, g.display_rows[3].center_y);
        assert_eq!(g.size_value.h, TextRole::Label.line_h());
        assert_eq!(g.size_value.right(), g.display_panel.right() - 16.0);
        // 面板间 16；位置面板标题带 32px 高亮按钮 → 标题槽 32 + GAP_S 8 → 三条 30 行槽项。
        assert_eq!(g.position_panel.y - g.display_panel.bottom(), 16.0);
        assert_eq!(g.locate_button.y - g.position_panel.y, 12.0);
        assert_eq!(g.position_title.y + 12.0, g.locate_button.y + 16.0);
        assert_eq!(g.position_rows[0].slot.y - g.locate_button.bottom(), 8.0);
        for i in 0..2 {
            let a = g.position_rows[i];
            let b = g.position_rows[i + 1];
            assert_eq!(a.slot.h, 30.0);
            assert_eq!(a.label.y, a.slot.y + 5.0);
            assert_eq!(b.slot.y - a.slot.y, 46.0);
            let sep = a.separator.expect("前两行必须有分割线");
            assert_eq!(sep.prev_bottom, a.slot.bottom());
            assert_eq!(sep.rule.y - a.slot.bottom(), 8.0);
            assert_eq!(b.slot.y - (sep.rule.y + 1.0), 7.0);
        }
        for r in g.position_rows {
            assert_eq!(r.input.y + r.input.h * 0.5, r.center_y);
            assert_eq!(r.track.y + r.track.h * 0.5, r.center_y);
            assert_eq!(r.label.y + r.label.h * 0.5, r.center_y);
            assert!(r.track.right() + THUMB_MAX_R <= g.position_panel.right() - 16.0 + 0.001);
        }
        assert!(g.position_panel.bottom() <= g.stage.bottom());
        assert_eq!(g.display_panel.bottom(), 414.0);
        assert_eq!(g.position_panel.bottom(), 616.0);
        assert_eq!(g.caption.y - g.stage.bottom(), 8.0);
        assert_eq!(g.caption.bottom(), 654.0);
        assert!(g.caption.bottom() <= l.h);
        // 按钮32高，图标/文字组与标题行槽中心同高且左右内边距 >= 12。
        assert_eq!(g.locate_button.h, 32.0);
        assert_eq!(
            g.locate_button.y + g.locate_button.h * 0.5,
            g.position_panel.y + 12.0 + 16.0
        );
        assert_eq!(g.locate_button.right(), g.position_panel.right() - 16.0);
        assert_eq!(
            g.position_panel.bottom(),
            g.position_rows[2].slot.bottom() + 12.0
        );
    }

    #[test]
    fn desktop_wide_expands_right_column_without_breaking_end_lines() {
        for width in [992.0, 1200.0, 1440.0, 1920.0] {
            let l = Layout::new(width, 720.0);
            let g = geometry(&l);
            assert_eq!(g.stage.right() + 16.0, g.right_hint.x);
            assert_eq!(g.caption.y, 634.0);
            assert_eq!(g.display_panel.bottom(), 414.0);
            assert_eq!(g.position_panel.bottom(), 616.0);
            assert!(g.refresh_segments[2].right() <= g.display_panel.right() - 16.0 + 0.01);
        }
    }

    #[test]
    fn desktop_chips_fill_five_columns_per_row_with_token_gap() {
        for width in [992.0_f32, 1440.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let rx = l.desk_rx();
            let first: Vec<Rect> = (0..5).map(|i| chip_rect(&l, i)).collect();
            let second: Vec<Rect> = (5..10).map(|i| chip_rect(&l, i)).collect();
            assert_eq!(first[0], Rect::new(rx, 126.0, 92.0, 32.0));
            assert_eq!(
                second[0],
                Rect::new(rx, 166.0, 92.0, 32.0),
                "第二行必须回到内容列左缘"
            );
            for row in [&first, &second] {
                for i in 0..4 {
                    assert_eq!(row[i + 1].x - row[i].right(), theme::GAP_XS);
                }
                assert!(
                    row[4].right() <= l.right(),
                    "row right {} > {}",
                    row[4].right(),
                    l.right()
                );
            }
            assert_eq!(second[0].y - first[0].bottom(), theme::GAP_S);
            assert_eq!(
                geometry(&l).display_panel.y - second[0].bottom(),
                theme::GAP_L
            );
        }
    }

    /// 路由/桌面页搬进子模块后，壳与 mainui 已用的 `desk::*` 路径、`paint_body` 签名、
    /// 上一轮 widgets 公共 re-export 与几何/滚动辅助必须原样可达。
    #[test]
    fn desk_split_keeps_public_paths_and_reexports() {
        use crate::data::PreviewData;
        use minicard_draw::text::TextEngine;
        use minicard_shell::gfx::Gfx;
        use minicard_ui::HitTable;
        use windows::core::Result;

        let _paint: fn(
            &Gfx,
            &TextEngine,
            &MainState,
            &PreviewData,
            &mut HitTable,
            Anim,
        ) -> Result<()> = crate::desk::paint_body;
        let _: fn() -> bool = crate::desk::anim_active;
        let _: fn() = crate::desk::anim_reset;
        let _: fn(&Layout, usize) -> Option<Rect> = crate::desk::position_slider_track;
        let _: fn(&Layout) -> (f32, f32, f32, f32) = crate::desk::deck_stage;
        let _: fn(&Layout) -> DeskGeometry = crate::desk::geometry;
        let _: [u32; 3] = crate::desk::RATE_SECS;
        let _: [u32; 11] = [
            crate::desk::ID_NAV0,
            crate::desk::ID_CHIP0,
            crate::desk::ID_CARD,
            crate::desk::ID_SHOW,
            crate::desk::ID_PIN,
            crate::desk::ID_RATE0,
            crate::desk::ID_X,
            crate::desk::ID_Y,
            crate::desk::ID_GAP,
            crate::desk::ID_LOCATE,
            crate::desk::ID_TB_MIN,
        ];
        let _: [u32; 2] = [crate::desk::ID_TB_MAX, crate::desk::ID_TB_CLOSE];

        fn reachable<T>(_: T) {}
        // widgets re-export（上一轮保留项）
        reachable(crate::desk::chip);
        reachable(crate::desk::d);
        reachable(crate::desk::fill);
        reachable(crate::desk::mix);
        reachable(crate::desk::paint_page_header);
        reachable(crate::desk::r);
        reachable(crate::desk::rgba);
        reachable(crate::desk::segmented);
        reachable(crate::desk::segmented_disabled);
        reachable(crate::desk::slider_thumb);
        reachable(crate::desk::slider_thumb_top);
        reachable(crate::desk::slider_track);
        reachable(crate::desk::stroke);
        reachable(crate::desk::stroke_a);
        reachable(crate::desk::switch);
        reachable(crate::desk::switch_ex);
        reachable(crate::desk::text);
        reachable(crate::desk::text_aligned);
        reachable(crate::desk::text_aligned_ellipsis);
        reachable(crate::desk::SegItem {
            id: 1,
            label: "x",
            on: false,
            w: 1.0,
        });
        reachable(crate::desk::SLIDER_TRACK_H);
        reachable(crate::desk::SWITCH_H);
        reachable(crate::desk::SWITCH_W);
        reachable(crate::desk::THUMB_MAX_R);
        // 桌面页动效状态/几何类型路径
        let anim = Anim::default();
        assert_eq!(
            (anim.page, anim.nav, anim.scroll_hot, anim.maxed),
            (1.0, 0.0, false, false)
        );
        let l = Layout::new(992.0, 672.0);
        let geo = crate::desk::geometry(&l);
        assert_eq!(geo.stage, Rect::new(80.0, 98.0, 400.0, 528.0));
    }

    /// 舞台/滑轨/命中共用同一份几何：壳层拖动与编辑框跟随用的辅助必须与绘制几何一致。
    #[test]
    fn deck_stage_and_position_tracks_share_paint_geometry() {
        for (w, h) in [
            (992.0, 672.0),
            (1200.0, 720.0),
            (1440.0, 900.0),
            (1920.0, 1080.0),
        ] {
            let l = Layout::new(w, h);
            let g = geometry(&l);
            assert_eq!(deck_stage(&l), (g.stage.x, g.stage.y, g.stage.w, g.stage.h));
            assert_eq!(g.stage, Rect::new(l.x, DECK_TOP, DECK_X_W, DESK_STAGE_H));
            assert_eq!(g.stage.bottom(), DESK_CONTENT_BOTTOM);
            assert_eq!(g.caption.y, g.stage.bottom() + theme::GAP_S);
            for row in 0..DESK_POSITION_ROWS {
                let track = position_slider_track(&l, row);
                assert_eq!(
                    track,
                    Some(g.position_rows[row].track),
                    "第 {row} 条滑轨几何漂移"
                );
                let t = track.unwrap();
                assert_eq!(t.h, SLIDER_TRACK_H);
                assert_eq!(t.y + t.h * 0.5, g.position_rows[row].center_y);
                assert_eq!(g.position_rows[row].hit.x, g.position_rows[row].input.x);
                assert!(g.position_rows[row].hit.x <= t.x);
                assert!(t.right() <= g.position_rows[row].hit.right());
            }
            assert_eq!(position_slider_track(&l, DESK_POSITION_ROWS), None);
        }
    }

    /// 右栏两面板在 992–1920 宽度内互不重叠、控件不越界，绘制与命中表用的矩形保持可读可点。
    #[test]
    fn desktop_controls_stay_inside_panels_without_overlap() {
        for width in [992.0, 1200.0, 1440.0, 1920.0] {
            let l = Layout::new(width, 720.0);
            let g = geometry(&l);
            assert!(g.display_panel.right() <= l.right());
            assert_eq!(g.display_panel.right(), g.position_panel.right());
            assert!(g.position_panel.y >= g.display_panel.bottom() + theme::GAP_L - 0.001);
            for i in 0..DESK_DISPLAY_ROWS {
                let row = g.display_rows[i];
                assert!(row.label.x >= g.display_panel.x + theme::GAP_L - 0.001);
                assert!(row.label.right() <= g.display_panel.right() - theme::GAP_L + 0.001);
                if i < 2 {
                    let sw = g.display_switches[i];
                    assert!(
                        sw.x >= row.label.right() + theme::GAP_L - 0.001,
                        "开关压到文字列"
                    );
                    assert!(sw.right() <= g.display_panel.right() - theme::GAP_L + 0.001);
                    assert!(sw.y >= g.display_panel.y && sw.bottom() <= g.display_panel.bottom());
                }
            }
            for i in 0..3 {
                let seg = g.refresh_segments[i];
                assert!(seg.x >= g.display_panel.x && seg.right() <= g.display_panel.right());
                if i > 0 {
                    assert_eq!(
                        seg.x,
                        g.refresh_segments[i - 1].right(),
                        "刷新分段应紧邻无重叠"
                    );
                }
            }
            for row in &g.position_rows {
                assert!(row.label.right() + theme::GAP_M <= row.input.x + 0.001);
                assert!(row.input.right() + theme::GAP_L <= row.track.x + 0.001);
                assert!(
                    row.track.right() + THUMB_MAX_R
                        <= g.position_panel.right() - theme::GAP_L + 0.001
                );
                assert_eq!(row.hit.right(), g.position_panel.right() - theme::GAP_L);
                assert!(row.hit.y <= row.track.y && row.track.bottom() <= row.hit.bottom());
            }
            assert!(g.locate_button.right() <= g.position_panel.right() - theme::GAP_L + 0.001);
        }
    }
}
