//! 通知卡绘制层：`paint` 入口、节点递归、视口裁剪/滚动、滚动条与文本/图标绘制。

use std::collections::HashMap;
use std::time::Instant;

use minicard_core::notify::{NotifyItem, NotifySnapshot};
use minicard_draw::card_chrome::paint_card_chrome_with_scrim;
use minicard_draw::color::Palette;
use minicard_draw::layout::{layout, Placed, TextSpec};
use minicard_draw::paint::{fill_rect, fill_round, set_color};
use minicard_draw::text::{draw_text, Mode as TextMode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, D2D1_INTERPOLATION_MODE_LINEAR};

use super::ids::{
    group_of, id_group, id_item, id_toggle, item_of, toggle_of, ID_CLEAR, ID_COUNT, ID_DIVIDER,
    ID_HINT, ID_STATE,
};
use super::layout::{display_scroll, find_placed_id, header_anim, max_scroll_px, row_anim, tree};
use super::model::{
    build_groups, content_height, display_state, resolve_row, CardState, GroupView, ID_VIEWPORT,
};
use super::motion::{ms_since, Motion, CLOSE_HOVER_SCALE, EXIT_MS};
use super::tokens::{Options, Tokens};

fn alpha_color(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

/// 两色线性插值（× hover 时 muted → warn）
fn mix_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    icons: &HashMap<String, ID2D1Bitmap1>,
    opts: Options,
    motion: &mut Motion,
    now: Instant,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    let mut state = display_state(snap);
    // 快照在错开窗内提前收敛到空时，若立刻切 Empty，tree() 会画空态占位、把还在右滑的
    // 尾部行整帧抹掉（弹出而非滑出）。只要还有退出行在动，就暂缓进空态，让它们滑完；
    // 下一帧退出清空后自然切 Empty → 空态 160ms 从 0 淡入，收尾干净。
    if state == CardState::Empty
        && motion
            .exiting
            .values()
            .any(|e| ms_since(now, e.t0) < EXIT_MS)
    {
        state = CardState::Normal;
    }
    // 数据 diff / 四态 / suppress 收敛都在这里收口（live 提前调用 observe 也幂等）
    motion.observe(snap, state, now);
    motion.set_clear_armed(opts.clear_armed, now);
    motion.prune(now);

    let max_scroll = max_scroll_px(t, snap, opts, motion);
    motion.clamp_scroll(max_scroll);
    let scroll = display_scroll(motion, now, max_scroll);
    motion.scroll = scroll;

    let groups = build_groups(snap, opts, motion, now);
    // 被配额顶掉的旧行：走同一条 180ms 塌缩（不然入场那一帧整列先上跳一格再滑回来）。
    // 认领到新退出行时要重算一次分组，让它在**这一帧**就以塌缩态出现。
    let groups = if state == CardState::Normal && motion.adopt_squeezed(&groups, snap, now) {
        build_groups(snap, opts, motion, now)
    } else {
        groups
    };
    let content_h = content_height(t, snap, opts, &motion.expanded);
    let tr = tree(t, snap, state, &groups, content_h, opts, motion, now);
    let mut m: &TextEngine = te;
    let placed = layout(&tr, (t.w, t.h), &mut m);

    // hover：只在视口内、按「屏幕 y + scroll」反算行；Motion 里补 120ms 透明度
    let hover = hovered_row_uid(&placed, &groups, g.hover, scroll);
    motion.update_hover(hover, now);
    // × 自身 hover：与整行 hover 分开补间（鼠标从行内移到 × 上时行 hover 保持 1）
    let close_hover = hovered_close_uid(&placed, &groups, g.hover, scroll);
    motion.update_close_hover(close_hover, now);

    let ctx = PaintCtx {
        snap,
        icons,
        groups: &groups,
        motion,
        opts,
        now,
        clear_swap: motion.clear_swap_alpha(now),
        state_fade: if state == CardState::Normal {
            1.0
        } else {
            motion.state_alpha(now)
        },
        scroll,
        max_scroll,
    };

    g.begin()?;
    // Dock 面板弹入（paint 内路径，探针离线序列在用）：内容走绘制层缩放。
    // 产品 live 路径已改走合成器视觉层锁步变换（修订六，恒传 1/1），原因为
    // 绘制层缩放与背板视觉属性不在同一提交、动画期必然分层。
    // 终态 `pop_scale=1, pop_alpha=1` 时整段跳过，和旧路径逐位一致。
    let popping = opts.pop_scale < 0.9999 || opts.pop_alpha < 0.9999;
    if popping {
        // 锚点 = 右下角内缩 6px：任何一帧都不会长出窗口（出窗就被合成器裁掉）
        g.set_anim_transform((t.w - 6.0, t.h), opts.pop_scale, 0.0, (0.0, 0.0));
    }
    // 整体透明度层：无限 contentBounds，缩放/滚动都不会被层裁掉
    let pop_layer = if popping {
        Some(minicard_draw::paint::push_opacity(g, opts.pop_alpha)?)
    } else {
        None
    };
    g.push_clip()?;
    paint_card_chrome_with_scrim(
        g,
        glass,
        pal,
        (t.w, t.h),
        t.radius,
        g.hover.is_some(),
        opts.scrim,
    )?;
    paint_tree(g, te, pal, t, &ctx, &placed)?;
    g.pop_clip();
    drop(pop_layer);
    if popping {
        g.reset_transform();
    }
    g.end()?;
    Ok(())
}

