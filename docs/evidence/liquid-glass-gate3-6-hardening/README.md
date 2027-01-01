# Gate 3–6 工程加固轮（故障注入 / 性能计量与优化 / 真实壳托盘路径）

> 日期：2027-01-01（Asia/Shanghai）
>
> 范围：按用户「继续做，视觉效果最后再调整」推进**非视觉门槛**：故障注入回退/重试、运行时性能计量与优化、壳进程真实托盘菜单入口集成。
> 状态：**本轮工程项已落地并实测；Gate 3–6 仍未关门**（真实壁纸/视频观感与可读性、动态高度逐帧、真实鼠标/IME、DPI/多屏、30 分钟 soak、非 dev release 运行时实拍、独立复验等仍未做；Gate 7/8 未开始）。默认配置仍 `classic`，用户运行中的 release 实例与 `%APPDATA%` 未动，所有改动未 commit。

## 1. 本轮改动

| 位置 | 内容 |
|---|---|
| `native/minicard-shell/src/liquid/runtime.rs` | **故障注入**（仅 debug/dev-hooks，one-shot）：`MC_LIQUID_INJECT=start-fail-once / register-fail-once / die-after-renders:N / consumer-fail-once`。**性能计量**：`MC_LIQUID_PERF=1` 时 `stats.txt` 追加 `perf_gpu_*`（D3D11 timestamp query，在拿到首个 key 后开始，且 `End(t1)` 后立即 `Flush` 防止等待被算进 pass 耗时）与 `perf_cpu_*`（运行线程拿到唤醒后的单拍工作段 CPU 耗时）；另加 `runtime_thread_cpu_ms`（`GetThreadTimes` 当前渲染线程累计 CPU，隔离量液体线程自身开销，不受 live 其它线程影响）。`MC_LIQUID_STATS_ONLY=1` 只写 `stats.txt`、不落任何 BGRA 帧。正式 release 不读环境变量、不创建 query、不累积样本。**静置优化**：静置满 5s 后 `SetMinUpdateInterval` 从 500ms 进一步降到 1000ms（1 次/s，仍 ≤2 次/s 预算）；**探针优化**：静置 WGC 帧直接从 WGC 帧纹理建 SRV 做 64×36 探针，不再每帧 `CopyResource` 整张 1920×1080（8MB）+ `Flush`，只有确认 changed 才拷贝到 `capture_tex` 供霜化/表面着色；WGC 帧纹理不可作 SRV 时回退旧拷贝路径。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs` | dev-hooks 落盘目标在 `MC_LIQUID_STATS_ONLY=1` 时跳过（含菜单帧 dump），仅保留运行时统计。 |
| `native/minicard-shell/src/liquid/tests.rs` | 新增手动性能探针 `perf_probe_surface_and_blur_gpu_time`（`#[ignore]`）：离屏纯 D3D11 timestamp 量 Dock 1325×170 `surface_ps` 与 1920×1080 两次高斯霜化的稳态 GPU 耗时，用于独立校验运行时计量。 |
| `src-tauri/src/main.rs` | 壳进程启动时 `minicard_shell::log::init(minicard-native.log)`（修复 `minicard_shell::mlog!` 在壳进程无 sink、release 下托盘菜单日志静默丢失）。仅 debug 新增壳台架钩子：`MC_TRAY_MENU_DEMO="<delay_ms>[,<hold_ms>]"` 走与真实托盘右键回调相同的 `WM_APP_TRAY → on_tray_callback → tray_icon_rect → tray_menu_native::toggle → run_blocking` 路径（不移动真实鼠标）；`MC_SHELL_EXIT_AFTER_MS` 到点走正常 `shell::request_exit()`。 |
| `src-tauri/src/tray_menu_native.rs` | debug 日志：液态表面注册成功、`show_with_size` 返回后的壳运行时摘要（healthy / renders / registered / fallback / blur_passes / producer_timeouts / last_error）。 |

隔离 release+dev-hooks 构建（不覆盖 `target/release` 正式产物）：

```powershell
$env:CARGO_TARGET_DIR='F:\mini-card\.oil-ui\closure-release-target'
cargo build --release -p minicard-bin --features dev-hooks --locked
```

