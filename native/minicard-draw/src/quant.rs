//! [S5 量化] 覆盖率的离散化与存储：掩码只存 alpha，键不含颜色；预乘查色表一次取整。
//!
//! 2026-12-11 S1 补充结论：`CLEARTYPE_3x1` 的 bounds 常比灰阶宽 1px（左缘 −1），
//! 落点必须用**该变体自己的 bounds**；dx=dy=0 时像素最优。
//!
//! 本文件由 S5 负责人实现；`text.rs` 的接线由 lead 做。
//!
//! 量化层的三条契约（PLAN §3.4）：
//! 1. **缓存只存 alpha**：`Mask` 是纯覆盖率，`MaskCache` 的键不含颜色，同一字形换笔色不重建掩码；
//! 2. **颜色走 256 项预乘表**：`shade` 逐字节 `table[a]` 出预乘 BGRA，像素级不再乘/加/round；
//! 3. **落点用掩码自己的 bounds**：`Placed.x/y` 是已含 `Mask.left/top` 的设备像素坐标，
//!    调用方不要把笔位原点或灰阶 bounds 混进来（`CLEARTYPE_3x1` 会比灰阶宽 1px）。

use std::collections::HashMap;
use std::sync::Arc;

use crate::coverage::Mask;

/// f32 → 26.6 定点（小数 6 位）。`(v * 64.0).round() as u32`，负数/NaN 归 0。
#[inline]
fn to_26_6(v: f32) -> u32 {
    (v * 64.0).round().max(0.0) as u32
}

/// 把 `RasterJob::phase_x`（v2 的 0 / .25 / .5 / .75）折成 0..=3 的相位桶。
///
/// D5 之前相位恒 0，接线时直接传 0 即可；升级到 1/4 px 相位时用
/// `GlyphKey::new(..., phase_bucket(job.phase_x))`，与 Rune 的
/// `floor((x + 0.125) * 4) / 4` 同口径，避免 0.9999 落回上一桶。
#[inline]
pub fn phase_bucket(phase_x: f32) -> u8 {
    ((((phase_x + 0.125) * 4.0).floor() as i32) & 3) as u8
}

/// 掩码缓存键（**不含颜色**）。`ppem`/`ppd` 用 26.6 定点避免 f32 抖动。
///
/// 同一字形在不同笔色/透明度下复用同一条目；任何会改变掩码字节的输入都必须进键，
/// 否则会取到别的像素形状。各维含义：
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct GlyphKey {
    /// 字体面标识。由后端（DWrite `IDWriteFontFace` 指针/稳定 id，或 FT face 槽位）
    /// 分配；同一物理 face 必须稳定，不同 face 绝不能撞。
    pub face: u64,
    /// 字形索引（glyph id，不是 Unicode 码位）。
    pub glyph: u16,
    /// 设备像素 em 字号（= DIP 字号 × ppd），26.6 定点。**不是 DIP 字号**：
    /// 125% 下 14px 存的是 17.5ppem → 1120，不能存 14。
    pub ppem_26_6: u32,
    /// 设备像素 / DIP（DPI 缩放 × 预览缩放），26.6 定点。同一个设备 ppem 在
    /// 96/144 DPI 下 grid fit 可能不同，所以与 ppem 分开存。
    pub ppd_26_6: u32,
    /// `gasp` 分档（0 = `NATURAL`，1 = `NATURAL_SYMMETRIC`，由 S2 的 `HitTier`
    /// 映射成 u8）。本模块不解释语义，只负责同一字形两种 hint 档不共用掩码。
    pub hint_tier: u8,
    /// 相位桶，1/4 px 步长（0..=3，见 [`phase_bucket`]）。v1 整像素吸附恒 0；
    /// 若将来上相位，同一字形相邻相位不是同一张掩码，必须分开。
    pub phase: u8,
}

