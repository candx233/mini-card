# S1 结果：覆盖率来源 × 混合模型（2026-12-11）

> 目标：在不改产品绘制的前提下，判定「DWrite A8 取法 + 覆盖率→像素曲线」哪一组能复现
> Chromium Windows 灰阶，从而决定 D2/D3，并把 `dw_gain` 这类按字号补丁判死刑或留活口。
> 结论：**ClearType 3x1 → 三通道平均 + gasp 选模式 + Skia mask gamma**，11 行 × 3 个颜色方向
> 全部落 **±0.8% 墨量**内，w50 与 Chromium 完全相同，且**不需要任何按字号/字重的增益**。
>
> 证据目录：`.engineering/font-render-20261211/s1/`；方案：[PLAN.md](PLAN.md)。

## 1. 方法

1. **原始掩码导出**（临时探针，已随接线移除）：`minicard-draw/src/mask_dump.rs` + `dw.rs` 的
   `MC_DW_DUMP_MASKS=<dir>`。对 `--probe text-specimen` 的每个字形，在**过 LUT、上色之前**
   导出 5 份 A8 + `masks.jsonl`（gid / ppem / weight / 颜色 / 设备像素落点 / bounds）：
   - `gray_drawn`：现役取法（`GRAYSCALE` + `ALIASED_1x1` + `NATURAL_SYMMETRIC`）
   - `gray_nat` / `gray_sym`
   - `ct_nat` / `ct_sym`：`CLEARTYPE_3x1`，三通道平均成 A8
2. **Chromium 参考**：同版面 HTML（11 行、同字号/行高/字重），Edge headless
   `--disable-lcd-text --force-device-scale-factor=1 --window-size=360,400`，三个方向：
   白字 `#1E2026`、黑字 `#FFFFFF`、`#4F5865`（bucket 2）on `#F7F8FA`。
3. **离线合成**：Python 按 4 种覆盖率 × 多种曲线合成回 360×400，逐行量 `ink` / `w50` / `stair`，
   与 Chromium 比。脚本：`s1_analyze.py` / `s1_matrix.py` / `s1_gasp.py` / `s1_muted.py` / `s1_summary.py`。

复跑：

```bat
cd native\minicard-bin
set MC_TEXT_RASTER=dw
set MC_DW_DUMP_MASKS=F:\mini-card\.engineering\font-render-20261211\s1\masks
minicard-bin.exe --probe text-specimen --w 360 --h 400 --ss 1 --no-glass --dump ..\..\.engineering\font-render-20261211\s1\dw_current.bgra
python ..\..\.engineering\font-render-20261211\s1\s1_summary.py
```

## 2. 关键发现

### 2.1 现役灰阶掩码只有 17 级 —— Rune 的注释被证实

| 掩码 | 非零 distinct levels | 说明 |
|---|---:|---|
| `gray_sym`（现役） | **16** | 取值 16/32/48… 按 16 一档，17 含 0 —— 正是 Rune 注释说的「17 levels」 |
| `gray_nat` | 8 | 按 32 一档 |
| `ct_nat` | 23 | gasp 选 NATURAL 时 Chromium 用的就是这档 |
| `ct_sym` | **252** | 全 8 bit 渐变 |

**现役路径的问题不是「墨量不够」，是覆盖率分布被量化到 16 级 + 用 FT 的 LUT 去校它**；
`dw_gain` 的 10 段增益就是在补这个分布差，换字号/DPI 必须重标。

### 2.2 正解：gasp 选模式，而不是全程 `NATURAL_SYMMETRIC`

按雅黑 `gasp`（Regular ≤21ppem、Bold ≤16ppem → `NATURAL`；以上 → `NATURAL_SYMMETRIC`），
逐字形选模式后，`CLEARTYPE_3x1` 平均再过 Skia 曲线：

| 方向 | 总墨量 Δ | 最大单行 Δ |
|---|---:|---:|
| 白字 / `#1E2026` | **−0.20%** | 0.61% |
| 黑字 / `#FFFFFF` | **−0.23%** | 0.53% |
| `#4F5865`（bucket 2）/ `#F7F8FA` | **−0.47%** | 0.76% |

