//! 通知卡布局层：容量 / 视口几何、行与组头的瞬时动画几何、布局树与探针钩子。

use std::time::Instant;

use minicard_core::notify::{relative_time, NotifySnapshot};
use minicard_draw::layout::{Align, Dim, Dir, Justify, Node, Placed, TextSpec};

use super::ids::{
    id_group, id_item, id_toggle, ID_CLEAR, ID_COUNT, ID_DIVIDER, ID_HEADER, ID_HINT, ID_STATE,
};
use super::model::{
    build_groups, content_height, display_state, state_texts, CardState, GroupView, RowView,
    ID_VIEWPORT, MAX_GROUPS, MAX_ROWS,
};
use super::motion::{
    ease_standard, group_enter_alpha, linear_progress, Motion, ENTER_DY, ENTER_ROW_MS, EXIT_MS,
    WHEEL_LINES,
};
use super::tokens::{Options, Tokens};

/// 按卡高算「能放几组 / 几条」：双行骨架 + 抬头分割线下，240×300 是 3 组 / 4 条，
/// 240×240 是 2 组 / 3 条，240×180 是 1 组 / 2 条（均以 `capacity_scales_with_height` 与
/// `--probe notify --debug-layout` 实测为准；旧注释里的「240×240 三组 / 240×180 两组」已作废）。
/// 组数 ≥ 行数，避免 `group_items` 先每组 1 条时出现空组。
pub fn capacity(t: &Tokens) -> (usize, usize) {
    // 正常态 = 抬头 + 分割线 + 消息列表：根 gap 在 header/divider/groups 之间出现两次，
    // 分割线本身也占 1px。这里必须把这 3px 的净增量算进去，否则 240×300 会挤掉最后一条。
    let avail = t.h - t.pad_t - t.pad_b - t.header_lh - t.rule_h - 2.0 * t.head_gap;
    for groups in (1..=MAX_GROUPS).rev() {
        for rows in (groups..=MAX_ROWS).rev() {
            let mut counts = vec![0usize; groups];
            for i in 0..rows {
                counts[i % groups] += 1;
            }
            let height: f32 = counts
                .iter()
                .map(|&n| {
                    t.group_gh
                        + t.item_gap
                        + n as f32 * t.item_h
                        + (n.saturating_sub(1)) as f32 * t.item_gap
                })
                .sum::<f32>()
                + (groups.saturating_sub(1)) as f32 * t.group_gap;
            if height <= avail + 0.01 {
                return (groups, rows);
            }
        }
    }
    (1, 1)
}

// ── 连续滚动的几何 ────────────────────────────────────────────────────────

/// 视口高度（正常态分割线以下的剩余高度）。与 root 的列布局口径一致：
/// 内高 − 抬头 − 分割线 − 两处 head_gap。非正常态没有视口，返回 0。
pub fn viewport_height(t: &Tokens) -> f32 {
    (t.h - t.pad_t - t.pad_b - t.header_lh - t.rule_h - 2.0 * t.head_gap).max(0.0)
}

/// 当前能滚动的最大距离（DIP）：`content_h − viewport_h`，不溢出门 0。
/// `motion` 里带着展开状态（展开组更长），所以内容高要按它算。
pub fn max_scroll_px(
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
) -> f32 {
    if display_state(snap) != CardState::Normal {
        return 0.0;
    }
    (content_height(t, snap, opts, &motion.expanded) - viewport_height(t)).max(0.0)
}

/// 滚轮一格的内容滚动距离 = 2 × item_h（240 宽 = 76px）。
pub fn wheel_step_px(t: &Tokens) -> f32 {
    WHEEL_LINES * t.item_h
}

/// 显示用滚动值：补间值再夹到 [0, max]（内容变短时立刻贴底，不画到空白里）。
pub(super) fn display_scroll(motion: &Motion, now: Instant, max_scroll: f32) -> f32 {
    motion.scroll_at(now).clamp(0.0, max_scroll.max(0.0))
}

