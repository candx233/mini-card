# Mini Card 液态玻璃分层材质重构方案

> 日期：2027-01-01（Asia/Shanghai）
> 状态：**讨论定稿，待实施；用户已确认方向（“没什么大问题了，可以按这个方案来”）。本文只写方案，不含实现改动，仓库尚未开工。**
> 关联：[液态玻璃生产实现方案 §10](2026-12-28-liquid-glass-production-implementation.md)、[主界面行槽/去说明与卡片调校记录（2027-01-01）](../evidence/row-slot-and-card-tuning-2027-01-01/README.md)、[液态玻璃进展总结](../liquid-glass-progress-summary.md)、[视觉效果标准](2026-12-26-liquid-glass-visual-standard.md)。样张与参考：`.oil-ui/liquid-glass-samples/references/primary-control-center-olive.png`、`.oil-ui/liquid-glass-samples/oss-prototype/`（本地，不进发行）。

## 1. 背景与问题

2027-01-01 用户对当前液态玻璃卡片的反馈：

- 模糊与整体视觉效果离基准图还差一些（重霜后仍有清晰原图混入、发灰发闷、边缘像硬白描边）；
- **过渡不是圆润丝滑的，是有棱有角的感觉**；
- 液态玻璃的模糊不完全是高斯模糊；
- “好像没有实现折射和 UV 扭曲”。

对当前代码（提交 `561488c` 之后）的只读核对结论：

1. **当前视觉 pass 只有三类**：`probe_ps`（64×36 变化探针，不算视觉层）；`blur_ps.hlsl` 横向 + 纵向两个 1D 高斯（全屏 float32，场景空间，按 σ 复用，每个不同 σ 一组）；每表面一个融合 `surface_ps.hlsl`（SDF 圆角 AA → 球冠 dome + 边缘液唇位移 → RGB 分离采样 Sharp/Frost + clarity 混合 → 饱和度/吸收/散射/亮度/整面护栏 → 水线/倒角/指针光）。**视觉上只有“霜化 + 单 pass 融合”两层，逻辑上没有层边界。**
2. **“有棱有角”在代码里有四个具体来源**：
   - `surface_ps.hlsl` / `dome_gradient` 的 dome 用 `rho = |rel| / min(halfW, halfH)` 再 `clamp(rho, 0, 1)`。对 240×120 DIP 的卡，半高 60 以外（左右两侧大片区域）`rho` 直接顶 1，位移由径向渐变变成恒定向内平移，半径 60 处位移场导数不连续 → 圈状折痕。
   - `sd_outward` 在 `q.x == q.y` 的中轴线上返回零向量，两侧在水平/垂直法线之间跳 90°；这条中轴线在卡角部距边界约 21 DIP，正落在 22 DIP 液唇带内 → 对角折痕。菜单（半径 12 DIP < 液唇带宽 14 DIP）更明显。
   - 高光是贴轮廓的硬线：`rim` 峰值就在 `d_in = 0`，被 1 px AA alpha 直接切断；`bevel` 的 `max(facing, 0)` 在背光侧有一阶导折点。体部与边缘之间只有“常数 + 窄带”两档，没有连续体积明暗梯度。
   - 整面只有一个 `clarity` 同时控制体部和边缘的清晰样本比例：2027-01-01 调参后 Card `clarity` 已降到 0.12/0.08（88%–92% 是 σ9.5/10.5 DIP 的糊图），糊度与可见折射只能二选一。
3. **折射/UV 位移代码里有，但实际不可见**：`surface_ps.hlsl` 的 `disp = dome + inward * bend * band` 会位移 Sharp/Frost 的采样坐标并做 RGB 分离。数值上 240×120 的 Clear 卡 `dome_peak = 0.72 × 0.22 × 60 ≈ 9.5 px`、液唇 8 px、带内最大位移约 17.5 px；但被 0.12/0.08 的 clarity 重霜化吃掉；色散 3.5% 只在液唇带内，最大 R/B 分离约 1 px（典型 0.5 px），低于可见阈值；位移方向只有向内径向/法向偏移，没有整面二维扭曲。
4. **模糊模型过于单一**：当前是 sRGB 编码空间里的单一固定 σ 可分离高斯（全屏、场景空间、按 σ 共享）。没有线性光扩散、没有随厚度/位置变化的模糊、没有边缘轻霜/清晰折射带，也没有颗粒。
5. **目标口径统一**：曾把“橄榄基准图（重霜、几乎无折射）”与“样张/Apple（边缘弯光、整面轻扭曲）”并列为两个选项；用户指出本质差不多。正确理解是：**同一套模型的不同强度点**——背景本身虚化时折射自然不显现，背景有硬结构时边缘弯光自然可见；体部重霜与边缘可见折射通过拆分 clarity 即可同时成立。不再做两条目标线。

