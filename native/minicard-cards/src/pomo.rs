//! 番茄钟卡：`web/card.html` 的 `.card-pomo` / `.pm-*` 搬到 D2D（120×120）。
//!
//! 四态（`data-mode`）决定显示哪些块：
//! - `set`    ：头（准备专注）+ hero（− 25 +）+ ▶ 开始按钮，`gap 0.5rem`
//! - `run`    ：头 + 时间 + 进度条 + ⏸/↺，`gap 0.125rem`
//! - `paused` ：同 run，按钮变 ▶ 继续
//! - `done`   ：头 + 时间（55% 不透明）+ 进度条 + ← 回到设定
//! 时间数字走 `roll::draw_digit`（与时钟同一条带、同一缓动）。
//!
//! 2026-11-29 两处用户反馈落在这里：
//! 1. 「按钮里面的中文汉字换成跟音乐卡一样的继续和暂停标志」→ 按钮只画图标
//!    （▶ ⏸ ↺ ←，路径与音乐卡同款描边，`btn_ic` 18 / 描边 2.2）；
//! 2. 「小条位置没有在数字和下面按钮的正中间」→ 条上移还是下移？实测条上方墨迹空 4px、
//!    下方 8px（按钮 1px 描边顶边算起）→ 条下移 2px（`track_mt`），按钮上外边距 6→4
//!    （`acts_mt`），两边各 6px。

use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows_numerics::Vector2;

use minicard_draw::color::Palette;
use minicard_draw::layout::{layout, Align, Dim, Dir, Justify, Node, Placed, TextSpec};
use minicard_draw::paint::{
    fill_path, fill_progress_pill, fill_round, set_color, stroke_path, stroke_round,
};
use minicard_draw::path::Path;
use minicard_draw::text::{Mode as TextMode, TextEngine};
use minicard_shell::gfx::Gfx;

use crate::roll::{cell, draw_digit, Roll, ROLL_MS};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PomoMode {
    Set,
    Run,
    Paused,
    Done,
}

impl PomoMode {
    pub fn phase(self) -> &'static str {
        match self {
            PomoMode::Set => "准备专注",
            PomoMode::Paused => "已暂停",
            PomoMode::Done => "本轮完成",
            PomoMode::Run => "专注中",
        }
    }
}

pub struct Tokens {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub radius: f32,
    pub pad: f32,
    pub gap_set: f32,
    pub gap_run: f32,
    pub head_min_h: f32,
    pub phase_fs: f32,
    pub phase_lh: f32,
    pub phase_dy: f32,
    pub hero_gap: f32,
    pub flank_w: f32,
    pub flank_fs: f32,
    pub flank_lh: f32,
    /// `.pomo-body .pm-flank { padding: 0 0 0.15rem }` —— grid 居中是在内容盒里，扣掉它再居中
    pub flank_pad_b: f32,
    pub num_fs: f32,
    pub num_lh: f32,
    pub num_min_w: f32,
    pub spacing_em: f32,
    pub bar_h: f32,
    /// 进度条上外边距（2026-11-29 居中补偿，见文件头）
    pub track_mt: f32,
    pub acts_gap: f32,
    /// 按钮行上外边距（非设定态；2026-11-29 由 0.375r 收到 0.25r，把 2px 让给条）
    pub acts_mt: f32,
    pub btn_h: f32,
    /// 按钮图标边长 / 描边宽（2026-11-29 汉字换图标；路径与音乐卡同款）
    pub btn_ic: f32,
    pub btn_stroke: f32,
}

impl Tokens {
    pub fn pomo(w: f32, h: f32) -> Self {
        let k = (w / 120.0).min(h / 120.0).clamp(0.4, 2.5);
        let r = 16.0 * k;
        Self {
            w,
            h,
            r,
            radius: 1.0 * r,
            pad: 0.625 * r,
            gap_set: 0.5 * r,
            gap_run: 0.125 * r,
            head_min_h: 1.0625 * r,
            phase_fs: 0.875 * r,
            phase_lh: 0.875 * r * 1.4,
            phase_dy: -0.5,
            hero_gap: 0.125 * r,
            flank_w: 1.75 * r,
            flank_fs: 1.0 * r,
            flank_pad_b: 0.15 * r,
            flank_lh: 1.0 * r,
            num_fs: 2.125 * r,
            num_lh: 2.125 * r,
            num_min_w: 2.5 * r,
            spacing_em: -0.02,
            bar_h: 0.4375 * r,
            // 2026-11-29：条上方墨迹 4 / 下方 8（1× 实测）→ 条下移 2，按钮上边距 6→4，
            // 上下各 6；按钮行仍从 82.8 起，位置不动。
            track_mt: 0.125 * r,
            acts_gap: 0.375 * r,
            acts_mt: 0.25 * r,
            btn_h: 1.5625 * r,
            // 2026-11-29 二改：18 → 24（用户「开始这个三角形也太小」）。24px 盒配 25px 高的按钮：
            // ▶ 墨迹 ~15.2、⏸ ~12.3、↺ 直径 ~14，图标盒几乎顶满按钮高度，通栏「开始」里也不再像小点。
            btn_ic: 1.5 * r,
            btn_stroke: 2.2,
        }
    }
}

