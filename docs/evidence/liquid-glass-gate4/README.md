# Gate 4 · 桌面九类内容卡液态玻璃接入（第一轮记录）

> 日期：2026-12-31（Asia/Shanghai）
>
> 状态：**九卡接入与受控合成底首通；Gate 4 尚未关门。** 九类受管桌面卡共用单个 `LiquidGlassRuntime` 的 WGC 采集与一次霜化；Light/Clear 与 Dark/Deep 两档均在真实桌面会话的隔离 debug 实例上完成 9 表面实拍与静置统计；GPU golden 与单测通过。真实壁纸/照片、动态背景、多屏/混合 DPI、交互帧预算与 30 分钟 soak 尚未在 Gate 4 口径验收，默认配置仍是 `classic`。
> 关联：[生产实现方案 §10](../../plans/2026-12-28-liquid-glass-production-implementation.md)、[Gate 3 记录](../liquid-glass-gate3/README.md)、[执行路线图](../../plans/2026-12-26-execution-roadmap.md)。

## 1. 本次改动

| 位置 | 内容 |
|---|---|
| `native/minicard-core/src/liquid_glass.rs` | 新增 `CardDensity::{Dense, Regular, Compact}`（按九卡实际几何/文字密度分档）、`recipe_for_card_density`、`recipe_for_card`。九卡全部保持 `Card / TextFirst`（密集中文小字守亮度护栏），只做有界微调：Dense（4×3：Disks/Weather/Calendar）吸收 +0.04、清晰权重 −0.04、护栏更严 0.006、水线/倒角/镜面/内发光 ×0.92–0.94；Regular（4×2：Performance/Clock/Music/Todo）与既有配方逐位一致；Compact（2×2：NetRate/Pomodoro）吸收 −0.03、清晰权重 +0.03、边光 ×1.06–1.07、护栏不放松。**三档 `frost_sigma_dip` 完全相同**，九卡共享一次 GPU 高斯霜化，不因分档重复跑 blur。 |
| `native/minicard-shell/src/liquid/runtime.rs` | `LiquidSurfaceSpec` 增加 `card_density: Option<CardDensity>`，`recipe()` 对 `Card` 走 `recipe_for_card_density`；`LiquidRuntimeStats` 增加 `surfaces_registered` 并写入 dev-hooks `stats.txt`；dev-hooks 每张表面分别落一份 `surface_shared_frame_<i>.bgra`；`stats.txt` 改为临时文件 + 原子改名，避免 `--exit-after` 硬退出时截成 0 字节。桌面动态、WDA、单显示器/主屏边界与回退策略不变。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs` | 从「仅第一张启用的 Weather 卡」扩展为**九类受管桌面卡**（`MANAGED_CARD_KINDS`，不含 `Notify` 与 `panel`/Dock 面板）：按 hwnd 维护多张 `HostSurface`，同一运行时里注册/挂接全部九卡；卡增删、类型不再受管、宽高/缩放/圆角变化时撤销并重建该表面，仅样式/主题/强度/密度变化走 `update_style`。新 `Gfx` 首次挂接（`recover_card_gfx` 重建/运行时重启）强制 `next_draw=now` 立即铺液态，不等下一次内容刷新。任一挂接/注册/LUID/健康失败仍整类回退经典 + 5s 退避；消费端硬错误按表面计时 3s 后重建运行时。 |
| `native/minicard-bin/src/live/draw.rs` | 整卡空态/异常态 `paint_status`（「等待数据…」「数据异常」）在 `liquid_frame_active()` 时与 `paint_card_chrome` 同口径跳过经典 veil 与 1px 描边，避免整卡状态把液态底洗回灰白纱。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs`（交互） | **按用户 2026-12-31 指示「鼠标移上去不用加高光」**：卡片不再把指针位置/悬停强度送进液态 shader（不调用 `set_interaction`，`pointer_on/hover/press` 保持 0）；`Gfx.hover` 仍只驱动既有 D2D 前景重绘（按钮/控件自己的 hover 态不变），不产生液态高光/湿润光斑。 |
| `native/minicard-shell/src/liquid/tests.rs` | `Case` 支持 `density`；新增 GPU golden `golden_card_density_variants_match_cpu_reference`（Dense/Regular/Compact × Clear/Deep 六例，真实 D3D11 与 CPU 参考比对）。 |

开关不变：`settings.toml` 顶层 `[liquid_glass] mode = "auto" recipe_version = 1 enabled_roles = ["card"]` 现在同时点亮**九类受管桌面卡**；`mode="classic"` 或删除该节仍是默认经典 WUC。Dock/面板/菜单/独立通知卡仍走经典（Gate 5/6）。

## 2. 实跑方式与证据（受控合成底）

