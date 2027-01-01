# 液态玻璃已完成工作总结（截至 2027-01-01）

> 性质：阶段性工作总结/导航，方便一眼看清「已经做完什么、验证到什么程度、还差什么」。各主题的唯一正文仍是对应的方案、路线图与证据文档（见文末索引）；本文不替代它们，也不把未验收项写成已完成。
>
> 当前结论：**Gate 0–2 已完成并通过；Gate 3 已首通并完成四轮独立验收修复复验，但尚未完全关门；Gate 4 已完成第一轮（九卡接入 + 受控合成底首通）并于 2027-01-01 完成卡片配方首轮调校（去清晰混入/提亮护栏/柔化边光，白字护栏仍过），尚未关门；Gate 5 已完成第一轮（Dock 液态接入 + 受控合成底首通）并补齐 Dock 悬停湿润高光（`hover_pt` 覆盖悬停放大区 + 配方提高 glow/specular），尚未关门；Gate 6 已完成第一轮（live 通知/音频/网络/电量面板 + Dock 右键菜单液态接入与受控合成底首通）且 2027-01-01 工程加固轮已实跑壳进程真实托盘菜单入口，尚未关门；2027-01-01 工程加固轮完成故障注入回退/恢复 4 例、性能计量实测与口径修正/静置优化（渲染线程静置 0.347% 单核、Dock 悬停 CPU p95 0.60ms、GPU p95 0.025ms 通过；整应用 0.5% 静置绝对值受既有九卡动画基线拖累未达）；Gate 7 主界面玻璃预览第一轮已落地并实证（`preview` 角色，主窗实色不变，Desk 卡堆/Dock 预览条同源液态，未启用/回退仍经典）；Gate 8 收口/发布准备已完成文档、清理审计、灰度与门禁汇总（发布前外部验收项仍未清零）。2027-01-01 另完成主界面外观/设置去说明与四页「行槽」量距规则（分割线/面板留白从包含控件的行槽算 8/7 与 12）及实拍。默认配置仍是 `classic`，用户运行中的 release 应用/`%APPDATA%` 配置未动。**

## 1. 已落地的产品/代码能力

### 1.1 纯计算核心（Gate 1，已完成）

- `native/minicard-core/src/liquid_glass.rs`：
  - 独立自写的光学模型与 CPU 参考像素函数：圆角 SDF/1px AA、球冠 dome、边缘液唇 meniscus、轻微 RGB 色散、吸收/饱和/散射、TextFirst 亮度护栏、水线/内倒角/内发光/镜面高光、预乘 RGBA 输出。
  - 角色配方 `SurfaceRole::{Card, Dock, Panel, Menu}` × `MaterialMode::{Clear, Deep}` × 策略 × 质量档；`intensity` 安全范围 0.6–1.3 且只缩放允许项。
  - `ShaderUniforms` 192 字节常量缓冲契约与 `SurfaceFrame`。
- `[liquid_glass]` 独立配置（`mode = auto | classic`、`recipe_version`、`intensity`、`enabled_roles`），缺省或 `classic` 不启动任何采集/运行时；经典 `GlassProfile` 与外观滑杆语义不变。
- 单元测试覆盖几何/AA/位移场不折叠/配方顺序/护栏/色散范围/高光/序列化/CPU 与 GPU 契约。

### 1.2 独立 HLSL 与离线字节码（Gate 2，已完成）

- `native/minicard-shell/src/liquid/`：`fullscreen_vs.hlsl`、`surface_ps.hlsl`、`blur_ps.hlsl`、`probe_ps.hlsl`；由 `tools/shaders/compile_liquid_glass.ps1` 调 SDK `fxc /O3` 离线编译为 `compiled/*.cso` 并 `include_bytes!` 嵌入，运行时不依赖 SDK/npm/WebView。
- 真实 D3D11 硬件上的 golden 与 CPU 参考逐像素比对通过：16 个原始用例最大 RGB 差 1 码值、alpha 最大 1、超差 0；DPR 1.0–2.0 扫描、BGRA/RGBA 变体、嵌入字节码检查通过。
- **2026-12-31 新增**：六例九卡密度分档 golden（Dense/Regular/Compact × Clear/Deep，含文字/照片/绿色底）通过，仍为内部/边缘最大差 1 码值、alpha 0、超差 0。

### 1.3 运行时与呈现链路（Gate 3 首通 + 后续修复）