/// 组头相对时间字色：`muted` 往 `fg` 提亮一档（0.6 档；深色主题更亮、浅色主题更深）。
/// 1× 屏上的 12px 小字靠它拉开「笔画 vs 缝隙」的对比 —— 只放大字号不够（2026-11-15 A/B 第 4 行）。
pub(super) fn time_color(pal: &Palette) -> D2D1_COLOR_F {
    const T: f32 = 0.6;
    let mix = |m: f32, f: f32| m + (f - m) * T;
    D2D1_COLOR_F {
        r: mix(pal.muted.r, pal.fg.r),
        g: mix(pal.muted.g, pal.fg.g),
        b: mix(pal.muted.b, pal.fg.b),
        a: 1.0,
    }
}

/// 绘制上下文：一帧内不变的量 + 已求值的动画中间量；递归只读。
struct PaintCtx<'a> {
    snap: Option<&'a NotifySnapshot>,
    icons: &'a HashMap<String, ID2D1Bitmap1>,
    groups: &'a [GroupView],
    motion: &'a Motion,
    opts: Options,
    now: Instant,
    /// 清除 → 确认的交叉进度：0 = 全「清除」，1 = 全「确认」
    clear_swap: f32,
    /// 空 / 授权 / 不可用态内容淡入
    state_fade: f32,
    /// 视口内容显示滚动值（DIP）
    scroll: f32,
    /// 内容高出视口的部分（> 0 才画滚动条）
    max_scroll: f32,
}

fn clip_rect(r: D2D_RECT_F) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right.max(r.left),
        bottom: r.bottom.max(r.top),
    }
}

fn paint_children(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    ctx: &PaintCtx,
    pl: &Placed,
) -> Result<()> {
    for c in &pl.children {
        paint_tree(g, te, pal, t, ctx, c)?;
    }
    Ok(())
}