/// 状态：设定分钟数 + 剩余毫秒 + 绝对结束时刻（`run` 时以它为准，窗口重开也对得上）
#[derive(Clone, Debug)]
pub struct Pomo {
    pub mode: PomoMode,
    pub dur: u8,
    pub remain_ms: f64,
    pub end_at: Option<Instant>,
    pub rolls: [Option<Roll>; 4],
    pub shown: [u8; 4],
}

impl Pomo {
    pub fn new() -> Self {
        Self {
            mode: PomoMode::Set,
            dur: 25,
            remain_ms: 25.0 * 60000.0,
            end_at: None,
            rolls: [None; 4],
            shown: [2, 5, 0, 0],
        }
    }

    /// 运行态才需要 60fps（秒数在跳），设置/暂停/完成都按 1Hz 就够
    pub fn is_running(&self) -> bool {
        matches!(self.mode, PomoMode::Run)
    }

    pub fn total_ms(&self) -> f64 {
        self.dur as f64 * 60000.0
    }

    pub fn remain(&self, now: Instant) -> f64 {
        match (self.mode, self.end_at) {
            (PomoMode::Run, Some(e)) => {
                if e > now {
                    (e - now).as_secs_f64() * 1000.0
                } else {
                    0.0
                }
            }
            (PomoMode::Done, _) => 0.0,
            (PomoMode::Set, _) => self.total_ms(),
            _ => self.remain_ms,
        }
    }

    /// 有效模式：`run` 且没时间了就自动是 `done`（与 `pomoMode()` 同口径）。
    pub fn eff_mode(&self, now: Instant) -> PomoMode {
        if self.mode == PomoMode::Run && self.end_at.map(|e| e <= now).unwrap_or(false) {
            PomoMode::Done
        } else {
            self.mode
        }
    }

    /// 进度百分比（`pm-fill` 的宽度）
    pub fn pct(&self, now: Instant) -> f32 {
        let total = self.total_ms();
        if total <= 0.0 {
            return 0.0;
        }
        (((total - self.remain(now)) / total) * 100.0).clamp(0.0, 100.0) as f32
    }

    /// `mmss` 的逐条复刻：向上取整到秒，两位分钟 + 两位秒。
    pub fn mmss(&self, now: Instant) -> [u8; 4] {
        let secs = (self.remain(now) / 1000.0).ceil().max(0.0) as u64;
        let m = (secs / 60).min(99) as u8;
        let s = (secs % 60) as u8;
        [m / 10, m % 10, s / 10, s % 10]
    }

    pub fn start(&mut self, now: Instant) {
        self.mode = PomoMode::Run;
        self.end_at = Some(now + Duration::from_millis(self.remain_ms.max(1.0) as u64));
    }

    pub fn toggle(&mut self, now: Instant) {
        match self.mode {
            PomoMode::Run => {
                self.remain_ms = self.remain(now);
                self.end_at = None;
                self.mode = PomoMode::Paused;
            }
            PomoMode::Paused => {
                self.mode = PomoMode::Run;
                self.end_at = Some(now + Duration::from_millis(self.remain_ms.max(1.0) as u64));
            }
            _ => {}
        }
    }

    pub fn reset(&mut self) {
        self.mode = PomoMode::Set;
        self.remain_ms = self.total_ms();
        self.end_at = None;
    }