### 1.1 不做 / 不换的东西

- 不换 WGC 采集 + 独立 D3D11 单例运行时 + NT 共享纹理 + 每窗 D2D/WUC 的总体架构；不迁 WebView/React；不 hook DWM。WGC 只供原始帧，模糊/折射/色彩全部自研的现状保持不变。
- 不重写 D2D 前景文字/图标绘制与命中；前景仍不参与折射变形。

## 2. 目标

> **圆润丝滑过渡第一优先；体部是有色柔霜；边缘有连续体积明暗和克制的可见弯光；文字/图标始终清晰；按角色调强度，一套模型。**

- 消除第 1 节列出的几何/光照折点与折痕，位移场、明暗过渡在整面（直边、圆角、角隅）C1 连续。
- 模糊与折射分层：体部重霜 + 边缘轻霜/清晰折射带，两种观感在同一块玻璃上同时成立。
- 物理相关部分（模糊、采样混合、色彩）统一到线性光，高光/编码输出在最后做。
- 材质参数按层归属、按层可测/可开关对照；CPU 参考与 HLSL 继续逐像素对齐（golden ≤1 码值）。

## 3. 目标分层架构（L0–L8）

```
L0 采集与门控   WGC 原图 capture + 64×36 探针 + WDA 排除              （不变，独立 pass）
L1 背景预处理   sRGB→线性光 解码/统一色彩空间                          （并入 L2 横向 blur，无额外 pass）
L2 霜化/扩散    线性光双档可分离高斯：体部重霜 heavy + 边缘轻霜 light   （场景空间，独立 blur pass，按 σ 共享）
L3 透镜几何    SDF → 椭圆平滑 dome + 平滑 min 液唇 → 连续位移场 + 色散 （每表面，surface pass 内）
L4 折射采样    位移坐标采样 sharp / heavy / light；body clarity 与 rim clarity 分开（每表面，surface pass 内）
L5 体色与体积  线性光饱和度/吸收/散射 → 内阴影体积 → 输出到编码           （每表面，surface pass 内）
L6 光与高光    平滑包裹光照的 rim/bevel + 指针光斑/镜面（sRGB 域叠加）     （每表面，surface pass 内）
L7 可读性      线性光亮度护栏（本轮保持整面策略，独立成阶段）             （每表面，surface pass 内）
L8 前景与合成  D2D 文字/图标保持清晰 → WUC 上屏                         （本轮不变）
```

**Pass 排布**：只有 L2 需要独立多 pass（每个霜化档每个 σ 跑横+纵两个全屏 pass，场景空间共享）；L3–L7 依旧融合在**一个** `surface_ps` 里，但按层拆函数、参数按层分组（uniform 用现有保留槽位承载，常量缓冲仍 192 字节），可单测、可出分层对照图。以后要加需要读邻居像素的层（辉光、屏幕空间反射、颗粒后处理）才加 pass。

## 4. 每层设计

### 4.1 L1 背景预处理 + L2 霜化（线性光、双档）

- **线性光**：`blur_ps.hlsl` 用宏 `LIQUID_BLUR_DECODE` 编两份字节码：
  - `blur_ps_decode.cso`：横向 pass，`capture`（BGRA8 UNORM，sRGB 编码）每个 tap `Load` 后先 `s2l` 解码再加权，输出线性光到 `temp`；
  - `blur_ps_linear.cso`：纵向 pass，`temp`（已是线性）直接加权，输出线性光到霜化纹理。
  - 霜化纹理保持 `R32G32B32A32_FLOAT`；sharp 仍是原始捕获纹理，surface shader 采样后解码。
  - 现有 `s2l/l2s` 分段公式不变（0.04045/12.92 与 ((v+0.055)/1.055)^2.4）。