fn paint_tree(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    ctx: &PaintCtx,
    pl: &Placed,
) -> Result<()> {
    // ── 视口：矩形 clip + SetTransform(0,-scroll) 画子树（静止 scroll=0 且不溢出时完全跳过）──
    if pl.id == ID_VIEWPORT {
        return paint_viewport(g, te, pal, t, ctx, pl);
    }

    // ── 组头（应用图标 + 名字 + 角标 + 时间）：整行裁在自身矩形内，入场 120ms 淡入、
    //    退场随本组最后一条消息右滑出卡外（图标/名字与消息同帧消失，不留到最后）──
    if let Some(gidx) = group_of(pl.id) {
        if pl.id == id_group(gidx) {
            let ha = ctx
                .groups
                .get(gidx)
                .map(|vg| header_anim(t, vg, ctx.motion, ctx.now));
            if let Some(ha) = ha {
                if ha.h < 0.9999 || ha.dx.abs() > 0.001 {
                    let r = clip_rect(rect(pl));
                    if ha.alpha <= 0.001 || (r.bottom - r.top) <= 0.1 {
                        return Ok(());
                    }
                    g.push_clip_round(r, 0.0)?;
                    // 大 contentBounds 的不透明度层：滚动变换下 Gfx 自带的 push_opacity
                    // 只有卡面 bounds，会把滚到卡外的组头裁掉。
                    let layer = minicard_draw::paint::push_opacity(g, ha.alpha)?;
                    let mut old = windows_numerics::Matrix3x2::default();
                    let shifted = ha.dx.abs() > 0.001;
                    if shifted {
                        unsafe { g.d2d.GetTransform(&mut old) };
                        let m = windows_numerics::Matrix3x2 {
                            M11: 1.0,
                            M12: 0.0,
                            M21: 0.0,
                            M22: 1.0,
                            M31: ha.dx,
                            M32: 0.0,
                        } * old;
                        unsafe { g.d2d.SetTransform(&m) };
                    }
                    let out = paint_children(g, te, pal, t, ctx, pl);
                    if shifted {
                        unsafe { g.d2d.SetTransform(&old) };
                    }
                    drop(layer);
                    g.pop_clip_round();
                    return out;
                }
            }
        }
    }

    // ── 条目行：入场/退出的行高 + 淡入淡出 + 上浮；静止态不建层（逐像素与旧版一致）──
    if let Some((gidx, iidx)) = item_of(pl.id) {
        if pl.id == id_item(gidx, iidx) {
            return paint_row(g, te, pal, t, ctx, pl, gidx, iidx);
        }
    }

    // ── 组头的子节点：应用块 / 药丸 ──
    if let Some(gidx) = group_of(pl.id) {
        let vg = ctx.groups.get(gidx);
        match pl.id - id_group(gidx) {
            0 => {
                // 行本身：不画；子节点递归
            }
            1 => {
                if let Some(vg) = vg {
                    paint_app_tile(g, te, pal, t, pl, vg, ctx.icons.get(&vg.aumid))?;
                }
                return Ok(());
            }
            3 => {
                // 药丸底：比 fg 7% 的 badge_bg 再亮一档，240×180 上才看得出是个计数
                set_color(g, pal.track12)?;
                fill_round(g, rect(pl), pl.rect.h / 2.0)?;
            }
            _ => {}
        }
    }

    // ── 条目的子节点：未读点 / 文本行 / ×（× 跟 hover 补间一起淡）──
    if let Some((gidx, iidx)) = item_of(pl.id) {
        let row = ctx.groups.get(gidx).and_then(|vg| vg.rows.get(iidx));
        let item = row.and_then(|r| resolve_row(ctx.snap, ctx.motion, r.r));
        let hover = row
            .map(|r| ctx.motion.hover_alpha(r.uid, ctx.now))
            .unwrap_or(0.0);
        match pl.id - id_item(gidx, iidx) {
            1 => {
                if item.map(|i| i.unread).unwrap_or(false) {
                    set_color(g, pal.accent)?;
                    fill_round(g, rect(pl), pl.rect.w / 2.0)?;
                }
                return Ok(());
            }
            2 => {
                if let Some(item) = item {
                    paint_item_content(g, te, pal, t, pl, item, ctx.opts.show_body)?;
                }
                return Ok(());
            }
            3 => {
                // ×：只在悬停到这一行时出现（默认态保持 03 稿的干净观感）
                if hover > 0.001 {
                    let close_ch = row
                        .map(|r| ctx.motion.close_hover_alpha(r.uid, ctx.now))
                        .unwrap_or(0.0);
                    if let Some(spec) = pl.text() {
                        // × 自身 hover（120ms）：圆形底圈淡入 + 字号放大 1.0→1.25
                        // + 字色 muted→warn。底圈以节点中心为圆心、直径 = close_w，
                        // 不占布局空间，故其它子节点与整行 hover 几何完全不变。
                        if close_ch > 0.001 {
                            let cx = pl.rect.x + pl.rect.w / 2.0;
                            let cy = pl.rect.y + pl.rect.h / 2.0;
                            let d = t.close_w;
                            set_color(g, alpha_color(pal.fg_soft, close_ch * hover))?;
                            fill_round(
                                g,
                                D2D_RECT_F {
                                    left: cx - d / 2.0,
                                    top: cy - d / 2.0,
                                    right: cx + d / 2.0,
                                    bottom: cy + d / 2.0,
                                },
                                d / 2.0,
                            )?;
                        }
                        let mut spec = spec.clone();
                        spec.size = t.close_fs * (1.0 + CLOSE_HOVER_SCALE * close_ch);
                        // 2026-11-19「× 没在正中间」：圆底以节点中心为圆心，但 draw_text 居的是
                        // advance 盒 + 行盒顶对齐，墨迹中心会偏离节点中心（基线/字距/上下 overhang
                        // 不对称）。按 DWrite overhang 量出墨迹中心相对布局盒中心的偏差，反解绘制
                        // 原点，使墨迹中心精确落在圆心。测量口径与 draw_text 完全一致（同 spec、
                        // 同 w/h、同 Mode::Clip），且随字号补间每一帧重算，放大过程始终居中。
                        let cy = pl.rect.y + pl.rect.h / 2.0;
                        let box_h = spec.line_h + 6.0;
                        let (bx, by) = te.ink_center_bias_2d(&spec, pl.rect.w, box_h);
                        let draw_x = pl.rect.x - bx;
                        let draw_y = cy - box_h / 2.0 - by;
                        draw_text(
                            g,
                            &spec,
                            draw_x,
                            draw_y,
                            pl.rect.w,
                            box_h,
                            TextMode::Clip,
                            alpha_color(mix_color(pal.muted, pal.warn, close_ch), hover),
                            te,
                        )?;
                    }
                }
                return Ok(());
            }
            _ => {}
        }
    }

    // ── 抬头分割线：1px 实线，颜色跟主题（深色白 10% / 浅色黑 10%）──
    if pl.id == ID_DIVIDER {
        set_color(g, pal.border)?;
        fill_rect(g, rect(pl))?;
        return Ok(());
    }

    // ── 清除 ↔ 确认：同一 rect 两段两字文字交叉 120ms（静止态只画目标那一段）──
    if pl.id == ID_CLEAR {
        if let Some(spec) = pl.text() {
            paint_clear_label(g, te, pal, ctx, pl, spec)?;
        }
        return Ok(());
    }

    // ── 「展开全部 N 条 / 收起」：一行小字，hover 时 muted → fg（整行都是命中区）──
    if let Some(gidx) = toggle_of(pl.id) {
        if pl.id == id_toggle(gidx) {
            // 行本身不画（只当命中区），文字在子节点里递归画
            return paint_children(g, te, pal, t, ctx, pl);
        }
        if let Some(spec) = pl.text() {
            let hot = match g.hover {
                Some((mx, my)) => {
                    let r = pl.rect;
                    let cy = my + ctx.scroll;
                    mx >= r.x && mx < r.x + r.w && cy >= r.y && cy < r.y + r.h
                }
                None => false,
            };
            let color = if hot { pal.fg } else { time_color(pal) };
            draw_text(
                g,
                spec,
                pl.rect.x,
                pl.rect.y,
                pl.rect.w,
                spec.line_h + 6.0,
                TextMode::Ellipsis,
                color,
                te,
            )?;
            return Ok(());
        }
    }

    if let Some(spec) = pl.text() {
        let mut color = match pl.id {
            ID_COUNT | ID_HINT => pal.muted,
            _ => {
                if let Some(gidx) = group_of(pl.id) {
                    // 5 = 相对时间（tree 里的 gid + 5）：提亮一档；药丸数字仍 muted。
                    let off = pl.id - id_group(gidx);
                    if off == 5 {
                        time_color(pal)
                    } else if off >= 4 {
                        pal.muted
                    } else {
                        pal.fg
                    }
                } else {
                    pal.fg
                }
            }
        };
        // 空 / 授权 / 不可用态：内容 160ms 淡入（抬头「通知」不跟着淡）
        if matches!(pl.id, ID_STATE | ID_HINT) {
            let alpha = ctx.state_fade;
            if alpha <= 0.001 {
                return Ok(());
            }
            color = alpha_color(color, alpha);
        }
        draw_text(
            g,
            spec,
            pl.rect.x,
            pl.rect.y,
            pl.rect.w,
            spec.line_h + 6.0,
            TextMode::Ellipsis,
            color,
            te,
        )?;
    }

    paint_children(g, te, pal, t, ctx, pl)
}

