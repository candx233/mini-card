//! 形状探针：把 B3 的图元各画一个，落成帧缓冲供**逐像素断言**（不靠肉眼）。
//!
//! 版面固定（240×240，等价测试图）：
//! ① 环：圆心 (60,60) r=40、线宽 6、扫 75%（12 点起顺时针）→ 3/4 圈，左上方缺口
//! ② 勾：起点 (120,140)、缩放 4、画到 60%（round cap）
//! ③ 实心圆角矩形：(20,140)-(100,200)、r=12
//! ④ 裁剪：右缘 100 的裁剪盒里画一条超宽文字，右侧越界部分必须没画出来

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::core::Result;

use minicard_draw::paint::{
    fill_rect, fill_round, pop_clip, push_clip, set_color, stroke_path,
};
use minicard_draw::path::Path;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;

const WHITE: D2D1_COLOR_F = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

/// 第八张测试图：通知卡（240×180，03 按应用分组；写死一组假数据）。
/// 透明底出图用于逐像素对照；真机玻璃截图由 live 路径验证。
pub fn notify_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::notify::{self, Tokens};
    use minicard_core::notify::{NotifyAccess, NotifyItem, NotifySnapshot};

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mk = |id: u32, app: &str, aumid: &str, title: &str, body: &str, ago_ms: u64, unread: bool| NotifyItem {
        id,
        app: app.into(),
        aumid: aumid.into(),
        title: title.into(),
        body: body.into(),
        created_ms: now_ms.saturating_sub(ago_ms),
        unread,
    };
    // 与设计稿同一组假数据，应用换成带真实图标的（画图 2 / 计算器 1 / QQ 1），文案仍是假的
    let mut items = vec![
        mk(1006, "画图", "Microsoft.Paint_8wekyb3d8bbwe!App", "新画布已保存", "未命名.png · 1080×1080", 30_000, true),
        mk(1005, "计算器", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", "计算历史已同步", "上次结果 1,024", 3 * 60_000, true),
        mk(1004, "画图", "Microsoft.Paint_8wekyb3d8bbwe!App", "图层已合并", "海报.psd · 12 个图层", 12 * 60_000, false),
        mk(1003, "QQ", "QQ", "设计组", "新卡片稿发群里了，看下", 28 * 60_000, false),
    ];
    // 2026-11-29「单独一个应用多条消息 + 展开」取证：MC_NOTIFY_MULTI=1 让「画图」有 4 条
    // （超过 per_app=2 的配额 → 组尾出现「展开全部 4 条」）
    if std::env::var("MC_NOTIFY_MULTI").is_ok() {
        items.insert(
            1,
            mk(1007, "画图", "Microsoft.Paint_8wekyb3d8bbwe!App", "裁剪已应用", "海报.psd · 2400×1600", 60_000, true),
        );
        items.insert(
            2,
            mk(1008, "画图", "Microsoft.Paint_8wekyb3d8bbwe!App", "导出完成", "海报.png · 4.2 MB", 90_000, false),
        );
    }
    // 中英混排标题取证（2026-12-07 用户反馈）：真实 QQ 邮箱通知的 title 是
    // 「新邮件来自 Xiaomi Corporation <noreply@...>」这种「中文 + 拉丁」混排，
    // `MC_NOTIFY_MAIL=1` 用真实文案替换第一条，专门看混排字面/字重是否一致。
    if std::env::var("MC_NOTIFY_MAIL").is_ok() {
        items[0].app = "QQ".into();
        items[0].title = "新邮件来自 Xiaomi Corporation <noreply@notice.xiaomi.com>".into();
        items[0].body =
            "MI Fitness - Copy of personal data Hi there! The copy of your personal data stored in MI Fitness is ready."
                .into();
    }
    // N3 取证：MC_NOTIFY_MANY=1 造 6 个应用、每应用 2 条，用来看分页/滚轮
    if std::env::var("MC_NOTIFY_MANY").is_ok() {
        items.clear();
        let apps = [
            ("画图", "Microsoft.Paint_8wekyb3d8bbwe!App"),
            ("计算器", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            ("QQ", "QQ"),
            ("记事本", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            ("截图工具", "Microsoft.ScreenSketch_8wekyb3d8bbwe!App"),
            ("文件资源管理器", "Microsoft.Windows.Explorer"),
        ];
        for (gi, (app, aumid)) in apps.iter().enumerate() {
            for j in 0..2u32 {
                items.push(mk(
                    2000 + gi as u32 * 10 + j,
                    app,
                    aumid,
                    &format!("{app} 通知 {}", j + 1),
                    "这是一条用于分页取证的假正文，长度足够触发省略号",
                    (gi as u64 * 10 + j as u64) * 60_000,
                    j == 0,
                ));
            }
        }
    }
    // 连续滚动取证（2026-11-09 起是像素滚动，不再有「页」）：
    // MC_NOTIFY_SCROLL_PX=76 直接跳到 1 格位置（不播补间），用来截「滚到中间」的样张。
    let scroll_px: f32 = std::env::var("MC_NOTIFY_SCROLL_PX")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let mut snap = NotifySnapshot {
        access: NotifyAccess::Allowed,
        items,
        at_ms: now_ms,
    };
    // D3/D5 取证：MC_NOTIFY_STATE=empty|auth|unavailable|disabled 画四态，默认 normal
    let state = std::env::var("MC_NOTIFY_STATE").unwrap_or_default();
    match state.as_str() {
        "empty" => snap.items.clear(),
        "auth" => snap.access = NotifyAccess::Denied,
        "unavailable" => snap.access = NotifyAccess::Unavailable,
        _ => {}
    }
    let t = Tokens::notify(w, h);
    let opts = notify::Options::default();
    let snap_opt = if state == "disabled" { None } else { Some(&snap) };
    let now = std::time::Instant::now();
    let state_kind = notify::display_state(snap_opt);
    let mut motion = notify::Motion::new();
    motion.observe(snap_opt, state_kind, now);
    // 展开取证：MC_NOTIFY_EXPANDED=1 → 先把第一组「展开全部 N 条」，截展开后的样子
    // （切换时刻放在 400ms 前：新行要跑完 180ms 入场才有高度，否则这一帧还是 0 高）
    if std::env::var("MC_NOTIFY_EXPANDED").is_ok() {
        if let Some(first) =
            notify::group_items_limit(&snap.items, notify::ALL_GROUPS, notify::ALL_ROWS, opts.per_app)
                .first()
        {
            let key = first.key.clone();
            motion.toggle_group(
                &key,
                &snap.items,
                opts.per_app,
                now - std::time::Duration::from_millis(400),
            );
        }
    }
    let max = notify::max_scroll_px(&t, snap_opt, opts, &motion);
    motion.jump_scroll(scroll_px, max);
    if debug_layout {
        let tree = notify::tree_hook(&t, snap_opt, opts, &motion, now);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        notify::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: r={:.2} pad={:.2}/{:.2}/{:.2}/{:.2} header={:.2} group_gh={:.2} item_h={:.2} body_fs={:.2} viewport={:.2} content={:.2} scroll_max={:.2}",
            t.r, t.pad_t, t.pad_r, t.pad_b, t.pad_l, t.header_lh, t.group_gh, t.item_h, t.body_fs,
            notify::viewport_height(&t),
            notify::content_height(&t, snap_opt, opts, &motion.expanded),
            max
        );
    }
    let icons = if state == "disabled" {
        std::collections::HashMap::new()
    } else {
        crate::live::notify_icon_map(g, &snap)
    };
    notify::paint(g, te, pal, &t, snap_opt, &icons, opts, &mut motion, now, None)}

/// D7 真数据冒烟：起 NotifyService 读一次 Windows 通知中心，按卡面同一套 paint 出图。
/// 只打印 access/条数/布局，不打印正文；用于确认「数据层 → 卡面」整链路不崩。
pub fn notify_live_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::notify::{self, Tokens};
    use minicard_core::notify::NotifyService;

    let svc = NotifyService::spawn();
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let snap = svc.snapshot();
    let groups = notify::group_items(
        &snap.items,
        notify::MAX_GROUPS,
        notify::MAX_ROWS,
    );
    minicard_shell::mlog!(
        "notify-live: access={:?} items={} unread={} groups={} group_rows={:?} at={}",
        snap.access,
        snap.items.len(),
        snap.unread_count(),
        groups.len(),
        groups.iter().map(|g| g.items.len()).collect::<Vec<_>>(),
        snap.at_ms
    );
    let t = Tokens::notify(w, h);
    let opts = minicard_cards::notify::Options::default();
    let now = std::time::Instant::now();
    let state_kind = notify::display_state(Some(&snap));
    let mut motion = notify::Motion::new();
    motion.observe(Some(&snap), state_kind, now);
    if debug_layout {
        let tree = notify::tree_hook(&t, Some(&snap), opts, &motion, now);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        notify::dump_layout(&placed, 0);
    }
    let icons = crate::live::notify_icon_map(g, &snap);
    notify::paint(g, te, pal, &t, Some(&snap), &icons, opts, &mut motion, now, None)
}