- `native/minicard-shell/src/liquid/runtime.rs` 的 `LiquidGlassRuntime`：进程内单例、独立渲染线程、中央硬件 D3D11；WGC 主屏采集；先对全部自有可见顶层窗设 `WDA_EXCLUDEFROMCAPTURE` 再 `StartCapture`，每 200ms 复核排除；失败整类回退。
- 变化门控：WGC 静置仍持续送帧，因此采用 `MinUpdateInterval` 500ms↔16ms 自适应 + GPU 64×36 派生摘要探针（每格 4×4 采样，仅回读摘要判断「有没有变」，不读回/落盘画面原文），无变化时跳过霜化/表面渲染/重画。
- 表面管线：按 σ 复用的精确可分离高斯霜化 → 每表面 `surface_ps` → BGRA8 预乘 NT handle + keyed mutex 共享纹理；生产端非阻塞 `AcquireSync(0,0)`，忙时保留 dirty 重试，不把 busy 计成失败。
- 回退：WGC 启动/捕获失败、设备丢失/健康失败、LUID 不一致、挂接/注册失败、消费端非超时硬错误持续 3s 等 → 摘掉旧消费者、通道回退并强制重画经典 WUC 背板，5s 退避重试；卡片合法移出主屏仅该表面临时经典、移回自动恢复。受限/非交互会话已实测 `CreateForMonitor 0x80070424` 启动失败→保持经典、无崩溃/无黑窗。
- `native/minicard-shell/src/gfx.rs`：`attach_liquid`（打开共享纹理、本地拷贝、D2D 位图）、`detach_liquid`、`liquid_channel_id`、`adapter_luid`、`pump_liquid`、`liquid_frame_active`；前景仍由原 D2D 绘制，不折射不模糊。
- 修复记录（Gate 3 四轮独立验收）：旧消费者阻塞重挂、主题切换沿用旧 σ 霜化、intensity 双重应用、被遮挡时大量超时误回退、隐藏/尺寸不符后 dirty 被挡死、越界回退与待消费 key 的环形等待、消费端硬错误与合法越界分开计时、WDA 前置与校验、LUID 校验与 5s 退避、`SetMinUpdateInterval` 失败回退等均已落地。
- 2026-12-31 修复：`Gfx` 绘制失败重建/运行时重启后首次挂接立即 `next_draw=now` 重画；dev-hooks `stats.txt` 改为临时文件原子改名，避免 `--exit-after` 截成 0 字节；每张表面独立落盘 `surface_shared_frame_<i>`。

### 1.4 Weather 首卡与热切换（Gate 3）

- `native/minicard-bin/src/live/runtime/liquid_host.rs` 最初只接入第一张启用的 Weather 卡；Light 主题 → Clear、其它 → Deep。
- 隔离 debug 实测（Gate 3 证据）：静置 10s `239 到达 / 12 变化 / 12 渲染 / 227 跳过 / 0 busy / 0 回退 / 500ms`；独立复跑 `116 / 1 / 1 / 115 / 0 / 0 / 500ms`；`auto→classic→auto` 热切换恢复液态；全屏遮挡 3.5s 仅 busy 重试 0 回退、露出后重绘；WDA 抽检无自采样、四角透明无黑角。

### 1.5 九类桌面卡接入（Gate 4 第一轮，2026-12-31）

- **多表面接入**：`LiquidHost` 从单张 Weather 扩为 `MANAGED_CARD_KINDS` 九类受管桌面卡（Performance、Disks、Clock、Weather、NetRate、Pomodoro、Music、Calendar、Todo）；独立 `Notify` 与 Dock 面板（`panel=true`）不纳入，继续经典 WUC（归 Gate 6）。
- **资源共享**：九张卡共享同一个 `LiquidGlassRuntime`、一次 WGC 主屏采集与一次霜化（三档密度使用相同 `frost_sigma_dip`）；每张卡按 hwnd 独立持有共享纹理通道与 `Gfx` 消费者。
- **生命周期**：卡增删、几何（宽高/缩放/圆角）变化时撤销重建；仅样式/主题/强度/密度变化走 `update_style`；`Gfx` 重建后立即重挂重画；适配器 LUID/注册/挂接/健康失败仍整类回退 + 5s 退避。
- **密度分档**（`minicard-core::liquid_glass::CardDensity`）：
  - `Dense`：Disks / Weather / Calendar（4×3 信息最密）——吸收 +0.04、清晰权重 −0.04、护栏更严 0.006、边光更克制（×0.92–0.94）。
  - `Regular`：Performance / Clock / Music / Todo（4×2）——与既有 `Card` 配方逐位一致。
  - `Compact`：NetRate / Pomodoro（2×2）——吸收 −0.03、清晰权重 +0.03、边光略明显（×1.06–1.07）、护栏不放松。
  - 九卡全部保持 `Card / TextFirst`（密集中文小字守亮度护栏），不改为 IconFirst；这是相对方案 §6 原句的明确取舍。
