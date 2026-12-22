//! 日历卡：旧 WebView 版（已删除）的 `web/card.html` 的 `.card-cal` / `.cal-*` 搬到 D2D（240×180）。
//!
//! 结构：标题行（年/月 + 今日节日 + ‹ ›）· 星期行（周一起始）· 6×7 网格（当天有强调色圆角块）。
//! 网格行数按月份算（5 或 6 行），跨月格子 32% 不透明。

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, D2D1_INTERPOLATION_MODE_LINEAR};

use minicard_draw::color::Palette;
use minicard_draw::layout::{layout, Align, Dim, Dir, Justify, Node, Placed, TextSpec};
use minicard_draw::paint::{fill_round, set_color, stroke_path, stroke_round};
use minicard_draw::path::Path;
use minicard_draw::text::{draw_text, Mode as TextMode, TextEngine};
use minicard_shell::gfx::Gfx;

#[derive(Clone, Debug)]
pub struct Cell {
    pub day: u32,
    pub other: bool,
    pub today: bool,
}

/// 翻月页进场时长（2026-11-09 用户要求「慢一点、方向要明显」：200→320ms = 仓库 slow 档）
pub const FLIP_MS: f32 = 320.0;
/// 翻月位移（CSS 的 `CAL_FLIP_DX`；16→64px，约卡宽 27%，左/右方向一眼能看出来）
pub const FLIP_DX: f32 = 64.0;
/// 翻月页淡入起点（0.2→0.35：位移过程中也看得见新页，不然只有「闪」没有「滑」）
pub const FLIP_ALPHA0: f32 = 0.35;
/// 头部（标题 + 节日）上下滚动时长：与时钟数字滚动同一条曲线（easeOutQuart / 300ms），
/// 「像上下滚动数字的那种」——旧字滚出、新字滚入。
pub const ROLL_MS: f32 = 300.0;

#[derive(Clone, Debug)]
pub struct Calendar {
    pub year: i32,
    pub month: u32,
    pub holiday: String,
    pub cells: Vec<Cell>,
    /// 翻月动画方向（+1 下月 / −1 上月）与起点；`None` = 不动画（跨天刷新走这条）
    pub flip_dir: i32,
    pub flip_t0: Option<std::time::Instant>,
    /// 导航按钮按压动画（−1 ‹ / +1 ›）
    pub tap_side: i32,
    pub tap_t0: Option<std::time::Instant>,
    /// 头部上下滚动：方向 + 起点 + 旧标题/节日（跨天刷新不滚，翻月才滚）
    pub roll_dir: i32,
    pub roll_t0: Option<std::time::Instant>,
    pub roll_prev_title: String,
    pub roll_prev_holiday: String,
}

impl Calendar {
    /// 翻月进场：新的一页从 `dir*(+64px)` 滑到位，同时 0.35 → 1 淡入（320ms）
    pub fn flip(&mut self, dir: i32) {
        if dir == 0 {
            return;
        }
        self.flip_dir = dir;
        self.flip_t0 = Some(std::time::Instant::now());
    }

    /// 头部上下滚动：旧标题/节日沿 `dir` 的垂直方向滚出，新字从反方向滚入（200ms）。
    /// `dir > 0`（下月，页从右滑入）→ 旧字向上、新字从下；`dir < 0` 反过来。
    pub fn roll_header(&mut self, prev_title: String, prev_holiday: String, dir: i32) {
        if dir == 0 {
            return;
        }
        self.roll_dir = dir;
        self.roll_prev_title = prev_title;
        self.roll_prev_holiday = prev_holiday;
        self.roll_t0 = Some(std::time::Instant::now());
    }

    /// 按钮按压：0.86 → 1.06 → 1（200ms）
    pub fn tap(&mut self, side: i32) {
        self.tap_side = side;
        self.tap_t0 = Some(std::time::Instant::now());
    }

    /// 这一刻的翻月进度：(位移 dx, 不透明度, 是否还在跑)
    pub fn flip_state(&self, now: std::time::Instant) -> (f32, f32, bool) {
        let Some(t0) = self.flip_t0 else {
            return (0.0, 1.0, false);
        };
        let ms = now.duration_since(t0).as_secs_f32() * 1000.0;
        let u = (ms / FLIP_MS).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - u).powi(4); // easeOutQuart，与 JS 同一曲线
        let from = if self.flip_dir > 0 { FLIP_DX } else { -FLIP_DX };
        (from * (1.0 - e), FLIP_ALPHA0 + (1.0 - FLIP_ALPHA0) * e, u < 1.0)
    }

    /// 头部滚动的这一刻：(旧字 dy, 新字 dy, 是否还在跑)。`band_h` = 头部文字带高度。
    /// 两个 dy 之和恒为 0：同一条「滚轮」，旧字滚出多少、新字就滚入多少。
    pub fn roll_amount(
        &self,
        now: std::time::Instant,
        band_h: f32,
    ) -> (f32, f32, bool) {
        let Some(t0) = self.roll_t0 else {
            return (0.0, 0.0, false);
        };
        let u = (now.duration_since(t0).as_secs_f32() * 1000.0 / ROLL_MS).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - u).powi(4);
        let (old_dy, new_dy) = if self.roll_dir > 0 {
            (-band_h * e, band_h * (1.0 - e))
        } else {
            (band_h * e, -band_h * (1.0 - e))
        };
        (old_dy, new_dy, u < 1.0)
    }

    /// 按钮按压缩放系数（不在动画里返回 1.0）
    pub fn tap_scale(&self, side: i32, now: std::time::Instant) -> f32 {
        let Some(t0) = self.tap_t0 else {
            return 1.0;
        };
        if self.tap_side != side {
            return 1.0;
        }
        let u = (now.duration_since(t0).as_secs_f32() * 1000.0 / 200.0).clamp(0.0, 1.0);
        // calTap：0% 0.86 → 55% 1.06 → 100% 1
        if u < 0.55 {
            0.86 + (1.06 - 0.86) * (u / 0.55)
        } else {
            1.06 - 0.06 * ((u - 0.55) / 0.45)
        }
    }

    /// 还有动效在跑？主循环据此保持每显示帧重绘
    pub fn animating(&self, now: std::time::Instant) -> bool {
        if let Some(t0) = self.flip_t0 {
            if now.duration_since(t0).as_secs_f32() * 1000.0 < FLIP_MS {
                return true;
            }
        }
        if let Some(t0) = self.roll_t0 {
            if now.duration_since(t0).as_secs_f32() * 1000.0 < ROLL_MS {
                return true;
            }
        }
        if let Some(t0) = self.tap_t0 {
            if now.duration_since(t0).as_secs_f32() * 1000.0 < 200.0 {
                return true;
            }
        }
        false
    }
}

impl Calendar {
    pub fn title(&self) -> String {
        format!("{}年{}月", self.year, self.month)
    }

