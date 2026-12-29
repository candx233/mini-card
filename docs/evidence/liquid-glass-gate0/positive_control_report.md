# Gate 0 捕获 / 共享纹理台架报告

> 由 `liquid-bench gate0` 自动生成；台架源码 `native/minicard-bin/src/bin/liquid_bench.rs`（仅 `dev-hooks`）。
> 结论：**NO-GO**（critical 检查 13 项，失败 3 项）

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
| 窗口显示亲和性 | not-set (--no-exclude) |
| WGC item | 1920x1080 false；display=显示 1 |
| WGC dirty region mode | default (not set); read=0 |
| WGC min update interval | set 500ms ok; read=500ms |

## 检查项

| 检查 | 级别 | 结果 | 细节 |
|---|---|---|---|
| `same_adapter_luid` | 关键 | PASS | 中央 NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] vs Gfx NVIDIA GeForce RTX 4080 Laptop GPU [00000000-00011887] |
| `shared_texture_nt_handle_opened` | 关键 | PASS | NT handle 0x708 → Gfx 设备打开成功（1920x1080 BGRA8） |
| `cross_device_copy_exact` | 关键 | PASS | 中央回读 1920x1080 vs Gfx 本地 1920x1080：逐字节一致=true；中心 BGRA=[191, 127, 64, 255] |
| `d2d_presented_solid_closed_loop` | 关键 | PASS | presented backbuffer 960x540：中心 BGRA=[191, 127, 64, 255]（期望 [191, 128, 64, 255]），标记点 BGRA=[255, 0, 255, 255]（期望品红） |
| `keyed_mutex_timeout_bounded` | 关键 | PASS | 持锁时对端等待上限 15ms，实测耗时 14.97ms（timed_out=true, recovered=true） |
| `generated_animation_renders` | 关键 | PASS | 0.80s 内呈现 45 帧（56.2 fps） |
| `wgc_session_started` | 关键 | PASS | 主屏 显示 1 @ SizeInt32 { Width: 1920, Height: 1080 }；1920x1080 |
| `wgc_cursor_capture_disabled` | 关键 | PASS | SetIsCursorCaptureEnabled(false) → ok；读回 = false |
| `wgc_border_not_required` | 关键 | PASS | SetIsBorderRequired(false) → ok；读回 = false |
| `wda_exclude_applied` | 关键 | FAIL | GetWindowDisplayAffinity = not-set (--no-exclude) |
| `self_capture_excluded` | 关键 | FAIL | 捕获帧内镜像窗区域 (480,270) 960x540：纯绿占比 0.09%，品红 315（全帧品红 178）；中心 RGB=(233,146,83) |
| `wgc_static_idle_low_activity` | 观察 | PASS | 静态纯色 1.00s 内 WGC 到达 2 帧（2.0/s；脏 2 / 空脏区 0 / 未知 0），实际发布 2 帧（2.00/s） |
| `wgc_dynamic_frames_arrive` | 关键 | PASS | 动态背景 3.00s：WGC 到达 155 帧（51.7 fps），发布到共享纹理 155 帧 |
| `wgc_dynamic_content_follows_background` | 关键 | FAIL | 6 次换色采样中 0 次匹配（期望窗口区域捕获到刺激窗新颜色） |
| `wgc_stop_quiesces` | 观察 | PASS | Close 后 350ms 新增发布帧 = 0（允许 ≤1 个在途回调） |

## 阶段统计

### generated_solid

- 墙钟 0.028s，进程 CPU 31.25ms（单逻辑核 112.831%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 1 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 0.0 / p95 0.0 / max 0.0；D2D EndDraw ms：avg 0.546 / p95 0.546；Present 调用 ms：avg 0.608 / p95 0.608
- keyed mutex 超时：生产者 0 / 消费者 0

### generated_anim

- 墙钟 0.800s，进程 CPU 62.50ms（单逻辑核 7.812%），到达 0 帧（脏 0 / 空 0 / 未知 0）/ 发布 0 帧 / 呈现 45 帧，到达 0.0 fps
- 到达间隔 ms：avg 0.0000 / p50 0.0000 / p95 0.0000 / max 0.0000
- 帧时间戳→Present 延迟 ms：avg 0.000 / p50 0.000 / p95 0.000 / max 0.000（n=0）
- 消费端拷贝 µs：avg 168.1 / p95 294.4 / max 334.9；D2D EndDraw ms：avg 0.124 / p95 0.248；Present 调用 ms：avg 0.056 / p95 0.072
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_static

