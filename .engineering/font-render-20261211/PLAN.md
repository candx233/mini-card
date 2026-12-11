# 文字渲染五段式方案（覆盖率 / 混合 / 字重 / 量化 / 度量）

> 2026-12-11 · v0.2（S1 已跑完，D2/D3 定案）
> 证据基线：`docs/text-rendering-architecture.md`（12-06）、`.engineering/text-dw-probe/RESULT.md`（12-09）、
> `docs/typography-system.md`（12-10）。参考实现：`anomalyco/rune` @ `9119285`（浅克隆 `E:\tmp\rune-ref`）。
> **S1 结果与判定：[`S1-RESULT.md`](S1-RESULT.md)。** 五个模块桩已建在 `native/minicard-draw/src/`，
> 由 5 条线并行实现；`text.rs` 接线与默认切换由 lead 做。

## 0. 一句话

把现在堆在「一张按字号 × 字重标定的增益表」里的五件事拆开：**栅格器只出原始覆盖率，混合只负责
覆盖率→像素的曲线，字重只负责选真字面，量化只负责一次取整与缓存，度量只负责排版几何与相位。**

预期（可证伪）：`dw_gain` 的 10 段 gain 大部分是在补「混合曲线不对 + A8 取法不对」两件事；
两件都换对之后，gain 应退化成恒等。**若 S1 显示 DWrite 掩码本身有随字号的结构性偏差**，
那就把它收敛成覆盖率层的一档修正，而不是继续散在 LUT 和 gain 两处 —— 这也是本方案允许的结果。

### 0.5 预期收益（先写死，验收时逐条对）

| 现状问题 | 本方案后 |
|---|---|
| 每个字号一档 gain，换字号/DPI 要重标 | 一张 8 桶 Skia 表，与字号无关 |
| 13px/14.5px 靠 gain 收到 −1~−3% | 目标全部 ≤3% |
| 12px −5.4%、17px +5.4%、13.5px/600 +4.9%（12-09 实测） | 目标全部 ≤3% |
| 小字靠补墨才够实，边缘发糊 | 覆盖率取法对了之后，墨量与边缘宽度同时达标 |
| 粗体专用 LUT/trim/hinting 档/拉丁换族 | 全部删除，只剩时钟 72/600 一处真 Bold |
| 每种颜色一份字形位图 | 每种字形一份 alpha，颜色查表 |
| 通知淡入 alpha 被吞 | 预乘表里折进 alpha，天然正确 |
| 预览 0.9 缩放文字糊 | 按有效 ppem 栅格 |

范围外：输入框（原生 EDIT/ClearType 第三条栈）、托盘菜单/`card.html` 的 WebView 残留、彩色 emoji 的
完整 `TranslateColorGlyphRun`（S7 单独做）、真实 125%/150% 显示器与混合 DPI 真机复验。

## 1. 为什么正好是这五段

近两个月每一个文字问题都能落到唯一一层；之前之所以来回补，是因为补丁打在了别的层：

| 现象 | 真正归属 | 以前的补法（打错层） |
|---|---|---|
| 小字掉墨 10–30% | 覆盖率（2× 栅格 + 盒式降采样，gamma 已在采样前作用） | 加 gamma / 小字补墨 |
| 小字偏轻、大字偏重 | 混合（按字号分段的 gain） | 每个字号一档 gain，换字号就要重标 |
| 「强/调」缺横画、「盘」丢撇 | 覆盖率（hinting 档） | native/light 二选一 + 按字重分档 |
| 粗体偏厚、字腔糊死 | 字重（真 Bold + hinting） | trim 覆盖率 0.10 |
| 中英混排粗体轻一档 | 字重（换拉丁字族） | `SetFontFamilyName` 补丁 |
| 500/600 塌成 400/700 | 字重（雅黑只有两档） | 合成加粗 / 假 Medium 补墨 |
| 通知淡入不透明、ghost 失效 | 量化（alpha 没并进预乘） | 无（FT 路径的确定 bug） |
| 字距不匀、右对齐漂移 | 度量（逐字形原点取整） | 无（被当成字体问题） |
| 数字串宽 1.4%（MiSans 稿） | 字重（选面）→ 度量（advance） | 改 advance 计算 |
| 彩色 emoji 丢字 | 覆盖率（A8 路径不产彩色） | 静默跳过 |
| 125%/150% 变胖 | 度量（ppem / 缓存键）+ 量化 | 只按 DIP 调字号 |
| 预览文字糊 | 度量（有效缩放取 ppem） | 预览单独切 D2D |

