# Rune（anomalyco/rune）字体渲染实现研读笔记

面向 `F:\mini-card`（Windows 原生桌面小组件、1× 设备像素、GDI/D2D 绘制、DirectWrite 排版 + 逐字形 A8 栅格）的技术取舍参考。

- 仓库：<https://github.com/anomalyco/rune>，本地只读克隆 `E:\tmp\rune-ref`
- 版本：`HEAD = 911928585b8b335eb7442c0651a5ed08cf6191f2`（分支 `dev`，shallow + blob:none）
- 研读方式：sparse-checkout `crates/rune-text`、`crates/rune-render`、`crates/rune-paint`、`crates/rune/src/{text,runtime/paint/content/text,...}`、`research`、`docs`；个别文件用 `git show HEAD:<path>` 直读（已注明）
- **没有**在 Windows 上编译或运行 Rune，所有运行期行为结论都来自代码与注释，未做像素级复现

## 证据等级约定

| 标记 | 含义 |
|---|---|
| 【码】 | 代码直接证明：函数体/常量/调用参数可读出该结论 |
| 【注】 | 源码注释或 `research/` 文档陈述，代码未逐条反证（作者意图，可能与实际行为有偏差） |
| 【推】 | 由代码上下文推断，链路中间有一步未直接读到 |
| 【未验】 | 没有读到实现或无法从静态代码判定 |

---

## 0. 先纠正一个前提（重要）

本任务的假设是"Rune 用 DirectWrite 的 ClearType/灰度 AA 拿覆盖率"。**代码不支持这个假设**：在 Windows 上 Rune 的**默认**路径是自己从 outline 算覆盖率（Windfoil），DirectWrite 只是可选的一条兼容路径。

```rust
// crates/rune-text/src/raster/coretext_match.rs:75-82
impl Default for FontSmoothing {
    fn default() -> Self {
        match FontSmoothing::classic() {
            FontSmoothing::On => FontSmoothing::On,
            _ => FontSmoothing::WindfoilChromium,
        }
    }
}
```

`classic()` 在 Windows 上返回 `DirectWrite`（`coretext_match.rs:109-122`），所以默认落到 `WindfoilChromium`。`TextSystem` 构造时直接用这个默认值：

```rust
// crates/rune-text/src/system/fonts.rs:292-293
smoothing: FontSmoothing::default(),
requested: FontSmoothing::default(),
```

`FontSmoothing` 共 10 个变体（`coretext_match.rs:18-73`），可归纳成 4 类实现：

| 类别 | 变体 | 覆盖率来源 |
|---|---|---|
| GPU 轮廓积分 | `Windfoil`(默认 macOS)、`WindfoilChromium`(默认其它平台)、`Slug`、`HintedGpu`、`Hinted`、`WindfoilRgb` | skrifa 取 outline → Windfoil 盒式滤波/ray 积分 |
| CoreGraphics 算术 | `On`、`Off` | 自己的 CPU 栅格（zeno 轮廓 + CoreGraphics 膨胀/autohint） |
| DirectWrite | `DirectWrite`、`ClearType` | `IDWriteGlyphRunAnalysis` 的 `CLEARTYPE_3x1` |
| 合成加粗 | （叠加在上面之上） | zeno stroke+fill |

对 mini-card 最有价值的其实是**第 3 类**（因为 mini-card 已经在用 DirectWrite + A8），而它恰好是 Rune 的默认路径**之外**的那条。下文 A/B/C/D 会同时给两条路径，并明确指出差异。

---

## A. 覆盖率（coverage）

### A1. 两条来源路径与切换时机

**路径 1：Windfoil（默认，从 outline 自算）**

- 轮廓抽取：`skrifa`，`FontRef::outline_glyphs()`，见 `outline.rs:135-154`（`extract`）。
- 轮廓被编译成"按 y 分带的 xy-单调二次段记录"，一次记录服务所有 dilation 半径：

```rust
// crates/rune-text/src/outline/build.rs:1-8
//! xy-monotone pieces, CoreText's dilation pieces and bevel connectors, filed into row bands.
//! ...
//! Dilation is CoreGraphics' (see `text/macos/smoothing.rs`): every monotone piece
//! moves by the signs of its direction, sides ±r, tops +2r, bottoms not at all, and straight
//! bevels join the moved pieces. The moves are a code per piece, so one record serves every
//! radius and the shader applies `r` per pixel.
```

- 覆盖率有两个等价实现，**必须逐位一致**：
  - GPU：`crates/rune-render/src/shaders/outline.wgsl`（在 uber shader 里，`KIND_GLYPH` 且 `radii.w>0` 时走 `outline_glyph`，`outline.wgsl:273-289`）
  - CPU：`crates/rune-text/src/outline/cover.rs:1-3` 明写 "outline.wgsl's coverage on the CPU, line for line in f32"。
- 用哪一条由 `AtlasBacking` / `outline::Support` 决定：GPU 可用就 `atlas.reserve` 排队让 GPU 填掩码，否则 CPU 自己 `fill_mask`（`windfoil.rs:221-240`）。

**路径 2：DirectWrite（opt-in）**

只有显式把 `FontSmoothing` 设成 `DirectWrite`/`ClearType` 才走：

```rust
// crates/rune-text/src/system/pipelines.rs:68-72
pub fn direct_write(&mut self) -> bool {
    matches!(self.smoothing, FontSmoothing::DirectWrite | FontSmoothing::ClearType) && self.windows.available()
}
```

`available()` 需要 `IDWriteFactory6`（Win10 1803+）建厂成功（`raster/windows.rs:38-45`、`direct_write.rs:79-91`）。

**路径 3：CoreGraphics CPU 栅格（兜底）**

`FontSmoothing::On`/`Off` 直接用 `apple.rasterize`（`glyph_emit.rs:377-381`）；同时当 Windfoil 画不了某个字形（彩色字体、outline store 满）时，`push_glyph` 也会落到 `apple.rasterize`——即使当前默认模式是 WindfoilChromium：

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:342-381（节选）
if windfoil {
    self.note_mask_font(face);
    if let Some(placed) = self.windfoil_mask(key, face, coords, font_size, ink, [subpx, subpy]) {
        return landed(placed, out);
    }
}
...
let placed = match placed {
    Some(p) => p,
    None if face.bold => { /* synthetic_bold::mask(...) */ }
    None => self.apple.rasterize(&mut self.atlas, macos::smoothing::Job { .. }),
};
```

> 结论（【码】）：**默认 Windows 下不调用 DirectWrite**。DirectWrite 是"Chromium on Windows 复刻模式"，不是主路径；主路径是 GPU 轮廓积分 + CPU 等价实现。

### A2. 覆盖率是 A8 还是 float？gamma/contrast 在哪

**DirectWrite 路径**：DirectWrite 输出 u8，三次平均成 A8，再查一张 u8→u8 的 LUT。

```rust
// crates/rune-text/src/raster/windows/direct_write.rs:126-153（节选）
self.scratch.resize((w * h * 3) as usize, 0);
if w > 0 && h > 0 {
    a.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &bounds, &mut self.scratch)?;
}
// Skia's A8 from LCD (`RGBToA8`): each pixel's three subpixel coverages, averaged.
if !job.lcd {
    for i in 0..(w * h) as usize {
        let rgb = &self.scratch[i * 3..i * 3 + 3];
        self.scratch[i] = ((rgb[0] as u32 + rgb[1] as u32 + rgb[2] as u32) / 3) as u8;
    }
    self.scratch.truncate((w * h) as usize);
} else if job.bgr {
    crate::raster::subpixel::swap_lcd_bgr(&mut self.scratch);
}
...
let table = self.tables[job.lum as usize & 7].get_or_insert_with(|| Box::new(skia_gamma::table(job.lum)));
for c in &mut self.scratch {
    *c = table[*c as usize];
}
```

注意即使**不开** subpixel（`lcd=false`），用的也是 `DWRITE_TEXTURE_CLEARTYPE_3x1` 再平均，而不是 DirectWrite 自己的灰度 AA。注释给了理由：

```rust
// crates/rune-text/src/raster/windows/direct_write.rs:1-7
//! DirectWrite rasterising glyphs as Chromium's Skia asks it to (`SkScalerContext_DW`): the
//! rendering mode its `gasp` rules pick, grid fitting on (Chromium's hinting is "medium"),
//! and the pen's x phase in the glyph's transform. Coverage is ClearType's three subpixels
//! averaged, Skia's A8 from LCD (`kGenA8FromLCD_Flag`): what Chromium draws with ClearType on
//! wherever it can't draw subpixel text. DirectWrite's own grayscale has 17 levels, and Skia's
//! gamma lifts its faintest into dots above and below round letters.
```

"DirectWrite 灰度只有 17 级"是【注】（注释断言，未在本仓库验证），但它解释了为什么要绕 CLEARTYPE_3x1。

**Windfoil 路径**：覆盖率全程 **f32 [0,1]**，只在写进 atlas 时量化一次。

```rust
// crates/rune-text/src/outline/fill.rs:520-527
/// A texel's level: its coverage rounded to the R8 target's, ties to even.
#[inline(always)]
fn byte(acc: f32, hw: f32) -> u8 {
    // Adding and taking away 2^23 rounds a value in 0..=255 to an integer, ties to even, in the
    // default rounding mode: `round_ties_even` without a call on CPUs before SSE4.1.
    const SHIFT: f32 = 8_388_608.0;
    (((acc.abs() / (4.0 * hw * hw)).min(1.0) * 255.0 + SHIFT) - SHIFT) as u8
}
```

GPU 填掩码时也自己做同样的舍入，避免厂商 float→unorm 差异：

```wgsl
// crates/rune-render/src/shaders/shader.wgsl:795-802
if (i.params.w < 0.0) {
    // An atlas fill (render/fill.rs): the coverage rounded to the R8 target's levels here,
    // ties to even, so the target stores it exactly. A GPU's own float-to-unorm rounding
    // differs between vendors; this is the rounding the CPU's fill uses (fill_texel).
    col = vec4<f32>(round(cov * 255.0) / 255.0);
} else {
    col = i.fill * pow(cov, i.params.w);
}
```

**gamma / contrast / 线性化——两套完全不同的机制：**

（a）DirectWrite：`SkMaskGamma` 的 256 项 LUT，按"文字亮度桶"选表。

```rust
// crates/rune-text/src/raster/windows/skia_gamma.rs:10-38（节选）
/// The luminance bucket (0–7) of text drawn in `c`, as Skia picks a grayscale mask's table:
/// Rec. 709 luma of the 8-bit sRGB colour, top three bits. Alpha plays no part.
pub(crate) fn bucket(c: Color) -> u8 {
    let byte = |v: f32| (srgb_encode(v.clamp(0.0, 1.0)) * 255.0).round() as u32;
    let lum = (byte(c.r) * 54 + byte(c.g) * 183 + byte(c.b) * 19) >> 8;
    (lum >> 5) as u8
}

