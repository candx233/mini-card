# Gate 5 · Dock 液态玻璃接入（第一轮记录）

> 日期：2026-12-31（Asia/Shanghai）
>
> 状态：**Dock 液态玻璃首轮接入与受控合成底首通；Gate 5 尚未关门。** `SurfaceRole::Dock`（IconFirst）已接入现有 `LiquidGlassRuntime`：Dock 固定最大条宽纹理 + 活动条矩形随悬停展开动画逐帧更新，指针/按住/拖拽驱动水线与指针湿润光斑；九卡与 Dock 共用一次 WGC 采集，不同霜化 σ 按 σ 分组复用。Light/Clear 与 Dark/Deep 在隔离 debug 实例 + 受控合成底上完成 10 表面实拍与静置统计，GPU golden 与单测通过。**默认配置仍是 `classic`，用户配置/运行中的 release 实例未动，改动均未 commit。**
> 关联：[生产实现方案 §10.5](../../plans/2026-12-28-liquid-glass-production-implementation.md)、[Gate 4 记录](../liquid-glass-gate4/README.md)、[执行路线图](../../plans/2026-12-26-execution-roadmap.md)。

## 1. 本轮改动

| 位置 | 内容 |
|---|---|
| `native/minicard-core/src/liquid_glass.rs` | `SurfaceFrame` 新增 `active_rect_px: Option<[f32; 4]>`（输出纹理内的活动圆角表面矩形）；`ShaderUniforms` 的 `g1.xy` 改为活动矩形半宽高、**`g11.xy` 为活动矩形中心**（`g0.xy` 仍是纹理尺寸）；新增 `resolve_active_rect` 归一化（None/非有限/退化 → 整纹理，其余夹到纹理内）；`evaluate_pixel` 改用 `center = g11.xy` 做 SDF 相对坐标。整纹理表面（卡片/面板/菜单）结果与旧版逐位一致。 |
| `native/minicard-shell/src/liquid/surface_ps.hlsl` + `compiled/*.cso` | 表面 PS 从 `g11.xy` 取活动矩形中心（半宽高仍取 `g1.xy`），其余光学公式不变；经 `tools/shaders/compile_liquid_glass.ps1`（SDK fxc `/O3`）重编嵌入字节码。 |
| `native/minicard-shell/src/liquid/runtime.rs` | `LiquidSurfaceSpec` 新增 `offset_px`（纹理相对窗口偏移）、`active_rect_px`、`capture_shift_px`（Dock 避让根偏移的采样补偿）；`update_style` 可更新活动矩形与采样偏移而不重建共享纹理。渲染循环：纹理屏幕矩形 = 窗口矩形 + `offset_px`（不再假定纹理尺寸=窗口尺寸）、按 σ 排序候选表面实现**同 σ 共享一次高斯霜化**（九卡 1 次 + Dock 1 次）；**先非阻塞 Acquire 成功再跑 blur**（busy 重试不重算霜化）；`LiquidRuntimeStats`/`stats.txt` 新增 `frost_blur_passes`、`style_updates`、`interaction_updates`；`set_interaction` 仅在值真的变化时 `signal`（否则宿主每拍调用会让渲染线程静置空转）。 |
| `native/minicard-shell/src/gfx.rs` | `Gfx` 新增液态纹理窗内目标矩形（`set_liquid_destination_dip`，`None`=整窗；`detach_liquid`/`resize` 清回整窗）；`pump_liquid` 按该矩形绘制共享纹理（Dock 只盖底部玻璃条，窗口顶部气泡/菜单预留不铺玻璃）。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs` | 接入 `SurfaceRole::Dock`：`dock_liquid_layout`（纯函数：固定 `bar_w_max × bar_h` 纹理、窗口内偏移、DIP 目标矩形、当前 `ease` 下居中的活动条矩形、`slide` 对应的采样下移）、`dock_liquid_spec`（`Dock / IconFirst / Balanced`，主题 Light→Clear、其它→Deep）、`dock_interaction`（窗内 DIP 指针 → 纹理局部 px；按住/拖拽 `press`）；`sync` 同时管理九卡 + Dock；仅当 `enabled_roles` 含对应角色时启用；Dock 完全下潜（`slide≈1` 且不可交互）时撤销其表面避免无人消费的 busy 帧，回浮重新注册；Dock 新帧强制 `last_sig=0; next_draw=now` 重画；`geometry_changed` 只认宽高/窗口内偏移/缩放/圆角（活动条矩形/采样偏移走 `update_style`）；仅交互值变化才调 `set_interaction`；dev-hooks 把 Dock 帧写到 `dock_frame.bgra`。 |
| `native/minicard-bin/src/live/dock.rs` + `runtime/dock_tick.rs` + `runtime/setup.rs` | `DockWin` 记录液态交互输入（压在玻璃条内或拖拽时的窗内 DIP 指针 + 按住/拖拽 press），由 `tick_dock` 每拍更新后交给 `liquid_host`；液态激活且避让滑移中（`0 < slide < 1` 且 `gfx.liquid_attached()`）允许继续重画以跟随重采样（未挂接/回退保持原逻辑）。 |
| `native/minicard-cards/src/dock.rs` | `paint_inner` 在 `g.liquid_frame_active()` 时跳过经典 `pal.veil` 填充与末尾 1px `pal.border` 描边（水线/倒角/吸收由液态 shader 产出）；未挂接/回退/尚无帧时经典绘制逐像素不变。图标、放大、分隔线、运行点、角标、铃铛、气泡、ticker、状态格、命中与拖拽逻辑未改。 |
| `native/minicard-shell/src/liquid/tests.rs` | `Case` 支持 `active_rect_px`；新增 GPU golden `golden_dock_active_rect_variants_match_cpu_reference`（Dock 静止/半展开+指针/全展开+拖拽按下/Clear×Deep×DPR1.25 四例）。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs`（测试） | 新增 Dock 布局/规格/交互/几何判定单测（固定最大纹理、活动矩形居中插值、DPI 换算、目标矩形、避让采样偏移、指针映射与 press、空 Dock、样式变化不重建）。 |