- **整卡空态/异常态**：`draw.rs::paint_status` 在液态帧激活时跳过经典 veil/1px 描边，避免「等待数据…/数据异常」整卡被洗回灰白纱。
- **按用户指示移除悬停高光**：卡片不再向液态 shader 传指针/悬停强度（不调用 `set_interaction`，pointer/hover/press 保持 0）；`Gfx.hover` 只保留既有 D2D 前景控件态。
- **实跑验证（非产品合成色块底，隔离 debug live）**：
  - Light/Clear 10s：`106 到达 / 1 变化 / 9 渲染 / 9 注册表面 / 105 跳过 / 0 busy / healthy / 0 回退 / 500ms / last_error 空`。
  - Dark/Deep 8s：`114 到达 / 1 变化 / 9 渲染 / 9 注册表面 / 113 跳过 / 0 busy / healthy / 0 回退 / 500ms / last_error 空`。
  - 九张卡 `Gfx::write_frame` 均成功落盘；四角 alpha 均为 0；WGC 捕获帧只有合成底、无自有窗；白字清晰，底图色相随背景继承（绿叶→灰绿/青绿、蓝→冷蓝、暖橙/浅→暖橄榄、近白→护栏中灰）。
- **自动化验证**：core `liquid_glass` 20 passed（新增九卡分档与九卡亮底护栏）；shell 全量 17 passed（含新增密度 golden）；`liquid_host` 3 passed；`card_chrome` 4 passed；`minicard-draw` 119 passed；`minicard-mainui` 116 passed；`minicard-cards` 219 passed；`mini-card` 73 passed；release `cargo check` 0 warning。`cargo xtask test` 未全绿：受三项既有环境相关探针阻塞（`minicard-bin` 可见 explorer 窗口集合、AUMID 图标缓存 `os error 183`；`minicard-core` 回收站图标提取失败），其余已跑项目通过。

### 1.6 Dock 液态接入（Gate 5 第一轮，2026-12-31）

- **角色接入**：`LiquidHost` 在 `enabled_roles` 含 `dock` 时把 Dock 玻璃条注册为 `SurfaceRole::Dock`（`IconFirst / Balanced`，Light→Clear、其它→Deep）表面，与九卡共享同一 `LiquidGlassRuntime` 的一次 WGC 采集/WDA 排除；`["card","dock"]` = 九卡 + Dock 共 10 表面，`["card"]` 时 Dock 继续经典（已隔离验证），`["dock"]` 仅 Dock 液态。
- **固定最大条宽纹理 + 活动条矩形**：`SurfaceFrame::active_rect_px` + `ShaderUniforms`（`g1.xy`=活动矩形半宽高、`g11.xy`=活动矩形中心、`g0.xy`=纹理尺寸）+ `surface_ps.hlsl` 重编；`LiquidSurfaceSpec` 新增 `offset_px / active_rect_px / capture_shift_px`；`update_style` 逐帧更新 Dock 悬停展开的活动条（`bar_w0 ↔ bar_w_max`，居中）与自动避让滑移的采样偏移而不重建共享纹理；整纹理表面输出与旧版逐像素一致。
- **D2D/绘制**：`Gfx::set_liquid_destination_dip` 把固定纹理只画到窗口底部玻璃条区域；`minicard_cards::dock::paint_inner` 在液态帧激活时跳过经典 veil/1px 描边；图标/放大/命中/拖拽/气泡/ticker/状态格全部沿用原逻辑。
- **Dock 指针/按住/拖拽高光**：卡片仍不驱动液态高光；Dock 在指针压在玻璃条内或拖拽排序时把窗内 DIP 指针/`press` 转为纹理 px 送 `set_interaction`，驱动 Dock 配方已有的水线/倒角 boost 与指针湿润光斑/镜面。
- **运行时修复**：九卡(σ9.5/10.5)与 Dock(σ8/9) 不同霜化 σ 按 σ 排序分组复用（每变化帧 2 次 blur）；先非阻塞 Acquire 成功再 blur；Dock 完全下潜时撤销表面、回浮重新注册；`set_interaction` 仅变化时 `signal` + 宿主缓存 `last_interaction`（消除静置空转/无谓唤醒）；`stats.txt` 新增 `frost_blur_passes / style_updates / interaction_updates`。
- **实跑验证（隔离 debug + 受控合成底，10 表面）**：Clear 8s `145 到达 / 2 变化 / 20 渲染 / 10 注册表面 / 143 跳过 / 4 霜化 pass / 0 busy / 0 回退 / 500ms / healthy`；Deep 7s `134 / 2 / 20 / 10 / 132 / 4 / 0 / 0 / 16（末次变化后退出）/ healthy`。悬停 `MC_DOCK_DEMO=820` 实测活动条宽 1273→1325 px（固定纹理满宽 1325，+52 px 居中），纹理 `y 0..170` 全透明；拖拽 `MC_DOCK_DRAG=2:600` 呈现帧显示图标抬起；两次交互运行有动画期 busy 重试（31/17）但 0 回退。全屏前台触发 AutoHide 后 9 表面 / 1 次霜化 / 0 busy。证据图仅用合成底安全裁切；详见 [Gate 5 第一轮记录](evidence/liquid-glass-gate5/README.md)。
- **自动化**：core `liquid_glass` 22 passed（新增活动矩形 uniforms/等价小表面逐像素测试）；shell `liquid::tests` 6 passed（新增 4 例 Dock 活动矩形 GPU golden，原 5 项保持通过）；`liquid_host` 5 passed；`minicard-cards dock` 35 passed；release `cargo check` 0 warning；`cargo check -p minicard-bin --features dev-hooks` 通过。未重跑全量 `cargo xtask test`。