pub fn shapes(g: &Gfx, te: &TextEngine, w: f32, h: f32) -> Result<()> {
    unsafe {
        g.begin()?;
        g.push_clip()?;

        set_color(g, WHITE)?;

        // ① 环：12 点起顺时针 270°
        let ring = Path::ring_arc(60.0, 60.0, 40.0, 0.75);
        stroke_path(g, &ring, 6.0, true)?;

        // ② 待办勾：画到 60%（dashoffset 等价）
        let check = Path::check_mark(120.0, 140.0, 4.0, 0.6);
        stroke_path(g, &check, 4.0, true)?;

        // ③ 实心圆角矩形
        fill_round(
            g,
            D2D_RECT_F { left: 20.0, top: 140.0, right: 100.0, bottom: 200.0 },
            12.0,
        )?;

        // ④ 裁剪：盒右缘 100，文字自然宽远超它
        let _ = h;
        let clip = D2D_RECT_F { left: 0.0, top: 210.0, right: 100.0, bottom: 240.0 };
        push_clip(g, clip);
        set_color(g, WHITE)?;
        let fmt = te.format_cached(20.0, 24.0, 0)?;
        let lay = te.layout_cached(0, &fmt, "ABCDEFGHIJKLMNOP", 400.0, 24.0, false)?;
        g.d2d.DrawTextLayout(
            minicard_shell::gfx::Vector2 { X: 0.0, Y: 212.0 },
            &lay,
            &g.brush,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
        pop_clip(g);

        let _ = w;
        g.pop_clip();
        g.end()?;
    }
    Ok(())
}

/// 第二张测试图：渐变（线性/径向）+ 组不透明度 + 形状阴影。
///
/// 版面（240×240）：
/// ① 线性渐变 135°：(8,8)-(112,112)，黑→白
/// ② 径向渐变：圆心 (180,60) r=50，白→透明
/// ③ 组不透明度：两个白方块在 opacity=0.5 的层里重叠
/// ④ 阴影：白圆角矩形 (150,150)-(220,200) r=10，dy=6 / blur=8 / 黑 34%
pub fn shapes2(g: &Gfx, _te: &TextEngine, _w: f32, _h: f32) -> Result<()> {
    use minicard_draw::gradient::{self, Grad, Stop};

    g.begin()?;
    g.push_clip()?;

        // ① 线性渐变：黑 → 白，135°（左上到右下）
        let rect = D2D_RECT_F { left: 8.0, top: 8.0, right: 112.0, bottom: 112.0 };
        let (grad, stops) = gradient::linear_two(
            135.0,
            rect,
            D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 },
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
        );
        gradient::fill_round(g, rect, 10.0, &grad, &stops)?;

        // ② 径向渐变：白 → 透明
        let rg = Grad::Radial(gradient::Radial {
            cx: 180.0,
            cy: 60.0,
            rx: 50.0,
            ry: 50.0,
            fx: 0.0,
            fy: 0.0,
        });
        let rs = [
            Stop { pos: 0.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } },
            Stop { pos: 1.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.0 } },
        ];
        gradient::fill_round(
            g,
            D2D_RECT_F { left: 130.0, top: 10.0, right: 230.0, bottom: 110.0 },
            0.0,
            &rg,
            &rs,
        )?;

        // ③ 组不透明度 0.5：两块重叠白方
        {
            let _layer = minicard_draw::paint::push_opacity(g, 0.5)?;
            set_color(g, WHITE)?;
            fill_round(
                g,
                D2D_RECT_F { left: 20.0, top: 140.0, right: 90.0, bottom: 200.0 },
                0.0,
            )?;
            fill_round(
                g,
                D2D_RECT_F { left: 60.0, top: 170.0, right: 130.0, bottom: 230.0 },
                0.0,
            )?;
        }

        // ④ 阴影 + 白圆角矩形盖在影子上
        let spec = minicard_draw::shadow::Spec {
            w: 70.0,
            h: 50.0,
            radius: 10.0,
            spread: 0.0,
            blur: 8.0,
            dx: 0.0,
            dy: 6.0,
        };
        minicard_draw::paint::draw_shadow(
            g,
            &spec,
            (150.0, 150.0),
            D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.34 },
        )?;
        set_color(g, WHITE)?;
        fill_round(
            g,
            D2D_RECT_F { left: 150.0, top: 150.0, right: 220.0, bottom: 200.0 },
            10.0,
        )?;

    g.pop_clip();
    g.end()?;
    Ok(())
}