开关不变：`settings.toml` 顶层 `[liquid_glass]`。`enabled_roles = ["card", "dock"]` 同时点亮九类受管桌面卡 + Dock；只写 `["card"]` 时 Dock 继续经典 WUC（已验证）；只写 `["dock"]` 时仅 Dock 走液态；`mode = "classic"` 或删除该节仍是整类经典回退。`Panel` / `Menu` / 独立 `Notify` 仍走经典（Gate 6）。

## 2. 实跑方式与证据（受控合成底）

隔离 debug 实例（`MC_CONFIG_DIR=.oil-ui/gate5-config` 或 `…-dark`、`MC_LIVE_INSTANCE=gate5`、debug `minicard-bin.exe --live --live-topmost --exit-after …`、`MC_LIQUID_DUMP_DIR`）在非产品合成色块底（沿用 [Gate 4 的 `synthetic_backdrop.png`](../liquid-glass-gate4/synthetic_backdrop.png)，由本地窗框夹具铺满或铺在受控窗口内）上运行。Dock 配置为 16 项（15 个系统 exe + 运行期自动补的常驻回收站，48px，mag=55，分组线 2 条，通知铃铛 + 音频/网络/电量格开启；本机有电池，重建后窗口 1346×236，固定最大条宽纹理约 1325×64 px）。九卡位置与 Gate 4 相同。

为避免把用户真实桌面/任务栏/浏览器画面写入仓库，证据图片只使用**合成底夹具 client 区域内的安全裁切**（原捕获帧中夹具之外的像素不保存、不引用）；`.oil-ui/` 测试配置与脚本不进仓库。