### 1.7 面板与菜单接入（Gate 6 第一轮，2026-12-31）

- **角色开关**：`enabled_roles` 新增 `panel`（通知/音频/网络/电量，`SurfaceRole::Panel / TextFirst / Balanced`，Light→Clear、其它→Deep）与 `menu`（Dock 右键菜单 + 壳托盘菜单，`SurfaceRole::Menu / TextFirst`，圆角 12 DIP）。
- **面板**：通知面板固定 360×460 整窗纹理；音频/网络/电量使用**固定最大高度纹理**（360 / 360 / 140 DIP 上限）+ 底部活动矩形——当前窗口高映射为纹理底部 `active_rect_px`、`offset_px.y = cur_h_px − tex_h_px`。`offset_px` 与 `active_rect_px` 都走 `update_style` 不重建纹理；`Gfx::set_liquid_bottom_anchored` 底边自动对齐、`Gfx::set_liquid_keep_on_resize` 让窗口原地 resize 保留液态消费者；运行时越界检查改为只检查活动矩形（固定纹理可向窗口上方超出）。面板只在可见/开合动画中注册，关闭即摘除。音频/网络/电量 `paint_inner` 液态帧跳过经典 veil/外描边（通知面板经 `card_chrome` 自动跳过）；内容层（滑条/列表/滚动条/密码页/电量条/hover）保持原 D2D。
- **Dock 右键菜单**：`minicard-menu` 新增 `MenuLiquidHost / MenuLiquidSession / set_liquid_host` 桥接；`show_with_size` 建窗 → 挂接 → Show → 等首帧（≤60ms，超时保持经典、就绪后补画）→ 模态 → 关闭前注销；`paint_sheet` 液态帧跳过 62% 暗纱与 1px 描边，hover/禁用项 38% 降权/danger 红字/排版不变。live 通过 `LiveMenuLiquidHost` + 每拍发布共享状态服务菜单。
- **壳托盘菜单**：`LiquidGlassRuntime::start_for_menus()`（不批量对全进程设 WDA，只对 `register()` 的新表面设 WDA）+ `tray_menu_native::prepare_for_config` 幂等启停 + `ShellMenuLiquidHost`；每次右键前按配置检查，首次启用才创建运行时。规格单测 + ignored 真实桌面冒烟通过（壳运行时启动 → 168×76 菜单经桥接渲染液态 ≥1 帧 → Esc 关闭注销 → classic 释放运行时；与用户运行中的 live 进程并存）；**真实托盘图标入口与完整壳集成未实跑。**
- **dev-hooks**：新增 `MC_DOCK_MENU="<x_dip>,<y_dip>[,<hold_ms>]"` 自动派发 Dock 右键并延时 Esc 收起；面板继续用 `MC_AUX_SCRIPT`。dump 文件按表面拆分：`panel_notify_frame` / `panel_audio_frame` / `panel_network_frame` / `panel_battery_frame` / `menu_frame`。
- **实跑验证（隔离 debug + 受控合成底，`enabled_roles=["dock","panel","menu"]`）**：
  - 面板序列 Clear 9s：`235 到达 / 4 变化 / 9 渲染 / 2 在册 / 231 跳过 / 8 霜化 / 0 样式更新 / 0 交互更新 / 1 busy / healthy / 0 回退 / 500ms / last_error 空`；Deep：`129 / 2 / 5 / 2 / 127 / 4 / 0 / 0 / 0 / healthy / 0 / 16`。
  - 网络页 Clear/Deep：`99/1/2/2/98/2` 与 `101/1/2/2/100/2`（均 500ms、0 回退）；电量页 Clear/Deep：`103/1/2/2/102/2` 与 `102/1/2/2/101/2`。
  - Dock 菜单（`MC_DOCK_MENU=650,200,1000`，1s 后 Esc 收起）Clear/Deep：`85/2/3/1/83/3` 与 `87/2/3/1/85/3`；退出时菜单已注销、Dock 在册。呈现帧落盘：通知 360×460、音频 340×326、网络 340×306、电量 300×108、菜单 140×108。
  - 角色关闭（`["dock"]`）时面板与菜单均保持经典，无 `panel_*_frame` / `menu_frame` 落盘；面板运行 0 回退，菜单运行 105 次 busy 为重模态阻塞期 Dock 未消费（非失败）。
  - 证据图只归档安全合成底裁切；**网络页画面含真实 Wi-Fi 名称未归档**（仅统计）；详见 [Gate 6 第一轮记录](evidence/liquid-glass-gate6/README.md)。