/// The coverage table of luminance `bucket` (`SkTMaskGamma_build_correcting_lut`).
pub(crate) fn table(bucket: u8) -> [u8; 256] {
    let src = scale255(bucket) as f32 / 255.0;
    let dst = 1.0 - src;
    let (lin_src, lin_dst) = (srgb_decode(src), srgb_decode(dst));
    // The contrast tapers to nothing as the text approaches white.
    let contrast = CONTRAST * lin_dst;
    std::array::from_fn(|i| {
        let raw = i as f32 / 255.0;
        let a = raw + (1.0 - raw) * contrast * raw;
        let v = if (src - dst).abs() < 1.0 / 256.0 {
            a
        } else {
            // The colour a linear blend over the guessed background would show, undone through
            // the encoded blend the GPU does.
            let out = srgb_encode(lin_src * a + (1.0 - a) * lin_dst);
            (out - dst) / (src - dst)
        };
        (255.0 * v + 0.5).floor().clamp(0.0, 255.0) as u8
    })
}
```

输入输出：**输入 u8 coverage（0..255），输出 u8 coverage（0..255）**，`CONTRAST = 1.0`（`skia_gamma.rs:8`）。表里有 `srgb_decode`/`srgb_encode`，即内部走线性光，但**输出仍是编码空间的 coverage**，混合也在编码空间做（见 B）。`scale255` 把 3 bit 桶按位重复扩成 8 bit（`skia_gamma.rs:40-44`）。

（b）轮廓模式：不查表，在 draw 时把 coverage 求幂，指数按亮度插值。

```rust
// crates/rune-text/src/raster/coretext_match.rs:304-312
/// Coverage exponents for black and for white text with font smoothing off ...
const WINDOWS_GAMMA: [f32; 2] = [1.12, 0.45];
/// On Linux and ChromeOS Chromium builds Skia with `SK_GAMMA_EXPONENT=1.2` and
/// `SK_GAMMA_CONTRAST=0.2`: ...
const LINUX_GAMMA: [f32; 2] = [1.02, 0.83];
```

```rust
// crates/rune-text/src/raster/coretext_match.rs:357-372（节选）
pub(crate) fn coverage_exponent(mode: FontSmoothing, fill: [f32; 4], apple: bool, windows: bool) -> f32 {
    // DirectWrite masks already carry Skia's gamma for their text's luminance.
    let direct_write = matches!(mode, FontSmoothing::DirectWrite | FontSmoothing::ClearType) && windows;
    let chromium = mode.look().is_some_and(|l| !l.macos_weight);
    if (apple && !chromium) || direct_write || matches!(mode, FontSmoothing::On | FontSmoothing::Windfoil) || fill[3] <= 0.0 {
        return 1.0;
    }
    let [black, white] = if windows || apple { WINDOWS_GAMMA } else { LINUX_GAMMA };
    let luma = ((0.2126 * fill[0] + 0.7152 * fill[1] + 0.0722 * fill[2]) / fill[3]).clamp(0.0, 1.0);
    let line = black + (white - black) * luma;
    if windows { line + windows_correction(luma * 255.0) } else { line }
}
```

指数最终写进 instance 的 `params[3]`，由 shader 的 `pow(cov, i.params.w)` 使用（`crates/rune/src/runtime/paint/content/text/glyphs.rs:358`、`helpers.rs:338`）。

Windows 还叠了一条分段修正，把"Skia 的 8 张表不是直线"这件事拟合回来：

```rust
// crates/rune-text/src/raster/coretext_match.rs:384-387
const WINDOWS_CORRECTION: [(f32, f32); 9] = [
    (22.5, 0.0), (48.0, 0.143), (80.0, 0.148), (92.0, 0.177), (112.0, 0.107), (127.5, 0.0), (128.5, 0.0),
    (144.0, 0.078), (173.5, 0.0),
];
```

> 【码】DirectWrite 路径有 LUT + 亮度桶；轮廓路径用 `pow` 指数 + 同一套亮度键。两条路径**都会**按文字颜色改变覆盖率的"视觉重量"，方向相反：深色文字变轻、浅色文字变重。

### A3. 亚像素定位：1/4 px 相位怎么进 coverage，是否进 key

相位吸附在这里（Skia 的"最近 1/4 px"）：

```rust
// crates/rune-text/src/raster/windows.rs:19-26
/// Skia's pen x for a glyph at `x` device px: a quarter-pixel phase, the nearest quarter
/// (`SkGlyphPositionRoundingSpec`), as whole pixel and phase in sixtieths.
pub(crate) fn glyph_x(x: f32) -> (f32, u8) {
    // Parley's pens are whole 1/256 px; snapping drops the f32 noise of summing advances.
    let q = (((x * 256.0).round() / 256.0 + 0.125) * 4.0).floor();
    let fx = (q / 4.0).floor();
    (fx, ((q - fx * 4.0) * 15.0) as u8)
}
```

`+0.125` 后向下取整 = 四舍五入到 1/4；返回 `(整像素, 相位)`，相位单位是 **1/60 px 的整数倍 0/15/30/45**（60 与 CoreGraphics 的 1/5、1/4、1/3、1/2 步长对齐，见 `coretext_match.rs:277-302`）。

相位如何影响 coverage：
1. DirectWrite 把它放进字形变换矩阵的 `dx`，即"栅格化时字形就在这个亚像素位置"：

```rust
// crates/rune-text/src/raster/windows/direct_write.rs:110-115（节选）
let lean = (job.skew as f32).to_radians().tan();
let transform = DWRITE_MATRIX { m11: 1.0, m12: 0.0, m21: -lean, m22: 1.0, dx: job.phase_x, dy: job.shift_y };
let made = unsafe {
    let analysis = self.factory2.CreateGlyphRunAnalysis(&run, Some(&transform), mode, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE, 0.0, 0.0);
```

2. 掩码的整像素原点 `fx` 进 quad：`fx + a.left`（`glyph_emit.rs:518-530`），所以 quad 永远整像素，亚像素信息全在掩码像素值里。

**相位进不进 atlas key：进。** key 里 `subpx: 6 bit`（0..63，1/60 px）、`subpy: 2 bit`（0..3，1/4 px，glide 用）：

```rust
// crates/rune-text/src/atlas.rs:32-41
/// 32-byte packed glyph atlas key (`4 × u64` FxHash): `font`, `coords`, `size|dilation`,
/// and `meta` (`glyph:24 | index:16 | subpx:6 | subpy:2 | apple:8 | skew:6 | bold:1 | color:1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GlyphKey {
    pub(super) font: u64,
    pub(super) coords: u64,
    pub(super) size: u32,
    pub(super) dilation: u32,
    meta: u64,
}
```

一份字形的相位组合是有限的：x 方向 4 相（整像素 + 0/15/30/45）、y 方向 4 相（glide），最坏 16 个掩码/字形/尺寸。`place()` 明确说了"每个轴最多 visit `GLIDE_PHASES` 个相位"（`glyph_emit.rs:491-506`）。

Windfoil 侧：`pen_phase` 在"整像素笔"（TrueType hinted 或 `whole_pens` 模式）时把相位折成 0 或整像素 nudge；否则用 `subpx/60` 的连续相位给 GPU 直接积分（`windfoil.rs:690-695`）。

> 对 mini-card 的含义（【推】）：1× 下 GDI/D2D 的 `GlyphRun` 本来就把亚像素位置带进 ClearType 的相位，你已经有"每相位一个掩码"的等价物；真正要抄的是**相位只吸附到 1/4 px 而不是 1/16 或 1/64**——更多相位只会让 atlas 条目按 4 倍膨胀，视觉收益在 1× 已饱和。

---

## B. 混合（blending）

### B1. straight 还是 premultiplied？公式

**premultiplied**，且默认在**编码 sRGB 空间**里混合。

```rust
// crates/rune-paint/src/instance.rs:59-68（节选）
/// Which fields of an [`Instance`] carry premultiplied colour or opacity and therefore scale
/// ...
/// `Instance::fill` holds premultiplied colour or opacity (`fill[3]`).
```

```rust
// crates/rune-render/src/blend.rs:4-14
const PREMUL_ALPHA_OVER: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
    operation: wgpu::BlendOperation::Add,
};