结论：**五段不是分类学，是故障归属。** 一个现象必须能指到唯一一段；指不到，说明段切错了。

## 2. 目标管线

```
TextSpec（字串/字号/行高/字重/字距/tabular/对齐）
   │
   ├─ [度量] DWrite IDWriteTextLayout ──▶ runs: glyph id、advance、offset、baseline、行盒
   │        └─ 吸附策略：pen 原点 → 设备像素；baseline → 设备像素；墨迹边界 → overhang
   │
   ├─ [字重] 请求字重 → 真字面（CSS Fonts 4 选面；雅黑 400/700；无合成）
   │
   ├─ [覆盖率] 每字形 A8 掩码（颜色前、gamma 前）
   │        source = DWrite CreateGlyphRunAnalysis
   │        rendering_mode = gasp(ppem) 选 NATURAL / NATURAL_SYMMETRIC；GRID_FIT_ENABLED
   │        antialias = ClearType 3x1 → 三通道平均 或 GRAYSCALE（待 A/B，见 D2）
   │        phase = 整数吸附（v1）或 1/4 px（v2，见 D5）
   │
   ├─ [混合] 覆盖率 → 像素曲线：Skia SkMaskGamma（3-bit 亮度桶 × 256 项表）
   │        contrast = lin(bg)；sRGB 编解码；dst 背景假设 = 1 − src
   │        输出：预乘 BGRA 的 256 项查色表（per 笔色，颜色 alpha 折进去）
   │
   ├─ [量化] 一次取整：表查值 → 位图；缓存只存 alpha，键不含颜色；相位/ppem 进键
   │
   └─ 合成：预乘 src-over → D2D 1× sRGB 表面 → WUC（不重采样）
```

和现在的差别只有三处，但都是根上的：

1. **覆盖率不带颜色、不带 LUT、不带 gain**（现在 `dw.rs` 三者都在栅格函数里）。
2. **混合只依赖笔色亮度桶**（现在依赖字号/字重/浅底深底，共 10 个 gain 分支 + 4 张 LUT）。
3. **量化只取整一次**（现在是 LUT u8 → gain 乘 → 颜色乘 → 预乘 u8，四道）。

## 3. 五段契约

统一接口先钉死（S0 落地，后面五条线才能并行）：

```rust
// 覆盖率
fn raster(job: &RasterJob) -> Option<Mask>;      // Mask { a: Vec<u8>, w, h, left, top }
struct RasterJob<'a> {
    face: FaceRef, glyph: u16,
    ppem: f32,            // 设备像素；= size × ppd
    phase_x: f32,         // v1 恒 0；v2 为 0/.25/.5/.75
    hint: HintTier,       // gasp 表算出来的档，不是按字号拍
    color: bool,          // 彩色字形走另一条分支
}

// 混合：给定笔色（含 alpha）与亮度桶，返回 256 项预乘 BGRA
fn blend_table(fill: PremulColor, bucket: u8) -> [u32; 256];

// 字重：请求值 → 真字面
fn pick_face(family: &FaceSet, want: u16) -> FaceId;

// 量化：掩码缓存 + 上屏
fn blit(g: &Gfx, mask: &Mask, table: &[u32; 256], at: (i32, i32));

// 度量：一段文字的几何
fn layout(spec: &TextSpec, box_: (f32, f32), ppd: f32) -> Lay;
```

### 3.1 覆盖率（Coverage）

- **只回答一件事**：这个字形在设备像素网格上盖了多少，0..255，不含颜色、不含 gamma、不含 gain。
- 现状：`native/minicard-draw/src/dw.rs::draw_run_dw`（DWrite A8）、`ft.rs`（FreeType 回退）；
  两者都在栅格函数里顺手做了 LUT 和按字重/字号的修正 —— 这是要拆掉的。