/// 一行的瞬时几何：高度 / 透明度 / 水平位移 / 垂直位移 / 收尾时的负底边距。
/// 入场：h 0→item_h、alpha 0→1、dy -4→0；
/// 退出（右滑）：dx 0→卡片宽（整行全程满高、满不透明地滑出卡外）；滑出结束的那一帧
/// h 直接归 0、底边距直接 -item_gap（下方瞬间补位，不播补位动画）。
/// alpha 全程为 1：观感是「一根整行平移出去后消失」，不是淡出、也不是缩高擦掉。
#[derive(Clone, Copy)]
pub(super) struct RowAnim {
    pub(super) h: f32,
    pub(super) alpha: f32,
    pub(super) dx: f32,
    pub(super) dy: f32,
    pub(super) mar_b: f32,
}

pub(super) fn row_anim(t: &Tokens, row: &RowView, now: Instant) -> RowAnim {
    if let Some(t0) = row.exit {
        let p = linear_progress(now, t0, EXIT_MS);
        if row.exit_slide {
            // 纯右滑（单条删除 / 清除全部）：整段满高、满不透明，只把整行水平平移出卡外。
            // 滑出结束（p>=1）的那一帧才直接塌掉 h + 吃行间距，下方瞬间补位——不再有
            // 独立的「收高度补位」尾动画。alpha 全程为 1（不淡出）。
            let e = ease_standard(p);
            let done = p >= 1.0;
            return RowAnim {
                h: if done { 0.0 } else { t.item_h },
                alpha: 1.0,
                dx: t.w * e,
                dy: 0.0,
                mar_b: if done { -t.item_gap } else { 0.0 },
            };
        }
        // 同拍塌缩（配额挤出 / 系统侧消失）：h 与 alpha 用 e（和入场行增长同曲线），
        // 保证一增一减严格抵消，下面那组不会先跳再滑。这类行不水平移动。
        let e = ease_standard(p);
        return RowAnim {
            h: t.item_h * (1.0 - e),
            alpha: 1.0 - e,
            dx: 0.0,
            dy: 0.0,
            mar_b: -t.item_gap * e,
        };
    }
    if let Some(t0) = row.enter {
        let e = ease_standard(linear_progress(now, t0, ENTER_ROW_MS));
        if e < 1.0 {
            return RowAnim {
                h: t.item_h * e,
                alpha: e,
                dx: 0.0,
                dy: -ENTER_DY * (1.0 - e),
                // 入场行也吃掉自己的行间距：h 与 (-gap) 一起从 0 长到 item_h，组高随 e 线性
                // 变化。少了这一项，插入行会在第一帧多顶出一个 gap（3px）——被配额顶掉的
                // 旧行同时塌缩时就会看到整列先上跳 3px 再落回。
                mar_b: -t.item_gap * (1.0 - e),
            };
        }
    }
    RowAnim {
        h: t.item_h,
        alpha: 1.0,
        dx: 0.0,
        dy: 0.0,
        mar_b: 0.0,
    }
}

/// 组头（应用图标 + 名字）的瞬时几何：入场缩放 + 退场右滑，二者相乘。
/// 退场用本组最后一条消息的 t0（错开最晚）：图标/名字和最后一条消息同帧滑出，
/// 不再「消息先没、图标名字留到最后」。单条删除时 header_exit=None → 只走入场。
pub(super) struct HeaderAnim {
    pub(super) h: f32,     // 0..1，组头高度/子节点高度的比例（入场 ge × 退场 (1-e)）
    pub(super) alpha: f32, // 0..1
    pub(super) dx: f32,    // 右滑位移 0→卡片宽
}

