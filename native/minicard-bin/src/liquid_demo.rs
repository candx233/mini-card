//! 液态玻璃 demo：独立窗口，**逐帧**按窗口当前屏幕位置重采样壁纸。
//!
//! 与线上卡片玻璃的区别（这正是 demo 要验证的）：
//! - 线上：建窗时烘焙一张贴图，拖动时整张平移（背景不会跟着玻璃变）；
//! - 这里：每帧按窗口当前位置取像素，边缘按 SDF 向外弯折，所以「玻璃在动、背景钉在屏幕上」。
//!
//! 交互：hover 有轻微放大（欠阻尼）、按下回缩、拖动整窗跟手、松手回弹 1–2 次；
//! 高光方向跟指针走。`--liquid-demo auto` 走脚本时间轴（录屏用），不带参数是手动模式。
//!
//! 不改任何产品路径：main() 里只有 `--liquid-demo` 会进这里。

use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

use minicard_draw::glass::{self, Wall};
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;

const W_DIP: f32 = 420.0;
const H_DIP: f32 = 340.0;
const RADIUS_DIP: f32 = 22.0;
/// 窗口四周留出的投影边距（DIP）
const PAD_DIP: f32 = 30.0;

// ── 光学参数（与评审文档 §4.1 / §4.2 的 D 档一致）────────────────────────────
const BAND_DIP: f32 = 12.0; // 折射带
const STRENGTH_DIP: f32 = 20.0; // 最外圈位移量
const SPEC_BAND_DIP: f32 = 3.0; // 高光带宽
const SPEC_AMT: f32 = 0.30;
const LINE_DIP: f32 = 1.0;
const LINE_AMT: f32 = 0.0;
const AO_AMT: f32 = 0.10;
const VEIL: f32 = 0.0;
const SAT: f32 = 1.15;
const BODY_BLUR_DIP: f32 = 7.0;

/// 半隐式欧拉 + 固定子步（dt 抖动不会炸）。
struct Spring {
    x: f32,
    v: f32,
    target: f32,
    omega: f32,
    zeta: f32,
}

impl Spring {
    fn new(x: f32, target: f32, period: f32, zeta: f32) -> Self {
        Self { x, v: 0.0, target, omega: std::f32::consts::TAU / period, zeta }
    }
    fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        let n = ((dt / (1.0 / 240.0)).ceil() as usize).max(1);
        let h = dt / n as f32;
        for _ in 0..n {
            let a = self.omega * self.omega * (self.target - self.x)
                - 2.0 * self.zeta * self.omega * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
    }
}

/// 壁纸 → 屏幕的 cover 映射（与 `glass::from_wallpaper` 同一套口径）。
struct Sampler<'a> {
    wall: &'a Wall,
    k: f32,
    ox: f32,
    oy: f32,
}

impl Sampler<'_> {
    fn px(&self, sx: f32, sy: f32) -> [f32; 3] {
        let u = ((sx - self.ox) / self.k).clamp(0.0, self.wall.w as f32 - 1.001);
        let v = ((sy - self.oy) / self.k).clamp(0.0, self.wall.h as f32 - 1.001);
        let x0 = u as usize;
        let y0 = v as usize;
        let fx = u - x0 as f32;
        let fy = v - y0 as f32;
        let x1 = (x0 + 1).min(self.wall.w as usize - 1);
        let y1 = (y0 + 1).min(self.wall.h as usize - 1);
        let w = self.wall.w as usize;
        let at = |x: usize, y: usize| -> [f32; 3] {
            let o = (y * w + x) * 4;
            let b = self.wall.bgra[o] as f32 / 255.0;
            let g = self.wall.bgra[o + 1] as f32 / 255.0;
            let r = self.wall.bgra[o + 2] as f32 / 255.0;
            [r, g, b]
        };
        let p00 = at(x0, y0);
        let p10 = at(x1, y0);
        let p01 = at(x0, y1);
        let p11 = at(x1, y1);
        let mut out = [0.0f32; 3];
        for c in 0..3 {
            out[c] = (p00[c] * (1.0 - fx) + p10[c] * fx) * (1.0 - fy)
                + (p01[c] * (1.0 - fx) + p11[c] * fx) * fy;
        }
        out
    }
}