/// 条目行：入场（h 0→item_h、-4→0、alpha 0→1，180ms）/ 退出（h item_h→0、alpha→0，180ms）。
/// 静止态不建 clip / opacity 层，走和旧版完全一样的绘制笔顺。
fn paint_row(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    ctx: &PaintCtx,
    pl: &Placed,
    gidx: usize,
    iidx: usize,
) -> Result<()> {
    let Some(row) = ctx.groups.get(gidx).and_then(|vg| vg.rows.get(iidx)) else {
        return Ok(());
    };
    let anim = row_anim(t, row, ctx.now);
    let hover = ctx.motion.hover_alpha(row.uid, ctx.now);
    if anim.alpha <= 0.001 || anim.h <= 0.1 {
        return Ok(());
    }
    let animated = anim.alpha < 0.9999
        || (anim.h - t.item_h).abs() > 0.001
        || anim.dy.abs() > 0.001
        || anim.dx.abs() > 0.001;
    if !animated {
        if hover > 0.001 {
            set_color(g, alpha_color(pal.fg_soft, hover))?;
            fill_round(g, rect(pl), 0.375 * t.r)?;
        }
        return paint_children(g, te, pal, t, ctx, pl);
    }

    let r = clip_rect(rect(pl));
    g.push_clip_round(r, 0.0)?;
    // 大 contentBounds 的不透明度层：视图滚动后行可能落在卡外，Gfx::push_opacity 的
    // 卡面 bounds 会把它裁掉。
    let layer = minicard_draw::paint::push_opacity(g, anim.alpha)?;
    let mut old = windows_numerics::Matrix3x2::default();
    let shifted = anim.dy.abs() > 0.001 || anim.dx.abs() > 0.001;
    if shifted {
        unsafe { g.d2d.GetTransform(&mut old) };
        // 行向量口径：M31 = 水平右移、M32 = 垂直位移，叠在现有基础变换（含 --ss 缩放）上。
        // clip 已在变换前按行矩形压下，右滑的内容在卡内右缘被干净裁掉，不溢出到卡外。
        let m = windows_numerics::Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: anim.dx,
            M32: anim.dy,
        } * old;
        unsafe { g.d2d.SetTransform(&m) };
    }
    let mut out = Ok(());
    if hover > 0.001 {
        out = set_color(g, alpha_color(pal.fg_soft, hover))
            .and_then(|_| fill_round(g, rect(pl), 0.375 * t.r));
    }
    if out.is_ok() {
        out = paint_children(g, te, pal, t, ctx, pl);
    }
    if shifted {
        unsafe { g.d2d.SetTransform(&old) };
    }
    drop(layer);
    g.pop_clip_round();
    out
}