/// 第三张测试图：文字三态（省略号 / 裁剪 / 中文省略号）+ 抗锯齿取色。
///
/// 版面（240×240，全部 16px / 行高 18.4）：
/// - A y=16  · 省略号 · 拉丁 26 字母，盒宽 100（x 10..110）
/// - B y=60  · 裁剪   · 同一段文字，布局宽 200（自然宽），裁到 x 10..110
/// - C y=104 · 省略号 · 中文「迷你卡片测试歌名很长很长」，盒宽 100
/// - D y=148 · 抗锯齿 · 单个 `H`，用来抽查边缘像素是不是灰阶（R=G=B）
pub fn text_sheet(g: &Gfx, te: &TextEngine, _w: f32, _h: f32) -> Result<()> {
    use minicard_draw::text::Mode;

    const SIZE: f32 = 16.0;
    const LH: f32 = 18.4;
    const LONG: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";

    g.begin()?;
    g.push_clip()?;
    set_color(g, WHITE)?;

    let draw = |fmt_mode: Mode, text: &str, box_w: f32, x: f32, y: f32, tabular: bool| -> Result<()> {
        let fmt = te.format_mode(SIZE, LH, 0, fmt_mode)?;
        let lay = te.layout_mode(0, &fmt, text, box_w, LH, tabular, fmt_mode)?;
        unsafe {
            g.d2d.DrawTextLayout(
                minicard_shell::gfx::Vector2 { X: x, Y: y },
                &lay,
                &g.brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
        Ok(())
    };

    // A：省略号
    draw(Mode::Ellipsis, LONG, 100.0, 10.0, 16.0, false)?;
    // B：裁剪（布局宽 200 = 自然宽，裁到 110）
    {
        minicard_draw::paint::push_clip(
            g,
            D2D_RECT_F { left: 10.0, top: 56.0, right: 110.0, bottom: 82.0 },
        );
        draw(Mode::Clip, LONG, 200.0, 10.0, 60.0, false)?;
        minicard_draw::paint::pop_clip(g);
    }
    // C：中文省略号
    draw(Mode::Ellipsis, "迷你卡片测试歌名很长很长", 100.0, 10.0, 104.0, false)?;
    // D：抗锯齿抽查
    draw(Mode::Clip, "H", 40.0, 10.0, 148.0, false)?;

    g.pop_clip();
    g.end()?;
    Ok(())
}

/// 文字栅格 A/B 样张（2026-12-06，文字架构验收用）。
///
/// 固定版面（360×360，dpi 96）：按真实卡片的字号/字重画 10 行中英文与数字，
/// 供 `{DWrite, FT} × {1×, 2×}` 四组 dump 做同口径度量（墨量 / 边缘宽度 / 阶梯 / 杂点）。
///
/// **必须走 `minicard_draw::text::draw_text`**（不是直接 `DrawTextLayout`），否则
/// FreeType 栅格不生效，四组会全部变成 DWrite。
pub fn text_specimen(g: &Gfx, te: &TextEngine, _w: f32, _h: f32) -> Result<()> {
    use minicard_draw::layout::TextSpec;
    use minicard_draw::text::{draw_text, Mode};

    // (文字, 字号, 行高, 字重, y)
    const ROWS: &[(&str, f32, f32, u16, f32)] = &[
        ("开机自动启动 登录 Windows", 16.0, 20.0, 400, 10.0),
        ("当前温度 24°C 湿度 62%", 15.0, 18.0, 400, 36.0),
        ("周一 周二 周三 27 GB / 466 GB", 13.0, 16.0, 400, 62.0),
        ("迷你卡片测试歌名很长很长", 11.0, 13.0, 400, 86.0),
        ("开机自动启动 桌面卡片层级", 15.0, 18.0, 700, 104.0),
        ("12:34", 72.0, 74.0, 700, 128.0),
        ("24", 68.0, 70.0, 400, 210.0),
        ("翻片加龘 迷你卡片", 17.0, 20.0, 400, 286.0),
        ("卡片层级 桌面卡片显示在哪一层", 14.5, 17.0, 400, 312.0),
        ("10 31 20 07:30 25:00", 12.0, 14.0, 400, 336.0),
        // 卡片库 tile 标题真实字号/字重（600 → 雅黑 Bold）：「盘」顶上那一撇在
        // 小字号 hinting 下容易被栅格化吞掉，固定进样张做回归（见 2026-12-06 反馈）。
        ("磁盘容量 磁盘容量 加", 13.5, 20.0, 600, 356.0),
    ];

    g.begin()?;
    g.push_clip()?;
    for (s, size, line, weight, y) in ROWS {
        let mut spec = TextSpec::new(*s, *size, *line);
        spec.weight = *weight;
        // 白字 / 透明底：alpha 通道即覆盖率，度量脚本按固定背景合成后与 Chromium 参考同口径
        draw_text(g, &spec, 16.0, *y, 360.0, *line, Mode::Clip, WHITE, te)?;
    }
    g.pop_clip();
    g.end()?;
    Ok(())
}

/// 主界面同款「浅底深字」文字探针（360×220）：把卡片库/设置页最常见的
/// 字号、字重、颜色放在白底上，专门看深字 LUT 分支有没有吃掉细笔画。
///
/// 和 `text-specimen` 的区别：后者是白字透明底（轻字压深底，LUT 的 `c=0` 分支）；
/// 主界面浅色页是深字压浅底（`c=1` 分支），两者在小字上的观感并不等价。
pub fn text_ui(g: &Gfx, te: &TextEngine, _w: f32, _h: f32) -> Result<()> {
    use minicard_draw::color::srgb8;
    use minicard_draw::layout::TextSpec;
    use minicard_draw::text::{draw_text, Mode};

    // (文字, 字号, 行高, 字重, y, 颜色)
    const ROWS: &[(&str, f32, f32, u16, f32, (u8, u8, u8))] = &[
        ("磁盘容量", 13.5, 20.0, 600, 16.0, (31, 35, 41)),
        ("各盘已用一目了然", 12.0, 16.0, 400, 40.0, (90, 97, 107)),
        ("卡片库", 18.0, 24.0, 600, 66.0, (31, 35, 41)),
        ("九种桌面卡片 · 已添加 8 张", 14.5, 18.0, 400, 94.0, (90, 97, 107)),
        ("开机自动启动 桌面卡片层级", 13.0, 17.0, 400, 120.0, (57, 65, 77)),
        ("翻片加龘 迷你卡片", 17.0, 21.0, 400, 144.0, (31, 35, 41)),
        ("磁盘容量 磁盘容量 加 盘", 13.5, 20.0, 600, 172.0, (31, 35, 41)),
        ("玻璃 / 卡片明暗 / 强调色", 15.0, 20.0, 700, 196.0, (31, 35, 41)),
        ("固定后拖动不会移动它", 13.5, 20.0, 500, 220.0, (79, 88, 101)),
        ("固定后拖动不会移动 Dock", 13.5, 20.0, 500, 244.0, (79, 88, 101)),
        ("固定后拖动不会移动它", 14.0, 20.0, 500, 268.0, (79, 88, 101)),
        ("固定后拖动不会移动它", 15.0, 20.0, 500, 292.0, (79, 88, 101)),
        ("位置", 18.0, 26.0, 700, 316.0, (28, 32, 39)),
        ("位置", 20.0, 28.0, 700, 344.0, (28, 32, 39)),
        ("位置", 22.0, 30.0, 700, 372.0, (28, 32, 39)),
    ];

    g.begin()?;
    g.push_clip()?;
    set_color(g, srgb8(247, 248, 250))?;
    fill_rect(
        g,
        D2D_RECT_F { left: 0.0, top: 0.0, right: 360.0, bottom: 420.0 },
    )?;
    for (s, size, line, weight, y, (r, gg, b)) in ROWS {
        let mut spec = TextSpec::new(*s, *size, *line);
        spec.weight = *weight;
        draw_text(g, &spec, 20.0, *y, 320.0, *line, Mode::Clip, srgb8(*r, *gg, *b), te)?;
    }
    g.pop_clip();
    g.end()?;
    Ok(())
}


///
/// 版面（240×240）：把 `--cover` 给的图按 `object-fit:cover` 铺到 (20,20)-(220,220)、圆角 40。
/// 测试图是 64×64 的四象限（红/绿/蓝/黄），所以取样点能同时验「解码对不对」与「圆角真裁了」。
pub fn image_sheet(g: &Gfx, cover: &std::path::Path) -> Result<()> {
    use minicard_draw::image;

    let img = image::decode_file(cover)?;
    let bmp = image::bitmap(g, &img)?;
    let dst = D2D_RECT_F { left: 20.0, top: 20.0, right: 220.0, bottom: 220.0 };
    let src = image::cover_src(&img, dst.right - dst.left, dst.bottom - dst.top);

    g.begin()?;
    g.push_clip()?;
    image::draw_round(g, &bmp, src, dst, 40.0)?;
    g.pop_clip();
    g.end()?;
    Ok(())
}

/// 第五张测试图（连拍）：运动中的字形 / 旋转 / 亚像素条。
///
/// 版面（240×240）：
/// ① 封面 (20,8)-(110,98) 每帧转 0.1 rad —— 目视用（圆角遮罩跟着转的穿帮在这里看）
/// ② 白长条 中心 (175,50)、120×18，每帧转 0.1 rad（放在右上角，测量窗里不混别的元素） —— **数值用**：长条的朝向由协方差主轴量，
///    比「彩色象限质心」稳（质心会被方形框的裁切偏差带跑）
/// ③ 文字「运动中的字形」每帧右移 2px（y 110..136）
/// ④ 圆角条 (10,200) 宽 20 + 0.37px/帧
pub fn motion(
    g: &Gfx,
    te: &TextEngine,
    cover: Option<&std::path::Path>,
    frame: u32,
) -> Result<()> {
    use minicard_draw::image;
    use minicard_shell::gfx::Matrix3x2;

    let f = frame as f32;
    g.begin()?;
    g.push_clip()?;

    // ① 旋转封面（圆角遮罩与位图同一变换）
    if let Some(p) = cover {
        if let Ok(img) = image::decode_file(p) {
            let bmp = image::bitmap(g, &img)?;
            let dst = D2D_RECT_F { left: 10.0, top: 8.0, right: 90.0, bottom: 88.0 };
            let src = image::cover_src(&img, dst.right - dst.left, dst.bottom - dst.top);
            image::draw_round_rotated(g, &bmp, src, dst, 18.0, f * 0.1)?;
        }
    }

    // ② 旋转白长条（数值判据用）
    set_color(g, WHITE)?;
    unsafe {
        let mut old = Matrix3x2::default();
        g.d2d.GetTransform(&mut old);
        let m = minicard_draw::paint::rotation_rad(f * 0.1, 175.0, 50.0) * old;
        g.d2d.SetTransform(&m);
    }
    fill_round(
        g,
        D2D_RECT_F { left: 115.0, top: 41.0, right: 235.0, bottom: 59.0 },
        9.0,
    )?;
    unsafe {
        let mut old = Matrix3x2::default();
        g.d2d.GetTransform(&mut old);
        // 复位回上面的基准（begin 之后是单位阵）
        g.d2d.SetTransform(&Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        });
        let _ = old;
    }

    // ③ 平移文字
    let fmt = te.format_mode(20.0, 23.0, 0, minicard_draw::text::Mode::Clip)?;
    let lay = te.layout_mode(0, &fmt, "运动中的字形", 200.0, 23.0, false, minicard_draw::text::Mode::Clip)?;
    unsafe {
        g.d2d.DrawTextLayout(
            minicard_shell::gfx::Vector2 { X: 10.0 + f * 2.0, Y: 110.0 },
            &lay,
            &g.brush,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }

    // ④ 亚像素条
    let w = 20.0 + f * 0.37;
    fill_round(
        g,
        D2D_RECT_F { left: 10.0, top: 200.0, right: 10.0 + w, bottom: 210.0 },
        5.0,
    )?;

    g.pop_clip();
    g.end()?;
    Ok(())
}

/// 第六张测试图：磁盘卡（240×180、5 盘、FIXED_SCALE 档）。
///
/// 固定数值沿用已删除的旧 WebView 版浏览器参考的 SNAP（参考脚本与快照未入库），
/// 用于和当时无头 Edge 渲出的 WebView2 版（已删除）逐像素对比。
pub fn disks_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
) -> Result<()> {
    use minicard_cards::disks::{self, Disk, Tokens};

    // C3 对表用：MC_DISKS_N=1|3|4|5 裁到对应盘数（默认 5，与历史基线一致）
    let n = std::env::var("MC_DISKS_N").ok().and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(5).clamp(1, 5);
    let list: Vec<Disk> = vec![
        Disk { name: "C:".into(), used: 300_000_000_000, total: 500_000_000_000 },
        Disk { name: "D:".into(), used: 420_000_000_000, total: 500_000_000_000 },
        Disk { name: "E:".into(), used: 120_000_000_000, total: 400_000_000_000 },
        Disk { name: "F:".into(), used: 60_000_000_000, total: 300_000_000_000 },
        Disk { name: "G:".into(), used: 190_000_000_000, total: 200_000_000_000 },
    ].into_iter().take(n).collect();
    let t = Tokens::disks(240.0, 180.0, list.len());
    if debug_layout {
        let tree = disks::tree_hook(&t, &list);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        disks::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: r={:.2} pad_lr={:.2} pad_tb={:.2} rows_gap={:.2} rows_pb={:.3} row_gap={:.2} row_pt={:.3} badge_mt={:.3} dbody_gap={:.3} fs={:.3} lh={:.4} bar_h={:.2}",
            t.r, t.pad_lr, t.pad_tb, t.rows_gap, t.rows_pb, t.row_gap, t.row_pt, t.badge_mt, t.dbody_gap, t.fs, t.line_h, t.bar_h
        );
    }
    disks::paint(g, te, pal, &t, &list, None, true, false)
}