- **自动化**：core `liquid_glass` 22 passed；shell GPU golden `liquid::tests` **7 passed**（新增 `golden_panel_and_menu_gate6_variants_match_cpu_reference` 8 例，内部/边缘 maxRGB ≤1、alphaMax ≤1、超差 0/0）；bin `liquid_host` **8 passed**（新增 3 项；`geometry_changed` 改为 offset 不重建）；`minicard-cards` **219 passed / 2 ignored**；`minicard-menu` **13 passed / 1 ignored**；`mini-card` `tray_menu_native` **8 passed / 1 ignored**（新增托盘菜单液态规格），ignored 冒烟 `smoke_tray_liquid_menu_registers_renders_and_disables` 实跑 **1 passed**（壳运行时 + 菜单桥接渲染/关闭注销/classic 释放）；release `cargo check -p minicard-shell -p minicard-bin` 0 warning；`cargo check -p minicard-bin --features dev-hooks` 与 `cargo check -p mini-card` 通过。未重跑全量 `cargo xtask test`。

### 1.8 工程加固轮：故障注入 / 性能计量 / 壳托盘入口（2027-01-01）

- **故障注入**（仅 debug/dev-hooks，one-shot）：`runtime.rs` 新增 `MC_LIQUID_INJECT`：`start-fail-once` / `register-fail-once` / `die-after-renders:N` / `consumer-fail-once`。隔离 release+dev-hooks + 受控合成底、九卡+Dock 10 表面实跑四例，均按预期整类回退经典并在 5s 退避后恢复（消费端硬错误先走 3s 宽限）；最终均 `surfaces_registered=10 / surface_renders=10 / healthy=true / fallback_surfaces=0 / last_error 空`。
- **性能计量与优化**：`MC_LIQUID_PERF=1`（仅 debug/dev-hooks）用 D3D11 timestamp query 量液态 GPU pass p50/p95/max（拿到首个 key 后开始，`End(t1)` 后立即 `Flush` 防等待计入），记录运行线程单拍 CPU 工作段；`runtime_thread_cpu_ms`（`GetThreadTimes`）隔离量渲染线程累计 CPU；`MC_LIQUID_STATS_ONLY=1` 只写 `stats.txt` 不落画面帧。静置满 5s 后 `SetMinUpdateInterval` 500→1000ms；探针直接读 WGC 帧纹理 SRV，静置不再每帧 `CopyResource` 整张 1080p，仅 changed 才拷入 `capture_tex`。正式 release 不读环境变量、不创建 query、不累积样本。
- **性能实测（最终）**：
  - 离屏微基准（`perf_probe_surface_and_blur_gpu_time`，ignored）：Dock 1325×170 `surface_ps` 稳态 p50 0.015 / p95 0.056ms；1080p 两次高斯霜化 p50 0.401 / p95 0.664ms。
  - Dock 连续悬停 15s（`MC_DOCK_SWEEP=1`，68 渲染/83 样式更新）：运行线程 CPU 单拍 `p50=0.119 / p95=0.604 / max=3.705ms`（<2.0ms 预算）；GPU 液态 pass `p50=0.012 / p95=0.025 / max=2.058ms`（<4.0ms 预算；首轮 8.73ms 是 `End(t1)` 未 Flush 的计量假象，已修正）。
  - 静置 30s（5s→23s 18s 窗口）：`frames_arrived 90→109`（1.06/s，`cur_interval_ms 500→1000`）、`frames_changed 1→1`、`surface_renders 10→10`、`frost_blur_passes 2→2`、0 busy/0 回退/healthy；**渲染线程自身 CPU 62.5ms/18.006s = 0.347% 单核（≤0.5% 预算）**。进程整体九卡+Dock 约 8.6–11.2% 单核（classic 基线同样高：9 卡持续动画重绘约 63 次/s、主循环 busy 5.8–6.2%），§7.1 整应用 0.5% 绝对值属既有基线问题未达。
  - 探针优化回归（每 900ms 换色 9s）：`frames_changed=10 / surface_renders=100 / frost_blur_passes=20 / healthy=true / fallback=0`。
