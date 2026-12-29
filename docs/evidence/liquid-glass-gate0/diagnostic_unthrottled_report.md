# Gate 0 捕获 / 共享纹理台架报告

> 由 `liquid-bench gate0` 自动生成；台架源码 `native/minicard-bin/src/bin/liquid_bench.rs`（仅 `dev-hooks`）。
> 结论：**GO**（critical 检查 13 项，失败 0 项）

## 环境

| 项 | 值 |
|---|---|
| OS | Windows 10 Pro 26H2 / build 10.0.26300 (UBR 0x280b) |
| 架构 | x86_64 |
| 远程会话 | false |
| 逻辑核数 | 32 |
| 显示器 | 1 个；主屏 \\.\DISPLAY1 HMONITOR(0x10001) (0,0) 1920x1080 @ 96 DPI |
| 台架窗 | 960x540 px @ 96 DPI，屏幕位置 (480,270) 960x540 |
| 中央设备 | NVIDIA GeForce RTX 4080 Laptop GPU（LUID 00000000-00011887） |
| Gfx 设备 | NVIDIA GeForce RTX 4080 Laptop GPU（LUID 00000000-00011887），同 LUID = true |
| 窗口显示亲和性 | 0x11 |
| WGC item | 1920x1080 false；display=显示 1 |
| WGC dirty region mode | default (not set); read=0 |
| WGC min update interval | not set; read=16ms |

## 检查项

| 检查 | 级别 | 结果 | 细节 |
|---|---|---|---|
| `same_adapter_luid` | 关键 | PASS | 中央 NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] vs Gfx NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] |
| `shared_texture_nt_handle_opened` | 关键 | PASS | NT handle 0x710 → Gfx 设备打开成功（1920x1080 BGRA8） |
| `cross_device_copy_exact` | 关键 | PASS | 中央回读 1920x1080 vs Gfx 本地 1920x1080：逐字节一致=true；中心 BGRA=[191, 127, 64, 255] |
| `d2d_presented_solid_closed_loop` | 关键 | PASS | presented backbuffer 960x540：中心 BGRA=[191, 127, 64, 255]（期望 [191, 128, 64, 255]），标记点 BGRA=[255, 0, 255, 255]（期望品红） |
| `keyed_mutex_timeout_bounded` | 关键 | PASS | 持锁时对端等待上限 15ms，实测耗时 14.62ms（timed_out=true, recovered=true） |
| `generated_animation_renders` | 关键 | PASS | 0.80s 内呈现 45 帧（56.2 fps） |
| `wgc_session_started` | 关键 | PASS | 主屏 显示 1 @ SizeInt32 { Width: 1920, Height: 1080 }；1920x1080 |
| `wgc_cursor_capture_disabled` | 关键 | PASS | SetIsCursorCaptureEnabled(false) → ok；读回 = false |
| `wgc_border_not_required` | 关键 | PASS | SetIsBorderRequired(false) → ok；读回 = false |
| `wda_exclude_applied` | 关键 | PASS | GetWindowDisplayAffinity = 0x11 |
| `self_capture_excluded` | 关键 | PASS | 捕获帧内镜像窗区域 (480,270) 960x540：纯绿占比 100.00%，品红 0（全帧品红 0）；中心 RGB=(0,255,0) |
| `wgc_static_idle_low_activity` | 观察 | FAIL | 静态纯色 5.00s 内 WGC 到达 257 帧（51.4/s；脏 257 / 空脏区 0 / 未知 0），实际发布 257 帧（51.40/s） |
| `wgc_dynamic_frames_arrive` | 关键 | PASS | 动态背景 3.00s：WGC 到达 156 帧（52.0 fps），发布到共享纹理 156 帧 |
| `wgc_dynamic_content_follows_background` | 关键 | PASS | 6 次换色采样中 6 次匹配（期望窗口区域捕获到刺激窗新颜色） |
| `wgc_stop_quiesces` | 观察 | PASS | Close 后 350ms 新增发布帧 = 0（允许 ≤1 个在途回调） |

## 阶段统计

### generated_solid

- 墙钟 0.034s，进程 CPU 31.25ms（单逻辑核 91.583%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 1 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 0.0 / p95 0.0 / max 0.0；D2D EndDraw ms：avg 0.494 / p95 0.494；Present 调用 ms：avg 0.437 / p95 0.437
- keyed mutex 超时：生产者 0 / 消费者 0

### generated_anim

- 墙钟 0.801s，进程 CPU 140.62ms（单逻辑核 17.554%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 45 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 212.9 / p95 487.8 / max 974.3；D2D EndDraw ms：avg 0.141 / p95 0.272；Present 调用 ms：avg 0.059 / p95 0.097
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_static

