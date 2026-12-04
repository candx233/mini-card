//! 24×24 线图标：品牌 logo、rail 五页、窗口三键、按钮小图标。
//!
//! ## 形状口径
//! `web/index.html` 里 `viewBox="0 0 24 24"` 的 SVG 是权威形状，本文件能照抄的照抄；
//! `<rect rx>` / `<circle>` 用 [`Path::rounded_rect`] / [`Path::circle`] 等价表达。
//! 网页里没有对应 SVG 的（搜索、勾、铃铛、文件夹等）按同一套圆头圆角手绘，形状见各枚举
//! 变体的文档注释。
//!
//! ## 为什么不逐字贴 SVG 原文
//! `minicard_draw::path::Path::svg` 是给天气图标写的最小解析器：
//! - 实际 match 只认 `M/m L/l H/h V/v Q/q A/a Z/z`；**`C/c` 虽然在它的文档注释里
//!   写了，但 match 里没有分支，遇到就 `break`**（`S/s`、`T/t` 同样不支持）；
//! - 数字必须靠空格/逗号/正负号/命令字母分隔，像 `2.3.9`（第二段以小数点开头）会被
//!   当成一个坏数字静默丢掉。
//!
//! 所以本文件里的路径都按这两条重排过：纯折线/弧线交给 `Path::svg`；铃铛需要三次曲线，
//! 直接用 [`Path::cubic`] 构造（不能走 `svg`，否则整条路径只剩一个 Move）。
//! 齿轮原文里的 `-2.3.9` 补成 `-2.3 .9`；所有数字之间一律补空格。
//!
//! ## 坐标与线宽
//! 图形在 24×24 viewBox 里定义；[`draw`] 按 `size / 24` 缩放并平移到 `(x, y)`。
//! `stroke` 是**设备像素**线宽，不随 `size` 缩放 —— 页面统一传 1.6 左右即可。
//! 圆头圆角由 `paint::stroke_path(..., round = true)` 保证（对应 SVG 的
//! `stroke-linecap/linejoin: round`），与现有 rail 图标一致。
//!
//! ## 形状一览
//! - rail：`Desk` 显示器 + 底座、`Library` 2×2 四方块、`Dock` 底部条 + 三点、
//!   `Appearance` 圆 + 右半实心、`Settings` 齿轮 + 中心圆；
//! - 标题栏：`Minimize` 横线、`Maximize` 方框、`Restore` 双错位方框、`Close` 叉；
//! - 按钮：`Plus` 十字、`Search` 放大镜、`ArrowUp`/`ArrowDown` 箭头、`More` 三点、
//!   `Trash` 垃圾桶、`Check` 勾、`ChevronLeft`/`ChevronRight` 尖括号、`Diamond` 菱形、
//!   `Music` 双音符、`Bell` 铃铛、`Folder` 文件夹、`Link` 链环、`App` 应用块；
//! - 品牌：`Logo` 圆角方块 + 右下角内嵌实心圆角小方块。

use minicard_draw::color::srgb8;
use minicard_draw::paint::{fill_path, stroke_path};
use minicard_draw::path::Path;
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