/// Fixed-function [`wgpu::BlendState`] preset for a premultiplied [`BlendMode`].
pub fn blend_mode_state(mode: BlendMode) -> wgpu::BlendState {
    match mode {
        BlendMode::Normal => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
```

shader 端（默认 uber 片元）：

```wgsl
// crates/rune-render/src/shaders/shader.wgsl:778-813（节选）
    } else {
        let rotated = i.params.x != 0.0;
        var cov: f32;
        if i.uv.z > 0.0 || rotated {
            ...
        } else {
            let texel = vec2<i32>(i.uv.xy + floor(screen - i.rect.xy));
            cov = textureLoad(atlas, texel, 0).r;
        }
        if (i.params.w < 0.0) {
            col = vec4<f32>(round(cov * 255.0) / 255.0);
        } else {
            col = i.fill * pow(cov, i.params.w);
        }
    }
    let source = col * clip_alpha_stops(screen, i.clip, i.fade, g.flags.zw);
```

所以合成公式是（`fill` 已是预乘色，`a = fill.a * cov^e`）：

```
src  = premul(fill) * cov^e          // RGB 与 Alpha 同乘
dst' = src + dst * (1 - a)           // One / OneMinusSrcAlpha
```

即 `dst*(1-a) + src` 的预乘形式；**不是** straight alpha 的 `src*a + dst*(1-a)`（两者数值等价的前提是 src 已预乘）。

空间：编码 sRGB（gamma 空间），因为实例色就是空间内预乘：

```rust
// crates/rune/src/runtime/paint/blend.rs:290-293
pub(in crate::runtime) fn premul(c: Color, opacity: f32, srgb: bool) -> [f32; 4] {
    if srgb { c.premul_srgb(opacity) } else { c.premul(opacity) }
}
```

默认 `srgb_blend: true`（`crates/rune/src/app/config.rs:158`，经 `git show` 读），文档也确认 Windows 默认编码空间混合：

```rust
// crates/rune-text/src/raster/coretext_match.rs:14-15
//! ... Windows blend in sRGB-encoded space,
//! as CoreGraphics does, unless the app sets `App::srgb_blend`.
```

另有一条"直接字节表面（CPU/8bit 目标）"的舍入分支，把最终 source 舍到 8 bit，避免 GPU 侧 unorm 舍入差异：

```wgsl
// crates/rune-render/src/shaders/shader.wgsl:804-813
let source = col * clip_alpha_stops(screen, i.clip, i.fade, g.flags.zw);
// On a direct byte surface cpu_boot::blend converts the source *after* mask gamma,
// colour, shape coverage and clipping. The mask texel itself isn't the blend source.
let flat_fill = kind == 0.0 && i.params.x == 0.0 && i.fill.a > 0.0 && i.fill.a < 1.0;
let gray_mask = kind == 2.0 && i.radii.w == 0.0 && i.radii.x == 0.0 && i.params.x == 0.0 && i.uv.z == 0.0 && i.params.w >= 0.0;
if (g.flags.y > 0.5 && projection.z == 0.0 && (flat_fill || gray_mask)) {
    return round(clamp(source, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0) / 255.0;
}
return source;
```

### B2. dual-source blending（Lcd 变体）

**有。** 并且是"按通道覆盖率"的唯一实现方式（因为固定管线只能对一个 alpha 做 1-SrcAlpha）。

```rust
// crates/rune-render/src/variant.rs:45-67（节选）
pub const DUAL_ENTRY: &str = r#"
struct DualOut {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) blend: vec4<f32>,
}

// Windfoil's fragment, with each colour channel blended by its own coverage where the glyph
// drawn set one (`lcd_cov`): subpixel text. Everything else blends as premultiplied alpha.
@fragment
fn fs(i: Out) -> DualOut {
    let c = fs_premul(i);
    if (lcd_cov.w == 0.0) {
        return DualOut(c, vec4<f32>(c.a));
    }
    let e = i.params.w;
    let mean = pow((lcd_cov.x + lcd_cov.y + lcd_cov.z) / 3.0, e);
    if (mean < 1.0e-5) {
        return DualOut(vec4<f32>(0.0), vec4<f32>(0.0));
    }
    let k = pow(lcd_cov.xyz, vec3<f32>(e)) / mean;
    return DualOut(vec4<f32>(c.rgb * k, c.a), vec4<f32>(c.a * k, c.a));
}
"#;
```

混合状态：

```rust
// crates/rune-render/src/variant/lcd.rs:174-180
fn lcd_pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, format: wgpu::TextureFormat, vertex_entry: &'static str, shader: &dxbc::Shaders) -> wgpu::RenderPipeline {
    let blend = wgpu::BlendState {
        color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrc1, operation: wgpu::BlendOperation::Add },
        alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
    };
    Renderer::pipeline_with(device, layout, shader, format, vertex_entry, "uber subpixel", blend)
}
```

注意 `k` 是**归一化**的：`k = pow(cov_i, e) / mean(pow(cov, e))`，颜色用 `c.rgb * k`、混合用 `c.a * k`，alpha 通道仍用 `c.a`。这样三通道的"总量"等于平均覆盖率，不会因为分通道而整体变亮/变暗。

**什么时候开：**
- 请求的 `FontSmoothing` 是 subpixel 模式（`WindfoilRgb` 或 `ClearType`），且
- 设备支持 `DUAL_SOURCE_BLENDING`，且
- 渲染器是 Windfoil（有 outline 支持），且
- 目标是窗口本体（`lcd_frame`），不是 layer、不是离屏缩放重绘。

```rust
// crates/rune-render/src/scaled.rs:200-201
/// When `scaled.grayscale_text` is true (all offscreen scaled repaints), disables dual-source
/// LCD blending (`lcd_frame = false`) so tilted 3D-plane and off-window textures render crisp
```

**代价：**
1. 多一条 pipeline（`Lcd` 状态机：`Unbuilt`/`Building`/`Built`/`Refused`），见 `variant/lcd.rs:10-19`。
2. Windows 有预编译 DXBC 就直接用；没有匹配的就得现场编，注释给了量级：

```rust
// crates/rune-render/src/variant/lcd.rs:11-18（节选）
    /// No shipped bytecode takes it here, so its WGSL compiles on a thread of its own (FXC takes
    /// about a minute for it on a Windows laptop) and subpixel text draws grayscale meanwhile.
```

3. 编译期间先画灰度（`drawn(lcd_ok)` 把 `WindfoilRgb`→`WindfoilChromium`，`ClearType`→`DirectWrite`，`coretext_match.rs:226-234`），即"同一屏幕文字重量会跳变一次"。

> mini-card 提示（【推】）：D2D 的 `DrawGlyphRun` 原生支持 ClearType 三通道混合，不需要 dual-source 这套绕路；Rune 付出这条复杂度是为了在只支持单源混合的 wgpu/DX12 管线上复刻 ClearType。

### B3. 颜色字（emoji）与单色字

**两条完全独立的路径。**

- 单色：A8 图集 + `KIND_GLYPH` + `fill` 着色。
- 彩色：COLR/CBDT/sbix 解析成 RGBA 像素，进 image atlas，用 `KIND_IMAGE` 画。

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:324-340（节选）
// COLR v1 / v0 first, then embedded colour bitmaps (`sbix` / `CBDT`), and last
// an embedded `sbix` image only the platform's text system decodes (iOS's `emjc` emoji).
let color_image = if has_colr {
    crate::raster::colr::rasterize(&font_ref, glyph, font_size, coords)
} else {
    None
}.or_else(|| { has_bitmap.then(|| crate::raster::bitmap::rasterize_color(&font_ref, glyph, font_size)).flatten() })
 .or_else(|| { has_bitmap.then(|| crate::raster::color_glyph::platform(&mut self.color_faces, font, &font_ref, glyph, font_size)).flatten() });
```

