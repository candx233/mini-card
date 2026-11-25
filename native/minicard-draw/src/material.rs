//! 材质：把「壁纸切片」合成为卡片表面。
//!
//! 两档（`docs/material-system-plan.md` §6）：
//! - **Frost（厚玻璃，内容卡默认）**：近不透明 tonal surface + 边缘折射 + 镜面高光 + 噪点。
//!   壁纸只贡献色相和 0–15% 的透光 → 正文对比度不再取决于壁纸深浅（安卓 tonal surface 思路）。
//! - **Glass（薄玻璃，Dock / 通透模式）**：保持 0.1.5 的「模糊切片 + 白纱」，本模块不参与，
//!   `glass::render` 走原函数，保证回滚逐像素一致。
//!
//! 苹果（WWDC25-219 / HIG Materials）给的是机制而不是数值：边缘会「bend light」（lensing）、
//! 有一道随几何变化的 specular、大面积材质更不透明。安卓（M3 color roles / AOSP window blurs）
//! 给的是「壁纸只提供颜色、对比度由表面色保证」+ 模糊配半透明色层。
//! 本模块把这两件事落成静态管线：**切片时算一次**，绘制时仍是一次 DrawBitmap。

use crate::glass::{blur, Capture};

/// 左上打光方向（specular 用）：x 向右、y 向下，所以左/上为负。
const LIGHT: (f32, f32) = (-0.6, -0.75);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tier {
    /// 液态通透：内容卡默认。壁纸可见 + 折射/倒角/镜面高光，表面色不烘进位图。
    #[default]
    Liquid,
    /// 薄玻璃：Dock / 原版通透（本模块不参与合成，逐像素回滚契约）
    Glass,
    /// 厚玻璃：近不透明 tonal surface，任意壁纸下文字都读得清
    Frost,
}

/// 材质参数。长度单位都是**物理像素**（调用方按 DPI 换算）。
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub tier: Tier,
    /// 表面色（sRGB 0..1），会按壁纸均值做 6% 的 tonal 混色
    pub tint: [f32; 3],
    /// 表面不透明度 0..1（= 1 − 透光）
    pub tint_alpha: f32,
    /// 高斯近似 sigma
    pub blur: f32,
    /// 背景饱和度倍数（1 = 不变）
    pub saturate: f32,
    /// 边缘折射带宽
    pub lens_band: f32,
    /// 边缘最大位移（向内取样的像素数）
    pub lens_strength: f32,
    /// 镜面高光强度 0..1
    pub specular: f32,
    /// rim 额外透光（边缘比内部多露出多少背景），0..1
    pub rim_relief: f32,
    /// 噪点幅度（0..1，0.012 ≈ ±1.5/255）
    pub grain: f32,
    /// 顶部提亮强度
    pub top_light: f32,
    /// 暗角强度（内侧环境遮蔽：让玻璃看起来有厚度，不是一张贴纸）
    pub vignette: f32,
    /// 迎光侧内倒角高光强度（顶/左）
    pub bevel_light: f32,
    /// 背光侧内倒角暗边强度（底/右）
    pub bevel_shadow: f32,
    /// 整圈内缩环境遮蔽（玻璃厚度在边缘的投影）
    pub inner_ao: f32,
    /// 紧贴边界的一圈细亮线（液态玻璃的「光被弯折」）
    pub rim_line: f32,
    /// 整体轻微上亮下暗渐变（玻璃 Bodies 的体积感）
    pub body_gradient: f32,
    /// 圆角半径
    pub radius: f32,
}

impl Default for Spec {
    fn default() -> Self {
        Self::thin(30.0)
    }
}

impl Spec {
    /// 薄玻璃：只用到 `blur`（其它字段不参与合成）。
    pub fn thin(blur: f32) -> Self {
        Self {
            tier: Tier::Glass,
            tint: [0.0; 3],
            tint_alpha: 0.0,
            blur,
            saturate: 1.0,
            lens_band: 0.0,
            lens_strength: 0.0,
            specular: 0.0,
            rim_relief: 0.0,
            grain: 0.0,
            top_light: 0.0,
            vignette: 0.0,
            bevel_light: 0.0,
            bevel_shadow: 0.0,
            inner_ao: 0.0,
            rim_line: 0.0,
            body_gradient: 0.0,
            radius: 16.0,
        }
    }

    /// 厚玻璃的默认配方。`transmission` 是壁纸透光 0.0–0.15。
    pub fn frost(tint: [f32; 3], transmission: f32, blur: f32, radius: f32, scale: f32) -> Self {
        Self {
            tier: Tier::Frost,
            tint,
            tint_alpha: (1.0 - transmission).clamp(0.80, 1.0),
            blur,
            saturate: 1.20,
            lens_band: 12.0 * scale,
            lens_strength: 3.0 * scale,
            specular: 0.24,
            rim_relief: 0.07,
            grain: 0.012,
            top_light: 0.025,
            vignette: 0.04,
            bevel_light: 0.18,
            bevel_shadow: 0.14,
            inner_ao: 0.06,
            rim_line: 0.16,
            body_gradient: 0.02,
            radius: radius * scale,
        }
    }

