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
| WGC min update interval | set 500ms ok; read=500ms |

## 检查项

| 检查 | 级别 | 结果 | 细节 |
|---|---|---|---|
| `same_adapter_luid` | 关键 | PASS | 中央 NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] vs Gfx NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] |
| `shared_texture_nt_handle_opened` | 关键 | PASS | NT handle 0x714 → Gfx 设备打开成功（1920x1080 BGRA8） |
| `cross_device_copy_exact` | 关键 | PASS | 中央回读 1920x1080 vs Gfx 本地 1920x1080：逐字节一致=true；中心 BGRA=[191, 127, 64, 255] |
| `d2d_presented_solid_closed_loop` | 关键 | PASS | presented backbuffer 960x540：中心 BGRA=[191, 127, 64, 255]（期望 [191, 128, 64, 255]），标记点 BGRA=[255, 0, 255, 255]（期望品红） |
| `keyed_mutex_timeout_bounded` | 关键 | PASS | 持锁时对端等待上限 15ms，实测耗时 14.69ms（timed_out=true, recovered=true） |
| `generated_animation_renders` | 关键 | PASS | 0.80s 内呈现 45 帧（56.2 fps） |
| `wgc_session_started` | 关键 | PASS | 主屏 显示 1 @ SizeInt32 { Width: 1920, Height: 1080 }；1920x1080 |
| `wgc_cursor_capture_disabled` | 关键 | PASS | SetIsCursorCaptureEnabled(false) → ok；读回 = false |
| `wgc_border_not_required` | 关键 | PASS | SetIsBorderRequired(false) → ok；读回 = false |
| `wda_exclude_applied` | 关键 | PASS | GetWindowDisplayAffinity = 0x11 |
| `self_capture_excluded` | 关键 | PASS | 捕获帧内镜像窗区域 (480,270) 960x540：纯绿占比 100.00%，品红 0（全帧品红 0）；中心 RGB=(0,255,0) |
| `wgc_static_idle_low_activity` | 观察 | PASS | 静态纯色 10.00s 内 WGC 到达 20 帧（2.0/s；脏 20 / 空脏区 0 / 未知 0），实际发布 20 帧（2.00/s） |
| `wgc_dynamic_frames_arrive` | 关键 | PASS | 动态背景 6.00s：WGC 到达 304 帧（50.6 fps），发布到共享纹理 304 帧 |
| `wgc_dynamic_content_follows_background` | 关键 | PASS | 12 次换色采样中 12 次匹配（期望窗口区域捕获到刺激窗新颜色） |
| `wgc_stop_quiesces` | 观察 | PASS | Close 后 350ms 新增发布帧 = 0（允许 ≤1 个在途回调） |

## 阶段统计

### generated_solid

- 墙钟 0.032s，进程 CPU 15.62ms（单逻辑核 49.017%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 1 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 0.0 / p95 0.0 / max 0.0；D2D EndDraw ms：avg 1.002 / p95 1.002；Present 调用 ms：avg 0.735 / p95 0.735
- keyed mutex 超时：生产者 0 / 消费者 0

### generated_anim

- 墙钟 0.800s，进程 CPU 78.12ms（单逻辑核 9.763%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 45 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 166.2 / p95 260.5 / max 311.4；D2D EndDraw ms：avg 0.141 / p95 0.241；Present 调用 ms：avg 0.061 / p95 0.071
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_static

- 墙钟 10.000s，进程 CPU 0.00ms（单逻辑核 0.000%），到达 20 帧（脏 20 / 空 0 / 未知 0）/ 发布 20 帧 / 呈现 24 帧，到达 2.0 fps
- 到达间隔 ms：avg 502.0617 / p50 500.7822 / p95 504.9620 / max 505.5112
- 帧时间戳→Present 延迟 ms：avg -3.159 / p50 -3.215 / p95 -2.611 / max -0.808（n=24）
- 消费端拷贝 µs：avg 162.4 / p95 315.8 / max 317.4；D2D EndDraw ms：avg 0.126 / p95 0.216；Present 调用 ms：avg 0.052 / p95 0.083
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_anim