    /// 从「今天是几号」推出整月网格（周一起始）——与 `calPageHtml` 同口径：
    /// `offset = (day_of_week(1号) + 6) % 7`、`total = ceil((offset+天数)/7)*7`。
    pub fn build(
        year: i32,
        month: u32,
        first_weekday: u32,
        days_in_month: u32,
        today: u32,
    ) -> Self {
        let offset = (first_weekday + 6) % 7;
        let total = ((offset + days_in_month + 6) / 7) * 7;
        let mut cells = Vec::with_capacity(total as usize);
        for i in 0..total {
            let d = i as i32 - offset as i32 + 1;
            if d < 1 {
                // 上月末：JS 用 `new Date(y, m, i - offset + 1)` 自动归一，**数字要照常显示**
                // （只是 32% 不透明）。留空是我第一版的错，整卡差 7.7% 就是这个。
                let prev = days_in_month_of(year, if month > 1 { month - 1 } else { 12 });
                cells.push(Cell {
                    // d 是负数（-2/-1…）：上月天数 + d 就是上月的日号
                    day: (prev as i32 + d) as u32,
                    other: true,
                    today: false,
                });
            } else if d as u32 > days_in_month {
                cells.push(Cell {
                    day: (d as u32 - days_in_month),
                    other: true,
                    today: false,
                });
            } else {
                cells.push(Cell {
                    day: d as u32,
                    other: false,
                    today: d as u32 == today,
                });
            }
        }
        Self {
            year,
            month,
            holiday: String::new(),
            cells,
            flip_dir: 0,
            flip_t0: None,
            tap_side: 0,
            tap_t0: None,
            roll_dir: 0,
            roll_t0: None,
            roll_prev_title: String::new(),
            roll_prev_holiday: String::new(),
        }
    }
}

/// 星期几（0=周日）—— Sakamoto 公式
pub fn weekday(y: i32, m: u32, d: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    ((yy + yy / 4 - yy / 100 + yy / 400 + T[(m - 1) as usize] + d as i32) % 7) as u32
}

/// 公历节日（口径同已删除的旧 WebView 版 `card.html:FEST_SOLAR`）
fn fest_solar(m: u32, d: u32) -> Option<&'static str> {
    Some(match (m, d) {
        (1, 1) => "元旦",
        (2, 14) => "情人节",
        (3, 8) => "妇女节",
        (3, 12) => "植树节",
        (4, 1) => "愚人节",
        (5, 1) => "劳动节",
        (5, 4) => "青年节",
        (6, 1) => "儿童节",
        (7, 1) => "建党节",
        (8, 1) => "建军节",
        (9, 10) => "教师节",
        (10, 1) => "国庆节",
        (12, 24) => "平安夜",
        (12, 25) => "圣诞节",
        _ => return None,
    })
}

/// 农历节日（口径同已删除的旧 WebView 版 `card.html:FEST_LUNAR`）
///
/// 增补口径（0.1.3）：中元节 / 寒衣节 / 下元节是传统祭祀三节，此前表里没有，
/// 2026-11-09（农历十月初一）寒衣节当天卡面空白就是这个缺口。
/// 注意：清明 / 冬至属**节气**（公历日期每年浮动），不在本表；见 `holiday()` 注释。
fn fest_lunar(m: u32, d: u32) -> Option<&'static str> {
    Some(match (m, d) {
        (1, 1) => "春节",
        (1, 15) => "元宵节",
        (2, 2) => "龙抬头",
        (5, 5) => "端午节",
        (7, 7) => "七夕节",
        (7, 15) => "中元节",
        (8, 15) => "中秋节",
        (9, 9) => "重阳节",
        (10, 1) => "寒衣节",
        (10, 15) => "下元节",
        (12, 8) => "腊八节",
        (12, 23) => "小年",
        _ => return None,
    })
}

/// 第 n 个星期 wd 的日号（wd: 0=周日）
fn nth_weekday(y: i32, m: u32, wd: u32, n: u32) -> u32 {
    let first = weekday(y, m, 1);
    1 + ((wd + 7 - first) % 7) + (n - 1) * 7
}

/// 当天节日标签（空串 = 没有）。顺序与已删除的旧 WebView 版 `card.html:holidayOf` 一致：
/// 明天正月初一 → 除夕；农历节日；位次节日；公历节日。
///
/// 尚未收录**节气**（清明 / 冬至 / 立春…）——节气日期逐年浮动，需要一套太阳黄经算法，
/// 不是查表能对的；待做，别用固定公历日期近似（会在多数年份差一天）。
pub fn holiday(y: i32, m: u32, d: u32) -> String {
    use crate::lunar::solar_to_lunar;
    // 除夕：明天是农历正月初一
    let (ny, nm, nd) = if d >= days_in_month_of(y, m) {
        if m == 12 {
            (y + 1, 1, 1)
        } else {
            (y, m + 1, 1)
        }
    } else {
        (y, m, d + 1)
    };
    if let Some(l) = solar_to_lunar(ny, nm, nd) {
        if l.month == 1 && l.day == 1 {
            return "除夕".to_string();
        }
    }
    if let Some(l) = solar_to_lunar(y, m, d) {
        if !l.leap {
            if let Some(s) = fest_lunar(l.month, l.day) {
                return s.to_string();
            }
        }
    }
    if m == 5 && d == nth_weekday(y, 5, 0, 2) {
        return "母亲节".to_string();
    }
    if m == 6 && d == nth_weekday(y, 6, 0, 3) {
        return "父亲节".to_string();
    }
    if m == 11 && d == nth_weekday(y, 11, 4, 4) {
        return "感恩节".to_string();
    }
    fest_solar(m, d).unwrap_or("").to_string()
}

pub struct Tokens {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub radius: f32,
    pub pad_v: f32,
    pub pad_h: f32,
    pub body_gap: f32,
    pub head_gap: f32,
    pub lead_gap: f32,
    pub title_fs: f32,
    pub title_lh: f32,
    pub holiday_fs: f32,
    pub holiday_lh: f32,
    /// 节日相对标题的**墨迹底边补偿**（向下，DIP）。
    ///
    /// 2026-11-23 时为「13px/500 的节日底边比 16px/600 的标题浅约 0.5px」补过 0.03125r；
    /// 2026-11-26 用户要求节日「跟年月日同一行、字体也一样大小」→ `holiday_fs` 提到与标题
    /// 同档（1.0r），两个字号下探量一致（DWrite overhang 实测差 <0.1px），补偿归零。
    /// 保留字段（不再改绘制几何）只为探针 `MC_CAL_HOLIDAY_DY` A/B 与回归记录可追溯。
    pub holiday_dy: f32,
    pub nav_btn: f32,
    pub nav_gap: f32,
    pub nav_r: f32,
    pub chev: f32,
    pub page_gap: f32,
    pub wd_fs: f32,
    pub wd_lh: f32,
    pub day_fs: f32,
    pub day_lh: f32,
    /// 日号字距（em，CSS `letter-spacing`）。两位数的两块「数字-数字」之间会跟着收/放；
    /// 今日块做正方形后内宽只有 19，靠它把两位数（最宽 ink 15.2）收出左右各 ~2px 的呼吸。
    pub day_track: f32,
    /// 今日块边长（正方形）。上界被 6 行月份的行高（18.8）卡死：19 是刚好塞满一行、
    /// 又不贴上下两行数字的极限（2026-11-11 用户「小框尽量保证正方形」）。
    pub chip_h: f32,
    /// 今日块宽度 —— 与高度同值，保持正方形（用户 2026-11-11：别再「微扁」）。
    pub chip_w: f32,
    pub chip_r: f32,
}