    /// 每帧喂「现在」：把 mm:ss 推成滚动条。
    pub fn tick(&mut self, now: Instant) {
        if !matches!(self.mode, PomoMode::Run | PomoMode::Paused) {
            return;
        }
        let want = self.mmss(now);
        for i in 0..4 {
            if want[i] == self.shown[i] {
                continue;
            }
            let cur = self.rolls[i]
                .map(|r| r.at(now))
                .unwrap_or(cell(self.shown[i]));
            // 倒计时只有「往下走一格」才滚（0→9 走开头补格）；跨多位直接落位 ——
            // 25:00 → 24:59 的秒十位是 0→5（跳 5 格），以前会绕补格闪一下 9 → 看上去像 99。
            let down_one = crate::roll::step_delta(self.shown[i], want[i]) == 9;
            self.rolls[i] = if down_one {
                Some(if want[i] == 9 {
                    Roll::wrap(cur, 0.0, cell(want[i]), now)
                } else {
                    Roll::new(cur, cell(want[i]), now)
                })
            } else {
                None
            };
            self.shown[i] = want[i];
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.rolls.iter().flatten().any(|r| !r.done(now))
    }

    fn idx(&self, i: usize, now: Instant) -> f32 {
        match &self.rolls[i] {
            Some(r) if !r.done(now) => r.at(now),
            _ => cell(self.shown[i]),
        }
    }
}

impl Default for Pomo {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    p: &Pomo,
    now: Instant,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    g.begin()?;
    paint_body(g, te, pal, t, p, now, glass)?;
    g.end()
}

/// 只画内容，假设帧已经 begin。主界面预览用。
#[allow(clippy::too_many_arguments)]
pub fn paint_body(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    p: &Pomo,
    now: Instant,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    let mode = p.eff_mode(now);
    let tree = tree(t, p, mode, now);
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

        // 进度条底与填充（id 6000 = 底、6001 = 填充；按钮 id 6100+i）
        let fill_pct = p.pct(now);
        paint_tree(g, te, pal, t, p, &placed, mode, now, fill_pct)?;
        g.pop_clip();
        Ok(())
    }
}

fn text_node(s: &str, size: f32, lh: f32, weight: u16, ls: f32) -> Node {
    Node::text(TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align: 0,
        tabular: true,
        spacing_em: ls,
    })
}

/// 按钮图标（viewBox 24）：▶ / ⏸ 与音乐卡同一条路径；↺ / ← 是同风格描边的圆头图标。
///
/// 2026-11-29 二改（用户「开始这个三角形也太小」「重置箭头不该挂在缺口里」）；
/// 三改（用户「重设箭头左右分叉的角度应该一致」）：描边 V 的内侧那一笔会被圆环 2.2 的描边
/// 吃掉（末端只到半径 5.9，正好压在环的内沿上），看起来就是「一边有分叉、一边没有」。改成
/// **实心三角头**：底边垂直于切线、以圆弧端点为基准往后让 1.0 盖住端帽，两侧边长与张角天然
/// 对称，任何尺寸都不会被吃掉。
struct Icon {
    /// 描边路径
    stroke: &'static str,
    /// 实心路径（None = 只描边）
    fill: Option<&'static str>,
}

fn icon(name: &str) -> Icon {
    match name {
        "play" => Icon {
            // 22px 盒太小时用户嫌小 → 24px 盒 + 这里再按 1.15 放大；墨迹 13×15px
            stroke: "M13.04 7.17Q8.55 4.41 8.55 9.70L8.55 14.30Q8.55 19.59 13.04 16.83\
                     L16.60 14.76Q21.09 12.00 16.60 9.24L13.04 7.17Z",
            fill: None,
        },
        // ⏸ 跟着放大 1.1（两笔竖条高 12.32 单位 ≈ 12.3px），和 ▶ 的视觉重量对齐
        "pause" => Icon {
            stroke: "M8.92 5.84v12.32M15.08 5.84v12.32",
            fill: None,
        },
        // ↺：300° 圆弧（缺口 22°..95°）+ **实心圆角三角头**（尖端朝逆时针=左上）。
        // 三角头是等腰三角（两侧边各 4.90 等长、底边垂直于切线），三个角都用 Q 收角
        // （底角 1.2、尖角 0.95 —— 2026-11-29 四改：用户「稍微大一点、更圆润一点」，
        // 边长 2.55→2.75 / 3.85→4.05，收角 0.95·0.6 → 1.2·0.95），底边往后让 1.0
        // 把圆弧的圆头端帽盖住 —— 左右两侧对称，任何尺寸都不会像描边 V 那样被吃掉一边。
        "reset" => Icon {
            stroke: "M11.39 5.03A7 7 0 1 0 18.49 9.38",
            fill: Some(
                "M20.30 9.72Q21.41 9.27 20.42 8.61L18.14 7.08Q17.35 6.55 17.15 7.48\
                 L16.57 10.16Q16.32 11.34 17.43 10.89Z",
            ),
        },
        // 向左箭头（回到设定）
        _ => Icon {
            stroke: "M19.2 12H4.8M11.8 19l-7-7 7-7",
            fill: None,
        },
    }
}

