# Gate 0 · WGC 捕获 / WDA 排除 / 跨设备共享纹理台架报告（go/no-go）

> 日期：2026-12-28（Asia/Shanghai）  
> 结论：**GO（有条件）** —— 核心选型假设（WGC 主屏采集 + `WDA_EXCLUDEFROMCAPTURE` 自采样排除 + 中央 D3D11 → NT handle + keyed mutex 共享纹理 → 现有 `Gfx` 设备 / D2D / WUC 呈现）在本机实测全部成立；但发现 **WGC 静置仍持续送帧**、**keyed mutex 超时返回正数 HRESULT** 两点必须带进 Gate 3 实现约束（见 §3）。  
> 台架源码：[`native/minicard-bin/src/bin/liquid_bench.rs`](../../../native/minicard-bin/src/bin/liquid_bench.rs)（新 bin `liquid-bench`，`required-features = ["dev-hooks"]`，默认 release 不编译）；`minicard-shell::gfx` 只加了 `dev-hooks` 下借用 `d3d11_device()/d3d11_context()` 的只读访问器。未改任何产品渲染路径、经典背板或配置。

## 1. 实测环境

| 项 | 值 |
|---|---|
| 系统 | Windows 11 专业版，Build 10.0.26300（UBR 0x280b）；`reg ProductName` 仍是旧兼容串 “Windows 10 Pro / 26H2” |
| 机器 | 笔记本双显卡（Intel UHD + NVIDIA GeForce RTX 4080 Laptop，驱动 32.0.16.2124）；中央设备与 `Gfx` 设备都选中 RTX 4080，LUID `00000000-00011887`（同 adapter） |
| 显示器 | 1 块：`\\.\DISPLAY1` 1920×1080 @ 96 DPI（非远程会话） |
| 台架窗 | 960×540 px，圆角 24 DIP，走真实 `Gfx::new_scaled_mode`（WUC `DesktopWindowTarget` + D2D + 透明 swapchain） |
| 产物 | [`report.md`](report.md) / [`report.json`](report.json)（release 台架，`--static-secs 10 --anim-secs 6`，总耗时 20.8s） |

复跑（release 台架请用隔离 `CARGO_TARGET_DIR`，不要覆盖正式 release 产物）：

```powershell
$env:CARGO_TARGET_DIR = 'F:\mini-card\.oil-ui\liquid-bench-target'
cargo build --release -p minicard-bin --features dev-hooks --bin liquid-bench --locked
& .\.oil-ui\liquid-bench-target\release\liquid-bench.exe gate0 `
    --static-secs 10 --anim-secs 6 `
    --out docs\evidence\liquid-glass-gate0 --full-out .oil-ui\liquid-glass-gate0
```

默认启用自适应节流（静置 500ms / 动态 16ms）；`--min-idle-ms 0` 复现不节流对照，`--no-exclude` 做自采样正对照，`--hold-static` / `--dirty-report-only` 是诊断开关。

## 2. 检查项结果（release 主跑，13 项关键全 PASS、0 失败）

