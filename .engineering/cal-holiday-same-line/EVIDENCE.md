# EVIDENCE · 日历卡节日与「年/月」同档（2026-11-26）

> 契约见同目录 `SPEC.md`。环境：Windows 11 / 96 DPI / 主屏 1920×1080 / 卡片超采样 ss=2。
> 原生视觉证据取自与 live 同一条 `paint` 代码路径的离屏探针（`--probe calendar`，ss=2 再 2×2 盒降采样到 1×）；
> Web 证据取自无头 Edge 按真卡尺寸（240×180）渲染 `web/card.html`。

## 1. 改动（源文件）

```text
web/card.html
  .cal-holiday: font-size .8125rem → 1rem；line-height 仍 1.3（与 .cal-title 同行盒 20.8px）
                撤掉 2026-11-23 加的 position:relative; top:.03125rem（同字号后墨迹底边自然共线）
native/minicard-cards/src/calendar.rs
  Tokens::cal: holiday_fs .8125r → 1.0r；holiday_lh .8125r*1.3 → 1.0r*1.3；holiday_dy .03125r → 0
  ink_bottom_tests: 新增「节日字号行盒与年月标题同档」「节日同档后标题行仍塞得下」，
                    墨迹底边测试沿用 0.15px 阈值；删掉已无意义的「底边补偿随尺寸线性缩放」
```

字重（节日 500 / 标题 600）、颜色（accent 66% 混 fg）、间隔 `lead_gap`（7px）均未动。

## 2. Web（headless Edge，`card.html?kind=Calendar&preview=1`，240×180，2026-11-26 感恩节）

computed 几何（`_web_cal.mjs` 打印，DSF=1 与 DSF=4 一致）：

| 元素 | x | y | w | h | font-size | line-height |
|---|---|---|---|---|---|---|
| `.cal-title`（2026年11月） | 12 | 10 | 92.484 | 20.797 | **16px** | 20.8px |
| `.cal-holiday`（感恩节） | 111.484 | 10 | 48 | 20.797 | **16px** | 20.8px |

- 两个盒 **y、h、bottom（30.797）完全相同** → 同一行盒、同一基线。
- 头部余量：节日右缘 159.484，‹ 按钮左缘 186 → **26.5px**；`.cal-lead` `scrollWidth == clientWidth == 147`（无溢出、无省略号）。
- `.cal-holiday` computed `position: static`、`top: auto`（旧 0.5px 补偿已撤）；`Runtime.exceptionThrown` 为空。

像素口径（深色，2026-11-26）：

| 口径 | 「月」墨迹底行 | 「节」墨迹底行 | 差 |
|---|---|---|---|
| DSF=1 | 27 | 27 | 0 |
| DSF=4（4× 像素） | 112 | 112 | 0 |

Chromium canvas `actualBoundingBoxDescent`：16px/600 标题 = 2、16px/500 节日 = 2（同字号后一致；
13px 时为 1 → 旧 0.5px 补偿就是补这个差）。浅色主题同源出图核过（`web_light_4x.png`）。

## 3. 原生（生产口径 ss=2，`MC_CAL_DATE=2026-11-26`）

墨迹包围盒（dump 原始 480×360 即 2× 坐标，`_ink.py` 量；阈值只影响抗锯齿边缘行）：

| 字 | 改前（13px） | 改后（16px） |
|---|---|---|
| 标题「月」 | y 28..57 | y 28..57 |
| 节日「感」「节」 | y 34..57 | **y 28..57** |

同字号后两者的字面墨迹上下沿完全相同（同基线 + 同一 em 面）。DWrite overhang（`ink_descent`）：
标题「月」2.1641px；30 个节日最差为「春节」2.086px，差 **0.078px** ≤ 0.15px（`holiday_dy = 0`）。

改前 / 改后逐像素差（同一 `--probe calendar --w 240 --h 180 --ss 2`）：

- 全卡差异 1743 像素，**全部落在 2× x 221..315（= 1× 110.5..157.5，正是节日文字带）**，且只在 1× y < 35（头部）；
- 星期行、日期网格、今日块、‹ ›、卡片底/描边 **逐字节相同**（`y >= 35` 区域差异 0 像素）。

头部塞得下（布局真值）：标题「2026年12月」91.2 + 间隔 7 + 最长节日 48 = 146.2 ≤ 头部可用 168
（= 240 − 左右 pad 24 − ‹› 42 − head_gap 6）；到文字裁切带右缘（180.04）余 21.8px。
6 行月份 + 3 字节日（2026-08-27 中元节）出图正常：`after_6row_1x.png`。
浅色主题出图正常（`after_light_1x_lightbg.png`）。