    /// 液态通透（0.1.6 内容卡默认）：**不烘表面色**，壁纸真实可见。
    ///
    /// 与薄玻璃的区别是多了完整的边缘光学层：折射更宽、迎光侧内倒角 + 细亮线、
    /// 背光侧内暗边、上亮下暗的玻璃体渐变和内侧环境遮蔽。静态合成一次，逐帧零成本。
    /// `blur` / `radius` 都是 DIP，内部按 scale 换算成物理像素。
    pub fn liquid(blur: f32, radius: f32, scale: f32) -> Self {
        Self {
            tier: Tier::Liquid,
            tint: [0.0; 3],
            tint_alpha: 0.0,
            blur,
            saturate: 1.15,
            lens_band: 14.0 * scale,
            lens_strength: 4.0 * scale,
            specular: 0.30,
            rim_relief: 0.0,
            grain: 0.006,
            top_light: 0.03,
            vignette: 0.06,
            bevel_light: 0.34,
            bevel_shadow: 0.26,
            inner_ao: 0.13,
            rim_line: 0.42,
            body_gradient: 0.05,
            radius: radius * scale,
        }
    }
}

// ─── 公共几何/颜色小件 ──────────────────────────────────────────────────────

/// 圆角矩形有符号距离场：<0 内部、=0 边界、>0 外部。`h*` 是半宽/半高。
pub fn sd_round_box(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let r = r.min(hw).min(hh).max(0.0);
    let qx = px.abs() - (hw - r);
    let qy = py.abs() - (hh - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    ax.hypot(ay) + qx.max(qy).min(0.0) - r
}

/// 边界处指向**内部**的单位法向（圆角矩形）。
pub fn inward_normal(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> (f32, f32) {
    let r = r.min(hw).min(hh).max(0.0);
    let (cx, cy) = ((hw - r).max(0.0), (hh - r).max(0.0));
    let sx = if px > cx { 1.0 } else if px < -cx { -1.0 } else { 0.0 };
    let sy = if py > cy { 1.0 } else if py < -cy { -1.0 } else { 0.0 };
    let (dx, dy) = match (sx != 0.0, sy != 0.0) {
        (true, true) => {
            let vx = px - sx * cx;
            let vy = py - sy * cy;
            let l = vx.hypot(vy).max(1e-6);
            (-vx / l, -vy / l)
        }
        (true, false) => (-sx, 0.0),
        (false, true) => (0.0, -sy),
        (false, false) => {
            // 离哪条边更近就用哪条边的法向
            let ddx = hw - px.abs();
            let ddy = hh - py.abs();
            if ddx <= ddy {
                (-px.signum(), 0.0)
            } else {
                (0.0, -py.signum())
            }
        }
    };
    // 居中时 signum(0)=0 会给出 (0,0)，兜底成左上方向的内部
    if dx == 0.0 && dy == 0.0 {
        (0.0, -1.0)
    } else {
        (dx, dy)
    }
}

/// 边缘带权重：0 = 远离边缘，1 = 正好在边缘。
pub fn rim_weight(inside_dist: f32, band: f32) -> f32 {
    if band <= 0.0 {
        return 0.0;
    }
    let t = (1.0 - inside_dist.max(0.0) / band).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 边缘位移后的取样点（相对卡片左上）。带外 = 原点不动。
pub fn lens_sample(
    px: f32,
    py: f32,
    size: (f32, f32),
    radius: f32,
    band: f32,
    strength: f32,
) -> (f32, f32) {
    let (hw, hh) = (size.0 * 0.5, size.1 * 0.5);
    let d = sd_round_box(px - hw, py - hh, hw, hh, radius);
    if d > 0.0 || band <= 0.0 {
        return (px, py);
    }
    let w = rim_weight(-d, band);
    if w <= 0.0 {
        return (px, py);
    }
    let (nx, ny) = inward_normal(px - hw, py - hh, hw, hh, radius);
    // w² 让位移集中在最外圈，避免整条带都被拉平
    let k = strength * w * w;
    (px + nx * k, py + ny * k)
}

// sRGB ↔ 线性的小查表（每张卡每像素都要用，powf 太慢）
struct Lut {
    s2l: [f32; 256],
    l2s: [u8; 4097],
}

fn lut() -> &'static Lut {
    use std::sync::OnceLock;
    static LUT: OnceLock<Lut> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut s2l = [0f32; 256];
        for (i, v) in s2l.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        }
        let mut l2s = [0u8; 4097];
        for (i, v) in l2s.iter_mut().enumerate() {
            let c = i as f32 / 4096.0;
            let e = if c <= 0.003_130_8 {
                12.92 * c
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            *v = (e.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        Lut { s2l, l2s }
    })
}

fn lin_to_srgb8(v: f32) -> u8 {
    let idx = (v.clamp(0.0, 1.0) * 4096.0).round() as usize;
    lut().l2s[idx]
}

/// sRGB [f32;3] → 相对亮度（WCAG）
pub fn srgb_luminance(c: [f32; 3]) -> f32 {
    let l = lut();
    let to_lin = |v: f32| -> f32 {
        let i = (v.clamp(0.0, 1.0) * 255.0).round() as usize;
        l.s2l[i]
    };
    0.2126 * to_lin(c[0]) + 0.7152 * to_lin(c[1]) + 0.0722 * to_lin(c[2])
}

/// 对比度（WCAG 口径）
pub fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (y1, y2) = (srgb_luminance(a), srgb_luminance(b));
    let (hi, lo) = if y1 >= y2 { (y1, y2) } else { (y2, y1) };
    (hi + 0.05) / (lo + 0.05)
}

/// 把表面色按壁纸均值色做 tonal 混色，并把亮度归一回原表面色（保证最坏壁纸的对比度不被色相带跑）。
pub fn tonal_tint(base: [f32; 3], backdrop: [f32; 3], mix: f32) -> [f32; 3] {
    if mix <= 0.0 {
        return base;
    }
    let l = lut();
    let to_lin = |c: [f32; 3]| -> [f32; 3] {
        [
            l.s2l[(c[0].clamp(0.0, 1.0) * 255.0).round() as usize],
            l.s2l[(c[1].clamp(0.0, 1.0) * 255.0).round() as usize],
            l.s2l[(c[2].clamp(0.0, 1.0) * 255.0).round() as usize],
        ]
    };
    let (b, w) = (to_lin(base), to_lin(backdrop));
    let yb = 0.2126 * b[0] + 0.7152 * b[1] + 0.0722 * b[2];
    let mixed = [
        b[0] * (1.0 - mix) + w[0] * mix,
        b[1] * (1.0 - mix) + w[1] * mix,
        b[2] * (1.0 - mix) + w[2] * mix,
    ];
    let ym = 0.2126 * mixed[0] + 0.7152 * mixed[1] + 0.0722 * mixed[2];
    let k = if ym > 1e-6 { yb / ym } else { 1.0 };
    [
        lin_to_srgb8(mixed[0] * k) as f32 / 255.0,
        lin_to_srgb8(mixed[1] * k) as f32 / 255.0,
        lin_to_srgb8(mixed[2] * k) as f32 / 255.0,
    ]
}

/// 确定性噪点（IGN hash），返回 -1..1。
pub fn hash_noise(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(y.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(seed.wrapping_mul(0xC2B2_AE35));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2545_F491);
    h ^= h >> 13;
    ((h & 0xFFFF) as f32 / 32767.5) - 1.0
}

// ─── 合成 ───────────────────────────────────────────────────────────────────

fn sample_bilinear(bgra: &[u8], w: usize, h: usize, x: f32, y: f32) -> [f32; 3] {
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let mut out = [0.0f32; 3];
    // 返回值顺序固定 [R,G,B]：BGRA 里 R 在 +2、B 在 +0。调用方按 RGB 写回 BGRA，
    // 这里若直接按 0/1/2 读，会让边缘 R/B 对调（彩色壁纸下出现互补色光晕）。
    for (ch, slot) in out.iter_mut().enumerate() {
        let off = 2 - ch;
        let p = |yy: usize, xx: usize| bgra[(yy * w + xx) * 4 + off] as f32;
        let top = p(y0, x0) * (1.0 - fx) + p(y0, x1) * fx;
        let bot = p(y1, x0) * (1.0 - fx) + p(y1, x1) * fx;
        *slot = top * (1.0 - fy) + bot * fy;
    }
    out
}

/// 卡片区域的壁纸均值色（sRGB 0..1），每 4 像素取一个。
fn mean_color(raw: &Capture, size: (f32, f32), pad: f32) -> [f32; 3] {
    let w = raw.w as usize;
    let h = raw.h as usize;
    let x0 = pad as usize;
    let y0 = pad as usize;
    let x1 = ((pad + size.0) as usize).min(w);
    let y1 = ((pad + size.1) as usize).min(h);
    if x1 <= x0 || y1 <= y0 {
        return [0.0; 3];
    }
    let mut acc = [0.0f64; 3];
    let mut n = 0u32;
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let o = (y * w + x) * 4;
            acc[0] += raw.bgra[o + 2] as f64;
            acc[1] += raw.bgra[o + 1] as f64;
            acc[2] += raw.bgra[o] as f64;
            n += 1;
            x += 4;
        }
        y += 4;
    }
    let n = n.max(1) as f64;
    [(acc[0] / n / 255.0) as f32, (acc[1] / n / 255.0) as f32, (acc[2] / n / 255.0) as f32]
}

