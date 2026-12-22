//! 玻璃：截「窗口背后那块屏幕」→ 高斯近似模糊（三次盒模糊，与 Skia 的 blur() 同款近似）。
//!
//! 与已删除的旧 WebView 版 `card.html` 的 `.wall` 同构：都是「取壁纸对应区域、自己糊」，
//! 区别是现在由我们自己截（不用 DWM Acrylic，也不用 backdrop-filter）。

use std::ffi::c_void;
use windows::core::Result;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};

pub struct Capture {
    /// BGRA8，行序自上而下
    pub bgra: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// 截主屏上的一块（物理像素坐标）。`w/h` 必须 > 0。
pub fn capture(x: i32, y: i32, w: i32, h: i32) -> Result<Capture> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 负数 = 自上而下
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        let r = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY);
        let n = (w as usize) * (h as usize) * 4;
        let mut bgra = vec![0u8; n];
        if r.is_ok() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, bgra.as_mut_ptr(), n);
        }
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        r?;
        Ok(Capture { bgra, w: w as u32, h: h as u32 })
    }
}

/// 三次盒模糊近似高斯。`sigma` 单位 = 像素。
/// 盒宽 w 的方差 = (w²−1)/12；三趟 → 3(w²−1)/12 = σ² → w ≈ 2σ（与 CSS blur(radius) 的 σ=radius/2 对齐）
pub fn blur(c: &mut Capture, sigma: f32) {
    if sigma <= 0.5 {
        return;
    }
    let w = (2.0 * sigma).round() as i32; // 盒窗口宽（奇数更好，避免半像素偏置）
    let r = (w / 2).max(1);
    let mut tmp = vec![0u8; c.bgra.len()];
    for _ in 0..3 {
        box_h(&c.bgra, &mut tmp, c.w as i32, c.h as i32, r);
        box_v(&tmp, &mut c.bgra, c.w as i32, c.h as i32, r);
    }
}

/// 分数半径的三次盒模糊（近似高斯）：**σ 可以连续变化**。
///
/// `blur()` 的盒半径取整（`r = round(σ)`），在 1/6 降采样的小图上只有 0/1/2 三档 ——
/// Dock 面板「打开时背景慢慢起雾」需要模糊强度跟着进度连续走，整数档会一跳一跳；
/// 这里把窗户两端做成带权（`r` 的整数部分 + 小数部分的权重），效果是连续的。
/// 成本与 `blur()` 同量级（O(1)/px 滑窗），只给动画期用，静止态仍走 `blur()`。
pub fn blur_frac(c: &mut Capture, sigma: f32) {
    if sigma <= 0.05 {
        return;
    }
    let mut tmp = vec![0u8; c.bgra.len()];
    let r = sigma.max(0.0);
    for _ in 0..3 {
        box_h_frac(&c.bgra, &mut tmp, c.w as i32, c.h as i32, r);
        box_v_frac(&tmp, &mut c.bgra, c.w as i32, c.h as i32, r);
    }
}

/// 滑窗一次拿走 4 个通道（BGRA）——比逐通道再扫一遍快好几倍。
#[inline]
fn fetch4(src: &[u8], i: usize) -> [f32; 4] {
    [
        src[i] as f32,
        src[i + 1] as f32,
        src[i + 2] as f32,
        src[i + 3] as f32,
    ]
}

fn box_h_frac(src: &[u8], dst: &mut [u8], w: i32, h: i32, radius: f32) {
    let ri = radius.floor() as i32;
    let fw = radius - ri as f32;
    let norm = (2 * ri + 1) as f32 + 2.0 * fw;
    for y in 0..h {
        let row = (y * w) as usize * 4;
        let px = |x: i32| -> usize { row + x.clamp(0, w - 1) as usize * 4 };
        let mut acc = [0f32; 4];
        for x in -ri..=ri {
            let p = fetch4(src, px(x));
            for c in 0..4 {
                acc[c] += p[c];
            }
        }
        if fw > 0.0 {
            let l = fetch4(src, px(-ri - 1));
            let r = fetch4(src, px(ri + 1));
            for c in 0..4 {
                acc[c] += fw * (l[c] + r[c]);
            }
        }
        for x in 0..w {
            let o = row + x as usize * 4;
            for c in 0..4 {
                dst[o + c] = (acc[c] / norm).round().clamp(0.0, 255.0) as u8;
            }
            // 窗口从 x 滑到 x+1：整数窗口 [x−ri, x+ri] → [x+1−ri, x+1+ri]，
            // 带权两端 (x−ri−1, x+ri+1) → (x−ri, x+ri+2)。
            // 注意 x+ri+1 和 x−ri 这两颗像素的**权重在换**：整颗进/出 + 小数权重的差。
            let out = fetch4(src, px(x - ri));
            let inn = fetch4(src, px(x + ri + 1));
            for c in 0..4 {
                acc[c] += inn[c] - out[c];
            }
            if fw > 0.0 {
                let ol = fetch4(src, px(x - ri - 1));
                let ir = fetch4(src, px(x + ri + 2));
                for c in 0..4 {
                    // (1−fw)·(inn−out) + fw·(ir−ol)
                    acc[c] += fw * (ir[c] - ol[c]) + fw * (out[c] - inn[c]);
                }
            }
        }
    }
}

