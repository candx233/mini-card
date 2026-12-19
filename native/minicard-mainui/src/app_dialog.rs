//! 「添加应用到 Dock」主窗内模态：只画与算几何，不读文件、不写配置。
//!
//! 几何按 canonical v4：弹层外框上下 12、左右 16；标题 16/24 与副标题 14/20 相距 8；
//! 列表与头部之间用 GAP_XL=24；每行高 60 = GAP_S 8 + 两行堆栈槽 44 + GAP_S 8，
//! 名称/错误说明逐行连续（独立行间4），32px 按钮以整个内容槽中心线居中。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;

use crate::desk::{fill, mix, stroke, text, text_aligned};
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme::{self, Rgb, TextRole};

pub const ID_APP_BACKDROP: u32 = 0x7000;
pub const ID_APP_DIALOG: u32 = 0x7001;
pub const ID_APP_CLOSE: u32 = 0x7002;
pub const ID_APP_RETRY: u32 = 0x7003;
pub const ID_APP_BTN_BASE: u32 = 0x0001_0000;

pub const DIALOG_W: f32 = 720.0;
pub const PAD_X: f32 = theme::GAP_L;
pub const PAD_Y: f32 = theme::GAP_M;
pub const BOTTOM_PAD: f32 = theme::GAP_M;
/// 标题 24 → GAP_S 8 → 副标题 20 → GAP_XL 24 → 列表正文：合计 88。
pub const HEADER_H: f32 = PAD_Y + theme::LH_SECTION + theme::GAP_S + theme::LH_HINT + theme::GAP_XL;
/// 每行 = 上下 GAP_S + 44px 文本槽（Label20 + GAP_XS + Hint/Meta20 留槽）。
pub const ROW_H: f32 = theme::GAP_S + rows_slot_height() + theme::GAP_S;
pub const VISIBLE_ROWS: usize = 8;
pub const DIALOG_H: f32 = HEADER_H + VISIBLE_ROWS as f32 * ROW_H + BOTTOM_PAD;
pub const WHEEL_STEP: f32 = 40.0;
pub const CLOSE_SIZE: f32 = 32.0;
pub const ROW_ICON_SIZE: f32 = 32.0;
pub const ROW_BUTTON_W: f32 = 84.0;
pub const ROW_BUTTON_H: f32 = 32.0;
pub const ROW_CONTENT_H: f32 = 44.0;
/// 列表滚动条只住在右侧 16px 内边距的独立槽位里（4px 宽，左右各余 6px），绝不压按钮。
pub const SCROLLBAR_W: f32 = 4.0;

const fn rows_slot_height() -> f32 {
    theme::LH_BODY + theme::GAP_XS + theme::LH_HINT
}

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

/// 弹层真实几何：居中 720×580（小窗按边缘收缩）；头部固定，列表视口可裁。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppDialogGeometry {
    pub scrim: Rect,
    pub dialog: Rect,
    pub title: Rect,
    pub subtitle: Rect,
    pub close: Rect,
    pub list: Rect,
    /// 列表滚动条的固定槽位（x/宽固定；y/高由当前滚动位置决定）。
    pub scrollbar: Rect,
}