/// 第七张测试图：时钟卡（240×120，静止态；日期取固定串以便与已删除的旧 WebView 版浏览器对比）。
/// `glass` 传入时画真实玻璃底（真机 1× 对照窗用），None = 透明底（离屏逐像素对照用）。
pub fn clock_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    use minicard_cards::clock::{self, Clock, Tokens};

    let t = Tokens::clock(240.0, 120.0);
    let mut c = Clock::new();
    c.snap(14, 26);
    let date = "2026年10月31日 周六";
    // 农历走真换算（原来是写死的字符串）
    let lunar = minicard_cards::lunar::lunar_text(2026, 10, 31).unwrap_or_default();
    if debug_layout {
        let tree = clock::tree_hook(&t, &date, &lunar);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        clock::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: r={:.3} pad_lr={:.3} pad_tb={:.3} gap={:.3} body_pb={:.3} date_mt={:.3} time_fs={:.3} time_lh={:.3} date_fs={:.3} date_lh={:.3}",
            t.r, t.pad_lr, t.pad_tb, t.gap, t.body_pb, t.date_mt, t.time_fs, t.time_lh, t.date_fs, t.date_lh
        );
    }
    clock::paint(g, te, pal, &t, &c, &date, &lunar, std::time::Instant::now(), glass)
}

/// 滚动中途的一帧：从 14:26 跳到 14:27，并把时间轴拨到滚动开始后 120ms。
pub fn clock_roll(g: &Gfx, te: &TextEngine, pal: &minicard_draw::color::Palette, roll_ms: u64) -> Result<()> {
    use minicard_cards::clock::{self, Clock, Tokens};
    use std::time::{Duration, Instant};

    let t = Tokens::clock(240.0, 120.0);
    let now = Instant::now();
    let mut c = Clock::new();
    c.snap(14, 26);
    c.set(14, 27, now - Duration::from_millis(roll_ms));
    clock::paint(g, te, pal, &t, &c, "2026年10月31日 周六", "农历九月廿二", now, None)
}

/// 第八张测试图：网络卡（120×120，上 1.2MB/s、下 8.4MB/s —— 与参考桩同值）。
pub fn net_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
) -> Result<()> {
    use minicard_cards::net::{self, NetState, Tokens};
    use std::time::Instant;

    let (fa, fd) = te.font_box();
    let t = Tokens::net(120.0, 120.0, fa, fd);
    let now = Instant::now();
    let st = NetState::new(1_258_291.0, 8_807_038.0, now);
    if debug_layout {
        let (un, uu) = net::fmt_rate(st.up.value(now));
        let (dn, du) = net::fmt_rate(st.down.value(now));
        minicard_shell::mlog!("net 值：{} {} / {} {}", un, uu, dn, du);
        let tree = net::tree_hook(&t, &un, uu, &dn, du);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        net::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: r={:.3} pad_lr={:.3} arrow_w={:.3} arrow_fs={:.3} arrow_lh={:.3} arrow_shift={:.3} val_fs={:.3} unit_fs={:.3}",
            t.r, t.pad_lr, t.arrow_w, t.arrow_fs, t.arrow_lh, t.arrow_shift, t.val_fs, t.unit_fs
        );
    }
    net::paint(g, te, pal, &t, &st, now, None)
}