```rust
// crates/rune/src/runtime/paint/helpers.rs:333-351（节选）
/// A text glyph's instance: alpha-atlas coverage tinted by `fill`, or a colour glyph's image
/// at `fill`'s alpha. None when the image atlas can't place it.
pub(in crate::runtime) fn glyph_or_image(q: &GlyphQuad, text: &TextSystem, images: &mut crate::pixels::ImageAtlas, fill: [f32; 4], clip: [f32; 4], fade: [f32; 4]) -> Option<Instance> {
    if q.color == 0 {
        let mut g = glyph(q, fill, clip, fade);
        g.params[3] = text.coverage_exponent(fill);
        return Some(g);
    }
    let image = images.place(text.color_glyph_opt(q.color)?, [q.rect[2], q.rect[3]])?;
    Some(Instance {
        rect: q.rect,
        ...
        params: [image.page as f32, KIND_IMAGE, placed_image_flags(&image) as f32, 1.0],
```

彩色字的额外规则：**忽略加粗和斜体、落在整像素**（`glyph_emit.rs:289` 注释 "Colour glyphs sit on whole pixels and ignore emboldening and obliques"，key 用 `key.for_color()` 把 dilation 清 0）。

---

## C. 字重（weight）

### C1. 有没有合成加粗，怎么合成

**有**，是 Skia/Blink 的 "fake bold"：同一路径既 fill 又 stroke。

```rust
// crates/rune-text/src/raster/synthetic_bold.rs:1-19（节选）
//! Synthetic bold, as Chromium's Skia draws it for text asking for bold of a face that has none
//! (SimSun, MS Gothic): the glyph's outline filled and stroked at once, the stroke
//! `size × [1/24 at 9 px … 1/32 at 36 px]` wide (`SkScalerContext::MakeRecAndEffects`,
//! `kStdFakeBoldInterpKeys`), so it grows by half that on every side with mitred joins, and Blink
//! widens each advance by a pixel ([`ADVANCE`]). ...
```

```rust
// crates/rune-text/src/raster/synthetic_bold.rs:49-54
/// The stroke Skia adds round a glyph `ppem` device px tall (`SkScalarInterpFunc` over
/// 9 → 1/24 and 36 → 1/32, held past either end).
pub(crate) fn stroke(ppem: f32) -> f32 {
    let t = ((ppem - 9.0) / (36.0 - 9.0)).clamp(0.0, 1.0);
    ppem * (1.0 / 24.0 + t * (1.0 / 32.0 - 1.0 / 24.0))
}
```

```rust
// crates/rune-text/src/raster/synthetic_bold.rs:94-109（节选）
let mut style = Stroke::new(stroke(ppem));
style.join(Join::Miter).miter_limit(4.0);
let (mut out, at) = Mask::new(&path[..]).style(style).format(Format::Alpha).origin(Origin::BottomLeft).render();
// Stroke and fill: the fill's coverage joins the stroke's, inside its bounds.
let (fill, f) = Mask::new(&path[..]).format(Format::Alpha).origin(Origin::BottomLeft).render();
...
*o = (*o).max(fill[(row * f.width as i32 + col) as usize]);
```

**两条路径的差别（关键）：**
- DirectWrite 路径：先试 `windows.rasterize`，但**加粗字形直接跳过 DirectWrite**（`direct_write && !face.bold`），改用上面的 zeno stroke+fill，然后把结果过 Skia gamma 表（`glyph_emit.rs:352-376`）。原因【推】：DirectWrite 的 `DWRITE_FONT_SIMULATIONS_NONE`（`direct_write.rs:178`）不帮它做 fake bold，得自己来。
- Windfoil 路径：不 stroke，而是把 **dilation 半径**加大 `stroke(ppem)/2`，等价于四周各膨胀一半：

```rust
// crates/rune-text/src/raster/windfoil.rs:143-146
let weight = if self.smoothing != FontSmoothing::Windfoil { 1.0 } else if tt_hinted { CJK_WEIGHT } else { outline::TEXT_WEIGHT };
// Synthetic bold grows the outline by half Skia's stroke on every side (`synthetic_bold`).
let bold = if face.bold { f64::from(synthetic_bold::stroke(ppem)) / 2.0 } else { 0.0 };
let radius = self.apple.radius(ink, ppem) * weight + bold;
```

另外 advance 加宽 1 CSS px（`synthetic_bold::ADVANCE = 1.0`，`synthetic_bold.rs:17-19`），在 shape 阶段以 `letter_spacing` 形式注入（`layout/shape.rs:637`）。

### C2. "bold flags" / dilation 是否进 key，单位与取值

**进 key**：`meta` 里有 `bold: 1 bit`（`atlas.rs:32-33`，构造见 `atlas/fill.rs:412-425`）。注意 `dilation` **同时**承担两种含义：

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:263-275（节选）
let key = GlyphKey::new(
    font.data.id(),
    font.index,
    glyph,
    font_size.to_bits(),
    face.coords_key,
    subpx,
    subpy,
    if direct_write { gamma as u32 } else { (radius as f32).to_bits() },
    self.glyph_key_tag(direct_write),
    skew,
    face.bold,
);
```

- DirectWrite 模式：`dilation` 字段放的是**亮度桶**（0..7），因为掩码已经内含 gamma，不需要半径。
- 轮廓模式：放的是 `radius` 的 **f32 位数**（`to_bits`），单位是 **device px（rest px）**，见 `outline.rs:59-60` "The dilation radius, rest px."

半径的取值来自 CoreText 拟合曲线，按"线性亮度四分桶"分档：

```rust
// crates/rune-text/src/raster/macos/smoothing.rs:371-386
/// The bucket (q × 4) of a linear-sRGB colour: Rec. 709 luminance rounded to quarters, half
/// away from zero. Alpha and the background play no part.
pub(crate) fn luminance_bucket([r, g, b]: [f64; 3]) -> u8 {
    let y = b.mul_add(0.0722, r.mul_add(0.2126, g * 0.7152));
    (y * 4.0).round().clamp(0.0, 4.0) as u8
}

pub(crate) fn color_bucket(c: Color) -> u8 {
    luminance_bucket([c.r, c.g, c.b].map(f64::from))
}

