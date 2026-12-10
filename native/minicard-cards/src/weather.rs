//! 天气卡：`web/card.html` 的 `.card-weather` / `.w-*` 搬到 D2D（320×240 基准）。
//!
//! 三块：城市 + 大温度 + 当前图标（左右分置）· 三日预报（三列，上下各一条 1px 分隔线）·
//! 底行空气质量 / 湿度。图标是 `card.html` 里那 7 个 WMO 小图，路径原文搬过来走
//! `Path::svg`（含 SVG 端点式圆弧的换算），不是切图。

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows_numerics::Vector2;

use minicard_draw::color::Palette;
use minicard_draw::layout::{layout, Align, Dim, Dir, Justify, Node, Placed, TextSpec};
use minicard_draw::paint::{fill_rect, fill_round, set_color, stroke_path, stroke_round};
use minicard_draw::path::Path;
use minicard_draw::text::{Mode as TextMode, TextEngine};
use minicard_shell::gfx::Gfx;

/// 文字基线的整像素落位：Chrome 把基线**向下取整**、D2D/DWrite 是四舍五入 —— 基线小数部分
/// ≥0.5 的行自绘整体低 1px。把绘制 y 预挪 `floor(b) − round(b)` 后两边落到同一行。
fn snap_text_y(te: &TextEngine, spec: &TextSpec, y: f32) -> f32 {
    let b = y + te.ascent_of(spec);
    y + (b.floor() - b.round())
}

#[derive(Clone, Debug)]
pub struct Day {
    pub label: String,
    pub hi: Option<f32>,
    pub lo: Option<f32>,
    pub code: u8,
}

#[derive(Clone, Debug)]
pub struct Weather {
    pub city: String,
    pub temp: Option<f32>,
    pub code: u8,
    pub days: Vec<Day>,
    pub air: Option<String>,
    /// 空气质量指数 AQI（2026-11-29 用户「空气质量换成空气良 + 数值」）；None = 没取到
    pub aqi: Option<f64>,
    pub humidity: Option<i32>,
    /// 还没拿到快照（浏览器口径：整卡「等待数据…」）
    pub empty: bool,
    /// 快照超过 35 分钟没更新（浏览器口径：整卡「数据异常」，`card.html::computeState`）
    pub error: bool,
}

/// WMO 天气码 → 图标名（与 `wmoIcon` 一致）
pub fn icon_of(code: u8) -> &'static str {
    match code {
        0 | 1 => "sun",
        2 => "cloudSun",
        3 | 45 | 48 => "cloud",
        51..=57 => "drizzle",
        61..=67 | 80..=82 => "rain",
        71..=77 | 85 | 86 => "snow",
        c if c >= 95 => "thunder",
        _ => "cloud",
    }
}