pub(super) fn header_anim(t: &Tokens, vg: &GroupView, motion: &Motion, now: Instant) -> HeaderAnim {
    let ge = group_enter_alpha(motion, &vg.key, now);
    let (exit_scale, alpha_scale, dx) = match vg.header_exit {
        Some(t0) => {
            let p = linear_progress(now, t0, EXIT_MS);
            if vg.header_exit_slide {
                // 纯右滑：整段满高满透明只水平平移；滑出结束那一帧直接收高（下方瞬间补位），
                // 不播「收高度补位」的尾动画。
                let e = ease_standard(p);
                (if p >= 1.0 { 0.0 } else { 1.0 }, 1.0, t.w * e)
            } else {
                // 同拍塌缩（配额挤出等）：和以前一样高度/透明度一起收，不平移。
                let e = ease_standard(p);
                (1.0 - e, 1.0 - e, 0.0)
            }
        }
        None => (1.0, 1.0, 0.0),
    };
    HeaderAnim {
        h: ge * exit_scale,
        alpha: ge * alpha_scale,
        dx,
    }
}

fn text_node(s: &str, size: f32, lh: f32, weight: u16, id: u32) -> Node {
    text_node_aligned(s, size, lh, weight, id, 0)
}

fn text_node_aligned(s: &str, size: f32, lh: f32, weight: u16, id: u32, align: u8) -> Node {
    Node::text(TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align,
        tabular: true,
        spacing_em: 0.0,
    })
    .id(id)
}