/// 视口绘制：仅在内容溢出时做矩形 clip；scroll != 0 时在现有变换上叠 (0, -scroll)。
/// 不溢出 = 不建层、不平移（默认样张静止态与旧版逐像素相同）。
fn paint_viewport(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    ctx: &PaintCtx,
    pl: &Placed,
) -> Result<()> {
    let vp = rect(pl);
    let overflow = ctx.max_scroll > 0.01;
    if !overflow {
        return paint_children(g, te, pal, t, ctx, pl);
    }

    g.push_clip_round(vp, 0.0)?;
    let mut old = windows_numerics::Matrix3x2::default();
    let shifted = ctx.scroll.abs() > 0.001;
    if shifted {
        unsafe { g.d2d.GetTransform(&mut old) };
        // 行向量口径（同 calendar 翻页）：先平移再乘现有基础变换（含 --ss 缩放）
        let m = windows_numerics::Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: -ctx.scroll,
        } * old;
        unsafe { g.d2d.SetTransform(&m) };
    }
    let out = paint_children(g, te, pal, t, ctx, pl);
    if shifted {
        unsafe { g.d2d.SetTransform(&old) };
    }
    g.pop_clip_round();
    if out.is_err() {
        return out;
    }

    // 2px 细滚动条：浮在卡片**右内边距**里（离开内容右缘，不压组头时间/条目文字）。
    // 轨道暗（fg 6%）、拇指亮（fg 24%）——旧版反了，视觉上像一条通顶亮线。
    if let Some(bar) = scrollbar_geometry(vp, t.w, ctx.max_scroll, ctx.scroll) {
        set_color(g, pal.fg_soft)?;
        fill_round(g, bar.track, 1.0)?;
        set_color(g, pal.badge_border)?;
        fill_round(g, bar.thumb, 1.0)?;
    }
    out
}

