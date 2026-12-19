//! 「添加应用到 Dock」主窗内模态：只画与算几何，不读文件、不写配置。
//!
//! 外壳把后台扫描结果/图标/已添加真值填进 [`AppDialogView`]；这里按可见槽位绘制
//! 并产出命中（行按钮、重试、关闭、遮罩、弹层本体吸收）。列表滚动是独立的像素
//! 偏移（每格 40 DIP），没有盖住末行的渐隐，底页滚动值完全不参与。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;

use crate::desk::{fill, mix, stroke, text, text_aligned};
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

pub const ID_APP_BACKDROP: u32 = 0x7000;
pub const ID_APP_DIALOG: u32 = 0x7001;
pub const ID_APP_CLOSE: u32 = 0x7002;
pub const ID_APP_RETRY: u32 = 0x7003;
pub const ID_APP_BTN_BASE: u32 = 0x0001_0000;

pub const DIALOG_W: f32 = 720.0;
pub const DIALOG_H: f32 = 570.0;
pub const HEADER_H: f32 = 86.0;
pub const BOTTOM_PAD: f32 = 16.0;
pub const ROW_H: f32 = 52.0;
pub const WHEEL_STEP: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AppDialogPhase {
    #[default]
    Loading,
    Ready,
    Empty,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppButtonState {
    Add,
    Adding,
    Added,
}

#[derive(Clone, Debug)]
pub struct AppDialogRow {
    pub key: String,
    pub name: String,
    pub icon: Option<Arc<minicard_draw::image::Image>>,
}

/// 绘制层只读视图。`added_keys` 是外壳按当前 Dock 真值算出的「已在 Dock」集合，
/// 不是按钮本地记忆；`pending_key` 用于“添加中…”吸收重复点击。
#[derive(Clone, Debug)]
pub struct AppDialogView {
    pub open: bool,
    pub phase: AppDialogPhase,
    pub items: Vec<AppDialogRow>,
    pub added_keys: HashSet<String>,
    pub pending_key: Option<String>,
    /// 添加失败的行内提示，按应用 key 索引，不改变总表顺序。
    pub row_errors: HashMap<String, String>,
    pub error: String,
    pub scroll: f32,
}

impl PartialEq for AppDialogView {
    fn eq(&self, other: &Self) -> bool {
        self.open == other.open
            && self.phase == other.phase
            && self.items.len() == other.items.len()
            && self.items.iter().zip(&other.items).all(|(a, b)| a.key == b.key && a.name == b.name)
            && self.added_keys == other.added_keys
            && self.pending_key == other.pending_key
            && self.row_errors == other.row_errors
            && self.error == other.error
            && self.scroll == other.scroll
    }
}

impl Default for AppDialogView {
    fn default() -> Self {
        Self {
            open: false,
            phase: AppDialogPhase::Loading,
            items: Vec::new(),
            added_keys: HashSet::new(),
            pending_key: None,
            row_errors: HashMap::new(),
            error: String::new(),
            scroll: 0.0,
        }
    }
}

impl AppDialogView {
    pub fn loading(open: bool) -> Self {
        Self {
            open,
            phase: AppDialogPhase::Loading,
            ..Self::default()
        }
    }

    pub fn button_state(&self, key: &str) -> AppButtonState {
        if self.added_keys.contains(key) {
            AppButtonState::Added
        } else if self.pending_key.as_deref() == Some(key) {
            AppButtonState::Adding
        } else {
            AppButtonState::Add
        }
    }
}

/// 弹层真实几何：居中 720×570（小窗时按窗口边缘收缩）；头 86 固定、列表视口可裁。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppDialogGeometry {
    pub scrim: Rect,
    pub dialog: Rect,
    pub title: Rect,
    pub subtitle: Rect,
    pub close: Rect,
    pub divider_y: f32,
    pub list: Rect,
}