pub fn geometry(l: &Layout) -> AppDialogGeometry {
    let w = DIALOG_W.min((l.w - 64.0).max(420.0));
    let h = DIALOG_H.min((l.h - 64.0).max(320.0));
    let x = ((l.w - w) * 0.5).max(0.0);
    let y = ((l.h - h) * 0.5).max(0.0);
    let dialog = Rect::new(x, y, w, h);
    let inner_right = x + w - PAD_X;
    let title = Rect::new(x + PAD_X, y + PAD_Y, (w - PAD_X * 2.0 - CLOSE_SIZE - theme::GAP_L).max(120.0), theme::LH_SECTION);
    let subtitle = Rect::new(x + PAD_X, title.bottom() + theme::GAP_S, title.w, theme::LH_HINT);
    let close = Rect::new(
        inner_right - CLOSE_SIZE,
        title.y + theme::LH_SECTION * 0.5 - CLOSE_SIZE * 0.5,
        CLOSE_SIZE,
        CLOSE_SIZE,
    );
    let list = Rect::new(
        x + PAD_X,
        y + HEADER_H,
        (w - PAD_X * 2.0).max(0.0),
        (h - HEADER_H - BOTTOM_PAD).max(0.0),
    );
    // 右侧 PAD_X=16 的留白带专供滚动条：居中 4px 滑块，离按钮列和圆角外框各 6px。
    let scrollbar = Rect::new(
        inner_right + PAD_X * 0.5 - SCROLLBAR_W * 0.5,
        list.y,
        SCROLLBAR_W,
        list.h,
    );
    AppDialogGeometry { scrim: Rect::new(0.0, 0.0, l.w, l.h), dialog, title, subtitle, close, list, scrollbar }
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

/// 滚轮一格按 40 DIP 纯滚动弹层自己的列表。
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
    let mut out = Vec::with_capacity(end.saturating_sub(first));
    for i in first..end {
        let top = g.list.y + i as f32 * ROW_H - scroll;
        let row = Rect::new(g.list.x, top, g.list.w, ROW_H);
        let visible = row.intersect(g.list);
        if visible.h <= 0.01 {
            continue;
        }
        let content_top = top + theme::GAP_S;
        let center_y = content_top + ROW_CONTENT_H * 0.5;
        let icon = centered_at(center_y, ROW_ICON_SIZE, ROW_ICON_SIZE, g.list.x);
        let button = centered_at(center_y, ROW_BUTTON_W, ROW_BUTTON_H, g.list.right() - ROW_BUTTON_W);
        let name_x = icon.right() + theme::GAP_L;
        let name_w = (button.x - theme::GAP_L - name_x).max(40.0);
        // name 是单行正常态的正文行盒；错误态下第一行移到内容槽顶、说明在 +24，仍共享同一 x/w。
        let name = Rect::new(name_x, content_top + (ROW_CONTENT_H - theme::LH_BODY) * 0.5, name_w, theme::LH_BODY);
        out.push((
            i,
            AppRowSlot { row, visible, icon, name, button, content_top, center_y },
        ));
    }
    out
}

