//! 通知卡内联单测（自原 `notify.rs` 的 `mod tests` 迁出，测试名与断言保持原样）。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use minicard_core::notify::{NotifyAccess, NotifyItem, NotifySnapshot};
use minicard_draw::color::Palette;
use minicard_draw::layout::{layout, Measurer, Node, Placed, TextSpec};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

use super::ids::*;
use super::layout::*;
use super::model::*;
use super::motion::*;
use super::paint::*;
use super::*;

struct Fake;
impl Measurer for Fake {
    fn text(&mut self, t: &TextSpec, max_w: f32) -> (f32, f32) {
        let natural = 0.6 * t.size * t.s.chars().count() as f32;
        let w = if max_w > 0.0 {
            natural.min(max_w)
        } else {
            natural
        };
        (w, t.line_h)
    }
    fn ascent(&mut self, t: &TextSpec) -> f32 {
        t.line_h * 0.8
    }
}

fn item(id: u32, app: &str, aumid: &str, created: u64, unread: bool) -> NotifyItem {
    NotifyItem {
        id,
        app: app.into(),
        aumid: aumid.into(),
        title: format!("发送者{id}"),
        body: format!("正文{id}"),
        created_ms: created,
        unread,
    }
}

fn sample() -> Vec<NotifyItem> {
    // 新→旧：微信 3、邮件 2、QQ 1
    vec![
        item(6, "微信", "wechat", 6000, true),
        item(5, "微信", "wechat", 5000, false),
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(2, "邮件", "mail", 2000, false),
        item(1, "QQ", "qq", 1000, false),
    ]
}

/// `--probe notify` 默认样张的形状：3 组 4 条（2+1+1），240×300 刚好不溢出。
fn sample_four() -> Vec<NotifyItem> {
    vec![
        item(6, "微信", "wechat", 6000, true),
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(1, "QQ", "qq", 1000, false),
    ]
}

fn snap_of(items: Vec<NotifyItem>) -> NotifySnapshot {
    NotifySnapshot {
        access: NotifyAccess::Allowed,
        items,
        at_ms: 1,
    }
}

/// 没展开任何组（大多数几何用例的默认口径）
fn empty_expanded() -> HashSet<String> {
    HashSet::new()
}

/// 12 组 × 2 行 = 24 行（数据上限），内容远高于 240×300 视口 → 必然溢出。
fn many_items() -> Vec<NotifyItem> {
    let mut out = Vec::new();
    for gi in 0..ALL_GROUPS as u32 {
        for j in 0..2u32 {
            out.push(item(
                500 + gi * 2 + j,
                &format!("应用{gi}"),
                &format!("app{gi}"),
                100_000 - (gi * 2 + j) as u64 * 100,
                j == 0,
            ));
        }
    }
    out
}

fn layout_of(node: &Node, t: &Tokens) -> Placed {
    let mut fake = Fake;
    layout(node, (t.w, t.h), &mut fake)
}

#[test]
fn state_selection_covers_four_states() {
    assert_eq!(card_state(NotifyAccess::Allowed, 3), CardState::Normal);
    assert_eq!(card_state(NotifyAccess::Allowed, 0), CardState::Empty);
    assert_eq!(card_state(NotifyAccess::Denied, 3), CardState::Unauthorized);
    assert_eq!(
        card_state(NotifyAccess::Unspecified, 0),
        CardState::Unauthorized
    );
    assert_eq!(
        card_state(NotifyAccess::Unavailable, 0),
        CardState::Unavailable
    );
    assert_eq!(state_texts(CardState::Empty).0, "最近没有新通知");
    assert_eq!(state_texts(CardState::Unauthorized).0, "需要授权读取通知");
    assert_eq!(state_texts(CardState::Unavailable).0, "通知读取暂不可用");
    assert_eq!(display_state(None), CardState::Disabled);
    assert_eq!(state_texts(CardState::Disabled).0, "通知卡未启用");
}

#[test]
fn groups_merge_by_app_and_distribute_rows() {
    let groups = group_items(&sample(), 3, 4);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].app, "微信");
    assert_eq!(groups[0].total, 3);
    assert_eq!(groups[0].items.len(), 2, "第一组拿 2 条");
    assert_eq!(groups[1].app, "邮件");
    assert_eq!(groups[1].items.len(), 1);
    assert_eq!(groups[2].app, "QQ");
    assert_eq!(groups[2].items.len(), 1);
    assert_eq!(groups.iter().map(|g| g.items.len()).sum::<usize>(), 4);
}

#[test]
fn group_falls_back_to_app_name_without_aumid() {
    let items = vec![item(1, "系统", "", 1000, true)];
    let groups = group_items(&items, MAX_GROUPS, MAX_ROWS);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].app, "系统");
    assert_eq!(groups[0].unread, 1);
}

#[test]
fn group_caps_respected() {
    let groups = group_items(&sample(), 2, 2);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups.iter().map(|g| g.items.len()).sum::<usize>(), 2);
    assert!(group_items(&sample(), 0, 4).is_empty());
    assert!(group_items(&sample(), 3, 0).is_empty());
}

#[test]
fn per_app_limit_from_settings() {
    let one = group_items_limit(&sample(), 3, 8, 1);
    assert!(one.iter().all(|g| g.items.len() == 1));
    let two = group_items_limit(&sample(), 3, 8, 2);
    assert_eq!(two[0].items.len(), 2);
    let three = group_items_limit(&sample(), 3, 8, 3);
    assert_eq!(three[0].items.len(), 3, "第一组有 3 条时应能放到 3");
}

#[test]
fn capacity_scales_with_height() {
    assert_eq!(capacity(&Tokens::notify(240.0, 300.0)), (3, 4));
    assert_eq!(capacity(&Tokens::notify(240.0, 240.0)), (2, 3));
    // 更矮的卡 k 会按高度缩小（字号同步变小），因此仍能放 2 组；只约束不越界
    let (g, r) = capacity(&Tokens::notify(240.0, 120.0));
    assert!(g >= 1 && r >= 2, "240×120 至少 1 组 2 行：{:?}", (g, r));
}

/// 测试内找节点矩形（按 id，深度优先）。
fn find_rect(p: &Placed, id: u32) -> Option<minicard_draw::layout::Rect> {
    if p.id == id {
        return Some(p.rect);
    }
    p.children.iter().find_map(|c| find_rect(c, id))
}

/// 某一组当前画出来的条目行数（不含组头/展开行）
fn count_rows(pl: &Placed, gi: usize) -> usize {
    let mut n = 0usize;
    pl.walk(&mut |p: &Placed| {
        if let Some((g, i)) = item_of(p.id) {
            if g == gi && p.id == id_item(g, i) {
                n += 1;
            }
        }
    });
    n
}

/// 视口内所有内容的实际底边（内容坐标），用来核对 `content_height()` 算得准不准
fn content_bottom(pl: &Placed) -> f32 {
    let vp = find_node(pl, ID_VIEWPORT).expect("视口");
    let mut bottom = vp.children.first().map(|c| c.rect.y).unwrap_or(vp.rect.y);
    vp.walk(&mut |p: &Placed| {
        if group_of(p.id).is_some() || item_of(p.id).is_some() || toggle_of(p.id).is_some() {
            bottom = bottom.max(p.rect.y + p.rect.h);
        }
    });
    bottom
}

/// 测试内找节点（按 id，深度优先）。
fn find_node(p: &Placed, id: u32) -> Option<&Placed> {
    if p.id == id {
        return Some(p);
    }
    p.children.iter().find_map(|c| find_node(c, id))
}

fn rect_of(r: &minicard_draw::layout::Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}

/// 抬头右侧「N 条未读 / 清除」放大：count_fs 0.75r=12、count_lh 0.875r=14；
/// 「通知」标题字号与抬头行高 header_lh=17 不动。B 案去掉「 · 1/N」页标后，
/// 最长抬头是「N 条未读」，仍不许换行 / 挤掉标题。
#[test]
fn header_count_and_clear_grow_to_12px_without_squeezing_title() {
    let t = Tokens::notify(240.0, 300.0);
    assert!(
        (t.count_fs - 12.0).abs() < 0.01,
        "「N 条未读 / 清除」字号应为 0.75r=12，实际 {}",
        t.count_fs
    );
    assert!(
        (t.count_lh - 14.0).abs() < 0.01,
        "行高应同步为 0.875r=14，实际 {}",
        t.count_lh
    );
    // 「通知」标题字号、抬头行高不变（分割线靠它们定位）
    assert!((t.header_fs - 14.0).abs() < 0.01);
    assert!((t.header_lh - 16.0).abs() < 0.01);

    let snap = snap_of(sample());
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);

    let count = find_rect(&pl, ID_COUNT).expect("未读计数");
    let clear = find_rect(&pl, ID_CLEAR).expect("清除");
    let title = find_rect(&pl, ID_HEADER).expect("通知标题");
    // Fake measurer 单行高 = line_h；若被挤到换行会是 28
    assert!(
        (count.h - 14.0).abs() < 0.01,
        "未读计数行高 {} 应为 14 且单行",
        count.h
    );
    assert!(
        (clear.h - 14.0).abs() < 0.01,
        "清除行高 {} 应为 14 且单行",
        clear.h
    );
    assert!(
        (title.h - t.header_lh).abs() < 0.01,
        "「通知」标题行高应仍为 header_lh=16，实际 {}",
        title.h
    );
    assert!(clear.x >= count.x + count.w, "未读与清除不能重叠");
    assert!(
        title.w > 2.0 * t.header_fs,
        "标题槽位应至少留两个字宽，实际 {}",
        title.w
    );

    // 大量组/行（内容溢出、抬头最长）也要单行、不挤压标题
    let many = snap_of(many_items());
    let node = tree_hook(&t, Some(&many), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);
    let count = find_rect(&pl, ID_COUNT).expect("溢出态未读计数");
    let clear = find_rect(&pl, ID_CLEAR).expect("溢出态清除");
    let header = find_rect(&pl, 9000).expect("抬头行");
    assert!(
        (count.h - t.count_lh).abs() < 0.01,
        "溢出态抬头也不许换行：行高 {} != {}",
        count.h,
        t.count_lh
    );
    assert!(
        count.w + clear.w + 2.0 * 0.25 * t.r + 2.0 * t.header_fs <= header.w + 0.01,
        "抬头把「通知」挤到不足两字宽：{} + {} + gap 对 {}",
        count.w,
        clear.w,
        header.w
    );
    // 去掉页标：抬头文本里不能再出现「 · 」
    let count_node = find_node(&pl, ID_COUNT).expect("计数节点");
    let s = count_node.text().expect("计数是文字").s.as_str();
    assert!(!s.contains('·'), "B 案不应再有分页页标：{s}");
}

