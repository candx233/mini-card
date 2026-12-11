# 卡片字体审计（2026-12-11 19:10）

> **后续（2026-12-11 夜）**：本报告的 P0「统一入口」已执行完毕 —— 8 卡 + Dock + 卡片空态
> 全部改走 `draw_text`；P1（字号整数化）/P2（数字字面）/P3（相位）未动。
> 见 [`../card-render-migration-20261211/REPORT.md`](../card-render-migration-20261211/REPORT.md)。
> 结论先行：**渲染器本身已经是最新的 v4，但“卡片”并没有全部接上。**
> v4（CT 3x1 + gasp + Skia 8 桶）只接到 `minicard_draw::text::draw_text`；十张卡里只有
> **通知卡 / 待办卡** 走 `draw_text`，其余 **8 张卡 + Dock** 仍直接调用
> `ID2D1DeviceContext::DrawTextLayout`，走旧的 D2D 灰阶栅格（`NATURAL_SYMMETRIC` +
> gamma 2.2）。屏幕上实际同时存在两套文字栅格。
>
> 另外两个独立问题（即使迁移完也还在）：
> 1. live 字号是 `16 × k` 缩放出来的小数（12.5 / 15 / 16.67 / 13.33 …），不是字体规则里的
>    12 / 14 / 16 / 20；native 1× + 整数落点下分数 ppem 会破坏格点一致性（规则 §0.1 自己写的）。
> 2. native 的数字/拉丁走雅黑；web 预览的 `.num` 走 Segoe UI。同一张卡的预览和桌面文字
>    字面不同，README 的「西文/数字 = Segoe UI」在 native 侧不成立。

## 1. 文字路径表（2026-12-11 工作树 / 运行中的 0.1.5 build）

| 面 | 文字入口 | 栅格 | 证据 |
|---|---|---|---|
| 通知卡 | `notify.rs` → `draw_text` ×8 | **v4** | `notify.rs:2235,2285,2327,2543,2565,2713,2811,2836` |
| 待办卡 | `todo.rs` → `draw_text` | **v4** | `todo.rs:457` |
| 时钟 | `clock.rs` + `roll.rs` → `DrawTextLayout` | 旧 D2D | `clock.rs:362`、`roll.rs:125` |
| 天气 | `weather.rs:579` | 旧 D2D | |
| 磁盘 | `disks.rs:409` | 旧 D2D | |
| 性能 | `perf.rs:255` | 旧 D2D | |
| 音乐 | `music.rs:956,979` | 旧 D2D | |
| 网络 | `net.rs:362` | 旧 D2D | |
| 番茄钟 | `pomo.rs:722` | 旧 D2D | |
| 日历 | `calendar.rs:633,648`（`draw_card_text`） | 旧 D2D | |
| Dock | `dock.rs:487,534,599,828,1062` | 旧 D2D | |
| 原生主界面 | `minicard-mainui/src/desk.rs::text` → `draw_text` | **v4** | 其余页都调这个 helper |
| WebView2 主界面 / 卡库预览 | `web/index.html` + `web/card.html` | Chromium/Skia | 不是本项目 v4 |

`draw_text` 的实现只有一条主路径：

- `native/minicard-draw/src/text.rs:969`：`draw_text` → `dw::draw_layout`；
- `native/minicard-draw/src/dw.rs:308`：`coverage::raster`（CT 3x1 + gasp）→ `quant::MaskCache`
  → `blend::premul_table` + `quant::shade` → D2D 位图；
- 直接 `DrawTextLayout` 不经过这套，用的是 `Gfx::new` 挂上去的
  `install_default_text_raster`（`text.rs:1020/1027/1087`）：`gamma 2.2`、
  `NATURAL_SYMMETRIC`、灰阶 AA。

**为什么 bd1d423 的「clock 输出逐字节不变」没暴露这个问题**：时钟本来就是
`DrawTextLayout`，v4 没接进去，所以输出当然不变；这条不能当作 v4 的回归证明。

## 2. 实际字号：不是 12/14/16/20

各卡 `Tokens::*` 都把字号乘 `r = 16 × k`，`k` 由卡片窗口尺寸 / 设计基准算出来；
默认卡片尺寸下 `k` 是小数：