impl Tokens {
    pub fn cal(w: f32, h: f32) -> Self {
        let k = (w / 240.0).min(h / 180.0).clamp(0.4, 2.5);
        let r = 16.0 * k;
        Self {
            w,
            h,
            r,
            radius: 1.0 * r,
            pad_v: 0.625 * r,
            pad_h: 0.75 * r,
            body_gap: 0.25 * r,
            head_gap: 0.375 * r,
            lead_gap: 0.4375 * r,
            title_fs: 1.0 * r,
            title_lh: 1.0 * r * 1.3,
            // 2026-11-26 用户：「节日显示放在跟年月日同一行 字体也一样大小」。
            // 节日与标题同档（1.0r / 行盒 1.3r），不再是小一号的注脚；
            // 同字号后两者墨迹底边自然共线，holiday_dy 归零（见字段注释）。
            holiday_fs: 1.0 * r,
            holiday_lh: 1.0 * r * 1.3,
            holiday_dy: 0.0,
            nav_btn: 1.25 * r,
            nav_gap: 0.125 * r,
            nav_r: 0.375 * r,
            chev: 0.75 * r,
            page_gap: 0.25 * r,
            wd_fs: 0.75 * r,
            wd_lh: 0.75 * r * 1.4,
            // 日号 14 → 13：今日块收回正方形（宽 21 → 19）后，两位数的 ink 要留出
            // 左右各 ~2px。13px 下最宽（30）ink ≈ 15.2，19 的正方形里左右各 1.9；
            // 14px 时 ink 16.3，只剩 1.3 —— 就是用户 2026-11-10 说的「右边快贴上了」。
            day_fs: 0.75 * r,
            day_lh: 0.75 * r * 1.25,
            // 两位数之间略收一档（-0.03em ≈ -0.39px）：等宽数字的 advance 是满的，
            // 「11 / 17」这类两根竖笔的串看着比「10 / 30」松；收一点两档观感才一致，
            // 同时给正方形里的最宽两位数（30）再多让出半像素呼吸。
            day_track: -0.03,
            // 1.375r(22) 高会把 22 高的行塞满 → 上下两行数字贴着方块（用户：空隙太小、比例不好看）。
            // 1.1875r(19) 留出约 3px 呼吸，方框里的数字也松快些；圆角按比例 6。
            chip_h: 1.1875 * r,
            // 正方形：宽=高=19（高度被 6 行月份的行高 18.8 卡死，只能收宽度）
            chip_w: 1.1875 * r,
            chip_r: 0.375 * r,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    c: &Calendar,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    g.begin()?;
    paint_body(g, te, pal, t, c, glass)?;
    g.end()
}

/// 只画内容，假设帧已经 begin。主界面预览用。
#[allow(clippy::too_many_arguments)]
pub fn paint_body(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    c: &Calendar,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    let tree = tree(t, c);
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
        // 翻月：页（星期行 + 网格）从 dir·64px 滑到位、0.35 → 1 淡入（320ms）；
        // 头部：标题/节日走「上下滚动」（旧字滚出、新字滚入，200ms）；
        // 两者共用同一 t0（点击时同时起跑），但各自动各自的层，互不叠加变换。
        let now = std::time::Instant::now();
        let (dx, alpha, flipping) = c.flip_state(now);
        let (old_dy, new_dy, rolling) = c.roll_amount(now, t.title_lh);

        // ① 除「翻月页」和「头部标题/节日」之外的一切（‹›、hover、卡内其余）
        paint_tree(g, te, pal, t, c, &placed, Part::Chrome, now)?;

        // ② 翻月页：横向位移 + 淡入；静止时直接画
        if flipping {
            let mut old = windows_numerics::Matrix3x2::default();
            g.d2d.GetTransform(&mut old);
            let m = windows_numerics::Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: dx,
                M32: 0.0,
            } * old;
            g.d2d.SetTransform(&m);
            g.push_opacity(alpha)?;
            paint_tree(g, te, pal, t, c, &placed, Part::Page, now)?;
            g.pop_opacity();
            g.d2d.SetTransform(&old);
        } else {
            paint_tree(g, te, pal, t, c, &placed, Part::Page, now)?;
        }

        // ③ 头部标题/节日：滚动时两代文字同时画（裁在头部文字带里）
        draw_header_text(g, te, pal, t, c, &placed, new_dy, old_dy, rolling)?;
        g.pop_clip();
        Ok(())
    }
}

/// `paint_tree` 的分层：翻月页与头部文字要分开做变换，别的元素保持静止
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// 除「翻月页」「头部标题/节日」之外的所有内容
    Chrome,
    /// 只画翻月页（星期行 + 日期网格 + 今日块）
    Page,
}

fn skip_part(part: Part, id: u32) -> bool {
    match part {
        Part::Chrome => is_page_id(id) || id == 9501 || id == 9502,
        Part::Page => !is_page_id(id),
    }
}

/// 从布局树里找某个 id 的节点（头部标题/节日、导航按钮定位用）
fn find_placed(p: &Placed, id: u32) -> Option<&Placed> {
    if p.id == id {
        return Some(p);
    }
    p.children.iter().find_map(|c| find_placed(c, id))
}

/// 头部两代文字的绘制（新字 + 滚动中的旧字）；滚动时裁在头部文字带内。
#[allow(clippy::too_many_arguments)]
fn draw_header_text(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    c: &Calendar,
    placed: &Placed,
    new_dy: f32,
    old_dy: f32,
    rolling: bool,
) -> Result<()> {
    let Some(title) = find_placed(placed, 9501) else {
        return Ok(());
    };
    let holiday = find_placed(placed, 9502);
    // 右边界：导航按钮左侧（用布局真值，别拿卡片宽硬算）
    let right = find_placed(placed, 9510)
        .map(|n| n.rect.x - t.head_gap)
        .unwrap_or(t.w - t.pad_h);
    let clip = D2D_RECT_F {
        left: title.rect.x,
        top: title.rect.y,
        right: right.max(title.rect.x + 1.0),
        bottom: title.rect.y + t.title_lh,
    };
    if rolling {
        g.push_clip_round(clip, 0.0)?;
    }
    // 旧字先画：它正在往上/往下滚出
    if rolling && !c.roll_prev_title.is_empty() {
        let spec = text_spec(&c.roll_prev_title, t.title_fs, t.title_lh, 400, 0);
        draw_card_text(
            g,
            te,
            &spec,
            title.rect.x,
            title.rect.y + old_dy,
            (clip.right - clip.left).max(1.0),
            pal.fg,
        )?;
    }
    if rolling && !c.roll_prev_holiday.is_empty() {
        if let Some(h) = holiday {
            let spec = text_spec(&c.roll_prev_holiday, t.holiday_fs, t.holiday_lh, 400, 0);
            draw_card_text(
                g,
                te,
                &spec,
                h.rect.x,
                h.rect.y + old_dy + t.holiday_dy,
                (clip.right - h.rect.x).max(1.0),
                pal.accent_mix,
            )?;
        }
    }
    // 新字：从反方向滚入
    if let Some(spec) = title.text() {
        draw_card_text(
            g,
            te,
            spec,
            title.rect.x,
            title.rect.y + new_dy,
            (clip.right - clip.left).max(1.0),
            pal.fg,
        )?;
    }
    if let Some(h) = holiday {
        if let Some(spec) = h.text() {
            draw_card_text(
                g,
                te,
                spec,
                h.rect.x,
                h.rect.y + new_dy + t.holiday_dy,
                (clip.right - h.rect.x).max(1.0),
                pal.accent_mix,
            )?;
        }
    }
    if rolling {
        g.pop_clip_round();
    }
    Ok(())
}