/// 组头右侧相对时间：字号 12/15（0.75r / 0.9375r）且字色由 muted 提亮一档。
/// 1× 屏上 11→12 只多 1px 墨迹 → 提亮才是「前」不糊的关键（用户 2026-11-15 选的 A/B 第 4 行）。
/// 行高仍远小于 group_gh=24 → 组头高与 3 组/4 条容量不动；最长「59 分钟前」
/// 也不许挤掉应用名、不许与计数药丸重叠。
#[test]
fn group_time_label_grows_to_12px_and_brightens_without_squeezing_app_name() {
    let t = Tokens::notify(240.0, 300.0);
    assert!(
        (t.time_fs - 12.0).abs() < 0.01,
        "相对时间字号应为 0.75r=12，实际 {}",
        t.time_fs
    );
    assert!(
        (t.time_lh - 15.0).abs() < 0.01,
        "行高应同步为 0.9375r=15，实际 {}",
        t.time_lh
    );
    assert!(
        t.time_lh < t.group_gh,
        "行高 {} 必须小于组头 {}，否则组头/容量会被撑大",
        t.time_lh,
        t.group_gh
    );

    // 字色：muted → fg 提亮一档；深色主题更亮、浅色主题更深（都是「更清楚」），
    // 但都不许越过 fg（应用名/标题仍是最高一级）。
    let lum = |c: D2D1_COLOR_F| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let dark = Palette::new(30.0, false);
    let tc = time_color(&dark);
    assert!(
        lum(tc) > lum(dark.muted) + 0.02,
        "深色主题时间应比 muted 亮：{} vs {}",
        lum(tc),
        lum(dark.muted)
    );
    assert!(lum(tc) < lum(dark.fg), "时间不应亮过 fg（要低于应用名）");
    let light = Palette::new(30.0, false).with_theme(false);
    let tc = time_color(&light);
    assert!(
        lum(tc) < lum(light.muted) - 0.02,
        "浅色主题时间应比 muted 深：{} vs {}",
        lum(tc),
        lum(light.muted)
    );
    assert!(lum(tc) > lum(light.fg), "时间不应深过 fg");

    // 现文案里最长的一档「59 分钟前」；应用名给一个长且常见的值
    let created = unix_ms_now().saturating_sub(59 * 60_000);
    let snap = snap_of(vec![item(1, "Microsoft Edge", "edge", created, true)]);
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);

    let row = find_rect(&pl, id_group(0)).expect("首组头");
    let name = find_rect(&pl, id_group(0) + 2).expect("应用名");
    let badge = find_rect(&pl, id_group(0) + 3).expect("计数药丸");
    let time = find_rect(&pl, id_group(0) + 5).expect("相对时间");

    assert!(
        (row.h - t.group_gh).abs() < 0.01,
        "组头高应仍为 group_gh=24，实际 {}",
        row.h
    );
    assert!(
        (time.h - t.time_lh).abs() < 0.01,
        "相对时间应单行：行高 {} != {}",
        time.h,
        t.time_lh
    );
    // 竖直居中：文字行盒中心贴在组头中心上（±0.51 容忍 f32 半像素）
    assert!(
        ((time.y + time.h / 2.0) - (row.y + row.h / 2.0)).abs() < 0.51,
        "相对时间未在组头内竖直居中：{time:?} in {row:?}"
    );
    // 右对齐：贴内容右缘
    assert!(
        ((time.x + time.w) - (row.x + row.w)).abs() < 0.01,
        "相对时间应右对齐到 {}，实际 {}",
        row.x + row.w,
        time.x + time.w
    );
    assert!(badge.x >= name.x + name.w - 0.01, "药丸与应用名重叠");
    assert!(time.x >= badge.x + badge.w - 0.01, "时间与药丸重叠");
    assert!(
        name.w > 3.0 * t.app_fs,
        "应用名词槽被时间挤到不足 3 字宽：{}",
        name.w
    );
}

/// 正常态：抬头与首组头之间恰好一条 1px 分割线（id=9006），
/// 上下各一个 head_gap；非正常态不画；不参与点击命中。
/// 同时守住静态容量：240×300 的默认样张（3 组 4 条）最后一条不越过底部内边距。
#[test]
fn normal_state_divider_between_header_and_first_group() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);

    let header = find_rect(&pl, 9000).expect("抬头行");
    let divider = find_rect(&pl, ID_DIVIDER).expect("正常态应有抬头分割线");
    let first_group = find_rect(&pl, id_group(0)).expect("首组头");

    assert!(
        (divider.h - 1.0).abs() < 0.01,
        "分割线应为 1px，实际高 {}",
        divider.h
    );
    assert!(
        (divider.x - t.pad_l).abs() < 0.01 && (divider.w - (t.w - t.pad_l - t.pad_r)).abs() < 0.01,
        "分割线应横跨内容区（同 pad 左右）：{:?}",
        divider
    );
    assert!(header.y + header.h <= divider.y + 0.01);
    assert!(divider.y + divider.h <= first_group.y + 0.01);
    assert!(
        (divider.y - (header.y + header.h) - t.head_gap).abs() < 0.01,
        "抬头→分割线间距应为 head_gap={}，实际 {}",
        t.head_gap,
        divider.y - (header.y + header.h)
    );
    assert!(
        (first_group.y - (divider.y + divider.h) - t.head_gap).abs() < 0.01,
        "分割线→首组头间距应为 head_gap={}，实际 {}",
        t.head_gap,
        first_group.y - (divider.y + divider.h)
    );

    // 静态容量不降：3 组 4 条，最后一条 bottom 不越过卡片底部内边距
    let mut groups = 0usize;
    let mut rows = 0usize;
    let mut last_bottom = 0.0f32;
    pl.walk(&mut |p: &Placed| {
        if let Some(g) = group_of(p.id) {
            if p.id == id_group(g) {
                groups += 1;
            }
        }
        if let Some((g, i)) = item_of(p.id) {
            if p.id == id_item(g, i) {
                rows += 1;
                last_bottom = last_bottom.max(p.rect.y + p.rect.h);
            }
        }
    });
    assert_eq!((groups, rows), (3, 4), "240×300 默认样张仍应为 3 组 4 条");
    assert!(
        last_bottom <= t.h - t.pad_b + 0.01,
        "最后一条越过底部内边距：bottom={} > {}",
        last_bottom,
        t.h - t.pad_b
    );

    // 分割线不参与点击：落在线中间不该命中任何东西
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            Options::default(),
            &motion,
            divider.x + divider.w / 2.0,
            divider.y + divider.h / 2.0
        ),
        None,
        "1px 分割线不应参与点击命中"
    );

    // 非正常态（空）不画分割线
    let empty = NotifySnapshot {
        access: NotifyAccess::Allowed,
        items: Vec::new(),
        at_ms: 1,
    };
    let node = tree_hook(&t, Some(&empty), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);
    assert!(find_rect(&pl, ID_DIVIDER).is_none(), "空态不该有抬头分割线");
}

/// 2026-11-29 用户「通知和下面的线、线和下面的消息都再松一点」：
/// Dock 面板（360×460）抬头分割线上下留白 3→6px，桌面卡（240×300 以内）保持不变。
#[test]
fn panel_divider_gaps_are_roomier_than_card() {
    let card = Tokens::notify(240.0, 300.0);
    let panel = Tokens::notify(360.0, 460.0);
    assert!(
        (card.head_gap - 0.1875 * card.r).abs() < 0.01,
        "桌面卡留白不该动：{}",
        card.head_gap
    );
    assert!(
        panel.head_gap >= card.head_gap + 2.0,
        "面板留白没放宽：card={} panel={}",
        card.head_gap,
        panel.head_gap
    );

    // 面板上的实际排布：抬头 → 线、线 → 首组头，各一个 head_gap（6px）
    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&panel, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &panel);
    let header = find_rect(&pl, 9000).expect("抬头行");
    let divider = find_rect(&pl, ID_DIVIDER).expect("分割线");
    let first_group = find_rect(&pl, id_group(0)).expect("首组头");
    let above = divider.y - (header.y + header.h);
    let below = first_group.y - (divider.y + divider.h);
    assert!(
        (above - panel.head_gap).abs() < 0.01 && (below - panel.head_gap).abs() < 0.01,
        "面板分割线上下应各 {}px，实际 上 {above} / 下 {below}",
        panel.head_gap
    );
    assert!(above >= 5.5 && below >= 5.5, "上下留白仍不足 6px");
}

/// 配额分配：折叠时每组最多 `per_app` 条；展开的组在预算内优先吃满整组。
#[test]
fn take_rows_prefers_expanded_group() {
    let keys = vec!["aumid:paint".to_string(), "aumid:calc".to_string()];
    let counts = vec![4usize, 1];
    // 折叠：画图 2 条（per_app=2）+ 计算器 1 条
    let collapsed = take_rows(&counts, &keys, ALL_ROWS, 2, &empty_expanded());
    assert_eq!(collapsed, vec![2, 1]);
    // 展开画图：整组 4 条都进来
    let mut ex = HashSet::new();
    ex.insert("aumid:paint".to_string());
    let opened = take_rows(&counts, &keys, ALL_ROWS, 2, &ex);
    assert_eq!(opened, vec![4, 1]);
    // 预算不够时展开组按顺序先吃（不把别的组饿死到 0 条）
    let counts = vec![20usize, 5];
    let tight = take_rows(&counts, &keys, 10, 2, &ex);
    assert_eq!(tight.len(), 2);
    assert!(
        tight[0] > 1 && tight[1] >= 1,
        "展开组优先但别组保底 1 条：{tight:?}"
    );
    assert_eq!(tight[0] + tight[1], 10, "预算应吃满：{tight:?}");
}