pub(super) struct Scrollbar {
    pub(super) track: D2D_RECT_F,
    pub(super) thumb: D2D_RECT_F,
}

/// 滚动条几何：2px 宽，浮在卡片**右内边距**里（离卡片右缘 6px、离内容右缘 ≥4px），
/// 这样不会压在组头右侧的时间文字/药丸上；轨道上下各缩 1px 做圆头。
/// 无溢出返回 None（默认样张 3 组 4 条不溢出 → 不出滚动条）；
/// 窄到内边距里放不下也返回 None（宁可不出条，也不压内容）。
pub(super) fn scrollbar_geometry(
    viewport: D2D_RECT_F,
    card_w: f32,
    max_scroll: f32,
    scroll: f32,
) -> Option<Scrollbar> {
    if max_scroll <= 0.5 {
        return None;
    }
    let viewport_h = viewport.bottom - viewport.top;
    let content_h = viewport_h + max_scroll;
    if viewport_h <= 8.0 || content_h <= 0.0 {
        return None;
    }
    const BAR_W: f32 = 2.0;
    // 条右缘离卡片右缘的距离（卡内边距 13px，条浮在留白里）
    const CARD_INSET: f32 = 6.0;
    let right = card_w - CARD_INSET;
    let left = right - BAR_W;
    // 必须完全落在「内容右缘 … 卡片描边」之间
    if left <= viewport.right + 1.0 || right >= card_w - 1.0 {
        return None;
    }
    let top = viewport.top + 1.0;
    let bottom = viewport.bottom - 1.0;
    let track_h = (bottom - top).max(1.0);
    let min_thumb = 12.0f32.min(track_h);
    let thumb_h = (track_h * viewport_h / content_h).clamp(min_thumb, track_h);
    let scroll = scroll.clamp(0.0, max_scroll);
    let y = top + (track_h - thumb_h) * (scroll / max_scroll);
    Some(Scrollbar {
        track: D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        },
        thumb: D2D_RECT_F {
            left,
            top: y,
            right,
            bottom: y + thumb_h,
        },
    })
}

/// 清除 ↔ 确认的交叉：目标两字按进度淡入、另一段在同一个 rect 里淡出。
/// 两段都是两字宽（Fake 与 MiSans 下同宽），换字瞬间不挪位。
///
// TODO(0.98): 清除按钮的按压缩放（scale 0.98）需要新增 Press 事件（按下/抬起），
// 本轮用户明确不做，只做「清除 → 确认」的文字交叉。
fn paint_clear_label(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    ctx: &PaintCtx,
    pl: &Placed,
    spec: &TextSpec,
) -> Result<()> {
    let target_a = if ctx.opts.clear_armed {
        ctx.clear_swap
    } else {
        1.0 - ctx.clear_swap
    };
    if target_a > 0.004 {
        let color = if ctx.opts.clear_armed {
            pal.accent
        } else {
            pal.muted
        };
        draw_text(
            g,
            spec,
            pl.rect.x,
            pl.rect.y,
            pl.rect.w,
            spec.line_h + 6.0,
            TextMode::Ellipsis,
            alpha_color(color, target_a),
            te,
        )?;
    }
    let ghost_a = 1.0 - target_a;
    if ghost_a > 0.004 {
        let ghost = if ctx.opts.clear_armed {
            "清除"
        } else {
            "确认"
        };
        let mut ghost_spec = spec.clone();
        ghost_spec.s = ghost.to_owned();
        let color = if ghost == "确认" {
            pal.accent
        } else {
            pal.muted
        };
        draw_text(
            g,
            &ghost_spec,
            pl.rect.x,
            pl.rect.y,
            pl.rect.w,
            spec.line_h + 6.0,
            TextMode::Ellipsis,
            alpha_color(color, ghost_a),
            te,
        )?;
    }
    Ok(())
}