fn box_v_frac(src: &[u8], dst: &mut [u8], w: i32, h: i32, radius: f32) {
    let ri = radius.floor() as i32;
    let fw = radius - ri as f32;
    let norm = (2 * ri + 1) as f32 + 2.0 * fw;
    let stride = w as usize * 4;
    for x in 0..w {
        let col = x as usize * 4;
        let px = |y: i32| -> usize { col + y.clamp(0, h - 1) as usize * stride };
        let mut acc = [0f32; 4];
        for y in -ri..=ri {
            let p = fetch4(src, px(y));
            for c in 0..4 {
                acc[c] += p[c];
            }
        }
        if fw > 0.0 {
            let t = fetch4(src, px(-ri - 1));
            let b = fetch4(src, px(ri + 1));
            for c in 0..4 {
                acc[c] += fw * (t[c] + b[c]);
            }
        }
        for y in 0..h {
            let o = col + y as usize * stride;
            for c in 0..4 {
                dst[o + c] = (acc[c] / norm).round().clamp(0.0, 255.0) as u8;
            }
            let out = fetch4(src, px(y - ri));
            let inn = fetch4(src, px(y + ri + 1));
            for c in 0..4 {
                acc[c] += inn[c] - out[c];
            }
            if fw > 0.0 {
                let ot = fetch4(src, px(y - ri - 1));
                let ib = fetch4(src, px(y + ri + 2));
                for c in 0..4 {
                    // 同 box_h_frac：整颗进出的两颗像素权重在换，补回小数那一份
                    acc[c] += fw * (ib[c] - ot[c]) + fw * (out[c] - inn[c]);
                }
            }
        }
    }
}

/// 与 `low_sigma` 同口径（`σ_high² = (σ_low·s)² + (0.41s)²`），但对小 σ 不截断：
/// 起雾动画要从「几乎不糊」连续长到目标值，σ_low 必须能取到 0.1 这种小值。
pub fn low_sigma_frac(sigma: f32, s: usize) -> f32 {
    let sd = 0.41 * s as f32;
    ((sigma * sigma - sd * sd).max(0.0)).sqrt() / s as f32
}

/// 滑动窗口盒模糊（O(1)/像素）：窗口 = [x−r, x+r]
fn box_h(src: &[u8], dst: &mut [u8], w: i32, h: i32, r: i32) {
    for y in 0..h {
        let row = (y * w * 4) as usize;
        let mut acc = [0u32; 4];
        let mut cnt = 0u32;
        let last = r.min(w - 1);
        for x in 0..=last {
            let o = row + (x * 4) as usize;
            for c in 0..4 {
                acc[c] += src[o + c] as u32;
            }
            cnt += 1;
        }
        for x in 0..w {
            if x > 0 {
                let rem = x - 1 - r;
                if rem >= 0 {
                    let o = row + (rem * 4) as usize;
                    for c in 0..4 {
                        acc[c] -= src[o + c] as u32;
                    }
                    cnt -= 1;
                }
                let add = x + r;
                if add < w {
                    let o = row + (add * 4) as usize;
                    for c in 0..4 {
                        acc[c] += src[o + c] as u32;
                    }
                    cnt += 1;
                }
            }
            let o = row + (x * 4) as usize;
            for c in 0..4 {
                dst[o + c] = (acc[c] / cnt) as u8;
            }
        }
    }
}