/// `min(ppem · (0.0058 + 0.01 q), 0.3f)`: a radius, not total growth. ...
pub(crate) fn radius_for_bucket(ppem: f64, bucket: u8) -> f64 {
    ((bucket.min(4) as f64 * 0.25).mul_add(0.010000000000000002, 0.0058) * ppem).min(0.3f32 as f64)
}
```

即：`radius ≈ ppem × (0.0058 … 0.0158)`，**上限 0.3 px**。在 13ppem 下约 0.075–0.2 px，是"半个像素级"的极轻膨胀。

**但默认模式下它是 0**：只有 `On`/`Windfoil` 才打开膨胀（`ApplePipeline::SMOOTHED`），`WindfoilChromium` 走 `UNSMOOTHED`：

```rust
// crates/rune-text/src/raster/coretext_match.rs:185-191
pub(crate) fn pipeline_with_user_smoothing(self, user_smoothing_allowed: bool) -> ApplePipeline {
    match self {
        FontSmoothing::On if !user_smoothing_allowed => ApplePipeline::UNSMOOTHED,
        FontSmoothing::On | FontSmoothing::Windfoil => ApplePipeline::SMOOTHED,
        _ => ApplePipeline::UNSMOOTHED,
    }
}
```

而 `radius()` 在 `dilate == false` 时直接返回 0（`macos/smoothing.rs:224-228`）。`TEXT_WEIGHT = 0.93` 只在 Windfoil 上生效：

```rust
// crates/rune-text/src/outline.rs:106-110
/// The text weight of `FontSmoothing::Windfoil`: CoreText's dilation radius times this. CoreText
/// flattens curves into chords before its coverage, which takes ink off every curve; Windfoil
/// integrates the curves exactly, so the same radius draws heavier: 0.93 puts its ink within 1% of
/// CoreText's for Inter at 1x, 1.5x and 2x, light and dark (`examples/text_gpu.rs`).
pub(crate) const TEXT_WEIGHT: f64 = 0.93;
```

> 【码】默认（WindfoilChromium）**没有**轮廓膨胀，weight 完全由字体本身的字面 + CSS 选面 + 合成加粗决定。这是 Rune 与 "macOS 观感" 的分界：`FontSmoothing::Windfoil` 才是"CoreText 重量"，需要粗一点就用它（代价：掩码按半径分叉，缓存条目变多）。

### C3. 没有可变字重时 500/600 怎么处理

三层机制，顺序如下：

1. **CSS 匹配（Parley/fontique）**：>500 先往重找。作者明确说了这与 Chromium 的差异，并用 `FaceWeights`（`@font-face` 的 `font-weight` range）让 app 自带字体可以声明"这一面答 100–599"：

```rust
// crates/rune-text/src/fonts/face_weights.rs:1-5
//! The weights each of an app's own faces answers, as a stylesheet's `@font-face` declares them
//! with a `font-weight` range. Without a declaration a face answers its own weight, and CSS's
//! matching then sends a weight above 500 to the next heavier face: with IBM Plex Mono's Text
//! (450) and Bold (700) cuts, inline code at 530 drew in Bold, where OpenCode's Desktop, which
//! declares Text for 100-599 and Bold for 600-900, draws it in Text.
```

2. **系统字体按 DirectWrite 的选面重排（Windows 专用）**：`IDWriteFontFamily::GetFirstMatchingFont` 的"最近，且同侧优先"规则，shape 后把不符合的 run 用正确 weight 再 shape 一遍：

```rust
// crates/rune-text/src/fonts/system_weight.rs:124-129
/// DirectWrite's pick among `weights` for `wanted`: the nearest, and of two as near, the one
/// whose distance from 400 points the same way as `wanted`'s (`GetFirstMatchingFont`).
fn nearest(wanted: f32, weights: impl Iterator<Item = f32>) -> Option<f32> {
    let lean = |w: f32| (w - 400.0) * (wanted - 400.0);
    weights.min_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()).then_with(|| lean(*b).total_cmp(&lean(*a))))
}
```

3. **合成加粗**：`weight ≥ 600`、face 自身 < 600、且家族**没有 `wght` 轴**：

```rust
// crates/rune-text/src/fonts/system_weight.rs:91-114（节选）
/// The runs of `layout` Chromium draws in synthetic bold on Windows: text asking for 600 or
/// more in a system face under 600, which its family has no bolder face to replace
/// (`font_cache_skia_win.cc`: `Weight() >= BoldThreshold() && !typeface->isBold()`). A family
/// with a `wght` axis draws the weight itself.
pub(crate) fn synthetic_bold(...) -> Vec<std::ops::Range<usize>> {
    const BOLD: f32 = 600.0;
    ...
            if range.is_empty() || wanted(range.start) < BOLD {
                continue;
            }
            ...
            if face.weight >= BOLD {
                continue;
            }
```

**可变字重存在时**：走 `wght` 轴（归一化坐标进 `coords_key`，进而进 atlas key）；`hidden_axes.rs` 还会按 named instances 插值隐藏轴（SF Mono 的 `YAXS`），避免"只设 wght 导致隐藏轴回默认"。

> 500/600 的答案：【码】600 是阈值；500 靠"选面 + FaceWeights 声明"解决，**不会**对 500 合成加粗。Windows 上还多一层"复刻 DirectWrite 选面"的重排，这是纯 Chromium/Windows 兼容逻辑。

---

## D. 量化（quantization）

### D1. atlas 格式与位宽

- **单通道 8 bit（A8/R8）**，一字节一 texel，无 4 bit、无压缩、无 dithering。
- 页面 `2048 × 2048`；CPU shadow 起始 128 行（256 KiB），按 2 的幂长到 4 MiB。
- LCD 掩码不用 RGBA8：仍是同一张 R8 页，但**一像素 3 个 texel**（`w*3`），红→蓝排列。

```rust
// crates/rune-text/src/atlas.rs:22-27
pub const ATLAS_SIZE: u32 = 2048;
/// Initial CPU backing rows allocated on a glyph atlas page's first mask (2048 × 128 = 256 KiB);
/// grows in power-of-two row steps up to [`ATLAS_SIZE`] (4 MiB) as shelves fill.
pub(crate) const ATLAS_CPU_START_ROWS: u32 = 128;
```

```rust
// crates/rune-text/src/atlas.rs:65-77
#[derive(Clone, Copy)]
pub(super) struct AtlasGlyph {
    pub(super) x: u16,
    pub(super) y: u16,
    /// Texels wide: three a pixel for a subpixel mask (`lcd`).
    pub(super) w: u16,
    pub(super) h: u16,
    pub(super) left: i16,
    pub(super) top: i16,
    pub(super) page: u8,
    /// A subpixel mask: three coverages a pixel, red to blue.
    pub(super) lcd: bool,
}
```

- GPU-only 时还有 sparse 页（只记录 mask 矩形，不分配整页），`atlas/sparse.rs`；页有 1 texel gutter（`atlas.rs:458-475`）。
- 跨进程的掩码缓存里连"空掩码"都存（`Item::Blank`，0 字节），说明它把"空格"也当作要避免重算的对象（`mask_cache/codec.rs:195`）。

### D2. 覆盖率→alpha 的量化在哪一步

一次，且**只**在掩码写入时：

- CPU 填充：`outline/fill.rs:520-527` 的 `byte()`，`round_ties_even`。
- GPU 填充：`shader.wgsl:796-799`，`round(cov*255)/255`（写 R8 目标，让目标和 CPU 字节一致）。
- 采样时：`textureLoad(...).r` 得到一个 unorm f32，随后 `pow(cov, e)`——**没有**第二次量化（除非目标是 8bit 直写表面，`shader.wgsl:810-812` 那次整体 source 舍入）。

**有没有 LUT / bucket / dithering：**
- dithering：**没有**。【码】整个 `atlas/` 与 `outline/fill.rs` 无抖动代码。
- LUT：**DirectWrite 路径有**（8 张 256 项表，见 A2）；轮廓路径**没有** LUT，只有 `pow`。
- bucket：两种，用途不同，都"按亮度桶分"：
  - Windows/Skia 桶：线性？No——**编码 sRGB 8bit 的 Rec709 luma 高 3 位，8 桶**（`skia_gamma.rs:12-16`），用来选 gamma 表，并写进 `dilation` 字段做 key。**alpha 不参与**。
  - CoreText 桶：**线性光 Rec709 亮度 ×4 取整，0..4 共 5 桶**（`smoothing.rs:371-380`），用来选膨胀半径。
- 为什么按亮度桶分（【注】+【推】，注释给了动机）：Skia 的 `SkTMaskGamma` 是"给定文字色与（推测的）背景色，把线性覆盖率的混合结果换算回编码空间"的表；表只与文字色有关，而文字色是连续量，于是 Skia 量化成 8 桶并每桶建一张 256 项表；Rune 把"桶"同时纳入 atlas key，使同一字形在不同文字颜色下缓存不同的掩码（DirectWrite 路径），否则深浅色文字会共用一份错误 gamma 的掩码。注释里的 `WINDOWS_CORRECTION`（`coretext_match.rs:374-387`）反过来说明这 8 张表"不是一条直线"，作者必须再拟合一次。

### D3. 缓存 key 与淘汰

**GlyphKey（32 B，4×u64 FxHash）**：

| 字段 | 位宽 | 说明 |
|---|---|---|
| `font` | u64 | 字体 blob 的进程内 id（跨进程缓存改用内容身份，见下） |
| `coords` | u64 | 归一化变体坐标的折叠 hash（variation 在这里） |
| `size` | u32 | **ppem 的 f32 bits**（不是整数像素） |
| `dilation` | u32 | 轮廓模式=半径 f32 bits；DirectWrite=亮度桶 |
| `meta.glyph` | 24 | glyph id |
| `meta.index` | 16 | face index（TTC/OTC） |
| `meta.subpx` | 6 | x 相位，1/60 px |
| `meta.subpy` | 2 | y 相位，1/4 px（glide） |
| `meta.apple` | 8 | pipeline tag（`WINDFOIL_KEY 0x40+n` / `DIRECT_WRITE_KEY 0x80`）+ BGR 位 0x20 |
| `meta.skew` | 6 | 合成斜体角度 |
| `meta.bold` | 1 | 合成加粗 |
| `meta.color` | 1 | 彩色字 |

```rust
// crates/rune-text/src/atlas/fill.rs:412-425
pub(super) const fn from_raw(
    font: u64, index: u32, glyph: u32, size: u32, coords: u64,
    subpx: u8, subpy: u8, dilation: u32, apple: u8, skew: u8, bold: bool, color: bool,
) -> Self {
    let mut meta = (glyph & Self::MAX_GLYPH) as u64;
    meta |= ((index & 0xFFFF) as u64) << 24;
    meta |= ((subpx & Self::MAX_SUBPX) as u64) << 40;
    meta |= ((subpy & Self::MAX_SUBPY) as u64) << 46;
    meta |= (apple as u64) << 48;
    meta |= ((skew & Self::MAX_SKEW) as u64) << 56;
    if bold { meta |= 1u64 << 62; }
    if color { meta |= Self::COLOR_BIT; }
    Self { font, coords, size, dilation, meta }
}
```

**淘汰策略分四层：**

1. 页级 LRU（唯一的"真淘汰"）：

```rust
// crates/rune-text/src/atlas/shelf.rs:228-251（节选）
// Recycle an idle page (untouched in both the last frame and this frame so far).
if let Some(p) = (0..total)
    .filter(|&p| {
        let s = self.shelf(p);
        s.used == Use::Idle && s.non_empty()
    })
    .min_by_key(|&p| self.shelf(p).age)
{
    self.evict_page(p);
    ...
}
// Once we have the steady-state page pair, recycle the oldest page not touched this frame.
if total >= MAX_STEADY_PAGES
    && let Some(p) = (0..total)
        .filter(|&p| {
            let s = self.shelf(p);
            s.used != Use::ThisFrame && s.non_empty()
        })
        .min_by_key(|&p| self.shelf(p).age)
```

  容量：稳态 2 页（page0 + 1 张 ping-pong），硬上限 8 页（`atlas.rs:97-100`）；全占满就返回 `Unplaced`，计入 `missed`，**不淘汰正在用的页**（"Never overwrite emitted quads"，`shelf.rs:261-266`）。

2. GlyphCache（把一段已排版文本的 quad 摊平）：4 MiB / 2048 条，LRU + 年龄 + 冷帧淘汰（`glyph_cache.rs:18-38`）。
3. 彩色字 RGBA：8 MiB 预算，帧边界淘汰（`atlas.rs:107-110`）。
4. 跨进程掩码缓存（**Windows only**）：

```rust
// crates/rune-text/src/atlas/mask_cache.rs:1-16（节选）
//! Windfoil's atlas masks kept across launches: a glyph whose mask an earlier launch of this
//! build made is placed from those bytes, with no outline built and no fill ... It's a cache of
//! computed inputs, not a picture: every mask is keyed by what decides its texels (the font by
//! its identity, `font_identity`, never this run's id; the glyph, size, variation, x and y phase,
//! dilation, look, slant and synthetic bold), and the whole cache by this build's link stamp ...
//! bounded by [`BUDGET`] with the masks in use first. Windows only for now: it's the platform
//! whose first frame is filled on the CPU, and the one whose image carries a link stamp to key by.
```

   预算 1 MiB，写盘时机 = 首帧后 3 s，此后每 30 s（`mask_cache.rs:38-42`）。

> 注意：**没有 glyph 级 LRU**。单个字形一旦进 `map` 就跟着页走——页被淘汰时整页作废（`atlas.rs` 的 `map` 与 `page data` 同生命周期）。这对 1× 小工具够用，但也意味着"很多字号 × 很多颜色"会直接打满 8 页然后开始 `Unplaced`。

---

## E. 度量（metrics）

### E1. 排版栈与坐标系

- **Parley 0.12**（内含 HarfRust 排版 + fontique 字体发现/匹配）、**skrifa 0.44**（轮廓/变体/autohint/TrueType hinting）、**zeno 0.3.3**（合成加粗栅格、macOS CPU 掩码）。依赖声明见 `crates/rune-text/Cargo.toml:44-57` 与根 `Cargo.toml:238-261`。
- 不是自研排版：没有自己的 shaper，只在 Parley 之上补"Windows 选面重排 / CJK 断行 / trak / 字重修正"。
- **device px**：布局直接按 `size * scale` 做（`scale` 为 DPI 缩放），所以 1.25×/1.5× 是**重新布局**而不是缩放缓存：

```rust
// crates/rune-text/src/layout/shape.rs:295-302（节选）
let trak_spacing = |trak: Option<Rc<Trak>>, size: f32| {
    let px = size * scale;
    // `o` itself at the style's size (a run's size comes back through device px).
    let points = optical.map_or(size, |o| if (size - style.size).abs() <= style.size * 1e-6 { o } else { o * size / style.size });
    trak.map_or(0.0, |t| t.spacing(px, points, tracked) / scale)
};
```

另有 Windows 的"无障碍文字缩放"（注册表 `TextScaleFactor`）与 DPI 分开处理（`crates/rune/src/platform/text_scale/win.rs`，经 `git show` 读）。

### E2. advance / baseline / hinting / grid-fit

- **advance 不整像素化**：用 Parley 的线性 advance，逐字形 f32 累加：

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:164-167
let at = if k == 1.0 { [origin[0] + rel + (g.x + shift_x), baseline + gy] }
    else { [origin[0] + (rel + (g.x + shift_x)) * k, baseline + gy * k] };
self.push_glyph(&face, &coords, g.id, at, k, ink, byte, out);
rel += g.advance;
```

- **x 位置吸附 1/4 px（DirectWrite/Skia），或 CoreGraphics 的分数步长**：

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:496-506
pub(crate) fn place(at: [f32; 2], ppem: f32, glide: [f32; 2], skia: bool) -> ([f32; 2], [u8; 2]) {
    let (rx, r_subpx) = if skia { windows::glyph_x(at[0]) } else { coretext_match::glyph_x(at[0], ppem) };
    let n = GLIDE_PHASES as f32;
    let gx = rx * coretext_match::PHASES + r_subpx as f32 + (glide[0] * n).round() * (coretext_match::PHASES / n);
    let fx = (gx / coretext_match::PHASES).floor();
    let subpx = ((gx - fx * coretext_match::PHASES) as u8).min(GlyphKey::MAX_SUBPX);
    let y = at[1].round() * n + (glide[1] * n).round();
    let fy = (y / n).floor();
    let subpy = ((y - fy * n) as u8).min(GlyphKey::MAX_SUBPY);
    ([fx, fy], [subpx, subpy])
}
```

  `skia=false` 时按 ppem 选步数（<8.33ppem 五分之一、<11.1 四分之一、<16.7 三分之一、<33.3 二分之一、再大整像素），见 `coretext_match.rs:277-302`。**y 永远是整像素**（+glide 的 1/4 相位）。

- **baseline**：取 Parley 的 run baseline，四舍五入到整 device px：

```rust
// crates/rune-text/src/atlas/glyph_emit.rs:150-151
let baseline = (origin[1] + face.baseline * k).round();
let mark_ys = crate::layout::symbol_spacing::run_mark_y_offsets(&glyph_run);
```

- **hinting / grid-fitting**：
  - 轮廓模式可选三种（`outline.rs:66-78`）：`TrueType(ppem)`（字体自带 hint，完整）、`Auto(ppem)`（FreeType light autohint）、`Vertical(ppem)`（TrueType v40 只做垂直，模拟 DirectWrite natural）。
  - 具体参数（`outline.rs:226-231`）：

```rust
let options = match kind {
    HintKind::TrueType => HintingOptions { engine: Engine::AutoFallback, target: Target::Smooth { mode: SmoothMode::Lcd, symmetric_rendering: true, preserve_linear_metrics: true } },
    HintKind::Vertical => HintingOptions { engine: Engine::Interpreter, target: Target::Smooth { mode: SmoothMode::Normal, symmetric_rendering: true, preserve_linear_metrics: true } },
    HintKind::Auto => HintingOptions { engine: Engine::Auto(None), target: Target::Smooth { mode: SmoothMode::Light, symmetric_rendering: true, preserve_linear_metrics: true } },
};
```

  注意 `preserve_linear_metrics: true`——**hint 轮廓但不改 advance**，所以 hinting 不会让排版宽度变化。
  - 何时 hint（`windfoil.rs:107-117`）：`Auto` 模式全 hint；CJK face 且 ppem ≤ 24 用 TrueType；`OutlineHint::DirectWrite` 且 face 有 `fpgm` 且 `gasp` 要求 grid-fit 时用 `Vertical`；其余不 hint。
  - DirectWrite 路径：`DWRITE_GRID_FIT_MODE_ENABLED` 恒定开启，渲染模式由 `gasp` 决定，≤20ppem 且有 TrueType 指令时用 `NATURAL` 且 em 圆到 1/64（GDI 的舍入）：

```rust
// crates/rune-text/src/raster/windows/direct_write.rs:269-282
fn rendering_mode(source: &Source, ppem: f32) -> (DWRITE_RENDERING_MODE, f32) {
    const SYMMETRIC_SMOOTHING: u16 = 0x0008;
    let gdi = ((ppem * 64.0).round() / 64.0).max(1.0);
    if let Some(ranges) = &source.gasp
        && let Some(&(_, flags)) = ranges.iter().find(|&&(max, _)| (gdi.round() as i32) <= max as i32)
    {
        let mode = if flags & SYMMETRIC_SMOOTHING != 0 { DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC } else { DWRITE_RENDERING_MODE_NATURAL };
        return (mode, ppem);
    }
    if ppem > 20.0 || !source.hinted { (DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, ppem) } else { (DWRITE_RENDERING_MODE_NATURAL, gdi) }
}
```

### E3. 行高 / ascent / descent 口径

- 行高用 **CSS 绝对行高**，不是字体 metrics：`LineHeight::Absolute(style.line_px())`，span 尺寸变化用 `FontSizeRelative(line_px/size)`；布局高度再 floor 到 `line_px * scale`。

```rust
// crates/rune-text/src/layout/line_metrics.rs:23-41（节选）
fn raw_height(l: &Layout<Ink>, style: TextStyle, scale: f32, mode: LineHeightMode) -> f32 {
    if mode.skips_height_floor() && layout_has_content(l) && l.height() > 0.0 {
        l.height()
    } else {
        l.height().max(style.line_px() * scale)
    }
}
...
pub fn layout_height_with_mode(...) -> f32 {
    raw_height(l, style, scale, mode).ceil()
}
```

- 4 种行高模式（`layout/span/style.rs:47-62`，`git show` 读）：`Relative`（默认，floor）、`Absolute`、`FontMetrics`（用字体自身 metrics、不 floor）、`TopAligned`。
- ascent/descent/leading 的分配交给 Parley；Rune 只在一个地方显式复刻 Chromium 的"half-leading 取整"行为（inline box 对齐）：

```rust
// crates/rune-text/src/layout/inline_fit.rs:64-70
fn quantized(ascent: f32, descent: f32, line: f32) -> (f32, f32) {
    let (a, d) = (ascent.round(), descent.round());
    let over = a + ((line - a - d) / 2.0).floor();
    (over, line - over)
}
```

  注释说明这是 Chromium 规则："line box is the largest reach above the baseline plus the largest below"（`inline_fit.rs:1-9`），并且给了 1×/1.25×/1.5×/1.875× 的具体高度差。
- 布局宽度量化到 **1/64 px**（Chromium 的 `LayoutUnit`）：

```rust
// crates/rune-text/src/layout/line_metrics.rs:8-14
/// `px` device pixels rounded up to a 64th of one, the unit Chromium's layout keeps a text
/// run's width in (`LayoutUnit`): a label is as wide as its glyphs, so what follows it sits
/// where Chromium puts it, never up to a pixel further on.
#[doc(hidden)]
pub fn text_width(px: f32) -> f32 {
    ((px - 1e-3) * 64.0).ceil().max(0.0) / 64.0
}
```

> 和 CSS half-leading 是否一致：【注】一致（作者按 Chromium 的规则做，且有 inline box 的取整复刻），但**行高主要由 CSS `line_px` 决定**，与"字体 ascent+descent+line-gap 再平分 half-leading"的 CSS 规范路径不同——Rune 是显式绝对行高 + floor。

### E4. CJK 特殊处理

- **CJK 判定**：`OS/2` 的 `ulUnicodeRange2` 位（Hiragana 49 / Hangul 56 / CJK 59），见 `windfoil.rs:706-716`（`face_kind`）。
- **hinting 分叉**：CJK face 且 ppem ≤ 24 时用字体自带 TrueType hint（"dense ideographs blur without it"），见 `windfoil.rs:93-117`。
- **膨胀减半**：CJK 用 `CJK_WEIGHT = 0.5`（CoreText 模式）——hinted 笔画已在整像素，全量膨胀会让密排汉字发灰：

```rust
// crates/rune-text/src/raster/windfoil.rs:24-28
/// Rest ppem up to which CJK faces draw their TrueType-hinted outlines.
const CJK_HINT_MAX: f32 = 24.0;
/// The text weight of hinted CJK: half CoreText's dilation. Hinted strokes sit on whole pixels,
/// and a full dilation spills each one into the next pixel, which greys dense ideographs.
const CJK_WEIGHT: f64 = 0.5;
```

- **fallback**：fontique 的脚本 fallback + 系统族；macOS 上 PingFang 是 `hvgl` 轮廓画不了，所以专门做了候选族 + 级联列表（`fonts/system_fonts/chinese.rs:1-11`）；Windows 侧走 DirectWrite 的 `MapCharacters` 顺序，并把其 `scale` 出参记进 `optical_scale`（`fonts/optical_scale.rs:1-8`，例如 Microsoft Himalaya 的藏文）。
- **tracking（`trak` 表）**：只对"同时有 `trak` 与 `STAT`"的字体生效（Apple 系统字体/HarfRust 口径），并且修正了"Parley 把 device px 当 point size 传给 HarfRust"导致 2× 下按 28pt 排版的问题：

```rust
// crates/rune-text/src/fonts/trak.rs:1-6
//! The AAT `trak` table: tracking that depends on the point size. Core Text applies it at track 0
//! to fonts that also have a `STAT` table (the macOS system font among them), and so does
//! HarfRust, but Parley hands HarfRust the font size in device pixels as the point size, so on a
//! 2x display 14 pt text was tracked as 28 pt text. [`Trak::spacing`] corrects for that.
```

- **等宽网格**：全角/宽字按 2 cell 量化，半角片假名/制表符 1 cell（`layout/mono_cells.rs` 及其 tests）。
- **断行**：中日文断行严格度是一个统一开关（JIS X 4051 / UAX #14），见 `layout/shape.rs:23-26`。

> CJK 的**结论**：【码】有 hinting/膨胀/fallback/断行/等宽格 处理；**没有** CJK 专用的标点挤压、也没有 per-script tracking（`trak` 仅 Apple 字体）。如果你要"中文小字更锐"，Rune 的答案是"≤24ppem 用字体自带 hint + 减半膨胀"，而不是"给 CJK 加 tracking"。

---

## F. 工程取舍

### F1. Rune 为"字体看起来对"付的复杂度代价

| # | 代价 | 证据 |
|---|---|---|
| 1 | **10 种 smoothing 模式**，每个都能在任意 OS 上选，且默认值随平台变 | `coretext_match.rs:18-73`、`75-82` |
| 2 | **4 套栅格器**：GPU 轮廓积分、CPU 轮廓积分（必须与 GPU 逐位一致）、CoreGraphics CPU 流水线（zeno）、DirectWrite | `outline/cover.rs:1-3`、`macos/smoothing.rs`、`windows/direct_write.rs` |
| 3 | **GPU 填掩码 + CPU 兜底 + 跨进程掩码缓存**（还要能从 GPU-only 掩码反向重建字节） | `atlas/fill.rs`、`windfoil.rs:221-240`、`mask_cache.rs`、`reconstruct_gpu_mask` |
| 4 | **shader 变体 × 后端 × 预编译产物**：Classic / Windfoil / Lcd 三态状态机；Windows 21 个 `.dxbc`、macOS 4 个 `.metallib`（含 dual 变体） | `variant.rs:1-9`、`variant/lcd.rs`、`crates/rune-render/shaders/dxbc/`（21 个文件）、`uber*.metallib`（4 个） |
| 5 | Dual-source Lcd 需要额外 pipeline；没有匹配的预编译字节码时 **FXC 约 1 分钟**，期间降级画灰度 | `variant/lcd.rs:11-19` |
| 6 | **8 张 Skia gamma LUT + 亮度桶**；还要为"这 8 张表不是直线"再拟合一条分段修正 | `skia_gamma.rs:18-44`、`coretext_match.rs:374-399` |
| 7 | **CoreText 复刻**：膨胀（每段 4 象限 offset 编码）、y autohint、curve flattening、176KB 的 `smoothing_data`（`dilation.json` 249 KB / `masks.bin` 390 KB） | `outline/build.rs:1-8`、`macos/smoothing.rs`、`raster/macos/smoothing_data/` |
| 8 | **跨平台像素级校准流程**：CoreText oracle 截图 + SSIM/ink-weight/phase-CV 指标 + 黄金图 | `research/23-text-quality.md`、`scripts/text-quality.py`、`crates/rune/tests/coretext/*.png`、`demo/text/*` |
| 9 | **atlas 分页 + sparse + shelf + 4 层缓存 + GPU/CPU 双份真相** | `atlas.rs:97-110`、`shelf.rs`、`sparse.rs`、`glyph_cache.rs`、`trim.rs` |
| 10 | **Windows 选面复刻**（shape 后重排）+ 合成加粗 stroke+fill + advance +1px | `system_weight.rs:57-129`、`synthetic_bold.rs` |
| 11 | 32 字节定长 key、位域打包、`const _: () = assert!(size_of::<...>())` 满仓库 | `atlas.rs:32-42`、`glyph_cache.rs:81-94` |
| 12 | 24 B 紧凑字形实例流（省 81% 顶点带宽）+ 只读重放路径 | `draw/compact_glyph.rs:1-10`、`glyph_pack.rs:1-7` |

### F2. mini-card（1× 小工具、GDI/D2D、DirectWrite + A8）**值得借鉴**

1. **ClearType 3×1 → A8 平均**：即使不开 subpixel，也用 `DWRITE_TEXTURE_CLEARTYPE_3x1` 再平均，而不是 DirectWrite 原生灰度（注释称其只有 17 级）。这对 1× 小字的边缘均匀性直接有效。证据：`direct_write.rs:126-141`。
2. **Skia 的 gamma LUT（≈40 行）**：按文字亮度的 8 个桶建 256 项 u8→u8 表，内部走 `srgb_decode/encode`、`CONTRAST=1`、对比度随"靠近白色"衰减。可以直接照抄成 mini-card 的 `text_gamma_lut[bucket][cov]`。证据：`skia_gamma.rs:12-44`。
3. **相位只吸 1/4 px，且相位进 key**：1× 下 4 个相位足够；相位吸附用 `floor((x + 0.125) * 4) / 4` 的写法避免 f32 抖动。证据：`windows.rs:21-26`。
4. **gasp 驱动的渲染模式 + `GRID_FIT_MODE_ENABLED`**：≤20ppem 且有 TrueType 指令时用 `NATURAL` 且 em 圆到 1/64，>20 或无线条时 `NATURAL_SYMMETRIC`。这套规则是"Windows 上 Chromium 为什么比默认 DirectWrite 好看"的实质，minicard 可以直接照搬这个分支。证据：`direct_write.rs:269-282`、`114-115`。
5. **合成加粗的准确参数**：stroke = `ppem × [1/24 .. 1/32]`、miter 4、fill 与 stroke 取 max、advance +1 CSS px；触发条件 = weight ≥ 600 且 face < 600 且无 `wght` 轴。比"多描一遍/乘 alpha"正确得多。证据：`synthetic_bold.rs:1-19,49-54,94-109`、`system_weight.rs:91-122`。
6. **"颜色影响 coverage 重量"这个方向**：深色文字应更重、浅色更轻（`WINDOWS_GAMMA=[1.12,0.45]`）。如果 mini-card 只用一张固定 gamma 表，深色主题的字会偏细。证据：`coretext_match.rs:304-312`。
7. **advance 不量化、只量化位置**（`preserve_linear_metrics`）：hint 字形但不改宽度，避免"hinting 导致换行位置跳动"。证据：`outline.rs:226-231`。

### F3. mini-card **不值得照搬**

1. **GPU 轮廓积分（Windfoil/Slug）**：mini-card 是 GDI/D2D，没有可编程管线；这套的收益是"任意缩放都解析锐利"，而 1× 固定 DPI 的小组件用不上。且它带来了第 2 项（CPU 逐位等价实现）和第 3 项（GPU 填掩码）的一半复杂度。
2. **Dual-source LCD**：D2D 的 `DrawGlyphRun` 原生 ClearType 三通道混合，不需要"双输出 + OneMinusSrc1"这套绕路。
3. **10 种模式 / 多后端状态机 / 预编译 shader**：Windows 21 个 DXBC + macOS 4 个 metallib + FXC 1 分钟编译的降级窗口，对单平台小工具纯负担。
4. **atlas 分页 + sparse + 4 层淘汰**：小工具常见字量（几百个 glyph、2–3 个字号）一张 1024²/2048² 单页足够；Rune 的 8 页 + ping-pong + `Unplaced` 计数是为"长文/多语言/大字号范围"准备的。
5. **跨进程掩码缓存**：1 MiB、3 s 后写、Windows only——它解决的是"首帧 CPU 填充慢"，而 mini-card 的首帧本来就是 D2D 即时栅格。
6. **CoreText 复刻全链**（膨胀、autohint、flatten、smoothing_data、CoreText oracle + SSIM 校准）：目标不同（Rune 要 macOS 观感 + 跨平台一致），minicard 只要"Windows 上像 Chromium"。
7. **24 B 紧凑实例流 / PaintKeep / 只读重放**：GPU 带宽与帧复用优化，D2D immediate mode 无对应物。
8. **`trak` / hidden axes（YAXS）/ face_weights range**：这些是 Apple 系统字体与浏览器 `@font-face` 语义的补丁，小工具只有一个自带字体时可省。

### F4. 如果只抄一件事

**抄 A2 的"DirectWrite 3×1 → A8 + 8 桶 Skia gamma LUT"和 E2 的 gasp 分支**。这两处合起来就是"Windows 上 Chromium 文本为什么比裸 DirectWrite 好看"的全部实质，代码量各约 40–60 行，且与 mini-card 现有的"DirectWrite 排版 + 逐字形 A8 栅格"完全同构——不需要引入 GPU、atlas 分页或 dual-source。

---

## G. 证据等级汇总

### 代码直接证明（可复核）
- 默认模式是 `WindfoilChromium`（非 macOS），DirectWrite 需显式选择：`coretext_match.rs:75-82`、`system/fonts.rs:292-293`、`system/pipelines.rs:68-72`
- DirectWrite 恒用 `CLEARTYPE_3x1` + 三通道平均 + Skia LUT：`direct_write.rs:114-153`
- `GRID_FIT_MODE_ENABLED`、gasp→NATURAL/NATURAL_SYMMETRIC、≤20ppem 的 em 圆整：`direct_write.rs:114-115`、`269-282`
- 1/4 px 相位吸附、相位以 1/60 进位、进 key：`windows.rs:19-26`、`glyph_emit.rs:496-506`、`atlas.rs:32-41`
- 预乘 + `One/OneMinusSrcAlpha` + 编码 sRGB 空间：`blend.rs:4-14`、`instance.rs:59-68`、`runtime/paint/blend.rs:290-293`、`shader.wgsl:778-813`
- dual-source 的 `DualOut` 公式与 `OneMinusSrc1` 混合态：`variant.rs:45-67`、`variant/lcd.rs:174-180`
- emoji 走 image atlas：`helpers.rs:333-351`、`glyph_emit.rs:324-340`
- 合成加粗的触发条件与 stroke 公式、+1px advance：`system_weight.rs:91-122`、`synthetic_bold.rs:17-19,49-54,94-109`
- `dilation` 字段的双重含义（半径 bits / 亮度桶）、bold 1 bit：`glyph_emit.rs:263-275`、`atlas/fill.rs:412-425`
- 默认模式无膨胀（`dilate=false` → radius 0）：`coretext_match.rs:185-191`、`macos/smoothing.rs:224-228`
- A8/R8、无 4bit/压缩/dithering、ties-to-even 量化点：`atlas.rs:22-27,65-77`、`outline/fill.rs:520-527`、`shader.wgsl:795-799`
- 页级 LRU（2 稳态 + 8 上限 + `Unplaced`）、glyph/color/磁盘四级预算：`shelf.rs:228-266`、`atlas.rs:97-110`、`glyph_cache.rs:18-38`、`mask_cache.rs:1-42`
- 布局在 device px、行高 floor、1/64 宽度量化、baseline 取整：`shape.rs:295-302`、`line_metrics.rs:23-41,8-14`、`glyph_emit.rs:150-151`
- `preserve_linear_metrics: true`：`outline.rs:226-231`
- CJK 判定、≤24ppem TT hint、`CJK_WEIGHT=0.5`：`windfoil.rs:24-28,93-117,706-716`
- 预编译产物数量：`crates/rune-render/shaders/dxbc/` 21 个 `.dxbc`、`src/shaders/` 4 个 `.metallib`

### 注释/文档陈述（作者意图，未独立验证）
- "DirectWrite 自带灰度只有 17 级"（`direct_write.rs:5-6`）
- "FXC 编 dual 变体在 Windows 笔记本上约 1 分钟"（`variant/lcd.rs:13`）
- `TEXT_WEIGHT=0.93` 能把 Windfoil 的墨量校准到 CoreText ±1%（`outline.rs:106-110`，作者用 `examples/text_gpu.rs` 测得，本仓库无该测量数据）
- `windows.rs`/`coretext_match.rs` 里所有"as Chromium/Skia draws"的对齐声明
- `research/23-text-quality.md` 的 SSIM/墨量/相位 CV 数字（Apple M5 Max 上 11–24pt）
- `ARCHITECTURE.md` 的模块描述（且其 shader 路径已过期：写 `crates/rune/src/shaders/`，实际在 `crates/rune-render/src/shaders/`）

### 未验证 / 读不到
- **未**编译、未运行 Rune，未在 Windows 上比对其输出与 Chromium 的真实像素差
- 未读 `crates/rune-core`（`TextStyle`/`LineHeightMode` 之外）、`crates/rune/src/render/` 全量（GPU upload/pipeline 细节只读了与文本相关的接口）
- `crates/rune-text/src/fonts/system_fonts/direct_write.rs`（DirectWrite 的 fallback/族枚举）只看了文件名，未读正文；CJK 的 Windows fallback 顺序未逐条验证
- `crates/rune-render/src/shaders/outline.wgsl` 的积分数学只读了入口与 subpixel 分支，未逐行核对盒式滤波公式
- DirectWrite 的 `gasp`、`maxp.maxSizeOfInstructions` 解析（`direct_write.rs:284-298`）只读了实现，未与真实字体表对照
- `atlas/sparse.rs` 的 GPU-only 稀疏页只读了注释与调用点，未读全部实现

---

## H. 附：结论对 mini-card 的可操作映射（推断，需实测）

| Rune 的做法 | mini-card 的对应动作 | 预期收益 | 风险 |
|---|---|---|---|
| `CLEARTYPE_3x1` → 平均成 A8 | DirectWrite 取 `GetAlphaTexture`/`CreateAlphaTexture` 的 3×1 结果再平均 | 1× 小字边缘更均匀、笔画不发虚 | 水平方向覆盖率被平均会略丢 subpixel 锐度（但 mini-card 是 A8 目标，本来也没有 per-channel 混合） |
| 8 桶 Skia gamma LUT | 预生成 8×256 表，按文字色 luma 索引 | 深色主题小字变重、浅色变轻，接近 Chromium | 表要按"背景猜测"生成；mini-card 背景多样时收益不稳定（Rune 也是猜 `dst = 1 - src`） |
| 1/4 px 相位 + 相位进 key | `GlyphRun` 前把 pen x 吸到 1/4；缓存键带 `(整像素, 相位)` | 小幅位移不再重排/重栅格 | 缓存条目 ×4 |
| gasp → NATURAL/NATURAL_SYMMETRIC | 按同一规则选 `DWRITE_RENDERING_MODE` + `GRID_FIT_MODE_ENABLED` | 小字号锐度明显改善 | 与现有 D2D 默认模式不一致，需要 A/B |
| 合成加粗（stroke ppem/24..ppem/32 + 1px advance） | weight ≥ 600 且无粗体面时用 `IDWriteTextLayout` 之外的路径手绘，或改用带 `wght` 的字体 | 避免"假粗"过重/过糊 | 需要自己做 advance 修正，否则行宽变化 |
| CJK ≤24ppem 用字体 hint + 减半膨胀 | 中文小字强制 `NATURAL` + 不额外加粗 | 密排汉字不发灰 | 与"深色主题要更重"有冲突，需要按语言分档 |