- **双档霜化**：`frost_sigma_dip`（体部重霜，沿用现有值/共享规则）+ 新增 `edge_frost_sigma_dip`（边缘轻霜，0.5–6.0 DIP，默认 1.4–2.2 DIP 见 §5）。
  - `ThreadGpu` 新增 `edge_frost_tex / edge_frost_srv / edge_frost_rtv`；`temp` 在重霜与轻霜之间串行复用。
  - 变化帧候选表面按 `(heavy σ, light σ)` 排序；运行时缓存 `frost_heavy_sigma` 与 `frost_light_sigma`，同值不重跑；`changed` 时两者都清空。每表面先非阻塞 `AcquireSync` 成功后再按需跑 blur，再跑 surface pass。
  - `stats.txt` 的 `frost_blur_passes` 维持“每跑一次 2D 模糊（横+纵）计 1”的口径，双档后数量会上升，属预期。
- **性能/内存**：1080p 下新增一张全屏 float32 纹理（约 33 MB，总 GPU 占用约 107 MB：capture 8 + temp 33 + heavy 33 + light 33）；轻霜 σ 小、核半径小，额外 blur 成本低。若实测超预算，下一步再评估 heavy 半分辨率/半浮点优化（不在本轮先做）。
- 本轮不加颗粒/噪声（procedural noise 的 CPU/GPU 逐像素一致性风险留到单独一层时再评估）。

### 4.2 L3 透镜几何（连续位移场）

替换 `dome_gradient` / `dome_displacement` / `sd_round_box_outward` 组成的旧场，改用解析连续场（CPU 与 HLSL 同式；符号约定：`rel = px - active_rect_center`，`half = 活动矩形半宽高`，`a = min(half.x, half.y)`，向内采样 = 采样坐标移向表面内部）：

**① 体部椭圆 dome（无 clamp 折痕）**

```text
rho   = min( sqrt((rel.x/half.x)^2 + (rel.y/half.y)^2), 1 )
w     = smoothstep(0, 1, rho)            // 3ρ² − 2ρ³，两端导数 0
dirn  = (|rel| > 1e-6) ? rel/|rel| : (0,0)
body  = -dirn * dome_peak_px * w          // dome_peak_px = dome_depth * curvature * a（沿用原换算）
```

- 椭圆归一化让宽卡左右两侧也保持渐变，不会像圆形 `rho` 那样提前饱和；`rho≥1` 处 `smoothstep` 导数为 0，角部饱和也 C1；中心 `w=O(ρ²)`，`body` 连续趋 0。
- 最大位移斜率 `1.5 · dome_peak_px / a = 1.5 · dome_depth · curvature`，保留斜率预算 `MAX_DOME_SLOPE = 0.40`：`dome_depth ≤ min(1, 0.40/(1.5·curvature))`（`curvature=0.22` 时上限约 1.21，不缩现有配方）。

**② 边缘液唇（平滑 min 距离 + 梯度方向，无中轴线跳变）**

```text
sx  = half.x - |rel.x|                   // 到左右边的距离（表面内 ≥0）
sy  = half.y - |rel.y|
eps = 0.5 * bend_width_px                // 角部平滑半径
diff = sx - sy
sq   = sqrt(diff*diff + eps*eps)
ds   = 0.5 * (sx + sy - sq)              // 平滑 min(sx, sy)，处处 C∞ 除 |x|/|y| 轴线外光滑
t    = clamp(ds / bend_width_px, 0, 1)
band = 1 - t*t*(3 - 2*t)                 // 轮廓处 1 → 带内缘 0，两端导数 0
// ds 的向内梯度（单位方向归一化后使用）
gx = 0.5 * (-sign(rel.x)) * (1 - diff/sq)
gy = 0.5 * (-sign(rel.y)) * (1 + diff/sq)
n_in = normalize(gx, gy)                 // 退化时 (0,0)
men  = n_in * bend_px * band
disp = body + men                        // 最终位移场（px）
```

- 位移方向来自平滑 `min` 距离的解析梯度：直边是法向、角部连续转成 45° 对角，不存在“水平/垂直法线二选一”的跳变；`band` 两端导数为 0，带边不产生折线。`x=0` / `y=0` 轴线在带内的法线跳变点只可能出现在深内部（`ds ≥ min(half)`，对现有全部角色均大于液唇带宽），不影响带内。
- 折叠预算：液唇斜率预算沿用 `1.5·bend/width ≤ MAX_MENISCUS_SLOPE=0.5`（bend 上限由宽度推），数值上限 `MAX_BEND_DIP=22` 不变。