为不把用户真实桌面/浏览器画面写入仓库，本轮隔离实例（`MC_CONFIG_DIR=.oil-ui/gate4-config`、`MC_LIVE_INSTANCE=...`、debug `minicard-bin.exe`、`--live --live-topmost --exit-after 10000`）在一个**非产品、由本地测试脚本生成的全屏合成色块底图**（青绿/天空蓝/暖橙渐变 + 绿植色块 + 近白亮块 + 高对比条纹，见 [`synthetic_backdrop.png`](synthetic_backdrop.png)）上运行；九卡按 `gate4-config/cards.toml` 排成两行（上排 Performance 80,100 / Disks 380,100 / Clock 680,100 / Weather 980,100 / Calendar 1280,100；下排 Music 80,340 / Todo 380,340 / NetRate 680,340 / Pomodoro 860,340）。测试夹具只为让真实 WGC 采集到可控、非私密且色相丰富的背景，不是产品代码，也不进发行。

| 证据 | 内容 |
|---|---|
| [`nine_cards_clear_montage.png`](nine_cards_clear_montage.png) / [`nine_cards_deep_montage.png`](nine_cards_deep_montage.png) | 把九张卡各自的 `Gfx::write_frame` 实际呈现帧按配置位置叠到合成底上的总览（Light/Clear 与 Dark/Deep）。Clear：绿叶底 → 灰绿/青绿透底（Performance、Disks）；蓝底 → 冷蓝玻璃（Clock）；暖橙/浅色 → 暖橄榄灰（Weather、Todo）；近白 → 护栏压成中灰但白字清晰（Calendar、NetRate）。Deep：整体更深、水线更克制，色相继承不变。九卡白字/图标锐利，无重影、无黑角。 |
| [`frames_clear/`](frames_clear/)（9 张） / [`frames_deep/`](frames_deep/)（9 张） | 每张卡 `Gfx::write_frame` 原始读回（与配置同尺寸，DPR 100%）：`Performance` 240×120、`Disks` 240×180、`Clock` 240×120、`Weather` 240×180、`Calendar` 240×180、`Music` 240×120、`Todo` 240×120、`NetRate` 120×120、`Pomodoro` 120×120。 |
| [`wgc_capture_synthetic.png`](wgc_capture_synthetic.png) | 运行时 WGC 捕获帧：画面里只有合成底图，**没有本进程九张卡中的任何一张**（WDA 自采样排除生效）；卡面花纹由该帧真实采样、分享同一份采集与霜化。 |
| [`stats_clear.txt`](stats_clear.txt) / [`stats_deep.txt`](stats_deep.txt) | 10s（Clear）/ 8s（Deep）隔离运行结束时的运行时统计（见下）。 |
| [`run_stdout_clear.txt`](run_stdout_clear.txt) / [`run_stdout_deep.txt`](run_stdout_deep.txt) | live stdout：`live：9 张卡窗口`、`液态玻璃运行时已启动：主屏 1920x1080`、`液态玻璃运行时启动（Gate 4：9 张受管桌面卡共享采集；WGC + 共享纹理）`，正常退出。 |

**静置统计（合成底完全静止；九卡本身的时钟/性能文字更新被 WDA 排除，不扰动背景）**：

```text
# Clear（Light 主题，10s）              # Deep（Dark 主题，8s）
frames_arrived=106                     frames_arrived=114
frames_changed=1                       frames_changed=1
surface_renders=9                      surface_renders=9
surfaces_registered=9                  surfaces_registered=9
idle_frames_skipped=105                idle_frames_skipped=113
producer_timeouts=0                    producer_timeouts=0
healthy=true                           healthy=true
fallback_surfaces=0                    fallback_surfaces=0
cur_interval_ms=500                    cur_interval_ms=500
last_error=                            last_error=
```

解读：WGC 持续到达 106/114 帧，只有首帧被判变化 → 一次共享霜化 + 九张表面各渲染一次（`surface_renders=9`），其余 105/113 帧全部跳过；`cur_interval_ms` 落回 500、`producer_timeouts=0`、无回退、无错误。九张卡的 `Gfx::write_frame` 均成功落盘 9 份（卡面与合成底对应，非经典 WGC 背板）。

**圆角/AA 抽检**：九张呈现帧四角 alpha 均为 0；以像素 alpha 统计，Clear 九卡不透明 14,116–43,032、半透明 AA 56–108、透明 68–176（不同尺寸/圆角自然不同），无黑角、无方角蒙层。

**同源说明**：WGC 捕获帧与九张卡面像素均来自真实运行时（非离线拼图）；总览 montage 仅是测试后把已落盘的 9 张卡帧按配置位置叠到脚本生成的合成底上，便于一眼对比。

**开发过程中另做的真实桌面观察（临时截图不存库）**：在用户正在播放的深色视频/浏览器之上以 `--live-topmost` 跑过 9 卡，同样 `surfaces_registered=9 / healthy=true / fallback_surfaces=0`、9 张卡面全部生成；深色背景上玻璃保持深色深度、只透出少量视频色块，白字清晰。该画面含用户私有内容，不纳入证据资产；只记录其确认九卡在真实多色/动态内容上可工作。