- 墙钟 1.000s，进程 CPU 0.00ms（单逻辑核 0.000%），到达 2 帧（脏 2 / 空 0 / 未知 0）/ 发布 2 帧 / 呈现 6 帧，到达 2.0 fps
- 到达间隔 ms：avg 504.0535 / p50 504.0535 / p95 504.0535 / max 504.0535
- 帧时间戳→Present 延迟 ms：avg -1.691 / p50 -1.754 / p95 -0.524 / max -0.524（n=6）
- 消费端拷贝 µs：avg 210.2 / p95 340.1 / max 340.1；D2D EndDraw ms：avg 0.135 / p95 0.175；Present 调用 ms：avg 0.084 / p95 0.174
- keyed mutex 超时：生产者 0 / 消费者 0

### wgc_anim

- 墙钟 3.001s，进程 CPU 265.62ms（单逻辑核 8.852%），到达 155 帧（脏 155 / 空 0 / 未知 0）/ 发布 155 帧 / 呈现 155 帧，到达 51.7 fps
- 到达间隔 ms：avg 19.3668 / p50 19.1510 / p95 27.1663 / max 28.0768
- 帧时间戳→Present 延迟 ms：avg -0.573 / p50 -1.360 / p95 4.455 / max 5.530（n=155）
- 消费端拷贝 µs：avg 194.2 / p95 372.4 / max 603.3；D2D EndDraw ms：avg 0.133 / p95 0.219；Present 调用 ms：avg 0.060 / p95 0.120
- keyed mutex 超时：生产者 0 / 消费者 0

## 自采样检测

- WDA 排除：false
- 捕获帧内镜像窗区域：(480, 270, 960×540)
- 该区域纯绿占比：0.0885%，品红像素：315（全帧品红 178）
- 区域中心 RGB：(233, 146, 83)

## keyed mutex 超时测试

- 持有者持锁时，另一设备 AcquireSync(15ms) 耗时 14.97ms，超时=true，随后恢复=true；normalize=true；对端 AcquireSync(1,15ms) 原始 HRESULT=0x00000102（耗时 14.97ms）；生产者 ReleaseSync(1)=0x00000000；恢复消费=true

## 动态背景色采样（镜像窗区域中心像素 vs 刺激窗颜色）

| 期望 RGB | 捕获采样 RGB | 匹配 |
|---|---|---|
| (255, 0, 0) | (233, 146, 83) | FAIL |
| (0, 0, 255) | (233, 146, 83) | FAIL |
| (255, 255, 0) | (233, 146, 83) | FAIL |
| (0, 255, 0) | (233, 146, 83) | FAIL |
| (255, 0, 0) | (233, 146, 83) | FAIL |
| (0, 0, 255) | (233, 146, 83) | FAIL |

## 资源

- 分配后 GPU local usage（中央 / Gfx）：Some(15) MB / Some(15) MB
- 结束前 GPU local usage（中央 / Gfx）：Some(56) MB / Some(56) MB
- 进程句柄数（结束）：557

## 备注与未覆盖范围

- 本机显示器数=1；双屏/混合 DPI 行为本机不可验，留待支持机器补测。
- 锁屏/安全桌面/受保护内容（DRM 视频）/显卡驱动 TDR 重置：需要人机介入，本次 Gate 0 运行未主动触发，按方案属 Gate 3 回退路径验证项。
- 静置阶段最后一帧全屏采样：纯绿占比 74.84%（若 <100% 说明夹具没盖住其他窗口，WGC 送帧来自桌面自身变化）
- 动态阶段恢复 MinUpdateInterval=16ms：ok
- 最小化 400ms 期间 WGC 新发布帧 18（捕获不依赖本窗可见性）。
- 台架总耗时 8.80s；读取路径：Gfx 设备副本仅台架回读（生产关闭）。
- generated 阶段由中央 D3D11 + 小型 HLSL 像素着色器生成径向渐变；不属于生产光学管线。
- 拆帧时首帧脏区数=1，第 0 块=(0, 0) 1920x1080

## 产物

- .oil-ui\liquid-glass-gate0-positive/report.md
- .oil-ui\liquid-glass-gate0-positive/report.json
- .oil-ui\liquid-glass-gate0-positive/generated_solid_presented.png
- .oil-ui\liquid-glass-gate0-positive/captured_mirror_region.png
- .oil-ui\liquid-glass-gate0-positive/desktop_gdi_bench_region.png
- .oil-ui\liquid-glass-gate0-positive/mirror_presented_frame.png