/// 第九张测试图：番茄钟（120×120）。`run_ms > 0` 时进运行态并停在剩余 `run_ms`。
pub fn pomo_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    run_ms: u64,
) -> Result<()> {
    use minicard_cards::pomo::{self, Pomo, PomoMode, Tokens};
    use std::time::{Duration, Instant};

    let t = Tokens::pomo(120.0, 120.0);
    let now = Instant::now();
    let mut p = Pomo::new();
    if run_ms > 0 {
        p.mode = PomoMode::Run;
        p.end_at = Some(now + Duration::from_millis(run_ms));
        p.shown = p.mmss(now);
    }
    if debug_layout {
        let mode = p.eff_mode(now);
        minicard_shell::mlog!("pomo 模式={:?} dur={} 剩余={}ms 进度={:.1}%",
            mode, p.dur, run_ms, p.pct(now));
        let tree = pomo::tree_hook(&t, &p, mode, now);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        pomo::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: pad={:.3} gap_set={:.3} head={:.3} phase_fs={:.3} hero_gap={:.3} flank={:.3} num_fs={:.3} bar_h={:.3} btn_h={:.3}",
            t.pad, t.gap_set, t.head_min_h, t.phase_fs, t.hero_gap, t.flank_w, t.num_fs, t.bar_h, t.btn_h
        );
    }
    pomo::paint_static(g, te, pal, &t, &p, now)
}

/// 第十张测试图：待办卡（240×120），6 项 2 完成 → 显示 3 行 + 「还有 3 项」。
pub fn todo_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
) -> Result<()> {
    use minicard_cards::todo::{self, Item, Tokens};
    use std::time::Instant;

    let t = Tokens::todo(240.0, 120.0);
    let items = vec![
        Item::new("改完自绘九张卡", false),
        Item::new("跑一遍像素对表", false),
        Item::new("把勾选动画录下来", true),
        Item::new("整理施工单", false),
        Item::new("给用户过一遍", true),
        Item::new("提交并打 tag", false),
    ];
    let now = Instant::now();
    if debug_layout {
        minicard_shell::mlog!("todo 项={} 显示={:?}", items.len(), todo::shown(&items));
        let tree = todo::tree_hook(&t, &items);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        todo::dump_layout(&placed, 0);
        minicard_shell::mlog!(
            "tokens: pad_v={:.2} pad_h={:.2} row_h={:.2} gap={:.2} ck={:.2} text_fs={:.2}",
            t.pad_v, t.pad_h, t.row_h, t.row_gap, t.ck_d, t.text_fs
        );
    }
    todo::paint(g, te, pal, &t, &items, now, None)
}

/// 第十一张测试图：天气卡（默认 320×240 设计基准；`--w/--h` 可出真机档 240×180）。
///
/// 试值不重编：`MC_WX_DAY` / `MC_WX_SUN` 乘在「三日日期字号」与「当前天气大图标边长」上
/// （只对探针生效，产品路径不读环境变量）。用途是同一份二进制出多档尺寸做挑图。
pub fn weather_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::weather::{Day, Tokens, Weather};

    let mut t = Tokens::weather(w, h);
    let mul = |k: &str| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| *v > 0.0)
    };
    if let Some(m) = mul("MC_WX_DAY") {
        t.day_fs *= m;
        t.day_lh *= m;
    }
    if let Some(m) = mul("MC_WX_SUN") {
        t.sun_sz *= m;
    }
    // 三日高低温字号（2026-11-26 布局整理时用来 A/B「只下移图标 / 再放大高低温」两档）
    if let Some(m) = mul("MC_WX_T") {
        t.t_fs *= m;
    }
    // 2026-11-26 二改：三日图标边长与底行字号（A/B 挑图用，产品路径不读）
    if let Some(m) = mul("MC_WX_ICON") {
        t.day_ic *= m;
    }
    if let Some(m) = mul("MC_WX_AIR") {
        t.air_fs *= m;
        t.air_lh *= m;
    }
    let w = Weather {
        city: "杭州".into(),
        temp: Some(24.4),
        code: 2,
        air: Some("良".into()),
        aqi: Some(42.0),
        humidity: Some(62),
        empty: false,
        error: false,
        days: vec![
            Day { label: "今天".into(), hi: Some(26.2), lo: Some(18.4), code: 2 },
            Day { label: "明天".into(), hi: Some(23.1), lo: Some(17.2), code: 61 },
            Day { label: "后天".into(), hi: Some(21.3), lo: Some(16.1), code: 3 },
        ],
    };
    if debug_layout {
        let tree = minicard_cards::weather::tree_hook(&t, &w);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        minicard_cards::weather::dump_layout(&placed, 0);
    }
    minicard_cards::weather::paint(g, te, pal, &t, &w, None)
}

/// 第十二张测试图：音乐卡（240×120）。
pub fn music_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
) -> Result<()> {
    use minicard_cards::music::{Music, Tokens};

    let t = Tokens::music(240.0, 120.0);
    // 取证钩子（只影响 `--probe music` 出图）：MC_MUSIC_POS / MC_MUSIC_DUR 覆盖进度，
    // 用来在低进度档（原「小条戳出轨道」缺陷区，填充宽 < 条高）出图做 A/B。
    let num = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
    let m = Music {
        title: "River Flows in You".into(),
        artist: "Yiruma".into(),
        playing: true,
        position_ms: num("MC_MUSIC_POS").unwrap_or(83_000),
        duration_ms: num("MC_MUSIC_DUR").unwrap_or(221_000),
    };
    if debug_layout {
        let tree = minicard_cards::music::tree_hook(&t, &m);
        let mut mm: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut mm);
        minicard_cards::music::dump_layout(&placed, 0);
    }
    minicard_cards::music::paint(g, te, pal, &t, &m, None, None, None)
}

/// 第十三张测试图：日历卡（240×180）。
/// 默认固定 2026-10（1 号周四，31 天 → 5 行），今天是 31 号；
/// `MC_CAL_DATE=YYYY-MM-DD` 可换日期取证（如 `MC_CAL_DATE=2026-11-09` 验寒衣节）。
/// `w/h` = 卡片尺寸（验证 token 随根字号缩放）；`MC_CAL_HOLIDAY_DY` 可覆写节日底边补偿做 A/B。
pub fn calendar_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    debug_layout: bool,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::calendar::{self, Calendar, Tokens};

    let (y, m, d) = std::env::var("MC_CAL_DATE")
        .ok()
        .and_then(|s| {
            let mut it = s.split(['-', '/']).filter_map(|v| v.parse::<i32>().ok());
            let (y, m, d) = (it.next()?, it.next()?, it.next()?);
            (1..=12).contains(&m).then_some((y, m as u32, d as u32))
        })
        .unwrap_or((2026, 10, 31));
    let mut t = Tokens::cal(w, h);
    // 取证钩子（只影响 --probe 出图，live 走 Tokens 默认值）：
    //   MC_CAL_CHIP_W / MC_CAL_CHIP_H  今日块边长
    //   MC_CAL_DAY_FS                   日号字号
    //   MC_CAL_DAY_TRACK                日号字距（em）
    if let Ok(v) = std::env::var("MC_CAL_CHIP_W") {
        if let Ok(v) = v.parse::<f32>() {
            if v > 0.0 {
                t.chip_w = v;
            }
        }
    }
    if let Ok(v) = std::env::var("MC_CAL_CHIP_H") {
        if let Ok(v) = v.parse::<f32>() {
            if v > 0.0 {
                t.chip_h = v;
            }
        }
    }
    if let Ok(v) = std::env::var("MC_CAL_DAY_FS") {
        if let Ok(v) = v.parse::<f32>() {
            if v > 0.0 {
                t.day_fs = v;
            }
        }
    }
    if let Ok(v) = std::env::var("MC_CAL_DAY_TRACK") {
        if let Ok(v) = v.parse::<f32>() {
            t.day_track = v;
        }
    }
    // 节日底边补偿 A/B（只影响 --probe 出图；live 走 Tokens 默认值）
    if let Ok(v) = std::env::var("MC_CAL_HOLIDAY_DY") {
        if let Ok(v) = v.parse::<f32>() {
            t.holiday_dy = v;
        }
    }
    let days = calendar::days_in_month_of(y, m);
    let wd1 = calendar::weekday(y, m, 1);
    let mut c = Calendar::build(y, m, wd1, days, d);
    c.holiday = calendar::holiday(y, m, d);
    if debug_layout {
        minicard_shell::mlog!("cal {y}-{m}-{d} 网格 {} 格", c.cells.len());
        let tree = minicard_cards::calendar::tree_hook(&t, &c);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tree, (t.w, t.h), &mut m);
        minicard_cards::calendar::dump_layout(&placed, 0);
    }
    minicard_cards::calendar::paint(g, te, pal, &t, &c, None)
}