fn box_v(src: &[u8], dst: &mut [u8], w: i32, h: i32, r: i32) {
    let stride = (w * 4) as usize;
    for x in 0..w {
        let col = (x * 4) as usize;
        let mut acc = [0u32; 4];
        let mut cnt = 0u32;
        let last = r.min(h - 1);
        for y in 0..=last {
            let o = (y as usize) * stride + col;
            for c in 0..4 {
                acc[c] += src[o + c] as u32;
            }
            cnt += 1;
        }
        for y in 0..h {
            if y > 0 {
                let rem = y - 1 - r;
                if rem >= 0 {
                    let o = (rem as usize) * stride + col;
                    for c in 0..4 {
                        acc[c] -= src[o + c] as u32;
                    }
                    cnt -= 1;
                }
                let add = y + r;
                if add < h {
                    let o = (add as usize) * stride + col;
                    for c in 0..4 {
                        acc[c] += src[o + c] as u32;
                    }
                    cnt += 1;
                }
            }
            let o = (y as usize) * stride + col;
            for c in 0..4 {
                dst[o + c] = (acc[c] / cnt) as u8;
            }
        }
    }
}

/// 壁纸原图（BGRA，来自 `SPI_GETDESKWALLPAPER` 指向的文件，由外部解码成 raw）
pub struct Wall {
    pub bgra: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

fn px(wall: &Wall, x: i32, y: i32) -> [u8; 4] {
    let x = x.clamp(0, wall.w as i32 - 1) as usize;
    let y = y.clamp(0, wall.h as i32 - 1) as usize;
    let o = (y * wall.w as usize + x) * 4;
    [wall.bgra[o], wall.bgra[o + 1], wall.bgra[o + 2], wall.bgra[o + 3]]
}

fn sample_bilinear(wall: &Wall, u: f32, v: f32) -> [u8; 4] {
    let x = u - 0.5;
    let y = v - 0.5;
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let a = px(wall, x0, y0);
    let b = px(wall, x0 + 1, y0);
    let c = px(wall, x0, y0 + 1);
    let d = px(wall, x0 + 1, y0 + 1);
    let mut out = [0u8; 4];
    for i in 0..4 {
        let top = a[i] as f32 * (1.0 - fx) + b[i] as f32 * fx;
        let bot = c[i] as f32 * (1.0 - fx) + d[i] as f32 * fx;
        out[i] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// 复刻已删除的旧 WebView 版 `card.html` 的 `.wall`：壁纸按「填充」cover 到本显示器 → 取卡片所在区域（含 pad）→ 模糊。
/// 壁纸像素坐标 = (屏幕点 + offset) / k，与 CSS background-size/position 的解算等价。
#[allow(clippy::too_many_arguments)]
pub fn from_wallpaper(
    wall: &Wall,
    mon: (f32, f32),
    pos: (f32, f32),
    size: (u32, u32),
    pad: f32,
    sigma: f32,
) -> Capture {
    let (iw, ih) = (wall.w as f32, wall.h as f32);
    let k = (mon.0 / iw).max(mon.1 / ih);
    let ox = (iw * k - mon.0) / 2.0;
    let oy = (ih * k - mon.1) / 2.0;
    let out_w = (size.0 as f32 + 2.0 * pad).round() as u32;
    let out_h = (size.1 as f32 + 2.0 * pad).round() as u32;
    let mut bgra = vec![0u8; (out_w * out_h * 4) as usize];
    for j in 0..out_h {
        for i in 0..out_w {
            let sx = pos.0 - pad + i as f32;
            let sy = pos.1 - pad + j as f32;
            let c = sample_bilinear(wall, (sx + ox) / k, (sy + oy) / k);
            let o = ((j * out_w + i) * 4) as usize;
            bgra[o..o + 4].copy_from_slice(&c);
        }
    }
    let mut cap = Capture { bgra, w: out_w, h: out_h };
    blur(&mut cap, sigma);
    cap
}

/// 盒式降采样：每 `s×s` 块取平均，缩成 1/s 尺寸。
/// 模糊滑条逐帧用：只在窗口/壁纸变化时算一次，之后每帧只糊这张小图。
pub fn downsample(c: &Capture, s: usize) -> Capture {
    let s = s.max(1);
    let sw = (c.w as usize + s - 1) / s;
    let sh = (c.h as usize + s - 1) / s;
    let mut sums = vec![0u32; sw * sh * 4];
    let mut cnts = vec![0u32; sw * sh];
    for y in 0..c.h as usize {
        let dy = y / s;
        for x in 0..c.w as usize {
            let idx = dy * sw + x / s;
            let si = (y * c.w as usize + x) * 4;
            let di = idx * 4;
            sums[di] += c.bgra[si] as u32;
            sums[di + 1] += c.bgra[si + 1] as u32;
            sums[di + 2] += c.bgra[si + 2] as u32;
            sums[di + 3] += c.bgra[si + 3] as u32;
            cnts[idx] += 1;
        }
    }
    let mut bgra = vec![0u8; sw * sh * 4];
    for i in 0..sw * sh {
        let n = cnts[i].max(1);
        let di = i * 4;
        bgra[di] = (sums[di] / n) as u8;
        bgra[di + 1] = (sums[di + 1] / n) as u8;
        bgra[di + 2] = (sums[di + 2] / n) as u8;
        bgra[di + 3] = (sums[di + 3] / n) as u8;
    }
    Capture { bgra, w: sw as u32, h: sh as u32 }
}

/// 在 1/s 的小图上该用多大的 σ，才能等效满分辨率的 `sigma`。
/// 降采样本身带 σ_down ≈ 0.41·s（满分辨率口径），两者按方差相加：
/// σ_full ≈ √((σ_low·s)² + (0.41·s)²) → σ_low = √(σ² − (0.41·s)²)/s。
pub fn low_sigma(sigma: f32, s: usize) -> f32 {
    if sigma <= 0.5 {
        return 0.0;
    }
    let sd = 0.41 * s as f32;
    ((sigma * sigma - sd * sd).max(0.0)).sqrt() / s as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_sigma_equals_full_at_target() {
        for s in [6usize, 8] {
            for sigma in [8f32, 30.0, 60.0, 100.0] {
                let low = low_sigma(sigma, s);
                let full = ((low * s as f32).powi(2) + (0.41 * s as f32).powi(2)).sqrt();
                assert!((full - sigma).abs() < 0.01, "s={s} σ={sigma} 还原成 {full}");
            }
        }
    }

    /// 滑窗累加器不许漂：常数图糊完必须还是同一个常数，线性渐变糊完两端必须还是原值。
    ///
    /// 2026-11-30 回归：分数窗口滑动时漏掉了「整颗进出的像素权重在换」那一份补偿，
    /// 累加器沿行/列单调漂移 —— 面板上直接糊出一团错色（用户截图）。这两条能立刻抓出来。
    #[test]
    fn blur_frac_accumulator_does_not_drift() {
        let (w, h) = (37u32, 29u32); // 故意取非整数倍/质数尺寸，边界更容易暴露
        // ① 常数图 → 常数
        for sigma in [0.3f32, 0.9, 1.2, 2.5, 4.0] {
            let mut c = Capture {
                bgra: vec![137u8; (w * h * 4) as usize],
                w,
                h,
            };
            blur_frac(&mut c, sigma);
            let bad = c.bgra.iter().filter(|v| **v != 137).count();
            assert_eq!(bad, 0, "σ={sigma} 时常数图被糊成了非常数（{bad} 个像素）");
        }
        // ② 线性渐变 → 内部仍是同一条直线（边缘会因为重复取样略微抬升，所以只看内部）
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let v = (x * 255 / (w - 1)) as u8;
                bgra[i] = v;
                bgra[i + 1] = v;
                bgra[i + 2] = v;
                bgra[i + 3] = 255;
            }
        }
        let mut c = Capture { bgra, w, h };
        blur_frac(&mut c, 1.3);
        let y = h as usize / 2;
        for x in [4usize, 12, 24] {
            let got = c.bgra[(y * w as usize + x) * 4 + 1] as i32;
            let want = (x * 255 / (w as usize - 1)) as i32;
            assert!(
                (got - want).abs() <= 3,
                "x={x} 处渐变漂了：得到 {got}，应为 ≈{want}"
            );
        }
        // ③ 整数半径时与 `blur` 一致（两条实现同口径；**只看内部**：
        //    `blur` 的边界是「窗口缩窄取平均」、`blur_frac` 是「重复边缘像素」，边缘本来就不同）
        let src: Vec<u8> = (0..(w * h * 4)).map(|i| (i % 251) as u8).collect();
        let mut a = Capture { bgra: src.clone(), w, h };
        let mut b = Capture { bgra: src, w, h };
        blur(&mut a, 2.0);
        blur_frac(&mut b, 2.0);
        let mut worst = 0i32;
        for y in 3..(h as i32 - 3) {
            for x in 3..(w as i32 - 3) {
                let i = ((y as u32 * w + x as u32) * 4) as usize;
                worst = worst.max((a.bgra[i + 1] as i32 - b.bgra[i + 1] as i32).abs());
            }
        }
        assert!(
            worst <= 10,
            "整数 σ 下内部与 blur() 差 {worst}（应基本一致；两者只差取整方式：截断 vs 四舍五入）"
        );
    }

    /// 与「按定义逐像素求和」的慢实现逐像素对照 —— 滑动窗口一旦漏项就会立刻差一大截。
    ///
    /// 2026-11-30 回归：分数窗口滑动时漏掉了「整颗进出的像素权重在换」那一份补偿，
    /// 累加器沿行/列单调漂移，面板上直接糊出一团错色（用户截图）。
    #[test]
    fn blur_frac_matches_naive_definition() {
        let (w, h) = (23usize, 19usize); // 质数尺寸：边界与非整数窗口都更容易暴露
        let mut src = vec![0u8; w * h * 4];
        for i in 0..w * h {
            src[i * 4] = (i * 37 % 256) as u8;
            src[i * 4 + 1] = (i * 91 % 256) as u8;
            src[i * 4 + 2] = (i * 53 % 256) as u8;
            src[i * 4 + 3] = 255;
        }
        // 慢实现：每个输出像素都重新按定义累加（整数部分 + 小数权重的两颗），不做滑动
        fn naive_h(src: &[u8], dst: &mut [u8], w: i32, h: i32, radius: f32) {
            let ri = radius.floor() as i32;
            let fw = radius - ri as f32;
            let norm = (2 * ri + 1) as f32 + 2.0 * fw;
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0f32; 4];
                    for i in -ri..=ri {
                        let xx = (x + i).clamp(0, w - 1) as usize;
                        let o = (y as usize * w as usize + xx) * 4;
                        for c in 0..4 {
                            acc[c] += src[o + c] as f32;
                        }
                    }
                    if fw > 0.0 {
                        for i in [x - ri - 1, x + ri + 1] {
                            let xx = i.clamp(0, w - 1) as usize;
                            let o = (y as usize * w as usize + xx) * 4;
                            for c in 0..4 {
                                acc[c] += fw * src[o + c] as f32;
                            }
                        }
                    }
                    let o = (y as usize * w as usize + x as usize) * 4;
                    for c in 0..4 {
                        dst[o + c] = (acc[c] / norm).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        fn naive_v(src: &[u8], dst: &mut [u8], w: i32, h: i32, radius: f32) {
            let ri = radius.floor() as i32;
            let fw = radius - ri as f32;
            let norm = (2 * ri + 1) as f32 + 2.0 * fw;
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0f32; 4];
                    for i in -ri..=ri {
                        let yy = (y + i).clamp(0, h - 1) as usize;
                        let o = (yy * w as usize + x as usize) * 4;
                        for c in 0..4 {
                            acc[c] += src[o + c] as f32;
                        }
                    }
                    if fw > 0.0 {
                        for i in [y - ri - 1, y + ri + 1] {
                            let yy = i.clamp(0, h - 1) as usize;
                            let o = (yy * w as usize + x as usize) * 4;
                            for c in 0..4 {
                                acc[c] += fw * src[o + c] as f32;
                            }
                        }
                    }
                    let o = (y as usize * w as usize + x as usize) * 4;
                    for c in 0..4 {
                        dst[o + c] = (acc[c] / norm).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        for sigma in [0.7f32, 1.3, 2.4] {
            let mut fast = Capture { bgra: src.clone(), w: w as u32, h: h as u32 };
            blur_frac(&mut fast, sigma);
            let mut slow = Capture { bgra: src.clone(), w: w as u32, h: h as u32 };
            let mut tmp = vec![0u8; w * h * 4];
            for _ in 0..3 {
                naive_h(&slow.bgra, &mut tmp, w as i32, h as i32, sigma);
                naive_v(&tmp, &mut slow.bgra, w as i32, h as i32, sigma);
            }
            let worst = fast
                .bgra
                .iter()
                .zip(slow.bgra.iter())
                .map(|(a, b)| (*a as i32 - *b as i32).abs())
                .max()
                .unwrap_or(0);
            assert!(worst <= 1, "σ={sigma}：滑动实现与按定义求和差 {worst}");
        }
    }

    /// 分数盒模糊：σ≈0 原样返回；σ 越大越糊，且**连续**（相邻 σ 的差别单调变小）。
    #[test]
    fn blur_frac_is_continuous_and_monotone() {
        // 一条竖边（左黑右白）：糊完以后边缘过渡带宽度随 σ 单调变宽
        let make = || {
            let (w, h) = (64u32, 16u32);
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let v = if x < w / 2 { 0 } else { 255 };
                    bgra[i] = v;
                    bgra[i + 1] = v;
                    bgra[i + 2] = v;
                    bgra[i + 3] = 255;
                }
            }
            Capture { bgra, w, h }
        };
        let edge_width = |sigma: f32| -> f32 {
            let mut c = make();
            blur_frac(&mut c, sigma);
            let y = 8usize;
            let row: Vec<f32> = (0..64)
                .map(|x| c.bgra[(y * 64 + x) * 4 + 1] as f32)
                .collect();
            let dark = row.iter().position(|v| *v > 8.0).unwrap_or(0) as f32;
            let light = row.iter().rposition(|v| *v < 247.0).unwrap_or(63) as f32;
            light - dark
        };
        // σ 太小 = 不动
        let mut c = make();
        let before = c.bgra.clone();
        blur_frac(&mut c, 0.0);
        assert_eq!(c.bgra, before, "σ=0 不该改任何像素");
        // σ 越大过渡带越宽，且中间档分开得很细（连续变化）
        let w1 = edge_width(0.6);
        let w2 = edge_width(1.2);
        let w3 = edge_width(2.4);
        assert!(w1 < w2 && w2 < w3, "过渡带没随 σ 变宽：{w1} {w2} {w3}");
        assert!(w3 - w2 < 20.0, "档间跳太狠（不连续）：{w2} -> {w3}");
    }

    /// 起雾用的 low σ：口径与 `low_sigma` 一致（同一个方差相加式），
    /// 差别只在「不因 σ ≤ 0.5 直接归零，而是照公式算」（s=2 时下限 0.82px 由降采样本身决定）。
    #[test]
    fn low_sigma_frac_matches_low_sigma() {
        for sigma in [0.4f32, 0.9, 1.0, 2.0, 4.0, 5.0, 8.0, 30.0] {
            for s in [1usize, 2, 6] {
                let a = low_sigma(sigma, s);
                let b = low_sigma_frac(sigma, s);
                assert!(
                    (a - b).abs() < 1e-5,
                    "σ={sigma} s={s}: {a} vs {b}"
                );
            }
        }
        // σ 很小（低于降采样下限）时两者都归零：起雾从「几乎不糊」起步就是这里
        assert_eq!(low_sigma_frac(0.3, 6), 0.0);
    }

    #[test]
    fn downsample_averages_blocks() {
        let c = Capture { bgra: vec![0, 0, 0, 255, 100, 100, 100, 255, 0, 0, 0, 255, 100, 100, 100, 255], w: 2, h: 2 };
        let small = downsample(&c, 2);
        assert_eq!((small.w, small.h), (1, 1));
        assert_eq!(small.bgra, vec![50, 50, 50, 255]);
    }

    /// 不是断言，是台架计时：`blur_frac` 在面板「起雾」用的尺寸上到底多贵。
    /// `cargo test --release bench_blur_frac_cost -- --nocapture`
    #[test]
    fn bench_blur_frac_cost() {
        let (w, h) = (180u32, 230u32); // 360×460 的 1/2 底图（面板起雾实际尺寸是 1/3 或 1/2）
        let mut c = Capture { bgra: vec![128u8; (w * h * 4) as usize], w, h };
        for (label, sigma) in [("σ=0.5", 0.5f32), ("σ=1.0", 1.0), ("σ=2.4", 2.4)] {
            let n = 10;
            let t = std::time::Instant::now();
            for _ in 0..n {
                blur_frac(&mut c, sigma);
            }
            println!("blur_frac {label} @{w}x{h}: {:.2} ms/次", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
        }
        let mut small = Capture { bgra: vec![128u8; (120 * 153 * 4) as usize], w: 120, h: 153 };
        let t = std::time::Instant::now();
        for _ in 0..10 {
            blur_frac(&mut small, 1.0);
        }
        println!("blur_frac σ=1.0 @120x153: {:.2} ms/次", t.elapsed().as_secs_f64() * 100.0);
        let t = std::time::Instant::now();
        for _ in 0..10 {
            blur(&mut small, 1.0);
        }
        println!("blur(整数) σ=1.0 @120x153: {:.2} ms/次", t.elapsed().as_secs_f64() * 100.0);
    }
}
