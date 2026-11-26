# 天气卡布局整理 + 音乐卡歌手字号 · 取证（2026-11-26）

> 契约见同目录 `SPEC.md`。环境：Windows 11 / 96 DPI / 主屏 1920×1080 / 卡片 ss=2 超采样。
> 视觉证据取自与 live 同一条 `paint` 代码路径的离屏探针（`--probe weather|music`，240×180 / 240×120，
> ss=2 再盒式降采样到 1×），合成到用户壁纸（`F:\图片\wallpaper\friends.jpg`，cover 1920×1080 +
> 三次盒模糊 σ=5，与 `minicard-draw/src/glass.rs` 同算法）。

## 1. 构建与部署

```text
native/minicard-bin/target/release/minicard-bin.exe
  sha256 9FBEEA3E792DF89C844CA49DA78195731075A3AF043683876897997A2AE4E63A
%APPDATA%/mini-card/native/0.1.5/minicard-bin.exe
  sha256 9FBEEA3E792DF89C844CA49DA78195731075A3AF043683876897997A2AE4E63A  ← 一致
src-tauri/target/release/mini-card.exe
  sha256 743DC5A7BECF034137EEFB295A4DE65A0F2A1AFA23C8F984E4D50B3710425F0A
```

进程：`mini-card.exe` + `minicard-bin.exe --live` 已用该构建重启（2026-11-26 18:52）；
原生日志 `live：8 张卡窗口`、`天气已刷新：绍兴市 13.3° 预报 3 天`。
最终构建的探针 dump 与出图时的 dump 逐字节一致（`wx_final.bgra` == `wx_c.bgra`、
`music_final.bgra` == `music_after.bgra`），所以上面的 before/after 图就是最终产物。

## 2. 测试

```text
minicard-cards  cargo test --release  → 136 passed, 0 failed   （本次 +3）
minicard-bin    cargo test --release  →  49 passed, 0 failed, 1 ignored
native          cargo build --release →  0 警告
src-tauri       cargo build --release →  0 警告
```

新增单测：

- `weather::tests::三日高低温与日期同档且塞得进一列`：t_fs == day_fs == 12.75；`-20°/-18°` 实测宽 ≤ 68px 列宽。
- `weather::tests::大图标底对齐大温度行盒`：图标盒底 == 大温度行盒底（±0.01），盒宽高 == sun_sz。
- `music::layout_budget_tests::歌手字号放大后右列仍装得下`：artist 14 / 行盒 17.5；右列三块合计 97.5 ≤ 100。

## 3. 量化：天卡（240×180，1× 墨迹）

| 元素 | 改前 | 改后 |
|---|---|---|
| 大图标墨迹 y 中心 | 42.0 | **50.8**（大温度墨迹中心 50.5，差 0.3） |
| 三日高低温字号 / 墨迹高 | 10.875 / 9.5px | **12.75 / 11.5px** |
| 三日日期墨迹 y | 89.5–102.0 | 87.5–100.0 |
| 城市墨迹 y | 9.5–24.0 | 9.5–24.0（不动） |
| 底行墨迹 y | 156.5–169.0 | 156.5–169.0（不动） |
| 顶 / 底墨迹留白 | 9.5 / 11.0 | 9.5 / 11.0（无裁切） |

布局树（探针 `--debug-layout`，改后）：顶栏 7.70–74.87（左列 67.17）、图标 25.37–74.87、
三日块 80.12–148.53（内容 87.12–141.53）、底行 153.79–173.55。

## 4. 量化：音乐卡（240×120，1× 墨迹）

| 元素 | 改前 | 改后 |
|---|---|---|
| 歌手字号 / 行盒 | 13 / 16.25px | **14 / 17.5px** |
| 歌手墨迹 y / 高 | 39.5–50.0 / 10.5px | 39.0–50.5 / **11.5px** |
| 歌手墨迹宽 | 42.5px | 45.5px |
| 墨迹：歌名底→歌手顶 / 歌手底→进度条顶 | 11.5 / 12.5px | 11.5 / 12.5px（仍居中） |
| 右列三块合计 | 96.25px | 97.5px（内容区 100，不溢出） |

## 5. 主界面预览同源（web/card.html）

无头 Edge 注入 `__TAURI__` 桩按真卡尺寸（240×180 / 240×120，DSF=2）渲染，computed 几何与原生逐项一致：

| 项 | web | native |
|---|---|---|
| `.w-top` y / h | 7.71875 / 67.15625 | 7.70 / 67.17 |
| `.w-sun` y..bottom | 25.375..74.875 | 25.37..74.87 |
| `.w-temp` y..bottom | 27.96875..74.875 | 27.95..74.87 |
| `.w-3` y / h | 80.125 / 68.40625 | 80.12 / 68.41 |
| `.w-air` y / h | 153.78125 / 19.75 | 153.79 / 19.76 |
| `.w-day .t` font-size / line-height | 12.75 / 12.75px | 12.75 |
| `.mc-artist` font-size / line-height / y | 14 / 17.5px / 36.25 | 14 / 17.5 / 36.25 |

## 6. 桌面层复核

`python docs/verify/mc_verify_release.py`：8 张卡 + Dock 全部 `NOACTIVATE=YES`，
卡片全在普通窗口之下；`① NOACTIVATE 全在位 PASS / ② 被压在卡片之下的普通窗口 无 PASS / ③ Dock PASS`。

## 7. 证据文件

| 文件 | 内容 |
|---|---|
| `compare_weather.png` | 天气卡 改前 / 改后 并排（2×）+ 改动说明 |
| `compare_music.png` | 音乐卡 改前 / 改后 并排（2×） |
| `weather_before.png` / `weather_after.png` / `music_before.png` / `music_after.png` | 单张 2× 合成图 |
| `web_weather_after.png` / `web_music_after.png` | web/card.html 同尺寸实拍（深色底，无壁纸） |
| `web_shot.mjs` | 无头 Edge + CDP 桩渲染脚本 |
| `compose_probe.py` | 探针 BGRA → 壁纸合成 |

## 8. 已知边界

- 原生活卡窗口是 DComp swapchain + `WS_EX_NOREDIRECTIONBITMAP`，`PrintWindow(PW_RENDERFULLCONTENT)`
  读回全黑，遮挡状态下无法直接截活卡；本次用同代码路径的离屏探针 + web 同源几何双重取证。
- 改动只动了「对齐 / 字号 / 三日块留白」，未改数据口径、图标路径、跑马灯与交互；
  长歌手名在 14px 下的跑马灯逻辑未改（溢出判据 `measure` 随字号自适应）。
