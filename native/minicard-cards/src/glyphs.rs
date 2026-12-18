//! 自绘图标唯一来源（24×24 设计网格 + 整设备像素吸附）。
//!
//! 所有小图标都按同一条像素口径出图：
//! * 一个 `GlyphBox`：逻辑包装盒（如 20 DIP）先换成设备像素并取整，再以传入的槽/行/按钮中心
//!   对齐盒子中心；图标局部原点/外框因此落在整设备像素边界上；
//! * 描边宽度由逻辑 2 DIP 换成设备像素后取整（`2/3/4` 设备像素）；奇数宽度的轴对齐描边用
//!   `StrokeSnap::align = 0.5` 把中心线放在半像素格上，使内外两条边都落整设备像素；
//! * 圆弧用整数半径/中心，奇数线宽时半径加 0.5，使水平/垂直切点也落在整像素边界；
//! * 填充形状（喇叭、电池内芯、闪电、圆点）的边界取整设备像素。
//!
//! 坐标口径：`device_px = logical_px * (dpi / 96) * g.scale`。D2D 的基础变换只含 `g.scale`，
//! 所以这里的逻辑坐标（DIP）直接交给 `minicard-draw` 即可。图标中心与给定锚点的偏差最多
//! 半个设备像素（取整盒边/对齐描边栅格所致）。

use minicard_core::sysstatus::{is_low_battery, volume_tier, NetState, PowerState};
use minicard_draw::color::Palette;
use minicard_draw::paint::{fill_path, fill_round, push_opacity, set_color, stroke_path};
use minicard_draw::path::Path;
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

// ───────────────────────── 设备像素吸附辅助（纯几何） ─────────────────────────

/// 逻辑 DIP ↔ 整设备像素的换算/吸附器。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelGrid {
    dpi: f32,
    scale: f32,
}

impl PixelGrid {
    pub fn new(dpi: f32, scale: f32) -> Self {
        let dpi = if dpi.is_finite() && dpi > 0.0 { dpi } else { 96.0 };
        // Gfx::scale 是超采样整数（≥1，默认 1）；异常输入退回 1。
        let scale = if scale.is_finite() && scale >= 1.0 { scale } else { 1.0 };
        Self { dpi, scale }
    }

    pub fn from_gfx(g: &Gfx) -> Self {
        Self::new(g.dpi, g.scale)
    }

    /// 每个逻辑 px 对应的设备 px 数：`dpi/96 * scale`。
    pub fn device_per_dip(self) -> f32 {
        self.dpi / 96.0 * self.scale
    }

    pub fn to_device(self, dip: f32) -> f32 {
        dip * self.device_per_dip()
    }

    pub fn to_dip(self, dev: f32) -> f32 {
        dev / self.device_per_dip()
    }

    /// 逻辑长度换算成设备像素后取整（返回设备像素个数）。
    pub fn dev_len(self, dip: f32) -> f32 {
        self.to_device(dip).round().max(0.0)
    }

    /// 把一个坐标吸到最近的整设备像素边界，返回逻辑坐标。
    pub fn snap_boundary(self, dip: f32) -> f32 {
        self.to_dip(self.to_device(dip).round())
    }
}

/// 屏幕空间里一个以整设备像素为边界的图标盒（`left/top/w/h` 都是设备像素）。
#[derive(Clone, Copy, Debug)]
struct GlyphBox {
    grid: PixelGrid,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
}

impl GlyphBox {
    /// 标称 `w_dip × h_dip` 的盒子，中心对准 `(cx, cy)`；盒边取整到整设备像素。
    fn centered(grid: PixelGrid, cx: f32, cy: f32, w_dip: f32, h_dip: f32) -> Self {
        let w = grid.to_device(w_dip).round().max(1.0);
        let h = grid.to_device(h_dip).round().max(1.0);
        let left = (grid.to_device(cx) - w / 2.0).round();
        let top = (grid.to_device(cy) - h / 2.0).round();
        Self { grid, left, top, w, h }
    }

    fn x(self, local_dev: f32) -> f32 {
        self.grid.to_dip(self.left + local_dev)
    }

    fn y(self, local_dev: f32) -> f32 {
        self.grid.to_dip(self.top + local_dev)
    }

    fn rect(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.grid.to_dip(self.left),
            top: self.grid.to_dip(self.top),
            right: self.grid.to_dip(self.left + self.w),
            bottom: self.grid.to_dip(self.top + self.h),
        }
    }

    /// 盒子几何中心（设备像素坐标，可能是半整数）。
    fn center_dev(self) -> (f32, f32) {
        (self.left + self.w / 2.0, self.top + self.h / 2.0)
    }
}

/// 描边对齐：整数设备像素线宽 + 中心线栅格（奇数宽度需半像素偏移，轴对齐边才不糊）。
#[derive(Clone, Copy, Debug)]
struct StrokeSnap {
    dev: f32,
    align: f32,
    dips: f32,
}

impl StrokeSnap {
    /// 2 DIP 级统一描边：换算成整数设备像素。
    fn unified(grid: PixelGrid) -> Self {
        let dev = grid.dev_len(2.0).max(1.0);
        let align = if (dev as i64) % 2 != 0 { 0.5 } else { 0.0 };
        Self { dev, align, dips: grid.to_dip(dev) }
    }

    fn half(self) -> f32 {
        self.dev / 2.0
    }

    /// 离盒子几何中心最近的描边栅格基点（整数）；实际中心线 = 基点 + `align`。
    fn center_of(self, b: GlyphBox) -> (f32, f32) {
        let (gx, gy) = b.center_dev();
        ((gx - self.align).round(), (gy - self.align).round())
    }
}

fn rect_ink(left: f32, top: f32, right: f32, bottom: f32, grid: PixelGrid) -> D2D_RECT_F {
    D2D_RECT_F {
        left: grid.to_dip(left),
        top: grid.to_dip(top),
        right: grid.to_dip(right),
        bottom: grid.to_dip(bottom),
    }
}

// ───────────────────────── 铃铛 ─────────────────────────

/// 铃铛字形几何（24 网格、20 DIP 盒、圆头描边）。纯函数、不依赖窗口。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct BellGeom {
    pub box_rect: D2D_RECT_F,
    pub body: Path,
    pub clapper: Path,
    pub stroke_dip: f32,
    pub ink: D2D_RECT_F,
    pub stroke_dev: f32,
}

pub(crate) fn bell_geometry(grid: PixelGrid, cx: f32, cy: f32) -> BellGeom {
    let b = GlyphBox::centered(grid, cx, cy, 20.0, 20.0);
    let u = b.w / 24.0;
    let st = StrokeSnap::unified(grid);
    let a = st.align;
    let (cx_dev, cy_dev) = st.center_of(b);
    // 24 网格上的比例（基准 20px：圆顶半径 4、圆顶心高 3、外撇 6×2、钟舌下垂 5、弧半径 2），
    // 每项各自吸到整数设备像素。
    let dome_dy = (3.6 * u).round().max(1.0);
    let dome_r = (4.8 * u).round().max(1.0);
    let corner_dx = (7.2 * u).round().max(dome_r);
    // 向外撇的底沿向下取整：给钟体底沿与钟舌之间至少留 1 个整设备像素的净空。
    let rim_dy = (2.4 * u).floor().max(1.0);
    let clap_r = (2.4 * u).round().max(1.0);
    // 钟舌离弧心距离由圆顶外沿反推：顶/底墨迹到描边栅格中心的距离严格相等，整图不偏低。
    let clap_dy = (dome_dy + dome_r - clap_r).max(1.0);
    let x = |dx: f32| grid.to_dip(cx_dev + dx + a);
    let y = |dy: f32| grid.to_dip(cy_dev + dy + a);
    let body = Path::new()
        .move_to(x(-corner_dx), y(rim_dy))
        .line_to(x(-dome_r), y(0.0))
        .line_to(x(-dome_r), y(-dome_dy))
        .arc(x(0.0), y(-dome_dy), grid.to_dip(dome_r), 180.0, 180.0)
        .line_to(x(dome_r), y(0.0))
        .line_to(x(corner_dx), y(rim_dy))
        .close();
    let clapper = Path::new()
        .move_to(x(-clap_r), y(clap_dy))
        .arc(x(0.0), y(clap_dy), grid.to_dip(clap_r), 180.0, -180.0);
    let ink = rect_ink(
        cx_dev + a - corner_dx - st.half(),
        cy_dev + a - dome_dy - dome_r - st.half(),
        cx_dev + a + corner_dx + st.half(),
        cy_dev + a + clap_dy + clap_r + st.half(),
        grid,
    );
    BellGeom { box_rect: b.rect(), body, clapper, stroke_dip: st.dips, ink, stroke_dev: st.dev }
}

/// 铃铛字形（20 DIP 盒）：钟体 + 钟舌，同色同宽圆头描边。面/角标/缩放/摆动由 dock 负责。
pub fn paint_bell_glyph(g: &Gfx, color: D2D1_COLOR_F, cx: f32, cy: f32) -> Result<()> {
    let geom = bell_geometry(PixelGrid::from_gfx(g), cx, cy);
    set_color(g, color)?;
    stroke_path(g, &geom.body, geom.stroke_dip, true)?;
    stroke_path(g, &geom.clapper, geom.stroke_dip, true)?;
    Ok(())
}

// ───────────────────────── 音频喇叭 ─────────────────────────

/// 占位选出的画法：未采样只画喇叭 + 淡点；静音/0 档画红叉；其余按 1/2/3 道波弧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioMark {
    Placeholder,
    Cross,
    Waves(usize),
}

pub(crate) fn audio_mark(volume: Option<f32>, muted: bool) -> AudioMark {
    match volume {
        None => AudioMark::Placeholder,
        Some(v) => {
            let tier = volume_tier(v, muted);
            if muted || tier == 0 {
                AudioMark::Cross
            } else {
                AudioMark::Waves(tier.clamp(1, 3) as usize)
            }
        }
    }
}

/// 音频字形几何（24 网格、`glyph_px` DIP 方盒；Dock 格 20、静音钮 19）。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct AudioGeom {
    pub box_rect: D2D_RECT_F,
    pub speaker: Path,
    pub waves: Vec<Path>,
    pub cross: Vec<Path>,
    pub placeholder: Option<Path>,
    pub stroke_dip: f32,
    pub ink: D2D_RECT_F,
    pub mark: AudioMark,
    pub radii_dev: [f32; 3],
    pub stroke_dev: f32,
}

const ARC_HALF_DEG: f32 = 48.0;

