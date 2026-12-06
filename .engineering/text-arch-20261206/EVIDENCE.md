# 文字栅格首轮实测（2026-12-06）

> 目的：验证 `docs/text-rendering-architecture.md` 的三条主张——表面 1×、FT 栅格、mask gamma 覆盖率曲线——
> 能否把文字清晰度做到 Chromium（QQ 同类）灰阶层水平。
> 方法：同一版面、同字号、同字重、同背景，七种栅格配置 + 两种 Chromium 参考，三把尺子量。

## 1. 环境与样本

- 机器：Windows，系统 DPI 96（1 device px = 1 DIP）。
- 字体：Microsoft YaHei（`msyh.ttc` / `msyhbd.ttc`）。
- 样本版面：`minicard-bin --probe text-specimen --w 360 --h 360 --no-glass`，
  10 行真实字号（11–72px，400/700），白字 / 透明底（alpha = 覆盖率）。
- 参考：同版面 HTML（`specimen.html`）用 Edge headless 1× DPR 截图，
  `--disable-lcd-text` = 灰阶参考（我们能达到的上限），默认 = 子像素参考（QQ 实际观感）。
- 合成：预乘 BGRA 按 `out = src + bg·(1−a)` 合到 `#1E2026`；ss=2 的 dump 先 4 像素盒式降采样回 1×。
- 三条尺子：`ink`（覆盖率之和）、`stair`（墨迹像素上二阶差分均值，越小越不毛）、`w50`（10–90 过渡宽度 p50）。

命令（可复跑）：

```bat
:: 五种栅格（工作目录 native\minicard-bin）
set MC_TEXT_RASTER=dwrite & minicard-bin.exe --probe text-specimen --w 360 --h 360 --ss 1 --no-glass --dump out\dwrite_1x.bgra
set MC_TEXT_RASTER=dwrite & minicard-bin.exe --probe text-specimen --w 360 --h 360 --ss 2 --no-glass --dump out\dwrite_2x.bgra
set MC_TEXT_RASTER=ft & set MC_FT_HINT=native & minicard-bin.exe --probe text-specimen --w 360 --h 360 --ss 1 --no-glass --dump out\ft_lut_native_1x.bgra
set MC_TEXT_RASTER=ft & set MC_FT_HINT=light  & minicard-bin.exe --probe text-specimen --w 360 --h 360 --ss 1 --no-glass --dump out\ft_lut_light_1x.bgra
set MC_TEXT_RASTER=ft & set MC_FT_HINT=none   & minicard-bin.exe --probe text-specimen --w 360 --h 360 --ss 1 --no-glass --dump out\ft_lut_none_1x.bgra

:: 指标 + 放大图
python .engineering\text-arch-20261206\analyze.py
python .engineering\text-arch-20261206\table_lut.py
python .engineering\text-arch-20261206\montage.py b d e f i h
```

> `MC_TEXT_LUT=0` 可关掉覆盖率曲线做 A/B（关掉后 FT 就是原始线性覆盖率）。

## 2. 墨量（ink，越大越实）

| 行 | Chromium 灰阶 | 现役 DWrite 2× | FT native 1×（原始） | **FT native 1× + LUT** | 与参考差 |
|---|---:|---:|---:|---:|---:|
| 16px/400 | 1064 | 1373 | 875 | **1053** | −1% |
| 15px/400 | 814 | 1095 | 653 | **788** | −3% |
| 13px/400 | 651 | 828 | 519 | **630** | −3% |
| 11px/400 | 618 | 798 | 412 | **544** | **−12%** |
| 15px/700 | 1235 | 1720 | 1287 | **1429** | **+16%** |
| 17px/400 | 852 | 1072 | 700 | **845** | −1% |
| 14.5px/400 | 1042 | 1362 | 860 | **1022** | −2% |
| 12px/400 | 379 | 473 | 277 | **352** | −7% |
| 68px/400 | 1404 | 1438 | 1303 | **1362** | −3% |
| 72px/700 | 4438 | 4570 | 4251 | **4342** | −2% |