/// 一个应用多条消息：折叠时组尾出现「展开全部 N 条」，点开后整组展开且那行变「收起」。
#[test]
fn expand_single_app_messages() {
    let t = Tokens::notify(360.0, 460.0);
    let opts = Options::default(); // per_app = 2
    let items = vec![
        item(4, "画图", "paint", 4000, true),
        item(3, "画图", "paint", 3000, false),
        item(2, "画图", "paint", 2000, false),
        item(1, "画图", "paint", 1000, false),
        item(0, "计算器", "calc", 500, false),
    ];
    let snap = snap_of(items);
    let mut motion = Motion::new();
    let now = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, now);
    let key = "aumid:paint".to_string();

    // ── 折叠态：画图只显示 2 条，组尾一行「展开全部 4 条」──
    let node = tree_hook(&t, Some(&snap), opts, &motion, now);
    let pl = layout_of(&node, &t);
    let toggle = find_rect(&pl, id_toggle(0)).expect("多消息组尾应有展开行");
    assert_eq!(count_rows(&pl, 0), 2, "折叠时画图只显示 2 条");
    assert_eq!(
        find_node(&pl, id_toggle(0) + 1)
            .and_then(|n| n.text())
            .map(|s| s.s.clone()),
        Some("展开全部 4 条".to_string())
    );
    // 展开行在最后一条之下、下一组之上
    let last_row = find_rect(&pl, id_item(0, 1)).expect("第 2 条");
    let next_group = find_rect(&pl, id_group(1)).expect("计算器组头");
    assert!(
        toggle.y + toggle.h <= next_group.y + 0.01,
        "展开行压到下一组：toggle {toggle:?} next_group {next_group:?}"
    );
    assert!(
        toggle.y >= last_row.y + last_row.h - 0.01,
        "展开行不在消息下方"
    );
    assert!(
        (toggle.h - t.toggle_h).abs() < 0.01,
        "展开行高应为 toggle_h={}：{}",
        t.toggle_h,
        toggle.h
    );
    // 左缘对齐到正文列（行本身是整宽命中区，文字才是对齐的对象）
    let body = find_rect(&pl, id_item(0, 0) + 2).expect("正文列");
    let label_rect = find_rect(&pl, id_toggle(0) + 1).expect("展开行文字");
    assert!(
        (label_rect.x - body.x).abs() < 0.51,
        "展开行左缘应对齐正文列 {}，实际 {}",
        body.x,
        label_rect.x
    );
    assert!(
        (toggle.w - (t.w - t.pad_l - t.pad_r)).abs() < 0.01,
        "展开行应是整宽命中区：{}",
        toggle.w
    );
    // 内容高包含展开行：名义高必须盖住实际排布（否则滚动到底会切掉最后一行），
    // 且差值只允许是历史遗留的「组头量高比标称少 4px/组」那点余量。
    let vp = find_rect(&pl, ID_VIEWPORT).expect("视口");
    let h_collapsed = content_height(&t, Some(&snap), opts, &empty_expanded());
    let actual = content_bottom(&pl) - vp.y;
    assert!(
        h_collapsed + 0.01 >= actual,
        "内容高算漏了：content={h_collapsed} 实际={actual}"
    );
    assert!(
        h_collapsed - actual <= 8.0,
        "内容高多算太多：content={h_collapsed} 实际={actual}"
    );
    // 展开行确实计进了内容高：同组只留 2 条（不出现展开行）时正好少 item_gap + toggle_h
    let two = snap_of(vec![
        item(4, "画图", "paint", 4000, true),
        item(3, "画图", "paint", 3000, false),
        item(0, "计算器", "calc", 500, false),
    ]);
    let h_two = content_height(&t, Some(&two), opts, &empty_expanded());
    assert!(
        (h_collapsed - h_two - (t.item_gap + t.toggle_h)).abs() < 0.01,
        "展开行没进内容高：{h_collapsed} vs {h_two}"
    );
    // 折叠 → 展开：内容高正好多出 2 行（item_h + item_gap 各两个）
    let mut ex = HashSet::new();
    ex.insert(key.clone());
    let h_expanded = content_height(&t, Some(&snap), opts, &ex);
    assert!(
        (h_expanded - h_collapsed - 2.0 * (t.item_h + t.item_gap)).abs() < 0.01,
        "展开后应多出 2 行高：{h_collapsed} -> {h_expanded}"
    );

    // 点击展开行：命中是 ToggleGroup，键是这组的 key
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            opts,
            &motion,
            toggle.x + toggle.w / 2.0,
            toggle.y + toggle.h / 2.0
        ),
        Some(Hit::ToggleGroup { key: key.clone() })
    );

    // ── 展开态：4 条全出现，那行变「收起」──
    assert!(motion.toggle_group(&key, &snap.items, opts.per_app, now));
    // 刚点下那一帧：新进来的两条是从 0 高开始长的（不是瞬现）
    let pl0 = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, now), &t);
    let fresh = find_rect(&pl0, id_item(0, 2)).expect("新展开的第 3 条");
    assert!(fresh.h < 1.0, "新展开的行应从头长出来，实际高 {}", fresh.h);

    let later = now + Duration::from_millis(400);
    let node = tree_hook(&t, Some(&snap), opts, &motion, later);
    let pl = layout_of(&node, &t);
    assert_eq!(count_rows(&pl, 0), 4, "展开后画图应显示全部 4 条");
    assert_eq!(
        find_node(&pl, id_toggle(0) + 1)
            .and_then(|n| n.text())
            .map(|s| s.s.clone()),
        Some("收起".to_string())
    );
    // 展开后内容高与实际排布一致（差值是历史遗留的组头量高余量，≤4px/组）
    let vp2 = find_rect(&pl, ID_VIEWPORT).expect("视口");
    let actual2 = content_bottom(&pl) - vp2.y;
    assert!(
        h_expanded + 0.01 >= actual2 && h_expanded - actual2 <= 8.0,
        "展开后内容高对不上：{h_expanded} vs {actual2}"
    );

    // ── 再点一次：收回折叠态，被折掉的行由 adopt_squeezed 认领成塌缩 ──
    assert!(!motion.toggle_group(&key, &snap.items, opts.per_app, later));
    let node = tree_hook(&t, Some(&snap), opts, &motion, later);
    let pl = layout_of(&node, &t);
    assert_eq!(count_rows(&pl, 0), 2, "收起后回到 2 条");
    assert_eq!(
        find_node(&pl, id_toggle(0) + 1)
            .and_then(|n| n.text())
            .map(|s| s.s.clone()),
        Some("展开全部 4 条".to_string())
    );
}

/// 展开只是多显示条目，不改组头/图标/时间；不需要展开的组（≤per_app 条）没有展开行。
#[test]
fn expand_row_only_for_overflowing_groups() {
    let t = Tokens::notify(360.0, 460.0);
    let snap = snap_of(sample_four()); // 微信 2 / 邮件 1 / QQ 1，per_app=2 → 谁都不溢出
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);
    for gi in 0..3 {
        assert!(
            find_rect(&pl, id_toggle(gi)).is_none(),
            "第 {gi} 组没被折掉的条目，不该画展开行"
        );
    }
}

/// 默认样张（3 组 4 条，240×300）静止态必须和旧版逐像素同布局：
/// 视口 y / 高、组/行坐标全部按旧实现钉死；同时验证视口节点与内容高度关系。
/// 内容 250 ≤ 视口 252 → 不溢出、不画滚动条。
#[test]
fn static_default_sample_keeps_legacy_geometry_and_viewport() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let now = Instant::now();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);
    assert!((pl.rect.w - 240.0).abs() < 0.01);
    assert!((pl.rect.h - 300.0).abs() < 0.01);

    // 视口：分割线以下、grow 占满剩余高度
    let vp = find_rect(&pl, ID_VIEWPORT).expect("正常态必须有视口节点");
    assert!((vp.x - t.pad_l).abs() < 0.01);
    assert!((vp.w - (t.w - t.pad_l - t.pad_r)).abs() < 0.01);
    assert!(
        (vp.y - (t.pad_t + t.header_lh + 2.0 * t.head_gap + t.rule_h)).abs() < 0.01,
        "视口 y 应为 36，实际 {}",
        vp.y
    );
    assert!(
        (vp.h - viewport_height(&t)).abs() < 0.01,
        "视口高应=viewport_height()=252，实际 {}",
        vp.h
    );

    // 视口内只有 groups_col，显式高度 = 内容高（名义 item_h / group_gh）
    let content_h = content_height(&t, Some(&snap), Options::default(), &empty_expanded());
    assert!(
        (content_h - 250.0).abs() < 0.01,
        "4 条内容高应=2×106+2×65+2×7=250，实际 {content_h}"
    );
    let vp_node = find_node(&pl, ID_VIEWPORT).unwrap();
    assert_eq!(vp_node.children.len(), 1, "视口下应只有一个 groups_col");
    let groups_col = &vp_node.children[0];
    assert!(
        (groups_col.rect.h - content_h).abs() < 0.01,
        "groups_col 应使用显式内容高，实际 {} != {}",
        groups_col.rect.h,
        content_h
    );
    assert!((groups_col.rect.y - vp.y).abs() < 0.01);
    assert!(
        content_h <= vp.h + 0.01,
        "默认样张不应溢出：{content_h} vs {}",
        vp.h
    );
    assert_eq!(
        max_scroll_px(&t, Some(&snap), Options::default(), &motion),
        0.0,
        "默认样张不溢出 → 最大滚动 0"
    );
    assert!(scrollbar_geometry(rect_of(&vp), t.w, 0.0, 0.0).is_none());

    // 旧版几何逐项钉死（Fake measurer 不影响纵向；组槽位用 measure() 的口径：
    // 组头测高 = 子节点 intrinsic 20，而不是排列用的 24，所以下一组会比标称早 4px）：
    // 组0 头 37 / 行 64、105；组1 头 146 / 行 173；组2 头 214 / 行 241，末行底 279。
    let cases: &[(u32, f32)] = &[
        (id_group(0), 36.0),
        (id_item(0, 0), 63.0),
        (id_item(0, 1), 104.0),
        (id_group(1), 145.0),
        (id_item(1, 0), 172.0),
        (id_group(2), 213.0),
        (id_item(2, 0), 240.0),
    ];
    for &(id, y) in cases {
        let r = find_rect(&pl, id).unwrap_or_else(|| panic!("缺节点 {id}"));
        assert!(
            (r.y - y).abs() < 0.01,
            "id={id} 的 y 应为 {y}（旧版静态坐标），实际 {}",
            r.y
        );
    }
    let last = find_rect(&pl, id_item(2, 0)).expect("末行");
    assert!(
        last.y + last.h <= t.h - t.pad_b + 0.01,
        "末行底 {} 越过底部内边距 {}",
        last.y + last.h,
        t.h - t.pad_b
    );

    // 行数/组数/删除命中区；行都在卡内且正文撑满
    let mut rows = 0usize;
    let mut groups = 0usize;
    let mut removes = 0usize;
    let mut line_widths: Vec<f32> = Vec::new();
    pl.walk(&mut |p: &Placed| {
        if let Some((g, i)) = item_of(p.id) {
            if p.id == id_item(g, i) {
                rows += 1;
                assert!(
                    p.rect.x >= 0.0
                        && p.rect.y >= 0.0
                        && p.rect.x + p.rect.w <= 240.01
                        && p.rect.y + p.rect.h <= 300.01,
                    "条目行越界：{:?}",
                    p.rect
                );
            } else if p.id == id_item(g, i) + 2 {
                line_widths.push(p.rect.w);
            } else if p.id == id_item(g, i) + 3 {
                removes += 1;
            }
        }
        if let Some(g) = group_of(p.id) {
            if p.id == id_group(g) {
                groups += 1;
            }
        }
    });
    assert_eq!(groups, 3);
    assert_eq!(rows, 4);
    assert_eq!(removes, 4, "每条都要有删除命中区");
    assert_eq!(line_widths.len(), 4);
    assert!(
        line_widths.iter().all(|w| *w > 100.0),
        "正文行应撑满剩余宽度：{line_widths:?}"
    );

    // 溢出样张：所有行都排进视口，超出视口的部分靠 paint 的矩形 clip 收掉
    let many = snap_of(many_items());
    let content_many = content_height(&t, Some(&many), Options::default(), &empty_expanded());
    let max_many = max_scroll_px(&t, Some(&many), Options::default(), &motion);
    assert!(
        (max_many - (content_many - viewport_height(&t))).abs() < 0.01 && max_many > 0.0,
        "溢出样张 max_scroll 应=content_h-viewport_h：{max_many} / {content_many}"
    );
    let node = tree_hook(&t, Some(&many), Options::default(), &motion, now);
    let pl = layout_of(&node, &t);
    let vp = find_rect(&pl, ID_VIEWPORT).expect("溢出样张也应有视口");
    let mut count = 0usize;
    let mut beyond = 0usize;
    pl.walk(&mut |p: &Placed| {
        if let Some((g, i)) = item_of(p.id) {
            if p.id == id_item(g, i) {
                count += 1;
                if p.rect.y + p.rect.h > vp.y + vp.h + 0.01 {
                    beyond += 1;
                }
            }
        }
    });
    assert_eq!(count, 24, "24 行都应在树里（视口只负责裁剪，不负责少画）");
    assert!(beyond > 0, "溢出样张应有行伸到视口之外（被 clip）");
    assert!(
        scrollbar_geometry(rect_of(&vp), t.w, max_many, 0.0).is_some(),
        "溢出样张应有滚动条"
    );
}