**③ 色散按位移量比例（不再只在液唇带内）**

```text
dw   = clamp(|disp| / max(bend_px + dome_peak_px, 1e-3), 0, 1)
cR   = base + disp * (1 - dispersion * dw)
cG   = base + disp
cB   = base + disp * (1 + dispersion * dw)
base = capture_origin + px
```

纯色背景仍然不会凭空上色（位移为 0 或背景无梯度）；强对比结构穿过体部或边缘时按局部位移量出现一致色边。

### 4.3 L4 折射采样与清晰度分配

- 位移坐标分别采样 `SharpTex`（t0，sRGB 编码，采样后 `s2l`）、`HeavyFrostTex`（t1，线性）、`LightFrostTex`（t2，线性）。
- 每通道：
  ```text
  body_c = mix(heavy, sharp, body_clarity)      // body_clarity = 原 clarity
  rim_c  = mix(light, sharp, rim_clarity)       // 新增 rim_clarity
  seen_c = mix(body_c, rim_c, band)             // band 复用 L3 液唇权重（轮廓 1 → 带内缘 0）
  ```
- 效果：体部保持重霜（Card 0.12/0.08 不变）；液唇带内改用轻霜 + 高清晰度（0.50–0.72），高对比背景穿到边缘时可见真实弯折与轻微色边，同时文字前景不受影响。

### 4.4 L5 体色与体积（线性光）

```text
y      = dot(seen, W)                              // 线性亮度 W = 0.2126/0.7152/0.0722
y_e    = l2s(y)                                    // 仅用于阈值判断
vivid  = max(y + (seen - y) * saturation, 0)       // 线性空间饱和度
lit    = vivid * (1 - absorption * 0.55)
temp   = smoothstep(0.18, 0.75, y_e)
scatter_target_enc = [0.58+0.15*temp, 0.62+0.10*temp, 0.68+0.01*temp]
scatter_lin        = s2l(scatter_target_enc)       // 中性散射目标色换算到线性
milk   = clamp(scatter * smoothstep(0.06, 0.40, y_e), 0, 0.6)
tinted = clamp(lit + (scatter_lin - lit) * milk, 0, 1)
```

- **内阴影/体积（新增）**：`n_out = -n_in`（L3 平滑外法线），`facing = clamp(dot(n_out, light), -1, 1)`；背光权重 `back = smoothstep(0.15, 0.95, -facing)`；厚度带权重 `sh_band = B(ds / inner_shadow_width_px)`（`B(t)=1−smoothstep(clamp(t,0,1))`，与 band 同形）；`shadow = 1 − inner_shadow · back · sh_band`，在**线性域**乘到经过护栏（L7）后的 `base_lin` 上，再做 `l2s` 编码。给背光侧边缘一层柔和体积暗部，避免只剩一圈亮线。
- **亮度**：`l2s` 编码之后、高光之前相加（旧版在护栏前加，差异很小；配方值沿用 0.022/0.012 等，实拍后再校准）。
- **L7 护栏**：独立阶段，在线性域对 `tinted` 做 `k = min(1, luma_guard / max(luma, 1e-5))`，`guarded = tinted*k`，`base_lin = tinted + (guarded - tinted)*guard_strength`；语义与本轮策略不变（整面上限），只把代码拆成独立函数。局部护栏 + 低分辨率背景统计给前景（L8 自适应墨色/局部衬底）留到下一个阶段（见 §9）。

### 4.5 L6 光与高光（圆润过渡）

- 全部改用 L3 的平滑外法线 `n_out` 与平滑包裹光照，去掉 `max(facing, 0)` 与线性 `facing` 的折点：
  ```text
  dir_mod    = 0.42 + 0.58 * smoothstep(-0.9, 0.9, facing)
  bevel_mod  = 0.35 + 0.65 * smoothstep(-0.8, 0.9, facing)
  boost      = 1 + 0.30*press + 0.12*hover
  rim        = sheen * exp(-(d_in / sheen_width)^sheen_falloff) * dir_mod * boost
  bevel      = bevel_alpha * exp(-(d_in / bevel_width)^1.4) * bevel_mod * boost
  ptr_glow   = glow * pointer_on * exp(-(pd2 / glow_radius²) * glow_falloff * 2) * boost
  spec_term  = specular * pointer_on * exp(-pd2 / spec_r²) * boost
  hi_col     = lerp((0.86,0.93,1.0), (1.0,0.985,0.96), smoothstep(0.10, 0.70, y_e))
  hi         = clamp(hi_col * (rim + bevel + ptr_glow + spec_term), 0, highlight_max)
  out_enc    = clamp(base_enc + hi, 0, 1)           // 高光仍在 sRGB 编码域叠加，保持之前调好的观感
  ```