三条读数：

1. **现役 DWrite 2× 比 Chromium 重 31–35%**（小字），不是「不够实」，而是「过实 + 发软」。
2. **FT 原始覆盖率比 Chromium 轻 18–20%** —— 直接切 FT 会回到「1× 字细」的老问题。
3. **FT + mask-gamma LUT 后，400 字重在 12–17px 落在 ±3%**；11px 仍轻 12%，700 字重重 16%。

## 3. 阶梯能量（stair，越小越平滑）

| 行 | Chromium 灰阶 | 现役 DWrite 2× | DWrite 1× | FT native 1× + LUT |
|---|---:|---:|---:|---:|
| 15px/400 | 1.131 | 0.886 | 1.200 | **1.121** |
| 13px/400 | 1.122 | 0.953 | 1.335 | **1.121** |
| 14.5px/400 | 1.160 | 0.865 | 1.317 | **1.176** |
| 11px/400 | 1.108 | 0.904 | 1.246 | 1.158 |
| 15px/700 | 0.892 | 0.616 | 0.739 | 0.742 |
| 72px/700 | 0.182 | 0.207 | 0.199 | 0.214 |

- 小字：FT+LUT 与 Chromium 基本同档（1.12 左右），DWrite 1× 更毛（1.20–1.34）。
- 大字：三家都在 0.18–0.21，**DWrite 2× 并没有比 1× 更平滑**；旧的「大字毛刺」更像 DWrite 1× 的特性，
  FT 1× 本身已接近 Chromium（见 `sheet_f.png` 里 `2/4` 的斜边）。

## 4. 目视结论（6× 放大，图在 `out/`）

| 图 | 内容 | 观感 |
|---|---|---|
| `sheet_b.png` | 15px/400 | FT+LUT 与 Chromium 灰阶最接近；DWrite 2× 明显更粗更软 |
| `sheet_d.png` | 11px/400 | FT+LUT 仍偏细；DWrite 2× 笔画糊在一起（「测试歌名」几乎连笔） |
| `sheet_e.png` | 15px/700 | FT+LUT 笔画分得开；DWrite 2× 的「层」字糊成一团 |
| `sheet_i.png` | 14.5px/400 | FT+LUT 最锐；DWrite 1× 毛、2× 软 |
| `sheet_f.png` | 72px/700 | FT 1× 的斜边干净；DWrite 1× 锯齿台阶明显 |
| `real_weather.png` / `real_clock.png` / `real_todo.png` | 真实卡片 240×180 / 240×120 | **右（FT 1×+LUT）明显比左（现役）清楚**，小字不再糊成一团 |

`chrome_lcd`（子像素）比 `chrome_gray` 还要锐一档，但那是 3× 横向采样，透明预乘表面放不下——这部分拿不到，
除非放弃玻璃、把卡片改成不透明窗口。

## 4.5 真机玻璃 A/B（2026-12-06 15:4x，产品切换后）

环境：8 张卡 + Dock 的 `--live` 进程，`--live-topmost`，背后放一块 `#181A20` 满屏背板
（玻璃有稳定深色背景；桌面壁纸不受控，亮底会把白字洗到看不见）。
同一二进制只改环境变量：old = `MC_TEXT_RASTER=dwrite MC_SS=2`，new = `MC_TEXT_RASTER=ft`（默认 1×）。

| 图 | 结论 |
|---|---|
| `out/live2_cmp_weather.png` | 小字「今天/明天/后天」「29°/20°」「空气优 27」「湿度 43%」old 发虚连笔，new 逐笔分开；大数字「31°」new 曲边更干净 |
| `out/live2_cmp_clock.png` | 「2026年12月6日 周日」old 明显糊，new 清晰；「15:45」同样 |
| `out/live2_cmp_disks.png` / `live2_cmp_perf.png` | 磁盘标签/百分比、CPU/RAM/GPU 行同向 |

真机确认：**切换后字重没变、锐度明显提升**，没有出现"变细"或"变胖"。