fn tree(t: &Tokens, p: &Pomo, mode: PomoMode, _now: Instant) -> Node {
    let gap = if mode == PomoMode::Set {
        t.gap_set
    } else {
        t.gap_run
    };

    // 头：min-height 撑住，文字自身居中且上移 0.5px
    let head = Node::new(Dir::Row)
        .style(|s| {
            // 头高 = max(min-height 17, 文字行盒)：CSS 里 min-height 只是下限，
            // 14px/1.4 的「准备专注」行盒 19.6 才是实际高度
            s.size(Dim::Pct(1.0), Dim::Px(t.head_min_h.max(t.phase_lh)))
                .align(Align::Center)
                .justify(Justify::Center)
        })
        .child(
            text_node(mode.phase(), t.phase_fs, t.phase_lh, 400, 0.0)
                .id(6002)
                .style(|s| s.mar([t.phase_dy, 0.0, 0.0, 0.0])),
        );

    // hero：− 25 +
    let flank = |s: &str, id: u32| {
        text_node(s, t.flank_fs, t.flank_lh, 400, 0.0)
            .id(id)
            .style(|s| {
                s.size(Dim::Px(t.flank_w), Dim::Px(t.flank_w))
                    .align(Align::Center)
                    .justify(Justify::Center)
            })
    };
    let hero = Node::new(Dir::Row)
        .style(|s| {
            s.align(Align::Center)
                .justify(Justify::Center)
                .gap(t.hero_gap)
        })
        .child(flank("−", 6100))
        .child(
            text_node(&p.dur.to_string(), t.num_fs, t.num_lh, 600, t.spacing_em)
                .id(6003)
                .style(|s| {
                    s.size(Dim::Px(t.num_min_w), Dim::Px(t.num_lh))
                        .align(Align::Center)
                        .justify(Justify::Center)
                }),
        )
        .child(flank("+", 6101));

    // 时间：五位（四位数字 + 冒号占位），数字位由 roll 画
    let time = {
        let mut row = Node::new(Dir::Row)
            .id(6010)
            .style(|s| s.align(Align::Center).justify(Justify::Center));
        for i in 0..4 {
            let id = 4000 + i as u32;
            row = row.child(
                text_node("0", t.num_fs, t.num_lh, 600, t.spacing_em)
                    .id(id)
                    .style(|s| s.size(Dim::Px(t.num_fs * 0.62), Dim::Px(t.num_lh))),
            );
            if i == 1 {
                row = row.child(
                    text_node(":", t.num_fs, t.num_lh, 600, t.spacing_em)
                        .id(6004)
                        .style(|s| s.size(Dim::Px(t.num_fs * 0.42), Dim::Px(t.num_lh))),
                );
            }
        }
        row
    };

    // 进度条：轨道 + 填充由 paint 按百分比画（2026-11-29：上外边距 2px，与按钮上边距
    // 6→4 一起把条摆到「时间数字」与「按钮」墨迹的正中间）
    let track = Node::new(Dir::Row)
        .id(6000)
        .style(|s| {
            s.size(Dim::Pct(1.0), Dim::Px(t.bar_h))
                .mar([t.track_mt, 0.0, 0.0, 0.0])
        });

    // 按钮组：按模式决定几个 —— 一个按钮 = 一个图标（▶ / ⏸ / ↺ / ←），盒宽与命中区照旧
    let acts_idx: Vec<u32> = match mode {
        PomoMode::Set => vec![0],
        PomoMode::Run | PomoMode::Paused => vec![1, 2],
        PomoMode::Done => vec![3],
    };
    let acts_mt = if mode == PomoMode::Set {
        0.0
    } else {
        t.acts_mt
    };
    let mut acts = Node::new(Dir::Row).style(move |s| {
        s.size(Dim::Pct(1.0), Dim::Px(t.btn_h))
            .gap(t.acts_gap)
            .align(Align::Stretch)
            .mar([acts_mt, 0.0, 0.0, 0.0])
    });
    for idx in &acts_idx {
        acts = acts.child(
            Node::new(Dir::Row)
                .id(6200 + *idx)
                .style(|s| {
                    s.grow(1.0)
                        .basis(0.0)
                        .size(Dim::Auto, Dim::Px(t.btn_h))
                        .align(Align::Center)
                        .justify(Justify::Center)
                }),
        );
    }

    let mut body = Node::new(Dir::Column)
        .style(move |s| {
            s.grow(1.0)
                .basis(0.0)
                .justify(Justify::Center)
                .gap(gap)
                .align(Align::Stretch)
                // `.card-body` 自带 2px 下内边距（滚动余量），居中时它让整栈上移 1px
                .pad([0.0, 0.0, 2.0, 0.0])
        })
        .child(head);
    if mode == PomoMode::Set {
        body = body.child(hero);
    } else {
        body = body.child(time).child(track);
    }
    body = body.child(acts);

    Node::new(Dir::Column)
        .style(|s| {
            s.size(Dim::Px(t.w), Dim::Px(t.h))
                .pad([t.pad, t.pad, t.pad, t.pad])
                .align(Align::Stretch)
        })
        .child(body)
}