/// 鼠标落在视口内哪一条的整行上（屏幕坐标先 +scroll 反算内容坐标）。
pub(super) fn hovered_row_uid(
    placed: &Placed,
    groups: &[GroupView],
    hover: Option<(f32, f32)>,
    scroll: f32,
) -> Option<u32> {
    let (mx, my) = hover?;
    let vp = find_placed_id(placed, ID_VIEWPORT)?;
    if mx < vp.rect.x || mx >= vp.rect.right() || my < vp.rect.y || my >= vp.rect.bottom() {
        return None;
    }
    let (gidx, iidx) = hovered_row_in(placed, mx, my + scroll)?;
    let row = groups.get(gidx)?.rows.get(iidx)?;
    if row.exit.is_some() {
        return None;
    }
    Some(row.uid)
}

fn hovered_row_in(p: &Placed, x: f32, y: f32) -> Option<(usize, usize)> {
    if let Some((g, i)) = item_of(p.id) {
        if p.id == id_item(g, i) {
            let r = p.rect;
            if x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h {
                return Some((g, i));
            }
        }
    }
    for c in &p.children {
        if let Some(hit) = hovered_row_in(c, x, y) {
            return Some(hit);
        }
    }
    None
}

/// 鼠标是否落在某一行的 × 节点内（屏幕坐标先 +scroll 反算内容坐标）。
/// × 是行的子节点、行不 hover 时还没淡入；这里只按几何判定，由调用方配合行 hover 使用。
pub(super) fn hovered_close_uid(
    placed: &Placed,
    groups: &[GroupView],
    hover: Option<(f32, f32)>,
    scroll: f32,
) -> Option<u32> {
    let (mx, my) = hover?;
    let vp = find_placed_id(placed, ID_VIEWPORT)?;
    if mx < vp.rect.x || mx >= vp.rect.right() || my < vp.rect.y || my >= vp.rect.bottom() {
        return None;
    }
    let (gidx, iidx) = hovered_close_in(placed, mx, my + scroll)?;
    let row = groups.get(gidx)?.rows.get(iidx)?;
    if row.exit.is_some() {
        return None;
    }
    Some(row.uid)
}

fn hovered_close_in(p: &Placed, x: f32, y: f32) -> Option<(usize, usize)> {
    if let Some((g, i)) = item_of(p.id) {
        if p.id == id_item(g, i) + 3 {
            let r = p.rect;
            if x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h {
                return Some((g, i));
            }
        }
    }
    for c in &p.children {
        if let Some(hit) = hovered_close_in(c, x, y) {
            return Some(hit);
        }
    }
    None
}

fn rect(pl: &Placed) -> D2D_RECT_F {
    D2D_RECT_F {
        left: pl.rect.x,
        top: pl.rect.y,
        right: pl.rect.x + pl.rect.w,
        bottom: pl.rect.y + pl.rect.h,
    }
}