| 证据 | 内容 |
|---|---|
| [`ten_surfaces_clear_montage.png`](ten_surfaces_clear_montage.png) / [`ten_surfaces_deep_montage.png`](ten_surfaces_deep_montage.png) | Light/Clear 与 Dark/Deep：九卡 + Dock 的 `Gfx::write_frame` 实际呈现帧按配置位置叠在安全裁切合成底上（1840×980，DPR 100%）。Dock 玻璃条在深蓝/青绿底上呈冷蓝灰透底、边缘水线与内倒角、真实应用图标清晰；Deep 整体更深（同一坐标均值抽样 Clear 顶缘 ≈ (104,148,182) → Deep ≈ (78,120,152)）。 |
| [`dock_clear_bar_100pct.png`](dock_clear_bar_100pct.png) / [`dock_deep_bar_100pct.png`](dock_deep_bar_100pct.png) | 从总览 1:1 裁出的 Dock 条（1346×100，100%）：16 个真实图标 + 回收站 + 音频/网络/电池/铃铛格；液态帧跳过经典灰白 veil/1px 描边，圆角与水线由 shader 活动矩形产出。 |
| [`dock_hover_montage.png`](dock_hover_montage.png) + [`dock_hover_bar_100pct.png`](dock_hover_bar_100pct.png) | `MC_DOCK_DEMO=820` 钉住悬停指针：条向两侧展开、邻图标放大、名字气泡“屏幕键盘”出现；Dock 表面按新活动矩形重渲并带指针湿润光斑/加压增益。 |
| [`dock_drag_montage.png`](dock_drag_montage.png) + [`dock_drag_bar_100pct.png`](dock_drag_bar_100pct.png) | `MC_DOCK_DRAG=2:600`：拖拽排序中被拖的计算器图标抬起到 x=600 处，条保持静止宽度；指针夹到条内并 `press=1` 驱动水线/倒角/指针光 boost，命中与拖拽根逻辑沿用现有路径。 |
| [`wgc_capture_synthetic_crop.png`](wgc_capture_synthetic_crop.png) | 运行时 WGC 捕获帧的安全裁切：只有合成底图，**没有本进程九卡或 Dock**（WDA 自采样排除生效）；卡片与 Dock 玻璃均从该帧按各自几何采样。 |
| [`stats_clear.txt`](stats_clear.txt) / [`stats_deep.txt`](stats_deep.txt) | 8s（Clear）/ 7s（Deep）静置运行统计（见下）。 |
| [`stats_hover.txt`](stats_hover.txt) / [`stats_drag.txt`](stats_drag.txt) | 5s 悬停 / 1.5s 拖拽运行统计（见下；这两次抓取早于 `style_updates`/`interaction_updates` 字段加入，文件为旧字段格式）。 |

**静置统计（10 表面：九卡 + Dock）**：

```text
# Clear（Light 主题，8s，stats_clear.txt）   # Deep（Dark 主题，7s，stats_deep.txt）
frames_arrived=145                          frames_arrived=134
frames_changed=2                            frames_changed=2
surface_renders=20                          surface_renders=20
surfaces_registered=10                      surfaces_registered=10
idle_frames_skipped=143                     idle_frames_skipped=132
frost_blur_passes=4                         frost_blur_passes=4
style_updates=0                             style_updates=0
interaction_updates=0                       interaction_updates=0
producer_timeouts=0                         producer_timeouts=0
healthy=true                                healthy=true
fallback_surfaces=0                         fallback_surfaces=0
cur_interval_ms=500                         cur_interval_ms=16（末次变化后退出，未落回 500）
last_error=                                 last_error=
```

解读：每次背景变化（2 次，含启动首帧）→ 10 张表面各渲一次（20），**两次霜化 pass**：Dock σ=8.0/9.0 一次 + 九卡 σ=9.5/10.5 一次（2 次变化共 4 次，`frost_blur_passes=4`），证明不同 σ 已分组复用而非每张表面重跑；无样式/交互更新时 `style_updates=0 / interaction_updates=0`，无 busy 重试、无回退、无错误；九张卡与 Dock 共 10 份呈现帧均落盘（`card_frame_*` 9 份 + `dock_frame.bgra` 1 份）。

**悬停 / 拖拽（同一运行时的交互路径）**：

- 悬停（`stats_hover.txt`，旧字段）：`frames_arrived=101 / frames_changed=1 / surface_renders=54 / surfaces_registered=10 / frost_blur_passes=3 / producer_timeouts=31 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500`。展开动画期间活动矩形逐帧变化触发 Dock 表面重渲；`producer_timeouts=31` 是消费端尚未来得及取上一帧时的**非阻塞 busy 重试**（不累计失败、不触发回退，动画结束即归零），不是故障。由两次运行各自的 `dock_frame.bgra`（同为 1346×236 窗口）实测活动条：静止态（Clear 静置运行）alpha>8 列 `36..1308`（宽 1273 px），悬停态（悬停运行）`10..1334`（宽 1325 px，+52 px 居中展开 = 固定纹理满宽）；静止帧 `y 0..170` 全透明，确认纹理只覆盖底部玻璃条、不铺顶部气泡/菜单预留。
- 拖拽（`stats_drag.txt`，旧字段）：`frames_arrived=65 / frames_changed=3 / surface_renders=31 / surfaces_registered=10 / frost_blur_passes=8 / producer_timeouts=17 / healthy=true / fallback_surfaces=0 / cur_interval_ms=16`；日志 `dock 拖拽开始：from=2 → x=600`，呈现帧见 `dock_drag_montage.png`（计算器图标抬起）。busy 重试同上为动画期正常 busy 计数。

