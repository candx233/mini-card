# 天气卡：三日预报图标 + 底行字号放大 · 取证（2026-11-26 二改）

> 用户原话：「天气卡的三天预报标志可以调大一点 还有底部的字体也可以再大一点」。
> 现网尺寸 = 240×180（4×3 格，config.toml `weather-1`），设计基准 320×240（k=0.75）。
> 只动「三日图标边长」与「底行字号」，以及为腾高度收掉的四处留白；
> 不改数据口径、图标路径/描边、配色、刷新节流与交互。

## 1. 改动

| 位置 | 项 | 改前（设计 px / 活卡 px） | 改后（设计 px / 活卡 px） |
|---|---|---|---|
| `.w-day svg` / `day_ic` | 三日预报图标边长 | 25 / 18.75 | **30 / 22.5**（+20%） |
| `.w-air` / `air_fs` | 底行字号 | 17 / 12.75 | **19 / 14.25**（+11.8%） |
| `.w-air` / `air_lh` | 底行行盒（继承 1.55） | 26.35 / 19.76 | 29.45 / 22.09 |
| `.w-3` / `d3_pv` | 三日块上下 padding（+1px 边框） | 8 / 6 | 6 / 4.5 |
| `.w-3` / `d3_mt` | 三日块上边距 | 7 / 5.25 | 6 / 4.5 |
| `.w-day` / `day_gap` | 三日列内间距（图标上下两处） | 5.5 / 4.125 | 5 / 3.75 |
| `.w-air` / `air_mt` | 底行上边距 | 7 / 5.25 | 5 / 3.75 |

腾高度账（设计 px）：图标 +5、底行行盒 +3.1 → **+8.1**；
让出：`d3_pv` 2×2 + `d3_mt` 1 + `day_gap` 2×0.5 + `air_mt` 2 = **8.0**。
三日块净高保持不变（90.55 设计 px），整栈居中后上下留白不动。

改动文件：

- `web/card.html`（主界面卡片库预览 iframe 与设计基准同源）
- `native/minicard-cards/src/weather.rs`（活卡自绘 tokens + 2 条新单测）
- `native/minicard-bin/src/probe.rs`（新增 `MC_WX_ICON` / `MC_WX_AIR` A/B 钩子，仅探针）

## 2. 量化：web（无头 Edge，240×180，DSF=2，同一份 card.html）

| 项 | 改前 | 改后 |
|---|---|---|
| 三日图标盒 | 18.75 | **22.50** |
| 三日图标墨迹（云+太阳 / 雨 / 云） | 15.0×12.5 / 15.0×14.0 / 15.0×10.5 | **17.5×15.0 / 17.5×16.5 / 17.5×12.5** |
| 底行字号 / 行盒 | 12.75 / 19.7625 | **14.25 / 22.0875** |
| 底行墨迹高 | 13.0 | **14.5** |
| 底行墨迹离卡下沿 | 10.0 | 10.0 |
| 顶 / 底墨迹留白 | 9.5 / 10.0 | 9.5 / 10.0 |
| `.w-3` 上边 y / 高 | 80.125 / 68.406 | 79.344 / 68.406 |
| `.w-air` 行盒 y | 153.781 | 151.500 |

## 3. 量化：native 探针（minicard-cards::weather · 240×180 · ss=2 · --no-glass · 预乘 BGRA）

改前 = `%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe`（旧嵌入，sha256 `375B7C66…`）；
改后 = 本次构建（sha256 `157AC855…`）；同一命令、同一 dump 口径：

```text
minicard-bin.exe --probe weather --w 240 --h 180 --ss 2 --no-glass --dump <x>.bgra --exit-after 1500
```

| 项 | 改前 | 改后 |
|---|---|---|
| `id=8120` 三日图标盒 | x=36.62 y=105.67 18.75×18.75 | **x=34.75 y=103.01 22.50×22.50** |
| `id=8020` 三日块 y / 高 | 80.12 / 68.41 | 79.34 / 68.41（净高不变） |
| `id=8200` 底行文字 y / 高 / 宽 | 153.79 / 19.76 / 67.52 | **151.50 / 22.09 / 75.47** |
| 三行墨迹宽（左 / 右） | 68 / 55 | **76 / 62** |
| 三日图标墨迹 宽×高（三列） | 16×13 / 16×14 / 16×10 | **18×15 / 18×16 / 18×13** |
| 底行墨迹 y / 离卡下沿 | 156–170 / 10.0 | 156–170 / 10.0 |
| 顶 / 底墨迹留白 | 10.0 / 10.0 | 10.0 / 10.0 |
| 两条分隔线 y | 80 / 147 | 79 / 146 |

web 与 native 同口径差 ≤0.5px（`.w-3` 高 68.406 vs 68.41、底行行盒 22.088 vs 22.09、图标盒 22.50 两侧一致）。