- 要做的决定：
  - **D2：A8 从哪来。** 现在用 `DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE` + `DWRITE_TEXTURE_ALIASED_1x1`；
    Rune 的 **DirectWrite 模式**（非默认路径）用 `CLEARTYPE_3x1` 再三通道平均（Skia 的 `kGenA8FromLCD`），
    注释称 DWrite 自带灰阶只有 17 级、平均后才有足够中间调（`rune-text/src/raster/windows/direct_write.rs:1-7,126-141`）。
    这是**本次最值得先验的假设**：如果为真，它同时解释「阶梯」「小字发虚」和为什么需要 gain 表。
  - rendering_mode 必须按 `gasp` 表 × 设备 ppem 选（`direct_write.rs:269-282` 的做法），
    不能全程钉 `NATURAL_SYMMETRIC`；雅黑 Regular 21ppem / Bold 16ppem 是已知分界。
- 验收：同一字形、同一 ppem、同一相位下，我们的掩码与 Chromium 的掩码逐字节差 ≤1（需先能抓到
  Chromium 的等效掩码，退而求其次：整页像素差 ≤1 LSB 的比例 ≥99%）。
- 不做：HarfBuzz/Parley 重写、GPU 轮廓（Windfoil）、ClearType 子像素上屏（透明预乘表面不支持）。

### 3.2 混合（Blend）

- **只回答一件事**：覆盖率 a 在 sRGB 编码表面上应该变成多少，才能看起来像线性光混合。
- 模型（Skia `SkMaskGamma`，Rune 的 `skia_gamma.rs` 是逐行实现，可直接抄）：
  ```
  bucket = ((byte(r)*54 + byte(g)*183 + byte(b)*19) >> 8) >> 5   // 8-bit 编码色的 Rec.709，取高 3 bit
  src = scale255(bucket)/255; dst = 1 - src                     // 背景是猜的，取补
  contrast = 1.0 * srgb_decode(dst)                              // 亮字→0，暗字→1，连续过渡
  a1 = raw + (1-raw)*contrast*raw
  out = srgb_encode(srgb_decode(src)*a1 + (1-a1)*srgb_decode(dst))
  table[i] = round((out - dst) / (src - dst) * 255)               // mid-grey 时直接取 a1
  ```
  然后 `pm[i] = premultiply(fill, table[i])`，一次查表出像素。
- 现状：`ft.rs::build_lut` 只有 2 张（+2 张粗体），背板写死 `#1E2026` 或纯白，对比度硬切 0/1，
  再乘 `dw_gain` 的 10 段 gain。**这套表是为 FreeType 的覆盖率分布标定的，现在却套在 DWrite 掩码上**，
  再用 gain 补差 —— 两层修正互相掩盖，换字号/DPI/主题就要重标。
- 要做的决定：
  - **D3：背景要不要真值。** v1 跟 Skia/Chromium 一致用 `dst = 1 - src`（可复现、可对比）；
    v2 再把调用点的真实背板色传进来（玻璃卡取名义底色的亮度），作为可选增强，默认关。
  - 对比度标量 c 只留一个可调参数，用 Chromium 参考图回归，**不按字号分档**。
- 验收：`text-specimen` 全部 11 行，在浅底/深底两个方向、400/700 两档，墨量与 Chromium 差 ≤3%，
  且 **gain 表恒为 1**（删掉后仍达标）。
- 不做：DWrite 的 `gamma=2.2` 参数（只作用于 D2D 直画回退路径，DW 路径用不到）、按字号的 gain。

### 3.3 字重（Weight）

- **只回答一件事**：请求 400/500/600/700 时，用哪个**真实字面**。
- 现状：主窗已全 400；卡片只剩时钟 72/600（落雅黑 Bold 700）；但渲染层还留着
  `hint_mode_bold`、`bold_trim`、`LIGHT_BOLD/DARK_BOLD`、`dw_gain` 的字重分支、
  `LATIN_TITLE_*` + `SetFontFamilyName`、`SMALL_EMBOLD`，合计约 100 行。
- 决定：**只用真字面，永不做合成加粗/补墨。** 请求 600 → CSS 算法落 700；请求 500 → 落 400。
  时钟 72 走同一条覆盖率/混合路径，不需要专用 LUT。
- 如果将来真要中间字重：换带 500/600 真面的字体，或按 Skia 的 `kStdFakeBoldInterpKeys`
  做描边式合成（`rune-text/src/raster/synthetic_bold.rs:49-54`：`ppem × [1/24@9px … 1/32@36px]`），
  但那是另一套字形几何，单独立项，不混进本方案。
- 验收：全仓 `weight >= 600` 只剩时钟一处；删掉上述分支后五页 + 九卡 + Dock + 通知逐像素
  与删前一致（除时钟外）；`cargo test` 全绿。