fn centered_at(center_y: f32, w: f32, h: f32, x: f32) -> Rect {
    Rect::new(x, center_y - h * 0.5, w, h)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppRowSlot {
    pub row: Rect,
    pub visible: Rect,
    pub icon: Rect,
    pub name: Rect,
    pub button: Rect,
    /// 两行内容槽顶（行顶 + GAP_S=8）；错误态名称从这里起排。
    pub content_top: f32,
    /// 内容槽几何中心（行顶 + 30）；按钮/正常名称/错误两行堆栈共用。
    pub center_y: f32,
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
    role: TextRole,
    x: f32,
    y: f32,
    w: f32,
    col: Rgb,
) -> Result<()> {
    let spec = role.spec(s);
    draw_text(g, &spec, x, y, w, role.line_h(), Mode::Ellipsis, theme::color(col), te)?;
    Ok(())
}

fn button_bg_pressed(accent: Rgb, hover: f32, pressed: bool) -> Rgb {
    let bg = mix(theme::primary_bg(accent), (255, 255, 255), 0.10 * hover);
    if pressed { mix(bg, (20, 26, 34), 0.18) } else { bg }
}

/// 在主窗最上层画模态：无论当前哪一页都在同一位置；底页命中由高 z 遮罩吸收。
#[allow(clippy::too_many_lines)]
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

    let title = geo.title;
    text(g, te, "添加应用到 Dock", TextRole::SectionTitle, title.x, title.y, title.w, theme::FG)?;
    let added = view.added_keys.len();
    let subtitle = match view.phase {
        AppDialogPhase::Loading => "正在读取开始菜单中的桌面应用…".to_string(),
        AppDialogPhase::Ready => format!("共 {} 款开始菜单中的桌面应用 · 已添加 {} 项", view.items.len(), added),
        AppDialogPhase::Empty => "扫描完成 · 没有可添加的开始菜单桌面应用".to_string(),
        AppDialogPhase::Error => "读取开始菜单失败，可重试".to_string(),
    };
    let sub = geo.subtitle;
    ellipsis_text(g, te, &subtitle, TextRole::Hint, sub.x, sub.y, sub.w, theme::MUTED2)?;
    let close_hover = st.hover == Some(ID_APP_CLOSE);
    if close_hover {
        fill(g, geo.close.x, geo.close.y, geo.close.w, geo.close.h, theme::R_BTN, theme::accent_soft(accent))?;
    }
    icons::draw(
        g,
        Icon::Close,
        geo.close.x + (geo.close.w - 14.0) * 0.5,
        geo.close.y + (geo.close.h - 14.0) * 0.5,
        14.0,
        if close_hover { theme::accent_ink(accent) } else { theme::MUTED2 },
        1.5,
    )?;

    match view.phase {
        AppDialogPhase::Loading => {
            text_aligned(
                g,
                te,
                "正在扫描开始菜单中的桌面应用…",
                TextRole::Hint,
                2,
                geo.list.x,
                geo.list.y + (geo.list.h - theme::LH_HINT) * 0.5,
                geo.list.w,
                theme::MUTED2,
            )?;
        }
        AppDialogPhase::Empty => {
            let block_h = theme::LH_BODY + theme::GAP_S + theme::LH_HINT;
            let top = geo.list.y + (geo.list.h - block_h) * 0.5;
            text_aligned(
                g,
                te,
                "没有找到可添加的桌面应用",
                TextRole::Body,
                2,
                geo.list.x,
                top,
                geo.list.w,
                theme::FG,
            )?;
            text_aligned(
                g,
                te,
                "仅列出开始菜单中可启动的桌面应用，不包含商店应用或便携程序",
                TextRole::Hint,
                2,
                geo.list.x,
                top + theme::LH_BODY + theme::GAP_S,
                geo.list.w,
                theme::MUTED2,
            )?;
        }
        AppDialogPhase::Error => {
            let mut spec = TextRole::Hint.spec(view.error.clone());
            spec.align = 2;
            spec.wrap = true;
            let bx = geo.list.x + theme::GAP_XL;
            let bw = (geo.list.w - theme::GAP_XL * 2.0).max(120.0);
            let measured = te.measure(&spec, bw).1;
            let lines = (measured / theme::LH_HINT).ceil().max(1.0);
            let err_h = lines * theme::LH_HINT;
            let block_h = err_h + theme::GAP_XL + ROW_BUTTON_H;
            let top = geo.list.y + (geo.list.h - block_h) * 0.5;
            draw_text(g, &spec, bx, top, bw, err_h, Mode::Wrap, theme::color(theme::DANGER), te)?;
            let retry = Rect::new(
                geo.list.x + (geo.list.w - 88.0) * 0.5,
                top + err_h + theme::GAP_XL,
                88.0,
                ROW_BUTTON_H,
            );
            let rh = crate::anim::hover(ID_APP_RETRY, st.hover == Some(ID_APP_RETRY));
            let bg = button_bg_pressed(accent, rh, st.pressed == Some(ID_APP_RETRY));
            fill(g, retry.x, retry.y, retry.w, retry.h, theme::R_BTN, bg)?;
            text_aligned(
                g,
                te,
                "重试",
                TextRole::Button,
                2,
                retry.x,
                retry.y + (retry.h - theme::LH_BUTTON) * 0.5,
                retry.w,
                theme::PANEL,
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
                if hovered {
                    theme::fill_a(
                        g,
                        crate::desk::d(slot.row.x, slot.row.y, slot.row.w, slot.row.h),
                        0.0,
                        (245, 248, 252),
                        0.9,
                    )?;
                }
                let _ = crate::dock::app_icon(g, te, item.icon.as_deref(), &item.name, slot.icon.x, slot.icon.y, slot.icon.w)?;
                let nx = slot.name.x;
                let nw = slot.name.w;
                if let Some(err) = view.row_errors.get(&item.key) {
                    // 行内错误：名称在内容槽顶，说明 = 名称顶 + 24；两行都居中于同一 44px 槽。
                    ellipsis_text(g, te, &item.name, TextRole::Body, nx, slot.content_top, nw, theme::FG)?;
                    ellipsis_text(
                        g,
                        te,
                        err,
                        TextRole::Hint,
                        nx,
                        slot.content_top + theme::LH_BODY + theme::GAP_XS,
                        nw,
                        theme::DANGER,
                    )?;
                } else {
                    ellipsis_text(g, te, &item.name, TextRole::Body, nx, slot.name.y, nw, theme::FG)?;
                }
                let b = slot.button;
                let state = view.button_state(&item.key);
                let id = ID_APP_BTN_BASE + idx as u32;
                match state {
                    AppButtonState::Add => {
                        let rh = crate::anim::hover(id, hovered);
                        let bg = button_bg_pressed(accent, rh, st.pressed == Some(id));
                        fill(g, b.x, b.y, b.w, b.h, theme::R_BTN, bg)?;
                        text_aligned(
                            g,
                            te,
                            "添加",
                            TextRole::Button,
                            2,
                            b.x,
                            b.y + (b.h - theme::LH_BUTTON) * 0.5,
                            b.w,
                            theme::PANEL,
                        )?;
                        hits.push(Hit { id, rect: b, clip: Some(geo.list), z: 1012 });
                    }
                    AppButtonState::Adding => {
                        fill(g, b.x, b.y, b.w, b.h, theme::R_BTN, mix(theme::PANEL, accent, 0.10))?;
                        stroke(g, b.x, b.y, b.w, b.h, theme::R_BTN, mix(theme::LINE, accent, 0.25), 1.0)?;
                        text_aligned(
                            g,
                            te,
                            "添加中…",
                            TextRole::Button,
                            2,
                            b.x,
                            b.y + (b.h - theme::LH_BUTTON) * 0.5,
                            b.w,
                            theme::MUTED2,
                        )?;
                    }
                    AppButtonState::Added => {
                        fill(g, b.x, b.y, b.w, b.h, theme::R_BTN, theme::PANEL_SOFT)?;
                        stroke(g, b.x, b.y, b.w, b.h, theme::R_BTN, theme::LINE_SOFT, 1.0)?;
                        text_aligned(
                            g,
                            te,
                            "已添加",
                            TextRole::Button,
                            2,
                            b.x,
                            b.y + (b.h - theme::LH_BUTTON) * 0.5,
                            b.w,
                            theme::MUTED2,
                        )?;
                    }
                }
            }
            g.pop_clip_round();
            let mx = scroll_max(view.items.len(), &l);
            if mx > 0.5 && geo.list.h > 40.0 {
                let thumb_h = (geo.list.h * geo.list.h / (view.items.len() as f32 * ROW_H)).clamp(28.0, geo.list.h);
                let travel = geo.list.h - thumb_h;
                let t = (clamp_scroll(view.scroll, view.items.len(), &l) / mx).clamp(0.0, 1.0);
                theme::fill_a(
                    g,
                    crate::desk::d(geo.scrollbar.x, geo.list.y + travel * t, SCROLLBAR_W, thumb_h),
                    2.0,
                    (48, 56, 68),
                    0.24,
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
    fn dialog_geometry_uses_tokens_and_eight_full_rows_fit_992_by_672() {
        assert_eq!(HEADER_H, 88.0);
        assert_eq!(ROW_H, 60.0);
        assert_eq!(DIALOG_H, 580.0);
        let l = Layout::new(992.0, 672.0);
        let g = geometry(&l);
        assert_eq!(g.dialog, Rect::new(136.0, 46.0, 720.0, 580.0));
        assert_eq!(g.title, Rect::new(152.0, 58.0, 640.0, 24.0));
        assert_eq!(g.subtitle, Rect::new(152.0, 90.0, 640.0, 20.0));
        assert_eq!(g.subtitle.y - g.title.bottom(), 8.0);
        assert_eq!(g.title.y - g.dialog.y, 12.0);
        assert_eq!(g.title.x - g.dialog.x, 16.0);
        assert_eq!(g.close, Rect::new(808.0, 54.0, 32.0, 32.0));
        assert_eq!(g.close.y + 16.0, g.title.y + 12.0);
        assert_eq!(g.dialog.right() - g.close.right(), 16.0);
        assert_eq!(g.list, Rect::new(152.0, 134.0, 688.0, 480.0));
        assert_eq!(g.list.y - g.subtitle.bottom(), 24.0);
        assert_eq!(g.dialog.bottom() - g.list.bottom(), 12.0);
        // 滚动条在右侧独立沟槽：不进入任何列表行/按钮的 x 范围，也不碰弹层圆角外框。
        assert_eq!(g.scrollbar.x, 846.0);
        assert_eq!((g.scrollbar.w, g.scrollbar.h), (4.0, 480.0));
        assert!(g.scrollbar.x >= g.list.right() + theme::GAP_XS, "滑块与按钮列至少留 4px 纯空白");
        assert!(g.scrollbar.right() <= g.dialog.right() - theme::GAP_XS);
        assert_eq!(g.list.h / ROW_H, 8.0);
        assert!(g.close.x >= g.title.right() + 16.0);
        // 最小高度 670 也完整容纳，居中 y=45。
        assert_eq!(geometry(&Layout::new(992.0, 670.0)).dialog.y, 45.0);
    }

    #[test]
    fn loading_never_flashes_an_empty_list_and_rows_keep_padding_and_centers() {
        let l = Layout::new(992.0, 672.0);
        let mut v = view_with(0);
        v.phase = AppDialogPhase::Loading;
        assert!(visible_slots(&l, &v).is_empty());
        let g = geometry(&l);
        assert_eq!(g.list.h, 480.0);
        for n in [1usize, 2, 7, 8, 50] {
            let v = view_with(n);
            let slots = visible_slots(&l, &v);
            assert_eq!(slots.len(), n.min(8), "n={n}");
            for (idx, slot) in &slots {
                assert_eq!(*idx, slots.iter().position(|(j, _)| j == idx).unwrap());
                // 行高60 = 8 + 44 + 8；内容槽底距离下一行顶8，按钮32居中于内容槽。
                assert_eq!(slot.row.h, 60.0);
                assert_eq!(slot.content_top - slot.row.y, 8.0);
                assert_eq!(slot.row.bottom() - (slot.content_top + ROW_CONTENT_H), 8.0);
                assert_eq!(slot.button.h, 32.0);
                assert_eq!(slot.button.y + 16.0, slot.center_y);
                assert_eq!(slot.name.h, 20.0);
                assert_eq!(slot.name.right() + 16.0, slot.button.x);
                assert_eq!(slot.icon.h, 32.0);
                assert_eq!(slot.icon.y + 16.0, slot.center_y);
                assert_eq!(slot.icon.right() + 16.0, slot.name.x);
                assert_eq!(slot.button.right(), g.list.right());
                assert!(slot.button.bottom() <= slot.row.bottom() && slot.button.y >= slot.row.y);
                // 错误态名称顶=内容槽顶；说明顶=名称顶+24；两者仍包在44槽内。
                assert_eq!(slot.name.y - slot.row.y, 20.0);
                assert_eq!(slot.content_top + 24.0 + 20.0, slot.content_top + ROW_CONTENT_H);
            }
        }
    }

    #[test]
    fn scrolling_clamps_and_last_button_is_fully_visible_and_hit_own_key() {
        let l = Layout::new(992.0, 672.0);
        let mut v = view_with(50);
        let g = geometry(&l);
        let max = scroll_max(50, &l);
        assert_eq!(max, (50.0 - 8.0) * ROW_H);
        assert_eq!(clamp_scroll(-10.0, 50, &l), 0.0);
        assert_eq!(clamp_scroll(99999.0, 50, &l), max);
        v.scroll = max;
        let slots = visible_slots(&l, &v);
        assert_eq!(slots.len(), 8);
        let (last_idx, last) = slots.last().unwrap();
        assert_eq!(*last_idx, 49);
        assert!(last.button_fully_visible(g.list));
        assert_eq!(last.button.bottom(), g.list.bottom() - 14.0);
        assert_eq!(last.content_top + ROW_CONTENT_H, g.list.bottom() - 8.0);
        // 命中表实测：按钮中心命中自身；行左侧空白只落模态本体。
        let mut hits = HitTable::default();
        hits.push(Hit { id: ID_APP_BACKDROP, rect: g.scrim, clip: None, z: 1000 });
        hits.push(Hit { id: ID_APP_DIALOG, rect: g.dialog, clip: None, z: 1001 });
        for (idx, slot) in &slots {
            hits.push(Hit { id: ID_APP_BTN_BASE + *idx as u32, rect: slot.button, clip: Some(g.list), z: 1012 });
        }
        let center = (last.button.x + last.button.w * 0.5, last.button.y + last.button.h * 0.5);
        assert_eq!(hits.hit_at(center.0, center.1), Some(ID_APP_BTN_BASE + 49));
        let row_blank = (last.row.x + 28.0, last.button.y + 16.0);
        assert_eq!(hits.hit_at(row_blank.0, row_blank.1), Some(ID_APP_DIALOG));
    }

    #[test]
    fn wheel_moves_own_list_by_40_dip_and_clamps_without_touching_anything_else() {
        let l = Layout::new(992.0, 672.0);
        let mut v = view_with(50);
        v.scroll = scroll_by_wheel(v.scroll, -120.0, 50, &l);
        assert_eq!(v.scroll, 40.0);
        v.scroll = scroll_by_wheel(v.scroll, 120.0, 50, &l);
        assert_eq!(v.scroll, 0.0);
        let mut bottom = scroll_by_wheel(0.0, -12000.0, 50, &l);
        assert_eq!(bottom, scroll_max(50, &l));
        bottom = scroll_by_wheel(bottom, -120.0, 50, &l);
        assert_eq!(bottom, scroll_max(50, &l));
        assert_eq!(scroll_max(8, &l), 0.0);
        assert_eq!(scroll_by_wheel(0.0, -120.0, 8, &l), 0.0);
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
        assert_eq!(keys, vec!["k000", "k001", "k002"]);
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