pub fn geometry(l: &Layout) -> AppDialogGeometry {
    let w = DIALOG_W.min((l.w - 64.0).max(420.0));
    let h = DIALOG_H.min((l.h - 64.0).max(320.0));
    let x = ((l.w - w) * 0.5).max(0.0);
    let y = ((l.h - h) * 0.5).max(0.0);
    let dialog = Rect::new(x, y, w, h);
    let list = Rect::new(
        x + 1.0,
        y + HEADER_H,
        w - 2.0,
        (h - HEADER_H - BOTTOM_PAD).max(0.0),
    );
    AppDialogGeometry {
        scrim: Rect::new(0.0, 0.0, l.w, l.h),
        dialog,
        title: Rect::new(x + 24.0, y + 20.0, w - 112.0, 24.0),
        subtitle: Rect::new(x + 24.0, y + 49.0, w - 112.0, 20.0),
        close: Rect::new(x + w - 16.0 - 32.0, y + 16.0, 32.0, 32.0),
        divider_y: y + HEADER_H - 2.0,
        list,
    }
}

pub fn row_pitch() -> f32 {
    ROW_H
}

/// 列表的最大像素滚动：到 max 时最后一个按钮完整位于列表视口内。
pub fn scroll_max(count: usize, l: &Layout) -> f32 {
    let g = geometry(l);
    ((count as f32 * ROW_H) - g.list.h).max(0.0)
}

pub fn clamp_scroll(scroll: f32, count: usize, l: &Layout) -> f32 {
    if scroll.is_finite() {
        scroll.clamp(0.0, scroll_max(count, l))
    } else {
        0.0
    }
}

/// 滚轮一格按 40 DIP（与页面滚轮同节奏）纯滚动弹层自己的列表。
pub fn scroll_by_wheel(scroll: f32, wheel_delta: f32, count: usize, l: &Layout) -> f32 {
    if !wheel_delta.is_finite() || wheel_delta == 0.0 {
        return clamp_scroll(scroll, count, l);
    }
    clamp_scroll(scroll - wheel_delta / 120.0 * WHEEL_STEP, count, l)
}