- `d_in = max(-sd, 0)` 仍由圆角 SDF 提供，用于高光衰减距离。
- 颗粒/噪声本轮不做；在 `surface_ps.hlsl` 注释中预留 L6 扩展点。

## 5. 配方参数与 uniform 契约

### 5.1 `OpticsRecipe` 新增字段

| 字段 | 范围/夹紧 | 说明 |
|---|---|---|
| `rim_clarity` | `[0, 0.75]` | 液唇带内清晰样本权重（`mix(light_frost, sharp, rim_clarity)`）；原 `clarity` 语义收窄为体部 clarity |
| `edge_frost_sigma_dip` | `[0.5, 6.0]` | 边缘轻霜高斯 σ（DIP）；只参与运行时 L2 模糊，不进 surface 常量缓冲 |
| `inner_shadow` | `[0, 0.45]` | 背光侧边缘体积暗部强度（线性域乘法 `1 - inner_shadow·…`） |
| `inner_shadow_width_dip` | `[2.0, 24.0]` | 内阴影带宽（DIP） |

- `intensity` 缩放：原有 `dome_depth / meniscus_bend_dip / dispersion / absorption / scatter / sheen / bevel_alpha / glow / specular` 规则不变；`inner_shadow` 随 `soft` 缩放；`rim_clarity`、`edge_frost_sigma_dip` 不随 intensity 变。
- `CardDensity` / `SurfacePolicy` 调整：`Dense` 额外 `rim_clarity −0.03`、`inner_shadow +0.02`；`Compact` `rim_clarity +0.02`；策略切换 `want_text` 时 `rim_clarity −0.03`、`inner_shadow +0.02`（反向相反）。全部经 `.clamped()`。
- `RECIPE_VERSION` 由 `1` 升到 `2`：配方模型变化，旧配置显式写 `recipe_version = 1` 时按既有设计回退经典（`effective_mode()`）；主界面开关/持久化写当前 `RECIPE_VERSION`，README/开发说明/进度文档示例同步为 2。

### 5.2 默认值提案（首轮实拍再校准）

| 角色 / 模式 | `rim_clarity` | `edge_frost_sigma_dip` | `inner_shadow` | `inner_shadow_width_dip` |
|---|---:|---:|---:|---:|
| Card / Preview · Clear | 0.58 | 1.6 | 0.10 | 12.0 |
| Card / Preview · Deep | 0.52 | 2.0 | 0.16 | 12.0 |
| Dock · Clear | 0.72 | 1.4 | 0.08 | 10.0 |
| Dock · Deep | 0.66 | 1.8 | 0.14 | 10.0 |
| Panel · Clear | 0.56 | 1.8 | 0.10 | 14.0 |
| Panel · Deep | 0.50 | 2.2 | 0.16 | 14.0 |
| Menu · Clear | 0.60 | 1.6 | 0.08 | 8.0 |
| Menu · Deep | 0.54 | 2.0 | 0.14 | 8.0 |

其余参数（`clarity`、`frost_sigma_dip`、`absorption`、`saturation`、`luma_guard`、`sheen*`、`bevel*`、`glow*`、`specular`、`highlight_max`、`curvature`、`dome_depth`、`meniscus_*`、`dispersion`）保持 `561488c` 的值。

### 5.3 Uniform 布局（仍 12 个 vec4 = 192 字节，不扩 cbuffer）

| 槽 | 旧 | 新 |
|---|---|---|
| `g7.w` | `texture_scale` | 不变 |
| `g10.z` | 保留 0（`tier_low`） | `rim_clarity` |
| `g10.w` | 保留 0 | `inner_shadow` |
| `g11.z` | 保留 0 | `inner_shadow_width_px`（DIP × scale） |
| `g11.w` | 保留 0 | 保留 0 |

