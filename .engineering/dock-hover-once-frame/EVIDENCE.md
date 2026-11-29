# Dock 悬停「一帧变大」取证（2026-11-27）

用户报：**Dock 的图标有时候鼠标移上去是一帧变大**（不是长上去，是直接到最大）。

## 结论（根因）

`minicard-bin --live` 的帧循环里，Dock 进场进度 `ease` 用**临界阻尼弹簧**（τ=50ms）逐帧积分，
但积分步长 `dt` 取的是「上一拍到现在」——而静置时这个循环 **50ms 才醒一次**
（`live.rs` 循环末尾 `let mut earliest = now + Duration::from_millis(50);`，Dock 自己的
`next_draw` 更是 1s 一拍）。

指针刚压上条的那一拍，`gap` 就是 50ms（可动画其实一个像素都还没长），旧代码把它当 `dt`：

```
w = 1/τ = 20；acc = w²·(1−0) = 400；v = 400×0.05 = 20；x = 20×0.05 = 1.0
```

**一步就把 0→1 走完**（显式欧拉在 dt=τ 时正好是这个值），再撞上 `clamp(-0.05, 1.05)` 停在 1.05。
像素上就是：上一帧图标还是 1×，下一帧已经是最大 —— 一帧变大。

「有时候」是因为这段只发生在**从静置起播**那一拍：如果循环本来就跑在显示帧节拍上
（前一次收缩没跑完 / 有卡在动画 / 别的窗口在动），`gap` 只有 5~16ms，进场就是平滑的。

## 同一支二进制、只切环境变量的 before / after

台架：`minicard-bin.exe --live --blur 5`，本机 200Hz（`显示同步：200 Hz（dwm）→ 帧 5.00ms`），
Dock 17 项 / 48px / mag=50，光标用 `probe_hover.ps1` 反复「挪远 → 压到条上」。
`MC_DOCK_TRACE=1` 打每次目标翻转后的 18 拍，`MC_DOCK_EASE_LEGACY=1` 复刻修复前的路径。

**before（修复前路径）**——起播那一拍就是 1.0：

```
dock ease ←1: gap=50.3ms dt=50.0ms ease=1.0000 v=20.00 ptr=Some(601.0)
dock ease ←1: gap=6.4ms  dt=6.4ms  ease=1.0500 v=14.86 ptr=Some(591.0)
```

**after（修复后）**——同样 50ms 的空闲间隔，但起播帧只按一个显示帧推进：

```
dock ease ←1: gap=50.4ms dt=5.0ms ease=0.0047 v=1.81 ptr=Some(598.0)
dock ease ←1: gap=5.5ms  dt=5.5ms ease=0.0192 v=3.41
dock ease ←1: gap=4.9ms  dt=4.9ms ease=0.0387 v=4.52
...（约 90ms 到 0.55，≈190ms 到 90%，≈260ms 收住，与设计口径一致）
```

第二次翻队（进 → 出）也一致：`←0` 起播帧 `ease=0.9953`（从 1.0 掉 0.5%），不是一步掉到 0。

## 像素级复核（PrintWindow 连拍，修好后的真机）

Dock 是 DComp 桌面层窗（`WS_EX_NOREDIRECTIONBITMAP`），屏幕 BitBlt 抓不到它
（实测整片均匀亮度 231、hover 前后只差 19 像素）→ 用 `PrintWindow(PW_RENDERFULLCONTENT)`。

`probe_growth.py` 连拍（187fps）逐帧量玻璃条宽（`bar_w0 + (bar_w_max−bar_w0)·ease` 的线性代理）：

```
  t(ms)  bar_w  Δw
     0.0   1127
     8.9   1129  +2
    23.7   1131  +2
    28.9   1135  +4
    43.9   1141  +4
    59.0   1145  +4
    74.1   1153  +4
   103.9   1161  +2
   133.8   1167  +2
   169.0   1171  +2
   214.0   1171   0      ← 收住（≈240ms）
```

每帧 2~4px，**没有任何一帧跳 40+px**；修复前起播那一帧就会从 1127 直接跳到 1171。

- `dock_idle.png` / `dock_growing_at_90ms.png` / `dock_hover_settled.png`：静止、起播 90ms、落定三张。
- 部署后复测（父进程重打包 → 内嵌子进程解到 `%APPDATA%\mini-card\native\0.1.5`）同样是逐帧 +2/+4px。

## 修复

1. `native/minicard-bin/src/live.rs`：`dt` 的时间基 —— **目标翻转那一拍最多按一个显示帧推进**
   （`dock_anim_dt(gap, step, flipped)`）；平时仍吃真实帧间隔，极端卡顿仍夹 50ms 上界。
2. `native/minicard-cards/src/dock.rs`：`step_ease` 换成临界阻尼阶跃的**解析解**
   `x(t) = target + (a + b·t)e^{−wt}`，任何 `dt` 都精确、不过冲 —— 掉帧 / 大 `dt` 都不会「一帧到位」。
3. 回归单测：`大dt不一步到位`（dock.rs）、`dock进场起播不吃空闲间隔`（live.rs）——
   `cargo test --release`：minicard-cards 143 passed、minicard-bin 59 passed。

## 复现/复核脚本

- `probe_hover.ps1`：按窗口标题找 Dock 窗，把光标在「远处 → 条中心」之间来回（配合原来的
  `MC_DOCK_TRACE=1` 读 `%TEMP%\minicard-native.log`，该钩子验证完已删除）。
- `probe_growth.py`：PrintWindow 连拍逐帧量条宽/图标顶边，判「有没有一帧跳」。