### 3.4 量化（Quantization）

- **只回答一件事**：数值和存储怎么离散化、在哪一步取整、缓存键放什么。
- 现状：
  - `dw.rs` 缓存键 `(face, glyph, px, ppd, color)` 带颜色 → 同一字形每种颜色一份位图；
  - `ft.rs` 同样把颜色烘进位图（且漏乘 `col.a`，是确定 bug）；
  - 取整链：A8 → LUT u8 → gain 乘 → `col.a` 乘 → 预乘 BGRA u8（四次量化机会）。
- 目标：
  1. 掩码只存 alpha，u8；键 `(face, glyph, ppem_26.6, ppd_26.6, hint_tier, phase)`，**不含颜色**。
  2. 颜色走 256 项预乘表（3.2），每笔色建一次；像素级只有一次 `round`。
  3. 表按亮度桶（8）× 笔色 LRU；掩码缓存按命中率淘汰，不按颜色翻倍。
  4. 相位：v1 只 1 桶（整像素）；只有长数字串字距验收不达标才上 4/16 桶（见 D5）。
- 验收：同一页面掩码缓存条目数下降 ≥ 颜色种类数倍；通知淡入 alpha 正确（补一个像素级单测）；
  同色不同透明度不再重建掩码；`pm` 表输出与浮点参考逐字节差 ≤1。
- 不做：自制 R8 图集（当前规模每字形一张 D2D 位图足够；先保正确性）、dithering。

### 3.5 度量（Metrics）

- **只回答一件事**：字形放哪、基线在哪、行盒多高、相位怎么吸。
- 现状：DWrite 排版 + CSS 行盒口径（`text.rs` 顶部与 `format_w` 的 half-leading）已逐像素校准，
  **不动**。要修的是「布局的分数坐标」到「栅格的整数坐标」之间的契约：
  - advance 一律用 DWrite 的（含 kerning），pen 累加保持分数；每个字形**落笔原点**吸到设备像素；
  - baseline 吸到设备像素；
  - `ink_center_bias*` / `ink_descent` 继续当视觉对齐工具，但挪进本模块并补 DPI 用例；
  - `ppem = size × ppd`，125% 下 14px → 17.5ppem，缓存键按 26.6 定点存，不按 DIP 存。
- 要做的决定：
  - **D5：相位。** 整像素吸附（现状）更锐，但字距有 ≤0.5px 抖动；1/4 px 相位
    （`rune-text/src/raster/windows.rs:21-26` 的 `glyph_x`）更贴 Chromium，但笔画略软、缓存 ×4。
    推荐 v1 保持整像素，把「长数字串相邻字形墨距 p90 ≤0.15px」作为升级触发条件。
  - 预览（0.9 缩放）：按有效缩放取 ppem，而不是画 1× 位图再让 D2D 重采样；这需要把
    `device_scale` 传进 `TextSpec`（当前预览单独 `dwrite_scope()`，见 `preview.rs:97-100`）。
- 验收：布局与现状逐元素位移 ≤0.5px；换行/省略/对齐结果不变；长数字串字距 p90 ≤0.15px；
  125%/150%（`MC_FORCE_DPI` 先跑，真机后补）无裁字、无变胖；预览与真卡墨量差 <6%。

## 4. Rune 怎么做的（能抄什么）

先纠正一个前提：**Rune 在 Windows 的默认路径不是 DirectWrite**，而是自己从轮廓积分覆盖率
（`WindfoilChromium`，GPU/CPU 双实现）；`DirectWrite` 只是显式可选的兼容模式
（`raster/coretext_match.rs:75-82`、`system/fonts.rs:292-293`）。我们该抄的恰好是那条**非默认**的
DirectWrite 路径：它把 `IDWriteGlyphRunAnalysis` 当 Skia 的 `SkScalerContext_DW` 用，和 mini-card
现在的「DWrite 排版 + 逐字形 A8」完全同构，不需要引入 GPU、图集分页或 dual-source。

一手代码证据（commit `9119285`；完整笔记见 [`rune-text-notes.md`](rune-text-notes.md)）：

