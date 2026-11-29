# 取证 · Dock 点 QQ 新开实例 + 「启动中」气泡不跟图标（2026-11-29）

## 0. 现场

- Windows 11，1920×1080 @96 DPI；Dock 17 项 / 48px / mag=50 / `z=Desktop` / `notify=true`。
- QQ 9.9.37（`E:\QQ\QQ.exe`），**已登录、关在托盘**：
  - `qq.exe` 进程 4 个，启动时间均为 11:39（当天未重启）；
  - 顶层窗：132172（主面板 1054×695）、462434（会话 800×600）、66786（会话 720×640）
    **全部 `IsWindowVisible=false`**；另有 48×39 / 32×39 小工具窗、IME / GDI+ 钩子窗。

## 1. D1 根因（旧代码）

`native/minicard-bin/src/appwin.rs` 的 `click()`：

```rust
let wins = visible_windows();          // ← 只枚举可见顶层窗
let mine: Vec<isize> = wins.iter()
    .filter(|(_, exe)| same_app(&key, exe)) ...
if mine.is_empty() { /* 回退 launch() */ }
```

QQ 关托盘 = `SW_HIDE` 级隐藏，**不是最小化**（最小化的 `IsWindowVisible` 仍为 true），
所以 `visible_windows()` 里 0 个 `qq.exe` → 走 `ShellExecuteW("open", QQ.lnk)` → 再起一个 QQ。
QQ 启动器日志（`%APPDATA%\QQ\log\app_launcher-20261129.log`）每点一次会多一段
「成功的分割线」，可作为「又启动了一个实例」的旁证。

## 2. D1b 根因（修 D1 时暴露）

同一隐藏窗「只 `SW_SHOW` 不激活」与「抢到前台后」的 `PrintWindow(PW_RENDERFULLCONTENT)` 墨迹率：

| 状态 | 墨迹率 | 判定 |
|---|---|---|
| 隐藏（初始） | `print=True` / `GetDIBits` 0 行（取不到内容） | — |
| 只 `SW_SHOW`，不激活（+0/200/500/1000ms） | **0%** | 会被当成空壳 |
| `SW_SHOW` + 四连抢前台（fg=132172） | **63%** | 正常主面板 |

所以「先验内容、后抢前台」的顺序会把真主窗误判成空壳。修复为
**显示 → 抢前台 → 等 180ms → 验内容**；`activate_app`（通知路径）同步改序。

## 3. D1 / D1b 修复后真机验证

### 3.1 独立点击探针（`--probe click-app`）

前置：QQ 全部窗口 `SW_HIDE`；`Get-Process QQ` = **4**。

```powershell
& native\minicard-bin\target\debug\minicard-bin.exe --probe click-app `
    --app 'C:\Users\Public\Desktop\QQ.lnk' --hold-ms 800