pub(crate) fn audio_geometry(
    grid: PixelGrid,
    cx: f32,
    cy: f32,
    glyph_px: f32,
    volume: Option<f32>,
    muted: bool,
) -> AudioGeom {
    let nominal = glyph_px.max(8.0);
    let b = GlyphBox::centered(grid, cx, cy, nominal, nominal);
    let u = b.w / 24.0;
    let mark = audio_mark(volume, muted);
    // 喇叭实心轮廓：嘴部右沿为锚，围绕同一基线对称取整。
    let dx_neck = (4.0 * u).round();
    let dx_back = (8.0 * u).round();
    let shoulder = (3.0 * u).round();
    let tip = (7.0 * u).round();
    let c_y = (b.h / 2.0).round();

    let st = StrokeSnap::unified(grid);
    let a = st.align;
    // 奇数线宽时圆弧中心线半径加半个设备像素（圆心保持与喇叭同一整数中心）。
    let radius_align = if (st.dev as i64) % 2 != 0 { 0.5 } else { 0.0 };
    let k = grid.device_per_dip();
    let req = [(4.0 * k).round(), (7.0 * k).round(), (10.0 * k).round()];
    let ceil_half = (st.dev / 2.0).ceil();

    // 喇叭锚点全程固定（占位/1/2/3 档/静音都不移位，切换音量不跳）：
    // 把「喇叭左沿 ↔ 最高档最外弧右沿」的整组墨迹居中到盒心；低档与红叉只画右侧的部分墨迹。
    let dot_r = (1.2 * k).round().max(1.0);
    let dot_off = (6.0 * k).round().max(dot_r + 3.0);
    let right_extent = req[2] + radius_align + st.half();
    let c_x = (b.w / 2.0 - (right_extent - dx_back) / 2.0).round();
    let speaker = Path::polyline(&[
        (b.x(c_x), b.y(c_y - tip)),
        (b.x(c_x - dx_neck), b.y(c_y - shoulder)),
        (b.x(c_x - dx_back), b.y(c_y - shoulder)),
        (b.x(c_x - dx_back), b.y(c_y + shoulder)),
        (b.x(c_x - dx_neck), b.y(c_y + shoulder)),
        (b.x(c_x), b.y(c_y + tip)),
    ])
    .close();

    let max_outer = b.w - c_x - ceil_half;
    let r3 = req[2].min(max_outer).max(1.0);
    let r2 = req[1].min(r3 - st.dev - 1.0).max(1.0);
    let r1 = req[0].min(r2 - st.dev - 1.0).max(1.0);
    let radii = [r1, r2, r3];

    let mut waves = Vec::new();
    if let AudioMark::Waves(t) = mark {
        for r in radii.iter().take(t) {
            let arc = Path::new().arc(
                b.x(c_x),
                b.y(c_y),
                grid.to_dip(r + radius_align),
                -ARC_HALF_DEG,
                2.0 * ARC_HALF_DEG,
            );
            waves.push(arc);
        }
    }

    let (cross, placeholder) = match mark {
        AudioMark::Cross => {
            let qx = |gx: f32| (gx * u).floor() + a;
            let (x1, x2, y1, y2) = (qx(16.0), qx(22.0), qx(9.0), qx(15.0));
            (
                vec![
                    Path::polyline(&[(b.x(x1), b.y(y1)), (b.x(x2), b.y(y2))]),
                    Path::polyline(&[(b.x(x2), b.y(y1)), (b.x(x1), b.y(y2))]),
                ],
                None,
            )
        }
        AudioMark::Placeholder => {
            let dx = c_x + dot_off;
            (Vec::new(), Some(Path::circle(b.x(dx), b.y(c_y), grid.to_dip(dot_r))))
        }
        _ => (Vec::new(), None),
    };

    // 实际墨迹包围盒（设备像素 → 逻辑）。
    let mut l = b.left + c_x - dx_back;
    let mut t = b.top + c_y - tip;
    let mut rr = b.left + c_x;
    let mut bb = b.top + c_y + tip;
    match mark {
        AudioMark::Waves(tier) => {
            let rd = radii[tier - 1];
            let eff = rd + radius_align + st.half();
            let ang = ARC_HALF_DEG.to_radians();
            let rmax = (b.left + c_x) + eff;
            let yspan = (rd + radius_align) * ang.sin() + st.half();
            rr = rr.max(rmax);
            t = t.min(b.top + c_y - yspan);
            bb = bb.max(b.top + c_y + yspan);
        }
        AudioMark::Cross => {
            let qx = |gx: f32| (gx * u).floor() + a;
            let (xa, xb, ya, yb) =
                (b.left + qx(16.0), b.left + qx(22.0), b.top + qx(9.0), b.top + qx(15.0));
            rr = rr.max(xb + st.half());
            l = l.min(xa - st.half());
            t = t.min(ya - st.half());
            bb = bb.max(yb + st.half());
        }
        AudioMark::Placeholder => {
            let dcx = b.left + c_x + dot_off;
            rr = rr.max(dcx + dot_r);
            t = t.min(b.top + c_y - dot_r);
            bb = bb.max(b.top + c_y + dot_r);
        }
    }
    let ink = rect_ink(l, t, rr, bb, grid);
    AudioGeom {
        box_rect: b.rect(),
        speaker,
        waves,
        cross,
        placeholder,
        stroke_dip: st.dips,
        ink,
        mark,
        radii_dev: radii,
        stroke_dev: st.dev,
    }
}

/// 音频喇叭字形（24 网格）：本体实心 `pal.fg`；1/2/3 道弧按 `volume_tier`；静音/0 档
/// `pal.danger` 红叉；`volume=None` 仅本体 + 淡点占位。弧与本体同一中心/基线。
pub fn paint_audio_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    glyph_px: f32,
    volume: Option<f32>,
    muted: bool,
) -> Result<()> {
    let geom = audio_geometry(PixelGrid::from_gfx(g), cx, cy, glyph_px, volume, muted);
    set_color(g, pal.fg)?;
    fill_path(g, &geom.speaker)?;
    match geom.mark {
        AudioMark::Placeholder => {
            if let Some(dot) = &geom.placeholder {
                set_color(g, with_alpha(pal.fg, 0.55))?;
                fill_path(g, dot)?;
            }
        }
        AudioMark::Cross => {
            set_color(g, pal.danger)?;
            for line in &geom.cross {
                stroke_path(g, line, geom.stroke_dip, true)?;
            }
        }
        AudioMark::Waves(_) => {
            set_color(g, pal.fg)?;
            for arc in &geom.waves {
                stroke_path(g, arc, geom.stroke_dip, true)?;
            }
        }
    }
    Ok(())
}

// ───────────────────────── 网络字形 ─────────────────────────

/// 网络字形几何（24 网格 → 20 DIP 盒）。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct NetGeom {
    pub box_rect: D2D_RECT_F,
    pub arcs: Vec<Path>,
    pub dot: Option<Path>,
    pub slash: Option<Path>,
    pub port: Vec<Path>,
    pub unknown_stroke: Vec<Path>,
    pub unknown_fill: Option<Path>,
    pub stroke_dip: f32,
    pub ink: D2D_RECT_F,
    pub stroke_dev: f32,
}

/// Wi-Fi 三弧以正上方（-90°）为轴左右各 `42°`（总扫角 `84°`）：既保留清晰的三道弧，
/// 又让最外弧的圆头 + 描边在 96/120/144/192 DPI 下都留在 20 DIP 盒内。
const WIFI_ARC_HALF: f32 = 42.0;
const WIFI_ARC_START: f32 = -90.0 - WIFI_ARC_HALF;
const WIFI_ARC_SWEEP: f32 = 2.0 * WIFI_ARC_HALF;

