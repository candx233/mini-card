//! 整窗外壳与四页路由：背景/rail/标题栏三键、页面淡入层、滚动条与各页绘制分发。
//!
//! 本模块只负责“画哪一页、按什么顺序和变换画”，不持有页面几何；桌面页几何仍在
//! 父模块 `super`，Dock/外观/设置页内容由各自模块提供。绘制顺序与命中偏移保持拆出前原样：
//! rail/标题栏 → 页面淡入层 → 页面内容 → 滚动条 → 应用弹层（[`paint_body`]）。

use minicard_draw::gradient::{fill_round as grad_fill_round, linear_two};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::anim;
use crate::data::PreviewData;
use crate::icons::{self, Icon};
use crate::layout::Layout;
use crate::state::{MainState, Page, NAV_ITEMS};
use crate::theme::{self, Rgb, TextRole};

use super::desktop::paint_desktop;
use super::{
    d, fill, mix, r, rgba, stroke, text, titlebar_cell_x, Anim, ID_NAV0, ID_TB_CLOSE, ID_TB_MAX,
    ID_TB_MIN, TB_CELL_H, TB_CELL_W,
};

/// 画桌面卡片页的一帧（调用方已 `g.begin()`）。
pub fn paint_body(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
    anim: Anim,
) -> Result<()> {
    let out = paint_pages(g, te, st, data, hits, anim);
    if out.is_ok() && st.app_dialog.open {
        crate::app_dialog::paint_overlay(g, te, st, hits)?;
    }
    out
}