impl GlyphKey {
    /// 构造缓存键。`ppem`/`ppd` 是 **f32 设备像素值**，内部存 26.6 定点；
    /// `hint_tier`/`phase` 是离散档位（相位用 [`phase_bucket`] 折算）。
    ///
    /// 注意：签名里没有颜色 —— 这是刻意的，颜色只影响 `shade` 的查表，不影响键。
    pub fn new(face: u64, glyph: u16, ppem: f32, ppd: f32, hint_tier: u8, phase: u8) -> Self {
        Self {
            face,
            glyph,
            ppem_26_6: to_26_6(ppem),
            ppd_26_6: to_26_6(ppd),
            hint_tier,
            phase,
        }
    }
}

/// alpha-only 掩码缓存：`GlyphKey → Arc<Mask>`。
///
/// 非 LRU，也非全清：**满了先丢一半再插**（`max_entries` 的一半，向下取整）。
/// `HashMap` 没有顺序，丢哪一半不保证；对「同一屏上几百个字形的掩码」这种
/// 访问局部性很强的场景，清一半比全清命中率更好，也比维护 LRU 链表便宜。
/// 硬件/线程模型：内部是 `HashMap`，和 `dw.rs` 的 `thread_local! RefCell` 同构，
/// 一个渲染线程一份；要用在跨线程处请自己加锁。
pub struct MaskCache {
    entries: HashMap<GlyphKey, Arc<Mask>>,
    max_entries: usize,
    hits: usize,
    misses: usize,
}

impl MaskCache {
    /// 默认上限：4096 条（单字形 A8 掩码，一屏远用不满）。
    pub const DEFAULT_MAX_ENTRIES: usize = 4096;

    /// 用默认上限建缓存。
    pub fn new() -> Self {
        Self::with_max_entries(Self::DEFAULT_MAX_ENTRIES)
    }

    /// 指定上限建缓存。`0` 会被钳到 `1`（保证「插完不超上限」这条不变式成立）。
    pub fn with_max_entries(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
            hits: 0,
            misses: 0,
        }
    }

    /// 当前上限（条）。
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// 查掩码并计数命中/未命中。命中返回 `Arc<Mask>` 克隆（只加引用计数，不拷掩码）。
    pub fn get(&mut self, key: &GlyphKey) -> Option<Arc<Mask>> {
        match self.entries.get(key) {
            Some(mask) => {
                self.hits += 1;
                Some(Arc::clone(mask))
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    /// 插入（键已存在则原地替换，不触发淘汰）。返回刚存进去的那份 `Arc<Mask>`，
    /// 方便调用方「插完立刻用」而不必再 `get` 一次、也不多一次命中计数。
    pub fn insert(&mut self, key: GlyphKey, mask: Mask) -> Arc<Mask> {
        if !self.entries.contains_key(&key) && self.entries.len() >= self.max_entries {
            self.evict_half();
        }
        let arc = Arc::new(mask);
        self.entries.insert(key, Arc::clone(&arc));
        arc
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 清空条目，并重置命中/未命中计数（相当于换主题后的整体重置）。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
    }

    /// `(当前条目数, 命中次数, 未命中次数)`，给启动日志/探针用。
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.entries.len(), self.hits, self.misses)
    }

    /// 丢一半：保留先遍历到的最多 `max_entries / 2` 条，其余释放。
    fn evict_half(&mut self) {
        let keep = self.max_entries / 2;
        let mut seen = 0usize;
        self.entries.retain(|_, _| {
            seen += 1;
            seen <= keep
        });
    }
}

impl Default for MaskCache {
    fn default() -> Self {
        Self::new()
    }
}

/// 把掩码逐字节映射成预乘 BGRA 像素（行优先，`w × h`）。
///
/// 输入是**覆盖率**（颜色前、gamma 前），输出是 `blend::premul_table` 的 256 项查表值：
/// 颜色（含 alpha/opacity）在建表时已经折进去，所以这里只有一次 `table[a]`，
/// 像素级不再乘、加、或 round。取整只发生在建表端（`blend::premul_table`），
/// 这就是五段式「量化只取整一次」的落点。
///
/// `mask.a` 短于 `w * h` 时按 0 覆盖补齐（防御性，正常 `Mask` 不会短）；
/// 长于 `w * h` 的部分忽略。输出长度恒为 `w * h`。
pub fn shade(mask: &Mask, table: &[u32; 256]) -> Vec<u32> {
    let n = (mask.w as usize) * (mask.h as usize);
    let mut out = Vec::with_capacity(n);
    out.extend(mask.a.iter().take(n).map(|&a| table[a as usize]));
    out.resize(n, 0);
    out
}