| Rune 的实现 | 位置 | 对我们的含义 |
|---|---|---|
| **DirectWrite 恒用 `CLEARTYPE_3x1`**，再三通道平均成 A8；注释称原生灰阶只有 17 级 | `raster/windows/direct_write.rs:114-153` | **D2 的候选方案**；若成立，解释阶梯与 gain 表 |
| 8 张 `SkMaskGamma` 表，键是文字亮度的 3 bit 桶；`dst = 1-src`，`contrast = lin_dst` | `raster/windows/skia_gamma.rs:7-44` | **直接替换我们 4 张手写 LUT + gain** |
| 渲染模式按 `gasp` 选：≤20ppem 且有 TT 指令 → `NATURAL` + em 圆 1/64；否则 `NATURAL_SYMMETRIC`；`GRID_FIT_ENABLED` 恒开 | `direct_write.rs:114-115,269-282` | 覆盖率层的关键分支，现役钉死 `NATURAL_SYMMETRIC` |
| 相位 1/4 px（`floor((x+0.125)*4)/4`），进 `transform.dx`，也进 key 的 `subpx6/subpy2` | `raster/windows.rs:19-26`、`atlas.rs:32-42` | 若上相位，这是正确姿势；缓存 ×4 |
| 掩码进图集前就作用 gamma 表；u8→u8；量化 ties-to-even，无 dither、无 4bit | `direct_write.rs:150-153`、`outline/fill.rs:520-527` | 量化层：一次取整，掩码只存 alpha |
| 合成是预乘 src-over，`col = fill * pow(cov, e)`；DirectWrite 掩码 `e=1` | `render/shaders/glyph_compact.wgsl:83-100`、`blend.rs:4-14` | 我们 D2D 的预乘位图 blit 等价；一次查表即可 |
| 合成粗体只给「weight≥600 且面<600 且无 wght 轴」的字体：stroke `ppem×[1/24..1/32]` + fill 取 max，advance +1px | `system_weight.rs:91-122`、`synthetic_bold.rs:17-19,49-54,94-109` | 佐证：**合成是兜底，不是做层级的工具** |
| advance 不量化（`preserve_linear_metrics`）、baseline 取整、行高 floor、宽度 1/64px | `outline.rs:226-231`、`glyph_emit.rs:150-151,496-506`、`line_metrics.rs:23-41` | 度量层的口径参照：只量化位置，不量化 advance |
| 全套 Parley/skrifa/字体集/GPU 图集/10 种模式/多后端 | `rune-text` 其余部分 | 不需要；DWrite 已覆盖 shaping 与行盒 |

**如果只抄一件事**：`CLEARTYPE_3x1 → 平均成 A8` + `8 桶 Skia gamma LUT` + `gasp 分支`。
三者各约 40–60 行，合起来就是「Windows 上 Chromium 的灰阶文字为什么比裸 DirectWrite 好看」的实质。

**不值得照搬**：GPU 轮廓积分（Windfoil/Slug，1× 固定 DPI 用不上，还带来 CPU 逐位等价与 GPU 填掩码）；
dual-source LCD（D2D 原生支持 ClearType，不需要）；10 种模式 × 3 后端 × 预编译 shader；
图集分页 + sparse + 4 层淘汰（几百个 glyph 一页够）；跨进程掩码缓存；CoreText 复刻全链。

> 依据级别：上表「Rune 的实现」是代码直接读到；「DW 灰阶只有 17 级」是 Rune 注释里的说法，
> 未独立验证 —— D2 的 A/B 就是为了验它。Rune 本身未编译运行，其输出与 Chromium 的像素差也未实测。


## 5. 分阶段与分工

原则：**先证伪，再重构；先加开关，后换默认；每段一个文件，谁的文件谁写。**