逐行：A −0.1 / B −0.1 / C −0.5 / D +0.2 / E +0.3 / F −0.6 / G −0.2 / H +0.2 / I +0.1 / J −0.0 / K +0.1（深底 %）。
**没有用任何字号/字重的 gain。**

对照矩阵（深底白字，同一条 Skia 曲线）：

| 覆盖率来源 | 典型行 Δ |
|---|---|
| `gray_sym`（现役） | D −9.0%、C −4.5%、E +17.2%、K +6.0% |
| `ct_sym`（全程对称） | A +6.2%、E **+22.3%**、K +10.1% |
| **`ct_nat`（gasp 选）** | 全部 ≤0.5%（除 F/G，按 gasp 应走 sym） |

→ **两条都错**：灰阶分布不对；全程 CT 对称在 ≤21ppem 又过重。必须按 `gasp` 分档。

### 2.3 锐度：新方案与 Chromium 同档，现役小字更毛、粗体更平

| 行 | stair：Chromium | stair：新方案 | stair：现役 |
|---|---:|---:|---:|
| C 13/400 | 1.122 | **1.151** | 1.288 |
| D 11/400 | 1.108 | **1.109** | 1.321 |
| I 14.5/400 | 1.160 | **1.157** | 1.328 |
| J 12/400 | 1.015 | **0.986** | 1.176 |
| E 15/700 | 0.892 | **0.879** | 0.659 |
| K 13.5/600 | 0.954 | **0.948** | 0.855 |

- 小字：现役 stair 高 15–20% → 更毛、阶梯更明显（`dw_gain` 补墨掩盖了墨量，掩不住分布）。
- 粗体：现役 stair **低** 0.23 → 更平、字腔更糊（历史「强/调缺横画」「字腔糊死」的量化解释）。
- `w50` 11 行全部与 Chromium 相同（2.00 / 3.00）。

### 2.4 像素级

深底白字整页：新方案 MAE **2.30**、`|Δ|≤2` 占 **96.01%**；现役 MAE **4.25**、92.31%。
残余差异集中在边缘 1–2 级，来自 CT 平均/取整细节，不影响墨量与锐度结论。

## 3. 判定

- **D2（覆盖率）**：改用 `CLEARTYPE_3x1` → 三通道平均成 A8；`rendering_mode` 必须按**字体的
  `gasp` 表 × 设备 ppem** 选（`NATURAL` / `NATURAL_SYMMETRIC`），`GRID_FIT_MODE_ENABLED` 恒开。
  不再使用 `GRAYSCALE` + `ALIASED_1x1`。
- **D3（混合）**：Skia `SkMaskGamma`：8 张表按键字色 3-bit 亮度桶；`dst = 1 − src`，
  `contrast = 1.0 × srgb_decode(dst)`；`table[i] = round((E(lin_src·a1 + (1−a1)·lin_dst) − dst)/(src − dst) × 255)`。
  **删除** FT `ink_lut`、`LIGHT_BOLD/DARK_BOLD`、`bold_trim`、`dw_gain` 以及按字号/字重的一切分支。
- **D4（字重）**：维持 PLAN 的「只用真字面」；15/700 与 13.5/600 的现役偏平是覆盖率/混合问题，
  不是需要专门 LUT 的问题 —— 换对取法后自然对齐 Chromium。
- **D5（相位）**：本轮所有字形落点都是整像素（CSS 位置整数、CJK advance 整数），**没有验证相位**；
  v1 继续整像素，长数字串字距不达标再上 1/4 px。
- **实施注意**：`CLEARTYPE_3x1` 的 bounds 常比灰阶宽 1px（左缘 −1），落点必须用**该变体自己的 bounds**；
  已验 dx=dy=0 时像素最优，不能沿用灰阶 bounds。

## 4. 未验证 / 风险