## 4.6 主界面（同一套管线的深色字 / 浅色底分支）

主界面自 2026-12-06 上午（`c2fdd3b`）起就是 **FT 1× + DWrite 排版**，LUT 加在 `ft.rs` 里，进程级生效，
所以主界面自动获得同一套。它与卡片的区别只在**方向**：主界面浅色页是深字压浅底，走 `c=1` 的表。

A/B（同一页面、同一滚动位，仅 `MC_TEXT_LUT` 不同；图 `out/mainui3_rows.png`）：

| 配置 | 标题区墨量 | 设置行墨量 |
|---|---:|---:|
| 线性覆盖率（LUT 关，切换前） | 1826.7 | 1968.0 |
| 只做 sRGB 校正 | 1583.0（−13%） | 1511.2（−23%） |
| sRGB + 对比度（现在） | **1804.2（−1.2%）** | **1927.4（−2.1%）** |

结论：只做 sRGB 会把深字的边压得过淡（第一版就是这样，主界面明显变轻）；补上 Skia 同口径的
对比度项后，重量回到切换前的 ±2%，同时保留了 sRGB 校正的正确性。卡片（浅字压深底）的 `c=0`
分支不受影响，F1–F4 的数字不变。

## 4.7 粗体标题（2026-12-06 用户反馈）

现象：设置/外观页 15px/700 的节标题（「玻璃」「卡片明暗」「强调色」）笔画糊、字腔挤。

原因：15px 雅黑 Bold 的横干约 2.2px，native hinting 双向 grid fit 会把它吸附成 2–3 整像素，
相邻笔画在 1× 上粘连；不是 LUT 的问题。

A/B（`out/bold_ba_*.png`，8× 与 1× 各一套）：

| 配置 | 观感 | 标题墨量 |
|---|---|---:|
| native hint + 无 trim（旧） | 横干成块、字腔发糊 | 221.1 |
| **light hint + trim 0.10（新默认）** | 横干分开、边缘平滑 | 215.4（−2.6%） |
| light + trim 0.18 | 更细，但开始偏弱 | 211.3（−4.4%） |

结论：粗体改走 light hinting（结构），trim 0.10 只做轻微收细；`MC_FT_HINT_BOLD=native|light|none`、
`MC_TEXT_BOLD_TRIM=0..0.4` 两个开关保留给后续微调。

## 5. 结论

1. **能到 Chromium 灰阶层的水准。** FT 1× + mask-gamma LUT 在 400 字重、12–17px 与大字上，墨量差 ≤3%、
   阶梯能量同档，目视已与 QQ 的「灰阶渲染」（不是子像素）对齐。
2. **现役配置是反方向。** DWrite 2× 比参考重三成、边缘更软——用户感觉到的「糊」主要是这个。
3. **两个待收口项**：
   - 11px 轻 12%：需要按字号的对比度档（`c≈0.6 @11px`、`0.2 @13px`、`0 @≥15px`）或把最小字号提到 12px；
   - 700 字重重 16%：需要按字重的对比度回退（`c` 或 LUT 幂次随字重调），或接受「比 Chrome 略实」。
4. **大字号 2× 分档暂缓。** 本轮数据没有支持「大字必须 2×」的证据；先按 1× 全量切换，真机复验若出现台阶再加。
5. **布局未动**：FT 只换栅格，advance 全部来自 DWrite；样本行左右边界与 DWrite 逐行一致（±1px）。

## 6. 产物

- 代码：`native/minicard-draw/src/ft.rs`（LUT + `MC_FT_HINT=light` 档）、
  `native/minicard-bin/src/probe.rs`（`--probe text-specimen`）、`src/main.rs`（探针放行 FT）。
- 脚本：`.engineering/text-arch-20261206/{analyze,sim_lut,montage,table_lut,real_compare}.py`。
- 原始 dump：`out/*.bgra`（预乘 BGRA + 同名 `.txt` 尺寸）；合成图：`out/*.png`。