/// 封面翻转探针：两张纯色封面（红/绿），按 `--roll-ms` 当作翻转进度（0..460ms）出图。
/// 用来验证「转出 → 换图 → 转回」的横向压扁曲线，不依赖真有歌在放。
pub fn music_flip(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    ms: u64,
) -> Result<()> {
    use minicard_cards::music::{CoverFlip, Music, Tokens};

    let t = Tokens::music(240.0, 120.0);
    let m = Music {
        title: "River Flows in You".into(),
        artist: "Yiruma".into(),
        playing: true,
        position_ms: 83_000,
        duration_ms: 221_000,
    };
    let mk = |src: [u8; 3]| -> Result<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1> {
        let mut bgra = Vec::with_capacity(100 * 100 * 4);
        for y in 0..100u32 {
            for x in 0..100u32 {
                // 圆角 12 烘进 alpha（和 live 里 cover_src 同一口径）
                let inside = {
                    let (cx, cy, r) = if x < 12 && y < 12 {
                        (12.0, 12.0, 12.0)
                    } else if x >= 88 && y < 12 {
                        (88.0, 12.0, 12.0)
                    } else if x < 12 && y >= 88 {
                        (12.0, 88.0, 12.0)
                    } else if x >= 88 && y >= 88 {
                        (88.0, 88.0, 12.0)
                    } else {
                        (50.0, 50.0, 0.0)
                    };
                    let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                    r == 0.0 || dx * dx + dy * dy <= r * r + 0.5
                };
                let a = if inside { 255u8 } else { 0 };
                let p = |c: u8| ((c as u32 * a as u32) / 255) as u8;
                bgra.extend_from_slice(&[p(src[2]), p(src[1]), p(src[0]), a]);
            }
        }
        g.bitmap_from_bgra(&bgra, 100, 100)
    };
    let red = mk([200, 40, 40])?;
    let green = mk([40, 190, 60])?;
    let flip = CoverFlip {
        age: ms as f32 / 1000.0,
        dir: 1.0,
        old: Some(&red),
        new: Some(&green),
    };
    minicard_cards::music::paint(g, te, pal, &t, &m, None, Some(&green), Some(&flip))
}


/// Dock 自绘探针：按 config 的 [dock] 画一条静态条（真图标 + 分组线 + 运行点）。
/// 尺寸用 `--w/--h` 指定，应当等于 `Dock::bar_width()` × (`bar_height()+28`)。
pub fn dock_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
) -> Result<()> {
    dock_sheet_at(g, te, pal, None)
}

/// Dock 通知动效逐帧样张（配 `--dump-seq`）：新消息到达那一下的编排——
/// 角标弹出 → 铃铛摆动 → 到达提醒从图标上方长大。t = frame / 60 秒。
pub fn dock_motion_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    frame: u32,
) -> Result<()> {
    dock_sheet_at(g, te, pal, Some(frame))
}

fn dock_sheet_at(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    frame: Option<u32>,
) -> Result<()> {
    use minicard_cards::dock::{self, Tokens};

    let cfg = minicard_core::config::Config::load();
    let d = cfg.dock.clone();
    let t = Tokens::dock(&d);

    // 图标：%APPDATA%\mini-card\icons\<fnv1a(小写反斜杠路径)>.png
    let mut bitmaps: Vec<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>> = Vec::new();
    // 验收用：MC_DOCK_NOICONS=1 强制所有条目取不到图标 → 看首字母色块兜底
    let no_icons = std::env::var("MC_DOCK_NOICONS").is_ok();
    for it in &d.items {
        if no_icons {
            bitmaps.push(None);
            continue;
        }
        let path = icon_cache_path(it);
        match path.and_then(|p| minicard_draw::image::decode_file(&p).ok()) {
            Some(img) => match minicard_draw::image::bitmap(g, &minicard_draw::image::downscale(&img, 96)) {
                Ok(b) => bitmaps.push(Some(b)),
                Err(_) => bitmaps.push(None),
            },
            None => bitmaps.push(None),
        }
    }
    let running = vec![false; d.items.len()];
    let refs: Vec<Option<&windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>> =
        bitmaps.iter().map(|o| o.as_ref()).collect();
    let geo = t.geo(&d, None, 0.0);
    // 通知融合取证：`MC_DOCK_NOTIFY_DEMO=1|hover|active` 画铃铛角标 + 到达提醒；
    // 动效探针（`--probe dock-motion`）自带同一套假数据，再按帧给动效值。
    let demo = std::env::var("MC_DOCK_NOTIFY_DEMO")
        .ok()
        .or_else(|| frame.map(|_| "motion".to_string()));
    let mut badges = vec![0usize; d.items.len()];
    if demo.is_some() {
        for (i, c) in [(11usize, 2usize), (12, 1), (0, 1)] {
            if let Some(b) = badges.get_mut(i) {
                *b = c;
            }
        }
    }
    // 动效值：到达那一下的编排（角标 easeOutBack 弹出 / 铃铛阻尼摆动 / ticker 长大）
    let (bell_rot, badge_k, ticker_a) = match frame {
        Some(f) => {
            let t = f as f32 / 60.0;
            (
                minicard_cards::dock::bell_ring_deg(t),
                minicard_cards::dock::badge_pop_scale(
                    (t / minicard_cards::dock::BADGE_POP_S).clamp(0.0, 1.0),
                ),
                1.0 - (-t / 0.06).exp(),
            )
        }
        None => (0.0, 1.0, 1.0),
    };
    let badge_kv: Vec<f32> = badges
        .iter()
        .map(|c| if *c > 0 { badge_k } else { 1.0 })
        .collect();
    let unread: usize = if demo.is_some() { 5 } else { 0 };
    let demo_ticker = demo.as_ref().map(|_| {
        use minicard_cards::dock::Ticker;
        Ticker {
            meta: "微信 · 刚刚",
            title: "文件传输助手",
            body: "周报.pdf 已收到，共 2 个文件",
            icon: bitmaps.get(11).and_then(|o| o.as_ref()),
            cx: geo.cx.get(11).copied().unwrap_or(t.w / 2.0),
            alpha: ticker_a,
        }
    });
    let notify_draw = minicard_cards::dock::NotifyDraw {
        badges: &badges,
        badge_k: &badge_kv,
        unread,
        bell_k: 1.0,
        bell_rot,
        bell_badge_k: badge_k,
        bell_hover: demo.as_deref() == Some("hover"),
        bell_active: demo.as_deref() == Some("active"),
        ticker: demo_ticker,
    };
    // MC_DOCK_INSERT=<i>：画一条外部拖放的落点线（验 OLE 拖入的落点效果，不用真鼠标）
    let drag = std::env::var("MC_DOCK_INSERT")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .map(|i| dock::DragDraw {
            from: usize::MAX,
            x: 0.0,
            insert: i,
        });
    dock::paint(
        g,
        te,
        pal,
        &t,
        &d,
        &geo,
        &refs,
        &running,
        None,
        None,
        drag.as_ref(),
        demo.as_ref().map(|_| &notify_draw),
        // E2 探针占位：固定中性值画状态格（不读真实采样，截图可复现）
        Some(&minicard_cards::dock::SysDraw {
            volume: Some(0.6),
            muted: false,
            net: &minicard_core::sysstatus::NetState::Wifi { ssid: None },
            power: &minicard_core::sysstatus::PowerState {
                has_battery: Some(true),
                percent: Some(72),
                charging: false,
                plugged: false,
            },
            hover: None,
            audio_active: false,
            net_active: false,
            bat_active: false,
        }),
    )
}