- **壳进程真实托盘菜单入口**：壳 main 初始化 `minicard_shell::log`（修复 `minicard_shell::mlog!` 在壳进程无 sink、release 托盘日志丢失）；仅 debug 新增 `MC_TRAY_MENU_DEMO` / `MC_SHELL_EXIT_AFTER_MS`。隔离 debug 壳（`MC_ALLOW_MULTI=1` + 隔离配置 `enabled_roles=["menu"]`）实跑真实 `WM_APP_TRAY → on_tray_callback → tray_icon_rect → toggle → run_blocking` 路径：菜单表面模式运行时启动 → 真实托盘图标矩形锚点 cx=1540 bottom=116 168×76 DIP → 注册液态菜单并渲染（`renders=2 / blur_passes=2`）→ Esc 关闭注销（`registered=0 / fallback=0 / healthy=true / last_error 空`）→ 正常退出码 0；用户 release 实例仍在跑。限制：入口为同路径消息模拟（非物理鼠标点击）；模态期 `producer_timeouts=94` 为 busy 重试（非失败）。
- **非 dev-hooks release 冒烟**：隔离 target 构建 `cargo build --release -p minicard-bin --locked`（不带 dev-hooks、不覆盖 `target/release` 正式产物）+ 受控合成底 + `gate5-config` 跑 10s：日志显示运行时启动 + 10 表面共享采集，退出码 0，无回退/失败/线程退出日志；未做 release 像素实拍/观感。
- **自动化**：core `liquid_glass` 22 passed；shell `liquid::runtime` 1 passed（注入解析单测）、GPU golden `liquid::tests` 7 passed / 1 ignored（手动性能探针实跑 1 passed）；bin `liquid_host` 8 passed；mini-card `tray_menu_native` 8 passed / 1 ignored；release `cargo check` 0 warning；dev-hooks / mini-card check 通过；未重跑全量 `cargo xtask test`。
- **证据**：[Gate 3–6 工程加固轮](evidence/liquid-glass-gate3-6-hardening/README.md)。视觉观感/参数标定按用户指示留到最后统一调整。

### 1.9 主界面玻璃预览（Gate 7 第一轮，2027-01-01）

- **角色与配方**：`SurfaceRole` 新增 `Preview`（serde `"preview"`，`enabled_roles` 可单列）；配方与真实 `Card` 逐字段一致（`TextFirst`，按卡种 `CardDensity` 分档），不另造光学参数。
- **不重写主窗**：主窗仍是不透明实色面板 + 原排版；只有预览区接入——
  - `Desk` 页卡堆当前可见卡片（最多 3 张，含滑入滑出动画位置）注册 `SurfaceRole::Preview`；
  - `Dock` 页预览条按 `dock::preview_layout` 的实际显示矩形注册 `SurfaceRole::Dock`。
- **壳进程预览表面宿主**（`src-tauri/src/native_main/preview_liquid.rs`）：复用壳进程 `LiquidGlassRuntime`（新作用域 `PreviewAll` 用 `start()` 批量 WDA 排除本进程可见顶层窗防自采样）；与 Gate 6 托盘菜单共用运行时并按 `MenuOnly`/`PreviewAll` 协调（菜单模态期不切换，关完再切）；停止/隐藏/离开预览页/关闭 `preview` 角色即停运行时并恢复主窗 `WDA_NONE`。
- **Gfx 多预览消费者**：`bind_preview_liquid(key, channel)` / `draw_preview_liquid(key, dst)` 在当前圆角 clip/缩放变换内铺同源纹理；成功时 `card_chrome`/Dock `paint_inner` 自动跳过经典 veil/描边；未绑定/回退/首帧前返回 false，逐卡/整条保持原经典 WUC 预览（像素不变）。
- **同步与交互**：偏移/主题/密度/圆角/强度变化走 `update_style` 不重建纹理，仅纹理尺寸变化重建通道；指针在预览卡/Dock 条上移动经 `set_interaction` 驱动同一套湿润光斑/高光；40ms 预览 timer 只检查 serial/fallback 是否更新/重试到点才重画主窗（静置不重绘）；`WM_MOVE`/`WM_SIZE`/滚动/切页更新表面屏幕坐标。
- **实证**（隔离 debug 壳 + 非产品合成底，不碰用户配置）：
  - Desk 页（2 个预览表面）：`frames_arrived=12 / frames_changed=1 / surface_renders=2 / frost_blur_passes=1 / healthy=true / fallback=0`；主窗首帧经典 → 后继帧同源液态（对比图见 Gate 7 证据）。
  - Dock 页（1 个预览表面）：`frames_arrived=13 / frames_changed=1 / surface_renders=1 / frost_blur_passes=1 / healthy=true / fallback=0`；预览 Dock 条显示同源液态底。
  - 指针交互：`WM_MOUSEMOVE` 注入 5 点 → `interaction_updates=10 / surface_renders=53 / healthy=true / fallback=0`。
  - 关闭角色（`enabled_roles=["card"]` 不含 preview）：无 `preview liquid` 日志、无运行时统计/表面帧，主窗保持经典路径。
- **已知边界**：`PreviewAll` 的 WDA 是窗口级全局属性，预览开启且主窗可见期间 live 进程 WGC 也看不到主窗（离开预览页/隐藏/关闭预览即恢复）；真实壁纸/视频观感、指针逐帧视觉、DPI/多屏、30 分钟 soak、release 像素实拍与独立复验未做。
- **证据**：[Gate 7 记录](evidence/liquid-glass-gate7/README.md)。