/// 图标在 24×24 网格里定义（与 Web 端 SVG 的 viewBox 一致）。
const VIEWBOX: f32 = 24.0;
/// 页面不传线宽时的兜底（正常都应传 `~1.6`）。
const DEFAULT_STROKE: f32 = 1.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// 品牌记号：圆角方块描边 + 右下角内嵌实心圆角小方块（不是字母）。
    Logo,
    /// 桌面卡片：显示器圆角框 + 中间竖杆 + 底座横线。
    Desk,
    /// 卡片库：2×2 四个圆角小方块。
    Library,
    /// Dock：底部圆角长条 + 条内三个实心圆点。
    Dock,
    /// 外观：圆 + 右半圆实心（明暗对比）。
    Appearance,
    /// 设置：齿轮轮廓 + 中心圆。
    Settings,
    /// 最小化：一根横线。
    Minimize,
    /// 最大化：圆角方框。
    Maximize,
    /// 还原：前后两个错位圆角方框（前框完整，后框只露上/右两条边）。
    Restore,
    /// 关闭：两条对角线组成的叉。
    Close,
    /// 加号：横竖两根线。
    Plus,
    /// 菱形：四角在上下左右的闭合多边形。
    Diamond,
    /// 搜索：圆（镜片）+ 右下斜柄。
    Search,
    /// 上箭头：竖杆 + 向上尖。
    ArrowUp,
    /// 下箭头：竖杆 + 向下尖。
    ArrowDown,
    /// 省略号：横排三个实心圆点。
    More,
    /// 垃圾桶：盖沿 + 桶身 + 提手 + 桶内两根竖线。
    Trash,
    /// 勾：两段折线。
    Check,
    /// 左尖括号。
    ChevronLeft,
    /// 右尖括号。
    ChevronRight,
    /// 音乐：双八分音符（符干 + 横梁 + 两个符头）。
    Music,
    /// 铃铛：钟形轮廓 + 下方钟舌弧线。
    Bell,
    /// 文件夹：带左上角标签的圆角文件夹轮廓。
    Folder,
    /// 链接：两节首尾相扣的链环。
    Link,
    /// 通用应用占位块：圆角方块 + 中心实心小方块。
    App,
}

impl Icon {
    /// 全部图标（顺序固定；测试与图集遍历用）。
    pub const ALL: [Icon; 25] = [
        Icon::Logo,
        Icon::Desk,
        Icon::Library,
        Icon::Dock,
        Icon::Appearance,
        Icon::Settings,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Restore,
        Icon::Close,
        Icon::Plus,
        Icon::Diamond,
        Icon::Search,
        Icon::ArrowUp,
        Icon::ArrowDown,
        Icon::More,
        Icon::Trash,
        Icon::Check,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::Music,
        Icon::Bell,
        Icon::Folder,
        Icon::Link,
        Icon::App,
    ];
}

/// 图标的一层图元。按 SVG 的绘制顺序存放：先描边后填充还是反过来，由具体图标决定
/// （Logo 先描外框再填内块；外观先描圆再填右半；Dock 先描条再点缀）。
#[derive(Clone, Debug)]
enum Op {
    Stroke(Path),
    Fill(Path),
}

/// 一个图标在 24×24 网格里的全部图元。
#[derive(Clone, Debug, Default)]
struct Glyph {
    ops: Vec<Op>,
}

impl Glyph {
    fn new() -> Self {
        Self::default()
    }
    fn stroke(mut self, p: Path) -> Self {
        self.ops.push(Op::Stroke(p));
        self
    }
    fn fill(mut self, p: Path) -> Self {
        self.ops.push(Op::Fill(p));
        self
    }
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    Path::rounded_rect(x, y, w, h, r)
}

fn circle(cx: f32, cy: f32, r: f32) -> Path {
    Path::circle(cx, cy, r)
}

/// 单根竖线/折线类小图元：`Path::svg` 的薄封装，只为调用处短一点。
fn line(d: &str) -> Path {
    Path::svg(d)
}