- 墙钟 6.004s，进程 CPU 265.62ms（单逻辑核 4.424%），到达 304 帧（脏 304 / 空 0 / 未知 0）/ 发布 304 帧 / 呈现 304 帧，到达 50.6 fps
- 到达间隔 ms：avg 19.7451 / p50 19.7908 / p95 25.7769 / max 27.2204
- 帧时间戳→Present 延迟 ms：avg -1.491 / p50 -1.622 / p95 3.014 / max 4.249（n=304）
- 消费端拷贝 µs：avg 180.6 / p95 338.9 / max 681.1；D2D EndDraw ms：avg 0.132 / p95 0.243；Present 调用 ms：avg 0.057 / p95 0.102
- keyed mutex 超时：生产者 0 / 消费者 0

## 自采样检测

- WDA 排除：true
- 捕获帧内镜像窗区域：(480, 270, 960×540)
- 该区域纯绿占比：100.0000%，品红像素：0（全帧品红 0）
- 区域中心 RGB：(0, 255, 0)

## keyed mutex 超时测试

- 持有者持锁时，另一设备 AcquireSync(15ms) 耗时 14.69ms，超时=true，随后恢复=true；normalize=true；对端 AcquireSync(1,15ms) 原始 HRESULT=0x00000102（耗时 14.69ms）；生产者 ReleaseSync(1)=0x00000000；恢复消费=true

## 动态背景色采样（镜像窗区域中心像素 vs 刺激窗颜色）

| 期望 RGB | 捕获采样 RGB | 匹配 |
|---|---|---|
| (255, 0, 0) | (255, 0, 0) | PASS |
| (0, 0, 255) | (0, 0, 255) | PASS |
| (255, 255, 0) | (255, 255, 0) | PASS |
| (0, 255, 0) | (0, 255, 0) | PASS |
| (255, 0, 0) | (255, 0, 0) | PASS |
| (0, 0, 255) | (0, 0, 255) | PASS |
| (255, 255, 0) | (255, 255, 0) | PASS |
| (0, 255, 0) | (0, 255, 0) | PASS |
| (255, 0, 0) | (255, 0, 0) | PASS |
| (0, 0, 255) | (0, 0, 255) | PASS |
| (255, 255, 0) | (255, 255, 0) | PASS |
| (0, 255, 0) | (0, 255, 0) | PASS |

## 资源

- 分配后 GPU local usage（中央 / Gfx）：Some(15) MB / Some(15) MB
- 结束前 GPU local usage（中央 / Gfx）：Some(56) MB / Some(56) MB
- 进程句柄数（结束）：555

## 备注与未覆盖范围

- 本机显示器数=1；双屏/混合 DPI 行为本机不可验，留待支持机器补测。
- 锁屏/安全桌面/受保护内容（DRM 视频）/显卡驱动 TDR 重置：需要人机介入，本次 Gate 0 运行未主动触发，按方案属 Gate 3 回退路径验证项。
- 静置阶段最后一帧全屏采样：纯绿占比 100.00%（若 <100% 说明夹具没盖住其他窗口，WGC 送帧来自桌面自身变化）
- 动态阶段恢复 MinUpdateInterval=16ms：ok
- 最小化 400ms 期间 WGC 新发布帧 10（捕获不依赖本窗可见性）。
- 台架总耗时 20.89s；读取路径：Gfx 设备副本仅台架回读（生产关闭）。
- generated 阶段由中央 D3D11 + 小型 HLSL 像素着色器生成径向渐变；不属于生产光学管线。
- 拆帧时首帧脏区数=1，第 0 块=(0, 0) 1920x1080

## 产物

- docs\evidence\liquid-glass-gate0/report.md
- docs\evidence\liquid-glass-gate0/report.json
- docs\evidence\liquid-glass-gate0/generated_solid_presented.png
- docs\evidence\liquid-glass-gate0/captured_mirror_region.png
- docs\evidence\liquid-glass-gate0/desktop_gdi_bench_region.png
- docs\evidence\liquid-glass-gate0/mirror_presented_frame.png