### 1.10 2027-01-01 卡片配方调校 + Dock 悬停高光 + 主界面行槽

- **主界面**：外观/设置去掉静态说明（保留天气/更新动态状态与页头副标题）；四页统一「行槽」量距：单行行槽按可见控件最高外框向上取偶（文字/滑杆 20、开关 24、输入 30、分段/按钮 32、两行堆栈 44），同面板单行列表统一最高槽；分割线从行槽 8/7、面板上下 12 从行槽算。规则同步 [typography-system.md](typography-system.md)，实拍见 [行槽与卡片调校记录](evidence/row-slot-and-card-tuning-2027-01-01/README.md)。
- **卡片**：`Card/Preview` 首轮配方 `clarity 0.42/0.36→0.12/0.08`、`absorption 0.16/0.34→0.06/0.22`、`saturation 1.22/1.26→1.36/1.32`、`brightness 0.012/0→0.022/0.012`、`scatter 0.10/0.05→0.025/0.02`、`luma_guard 0.122/0.095→0.155/0.115`、柔化水线/倒角；白字护栏测试全过，合成底九卡 Clear/Deep 实拍更接近柔光有色磨砂基准。
- **Dock 悬停高光**：`tick_dock` 改由 `hover_pt` 驱动 `liquid_ptr_dip` 并夹到条内，覆盖悬停放大图标/条上方放开区/状态格；Dock 配方提高 `glow`/`specular`、降低 `glow_falloff`；rest/hover 对比帧与 `interaction_updates=1 / style_updates=76` 实证。其余详见 [生产实现方案 §10.10](plans/2026-12-28-liquid-glass-production-implementation.md)。

### 1.11 收口/发布准备（Gate 8）

- 已产出 [Gate 8 记录](evidence/liquid-glass-gate8/README.md)：dev 探针/配方与 release 清理审计、用户文档与许可清单、性能与回退报告、按角色灰度顺序与回退开关、自动化门禁汇总、证据索引；**不包含**版本升级/打包发布/Git 提交，发布前仍需完成外部验收项（30 分钟 soak、真实桌面观感人工确认、真实鼠标/IME、多屏/高 DPI、`cargo xtask test` 环境探针清理等）。

## 2. 还没做完 / 不能宣称的部分

- **Gate 3 未完全关门**：拖拽/跨屏/DPI 实拍、动态壁纸/真实视频背景、更多失败注入（捕获关闭/设备丢失/TDR/连续超时）、30s 静置 CPU/唤醒与交互帧/GPU pass 预算、30 分钟 soak、完整 `cargo xtask build-release` 与 release 运行时实拍、独立复验。悬停液态高光已按用户指示移除，不再作为验收项；按压仍保留既有 D2D 前景反馈。
- **Gate 4 未关门**：真实壁纸/照片/文档/动态视频上的九卡实拍与最差可读性测量（近白底被护栏压成较深中灰是否再调参需真实桌面/用户确认）、拖拽/跨屏/混合 DPI/重叠遮挡、运行中主题热切、`recover_card_gfx` 用 `MC_TEST_DRAW_ERR` 九卡实跑、性能预算与 soak、release 运行时实拍、独立复验。
- **Gate 5 未关门**：真实壁纸/照片/视频上的 Dock 观感与参数标定（仍沿用 Gate 1 Dock 配方，指针光斑半径约 17.6px 是否加大待实拍）、真实鼠标悬停/拖拽/点击/四个弹层锚点逐帧实拍、四档图标尺寸与 100%–200% DPI/多屏/混合 DPI、Dock 重建首帧、自动避让滑入滑出逐帧视觉、性能预算（30s 静置/交互帧/GPU p95/动态背景/30 分钟 soak）、Dock 失败注入、release 运行时实拍与独立复验未完成。本轮测试期间桌面有真实光标/前台活动，若干次试跑统计被污染（未计入证据）；有效证据均来自静置/注入的干净运行。
- **Gate 6 未关门**：真实壁纸/照片/视频上的面板与菜单观感与可读性标定、网络页列表↔密码页与数据行数变化的高度补间逐帧实拍、真实鼠标 hover/点击/滑动/滚动/密码输入法/失焦、Disabled 项与边缘夹紧菜单实拍、100%–200% DPI/多屏/混合 DPI、物理鼠标点击真实托盘图标（壳托盘回调路径已由 2027-01-01 加固轮隔离实跑通过）、首次创建耗时、常驻空闲占用、双进程 WGC 下不自采样且不影响 live 对主窗捕获、性能预算（动画帧时间/GPU p95/30s 静置/30 分钟 soak）、面板/菜单失败注入、release 运行时实拍与独立复验未完成。
- **2027-01-01 工程加固轮遗留项**：渲染线程静置 0.347% 单核 / Dock 悬停 CPU p95 0.60ms / GPU p95 0.025ms 已通过；**整应用 0.5% 静置绝对值**受既有九卡动画基线拖累（classic 也 ~9–11%，9 卡约 63 次/s 重绘）未达，需单独优化卡动画/刷新节拍；30 分钟 soak 仍未做。
- **Gate 7 未完全关门**：真实壁纸/照片/视频下的主界面预览观感与可读性、预览指针逐帧视觉、DPI/多屏、窗口拖动缩放、30 分钟 soak、非 dev release 像素实拍、独立复验未做；预览开启期间主窗被 WDA 排除的全局性边界待用户确认/后续评估。
- **Gate 8 收口/发布准备**：文档/清理审计/灰度策略/门禁汇总已完成；但正式发布（版本号/打包/发布说明/Git 提交）未做，且上述 Gate 3–7 外部验收项未清零，不能宣称「生产液态完成」。
- **未改动用户环境**：默认仍 `classic`；未重启/覆盖用户运行中的 `target/release/mini-card.exe` 与安装版 `minicard-bin.exe`；未改 `%APPDATA%\mini-card`；未 commit/push。