fn paint_app_tile(
    g: &Gfx,
    te: &TextEngine,
    _pal: &Palette,
    t: &Tokens,
    pl: &Placed,
    vg: &GroupView,
    icon: Option<&ID2D1Bitmap1>,
) -> Result<()> {
    let r = rect(pl);
    if let Some(bmp) = icon {
        // 真图标：裁成圆角块，避免把方图标生硬压在卡面上
        g.push_clip_round(r, t.tile_radius)?;
        unsafe {
            g.d2d.DrawBitmap(
                bmp,
                Some(&r),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        g.pop_clip_round();
        return Ok(());
    }
    set_color(g, app_color(&vg.app))?;
    fill_round(g, r, t.tile_radius)?;
    let letter: String = vg
        .app
        .chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_default();
    if letter.is_empty() {
        return Ok(());
    }
    let spec = TextSpec {
        s: letter,
        size: t.tile_fs,
        line_h: t.tile,
        weight: 400,
        wrap: false,
        align: 2,
        tabular: false,
        spacing_em: 0.0,
    };
    draw_text(
        g,
        &spec,
        pl.rect.x,
        pl.rect.y,
        pl.rect.w,
        t.tile,
        TextMode::Clip,
        D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        },
        te,
    )?;
    Ok(())
}

fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if matches!(
            ch,
            '\u{200b}'
                | '\u{200c}'
                | '\u{200d}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2060}'
                | '\u{feff}'
        ) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

/// 标题里的 `<noreply@example.com>` 会吃掉整行；主体保留，邮箱段直接删掉。
fn strip_email(s: &str) -> String {
    if let Some(lt) = s.find('<') {
        if let Some(gt) = s[lt..].find('>') {
            let inside = &s[lt..lt + gt];
            if inside.contains('@') {
                return s[..lt].trim_end().to_owned();
            }
        }
    }
    s.to_owned()
}

fn item_title(item: &NotifyItem) -> String {
    let t = strip_email(&clean_text(&item.title));
    if t.is_empty() {
        clean_text(&item.app)
    } else {
        t
    }
}

fn item_body(item: &NotifyItem) -> String {
    let b = clean_text(&item.body);
    if b.is_empty() {
        format!("来自 {}", clean_text(&item.app))
    } else {
        b
    }
}

/// 双行条目：标题（600 fg）+ 正文（400 muted），各自单行省略。
fn paint_item_content(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    pl: &Placed,
    item: &NotifyItem,
    show_body: bool,
) -> Result<()> {
    let title = item_title(item);
    let body = item_body(item);
    let x = pl.rect.x;
    let w = pl.rect.w;

    let title_spec = TextSpec {
        s: title,
        size: t.title_fs,
        line_h: t.title_lh,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: false,
        spacing_em: 0.0,
    };
    draw_text(
        g,
        &title_spec,
        x,
        pl.rect.y + 0.5,
        w,
        t.title_lh + 4.0,
        TextMode::Ellipsis,
        pal.fg,
        te,
    )?;
    if !show_body {
        return Ok(());
    }

    let body_spec = TextSpec {
        s: body,
        size: t.body_fs,
        line_h: t.body_lh,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: false,
        spacing_em: 0.0,
    };
    draw_text(
        g,
        &body_spec,
        x,
        pl.rect.y + t.title_lh + 0.5,
        w,
        t.body_lh + 4.0,
        TextMode::Ellipsis,
        pal.muted,
        te,
    )?;
    Ok(())
}

/// 品牌色只做「认得出」这一档；未知应用按名称哈希落到一组低饱和色。
fn app_color(app: &str) -> D2D1_COLOR_F {
    let lower = app.to_lowercase();
    if lower.contains("微信") || lower.contains("wechat") {
        color(0.20, 0.72, 0.40)
    } else if lower.contains("qq") {
        color(0.18, 0.68, 0.87)
    } else if lower.contains("邮件") || lower.contains("mail") || lower.contains("outlook") {
        color(0.32, 0.55, 0.92)
    } else {
        const PAL: [(f32, f32, f32); 6] = [
            (0.36, 0.52, 0.86),
            (0.55, 0.42, 0.82),
            (0.82, 0.52, 0.30),
            (0.28, 0.65, 0.60),
            (0.78, 0.42, 0.58),
            (0.48, 0.60, 0.42),
        ];
        let sum: u32 = app.bytes().map(|b| b as u32).sum();
        let (r, gg, b) = PAL[(sum as usize) % PAL.len()];
        color(r, gg, b)
    }
}

fn color(r: f32, g: f32, b: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}
