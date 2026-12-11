# B 探针结果：DWrite A8 覆盖率 × 现役 LUT

时间：2026-12-09 · 目的：验证 `docs/text-rendering-architecture.md` §2.1 那条
「Chromium 同款」路线——DWrite 排版 + `IDWriteGlyphRunAnalysis` 出 A8 + 自己的
mask-gamma LUT，能否修掉现役 FreeType 路径的「缺笔画」。

## 判定（结论先行）

**B 修掉了 15px/700 的「强 / 调」缺横画，按 B 重标 LUT 后，96 DPI 的主窗/卡片
A/B 也通过：B 比现役 FT 更接近 Chromium 灰阶，15px/700 从 +19.8% 收到 +1.3%。**
仍不能直接切默认的只有两件事：125%/150% DPI 未真机复验、彩色 emoji 仍走 D2D
回退（未接 `TranslateColorGlyphRun`）。

## 代码与开关

- `native/minicard-draw/src/dw.rs` 新增：DWrite 排版 + 逐字形
  `IDWriteFactory2::CreateGlyphRunAnalysis`
  （`NATURAL_SYMMETRIC` / `GRID_FIT_ENABLED` / `GRAYSCALE` / `ALIASED_1x1`），
  B 专属 `dw_lut` 在 FT 的 mask-gamma 表上按「设备像素 × 字重 × 文字亮度」加增益。
- `native/minicard-draw/src/ft.rs`：新增 `Raster { D2D, Ft, Dw }`、`raster()`、
  `face_identity()`（reference key + TTC face index），`ink_lut` 改 `pub(crate)`。
- `native/minicard-draw/src/text.rs`：`draw_text` 按 `MC_TEXT_RASTER` 分派。
- `native/minicard-bin/src/probe.rs`：新增 `text-ui` 浅底深字样张；`main.rs` 注册。
- 默认已切：`minicard-bin` 的 live/卡片与 `native_main` 主窗在未设置
  `MC_TEXT_RASTER` 时都写 `dw`；`MC_TEXT_RASTER=ft` 回退 FreeType，
  `dwrite` 仍是 D2D 直画兜底。探针仍按显式 env 走。

```bat
set MC_TEXT_RASTER=dw
minicard-bin.exe --probe text-ui --w 360 --h 240 --ss 1 --no-glass --dump ...\ui2_dw.bgra
set MC_TEXT_RASTER=ft
minicard-bin.exe --probe text-ui --w 360 --h 240 --ss 1 --no-glass --dump ...\ui2_ft.bgra
```

## 视觉证据

| 文件 | 看什么 |
|---|---|
| `.engineering/text-dw-probe/ui2_qiang_26x.png` | 15px/700「强」右侧「虽」：FT light 少一条中间横画，B 有 |
| `.engineering/text-dw-probe/ui2_diao_26x.png` | 15px/700「调」内「周」：FT light 少一条中间横画，B 有 |
| `.engineering/text-dw-probe/ui2_qiang_diff_20x.png` | 红 = B 有 / FT 无；红横条就是补回的笔画 |
| `.engineering/text-dw-probe/qiang_diao_dw_ft_ftnative.png` | 同一行三档：B / FT light / FT native。native 也能补回，但整体更重、字腔更挤 |
| `.engineering/text-dw-probe/dw_vs_ft_6x.png` | 白字透明底 11 行样张的整体对比 |
| `.engineering/text-dw-probe/chrome_vs_ft_8x.png` | FT vs Chromium 灰阶：红/绿边主要是相位差，不是缺字 |
| `.engineering/text-dw-probe/accent_dw_ft_chrome_14x.png` | 15px/700「玻璃/卡片明暗/强调色」B / FT / Chromium 三排；B≈Chrome，FT 更重且少横画 |
| `.engineering/text-dw-probe/mainui/lib_dw_vs_ft.png` | 真机卡片库：B 左 / FT 右 |
| `.engineering/text-dw-probe/mainui/appearance_dw_vs_ft.png` | 真机外观页：B 左 / FT 右 |

## 墨量（`text-specimen` 11 行，360×400，白字透明底）