/// 面板弹入逐帧样张（配 `--dump-seq`）：360×460 的通知面板按 60fps 跑一遍打开动画
/// （0.80 → 1.0 缩放 + 淡入），用来核对「从铃铛处长大」的几何与透明度。
pub fn notify_pop_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    frame: u32,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::notify::{self, Tokens};
    use minicard_core::notify::{NotifyAccess, NotifyItem, NotifySnapshot};

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let item = |id: u32,
                app: &str,
                aumid: &str,
                title: &str,
                body: &str,
                ago: u64,
                unread: bool| NotifyItem {
        id,
        app: app.into(),
        aumid: aumid.into(),
        title: title.into(),
        body: body.into(),
        created_ms: now_ms.saturating_sub(ago),
        unread,
    };
    let snap = NotifySnapshot {
        access: NotifyAccess::Allowed,
        items: vec![
            item(1006, "QQ", "QQ", "设计组", "新卡片稿发群里了，看下", 30_000, true),
            item(1005, "微信", "WeChat", "李四：会议改到 3 点", "记得带电脑 · 会议室 B203", 3 * 60_000, true),
            item(1004, "微信", "WeChat", "周报.pdf 已收到", "共 2 个文件", 26 * 60_000, false),
        ],
        at_ms: now_ms,
    };
    let t = Tokens::notify(w, h);
    let (pop_scale, pop_alpha) = crate::live::panel_pop_seq(frame);
    let icons: std::collections::HashMap<String, ID2D1Bitmap1> = std::collections::HashMap::new();
    let opts = notify::Options {
        // 与 Dock 面板同一层 12% 压底：样张要看的就是「浮在壁纸上」那股对比度
        scrim: 0.12,
        pop_scale,
        pop_alpha,
        ..Default::default()
    };
    // Motion 必须跨帧保留：每帧新建会把「行入场」重置成 0，内容永远淡不进来
    static POP_MOTION: std::sync::OnceLock<std::sync::Mutex<notify::Motion>> =
        std::sync::OnceLock::new();
    let mut motion = POP_MOTION
        .get_or_init(|| std::sync::Mutex::new(notify::Motion::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    notify::paint(
        g,
        te,
        pal,
        &t,
        Some(&snap),
        &icons,
        opts,
        &mut motion,
        std::time::Instant::now(),
        None,
    )
}

/// 与 `src-tauri/src/dock.rs::ensure_icon` 同一套缓存命名（FNV-1a over 规范化路径）
fn icon_cache_path(it: &minicard_core::config::DockItem) -> Option<std::path::PathBuf> {
    if !it.icon.is_empty() {
        let p = std::path::PathBuf::from(&it.icon);
        if p.exists() {
            return Some(p);
        }
    }
    // 内置回收站不是磁盘文件/网址：取系统回收站图标（空桶/满桶随当前状态），与 live 同源
    if it.is_recycle_bin() {
        return minicard_core::recycle::ensure_icon(minicard_core::recycle::is_full());
    }
    if it.path.trim().is_empty() || it.path.starts_with("http") {
        return None;
    }
    let norm = it
        .path
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let p = base.join("mini-card").join("icons").join(format!("{h:016x}.png"));
    if p.exists() {
        Some(p)
    } else {
        None
    }
}


/// 日历翻月动效探针：把 `flip_t0` 往前挪 `ms`，画一帧（0 = 刚点下、320 = 收尾）。
/// 验收判据：网格整体相对静止态横向位移 = 64·(1−easeOutQuart(u))，
/// 透明度 = 0.35+0.65e（u = ms/320；头部滚动是另一条 200ms 曲线，本探针不驱动 roll）。
pub fn cal_flip(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    ms: u64,
) -> Result<()> {
    use minicard_cards::calendar::{self, Calendar};

    // 固定内容：2026-11，1 号周日（周一起始 offset=6），30 天
    let mut c = Calendar::build(2026, 11, 0, 30, 1);
    c.flip(1);
    // 头部滚动也一起驱动（真实点击时 flip 与 roll_header 同时起跑）：
    // 旧标题/节日用 2026-10；同一 `ms` 进度下能同时验「页横滑」与「头部上下滚」。
    c.roll_header("2026年10月".to_string(), String::new(), 1);
    let t0 = std::time::Instant::now() - std::time::Duration::from_millis(ms);
    c.flip_t0 = Some(t0);
    c.roll_t0 = Some(t0);

    let t = calendar::Tokens::cal(240.0, 180.0);
    calendar::paint(g, te, pal, &t, &c, None)
}

/// 自绘右键菜单出图（`--probe menu` / `--probe menu-hover`）
///
/// 0.1.6 P0-5 起菜单绘制在共享 crate `minicard-menu` 里（bin 不再自己实现一套），
/// 这里直接调它的纯绘制入口；盒子仍是 208×108（3 项 × 32 + 上下 6，0.1.5 基线）。
pub fn menu_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    hover: Option<usize>,
) -> Result<()> {
    let items = vec![
        minicard_menu::Item { label: "打开所在文件夹".into(), danger: false, disabled: false },
        minicard_menu::Item { label: "从 Dock 移除".into(), danger: true, disabled: false },
        minicard_menu::Item { label: "在此前加分隔线".into(), danger: false, disabled: false },
    ];
    // 先铺一层假壁纸（渐变），好看清圆角与描边
    unsafe {
        g.begin()?;
        let full = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 260.0,
            bottom: 160.0,
        };
        minicard_draw::paint::set_color(
            g,
            windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                r: 0.36,
                g: 0.42,
                b: 0.52,
                a: 1.0,
            },
        )?;
        g.d2d.FillRectangle(&full, &g.brush);
        g.end()?;
    }
    minicard_menu::paint_sheet(g, te, pal, &items, hover, 208.0, 108.0)
}

// ── 通知卡动效探针：合成时间轴 + `--dump-seq` 逐帧落盘 ────────────────────
//
// `--probe notify` 只出**一道**静止样张；这条把「事件 → 动效」摊成一串**确定性帧**：
// 第 n 帧的 `now = t0 + n × frame_ms`，与墙钟无关（动效求值本来就全走 `Instant`），
// 所以同一份代码每次出同一组帧，可以逐帧抠像素、算进度，不靠录屏也不受机器负载影响。
//
// 用法（240×300、2× 超采样、60fps 合成时间轴）：
//   minicard-bin.exe --probe notify-motion --w 240 --h 300 --ss 2 ^
//     --dump-seq target\notify-motion\arrive --exit-after 2200
//
// 环境变量：
//   MC_NOTIFY_MOTION    arrive | arrive-group | remove | scroll | state | clear | hover（默认 arrive）
//                       hover = 数据不变，只靠 MC_NOTIFY_HOVER 注入鼠标点，拍 × hover 补间
//   MC_NOTIFY_FRAME_MS  每帧步长（默认 1000/60 ≈ 16.667）
//   MC_NOTIFY_PRE_MS    事件发生的合成时刻（默认 200；此前都是静止帧，用来当基线）

struct NMotion {
    scenario: String,
    t0: std::time::Instant,
    frame_ms: f32,
    at_ms: f32,
    fired: bool,
    motion: minicard_cards::notify::Motion,
    before: minicard_core::notify::NotifySnapshot,
    after: minicard_core::notify::NotifySnapshot,
    remove_id: u32,
}

static NMOTION: std::sync::Mutex<Option<NMotion>> = std::sync::Mutex::new(None);

