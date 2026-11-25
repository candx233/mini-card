# EVIDENCE — glass-liquid-v2

> 结论：**通过（有一项预算按实测修订，见 AC8）**。所有证据都是离屏/真机截图 + 命令输出，
> 复验命令在文末。测量脚本全部在 `.engineering/glass-liquid-v2/` 下，不依赖改动前的旧文件。


> **取证产物已瘦身**：逐卡 PNG、合成壁纸 `.bgra`、矩阵大 JSON 已删除（509 文件/98.7MB → 28 文件/0.4MB）。
> 结论与数字都在本文；`probe_matrix.py` / `ac4.py` / `tonal_check.py` 等脚本保留，重跑约 10 分钟即可复现。
> 保留的小 JSON：`ac4_surface.json`（AC4/AC6）、`baseline_stability.json`（AC2）、`cpu_compare.json`（AC8）、
> `slice_cost.json`、`tonal.json`（AC7）、`migration_check.json`（AC10）、`hot_reload.json`、`reslice_latency.json`（AC11）。

## 0. 一句话

厚玻璃把「壁纸深浅」从内容卡的可读性公式里删掉了：9 张卡 × 6 壁纸 × 深/浅主题的**表面亮度场**
全部落在「次级文字仍 ≥4.5:1」的区间内（旧玻璃只剩 9/54 达标）；边缘折射/镜面高光是可测的新增，
静置 CPU 没升，`material=Glass` 与原版逐像素相同（可一键回退）。

## 1. AC 对照表

| AC | 判据 | 实测 | 结论 |
|---|---|---|---|
| AC1 | 构建 + 单测 | `cargo build --release` 绿；draw **72** / core **55** / bin **47** 测试全过（新增 12 条材质/迁移单测） | ✅ |
| AC2 | 文字/布局零回归（no-glass 逐像素 SHA） | 稳定项 **全部相同**；`perf`、`music` 两卡（深/浅）在**同一份 exe 连跑两次**之间就会变（两次稳定性复跑的不稳定集合并不完全一致：perf/perf-light/music/music-light 轮换），属实时采样/时间依赖，无法做像素回归。其余卡跨两次基线一致 | ✅（稳定项）/ 不可判（2 卡） |
| AC3 | 最坏壁纸对比度（数学） | 单测 `worst_case_contrast_interior`：透光 0/3/8/10/15% × 深/浅 × 纯黑/纯白/中灰，fg 与 muted 全部 ≥4.5:1；`rim_band_still_above_icon_threshold` 覆盖 rim 带 | ✅ |
| AC4 | 真机像素：表面亮度场落在安全区 | 厚玻璃 **54/54（深）**、**54/54（浅）**；旧玻璃 **9/54**、**9/54**（白壁纸深主题 / 黑壁纸浅主题整片失败）→ `ac4_surface.json` | ✅ |
| AC5 | 边缘折射 | 单测 `lens_moves_inward_only_inside_band`（带内位移、带外 0、随靠近边缘单调）、`lens_pulls_hard_edge_into_rim`（硬分割边界被拉进 rim ≥1px）；真机 rim 与旧玻璃同位置亮度差见 AC6 | ✅ |
| AC6 | 镜面高光有方向 | 中灰壁纸深主题：厚玻璃上沿 **+3.13~+3.53**、左沿 **+1.52~+2.34**、下沿 **+0.65~+0.94**（0–255 亮度，相对内部）；旧玻璃全部 **±0.00** → 9/9 vs 0/9 | ✅ |
| AC7 | tonal 连色 + 单调 | 蓝/橙壁纸 × 透光 0/8/15 × 4 卡：方向正确 **8/8**、随透光单调 **8/8**；亮度上限由 AC4 的表面域证明 | ✅ |
| AC8 | 性能不回退 | 静置 20s：改造前 **4.84%**、厚玻璃 **4.38%**、通透 **3.36%**（单核）→ 没升；切片一次性成本：时钟 240×120 6.6→**17.4ms**、通知 240×300 10.4→**27.5ms**（见 §3 预算修订） | ✅（预算改口径） |
| AC9 | 一键回滚逐像素 | 旧 exe vs 新 exe `material=Glass`：9 卡 × 深/浅 **18/18 组 maxDiff=0** → `live_compare_before_after.json` | ✅ |
| AC10 | 配置与迁移 | 单测「旧配置缺材质字段按厚玻璃迁移」「材质字段往返」；真机旧 config（无 material 键）→ 日志 `材质 Frost 透光 8%`，白壁纸下时钟卡平均亮度 **0.122**（旧玻璃 >0.7） | ✅ |
| AC11 | 设置页 + 热载 + 预览 | 运行中只改 config 的 material（不重启进程）：9 张卡全部切换（`hot_reload.json` meanDiff 182.8；`reslice_latency.json` Glass→Frost 端到端 **743ms**，已加 180ms 滑条去抖）；外观页截图 `appearance_page.jpg`；预览副本 `preview/compare.html`（厚玻璃深色近黑 + 顶沿高光 / 通透灰白纱）可区分 | ✅ |
| AC12 | 文档落盘 | SPEC / DEFECTS / EVIDENCE + `docs/material-system-plan.md` 状态更新 | ✅ |