/// 从圆弧中心线 `[-137°, -43°]` 里扣掉离斜杠中心线太近的角度段，返回可画的子弧。
///
/// 斜杠与弧都用宽 `sw` 的圆头描边；要求两墨迹之间至少留 `gap` 设备像素，所以圆弧
/// 中心线必须离斜杠中心线至少 `sw + gap`。用细步采样分组 + 二分细化边界，纯函数可测。
fn kept_arc_segments(
    pivot: (f32, f32),
    radius: f32,
    a0: f32,
    sweep: f32,
    slash: ((f32, f32), (f32, f32)),
    clearance: f32,
) -> Vec<(f32, f32)> {
    let ((x0, y0), (x1, y1)) = slash;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= f32::EPSILON {
        return vec![(a0, a0 + sweep)];
    }
    let nx = -dy / len;
    let ny = dx / len;
    let dist = |deg: f32| -> f32 {
        let t = deg.to_radians();
        let px = pivot.0 + radius * t.cos();
        let py = pivot.1 + radius * t.sin();
        ((px - x0) * nx + (py - y0) * ny).abs()
    };
    let kept = |deg: f32| dist(deg) >= clearance;
    // 约 0.1° 一步：即使弧与斜杠只擦过也能分辨；边界再二分到 1e-4°。
    let steps = ((sweep.abs() * 10.0).ceil() as usize).max(46);
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut start: Option<f32> = None;
    let mut prev_deg = a0;
    let mut prev_kept = kept(a0);
    if prev_kept {
        start = Some(a0);
    }
    for i in 1..=steps {
        let deg = a0 + sweep * i as f32 / steps as f32;
        let k = kept(deg);
        if k != prev_kept {
            // 在 [prev_deg, deg] 上二分找切换点。
            let (mut lo, mut hi) = (prev_deg, deg);
            for _ in 0..24 {
                let mid = 0.5 * (lo + hi);
                if kept(mid) == prev_kept {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let edge = 0.5 * (lo + hi);
            if prev_kept {
                out.push((start.unwrap_or(a0), edge));
                start = None;
            } else {
                start = Some(edge);
            }
        }
        prev_deg = deg;
        prev_kept = k;
    }
    if let Some(s) = start {
        out.push((s, a0 + sweep));
    }
    out.retain(|(s, e)| (e - s).abs() > 0.5);
    out
}

pub(crate) fn net_geometry(
    grid: PixelGrid,
    cx: f32,
    cy: f32,
    net: &NetState,
) -> NetGeom {
    let b = GlyphBox::centered(grid, cx, cy, 20.0, 20.0);
    let u = b.w / 24.0;
    let st = StrokeSnap::unified(grid);
    let a = st.align;
    let mut arcs = Vec::new();
    let mut dot = None;
    let mut slash = None;
    let mut port = Vec::new();
    let mut unknown_stroke = Vec::new();
    let mut unknown_fill = None;
    let ink: D2D_RECT_F;

    match net {
        NetState::Wifi { .. } | NetState::Offline => {
            let pivot = ((12.0 * u).round(), (18.8 * u).round());
            let radii = [
                (4.8 * u).round(),
                (9.6 * u).round(),
                (14.4 * u).round(),
            ];
            let radius_align = if (st.dev as i64) % 2 != 0 { 0.5 } else { 0.0 };
            let dot_r = (2.0 * u).round().max(1.0);
            let abs = |p: (f32, f32)| (b.x(p.0), b.y(p.1));
            let r_outer = radii[2] + radius_align;
            let half_rad = WIFI_ARC_HALF.to_radians();
            let x_extent = r_outer * half_rad.sin() + st.half();
            let y_bottom_arc = pivot.1 - r_outer * half_rad.cos() + st.half();
            if matches!(net, NetState::Wifi { .. }) {
                for r in radii {
                    arcs.push(Path::new().arc(
                        b.x(pivot.0),
                        b.y(pivot.1),
                        grid.to_dip(r + radius_align),
                        WIFI_ARC_START,
                        WIFI_ARC_SWEEP,
                    ));
                }
                dot = Some(Path::circle(
                    b.x(pivot.0),
                    b.y(pivot.1),
                    grid.to_dip(dot_r),
                ));
                ink = rect_ink(
                    b.left + pivot.0 - x_extent,
                    b.top + pivot.1 - r_outer - st.half(),
                    b.left + pivot.0 + x_extent,
                    b.top + pivot.1 + dot_r,
                    grid,
                );
            } else {
                // 离线：同一组弧的中心线做斜杠避让裁切（真实留缝，不叠画底色的假切断）。
                let s0 = ((4.5 * u).round(), (4.5 * u).round());
                let s1 = ((19.5 * u).round(), (19.5 * u).round());
                let gap_dev = grid.device_per_dip().round().max(1.0);
                let clearance = grid.to_dip(st.dev + gap_dev);
                let slash_abs = (abs(s0), abs(s1));
                for r in radii {
                    for (sa, sb) in kept_arc_segments(
                        abs(pivot),
                        grid.to_dip(r + radius_align),
                        WIFI_ARC_START,
                        WIFI_ARC_SWEEP,
                        slash_abs,
                        clearance,
                    ) {
                        arcs.push(Path::new().arc(
                            b.x(pivot.0),
                            b.y(pivot.1),
                            grid.to_dip(r + radius_align),
                            sa,
                            sb - sa,
                        ));
                    }
                }
                let path = Path::polyline(&[abs(s0), abs(s1)]);
                slash = Some(path);
                let slash_ink = rect_ink(
                    b.left + s0.0 - st.half(),
                    b.top + s0.1 - st.half(),
                    b.left + s1.0 + st.half(),
                    b.top + s1.1 + st.half(),
                    grid,
                );
                let arcs_ink = rect_ink(
                    b.left + pivot.0 - x_extent,
                    b.top + pivot.1 - r_outer - st.half(),
                    b.left + pivot.0 + x_extent,
                    b.top + y_bottom_arc,
                    grid,
                );
                ink = slash_ink.into_union(arcs_ink);
            }
        }
        NetState::Ethernet { .. } => {
            let (cx_line, cy_line) = st.center_of(b);
            let hw = (7.2 * u).round().max(2.0);
            let body_bottom = (7.2 * u).round().max(2.0);
            let radius = (2.4 * u).round().max(1.0);
            let pin_x = (3.6 * u).round().max(1.0);
            let pin_top = -(7.2 * u).round().max(2.0);
            let slot_y = (3.6 * u).round().max(1.0);
            let slot_half = (2.4 * u).round().max(1.0);
            let x = |dx: f32| grid.to_dip(cx_line + dx + a);
            let y = |dy: f32| grid.to_dip(cy_line + dy + a);
            let body = Path::rounded_rect(
                x(-hw),
                y(0.0),
                grid.to_dip(2.0 * hw),
                grid.to_dip(body_bottom),
                grid.to_dip(radius),
            );
            port.push(body);
            for sx in [-1.0f32, 1.0] {
                port.push(Path::polyline(&[(x(sx * pin_x), y(pin_top)), (x(sx * pin_x), y(0.0))]));
            }
            port.push(Path::polyline(&[(x(-slot_half), y(slot_y)), (x(slot_half), y(slot_y))]));
            ink = rect_ink(
                cx_line + a - hw - st.half(),
                cy_line + a + pin_top - st.half(),
                cx_line + a + hw + st.half(),
                cy_line + a + body_bottom + st.half(),
                grid,
            );
        }
        NetState::Unknown => {
            let (cx_line, cy_line) = st.center_of(b);
            let f = b.w / 20.0;
            let arc_cy = cy_line + (-3.0 * f).round();
            let r = (4.0 * f).round().max(1.0);
            let x = |dx: f32| grid.to_dip(cx_line + dx + a);
            let y = |dy: f32| grid.to_dip(arc_cy + dy + a);
            let hook = Path::new()
                .arc(x(0.0), y(0.0), grid.to_dip(r), 160.0, 230.0)
                .cubic(
                    (x((2.46 * f).round()), y((3.7 * f).round())),
                    (x((1.2 * f).round()), y((4.8 * f).round())),
                    (x(0.0), y((5.0 * f).round())),
                );
            unknown_stroke.push(hook);
            let dot_r = (2.0 * f).floor().max(1.0);
            let dot_cx = b.left + (b.w / 2.0).round();
            let dot_cy = arc_cy.round() + (9.4 * f).round();
            unknown_fill = Some(Path::circle(
                grid.to_dip(dot_cx),
                grid.to_dip(dot_cy),
                grid.to_dip(dot_r),
            ));
            ink = rect_ink(
                cx_line + a - r - st.half(),
                arc_cy + a - r - st.half(),
                cx_line + a + r + st.half(),
                dot_cy + dot_r,
                grid,
            );
        }
    }

    NetGeom {
        box_rect: b.rect(),
        arcs,
        dot,
        slash,
        port,
        unknown_stroke,
        unknown_fill,
        stroke_dip: st.dips,
        ink,
        stroke_dev: st.dev,
    }
}

trait RectUnion {
    fn into_union(self, other: D2D_RECT_F) -> D2D_RECT_F;
}

impl RectUnion for D2D_RECT_F {
    fn into_union(self, other: D2D_RECT_F) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

/// 网络字形（24 网格 / 20 DIP 盒）：Wi-Fi 三弧 + 点；离线三弧（斜杠避让裁切）+ 斜杠；
/// 有线为网口轮廓 + 两针 + 内槽；未知为矢量问号（非文字）。线宽统一。
pub fn paint_network_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    net: &NetState,
) -> Result<()> {
    let geom = net_geometry(PixelGrid::from_gfx(g), cx, cy, net);
    match net {
        NetState::Wifi { .. } => {
            set_color(g, pal.fg)?;
            for arc in &geom.arcs {
                stroke_path(g, arc, geom.stroke_dip, true)?;
            }
            if let Some(dot) = &geom.dot {
                fill_path(g, dot)?;
            }
        }
        NetState::Offline => {
            set_color(g, with_alpha(pal.fg, 0.45))?;
            for arc in &geom.arcs {
                stroke_path(g, arc, geom.stroke_dip, true)?;
            }
            if let Some(slash) = &geom.slash {
                set_color(g, with_alpha(pal.fg, 0.8))?;
                stroke_path(g, slash, geom.stroke_dip, true)?;
            }
        }
        NetState::Ethernet { .. } => {
            set_color(g, pal.fg)?;
            for p in &geom.port {
                stroke_path(g, p, geom.stroke_dip, true)?;
            }
        }
        NetState::Unknown => {
            set_color(g, with_alpha(pal.fg, 0.6))?;
            for p in &geom.unknown_stroke {
                stroke_path(g, p, geom.stroke_dip, true)?;
            }
            if let Some(dot) = &geom.unknown_fill {
                fill_path(g, dot)?;
            }
        }
    }
    Ok(())
}

// ───────────────────────── 电量 ─────────────────────────

/// 电量墨色档位（沿用现有优先级）：低电量（`is_low_battery`，充电中不红）→ `danger`；
/// 百分比未知 → `fg@0.55` 的未知灰；其余正常 → `fg`。充电闪电另由 `charging` 叠加 accent。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PowerTone {
    Normal,
    Low,
    Unknown,
}

pub(crate) fn power_tone(power: &PowerState) -> PowerTone {
    if is_low_battery(power) {
        PowerTone::Low
    } else if power.percent.is_none() {
        PowerTone::Unknown
    } else {
        PowerTone::Normal
    }
}

/// 电量字形几何（20 DIP 盒、加粗电池 + 正极帽 + 像素内芯 + 充电闪电）。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct PowerGeom {
    pub box_rect: D2D_RECT_F,
    pub body_rect: D2D_RECT_F,
    pub body_radius_dip: f32,
    pub body_stroke_dip: f32,
    pub tip_rect: D2D_RECT_F,
    pub tip_radius_dip: f32,
    pub core_rect: Option<D2D_RECT_F>,
    pub core_radius_dip: f32,
    pub bolt: Option<Path>,
    pub ink: D2D_RECT_F,
    pub stroke_dev: f32,
    pub core_max_dev: f32,
}

pub(crate) fn power_geometry(
    grid: PixelGrid,
    cx: f32,
    cy: f32,
    power: &PowerState,
) -> PowerGeom {
    let b = GlyphBox::centered(grid, cx, cy, 20.0, 20.0);
    let u = b.w / 24.0;
    let st = StrokeSnap::unified(grid);
    let a = st.align;
    let half = st.half();
    let (cx_line, cy_line) = st.center_of(b);
    let (_fill_x, fill_y) = b.center_dev();
    let fill_y = fill_y.round();
    let l = (9.6 * u).round().max(2.0);
    let r = (7.2 * u).round().max(2.0);
    let h = (4.8 * u).round().max(2.0);
    let radius = (2.4 * u).round().max(1.0);
    let body_left = cx_line + a - l;
    let body_right = cx_line + a + r;
    let body_top = cy_line + a - h;
    let body_bottom = cy_line + a + h;
    let body_rect = rect_ink(body_left, body_top, body_right, body_bottom, grid);
    let outer_left = body_left - half;
    let outer_right = body_right + half;
    let outer_top = body_top - half;
    let outer_bottom = body_bottom + half;

    let tw = (2.16 * u).round().max(1.0);
    let th = (2.4 * u).round().max(1.0);
    let tip_r = (1.2 * u).round().min((tw / 2.0).min(th));
    let tip_rect = rect_ink(outer_right, fill_y - th, outer_right + tw, fill_y + th, grid);

    // 内腔：电池框内侧再留 `margin` 个整设备像素；起点向上/左取整边界。
    let margin = (0.8 * b.w / 20.0).round().max(1.0);
    let cav_left = body_left + half + margin;
    let cav_right = body_right - half - margin;
    let cav_top = body_top + half + margin;
    let cav_bottom = body_bottom - half - margin;
    let core_l = cav_left.ceil();
    let core_r = cav_right.floor();
    let core_t = cav_top.ceil();
    let core_b = cav_bottom.floor();
    let core_max = (core_r - core_l).max(0.0) as f32;
    let core_radius = (1.2 * u).round().max(0.0);
    let mut core_rect = None;
    let mut core_rad = 0.0f32;
    if let Some(pct) = power.percent {
        if core_max >= 1.0 && core_b >= core_t + 1.0 {
            let w = (core_max * pct.min(100) as f32 / 100.0).round();
            if w >= 1.0 {
                let rr = core_radius.min((w / 2.0).floor()).min(((core_b - core_t) / 2.0).floor());
                core_rect = Some(rect_ink(core_l, core_t, core_l + w, core_b, grid));
                core_rad = rr;
            }
        }
    }

    let bolt_dev: Option<[(f32, f32); 6]> = if power.charging {
        let grid_pts = [
            (14.4 * u, 2.4 * u),
            (7.2 * u, 13.2 * u),
            (12.0 * u, 13.2 * u),
            (9.6 * u, 21.6 * u),
            (18.0 * u, 10.8 * u),
            (13.2 * u, 10.8 * u),
        ];
        Some(grid_pts.map(|(gx, gy)| (gx.round(), gy.round())))
    } else {
        None
    };
    let bolt = bolt_dev.map(|pts| {
        Path::polyline(&pts.map(|(dx, dy)| (b.x(dx), b.y(dy)))).close()
    });

    let mut left = outer_left;
    let mut right = outer_right + tw;
    let mut top = outer_top;
    let mut bottom = outer_bottom;
    if let Some(pts) = &bolt_dev {
        // 闪电多边形覆盖的顶点范围（整数设备像素）。
        for &(dx, dy) in pts {
            left = left.min(b.left + dx);
            right = right.max(b.left + dx);
            top = top.min(b.top + dy);
            bottom = bottom.max(b.top + dy);
        }
    }
    PowerGeom {
        box_rect: b.rect(),
        body_rect,
        body_radius_dip: grid.to_dip(radius),
        body_stroke_dip: st.dips,
        tip_rect,
        tip_radius_dip: grid.to_dip(tip_r),
        core_rect,
        core_radius_dip: grid.to_dip(core_rad),
        bolt,
        ink: rect_ink(left, top, right, bottom, grid),
        stroke_dev: st.dev,
        core_max_dev: core_max,
    }
}