fn sdf(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let r = r.min(hw).min(hh).max(0.0);
    let qx = px.abs() - (hw - r);
    let qy = py.abs() - (hh - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    ax.hypot(ay) + qx.max(qy).min(0.0) - r
}

/// 内部法向（圆角矩形），与 material.rs 同推导。
fn inward_normal(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> (f32, f32) {
    let r = r.min(hw).min(hh).max(0.0);
    let cx = (hw - r).max(0.0);
    let cy = (hh - r).max(0.0);
    let in_corner = px.abs() > cx && py.abs() > cy;
    if in_corner {
        let vx = px - px.signum() * cx;
        let vy = py - py.signum() * cy;
        let l = vx.hypot(vy).max(1e-6);
        (-vx / l, -vy / l)
    } else if px.abs() > cx {
        (-px.signum(), 0.0)
    } else if py.abs() > cy {
        (0.0, -py.signum())
    } else {
        let ddx = hw - px.abs();
        let ddy = hh - py.abs();
        if ddx <= ddy { (-px.signum(), 0.0) } else { (0.0, -py.signum()) }
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct Frame {
    /// 屏幕左上（物理 px）
    origin: (i32, i32),
    /// 物理像素尺寸
    w: usize,
    h: usize,
    dpi: f32,
    /// 玻璃图层相对窗口物理像素的比例（<1 = 半分辨率渲染，再由 D2D 放大）
    buf_scale: f32,
    /// 形状缩放（弹簧）
    scale: f32,
    /// 指针（窗口局部 DIP）；None = 窗口外
    pointer: Option<(f32, f32)>,
}

/// 逐帧生成玻璃图层（BGRA 预乘）。
fn build_glass(samp: &Sampler, buf: &mut [u8], f: &Frame, body_blur: f32, veil: f32) {
    let (pw, ph) = (f.w, f.h);
    let s = f.dpi / 96.0 * f.buf_scale;
    let sw = W_DIP * s; // 面板逻辑尺寸（不含投影 padding），形状缩放只改 SDF
    let sh = H_DIP * s;
    let hw = sw * 0.5 * f.scale;
    let hh = sh * 0.5 * f.scale;
    let radius = RADIUS_DIP * s * f.scale;
    // 位移图参数（对应网站教程的 bezel / scale）：bezel 越宽、弯折覆盖越大
    let band_dip: f32 = std::env::var("MC_LIQ_BAND").ok().and_then(|v| v.parse().ok())
        .unwrap_or(BAND_DIP);
    let strength_dip: f32 = std::env::var("MC_LIQ_STRENGTH").ok().and_then(|v| v.parse().ok())
        .unwrap_or(STRENGTH_DIP);
    let dir: f32 = std::env::var("MC_LIQ_DIR").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let band = band_dip * s;
    let spec_band = SPEC_BAND_DIP * s;
    let strength = strength_dip * s * dir;
    let line_w = LINE_DIP * s;
    let (cx, cy) = (pw as f32 * 0.5, ph as f32 * 0.5);

    // 光方向：指向指针（指针在窗口外时用默认左上光）
    let (lx, ly) = match f.pointer {
        Some((px, py)) => {
            let dx = px - W_DIP * 0.5;
            let dy = py - H_DIP * 0.5;
            let l = (dx * dx + dy * dy).sqrt().max(1e-3);
            (dx / l, dy / l)
        }
        None => (-0.6, -0.75),
    };
    let ll = (lx * lx + ly * ly).sqrt().max(1e-3);
    let (lx, ly) = (lx / ll, ly / ll);

    // 两层底图：
    //   body —— 糊得多（保证卡上文字/图标可读；苹果/安卓的大面积材质都这么做）
    //   rim  —— 只轻糊（弯折和色散要有锐利的东西可弯）
    let div = 1usize;
    let iw = (pw / div).max(1);
    let ih = (ph / div).max(1);
    let n = iw * ih * 4;
    let mut cap_body = glass::Capture { bgra: vec![0u8; n], w: iw as u32, h: ih as u32 };
    let mut cap_rim = glass::Capture { bgra: vec![0u8; n], w: iw as u32, h: ih as u32 };
    for y in 0..ih {
        for x in 0..iw {
            let sx = f.origin.0 as f32 + (x as f32 + 0.5) * (div as f32 / f.buf_scale);
            let sy = f.origin.1 as f32 + (y as f32 + 0.5) * (div as f32 / f.buf_scale);
            let c = samp.px(sx, sy);
            let o = (y * iw + x) * 4;
            let bb = (c[2] * 255.0).round() as u8;
            let gg = (c[1] * 255.0).round() as u8;
            let rr = (c[0] * 255.0).round() as u8;
            cap_body.bgra[o] = bb;
            cap_body.bgra[o + 1] = gg;
            cap_body.bgra[o + 2] = rr;
            cap_body.bgra[o + 3] = 255;
            cap_rim.bgra[o] = bb;
            cap_rim.bgra[o + 1] = gg;
            cap_rim.bgra[o + 2] = rr;
            cap_rim.bgra[o + 3] = 255;
        }
    }
    let rim_blur: f32 = std::env::var("MC_LIQ_RIMBLUR").ok().and_then(|v| v.parse().ok())
        .unwrap_or(7.0);
    glass::blur(&mut cap_body, (body_blur * s / div as f32).max(0.0));
    glass::blur(&mut cap_rim, (rim_blur * s / div as f32).max(0.0));
    let body_tex = &cap_body.bgra;
    let rim_tex = &cap_rim.bgra;
    // 背景平均亮度 → tint 方向（亮背景用暗中性色压一点，暗背景用白色提一点）
    let mut luma_sum = 0.0f32;
    let mut luma_n = 0.0f32;
    for i in 0..(iw * ih) {
        let o = i * 4;
        luma_sum += 0.0722 * body_tex[o] as f32 + 0.7152 * body_tex[o + 1] as f32
            + 0.2126 * body_tex[o + 2] as f32;
        luma_n += 1.0;
    }
    let bg_luma = (luma_sum / luma_n.max(1.0)) / 255.0;
    // 暖白奶感：整体提亮；亮背景略降一点不透明度，免得糊成白板
    let tint = [1.00, 0.975, 0.94];
    let tint_a = std::env::var("MC_LIQ_TINT").ok().and_then(|v| v.parse().ok())
        .unwrap_or(0.18);
    let hw_i = iw as f32;
    let hh_i = ih as f32;
    let sample_tex = |tex: &[u8], sxf: f32, syf: f32| -> [f32; 3] {
        let u = (sxf / div as f32).clamp(0.0, hw_i - 1.001);
        let v = (syf / div as f32).clamp(0.0, hh_i - 1.001);
        let x0 = u as usize;
        let y0 = v as usize;
        let fx = u - x0 as f32;
        let fy = v - y0 as f32;
        let x1 = (x0 + 1).min(iw - 1);
        let y1 = (y0 + 1).min(ih - 1);
        let at = |x: usize, y: usize| -> [f32; 3] {
            let o = (y * iw + x) * 4;
            [
                tex[o + 2] as f32 / 255.0,
                tex[o + 1] as f32 / 255.0,
                tex[o] as f32 / 255.0,
            ]
        };
        let p00 = at(x0, y0);
        let p10 = at(x1, y0);
        let p01 = at(x0, y1);
        let p11 = at(x1, y1);
        let mut o = [0f32; 3];
        for c in 0..3 {
            o[c] = (p00[c] * (1.0 - fx) + p10[c] * fx) * (1.0 - fy)
                + (p01[c] * (1.0 - fx) + p11[c] * fx) * fy;
        }
        o
    };

    for y in 0..ph {
        for x in 0..pw {
            let o = (y * pw + x) * 4;
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = sdf(px - cx, py - cy, hw, hh, radius);
            let a = (-d + 0.5).clamp(0.0, 1.0);
            if a <= 0.0 {
                // 形状外侧：一圈很窄的反光（预乘白）
                let ring = (-d / (1.8 * s)).exp();
                if ring > 0.03 {
                    let (nx, ny) = inward_normal(px - cx, py - cy, hw, hh, radius);
                    let facing = ((-nx) * lx + (-ny) * ly).clamp(0.0, 1.0);
                    let amt = (0.0 * ring * (0.25 + 0.75 * facing)).clamp(0.0, 1.0);
                    let v = (255.0 * amt).round() as u8;
                    buf[o] = v;
                    buf[o + 1] = v;
                    buf[o + 2] = v;
                    buf[o + 3] = v;
                } else {
                    buf[o] = 0;
                    buf[o + 1] = 0;
                    buf[o + 2] = 0;
                    buf[o + 3] = 0;
                }
                continue;
            }
            let inside = (-d).max(0.0);
            let w_rim = smoothstep(1.0 - inside / band);
            let (nx, ny) = inward_normal(px - cx, py - cy, hw, hh, radius);
            // 位移图：中心 = 0，边缘沿法向推（平方衰减）。**先糊再弯**：
            // 在已模糊的底图上做位移采样，弯折才不会被模糊吃掉。
            let k = strength * w_rim * w_rim;
            // 全局透镜场：整块表面都在微放大（中心 2% → 边缘 lens_edge），
            // 背景因此是**连续流动**的，而不是中间平糊、只有边缘一圈弯。
            let lens_edge: f32 = std::env::var("MC_LIQ_LENS").ok().and_then(|v| v.parse().ok())
                .unwrap_or(0.02);
            let u = (px - cx) / (sw * 0.5);
            let v = (py - cy) / (sh * 0.5);
            let rr = (u * u + v * v).sqrt().min(1.0);
            let gain = 0.02 + (lens_edge - 0.02) * rr * rr;
            let base_x = cx + (px - cx) * (1.0 - gain);
            let base_y = cy + (py - cy) * (1.0 - gain);
            // 色散：R/G/B 用略微不同的位移量各取一次（折射率差）
            let disp: f32 = std::env::var("MC_LIQ_DISP").ok().and_then(|v| v.parse().ok())
                .unwrap_or(0.07);
            // body 层：只做透镜场；rim 层：透镜场 + 位移 + 色散
            let body_col = sample_tex(body_tex, base_x, base_y);
            let mut rim_col = [0f32; 3];
            if k > 0.01 && disp > 0.0 {
                let fac = [1.0 + disp, 1.0, 1.0 - disp];
                for c in 0..3 {
                    let kc = k * fac[c];
                    let smp = sample_tex(rim_tex, base_x - nx * kc, base_y - ny * kc);
                    rim_col[c] = smp[c];
                }
            } else {
                rim_col = sample_tex(rim_tex, base_x - nx * k, base_y - ny * k);
            }
            // 靠边 rim_mix 宽的一段用 rim 层（清晰、弯折可见），往里换成 body 层（更糊、保可读）
            let rim_mix: f32 = std::env::var("MC_LIQ_RIMMIX").ok().and_then(|v| v.parse().ok())
                .unwrap_or(0.0) * s;
            let mix = smoothstep((rim_mix - inside) / rim_mix.max(0.01));
            let mut col = [0f32; 3];
            for c in 0..3 {
                col[c] = body_col[c] * (1.0 - mix) + rim_col[c] * mix;
            }
            if w_rim > 0.0 {
                let w_s = smoothstep(1.0 - inside / spec_band);
                let facing = ((-nx) * lx + (-ny) * ly).clamp(0.0, 1.0);
                let w_s3 = w_s * w_s * w_s;
                let mut add = SPEC_AMT * w_s3 * (0.10 + 0.90 * facing * facing);
                add -= AO_AMT * w_rim * w_rim;
                let lw = (1.0 - (inside / line_w).clamp(0.0, 1.0)) * w_rim;
                add += LINE_AMT * lw * (0.35 + 0.65 * facing);
                for c in 0..3 {
                    col[c] += add;
                }
            }
            // 饱和度 + 白纱
            let lum = 0.2126 * col[0] + 0.7152 * col[1] + 0.0722 * col[2];
            for c in 0..3 {
                let v = lum + SAT * (col[c] - lum);
                let v = v * (1.0 - tint_a) + tint[c] * tint_a;
                let v = v * (1.0 - veil) + veil;
                col[c] = v.clamp(0.0, 1.0);
            }
            // 预乘
            let pa = a;
            buf[o] = (col[2] * pa * 255.0).round() as u8;
            buf[o + 1] = (col[1] * pa * 255.0).round() as u8;
            buf[o + 2] = (col[0] * pa * 255.0).round() as u8;
            buf[o + 3] = (pa * 255.0).round() as u8;
        }
    }
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn set(g: &Gfx, c: D2D1_COLOR_F) {
    unsafe {
        let _ = g.brush.SetColor(&c);
    }
}

fn text(g: &Gfx, te: &TextEngine, s: &str, x: f32, y: f32, size: f32, align: u8, c: D2D1_COLOR_F) {
    let Ok(fmt) = te.format_cached(size, size * 1.35, align) else { return };
    let Ok(lay) = te.layout_cached(align, &fmt, s, W_DIP, size * 2.0, false) else { return };
    set(g, c);
    unsafe {
        let _ = g.d2d.DrawTextLayout(
            Vector2 { X: x, Y: y },
            &lay,
            &g.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
}

fn text_shadow(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    x: f32,
    y: f32,
    size: f32,
    align: u8,
    c: D2D1_COLOR_F,
) {
    text(g, te, s, x, y + 1.0, size, align, color(0.0, 0.0, 0.0, 0.32));
    text(g, te, s, x, y, size, align, c);
}

fn fill(g: &Gfx, l: f32, t: f32, r: f32, b: f32, radius: f32, c: D2D1_COLOR_F) -> Result<()> {
    set(g, c);
    g.fill_round(D2D_RECT_F { left: l, top: t, right: r, bottom: b }, radius)
}

fn paint_content(g: &Gfx, te: &TextEngine, hover: f32, drag: bool) -> Result<()> {
    let fg = color(1.0, 1.0, 1.0, 0.96);
    let muted = color(1.0, 1.0, 1.0, 0.66);

    // 标题
    text_shadow(g, te, "通知", 20.0, 16.0, 15.5, 0, fg);
    text_shadow(g, te, "3 条未读", 20.0, 16.0 + 22.0, 11.0, 0, muted);

    let rows = [
        ("DeepSeek Harness", "任务已完成 · 3 分钟前", [0.35f32, 0.62, 1.0]),
        ("网易云音乐", "正在播放 · 夜航星", [0.95, 0.45, 0.45]),
        ("下载", "minicard-0.1.6.exe · 已完成", [0.45, 0.80, 0.55]),
    ];
    for (i, (title, body, tint)) in rows.iter().enumerate() {
        let y = 66.0 + i as f32 * 76.0;
        // 图标
        fill(g, 20.0, y, 54.0, y + 34.0, 10.0, color(tint[0], tint[1], tint[2], 0.92))?;
        text_shadow(g, te, &title.chars().take(1).collect::<String>(), 27.0, y + 7.0, 13.0, 0,
                    color(1.0, 1.0, 1.0, 0.95));
        text_shadow(g, te, title, 66.0, y + 1.0, 12.5, 0, fg);
        text_shadow(g, te, body, 66.0, y + 19.0, 10.5, 0, muted);
        // 分隔线
        if i + 1 < rows.len() {
            fill(g, 20.0, y + 60.0, W_DIP - 20.0, y + 61.0, 0.5,
                 color(1.0, 1.0, 1.0, 0.10))?;
        }
    }
    // 底部提示：让用户知道能拖
    let hint = if drag { "松手看看回弹" } else { "拖我一下 / 悬停看高光" };
    text_shadow(g, te, hint, 20.0, H_DIP - 44.0, 10.5, 0,
                color(1.0, 1.0, 1.0, 0.45 + 0.25 * hover));
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn load_wallpaper() -> Option<Wall> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    let path = match std::env::var("MC_LIQ_WALL") {
        Ok(p) => std::path::PathBuf::from(p),
        Err(_) => std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])),
    };
    let img = minicard_draw::image::decode_file(&path).ok()?;
    Some(Wall { bgra: img.bgra, w: img.w, h: img.h })
}

pub fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }
    let Some(wall) = load_wallpaper() else {
        minicard_shell::mlog!("liquid-demo: 读不到壁纸");
        return Ok(());
    };
    let auto = std::env::args().any(|a| a == "auto");
    let dpi_sys = unsafe { GetDpiForSystem() } as f32;
    let s0 = dpi_sys / 96.0;
    let pw = ((W_DIP + 2.0 * PAD_DIP) * s0).round() as i32;
    let ph = ((H_DIP + 2.0 * PAD_DIP) * s0).round() as i32;
    let (sw, sh) = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };
    let mut x = (sw - pw) / 2;
    let mut y = (120.0 * s0) as i32;

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None)?;
        let cls = w!("MiniCardLiquidDemo");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            cls,
            w!("MiniCard · Liquid Glass Demo"),
            WS_POPUP,
            x,
            y,
            pw,
            ph,
            None,
            None,
            Some(hinst.into()),
            None,
        )?
    };
    let dpi = unsafe {
        let d = GetDpiForWindow(hwnd);
        if d == 0 { dpi_sys as u32 } else { d }
    } as f32;
    let dpi_scale = dpi / 96.0;
    let (pw, ph) = (
        ((W_DIP + 2.0 * PAD_DIP) * dpi_scale).round() as u32,
        ((H_DIP + 2.0 * PAD_DIP) * dpi_scale).round() as u32,
    );
    let gfx = Gfx::new(hwnd, pw, ph, dpi, 0.0)?;
    let te = TextEngine::from_system("Microsoft YaHei")?;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    // 采样映射：覆盖整块主屏（与 from_wallpaper 同口径）
    let (swi, shi) = (sw as f32, sh as f32);
    let k = (swi / wall.w as f32).max(shi / wall.h as f32);
    let samp = Sampler {
        ox: (swi - wall.w as f32 * k) * 0.5,
        oy: (shi - wall.h as f32 * k) * 0.5,
        k,
        wall: &wall,
    };

    // 玻璃图层按半分辨率算（边缘/渐变都很平滑），D2D 放大到窗口；文字仍全分辨率。
    let gw = (pw / 2).max(1);
    let gh = (ph / 2).max(1);
    let buf_scale = gw as f32 / pw as f32;
    let mut buf = vec![0u8; (gw * gh * 4) as usize];
    let mut bmp: Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1> = None;

    // 投影：一次性生成掩码位图（CSS 口径：blur=20 DIP → σ=10，dy=8）
    let shadow_bmp = {
        let spec = minicard_draw::shadow::Spec {
            w: W_DIP,
            h: H_DIP,
            radius: RADIUS_DIP,
            spread: 0.0,
            blur: 20.0,
            dx: 0.0,
            dy: 8.0,
        };
        let m = minicard_draw::shadow::mask(&spec);
        let mut sbuf = vec![0u8; (m.w * m.h * 4) as usize];
        for i in 0..m.alpha.len() {
            // 预乘黑：BGR=0，A = 掩码 × 不透明度
            sbuf[i * 4 + 3] = (m.alpha[i] as f32 * 0.40) as u8;
        }
        gfx.bitmap_from_bgra(&sbuf, m.w, m.h).ok().map(|b| (b, m.ox, m.oy, m.w as f32, m.h as f32))
    };

    let mut shape = Spring::new(0.86, 1.0, 0.34, 0.45);
    let mut hover = Spring::new(0.0, 0.0, 0.22, 0.62);
    let mut dragging = false;
    let mut drag_last = POINT::default();
    let mut pressed = false;
    let t0 = Instant::now();
    let mut last = Instant::now();
    let mut frames = 0u32;
    let mut acc = 0.0f32;

    loop {
        // 消息排空（DefWindowProc 处理 WM_PAINT 等）
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let now = Instant::now();
        let dt = (now - last).as_secs_f32();
        last = now;
        let t = (now - t0).as_secs_f32();

        // ── 指针与按键 ──
        let mut cursor = POINT::default();
        unsafe { let _ = GetCursorPos(&mut cursor); };
        let mut wr = RECT::default();
        unsafe { let _ = GetWindowRect(hwnd, &mut wr); };
        let to_local = |p: POINT| -> (f32, f32) {
            ((p.x - wr.left) as f32 / dpi_scale - PAD_DIP, (p.y - wr.top) as f32 / dpi_scale - PAD_DIP)
        };
        let lmb = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        let esc = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
        if esc {
            break;
        }

        let (pointer, inside) = {
            let (vx, vy) = if auto {
                if t < 1.0 {
                    (-60.0, -60.0)
                } else if t < 2.2 {
                    let u = (t - 1.0) / 1.2;
                    (20.0 + u * 320.0, 120.0 + 40.0 * (u * std::f32::consts::PI).sin())
                } else if t < 3.6 {
                    (200.0 + (t - 2.2) * 60.0, 150.0)
                } else {
                    (300.0, 90.0)
                }
            } else {
                to_local(cursor)
            };
            let inside = vx > 0.0 && vx < W_DIP && vy > 0.0 && vy < H_DIP;
            if inside { ((vx, vy), true) } else { ((-100.0, -100.0), false) }
        };

        // ── 拖动 / 按下状态 ──
        if auto {
            if t >= 2.2 && t < 2.35 {
                shape.target = 0.955;
                pressed = true;
            }
            if t >= 2.35 && t < 3.6 {
                pressed = true;
                let step = 110.0 * dpi_scale * (dt / 1.25);
                x += step as i32;
                unsafe {
                    let _ = SetWindowPos(hwnd, None, x, y, 0, 0,
                                         SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
            if t >= 3.6 {
                pressed = false;
            }
            if t > 7.0 {
                break;
            }
        } else {
            if lmb && !dragging && !pressed && inside {
                dragging = true;
                pressed = true;
                drag_last = cursor;
                shape.target = 0.955;
            }
            if dragging {
                if lmb {
                    let dx = cursor.x - drag_last.x;
                    let dy = cursor.y - drag_last.y;
                    if dx != 0 || dy != 0 {
                        x += dx;
                        y += dy;
                        drag_last = cursor;
                        unsafe {
                            let _ = SetWindowPos(hwnd, None, x, y, 0, 0,
                                                 SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        }
                    }
                } else {
                    dragging = false;
                    pressed = false;
                }
            }
        }

        // ── 弹簧目标 ──
        hover.target = if inside && !pressed { 1.0 } else { 0.0 };
        if !pressed {
            shape.target = 1.0 + 0.022 * hover.x;
        }
        hover.step(dt);
        shape.step(dt);

        // ── 渲染 ──
        unsafe {
            let _ = GetWindowRect(hwnd, &mut wr);
        }
        let origin = (wr.left, wr.top);
        let frame = Frame {
            origin,
            w: gw as usize,
            h: gh as usize,
            dpi,
            buf_scale,
            scale: shape.x,
            pointer: if inside { Some(pointer) } else { None },
        };
        let body_blur = std::env::var("MC_LIQ_BLUR").ok().and_then(|v| v.parse().ok()).unwrap_or(BODY_BLUR_DIP);
        let veil = std::env::var("MC_LIQ_VEIL").ok().and_then(|v| v.parse().ok()).unwrap_or(VEIL);
        let tg = Instant::now();
        build_glass(&samp, &mut buf, &frame, body_blur, veil);
        let t_glass = tg.elapsed().as_secs_f32() * 1000.0;
        let tu = Instant::now();
        if let Ok(b) = gfx.bitmap_from_bgra(&buf, gw, gh) {
            bmp = Some(b);
        }
        let t_up = tu.elapsed().as_secs_f32() * 1000.0;

        gfx.begin()?;
        gfx.push_clip()?;
        if let Some((b, ox, oy, mw, mh)) = &shadow_bmp {
            let rect = D2D_RECT_F {
                left: PAD_DIP + ox,
                top: PAD_DIP + oy,
                right: PAD_DIP + ox + mw,
                bottom: PAD_DIP + oy + mh,
            };
            unsafe {
                gfx.d2d.DrawBitmap(b, Some(&rect), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
        }
        if let Some(b) = &bmp {
            let rect = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: W_DIP + 2.0 * PAD_DIP,
                bottom: H_DIP + 2.0 * PAD_DIP,
            };
            unsafe {
                gfx.d2d.DrawBitmap(b, Some(&rect), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
        }
        gfx.set_anim_transform((W_DIP * 0.5, H_DIP * 0.5), shape.x, 0.0, (PAD_DIP, PAD_DIP));
        // 边缘亮线用矢量描边（全分辨率）：位图是半分辨率，1 DIP 的线放大后会发虚
        set(&gfx, color(1.0, 1.0, 1.0, 0.55));
        gfx.stroke_round(
            D2D_RECT_F { left: 0.5, top: 0.5, right: W_DIP - 0.5, bottom: H_DIP - 0.5 },
            RADIUS_DIP, 1.0,
        )?;
        set(&gfx, color(1.0, 1.0, 1.0, 0.14));
        gfx.stroke_round(
            D2D_RECT_F { left: 2.0, top: 2.0, right: W_DIP - 2.0, bottom: H_DIP - 2.0 },
            (RADIUS_DIP - 1.5).max(0.0), 1.0,
        )?;
        paint_content(&gfx, &te, hover.x, dragging)?;
        gfx.reset_transform();
        gfx.pop_clip();
        gfx.end()?;

        // 帧率统计（录屏时看有没有掉）
        frames += 1;
        acc += dt;
        if acc >= 1.0 {
            minicard_shell::mlog!(
                "liquid-demo: {:.1} fps  scale={:.3} hover={:.2} at ({x},{y})",
                frames as f32 / acc, shape.x, hover.x
            );
            minicard_shell::mlog!("liquid-demo: glass {:.1}ms upload {:.1}ms", t_glass, t_up);
            frames = 0;
            acc = 0.0;
        }

        // 60fps 节拍
        let next = last + std::time::Duration::from_micros(16_667);
        let now2 = Instant::now();
        if next > now2 {
            std::thread::sleep(next - now2);
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}