#[allow(clippy::too_many_lines)]
fn paint_pages(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &PreviewData,
    hits: &mut HitTable,
    anim: Anim,
) -> Result<()> {
    anim::begin_frame();
    let w = g.w;
    let h = g.h;
    let accent = (st.accent[0], st.accent[1], st.accent[2]);

    fill(g, 0.0, 0.0, w, h, 0.0, theme::BG)?;
    fill(g, 0.0, 0.0, Layout::RAIL, h, 0.0, theme::RAIL)?;
    fill(g, Layout::RAIL - 1.0, 0.0, 1.0, h, 0.0, theme::LINE)?;

    // logo：白卡 + 深边 + 固定品牌蓝点（不跟随 accent）。
    fill(g, 17.0, 17.0, 30.0, 30.0, 8.0, theme::PANEL)?;
    stroke(g, 17.0, 17.0, 30.0, 30.0, 8.0, (39, 43, 51), 2.0)?;
    fill(g, 26.0, 26.0, 12.0, 12.0, 3.0, (76, 154, 255))?;

    let nav_y0 = 68.0;
    let nav_step = 45.0;
    let sel = st.page.nav_index();
    let pill_y = nav_y0 + anim.nav.clamp(0.0, (NAV_ITEMS.len() - 1) as f32) * nav_step;
    theme::shadow(g, d(11.5, pill_y, 40.0, 40.0), 10.0, 1.0, 0.5, 0.05)?;
    fill(g, 11.5, pill_y, 40.0, 40.0, 10.0, theme::PANEL)?;
    stroke(g, 11.5, pill_y, 40.0, 40.0, 10.0, theme::LINE, 1.0)?;
    for (i, item) in NAV_ITEMS.iter().enumerate() {
        let y = nav_y0 + i as f32 * nav_step;
        let nav_id = ID_NAV0 + i as u32;
        if i != sel {
            let nh = anim::hover(nav_id, st.hover == Some(nav_id));
            if nh > 0.01 {
                let bg = mix(theme::RAIL, (246, 247, 249), nh);
                let bg = if st.pressed == Some(nav_id) {
                    mix(bg, (30, 34, 40), 0.05)
                } else {
                    bg
                };
                fill(g, 11.5, y, 40.0, 40.0, 10.0, bg)?;
            }
        }
        let color = if i == sel {
            theme::accent_ink(accent)
        } else {
            theme::MUTED2
        };
        icons::draw(g, item.icon, 21.5, y + 10.0, 20.0, color, 1.6)?;
        hits.push(Hit {
            id: ID_NAV0 + i as u32,
            rect: r(11.5, y, 40.0, 40.0),
            clip: None,
            z: 10 + i as u32,
        });
    }
    // 版本号：Version 12/18，左下角离底/离栏左都用 GAP_L。
    let version = TextRole::Version;
    text(
        g,
        te,
        &data.version,
        version,
        16.0,
        h - theme::GAP_L - version.line_h(),
        40.0,
        theme::MUTED2,
    )?;

    // 标题栏三键（保留原形；不属排版规则范围）。
    const TB_HOVER: Rgb = (228, 230, 234);
    let tb_x0 = |i: usize| titlebar_cell_x(w, i);
    let mut tb_h = [0.0f32; 3];
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        let on = st.hover == Some(*id) || st.pressed == Some(*id);
        tb_h[i] = anim::hover(*id, on);
        if tb_h[i] > 0.004 {
            let close = *id == ID_TB_CLOSE;
            let bg = if close { theme::DANGER } else { TB_HOVER };
            let bg = if st.pressed == Some(*id) {
                mix(bg, (0, 0, 0), if close { 0.16 } else { 0.10 })
            } else {
                bg
            };
            theme::fill_a(g, d(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H), 0.0, bg, tb_h[i])?;
        }
    }
    let tb_ink = |i: usize, hot: Rgb| mix(theme::MUTED2, hot, tb_h[i]);
    let tb_y = 8.0;
    icons::draw(
        g,
        Icon::Minimize,
        tb_x0(0) + 17.0,
        tb_y,
        14.0,
        tb_ink(0, theme::FG),
        1.5,
    )?;
    icons::draw(
        g,
        if anim.maxed {
            Icon::Restore
        } else {
            Icon::Maximize
        },
        tb_x0(1) + 17.0,
        tb_y,
        14.0,
        tb_ink(1, theme::FG),
        1.5,
    )?;
    icons::draw(
        g,
        Icon::Close,
        tb_x0(2) + 17.0,
        tb_y,
        14.0,
        tb_ink(2, theme::PANEL),
        1.5,
    )?;
    for (i, id) in [ID_TB_MIN, ID_TB_MAX, ID_TB_CLOSE].iter().enumerate() {
        hits.push(Hit {
            id: *id,
            rect: r(tb_x0(i), 0.0, TB_CELL_W, TB_CELL_H),
            clip: None,
            z: 95,
        });
    }

    let l = Layout::new(w, h);
    let page_p = anim.page.clamp(0.0, 1.0);
    let page_dy = 6.0 * (1.0 - page_p);

    if st.page == Page::Dock {
        let m = crate::dock::metrics(&l, st.dock_scroll);
        let spec = m.spec;
        let viewport = spec.viewport;
        let sdisp = m.display_offset;
        let dy = spec.display_dy(sdisp, page_dy);
        let stage = crate::dock::preview_stage(&l);
        let sy = stage.1 + dy;
        // 透明洞只挖正文视口内的预览舞台；边框/文字仍在下方正常绘制。
        g.push_clip_rect(d(viewport.x, viewport.y, viewport.w, viewport.h));
        g.punch_round(d(stage.0, sy, stage.2, stage.3), theme::R_PANEL)?;
        g.pop_clip_rect();
        return page_layer(g, page_p, 0.0, || {
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(viewport));
            let body = crate::dock::paint_content(g, te, st, data, &l, hits, dy);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            body?;
            let strength = spec.fade_strength(sdisp);
            if strength > 0.001 {
                let band = 44.0_f32.min(viewport.h);
                let fade = d(viewport.x, viewport.y + viewport.h - band, viewport.w, band);
                let (fg, stops) = linear_two(
                    180.0,
                    fade,
                    rgba(theme::BG, 0.0),
                    rgba(theme::BG, 0.94 * strength),
                );
                grad_fill_round(g, fade, 0.0, &fg, &stops)?;
            }
            scrollbar(g, spec, sdisp, anim.scroll_hot, anim::SCROLLBAR_NS)?;
            let header_shifted = page_dy.abs() > 0.01;
            if header_shifted {
                g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, page_dy));
                hits.set_offset(0.0, page_dy);
            }
            let header = crate::dock::paint_header(g, te, st, &l, hits);
            if header_shifted {
                hits.clear_offset();
                g.reset_transform();
            }
            header
        });
    }
    if st.page == Page::Appearance {
        return page_layer(g, page_p, page_dy, || {
            hits.set_offset(0.0, page_dy);
            let out = crate::appearance::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            out
        });
    }
    if st.page == Page::Settings {
        return page_layer(g, page_p, 0.0, || {
            let spec = crate::settings::scroll_spec(&l);
            let viewport = spec.viewport;
            let sdisp = anim::tween(anim::SCROLL_NS + 1, st.settings_scroll, 0.18);
            let dy = -sdisp + page_dy;
            g.push_clip_round(d(viewport.x, viewport.y, viewport.w, viewport.h), 0.0)?;
            g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(viewport));
            let body = crate::settings::paint_content(g, te, st, data, &l, hits);
            hits.clear_offset();
            hits.set_clip(None);
            g.reset_transform();
            g.pop_clip_round();
            body?;
            if page_dy.abs() > 0.01 {
                g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, page_dy));
            }
            let header = crate::settings::paint_header(g, te, &l);
            if page_dy.abs() > 0.01 {
                g.reset_transform();
            }
            header?;
            scrollbar(g, spec, sdisp, anim.scroll_hot, anim::SCROLLBAR_NS + 1)
        });
    }

    // 桌面卡片页（四页表保证没有第五页）。
    hits.set_offset(0.0, page_dy);
    let page_ret = page_layer(g, page_p, page_dy, || {
        paint_desktop(g, te, st, data, &l, hits, accent)
    });
    hits.clear_offset();
    page_ret
}

