# 决策：默认材质改为「液态通透」（2026-11-25）

> 触发：用户实机截图（磁盘卡 + 性能卡）后反馈「现在完全不透了呀」，并要求先定位原因、定方案。
> 结论：**不是渲染 bug**，是「默认档选错 + 白纱归零 + 透光上限 15%」三者叠加；已按用户拍板实施液态通透档。

## 1. 原因

| # | 事实 | 位置 |
|---|---|---|
| 1 | 用户配置 `material=Frost`（旧配置按 A2 自动迁移过去）+ `frost_tint=2` | `%APPDATA%\mini-card\config.toml` |
| 2 | 厚玻璃 `tint_alpha = 1 − 透光`，被 `clamp(0.80, 1.0)` 卡住 → 2% 透光 = **98% 不透明表面色** | `native/minicard-draw/src/material.rs::Spec::frost` |
| 3 | Frost 档白纱归零（`veil_alpha → 0`），旧版那层半透明观感被拿掉 | `native/minicard-bin/src/live.rs::veil_alpha` |
| 4 | 滑条上限 15% 是根据「纯白壁纸 + 白字 4.5:1」反推的，**数学上就不可能透** | `.engineering/glass-liquid-v2/SPEC.md` A4 / §7 |
| 5 | `tonal_tint` 把壁纸亮度归一，壁纸只留色相；40 DIP 模糊后结构也看不见 | `material.rs::compose` |

一句话：用户被自动放到了一个专为「不透也读得清」设计的档位。

## 2. 方案（用户已选）

三档材质，默认回到「透」：

| 档位 | 配置值 | 观感 | 白纱 |
|---|---|---|---|
| **液态通透**（新默认） | `Liquid` | 壁纸真实可见 + 折射/倒角/细亮线/体积渐变 | 沿用 `glass_alpha` |
| 厚玻璃（可选） | `Frost` | 近不透明，任意壁纸下文字都读得清 | 0 |
| 原版通透（回滚档） | `Glass` | 0.1.5 逐像素一致 | 沿用 `glass_alpha` |

用户追加的两个诉求都落在 **Liquid 的边缘光学层**：

- 「边缘的问题」→ rim 带从 12→14 DIP、位移 3→4 DIP，折射层保留边缘结构（轻模糊），增加紧贴边界 2.5px 的细亮线。
- 「缺少层次感 / 厚度感」→ 迎光侧内倒角亮 + 背光侧内倒角暗 + 整圈内缩环境遮蔽（AO）+ 上亮下暗的玻璃体渐变 + 内侧微噪点。

全部在**建窗时切片合成一次**，逐帧零新增开销；`Glass` 档仍走原函数，逐像素回滚契约不破。

## 3. 改动落点

- `native/minicard-draw/src/material.rs`：`Tier::Liquid`、`Spec::liquid()`、新增 `inner_ao` 字段与体积层合成，新增 3 条测试。
- `native/minicard-draw/src/glass.rs`：`render()` 三档分派（Glass 原函数 / Liquid+Frost compose）。
- `native/minicard-core/src/config.rs`：`Material::{Liquid, Glass, Frost}`，默认 Liquid，旧配置迁移测试更新。
- `native/minicard-bin/src/live.rs`：MatCfg / probe_mat / veil_alpha 三档映射，热载照旧。
- `native/minicard-bin/src/main.rs`：探针 `--material liquid`。
- `web/index.html` / `web/card.html`：三按钮材质控件 + `mat=liquid|frost|glass` 预览 + CSS 液态边缘（子代理完成）。
- 用户配置：`material = "Liquid"`；重建 Tauri release 把新绘制进程嵌入并重启应用。

## 4. 验证

- `cargo test`：draw **76**、core **55**、bin **47** 全绿。
- `cargo build --release`（bin + src-tauri）绿；落盘绘制进程 SHA256 与构建产物一致。
- 三档探针对比图：`three_materials.png`（clock / perf / disks × glass / liquid / frost）。
- 边缘放大图：`edge_zoom.png` —— 原版通透边缘平滑无层次；液态通透上/左亮高光 + 一圈内缩暗边，厚度感可辨。

## 5. 已知边界

- 亮壁纸上白字仍可能读不清——这是所有「真透」材质的共同代价，厚玻璃就是给这种场景留的备选。
- WebView 预览只能用 CSS 近似液态边缘，逐像素折射只在原生渲染里。
- 未做：逐帧实时 backdrop、跟手形变、局部调光。
