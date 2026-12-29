# Gate 2 · 独立 HLSL pass 与 CPU 参考 golden 比对

> 日期：2026-12-28（Asia/Shanghai）  
> 结论：**PASS** —— 生产 HLSL 像素/模糊着色器离线编译嵌入后，在真实 D3D11 硬件设备上跑完整「霜化 → 表面着色」管线，与 `minicard-core::liquid_glass::evaluate_pixel` 的 CPU 参考逐像素比对：16 个 case 内部最大 **1 码值**、边缘 AA 最大 **1 码值**、alpha 最大 **1**，超差像素 **0**；霜化 float 纹理与 CPU 卷积最大浮点差 < 1e-5；设备无丢失。

## 落点

- 着色器源码：[`native/minicard-shell/src/liquid/surface_ps.hlsl`](../../../native/minicard-shell/src/liquid/surface_ps.hlsl)、[`blur_ps.hlsl`](../../../native/minicard-shell/src/liquid/blur_ps.hlsl)、[`fullscreen_vs.hlsl`](../../../native/minicard-shell/src/liquid/fullscreen_vs.hlsl)
- 离线编译：`pwsh -File tools/shaders/compile_liquid_glass.ps1`（Windows SDK `fxc.exe`，`/T vs_5_0|ps_5_0 /O3`）→ `native/minicard-shell/src/liquid/compiled/*.cso`（当前共 5 个字节码：fullscreen_vs / blur_ps / probe_ps / surface_ps_rgba / surface_ps_bgra，合计 18460 字节；probe_ps 为 Gate 3 变化探针，不参与 Gate 2 golden 比对），Rust 用 `include_bytes!` 嵌入；运行时不需要 SDK fxc 路径，也不每帧重编译。
- 管线代码：[`native/minicard-shell/src/liquid/mod.rs`](../../../native/minicard-shell/src/liquid/mod.rs)（嵌入字节码 + 设备原语 + 高斯核）；GPU golden 测试：[`tests.rs`](../../../native/minicard-shell/src/liquid/tests.rs)（真实 D3D11 设备、staging readback；设置 `MC_LIQUID_GATE2_OUT` 落盘 PNG/summary）。
- 常量缓冲契约 = `minicard_core::liquid_glass::ShaderUniforms`（12×vec4 = 192 字节，布局测试已冻结在 Gate 1）；`surface_ps_bgra.cso` 是分量顺序变体（输出 BGRA 分量）；测试验证它与 RGBA 变体在 RGBA8 目标上逐通道互换一致。注意：D3D11 渲染到 `B8G8R8A8_UNORM` 目标时，管线输出的分量仍按格式的 R/G/B/A 语义映射、由硬件写成 BGRA 内存序，因此 Gate 3 运行时对 `B8G8R8A8_UNORM` 共享纹理用的是 **RGBA 变体**（`surface_ps_rgba.cso`）——`bgra` 变体只用于需要把 BGRA 分量写进 RGBA 目标的场合。

复跑：

```powershell
$env:MC_LIQUID_GATE2_OUT = 'F:\mini-card\.oil-ui\liquid-gate2'
cargo test -p minicard-shell --lib liquid::tests --locked -- --nocapture --test-threads=1
```

（debug 约 48s，主要耗在 CPU 参考的精确高斯卷积；workspace 全量并行测试同样会跑这 4 个测试，设备不可用时按既有 `gfx_tests` 口径跳过。）

## 比对口径

- 输入：静态测试纹理 448×288（**u8 量化后同一份码值**同时喂 CPU/GPU，消除输入精度差）：绿植多色/冷蓝/暖橙紫/中性灰/黑白硬竖纹+色带/亮底密集细线小字+色块/多色照片几何。
- 覆盖：Card/Dock/Panel/Menu × Clear/Deep × IconFirst/TextFirst；高光/指针/按压变体；Low 质量档；奇数尺寸 127×73；DPR 1 / 1.25 / 1.5 / 1.75 / 2。
- GPU 管线：BGRA8 sharp → 横向高斯（R32G32B32A32_FLOAT temp）→ 纵向高斯（FLOAT frost）→ surface_ps（`SV_Position` 像素中心、线性+CLAMP 采样 sharp/frost、整数偏移 blur tap）→ RGBA8 读回。
- 容差：内部（自身与 4 邻域 alpha 全满）RGB ≤1 码值；边缘 AA 带 RGB ≤2、alpha ≤1；边界外 alpha=0 且 RGB=0。实际全部 case 的最大值都落在 ≤1。

## 结果摘要（详见 [`summary_core.md`](summary_core.md) / [`summary_dpr.md`](summary_dpr.md)）

| 组 | case 数 | 内部最大 RGB 差 | 边缘最大 RGB 差 | 最大 alpha 差 | 超差像素 | 霜化 float 最大差 | 设备丢失 |
|---|---|---|---|---|---|---|---|
| core（角色/模式/策略/指针/质量档/奇尺寸） | 11 | 1 | 1 | 1 | 0 | < 1e-5 | 无 |
| DPR 1→2 | 5 | 1 | 1 | 1 | 0 | < 1e-5 | 无 |

平均 RGB 差 0.083–0.173 码值（1 码值以内来自 8-bit 双线性/UNORM 舍入）。证据图：每 case 有 `*_gpu.png` / `*_cpu.png` / `*_diff.png`（差异 ×17 放大，便于确认差异只在舍入级）。可先看：

- 绿底文本卡：[`card_clear_text_green_gpu.png`](card_clear_text_green_gpu.png) vs [`card_clear_text_green_cpu.png`](card_clear_text_green_cpu.png)
- 蓝底深色：[`card_deep_text_blue_gpu.png`](card_deep_text_blue_gpu.png)
- 暖底图标优先：[`card_clear_icon_warm_gpu.png`](card_clear_icon_warm_gpu.png)
- Dock 黑白硬纹（位移/液唇）：[`dock_clear_icon_stripes_gpu.png`](dock_clear_icon_stripes_gpu.png)
- 小字文档底（可读性护栏）：[`panel_clear_text_smalltext_gpu.png`](panel_clear_text_smalltext_gpu.png)
- 照片底 DPR 100%→200%：[`dpr_100_photo_gpu.png`](dpr_100_photo_gpu.png) / [`dpr_200_photo_gpu.png`](dpr_200_photo_gpu.png)

## 说明与边界

- Gate 2 只验证「光学数学在 GPU 上与 CPU 参考一致、着色器可编译/嵌入/跑通」；配方观感是否达到用户目标参考、真实桌面捕获后的可读性，仍由 Gate 3 及之后真机实拍验收（Gate 1 配方数值是待标定草案）。
- 本模块的霜化在 Gate 2 用全分辨率 float 精确卷积以对齐 CPU golden；Gate 3 运行时性能优化（半分辨率/金字塔）若改变数值必须重跑本 golden 或重新定义统计容差，不得静默降低精度。
- 测试依赖硬件 D3D11；无设备的 CI 会跳过并在输出里注明（不能当通过证据）。本次结果来自本机 RTX 4080 Laptop（`GetDeviceRemovedReason` 检查通过）。