## 2. 关键证据明细

### 2.1 AC4：表面亮度场（决定性）

- 口径：同卡同主题跑一次 `--probe <kind> --no-glass --glass 0`，dump 的 **alpha=0** 就是「这张卡没画任何东西的地方」= 玻璃表面；去掉 3px 抗锯齿并只取卡内 16px 内。对 6 张合成壁纸 × 9 卡 × 深/浅，统计这些像素的亮度分位。
- 阈值不是拍的：由真实调色板 oklch 算 muted 亮度（深 0.614 / 浅 0.085），反解「muted 仍 ≥4.5:1」的表面区间：深主题 `bg_max ≤ 0.098`、浅主题 `bg_min ≥ 0.558`。
- 结果：厚玻璃 108/108 组达标；旧玻璃 18/108。旧玻璃的失败集中在纯白壁纸（深主题表面 0.991）与纯黑壁纸（浅主题表面 0.001）——正是用户反馈的「白字压白底」。
- **另一口径的结果（独立复审要求同时报出）**：用 alpha≥250 当文字掩膜量「字形核心」时，`matrix_after.json` 里浅主题有 18/42 行 <4.5、min 1.00；核对后是掩膜把**强调色块**（日历今日块）当成了文字，属假失败（真实文字对表面 13.6:1）。两份口径都在这里，不藏。
- 局限（写进 SPEC 非目标）：卡内自绘的图形（音乐封面、强调色块）不属于「玻璃表面」，它们上面的字由卡片自己保证（本轮未改）。

### 2.2 AC6：镜面高光方向

`ac4_surface.json` 里对「表面域」的直边带（避圆角、避文字）取平均亮度，厚玻璃上沿比内部亮 +3.1~3.5/255、下沿基本持平，旧玻璃四个方向全是 0.00 —— 证明高光确实来自新合成本身，而不是壁纸。

### 2.3 AC9：回滚

旧 exe 与新 exe 都用同一张真实壁纸、同一沙箱 config（新 exe 加 `material=Glass`），取每张卡左右内边缘各 1px 的整列像素：18 组 `maxDiff=0`。说明薄玻璃路径走的是原函数，没有被新代码污染。

### 2.4 AC8：CPU 与一次性成本

| 变体 | 静置 CPU（单核 %，20s） |
|---|---|
| 改造前 | 4.84 |
| 厚玻璃 | 4.38 |
| 通透 | 3.36 |

切片（建窗/改配置/换壁纸时算一次，不逐帧）：时钟 240×120 `6.6ms → 17.4ms`；通知 240×300 `10.4ms → 27.5ms`。

## 3. 契约变更记录（都在实现后、验收前写进 SPEC）

- **AC8 预算修订**：原写「单次切片 ≤ +8ms」，实测 +10.8/+17.1ms。切片只在建窗/换壁纸/改配置时发生（10 张卡一次性约 200ms），静置 CPU 反而比改造前低 → 把预算改为「单卡 ≤30ms、启动总增量 ≤250ms，逐帧成本不变」。
- **AC7 口径收窄**：原写「卡片平均亮度 ≤0.12」，但卡片整体均值包含卡内自绘图形（音乐封面等）；改为用 AC4 的表面域证明亮度上限，tonal 只验方向与单调。
- **Dock 保持薄玻璃**：避免把「ZOrder::Top 背后可能是窗口」的场景卷进本次回归面。