/// 24×24 网格里的图标几何。`draw` 与测试共用，保证测试覆盖的就是实际绘制的形状。
fn glyph(icon: Icon) -> Glyph {
    match icon {
        // 64 网格 logo（web/index.html: x=7 y=7 38×38 rx=10.5、内块 x=35 y=35 24×24 rx=7）
        // 按 24/64 缩到 24 网格：外框 2.625 起、14.25 宽；内块 13.125 起、9 宽。
        Icon::Logo => Glyph::new()
            .stroke(rrect(2.625, 2.625, 14.25, 14.25, 3.94))
            .fill(rrect(13.125, 13.125, 9.0, 9.0, 2.625)),

        // <rect x=3 y=4 w=18 h=13 rx=2/> + 底座 <path d="M8 21h8M12 17v4"/>
        Icon::Desk => Glyph::new()
            .stroke(rrect(3.0, 4.0, 18.0, 13.0, 2.0))
            .stroke(line("M8 21h8 M12 17v4")),

        // 四个 <rect x/y=3|13.5 w/h=7.5 rx=1.6/>
        Icon::Library => Glyph::new()
            .stroke(rrect(3.0, 3.0, 7.5, 7.5, 1.6))
            .stroke(rrect(13.5, 3.0, 7.5, 7.5, 1.6))
            .stroke(rrect(3.0, 13.5, 7.5, 7.5, 1.6))
            .stroke(rrect(13.5, 13.5, 7.5, 7.5, 1.6)),

        // <rect x=3 y=13 w=18 h=7 rx=2.2/> + 三个 <circle r=1.05/>（实心）
        Icon::Dock => Glyph::new()
            .stroke(rrect(3.0, 13.0, 18.0, 7.0, 2.2))
            .fill(circle(7.6, 16.5, 1.05))
            .fill(circle(12.0, 16.5, 1.05))
            .fill(circle(16.4, 16.5, 1.05)),

        // <circle r=8.5/> + 右半圆实心（从 12 点顺时针扫 180°，再用直径闭合）
        Icon::Appearance => Glyph::new()
            .stroke(circle(12.0, 12.0, 8.5))
            .fill(Path::new().arc(12.0, 12.0, 8.5, -90.0, 180.0).close()),

        // 齿轮原文照抄，只重排数字分隔（`-2.3.9` → `-2.3 .9`，否则解析器会丢数字）。
        // 末尾 z 闭合；中心 <circle r=3/> 单独描边。
        Icon::Settings => Glyph::new()
            .stroke(line(
                "M18.9 10.8 l1.9 -1.6 -2 -3.4 -2.3 .9 \
                 a7 7 0 0 0 -2.1 -1.2 L14 3 h-4 l-.4 2.4 \
                 a7 7 0 0 0 -2.1 1.2 l-2.3 -.9 -2 3.4 1.9 1.6 \
                 a7 7 0 0 0 0 2.4 l-1.9 1.6 2 3.4 2.3 -.9 \
                 a7 7 0 0 0 2.1 1.2 L10 21 h4 l.4 -2.4 \
                 a7 7 0 0 0 2.1 -1.2 l2.3 .9 2 -3.4 -1.9 -1.6 \
                 a7 7 0 0 0 0 -2.4 z",
            ))
            .stroke(circle(12.0, 12.0, 3.0)),

        // <path d="M5 12h14"/>
        Icon::Minimize => Glyph::new().stroke(line("M5 12h14")),

        // <rect x=5 y=5 w=14 h=14 rx=1.5/>
        Icon::Maximize => Glyph::new().stroke(rrect(5.0, 5.0, 14.0, 14.0, 1.5)),

        // <rect x=4.5 y=8.5 w=11 h=11 rx=1.5/> + <path d="M8.5 8.5v-4h11v11h-4"/>
        Icon::Restore => Glyph::new()
            .stroke(rrect(4.5, 8.5, 11.0, 11.0, 1.5))
            .stroke(line("M8.5 8.5 v-4 h11 v11 h-4")),

        // <path d="M6 6l12 12M18 6L6 18"/>
        Icon::Close => Glyph::new().stroke(line("M6 6L18 18 M18 6L6 18")),

        // <path d="M12 5v14M5 12h14"/>
        Icon::Plus => Glyph::new().stroke(line("M12 5V19 M5 12H19")),

        // 四个角点：上 (12,3.5) / 右 (20.5,12) / 下 (12,20.5) / 左 (3.5,12)
        Icon::Diamond => Glyph::new().stroke(
            Path::polyline(&[(12.0, 3.5), (20.5, 12.0), (12.0, 20.5), (3.5, 12.0)]).close(),
        ),

        // 镜片 <circle cx=11 cy=11 r=6.5/> + 45° 斜柄（起点正好落在圆周上）
        Icon::Search => Glyph::new()
            .stroke(circle(11.0, 11.0, 6.5))
            .stroke(Path::polyline(&[(15.7, 15.7), (20.0, 20.0)])),

        // <path d="M12 19V6"/> + <path d="M6 12l6-6 6 6"/>
        Icon::ArrowUp => Glyph::new().stroke(line("M12 19V6 M6 12l6 -6 6 6")),

        // <path d="M12 5v13"/> + <path d="M6 12l6 6 6-6"/>
        Icon::ArrowDown => Glyph::new().stroke(line("M12 5v13 M6 12l6 6 6 -6")),

        // 横向省略号：三个实心点（直径 2.7，视觉重量接近 1.6 描边）
        Icon::More => Glyph::new()
            .fill(circle(5.0, 12.0, 1.35))
            .fill(circle(12.0, 12.0, 1.35))
            .fill(circle(19.0, 12.0, 1.35)),

        // 盖沿 / 桶身（底部圆角）/ 提手 / 桶内两根竖线，全部描边（web TRASH_SVG）
        Icon::Trash => Glyph::new().stroke(line(
            "M3.6 6.4 h16.8 \
             M18.6 6.4 v12.6 a2.2 2.2 0 0 1 -2.2 2.2 H7.6 \
             a2.2 2.2 0 0 1 -2.2 -2.2 V6.4 \
             M9 6.4 V4.6 a2 2 0 0 1 2 -2 h2 a2 2 0 0 1 2 2 v1.8 \
             M10.1 10.9 v6.2 M13.9 10.9 v6.2",
        )),

        // SVG 原文 M5.1 12.3 l4.7 4.7 L19.1 6.9
        Icon::Check => Glyph::new().stroke(Path::check_mark(0.0, 0.0, 1.0, 1.0)),

        // <path d="M15 18l-6-6 6-6"/>（折线）
        Icon::ChevronLeft => {
            Glyph::new().stroke(Path::polyline(&[(15.0, 18.0), (9.0, 12.0), (15.0, 6.0)]))
        }

        // <path d="M9 18l6-6-6-6"/>（折线）
        Icon::ChevronRight => {
            Glyph::new().stroke(Path::polyline(&[(9.0, 18.0), (15.0, 12.0), (9.0, 6.0)]))
        }

        // Lucide music：<path d="M9 18V5l12-2v13"/> + 两个符头 <circle r=3/>
        Icon::Music => Glyph::new()
            .stroke(line("M9 18V5 l12 -2 v13"))
            .stroke(circle(6.0, 18.0, 3.0))
            .stroke(circle(18.0, 16.0, 3.0)),

        // 铃铛：钟体（底边 5..19 @ y=17.6，两侧内收，顶部圆拱）+ 下方钟舌小 U。
        // 路径全部用显式三次曲线构造 —— `Path::svg` 没有 C 分支，贴 SVG 原文会只剩 Move。
        Icon::Bell => Glyph::new()
            .stroke(
                Path::new()
                    .move_to(5.0, 17.6)
                    .cubic((6.1, 15.4), (6.4, 13.6), (6.4, 11.2))
                    .cubic((6.4, 8.0), (8.9, 5.4), (12.0, 5.4))
                    .cubic((15.1, 5.4), (17.6, 8.0), (17.6, 11.2))
                    .cubic((17.6, 13.6), (17.9, 15.4), (19.0, 17.6))
                    .close(),
            )
            .stroke(
                Path::new()
                    .move_to(10.0, 20.6)
                    .cubic((10.0, 22.1), (10.8, 22.7), (12.0, 22.7))
                    .cubic((13.2, 22.7), (14.0, 22.1), (14.0, 20.6)),
            ),

        // Lucide folder 轮廓：右下起点，逆时针一圈（标签缺口在左上）
        Icon::Folder => Glyph::new().stroke(line(
            "M20 20 a2 2 0 0 0 2 -2 V8 a2 2 0 0 0 -2 -2 h-7.9 \
             a2 2 0 0 1 -1.69 -.9 L9.6 3.9 A2 2 0 0 0 7.93 3 H4 \
             a2 2 0 0 0 -2 2 v13 a2 2 0 0 0 2 2 Z",
        )),

        // Lucide link：两节链环各一条「端头圆 + 中间弧 + 反折」路径
        Icon::Link => Glyph::new()
            .stroke(line(
                "M10 13 a5 5 0 0 0 7.54 .54 l3 -3 \
                 a5 5 0 0 0 -7.07 -7.07 l-1.72 1.71",
            ))
            .stroke(line(
                "M14 11 a5 5 0 0 0 -7.54 -.54 l-3 3 \
                 a5 5 0 0 0 7.07 7.07 l1.71 -1.71",
            )),

        // 通用应用块：圆角外框 + 中心实心小方块（Dock 兜底/应用菜单占位用）
        Icon::App => Glyph::new()
            .stroke(rrect(3.0, 3.0, 18.0, 18.0, 4.5))
            .fill(rrect(9.5, 9.5, 5.0, 5.0, 1.4)),
    }
}