| 行 | B (Dw) | FT | Δ |
|---|---:|---:|---:|
| 16px/400 | 1033.7 | 1053.4 | −1.9% |
| 15px/400 | 780.0 | 788.4 | −1.1% |
| 13px/400 | 601.7 | 629.6 | −4.4% |
| 11px/400 | 537.2 | 544.0 | −1.3% |
| 15px/700 | 1404.9 | 1470.9 | −4.5% |
| 72px/700 | 4331.8 | 4384.2 | −1.2% |
| 17px/400 | 829.5 | 845.2 | −1.9% |
| 14.5px/400 | 973.2 | 1022.3 | −4.8% |
| 12px/400 | 346.2 | 352.0 | −1.6% |
| 13.5px/600 | 973.6 | 984.2 | −1.1% |

对照 Chromium 灰阶（历史基线）：B 在 13px 低 7.6%、15px/700 高 13.8%，说明
**不是整体偏轻/偏重，而是曲线没分档**——和 FT 的 11px/700 问题同源。切 B 后
要按「字号 × 字重 × 文字亮度」重标 LUT，不能直接沿用 FT 的表。

15px/700 浅底样张（`text-ui` 第 8 行）的三种栅格：

| 配置 | ink | solid px | 观感 |
|---|---:|---:|---|
| B | 874.7 | 967 | 横画齐全，字腔最开 |
| FT light（现役） | 910.1 | 994 | 整体更重，但「强/调」少横画 |
| FT native | 878.2 | 962 | 横画也齐，但字腔更挤、笔画更抱团 |

→ **FT native 只是止血**；B 在「保住笔画」和「不把字腔糊死」之间更平衡。

## B 的 LUT 重标

`dw.rs::dw_gain(em_px, weight, light_text)` 在 FT 的 LUT 输出上给覆盖率乘一个
分段 gain（0.88–1.18），不是全局 gamma。重标后 `text-specimen` 对 Chromium
灰阶的偏差：

| 行 | 重标前 | 重标后 |
|---|---:|---:|
| 16px/400 | −2.8% | −1.0% |
| 15px/400 | −4.2% | −0.4% |
| 13px/400 | −7.6% | −1.2% |
| 11px/400 | −13.1% | −1.1% |
| 15px/700 | +13.8% | +0.1% |
| 72px/700 | −2.4% | −1.9% |
| 17px/400 | −2.6% | −0.8% |
| 14.5px/400 | −6.6% | −2.6% |
| 12px/400 | −8.7% | −2.1% |

浅底深字另有 12px 分支（gain 1.18）：`text-ui` 12px 从 −10.7% 收到 −5.4%，
现役 FT 是 −12.2%。

## 真机主窗 A/B（96 DPI，`MC_MAINUI_DUMP_SEQ`）

产物：`mainui/appearance_{ft2,dw2}/f399.png`、`mainui/lib_{ft,dw}/f399.png`。

`text-ui` 同版面的 Chromium headless 灰阶参考（`chrome_text_ui.png`）：

| 行 | B | FT |
|---|---:|---:|
| 13.5px/600 磁盘容量 | +2.7% | +3.5% |
| 12px/400 各盘已用 | −5.4% | −12.2% |
| 18px/600 卡片库 | −0.9% | −3.0% |
| 14.5px/400 九种卡片 | +1.6% | −4.0% |
| 13px/400 开机自动启动 | +1.0% | −4.2% |
| 17px/400 翻片加龘 | +5.4% | +4.3% |
| 13.5px/600 磁盘容量重复行 | +4.9% | +5.6% |
| **15px/700 玻璃/卡片明暗/强调色** | **+1.3%** | **+19.8%** |

- 视觉：`accent_dw_ft_chrome_14x.png`（B / FT / Chromium 三排）— B 与 Chrome
  的开口和横画一致；FT 明显更重且「强/调」少横画。
- 性能：主窗首帧 B 7.2–23.1 ms，FT 24.9–33.8 ms；稳态 B 2–16 ms，FT 1–15 ms，
  同一量级，B 首帧更快（字形缓存路径不同）。
- 实机 dump 里没有布局位移、裁切或崩溃；B 的 `col.a` 预乘也让通知淡入/ghost
  不再被吞。

## 顺带确认的两个事实

1. **FT 路径吞文字 alpha（确定 bug）**：`ft.rs:595-600` 只把覆盖率乘进 RGB，
   没乘 `col.a`；`notify.rs` 的 `alpha_color(...)` 淡入/ghost 透明度会失效。
   B 的 `dw.rs` 已按 `col.a` 预乘；即使不切 B，这个也该单独修。