/// 电量字形（20 DIP）：加粗电池框 + 正极帽 + 按百分比的像素内芯；低电量整框/内芯
/// `pal.danger`、未知框 `fg@0.55`、充电叠 `pal.accent` 实心闪电。状态选择沿用核心逻辑。
pub fn paint_power_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    power: &PowerState,
) -> Result<()> {
    let geom = power_geometry(PixelGrid::from_gfx(g), cx, cy, power);
    let tone = power_tone(power);
    let frame_color = match tone {
        PowerTone::Low => pal.danger,
        PowerTone::Unknown => with_alpha(pal.fg, 0.55),
        PowerTone::Normal => pal.fg,
    };
    set_color(g, frame_color)?;
    stroke_path(g, &Path::rounded_rect(
        geom.body_rect.left,
        geom.body_rect.top,
        geom.body_rect.right - geom.body_rect.left,
        geom.body_rect.bottom - geom.body_rect.top,
        geom.body_radius_dip,
    ), geom.body_stroke_dip, true)?;
    fill_round(g, geom.tip_rect, geom.tip_radius_dip)?;
    if let Some(core) = geom.core_rect {
        set_color(g, if tone == PowerTone::Low { pal.danger } else { pal.fg })?;
        fill_round(g, core, geom.core_radius_dip)?;
    }
    if let Some(bolt) = &geom.bolt {
        set_color(g, pal.accent)?;
        fill_path(g, bolt)?;
    }
    Ok(())
}

// ───────────────────────── 信号格 / 小锁 / 返回箭头（netpanel 对外契约） ─────────────────────────

/// 四格信号条几何（设备像素）：整数宽/高、固定整数步进、同一整数基线。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BarsGeom {
    pub box_rect: D2D_RECT_F,
    pub bars: [D2D_RECT_F; 4],
    pub radius_dip: f32,
    pub ink: D2D_RECT_F,
    pub bar_w: f32,
    pub gap: f32,
    pub step: f32,
    pub heights: [f32; 4],
    pub lit: usize,
    pub width_dev: f32,
    pub height_dev: f32,
}

pub(crate) fn bars_geometry(grid: PixelGrid, x: f32, cy: f32, signal: u8) -> BarsGeom {
    let k = grid.device_per_dip();
    let lit = crate::netpanel::signal_bars(signal);
    let w = (3.0 * k).round().max(1.0);
    let gap = (2.0 * k).round().max(1.0);
    let h0 = (4.0 * k).round().max(1.0);
    let dh = (3.0 * k).round().max(1.0);
    let heights = [h0, h0 + dh, h0 + 2.0 * dh, h0 + 3.0 * dh];
    let max_h = heights[3];
    let width = 4.0 * w + 3.0 * gap;
    let step = w + gap;
    let left_dev = grid.to_device(x).round();
    let right_dev = left_dev + width;
    let bottom_dev = (grid.to_device(cy) + max_h / 2.0).round();
    let top_dev = bottom_dev - max_h;
    let mut bars = [D2D_RECT_F::default(); 4];
    for (i, h) in heights.iter().enumerate() {
        let bx = left_dev + i as f32 * step;
        bars[i] = rect_ink(bx, bottom_dev - *h, bx + w, bottom_dev, grid);
    }
    let rad = (1.0 * k).round().clamp(1.0, (w / 2.0).min(h0 / 2.0));
    BarsGeom {
        box_rect: rect_ink(left_dev, top_dev, right_dev, bottom_dev, grid),
        bars,
        radius_dip: grid.to_dip(rad),
        ink: rect_ink(left_dev, top_dev, right_dev, bottom_dev, grid),
        bar_w: w,
        gap,
        step,
        heights,
        lit,
        width_dev: width,
        height_dev: max_h,
    }
}

/// Wi-Fi 列表每行左侧的四格信号条：宽/高/间距/柱宽都是整设备像素，亮格 `pal.fg`、
/// 未亮格 `with_alpha(pal.fg, 0.24)`（只变墨色对比），底边基线对齐、整体在行 `cy` 居中。
pub fn paint_signal_bars(g: &Gfx, pal: &Palette, x: f32, cy: f32, signal: u8) -> Result<()> {
    let geom = bars_geometry(PixelGrid::from_gfx(g), x, cy, signal);
    for (i, bar) in geom.bars.iter().enumerate() {
        let color = if i < geom.lit { pal.fg } else { with_alpha(pal.fg, 0.24) };
        set_color(g, color)?;
        fill_round(g, *bar, geom.radius_dip)?;
    }
    Ok(())
}

/// 小锁几何：12×14 DIP 盒（按 DPI 取整设备像素），梁为 2 DIP 级圆头描边、锁体实心圆角矩形。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct LockGeom {
    pub box_rect: D2D_RECT_F,
    pub shackle: Path,
    pub body_rect: D2D_RECT_F,
    pub body_radius_dip: f32,
    pub stroke_dip: f32,
    pub ink: D2D_RECT_F,
    pub stroke_dev: f32,
    pub width_dev: f32,
    pub height_dev: f32,
}

pub(crate) fn lock_geometry(grid: PixelGrid, cx: f32, cy: f32) -> LockGeom {
    let b = GlyphBox::centered(grid, cx, cy, 12.0, 14.0);
    let st = StrokeSnap::unified(grid);
    let a = st.align;
    let half = st.half();
    // 盒内以自己吸附到的设备像素为量纲（12×12 比例）：锁体占满盒宽，梁约为体宽的 2/3。
    let sx = b.w / 12.0;
    let sy = b.h / 14.0;
    let (cx_dev, cy_dev) = st.center_of(b);
    // 锁梁半圆：顶外沿 = 盒顶（中心线顶 = 盒顶 + half），半径 r=3/12 宽，圆心在顶中心线下 r。
    let r = (3.0 * sx).round().max(1.0);
    let arch_center_y = b.top + half + r;
    let arch_center_x = cx_dev + a;
    let left_x = arch_center_x - r;
    let right_x = arch_center_x + r;
    // 锁体：实心圆角矩形，占满盒宽，从 6/14 高（按实测设备高度比例取整）延伸到盒底。
    let body_top_off = (6.0 * sy).round().clamp(1.0, b.h - 2.0);
    let leg_bottom = b.top + body_top_off + (2.0 * sy).round().max(1.0);
    let shackle = Path::new()
        .move_to(grid.to_dip(left_x), grid.to_dip(leg_bottom))
        .line_to(grid.to_dip(left_x), grid.to_dip(arch_center_y))
        .arc(
            grid.to_dip(arch_center_x),
            grid.to_dip(arch_center_y),
            grid.to_dip(r),
            180.0,
            180.0,
        )
        .line_to(grid.to_dip(right_x), grid.to_dip(arch_center_y))
        .line_to(grid.to_dip(right_x), grid.to_dip(leg_bottom));
    let body_w = b.w;
    let body_top_abs = b.top + body_top_off;
    let body_h = (b.top + b.h - body_top_abs).max(2.0);
    let body_radius = (2.2 * sx.min(sy)).round().clamp(1.0, body_h / 2.0);
    let body_rect = rect_ink(b.left, body_top_abs, b.left + body_w, body_top_abs + body_h, grid);
    let top_outer = arch_center_y - r - half;
    let left_outer = arch_center_x - r - half;
    let right_outer = arch_center_x + r + half;
    let ink = rect_ink(
        b.left.min(left_outer),
        top_outer.min(b.top),
        b.left.max(right_outer).max(b.left + body_w),
        body_top_abs + body_h,
        grid,
    );
    let _ = cy_dev;
    LockGeom {
        box_rect: b.rect(),
        shackle,
        body_rect,
        body_radius_dip: grid.to_dip(body_radius),
        stroke_dip: st.dips,
        ink,
        stroke_dev: st.dev,
        width_dev: b.w,
        height_dev: b.h,
    }
}

/// 加密 Wi-Fi 小锁（约 12×14 DIP）：圆头锁梁 2 DIP 级整设备像素描边 + 实心圆角锁体，
/// 中心对准给定 `(cx, cy)`。`color` 决定整体墨色（含禁用态透明度）。
pub fn paint_lock(g: &Gfx, _pal: &Palette, cx: f32, cy: f32, color: D2D1_COLOR_F) -> Result<()> {
    let geom = lock_geometry(PixelGrid::from_gfx(g), cx, cy);
    // 梁腿伸进锁体内部，两笔重叠：半透明（禁用态）时放进不透明度层统一乘 alpha，
    // 避免重叠处被二次加深。
    if color.a < 0.999 {
        let layer = push_opacity(g, color.a.clamp(0.0, 1.0))?;
        set_color(g, D2D1_COLOR_F { a: 1.0, ..color })?;
        stroke_path(g, &geom.shackle, geom.stroke_dip, true)?;
        fill_round(g, geom.body_rect, geom.body_radius_dip)?;
        drop(layer);
    } else {
        set_color(g, color)?;
        stroke_path(g, &geom.shackle, geom.stroke_dip, true)?;
        fill_round(g, geom.body_rect, geom.body_radius_dip)?;
    }
    Ok(())
}