/// 固定样张（2 组 3 条）：微信 2 条 + 邮件 1 条，与 `--probe notify` 同口径。
fn nm_base(now_ms: u64) -> Vec<minicard_core::notify::NotifyItem> {
    use minicard_core::notify::NotifyItem;
    let mk = |id: u32, app: &str, aumid: &str, title: &str, body: &str, ago_ms: u64, unread: bool| NotifyItem {
        id,
        app: app.into(),
        aumid: aumid.into(),
        title: title.into(),
        body: body.into(),
        created_ms: now_ms.saturating_sub(ago_ms),
        unread,
    };
    vec![
        mk(1101, "微信", "WeChat", "张三：晚上一起吃饭吗？", "在吗？在吗？在吗？", 90_000, true),
        mk(1102, "微信", "WeChat", "设计组", "新卡片稿发群里了，看下", 3 * 60_000, false),
        mk(1201, "邮件", "Mail", "GitHub", "新的 issue 需要处理 · repos…", 12 * 60_000, false),
    ]
}

/// 溢出样张（6 组 × 2 条 = 12 条）：用来拍连续滚动。
fn nm_many(now_ms: u64) -> Vec<minicard_core::notify::NotifyItem> {
    use minicard_core::notify::NotifyItem;
    let apps = [
        ("微信", "WeChat"),
        ("邮件", "Mail"),
        ("QQ", "QQ"),
        ("记事本", "Notepad"),
        ("截图工具", "ScreenSketch"),
        ("资源管理器", "Explorer"),
    ];
    let mut out = Vec::new();
    for (g, (app, aumid)) in apps.iter().enumerate() {
        for j in 0..2u32 {
            out.push(NotifyItem {
                id: 3000 + g as u32 * 10 + j,
                app: (*app).into(),
                aumid: (*aumid).into(),
                title: format!("{app} 通知 {}", j + 1),
                body: "这是一条用于动效取证的假正文，长度足够触发省略号".into(),
                created_ms: now_ms.saturating_sub((g as u64 * 10 + j as u64) * 60_000),
                unread: j == 0,
            });
        }
    }
    out
}

impl NMotion {
    fn new() -> Self {
        use minicard_core::notify::{NotifyAccess, NotifySnapshot};
        let scenario = std::env::var("MC_NOTIFY_MOTION").unwrap_or_else(|_| "arrive".into());
        let frame_ms: f32 = std::env::var("MC_NOTIFY_FRAME_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1000.0 / 60.0);
        let at_ms: f32 = std::env::var("MC_NOTIFY_PRE_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(200.0);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let mut before = nm_base(now_ms);
        let mut after = before.clone();
        let mut remove_id = 0u32;
        match scenario.as_str() {
            "arrive" => after.insert(
                0,
                minicard_core::notify::NotifyItem {
                    id: 1100,
                    app: "微信".into(),
                    aumid: "WeChat".into(),
                    title: "李四：会议改到 3 点".into(),
                    body: "记得带电脑 · 会议室 B203".into(),
                    created_ms: now_ms,
                    unread: true,
                },
            ),
            "arrive-group" => after.insert(
                0,
                minicard_core::notify::NotifyItem {
                    id: 1301,
                    app: "设计组".into(),
                    aumid: "Designer".into(),
                    title: "刘一：卡片稿 v3 已上传".into(),
                    body: "下次评审前看一遍".into(),
                    created_ms: now_ms,
                    unread: true,
                },
            ),
            "remove" => {
                remove_id = 1101;
                after.retain(|i| i.id != 1101);
            }
            "scroll" => {
                before = nm_many(now_ms);
                after = before.clone();
            }
            "state" => after.clear(),
            "clear" => {}
            "hover" => {
                // 数据完全不变：× 的 hover 补间由 paint 按 g.hover 自行推进。
                // 配 MC_NOTIFY_HOVER="x,y"（卡内逻辑坐标）使用。
            }
            "clear-all" => {
                // 快照故意保持原样：真机上 Windows 异步删除 ≤1.5s 才收敛，
                // 用旧快照验证 suppress 压住 + 本地塌缩不会闪回。
                after = before.clone();
            }
            other => {
                minicard_shell::mlog!("MC_NOTIFY_MOTION={other} 不认识，按 arrive 出图");
                after.insert(
                    0,
                    minicard_core::notify::NotifyItem {
                        id: 1100,
                        app: "微信".into(),
                        aumid: "WeChat".into(),
                        title: "李四：会议改到 3 点".into(),
                        body: "记得带电脑 · 会议室 B203".into(),
                        created_ms: now_ms,
                        unread: true,
                    },
                );
            }
        }
        minicard_shell::mlog!(
            "notify-motion: scenario={} frame_ms={:.2} at={:.0}ms items {}→{}",
            scenario,
            frame_ms,
            at_ms,
            before.len(),
            after.len()
        );
        let at = now_ms + at_ms as u64;
        Self {
            scenario,
            t0: std::time::Instant::now(),
            frame_ms,
            at_ms,
            fired: false,
            motion: minicard_cards::notify::Motion::new(),
            before: NotifySnapshot { access: NotifyAccess::Allowed, items: before, at_ms: now_ms },
            after: NotifySnapshot { access: NotifyAccess::Allowed, items: after, at_ms: at },
            remove_id,
        }
    }
}

/// 通知卡动效探针：每调一次画一帧（配 `--dump-seq` 就是逐帧序列）。
pub fn notify_motion_sheet(
    g: &Gfx,
    te: &TextEngine,
    pal: &minicard_draw::color::Palette,
    frame: u32,
    w: f32,
    h: f32,
) -> Result<()> {
    use minicard_cards::notify::{self, Tokens};

    let mut guard = NMOTION.lock().unwrap_or_else(|e| e.into_inner());
    let tl = guard.get_or_insert_with(NMotion::new);
    let now = tl.t0 + std::time::Duration::from_secs_f64(frame as f64 * tl.frame_ms as f64 / 1000.0);
    let t_ms = frame as f32 * tl.frame_ms;
    let t = Tokens::notify(w, h);
    // clear：事件帧才切到 armed（第一次点「清除」）；
    // clear-all：事件前 armed（用户已确认），事件帧回落到「清除」并触发整列退场。
    let armed = (tl.scenario == "clear" && tl.fired)
        || (tl.scenario == "clear-all" && t_ms < tl.at_ms);
    let opts = notify::Options { clear_armed: armed, ..Default::default() };

    if !tl.fired && t_ms >= tl.at_ms {
        tl.fired = true;
        match tl.scenario.as_str() {
            "remove" => tl.motion.mark_removed(tl.remove_id, now),
            "clear-all" => tl.motion.mark_cleared(&tl.after.items, now),
            "scroll" => {
                let max = notify::max_scroll_px(&t, Some(&tl.after), opts, &tl.motion);
                tl.motion.scroll_by(notify::wheel_step_px(&t), max, now);
            }
            _ => {}
        }
    }

    let snap = if t_ms >= tl.at_ms { &tl.after } else { &tl.before };
    let icons: std::collections::HashMap<String, ID2D1Bitmap1> = std::collections::HashMap::new();
    let out = notify::paint(g, te, pal, &t, Some(snap), &icons, opts, &mut tl.motion, now, None);
    // 取证钩子：MC_NOTIFY_DUMP_FRAME=13 时把这一帧的布局树打进日志（核对组头/行高）
    if std::env::var("MC_NOTIFY_DUMP_FRAME")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        == Some(frame)
    {
        let tr = notify::tree_hook(&t, Some(snap), opts, &tl.motion, now);
        let mut m: &TextEngine = te;
        let placed = minicard_draw::layout::layout(&tr, (t.w, t.h), &mut m);
        notify::dump_layout(&placed, 0);
    }
    out
}