/// 卡片文字的统一绘制（布局 + 一次正文），`x/y` 是**行盒左上角**。
/// 返回值之外不改任何状态：调用方负责颜色/透明度层。
///
/// 2026-12-11 起走**统一的 v4 文字入口**（`draw_text`），与其余卡/Dock/主界面同一条
/// 覆盖率/混合/量化管线；原先给 D2D 纯覆盖率补 stem darkening 的两份低透明度偏移副本
/// （`embolden`）是针对旧栅格的补丁，新管线自己带 Skia gamma 混合，不再需要。
#[allow(clippy::too_many_arguments)]
fn draw_card_text(
    g: &Gfx,
    te: &TextEngine,
    spec: &TextSpec,
    x: f32,
    y: f32,
    w: f32,
    color: D2D1_COLOR_F,
) -> Result<()> {
    draw_text(
        g,
        spec,
        x + g.text_dx,
        y + g.text_dy,
        w,
        spec.line_h + 6.0,
        TextMode::Clip,
        color,
        te,
    )
}

fn text_node(s: &str, size: f32, lh: f32, weight: u16) -> Node {
    text_node_aligned(s, size, lh, weight, 0)
}

fn text_spec(s: &str, size: f32, lh: f32, weight: u16, align: u8) -> TextSpec {
    text_spec_tracked(s, size, lh, weight, align, 0.0)
}

/// 带字距的 spec（CSS `letter-spacing`）：只有日号用，见 `Tokens::day_track`
fn text_spec_tracked(
    s: &str,
    size: f32,
    lh: f32,
    weight: u16,
    align: u8,
    spacing_em: f32,
) -> TextSpec {
    TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align,
        tabular: true,
        spacing_em,
    }
}

/// `align`: 0 左 / 1 右 / 2 居中（走 DWrite 的文本对齐，盒子有多宽就按多宽居中）
fn text_node_aligned(s: &str, size: f32, lh: f32, weight: u16, align: u8) -> Node {
    Node::text(text_spec(s, size, lh, weight, align))
}

/// 同 [`text_node_aligned`]，多一个字距（日号用）
fn text_node_tracked(s: &str, size: f32, lh: f32, weight: u16, align: u8, spacing_em: f32) -> Node {
    Node::text(text_spec_tracked(s, size, lh, weight, align, spacing_em))
}

fn tree(t: &Tokens, c: &Calendar) -> Node {
    // 标题 + 节日（基线对齐）
    let lead = Node::new(Dir::Row)
        .style(move |s| {
            s.align(Align::Baseline)
                .gap(t.lead_gap)
                .size(Dim::Auto, Dim::Px(t.title_lh))
        })
        .child(text_node(&c.title(), t.title_fs, t.title_lh, 400).id(9501));
    let lead = if c.holiday.is_empty() {
        lead
    } else {
        lead.child(text_node(&c.holiday, t.holiday_fs, t.holiday_lh, 400).id(9502))
    };

    // 右：‹ ›（两个 20×20 按钮）
    let nav = Node::new(Dir::Row)
        .style(move |s| s.gap(t.nav_gap).align(Align::Center))
        .child(
            Node::new(Dir::Row)
                .id(9510)
                .style(move |s| s.size(Dim::Px(t.nav_btn), Dim::Px(t.nav_btn))),
        )
        .child(
            Node::new(Dir::Row)
                .id(9511)
                .style(move |s| s.size(Dim::Px(t.nav_btn), Dim::Px(t.nav_btn))),
        );

    let head = Node::new(Dir::Row)
        .style(move |s| {
            s.size(Dim::Pct(1.0), Dim::Px(t.title_lh))
                .align(Align::Center)
                .justify(Justify::Between)
                .gap(t.head_gap)
        })
        .child(lead)
        .child(nav);

    // 星期行
    let mut wd = Node::new(Dir::Row).style(move |s| s.size(Dim::Pct(1.0), Dim::Px(t.wd_lh)));
    for (i, w) in ["一", "二", "三", "四", "五", "六", "日"]
        .iter()
        .enumerate()
    {
        wd = wd.child(
            text_node_aligned(w, t.wd_fs, t.wd_lh, 400, 2)
                .id(9520 + i as u32)
                .style(|s| {
                    s.grow(1.0)
                        .basis(0.0)
                        .align(Align::Center)
                        .justify(Justify::Center)
                }),
        );
    }

    // 日期网格：每行 7 格，格内数字居中（today 的底色由绘制层垫）
    let n_rows = (c.cells.len() / 7).max(1);
    let mut grid = Node::new(Dir::Column).style(move |s| {
        s.size(Dim::Pct(1.0), Dim::Auto)
            .grow(1.0)
            .align(Align::Stretch)
    });
    for r in 0..n_rows {
        let mut row = Node::new(Dir::Row)
            .style(move |s| s.grow(1.0).basis(0.0).size(Dim::Pct(1.0), Dim::Auto));
        for col in 0..7 {
            let idx = r * 7 + col;
            let cell = c.cells.get(idx);
            // 跨月格子也要画数字（只是 32% 不透明）—— 留空会整卡差 7.7%
            let txt = cell.map(|x| x.day.to_string()).unwrap_or_default();
            let id = 9600 + idx as u32;
            let is_today = cell.map(|x| x.today && !x.other).unwrap_or(false);
            row = row.child(
                text_node_tracked(
                    &txt,
                    t.day_fs,
                    t.day_lh,
                    if is_today { 400 } else { 400 },
                    2,
                    t.day_track,
                )
                .id(id)
                .style(move |s| {
                    // 今日格的 `<i>` 是 19 高（宽 19，正方形），会把整格撑到 19 高（比普通格高 1.4），
                    // 居中后数字比邻居高 0.7px —— 这是 CSS/设计稿的实际行为，必须照做
                    let h = if is_today {
                        Dim::Px(t.chip_h)
                    } else {
                        Dim::Px(t.day_lh)
                    };
                    // 交叉轴居中要靠 **self_align**：写 align 只是设置「自己的子元素」怎么排，
                    // 父行的 align-items 默认 stretch 会把格子拉满行高、数字贴顶（差 2.5px）
                    s.grow(1.0)
                        .basis(0.0)
                        .size(Dim::Auto, h)
                        .self_align(Align::Center)
                        .justify(Justify::Center)
                }),
            );
        }
        grid = grid.child(row);
    }

    Node::new(Dir::Column)
        .style(move |s| {
            s.size(Dim::Px(t.w), Dim::Px(t.h))
                .pad([t.pad_v, t.pad_h, t.pad_v, t.pad_h])
        })
        .child(
            Node::new(Dir::Column)
                .style(move |s| s.grow(1.0).basis(0.0).gap(t.body_gap).align(Align::Stretch))
                .child(head)
                .child(
                    Node::new(Dir::Column)
                        .style(move |s| {
                            s.grow(1.0).basis(0.0).gap(t.page_gap).align(Align::Stretch)
                        })
                        .child(wd)
                        .child(grid),
                ),
        )
}