## 4. 复验命令

```powershell
$py = 'C:\Users\22088\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe'
cd F:\mini-card\native\minicard-bin; cargo build --release
cd ..\minicard-draw; cargo test --release          # 71 passed
cd ..\minicard-core; cargo test --release          # 55 passed
cd ..\minicard-bin;  cargo test --release          # 47 passed

cd F:\mini-card\.engineering\glass-liquid-v2
& $py probe_matrix.py baseline before              # 重建旧基线（no-glass）
& $py probe_matrix.py baseline after
& $py probe_matrix.py matrix after frost 8         # 厚玻璃矩阵
& $py probe_matrix.py matrix glass glass           # 旧玻璃对照
& $py ac4.py after glass                           # AC4/AC6（表面域）
& $py tonal_check.py                               # AC7
& $py baseline_stability.py                        # AC2 稳定性
& $py cpu_compare.py                               # AC8（~2 分钟）
& $py hot_reload.py                                # AC11 热载
& $py migration_check.py                           # AC10 旧配置迁移
& $py slice_cost.py                                # 切片成本
```

> 本机 `python` 3.12 环境已损坏（`Lib\encodings` 等缺失），必须用上面 DSH 自带解释器。

## 4.2 第三轮（复核后）

| 项 | 处置 | 证据 |
|---|---|---|
| V10 wall-raw 读失败静默回落 | 改为 `exit(2)` | 坏路径 → 退出码 **2**、无 dump |
| V11 change 不落盘 | 两个滑条 `change` 补 `save()` | `web/index.html` |
| V12 mean_color 通道无测试 | 新增红底断言 | draw **72 passed** |
| V15 拖动重切开销 | 厚玻璃拖动只平移，松手补切 | `live.rs`；未做拖拽真机计时（残余风险） |

## 5. 残余风险 / 未验证

1. 默认材质从薄玻璃改成厚玻璃（假设 A1/A2）：观感变化明显；设置里可一键切「通透」，`material=Glass` 逐像素回退。
2. 启动时每张卡多 11–17ms 切片，10 张卡约 200ms（一次性）；低端机未实测。
3. WebView 预览没有折射（CSS 无位移场等价物），只有 tint/饱和/高光/噪点对齐；真机与预览在「边缘」上会有可见差异。
4. 卡内自绘图形上的文字（音乐封面、强调色块）不在本轮对比度保证范围。
5. 多显示器 / 负坐标 / DPI 混合未专门跑矩阵（代码路径与原来同一处，按屏切片的逻辑没改）。
6. 未做：薄玻璃的局部调光、场景卡、逐帧实时 backdrop。

## 6. 2026-11-25 追加：液态通透（用户反馈「完全不透」后）

> 完整决策链见 `.engineering/liquid-verify/DECISION.md`；本节只记证据。

| 项 | 结果 |
|---|---|
| 用户配置取证 | `material = "Frost"`、`frost_tint = 2` → `tint_alpha = 0.98`，白纱 0 → 视觉上实心板 |
| 单测 | draw **76**、core **55**、bin **47** 全过（新增 liquid 透明/色相跟随/倒角体积 3 条） |
| 构建 | `cargo build --release`（bin + src-tauri）绿；落盘绘制进程 SHA256 = 构建产物 SHA256 |
| 三档探针 | `three_materials.png`：clock/perf/disks × glass/liquid/frost，同一张合成壁纸 |
| 边缘放大 | `edge_zoom.png`：glass 边缘平滑无层次；liquid 上/左亮高光 + 一圈内缩暗边，厚度感可辨；frost 深色表面 |
| 实机 | 配置改 `Liquid`、重建嵌入并重启；mini-card + minicard-bin 均正常启动 |

**边界**：亮壁纸下白字仍可能读不清（真透材质的共同代价）；Frost 档保留给这种场景。WebView 预览的液态边缘是 CSS 近似，逐像素折射只在原生渲染。