其余槽位语义不变；`g3.w` 仍是 `clarity`（体部）。`uniforms_layout_is_frozen` 与相关测试更新上述槽位断言。

## 6. 运行时改动（`runtime.rs` / `mod.rs`）

- `mod.rs`：`BLUR_PS_DECODE` / `BLUR_PS_LINEAR` 两份字节码；`create_blur_ps(device, decode: bool)`。`tools/shaders/compile_liquid_glass.ps1` 增加 `/D LIQUID_BLUR_DECODE=1` 的 `blur_ps_decode.cso` 与不带宏的 `blur_ps_linear.cso`（替代原 `blur_ps.cso`；旧产物删除）。
- `ThreadGpu`：新增 `edge_frost_tex / edge_frost_srv / edge_frost_rtv`；`gpu_blur(gpu, sigma_px, dst_tier)`：横向（decode）`capture_srv → temp_rtv`，纵向（linear）`temp_srv → heavy/轻霜 rtv`。
- 渲染循环：`changed` 时 `frost_heavy_sigma = None; frost_light_sigma = None`；候选表面按 `(heavy σ, light σ)` 排序；每表面在拿到 key 后按需跑 heavy blur、light blur，再 `draw_fs` 绑定 3 个 SRV（`capture_srv`, `frost_srv`, `edge_frost_srv`）。`register/update_style` 只多一个 `edge_frost_sigma_dip`（来自 recipe）；其余共享纹理、keyed mutex、越界回退、WDA、健康检查、5s 退避、性能计时全部不动。
- 预览/面板/菜单/托盘菜单/主界面预览沿用同一 runtime 与 `LiquidSurfaceSpec`，不另做分支。
- `LiquidSurfaceSpec` / `LiquidHost` 若已有 recipe 传入路径，则只需确认新字段随 `recipe` 自动生效（core recipe 是单一真源）；`minicard-bin/src/live/runtime/liquid_host.rs` 不新增手写参数。

## 7. CPU 参考、HLSL 与 golden 对齐

- `native/minicard-core/src/liquid_glass.rs`：
  - 新几何函数：`lens_body_displacement`（椭圆 dome）、`meniscus_field`（平滑 min 距离、`ds`、`band`、`n_in`）、`displacement_field` 返回 `(disp, band, n_in, ds)`；删除/替换 `dome_gradient`、`dome_displacement`、`sd_round_box_outward`（测试同步替换）。
  - `evaluate_pixel` 按 L3→L4→L5/L7→编码→L6 的层顺序拆成小函数；采样闭包改为 `sample(coord, layer)`，`layer ∈ {Sharp, HeavyFrost, LightFrost}`：Sharp 返回 sRGB 编码值由 core 解码，Frost 返回线性值。
  - 新增单测：
    - 位移场连续性：宽卡 `rho=1` 圈附近、角部原中轴线对角线处，邻域差分有界（无跳变）；位移场 Jacobian 行列式全正（不折叠，含极端夹紧）；
    - 液唇方向在直边/角部连续（角部为对角向内）；
    - L4 清晰度分配：`band=1` 取 `rim_clarity` + light；`band=0` 取 `clarity` + heavy；纯色背景无色散；强对比条纹上有可见位移/色边；
    - L5/L7 线性光：白字护栏相对亮度仍 ≥ 4.5:1（现有断言更新为线性域）；深浅背景继承色相；亮度/饱和度单调；
    - 新字段夹紧/NaN 回退/`intensity` 缩放、`RECIPE_VERSION == 2`、uniform 槽位断言。
- `native/minicard-shell/src/liquid/tests.rs`：`cpu_blur` 改为 sRGB 解码后的线性光高斯；`run_case` 同时算 heavy/light 两份 CPU 霜化、GPU 跑两组 blur（decode+linear）并绑定 3 张 SRV 给 surface pass；`CpuSampler` 增加 `light_frost`；霜化回读对比两份（或至少 heavy）。现有 16+ golden 用例（含九卡分档、Dock 活动矩形、面板/菜单 8 例、BGRA 变体、DPR 扫描）全部继续通过：内部 maxRGB ≤1、边缘 ≤2、alpha ≤1、超差 0。
- 着色器字节码：用 `pwsh -File tools/shaders/compile_liquid_glass.ps1` 重新编译并提交 `compiled/*.cso`（新增 `blur_ps_decode.cso`、`blur_ps_linear.cso`，移除旧 `blur_ps.cso`）。
- 分层对照（dev-hooks，可选加一个只读环境变量）：不改变正式路径，必要时出“关高光 / 关护栏 / 只霜化”的对照图，用于定位观感。若成本高可只保留 CPU 离线单测层面的分层断言。