/// 鼠标是否落在某个矩形里（卡片内坐标）
fn hovering(g: &Gfx, r: &minicard_draw::layout::Rect) -> bool {
    match g.hover {
        Some((x, y)) => x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h,
        None => false,
    }
}

fn paint_tree(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    p: &Pomo,
    pl: &Placed,
    mode: PomoMode,
    now: Instant,
    fill_pct: f32,
) -> Result<()> {
    // 进度条：轨道 + 填充（填充裁进轨道药丸 —— 低进度时 D2D 圆角退化会戳出左圆头，
    // 见 `fill_progress_pill`；与性能/磁盘/音乐卡同一条绘制口径）
    if pl.id == 6000 {
        let r = pl.rect;
        return fill_progress_pill(
            g,
            D2D_RECT_F {
                left: r.x,
                top: r.y,
                right: r.right(),
                bottom: r.bottom(),
            },
            fill_pct,
            pal.track,
            pal.fill,
        );
    }

    // 数字位
    if (4000..4010).contains(&pl.id) {
        let i = (pl.id - 4000) as usize;
        let spec = TextSpec {
            s: String::new(),
            size: t.num_fs,
            line_h: t.num_lh,
            weight: 600,
            wrap: false,
            align: 0,
            tabular: true,
            spacing_em: t.spacing_em,
        };
        let col = if mode == PomoMode::Done {
            pal.muted
        } else {
            pal.fg
        };
        // 滚动数字：只画正文，没有阴影/模糊副本
        return draw_digit(
            g,
            te,
            pl.rect.x,
            pl.rect.y,
            pl.rect.w,
            t.num_lh,
            p.idx(i, now),
            &spec,
            col,
        );
    }

    // 按钮：1px 26% 描边 + 文字
    if (6100..6200).contains(&pl.id) && hovering(g, &pl.rect) {
        // hover：−/+ 从 fg55 提到 fg（CSS `.pm-flank:hover { color: var(--fg) }`）
        // 文字在下面统一画，这里只记一个"要提亮"的标记
    }
    if (6200..6300).contains(&pl.id) {
        // 边框必须落在设备像素上：CSS 会把 1px 边框吸附到整行（参考图 y=81 是纯色 82），
        // 跟着分数坐标画会摊成两行各 13%，看着像「没有边框」。
        let px = pl.rect.x.round();
        let py = pl.rect.y.round();
        let pw = pl.rect.w.round();
        let ph = pl.rect.h.round();
        let hov = hovering(g, &pl.rect);
        if hov {
            set_color(g, pal.fg_soft)?;
            fill_round(
                g,
                D2D_RECT_F {
                    left: px + 0.5,
                    top: py + 0.5,
                    right: px + pw - 0.5,
                    bottom: py + ph - 0.5,
                },
                6.0, // 按钮圆角（CSS 0.375rem @16px = 6）
            )?;
        }
        set_color(g, if hov { pal.fg44 } else { pal.badge_border })?;
        stroke_round(
            g,
            D2D_RECT_F {
                left: px + 0.5,
                top: py + 0.5,
                right: px + pw - 0.5,
                bottom: py + ph - 0.5,
            },
            6.0,
            1.0,
        )?;
        // 图标（2026-11-29 用户：按钮里的汉字换成音乐卡同款 ▶/⏸，另两态用 ↺/←）
        let name = match pl.id - 6200 {
            0 => "play",
            1 => {
                if matches!(mode, PomoMode::Paused) {
                    "play"
                } else {
                    "pause"
                }
            }
            2 => "reset",
            _ => "back",
        };
        let ic = icon(name);
        let sz = t.btn_ic;
        let s = sz / 24.0;
        // 图标盒同样吸附整像素：描边圆角在分数坐标上会糊成两行
        let cx = px + (pw - sz) / 2.0;
        let cy = py + (ph - sz) / 2.0;
        set_color(g, pal.fg)?;
        stroke_path(g, &Path::svg(ic.stroke).scale(cx, cy, s), t.btn_stroke * s, true)?;
        // 实心部分后画：重置箭头的三角头要盖住圆弧端帽
        if let Some(fill_d) = ic.fill {
            fill_path(g, &Path::svg(fill_d).scale(cx, cy, s))?;
        }
    }

    if let Some(spec) = pl.text() {
        // 「−」/「+」用 55% 前景；阶段文字与数字满色
        let color = match pl.id {
            6100 | 6101 => pal.fg55,
            6002 => pal.muted,
            _ => pal.fg,
        };
        let lay = te.layout_spec(spec, pl.rect.w, spec.line_h + 8.0, TextMode::Clip)?;
        let id = pl.id;
        // 文字在自己的盒里居中（模拟 text-align:center）
        let tw = te.measure(spec, 0.0).0;
        let dx = ((pl.rect.w - tw) / 2.0).max(0.0);
        // 按钮里 `place-items:center` 居中的是**行盒**，这里用字面框把文字摆到视觉中线
        // DWrite 在给足行盒高度时自己会把行放进盒里，不需要再补偏移
        // ± 的字形补偿见 `dy`；阶段文字/数字沿用 0
        let dy = if (6100..6200).contains(&id) {
            // `.pm-flank` 是 28×28 的 grid 盒、`place-items:center` 居中的是**行盒**，
            // 而且它的内容盒要扣掉 padding-bottom 0.15rem(2.4)：
            // (28 − 2.4 − 16) / 2 = 4.8 —— 少了这一档 −/+ 会整体高 4.8px
            (pl.rect.h - t.flank_pad_b - spec.line_h) / 2.0
        } else {
            0.0
        };
        // 阶段文字 / − +：只画正文（不再叠模糊影子）
        set_color(
            g,
            if id == 6200 + 1 || id == 6200 + 2 || id == 6200 || id == 6200 + 3 {
                pal.fg
            } else {
                color
            },
        )?;
        unsafe {
            g.d2d.DrawTextLayout(
                Vector2 {
                    X: pl.rect.x + dx,
                    Y: pl.rect.y + dy,
                },
                &lay,
                &g.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }
    for c in &pl.children {
        paint_tree(g, te, pal, t, p, c, mode, now, fill_pct)?;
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
        "{}id={:<5} {:<20} x={:7.2} y={:7.2} w={:7.2} h={:7.2}",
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

pub fn tree_hook(t: &Tokens, p: &Pomo, mode: PomoMode, now: Instant) -> Node {
    tree(t, p, mode, now)
}

pub fn paint_static(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    p: &Pomo,
    now: Instant,
) -> Result<()> {
    paint(g, te, pal, t, p, now, None)
}

const _: () = {
    let _ = ROLL_MS;
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mmss_向上取整到秒() {
        let now = Instant::now();
        let mut p = Pomo::new();
        p.dur = 25;
        // 设定态：剩满 25 分钟
        assert_eq!(p.mmss(now), [2, 5, 0, 0]);
        // 运行中剩 59.2 秒 → 向上取整 60 → 01:00
        p.mode = PomoMode::Run;
        p.end_at = Some(now + Duration::from_millis(59_200));
        assert_eq!(p.mmss(now), [0, 1, 0, 0]);
        // 剩 0 → 00:00
        p.end_at = Some(now - Duration::from_millis(1));
        assert_eq!(p.mmss(now), [0, 0, 0, 0]);
    }

    #[test]
    fn 进度百分比从零到百() {
        let now = Instant::now();
        let mut p = Pomo::new();
        assert!((p.pct(now) - 0.0).abs() < 0.01, "设定态应为 0");
        p.mode = PomoMode::Run;
        p.end_at = Some(now + Duration::from_millis(p.total_ms() as u64 / 2));
        assert!(
            (p.pct(now) - 50.0).abs() < 0.5,
            "过半应为 50，实际 {}",
            p.pct(now)
        );
        p.end_at = Some(now);
        assert!((p.pct(now) - 100.0).abs() < 0.01);
    }

    #[test]
    fn 运行到点自动完成() {
        let now = Instant::now();
        let mut p = Pomo::new();
        p.dur = 5;
        p.remain_ms = 5.0 * 60000.0;
        p.start(now);
        assert_eq!(p.eff_mode(now), PomoMode::Run);
        let later = now + Duration::from_secs(301);
        assert_eq!(p.eff_mode(later), PomoMode::Done, "到点应自动 done");
        assert_eq!(p.remain(later), 0.0);
        assert!((p.pct(later) - 100.0).abs() < 0.01);
    }

    #[test]
    fn 暂停与继续保住剩余时间() {
        let now = Instant::now();
        let mut p = Pomo::new();
        p.dur = 25;
        p.start(now);
        let t1 = now + Duration::from_secs(60);
        p.toggle(t1);
        assert_eq!(p.mode, PomoMode::Paused);
        let left = p.remain_ms;
        assert!(
            (left - 24.0 * 60000.0).abs() < 1000.0,
            "暂停应记住约 24 分钟，实际 {left}"
        );
        // 暂停期间不流逝
        let t2 = t1 + Duration::from_secs(30);
        assert_eq!(p.remain(t2), left);
        p.toggle(t2);
        assert_eq!(p.mode, PomoMode::Run);
        assert!((p.remain(t2) - left).abs() < 1.0);
    }

    #[test]
    fn 秒数变化才有滚动() {
        let now = Instant::now();
        let mut p = Pomo::new();
        p.mode = PomoMode::Run;
        p.end_at = Some(now + Duration::from_secs(60));
        p.shown = [0, 1, 0, 0];
        p.tick(now);
        assert!(!p.animating(now), "秒数没变不该起滚动");
        // 到 00:59 只剩一位变
        p.end_at = Some(now + Duration::from_millis(59_000));
        p.tick(now);
        assert!(p.rolls[3].is_some(), "个位应起滚动");
        assert!(p.animating(now));
    }
}

/// 番茄钟可点区域
pub enum Hit {
    /// −（缩短 5 分钟）
    Minus,
    /// +（延长 5 分钟）
    Plus,
    /// 底部动作按钮（0 开始 / 1 暂停-继续 / 2 重设 / 3 回到设定）
    Act(u32),
}

pub fn hit(te: &TextEngine, t: &Tokens, p: &Pomo, now: Instant, x: f32, y: f32) -> Option<Hit> {
    let tr = tree(t, p, p.mode, now);
    let mut m: &TextEngine = te;
    let pl = minicard_draw::layout::layout(&tr, (t.w, t.h), &mut m);
    let id = minicard_draw::layout::hit_id(&pl, x, y)?;
    match id {
        6100 => Some(Hit::Minus),
        6101 => Some(Hit::Plus),
        _ if (6200..6300).contains(&id) => Some(Hit::Act(id - 6200)),
        _ => None,
    }
}

#[cfg(test)]
mod countdown_roll_tests {
    use super::*;
    use crate::roll::cell_char;
    use std::time::Duration;

    /// 倒计时每次「减一」都要**往下**滚一格：30→29 的个位是 0→9，
    /// 只许经过补的 9（格 0），不能顺着 1..8 一路走 —— 那就是「先跳到 9」。
    /// 25:00 → 24:59：秒十位 0→5 是跨 5 格，必须**直接落位**，
    /// 不许绕补格闪一下 9（那会显示成 24:99）。
    #[test]
    fn 秒十位跨多位直接落位() {
        let t0 = Instant::now();
        let mut p = Pomo::new();
        p.start(t0);
        let t1 = t0 + Duration::from_millis(1000);
        p.tick(t1);
        let mut seen = Vec::new();
        for k in 0..=20 {
            let now = t1 + Duration::from_millis(k * 15);
            let idx = p.idx(2, now);
            let ch = cell_char(idx.round() as i32);
            if seen.last() != Some(&ch) {
                seen.push(ch);
            }
        }
        assert_eq!(
            seen,
            vec!['5'],
            "秒十位轨迹 {:?}（应直接是 5，不许经过 9）",
            seen
        );
    }

    #[test]
    fn 倒计时减一不绕远路() {
        let t0 = Instant::now();
        let mut p = Pomo::new();
        p.mode = PomoMode::Run;
        p.remain_ms = 30_000.0;
        p.end_at = Some(t0 + Duration::from_millis(30_000));
        p.tick(t0);
        let t1 = t0 + Duration::from_millis(1000); // 30s → 29s
        p.tick(t1);
        let mut seen = Vec::new();
        for k in 0..=20 {
            let now = t1 + Duration::from_millis(k * 15);
            let idx = p.idx(3, now);
            let ch = cell_char(idx.round() as i32);
            if seen.last() != Some(&ch) {
                seen.push(ch);
            }
        }
        assert_eq!(
            seen,
            vec!['0', '9'],
            "个位轨迹 {:?}（应 0→9，不许经过 1..8）",
            seen
        );
        let end = t1 + Duration::from_millis(400);
        let idx = p.idx(3, end);
        assert!(
            (idx - 10.0).abs() < 0.01,
            "滚完应归到 9 的规范格 10，实得 {idx}"
        );
    }
}

#[cfg(test)]
mod buttons_and_track_tests {
    use super::*;

    /// 树里每个节点的 (id, 文本)；非文本节点给 None。
    fn walk(n: &Node, out: &mut Vec<(u32, Option<String>)>) {
        let s = match &n.content {
            minicard_draw::layout::Content::Text(t) => Some(t.s.clone()),
            _ => None,
        };
        out.push((n.id, s));
        for c in &n.children {
            walk(c, out);
        }
    }

    /// 2026-11-29 用户「把按钮里面的中文汉字换成跟音乐卡一样的继续和暂停标志」：
    /// 三种带按钮的模式里，6200..6300 只承担盒与命中，不许再挂文字（图标由 paint 画）。
    #[test]
    fn 按钮节点不再挂汉字() {
        let t = Tokens::pomo(120.0, 120.0);
        let now = Instant::now();
        let mut p = Pomo::new();
        for mode in [PomoMode::Set, PomoMode::Run, PomoMode::Paused, PomoMode::Done] {
            p.mode = mode;
            p.end_at = None;
            if mode == PomoMode::Run {
                p.end_at = Some(now + Duration::from_millis(600_000));
            }
            let eff = p.eff_mode(now);
            let tree = tree_hook(&t, &p, eff, now);
            let mut nodes = Vec::new();
            walk(&tree, &mut nodes);
            let btns: Vec<_> = nodes
                .iter()
                .filter(|(id, _)| (6200..6300).contains(id))
                .collect();
            let want = match eff {
                PomoMode::Set => 1,
                PomoMode::Run | PomoMode::Paused => 2,
                PomoMode::Done => 1,
            };
            assert_eq!(btns.len(), want, "{eff:?} 态按钮数");
            for (id, s) in btns {
                assert!(s.is_none(), "{eff:?} 态按钮 id={id} 里还有文字 {s:?}");
            }
        }
    }

    /// 2026-11-29 用户「小条位置没有在数字和下面按钮的正中间」：
    /// 1× 离屏实测条上方墨迹 4px / 下方 8px → 条上外边距 +2、按钮上外边距 6→4，
    /// 数字墨迹下探（34px 字号约 3.8px）之后两边视觉各 6px；按钮行 y 不动。
    /// 二改（图标太小）：图标盒 18→22，▶ 路径另放大 1.15。
    #[test]
    fn 进度条居中补偿与图标尺寸() {
        let t = Tokens::pomo(120.0, 120.0);
        assert!((t.track_mt - 2.0).abs() < 0.01, "track_mt = {:.2}", t.track_mt);
        assert!((t.acts_mt - 4.0).abs() < 0.01, "acts_mt = {:.2}", t.acts_mt);
        assert!((t.btn_ic - 24.0).abs() < 0.01, "btn_ic = {:.2}", t.btn_ic);
        // 条的上下留白合计（含列 gap 各 2）= 4 + 6：条在盒坐标里整体下移 2px
        assert!(
            (t.track_mt + t.acts_mt).abs() < 6.01,
            "两条外边距之和应仍是 6（原 0 + 6）"
        );
    }
}