## 4. 测试

```text
native/minicard-cards  cargo test --release → 139 passed, 0 failed（本次 +2）
  weather::tests::三日图标与底行放大后不溢出
    —— 锁 day_ic=30 / air_fs=19 / air_lh=29.45、三日块净高 90.55 不变、活卡档 22.5 / 14.25
  weather::tests::底行放大后盒底不贴卡沿
    —— 底行盒底仍 ≈173.58（卡高 180，离沿 >5），图标盒宽 == day_ic
native/minicard-bin    cargo build --release → 成功（新嵌入用）
```

## 5. 构建与部署

```text
native/minicard-bin/target/release/minicard-bin.exe
  sha256 157AC855C084BC65D97C30630DB989295E2863F6E5504818E97C1848F811CA58
src-tauri/target/release/mini-card.exe
  sha256 B54A54731AB7C1D3127380A469EC79AC61D65EDD92B4587354375AB96484405D
%APPDATA%/mini-card/native/0.1.5/minicard-bin.exe
  sha256 157AC855C084BC65D97C30630DB989295E2863F6E5504818E97C1848F811CA58  ← 与 repo 构建一致
```

进程：停旧实例（`mini-card.exe` 46012 / `minicard-bin.exe --live` 40984）→ 重编 → 重启；
新实例 `mini-card.exe` 35652 + `minicard-bin.exe --live` 45444，子进程 exe 路径 =
`%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe`（= 上面那枚新构建，非旧嵌入）。
原生日志（`%TEMP%\minicard-native.log`）：

```text
live：8 张卡窗口（磁吸 开，固定间距 15px）
天气已刷新：绍兴市 11.5° 预报 3 天
```

窗口句柄实测：`MiniCardLive · Weather` rect = (1407,45)-(1647,225)，240×180（= config.toml 的卡尺寸）。

活卡屏幕截图本次**没能取到**：卡片区域被前台 Word 窗口整块盖住（卡片是 desktop 层级、
永远在普通窗口之下；`CopyFromScreen` 只能拍到最上层）。这与上一轮 EVIDENCE 记录的
「DComp swapchain + WS_EX_NOREDIRECTIONBITMAP → PrintWindow 读回全黑」是同一个限制，
所以活卡外观以上面的 native 探针为准 —— 探针与 live 走同一份 `weather::paint`
（`--probe weather` 直接调 `minicard_cards::weather::paint`），且本次部署的二进制
sha256 与探针所用二进制一致。

## 6. 证据文件

| 文件 | 内容 |
|---|---|
| `compare_before_after.png` | web 改前/改后：整卡 2× + 三日块/底行 4× |
| `compare_native.png` | native 探针改前/改后并排（2×） |
| `probe_before_2x.png` / `probe_after_2x.png` | native 探针原图（ss=2） |
| `probe_before_1x.png` / `probe_after_1x.png` | 盒式降采样 1×（墨迹量化口径） |
| `variants/A-base.png` / `after.png` | web 改前 / 改后原图（240×180 @2×） |
| `shot.mjs` / `variants.mjs` | 无头 Edge + CDP 桩渲染（240×180，DSF=2） |
| `probe_convert.py` | BGRA（预乘）→ 合成 PNG + 墨迹量化 |
| `shot_live.ps1` | 活卡窗口枚举 + 桌面截图（本次被前台窗口遮挡，留存备下次用） |
| `long.png` | 最坏数据形态（乌鲁木齐市 / -19° / 空气质量 重度污染 / 湿度 100% / -12°/-20°） |
| `compare.py` / `sheet.py` / `zoom.py` / `compare_sheet.py` / `compare_native.py` | 量化与拼图脚本 |

## 7. 已知边界

- 现网天气卡只有 240×180 一档（模板固定 4×3 格）；若将来放开尺寸档，字号/间距按 k 等比，
  上述 Δ 比例同样成立，但仍需用探针在目标档复量一次（底行是最后一行，任何增大都要复核离沿距离）。
- 三日图标放大后描边随边长等比变粗（`stroke * size/24`：1.25→1.5 活卡 px），与「图标变大」一致；
  若只想放大图形不放大笔画，需单独调 `day_stroke`。
- 最坏数据形态已复核（`long.png`）：空气质量「重度污染」+「湿度 100%」左 118.2 + 右 ≈75 + 间距 6
  = 199 ≤ 216（可用宽），三列负两位数高低温 -12°/-20° 也在 68px 列内不裁；
  上下墨迹留白仍 9.5 / 10.0，底行离沿 10.0。
- 还能再加多少：图标 ≈32 设计 px、底行 ≈20.5 设计 px 是这批留白收完后的上限
  （再大就要动 `.w-3` 的分隔线留白或大温度，视觉上会破坏「上疏下紧」的节奏）。