/// 仅布局当前可见的行槽位；返回的坐标已是窗口坐标，按钮不会越出弹层。
pub fn visible_slots(l: &Layout, view: &AppDialogView) -> Vec<(usize, AppRowSlot)> {
    let g = geometry(l);
    if !view.open || view.phase != AppDialogPhase::Ready || view.items.is_empty() || g.list.h <= 0.0 {
        return Vec::new();
    }
    let count = view.items.len();
    let scroll = clamp_scroll(view.scroll, count, l);
    let first = ((scroll / ROW_H).floor() as usize).min(count);
    let end = (((scroll + g.list.h) / ROW_H).ceil() as usize).clamp(first, count);
    let mut out = Vec::with_capacity(end - first);
    for i in first..end {
        let top = g.list.y + i as f32 * ROW_H - scroll;
        let row = Rect::new(g.dialog.x, top, g.dialog.w, ROW_H);
        let visible = row.intersect(g.list);
        if visible.h <= 0.01 {
            continue;
        }
        let icon = Rect::new(g.dialog.x + 24.0, top + 10.0, 32.0, 32.0);
        let button = Rect::new(g.dialog.right() - 24.0 - 84.0, top + 10.0, 84.0, 32.0);
        let name = Rect::new(
            g.dialog.x + 72.0,
            top + (ROW_H - theme::LH_BODY) * 0.5,
            (button.x - 16.0 - (g.dialog.x + 72.0)).max(40.0),
            theme::LH_BODY,
        );
        out.push((
            i,
            AppRowSlot {
                row,
                visible,
                icon,
                name,
                button,
            },
        ));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppRowSlot {
    pub row: Rect,
    pub visible: Rect,
    pub icon: Rect,
    pub name: Rect,
    pub button: Rect,
}

impl AppRowSlot {
    pub fn button_fully_visible(&self, list: Rect) -> bool {
        let b = self.button;
        b.y >= list.y - 0.01 && b.bottom() <= list.bottom() + 0.01
    }
}

fn ellipsis_text(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    line: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    col: theme::Rgb,
) -> Result<()> {
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = 400;
    draw_text(g, &spec, x, y, w, h, Mode::Ellipsis, theme::color(col), te)?;
    Ok(())
}

fn button_bg_pressed(accent: theme::Rgb, hover: f32, pressed: bool) -> theme::Rgb {
    let bg = mix(theme::primary_bg(accent), (255, 255, 255), 0.10 * hover);
    if pressed { mix(bg, (20, 26, 34), 0.18) } else { bg }
}

/// 在主窗最上层画模态：无论当前哪一页都在同一位置；底页命中由高 z 遮罩吸收。
pub fn paint_overlay(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    hits: &mut HitTable,
) -> Result<()> {
    let view = &st.app_dialog;
    if !view.open {
        return Ok(());
    }
    let l = Layout::new(g.w, g.h);
    let geo = geometry(&l);
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    theme::fill_a(g, crate::desk::d(0.0, 0.0, g.w, g.h), 0.0, (18, 24, 34), 0.30)?;
    hits.push(Hit { id: ID_APP_BACKDROP, rect: geo.scrim, clip: None, z: 1000 });
    theme::shadow(g, crate::desk::d(geo.dialog.x, geo.dialog.y, geo.dialog.w, geo.dialog.h), theme::R_PANEL, 8.0, 10.0, 0.18)?;
    fill(g, geo.dialog.x, geo.dialog.y, geo.dialog.w, geo.dialog.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, geo.dialog.x, geo.dialog.y, geo.dialog.w, geo.dialog.h, theme::R_PANEL, theme::LINE, 1.0)?;
    hits.push(Hit { id: ID_APP_DIALOG, rect: geo.dialog, clip: None, z: 1001 });
    hits.push(Hit { id: ID_APP_CLOSE, rect: geo.close, clip: None, z: 1010 });

    text(
        g, te, "添加应用到 Dock", theme::FS_SECTION, theme::LH_SECTION, 400,
        geo.title.x, geo.title.y, geo.title.w, geo.title.h, theme::FG,
    )?;
    let added = view.added_keys.len();
    let subtitle = match view.phase {
        AppDialogPhase::Loading => "正在读取开始菜单中的桌面应用…".to_string(),
        AppDialogPhase::Ready => format!("共 {} 款开始菜单中的桌面应用 · 已添加 {} 项", view.items.len(), added),
        AppDialogPhase::Empty => "扫描完成 · 没有可添加的开始菜单桌面应用".to_string(),
        AppDialogPhase::Error => "读取开始菜单失败，可重试".to_string(),
    };
    text(
        g, te, &subtitle, theme::FS_HINT, theme::LH_HINT, 400,
        geo.subtitle.x, geo.subtitle.y, geo.subtitle.w, geo.subtitle.h, theme::MUTED2,
    )?;
    let close_hover = st.hover == Some(ID_APP_CLOSE);
    if close_hover {
        fill(g, geo.close.x, geo.close.y, geo.close.w, geo.close.h, 8.0, theme::accent_soft(accent))?;
    }
    icons::draw(
        g, Icon::Close, geo.close.x + 9.0, geo.close.y + 9.0, 14.0,
        if close_hover { theme::accent_ink(accent) } else { theme::MUTED2 }, 1.5,
    )?;
    fill(g, geo.dialog.x + 1.0, geo.divider_y, geo.dialog.w - 2.0, 1.0, 0.0, theme::LINE_SOFT)?;

    match view.phase {
        AppDialogPhase::Loading => {
            text_aligned(
                g, te, "正在扫描开始菜单中的桌面应用…", theme::FS_HINT, theme::LH_HINT, 400, 2,
                geo.list.x + 24.0, geo.list.y + geo.list.h * 0.5 - 10.0, geo.list.w - 48.0, theme::LH_HINT, theme::MUTED2,
            )?;
        }
        AppDialogPhase::Empty => {
            text_aligned(
                g, te, "没有找到可添加的桌面应用", theme::FS_BODY, theme::LH_BODY, 400, 2,
                geo.list.x + 24.0, geo.list.y + geo.list.h * 0.5 - 30.0, geo.list.w - 48.0, theme::LH_BODY, theme::FG,
            )?;
            text_aligned(
                g, te, "仅列出开始菜单中可启动的桌面应用，不包含商店应用或便携程序", theme::FS_HINT, theme::LH_HINT, 400, 2,
                geo.list.x + 24.0, geo.list.y + geo.list.h * 0.5 - 4.0, geo.list.w - 48.0, theme::LH_HINT, theme::MUTED2,
            )?;
        }
        AppDialogPhase::Error => {
            let mut spec = TextSpec::new(view.error.clone(), theme::FS_HINT, theme::LH_HINT);
            spec.weight = 400;
            spec.align = 2;
            spec.wrap = true;
            let bx = geo.list.x + 48.0;
            let bw = (geo.list.w - 96.0).max(120.0);
            draw_text(g, &spec, bx, geo.list.y + geo.list.h * 0.5 - 64.0, bw, 80.0, Mode::Wrap, theme::color(theme::DANGER), te)?;
            let retry = Rect::new(geo.dialog.x + geo.dialog.w * 0.5 - 44.0, geo.dialog.y + geo.dialog.h * 0.5 + 24.0, 88.0, 32.0);
            let rh = crate::anim::hover(ID_APP_RETRY, st.hover == Some(ID_APP_RETRY));
            let bg = button_bg_pressed(accent, rh, st.pressed == Some(ID_APP_RETRY));
            fill(g, retry.x, retry.y, retry.w, retry.h, 8.0, bg)?;
            text_aligned(
                g, te, "重试", theme::FS_BUTTON, theme::LH_BUTTON, 400, 2,
                retry.x, retry.y + (retry.h - theme::LH_BUTTON) * 0.5, retry.w, theme::LH_BUTTON, (255, 255, 255),
            )?;
            hits.push(Hit { id: ID_APP_RETRY, rect: retry, clip: None, z: 1010 });
        }
        AppDialogPhase::Ready => {
            let slots = visible_slots(&l, view);
            let list_d2d = crate::desk::d(geo.list.x, geo.list.y, geo.list.w, geo.list.h);
            g.push_clip_round(list_d2d, 0.0)?;
            for (idx, slot) in slots {
                let item = &view.items[idx];
                let hovered = st.hover == Some(ID_APP_BTN_BASE + idx as u32);
                // 行 hover 很淡，只提示当前行；不覆盖按钮。
                if hovered {
                    theme::fill_a(
                        g,
                        crate::desk::d(slot.row.x + 8.0, slot.row.y + 2.0, slot.row.w - 16.0, slot.row.h - 4.0),
                        8.0, (245, 248, 252), 0.9,
                    )?;
                }
                let _ = crate::dock::app_icon(g, te, item.icon.as_deref(), &item.name, slot.icon.x, slot.icon.y, slot.icon.w)?;
                let (nx, ny, nw, nh) = (slot.name.x, slot.name.y, slot.name.w, slot.name.h);
                if let Some(err) = view.row_errors.get(&item.key) {
                    // 行内错误：名称与提示分两行，仍在 52 行高内，不压按钮/图标。
                    ellipsis_text(g, te, &item.name, theme::FS_BODY, theme::LH_BODY, nx, slot.row.y + 6.0, nw, theme::LH_BODY, theme::FG)?;
                    ellipsis_text(g, te, err, theme::FS_META, theme::LH_META, nx, slot.row.y + 27.0, nw, theme::LH_META, theme::DANGER)?;
                } else {
                    ellipsis_text(g, te, &item.name, theme::FS_BODY, theme::LH_BODY, nx, ny, nw, nh, theme::FG)?;
                }
                let b = slot.button;
                let state = view.button_state(&item.key);
                let id = ID_APP_BTN_BASE + idx as u32;
                match state {
                    AppButtonState::Add => {
                        let rh = crate::anim::hover(id, hovered);
                        let bg = button_bg_pressed(accent, rh, st.pressed == Some(id));
                        fill(g, b.x, b.y, b.w, b.h, 8.0, bg)?;
                        text_aligned(
                            g, te, "添加", theme::FS_BUTTON, theme::LH_BUTTON, 400, 2,
                            b.x, b.y + (b.h - theme::LH_BUTTON) * 0.5, b.w, theme::LH_BUTTON, (255, 255, 255),
                        )?;
                        hits.push(Hit { id, rect: b, clip: Some(geo.list), z: 1012 });
                    }
                    AppButtonState::Adding => {
                        fill(g, b.x, b.y, b.w, b.h, 8.0, mix(theme::PANEL, accent, 0.10))?;
                        stroke(g, b.x, b.y, b.w, b.h, 8.0, mix(theme::LINE, accent, 0.25), 1.0)?;
                        text_aligned(
                            g, te, "添加中…", theme::FS_HINT, theme::LH_HINT, 400, 2,
                            b.x, b.y + (b.h - theme::LH_HINT) * 0.5, b.w, theme::LH_HINT, theme::MUTED2,
                        )?;
                    }
                    AppButtonState::Added => {
                        fill(g, b.x, b.y, b.w, b.h, 8.0, theme::PANEL_SOFT)?;
                        stroke(g, b.x, b.y, b.w, b.h, 8.0, theme::LINE_SOFT, 1.0)?;
                        text_aligned(
                            g, te, "已添加", theme::FS_HINT, theme::LH_HINT, 400, 2,
                            b.x, b.y + (b.h - theme::LH_HINT) * 0.5, b.w, theme::LH_HINT, theme::MUTED2,
                        )?;
                    }
                }
                if idx + 1 < view.items.len() {
                    fill(g, slot.row.x + 24.0, slot.row.bottom() - 1.0, slot.row.w - 48.0, 1.0, 0.0, theme::LINE_SOFT)?;
                }
            }
            g.pop_clip_round();
            // 列表自己的细滚动条（无渐隐遮罩）；位置跟独立 scroll 像素偏移。
            let mx = scroll_max(view.items.len(), &l);
            if mx > 0.5 && geo.list.h > 40.0 {
                let thumb_h = (geo.list.h * geo.list.h / (view.items.len() as f32 * ROW_H)).clamp(28.0, geo.list.h);
                let travel = geo.list.h - thumb_h;
                let t = (clamp_scroll(view.scroll, view.items.len(), &l) / mx).clamp(0.0, 1.0);
                theme::fill_a(
                    g,
                    crate::desk::d(geo.list.right() - 8.0, geo.list.y + travel * t, 4.0, thumb_h),
                    2.0, (48, 56, 68), 0.24,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view_with(n: usize) -> AppDialogView {
        AppDialogView {
            open: true,
            phase: if n == 0 { AppDialogPhase::Empty } else { AppDialogPhase::Ready },
            items: (0..n)
                .map(|i| AppDialogRow {
                    key: format!("k{i:03}"),
                    name: format!("应用 {i} 这是用于测试超长名称省略显示的应用"),
                    icon: None,
                })
                .collect(),
            ..AppDialogView::default()
        }
    }

    #[test]
    fn loading_never_flashes_an_empty_list() {
        let l = Layout::new(992.0, 670.0);
        let mut v = view_with(0);
        v.phase = AppDialogPhase::Loading;
        assert!(visible_slots(&l, &v).is_empty());
        let g = geometry(&l);
        assert_eq!(g.list.h, 570.0 - HEADER_H - BOTTOM_PAD);
        assert_eq!(g.list.h / ROW_H, 9.0);
    }

    #[test]
    fn only_visible_slots_are_layout_for_zero_one_eight_nine_and_fifty_items() {
        let l = Layout::new(992.0, 670.0);
        for n in [0usize, 1, 8, 9, 50] {
            let v = view_with(n);
            let slots = visible_slots(&l, &v);
            assert_eq!(slots.len(), n.min(9), "n={n}");
            assert!(slots.len() <= 9);
            for (i, slot) in &slots {
                assert_eq!(*i, slots.iter().position(|(j, _)| j == i).unwrap());
                assert!(slot.button.w > 0.0 && slot.button.h == 32.0);
                assert!(slot.name.right() + 16.0 <= slot.button.x, "名称盒不得压按钮");
                assert!(slot.row.bottom() - 1.0 > slot.button.bottom(), "按钮完整在行内");
            }
        }
    }

    #[test]
    fn scrolling_clamps_and_last_button_is_fully_visible_and_hit_own_key() {
        let l = Layout::new(992.0, 670.0);
        let mut v = view_with(50);
        let g = geometry(&l);
        let max = scroll_max(50, &l);
        assert_eq!(max, (50.0 - 9.0) * ROW_H);
        assert_eq!(clamp_scroll(-10.0, 50, &l), 0.0);
        assert_eq!(clamp_scroll(99999.0, 50, &l), max);
        v.scroll = max;
        let slots = visible_slots(&l, &v);
        assert_eq!(slots.len(), 9);
        let (last_idx, last) = slots.last().unwrap();
        assert_eq!(*last_idx, 49);
        assert!(last.button_fully_visible(g.list));
        assert_eq!(last.button.bottom(), g.list.bottom() - 10.0);
        // 用实际 HitTable 验证按钮命中自己的 index，非按钮行区域不产生按钮命中。
        let mut hits = HitTable::default();
        hits.push(Hit { id: ID_APP_BACKDROP, rect: g.scrim, clip: None, z: 1000 });
        hits.push(Hit { id: ID_APP_DIALOG, rect: g.dialog, clip: None, z: 1001 });
        for (idx, slot) in &slots {
            hits.push(Hit { id: ID_APP_BTN_BASE + *idx as u32, rect: slot.button, clip: Some(g.list), z: 1012 });
        }
        let center = (last.button.x + last.button.w * 0.5, last.button.y + last.button.h * 0.5);
        assert_eq!(hits.hit_at(center.0, center.1), Some(ID_APP_BTN_BASE + 49));
        // 同行左侧空白/名称区域只命中模态本体，不是任何应用按钮。
        let row_blank = (last.row.x + 28.0, last.button.y + 16.0);
        assert_eq!(hits.hit_at(row_blank.0, row_blank.1), Some(ID_APP_DIALOG));
        // 滚到底最后一行无渐隐遮挡设计：绘制阶段不注册任何遮罩几何；hit rect 未被裁剪。
        assert_eq!(hits.hits().iter().find(|h| h.id == ID_APP_BTN_BASE + 49).unwrap().rect.h, 32.0);
    }

    #[test]
    fn wheel_moves_own_list_by_40_dip_and_clamps_without_touching_anything_else() {
        let l = Layout::new(992.0, 670.0);
        let mut v = view_with(50);
        v.scroll = scroll_by_wheel(v.scroll, -120.0, 50, &l);
        assert_eq!(v.scroll, 40.0);
        v.scroll = scroll_by_wheel(v.scroll, 120.0, 50, &l);
        assert_eq!(v.scroll, 0.0);
        let mut bottom = scroll_by_wheel(0.0, -12000.0, 50, &l);
        assert_eq!(bottom, scroll_max(50, &l));
        bottom = scroll_by_wheel(bottom, -120.0, 50, &l);
        assert_eq!(bottom, scroll_max(50, &l));
        // 内容不足视口：最大为 0，滚轮不会制造虚滚动。
        assert_eq!(scroll_max(9, &l), 0.0);
        assert_eq!(scroll_by_wheel(0.0, -120.0, 9, &l), 0.0);
    }

    #[test]
    fn button_states_absorb_add_adding_added_and_keep_list_order() {
        let mut v = view_with(3);
        v.added_keys.insert("k000".into());
        v.pending_key = Some("k001".into());
        assert_eq!(v.button_state("k000"), AppButtonState::Added);
        assert_eq!(v.button_state("k001"), AppButtonState::Adding);
        assert_eq!(v.button_state("k002"), AppButtonState::Add);
        let keys: Vec<_> = v.items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, vec!["k000", "k001", "k002"], "已添加/添加中都不重排");
        // 真值移出 Dock 后 added_keys 重算为空，按钮自然回到可添加。
        v.added_keys.clear();
        v.pending_key = None;
        assert_eq!(v.button_state("k000"), AppButtonState::Add);
    }

    #[test]
    fn modal_layers_above_every_page_and_has_own_close_retry_ids() {
        let l = Layout::new(992.0, 670.0);
        let g = geometry(&l);
        assert!(g.scrim.x <= 0.0 && g.scrim.y <= 0.0);
        assert!(g.scrim.right() >= 992.0 && g.scrim.bottom() >= 670.0);
        assert!(g.dialog.x >= 0.0 && g.dialog.bottom() <= 670.0);
        assert_eq!(g.list.y, g.dialog.y + HEADER_H);
        assert!(g.close.right() < g.dialog.right());
        assert_eq!((ID_APP_BACKDROP, ID_APP_DIALOG, ID_APP_CLOSE, ID_APP_RETRY), (0x7000, 0x7001, 0x7002, 0x7003));
        assert!(ID_APP_BTN_BASE > 0xffff);
    }
}