/// 把设计坐标吸附到**文字栅格**（= DWrite 吸基线的那个栅格：`dpi/96` 的设备像素）。
///
/// 为什么日号要吸：网格行高 `22.88`（`day_lh`+间隙）不是整数，每行落点差 0.12 的相位；
/// DWrite 把基线吸到整设备像素，于是同一个「块内居中」在不同行渲染出不同的留白 ——
/// 2026-12-11 实测（240×180，1×）：第 2/3 行 上 6 / 下 4，第 1/5 行 上 5 / 下 5。
/// 块顶与数字一起吸到同一栅格后，块高 19、行盒 15、dy 2 都是整数，
/// 基线恒为 `块顶+14`、墨迹恒占 `块顶+5..块顶+14`，19 高的块里上 5 下 5 恒定。
fn snap_text_y(g: &Gfx, y: f32) -> f32 {
    snap_to_ppd(y, g.dpi / 96.0)
}

/// [`snap_text_y`] 的口径本体（拆出来给单测，不依赖 D3D 设备）。
fn snap_to_ppd(y: f32, ppd: f32) -> f32 {
    let ppd = ppd.max(0.01);
    (y * ppd).round() / ppd
}

/// 按**设备像素步长**量化「把墨迹重心从 `base_cx` 移到 `target_cx`」的横向位移。
///
/// 真栅格画字的笔位会被 `snap_origin` 吸到整设备像素，所以分数 dx 直接喂给
/// `ink_center` 经常被 round 吞掉；但只要 dx 是整设备像素步长，每个字形的
/// 栅格掩码不变、只是整体平移，量到的重心也严格平移同一量。
fn centroid_dx_to_target(base_cx: f32, target_cx: f32, ppd: f32) -> f32 {
    let ppd = ppd.max(0.01);
    let step = 1.0 / ppd;
    ((target_cx - base_cx) / step).round() * step
}

/// 在候选横向位移 `dx` 下量当天数字的**真栅格墨迹重心** x（`None` = 量不到）。
fn today_centroid_x(
    g: &Gfx,
    te: &TextEngine,
    spec: &TextSpec,
    pl: &Placed,
    dx: f32,
) -> Option<f32> {
    let dy = (pl.rect.h - spec.line_h) / 2.0;
    let x = pl.rect.x + dx + g.text_dx;
    let y = snap_text_y(g, pl.rect.y + dy) + g.text_dy;
    te.ink_center(
        g,
        spec,
        x,
        y,
        pl.rect.w,
        spec.line_h + 6.0,
        TextMode::Clip,
    )
    .map(|(cx, _)| cx)
}

/// 今日文字与色块共用的横向落点：`(文字 dx, 最终墨迹重心 x)`。
///
/// 统一口径：两边都只认真栅格墨迹重心，不再混用 `GetOverhangMetrics` 外框。
/// 先量未微移（`dx=0`，即 `align=2` 的 advance 居中）时的真重心，按设备像素
/// 步长选 `dx` 把重心送到列心附近（残差 ≤ 半个设备像素），再量最终重心；
/// 文字按这个 `dx` 画、色块中心按这个最终重心摆（`paint_tree` 里只算一次共用）。
///
/// 为什么不能用列心：`align=2` 居的是 advance 盒，1× 下笔位还被 `snap_origin` 吸到整像素，
/// 墨迹落在哪里由「盒宽 − advance」的小数和字形左/右侧承决定 —— 2026-12-11 实测
/// 「11」墨迹外框中心 151.00、墨重心 151.66、列心 150.86：块按列心摆，眼睛看到的就是
/// 「框偏左」（右边紧）。外框只用来做粗居中会留下这半个像素级残差，所以文字位移
/// 也改走同一条真栅格重心通路（`TextEngine::ink_center`，覆盖率一阶矩）。
fn today_text_placement(g: &Gfx, te: &TextEngine, pl: &Placed) -> Option<(f32, f32)> {
    let spec = pl.text()?;
    let base_cx = today_centroid_x(g, te, spec, pl, 0.0)?;
    let target_cx = pl.rect.x + g.text_dx + pl.rect.w / 2.0;
    // 与 dw.rs 画字时的有效 ppd 同口径（含超采样与动画缩放）。
    let ppd = ((g.dpi / 96.0) * g.scale * g.text_scale()).max(0.01);
    let dx = centroid_dx_to_target(base_cx, target_cx, ppd);
    let cx = if dx == 0.0 {
        base_cx
    } else {
        today_centroid_x(g, te, spec, pl, dx)?
    };
    Some((dx, cx))
}

/// 鼠标是否落在某个矩形里（卡片内坐标）
fn hovering(g: &Gfx, r: &minicard_draw::layout::Rect) -> bool {
    match g.hover {
        Some((x, y)) => x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h,
        None => false,
    }
}

/// 翻月动画只动「星期行 + 日期网格」（已删除的旧 WebView 版 `card.html` 里是 `.cal-page`）
fn is_page_id(id: u32) -> bool {
    (9520..9530).contains(&id) || (9600..9800).contains(&id)
}