## 3. 如何启用/回退（当前代码）

用户自己的 `settings.toml` 顶层：

```toml
[liquid_glass]
mode = "auto"          # 改回 "classic" 或删除本节 = 永久经典 WUC
recipe_version = 1
intensity = 1.0        # 安全范围 0.6–1.3
enabled_roles = ["card", "dock", "panel", "menu", "preview"]
```

重启后九类受管桌面卡 + Dock 玻璃条 + 四个面板 + Dock 右键菜单/壳托盘菜单 + 主界面预览（`preview` 角色，Gate 7）走液态（只写 `["card"]` = Dock 继续经典；只留 `["dock"]` = 仅 Dock 液态；不写 `panel` = 面板经典；不写 `menu` = 菜单经典；不写 `preview` = 主界面预览保持经典）；主界面自身面板仍为实色（Gate 7 只接管预览区）。隔离调试方法与 dev-hooks 落盘字段见 [开发与构建说明](development.md) 的液态玻璃台架小节。

## 4. 文档与证据索引

- [生产实现方案 §10 / §10.4 / §10.7](plans/2026-12-28-liquid-glass-production-implementation.md) — 设计假设、实施差异与 2026-12-29 / 2026-12-31 / 2027-01-01 进度。
- [执行路线图当前进度](plans/2026-12-26-execution-roadmap.md) — 分阶段门槛；见「当前进度（2026-12-31 续做回填）」与「当前进度（2027-01-01 回填 · Gate 3–6 工程加固轮）」。
- [Gate 0 捕获/共享纹理台架报告](evidence/liquid-glass-gate0/README.md) — 有条件 GO 与预算基线。
- [Gate 2 HLSL/CPU golden 报告](evidence/liquid-glass-gate2/README.md) — 16 例逐像素比对。
- [Gate 3 运行时 + weather 卡记录](evidence/liquid-glass-gate3/README.md) — 四轮独立验收问题/修复/复验与未验证清单。
- [Gate 4 第一轮记录](evidence/liquid-glass-gate4/README.md) — 九卡接入改动、Clear/Deep 总览与逐卡帧、静置统计、自动化结果与未关门项。
- [Gate 5 第一轮记录](evidence/liquid-glass-gate5/README.md) — Dock 接入改动、活动条矩形/采样偏移/交互、10 表面 Clear/Deep 总览与 Dock 1:1 裁图、悬停/拖拽、静置统计、自动化结果与未关门项。
- [Gate 6 第一轮记录](evidence/liquid-glass-gate6/README.md) — 面板（通知/音频/网络/电量）与 Dock 右键菜单接入改动、固定最大高度纹理 + 底部活动矩形、菜单桥接、壳托盘菜单桥接代码（冒烟通过、真实托盘入口未实跑）、Clear/Deep 面板与菜单 1:1 帧、静置统计、自动化结果与未关门项。
- [Gate 3–6 工程加固轮记录](evidence/liquid-glass-gate3-6-hardening/README.md) — 2027-01-01：故障注入 4 例、性能计量与实测（静置/Dock 连续悬停）、壳进程真实托盘菜单入口实跑；未通过项与限制。
- [Gate 7 主界面玻璃预览记录](evidence/liquid-glass-gate7/README.md) — 2027-01-01：`preview` 角色、Desk 卡堆/Dock 预览条同源液态接入、首帧经典→液态对比帧、指针交互统计、关闭角色回退与 WDA 边界。
- [Gate 8 收口/发布准备记录](evidence/liquid-glass-gate8/README.md) — 2027-01-01：清理审计、用户文档/许可清单、性能与回退报告、灰度顺序、自动门禁与证据索引、发布前仍需完成的外部验收项。
- [文档索引](README.md) · [开发与构建说明](development.md)