受控合成底使用 `docs/evidence/liquid-glass-gate4/synthetic_backdrop.png`（非产品夹具），全屏置顶 + 小号普通前台焦点窗；夹具写 ready 文件后再启动 live。夹具脚本注意两点（本机踩坑记录）：不要让 fixture 用 `Start-Process -WindowStyle Hidden`（WinForms 会继承 SW_HIDE 被前台 IDE 盖住）；release GUI 子系统 exe 不能用 `& exe`（立即返回会过早杀夹具），必须 `Start-Process` + `WaitForExit`。**性能/注入证据均未使用真实桌面画面**。

## 2. 故障注入实跑（最终代码复跑，隔离 release+dev-hooks，`gate5-config`：九卡+Dock 10 表面）

每个场景一次运行 14s；注入只触发一次（one-shot），验证自动回退经典 + 退避重试恢复液态。事件原文见 `inject_*.log`，最终统计见 `stats_inject_*.txt`。

| 场景 | 事件序列 | 结论 |
|---|---|---|
| `start-fail-once` | 启动失败（保持经典，5s 后重试）→ 约 5.0s 后启动成功 | 启动失败整类回退；5s 退避后自动恢复；最终 `surfaces_registered=10 / healthy=true / fallback=0 / renders=10` |
| `die-after-renders:5` | 启动 → 注入运行线程失败 → 线程退出 → 宿主回退经典 → 约 5.0s 后重启成功 | 运行中不健康 → 摘消费者回退经典 + 强制重画 → 5s 后恢复；最终统计同上 |
| `register-fail-once` | 运行时启动 → 首次注册失败并回退经典 → 约 5.0s 后重试成功 | 注册失败整类回退、不留半挂表面；重试后 10 表面恢复 |
| `consumer-fail-once` | 启动 → 置 `consumer_failed` → 满 3s 宽限重建（回退经典）→ 约 5.0s 后重试成功 | 消费端硬错误 3s 宽限 → 重建运行时/通道 → 5s 退避恢复；最终 `fallback=0 / last_error 空` |

四例最终 `stats.txt` 一致特征：`frames_changed=1 / surfaces_registered=10 / surface_renders=10 / frost_blur_passes=2 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=1000 / last_error=`。

## 3. 性能计量与优化实测

### 3.1 纯 GPU 微基准（`perf_probe_surface_and_blur_gpu_time`，release/debug 同源 D3D11 硬件）

命令：`cargo test -p minicard-shell --lib liquid::tests::perf_probe_surface_and_blur_gpu_time --locked -- --ignored --nocapture --test-threads=1`

- `surface_ps` Dock 1325×170 Clear（连续 80 帧稳态，预热 30 帧后）：**p50 0.015ms / p95 0.056ms / max 0.099ms**；
- 1920×1080 高斯霜化 2 passes（σ=8.0）：**p50 0.401ms / p95 0.664ms / max 0.677ms**（n=16 有效样本）。

### 3.2 运行时计量口径修正（重要）

首轮 `MC_LIQUID_PERF` 实跑曾报 Dock 连续悬停 GPU p50 4.71ms / p95 8.73ms；与微基准（单次表面 pass ~0.02ms）相差两个数量级，排查为**计量口径问题**：`End(t1)` 入队后没有立即 `Flush`，CPU 时间戳命令留在驱动命令缓冲里，直到下一拍别的提交才执行，GPU 时间戳把中间的帧间隔/等待也计入了 pass 耗时。修复为 `End(t1)` / `End(disjoint)` 后立即 `ctx.Flush()` 再异步回读。修正后实测见 §3.3（p95 25µs，与微基准同量级）。**结论：此前报的 GPU 预算未通过是测量假象，修正后通过。**

### 3.3 Dock 连续悬停（`MC_DOCK_SWEEP=1` + `MC_LIQUID_PERF=1` + `MC_LIQUID_STATS_ONLY=1`，15s）

`stats_perf_dock_sweep.txt`：`frames_arrived=126 / frames_changed=1 / surface_renders=68 / surfaces_registered=10 / idle_frames_skipped=119 / frost_blur_passes=3 / style_updates=83 / interaction_updates=0 / producer_timeouts=30 / cur_interval_ms=500 / healthy=true / fallback_surfaces=0`。