fn paint_tree(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    c: &Calendar,
    pl: &Placed,
    part: Part,
    now: std::time::Instant,
) -> Result<()> {
    let skip_self = skip_part(part, pl.id);
    // 导航按钮：1px 描边吸附 + 居中箭头
    if !skip_self && (pl.id == 9510 || pl.id == 9511) {
        let px = pl.rect.x.round();
        let py = pl.rect.y.round();
        let pw = pl.rect.w.round();
        let ph = pl.rect.h.round();
        // 按压动画：整枚箭头以按钮中心为原点缩放（calTap 0.86 → 1.06 → 1）
        let tap_k = c.tap_scale(if pl.id == 9510 { -1 } else { 1 }, now);
        let sz = t.chev * tap_k;
        let s = sz / 24.0;
        let cx = px + (pw - sz) / 2.0;
        let cy = py + (ph - sz) / 2.0;
        let d = if pl.id == 9510 {
            "M14.5 6l-6 6 6 6"
        } else {
            "M9.5 6l6 6-6 6"
        };
        if hovering(g, &pl.rect) {
            set_color(g, pal.fg_soft)?;
            fill_round(
                g,
                D2D_RECT_F {
                    left: px as f32,
                    top: py as f32,
                    right: (px + pw) as f32,
                    bottom: (py + ph) as f32,
                },
                6.0,
            )?;
        }
        let p = Path::svg(d).scale(cx, cy, s);
        set_color(
            g,
            if hovering(g, &pl.rect) {
                pal.fg
            } else {
                pal.muted
            },
        )?;
        stroke_path(g, &p, 2.0 * s, true)?;
        return Ok(());
    }

    // 今日格横向落点只算一次：文字 dx 与色块中心共用同一组 (dx, cx)，
    // 不在两处各量一遍、更不能一处用重心一处用外框。
    let today_placement = if !skip_self && (9600..9700).contains(&pl.id) {
        let idx = (pl.id - 9600) as usize;
        if c.cells
            .get(idx)
            .map(|cell| cell.today && !cell.other)
            .unwrap_or(false)
        {
            today_text_placement(g, te, pl)
        } else {
            None
        }
    } else {
        None
    };

    // 日期格：today 先垫强调色圆角块，再画数字（数字走下面的通用文字分支）
    if !skip_self && (9600..9700).contains(&pl.id) {
        let idx = (pl.id - 9600) as usize;
        if let Some(cell) = c.cells.get(idx) {
            if cell.today && !cell.other {
                // 块 = chip_w×chip_h，纵向就是节点盒子（节点高已经设成 chip_h）。
                // 块顶吸附到文字栅格：与块内数字同一相位，否则 1× 下数字在某些行被吸低 1px
                // （见 `snap_text_y`；2026-12-11 用户「小数字没有在框的正中间」）。
                // 横向与文字**统一按真栅格墨迹重心**（见 `today_text_placement`）：
                // 文字位移先把重心送到列心附近，块心再咬住最终重心。1× 笔位吸整后
                // 墨迹常偏离列心 0.1~0.5px，只按列心摆块、或文字再叠外框 bias，
                // 都会变成「看着偏左」（2026-12-11 用户第二次反馈那一类问题）。
                let r = pl.rect;
                let top = snap_text_y(g, r.y);
                let left = today_placement
                    .map(|(_, cx)| cx - t.chip_w / 2.0)
                    .unwrap_or_else(|| r.x + (r.w - t.chip_w) / 2.0);
                set_color(g, pal.accent)?;
                fill_round(
                    g,
                    D2D_RECT_F {
                        left,
                        top,
                        right: left + t.chip_w,
                        bottom: top + t.chip_h,
                    },
                    t.chip_r,
                )?;
            }
        }
    }

    if let (false, Some(spec)) = (skip_self, pl.text()) {
        let is_today = {
            let idx = pl.id.saturating_sub(9600) as usize;
            (9600..9700).contains(&pl.id) && c.cells.get(idx).map(|x| x.today).unwrap_or(false)
        };
        let other = {
            let idx = pl.id.saturating_sub(9600) as usize;
            (9600..9700).contains(&pl.id) && c.cells.get(idx).map(|x| x.other).unwrap_or(false)
        };
        let color = if is_today {
            pal.on_accent
        } else if pl.id == 9502 {
            pal.accent_mix
        } else if (9520..9530).contains(&pl.id) {
            pal.muted
        } else {
            pal.fg
        };
        // 跨月格 32% 不透明：用颜色 alpha（套 opacity 层会叠加，实测 0.32 → 0.08）
        let color = if other {
            D2D1_COLOR_F { a: 0.32, ..color }
        } else {
            color
        };
        // 今日数字要在 chip_h 高的块里居中（普通格是 16.25 的行盒，直接画即可）。
        // 横向与色块统一：`align=2` 只居 advance 盒；这里改用真栅格墨迹重心定位
        // （`today_text_placement` 按设备像素步长选 dx，把重心送到列心附近），
        // 色块中心取同一趟测量。**不要**再叠 GetOverhangMetrics 外框 bias——那是
        // 第二套口径，会让文字外框与块内重心互相打架（旧代码的残留偏差源头）。
        // 曾经这里又加了一次 `(w - tw)/2` —— 双重居中，把「31」推到蓝块外 ~5px，别再犯。
        let dy = if is_today {
            (pl.rect.h - spec.line_h) / 2.0
        } else {
            0.0
        };
        let dx = if is_today {
            today_placement
                .map(|(dx, _)| dx)
                .unwrap_or(0.0)
        } else {
            0.0
        };
        // 纵向：整列日号都吸到文字栅格（同一行 7 格同相位，行与行之间才一致；块顶也用同一函数）。
        // 今日格的 dy 是「15 行盒在 19 块里居中」的 2px，整数，吸附不会吃掉它。
        let y = if (9600..9700).contains(&pl.id) {
            snap_text_y(g, pl.rect.y + dy)
        } else {
            pl.rect.y + dy
        };
        draw_card_text(
            g,
            te,
            spec,
            pl.rect.x + dx,
            y,
            pl.rect.w,
            color,
        )?;
    }
    for ch in &pl.children {
        paint_tree(g, te, pal, t, c, ch, part, now)?;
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

pub fn tree_hook(t: &Tokens, c: &Calendar) -> Node {
    tree(t, c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 网格行数按月份算() {
        // 2026-10：1 号是周四（周一起始 → 4），31 天 → 5 行
        let c = Calendar::build(2026, 10, 4, 31, 31);
        assert_eq!(c.cells.len(), 35, "应 35 格（5 行）");
        assert!(c.cells[3].day == 1, "偏移 3 格后是 1 号");
        assert!(c.cells[33].today, "31 号是 today");
        // 2026-08：1 号周六（6），31 天 → offset 5 + 31 = 36 → 42 格（6 行）
        let c = Calendar::build(2026, 8, 6, 31, 1);
        assert_eq!(c.cells.len(), 42, "应 42 格（6 行）");
        assert_eq!(c.title(), "2026年8月");
    }

    /// 2026-12-11 用户「日历的显示日的小数字没有在框的正中间」：网格行高 22.88 使每行落点
    /// 差 0.12 相位，1× 基线吸整后，同一「块内居中」在第 2/3 行渲染成上 6 / 下 4。
    /// 修法 = 块顶与整列日号一起吸到文字栅格（`snap_to_ppd`），块内留白逐行恒定。
    #[test]
    fn 日号与今日块吸同一文字栅格() {
        // 1×（100% DPI）：吸到整像素
        assert_eq!(snap_to_ppd(80.42, 1.0), 80.0);
        assert_eq!(snap_to_ppd(57.54, 1.0), 58.0);
        assert_eq!(snap_to_ppd(103.30, 1.0), 103.0);
        // 125% DPI：吸到 0.8 设计 px 的设备像素栅格（与 DWrite 的 ppd 同口径）
        assert_eq!(snap_to_ppd(80.42, 1.25), 80.8);
        assert_eq!(snap_to_ppd(80.42, 1.25) * 1.25, 101.0);
        // 块顶吸附后，块高 19 / 行盒 15 / dy 2 全是整数：基线恒为（块顶+14）
        let t = Tokens::cal(240.0, 180.0);
        let top = snap_to_ppd(80.42, 1.0);
        let dy = (t.chip_h - t.day_lh) / 2.0;
        assert_eq!(dy, 2.0, "15 行盒在 19 块里居中：整数偏移，吸附不会吃掉它");
        assert_eq!(snap_to_ppd(top + dy, 1.0), top + dy, "吸附后行盒顶 = 块顶+2");
        // 19 高的块里，9 高的墨迹上下各 5 —— 稳定居中
        let ink_h = 9.0;
        let ink_top = top + dy + 3.0; // 行盒内墨迹顶（实测 3.0，1× 栅格化后取整）
        assert!((ink_top - top - (t.chip_h - ink_h) / 2.0).abs() <= 0.01);
        assert!((top + t.chip_h - (ink_top + ink_h) - (t.chip_h - ink_h) / 2.0).abs() <= 0.01);
    }

    /// 文字与色块统一按真栅格重心的位移：必须量化到设备像素步长，
    /// 否则分数 dx 会被 `snap_origin` round 吞掉、等于没移。例：「11」未微移
    /// 重心 151.66、列心 150.86（2026-12-11 实测），1× 下应移整整 −1px，
    /// 最终重心 150.66，离列心剩 0.20px（半步以内）。
    #[test]
    fn 重心位移按设备像素量化() {
        assert_eq!(centroid_dx_to_target(151.66, 150.86, 1.0), -1.0, "1× 步长 1px");
        assert!(
            (centroid_dx_to_target(151.66, 150.86, 1.25) + 0.8).abs() < 1e-6,
            "125% 步长 0.8px，恰好一步到位"
        );
        assert_eq!(centroid_dx_to_target(151.66, 150.86, 2.0), -1.0, "2× 步长 0.5px，两步");
        assert_eq!(centroid_dx_to_target(150.86, 150.86, 1.0), 0.0, "已在列心不动");
        assert_eq!(
            centroid_dx_to_target(151.05, 150.86, 1.0),
            0.0,
            "差 0.19px 不值得跳一整步（残差留给量测、色块跟最终重心）"
        );
    }

    #[test]
    fn 跨月格子标记为_other() {
        let c = Calendar::build(2026, 10, 4, 31, 1);
        assert!(c.cells[0].other && c.cells[1].other && c.cells[2].other);
        assert!(!c.cells[3].other);
        // 末尾补的格子也是 other
        assert!(c.cells[34].other, "最后一格属次月");
        assert!(!c.cells[33].other, "30 号在本月");
        // 跨月格子要显示真实日期（9 月 28/29/30、11 月 1），不是空白
        assert_eq!(
            c.cells[0].day, 28,
            "10 月 1 日周四 → 前 3 格是 9 月 28/29/30"
        );
        assert_eq!(c.cells[2].day, 30);
        assert_eq!(c.cells[34].day, 1, "末尾是 11 月 1 日");
    }

    /// 2026-11-11 用户「小框尽量保证正方形」：块收成 19×19（高度被 6 行月份的行高卡死），
    /// 日号 14 → 13、字距 -0.03em，让最宽的两位数（30）在正方形里左右各留 ~2px。
    #[test]
    fn 今日块是正方形且两位数不贴边() {
        let t = Tokens::cal(240.0, 180.0);
        assert_eq!(t.chip_h, 19.0, "边长 19（1.1875r）：6 行月份行高 18.8，再高就贴上下两行");
        assert_eq!(t.chip_w, t.chip_h, "宽=高，正方形（用户 2026-11-11）");
        assert_eq!(t.chip_r, 6.0, "圆角 0.375r，约为块高 31%（对齐手机参考稿）");
        assert_eq!(t.day_fs, 12.0, "日号 12（0.75r，2026-12-10 收偶数档）：正方形留白更宽");
        assert_eq!(t.day_lh, 15.0, "行盒 1.25 倍字号，6 行月份不挤");
        assert!((t.day_track + 0.03).abs() < 1e-6, "两位数字距 -0.03em");
    }

    /// 13px 等宽数字的最宽 ink（「30」）≈ 15.2：19 的正方形里左右各 ~2px，
    /// 与手机参考稿「块内留白 ≈ 块宽 10~12%」同档；14px 时只剩 1.3（旧反馈「右边快贴上」）。
    #[test]
    fn 正方形今日块的两位数留白() {
        let t = Tokens::cal(240.0, 180.0);
        let ink_w = 16.33 * t.day_fs / 14.0 + t.day_track * t.day_fs;
        let pad = (t.chip_w - ink_w) / 2.0;
        assert!(pad >= 1.9, "左右留白应 ≥1.9px，实得 {pad}");
    }

    /// 2026-11-09 用户拍板：翻月要「慢一点、左右方向明显」，头部改「上下滚动」
    #[test]
    fn 翻月与头部滚动的拍板参数() {
        assert_eq!(FLIP_MS, 320.0, "翻月 320ms（原 200）");
        assert_eq!(FLIP_DX, 64.0, "翻月位移 64px（原 16）");
        assert!((FLIP_ALPHA0 - 0.35).abs() < 1e-6, "淡入起点 0.35（原 0.2）");
        assert_eq!(ROLL_MS, 300.0, "头部滚动 300ms（与时钟数字同一曲线）");
    }

    /// 头部滚动：旧字/新字始终相隔一个文字带（同一条滚轮、中间无空隙）、方向正确、200ms 收尾归位。
    #[test]
    fn 头部滚动像滚轮且收尾归位() {
        use std::time::{Duration, Instant};
        let mut c = Calendar::build(2026, 11, 0, 30, 9);
        let band = 20.8f32;
        let now = Instant::now();
        // dir > 0（下月）：旧字向上滚出、新字从下方滚入
        c.roll_header("2026年10月".into(), String::new(), 1);
        c.roll_t0 = Some(now);
        let (old0, new0, running0) = c.roll_amount(now, band);
        assert!(running0);
        assert!(old0.abs() < 1e-4, "起点旧字在原位");
        assert!((new0 - band).abs() < 1e-4, "起点新字在下方一整带");
        let mid = now + Duration::from_millis(100);
        let (old1, new1, running1) = c.roll_amount(mid, band);
        assert!(running1, "100ms 时还在跑");
        assert!(old1 < 0.0 && new1 > 0.0, "下月：旧上、新下");
        assert!(
            (new1 - old1 - band).abs() < 1e-3,
            "两代文字始终相隔一个带：{new1} - {old1}"
        );
        let end = now + Duration::from_millis(ROLL_MS as u64);
        let (old2, new2, running2) = c.roll_amount(end, band);
        assert!(!running2, "{ROLL_MS}ms 收尾");
        assert!((old2 + band).abs() < 1e-4, "旧字整带滚出");
        assert!(new2.abs() < 1e-4, "新字归位");
        // dir < 0（上月）镜像
        c.roll_header("2026年12月".into(), String::new(), -1);
        c.roll_t0 = Some(now);
        let (old3, new3, _) = c.roll_amount(mid, band);
        assert!(old3 > 0.0 && new3 < 0.0, "上月：旧下、新上");
        assert!((new3 - old3 + band).abs() < 1e-3);
        // animating 的窗口：滚动期间 true、到点 false
        c.roll_t0 = Some(now);
        assert!(c.animating(now + Duration::from_millis(50)));
        assert!(!c.animating(end));
    }
}

/// 某月的天数（含闰年）——`build` 补相邻月份格子用。
pub fn days_in_month_of(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

#[cfg(test)]
mod holiday_tests {
    use super::holiday;

    #[test]
    fn 公历节日() {
        assert_eq!(holiday(2026, 10, 1), "国庆节");
        assert_eq!(holiday(2026, 1, 1), "元旦");
        assert_eq!(holiday(2026, 10, 31), "");
    }

    #[test]
    fn 农历节日与除夕() {
        // 2026 春节 = 2/17（正月初一），前一天 2/16 = 除夕
        assert_eq!(holiday(2026, 2, 17), "春节");
        assert_eq!(holiday(2026, 2, 16), "除夕");
        // 元宵 = 正月十五 = 3/3
        assert_eq!(holiday(2026, 3, 3), "元宵节");
        // 中秋 = 八月十五 = 9/25
        assert_eq!(holiday(2026, 9, 25), "中秋节");
    }

    /// 用户报障回归：2026-11-09 是农历十月初一（寒衣节），以前表里没有 → 卡面空白。
    /// 用农历年表反查得到的三个固定农历祭日都必须是这个口径。
    #[test]
    fn 传统祭祀节日寒衣_中元_下元() {
        assert_eq!(holiday(2026, 11, 9), "寒衣节", "农历十月初一");
        assert_eq!(holiday(2026, 11, 8), "", "前一天（九月三十）不该有节日");
        assert_eq!(holiday(2026, 11, 10), "", "后一天（十月初二）不该有节日");
        assert_eq!(holiday(2026, 8, 27), "中元节", "农历七月十五");
        assert_eq!(holiday(2026, 11, 23), "下元节", "农历十月十五");
        // 闰月不过节：2033 闰十一月，闰月里的同名日子不能当节日（与 holidayOf 同口径）
        assert_eq!(holiday(2033, 12, 22), "");
    }

    #[test]
    fn 位次节日() {
        // 母亲节 = 5 月第 2 个周日 = 5/10；父亲节 = 6 月第 3 个周日 = 6/21
        assert_eq!(holiday(2026, 5, 10), "母亲节");
        assert_eq!(holiday(2026, 6, 21), "父亲节");
        // 感恩节 = 11 月第 4 个周四 = 11/26
        assert_eq!(holiday(2026, 11, 26), "感恩节");
    }

    #[test]
    fn 星期公式() {
        assert_eq!(super::weekday(2026, 10, 31), 6); // 周六
        assert_eq!(super::weekday(2026, 10, 1), 4); // 周四
    }
}

/// 标题/节日「同档」的回归用例。
///
/// 2026-11-23 用户报「节日字体底部和年月日底部没有在一条线上」——当时节日小一号（13 vs 16），
/// 基线对齐后墨迹底边差半像素，靠 `holiday_dy` 补。2026-11-26 用户要求节日「跟年月日同一行、
/// 字体也一样大小」→ 节日字号提到与标题同档，补偿归零；这里用与绘制同一套 TextSpec 量
/// DWrite overhang 钉死「同字号后底边自然共线」这一结论。
#[cfg(test)]
mod ink_bottom_tests {
    use super::Tokens;
    use minicard_draw::layout::TextSpec;
    use minicard_draw::text::TextEngine;

    /// 全部会出现的节日（最长 3 字；顺序无关，只用于宽度/墨迹遍历）
    const ALL: [&str; 30] = [
        "春节", "元宵节", "龙抬头", "端午节", "七夕节", "中元节", "中秋节", "重阳节", "寒衣节",
        "下元节", "腊八节", "小年", "除夕", "元旦", "情人节", "妇女节", "植树节", "愚人节",
        "劳动节", "青年节", "儿童节", "建党节", "建军节", "教师节", "国庆节", "平安夜",
        "圣诞节", "母亲节", "父亲节", "感恩节",
    ];

    fn spec(s: &str, size: f32, lh: f32, weight: u16) -> TextSpec {
        let mut t = TextSpec::new(s, size, lh);
        t.weight = weight;
        t
    }

    /// 字体不在（精简系统/非 Windows）就跳过：这条测的是雅黑字面，不是逻辑。
    fn engine() -> Option<TextEngine> {
        match TextEngine::from_system("Microsoft YaHei") {
            Ok(te) => Some(te),
            Err(e) => {
                eprintln!("跳过：系统没有 Microsoft YaHei（{e}）");
                None
            }
        }
    }

    #[test]
    fn 节日字号行盒与年月标题同档() {
        for (w, h) in [(240.0, 180.0), (360.0, 270.0)] {
            let t = Tokens::cal(w, h);
            assert_eq!(t.holiday_fs, t.title_fs, "{w}×{h} 节日字号没跟上标题");
            assert_eq!(t.holiday_lh, t.title_lh, "{w}×{h} 节日行盒没跟上标题");
            // 同字号后不再需要墨迹补偿
            assert_eq!(t.holiday_dy, 0.0, "{w}×{h} 节日底边补偿应归零");
        }
    }

    #[test]
    fn 节日墨迹底边与年月标题共线() {
        let Some(te) = engine() else { return };
        let t = Tokens::cal(240.0, 180.0);
        let title = te.ink_descent(&spec("2026年11月", t.title_fs, t.title_lh, 400), 400.0);
        // 同字号同字重（§6 全 400，2026-12-10）后两串墨迹底边应共线。
        // 实测残差是字形方差：「月」下探比节日串系统性深 0.016~0.156px（全负、均值 ≈−0.10），
        // 0.1px 级差肉眼不可见，按 2026-11-26 定案 holiday_dy 保持 0、不动几何；
        // 阈值据此标定 0.2px——超了说明字号/token 漂了（不要再放宽）。
        for h in ALL {
            let desc = te.ink_descent(&spec(h, t.holiday_fs, t.holiday_lh, 400), 400.0);
            let got = desc + t.holiday_dy;
            assert!(
                (title - got).abs() <= 0.2,
                "「{h}」底边 {got:.3} 与标题「月」{title:.3} 差 {:.3}px（token {:.3}）",
                got - title,
                t.holiday_dy
            );
        }
    }

    /// 节日放大到与标题同档后，头部一行仍要塞得下「标题 + 间隔 + 最长节日」，
    /// 不能把 ‹ › 挤出去（240×180 是 UI 唯一可达尺寸；4:3 最大档顺带覆盖）。
    #[test]
    fn 节日同档后标题行仍塞得下() {
        let Some(te) = engine() else { return };
        for (w, h) in [(240.0, 180.0), (360.0, 270.0)] {
            let t = Tokens::cal(w, h);
            let nav = t.nav_btn * 2.0 + t.nav_gap;
            let avail = w - t.pad_h * 2.0 - nav - t.head_gap;
            let title = te.measure(&spec("2026年12月", t.title_fs, t.title_lh, 400), 400.0).0;
            let holiday = ALL
                .iter()
                .map(|s| te.measure(&spec(s, t.holiday_fs, t.holiday_lh, 400), 400.0).0)
                .fold(0.0f32, f32::max);
            let need = title + t.lead_gap + holiday;
            assert!(
                need <= avail,
                "{w}×{h} 头部放不下：标题 {title:.2} + 节日 {holiday:.2} + 间隔 {:.2} = {need:.2} > 可用 {avail:.2}",
                t.lead_gap
            );
        }
    }
}

/// 日历可点区域（翻月）
pub enum Hit {
    Prev,
    Next,
}

pub fn hit(te: &TextEngine, t: &Tokens, c: &Calendar, x: f32, y: f32) -> Option<Hit> {
    let tr = tree(t, c);
    let mut m: &TextEngine = te;
    let pl = minicard_draw::layout::layout(&tr, (t.w, t.h), &mut m);
    match minicard_draw::layout::hit_id(&pl, x, y)? {
        9510 => Some(Hit::Prev),
        9511 => Some(Hit::Next),
        _ => None,
    }
}