#[test]
fn hit_maps_row_and_remove_x() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, Instant::now());
    let pl = layout_of(&node, &t);

    let row = find_rect(&pl, id_item(0, 0)).unwrap();
    let remove = find_rect(&pl, id_item(0, 0) + 3).unwrap();
    let mut m1 = Fake;
    assert_eq!(
        hit_at(
            &mut m1,
            &t,
            Some(&snap),
            Options::default(),
            &motion,
            row.x + 20.0,
            row.y + row.h / 2.0
        ),
        Some(Hit::Item {
            id: 6,
            aumid: "wechat".into()
        })
    );
    let mut m2 = Fake;
    assert_eq!(
        hit_at(
            &mut m2,
            &t,
            Some(&snap),
            Options::default(),
            &motion,
            remove.x + remove.w / 2.0,
            remove.y + remove.h / 2.0
        ),
        Some(Hit::Remove { id: 6 })
    );
    // 抬头「清除」仍可点
    let clear = find_rect(&pl, ID_CLEAR).unwrap();
    let mut m3 = Fake;
    assert_eq!(
        hit_at(
            &mut m3,
            &t,
            Some(&snap),
            Options::default(),
            &motion,
            clear.x + clear.w / 2.0,
            clear.y + clear.h / 2.0
        ),
        Some(Hit::ClearAll)
    );
    // 视口外（卡内边距下方）不命中
    let mut m4 = Fake;
    assert_eq!(
        hit_at(
            &mut m4,
            &t,
            Some(&snap),
            Options::default(),
            &motion,
            row.x + 20.0,
            t.h - 2.0
        ),
        None
    );
}

// ── B 案：连续滚动 / 动效验收 ──────────────────────────────────────────

/// 滚动 clamp（0 / content_h - viewport_h / 中间）+ 一格 = 2 行 = 76px。
#[test]
fn scroll_clamps_to_zero_max_and_middle() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(many_items());
    let opts = Options::default();
    let mut motion = Motion::new();
    let max = max_scroll_px(&t, Some(&snap), opts, &motion);
    assert!(max > 0.0, "溢出样张应有可滚动距离");
    assert!(
        (max - (content_height(&t, Some(&snap), opts, &empty_expanded()) - viewport_height(&t)))
            .abs()
            < 0.01
    );
    assert!(
        (wheel_step_px(&t) - 76.0).abs() < 0.01,
        "一格 = 2 行 = 76px"
    );

    let now = Instant::now();
    // 上界：一次滚到天上去也只到 max
    motion.scroll_by(1_000_000.0, max, now);
    let v = motion.scroll_at(now + Duration::from_millis(200));
    assert!((v - max).abs() < 0.01, "应 clamp 到 max={max}，实际 {v}");
    // 下界：回滚也只到 0
    motion.scroll_by(-1_000_000.0, max, now);
    let v = motion.scroll_at(now + Duration::from_millis(400));
    assert!(v.abs() < 0.01, "应 clamp 到 0，实际 {v}");
    // 中间值
    motion.scroll_by(wheel_step_px(&t), max, now);
    let mid = motion.scroll_at(now + Duration::from_millis(200));
    assert!((mid - 76.0).abs() < 0.01, "一格应滚 76px，实际 {mid}");
    assert!(mid > 0.0 && mid < max);
    // reset_scroll
    motion.reset_scroll();
    assert_eq!(motion.scroll_at(now), 0.0);
}

/// 180ms easeOutQuart 补间：单调收敛，180ms 整到 target。
#[test]
fn scroll_tween_is_monotonic_and_converges_in_180ms() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(many_items());
    let mut motion = Motion::new();
    let max = max_scroll_px(&t, Some(&snap), Options::default(), &motion);
    let t0 = Instant::now();
    motion.scroll_by(76.0, max, t0);
    let mut prev = -1.0f32;
    for ms in [0u64, 15, 30, 60, 90, 120, 150, 179, 180] {
        let v = motion.scroll_at(t0 + Duration::from_millis(ms));
        assert!(v >= prev - 0.001, "{ms}ms 处补间不单调：{v} < {prev}");
        assert!(v >= -0.001 && v <= 76.001, "{ms}ms 处越界：{v}");
        prev = v;
    }
    let end = motion.scroll_at(t0 + Duration::from_millis(180));
    assert!((end - 76.0).abs() < 0.01, "180ms 应到达 target，实际 {end}");
    assert!(motion.animating(t0 + Duration::from_millis(100)));
    assert!(!motion.animating(t0 + Duration::from_millis(200)));
}

/// 连滚叠加 target，并从当前显示值重新起跑；向上/向下方向与滚轮一致。
#[test]
fn wheel_accumulates_target_and_direction_follows_delta() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(many_items());
    let mut motion = Motion::new();
    let max = max_scroll_px(&t, Some(&snap), Options::default(), &motion);
    let t0 = Instant::now();
    let step = wheel_step_px(&t);

    motion.scroll_by(step, max, t0);
    assert!(
        motion.scroll_to > 0.0,
        "正 delta = 向内容下方滚（offset 增大）"
    );
    let shown = motion.scroll_at(t0 + Duration::from_millis(50));
    motion.scroll_by(step, max, t0 + Duration::from_millis(50));
    assert!(
        (motion.scroll_to - 2.0 * step).abs() < 0.01,
        "连滚应在 target 上叠加：{}",
        motion.scroll_to
    );
    assert!(
        (motion.scroll_from - shown).abs() < 0.01,
        "重新起跑应从当前显示值开始：{} != {shown}",
        motion.scroll_from
    );
    let settled = motion.scroll_at(t0 + Duration::from_millis(50 + 200));
    assert!((settled - 2.0 * step).abs() < 0.01);

    // 反向（wheel up）offset 减小
    motion.scroll_by(-step, max, t0);
    assert!((motion.scroll_to - step).abs() < 0.01);
    // 已是 0 时再往上滚不会变负
    motion.jump_scroll(0.0, max);
    motion.scroll_by(-step, max, t0);
    assert_eq!(motion.scroll_to, 0.0);
}

/// 首次 observe 只种子（启动不整卡入场）；第二次出现新 id 才播 180ms 行高入场。
#[test]
fn first_observe_seeds_without_enter_then_new_id_animates() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let base = snap_of(vec![item(1, "微信", "wechat", 1000, false)]);
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&base), CardState::Normal, t0);
    assert!(motion.initialized);
    assert!(motion.enter.is_empty(), "首次 observe 必须只种子、不播入场");

    let next = snap_of(vec![
        item(2, "微信", "wechat", 2000, true),
        item(1, "微信", "wechat", 1000, false),
    ]);
    motion.observe(Some(&next), CardState::Normal, t0);
    assert!(motion.enter.contains_key(&2), "新 id 应记录入场起点");

    // e=0：新行高 0，旧行满高
    let node = tree_hook(&t, Some(&next), opts, &motion, t0);
    let pl = layout_of(&node, &t);
    let new_row = find_rect(&pl, id_item(0, 0)).expect("新行");
    assert!(
        new_row.h.abs() < 0.01,
        "t0 时新行高应为 0，实际 {}",
        new_row.h
    );
    let old_row = find_rect(&pl, id_item(0, 1)).expect("旧行");
    assert!((old_row.h - t.item_h).abs() < 0.01);

    // 90ms：行高严格介于 0..item_h（验收：e 时刻介于 0 与 item_h）
    let node = tree_hook(
        &t,
        Some(&next),
        opts,
        &motion,
        t0 + Duration::from_millis(90),
    );
    let pl = layout_of(&node, &t);
    let mid = find_rect(&pl, id_item(0, 0)).expect("入场中的行");
    assert!(
        mid.h > 0.01 && mid.h < t.item_h - 0.01,
        "90ms 时行高应在 (0, item_h)，实际 {}",
        mid.h
    );

    // 180ms：满高（入场结束）
    let node = tree_hook(
        &t,
        Some(&next),
        opts,
        &motion,
        t0 + Duration::from_millis(190),
    );
    let pl = layout_of(&node, &t);
    let full = find_rect(&pl, id_item(0, 0)).expect("入场完成的行");
    assert!((full.h - t.item_h).abs() < 0.01);
}

/// 新组的组头 120ms 内从 0 长到 group_gh。
#[test]
fn new_group_header_grows_in_120ms() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let base = snap_of(vec![item(1, "微信", "wechat", 1000, false)]);
    let next = snap_of(vec![
        item(9, "新应用", "newapp", 9000, true),
        item(1, "微信", "wechat", 1000, false),
    ]);
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&base), CardState::Normal, t0);
    motion.observe(Some(&next), CardState::Normal, t0);
    assert!(motion.group_enter.contains_key("aumid:newapp"));

    let h_at = |ms: u64| {
        let node = tree_hook(
            &t,
            Some(&next),
            opts,
            &motion,
            t0 + Duration::from_millis(ms),
        );
        let pl = layout_of(&node, &t);
        find_rect(&pl, id_group(0)).expect("新组组头").h
    };
    assert!(h_at(0).abs() < 0.01, "t0 组头高应为 0");
    let mid = h_at(60);
    assert!(
        mid > 0.01 && mid < t.group_gh - 0.01,
        "60ms 应介于 0..group_gh，实际 {mid}"
    );
    assert!((h_at(130) - t.group_gh).abs() < 0.01, "120ms 后组头满高");
}