- 墙钟 5.000s，进程 CPU 421.88ms（单逻辑核 8.437%），到达 257 帧（脏 257 / 空 0 / 未知 0）/ 发布 257 帧 / 呈现 273 帧，到达 51.4 fps
- 到达间隔 ms：avg 19.4383 / p50 19.6910 / p95 21.3727 / max 21.9498
- 帧时间戳→Present 延迟 ms：avg -2.627 / p50 -2.762 / p95 -1.237 / max 16.949（n=273）
- 消费端拷贝 µs：avg 240.6 / p95 432.0 / max 626.2；D2D EndDraw ms：avg 0.162 / p95 0.256；Present 调用 ms：avg 0.077 / p95 0.138
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_anim

- 墙钟 3.002s，进程 CPU 218.75ms（单逻辑核 7.287%），到达 156 帧（脏 156 / 空 0 / 未知 0）/ 发布 156 帧 / 呈现 157 帧，到达 52.0 fps
- 到达间隔 ms：avg 19.2337 / p50 19.3465 / p95 26.7275 / max 28.0246
- 帧时间戳→Present 延迟 ms：avg -0.539 / p50 -1.504 / p95 4.485 / max 15.534（n=157）
- 消费端拷贝 µs：avg 192.2 / p95 363.7 / max 514.7；D2D EndDraw ms：avg 0.149 / p95 0.265；Present 调用 ms：avg 0.067 / p95 0.114
- keyed mutex 超时：生产者 0 / 消费者 0

## 自采样检测

- WDA 排除：true
- 捕获帧内镜像窗区域：(480, 270, 960×540)
- 该区域纯绿占比：100.0000%，品红像素：0（全帧品红 0）
- 区域中心 RGB：(0, 255, 0)

## keyed mutex 超时测试

- 持有者持锁时，另一设备 AcquireSync(15ms) 耗时 14.62ms，超时=true，随后恢复=true；normalize=true；对端 AcquireSync(1,15ms) 原始 HRESULT=0x00000102（耗时 14.62ms）；生产者 ReleaseSync(1)=0x00000000；恢复消费=true

## 动态背景色采样（镜像窗区域中心像素 vs 刺激窗颜色）

| 期望 RGB | 捕获采样 RGB | 匹配 |
|---|---|---|
| (255, 0, 0) | (255, 0, 0) | PASS |
| (0, 0, 255) | (0, 0, 255) | PASS |
| (255, 255, 0) | (255, 255, 0) | PASS |
| (0, 255, 0) | (0, 255, 0) | PASS |
| (255, 0, 0) | (255, 0, 0) | PASS |
| (0, 0, 255) | (0, 0, 255) | PASS |

## 资源

- 分配后 GPU local usage（中央 / Gfx）：Some(15) MB / Some(15) MB
- 结束前 GPU local usage（中央 / Gfx）：Some(56) MB / Some(56) MB
- 进程句柄数（结束）：559

## 备注与未覆盖范围

- 本机显示器数=1；双屏/混合 DPI 行为本机不可验，留待支持机器补测。
- 锁屏/安全桌面/受保护内容（DRM 视频）/显卡驱动 TDR 重置：需要人机介入，本次 Gate 0 运行未主动触发，按方案属 Gate 3 回退路径验证项。
- 静置阶段最后一帧全屏采样：纯绿占比 100.00%（若 <100% 说明夹具没盖住其他窗口，WGC 送帧来自桌面自身变化）
- 最小化 400ms 期间 WGC 新发布帧 17（捕获不依赖本窗可见性）。
- 台架总耗时 11.61s；读取路径：Gfx 设备副本仅台架回读（生产关闭）。
- generated 阶段由中央 D3D11 + 小型 HLSL 像素着色器生成径向渐变；不属于生产光学管线。
- 拆帧时首帧脏区数=1，第 0 块=(0, 0) 1920x1080

## 运行期错误

- producer ReleaseSync: 应用程序进行了无效的调用。调用的参数或某对象的状态不正确。
启用 D3D 调试层以便通过调试消息查看详细信息。 (0x887A0001)
- producer ReleaseSync: 应用程序进行了无效的调用。调用的参数或某对象的状态不正确。
启用 D3D 调试层以便通过调试消息查看详细信息。 (0x887A0001)

## 产物

- .oil-ui\liquid-glass-gate0-unthrottled/generated_solid_presented.png
- .oil-ui\liquid-glass-gate0-unthrottled/captured_mirror_region.png
- .oil-ui\liquid-glass-gate0-unthrottled/desktop_gdi_bench_region.png
- .oil-ui\liquid-glass-gate0-unthrottled/mirror_presented_frame.png