**其他隔离验证（仅记录，不保存含真实桌面的帧）**：

- **Dock 角色关闭回退**：配置副本只保留 `enabled_roles = ["card"]`（本机桌面上的 Dock 仍是启用状态）→ live 仍启动含 9 个卡片表面的运行时（日志 `Gate 5：9 个表面`），Dock 继续经典 WUC（`MC_DOCK_DUMP` 产出经典 `dock_classic.bgra`，为半透明灰纱+描边），九卡液态正常；说明 Dock 角色灰度独立、整类回退成立。
- **Dock 完全下潜（自动避让/全屏前台）**：使用全屏合成底夹具触发 `Dock 避让：Normal → AutoHide` 后静置 5s：`frames_arrived=79 / frames_changed=1 / surface_renders=9 / surfaces_registered=9 / idle_frames_skipped=78 / frost_blur_passes=1 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500`；Dock 表面被撤销，没有无人消费的 `dock_frame`，九卡仍正常。回浮（AutoHide→Normal）时重新注册/挂接 Dock 的路径也已在热身运行中触发（`surfaces_registered` 回到 10）。
- **开发过程中发现并修复的缺陷**（均已复测）：① Dock 完全下潜后仍保留表面 → 运行时渲出无人消费的 key=1 帧，busy 重试叠加不同 σ 交错反复重算霜化（曾见 `producer_timeouts=700 / frost_blur_passes=702`）；修法：完全下潜撤销 Dock 表面 + **先 Acquire 成功再 blur** + 候选按 σ 排序。② 宿主每拍调用 `set_interaction` 且 runtime 无论是否变化都 `signal`，导致渲染线程在静置/动画时被无意义唤醒并放大 busy 重试；修法：宿主记录 `last_interaction` 仅变化时调用，runtime 仅 `changed` 时 `signal`。修复后静置 Clear/Deep 均 `style_updates=0 / interaction_updates=0 / producer_timeouts=0`。

## 3. 自动化验证

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **22 passed / 0 failed**（新增 `active_rect_uniforms_keep_texture_size_and_use_subrect_geometry`、`active_rect_pixels_match_equivalent_standalone_surface`；原 20 项全部保持通过）。 |
| `cargo test -p minicard-shell --lib liquid::tests --locked -- --nocapture --test-threads=1` | **6 passed / 0 failed**（真实 D3D11 硬件；含新增 `golden_dock_active_rect_variants_match_cpu_reference` 四例：`dock_active_rest_clear`、`dock_active_mid_clear_pointer`、`dock_active_wide_deep_drag`、`dock_active_rest_clear_dpr125`，内部/边缘 maxRGB=1、alphaMax=1、超差 0/0；原有 5 个 golden 测试与嵌入字节码检查全部保持通过，整纹理输出与旧版逐像素一致）。 |
| `cargo test -p minicard-bin --locked liquid_host` | **5 passed / 0 failed**（原 3 项 + 新增 2 项 Dock 布局/规格/交互/回退单测）。 |
| `cargo test -p minicard-cards --locked dock` | **35 passed / 0 failed**（Dock 几何/命中/放大/气泡/状态格等既有回归全部通过）。 |
| `cargo check --release -p minicard-shell -p minicard-bin --locked` | **通过，0 warning**。 |
| `cargo check -p minicard-bin --features dev-hooks --locked` | **通过**（dev-hooks 台架边界保持可编译）。 |

未重跑全量 `cargo xtask test`；参考 Gate 4 记录，其在测试桌面环境被既有环境探针（`minicard-bin` 可见 explorer 窗口集合 / AUMID 图标缓存 `os error 183`、`minicard-core` 回收站图标提取）阻塞。本轮不宣称 `cargo xtask test` 全绿。

## 4. 尚未完成 / Gate 5 未关门项