```

```
dock 点击：e:\qq\qq.exe 隐藏窗 hwnd=132172 已显示并到前台=true（墨迹 Some(64)%）
probe click-app: app=C:\Users\Public\Desktop\QQ.lnk -> activated
```

- 点击后：`IsWindowVisible(132172)` = **true**；两个会话窗仍 false；
- `qq.exe` 进程数：**4 → 4**；
- QQ 启动器日志 `app_launcher-20261129.log` 最后一段仍是 **19:39:10**（21:15~21:36 的多次
  click-app / Dock 点击测试**没有新增**启动记录）→ 没有 Second Instance。

### 3.2 隔离 live Dock 内点击（真实 UI 链路）

用隔离 `APPDATA`（`cards=[]`，Dock 复制用户 17 项、`cx=900,y=500,notify=false`）+
`MC_LIVE_INSTANCE=docktest` 起第二份 `--live`，`MC_DOCK_CLICK=12` 在 3s 后派发一次 QQ 点击：

```
MC_DOCK_CLICK：派发点击 [12]
dock 点击：e:\qq\qq.exe 隐藏窗 hwnd=462434 是空壳（墨迹 0%），跳过
dock 点击：e:\qq\qq.exe 隐藏窗 hwnd=66786 是空壳（墨迹 0%），跳过
dock 点击：e:\qq\qq.exe 隐藏窗 hwnd=132172 已显示并到前台=true（墨迹 Some(63)%）
dock 点击 [12] QQ → activated（756 ms）
```

小会话窗确实是空壳（拉起后仍 0%），主面板被正确选中；无 `ShellExecute`。

> 修复前同一场景（先验后抢）：
> `132172 是空壳（墨迹 0%）… 只有空壳隐藏窗，放弃显示（不重开实例）`
> → 点了 QQ 什么都不出现。这正是 D1b。

## 4. D2 气泡跟随——逐帧 trace

在 `live.rs` 加过一次性 `MC_DOCK_BUBBLE_TRACE`（验证后已删除），逐帧打印
`anchor / cx / icon_cx / icon_top / ease / px / hover`。测试序列：指针钉在 QQ 图标上
→ `MC_DOCK_CLICK=12` 派发点击 → **立刻把指针移出 Dock**（整排从放大态缩回）。

点击当拍：

```
bubble trace: anchor=12 cx=812.00 icon_cx=812.00 icon_top=Some(156.0) ease=1.000 px=812.0 hover=Some(12)
```

指针离开、整排收完：

```
bubble trace: anchor=12 cx=812.00 icon_cx=812.00 icon_top=Some(180.0) ease=0.000 px=812.0 hover=None
```

- `cx` 每帧 == 被点图标 `icon_cx`（`anchor=12`，不是悬停/最后指针位置）；
- `icon_top` 156 → 180（图标 1.5× → 1×，顶边下移 24px），气泡随之落下来。

另一次（指针被用户挪到 px=477、点的是第 12 项）能直接看出 x 也跟着锚定图标走：

```
anchor=12 cx=825.55 icon_cx=825.55 ease=0.565 px=477.0 hover=None
...
anchor=12 cx=811.80 icon_cx=811.80 ease=0.000 px=484.0 hover=None
```

旧实现这里会停在 `hover_i`（别的图标）或 `px≈477~484`，不会回到 812 附近。

## 5. D2 像素量尺（`MC_DOCK_DUMP_SEQ`）

同一序列的 Dock 帧（2× 超采样，窗口 1128×236 逻辑 → 2256×472 像素）逐帧量气泡 bbox：

| 时刻 | 气泡 top | 气泡 bottom | 锚定图标顶边 | 间隙 |
|---|---|---|---|---|
| 点击前（放大 1.5×） | 105.5 | 130.5 | 156 | 25.5 |
| 指针离开、收完（1×） | 129.5 | 154.0 | 180 | 26.0 |

- 气泡整体下移 **24px** 跟着图标缩回；与图标顶边间隙保持 **≈26px**（`BUBBLE_GAP`）；
- 气泡**不压图标**：放大态下沿 130.5 > 设计高度 128（`max` 口径），与图标顶 156 留 25.5px；
- 视觉前后对照：`bubble_before.png`（悬停放大态，气泡在 y≈93）/
  `bubble_after.png`（缩回后，气泡落到底部，与图标仍保持同一间隙）。

## 6. 单测与全量回归

```
cargo test --manifest-path native/minicard-bin/Cargo.toml     → 65 passed, 0 failed, 1 ignored
cargo test --manifest-path native/minicard-cards/Cargo.toml   → 153 passed, 0 failed
cargo test --manifest-path native/minicard-core/Cargo.toml    → 55 passed, 1 ignored
cargo test --manifest-path native/minicard-draw/Cargo.toml    → 66 passed
cargo test --manifest-path native/minicard-shell/Cargo.toml   → 4 passed
cargo test --manifest-path src-tauri/Cargo.toml               → 23 passed
```

新增/更新的回归：

- `appwin::tests::点图标优先激活隐藏主窗`：全隐藏时可见档为空（旧漏点）；`ranked_item` 选中
  1054×695 主面板、过滤 48×39 工具窗、不误认别的目录同名 exe。
- `appwin::tests::点图标按安装树匹配窗口`：Steam helper 在子目录也算同一应用。
- `appwin::tests::只有小窗时也不误启动`：只剩 48×39/100×80 两个可见小窗时，`pick_item`
  为空但 `pick_any_visible` 仍认领（按面积最大的 100×80），不回退 `ShellExecute`。
- `live::gfx_tests::启动气泡跟着被点图标中心走`：`bubble_geom` 的锚点优先级、x 跟随、
  `icon_top` 下移、越界兜底。
- `dock::tests::气泡跟着图标顶边缩放`：1.55× 贴设计高度、1× 下落 26、1.75× 不高于设计高度。
- `dock::tests::气泡位置与夹紧`：无锚点时的原设计高度/夹紧/进场 2px 不变。

## 7. 复现 / 复核

- `verify_bubble_follow.ps1`（自包含，**不需要临时 trace 钩子**）：从用户 config 复制 Dock 段到
  隔离 `APPDATA`（`cards=[]`、`cx=900,y=500,notify=false`），用 `MC_LIVE_INSTANCE` 起第二份 live，
  把指针钉在第 12 项，`MC_DOCK_CLICK=12` 派发后立刻移出 Dock，再用 `MC_DOCK_DUMP_SEQ` 的帧
  逐帧量气泡 bbox。release 实测：

  ```
  dock=(336,356,1128x236)  icon=1148,556
  bubble_top 105.5 -> 130.5 (delta 25.0)
  bubble_bottom 130.0 -> 154.5 (delta 24.5)
  gap_to_icon_top 25.5
  bubble follow check exit=0
  ```

- `verify_qq_click.ps1`：release 实测

  ```
  QQ 托盘态：进程 4，主面板 hwnd=132172（1054×695）
  结果：主面板可见=True  进程数 4 -> 4
  exit=0
  ```

- 点击探针（单条命令）：`minicard-bin.exe --probe click-app --app <QQ.lnk> --hold-ms 800`。
- 窗口状态：`EnumWindows` + `IsWindowVisible`；进程数：`Get-Process QQ`；
  启动记录：`%APPDATA%\QQ\log\app_launcher-<date>.log`。
- 原始逐帧 trace 见 `run_log_20261129.log`（临时 `MC_DOCK_BUBBLE_TRACE` 行的输出；该钩子
  验证后已从源码删除）。

## 8. 部署（release）与实机复核

串行重建（必须先 native，`build.rs` 会把它嵌进主 exe）：

```
cargo build --release --manifest-path native/minicard-bin/Cargo.toml   → 29.6s（增量），0 警告
cargo build --release --manifest-path src-tauri/Cargo.toml            → 54.2s（先停掉正在跑的 mini-card，否则 link 时 exe 被占用）
```

重启后：

| 项 | 值 |
|---|---|
| release native `minicard-bin.exe` SHA-256 | `9DF0E9FA80584735386653315C948F31FE13C6191ADFCBE69CAB8980E0339433` |
| `%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe` SHA-256 | 同上（`native_embed::ensure` 字节比较后自动覆盖） |
| 进程 | `mini-card.exe`（21:54:37）+ `minicard-bin.exe --live --blur 5`（21:54:37） |
| Dock 窗 | `MiniCardLive · Dock` @ (362,831) 1196×236，`IsWindowVisible=true` |
| 部署后的 native 再跑一次 QQ 点击探针 | `主面板可见=True，进程数 4 -> 4，exit=0` |

用户 config 未被测试改动：`cx=960 / y=975 / native=true / notify=true` 原样；QQ 已复原为托盘隐藏。

## 9. 遗留 / 说明

- WebView 版 Dock（`src-tauri/src/dock.rs` 的 `windows_of` / `visible_windows`）仍是旧口径；
  `dock.native=true`（0.1.3 起默认、设置页已无回退开关）时该窗口不创建，属非目标。
- 用户 config 未被测试修改（测试全部用隔离 `APPDATA`）；测试期间临时显示过的 QQ 主窗已
  重新 `SW_HIDE` 回托盘状态。