| 卡 | 默认尺寸 | k | 关键字号（DIP，96 DPI 下 = ppem） |
|---|---|---:|---|
| 时钟 | 240×120 | min(1, 120/144)=0.8333 | 时间 **60** / 日期 **16.67** / 农历 **13.33** |
| 天气 | 240×180 | 0.75 | 城市 **15** / 温度 57 / 三日 **12** / 底行 **15** |
| 磁盘 | 240×180 | 180/192=0.9375 | 行 **15** / 百分比 **15** |
| 性能 | 240×120 | 120/192=0.625 | 行 **12.5** |
| 音乐 | 240×120 | 1.0 | 标题 16 / 歌手 14 |
| 网络 | 120×120 | 1.0 | 箭头 20 / 数值 42 / 单位 12 |
| 番茄钟 | 120×120 | 1.0 | 阶段 14 / 两侧 16 / 数字 38 |
| 日历 | 240×180 | 1.0 | 标题 16 / 周/日 12 |
| 待办 | 240×120 | 1.0 | 正文 16 |
| 通知 | 240×300 | 1.0（clamp 上限 1.0） | 标题 14 / 正文 12 |

规则只在 root=16 时成立；live 上小字实际是 12 / 12.5 / 13.33 / 14 / 15 / 16 / 16.67
七档，其中 12.5、16.67、13.33 是分数 ppem。125% 缩放下会更碎
（12.5→15.625、16.67→20.83），而本机是 96 DPI，问题还没放大。

## 3. 数字/拉丁字面：native 雅黑 vs web Segoe UI

- native：`TextEngine::from_system("Microsoft YaHei")`，卡内没有按 ASCII/数字切字族
  （v4 还把旧的 `latin_word_ranges` 删了）；所有数字、`GB`、`CPU`、`%` 都是雅黑拉丁。
- web：`web/card.html` / `index.html` 的 `--font-mono: 'Segoe UI', ...`，`.num` 用 Segoe UI；
  磁盘 `used/pct`、时钟 `clock-time`、天气 `w-temp`、网络 `net-val`、日历 `cal-d`、
  番茄钟 `pm-time` 都带 `.num`。
- 结果：同尺寸下雅黑数字更宽、更重（尤其 400 weight），桌面卡和卡库预览不是同一套字形。
  对照图：`../live-font-audit/face_compare.png`（16.67 / 12.5 / 15 / 12 四档，YaHei 与 Segoe UI 各一行）。

## 4. 现场证据

- 运行中的卡片（240×120 / 180）PrintWindow：`../live-font-audit/pw_*.png`；
- 4× 放大：`../live-font-audit/zoom/{clock,weather,perf,disks,calendar}_4x.png`；
- 通知卡 v4 探针：`../live-font-audit/notify_v4.png`（`--probe notify --w 360 --h 460 --no-glass`）；
- 全屏：`../live-font-audit/screen_full.png`。

现场观感与路径表一致：时钟/天气/磁盘/性能/日历是旧 D2D 的「灰阶 + NATURAL_SYMMETRIC +
gamma 2.2」，通知/待办是 v4 的 CT+gasp+Skia；旧路径的小字更毛、粗体更平（S1 对 `dw` 旧路径
的量化是 stair 高 15–20%、Bold stair 0.659 vs 0.879；D2D 路径没有逐字节复测，但同样不是
CT/gasp 这条线）。

## 5. 建议顺序

1. **P0 统一入口**：把 8 张卡 + Dock 的 `DrawTextLayout` 换成 `draw_text`（几何不动），
   保留彩色 emoji 回退；`snap_text_y` / `text_dx` / `embolden` 这些旧校正要逐卡 A/B
   决定是否保留，避免 y 方向 1px 漂移。验收：10 卡 + Dock 的 `--dump` 前后对比、
   153 张卡单测。
2. **P1 字号整数化**：把 `Tokens` 里最终 `*_fs` 量化到整数（或直接收 12/14/16/20 四档）；
   `r` 继续管间距/圆角，不动几何。优先修 12.5（性能）、16.67/13.33（时钟）、15（天气/磁盘）。
3. **P2 数字字面**：给 `TextSpec` 加 numeric/latin family（Segoe UI）或按 `tabular` 切族，
   与 web `.num` 对齐；否则至少把 README / 设计约定改成「native 数字也用雅黑」。
4. **P3 相位**：v4 的 D5 仍只做整像素 pen 吸附，长数字串（`2026年12月11日`、`210 GB / 227 GB`）
   的字距会在整数化后进一步暴露；需要 1/4 px 相位再收。

## 6. 复跑

```bat
:: 现场抓卡（PowerShell + PrintWindow，可直接复用本次脚本）
:: 通知卡 v4 探针
native\minicard-bin\target\release\minicard-bin.exe --probe notify --w 360 --h 460 --ss 1 --no-glass --dump .engineering\live-font-audit\notify_v4.bgra
python docs\verify\_bgra_to_png.py .engineering\live-font-audit\notify_v4.bgra .engineering\live-font-audit\notify_v4.png .engineering\live-font-audit\notify_v4_4x.png 360 460
```