2. **FT face 缓存 key 丢 TTC index**：`ft.rs:110-118` 只 hash 文件 reference key，
   「雅黑」和「雅黑 UI」这类同 TTC 不同 face 会共用第一个 FT face。B 的
   `face_identity()` 已带 index；FT 侧暂未改，避免动现役基线。

## DPI 模拟（`MC_FORCE_DPI`）

`minicard-bin` 新增隐藏 env `MC_FORCE_DPI`（仅测试用）：窗口、`Gfx` 和字形
`ppd` 一起用强制 DPI，`--dump` 尺寸随之 450×300 / 540×360，再缩回 360×240 对比。

| DPI | 15px/700 行 bbox 宽 | 除以缩放后 |
|---:|---:|---:|
| 96 | 167 px | 167.0 |
| 120 | 209 px | 167.2 |
| 144 | 251 px | 167.3 |

→ Factory2 的 `transform=ppd` + `fontEmSize`（DIP）没有二次缩放，横向布局正确；
纵向 bbox 受相邻行/AA 影响，未单独下结论。**这是进程内模拟，不是真 125%/150%
显示器**；真机复验仍建议做一次。

## 未验证 / 风险

- DPI 只做了 `MC_FORCE_DPI` 进程内模拟（96/120/144）；真 125%/150% 显示器、
  多屏混合 DPI 还没跑。
- 当前 B 仍把 origin 吸到整像素（和 FT 同口径），没有 1/4px 相位；这次只隔离
  「栅格源」一个变量。相位是否能把 Chrome 的红/绿边差收掉，另做。
- 彩色字形（COLR/CPAL、bitmap emoji）：B 检测到 `IsColorFont` 会整 run 回退 D2D，
  不会像 FT 那样静默丢字；但 D2D `DrawGlyphRun` 对彩色 emoji 也不保证出彩色，
  后续仍要接 `TranslateColorGlyphRun`。
- 11px/700 的全量验收阈值（§6.4）还没跑；17px/400 目前 +5.4%，略偏重。
- 真机 A/B 只覆盖主窗 appearance/lib 两页 + `text-specimen`/`text-ui` 样张；
  卡片、Dock、通知的 live 全量还没逐屏过。

## 建议

0. **止血可选**：`MC_FT_HINT_BOLD=native` 能补回 15px/700 的「强/调」横画，但字腔会变挤；不建议长期停在 native/light 二选一，B 的平衡更好。
1. **默认已切 `dw`**（`minicard-bin` live/卡片 + `native_main` 主窗），保留
   `MC_TEXT_RASTER=ft` / `dwrite` 回退。建议在真 125%/150% 显示器上再跑一轮
   appearance/lib，确认窗口缩放与多屏混合 DPI。
2. 接 `TranslateColorGlyphRun` 处理彩色 emoji，再删 `freetype-sys`。
3. 修 FT 的 alpha bug（独立于 B）；B 默认后它只在回退路径出现。
4. 1/4px 相位另做一版，把 Chrome 的红/绿边差再收一档；这次只验证了整像素 origin。

## 复跑

```bat
cd native\minicard-bin
cargo build
set MC_TEXT_RASTER=dw
target\debug\minicard-bin.exe --probe text-ui --w 360 --h 240 --ss 1 --no-glass --dump F:\mini-card\.engineering\text-dw-probe\out\ui_dw_lut4.bgra
set MC_TEXT_RASTER=ft
target\debug\minicard-bin.exe --probe text-ui --w 360 --h 240 --ss 1 --no-glass --dump F:\mini-card\.engineering\text-dw-probe\out\ui2_ft.bgra
set MC_TEXT_RASTER=dw
set MC_FORCE_DPI=120
target\debug\minicard-bin.exe --probe text-ui --w 360 --h 240 --ss 1 --no-glass --dump F:\mini-card\.engineering\text-dw-probe\out\dpi120_dw.bgra
python .engineering\text-dw-probe\crop_qiang.py
python .engineering\text-dw-probe\crop_diao.py
```

主窗 A/B：

```powershell
powershell -ExecutionPolicy Bypass -File .engineering\text-dw-probe\dump_mainui.ps1 -page appearance -raster ft -dir appearance_ft2
powershell -ExecutionPolicy Bypass -File .engineering\text-dw-probe\dump_mainui.ps1 -page appearance -raster dw -dir appearance_dw2
powershell -ExecutionPolicy Bypass -File .engineering\text-dw-probe\dump_mainui.ps1 -page appearance -raster default -dir appearance_default
```