/// 本地删除：180ms 行高塌缩 + suppress 过滤快照（删除中的行不可命中）。
#[test]
fn local_remove_collapses_and_suppressed_row_is_not_hittable() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);

    let pl = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, t0), &t);
    let row = find_rect(&pl, id_item(0, 0)).expect("首行");
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            opts,
            &motion,
            row.x + 20.0,
            row.y + row.h / 2.0
        ),
        Some(Hit::Item {
            id: 6,
            aumid: "wechat".into()
        })
    );

    // 删除：立刻 suppress + 开始塌缩
    motion.mark_removed(6, t0);
    assert!(motion.suppressed.contains_key(&6));
    let groups = build_groups(Some(&snap), opts, &motion, t0);
    let first = &groups[0].rows[0];
    assert_eq!(first.uid, 6, "退出中的行仍留在原位");
    assert!(first.exit.is_some(), "这一行应标记为退出中");
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            opts,
            &motion,
            row.x + 20.0,
            row.y + row.h / 2.0
        ),
        None,
        "删除中的行不可命中"
    );

    // 90ms / 150ms：整段只右移，整行保持满高不塌缩（没有补位尾动画）
    for ms in [90u64, 150] {
        let pl = layout_of(
            &tree_hook(
                &t,
                Some(&snap),
                opts,
                &motion,
                t0 + Duration::from_millis(ms),
            ),
            &t,
        );
        let row = find_rect(&pl, id_item(0, 0)).expect("退出中的行");
        assert!(
            (row.h - t.item_h).abs() < 0.01,
            "{ms}ms 行高应仍是满 38（无补位尾动画），实际 {}",
            row.h
        );
    }

    // 数据侧 100ms 就收敛（比 180ms 塌缩快）：撤销 suppress，但塌缩动画仍要跑完
    let fast = snap_of(vec![
        item(4, "微信", "wechat", 4000, false),
        item(3, "邮件", "mail", 3000, true),
        item(1, "QQ", "qq", 1000, false),
    ]);
    motion.observe(
        Some(&fast),
        CardState::Normal,
        t0 + Duration::from_millis(100),
    );
    assert!(motion.suppressed.is_empty(), "快照收敛后应撤销 suppress");
    assert!(
        motion.exiting.contains_key(&6),
        "快照收敛得快也不能把 180ms 退出动画截断"
    );
    let pl = layout_of(
        &tree_hook(
            &t,
            Some(&fast),
            opts,
            &motion,
            t0 + Duration::from_millis(120),
        ),
        &t,
    );
    assert!(
        find_rect(&pl, id_item(0, 0)).is_some(),
        "退出中的行在快照收敛后仍应占位到 180ms"
    );

    // 200ms：退出动画结束，被删除的行不再排进视口（4 条 → 3 条）
    let groups = build_groups(Some(&fast), opts, &motion, t0 + Duration::from_millis(200));
    assert!(
        groups.iter().all(|g| g.rows.iter().all(|r| r.uid != 6)),
        "退出结束后被删除的行不应再排进视口"
    );
    assert_eq!(
        groups.iter().map(|g| g.rows.len()).sum::<usize>(),
        3,
        "4 条删 1 条应剩 3 条"
    );
}

/// 纯右滑退场：下方组在整段滑出过程中保持不动（退出行满高占位）；滑出结束那一帧
/// 高度直接塌掉、下方瞬间补位到「这一行被删掉」的最终布局（不跳 item_gap、不播尾动画）。
#[test]
fn exit_collapse_moves_following_groups_smoothly() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let group_y = |motion: &Motion, ms: u64| {
        let node = tree_hook(
            &t,
            Some(&snap),
            opts,
            motion,
            t0 + Duration::from_millis(ms),
        );
        let pl = layout_of(&node, &t);
        find_rect(&pl, id_group(1)).expect("第二组头").y
    };
    let y0 = group_y(&motion, 0);
    assert!((y0 - 145.0).abs() < 0.01, "静止时第二组 y=145，实际 {y0}");

    motion.mark_removed(6, t0);
    // 纯右滑：整段（<180ms）退出行满高占位，下方组保持不动。
    for ms in [30u64, 90, 150, 179] {
        let y = group_y(&motion, ms);
        assert!(
            (y - y0).abs() < 0.01,
            "滑出中下方组不该动：{y0} → {y}（{ms}ms）"
        );
    }
    // 滑出结束那一帧直接塌掉，下方瞬间补位到最终布局；之后不再移动。
    let y180 = group_y(&motion, 180);
    let final_y = group_y(&motion, 200);
    assert!(
        (y180 - final_y).abs() < 0.2,
        "180ms 滑完应已与删除后的最终布局对齐：{y180} vs {final_y}"
    );
}

/// 标准减速曲线：起步软、终点准、全程单调。
/// 旧曲线 easeOutQuart 在 180ms/11 帧里第一帧就走掉 32% 距离（38px 的行一帧跳 12px），
/// 这条第 1 帧只走 ~2%、半程 ~78%，位移摊在整段时间里，收尾也不会「爬帧」。
#[test]
fn ease_standard_is_soft_at_start_and_exact_at_end() {
    assert_eq!(ease_standard(0.0), 0.0);
    assert!((ease_standard(1.0) - 1.0).abs() < 1e-6);
    let first = ease_standard(1.0 / 11.0);
    assert!(first < 0.06, "首帧进度要小（软起步），实际 {first}");
    let mid = ease_standard(0.5);
    assert!((0.72..0.84).contains(&mid), "半程应在 72~84%，实际 {mid}");
    let mut prev = 0.0;
    for i in 0..=200 {
        let v = ease_standard(i as f32 / 200.0);
        assert!(v >= prev - 1e-5, "曲线必须单调：{v} < {prev}");
        prev = v;
    }
    // 半程之后必须一直领先线性（减速段的形状），且不越过 1
    for i in 51..100 {
        let u = i as f32 / 100.0;
        let v = ease_standard(u);
        assert!(v > u && v <= 1.0, "u={u} v={v}");
    }
}

/// 配额挤出的行要跟着塌缩，不能在入场那一帧瞬消——否则下面整列先上跳一格再滑回来
/// （240×300 实测 -38 DIP 抖动；当时的逐帧取证记录未入库）。
#[test]
fn squeezed_row_collapses_so_following_group_does_not_jump() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default(); // per_app = 2
    let mut motion = Motion::new();
    let t0 = Instant::now();
    // 微信 3 条（配额 2 → 只显示 2 条）+ 邮件 1 条
    let before = snap_of(vec![
        item(3, "微信", "wechat", 3000, true),
        item(2, "微信", "wechat", 2000, false),
        item(1, "微信", "wechat", 1000, false),
        item(9, "邮件", "mail", 900, false),
    ]);
    motion.observe(Some(&before), CardState::Normal, t0);
    let groups = build_groups(Some(&before), opts, &motion, t0);
    assert!(
        !motion.adopt_squeezed(&groups, Some(&before), t0),
        "静止首帧不该认领任何退出行"
    );
    let mail_y = |motion: &Motion, snap: &NotifySnapshot, at: Instant| {
        let node = tree_hook(&t, Some(snap), opts, motion, at);
        let pl = layout_of(&node, &t);
        find_rect(&pl, id_group(1)).expect("邮件组头").y
    };
    let y0 = mail_y(&motion, &before, t0);

    // 新通知（id=4）插到最前：配额把 id=2 顶出去
    let at = t0 + Duration::from_millis(200);
    let after = snap_of(vec![
        item(4, "微信", "wechat", 4000, true),
        item(3, "微信", "wechat", 3000, true),
        item(2, "微信", "wechat", 2000, false),
        item(1, "微信", "wechat", 1000, false),
        item(9, "邮件", "mail", 900, false),
    ]);
    motion.observe(Some(&after), CardState::Normal, at);
    let groups = build_groups(Some(&after), opts, &motion, at);
    assert!(
        motion.adopt_squeezed(&groups, Some(&after), at),
        "被配额顶掉的行应被认领成退出行"
    );
    assert!(motion.exiting.contains_key(&2), "被顶掉的是最旧的 id=2");

    // 交换期间（新行 0→38 长、旧行 38→0 塌缩 + 负底边距）组高恒定 → 邮件组一动不动
    for ms in [0u64, 16, 60, 120, 179, 200] {
        let y = mail_y(&motion, &after, at + Duration::from_millis(ms));
        assert!((y - y0).abs() < 0.2, "{ms}ms 时下面那组不该动：{y} vs {y0}");
    }
}

/// 清除全部：每组图标+名字随该组最后一条消息一起右滑，不留在最后才清。
/// 单条删除：组里还有消息 → 组头不动（header_exit=None）。
#[test]
fn group_header_exits_with_its_last_message() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let snap = snap_of(sample_four()); // 微信[6,4] 邮件[3] QQ[1]
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);

    // 单条删除微信第一条（id=6）：微信组仍有 id=4 → 组头不退出
    motion.mark_removed(6, at);
    let groups = build_groups(Some(&snap), opts, &motion, at);
    let wx = groups
        .iter()
        .find(|g| g.key.contains("微信") || g.app == "微信")
        .unwrap();
    assert!(wx.header_exit.is_none(), "组里还有消息，组头不该退出");

    // 清除全部：各组组头退出 t0 = 本组最后一条（错开最晚）的 t0
    motion.mark_cleared(&snap.items, at);
    let groups = build_groups(Some(&snap), opts, &motion, at);
    assert_eq!(groups.len(), 3, "3 组");
    for g in &groups {
        let row_max = g.rows.iter().filter_map(|r| r.exit).max();
        assert_eq!(
            g.header_exit, row_max,
            "组 {} 组头应随最后一条消息退场",
            g.app
        );
        assert!(g.header_exit.is_some());
    }
    // 注意本测试先前已 mark_removed(6) 单删了微信最新那条（t0=at 无错开），mark_cleared
    // 跳过它。自下而上（n=4）：QQ(i=3)→0、邮件(i=2)→60、微信剩下的 id4(i=1)→120。
    // 组头取本组最晚退场那条：QQ=0 最先、邮件=60、微信=120 最后。
    let qq = groups.iter().find(|g| g.app == "QQ").unwrap();
    let d = ms_since(qq.header_exit.unwrap(), at);
    assert!(
        (-1.0..=1.0).contains(&d),
        "QQ 组头（最底）t0≈at+0ms 最先，实际 {d}"
    );
    let mail = groups.iter().find(|g| g.app == "邮件").unwrap();
    let d = ms_since(mail.header_exit.unwrap(), at);
    assert!((59.0..=61.0).contains(&d), "邮件组头 t0≈at+60ms，实际 {d}");
    let wx = groups.iter().find(|g| g.app == "微信").unwrap();
    let wx_hd = wx.header_exit.unwrap();
    assert!(
        (119.0..=121.0).contains(&ms_since(wx_hd, at)),
        "微信组头（最顶，剩 id4）t0≈at+120ms 最后，实际 {:?}",
        ms_since(wx_hd, at)
    );

    // 纯右滑整段：组头满高满透明、只水平平移（无补位尾动画）
    let wx_base = ms_since(wx_hd, at) as u64;
    let wx_mid = header_anim(&t, wx, &motion, at + Duration::from_millis(wx_base + 60));
    assert!(
        wx_mid.dx > 0.0 && wx_mid.dx < t.w,
        "组头应正在右滑：dx={}",
        wx_mid.dx
    );
    assert!(
        (wx_mid.h - 1.0).abs() < 0.01 && (wx_mid.alpha - 1.0).abs() < 1e-5,
        "滑出中组头应满高满透明（不淡出）：h={} a={}",
        wx_mid.h,
        wx_mid.alpha
    );
    // t0+180ms：组头随最后一条一起滑完收掉，dx 到卡宽
    let wx_done = header_anim(&t, wx, &motion, at + Duration::from_millis(wx_base + 180));
    assert!(
        wx_done.h < 0.01 && (wx_done.dx - t.w).abs() < 0.5,
        "最后一条滑完时组头也收完：h={} dx={}",
        wx_done.h,
        wx_done.dx
    );
}