/// 内容滚动条：仅当内容超出视口时按 hover 淡入，几何与 `ScrollSpec` 同源。
fn scrollbar(
    g: &Gfx,
    spec: crate::scroll::ScrollSpec,
    offset: f32,
    hot: bool,
    key: u32,
) -> Result<()> {
    let viewport = spec.viewport;
    let view_h = viewport.h;
    let content_h = spec.content_bottom - viewport.y;
    let max = spec.max();
    if max <= 0.5 || view_h <= 1.0 || content_h <= 0.0 {
        return Ok(());
    }
    let a = anim::tween(key, if hot { 1.0 } else { 0.0 }, 0.20);
    if a < 0.01 {
        return Ok(());
    }
    let thumb_h = (view_h * view_h / content_h).clamp(28.0, view_h);
    let travel = view_h - thumb_h;
    let t = (offset / max).clamp(0.0, 1.0);
    let x = viewport.x + viewport.w - 10.0;
    theme::fill_a(
        g,
        d(x, viewport.y + travel * t, 6.0, thumb_h),
        3.0,
        (48, 56, 68),
        0.30 * a,
    )
}

/// 页面内容淡入 + 位移；只包内容，rail / 标题栏不参与。
fn page_layer(g: &Gfx, alpha: f32, dy: f32, f: impl FnOnce() -> Result<()>) -> Result<()> {
    let shifted = dy.abs() > 0.01;
    if shifted {
        g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, dy));
    }
    let fading = alpha < 0.999;
    if fading {
        g.push_opacity(alpha.clamp(0.0, 1.0))?;
    }
    let r = f();
    if fading {
        g.pop_opacity();
    }
    if shifted {
        g.reset_transform();
    }
    r
}