/// 图标：路径原文 + `viewBox` 偏移（原版用平移 viewBox 把墨迹摆到画框正中）
fn icon_paths(name: &str) -> (&'static str, (f32, f32), [(f32, f32, f32); 3], usize) {
    // (path, viewBox 偏移, 圆 [cx,cy,r] 最多三个, 圆个数)
    match name {
        "sun" => (
            "M12 3.4v1.8M12 18.8v1.8M3.4 12h1.8M18.8 12h1.8M6 6l1.3 1.3M16.7 16.7L18 18M18 6l-1.3 1.3M7.3 16.7L6 18",
            (0.0, 0.0),
            [(12.0, 12.0, 4.5), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            1,
        ),
        "cloudSun" => (
            // 三段：太阳弧 / 光芒 / **云体**（第三段曾经漏掉，图标只剩一小块，实测 7×6px）
            "M12.23 6.74A2.9 2.9 0 1 1 16.8 9.87M15 3v1.4M11.8 4.4l1 1M18.2 4.4l-1 1M19.6 7.6h-1.4M7.5 18h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 9.6 4.2 4.2 0 0 0 7.5 18z",
            (-0.38, -1.5),
            [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            0,
        ),
        "cloud" => (
            "M7.5 18h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 9.6 4.2 4.2 0 0 0 7.5 18z",
            (-0.38, 0.37),
            [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            0,
        ),
        "rain" => (
            "M7.5 15.5h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 7.1 4.2 4.2 0 0 0 7.5 15.5zM8.4 18.5l-.8 2M12.4 18.5l-.8 2M16.4 18.5l-.8 2",
            (-0.38, 0.36),
            [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            0,
        ),
        "drizzle" => (
            "M7.5 15.5h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 7.1 4.2 4.2 0 0 0 7.5 15.5zM10.25 19l-.5 1.4M14.25 19l-.5 1.4",
            (-0.38, 0.31),
            [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            0,
        ),
        "snow" => (
            "M7.5 15.5h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 7.1 4.2 4.2 0 0 0 7.5 15.5z",
            (-0.38, 0.51),
            [(8.4, 19.8, 1.0), (12.0, 19.8, 1.0), (15.6, 19.8, 1.0)],
            3,
        ),
        _ => (
            "M7.5 15.5h9a3.7 3.7 0 0 0 .6-7.35A5.5 5.5 0 0 0 7 7.1 4.2 4.2 0 0 0 7.5 15.5zM12.8 17.4l-2 3.1h1.9l-.8 2.3",
            (-0.38, 1.51),
            [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
            0,
        ),
    }
}

pub struct Tokens {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub radius: f32,
    pub pad_v: f32,
    pub pad_h: f32,
    pub stack_pt: f32,
    pub top_gap: f32,
    pub city_fs: f32,
    pub city_lh: f32,
    pub city_mb: f32,
    pub temp_fs: f32,
    pub temp_lh: f32,
    pub sun_sz: f32,
    pub sun_stroke: f32,
    pub d3_gap: f32,
    pub d3_mt: f32,
    pub d3_pv: f32,
    pub day_fs: f32,
    pub day_lh: f32,
    pub day_gap: f32,
    pub day_ic: f32,
    pub day_stroke: f32,
    pub day_ic_mt: f32,
    pub day_ic_mb: f32,
    pub t_fs: f32,
    pub air_mt: f32,
    pub air_fs: f32,
    pub air_lh: f32,
}

impl Tokens {
    pub fn weather(w: f32, h: f32) -> Self {
        let k = (w / 320.0).min(h / 240.0).clamp(0.4, 2.5);
        let r = 16.0 * k;
        Self {
            w,
            h,
            r,
            radius: 1.0 * r,
            pad_v: 0.625 * r,
            pad_h: 1.0 * r,
            stack_pt: 0.1667 * r, // `.card-weather .w-stack:not(.dim){padding-top:.1667rem}`（覆盖下面的 padding-block 1px）
            top_gap: 0.75 * r,
            city_fs: 1.25 * r,
            city_lh: 1.25 * r * 1.15,
            city_mb: 0.25 * r,
            temp_fs: 4.75 * r,
            temp_lh: 4.75 * r * 0.92,
            // 3.375 → 4.125（2026-11-10 用户「大天气图标也可以调大一点」）：66px 设计 / 49.5px 活卡（240×180）。
            // 上限卡在「顶部左列自然高」= city_lh + city_mb + temp_lh = 89.56px 设计 / 67.17px 活卡：
            // 再大顶栏会被图标撑高、整栈下移，底行离下沿不足 6px（三档对比见 docs/verify/wx-tune/）。
            sun_sz: 4.125 * r,
            sun_stroke: 1.5,
            d3_gap: 0.5 * r,
            // 2026-11-26 二改：0.4375 → 0.375（7→6 设计 px），为放大的三日图标让高度。
            d3_mt: 0.375 * r,
            // 2026-11-26 二改：0.5 → 0.375（CSS padding 8→6 设计 px；加 1px 边框后每侧 9→7）。
            d3_pv: 0.375 * r,
            // 0.84375 → 1.0625（2026-11-10 用户「今天明天后天字太小了」）：17px 设计 / 12.75px 活卡。
            // 行盒同比 ×1.15 后三日块长高 2.9px（活卡），整栈居中 → 上下各让 1.5px，底行离下沿 8.15→6.7px（不裁）。
            day_fs: 1.0 * r,
            day_lh: 1.0 * r * 1.15,
            // 2026-11-26 二改：0.34375 → 0.3125（5.5→5 设计 px），图标上下两处等距各收 0.5。
            day_gap: 0.3125 * r,
            // 2026-11-26 二改（用户「三天预报标志可以调大一点」）：1.5625 → 1.875（25→30 设计 px，
            // 活卡 240×180 的 k=0.75 → 18.75→22.5，+20%）。放大的 5px 由 d3_pv（-2×2）与
            // day_gap（-0.5×2）让出；图标盒不参与撑高，列高不变。
            day_ic: 1.875 * r,
            day_stroke: 1.6,
            day_ic_mt: -0.02 * r,
            day_ic_mb: 0.02 * r,
            // 2026-11-26 布局整理：0.90625 → 1.0625（14.5→17 设计 px / 活卡 10.875→12.75），
            // 与三日日期同档 —— 高低温是三日块里真正的读数，原来比「今天」还小一档，
            // 缩到 10.875px 时笔画发虚、像脚注。行盒仍按 CSS `.w-day .t{line-height:1}` = 字号。
            t_fs: 1.0 * r,
            // 2026-11-26 二改：0.4375 → 0.3125（7→5 设计 px），抵消底行行盒增高。
            air_mt: 0.3125 * r,
            // 2026-11-26 二改（用户「底部的字体也可以再大一点」）：1.0625 → 1.1875（17→19 设计 px，
            // 活卡 12.75→14.25）；行盒继承 1.55 同比 26.35→29.45 设计 px。
            air_fs: 1.25 * r,
            air_lh: 1.25 * r * 1.55, // .w-air 没写 line-height，实测行盒 29.45（19px × 1.55）
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    w: &Weather,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    g.begin()?;
    paint_body(g, te, pal, t, w, glass)?;
    g.end()
}

/// 只画内容，假设帧已经 begin。主界面预览用。
#[allow(clippy::too_many_arguments)]
pub fn paint_body(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    w: &Weather,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    let tree = tree(t, w);
    let mut m: &TextEngine = te;
    let placed = layout(&tree, (t.w, t.h), &mut m);

    unsafe {
        g.push_clip()?;
        if let Some((bmp, rect)) = glass {
            g.d2d.DrawBitmap(
                bmp,
                Some(&rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        let full = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: t.w,
            bottom: t.h,
        };
        set_color(g, pal.veil)?;
        fill_round(g, full, t.radius)?;
        set_color(
            g,
            if g.hover.is_some() {
                pal.fg30
            } else {
                pal.border
            },
        )?;
        stroke_round(
            g,
            D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: t.w - 0.5,
                bottom: t.h - 0.5,
            },
            (t.radius - 0.5).max(0.0),
            1.0,
        )?;
        paint_tree(g, te, pal, t, w, &placed)?;
        g.pop_clip();
        Ok(())
    }
}

fn text_node(s: &str, size: f32, lh: f32, weight: u16) -> Node {
    text_node_sp(s, size, lh, weight, 0.0)
}

fn text_node_sp(s: &str, size: f32, lh: f32, weight: u16, spacing_em: f32) -> Node {
    Node::text(TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align: 0,
        tabular: true,
        spacing_em,
    })
}

fn deg(v: Option<f32>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{}°", x.round() as i32),
        _ => "--".to_string(),
    }
}

fn tree(t: &Tokens, w: &Weather) -> Node {
    // 与浏览器同口径：没快照 = 等待数据…；有快照但超过 35 分钟没更新 = 数据异常
    let state_text = if w.error {
        Some("数据异常")
    } else if w.empty {
        Some("等待数据…")
    } else {
        None
    };
    if let Some(txt) = state_text {
        return Node::new(Dir::Column)
            .style(move |s| {
                s.size(Dim::Px(t.w), Dim::Px(t.h))
                    .pad([t.pad_v, t.pad_h, t.pad_v, t.pad_h])
            })
            .child(
                Node::new(Dir::Row)
                    .style(|s| s.grow(1.0).basis(0.0).align(Align::Center).justify(Justify::Center))
                    .child(text_node(txt, t.air_fs, t.air_lh, 400).id(8000)),
            );
    }
    // 顶部：左（城市 + 大温度）右（图标）
    let left = Node::new(Dir::Column)
        .style(|s| s.align(Align::Start))
        .child(
            // `.w-city` 带 `letter-spacing: 0.02em`（CSS 原文），漏了整串宽 0.8px
            text_node_sp(&w.city, t.city_fs, t.city_lh, 400, 0.02)
                .id(8001)
                .style(|s| s.mar([0.0, 0.0, t.city_mb, 0.0])),
        )
        .child(
            text_node(&deg(w.temp), t.temp_fs, t.temp_lh, 400)
                .id(8002)
                .style(|s| s.size(Dim::Auto, Dim::Px(t.temp_lh))),
        );
    let top = Node::new(Dir::Row)
        .style(move |s| {
            s.justify(Justify::Between)
                // 2026-11-26 布局整理：图标改为底对齐（原来是 align Center，图标盒中心对左列中心）。
                // 左列 = 城市行 + 城市下边距 + 大温度行盒；图标盒中心离大温度墨迹中心还有 9px，
                // 看上去像悬在城市旁边。改成 End 后图标盒底 = 大温度行盒底，墨迹中心恰好落在
                // 大温度墨迹中心（实测 50.8 vs 51.0），视觉上「压」在温度上，不再往上飘。
                .align(Align::End)
                .gap(t.top_gap)
                .size(Dim::Pct(1.0), Dim::Auto)
        })
        .child(left)
        .child(
            Node::new(Dir::Row)
                .id(8010)
                .style(move |s| s.size(Dim::Px(t.sun_sz), Dim::Px(t.sun_sz))),
        );

    // 三日预报：三列等分
    let mut d3 = Node::new(Dir::Row).style(move |s| {
        s.size(Dim::Pct(1.0), Dim::Auto)
            .gap(t.d3_gap)
            .align(Align::Stretch)
    });
    for i in 0..3u32 {
        let d = w.days.get(i as usize);
        // 预报缺数据（days 为空 / label 为空）也要画「今天/明天/后天」，
        // 不能整行空着——否则用户只看到三列图标 + `--/--`，分不清是哪三天。
        let label = d
            .map(|x| x.label.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ["今天", "明天", "后天"][i as usize].to_string());
        let mut col = Node::new(Dir::Column)
            .id(8100 + i)
            .style(move |s| s.grow(1.0).basis(0.0).align(Align::Center).gap(t.day_gap))
            .child(text_node(&label, t.day_fs, t.day_lh, 400).id(8110 + i))
            .child(Node::new(Dir::Row).id(8120 + i).style(move |s| {
                s.size(Dim::Px(t.day_ic), Dim::Px(t.day_ic)).mar([
                    t.day_ic_mt,
                    0.0,
                    t.day_ic_mb,
                    0.0,
                ])
            }));
        // 温度行：hi(白) / sep(灰) / lo(灰)，基线对齐
        let (hi, lo) = match d {
            Some(x) => (deg(x.hi), deg(x.lo)),
            None => ("--".to_string(), "--".to_string()),
        };
        col = col.child(
            Node::new(Dir::Row)
                .style(move |s| s.align(Align::Baseline))
                .child(text_node(&hi, t.t_fs, t.t_fs, 400).id(8130 + i))
                .child(text_node("/", t.t_fs, t.t_fs, 400).id(8140 + i))
                .child(text_node(&lo, t.t_fs, t.t_fs, 400).id(8150 + i)),
        );
        d3 = d3.child(col);
    }

    // 底行：空气（等级 + AQI 数值）/ 湿度
    // 2026-11-29 用户「空气质量换成空气良+数值」：不再写「空气质量」四个字，
    // 改成「空气{等级} {AQI}」；AQI 缺失时只留等级，等级也没有才给「空气 --」。
    let air = match (&w.air, w.aqi) {
        (Some(a), Some(q)) if !a.trim().is_empty() && q >= 0.0 => {
            format!("空气{} {}", a.trim(), q.round() as i64)
        }
        (Some(a), _) if !a.trim().is_empty() => format!("空气{}", a.trim()),
        _ => "空气 --".to_string(),
    };
    let hum = match w.humidity {
        Some(h) if h >= 0 => format!("湿度 {h}%"),
        _ => "湿度 --".to_string(),
    };
    let air_row = Node::new(Dir::Row)
        .style(move |s| {
            s.justify(Justify::Between)
                .align(Align::Baseline)
                .gap(t.air_mt)
                .size(Dim::Pct(1.0), Dim::Px(t.air_lh))
        })
        .child(text_node(&air, t.air_fs, t.air_lh, 400).id(8200))
        .child(text_node(&hum, t.air_fs, t.air_lh, 400).id(8201));

    Node::new(Dir::Column)
        .style(move |s| {
            s.size(Dim::Px(t.w), Dim::Px(t.h))
                .pad([t.pad_v, t.pad_h, t.pad_v, t.pad_h])
        })
        .child(
            Node::new(Dir::Column)
                .style(move |s| {
                    s.grow(1.0)
                        .basis(0.0)
                        .justify(Justify::Center)
                        .align(Align::Stretch)
                        // `.w-stack` 的 padding 是 2.667px 0 **1px** —— 下边距那 1px 漏了的话，
                        // 居中时整栈会低 0.5px（w-top 12.88 → 13.37）
                        .pad([t.stack_pt, 0.0, 0.0625 * t.r, 0.0])
                })
                .child(top)
                .child(
                    Node::new(Dir::Row)
                        .id(8020)
                        .style(move |s| {
                            s.size(Dim::Pct(1.0), Dim::Auto)
                                .pad([t.d3_pv + 1.0, 0.0, t.d3_pv + 1.0, 0.0])
                                .mar([t.d3_mt, 0.0, 0.0, 0.0])
                        })
                        .child(d3),
                )
                .child(
                    Node::new(Dir::Row)
                        .style(move |s| {
                            s.size(Dim::Pct(1.0), Dim::Px(t.air_lh))
                                .mar([t.air_mt, 0.0, 0.0, 0.0])
                        })
                        .child(air_row),
                ),
        )
}

/// 画一个 24 网格的图标：`size` 是边长，`off` 是原版对 viewBox 的平移
fn draw_icon(
    g: &Gfx,
    name: &str,
    x: f32,
    y: f32,
    size: f32,
    stroke: f32,
    color: D2D1_COLOR_F,
    opacity: f32,
) -> Result<()> {
    let (d, (ox, oy), circles, nc) = icon_paths(name);
    let s = size / 24.0;
    // viewBox 平移 (ox, oy) 等价于把内容反向平移 (-ox, -oy)
    let tx = -ox;
    let ty = -oy;
    let to = |px: f32, py: f32| (x + (px + tx) * s, y + (py + ty) * s);

    let col = D2D1_COLOR_F { a: color.a * opacity, ..color };
    // 先画圆（sun 的太阳本体 / snow 的三粒雪）
    for c in circles.iter().take(nc) {
        let p = Path::circle(to(c.0, c.1).0, to(c.0, c.1).1, c.2 * s);
        set_color(g, col)?;
        stroke_path(g, &p, stroke * s, false)?;
    }
    // 再把 `M` 起头的路径按子路径分组（SVG 的 M 也会开新子路径）
    for seg in d.split('M').filter(|s| !s.is_empty()) {
        let p = Path::svg(&format!("M{seg}"));
        set_color(g, col)?;
        stroke_path(g, &p.scale(x + tx * s, y + ty * s, s), stroke * s, false)?;
    }
    Ok(())
}

fn paint_tree(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    w: &Weather,
    pl: &Placed,
) -> Result<()> {
    // 当前天气大图标
    if pl.id == 8010 {
        draw_icon(
            g,
            icon_of(w.code),
            pl.rect.x,
            pl.rect.y,
            t.sun_sz,
            t.sun_stroke,
            pal.fg,
            0.9,
        )?;
        return Ok(());
    }
    // 三日小图标
    if (8120..8130).contains(&pl.id) {
        let i = (pl.id - 8120) as usize;
        let code = w.days.get(i).map(|d| d.code).unwrap_or(3);
        draw_icon(
            g,
            icon_of(code),
            pl.rect.x,
            pl.rect.y,
            t.day_ic,
            t.day_stroke,
            pal.muted,
            1.0,
        )?;
        return Ok(());
    }
    // 三日块的两条分隔线
    if pl.id == 8020 {
        // 1px 分隔线吸附整行（CSS 同样会吸附；跟着分数坐标画会摊成两行各半）
        let r = pl.rect;
        // 向下取整：浏览器把 109.42 处的 1px 边框画在第 109 行（不是 110）
        let top = r.y.floor();
        let bottom = r.bottom().floor() - 1.0;
        set_color(
            g,
            if g.hover.is_some() {
                pal.fg30
            } else {
                pal.border
            },
        )?;
        fill_rect(
            g,
            D2D_RECT_F {
                left: r.x,
                top,
                right: r.right(),
                bottom: top + 1.0,
            },
        )?;
        fill_rect(
            g,
            D2D_RECT_F {
                left: r.x,
                top: bottom,
                right: r.right(),
                bottom: bottom + 1.0,
            },
        )?;
    }

    if let Some(spec) = pl.text() {
        let color = match pl.id {
            8002 => pal.fg,
            8001 | 8140 | 8150 | 8200 | 8201 => pal.muted,
            8130..=8139 => pal.fg,
            _ => pal.muted,
        };
        let lay = te.layout_spec(spec, pl.rect.w, spec.line_h + 8.0, TextMode::Clip)?;
        // 基线整像素落位：Chrome 按 floor、D2D 按 round，基线小数 ≥0.5 的行自绘会低 1px。
        // 实测（320×240 参考图逐带最佳位移）：套上校正后三日温度/大温度/图标全部 dy=0
        // （三日温度 20.39 → 4.92），城市那行反而高 1px（16.20 ← 5.72），
        // 三日日期与底行仍是低 1px（DWrite 对 CJK 字形另有 hint 相位，统一公式盖不住）。
        // 净效果 p95 22 → 19 / 平均 4.41 → 3.81，故保留。
        let ty = snap_text_y(te, spec, pl.rect.y);
        set_color(g, color)?;
        unsafe {
            g.d2d.DrawTextLayout(
                Vector2 {
                    X: pl.rect.x,
                    Y: ty,
                },
                &lay,
                &g.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }
    for c in &pl.children {
        paint_tree(g, te, pal, t, w, c)?;
    }
    Ok(())
}

pub fn dump_layout(p: &Placed, depth: usize) {
    let pad = " ".repeat(depth * 2);
    let role = if let Some(s) = p.text() {
        format!("text {:?}", s.s)
    } else {
        "box".to_string()
    };
    minicard_shell::mlog!(
        "{}id={:<5} {:<22} x={:7.2} y={:7.2} w={:7.2} h={:7.2}",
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

pub fn tree_hook(t: &Tokens, w: &Weather) -> Node {
    tree(t, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 天气码到图标的分组() {
        assert_eq!(icon_of(0), "sun");
        assert_eq!(icon_of(1), "sun");
        assert_eq!(icon_of(2), "cloudSun");
        assert_eq!(icon_of(3), "cloud");
        assert_eq!(icon_of(45), "cloud");
        assert_eq!(icon_of(53), "drizzle");
        assert_eq!(icon_of(61), "rain");
        assert_eq!(icon_of(82), "rain");
        assert_eq!(icon_of(73), "snow");
        assert_eq!(icon_of(86), "snow");
        assert_eq!(icon_of(96), "thunder");
        // 未知码回落成云
        assert_eq!(icon_of(99), "thunder");
        assert_eq!(icon_of(30), "cloud");
    }

    #[test]
    fn 温度取整与缺省() {
        assert_eq!(deg(Some(24.6)), "25°");
        assert_eq!(deg(Some(-3.4)), "-3°");
        assert_eq!(deg(None), "--");
        assert_eq!(deg(Some(f32::NAN)), "--");
    }

    /// `.w-stack` 的上内边距必须按 CSS `0.1667rem`（320 基准 = 2.667px）算，不能用
    /// `padding-block` 那 1px：差这 0.83px 整栈上移，`.w-3` 两条 1px 分隔线各错一行
    /// （实测参考图 109/194，接 1px 时画在 108/193，两条各 288 px 全错）。
    #[test]
    fn 天气栈上内边距按_css_的_0_1667rem() {
        let t = Tokens::weather(320.0, 240.0);
        assert!((t.stack_pt - 2.6672).abs() < 0.01, "stack_pt = {:.4}", t.stack_pt);
        // 活卡 240×180（k = 0.75）同比缩放
        let s = Tokens::weather(240.0, 180.0);
        assert!((s.stack_pt - 2.0).abs() < 0.01, "stack_pt = {:.4}", s.stack_pt);
        // 下内边距仍是 padding-block 那 1px（两档差 1.667px，别把二者写成一档）
        assert!(t.stack_pt > 0.0625 * t.r + 1.0);
    }

    /// 2026-11-10 用户「今天明天后天字太小了 / 大天气图标也可以调大一点」：
    /// 三日日期 13.5→17 设计 px、当前天气大图标 54→66 设计 px（活卡 240×180 → 12.75 / 49.5px）。
    /// 图标边长必须 ≤ 顶部左列自然高（城市行盒 + 城市下边距 + 大温度行盒）：再大顶栏会被撑高、
    /// 整栈下移，底行会贴到卡下沿（三档对比见 `docs/verify/wx-tune/cmp2.png`）。
    #[test]
    fn 天气日期与大图标调大后的预算() {
        let t = Tokens::weather(320.0, 240.0);
        assert!((t.day_fs - 16.0).abs() < 0.01, "day_fs = {:.2}", t.day_fs);
        assert!((t.sun_sz - 66.0).abs() < 0.01, "sun_sz = {:.2}", t.sun_sz);
        let top_left = t.city_lh + t.city_mb + t.temp_lh;
        assert!(
            t.sun_sz <= top_left,
            "图标 {:.1} 超过顶栏自然高 {:.1}",
            t.sun_sz,
            top_left
        );
        // 行盒随字号同比 ×1.15（CSS line-height 不另改）
        assert!((t.day_lh - 16.0 * 1.15).abs() < 0.01, "day_lh = {:.2}", t.day_lh);
        // 活卡档 240×180（k = 0.75）同比
        let s = Tokens::weather(240.0, 180.0);
        assert!((s.day_fs - 12.0).abs() < 0.01, "活卡 day_fs = {:.2}", s.day_fs);
        assert!((s.sun_sz - 49.5).abs() < 0.01, "活卡 sun_sz = {:.2}", s.sun_sz);
    }

    fn collect_text(n: &minicard_draw::layout::Node, out: &mut Vec<String>) {
        if let minicard_draw::layout::Content::Text(t) = &n.content {
            out.push(t.s.clone());
        }
        for c in &n.children {
            collect_text(c, out);
        }
    }

    fn engine() -> Option<TextEngine> {
        match TextEngine::from_system("Microsoft YaHei") {
            Ok(te) => Some(te),
            Err(e) => {
                eprintln!("跳过：系统没有 Microsoft YaHei（{e}）");
                None
            }
        }
    }

    fn sample_weather() -> Weather {
        Weather {
            city: "杭州".into(),
            temp: Some(24.4),
            code: 2,
            air: Some("优".into()),
            aqi: Some(23.0),
            humidity: Some(62),
            empty: false,
            error: false,
            days: vec![
                Day { label: "今天".into(), hi: Some(26.2), lo: Some(18.4), code: 2 },
                Day { label: "明天".into(), hi: Some(23.1), lo: Some(17.2), code: 61 },
                Day { label: "后天".into(), hi: Some(21.3), lo: Some(16.1), code: 3 },
            ],
        }
    }

    fn find_id<'a>(p: &'a Placed, id: u32) -> Option<&'a Placed> {
        if p.id == id {
            return Some(p);
        }
        p.children.iter().find_map(|c| find_id(c, id))
    }

    /// 2026-11-26 布局整理：三日高低温 14.5→17 设计 px（活卡 10.875→12.75），与「今天/明天/后天」
    /// 同档 —— 高低温是三日块里的读数，原来比日期还小一档，像脚注。
    /// 同档后最宽的预报复数形态（负两位数 + 斜杠）也必须塞得进 68px 列宽，否则会被 Mode::Clip 切掉。
    #[test]
    fn 三日高低温与日期同档且塞得进一列() {
        let t = Tokens::weather(240.0, 180.0);
        assert!((t.t_fs - 12.0).abs() < 0.01, "t_fs = {:.2}", t.t_fs);
        assert!(
            (t.t_fs - t.day_fs).abs() < 0.01,
            "高低温 {:.2} 与日期 {:.2} 不同档",
            t.t_fs,
            t.day_fs
        );
        let Some(te) = engine() else { return };
        let spec = |s: &str| TextSpec {
            s: s.to_string(),
            size: t.t_fs,
            line_h: t.t_fs,
            weight: 400,
            wrap: false,
            align: 0,
            tabular: true,
            spacing_em: 0.0,
        };
        let col_w = (t.w - 2.0 * t.pad_h - 2.0 * t.d3_gap) / 3.0;
        // 负号比正数更宽：-20°/-18° 是常见最低形态，再冷就是 -2x°，位数不会再加
        let widest = te.measure(&spec("-20°"), 0.0).0
            + te.measure(&spec("/"), 0.0).0
            + te.measure(&spec("-18°"), 0.0).0;
        assert!(widest <= col_w, "最宽高低温 {widest:.2} > 列宽 {col_w:.2}");
    }

    /// 2026-11-26 布局整理：大图标从「对左列居中」改成「底对齐大温度行盒」。
    /// 左列上半是城市行，图标居中时墨迹中心比大温度墨迹中心高 9px，看着悬在温度上沿；
    /// 底对齐后图标墨迹中心 50.8 vs 大温度 51.0（1× 真屏实测），压在温度上不再上飘。
    #[test]
    fn 大图标底对齐大温度行盒() {
        let Some(te) = engine() else { return };
        let t = Tokens::weather(240.0, 180.0);
        let w = sample_weather();
        let tree = tree_hook(&t, &w);
        let mut m: &TextEngine = &te;
        let pl = layout(&tree, (t.w, t.h), &mut m);
        let icon = find_id(&pl, 8010).expect("缺少大图标节点 8010");
        let temp = find_id(&pl, 8002).expect("缺少大温度节点 8002");
        assert!(
            (icon.rect.bottom() - temp.rect.bottom()).abs() < 0.01,
            "图标底 {:.2} ≠ 温度行盒底 {:.2}",
            icon.rect.bottom(),
            temp.rect.bottom()
        );
        assert!((icon.rect.w - t.sun_sz).abs() < 0.01);
        assert!((icon.rect.h - t.sun_sz).abs() < 0.01);
    }

    /// 2026-11-26 二改（用户「三天预报标志可以调大一点 / 底部的字体也可以再大一点」）：
    /// 三日图标 25→30 设计 px（活卡 22.5）、底行 17→19（活卡 14.25）。
    /// 卡高固定 240×180：多出来的内容高必须从 `d3_pv` / `d3_mt` / `day_gap` / `air_mt` 里让出，
    /// 否则底行压圆角/被裁。这条锁住「三日块净高不变」与「底行盒底仍停在改前位置」。
    #[test]
    fn 三日图标与底行放大后不溢出() {
        let t = Tokens::weather(320.0, 240.0);
        assert!((t.day_ic - 30.0).abs() < 0.01, "day_ic = {:.2}", t.day_ic);
        assert!((t.air_fs - 20.0).abs() < 0.01, "air_fs = {:.2}", t.air_fs);
        assert!((t.air_lh - 20.0 * 1.55).abs() < 0.01, "air_lh = {:.2}", t.air_lh);
        // 三日块高 = day_lh + 2×day_gap + day_ic + t_fs + 2×(d3_pv + 1px 边框)；2026-12-10 字体收档后 88.40（旧 90.55）
        let block = t.day_lh + 2.0 * t.day_gap + t.day_ic + t.t_fs + 2.0 * (t.d3_pv + 1.0);
        assert!((block - 88.40).abs() < 0.05, "三日块高 {:.2} 偏离 88.40", block);
        // 活卡档 240×180（k = 0.75）与浏览器同口径
        let s = Tokens::weather(240.0, 180.0);
        assert!((s.day_ic - 22.5).abs() < 0.01, "活卡 day_ic = {:.2}", s.day_ic);
        assert!((s.air_fs - 15.0).abs() < 0.01, "活卡 air_fs = {:.2}", s.air_fs);
    }

    /// 底行是整卡最靠下的元素：2026-12-10 字体收档后盒底新钉点 176.12（离卡沿 3.88px；1.55 行盒的墨底高于盒底约 1.7px，不贴圆角），
    /// 否则 `.card { overflow:hidden }` 会把末行切在圆角上。
    #[test]
    fn 底行放大后盒底不贴卡沿() {
        let Some(te) = engine() else { return };
        let t = Tokens::weather(240.0, 180.0);
        let w = sample_weather();
        let tree = tree_hook(&t, &w);
        let mut m: &TextEngine = &te;
        let pl = layout(&tree, (t.w, t.h), &mut m);
        let air = find_id(&pl, 8200).expect("缺少底行 8200");
        assert!(
            (air.rect.bottom() - 176.12).abs() < 0.8,
            "底行盒底 {:.2}（2026-12-10 收档后新钉点，旧 173.58）",
            air.rect.bottom()
        );
        assert!(
            air.rect.bottom() < t.h - 3.0,
            "底行盒底 {:.2} 太贴卡沿 {:.2}",
            air.rect.bottom(),
            t.h
        );
        let icon = find_id(&pl, 8120).expect("缺少三日图标 8120");
        assert!((icon.rect.w - t.day_ic).abs() < 0.01, "图标盒宽 {:.2}", icon.rect.w);
    }

    /// 状态文案与浏览器同口径（card.html::computeState）：
    /// 没快照 = 「等待数据…」；有快照但 >35 min 没更新 = 「数据异常」，且 error 优先于 empty。
    #[test]
    fn 天气状态文案() {
        let t = Tokens::weather(240.0, 180.0);
        let texts = |empty: bool, error: bool| {
            let w = Weather {
                city: "杭州".into(),
                temp: Some(24.0),
                code: 2,
                air: Some("优".into()),
                aqi: Some(23.0),
                humidity: Some(50),
                empty,
                error,
                days: Vec::new(),
            };
            let mut out = Vec::new();
            collect_text(&tree_hook(&t, &w), &mut out);
            out
        };
        assert!(texts(true, false).iter().any(|s| s == "等待数据…"));
        assert!(texts(false, true).iter().any(|s| s == "数据异常"));
        let normal = texts(false, false);
        assert!(!normal.iter().any(|s| s == "等待数据…" || s == "数据异常"));
    }

    /// 2026-11-14 现场：`days:[]` 时三日列标签全空，用户看到三列图标 + `--/--`
    /// 却不知道是哪天。预报缺数据也必须画「今天/明天/后天」。
    #[test]
    fn 预报缺数据仍画三日标签() {
        let t = Tokens::weather(240.0, 180.0);
        let w = Weather {
            city: "绍兴市".into(),
            temp: Some(18.0),
            code: 3,
            air: Some("轻度污染".into()),
            aqi: Some(128.0),
            humidity: Some(99),
            empty: false,
            error: false,
            days: Vec::new(),
        };
        let mut texts = Vec::new();
        collect_text(&tree_hook(&t, &w), &mut texts);
        for lbl in ["今天", "明天", "后天"] {
            assert!(texts.iter().any(|s| s == lbl), "缺标签 {lbl}: {texts:?}");
        }
        // 高低温保持 "--"
        assert!(texts.iter().filter(|s| s.as_str() == "--").count() >= 6);
    }

    /// 2026-11-29 用户「天气卡空气质量换成空气良+数值」：底行左侧 = 「空气{等级} {AQI}」；
    /// 等级缺失时给「空气 --」，AQI 缺失时只留等级（不出现孤零零的数字）。
    #[test]
    fn 空气显示等级与aqi数值() {
        let t = Tokens::weather(240.0, 180.0);
        let base = Weather {
            city: "绍兴市".into(),
            temp: Some(18.0),
            code: 3,
            air: Some("良".into()),
            aqi: Some(42.0),
            humidity: Some(62),
            empty: false,
            error: false,
            days: Vec::new(),
        };
        let mut texts = Vec::new();
        collect_text(&tree_hook(&t, &base), &mut texts);
        assert!(texts.iter().any(|s| s == "空气良 42"), "{texts:?}");
        // AQI 没取到：只留等级，别显示「空气良 -1」
        let no_aqi = Weather { aqi: None, ..base.clone() };
        let mut texts = Vec::new();
        collect_text(&tree_hook(&t, &no_aqi), &mut texts);
        assert!(texts.iter().any(|s| s == "空气良"), "{texts:?}");
        // 等级也没有
        let none = Weather { air: None, aqi: None, ..base.clone() };
        let mut texts = Vec::new();
        collect_text(&tree_hook(&t, &none), &mut texts);
        assert!(texts.iter().any(|s| s == "空气 --"), "{texts:?}");
    }

    /// 底行是 `justify-between`：最长的等级（严重污染）+ 3 位 AQI 与「湿度 99%」并排时
    /// 左右两块不许撞上（撞上就是被 Clip 吃掉后半截）。
    #[test]
    fn 最长空气文案与湿度不撞车() {
        let Some(te) = engine() else { return };
        let t = Tokens::weather(240.0, 180.0);
        let w = Weather {
            city: "绍兴市".into(),
            temp: Some(-8.0),
            code: 3,
            air: Some("严重污染".into()),
            aqi: Some(480.0),
            humidity: Some(99),
            empty: false,
            error: false,
            days: Vec::new(),
        };
        let tree = tree_hook(&t, &w);
        let mut m: &TextEngine = &te;
        let pl = layout(&tree, (t.w, t.h), &mut m);
        let air = find_id(&pl, 8200).expect("缺少底行空气文本 8200");
        let hum = find_id(&pl, 8201).expect("缺少底行湿度文本 8201");
        assert!(
            air.rect.right() <= hum.rect.x + 0.01,
            "底行撞车：空气右缘 {:.2} > 湿度左缘 {:.2}",
            air.rect.right(),
            hum.rect.x
        );
        // 仍在卡内（底行 y 不变）
        assert!((air.rect.bottom() - 176.12).abs() < 0.8, "空气行底 {:.2}", air.rect.bottom());
    }
}

#[cfg(test)]
mod icon_tests {
    use minicard_draw::path::Path;

    /// 七个 WMO 图标的路径必须真能解析出足够多的线段 ——
    /// 之前 cloudSun 只画出 7×6 px 的一小块，就是弧段没被解析出来。
    #[test]
    fn 七个图标都能解析出形体() {
        for name in [
            "sun", "cloudSun", "cloud", "drizzle", "rain", "snow", "thunder",
        ] {
            let (d, _, circles, nc) = super::icon_paths(name);
            let mut total = 0usize;
            for seg in d.split('M').filter(|s| !s.is_empty()) {
                let p = Path::svg(&format!("M{seg}"));
                assert!(!p.cmds.is_empty(), "图标 {name} 的子路径 {seg:?} 解析为空");
                total += p.cmds.len();
            }
            let len: f32 = d
                .split('M')
                .filter(|s| !s.is_empty())
                .map(|s| Path::svg(&format!("M{s}")).length())
                .sum();
            assert!(total >= 4, "图标 {name} 只解析出 {total} 段");
            // 圆体（太阳本体 / 雪粒）不在 path 里，按周长补上
            let circ: f32 = circles
                .iter()
                .take(nc)
                .map(|c| 2.0 * std::f32::consts::PI * c.2)
                .sum();
            assert!(
                len + circ > 25.0,
                "图标 {name} 总长只有 {:.1}（viewBox 24 单位内应 >25，疑似漏了主体段）",
                len + circ
            );
        }
    }
}
