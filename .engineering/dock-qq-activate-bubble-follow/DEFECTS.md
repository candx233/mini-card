# 缺陷台账 · Dock 点 QQ 新开实例 + 「启动中」气泡不跟图标

## 缺陷列表

| 编号 | 标题 | 严重度 | 证据 | 根因 | 修复 | 状态 |
|---|---|---|---|---|---|---|
| D1 | QQ 在托盘时点 Dock 图标会新开一个 QQ，而不是打开已登录的那个 | S2（功能错误 / 会产生第二个实例） | QQ 全部顶层窗 `IsWindowVisible=false`（主面板 132172 1054×695 + 两个会话窗 800×600 / 720×640）时，旧 `click` 走 `visible_windows()` → 零命中 → `ShellExecute(QQ.lnk)`；QQ 启动器日志会多一段启动记录 | `native/minicard-bin/src/appwin.rs` 的 `click` 只枚举**可见**顶层窗；QQ 关到托盘是 `SW_HIDE` 级隐藏（不是最小化） | `click` 改用 `all_windows()`（含隐藏/最小化）：可见窗优先激活；没有可见窗就按「像主窗」排序逐个拉起隐藏窗并抢前台；真没有窗口才 `launch()`。匹配按**目标 exe 路径**（`same_app`），不按显示名 | 已修复（真机 + 单测） |
| D1b | 隐藏主窗拉起后「什么都没出现」（内容检查顺序错） | S2（修复 D1 后的连带缺陷） | 只 `ShowWindow(SW_SHOW)`、不激活时，`PrintWindow(PW_RENDERFULLCONTENT)` 读 QQ 主面板墨迹 **0%**；同一窗口抢到前台后墨迹 **63~64%**。旧顺序是「先验内容、后抢前台」→ 真主窗被当成空壳藏回去，点 QQ 什么都不出 | 挂起的 Electron 隐藏窗要**激活后**才恢复绘制；旧代码按「先验后抢」写 | 改成「显示 → 抢前台 → 等 180ms → 验内容」；空壳才藏回换下一个。`activate_app`（通知路径）同样改序 | 已修复（真机复现 3 次） |
| D2 | 点击后的「启动中…」气泡在图标缩回时定在原地，不跟图标走 | S3（视觉反馈错位） | 旧代码气泡 `cx = hover_i.or(dw.px)`：指针离开 Dock 后 `hover_i=None` → 钉在最后指针 x；y 恒为设计高度 `h−bar_h−44`。图标从 1.5× 缩回 1× 时顶边下移 24px，气泡不动 = 与图标脱节 | `flash` 只存文案+时刻，不存被点的条目；气泡几何没有每帧按锚定图标重算 | `Flash` 增加 `anchor: Option<usize>`；新增 `bubble_anchor_i` / `bubble_geom` 每帧取锚定图标的 `geo.cx` 与视觉顶边；`dock::bubble_rect` 下沿改为 `max(设计高度, 图标顶 − 26)`，图标缩小时气泡跟着落下、放大时不高于设计高度（不压图标） | 已修复（逐帧 trace + 像素量尺 + 单测） |

## 轮次小结

- **R0 定位**：复现 QQ 托盘态（4 个 `qq.exe`、所有窗口 `IsWindowVisible=false`），确认 `appwin::click`
  只查可见窗；抓取旧气泡逻辑（`hover_i.or(px)`、固定 y），量出图标缩放范围 1.5×→1×、顶边
  156→180（逻辑 px）。
- **R1 实现**：改 `appwin.rs`（`pick_item` / `ranked_item` / `activate_item` / `click`）、
  `live.rs`（`Flash` / `bubble_anchor_i` / `bubble_geom` / 每帧锚点）、
  `dock.rs`（`BUBBLE_GAP` / `bubble_rect(icon_top)` / `Bubble.icon_top`）；新增 4 个单测。
- **R2 真机验证**：
  - `--probe click-app`：QQ 托盘态 → 跳过 2 个空壳会话窗 → 主面板 132172 显示 + 到前台
    （墨迹 64%），`qq.exe` 进程数 4（不变），QQ 启动器日志当天最后一段仍是 19:39:10（测试期间无新增）。
  - 隔离 live Dock + `MC_DOCK_CLICK=12`：点击后气泡 x == 图标中心、`icon_top` 156→180；
    帧量气泡 top 105.5→129.5 / bottom 129.5→154（下移 24），与图标顶边间隙恒 26px。
- **R3 回归**：core 55 / cards 153 / draw 66 / bin 65 / shell 4 / src-tauri 23，全绿。
- **R4 防回归补丁**：可见兜底（`pick_any_visible`）——没有「像主窗」的可见窗（只有小工具条/辅助窗）时，
  仍按面积最大的可见窗认领，避免「应用在跑却因窗口太小再启动一个」。单测 `只有小窗时也不误启动`。
- **收敛**：D1 / D1b / D2 均关闭；未发现新增缺陷。遗留：WebView 版 Dock 不在本次范围（见 SPEC 非目标）。