/// 在 `(x, y)` 为左上角、边长 `size` 的方框内画一个图标。
///
/// - `color`：线色/填充色（单色图标；Logo 的内嵌块也用这个色）；
/// - `stroke`：线宽，**设备像素**，页面传 `1.6` 左右；≤0 或非有限值时用 1.6；
/// - `size` ≤ 0 / 非有限值时直接不画（返回 `Ok`，不 panic）。
pub fn draw(
    g: &Gfx,
    icon: Icon,
    x: f32,
    y: f32,
    size: f32,
    color: (u8, u8, u8),
    stroke: f32,
) -> Result<()> {
    if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0.0 {
        return Ok(());
    }
    let s = size / VIEWBOX;
    let width = if stroke.is_finite() && stroke > 0.0 {
        stroke
    } else {
        DEFAULT_STROKE
    };
    g.set_color(srgb8(color.0, color.1, color.2))?;
    for op in glyph(icon).ops {
        match op {
            Op::Stroke(p) => stroke_path(g, &p.scale(x, y, s), width, true)?,
            Op::Fill(p) => fill_path(g, &p.scale(x, y, s))?,
        }
    }
    Ok(())
}

/// rail 选中态的实心小底：`(x, y)` 左上角、边长 `size` 的圆角方块，圆角 = `size/4`
/// （40 的选中底 = 圆角 10，与桌面页现有 40×40、r10 的选中块一致）。
///
/// `alpha` 为 0..1，非有限值按 0 处理；颜色直接写进 `D2D1_COLOR_F` 的 a 通道，
/// 所以是**半透明底**，不会盖掉 icon。
pub fn rail_pill(
    g: &Gfx,
    x: f32,
    y: f32,
    size: f32,
    color: (u8, u8, u8),
    alpha: f32,
) -> Result<()> {
    if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0.0 {
        return Ok(());
    }
    let a = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if a <= 0.0 {
        return Ok(());
    }
    g.set_color(D2D1_COLOR_F {
        r: color.0 as f32 / 255.0,
        g: color.1 as f32 / 255.0,
        b: color.2 as f32 / 255.0,
        a,
    })?;
    g.fill_round(
        D2D_RECT_F {
            left: x,
            top: y,
            right: x + size,
            bottom: y + size,
        },
        size * 0.25,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_draw::path::Cmd;

    fn path_of(op: &Op) -> &Path {
        match op {
            Op::Stroke(p) | Op::Fill(p) => p,
        }
    }

    /// 这个测试不碰 D2D：只检查每个 Icon 都有非空图元、路径长度合理。
    #[test]
    fn 每个图标都有可画的图元() {
        for icon in Icon::ALL {
            let gl = glyph(icon);
            assert!(!gl.ops.is_empty(), "{icon:?} 没有图元");
            let mut total = 0.0f32;
            for op in &gl.ops {
                let p = path_of(op);
                assert!(!p.cmds.is_empty(), "{icon:?} 有空路径");
                let len = p.length();
                assert!(len.is_finite(), "{icon:?} 路径长度非有限：{len}");
                assert!(len > 0.5, "{icon:?} 路径太短：{len}");
                total += len;
            }
            assert!(total > 2.0, "{icon:?} 总墨迹太少：{total}");
        }
    }

    /// 所有锚点（含弧端点、贝塞尔控制点）必须落在 24 网格附近。这条能抓「数字解析
    /// 丢了导致坐标飞掉」的 typo（比如 Settings 齿轮里 `-2.3.9` 那种连写）。
    #[test]
    fn 所有锚点都在_24_网格内() {
        fn check(icon: Icon, x: f32, y: f32) {
            assert!(
                x.is_finite() && y.is_finite(),
                "{icon:?} 坐标非有限：({x},{y})"
            );
            assert!(
                (-1.5..=25.5).contains(&x) && (-1.5..=25.5).contains(&y),
                "{icon:?} 越出 viewBox：({x},{y})"
            );
        }

        for icon in Icon::ALL {
            for op in &glyph(icon).ops {
                for c in &path_of(op).cmds {
                    match *c {
                        Cmd::Move(x, y) | Cmd::Line(x, y) => check(icon, x, y),
                        Cmd::Arc {
                            cx,
                            cy,
                            rx,
                            ry,
                            a0,
                            sweep,
                        } => {
                            assert!(cx.is_finite() && cy.is_finite(), "{icon:?} 弧心非有限");
                            assert!(
                                rx.is_finite() && ry.is_finite() && (0.0..=16.0).contains(&rx),
                                "{icon:?} 弧半径异常：{rx}x{ry}"
                            );
                            let (sx, sy) = Path::arc_start(cx, cy, rx, ry, a0);
                            let (ex, ey) = Path::arc_end(cx, cy, rx, ry, a0, sweep);
                            check(icon, sx, sy);
                            check(icon, ex, ey);
                        }
                        Cmd::Quad { cx, cy, x, y } => {
                            check(icon, cx, cy);
                            check(icon, x, y);
                        }
                        Cmd::Cubic {
                            c1x,
                            c1y,
                            c2x,
                            c2y,
                            x,
                            y,
                        } => {
                            check(icon, c1x, c1y);
                            check(icon, c2x, c2y);
                            check(icon, x, y);
                        }
                        Cmd::Close => {}
                    }
                }
            }
        }
    }

    /// Logo 必须是「圆角方块描边 + 内部实心块」，而不是字母/单层框。
    #[test]
    fn logo_是圆角方块加内嵌实心块() {
        let gl = glyph(Icon::Logo);
        assert_eq!(gl.ops.len(), 2, "Logo 应是外框 + 内块两层");
        assert!(matches!(gl.ops[0], Op::Stroke(_)), "第一层应是外框描边");
        let Op::Fill(inner) = &gl.ops[1] else {
            panic!("Logo 第二层应是实心块，不是描边");
        };
        assert!(
            inner.cmds.iter().any(|c| *c == Cmd::Close),
            "内块应是闭合实心路径"
        );
        // 内块在右下角：覆盖 13.125..22.125，外框 2.625..16.875，两者必须重叠。
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for cmd in &inner.cmds {
            let mut track = |x: f32| {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            };
            match *cmd {
                Cmd::Move(x, _) | Cmd::Line(x, _) => track(x),
                Cmd::Arc {
                    cx,
                    cy,
                    rx,
                    ry,
                    a0,
                    sweep,
                } => {
                    let (sx, _) = Path::arc_start(cx, cy, rx, ry, a0);
                    let (ex, _) = Path::arc_end(cx, cy, rx, ry, a0, sweep);
                    track(sx);
                    track(ex);
                }
                _ => {}
            }
        }
        assert!(
            min_x > 12.0 && max_x > 21.0,
            "内块应在右下角：{min_x}..{max_x}"
        );
    }

    /// 枚举全覆盖 + 无重复，防止 ALL 漏项（页面按 ALL 遍历出图标集）。
    #[test]
    fn 枚举覆盖全部图标且无重复() {
        assert_eq!(Icon::ALL.len(), 25);
        for (i, a) in Icon::ALL.iter().enumerate() {
            for b in &Icon::ALL[i + 1..] {
                assert_ne!(a, b, "Icon::ALL 有重复项：{a:?}");
            }
        }
    }
}