/// 相对时间的基准（毫秒）：每次 paint 取一次，和旧实现 `now_ms` 参数同口径。
pub(super) fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn tree(
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    state: CardState,
    groups: &[GroupView],
    content_h: f32,
    opts: Options,
    motion: &Motion,
    now: Instant,
) -> Node {
    let root = Node::new(Dir::Column).style(move |s| {
        s.size(Dim::Px(t.w), Dim::Px(t.h))
            .pad([t.pad_t, t.pad_r, t.pad_b, t.pad_l])
            .gap(t.head_gap)
    });

    let header = Node::new(Dir::Row)
        .id(9000)
        .style(move |s| {
            s.size(Dim::Pct(1.0), Dim::Px(t.header_lh))
                .align(Align::Center)
                .gap(0.25 * t.r)
        })
        .child(
            text_node("通知", t.header_fs, t.header_lh, 400, ID_HEADER)
                .style(|s| s.grow(1.0).basis(0.0)),
        );

    let header = if state == CardState::Normal {
        let total = snap.map(|s| s.items.len()).unwrap_or(0);
        let unread = snap.map(|s| s.unread_count()).unwrap_or(0);
        // 「全部已读」不是 Windows 的真实状态（启动基线也会把旧通知标已读）→ 没有新通知时显示总数
        let text = if unread > 0 {
            format!("{unread} 条未读")
        } else {
            format!("共 {total} 条")
        };
        // B 案：不再有「 · 1/N」页标（滚轮是连续滚动，没有页的概念）
        header
            .child(text_node(&text, t.count_fs, t.count_lh, 400, ID_COUNT))
            .child(text_node(
                if opts.clear_armed { "确认" } else { "清除" },
                t.count_fs,
                t.count_lh,
                400,
                ID_CLEAR,
            ))
    } else {
        header
    };

    let root = root.child(header);

    if state != CardState::Normal {
        let (main, hint) = state_texts(state);
        let mut center = Node::new(Dir::Column)
            .style(move |s| {
                s.grow(1.0)
                    .basis(0.0)
                    .align(Align::Center)
                    .justify(Justify::Center)
                    .gap(t.state_gap)
            })
            .child(text_node(main, t.state_fs, t.state_lh, 500, ID_STATE));
        if !hint.is_empty() {
            center = center.child(text_node(hint, t.hint_fs, t.hint_lh, 400, ID_HINT));
        }
        return root.child(center);
    }

    // 正常态：抬头与消息列表之间加一条 1px 分割线（pal.border = fg 10%，浅色主题自动黑 10%）。
    // 节点高度吃 Tokens::rule_h；capacity() 与 viewport_height() 都同步扣掉它和两侧各一个 head_gap。
    let divider = Node::new(Dir::Row)
        .id(ID_DIVIDER)
        .style(move |s| s.size(Dim::Pct(1.0), Dim::Px(t.rule_h)));
    let root = root.child(divider);

    // 视口：100% 宽 + grow 占满分割线以下；所有组竖排在里面，paint 时整体平移。
    let mut groups_col = Node::new(Dir::Column).style(move |s| {
        s.size(Dim::Pct(1.0), Dim::Px(content_h))
            .align(Align::Stretch)
            .justify(Justify::Start)
            .gap(t.group_gap)
    });

    let now_ms = unix_ms_now();
    for (g, vg) in groups.iter().enumerate() {
        let gid = id_group(g);
        // 新组组头：高度 group_gh*e + 透明度 e（120ms）；静止时 e=1，和旧布局完全一致。
        // 子节点高度也跟着 header_h 收（取 min(自然高, header_h)）：layout 的 measure 对容器
        // 只看子节点，不跟着缩的话组头一进场就按「最高的子节点」占满 20px，下面的组会被顶下去。
        let ha = header_anim(t, vg, motion, now);
        let header_h = t.group_gh * ha.h;
        let mut header_row = Node::new(Dir::Row)
            .id(gid)
            .style(move |s| {
                s.size(Dim::Pct(1.0), Dim::Px(header_h))
                    .align(Align::Center)
                    .gap(t.app_gap)
            })
            .child(
                Node::new(Dir::Row)
                    .id(gid + 1)
                    .style(move |s| s.size(Dim::Px(t.tile), Dim::Px(header_h.min(t.tile)))),
            )
            .child(
                text_node(&vg.app, t.app_fs, t.app_lh, 400, gid + 2).style(move |s| {
                    s.grow(1.0)
                        .basis(0.0)
                        .size(Dim::Auto, Dim::Px(header_h.min(t.app_lh)))
                }),
            );

        let badge = Node::new(Dir::Row)
            .id(gid + 3)
            .style(move |s| {
                s.size(Dim::Auto, Dim::Px(header_h.min(t.badge_h)))
                    .pad([0.0, t.badge_pad, 0.0, t.badge_pad])
                    .align(Align::Center)
                    .justify(Justify::Center)
            })
            .child(
                text_node(&vg.total.to_string(), t.badge_fs, t.badge_lh, 400, gid + 4)
                    .style(move |s| s.size(Dim::Auto, Dim::Px(header_h.min(t.badge_lh)))),
            );
        header_row = header_row.child(badge);

        let time = relative_time(vg.newest_ms, now_ms);
        header_row = header_row.child(
            text_node_aligned(&time, t.time_fs, t.time_lh, 400, gid + 5, 1)
                .style(move |s| s.size(Dim::Auto, Dim::Px(header_h.min(t.time_lh)))),
        );

        let mut group_col = Node::new(Dir::Column)
            .style(move |s| {
                // 新组进场 / 退场都把「组间 gap」吃掉：组高从 0 长起 / 收到 0 时 gap 却立刻出现，
                // 不抵消的话下面的组第一帧被顶下去 / 最后收尾留 7px 空档。
                // ha.h = ge×(1-退场进度)，故 1-ha.h 正好是「该吃掉的组间距」比例。
                let gap_eat = 1.0 - ha.h;
                s.gap(t.item_gap)
                    .align(Align::Stretch)
                    .mar([0.0, 0.0, -t.group_gap * gap_eat, 0.0])
            })
            .child(header_row);

        for (i, row) in vg.rows.iter().enumerate() {
            let iid = id_item(g, i);
            // 入场 item_h*e、退出 item_h→0（底边距 0→-item_gap 吃掉行间 gap，收尾不跳）。
            // 行高同步写进子节点：layout 的 `measure()` 对容器只看子节点，子节点跟着缩，
            // 下一组的 y 才会跟「其余行连续上移」一起动。
            let anim = row_anim(t, row, now);
            let row_h = anim.h.max(0.0);
            let mar_b = anim.mar_b;
            let dot = t.dot.min(row_h);
            let node = Node::new(Dir::Row)
                .id(iid)
                .style(move |s| {
                    s.size(Dim::Pct(1.0), Dim::Px(row_h))
                        .mar([0.0, 0.0, mar_b, 0.0])
                        // 右 padding = close_gap_r：× 列整体左移，使圆底右缘停在整行 hover 底色
                        // 右缘内侧 4px（用户反馈「两者几乎贴在一起」）。左 padding 仍是 item_indent。
                        .pad([0.0, t.close_gap_r, 0.0, t.item_indent])
                        .align(Align::Center)
                        .gap(0.25 * t.r)
                })
                .child(
                    Node::new(Dir::Row)
                        .id(iid + 1)
                        .style(move |s| s.size(Dim::Px(dot), Dim::Px(dot))),
                )
                .child(
                    Node::new(Dir::Row)
                        .id(iid + 2)
                        .style(move |s| s.grow(1.0).size(Dim::Auto, Dim::Px(row_h))),
                )
                .child(
                    Node::text(TextSpec {
                        s: "×".into(),
                        size: t.close_fs,
                        line_h: t.item_h,
                        weight: 400,
                        wrap: false,
                        align: 2,
                        tabular: false,
                        spacing_em: 0.0,
                    })
                    .id(iid + 3)
                    .style(move |s| s.size(Dim::Px(t.close_w), Dim::Px(row_h))),
                );
            group_col = group_col.child(node);
        }

        // 组尾「展开全部 N 条 / 收起」（2026-11-29：单独一个应用多条消息的展开）：
        // 一行小字，左缘对齐到条目正文列；整行都是命中区（行高 `toggle_h` 比字高一点点）。
        // 文字的 line_h 也吃 `toggle_h`：layout 的 measure 对容器只看子节点，子节点矮 4px
        // 会让整组高度少算 4px，下一组就会压上来（实测压 1px）。
        if vg.toggle {
            let label = if vg.expanded {
                "收起".to_string()
            } else {
                format!("展开全部 {} 条", vg.total)
            };
            let tid = id_toggle(g);
            let (tf, th, ti) = (t.toggle_fs, t.toggle_h, t.toggle_indent);
            group_col = group_col.child(
                Node::new(Dir::Row)
                    .id(tid)
                    .style(move |s| s.size(Dim::Pct(1.0), Dim::Px(th)).pad([0.0, 0.0, 0.0, ti]))
                    .child(
                        text_node(&label, tf, th, 400, tid + 1)
                            .style(move |s| s.size(Dim::Pct(1.0), Dim::Px(th))),
                    ),
            );
        }

        groups_col = groups_col.child(group_col);
    }

    let viewport = Node::new(Dir::Column)
        .id(ID_VIEWPORT)
        .style(|s| s.size(Dim::Pct(1.0), Dim::Auto).grow(1.0).basis(0.0))
        .child(groups_col);
    root.child(viewport)
}