- 运行线程单拍 CPU 工作段：`perf_cpu_samples=59 / p50=0.119ms / p95=0.604ms / max=3.705ms` —— **p95 0.60ms < 2.0ms 交互增量预算**。
- GPU 液态 pass（timestamp，已修 Flush 口径）：`perf_gpu_samples=59 / p50=0.012ms / p95=0.025ms / max=2.058ms` —— **p95 0.025ms < 4.0ms 预算**；max 2.058ms 为首帧含 2 次霜化（10 表面首渲）的离群样本。

### 3.4 静置 30s（九卡+Dock 10 表面，`gate5-config`，`MC_LIQUID_STATS_ONLY=1`，无 `MC_LIQUID_PERF`）

5s → 23s（18.006s 窗口，`stats_idle_at5s.txt` / `stats_idle_at23s.txt`）：

- `frames_arrived 90 → 109`（19 次 / 18s = **1.06/s**，深静置已到 1000ms 档）；
- `frames_changed 1 → 1`、`surface_renders 10 → 10`、`frost_blur_passes 2 → 2`、`idle_frames_skipped 89 → 108`：静置期间**没有新的变化帧、霜化 pass 或表面渲染**；
- `cur_interval_ms 500 → 1000`、`style_updates=0`、`interaction_updates=0`、`producer_timeouts=0`、`healthy=true`、`fallback_surfaces=0`、`last_error=`；
- **渲染线程自身 CPU**（`runtime_thread_cpu_ms` 差值）：`187.5 - 125.0 = 62.5ms / 18.006s = 0.347% 单核` —— **≤0.5% 静置增量预算**（优化前约 0.62%/0.67%）。优化来源：深静置 500→1000ms + 静置帧不再每帧整张 8MB `CopyResource`（探针直接读 WGC 帧 SRV）。
- 进程整体 CPU（含九卡动画等其它线程）：本机 9 卡+Dock 配置约 8.6–11.2% 单核，classic 基线同样高（`MC_DRAW_LOG=1`：Performance/NetRate 持续补间约 63 次/s 卡重绘、主循环 busy 5.8–6.2%）；**§7.1「整应用静置 ≤0.5%」的绝对值在当前 9 卡配置下经典模式也未达，属既有基线问题，需另行做卡动画降频/合帧优化，不是液态运行时增量**。

### 3.5 变化检测回归（探针优化后）

`closure-fixture-anim.ps1`：全屏合成底每 900ms 换一次纯色，9s 运行（`stats_probe_anim_change.txt`）：`frames_arrived=401 / frames_changed=10 / surface_renders=100 / surfaces_registered=10 / frost_blur_passes=20 / idle_frames_skipped=390 / producer_timeouts=0 / healthy=true / fallback_surfaces=0`。10 次颜色变化全部被直接读 WGC 帧 SRV 的探针检出并触发 10 表面重渲（10×10=100）与 20 次霜化，证明「只在 changed 时拷贝整帧」没有漏检/卡死。

## 4. 真实壳进程托盘菜单入口（隔离 debug 壳）

方式：`MC_ALLOW_MULTI=1`（仅 debug 生效，跳过单实例锁，不干扰用户运行中的 release 实例）+ 隔离 `MC_CONFIG_DIR=.oil-ui/closure-shell-config`（`[liquid_glass] mode="auto" enabled_roles=["menu"]`，卡片/Dock 禁用）+ `MC_TRAY_MENU_DEMO=2200,1200` + `MC_SHELL_EXIT_AFTER_MS=7000`，启动 `target/debug/mini-card.exe`。事件原文见 `shell_tray_menu.log`：