/// 一个掩码 + 它的落点，供批量 blit。
#[derive(Clone, Debug)]
pub struct Placed {
    pub mask: Mask,
    /// 设备像素落点。**已含 `mask.left/top`**（栅格变体自己的 bounds）：
    /// 即 `x = 笔位原点_px + mask.left`、`y = baseline_px + mask.top`；
    /// 不要传笔位原点，也不要混用灰阶 bounds（`CLEARTYPE_3x1` 左缘常宽 1px）。
    pub x: i32,
    /// 见 `x`。
    pub y: i32,
}

/// 把覆盖率按行写进 `dst` 的低 8 位（`0..=255`），越界自动裁剪，绝不 panic。
///
/// 这是**覆盖率层**的 blit（离线合成/单测/alpha 画布）：真正上色是 `shade` 出预乘
/// BGRA，再由 `text.rs` 走 D2D 位图；本函数不碰色表，因此结果不是可直接上屏的像素。
/// `dst` 是 `dst_w` 宽的行优先 u32 缓冲，高度取 `dst.len() / dst_w`；`dst_w == 0`
/// 或缓冲为空时什么都不做。源坐标用 i64 计算，`i32::MIN/MAX` 级落点也不会溢出。
pub fn blit_into(dst: &mut [u32], dst_w: usize, placed: &Placed) {
    let mask = &placed.mask;
    if dst_w == 0 || dst.is_empty() || mask.w == 0 || mask.h == 0 {
        return;
    }
    let dst_h = dst.len() / dst_w;
    let x = placed.x as i64;
    let y = placed.y as i64;
    // 源矩形里真正落在 dst 内的那一段（半开区间）。
    let sx0 = 0i64.max(-x);
    let sy0 = 0i64.max(-y);
    let sx1 = (mask.w as i64).min(dst_w as i64 - x);
    let sy1 = (mask.h as i64).min(dst_h as i64 - y);
    if sx0 >= sx1 || sy0 >= sy1 {
        return;
    }
    let mask_w = mask.w as i64;
    for sy in sy0..sy1 {
        let dy = (y + sy) as usize;
        let row = (sy * mask_w) as usize;
        for sx in sx0..sx1 {
            let dx = (x + sx) as usize;
            let a = mask.a.get(row + sx as usize).copied().unwrap_or(0);
            dst[dy * dst_w + dx] = a as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask_of(w: u32, h: u32, a: Vec<u8>) -> Mask {
        Mask { w, h, left: 0, top: 0, a }
    }

    /// 人造表：值和索引一一对应，方便断言「确实查的是 table[a]」。
    fn ident_table() -> [u32; 256] {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let i = i as u32;
            *v = i | (i << 8) | (i << 16) | (i << 24);
        }
        t
    }

    /// 第二张人造表，模拟**另一种笔色**（只有 G/B 通道）：同掩码、不同表的合成结果必须不同。
    fn gb_table() -> [u32; 256] {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let i = i as u32;
            *v = i | (i << 8);
        }
        t
    }

    #[test]
    fn 同字形两种颜色共用一个键和一条缓存() {
        // 键里没有颜色这一维：两种笔色只能用同一个 GlyphKey 取值。
        let key = GlyphKey::new(7, 42, 14.0, 1.0, 0, 0);
        let mut cache = MaskCache::new();
        let mask = mask_of(3, 1, vec![0, 255, 128]);
        cache.insert(key, mask);

        // 深色笔 / 浅色笔 = 两张不同的预乘表，但取到的是同一个掩码 Arc、同一条目。
        let dark = shade(&cache.get(&key).expect("深色命中"), &ident_table());
        let light = shade(&cache.get(&key).expect("浅色命中"), &gb_table());
        assert_ne!(dark, light, "换颜色换的是 {dark:?}/{light:?} 的合成结果");
        assert_eq!(cache.len(), 1, "两种颜色不产生两条缓存");
        assert_eq!(cache.stats(), (1, 2, 0), "两次都是命中，没有未命中");
        // 同样参数再构造的键必须相等（键完全由字形/尺寸/档位决定）。
        assert_eq!(key, GlyphKey::new(7, 42, 14.0, 1.0, 0, 0));
        // 两色同一张掩码：直接验 Arc 复用，而不是逐字节相等。
        let a = cache.get(&key).unwrap();
        let b = cache.get(&key).unwrap();
        assert!(Arc::ptr_eq(&a, &b), "缓存应复用同一个 Arc<Mask>");
    }

    #[test]
    fn ppem按26_6定点存() {
        let k = GlyphKey::new(1, 2, 16.0, 1.0, 0, 0);
        assert_eq!(k.ppem_26_6, 1024, "16.0px → 16×64");
        assert_eq!(k.ppd_26_6, 64);

        let k = GlyphKey::new(1, 2, 17.5, 1.0, 0, 0);
        assert_eq!(k.ppem_26_6, 1120, "17.5px → 17.5×64");

        // 125%：14 DIP → 17.5 设备 ppem，键按设备 ppem 存（不是 DIP 14）。
        let k125 = GlyphKey::new(1, 2, 14.0 * 1.25, 1.25, 0, 0);
        assert_eq!(k125.ppem_26_6, 1120);
        assert_eq!(k125.ppd_26_6, 80);

        // f32 抖动不能把同一个 17.5 拆成两个键。
        let jitter = GlyphKey::new(1, 2, 17.500_001_f32, 1.0, 0, 0);
        assert_eq!(jitter, GlyphKey::new(1, 2, 17.5, 1.0, 0, 0));

        // 不同 hint 档 / 相位 / 字形 / face 必须分开。
        let base = GlyphKey::new(1, 2, 17.5, 1.0, 0, 0);
        assert_ne!(base, GlyphKey::new(1, 2, 17.5, 1.0, 1, 0));
        assert_ne!(base, GlyphKey::new(1, 2, 17.5, 1.0, 0, 1));
        assert_ne!(base, GlyphKey::new(1, 3, 17.5, 1.0, 0, 0));
        assert_ne!(base, GlyphKey::new(2, 2, 17.5, 1.0, 0, 0));
    }

    #[test]
    fn 相位折算到四分之一像素桶() {
        assert_eq!(phase_bucket(0.0), 0);
        assert_eq!(phase_bucket(0.25), 1);
        assert_eq!(phase_bucket(0.5), 2);
        assert_eq!(phase_bucket(0.75), 3);
        assert_eq!(phase_bucket(0.9999), 0, "临近 1.0 落回整像素桶");
    }

    #[test]
    fn shade逐字节查表且输出长度等于w乘h() {
        let table = ident_table();
        let mask = mask_of(3, 1, vec![0, 255, 128]);
        let out = shade(&mask, &table);
        assert_eq!(out.len(), 3, "输出恰好 w*h 个 u32");
        assert_eq!(out, vec![table[0], table[255], table[128]]);
        assert_eq!(out[0], 0);
        assert_eq!(out[1], 0xFFFF_FFFF);
        assert_eq!(out[2], 0x8080_8080);

        // 短数据按 0 覆盖补齐，长数据忽略，长度仍恒为 w*h。
        let short = shade(&mask_of(2, 1, vec![9]), &table);
        assert_eq!(short, vec![table[9], table[0]]);
        let long = shade(&mask_of(1, 1, vec![9, 7]), &table);
        assert_eq!(long, vec![table[9]]);
        assert!(shade(&mask_of(0, 0, vec![]), &table).is_empty());
    }

    #[test]
    fn 缓存命中未命中计数与清空() {
        let mut cache = MaskCache::new();
        assert_eq!(cache.max_entries(), MaskCache::DEFAULT_MAX_ENTRIES);
        assert_eq!(MaskCache::DEFAULT_MAX_ENTRIES, 4096);
        let key = GlyphKey::new(1, 9, 13.0, 1.0, 0, 0);

        assert!(cache.get(&key).is_none());
        assert_eq!(cache.stats(), (0, 0, 1), "首次查是未命中");
        let stored = cache.insert(key, mask_of(1, 1, vec![128]));
        assert_eq!(stored.a, vec![128]);
        assert_eq!(cache.len(), 1);

        assert!(cache.get(&key).is_some());
        assert!(cache.get(&key).is_some());
        assert_eq!(cache.stats(), (1, 2, 1));

        // 同键重复插入是替换，不涨条数、也不触发淘汰。
        cache.insert(key, mask_of(2, 2, vec![1, 2, 3, 4]));
        assert_eq!(cache.len(), 1);

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.stats(), (0, 0, 0), "clear 重置计数");
    }

    #[test]
    fn 超上限先清一半且长度永远不超上限() {
        let mut cache = MaskCache::with_max_entries(4);
        for i in 0..16u16 {
            cache.insert(GlyphKey::new(1, i, 16.0, 1.0, 0, 0), mask_of(1, 1, vec![i as u8]));
            assert!(cache.len() <= 4, "第 {i} 次插入后 len={} > 4", cache.len());
        }
        // 最后插入的一定在（淘汰发生在插入之前）。
        assert!(
            cache.get(&GlyphKey::new(1, 15, 16.0, 1.0, 0, 0)).is_some(),
            "刚插入的字形应命中"
        );
        // 极端上限 1 也不会超。
        let mut tiny = MaskCache::with_max_entries(1);
        tiny.insert(GlyphKey::new(1, 1, 16.0, 1.0, 0, 0), mask_of(1, 1, vec![1]));
        tiny.insert(GlyphKey::new(1, 2, 16.0, 1.0, 0, 0), mask_of(1, 1, vec![2]));
        assert_eq!(tiny.len(), 1);
        assert!(tiny.get(&GlyphKey::new(1, 2, 16.0, 1.0, 0, 0)).is_some());
    }

    #[test]
    fn blit越界裁剪只写有效区且不panic() {
        // 4×3，落点 (3,2) 的 2×2 掩码：只有源 (0,0) 落在 dst 内。
        let mut dst = vec![0xDEAD_BEEFu32; 12];
        let placed = Placed { mask: mask_of(2, 2, vec![10, 20, 30, 40]), x: 3, y: 2 };
        blit_into(&mut dst, 4, &placed);
        assert_eq!(dst[2 * 4 + 3], 10);
        assert_eq!(dst.iter().filter(|&&p| p == 0xDEAD_BEEF).count(), 11, "只写一个像素");

        // 完全在左/右外：不 panic，一个字节也不写。
        let outside = |x, y| Placed { mask: mask_of(2, 2, vec![1, 2, 3, 4]), x, y };
        blit_into(&mut dst, 4, &outside(-100, -100));
        blit_into(&mut dst, 4, &outside(100, 100));
        blit_into(&mut dst, 4, &outside(i32::MIN, i32::MIN));
        blit_into(&mut dst, 4, &outside(i32::MAX, i32::MAX));
        blit_into(&mut dst, 0, &placed);
        assert_eq!(dst.iter().filter(|&&p| p == 0xDEAD_BEEF).count(), 11);

        // 左/上负向半出界：按源坐标裁剪，映射正确。
        let mut dst = vec![0u32; 4];
        blit_into(&mut dst, 2, &Placed { mask: mask_of(2, 2, vec![1, 2, 3, 4]), x: -1, y: 0 });
        assert_eq!(dst, vec![2, 0, 4, 0], "源 (1,0)→dst(0,0)、源(1,1)→dst(0,1)");
    }
}