- 只测了 **雅黑 400/700、96 DPI、11–72px**；125%/150% 下 ppem = size×1.25，gasp 阈值必须按
  **设备 ppem 现算并读字体 `gasp` 表**（不能像探针这样写死 21/16）。
- 颜色只测了 3 个方向 / 3 个 bucket（0/2/7）；强调色、彩色底、玻璃背板未测。
- 参考是 Edge headless（Chromium）；应用内 WebView2 与真机 DWM 后处理未复核。
- 相位、彩色 emoji、字体回退、输入框（原生 EDIT）不在本轮。
- 探针目前每帧重复导出（3 帧），Python 用 `max` 合成，不影响结论；正式实现不需要。

## 5. 交接：5 条线

| 线 | 输入（已冻结） | 交付 | 不许动 |
|---|---|---|---|
| 覆盖率 | 本文件 §2.2/§3 的取法与 gasp 规则 | `coverage.rs`：`Mask` + `raster(job)` + gasp 解析 + 单测 | `text.rs`（lead 接线） |
| 混合 | §3 的 Skia 表公式 | `blend.rs`：8 桶表 + 预乘查色表 + 单测（桶/端点/monotonic） | 其它文件 |
| 字重 | PLAN §3.3 | `weight.rs`：CSS Fonts 4 选面 + 审计清单（待删分支） | 删除操作（lead 统一做） |
| 量化 | PLAN §3.4 + 本文件「bounds 用变体自己的」 | `quant.rs`：alpha-only 缓存键 + 预乘表 blit + alpha 折叠单测 | `text.rs` |
| 度量 | PLAN §3.5 | `metrics.rs`：ppem/gasp 分档、pen/baseline 吸附、overhang、DPI 用例 | `text.rs` |

## 6. 接线结果（lead，2026-12-11 14:00）

`dw.rs` 已整体换成五段式：`coverage::raster`（CT 3x1 + gasp）→ `quant::MaskCache`（alpha-only）
→ `blend::premul_table` + `quant::shade`（一次取整）→ D2D 位图。`dw_gain` / `dw_lut` / 灰阶
`CreateGlyphRunAnalysis` 全部删除。`--probe text-specimen` 实跑（`MC_TEXT_RASTER=dw`）：

| 行 | Δink | w50 Δ | stair Δ |
|---|---:|---:|---:|
| A 16/400 | −0.13% | 0.0 | +0.009 |
| B 15/400 | −0.08% | 0.0 | +0.002 |
| C 13/400 | −0.48% | 0.0 | +0.029 |
| D 11/400 | +0.22% | 0.0 | +0.000 |
| E 15/700 | +0.36% | 0.0 | −0.012 |
| F 72/700 | −0.61% | 0.0 | +0.014 |
| G 68/400 | −0.18% | 0.0 | +0.012 |
| H 17/400 | +0.21% | 0.0 | +0.000 |
| I 14.5/400 | +0.09% | 0.0 | −0.003 |
| J 12/400 | +0.09% | 0.0 | −0.033 |
| K 13.5/600 | +0.09% | 0.0 | −0.006 |

**最差行 0.61%，无任何按字号/字重的增益。** 复跑：`s1_verify_dump.py <新 dump>`。
`minicard-draw` 单测 110 passed。S4（`weight.rs` 选面）与 S6（`metrics.rs` 的 half-leading/吸附）
也已在同一轮接进 `text.rs` / `dw.rs`，行为逐位不变。

> 复跑 S1 的原始掩码导出需要从本次改动前的 `dw.rs` 取回调用（`mask_dump.rs` 仍在库里，
> 但已不挂在绘制路径上）；日常回归用 `s1_verify_dump.py` 对真实 dump 即可。

**接线时踩到的一个坑（已修）**：DWrite `IDWriteFontFace::TryGetFontTable` 在本机按
**内存字节序**解析 tag（`'gasp'` 要传 0x70736167；标准形式 0x67617370 返回 `exists=false`）。
`coverage::font_table` 现在两种字节序都试；找不到 gasp 时会错误地落进「无 hint → 全对称」，
表现为所有小字都变成 `ct_sym`（E +22%、K +10%）。