pub(super) fn find_placed_id(p: &Placed, id: u32) -> Option<&Placed> {
    if p.id == id {
        return Some(p);
    }
    p.children.iter().find_map(|c| find_placed_id(c, id))
}

/// probe / 单测的布局钩子：返回当前快照 + 动效状态下的布局树（滚动偏移只在 paint 里
/// 用 SetTransform 表达，不进布局坐标）。
pub fn tree_hook(
    t: &Tokens,
    snap: Option<&NotifySnapshot>,
    opts: Options,
    motion: &Motion,
    now: Instant,
) -> Node {
    let state = display_state(snap);
    let groups = build_groups(snap, opts, motion, now);
    let content_h = content_height(t, snap, opts, &motion.expanded);
    tree(t, snap, state, &groups, content_h, opts, motion, now)
}

pub fn dump_layout(p: &Placed, depth: usize) {
    let pad = " ".repeat(depth * 2);
    // 隐私：通知正文不进日志；这里只打长度，够对节点几何即可
    let role = if let Some(s) = p.text() {
        format!("text len={}", s.s.chars().count())
    } else {
        "box".to_string()
    };
    minicard_shell::mlog!(
        "{}id={:<5} {:<24} x={:7.2} y={:7.2} w={:7.2} h={:7.2}",
        pad,
        p.id,
        role,
        p.rect.x,
        p.rect.y,
        p.rect.w,
        p.rect.h
    );
    for c in &p.children {
        dump_layout(c, depth + 1);
    }
}