| 阶段 | 内容 | 产出 | 负责 |
|---|---|---|---|
| S0 锁基线 | ✅ 11 行样张 + 5 页/9 卡基线可复现；`MC_TEXT_PIPE` 骨架；五模块桩与接口 | 基线 dump + 对比脚本 + 本文件定稿 | lead |
| S1 离线判定 | ✅ **已完成**：`CLEARTYPE_3x1`→平均 + gasp 分档 + Skia 8 桶表，11 行 × 3 方向 ±0.8% | [`S1-RESULT.md`](S1-RESULT.md)；**D2/D3 定案** | lead |
| S2 覆盖率 | ✅ 已交付并接线：`coverage.rs` gasp 解析 + CT 平均 + `Mask` | 开关下 A/B；掩码级单测 | s2-coverage |
| S3 混合 | ✅ 已交付并接线：`blend.rs` 8 桶表 + 预乘查色表 | 11 行 ±3%；`gain=1` 仍达标 | s3-blend |
| S4 字重 | ✅ 已交付并接线：`weight.rs` CSS 选面；旧分支待 S7 删 | 全仓只剩时钟 600；逐像素不变 | s4-weight |
| S5 量化 | ✅ 已交付并接线：`quant.rs` alpha-only 缓存、键、预乘表 blit | 缓存条目/内存统计；alpha 单测 | s5-quant |
| S6 度量 | ✅ 已交付并接线：`metrics.rs` ppem/half-leading/吸附；预览 scale 待 S7 | 125/150% 模拟通过；字距 p90 | s6-metrics |
| S7 收尾 | ✅ 已完成：删 FT/`freetype-sys`/`mask_dump`/粗体补丁/旧开关；预览按有效 ppem；canonical 文档已更新 | 一条管线 + 一份文档；样张/卡片输出逐字节不变 | lead |

### 5.1 S1 怎么跑（不碰产品代码，一天内出结论）

1. 给 `minicard-bin --probe text-specimen` 加隐藏参数 `--dump-masks <dir>`：对 11 行样张每个字形，
   分别用 **(a) `GRAYSCALE` + `ALIASED_1x1`**、**(b) `CLEARTYPE_3x1` → 三通道平均** 导出原始 A8
   （未过 LUT、未乘 gain、未上色）+ bounds + pen 位置，落 PNG + JSON。
   两种取法各存一份，顺带统计每张掩码的 distinct levels（验「17 级」）。
2. Python `s1_blend.py`：拿同一组掩码，按四种模型合成到浅底/深底：
   现状（FT LUT × `dw_gain`）、纯 sRGB、Skia 8 桶（dst=1−src）、Skia 8 桶 + 真实背板亮度；
   输出每行 `ink` / 边缘宽度 / 与 Chromium 的 Δ。
3. 参考图：复用 `chrome_text_ui.png`；补一张 11 行 × 浅/深两底的 headless Chromium 灰阶截图
   （同字体、同字号、同版面，1×）。
4. 判定：哪个模型在 11 行上 max|Δink| 最小、且**不需要按字号分支**；同时看 (a)/(b) 两种掩码
   哪一组更贴参考。产出 `S1-RESULT.md`，直接拍 D2/D3。
5. 回退：若两种掩码都达不到 ±3%，说明偏差在 DWrite 本身，方案改为「接受 Chromium 基线差 +
   只保留一档有文档的修正」，不回到逐字号 gain。

并行约束：
- S1 不依赖 S0 的代码，今天就能开工；**S2/S3 必须等 S1 的结论**，否则又是在猜。
- S4 与 S6 可独立开工；S5 依赖 S3 的表接口。
- `native/minicard-draw/src/text.rs`（spine）只由 lead 改，避免五条线抢同一文件；
  每条线只新增/修改自己的一个文件 + 自己的测试。
- 合并顺序：S2 + S3 同一分支（覆盖率与混合必须一起看才可判）；S4 → S5 → S6 各自可独立合并。

## 6. 验收与护栏

指标沿用 12-06 的三把尺子，不新造：

| 指标 | 口径 | 阈值 |
|---|---|---|
| 墨量 `ink` | 文字带内 Σ(255−luma) | 与 Chromium 灰阶差 ≤3%（每行、每方向） |
| 边缘宽度 p50 | 10–90% 过渡 | ≤ Chromium + 0.1px |
| 阶梯能量 | 平均二阶差分 | ≤ 现役 1× 基线 |
| 布局 | 逐元素 bbox | 位移 ≤0.5px，换行/省略不变 |
| 字距 | 长数字串相邻墨距 p90 | ≤0.15px（超了才上 1/4 相位） |
| 性能 | 主窗 paint p50 | ≤4ms |

护栏：
- 启动日志一行：`text pipe: coverage=dw-clear3x1 blend=skia8 quant=a8 pipe=new luts=8`，A/B 一眼可辨。
- `MC_TEXT_PIPE=old|new` 保留到验收后一个版本；`MC_TEXT_RASTER=ft|dwrite` 先保留，S7 删。
- 任何按字号/字重的增益分支进代码前必须过一关：**「换个字号还要重标吗？」** 要重标就说明打错层。
- 真实显示器 125%/150%、混合 DPI、彩色 emoji 三项列为本期已知未验。