/// 清除错开期内同组来了新消息：组头保持原退场 t0 继续滑，不 dx 瞬移回 0 / 不重新淡入。
#[test]
fn new_message_mid_clear_does_not_flicker_group_header() {
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    let snap = snap_of(sample_four());
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);
    motion.mark_cleared(&snap.items, at);
    let wx_t0 = *motion.group_header_exit.get("aumid:wechat").unwrap();

    // 110ms 后同组（微信）来一条新消息
    let mid = at + Duration::from_millis(110);
    let mut items = snap.items.clone();
    items.insert(0, item(99, "微信", "wechat", 9_000, true));
    motion.observe(Some(&snap_of(items)), CardState::Normal, mid);
    // 组头退场起点不变（Motion 里钉住），不会因新消息重算而闪回
    assert_eq!(
        *motion.group_header_exit.get("aumid:wechat").unwrap(),
        wx_t0
    );
    let groups = build_groups(
        Some(&snap_of(vec![item(99, "微信", "wechat", 9_000, true)])),
        opts,
        &motion,
        mid,
    );
    let wx = groups.iter().find(|g| g.app == "微信").unwrap();
    assert_eq!(wx.header_exit, Some(wx_t0), "同组新消息不该重置组头退场");
    // seen_groups 保住该组 → 不触发组头重新入场（避免重新淡入闪烁）
    assert!(motion.seen_groups.contains("aumid:wechat"));

    // 退场窗过后：记录被清，但该组仍有活动行 → 走 120ms 重新入场（alpha 从 0 淡入），
    // 不是一帧满血复位（透明→满不透明）
    let end = at + Duration::from_millis(400);
    motion.prune(end);
    assert!(!motion.group_header_exit.contains_key("aumid:wechat"));
    assert!(
        motion.group_enter.contains_key("aumid:wechat"),
        "仍存活的组应重新入场淡入"
    );
    let ge = group_enter_alpha(&motion, "aumid:wechat", end);
    assert!(ge < 0.01, "重新入场首帧 alpha 应接近 0（不是满血）：{ge}");
    let ge_later = group_enter_alpha(&motion, "aumid:wechat", end + Duration::from_millis(120));
    assert!(
        (ge_later - 1.0).abs() < 0.01,
        "120ms 后淡入完成：{ge_later}"
    );
}

/// 清除确认：所有行立即 suppress，但按快照顺序错开 60ms 依次右滑；卡框/分割线/抬头不动（AC2/AC4）。
#[test]
fn clear_all_staggers_rows_right_without_moving_chrome() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let snap = snap_of(sample_four()); // 微信 2 + 邮件 1 + QQ 1 = 4 条
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);

    motion.mark_cleared(&snap.items, at);
    let n = snap.items.len();
    for (i, it) in snap.items.iter().enumerate() {
        assert!(motion.exiting.contains_key(&it.id), "id={} 应进退出", it.id);
        assert!(
            motion.suppressed.contains_key(&it.id),
            "id={} 应被抑制",
            it.id
        );
        // 自下而上：i=0（最新/顶）最后 (n-1)×60，i=n-1（最旧/底）最先 0
        let order = n - 1 - i;
        let want = at + Duration::from_secs_f32(order as f32 * CLEAR_STAGGER_MS / 1000.0);
        assert_eq!(
            motion.exiting[&it.id].t0,
            want,
            "第 {i} 行应错开 {}ms（自下而上）",
            order * 60
        );
    }
    // 最底行（i=n-1）t0=now 先滑，最顶行（i=0）t0=+(n-1)×60 最后
    assert_eq!(motion.exiting[&snap.items[n - 1].id].t0, at, "最底行应先滑");
    assert_eq!(
        motion.exiting[&snap.items[0].id].t0,
        at + Duration::from_secs_f32((n - 1) as f32 * CLEAR_STAGGER_MS / 1000.0),
        "最顶行应最后滑"
    );
    // 错开窗口：最后一行 3×60=180ms 起滑，再 180ms 滑完 → 360ms 才停
    assert!(motion.animating(at), "起始应续帧");
    assert!(
        motion.animating(at + Duration::from_millis(300)),
        "错开窗口内应续帧"
    );
    assert!(
        !motion.animating(at + Duration::from_millis(370)),
        "错开全结束应停"
    );

    let cells: [(usize, usize); 4] = [(0, 0), (0, 1), (1, 0), (2, 0)];
    fn measure(
        t: &Tokens,
        snap: &NotifySnapshot,
        opts: Options,
        m: &Motion,
        cells: &[(usize, usize)],
        now: Instant,
    ) -> (Vec<f32>, (Option<f32>, Option<(f32, f32)>)) {
        let node = tree_hook(t, Some(snap), opts, m, now);
        let pl = layout_of(&node, t);
        let rows: Vec<f32> = cells
            .iter()
            .map(|&(g, i)| find_rect(&pl, id_item(g, i)).map(|r| r.h).unwrap_or(0.0))
            .collect();
        let chrome = (
            find_rect(&pl, ID_DIVIDER).map(|r| r.y),
            find_rect(&pl, ID_HEADER).map(|r| (r.y, r.h)),
        );
        (rows, chrome)
    }
    let (_, base_chrome) = measure(&t, &snap, opts, &motion, &cells, at);
    // 头两行（i=0/1）在 0..180ms 各自滑出：整段满高；卡框/分割线/抬头不动
    for ms in [0u64, 45, 90, 135, 179] {
        let (rows, chrome) = measure(
            &t,
            &snap,
            opts,
            &motion,
            &cells,
            at + Duration::from_millis(ms),
        );
        assert!(rows[0] <= t.item_h + 0.5 && rows[1] <= t.item_h + 0.5);
        assert_eq!(chrome, base_chrome, "{ms}ms 卡框/分割线/抬头不该动");
    }
    // 全部错开结束后所有行高归零
    motion.prune(at + Duration::from_millis(400));
    let (rows, _) = measure(
        &t,
        &snap,
        opts,
        &motion,
        &cells,
        at + Duration::from_millis(400),
    );
    assert!(
        rows.iter().all(|&h| h < 0.5),
        "错开结束后所有行应塌完：{rows:?}"
    );
}

/// 单条删除 = 整行全程满高满不透明右滑出卡外，滑完瞬间补位（无收高度尾动画）。
#[test]
fn single_remove_swipes_right_with_following_rows_filling_in() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let snap = snap_of(sample_four());
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);
    // 下面那组（邮件）组头 y 作为「下方补位」的观测点
    fn mail_y(t: &Tokens, snap: &NotifySnapshot, opts: Options, m: &Motion, now: Instant) -> f32 {
        let node = tree_hook(t, Some(snap), opts, m, now);
        let pl = layout_of(&node, t);
        find_rect(&pl, id_group(1)).map(|r| r.y).unwrap_or(0.0)
    }
    let y0 = mail_y(&t, &snap, opts, &motion, at);
    motion.mark_removed(6, at); // 删掉微信第一条（id=6）
    let exit_t0 = motion.exiting[&6].t0;
    fn anim_row(t: &Tokens, exit_t0: Instant, now: Instant) -> RowAnim {
        row_anim(
            t,
            &RowView {
                r: RowRef::Exit(6),
                uid: 6,
                enter: None,
                exit: Some(exit_t0),
                exit_slide: true,
            },
            now,
        )
    }
    let mut prev_dx = -1.0;
    // 整段 [0,180ms)：满高、满不透明，只有 dx 单调右移——没有「收高度补位」段
    for ms in [0u64, 30, 60, 90, 120, 150, 179] {
        let a = anim_row(&t, exit_t0, at + Duration::from_millis(ms));
        assert!(
            (a.h - t.item_h).abs() < 0.01,
            "{ms}ms 行高应满 38（无尾动画），实际 {}",
            a.h
        );
        assert!(
            (a.alpha - 1.0).abs() < 1e-5,
            "{ms}ms 不该淡出，实际 {}",
            a.alpha
        );
        assert!(
            a.dx >= prev_dx - 0.01,
            "{ms}ms dx 不该回退：{} vs {}",
            a.dx,
            prev_dx
        );
        prev_dx = a.dx;
    }
    let end = anim_row(&t, exit_t0, at + Duration::from_millis(180));
    assert!(
        (end.dx - t.w).abs() < 0.5,
        "180ms dx 应到卡片宽：{}",
        end.dx
    );
    assert!(end.h < 0.5, "180ms 滑完直接塌掉（瞬间补位）：{}", end.h);
    assert_eq!(end.alpha, 1.0, "全程不淡出，末帧 alpha 仍为 1");
    // 下方补位：整段滑出过程中邮件组头 y 不动（整行还占着位），滑完瞬间到位
    for ms in [0u64, 30, 90, 150, 179] {
        let y = mail_y(&t, &snap, opts, &motion, at + Duration::from_millis(ms));
        assert!(
            (y - y0).abs() < 0.5,
            "{ms}ms 滑出中下方组不该动：{y} vs {y0}"
        );
    }
    let y_done = mail_y(&t, &snap, opts, &motion, at + Duration::from_millis(180));
    assert!(
        y_done < y0 - 30.0,
        "滑完瞬间下方组上移补位：{y0} → {y_done}"
    );
}

/// 退场期间系统快照还没更新（Windows 异步 ≤1.5s）：行不能闪回；快照清空后 suppress 收敛（AC2）。
#[test]
fn clear_all_survives_stale_snapshot_then_converges_to_empty() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let snap = snap_of(sample_four());
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);
    motion.mark_cleared(&snap.items, at);

    // 500ms 后快照还是旧的：suppress 仍压住 4 条，不能重播入场
    let stale = at + Duration::from_millis(500);
    motion.observe(Some(&snap), CardState::Normal, stale);
    assert_eq!(motion.suppressed.len(), 4, "旧快照里的 4 条仍应被压住");
    assert!(motion.enter.is_empty(), "不能因为旧快照就重播入场");
    let node = tree_hook(&t, Some(&snap), opts, &motion, stale);
    let pl = layout_of(&node, &t);
    assert!(
        find_rect(&pl, id_item(0, 0)).is_none(),
        "旧快照里也不该闪回行"
    );

    // 快照清空 → suppress 收敛 + 空态 160ms
    let empty = snap_of(vec![]);
    let done = at + Duration::from_millis(900);
    motion.observe(Some(&empty), CardState::Empty, done);
    assert!(motion.suppressed.is_empty(), "收敛后 suppress 应清空");
    assert!(motion.animating(done), "空态 160ms 应续帧");
    assert!(!motion.animating(done + Duration::from_millis(160)));
}