/// 合成厚玻璃表面。`raw` 是**未模糊**的切片（含 pad，BGRA 直通），`size` 是卡片本体尺寸，
/// `pad` 是切片相对卡片向外扩的留白。
pub fn compose(raw: &Capture, size: (f32, f32), pad: f32, s: &Spec) -> Capture {
    let (w, h) = (raw.w as usize, raw.h as usize);
    let mut base = Capture { bgra: raw.bgra.clone(), w: raw.w, h: raw.h };
    blur(&mut base, s.blur);

    // 折射层：先按 SDF 位移取样，再用轻模糊保留边缘结构（真玻璃的边缘是「更清」的一圈）
    let mut rim = Capture { bgra: raw.bgra.clone(), w: raw.w, h: raw.h };
    let (hw, hh) = (size.0 * 0.5, size.1 * 0.5);
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5 - pad;
            let py = y as f32 + 0.5 - pad;
            let d = sd_round_box(px - hw, py - hh, hw, hh, s.radius);
            if d > 0.0 || s.lens_strength <= 0.0 {
                continue; // 带外：直接用原切片，省一次双线性
            }
            let w_rim = rim_weight(-d, s.lens_band);
            if w_rim <= 0.0 {
                continue;
            }
            let (nx, ny) = inward_normal(px - hw, py - hh, hw, hh, s.radius);
            let k = s.lens_strength * w_rim * w_rim;
            let c = sample_bilinear(&raw.bgra, w, h, px + nx * k + pad - 0.5, py + ny * k + pad - 0.5);
            let o = (y * w + x) * 4;
            rim.bgra[o] = c[2] as u8;
            rim.bgra[o + 1] = c[1] as u8;
            rim.bgra[o + 2] = c[0] as u8;
        }
    }
    blur(&mut rim, (s.blur * 0.22).max(2.0));

    let tint = tonal_tint(s.tint, mean_color(raw, size, pad), 0.06);
    let l = lut();
    let (hw, hh) = (size.0 * 0.5, size.1 * 0.5);
    let light_len = LIGHT.0.hypot(LIGHT.1).max(1e-6);
    let ld = (LIGHT.0 / light_len, LIGHT.1 / light_len);
    let mut out = base.bgra.clone();
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let px = x as f32 + 0.5 - pad;
            let py = y as f32 + 0.5 - pad;
            let d = sd_round_box(px - hw, py - hh, hw, hh, s.radius);
            let w_rim = if d <= 0.0 { rim_weight(-d, s.lens_band) } else { 1.0 };
            let (nx, ny) = inward_normal(px - hw, py - hh, hw, hh, s.radius);
            let (ox, oy) = (-nx, -ny); // 外法向

            // 1) 折射层混合（rim 带内 85% 取自折射层）
            let mix = w_rim * 0.85;
            let mut c = [0.0f32; 3];
            for (k, ck) in c.iter_mut().enumerate() {
                let b = base.bgra[o + (2 - k)] as f32 / 255.0;
                let r = rim.bgra[o + (2 - k)] as f32 / 255.0;
                *ck = b * (1.0 - mix) + r * mix;
            }

            // 2) 线性空间提饱和（背景「发光」而不是发灰）
            let lr = l.s2l[(c[0].clamp(0.0, 1.0) * 255.0).round() as usize];
            let lg = l.s2l[(c[1].clamp(0.0, 1.0) * 255.0).round() as usize];
            let lb = l.s2l[(c[2].clamp(0.0, 1.0) * 255.0).round() as usize];
            let ylin = 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
            let sat = s.saturate;
            c = [
                lin_to_srgb8(ylin + sat * (lr - ylin)) as f32 / 255.0,
                lin_to_srgb8(ylin + sat * (lg - ylin)) as f32 / 255.0,
                lin_to_srgb8(ylin + sat * (lb - ylin)) as f32 / 255.0,
            ];

            // 3) 表面色（仅厚玻璃：液态通透不烘表面色，壁纸必须真实可见）
            if s.tint_alpha > 0.0 {
                let a = (s.tint_alpha - s.rim_relief * w_rim).clamp(0.0, 1.0);
                for (ck, t) in c.iter_mut().zip(tint.iter()) {
                    *ck = *ck * (1.0 - a) + *t * a;
                }
            }

            // 4) 体积层：内倒角 + 细亮线 + 镜面高光 + 上亮下暗渐变 + 暗角。
            //    厚度感主要来自「迎光侧亮、背光侧暗」的一对内倒角，而不是整张加亮。
            let top = 1.0 - (py / (size.1 * 0.45)).clamp(0.0, 1.0);
            let mut add = s.top_light * top * top;
            let facing = (ox * ld.0 + oy * ld.1).max(0.0);
            let wr2 = w_rim * w_rim;
            let wr3 = wr2 * w_rim;
            add += s.specular * wr3 * (0.15 + 0.85 * facing * facing);
            if d <= 0.0 {
                let shade = (1.0 - facing) * (1.0 - facing);
                // 整圈内缩投影（厚度）：先压暗一圈，再在迎光侧把高光加回来
                add -= s.inner_ao * wr2;
                add += s.bevel_light * wr2 * facing * facing;
                add -= s.bevel_shadow * wr2 * shade;
                // 紧贴边界 ~2.5px 的细亮线（弯折光），迎光侧更强
                let line_w = (1.0 - (-d / 2.5).clamp(0.0, 1.0)) * w_rim;
                add += s.rim_line * line_w * (0.35 + 0.65 * facing);
            }
            add += s.body_gradient * (0.5 - py / size.1.max(1.0));
            let cx = (px - hw) / hw.max(1.0);
            let cy = (py - hh) / hh.max(1.0);
            let v = ((cx * cx + cy * cy) * 0.5).clamp(0.0, 1.0);
            let gain = 1.0 - s.vignette * v * v;
            for ck in c.iter_mut() {
                *ck = ((*ck + add) * gain).clamp(0.0, 1.0);
            }

            // 5) 噪点（确定性：同一张卡同一位置永远一致，不会闪）
            let n = hash_noise(x as u32, y as u32, 0x9E37) * s.grain * 0.5;
            for ck in c.iter_mut() {
                *ck = (*ck + n).clamp(0.0, 1.0);
            }

            out[o] = (c[2] * 255.0).round() as u8;
            out[o + 1] = (c[1] * 255.0).round() as u8;
            out[o + 2] = (c[0] * 255.0).round() as u8;
            out[o + 3] = 255;
        }
    }
    Capture { bgra: out, w: raw.w, h: raw.h }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Palette;

    fn fill(w: u32, h: u32, rgb: [u8; 3]) -> Capture {
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            bgra[i * 4] = rgb[2];
            bgra[i * 4 + 1] = rgb[1];
            bgra[i * 4 + 2] = rgb[0];
            bgra[i * 4 + 3] = 255;
        }
        Capture { bgra, w, h }
    }

    fn split(w: u32, h: u32, edge: u32) -> Capture {
        let mut c = fill(w, h, [0, 0, 0]);
        for y in 0..h as usize {
            for x in edge as usize..w as usize {
                let o = (y * w as usize + x) * 4;
                c.bgra[o] = 255;
                c.bgra[o + 1] = 255;
                c.bgra[o + 2] = 255;
            }
        }
        c
    }

    #[test]
    fn sdf_round_box_signs_and_edge() {
        // 100×60、半径 16：中心内、边上零、外面正
        assert!(sd_round_box(0.0, 0.0, 50.0, 30.0, 16.0) < 0.0);
        assert!((sd_round_box(-50.0, 0.0, 50.0, 30.0, 16.0) - 0.0).abs() < 1e-4);
        assert!(sd_round_box(60.0, 0.0, 50.0, 30.0, 16.0) > 0.0);
        // 直边上的距离 = 到边的距离
        assert!((sd_round_box(-45.0, 0.0, 50.0, 30.0, 16.0) + 5.0).abs() < 1e-4);
    }

    #[test]
    fn inward_normal_points_into_card() {
        let (hw, hh, r) = (50.0, 30.0, 16.0);
        // 左边缘一点：内部法向 = +x
        let (nx, ny) = inward_normal(-49.0, 0.0, hw, hh, r);
        assert!(nx > 0.9 && ny.abs() < 0.1, "左边缘法向 {nx},{ny}");
        // 上边缘：+y
        let (nx, ny) = inward_normal(0.0, -29.0, hw, hh, r);
        assert!(ny > 0.9 && nx.abs() < 0.1);
        // 左下圆角：指向右下（内部）
        let (nx, ny) = inward_normal(-42.0, 22.0, hw, hh, r);
        assert!(nx > 0.0 && ny < 0.0, "圆角法向 {nx},{ny}");
    }

    #[test]
    fn lens_moves_inward_only_inside_band() {
        let size = (100.0, 60.0);
        let (band, strength, r) = (12.0, 3.0, 16.0);
        // 带外（中心）：不动
        let (x0, y0) = lens_sample(50.0, 30.0, size, r, band, strength);
        assert_eq!((x0, y0), (50.0, 30.0));
        // 左边缘：向内（+x）取
        let (x1, _) = lens_sample(0.5, 30.0, size, r, band, strength);
        assert!(x1 > 0.5, "边缘应向内取样，实际 {x1}");
        // 单调：越靠边位移越大
        let (xa, _) = lens_sample(1.0, 30.0, size, r, band, strength);
        let (xb, _) = lens_sample(8.0, 30.0, size, r, band, strength);
        assert!(xa - 1.0 > xb - 8.0, "位移应随靠近边缘单调增大");
    }

    /// 折射：竖硬分割的边界（卡片内 x=4）在 rim 带里会被「拉」进来 —— 带内第 2 列应变成亮侧。
    #[test]
    fn lens_pulls_hard_edge_into_rim() {
        let (w, h, pad, size) = (200u32, 120u32, 50.0f32, (100.0f32, 60.0f32));
        let edge = 50 + 4; // 卡片内 x=4
        let raw = split(w, h, edge);
        let base = Spec::frost([0.0, 0.0, 0.0], 1.0, 0.0, 0.0, 1.0);
        let mut s = base;
        s.tint_alpha = 0.0; // 只看背景
        s.specular = 0.0;
        s.top_light = 0.0;
        s.vignette = 0.0;
        s.grain = 0.0;
        s.saturate = 1.0;
        s.blur = 0.0;
        s.rim_relief = 0.0;
        s.lens_band = 12.0;
        let mid_y = h as usize / 2;

        let px_at = |cap: &Capture, x: usize| -> u8 { cap.bgra[(mid_y * w as usize + x) * 4 + 2] };

        // 对照组：不做折射 → x=2 取到的是自己（暗侧）
        s.lens_strength = 0.0;
        let no_lens = compose(&raw, size, pad, &s);
        let c0 = px_at(&no_lens, pad as usize + 2);

        // 折射：x=2 的取样点被推到 x≈4.2 → 落到亮侧
        s.lens_strength = 3.0;
        let lensed = compose(&raw, size, pad, &s);
        let c1 = px_at(&lensed, pad as usize + 2);
        assert!(c0 < 160, "对照组 x=2 应偏暗，实际 {c0}");
        assert!(c1 > c0 + 60, "rim 带内应被折射拉到亮侧：对照 {c0} → 折射 {c1}");
    }

    /// 镜面高光：左上边缘应比右下边缘亮（同色背景，排除顶部提亮）。
    #[test]
    fn specular_is_directional() {
        let (w, h, pad, size) = (200u32, 160u32, 40.0f32, (120.0f32, 80.0f32));
        let raw = fill(w, h, [90, 90, 90]);
        let mut s = Spec::frost([0.063, 0.086, 0.133], 0.08, 0.0, 16.0, 1.0);
        s.grain = 0.0;
        s.top_light = 0.0;
        let out = compose(&raw, size, pad, &s);
        let lum = |x: usize, y: usize| -> f32 {
            let o = (y * w as usize + x) * 4;
            srgb_luminance([
                out.bgra[o + 2] as f32 / 255.0,
                out.bgra[o + 1] as f32 / 255.0,
                out.bgra[o] as f32 / 255.0,
            ])
        };
        let top = lum(pad as usize + 30, pad as usize + 2);
        let bottom = lum(pad as usize + 30, pad as usize + 77);
        let left = lum(pad as usize + 2, pad as usize + 30);
        let right = lum(pad as usize + 117, pad as usize + 30);
        assert!(top > bottom, "上沿应比下沿亮：{top} vs {bottom}");
        assert!(left > right, "左沿应比右沿亮：{left} vs {right}");
    }



    /// V12：`mean_color` 按 BGRA 读、返回 [R,G,B]；红底 Capture 的均值必须 R 大 B 小。
    #[test]
    fn mean_color_reads_rgb_order() {
        let raw = fill(40, 40, [230, 20, 10]);
        let m = mean_color(&raw, (20.0, 20.0), 10.0);
        assert!(m[0] > 0.8, "R 应接近 230/255，实际 {m:?}");
        assert!(m[1] < 0.2 && m[2] < 0.1, "G/B 不能被读反，实际 {m:?}");
    }

    /// V1 回归：纯红壁纸下 rim 不能长出蓝色通道（曾经 R/B 对调，边缘出现互补色光晕）。
    #[test]
    fn rim_keeps_channel_order() {
        let (w, h, pad, size) = (200u32, 160u32, 40.0f32, (120.0f32, 80.0f32));
        let raw = fill(w, h, [255, 0, 0]);
        let mut s = Spec::frost([0.0, 0.0, 0.0], 0.5, 0.0, 16.0, 1.0);
        s.grain = 0.0;
        s.specular = 0.0;
        s.top_light = 0.0;
        s.vignette = 0.0;
        s.saturate = 1.0;
        let out = compose(&raw, size, pad, &s);
        // 左沿往里 2px（rim 带内）
        let o = (((pad as usize) + 40) * w as usize + (pad as usize) + 2) * 4;
        let (b, _g, r) = (out.bgra[o], out.bgra[o + 1], out.bgra[o + 2]);
        assert!(r > 50, "红壁纸的 rim 应该还是红的，R={r}");
        assert!(b < 20, "红壁纸的 rim 不能长出蓝色，B={b}（R/B 对调回归）");
    }

    /// 最坏壁纸 × 透光 0–15%：正文与次级文字都要 ≥4.5:1（深/浅主题）。
    #[test]
    fn worst_case_contrast_interior() {
        for dark in [true, false] {
            let pal = Palette::new(0.0, false).with_theme(dark).frosted(dark);
            let tint = if dark { [0.063, 0.086, 0.133] } else { [0.961, 0.969, 0.984] };
            for transmission in [0.0, 0.03, 0.08, 0.10, 0.15] {
                for wall in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.5, 0.5, 0.5]] {
                    let t = tonal_tint(tint, wall, 0.06);
                    let a = 1.0 - transmission;
                    let surf = [
                        t[0] * a + wall[0] * (1.0 - a),
                        t[1] * a + wall[1] * (1.0 - a),
                        t[2] * a + wall[2] * (1.0 - a),
                    ];
                    let fg = [pal.fg.r, pal.fg.g, pal.fg.b];
                    let muted = [pal.muted.r, pal.muted.g, pal.muted.b];
                    for (name, ink) in [("正文", fg), ("次级", muted)] {
                        let c = contrast(ink, surf);
                        assert!(
                            c >= 4.5,
                            "dark={dark} 透光={transmission} 壁纸={wall:?} {name} 对比度 {c:.2} < 4.5"
                        );
                    }
                }
            }
        }
    }

    /// rim 带（无文字）比内部多透 7%：在那里只要求图标级 3:1，并把边界记进文档。
    #[test]
    fn rim_band_still_above_icon_threshold() {
        let pal = Palette::new(0.0, false).with_theme(true).frosted(true);
        let tint = [0.063, 0.086, 0.133];
        let wall = [1.0, 1.0, 1.0];
        let a = 1.0 - 0.15 - 0.07; // 最大透光 + rim 额外透光
        let surf = [
            tint[0] * a + wall[0] * (1.0 - a),
            tint[1] * a + wall[1] * (1.0 - a),
            tint[2] * a + wall[2] * (1.0 - a),
        ];
        let fg = [pal.fg.r, pal.fg.g, pal.fg.b];
        assert!(contrast(fg, surf) >= 3.0, "rim 带正文仍应 ≥3:1");
    }

    #[test]
    fn tonal_tint_keeps_luminance() {
        let base = [0.063, 0.086, 0.133];
        for backdrop in [[1.0, 1.0, 1.0], [0.18, 0.48, 0.91], [0.91, 0.51, 0.23]] {
            let t = tonal_tint(base, backdrop, 0.06);
            let dy = (srgb_luminance(t) - srgb_luminance(base)).abs();
            assert!(dy < 0.004, "tonal tint 亮度漂移过大: {dy}");
        }
    }

    #[test]
    fn tonal_tint_follows_backdrop_hue() {
        let base = [0.063, 0.086, 0.133];
        let blue = tonal_tint(base, [0.18, 0.48, 0.91], 0.06);
        let orange = tonal_tint(base, [0.91, 0.51, 0.23], 0.06);
        let br = blue[2] - blue[0];
        let or = orange[2] - orange[0];
        assert!(br > or, "蓝色壁纸应把表面往蓝推（{br} vs {or}）");
    }

    #[test]
    fn grain_is_deterministic_and_seeded() {
        assert_eq!(hash_noise(12, 34, 0), hash_noise(12, 34, 0));
        assert_ne!(hash_noise(12, 34, 0), hash_noise(12, 34, 1));
        assert_ne!(hash_noise(12, 34, 0), hash_noise(13, 34, 0));
        for (x, y) in [(999u32, 777u32), (0, 0), (1234, 567)] {
            let v = hash_noise(x, y, 0);
            assert!((-1.0..=1.0).contains(&v));
        }
    }

    #[test]
    fn frost_output_is_opaque() {
        let raw = fill(160, 120, [200, 40, 90]);
        let s = Spec::frost([0.063, 0.086, 0.133], 0.08, 10.0, 16.0, 1.0);
        let out = compose(&raw, (100.0, 60.0), 30.0, &s);
        assert!(out.bgra.chunks(4).all(|p| p[3] == 255));
        assert_eq!((out.w, out.h), (160, 120));
    }

    /// 纯色壁纸上下、左右对称位置：rim 透光让背景色透出来（薄一点），内部更实。
    #[test]
    fn rim_is_more_transparent_than_interior() {
        let (w, h, pad, size) = (240u32, 160u32, 40.0f32, (160.0f32, 80.0f32));
        let raw = fill(w, h, [255, 255, 255]);
        let mut s = Spec::frost([0.0, 0.0, 0.0], 0.08, 10.0, 16.0, 1.0);
        s.grain = 0.0;
        s.specular = 0.0;
        s.top_light = 0.0;
        s.vignette = 0.0;
        let out = compose(&raw, size, pad, &s);
        let lum = |x: usize, y: usize| -> f32 {
            let o = (y * w as usize + x) * 4;
            srgb_luminance([
                out.bgra[o + 2] as f32 / 255.0,
                out.bgra[o + 1] as f32 / 255.0,
                out.bgra[o] as f32 / 255.0,
            ])
        };
        let rim = lum(pad as usize + 1, pad as usize + 40);
        let interior = lum(pad as usize + 80, pad as usize + 40);
        assert!(rim > interior * 1.2, "rim 应比内部更透（{rim} vs {interior}）");
    }

    // ─── 液态通透（Liquid）────────────────────────────────────────────────────

    #[test]
    fn liquid_keeps_wallpaper_visible() {
        let (w, h, pad, size) = (240u32, 160u32, 40.0f32, (160.0f32, 80.0f32));
        let raw = fill(w, h, [100, 150, 200]); // R=100 G=150 B=200
        let mut s = Spec::liquid(0.0, 16.0, 1.0);
        // 只验「没被表面色盖住」，把所有光学层关掉
        s.grain = 0.0;
        s.specular = 0.0;
        s.top_light = 0.0;
        s.vignette = 0.0;
        s.bevel_light = 0.0;
        s.bevel_shadow = 0.0;
        s.inner_ao = 0.0;
        s.rim_line = 0.0;
        s.body_gradient = 0.0;
        s.lens_strength = 0.0;
        s.saturate = 1.0;
        let out = compose(&raw, size, pad, &s);
        let o = (((pad as usize) + 40) * w as usize + (pad as usize) + 80) * 4;
        let (r, b) = (out.bgra[o + 2] as i32, out.bgra[o] as i32);
        assert!((r - 100).abs() <= 6, "液态通透应透出壁纸 R≈100，实际 {r}");
        assert!((b - 200).abs() <= 6, "液态通透应透出壁纸 B≈200，实际 {b}");
    }

    #[test]
    fn liquid_surface_color_follows_wallpaper() {
        let size = (80.0f32, 60.0f32);
        let s = Spec::liquid(0.0, 16.0, 1.0);
        let red = compose(&fill(120, 100, [230, 20, 10]), size, 20.0, &s);
        let blue = compose(&fill(120, 100, [10, 20, 230]), size, 20.0, &s);
        let at = |c: &Capture| -> (i32, i32) {
            let o = ((70usize) * 120 + 60) * 4;
            (c.bgra[o + 2] as i32, c.bgra[o] as i32)
        };
        let (rr, rb) = at(&red);
        let (br, bb) = at(&blue);
        assert!(rr > rb + 40, "红壁纸下内部应偏红：{rr} vs {rb}");
        assert!(bb > br + 40, "蓝壁纸下内部应偏蓝：{bb} vs {br}");
    }

    /// 厚度感：迎光侧（上/左）比背光侧（下/右）亮，卡体上部比下部亮。
    #[test]
    fn liquid_bevel_and_body_have_depth() {
        let (w, h, pad, size) = (240u32, 200u32, 40.0f32, (160.0f32, 120.0f32));
        let raw = fill(w, h, [90, 90, 90]);
        let s = Spec::liquid(0.0, 16.0, 1.0);
        let out = compose(&raw, size, pad, &s);
        let lum = |x: usize, y: usize| -> f32 {
            let o = (y * w as usize + x) * 4;
            srgb_luminance([
                out.bgra[o + 2] as f32 / 255.0,
                out.bgra[o + 1] as f32 / 255.0,
                out.bgra[o] as f32 / 255.0,
            ])
        };
        let (top, bottom) = (lum(pad as usize + 80, pad as usize + 2), lum(pad as usize + 80, pad as usize + 117));
        let (left, right) = (lum(pad as usize + 2, pad as usize + 60), lum(pad as usize + 157, pad as usize + 60));
        let (upper, lower) = (lum(pad as usize + 80, pad as usize + 24), lum(pad as usize + 80, pad as usize + 96));
        assert!(top > bottom + 0.01, "上沿应比下沿亮（倒角+高光）：{top} vs {bottom}");
        assert!(left > right + 0.003, "左沿应比右沿亮：{left} vs {right}");
        assert!(upper > lower, "卡体应上亮下暗：{upper} vs {lower}");
    }
}
