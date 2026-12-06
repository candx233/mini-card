# 主界面四项反馈修复（2026-12-06）

> 用户反馈：
> 1. 调白纱/模糊时卡片会消失再出现，要做成实时；
> 2. 主界面有些调整条的小球中心点没在条上；
> 3. 切换按钮里的字没有居中；
> 4. 卡片库「磁盘容量」的「盘」字上面一撇不见了。

## 1. 白纱 / 模糊：松手重启进程 → 拖动就流式写盘

### 根因

- `native_main.rs::apply_drag` 只在内存里改 `state`，**松手才 `save_state()`**；
- `save_state()` 里的 `style_changed` 分支调用 `restart_native_cards_style()` =
  `stop_native_cards()` + `ensure_native_cards()`：整个 `minicard-bin --live`
  进程被杀掉重起，所有桌面卡窗口消失 1–2s 再出现。用户看到的「消失再出现」就是这个。

### 改动

- 删除 `restart_native_cards_style` 及唯一调用点（`src-tauri/src/main.rs`、`native_main.rs`）。
  绘制进程本来就有 config mtime 热载：强调色/主题立即重建调色板，白纱/模糊按帧补间。
- `apply_drag` 里 `Thickness | Blur` 值变化时调用 `stream_glass_live()`：
  `Config::load → 只改 glass_alpha/glass_blur → save()`，按 25Hz（40ms）节流。
- 松手 `end_drag()` 仍走完整 `save_state()`（三方合并 + baseline），只是不再重启进程。
- `live.rs`：强调色/主题热载时给 Dock 作废签名（`dw.last_sig = 0`），
  以前靠重启进程才能让 Dock 换色，现在当拍跟上。

### 验证（`rt_drag_msg.ps1` / `rt_drag_veil.ps1`，直接向主窗 Post WM_LBUTTONDOWN/MOUSEMOVE/UP）

| 项 | 结果 |
|---|---|
| 模糊滑杆 10→85 拖动 1.6s | 绘制进程热载日志 **36 条**（12,14,16,…,85px），逐帧补间 |
| 白纱滑杆 60→90 拖动 1.4s | config 采样 **64,67,71,75,79,83,86,90**（拖动中持续更新） |
| `minicard-bin` PID | 拖动前/中/后 **完全一致**（27624 → 27624 → 27624） |
| 松手后的“重启”日志 | **0 条**（无 `── run ──`） |
| 配置复原 | 测试结束写回原 60 / 10 |

## 2. 滑杆小球圆心不在轨道上

根因：0.1.5 的 `<input type=range>` 是 4px 轨道 + 垂直居中的 thumb；
native 端口里两处手写偏移：

- 外观页：`ty = y - d/2` → 圆心在轨道中心上方 **2px**；
- Dock 四档点：`339.8 + 8 + 4 - d/2` → 圆心在轨道中心下方 **4px**。

改动：`desk.rs` 新增 `SLIDER_TRACK_H = 4`、`slider_center_y()`、`slider_thumb_top()`，
外观页 / 桌面卡片页 X·Y·间距 / Dock 四档点 / Dock 放大强度统一走它。
回归测试：`desk::tests::slider_thumb_centers_on_track`。

实测（`final_app` dump，60% 位置）：thumb 边框 y=197..212（中心 204.5），
轨道 y=203..206（中心 204.5）；Dock 档位点中心 347.5 = 轨道中心 347.5。

## 3. 切换按钮文字不居中

根因：`segmented()` 用 `cx + 9 / it.w - 14` 左对齐画 13px 标签，短标签（浅色/深色）
整体偏左 4px；同类问题还在「添加/移除」按钮（`bx + 8 / 34`）与设置页搜索/自动按钮
（`x + 10 / w - 16`）。

改动：

- `text_aligned(..., align=2, x=格子左缘, w=格子宽)`；`seg_label_rect()` 固化
  「文字盒 = 整格」；回归测试 `desk::tests::segmented_label_is_centered_in_cell`。
- 卡片库添加/移除、设置页 `button()` 同样改为按整宽居中。

实测（dump 像素 ink bbox）：

| 控件 | 墨迹中心 | 格子中心 |
|---|---:|---:|
| 浅色 | 876.5 | 876.5 |
| 深色 | 927.5 | 927.5 |
| 置顶 | 407.5 | 408.0 |
| 桌面层 | 466.5 | 466.25 |
| 隐藏到托盘 | 817.5 | 817.75 |
| 退出程序 | 904.5 | 905.0 |
| 添加/移除 | 23.5 | 23.5 |

## 4. 「盘」字上面一撇不见

### 根因

卡片库 tile 标题是 13.5px / 600 → 雅黑 Bold。前一轮粗体统一走 FreeType **light**
hinting；light 对「盘」顶上那条又短又细的撇做了相位合并：实测该笔画只剩
raw 覆盖率 26 / 11（合成到白底几乎不可见），native 则保留 137/248/208 的 3px 撇。
native 的副作用是 15px 粗体横干会被双向 grid fit 吸附、字腔发糊（前一轮已确认）。

### 改动

`ft.rs::hint_mode_bold(em)` 按字号分档：

- `em <= 14px` → **native**（13.5px tile 标题：保住「盘」撇与「加」口字框）；
- `em >= 15px` → **light**（设置/外观页节标题：字腔不糊）；
- `MC_FT_HINT_BOLD=native|light|none` 仍可强制覆盖。

### 验证（主窗 `MC_MAINUI_DUMP_SEQ`，`final_lib` / `final_app_auto` vs `final_app_light`）

- 修复后「盘」顶行 y=224：`195, 39, 113`（有 1px 实心撇）；修复前 y=223 只有
  `251/253` 两个近白像素。
- 15px/600 节标题「玻璃 / 卡片明暗 / 强调色」与 18px 页面标题：auto 与强制 light
  两套 dump **逐像素相同（diff=0）**，没有把 15px 粗体改糊。
- 三个 tile 标题墨量合计 254710 → 252337（−0.9%），没有整体变细/变粗。
- 探针回归样张：`minicard-bin --probe text-specimen --w 360 --h 420 --ss 1 --no-glass`
  的最后一行是 `磁盘容量 磁盘容量 加`（13.5px/600）。

## 构建与测试

- `cargo test --manifest-path native/minicard-mainui/Cargo.toml` → **35 passed**
- `cargo test --manifest-path native/minicard-draw/Cargo.toml` → **66 passed**
- release：`native/minicard-bin`（17:35）+ `src-tauri`（17:37）；AppData 里的
  `native/0.1.5/minicard-bin.exe` 与构建产物 sha256 一致。
- 验收 dump / 拖动脚本：`.engineering/text-arch-20261206/{dump_mainui,rt_drag_msg,rt_drag_veil}.ps1`
  （脚本与 bgra/png 按 .gitignore 只留本地）。