**已部署二进制复现**：`%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe --probe calendar ... --ss 2`
的 dump 与出图用的 `after.bgra` **SHA-256 完全相同**（`A52639AF…3E0B74`），说明线上绘制进程就是被验的这份代码。

## 4. 测试与构建

```text
minicard-cards  cargo test  → 137 passed, 0 failed（calendar::ink_bottom_tests 3 条全过）
minicard-bin    cargo test  →  49 passed, 0 failed, 1 ignored
minicard-bin    cargo build --release → 通过（0 警告）
src-tauri       cargo build --release → 通过（0 警告）
```

新增/改写的单测：

- `节日字号行盒与年月标题同档`：240×180 与 360×270 下 `holiday_fs == title_fs`、`holiday_lh == title_lh`、`holiday_dy == 0`。
- `节日墨迹底边与年月标题共线`：30 个节日逐个量 DWrite overhang，与标题差 ≤0.15px。
- `节日同档后标题行仍塞得下`：按真实字体量「最宽标题 + 间隔 + 最长节日」≤ 头部可用宽度（240 与 360 两档）。

## 5. 部署（本机）

```text
native/minicard-bin/target/release/minicard-bin.exe
  sha256 375B7C66E10125D49F08A52C85BB9E7C2D0734A236BB9B1A8107FAED26AB6529
%APPDATA%/mini-card/native/0.1.5/minicard-bin.exe
  sha256 375B7C66E10125D49F08A52C85BB9E7C2D0734A236BB9B1A8107FAED26AB6529  ← 一致
src-tauri/target/release/mini-card.exe
  sha256 9A00235DDF456F39E6D8C52ED9A2BC710681E7CED50C76AD45DB257703132B35
  （tauri frontendDist=../web + build.rs 内嵌 native，Web 预览与原生绘制都已更新）
```

进程：`mini-card.exe`（PID 46012）+ `minicard-bin.exe --live`（PID 40984）已用该构建重启；
原生日志：`live：8 张卡窗口`、`超采样 ss=2`、`Dock 自绘：17 项`、`天气已刷新：绍兴市 12° 预报 3 天`。

> 备注：Rust/PE 链接带 PE 时间戳，同一份源码重编两次的 exe 哈希会变；因此最终以「最近一次构建 == 部署文件」
> 为准，并用该部署文件 `--probe` 复现出图（见 §3 末），而不是跨构建比哈希。

## 6. 证据文件

| 文件 | 内容 |
|---|---|
| `before.bgra` / `after.bgra` | 改前 / 改后 ss=2 原始 dump（480×360） |
| `before_1x.png` / `after_1x.png` | 2×2 盒降采样 + 2 倍放大的 1× 出图 |
| `compare_before_after.png` | 改前 / 改后上下并排（含中文标注） |
| `after_6row_1x.png` | 6 行月份 + 中元节（2026-08-27）不裁切 |
| `after_light_1x_lightbg.png` | 浅色主题出图（合成浅底） |
| `web_dark_1x.png` / `web_dark_4x.png` / `web_light_4x.png` | Web 同尺寸实拍（深/浅、DSF=1/4） |
| `web_dark_4x_w600.png` | A/B 参考：节日若也用 600 字重的样子（未采用，主次靠颜色区分） |
| `deployed_after.bgra` | 部署二进制复现的 dump（与 `after.bgra` 同哈希） |
| `deployed_after_1x.png` / `before_head_zoom.png` / `after_head_zoom.png` | 部署二进制出图 / 改前后头部 8× 放大 |
| `_bgra.py` / `_ink.py` / `_web_cal.mjs` / `canvas_metric.html` | 取证脚本（dump→PNG、墨迹量取、Web computed+截图、canvas 度量） |

## 7. 已知边界

- 字重仍为 500：同字号下墨迹高度已与标题一致（16px 字面 asc/desc 相同），颜色 accent 混一档负责主次；
  若以后用户要求「完全一样粗」，把 `weight` 500→600 即可（`web_dark_4x_w600.png` 是可预览的 A/B）。
- 「感 / 恩」这类心字底的字形，墨迹最低点比「月」浅 ~0.5 设计 px（字面设计差异，13px 时同样存在）；
  DWrite overhang 差 0.078px，1× 下最多表现为 1 行抗锯齿深浅差，不是本次改动引入的对齐偏差。
- 只保证 UI 可达的 240×180（4:3 最大档 480×360 抽验）；手改 config 到更窄尺寸时，节日会被省略号/裁切带截断（与旧版一致）。