/// 返回箭头几何：24×24 设计网格的 `‹` 折线圆头描边，整体在 24 DIP 盒（→32×32 命中区）居中。
#[derive(Clone, Debug)]
#[allow(dead_code)] // 度量字段供纯几何单测/验收读取
pub(crate) struct ArrowGeom {
    pub box_rect: D2D_RECT_F,
    pub stroke_path: Path,
    pub stroke_dip: f32,
    pub ink: D2D_RECT_F,
    pub stroke_dev: f32,
    pub box_dev: f32,
}

pub(crate) fn arrow_geometry(grid: PixelGrid, cx: f32, cy: f32) -> ArrowGeom {
    let b = GlyphBox::centered(grid, cx, cy, 24.0, 24.0);
    let st = StrokeSnap::unified(grid);
    let a = st.align;
    let u = b.w / 24.0;
    let (cx_line, cy_line) = st.center_of(b);
    let dx_tip = (4.0 * u).round().max(1.0);
    let dx_end = dx_tip;
    let dy = (7.0 * u).round().max(1.0);
    let x = |dx: f32| grid.to_dip(cx_line + dx + a);
    let y = |dy: f32| grid.to_dip(cy_line + dy + a);
    let chevron = Path::polyline(&[(x(dx_end), y(-dy)), (x(-dx_tip), y(0.0)), (x(dx_end), y(dy))]);
    let ink = rect_ink(
        cx_line + a - dx_tip - st.half(),
        cy_line + a - dy - st.half(),
        cx_line + a + dx_end + st.half(),
        cy_line + a + dy + st.half(),
        grid,
    );
    ArrowGeom {
        box_rect: b.rect(),
        stroke_path: chevron,
        stroke_dip: st.dips,
        ink,
        stroke_dev: st.dev,
        box_dev: b.w,
    }
}