- **真实桌面观感与调参**：证据底是合成色块 + 受控窗口，不是真实绿植/照片/文档/深色视频/动态壁纸；Dock 仍沿用 Gate 1 标定的 `Dock / IconFirst` 配方（Clear clarity 0.50 / absorption 0.10 / sheen 1.05 / glow 0.22 / specular 0.70，Deep 对应档），未针对真实壁纸重新调参；「更清透、更柔饱和、更明显水线与指针/拖动高光」是否达到用户观感目标需真实桌面实拍/用户确认。指针湿润光斑半径按 `0.55·min(halfW,halfH)` ≈ 17.6px（条高一半的 0.55 倍），在大条上偏小，是否加大留待实拍决定。
- **真实鼠标交互与动效录制**：悬停/拖拽用 dev-hooks `MC_DOCK_DEMO` / `MC_DOCK_DRAG` 注入；真鼠标悬停放大、拖拽排序、点击、右键菜单、四个弹层锚点跟随、邻图标沾光联动的逐帧实拍未做。拖拽排序结果落盘/重建 Dock 后液态重挂未在真鼠标下验证。
- **自动避让滑入/滑出逐帧**：完全下潜路径已确认撤销表面且无 busy；`0<slide<1` 期间 `liquid_sliding` 逐帧重采样路径在热身/切换运行中触发过但未做干净的逐帧视觉序列（切换测试期间桌面有真实前台/光标活动，统计噪声大，未纳入证据）；回浮首帧到首个液态帧之间的观感未逐帧确认。
- **几何/边界**：四档图标尺寸（32/40/48/56）、100%/125%/150%/200% DPI、多显示器/混合 DPI/主屏切换下的固定纹理与目标矩形换算只做了纯函数单测（DPR 1.0/1.5、非法 DPI 回退），未真机实拍；Dock 重建（电量槽出现/条目增删/换尺寸）后新 `Gfx` 首帧为重挂前的经典帧，是否出现一帧闪回未实拍。
- **性能**：未测 30s 静置 CPU/唤醒、悬停/拖拽/滑移动画帧时间与 GPU pass p95、Dynamic 背景 60fps（本机测试时桌面有用户真实光标/前台活动，产生过受污染的 busy/变化统计，未当作证据）、30 分钟 soak、显存/句柄稳态。Gate 5 计划中的「邻图标沾光」目前沿用既有放大几何，没有额外新增邻图标光效。
- **发布路径**：仅 debug 隔离实例 + `.oil-ui` 测试配置；未做 release 运行时实拍、未做失败注入（Dock 注册/挂接/共享超时/LUID 不一致时整类回退——代码沿用 Gate 4 的 stop_all 路径但未针对 Dock 单独注入）、未覆盖锁屏/RDP/DRM/TDR、未做独立复验。Gate 3/Gate 4 仍未关门，Gate 6/7/8 未开始。
- **环境说明**：`.oil-ui/gate5-config*`、夹具脚本、转 PNG/蒙版脚本都是本地测试物（被 `.gitignore` 忽略）；未改 `%APPDATA%\mini-card`，未重启/覆盖用户运行中的 release 实例；所有改动未 commit。
- **证据抓取后的排程微调**：上述 live 证据抓取完成后，又合入一处 `request_redraw` 排程修正（Dock 动画期保留 `tick_dock` 的显示帧 `next_draw`，仅在空闲 `next_draw` 距今 >60ms 时立即唤醒，避免新帧重画把动画排程重置为 `now` 形成自激循环）；该微调只经过编译（debug/release 0 warning）与 `liquid_host` 单测，未重新抓 live 图；复核悬停/滑移逐帧时应连同此项一起看。

## 5. 当前启用/回退方式

用户自己的 `settings.toml` 顶层：

```toml
[liquid_glass]
mode = "auto"          # 改回 "classic" 或删除本节 = 永久经典 WUC
recipe_version = 1
intensity = 1.0        # 安全范围 0.6–1.3
enabled_roles = ["card", "dock"]   # 只留 ["card"] = Dock 继续经典；只留 ["dock"] = 仅 Dock 液态
```

重启后九类受管桌面卡与 Dock 玻璃条走液态；`Panel`/`Menu`/独立通知卡仍为经典。Dock 完全下潜时自动撤销液态表面，回浮重新接入；任一注册/挂载/LUID/健康失败仍整类回退经典 WUC + 5s 退避。