## 7. 风险

| 风险 | 影响 | 处理 |
|---|---|---|
| D2 假设不成立（灰阶 A8 其实更好） | 覆盖率方向要改回 GRAYSCALE | S1 先 A/B，产品代码不动 |
| Skia 表 + 补背景假设在玻璃卡上偏轻/偏重 | 卡片观感 | v1 以 Chromium 为准；v2 传真实背板色做增强 |
| 1/4 相位让主干变软 | 小字锐度 | 默认不加；用字距指标触发 |
| D2D `DrawBitmap` 与 Skia 浮点混合差 1 LSB | 逐像素差 | 用预乘表 + 一次取整压到 1 LSB，验收按比例而非逐字节 |
| 五条线并行改同一文件 | 冲突 | 文件所有权 + spine 只由 lead 改 |
| 雅黑只有 400/700，层级仍靠字号/明度 | 设计限制 | 已由 typography-system v3/§6 定案，不在本期 |

## 8. 已拍板（2026-12-11，S1 后）

1. **目标口径**：不是像素级复刻 Chromium，而是「**不再有文字问题、看着清晰**」；
   Chromium Windows 灰阶作为参考基线（墨量 ±3%、边缘/阶梯不劣于它），用来量「清晰」，
   不要求逐像素相同。
2. **覆盖率源（D2）**：`CLEARTYPE_3x1` → 三通道平均 A8；渲染模式按字体 `gasp` × 设备 ppem 选；
   弃用 `GRAYSCALE` + 固定 `NATURAL_SYMMETRIC`。S1 实测 11 行 × 3 方向 ±0.8%。
3. **混合（D3）**：Skia `SkMaskGamma` 8 桶表，`dst=1-src`、`contrast=1.0×lin(dst)`；
   删除 FT LUT、粗体 LUT/trim、`dw_gain` 与一切按字号/字重的分支。
4. **字重（D4）**：只选真字面；15/700 的「糊/缺横画」由覆盖率+混合解决，不保留专用 LUT。
5. **相位（D5）**：v1 整像素；长数字串字距 p90 ≤0.15px 不达标再上 1/4 px。
6. **分工**：S2 覆盖率、S3 混合、S4 字重、S5 量化、S6 度量五条线并行（文件所有权见 S1-RESULT §5）；
   lead 负责 `text.rs` spine、接线、默认切换、真机 A/B 与收尾。

## 9. S7 收尾记录（2026-12-11 晚）

**删除**：`native/minicard-draw/src/ft.rs`（整个 FreeType 路径）、`freetype-sys` 依赖、
`mask_dump.rs`（S1 临时探针）、`text.rs` 的 `SMALL_EMBOLD` / `LATIN_TITLE_*` / `latin_word_ranges` /
`latin_family` / `embold_weight`、`ft.rs` 的 `hint_mode_bold` / `bold_trim` / `LIGHT_BOLD` /
`DARK_BOLD` / `ink_lut`、`main.rs` 的 `MC_SMALL_EMBOLD` 与 `MC_TEXT_RASTER` 设置、
`native_main.rs` 的 `MC_TEXT_RASTER` / `MC_FT_HINT` 设置与日志分支、`install_params3` /
`MC_TEXT_MODE` 实验、`preview.rs` 的 `dwrite_scope()`。

**新增**：`Gfx::text_scale`（`set_anim_transform` 写入、`reset_transform`/`begin` 归 1），
`dw.rs` 用「有效 ppd = 位图 ppd × text_scale」栅格、位图源矩形仍按位图 ppd，预览 0.9/1.4×、
通知 pop 等缩放内容现在按有效设备像素栅格后 1:1 上屏，不再让 D2D 重采样。

**验证**：
- `text-specimen` 360×400 dump 与 S7 前**逐字节相同**；
- `clock` 卡 dump 与 S7 前**逐字节相同**；
- `minicard-draw` 109 tests、`minicard-cards` 153 tests、`minicard-shell` 4 tests 全过；
- 主窗 desk 页预览区与删前差 MAE 1.5（仅预览文字，按有效 ppem 后更锐），右侧面板 0 差异。

**未做**：彩色 emoji 的 `TranslateColorGlyphRun`（仍是整 run 回退 D2D）、真实 125%/150% 显示器
复验、输入框（原生 EDIT）统一。