| 检查 | 结果 | 实测证据 |
|---|---|---|
| 同 adapter LUID | PASS | 中央 = Gfx = `NVIDIA GeForce RTX 4080 Laptop GPU` LUID `00000000-00011887` |
| NT handle 共享纹理在 `Gfx` 设备打开 | PASS | `IDXGIResource1::CreateSharedHandle` → `ID3D11Device1::OpenSharedResource1`；1920×1080 BGRA8 |
| 跨设备读写（逐字节） | PASS | 中央设备回读 1920×1080 vs `Gfx` 本地拷贝逐字节一致；纯色帧中心 `[191,128,64,255]`（±1 量化） |
| D2D/交换链呈现闭环 | PASS | 读回呈现前 back buffer：中心像素等于纯色帧，品红自测标记点像素 `[255,0,255,255]`；[`generated_solid_presented.png`](generated_solid_presented.png) |
| keyed mutex 超时有界 + 可恢复 | PASS | 持锁时对端 `AcquireSync(1, 15ms)` 实测 14.69ms 超时（原始 HRESULT `0x00000102`），随后释放/消费恢复成功 |
| 中央设备合成动画呈现 | PASS | 中央 D3D11 + 小 HLSL 像素着色器画径向渐变，经共享纹理呈到窗口：0.8s 45 帧（56.2fps）；消费拷贝 avg 166µs / p95 261µs；D2D EndDraw avg 0.14ms；Present 调用 0.06ms |
| WGC 会话启动 | PASS | `CreateForMonitor` 主屏 `显示 1`，`CreateFreeThreaded` 1920×1080；`IsBorderRequired()` 读回 **false**；`IsCursorCaptureEnabled()` 读回 **false** |
| WDA 排除自有 WUC 窗 | PASS | `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` 后 `GetWindowDisplayAffinity` 读回 `0x11` |
| 自采样排除 | PASS | 镜像窗（WUC+D2D 自绘）在捕获帧内的屏幕矩形 `(480,270) 960×540`：纯绿夹具占比 **100.00%**，品红自测标记像素 **0**（全帧 0），中心 RGB `(0,255,0)`；[`mirror_presented_frame.png`](mirror_presented_frame.png) 是窗口实际呈现的 back buffer（圆角 + 品红标记） |
| 自采样正对照（`--no-exclude`） | 预期 FAIL | 不用 WDA 时：镜像矩形纯绿仅 **0.09%**、品红 **315** 像素、中心 RGB `(233,146,83)`，捕获帧直接出现“镜子套镜子”的递归窗与标记；[`positive_control_captured_mirror_region.png`](positive_control_captured_mirror_region.png)、[`positive_control_report.md`](positive_control_report.md) |
| 动态背景跟随 | PASS | 变色刺激窗（另一可捕获测试夹具，模拟背后普通窗口/壁纸）6s 换色 12 次，捕获帧镜像矩形中心像素 12/12 与期望 RGB 完全一致；WGC 到达 304 帧（50.6fps） |
| 静置低活动（自适应 500ms） | PASS（观察项） | 全屏静态绿夹具 10s：WGC 回调 20 次（2.0/s），发布 20 帧（2.0/s），进程 CPU 本轮 **0.00ms / 0.000% 单逻辑核**（上一轮 31.25ms / 0.312%；均 < 0.5% 预算），消费拷贝 avg 162µs / p95 316µs，D2D avg 0.13ms，Present 0.05ms |
| 停止后静默 | PASS（观察项） | `RemoveFrameArrived` + `Close` 后 350ms 新增发布帧 0 |

帧时间戳（`SystemRelativeTime`）→ Present：动态阶段 avg −1.49ms / p95 3.01ms / max 4.25ms；静置 p95 −2.61ms（本轮时间戳相对 QPC 的系统偏差约 −3ms，故按绝对值看端到端仍 ≤ 约 4.3ms，远低于 50ms 预算）。动态阶段整个台架进程 CPU 265.6ms / 6.0s ≈ 4.42% 单逻辑核（~50fps、release 台架；包含台架主循环、占位 D2D 绘制与采集线程；Gate 3 的液态增量预算另测）。

资源：进程 GPU local usage 分配后 15MB/15MB → 结束前 56MB/56MB（含捕获槽 + 本地纹理 + 台架进程其他占用，低于 1080p ≤160MB 预算的量级）；结束句柄 555。

## 3. 关键发现与带进 Gate 3 的约束