## 8. 实施顺序与验收

0. **本文档**（已完成，待用户确认后开工）。
1. **核心模型**：`liquid_glass.rs` 新几何/分层/新字段/夹紧/默认值/uniform 槽位；`surface_ps.hlsl` 逐行对应重写；`blur_ps.hlsl` 两份变体 + 编译脚本 + `.cso`。
2. **运行时**：`mod.rs` 创建两变体 PS；`runtime.rs` 轻霜纹理、双档 blur、3 SRV；`tests.rs` CPU/GPU harness 同步。
3. **测试**：`cargo test -p minicard-core --lib liquid_glass --locked`；`cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1`（硬件 golden）；`cargo check --workspace --all-targets --locked`；`cargo xtask test` / `cargo xtask check`。必要时跑 `perf_probe_surface_and_blur_gpu_time`。
4. **实际验收**：隔离 debug + 受控合成底实拍九卡 Clear/Deep、Dock（静置/悬停）、面板/菜单/预览，落盘到 `docs/evidence/` 新目录；对照旧帧与基准图检查：过渡圆润无折痕、卡片体部重霜但颜色鲜活、边缘可见弯光/轻微色边、白字清晰；记录 stats（`healthy / fallback=0 / surface_renders / frost_blur_passes`）与性能（Dock 悬停 CPU/GPU p95、静置渲染线程 CPU）。
5. **收尾**：更新 `docs/liquid-glass-progress-summary.md`、生产实现方案 §10.x、`docs/README.md`、`README.md`（若默认值/版本号变化）、`docs/development.md`（若 `recipe_version`/字节码说明变化）；写证据 README；只 `git add` 本次相关文件提交（不 push），不覆盖用户运行中的 release 实例与 `%APPDATA%` 配置。

**完成判据**：golden 全绿且 CPU/GPU ≤1 码值；core/shell/workspace 测试与 check 通过；实拍证据中旧折痕/硬边问题消失、边缘弯光可辨、白字可读；性能预算不回归（渲染线程静置 ≤0.5% 单核、Dock 悬停 CPU p95 ≤2ms、GPU p95 ≤4ms）；文档与证据齐全并提交。

## 9. 暂缓 / 后续阶段

- **L7 局部护栏 + L8 前景自适应**：本轮只把护栏独立成阶段；低分辨率背景统计纹理、D2D 墨色/局部衬底/自适应主题留给后续单独方案（会动 `Gfx` 与前景绘制）。
- **颗粒/噪声层**、**多尺度/半分辨率霜化金字塔**：等分层稳定、golden 稳定后再评估。
- 真实壁纸/照片/视频、多屏/混合 DPI、30 分钟 soak、release 像素实拍仍是既有未关门项，不在本轮一并关闭；按用户此前口径留到统一验收。

## 10. 风险与回退

- **CPU/GPU 浮点一致性**：线性光 `pow`、`sqrt`、softmin 在不同硬件/驱动下可能有末位差异；用现有 ≤1 码值容差 + 同构公式（与旧版相同的 `s2l/l2s` 公式）控制，golden 第一道门先跑通再铺开。
- **配方版本回退**：`RECIPE_VERSION` 1→2 后，显式写旧版本号的配置会回退经典（安全默认）；主界面切换/保存自动写新版本。发布/用户配置不在本轮修改。
- **显存/带宽**：新增一张全屏 float32 轻霜纹理与每变化帧额外轻霜 blur；1080p 预算已列，4K 场景需在性能复测时关注，必要时再降分辨率/格式优化。
- **观感标定**：新默认值（rim_clarity / edge sigma / inner_shadow）为首轮提案，实拍后按基准图与可读性再调常数，不改分层结构。
- **整体回退**：`[liquid_glass] mode = "classic"` 或删除该节即时回退经典 WUC；代码级回退为 revert 本次提交。
