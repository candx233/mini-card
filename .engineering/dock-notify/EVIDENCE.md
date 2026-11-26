# Dock 通知融合 · v1 取证

> 2026-11-26 实现。环境：Windows 11 / 96 DPI / 主屏 1920×1080 / ss=2。
> 契约见同目录 `SPEC.md`；概念稿 `design-shots/dock-notify/`。

## 1. 构建与部署

```text
native/minicard-bin/target/release/minicard-bin.exe
  sha256 F4F0192644A6ED73D793FE7FA7EB7B790AC66CF96B05A29C124FF0A440B70E17
%APPDATA%/mini-card/native/0.1.5/minicard-bin.exe
  sha256 F4F0192644A6ED73D793FE7FA7EB7B790AC66CF96B05A29C124FF0A440B70E17  ← 一致
src-tauri/target/release/mini-card.exe
  sha256 02B9F556CBCF56DB695C81840400AF56222669488BE2CEFB03D7BF5F788EC29A
```

进程：`mini-card.exe` + `minicard-bin.exe --live` 已用该构建重启（2026-11-26 18:09）。

## 2. 测试

```text
minicard-core   cargo test --release  →  53 passed, 0 failed, 1 ignored
minicard-cards  cargo test --release  → 133 passed, 0 failed
minicard-bin    cargo test --release  →  49 passed, 0 failed, 1 ignored
minicard-draw   cargo test --release  →  61 passed, 0 failed
native          cargo build --release →  0 警告
src-tauri       cargo build --release →  0 警告
```

新增单测（`minicard-cards/src/dock.rs`）：

- `铃铛加宽条但不移动图标`：条宽 1000→1068、窗口 1068→1136（16 项基线），图标中心与浏览器真值逐项不变；
  铃铛中心 = 条右缘 − 18 − 24。
- `铃铛命中与图标互不干扰`：铃铛框内/±3px 命中；图标命中不把铃铛算成第 17 个。
- `关掉铃铛回到旧几何`：`dock.notify=false` → 1000/1068 与旧版一致。

## 3. 视觉/真数据取证

| 文件 | 内容 | 命令 |
|---|---|---|
| `probe_demo.png` | 离屏 1196×236：铃铛+总数角标、微信/QQ/网易云应用角标、ticker（截图数据为假） | `--probe dock` + `MC_DOCK_NOTIFY_DEMO=1` |
| `dock_live.png` | live Dock 首帧（真实 config / 真实图标 / 运行点 / 铃铛） | `--live --exit-after` + `MC_DOCK_DUMP=...` |
| `dock_ticker_live.png` | live Dock + ticker（ticker 内容为验收注入） | 同上 + `MC_DOCK_TICKER_DEMO=1` |
| `panel_live.png` | live 通知面板 360×460（真实快照：QQ「新邮件来自 Discord」） | `MC_DOCK_NOTIFY_OPEN=1 MC_DOCK_NOTIFY_FORCE=1 MC_DOCK_NOTIFY_DUMP=...` |
| `panel_live2.png` | 同一面板的「最近没有新通知」空态（最终构建，含 12% 深色压底） | 同上 |

- `panel_live.png` 是 ss=2 的 720×920 设备像素 dump，盒式降采样回 1×；面板玻璃/图标/分组/时间/正文齐全。
- 日志确认面板生命周期：`通知面板已建（默认隐藏）：360×460 @ (1146,531)` → `通知面板：打开` → 指针移开 400ms 后 `通知面板：收起`。
- 面板 dump 时 `MC_DOCK_NOTIFY_FORCE=1` 只做遮挡闸门旁路（面板在桌面层可能被窗口盖住，正常路径不设）。

## 4. 首启状态（真实 config）

```text
dock_native_version = 1
notify_dock_version = 1          ← 本次迁移写入
kind = "Notify"  enabled = false ← 原桌面通知卡已让位（条目保留）
[dock] native = true  notify = true
```

原生日志：`live：8 张卡窗口`（原 9 张，通知卡窗不再创建）+ `通知面板已建（默认隐藏）`。
主界面：Dock 页出现「通知融合」开关；卡片库/桌面卡堆隐藏通知卡并显示「通知已并入 Dock」说明。

## 5. 验收钩子（仅取证用，不设则完全走正常路径）

| 环境变量 | 作用 |
|---|---|
| `MC_DOCK_NOTIFY_DEMO=1\|hover\|active` | `--probe dock` 画假角标/铃铛/ticker |
| `MC_DOCK_NOTIFY_OPEN=1` | 启动即打开面板 |
| `MC_DOCK_NOTIFY_DUMP=<path>` | 面板每帧读回 BGRA |
| `MC_DOCK_NOTIFY_FORCE=1` | 面板 dump 时跳过遮挡闸门 |
| `MC_DOCK_TICKER_DEMO=1` | 注入一条 120s 的假 ticker |
| `MC_DOCK_DUMP=<path>` | Dock 每帧读回 BGRA |

## 6. 已知边界

- 面板按「指针离开面板+Dock 400ms」自动收起，没有全局鼠标钩子做「点击外部立即收起」。
- 运行时关闭「通知融合」后，独立通知卡窗要重启绘制进程才回来（铃铛/面板即时消失）。
- 应用角标靠应用名匹配 Dock 条目名；匹配不上只计入铃铛总数。
- ticker 的点击区在 Dock 未进场时依赖 `TICKER_VISIBLE` 把唤醒区上提 32px；先悬停再点击即可。