## 3. 自动化验证

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **20 passed / 0 failed**。新增 `card_density_maps_all_nine_managed_kinds_and_stays_bounded`（九卡映射、Dense/Regular/Compact 次序、同 σ、有界、Regular 与旧 `Card` 配方逐位一致）；扩展 `text_first_luma_guard_holds_on_bright_and_colorful_backgrounds` 覆盖九卡 × Clear/Deep 在纯白/黄/绿/蓝/红亮底的护栏。 |
| `cargo test -p minicard-shell --lib liquid::tests::golden_card_density_variants_match_cpu_reference --locked -- --nocapture --test-threads=1` | **1 passed**；真实 D3D11 硬件上六例（Dense×Clear text/green、Dense×Deep photo、Regular×Deep smalltext、Compact×Clear green、Compact×Deep photo）：内部/边缘 maxRGB=1、alphaMax=0、超差 0/0、blurMax=0。 |
| `cargo test -p minicard-bin --locked liquid_host` | **3 passed**：九类受管卡映射（不含 Notify）；`surface_spec_for` 覆盖九卡/排除面板与 Notify/主题→Clear/Deep/150% DPI 换算/非法 DPI 回退/强度透传/圆角取各自 Tokens；几何变化只认宽高/缩放/圆角（样式/密度变化不重建纹理）。 |
| `cargo test -p minicard-draw --locked card_chrome` | **4 passed**（经典外壳几何/描边/hover 颜色回归不变）。 |
| `cargo check --release -p minicard-shell -p minicard-bin --locked` | **通过，0 warning**。 |
| `cargo xtask test` | **未全绿（环境相关既有探针）**：`mini-card` 73 passed / 0 failed / 1 ignored；`minicard-bin` 117 passed / **2 failed** / 1 ignored，失败为 `appwin::tests::真机可见窗口集合非空`（受限测试桌面看不到真实 explorer 窗口）与 `icon::probe_tests::aumid取到图标`（shell 图标缓存临时文件 `os error 183`），均与本轮液态改动无关；xtask 在该包处停止。 |
| 其余包补跑（`cargo test -p minicard-shell -p minicard-draw -p minicard-menu -p minicard-ui -p minicard-mainui --locked` 与 `--workspace --exclude minicard-bin`） | `minicard-shell` **17 passed / 0 failed**（含全部 Gate 2 golden 与新增密度 golden）；`minicard-draw` 119 passed / 3 ignored；`minicard-mainui` 116 passed；`minicard-menu` 13 passed / 1 ignored；`minicard-ui` 2 passed；`minicard-cards` 219 passed / 2 ignored；`mini-card` 73 passed / 1 ignored；`minicard-core` 149 passed / **1 failed** / 4 ignored，失败为既有 `recycle::tests::回收站空满双态图标都能取到高分辨率png`（`回收站图标提取失败（full=false）`，受限会话的 shell 图标提取环境问题），与本轮 `liquid_glass` 20 项全过无关。 |

## 4. 尚未完成 / Gate 4 未关门项

- **真实桌面内容与最差可读性**：本轮视觉证据是合成色块底；还需在真实绿植/照片/纯白文档/深色视频/动态壁纸等背景上做九卡实拍与对比度测量（Core 护栏测试只证明数值上界，不等于所有真实背景观感通过）。近白亮底（Calendar/NetRate 所在区）被压成较深中灰是已知折中，是否进一步调参需用户实拍确认。
- **交互/几何**：拖拽中背景跟随与跨屏（卡移出主屏时该卡 liveness 回退经典、回移自动恢复）、混合 DPI、重叠/遮挡关系、卡片尺寸变化（如 Disks 行数变高重注册）、主题热切换（本轮是重启分别跑 Light/Clear 与 Dark/Deep，非运行中热切）未在九卡上完整实拍。`recover_card_gfx` 重建后强制重挂已改代码但未用 `MC_TEST_DRAW_ERR` 九卡实跑。
- **性能**：只测了静态合成底的静置门控（10s/8s，`cur_interval_ms=500`）；未测 30s CPU/唤醒预算、动态 60fps 下的九卡主线程/GPU pass p95、30 分钟 soak/句柄与显存稳态。动态背景期间当前实现是全分辨率精确高斯、九表面逐帧渲染，预算未证。
- **发布路径**：仅 debug 隔离实例；未做 release 运行时实拍、未覆盖多屏/HDR/锁屏/RDP/受保护内容/TDR 恢复、未做独立复验。Gate 5（Dock）、Gate 6（面板/菜单）、Gate 7（主界面预览）、Gate 8 未开始。
- **补充的失败注入观察（Gate 3 收尾项之一）**：在受限非交互会话里 WGC `CreateForMonitor` 返回 `0x80070424`，live 日志为启动失败 → 保持经典 WUC、每 5s 退避重试、无崩溃/无黑窗（该次 `stats.txt` 为 `frames_arrived=0 / surface_renders=0 / healthy=false / last_error=CreateForMonitor...`）；交互桌面会话下同一二进制正常启动 WGC。