1. **keyed mutex 超时不是文档的 `DXGI_ERROR_WAIT_TIMEOUT`。** 本机实测 `AcquireSync(1, 15ms)` 超时返回原始 HRESULT **`0x00000102`（Win32 `WAIT_TIMEOUT`，正数）**；windows-rs 的 `.ok()` 会把它当成功，导致“假装拿到锁”去写纹理。Gate 3 起统一走原始 vtable HRESULT 判断：仅 `HRESULT == 0` 算拿到锁，`0x102` / `0x887A0027` 都按超时处理并保留上一帧/跳过本帧，绝不阻塞 UI 线程。
2. **WGC 显示器采集在本机静置仍持续送帧。** 用不透明纯绿全屏夹具盖住其他应用后，捕获帧采样 100% 纯绿，但未节流时 5s 仍到达 257 帧（51.4/s）；`SetDirtyRegionMode(ReportOnly)` + `DirtyRegions()` 每帧仍报告整屏矩形（`(0,0) 1920×1080`），**不能**当内容变化门控用。 
   - 有效手段：`GraphicsCaptureSession::SetMinUpdateInterval`。静置设 **500ms** → 回调 2.0/s、10s idle CPU < 0.5% 单核（两轮实测 0.000% / 0.312%）；进入动态/交互前恢复 **16ms** → 约 50–52fps、p95 延迟约 3–4ms。**不要设 0**：实测会把节流解除并叠加“Present 排除窗 → DWM 合成脏 → WGC 再送帧”的自激环，冲到 ~200fps（见诊断跑）。
   - Gate 3 运行时约束：静置用 500–1000ms `MinUpdateInterval`；仅在有新帧且**内容/参数确实变化**时才重跑霜化与 Present（计划用 GPU 端前后帧差分的布尔变化标志，仅回传 1 个派生 bit，不读回像素；或等价方案），以满足方案 §7.1“无新桌面帧不重绘/不产生连续 GPU 工作”。台架的 2 次/s 拷贝在当前实现里仍存在，这是 Gate 3 必须消掉的残留活动，不是已达标。
3. **自采样防护成立。** `WDA_EXCLUDEFROMCAPTURE` 对 `WS_EX_NOREDIRECTIONBITMAP` + WUC `DesktopWindowTarget` 的 D2D 窗口有效；正对照证明检测器确实能抓到递归。开始捕获前必须对**本进程全部顶层窗口**（卡、Dock、面板、菜单、预览、探针）设 WDA——台架里可捕获的“刺激窗”只是代表**其他应用**的测试夹具，不属于产品窗口。
4. **Dwm 合成与 Present 的反馈。** 排除窗虽然不进捕获画面，Present 仍会让 DWM 合成变化，从而触发 WGC 再送帧；这解释了为何不能设 `MinUpdateInterval=0`，也要求 Gate 3 只在内容真正变化时 Present。
5. **硬件选择。** 机器是双显卡笔记本，但本机中央 D3D11 与 `Gfx` 默认都落到 RTX 4080（同 LUID）。若某台机器两者落到不同 adapter，`OpenSharedResource1` 会失败——Gate 3 必须按比较 LUID 做健康检查并整类回退经典 WUC，不得假设一定同卡。

## 4. 未覆盖 / 未验证（不作为通过）

- 双屏 / 混合 DPI / HDR：本机只有 1 块 1920×1080@96DPI 显示器，未实测。
- 锁屏 / 安全桌面 / 远程桌面 / 受保护内容（DRM 视频）/ 显卡驱动 TDR 重置 / 睡眠恢复：需要人机介入，本次未主动触发，留给 Gate 3 回退路径验证。
- 动态壁纸 / 视频：本次用“另一个普通窗口（不透明纯色/换色夹具）+ 全屏静态夹具”模拟背景变化与静置，未运行真实动态壁纸/视频。
- 无边框/无黄色捕获边框/无光标鬼影：`IsBorderRequired=false`、`IsCursorCaptureEnabled=false` 均设置成功且读回 false；未做人工肉眼确认（GDI 截图对 WDA 窗同样不可见，捕获帧内全为夹具色）。Win10/更旧 build 未测。
- 经典 WUC 基线（现役应用 CPU/GPU）未在本报告量化；Gate 3 接入 `LiquidGlassRuntime` 时再与 30s 静置/交互预算一起复测。
- 台架 `generated` 阶段的 HLSL 只是合成渐变源，不是生产光学管线；生产光学与 golden 在 Gate 2。

## 5. 诊断留档（本地 `.oil-ui`，git 忽略）

- 不节流对照：5s 静置 WGC 到达 257 帧（51.4/s，0 空脏区），[`diagnostic_unthrottled_report.md`](diagnostic_unthrottled_report.md)。
- 正对照：`--no-exclude`，见 §2 表与 [`positive_control_report.md`](positive_control_report.md)。
- 事件驱动泵（`MsgWaitForMultipleObjects` + 采集线程 `PostMessage` 唤醒）替代 1ms 轮询后，release 静置 10s CPU 才降到 0.312% 单核；早期 1ms 轮询版本 ~1.5% 的读数作废，不再引用。