- 壳窗已建 + `托盘：已添加（16px精确图标，NOTIFYICON_VERSION_4=ok）`；
- 2200ms 后派发与真实托盘右键回调相同的 `WM_APP_TRAY`（`WM_CONTEXTMENU` + `TRAY_ID=1`）；
- `液态玻璃运行时已启动（菜单表面模式）：主屏 1920x1080，按表面逐个 WDA 排除`；
- `tray menu：锚点 cx=1540 bottom=116（dpi 96，work (0,32,1920,1080)）→ 168×76 DIP`（`Shell_NotifyIconGetRect` 真实托盘图标矩形）；
- `托盘菜单：已注册液态表面 168×76（dpi 96，mode Clear）`；
- 1200ms 后 Esc：`show_with_size 返回 pick=None；壳液态运行时 healthy=true renders=2 registered=0 fallback=0 blur_passes=2 producer_timeouts=94 last_error=`；
- 7000ms 到点正常退出，退出码 0；用户原有 release 实例全程仍运行。

限制：入口为与真实右键相同的消息投递模拟（未用物理鼠标点击托盘图标）；`producer_timeouts=94` 是模态菜单期间消费端未及时取帧的 busy 重试（非失败、无回退）。

## 4.1 非 dev-hooks 正式 release 构建运行时冒烟

隔离构建 `CARGO_TARGET_DIR=.oil-ui/closure-prod-release-target cargo build --release -p minicard-bin --locked`（**不带** `dev-hooks`，不覆盖 `target/release` 正式产物），配 `gate5-config`（九卡+Dock 10 表面）+ 受控全屏合成底运行 10s（无 dump/无 stats）：日志显示 `液态玻璃运行时已启动：主屏 1920x1080，WDA 已排除全部自有顶层窗（先于 StartCapture）` 与 `液态玻璃运行时启动（Gate 6：10 个表面共享采集…）`，到点正常落盘退出码 0；全程无「回退经典 / 不健康 / 失败 / 运行时线程退出」日志（事件原文见 `release_nondev_smoke.log`）。说明正式 release 编译配置下运行时启动与 10 表面注册正常（未做 release 像素实拍/观感，只做冒烟）。

## 5. 自动化验证

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **22 passed / 0 failed** |
| `cargo test -p minicard-shell --lib liquid::runtime --locked` | **1 passed / 0 failed**（注入解析单测） |
| `cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1` | **7 passed / 0 failed / 1 ignored**（GPU golden 原样通过；ignored 为手动性能探针） |
| `cargo test -p minicard-shell --lib liquid::tests::perf_probe_surface_and_blur_gpu_time --locked -- --ignored --nocapture --test-threads=1` | **1 passed**（性能探针，手动；见 §3.1） |
| `cargo test -p minicard-bin --locked liquid_host` | **8 passed / 0 failed** |
| `cargo test -p mini-card --locked tray_menu_native` | **8 passed / 0 failed / 1 ignored**（ignored 为原真实桌面冒烟） |
| `cargo check --release -p minicard-shell -p minicard-bin --locked` | **通过，0 warning** |
| `cargo check -p minicard-bin --features dev-hooks --locked` | **通过** |
| `cargo check -p mini-card --locked` | **通过** |

未重跑全量 `cargo xtask test`（既有测试桌面环境探针：可见 explorer 窗口集合 / AUMID 图标缓存 `os error 183` / 回收站图标提取；本轮改动不触及这些路径）。

## 6. 仍未关门 / 下一步

- **性能**：渲染线程静置 0.347% 单核（≤0.5%）、Dock 连续悬停 CPU p95 0.60ms、GPU p95 0.025ms 均通过；**整应用 0.5% 静置绝对值受既有九卡动画基线拖累未达**（classic 同样 ~9–11%），需另行优化卡动画/数据刷新节拍，不阻塞液态本身结论但属 §7.1 整应用预算未清。
- **Gate 3–6 原有未关门项**：真实壁纸/照片/视频观感与可读性（按用户指示留到最后统一调整）、动态高度补间逐帧实拍、真实鼠标/IME/滚动/失焦、Disabled 项与边缘菜单、DPI/多屏实拍、30 分钟 soak、非 dev-hooks release 像素实拍（启动冒烟已过，见 §4.1）、面板/菜单失败注入专项（WGC/设备级）、独立复验；Gate 7 主界面玻璃预览、Gate 8 收口未开始。
- 使用 `settings.toml` 顶层 `[liquid_glass]` 的启用/回退方式不变；改动仍全部未 commit。