/// 清除错开期内到达的新通知按正常入场（A2）：不闪回、不被旧 clear 机制压住。
#[test]
fn new_arrival_during_clear_staggers_enters_normally() {
    let t = Tokens::notify(240.0, 300.0);
    let mut motion = Motion::new();
    let t0 = Instant::now();
    let base = snap_of(sample_four());
    motion.observe(Some(&base), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);
    motion.mark_cleared(&base.items, at);

    // 50ms 后一条新通知到达（旧 4 条仍在 suppress）
    let mid = at + Duration::from_millis(50);
    let with_new = snap_of({
        let mut v = base.items.clone();
        v.insert(0, item(99, "微信", "wechat", 9_000, true));
        v
    });
    motion.observe(Some(&with_new), CardState::Normal, mid);
    assert!(motion.enter.contains_key(&99), "新行应正常入场，不被压住");
    assert!(!motion.suppressed.contains_key(&99));
    let a = row_anim(
        &t,
        &RowView {
            r: RowRef::Snap(0),
            uid: 99,
            enter: Some(mid),
            exit: None,
            exit_slide: false,
        },
        mid,
    );
    assert!(a.h < 0.5, "入场首帧新行高度应接近 0，实际 {}", a.h);
}

/// 独立评审 V1：快照在错开窗口内提前收敛到空时，尾部未起滑的行不能被瞬间抹掉。
#[test]
fn empty_snapshot_mid_stagger_keeps_rendering_until_swipe_finishes() {
    let mut motion = Motion::new();
    let t0 = Instant::now();
    let snap = snap_of(sample_four());
    motion.observe(Some(&snap), CardState::Normal, t0);
    let at = t0 + Duration::from_millis(200);
    motion.mark_cleared(&snap.items, at);
    let empty = snap_of(vec![]);
    // 50ms 后快照就空了（模拟 Windows 异步删除比错开窗口更快）
    let mid = at + Duration::from_millis(50);
    motion.observe(Some(&empty), CardState::Empty, mid);
    // paint 的渲染态 override：原始 display_state 是 Empty，但还有退出行在动 → 暂缓进 Empty
    let state = display_state(Some(&empty));
    assert_eq!(state, CardState::Empty);
    let exit_active = motion
        .exiting
        .values()
        .any(|e| ms_since(mid, e.t0) < EXIT_MS);
    assert!(exit_active, "错开窗内应有退出行在动");
    let render_state = if state == CardState::Empty && exit_active {
        CardState::Normal
    } else {
        state
    };
    assert_eq!(
        render_state,
        CardState::Normal,
        "渲染态应暂缓进 Empty，让尾行滑完"
    );
    // 错开全部结束后：exiting 被 prune 清空 → 正常切空态
    motion.prune(at + Duration::from_millis(400));
    assert!(motion.exiting.is_empty(), "错开结束后退出行应清空");
    let exit_active2 = motion
        .exiting
        .values()
        .any(|e| ms_since(at + Duration::from_millis(400), e.t0) < EXIT_MS);
    assert!(!exit_active2);
    let render_state2 = if CardState::Empty == CardState::Empty && exit_active2 {
        CardState::Normal
    } else {
        CardState::Empty
    };
    assert_eq!(render_state2, CardState::Empty, "退出清空后应允许切 Empty");
}

/// 空快照误调 mark_cleared 不该触发无意义续帧。
#[test]
fn mark_cleared_on_empty_snapshot_is_noop() {
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap_of(vec![])), CardState::Empty, t0);
    motion.mark_cleared(&[], t0);
    assert!(!motion.animating(t0));
    assert!(!motion.animating(t0 + Duration::from_millis(50)));
}

/// suppress 2s 还没收敛 → 撤销抑制、重放一次 180ms 入场。
#[test]
fn suppress_expires_after_two_seconds_and_replays_enter() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    motion.mark_removed(6, t0);
    assert!(motion.suppressed.contains_key(&6));

    // 1s 还没到 2s：仍抑制
    motion.observe(
        Some(&snap),
        CardState::Normal,
        t0 + Duration::from_millis(1000),
    );
    assert!(
        motion.suppressed.contains_key(&6),
        "1s 内快照还没收敛也应继续抑制"
    );

    // 2.1s：撤销抑制并重放入场
    let revert_at = t0 + Duration::from_millis(2100);
    motion.observe(Some(&snap), CardState::Normal, revert_at);
    assert!(!motion.suppressed.contains_key(&6), "2s 后应撤销 suppress");
    assert!(motion.enter.contains_key(&6), "撤销后应重放一次入场");
    assert!(!motion.exiting.contains_key(&6));

    let pl = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, revert_at), &t);
    let start = find_rect(&pl, id_item(0, 0)).expect("重放入场的行");
    assert!(start.h.abs() < 0.01, "重放起点行高应为 0，实际 {}", start.h);
    let pl = layout_of(
        &tree_hook(
            &t,
            Some(&snap),
            opts,
            &motion,
            revert_at + Duration::from_millis(190),
        ),
        &t,
    );
    let end = find_rect(&pl, id_item(0, 0)).expect("重放完成的行");
    assert!((end.h - t.item_h).abs() < 0.01);
}

/// 清除 → 确认：两段两字文字同一 rect 交叉淡化 120ms；两字同宽。
#[test]
fn clear_label_crossfades_two_equal_width_texts() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    assert_eq!(motion.clear_swap_alpha(t0), 0.0);

    motion.set_clear_armed(true, t0);
    assert!(motion.clear_swap_alpha(t0).abs() < 0.001);
    let mid = motion.clear_swap_alpha(t0 + Duration::from_millis(60));
    assert!(
        mid > 0.01 && mid < 0.99,
        "60ms 应在「清除→确认」交叉中，实际 {mid}"
    );
    assert!(motion.animating(t0 + Duration::from_millis(60)));
    let end = motion.clear_swap_alpha(t0 + Duration::from_millis(120));
    assert!((end - 1.0).abs() < 0.001, "120ms 应到确认态，实际 {end}");

    // 回退（3s 到期）也 120ms
    motion.set_clear_armed(false, t0 + Duration::from_millis(300));
    let back = motion.clear_swap_alpha(t0 + Duration::from_millis(360));
    assert!(
        back > 0.01 && back < 0.99,
        "回退 60ms 应在交叉中，实际 {back}"
    );
    let back_end = motion.clear_swap_alpha(t0 + Duration::from_millis(420));
    assert!(back_end.abs() < 0.001);

    // 两字同宽（Fake 度量按字数；真字体里「清除」「确认」也都是两字宽）
    let spec = |s: &str| TextSpec {
        s: s.into(),
        size: t.count_fs,
        line_h: t.count_lh,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: true,
        spacing_em: 0.0,
    };
    let mut fake = Fake;
    let (w_clear, _) = fake.text(&spec("清除"), 0.0);
    let (w_confirm, _) = fake.text(&spec("确认"), 0.0);
    assert!(w_clear > 0.0);
    assert!((w_clear - w_confirm).abs() < 0.01, "两字同宽，换字不挪位");
}

/// hover：120ms 透明度补间，零位移（几何一点不变）。
#[test]
fn hover_tween_fades_in_120ms_without_moving_layout() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let pl0 = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, t0), &t);
    let row0 = find_rect(&pl0, id_item(0, 0)).unwrap();

    motion.update_hover(Some(6), t0);
    assert!(motion.hover_alpha(6, t0).abs() < 0.01);
    let mid = motion.hover_alpha(6, t0 + Duration::from_millis(60));
    assert!(
        mid > 0.01 && mid < 0.99,
        "60ms 应在 hover 淡入中，实际 {mid}"
    );
    assert!((motion.hover_alpha(6, t0 + Duration::from_millis(130)) - 1.0).abs() < 0.01);
    assert!(motion.animating(t0 + Duration::from_millis(60)));

    motion.update_hover(None, t0 + Duration::from_millis(130));
    let out = motion.hover_alpha(6, t0 + Duration::from_millis(190));
    assert!(out > 0.01 && out < 0.99, "移开后应在淡出中，实际 {out}");
    assert!(motion.hover_alpha(6, t0 + Duration::from_millis(300)).abs() < 0.01);
    assert!(!motion.animating(t0 + Duration::from_millis(300)));

    // 零位移：hover 前后行几何完全相同
    let pl1 = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, t0), &t);
    let row1 = find_rect(&pl1, id_item(0, 0)).unwrap();
    assert_eq!(row0, row1);
}

/// 空 / 授权 / 不可用态：内容 160ms 淡入；首次 observe 不淡入。
#[test]
fn state_fade_runs_160ms_only_after_first_observe() {
    let t = Tokens::notify(240.0, 300.0);
    let normal = snap_of(sample_four());
    let empty = snap_of(Vec::new());
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&normal), CardState::Normal, t0);
    motion.observe(
        Some(&empty),
        CardState::Empty,
        t0 + Duration::from_millis(100),
    );
    assert_eq!(motion.state_alpha(t0 + Duration::from_millis(100)), 0.0);
    let mid = motion.state_alpha(t0 + Duration::from_millis(180));
    assert!(mid > 0.01 && mid < 0.99, "80ms 应在淡入中，实际 {mid}");
    assert!((motion.state_alpha(t0 + Duration::from_millis(300)) - 1.0).abs() < 0.001);

    let mut fresh = Motion::new();
    fresh.observe(Some(&empty), CardState::Empty, t0);
    assert_eq!(
        fresh.state_alpha(t0),
        1.0,
        "启动首帧（首次 observe）应直接显示，不淡入"
    );
    // 空态内容节点在（淡入只作用在 ID_STATE / ID_HINT 的文字色上，抬头/分割线不参与）
    let pl = layout_of(
        &tree_hook(&t, Some(&empty), Options::default(), &fresh, t0),
        &t,
    );
    assert!(find_rect(&pl, ID_STATE).is_some(), "空态应有状态文案");
}

/// 滚动条：内容溢出才有；2px；贴视口右侧内缩；滚到底时拇指贴底。
#[test]
fn scrollbar_appears_only_when_content_overflows() {
    let t = Tokens::notify(240.0, 300.0);
    let opts = Options::default();
    let motion = Motion::new();
    let now = Instant::now();

    // 默认样张：不溢出
    let four = snap_of(sample_four());
    let pl = layout_of(&tree_hook(&t, Some(&four), opts, &motion, now), &t);
    let vp = find_rect(&pl, ID_VIEWPORT).unwrap();
    let max4 = max_scroll_px(&t, Some(&four), opts, &motion);
    assert_eq!(max4, 0.0);
    assert!(scrollbar_geometry(rect_of(&vp), t.w, max4, 0.0).is_none());

    // 溢出样张：有滚动条
    let many = snap_of(many_items());
    let pl = layout_of(&tree_hook(&t, Some(&many), opts, &motion, now), &t);
    let vp = find_rect(&pl, ID_VIEWPORT).unwrap();
    let vp_rect = rect_of(&vp);
    let max_many = max_scroll_px(&t, Some(&many), opts, &motion);
    let bar = scrollbar_geometry(vp_rect, t.w, max_many, 0.0).expect("溢出时应有滚动条");
    assert!(
        (bar.track.right - bar.track.left - 2.0).abs() < 0.01,
        "滚动条应为 2px 宽"
    );
    assert!(
        bar.track.left > vp_rect.right,
        "滚动条应在内容右缘之外（浮在卡片右内边距里，不压文字）：bar.left={} vp.right={}",
        bar.track.left,
        vp_rect.right
    );
    assert!(
        bar.track.right <= t.w - 4.0,
        "滚动条离卡片右缘至少留 4px：bar.right={} card.w={}",
        bar.track.right,
        t.w
    );
    assert!(bar.thumb.top >= bar.track.top);
    // 滚到底：拇指贴底
    let bottom = scrollbar_geometry(vp_rect, t.w, max_many, max_many).unwrap();
    assert!((bottom.thumb.bottom - bottom.track.bottom).abs() < 0.01);
    assert!(bottom.thumb.top > bar.thumb.top);
}