/// 返回箭头（`‹` 形折线、圆头圆角描边），`(cx, cy)` 为 32×32 命中区/按钮中心。
pub fn paint_back_arrow(
    g: &Gfx,
    _pal: &Palette,
    cx: f32,
    cy: f32,
    color: D2D1_COLOR_F,
) -> Result<()> {
    let geom = arrow_geometry(PixelGrid::from_gfx(g), cx, cy);
    set_color(g, color)?;
    stroke_path(g, &geom.stroke_path, geom.stroke_dip, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_draw::path::Cmd;

    const DPIS: [f32; 4] = [96.0, 120.0, 144.0, 192.0];
    const SCALES: [f32; 2] = [1.0, 2.0];
    const ANCHORS: [(f32, f32); 3] = [(36.0, 38.0), (73.25, 91.4), (40.5, 164.5)];

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-3 * a.abs().max(b.abs()).max(1.0)
    }

    fn whole(v: f32) -> bool {
        (v - v.round()).abs() < 0.002
    }

    fn on_grid(v: f32, g: PixelGrid) -> bool {
        whole(g.to_device(v))
    }

    fn rect_on_grid(r: D2D_RECT_F, g: PixelGrid) -> bool {
        on_grid(r.left, g) && on_grid(r.top, g) && on_grid(r.right, g) && on_grid(r.bottom, g)
    }

    fn assert_inside(inner: D2D_RECT_F, outer: D2D_RECT_F, label: &str) {
        let eps = 0.02;
        assert!(
            inner.left >= outer.left - eps
                && inner.top >= outer.top - eps
                && inner.right <= outer.right + eps
                && inner.bottom <= outer.bottom + eps,
            "{label}: ink ({:?}) 越出声明盒 ({:?})",
            inner,
            outer
        );
    }

    fn center_dev(r: D2D_RECT_F, g: PixelGrid) -> (f32, f32) {
        let k = g.device_per_dip();
        (((r.left + r.right) / 2.0 * k), ((r.top + r.bottom) / 2.0 * k))
    }

    fn center_offset(r: D2D_RECT_F, g: PixelGrid, cx: f32, cy: f32) -> (f32, f32) {
        let (mx, my) = center_dev(r, g);
        (mx - g.to_device(cx), my - g.to_device(cy))
    }

    fn cell(center: (f32, f32), half: f32) -> D2D_RECT_F {
        D2D_RECT_F {
            left: center.0 - half,
            top: center.1 - half,
            right: center.0 + half,
            bottom: center.1 + half,
        }
    }

    // ── 像素吸附辅助 ──

    #[test]
    fn 像素换算遵守_dpi_scale_公式并吸附到整设备像素() {
        for dpi in DPIS {
            for scale in [1.0f32, 2.0, 3.0] {
                let g = PixelGrid::new(dpi, scale);
                assert!(approx(g.device_per_dip(), dpi / 96.0 * scale), "dpi {dpi} scale {scale}");
                for logical in [0.0f32, 1.0, 2.0, 3.5, 12.0, 19.0, 20.0, 24.0] {
                    let dev = g.to_device(logical);
                    assert!(approx(dev, logical * dpi / 96.0 * scale));
                    assert!(approx(g.to_dip(dev), logical));
                    let snapped = g.snap_boundary(logical);
                    assert!(on_grid(snapped, g), "{logical} -> {snapped} 应落整设备像素");
                    assert!(
                        (g.to_device(snapped) - dev).abs() <= 0.5001,
                        "吸附偏移超过半设备像素: {logical} dpi {dpi} scale {scale}"
                    );
                }
                assert_eq!(
                    g.to_device(20.0).round(),
                    (20.0 * dpi / 96.0 * scale).round()
                );
            }
        }
        // 异常输入兜底：非有限 DPI / scale<1（g.scale 契约恒 ≥1）退回 96DPI、scale 1。
        let f = PixelGrid::new(f32::NAN, 0.0);
        assert_eq!(f.device_per_dip(), 1.0);
        assert_eq!(f.to_device(20.0), 20.0);
        let f2 = PixelGrid::new(-120.0, f32::INFINITY);
        assert_eq!(f2.device_per_dip(), 1.0);
    }

    #[test]
    fn 标称图标盒四边吸附设备像素且中心偏差不超过半像素() {
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                for (wd, hd) in [(20.0f32, 20.0f32), (19.0, 19.0), (12.0, 14.0), (24.0, 24.0)] {
                    for &(cx, cy) in &ANCHORS {
                        let b = GlyphBox::centered(g, cx, cy, wd, hd);
                        let rect = b.rect();
                        assert!(rect_on_grid(rect, g), "盒边应落整设备像素 dpi {dpi} scale {scale}");
                        assert_eq!(b.w, g.to_device(wd).round().max(1.0));
                        assert_eq!(b.h, g.to_device(hd).round().max(1.0));
                        assert!(whole(b.w) && whole(b.h));
                        let (dx, dy) = center_offset(rect, g, cx, cy);
                        assert!(
                            dx.abs() <= 0.5001 && dy.abs() <= 0.5001,
                            "盒心 {cx},{cy} dpi {dpi} scale {scale}: 偏移 {dx:.3},{dy:.3} 设备px"
                        );
                    }
                }
            }
        }
        // 20 DIP 盒在四档 DPI 下分别占 20/25/30/40 设备像素（scale=1）。
        for (dpi, want) in [(96.0, 20.0), (120.0, 25.0), (144.0, 30.0), (192.0, 40.0)] {
            let g = PixelGrid::new(dpi, 1.0);
            let b = GlyphBox::centered(g, 100.0, 100.0, 20.0, 20.0);
            assert_eq!(b.w, want, "dpi {dpi}");
            assert!(rect_on_grid(b.rect(), g));
        }
    }

    // ── 铃铛 ──

    #[test]
    fn 铃铛在四档dpi外框与墨迹落整像素且居中不越20px盒() {
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                for &(cx, cy) in &ANCHORS {
                    let geom = bell_geometry(g, cx, cy);
                    let label = format!("bell dpi{dpi} scale{scale} at {cx},{cy}");
                    assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                    assert!(rect_on_grid(geom.ink, g), "{label}: 墨迹边");
                    assert_inside(geom.ink, geom.box_rect, &label);
                    assert!(whole(geom.stroke_dev), "{label}: 描边宽度须为整设备px");
                    assert_eq!(geom.stroke_dev, g.dev_len(2.0).max(1.0), "{label}: 2DIP 描边换算");
                    assert!(geom.stroke_dev >= 2.0, "{label}: 线宽至少 2 设备像素");
                    assert!(on_grid(geom.stroke_dip, g), "{label}: 描边 DIP 宽度也落整像素");
                    assert!(approx(geom.stroke_dip, g.to_dip(geom.stroke_dev)));
                    // 20 DIP 盒（旧实现 19px）；四档 DPI 下盒宽 20/25/30/40。
                    let bw = (geom.box_rect.right - geom.box_rect.left) * g.device_per_dip();
                    assert!(approx(bw, g.to_device(20.0).round()), "{label}: 盒宽 {bw}");
                    // 钟体：闭合 + 一个半圆拱；钟舌：一条下半圆弧。
                    assert!(geom.body.cmds.iter().any(|c| matches!(c, Cmd::Arc { .. })));
                    assert!(geom.body.cmds.iter().any(|c| matches!(c, Cmd::Close)));
                    assert_eq!(
                        geom.clapper.cmds.iter().filter(|c| matches!(c, Cmd::Arc { .. })).count(),
                        1
                    );
                    if let Some(Cmd::Arc { cx: acx, sweep, .. }) =
                        geom.clapper.cmds.iter().find(|c| matches!(c, Cmd::Arc { .. }))
                    {
                        assert!(approx(*sweep, -180.0), "{label}: 钟舌弧向下");
                        let _ = acx;
                    }
                    // 视觉中心对准传入槽心：取整+奇偶栅格所致偏差 ≤1 个设备像素。
                    let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                    assert!(
                        dx.abs() <= 1.01 && dy.abs() <= 1.01,
                        "{label}: 视觉中心偏移 {dx:.2},{dy:.2} 设备px"
                    );
                }
            }
        }
    }

    // ── 音频喇叭 ──

    #[test]
    fn 音频分档静音与占位选择保持现口径() {
        use AudioMark::*;
        assert_eq!(audio_mark(None, false), Placeholder);
        assert_eq!(audio_mark(None, true), Placeholder, "未采样仍只画占位，不冒充静音");
        assert_eq!(audio_mark(Some(0.0), false), Cross, "0 档画红叉");
        assert_eq!(audio_mark(Some(0.0), true), Cross);
        assert_eq!(audio_mark(Some(-0.2), false), Cross, "负值按 core 口径归 0");
        assert_eq!(audio_mark(Some(0.001), false), Waves(1));
        assert_eq!(audio_mark(Some(0.329), false), Waves(1));
        assert_eq!(audio_mark(Some(0.33), false), Waves(2));
        assert_eq!(audio_mark(Some(0.66), false), Waves(2));
        assert_eq!(audio_mark(Some(0.661), false), Waves(3));
        assert_eq!(audio_mark(Some(1.0), false), Waves(3));
        assert_eq!(audio_mark(Some(2.0), false), Waves(3), "超 1 仍高档");
        // 静音标志优先于档位；底层仍与 core::volume_tier 同源。
        for v in [0.05f32, 0.4, 0.99, 1.0] {
            assert_eq!(audio_mark(Some(v), true), Cross, "muted v={v}");
            assert_eq!(volume_tier(v, true), 0);
        }
        assert_eq!(volume_tier(0.82, false), 3);
        assert_eq!(volume_tier(0.5, false), 2);
        assert_eq!(volume_tier(0.1, false), 1);
    }

    #[test]
    fn 音频字形20与19px两尺寸各dpi不越盒且弧间距清晰居中() {
        let states: [(Option<f32>, bool); 7] = [
            (None, false),
            (None, true),
            (Some(0.10), false),
            (Some(0.50), false),
            (Some(0.90), false),
            (Some(0.50), true),
            (Some(0.0), false),
        ];
        for nominal in [19.0f32, 20.0] {
            for dpi in DPIS {
                for scale in SCALES {
                    let g = PixelGrid::new(dpi, scale);
                    for &(cx, cy) in &ANCHORS[..2] {
                        for &(v, muted) in &states {
                            let geom = audio_geometry(g, cx, cy, nominal, v, muted);
                            let label = format!("audio {nominal}px dpi{dpi} scale{scale} {v:?}/{muted}");
                            assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                            assert_inside(geom.ink, geom.box_rect, &label);
                            let (bx, by) = center_offset(geom.box_rect, g, cx, cy);
                            assert!(
                                bx.abs() <= 0.5001 && by.abs() <= 0.5001,
                                "{label}: 盒心偏移 {bx:.2},{by:.2}"
                            );
                            assert!(whole(geom.stroke_dev) && geom.stroke_dev >= 2.0, "{label}");
                            assert!(on_grid(geom.stroke_dip, g));
                            // 实心喇叭轮廓：6 点闭合多边形，顶点落整设备像素。
                            assert_eq!(geom.speaker.cmds.len(), 7, "{label}: 喇叭应为 6 点闭合");
                            assert!(matches!(geom.speaker.cmds.last(), Some(Cmd::Close)));
                            for c in &geom.speaker.cmds {
                                match *c {
                                    Cmd::Move(x, y) | Cmd::Line(x, y) => {
                                        assert!(on_grid(x, g) && on_grid(y, g), "{label}: 顶点不整");
                                    }
                                    _ => {}
                                }
                            }
                            match audio_mark(v, muted) {
                                AudioMark::Placeholder => {
                                    assert!(geom.placeholder.is_some() && geom.waves.is_empty() && geom.cross.is_empty());
                                }
                                AudioMark::Cross => {
                                    assert_eq!(geom.cross.len(), 2, "{label}: 红叉两笔");
                                    assert!(geom.waves.is_empty() && geom.placeholder.is_none());
                                }
                                AudioMark::Waves(tier) => {
                                    assert_eq!(geom.waves.len(), tier, "{label}: 弧数=档位");
                                    assert!(geom.cross.is_empty() && geom.placeholder.is_none());
                                    assert!(tier >= 1 && tier <= 3);
                                    // 半径/线宽整设备像素；弧环之间至少留 1 个整设备像素净空。
                                    for r in geom.radii_dev {
                                        assert!(whole(r), "{label}: 弧半径应整像素 {r}");
                                    }
                                    for pair in geom.radii_dev.windows(2) {
                                        let gap = pair[1] - pair[0] - geom.stroke_dev;
                                        assert!(gap >= 1.0 - 1e-3, "{label}: 弧间距 {gap} < 1px");
                                    }
                                    for arc in &geom.waves {
                                        match arc.cmds.as_slice() {
                                            [Cmd::Arc { rx, ry, a0, sweep, .. }] => {
                                                assert!(approx(*rx, *ry));
                                                assert!(approx(*a0, -48.0) && approx(*sweep, 96.0));
                                            }
                                            other => panic!("{label}: 波弧应为单段 Arc: {other:?}"),
                                        }
                                    }
                                }
                            }
                            let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                            let k = g.device_per_dip();
                            assert!(dy.abs() <= 1.06, "{label}: 垂直中心偏移 {dy:.2} 设备px");
                            match audio_mark(v, muted) {
                                // 完整三弧与红叉的整组墨迹居中到槽心。
                                AudioMark::Waves(3) | AudioMark::Cross => assert!(
                                    dx.abs() <= 1.6,
                                    "{label}: 完整图标中心偏移 {dx:.2} 设备px (ink {:?})",
                                    geom.ink
                                ),
                                // 1/2 道弧或淡点占位只画右侧一部分墨迹：喇叭锚点不动，轻微偏左可接受。
                                _ => assert!(
                                    dx <= 0.51 && dx.abs() <= 3.1 * k + 0.51,
                                    "{label}: 低档/占位中心偏移 {dx:.2} 设备px 超界 (ink {:?})",
                                    geom.ink
                                ),
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn 音频喇叭锚点在各档各静音占位间完全一致不跳动() {
        for nominal in [19.0f32, 20.0] {
            for dpi in DPIS {
                for &(cx, cy) in &ANCHORS[..2] {
                    let g = PixelGrid::new(dpi, 1.0);
                    let base = audio_geometry(g, cx, cy, nominal, Some(0.9), false);
                    for (v, muted) in [
                        (None, false),
                        (Some(0.1), false),
                        (Some(0.5), false),
                        (Some(0.5), true),
                        (Some(0.0), false),
                    ] {
                        let other = audio_geometry(g, cx, cy, nominal, v, muted);
                        assert_eq!(
                            base.speaker.cmds, other.speaker.cmds,
                            "喇叭轮廓/锚点不应随音量档或静音改变: {nominal}px dpi{dpi} {v:?}/{muted}"
                        );
                    }
                }
            }
        }
    }

    // ── 网络字形 ──

    fn sample_arc(p: &Path) -> Vec<(f32, f32, f32)> {
        let mut out = Vec::new();
        for c in &p.cmds {
            if let Cmd::Arc { cx, cy, rx, a0, sweep, .. } = *c {
                out.push((cx, cy, rx));
                let _ = (a0, sweep);
            }
        }
        out
    }

    #[test]
    fn 网络四态各dpi落整像素不越20px盒且线宽统一() {
        let nets = [
            NetState::Wifi { ssid: Some("Home".into()) },
            NetState::Offline,
            NetState::Ethernet { name: Some("LAN".into()) },
            NetState::Unknown,
        ];
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let expect_stroke = g.dev_len(2.0).max(1.0);
                for net in &nets {
                    for &(cx, cy) in &ANCHORS[..2] {
                        let geom = net_geometry(g, cx, cy, net);
                        let label = format!("net {net:?} dpi{dpi} scale{scale} at {cx},{cy}");
                        assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                        assert_inside(geom.ink, geom.box_rect, &label);
                        assert_eq!(geom.stroke_dev, expect_stroke, "{label}: 统一线宽");
                        assert!(whole(geom.stroke_dev) && geom.stroke_dev >= 2.0);
                        assert!(on_grid(geom.stroke_dip, g));
                        // 20 DIP 盒。
                        let bw = (geom.box_rect.right - geom.box_rect.left) * g.device_per_dip();
                        assert!(approx(bw, g.to_device(20.0).round()), "{label}: 盒宽 {bw}");
                        match net {
                            NetState::Wifi { .. } => {
                                assert_eq!(geom.arcs.len(), 3, "{label}: 三弧");
                                assert!(geom.dot.is_some() && geom.slash.is_none());
                                assert!(geom.port.is_empty() && geom.unknown_stroke.is_empty());
                                for arc in &geom.arcs {
                                    assert_eq!(sample_arc(arc).len(), 1, "{label}");
                                }
                                let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                                assert!(
                                    dx.abs() <= 1.01 && dy.abs() <= 1.01,
                                    "{label}: Wi-Fi 中心偏移 {dx:.2},{dy:.2}"
                                );
                            }
                            NetState::Offline => {
                                assert!(!geom.arcs.is_empty(), "{label}: 离线仍应有被切后的弧段");
                                assert!(geom.dot.is_none() && geom.slash.is_some());
                                assert!(geom.port.is_empty() && geom.unknown_stroke.is_empty());
                                for arc in &geom.arcs {
                                    assert_eq!(sample_arc(arc).len(), 1, "{label}: 每段为单弧");
                                }
                            }
                            NetState::Ethernet { .. } => {
                                assert_eq!(geom.port.len(), 4, "{label}: 网口体+两针+内槽");
                                assert!(geom.arcs.is_empty() && geom.dot.is_none() && geom.slash.is_none());
                                assert!(geom.unknown_stroke.is_empty());
                                let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                                assert!(
                                    dx.abs() <= 1.01 && dy.abs() <= 1.01,
                                    "{label}: 网口中心偏移 {dx:.2},{dy:.2}"
                                );
                            }
                            NetState::Unknown => {
                                assert_eq!(geom.unknown_stroke.len(), 1, "{label}: 矢量问号钩");
                                assert!(geom.unknown_fill.is_some(), "{label}: 问号点");
                                assert!(geom.arcs.is_empty() && geom.slash.is_none() && geom.port.is_empty());
                                let hook = &geom.unknown_stroke[0];
                                assert!(hook.cmds.iter().any(|c| matches!(c, Cmd::Arc { .. })));
                                assert!(hook.cmds.iter().any(|c| matches!(c, Cmd::Cubic { .. })));
                                let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                                assert!(
                                    dx.abs() <= 1.06 && dy.abs() <= 1.61,
                                    "{label}: 问号中心偏移 {dx:.2},{dy:.2}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn 离线字形斜杠与弧之间留出整像素级净空且不糊() {
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let k = g.device_per_dip();
                for &(cx, cy) in &ANCHORS[..2] {
                    let geom = net_geometry(g, cx, cy, &NetState::Offline);
                    let label = format!("offline dpi{dpi} scale{scale}");
                    let slash = geom.slash.as_ref().expect("slash");
                    let pts: Vec<(f32, f32)> = slash
                        .cmds
                        .iter()
                        .filter_map(|c| match *c {
                            Cmd::Move(x, y) | Cmd::Line(x, y) => Some((x, y)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(pts.len(), 2, "{label}: 斜杠一条直线");
                    let (s0, s1) = (pts[0], pts[1]);
                    let (dx, dy) = (s1.0 - s0.0, s1.1 - s0.1);
                    let len = (dx * dx + dy * dy).sqrt();
                    assert!(len > 8.0, "{label}: 斜杠太短");
                    let gap_dev = k.round().max(1.0);
                    let clearance = g.to_dip(geom.stroke_dev + gap_dev);
                    let mut total_sweep = 0.0f32;
                    for arc in &geom.arcs {
                        let mut arcs_in_path = 0;
                        for c in &arc.cmds {
                            if let Cmd::Arc { cx: acx, cy: acy, rx, ry, a0, sweep } = *c {
                                arcs_in_path += 1;
                                assert!(approx(rx, ry));
                                assert!(sweep > 0.5 && sweep <= WIFI_ARC_SWEEP + 1e-3, "{label}: sweep {sweep}");
                                assert!(a0 >= WIFI_ARC_START - 1e-3 && a0 + sweep <= WIFI_ARC_START + WIFI_ARC_SWEEP + 1e-3);
                                total_sweep += sweep;
                                for i in 0..=8 {
                                    let t = a0 + sweep * i as f32 / 8.0;
                                    let (px, py) = (acx + rx * t.to_radians().cos(), acy + ry * t.to_radians().sin());
                                    let dist = ((px - s0.0) * (-dy) + (py - s0.1) * dx).abs() / len;
                                    assert!(
                                        dist + 0.03 >= clearance,
                                        "{label}: 弧中心线离斜杠中心线 {dist:.3} < 净空 {clearance:.3}（会叠糊）"
                                    );
                                }
                            }
                        }
                        assert_eq!(arcs_in_path, 1, "{label}: 每段裁切后的弧独立成路径");
                    }
                    assert!(geom.arcs.len() >= 2, "{label}: 离线仍应保留清晰弧段");
                    assert!(
                        total_sweep < 3.0 * WIFI_ARC_SWEEP - 10.0,
                        "{label}: 没有避让裁切（总扫角 {total_sweep}）"
                    );
                }
            }
        }
    }

    // ── 电量 ──

    fn power(percent: Option<u8>, charging: bool, plugged: bool) -> PowerState {
        PowerState { has_battery: Some(true), percent, charging, plugged }
    }

    #[test]
    fn 电量档位与未知低电量充电选择保持现映射() {
        use PowerTone::*;
        assert_eq!(power_tone(&power(Some(82), false, true)), Normal);
        assert_eq!(power_tone(&power(Some(21), false, false)), Normal, "21% 不红");
        assert_eq!(power_tone(&power(Some(20), false, false)), Low, "≤20% 且未充电为低电量");
        assert_eq!(power_tone(&power(Some(0), false, false)), Low);
        assert_eq!(power_tone(&power(Some(10), true, true)), Normal, "充电中不算低电量红");
        assert_eq!(power_tone(&power(None, false, false)), Unknown);
        assert_eq!(power_tone(&power(None, true, true)), Unknown, "充电但百分比未知仍无内芯");
        assert_eq!(
            power_tone(&PowerState { has_battery: Some(false), ..Default::default() }),
            Unknown
        );
        // 充电仅由 charging 位决定（不凭 plugged）；低电量只由核心 is_low_battery 决定。
        assert_eq!(is_low_battery(&power(Some(12), false, false)), true);
        assert_eq!(is_low_battery(&power(Some(12), false, true)), true, "插电未充仍低电量");
        assert_eq!(is_low_battery(&power(Some(12), true, false)), false);
        assert_eq!(is_low_battery(&power(None, false, false)), false);
    }

    #[test]
    fn 电量外框正极帽内芯与闪电落整设备像素且不越20px盒() {
        let cases = [
            ("normal82", power(Some(82), false, true)),
            ("low12", power(Some(12), false, false)),
            ("charging45", power(Some(45), true, true)),
            ("charging100", power(Some(100), true, true)),
            ("empty0", power(Some(0), false, false)),
            ("unknown", power(None, false, false)),
            ("low-empty", power(Some(5), false, false)),
        ];
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let k = g.device_per_dip();
                for &(cx, cy) in &ANCHORS[..2] {
                    for (name, p) in &cases {
                        let geom = power_geometry(g, cx, cy, p);
                        let label = format!("power {name} dpi{dpi} scale{scale}");
                        assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                        assert!(rect_on_grid(geom.ink, g), "{label}: 墨迹边");
                        assert_inside(geom.ink, geom.box_rect, &label);
                        assert!(whole(geom.stroke_dev) && geom.stroke_dev >= 2.0, "{label}");
                        assert_eq!(geom.stroke_dev, g.dev_len(2.0).max(1.0));
                        assert!(on_grid(geom.body_stroke_dip, g));
                        assert!(on_grid(geom.body_radius_dip, g));
                        // 奇数设备像素线宽（3/5）时中心线应在半像素栅格上，使内外两条边都落整像素。
                        let half = geom.stroke_dev / 2.0;
                        let body = geom.body_rect;
                        for edge in [
                            body.left * k - half,
                            body.right * k + half,
                            body.top * k - half,
                            body.bottom * k + half,
                        ] {
                            assert!(whole(edge), "{label}: 电池框外/内沿 {edge} 应整设备像素");
                        }
                        // 外框 + 正极帽在盒内；帽从电池外右沿接出。
                        assert!(rect_on_grid(geom.tip_rect, g), "{label}: 正极帽整像素");
                        assert_inside(geom.tip_rect, geom.box_rect, &label);
                        let body_outer_right = geom.body_rect.right * k + geom.stroke_dev / 2.0;
                        assert!(
                            approx(geom.tip_rect.left * k, body_outer_right),
                            "{label}: 正极帽应紧贴外框右沿 {body_outer_right} vs {}",
                            geom.tip_rect.left * k
                        );
                        assert!(geom.tip_rect.right > geom.tip_rect.left && geom.tip_rect.bottom > geom.tip_rect.top);
                        // 内芯：整像素、仅在有已知且可见百分比时出现，完全在框内腔内。
                        if let Some(core) = geom.core_rect {
                            assert!(rect_on_grid(core, g), "{label}: 内芯整像素");
                            assert_inside(core, geom.box_rect, &label);
                            let half = geom.stroke_dev / 2.0;
                            assert!(core.left * k >= geom.body_rect.left * k + half - 1e-3);
                            assert!(core.right * k <= geom.body_rect.right * k - half + 1e-3);
                            assert!(core.top * k >= geom.body_rect.top * k + half - 1e-3);
                            assert!(core.bottom * k <= geom.body_rect.bottom * k - half + 1e-3);
                            let cw = (core.right - core.left) * k;
                            assert!(
                                cw >= 0.99 && cw <= geom.core_max_dev + 1e-2,
                                "{label}: core width {cw} max {} core {:?} body {:?} stroke {}",
                                geom.core_max_dev,
                                geom.core_rect,
                                geom.body_rect,
                                geom.stroke_dev
                            );
                            assert!(on_grid(geom.core_radius_dip, g));
                        }
                        match p.percent {
                            None => assert!(geom.core_rect.is_none(), "{label}: 未知电量不画内芯"),
                            Some(0) => assert!(geom.core_rect.is_none(), "{label}: 0% 只剩空框"),
                            Some(100) => {
                                let core = geom.core_rect.expect("100% 应有满芯");
                                assert!(approx((core.right - core.left) * k, geom.core_max_dev));
                            }
                            Some(pct) if pct >= 10 => assert!(geom.core_rect.is_some(), "{label}: 应有内芯"),
                            _ => {}
                        }
                        // 充电闪电：仅 charging 时出现；6 顶点闭合多边形，顶点整设备像素、有面积。
                        assert_eq!(geom.bolt.is_some(), p.charging, "{label}: 充电态才画闪电");
                        if let Some(bolt) = &geom.bolt {
                            let mut pts = Vec::new();
                            for c in &bolt.cmds {
                                match *c {
                                    Cmd::Move(x, y) | Cmd::Line(x, y) => pts.push((x * k, y * k)),
                                    Cmd::Close => {}
                                    other => panic!("{label}: 闪电应为纯多边形，发现 {other:?}"),
                                }
                            }
                            assert_eq!(pts.len(), 6, "{label}: 闪电六边形");
                            assert!(matches!(bolt.cmds.last(), Some(Cmd::Close)));
                            for &(x, y) in &pts {
                                assert!(whole(x) && whole(y), "{label}: 闪电顶点须整设备像素");
                                assert!(
                                    x >= geom.box_rect.left * k - 0.01
                                        && x <= geom.box_rect.right * k + 0.01
                                        && y >= geom.box_rect.top * k - 0.01
                                        && y <= geom.box_rect.bottom * k + 0.01,
                                    "{label}: 闪电顶点越出盒"
                                );
                            }
                            let mut area = 0.0f32;
                            for i in 0..pts.len() {
                                let (x0, y0) = pts[i];
                                let (x1, y1) = pts[(i + 1) % pts.len()];
                                area += x0 * y1 - x1 * y0;
                            }
                            assert!(area.abs() * 0.5 > 10.0, "{label}: 闪电退化面积 {}", area * 0.5);
                        }
                        let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                        assert!(
                            dx.abs() <= 1.01 && dy.abs() <= 1.01,
                            "{label}: 视觉中心偏移 {dx:.2},{dy:.2}"
                        );
                    }
                }
            }
        }
    }

    // ── 信号格 ──

    #[test]
    fn 信号格宽高与步进为整设备像素且档位映射不变() {
        let signals = [0u8, 12, 24, 25, 42, 49, 50, 60, 74, 75, 90, 100];
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let k = g.device_per_dip();
                // 模拟 netpanel 列表行：left=24, top=42, 高32, 右364；x=r.left+10，cy 行心。
                let row = D2D_RECT_F { left: 24.0, top: 42.0, right: 364.0, bottom: 74.0 };
                let x = row.left + 10.0;
                let cy = (row.top + row.bottom) / 2.0;
                for sig in signals {
                    let geom = bars_geometry(g, x, cy, sig);
                    let label = format!("bars sig{sig} dpi{dpi} scale{scale}");
                    assert!(rect_on_grid(geom.box_rect, g), "{label}: 外框");
                    assert_inside(geom.box_rect, row, &label);
                    assert_inside(geom.ink, geom.box_rect, &label);
                    assert_eq!(geom.lit, crate::netpanel::signal_bars(sig));
                    assert!(geom.lit >= 1 && geom.lit <= 4);
                    for v in [geom.bar_w, geom.gap, geom.step, geom.height_dev, geom.width_dev] {
                        assert!(whole(v) && v >= 1.0, "{label}: {v} 应正整数设备像素");
                    }
                    assert!(approx(geom.step, geom.bar_w + geom.gap));
                    assert!(approx(geom.width_dev, 4.0 * geom.bar_w + 3.0 * geom.gap));
                    let widths_dip = geom.width_dev / k;
                    assert!(
                        (18.0..=20.01).contains(&widths_dip),
                        "{label}: 四柱整体宽应约18~20逻辑px，实际 {widths_dip}"
                    );
                    // 固定整数步进（不再是 5.5px 逻辑步进）；四柱等宽、底边同一整数基线。
                    let mut bottom_dev = None;
                    for (i, h) in geom.heights.iter().enumerate() {
                        assert!(whole(*h) && *h > 0.0, "{label}: 高度整设备px");
                        let bar = geom.bars[i];
                        assert!(rect_on_grid(bar, g), "{label}: 第{i}柱边");
                        assert!(approx((bar.right - bar.left) * k, geom.bar_w));
                        assert!(approx((bar.bottom - bar.top) * k, *h));
                        let b = bar.bottom * k;
                        if let Some(want) = bottom_dev {
                            assert!(approx(b, want), "{label}: 四柱基线必须一致");
                        } else {
                            bottom_dev = Some(b);
                        }
                        let left_expected = (geom.bars[0].left * k) + i as f32 * geom.step;
                        assert!(approx(bar.left * k, left_expected), "{label}: 第{i}柱步进");
                    }
                    assert!(geom.heights[0] < geom.heights[1] && geom.heights[1] < geom.heights[2] && geom.heights[2] < geom.heights[3]);
                    // 底部基线整设备像素、整体视觉中心对准行 cy（≤半个设备像素）。
                    let base_dev = bottom_dev.unwrap();
                    assert!(whole(base_dev), "{label}: 基线整设备像素");
                    let top_dev = base_dev - geom.height_dev;
                    assert_eq!(top_dev, geom.box_rect.top * k);
                    assert!(((top_dev + base_dev) / 2.0 - g.to_device(cy)).abs() <= 0.5001);
                    // 左侧起点 x 为行内左起点（吸附边界），不越过名称区（name_x = row.left+38）。
                    assert!((geom.box_rect.left * k - g.to_device(x)).abs() <= 0.5001);
                    assert!(
                        geom.box_rect.right <= row.left + 38.0 - 6.0,
                        "{label}: 信号格不应压进名称列"
                    );
                }
            }
        }
        // 四档边界与 netpanel::signal_bars 一致（1..=4 格点亮）。
        for (sig, lit) in [(0, 1), (12, 1), (24, 1), (25, 2), (49, 2), (50, 3), (74, 3), (75, 4), (100, 4)] {
            assert_eq!(crate::netpanel::signal_bars(sig), lit);
            let g = PixelGrid::new(96.0, 1.0);
            assert_eq!(bars_geometry(g, 34.0, 58.0, sig).lit, lit);
        }
    }

    // ── 小锁 ──

    #[test]
    fn 小锁各dpi为整像素梁顶对齐锁体实心圆角且在行内不压按钮() {
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let k = g.device_per_dip();
                // 模拟 netpanel 行与按钮：行高32、按钮 left=300；调用 cx=btn.left-14, cy=行心。
                let row = D2D_RECT_F { left: 24.0, top: 42.0, right: 364.0, bottom: 74.0 };
                let btn_left = 300.0;
                let cx = btn_left - 14.0;
                let cy = (row.top + row.bottom) / 2.0;
                let geom = lock_geometry(g, cx, cy);
                let label = format!("lock dpi{dpi} scale{scale}");
                assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                assert!(rect_on_grid(geom.ink, g), "{label}: 墨迹边");
                assert_eq!(geom.width_dev, g.to_device(12.0).round(), "{label}: 约12逻辑px宽");
                assert_eq!(geom.height_dev, g.to_device(14.0).round(), "{label}: 约14逻辑px高");
                assert!(whole(geom.stroke_dev) && geom.stroke_dev >= g.dev_len(2.0).max(2.0));
                assert_eq!(geom.stroke_dev, g.dev_len(2.0).max(1.0), "{label}: 2DIP级描边");
                assert!(on_grid(geom.stroke_dip, g));
                // 梁弧顶外沿精确对齐盒顶（整设备像素）。
                assert!(approx(geom.ink.top * k, geom.box_rect.top * k), "{label}: 梁顶对齐盒顶");
                assert_eq!(geom.ink.left, geom.box_rect.left, "{label}: 墨迹=声明盒");
                assert_eq!(geom.ink.right, geom.box_rect.right);
                assert_eq!(geom.ink.bottom, geom.box_rect.bottom);
                // 锁体为实心圆角矩形：铺满盒宽、贴盒底、半径整像素且小于高一半。
                assert!(rect_on_grid(geom.body_rect, g), "{label}: 锁体整像素");
                assert!(approx(geom.body_rect.left, geom.box_rect.left));
                assert!(approx(geom.body_rect.right, geom.box_rect.right));
                assert!(approx(geom.body_rect.bottom, geom.box_rect.bottom));
                assert!(geom.body_rect.top > geom.box_rect.top);
                assert!(geom.body_rect.bottom - geom.body_rect.top > 4.0);
                assert!(whole(geom.body_radius_dip * k) && geom.body_radius_dip * k >= 1.0);
                assert!(geom.body_radius_dip * k <= (geom.body_rect.bottom - geom.body_rect.top) * k / 2.0);
                // 梁：单段上半圆弧 180°→180°（顺时针），两侧竖腿 + 圆头。
                assert_eq!(geom.shackle.cmds.len(), 5, "{label}: Move/Line/Arc/Line/Line");
                assert!(matches!(geom.shackle.cmds[0], Cmd::Move(..)));
                let mut arcs = geom.shackle.cmds.iter().filter_map(|c| match *c {
                    Cmd::Arc { cx, cy: acy, rx, a0, sweep, .. } => Some((cx, acy, rx, a0, sweep)),
                    _ => None,
                });
                let (acx, acy, rx, a0, sweep) = arcs.next().expect("arc");
                assert!(arcs.next().is_none());
                assert!(approx(a0, 180.0) && approx(sweep, 180.0), "{label}: 锁梁上半圆");
                assert!(
                    approx(acy * k - rx * k - geom.stroke_dev / 2.0, geom.ink.top * k),
                    "{label}: 梁弧顶外沿应与盒顶对齐"
                );
                // 弧顶 = 弧心 − 半径；弧心还应在锁体上方。
                assert!(acx > geom.box_rect.left && acx < geom.box_rect.right);
                assert!(acy < geom.body_rect.top);
                assert!(geom.body_rect.top * k > geom.box_rect.top * k);
                // 声明盒在 32px 行内、不压右侧按钮，并保留固定间距（约 8 逻辑 px）。
                assert_inside(geom.box_rect, row, &label);
                let gap = btn_left - geom.box_rect.right;
                assert!(gap >= 7.5, "{label}: 锁右沿距按钮 {gap}px 太近");
                assert!(geom.box_rect.bottom <= row.bottom && geom.box_rect.top >= row.top);
                let (dx, dy) = center_offset(geom.box_rect, g, cx, cy);
                assert!(dx.abs() <= 0.5001 && dy.abs() <= 0.5001, "{label}: 盒心偏移 {dx:.2},{dy:.2}");
            }
        }
    }

    #[test]
    fn 状态格与静音钮的图标包装盒不越出36与32px圆角面() {
        let nets = [
            NetState::Wifi { ssid: None },
            NetState::Offline,
            NetState::Ethernet { name: None },
            NetState::Unknown,
        ];
        let pw = power(Some(82), false, true);
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                for &(cx, cy) in &ANCHORS {
                    let face = cell((cx, cy), 18.0);
                    let label = format!("face dpi{dpi} scale{scale} at {cx},{cy}");
                    let boxes = [
                        ("bell", bell_geometry(g, cx, cy).box_rect),
                        ("audio20", audio_geometry(g, cx, cy, 20.0, Some(0.5), false).box_rect),
                        ("audio19-in-32", audio_geometry(g, cx, cy, 19.0, Some(0.5), false).box_rect),
                        ("power", power_geometry(g, cx, cy, &pw).box_rect),
                    ];
                    for (name, b) in boxes {
                        let face = if name == "audio19-in-32" { cell((cx, cy), 16.0) } else { face };
                        assert_inside(b, face, &format!("{label} {name}"));
                        let margin = (b.left - face.left).min(face.right - b.right).min(b.top - face.top).min(face.bottom - b.bottom);
                        assert!(margin >= 4.0, "{label} {name}: 距面边仅 {margin:.2} DIP");
                    }
                    for net in &nets {
                        let b = net_geometry(g, cx, cy, net).box_rect;
                        assert_inside(b, face, &format!("{label} {net:?}"));
                    }
                }
            }
        }
    }

    // ── 返回箭头 ──

    #[test]
    fn 返回箭头各dpi为圆头折线居中于32命中区且不越盒() {
        for dpi in DPIS {
            for scale in SCALES {
                let g = PixelGrid::new(dpi, scale);
                let k = g.device_per_dip();
                for &(cx, cy) in &[(500.0f32, 34.0f32), (508.3, 120.7)] {
                    let geom = arrow_geometry(g, cx, cy);
                    let label = format!("arrow dpi{dpi} scale{scale} at {cx},{cy}");
                    assert!(rect_on_grid(geom.box_rect, g), "{label}: 盒边");
                    assert!(rect_on_grid(geom.ink, g), "{label}: 墨迹边");
                    assert_eq!(geom.box_dev, g.to_device(24.0).round(), "{label}: 24网格盒");
                    assert!(whole(geom.stroke_dev) && geom.stroke_dev >= 2.0);
                    assert_eq!(geom.stroke_dev, g.dev_len(2.0).max(1.0));
                    assert!(on_grid(geom.stroke_dip, g));
                    assert_inside(geom.ink, geom.box_rect, &label);
                    // 32×32 命中区（按钮中心 = cx,cy）。
                    let hit = cell((cx, cy), 16.0);
                    assert_inside(geom.ink, hit, &label);
                    // ‹ 形三点折线：右上 → 左中尖 → 右下，圆头描边。
                    assert_eq!(geom.stroke_path.cmds.len(), 3, "{label}: 三点折线");
                    let pts: Vec<(f32, f32)> = geom
                        .stroke_path
                        .cmds
                        .iter()
                        .filter_map(|c| match *c {
                            Cmd::Move(x, y) | Cmd::Line(x, y) => Some((x * k, y * k)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(pts.len(), 3);
                    assert!(pts[0].0 > pts[1].0 && pts[2].0 > pts[1].0, "{label}: 尖端朝左");
                    assert!(pts[0].1 < pts[1].1 && pts[2].1 > pts[1].1, "{label}: 上下对称张开");
                    assert!(approx(pts[0].0, pts[2].0));
                    assert!(approx(pts[0].1 + pts[2].1, 2.0 * pts[1].1), "{label}: 上下对称");
                    let (dx, dy) = center_offset(geom.ink, g, cx, cy);
                    assert!(
                        dx.abs() <= 1.01 && dy.abs() <= 1.01,
                        "{label}: 视觉中心偏移 {dx:.2},{dy:.2} 设备px"
                    );
                    // 中心区域实有墨迹宽高（不是退化成一点）。
                    assert!((geom.ink.right - geom.ink.left) * k >= 8.0);
                    assert!((geom.ink.bottom - geom.ink.top) * k >= 14.0);
                }
            }
        }
    }
}