/// 命中随滚动偏移：屏幕 y + scroll 才对应布局坐标；视口外一律不命中。
#[test]
fn hit_follows_scroll_offset_and_is_clipped_to_viewport() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(many_items());
    let opts = Options::default();
    let mut motion = Motion::new();
    let t0 = Instant::now();
    motion.observe(Some(&snap), CardState::Normal, t0);
    let max = max_scroll_px(&t, Some(&snap), opts, &motion);
    let step = wheel_step_px(&t);
    motion.jump_scroll(step, max);

    let pl = layout_of(&tree_hook(&t, Some(&snap), opts, &motion, t0), &t);
    let vp = find_rect(&pl, ID_VIEWPORT).expect("视口");
    // 布局里首组头仍在视口顶（滚动是 paint 的 SetTransform，不在布局坐标里）
    let first = find_rect(&pl, id_group(0)).unwrap();
    assert!((first.y - vp.y).abs() < 0.01, "布局坐标不预扣 scroll");
    assert!(
        first.y - step < vp.y,
        "滚动后首组头 y 应在视口上方（屏幕坐标 -scroll）"
    );

    // 找一条「屏幕坐标滚动后完整落在视口里」的行
    let mut target = None;
    'outer: for g in 0..ALL_GROUPS {
        for i in 0..2 {
            if let Some(r) = find_rect(&pl, id_item(g, i)) {
                let screen_y = r.y - step;
                if screen_y >= vp.y + 1.0 && screen_y + r.h <= vp.y + vp.h - 1.0 {
                    target = Some((g, i, r));
                    break 'outer;
                }
            }
        }
    }
    let (g, i, r) = target.expect("滚动后应有完整落在视口内的行");
    let groups = build_groups(Some(&snap), opts, &motion, t0);
    let uid = groups[g].rows[i].uid;
    let aumid = groups[g].aumid.clone();
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            opts,
            &motion,
            r.x + 20.0,
            r.y + r.h / 2.0 - step
        ),
        Some(Hit::Item { id: uid, aumid }),
        "内容坐标 = 屏幕 y + scroll"
    );

    // 屏幕 y 在视口上方：即使内容坐标落在某行里也不命中（视口裁剪对命中同样生效）
    let mut m = Fake;
    assert_eq!(
        hit_at(
            &mut m,
            &t,
            Some(&snap),
            opts,
            &motion,
            r.x + 20.0,
            vp.y - 2.0
        ),
        None,
        "视口外的屏幕坐标不应命中任何行"
    );
}

// ── × 放大 + 自身 hover 动画（2026-11-19）──────────────────────────────

#[test]
fn close_x_is_bigger_without_touching_other_geometry() {
    let t = Tokens::notify(240.0, 300.0);
    // AC1：字号 10→13、列宽 14→18（旧值 0.625r / 0.875r，r=16）
    assert!(t.close_fs >= 12.0, "× 字号应 ≥12px，实得 {}", t.close_fs);
    assert!(t.close_w >= 17.0, "× 命中列宽应 ≥17px，实得 {}", t.close_w);
    assert!(t.close_fs > 0.625 * t.r, "× 必须比旧版大");
    assert!(t.close_w > 0.875 * t.r, "× 命中区必须比旧版大");

    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, Instant::now());
    let pl = layout_of(&node, &t);

    let close = find_rect(&pl, id_item(0, 0) + 3).expect("× 节点");
    assert!(
        (close.w - t.close_w).abs() < 0.01,
        "× 节点宽应等于 close_w，实得 {}",
        close.w
    );
    // AC6：其它子树没被 × 放大波及（行高、正文宽保持原值）
    let row = find_rect(&pl, id_item(0, 0)).unwrap();
    let line = find_rect(&pl, id_item(0, 0) + 2).unwrap();
    assert!((row.h - t.item_h).abs() < 0.5, "行高不应被 × 改动");
    assert!(line.w > 100.0, "正文行不应被 × 挤窄：{}", line.w);
    assert!(close.w < row.w * 0.2, "× 列不应侵占行宽");
}

/// 2026-11-19「正文显示宽一点 / × 底圈别贴整行右缘」：AC2 + AC3。
/// 基线（改前）240×300：pad_l/r=13、item_indent=24、正文 w=159.5、× 右缘=227=行右缘。
#[test]
fn body_wider_and_x_circle_inset_from_row_edge() {
    let t = Tokens::notify(240.0, 300.0);
    // AC2：A、C 各压缩一点（pad 13→10、indent 24→18），× 圆圈保持 18px 不动
    assert!(
        (t.pad_l - 10.0).abs() < 0.01,
        "pad_l 应 10，实得 {}",
        t.pad_l
    );
    assert!(
        (t.pad_r - 10.0).abs() < 0.01,
        "pad_r 应 10，实得 {}",
        t.pad_r
    );
    assert!(
        (t.item_indent - 18.0).abs() < 0.01,
        "item_indent 应 18，实得 {}",
        t.item_indent
    );
    assert!(
        (t.close_w - 18.0).abs() < 0.01,
        "× 圆圈仍应 18px，实得 {}",
        t.close_w
    );
    assert!(
        (t.close_gap_r - 4.0).abs() < 0.01,
        "右缝应 4px，实得 {}",
        t.close_gap_r
    );

    let snap = snap_of(sample_four());
    let motion = Motion::new();
    let node = tree_hook(&t, Some(&snap), Options::default(), &motion, Instant::now());
    let pl = layout_of(&node, &t);
    let row = find_rect(&pl, id_item(0, 0)).unwrap();
    let line = find_rect(&pl, id_item(0, 0) + 2).unwrap();
    let close = find_rect(&pl, id_item(0, 0) + 3).unwrap();

    // AC2：正文净增 ≥5px（159.5 → ≥165），且仍合理不贴边
    assert!(
        (line.w - 167.5).abs() < 0.01,
        "正文应为 167.5px（基线 159.5 + pad 6 + indent 6 − 右缝 4），实得 {}",
        line.w
    );
    // AC3：圆底右缘 = × 节点右缘 = 行右缘 − 4。圆直径 = close_w，
    // paint 以节点中心为圆心，故圆右缘恰为 close.x + close.w。
    let circle_right = close.x + t.close_w;
    assert!(
        (circle_right - (row.x + row.w - t.close_gap_r)).abs() < 0.01,
        "圆底右缘应停在整个 hover 行右缘内侧 4px：circle_right={} row_right={}",
        circle_right,
        row.x + row.w
    );
    assert!(
        (close.x + close.w - circle_right).abs() < 0.01,
        "× 命中节点应完整包住圆底（右缘对齐）"
    );
}

#[test]
fn close_hover_tween_follows_120ms_ease_out_quart() {
    let t = Tokens::notify(240.0, 300.0);
    let t0 = Instant::now();
    let mut motion = Motion::new();
    let uid = 42;
    assert!(
        (motion.close_hover_alpha(uid, t0)).abs() < 0.001,
        "初始应为 0"
    );

    motion.update_close_hover(Some(uid), t0);
    let mid = motion.close_hover_alpha(uid, t0 + Duration::from_millis(HOVER_MS as u64 / 2));
    assert!(mid > 0.5 && mid < 1.0, "中点进度应在 (0.5,1)，实得 {mid}");
    let full = motion.close_hover_alpha(uid, t0 + Duration::from_millis(HOVER_MS as u64));
    assert!((full - 1.0).abs() < 0.001, "120ms 应到 1，实得 {full}");
    // AC3：字号放大 ≥1.2×（10→13 → 13→16.25）
    assert!(1.0 + CLOSE_HOVER_SCALE >= 1.2);
    assert!(t.close_fs * (1.0 + CLOSE_HOVER_SCALE) >= t.close_fs * 1.2);

    motion.update_close_hover(None, t0 + Duration::from_millis(HOVER_MS as u64));
    let back = motion.close_hover_alpha(uid, t0 + Duration::from_millis(2 * HOVER_MS as u64));
    assert!(back < 0.001, "移出后 120ms 应回 0，实得 {back}");
    let end = t0 + Duration::from_millis(2 * HOVER_MS as u64);
    motion.prune(end);
    assert!(motion.close_hover.is_empty(), "prune 应清掉结束的补间");
}

#[test]
fn close_hover_participates_in_frame_scheduling() {
    let now = Instant::now();
    let mut motion = Motion::new();
    motion.update_close_hover(Some(7), now);
    assert!(motion.animating(now), "补间期间应继续出帧");
    let later = now + Duration::from_millis(HOVER_MS as u64);
    motion.update_close_hover(None, later);
    assert!(motion.animating(later), "退场补间期间仍应出帧");
    let end = now + Duration::from_millis(2 * HOVER_MS as u64);
    motion.prune(end);
    assert!(motion.close_hover.is_empty());
    assert!(!motion.animating(end), "补间结束后不应继续出帧");
}

#[test]
fn close_hover_hit_only_when_mouse_is_over_the_x() {
    let t = Tokens::notify(240.0, 300.0);
    let snap = snap_of(sample_four());
    let opts = Options::default();
    let now = Instant::now();
    let motion = Motion::new();
    let node = tree_hook(&t, Some(&snap), opts, &motion, now);
    let pl = layout_of(&node, &t);
    let groups = build_groups(Some(&snap), opts, &motion, now);
    let row = find_rect(&pl, id_item(0, 0)).unwrap();
    let close = find_rect(&pl, id_item(0, 0) + 3).unwrap();
    let uid = groups[0].rows[0].uid;

    let on_x = (close.x + close.w / 2.0, close.y + close.h / 2.0);
    assert_eq!(hovered_close_uid(&pl, &groups, Some(on_x), 0.0), Some(uid));
    // 同一行左侧正文处：行 hover 命中，但 × 自身不命中
    let on_text = (row.x + 20.0, row.y + row.h / 2.0);
    assert_eq!(hovered_close_uid(&pl, &groups, Some(on_text), 0.0), None);
    assert_eq!(
        hovered_close_uid(&pl, &groups, Some((on_x.0, -5.0)), 0.0),
        None
    );
    assert_eq!(hovered_close_uid(&pl, &groups, None, 0.0), None);
    // 滚动口径：内容坐标 = 屏幕 y + scroll；整行 hover 用同一套反算
    let scrolled = on_x.1 - 20.0;
    assert_eq!(
        hovered_close_uid(&pl, &groups, Some((on_x.0, scrolled)), 20.0),
        Some(uid),
        "滚动后仍应按 屏幕y+scroll 命中同一行的 ×"
    );
}
