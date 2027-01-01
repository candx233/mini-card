# Gate 6 · 面板与菜单液态玻璃接入（第一轮记录）

> 日期：2026-12-31（Asia/Shanghai）
>
> 状态：**live 进程的通知/音频/网络/电量面板与 Dock 右键菜单已接入液态玻璃并在隔离 debug + 受控合成底上首通；壳进程托盘菜单接入代码已落地，规格单测 + 壳进程运行时/菜单桥接/渲染关闭的真实桌面冒烟（ignored）通过，但真实托盘图标入口/完整壳集成未实跑；Gate 6 尚未关门。** 默认配置仍是 `classic`，用户运行中的 release 实例 / `%APPDATA%` 配置未动，改动均未 commit。
> 关联：[生产实现方案 §10.6](../../plans/2026-12-28-liquid-glass-production-implementation.md)、[Gate 5 记录](../liquid-glass-gate5/README.md)、[执行路线图](../../plans/2026-12-26-execution-roadmap.md)。

## 1. 本轮改动

| 位置 | 内容 |
|---|---|
| `native/minicard-shell/src/liquid/runtime.rs` | `LiquidSurfaceSpec::offset_px` 与 `active_rect_px` 一样成为 `update_style` 可更新项（动态高度面板逐帧移动纹理贴底不重建纹理）；越界检查从「整张纹理」改为「实际活动矩形」——固定最大高度纹理允许在窗口上方超出屏幕/窗口，只要当前活动面板在屏内即可（纹理外区域采样 clamp-to-edge）；新增 `LiquidGlassRuntime::start_for_menus()`：不批量对本进程全部窗口设 WDA，仅在 `register()` 为新表面逐个设 WDA（供壳进程托盘菜单在不永久排除主窗的前提下使用）。 |
| `native/minicard-shell/src/gfx.rs` | `Gfx::set_liquid_bottom_anchored(true)`：固定最大高度纹理按「底边对齐窗口底边、宽度铺满窗口」在窗内 DIP 自动摆放；`Gfx::set_liquid_keep_on_resize(true)`：窗口原地 `resize()`（面板动态高度）时保留液态消费者/本地纹理/目标状态，不再把旧通道置回退。`detach_liquid`/`attach_liquid` 重置这些开关；普通卡片/Dock 仍保持「精确纹理尺寸、resize 即回退重挂」语义。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs` | Gate 6：`sync` 新增 `audio_panel` / `aux_panel` 参数与 `want_panel` / `want_menu` 角色；通知面板（整窗 360×460，`Panel / TextFirst`）与音频/网络/电量面板（固定最大高度纹理：音频 360 DIP、网络 360 DIP、电量 140 DIP；当前窗口高作为纹理底部 `active_rect_px`，`offset_px.y = cur_h_px − tex_h_px`，动态高度走 `update_style`）只在可见/开合动画中注册；`paint_pending` + 返回 `need_push` 让音频/网络/电量在液态新帧到达时下一拍立即重画；`LiveMenuLiquidHost` 通过 `minicard_menu::set_liquid_host` 在每个 Dock 右键菜单模态期间注册 `SurfaceRole::Menu` 表面、挂接/等待首帧/结束注销；dump 文件按表面类型拆分（`panel_notify_frame` / `panel_audio_frame` / `panel_network_frame` / `panel_battery_frame` / `menu_frame`）。 |
| `native/minicard-menu/src/lib.rs` | 新增 `MenuLiquidHost` / `MenuLiquidSession` / `MenuLiquidRequest` 与进程级 `set_liquid_host(Option<Arc<dyn MenuLiquidHost>>)` 桥接；`show_with_size` 建窗后调用桥接挂接液态纹理 → `ShowWindow` → 等首帧共享纹理（≤60ms；超时/回退保持经典底，模态循环里首帧稍后到达会补画一次）→ 关闭前 `finish()` 注销。未安装宿主/未启用角色时返回 `None`，菜单逐像素保持经典 WUC。 |
| `native/minicard-menu/src/paint.rs` | 菜单 `paint_sheet` 在 `g.liquid_frame_active()` 时跳过经典 62% 暗纱与 1px 描边（由 Menu 角色 surface shader 产出玻璃/水线）；hover 行底、禁用项 38% 降权、danger 红字、文字排版与命中完全不变。 |
| `native/minicard-cards/src/{audiopanel,netpanel,powerpanel}.rs` | `paint_inner` 在 `g.liquid_frame_active()` 时跳过经典 `pal.veil` 整底填充与最外层 1px `pal.border` 描边（未挂接/回退/首帧未就绪时仍走经典，逐像素不变）；内容（滑条、列表、滚动条、密码页、hover、电量条等）全部保持原 D2D 绘制。通知面板共用 `paint_card_chrome_with_scrim`，液态帧已自动跳过 veil/scrim/描边。 |
| `native/minicard-bin/src/live/runtime.rs` | `liquid_host.sync` 传入 `audio_panel` / `aux_panel`；返回值 `need_push` 为真时把本轮 `earliest` 设为 `now`，让面板下一拍立即补画液态帧。 |
| `native/minicard-bin/src/live/runtime/devhooks.rs` | 仅 dev-hooks：新增 `MC_DOCK_MENU="<x_dip>,<y_dip>[,<hold_ms>]"` 无人值守取证钩子——启动 1s 后派发一次 Dock 右键事件（窗内 DIP 命中点），hold_ms 后向菜单窗 `PostMessage(WM_KEYDOWN, VK_ESCAPE)` 自动收起；不移动真实鼠标。 |
| `src-tauri/src/tray_menu_native.rs` | 壳进程托盘菜单液态桥接：`prepare_for_config(&cfg)` 幂等启停 `LiquidGlassRuntime::start_for_menus()`（仅 `mode=auto`、版本匹配且 `enabled_roles` 含 `menu` 时保留运行时；改回 classic/去掉 menu 角色立即停线程释放 WGC）；`run_blocking` 每次右键前按当前配置准备，首次开启该角色的那次右键才创建运行时（不占默认/未用托盘场景）。托盘菜单沿用 `minicard_menu` 的同一桥接与绘制让位逻辑。 |
| `native/minicard-shell/src/liquid/tests.rs` | 新增 GPU golden `golden_panel_and_menu_gate6_variants_match_cpu_reference`（8 例：通知 360×460、音频/网络固定 340×360 底部活动矩形 Clear/Deep/DPR 1.25、电量 300×140 底部 108、Dock 菜单 208×108 / 140×76 / DPR 1.5）。 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs`（测试） | `liquid_host` 新增 3 项：通知面板规格、固定高度面板底边对齐/动态高度只走样式/resize 目标矩形/溢出兜底/150% DPI、菜单规格；`geometry_changed` 更新为「偏移不再触发重建」。 |
| `src-tauri/src/tray_menu_native.rs`（测试） | 新增托盘菜单液态规格单测（Menu / TextFirst / Balanced / 圆角 12 DIP / DPI 非法回退）。 |

开关节奏不变：`enabled_roles` 分别控制角色——`panel` = 四个面板，`menu` = live 的 Dock 右键菜单与壳进程托盘菜单；`["card", "dock", "panel", "menu"]` 才四类全开。`mode = "classic"` 或删除 `[liquid_glass]` 仍是整类经典回退。

## 2. 实跑方式与证据（受控合成底）

隔离 debug 实例（`MC_CONFIG_DIR=.oil-ui/gate6-config*`、`MC_LIVE_INSTANCE=gate6`、`target/debug/minicard-bin.exe --live --live-topmost --exit-after …`、`MC_LIQUID_DUMP_DIR`）在非产品合成色块夹具上运行；配置为 `dock.enabled=true`（16 项 + 音频/网络/电量/铃铛格）、`enabled_roles=["dock","panel","menu"]`（不启九卡以聚焦本轮角色）、Light/Clear 与 Dark/Deep 各一套。面板用既有 `MC_AUX_SCRIPT="…:notify-open; …:audio-open; …:aux-open:network|battery"` 打开；菜单用新增 `MC_DOCK_MENU=650,200,1000` 弹出并自动 Esc 收起。

证据图片只使用合成底夹具 client 区域内的安全裁切（与 Gate 4/5 同口径）。**网络页画面含本机真实 Wi-Fi 名称，未归档到仓库**；仅归档其统计，其余面板/菜单帧均归档。

| 证据 | 内容 |
|---|---|
| [`gate6_clear_montage.png`](gate6_clear_montage.png) / [`gate6_deep_montage.png`](gate6_deep_montage.png) | Clear（Light）与 Deep（Dark）总览：同一安全合成底裁切上按 1:1 像素贴放通知面板、音频面板、电量面板与 Dock 右键菜单呈现帧（网络页因隐私不放入图）。面板无经典白纱/描边，呈背景色相透底 + 柔焦 + 细亮边；文字/滑条/列表/图标清晰。 |
| [`panel_notify_clear_100pct.png`](panel_notify_clear_100pct.png) / [`panel_notify_deep_100pct.png`](panel_notify_deep_100pct.png) | 通知面板 360×460（1:1，合成底对应区域）：整张纹理 = 窗口，圆角 22 DIP、`Panel / TextFirst` 配方，内容走原通知卡绘制。 |
| [`panel_audio_clear_100pct.png`](panel_audio_clear_100pct.png) / [`panel_audio_deep_100pct.png`](panel_audio_deep_100pct.png) | 音频面板 340×326（窗口实际高 326；固定纹理为 340×360、活动矩形取底部 326 px、offset y = −34）：滑条、静音钮、设备列表、滚动条清晰，玻璃底随底图色相。 |
| [`panel_battery_clear_100pct.png`](panel_battery_clear_100pct.png) / [`panel_battery_deep_100pct.png`](panel_battery_deep_100pct.png) | 电量面板 300×108（固定纹理 300×140、活动矩形底部 108 px、offset y = −32）：`100% / 已充满` 与进度条清晰。 |
| [`menu_dock_clear_100pct.png`](menu_dock_clear_100pct.png) / [`menu_dock_deep_100pct.png`](menu_dock_deep_100pct.png) | Dock 右键菜单 140×108（`… DirectX 诊断` 条目菜单，3 项；`Menu / TextFirst / Balanced`，圆角 12 DIP）：液态玻璃底 + 亮水线，菜单项文字与 danger 红字清晰；点击 Esc 收起后表面注销（见下）。 |

**静置统计（受控合成底；stats_* 原文件同目录）**：

```text
# stats_panels_clear.txt（通知 1s → 音频 2.4s，9s；2 表面在册：音频 + Dock）
frames_arrived=235 / frames_changed=4 / surface_renders=9 / surfaces_registered=2
idle_frames_skipped=231 / frost_blur_passes=8 / style_updates=0 / interaction_updates=0
producer_timeouts=1 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500 / last_error=

# stats_panels_deep.txt（同序列，Dark/Deep）
129 / 2 / 5 / 2 / 127 / 4 / 0 / 0 / 0 / true / 0 / 16（末尾刚有桌面变化）/ 空

# stats_network_clear.txt / stats_network_deep.txt（仅打开网络页）
99 / 1 / 2 / 2 / 98 / 2 / 0 / 0 / 0 / true / 0 / 500 / 空
101 / 1 / 2 / 2 / 100 / 2 / 0 / 0 / 0 / true / 0 / 500 / 空

# stats_battery_clear.txt / stats_battery_deep.txt（仅打开电量页）
103 / 1 / 2 / 2 / 102 / 2 / 0 / 0 / 0 / true / 0 / 500 / 空
102 / 1 / 2 / 2 / 101 / 2 / 0 / 0 / 0 / true / 0 / 500 / 空

# stats_menu_clear.txt / stats_menu_deep.txt（MC_DOCK_MENU=650,200,1000；菜单约 1s 后 Esc 收起）
85 / 2 / 3 / 1 / 83 / 3 / 0 / 0 / 0 / true / 0 / 16 / 空
87 / 2 / 3 / 1 / 85 / 3 / 0 / 0 / 0 / true / 0 / 16 / 空
```

解读：各面板/菜单打开后均产出一张液态表面帧并落盘（`panel_notify_frame.bgra` 662400 B=360×460×4、`panel_audio_frame.bgra` 443360 B=340×326×4、`panel_battery_frame.bgra` 129600 B=300×108×4、`menu_frame.bgra` 60480 B=140×108×4）；网络页首开实际高 306（`panel_network_frame` 416160 B=340×306×4，未归档）。面板/菜单关闭后对应表面立即注销（`surfaces_registered` 降到仍开着的表面数）；`healthy=true / fallback_surfaces=0 / last_error 空`。`stats_panels_clear` 的 `producer_timeouts=1` 为面板动画期一次正常的非阻塞 busy 重试（0 回退）。菜单运行 `cur_interval_ms=16` 是 Esc 收起前刚落过新帧后的收尾值。

**角色关闭回退（未归档画面，仅统计）**：

- `stats_panel_role_off.txt`：`enabled_roles=["dock"]` 下用同一 `MC_AUX_SCRIPT` 打开通知/音频面板：`frames_arrived=157 / frames_changed=5 / surface_renders=5 / surfaces_registered=1 / idle_frames_skipped=152 / frost_blur_passes=5 / style_updates=0 / interaction_updates=0 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=16 / last_error=空`；dump 目录没有任何 `panel_*_frame`（面板保持经典 WUC，Dock 仍液态）。
- `stats_menu_role_off.txt`：`enabled_roles=["dock"]` 下 `MC_DOCK_MENU=650,200,1000`：`140 / 3 / 3 / 1 / 137 / 3 / 0 / 0 / producer_timeouts=105 / true / 0 / 500 / 空`；没有 `menu_frame.bgra`（菜单保持经典 WUC，打开正常、Esc 正常收起）。`producer_timeouts=105` 是模态菜单阻塞主循环期间 Dock 未被重画/消费产生的 busy 重试（非回退、非失败），菜单关闭后恢复。

## 3. 自动化验证

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **22 passed / 0 failed**（原样保持通过；Panel/Menu 配方与 active_rect 参考实现未改）。 |
| `cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1` | **7 passed / 0 failed**（真实 D3D11 硬件；新增 `golden_panel_and_menu_gate6_variants_match_cpu_reference` 8 例：`panel_notify_clear_text` 360×460、`panel_audio_fixed_clear_text` 340×360 active `[0,60,340,360]`、`panel_network_fixed_deep_photo` active `[0,42,340,360]`、`panel_network_fixed_clear_dpr125` active `[0,75,425,450]`、`panel_battery_fixed_clear_green` active `[0,32,300,140]`、`menu_dock_clear_text_208x108`、`menu_dock_deep_text_140x76`、`menu_dock_clear_text_dpr150`；全部内部/边缘 maxRGB ≤1、alphaMax ≤1、超差 0/0；原 6 项保持通过）。 |
| `cargo test -p minicard-bin --locked liquid_host` | **8 passed / 0 failed**（原 5 项 + 新增 Gate 6 三项：通知面板规格/固定高度面板底边对齐与样式更新/菜单规格；`geometry_changed` 测试更新为 offset 不再触发重建）。 |
| `cargo test -p minicard-menu --locked` | **13 passed / 0 failed / 1 ignored**（既有菜单几何/取色/尺寸测试；忽略项为需要真实桌面会话的冒烟测试）。 |
| `cargo test -p minicard-cards --locked` | **219 passed / 0 failed / 2 ignored**（Dock/面板绘制回归；跳过 veil/描边只在 `liquid_frame_active()` 为真时生效）。 |
| `cargo test -p mini-card --locked tray_menu_native` | **8 passed / 0 failed / 1 ignored**（原 7 项 + 新增托盘菜单液态规格单测）。 |
| `cargo test -p mini-card --locked tray_menu_native::tests::smoke_tray_liquid_menu_registers_renders_and_disables -- --ignored --nocapture` | **1 passed**（真实桌面冒烟：壳进程 `LiquidGlassRuntime::start_for_menus()` 启动 → 168×76 菜单经 `MenuLiquidHost` 注册并渲染液态 ≥1 帧 → Esc 关闭后 `surfaces_registered=0`、`healthy=true`、`fallback_surfaces=0` → 改 classic 后运行时线程退出；测试进程与用户运行中的 live 进程并存，未触碰用户配置/窗口）。 |
| `cargo check --release -p minicard-shell -p minicard-bin --locked` | **通过，0 warning**。 |
| `cargo check -p minicard-bin --features dev-hooks --locked` | **通过**。 |
| `cargo check -p mini-card --locked` | **通过，0 warning**。 |

未重跑全量 `cargo xtask test`（参考 Gate 4/5 记录，测试桌面仍有既有环境探针阻塞：`minicard-bin` 可见 explorer 窗口集合 / AUMID 图标缓存 `os error 183`、`minicard-core` 回收站图标提取）。本轮不宣称 `cargo xtask test` 全绿。

## 4. 尚未完成 / Gate 6 未关门项

- **真实桌面观感与可读性**：证据底仍是合成色块 + 受控窗口；真实壁纸/照片/文档/视频、深色动态背景上的面板/菜单观感、对比度与最小字清晰度未实拍测量；面板/菜单沿用 Gate 1 的 `Panel`/`Menu` 配方（Clear：Panel 吸收 0.19 / σ11 / Menu 吸收 0.20 / σ9；Deep 对应档），未针对真实桌面重新调参。
- **动态高度逐帧实拍**：固定最大高度纹理 + 底部活动矩形 + `Gfx` resize 保留消费者已由单测/GPU golden 覆盖，live 也验证了网络页 306 px / 音频 326 px / 电量 108 px 在 340×360、300×140 纹理上的正确落位；但**网络页列表 ↔ 密码页 240ms 高度补间、网络数据行数变化补间**的逐帧视觉序列未抓取（本轮网络页只有列表态、未触发分页，以免动真实 Wi-Fi 状态）。
- **真实鼠标/输入交互**：面板打开与菜单弹出用 dev-hooks（`MC_AUX_SCRIPT` / `MC_DOCK_MENU`）触发；真实鼠标 hover/点击/拖拽滑条/滚动滚轮/密码页输入法/失焦收起/四个弹层锚点逐帧实拍未做。面板不驱动液态指针高光（与卡片一致；Dock 保留）。
- **菜单边界**：Disabled 项（如空回收站「清空回收站」/ URL 项「打开所在文件夹」）的降权在 `paint_sheet` 中未改、但未单独截帧；多级/超长文案菜单、屏幕边缘夹紧、菜单期间背景变化/快速连开未逐项实拍。
- **托盘菜单**：壳进程独立按需运行时 + 桥接代码已落地；规格单测、`cargo check -p mini-card` 与 ignored 冒烟测试（壳进程运行时 + `MenuLiquidHost` + 168×76 菜单渲染/关闭注销/classic 释放，且在用户运行中的 live 进程并存时通过）已过。但**真实托盘图标右键入口与完整壳进程集成未实跑**（用户运行中的 release 壳占单实例，隔离壳需另起实例机制）：首次启用 `menu` 角色那次右键的运行时创建耗时（未预热，可能有可见延迟）、常驻后空闲 WGC/GPU 占用、`start_for_menus` 不批量 WDA 时托盘菜单是否完全不自采样且不影响 live 对主窗口的捕获、热改配置后壳运行时直到下次右键才停等均未实测。若实测有问题可先让 `enabled_roles` 不写 `menu`（Dock 菜单也会一起回退经典）或另行隔离 `menu`。
- **几何/DPI/多屏**：live 实拍仅 100%（1920×1080 主屏、DPR 1.0）；面板/菜单 DPI 1.25/1.5 仅 GPU golden 与纯函数单测。副屏菜单因运行时只采集主屏会 `fallback` 回经典（逻辑已由越界检查覆盖，未实拍）；面板跨屏/混合 DPI 未测。
- **性能/失败注入/soak**：面板/菜单打开动画期间帧时间与 GPU pass p95、30s 静置预算、30 分钟 soak、失败注入（WGC 失败/设备丢失/共享 busy/注册失败时面板与菜单各自回退经典）与 release 运行时实拍未做；Gate 3/4/5 其余收尾项仍未清零。
- **Gate 7 主界面玻璃预览 / Gate 8 收口发布**：未开始。
- **环境**：`.oil-ui/gate6-*` 配置、脚本与转图脚本均为本地测试物（被 `.gitignore` 忽略）；未改 `%APPDATA%\mini-card`，未重启/覆盖用户运行中的 release 实例；所有改动未 commit。

## 5. 当前启用/回退方式

用户自己的 `settings.toml` 顶层：

```toml
[liquid_glass]
mode = "auto"          # 改回 "classic" 或删除本节 = 永久经典 WUC
recipe_version = 1
intensity = 1.0        # 安全范围 0.6–1.3
enabled_roles = ["card", "dock", "panel", "menu"]
# 只留 ["card","dock","panel"] = 菜单继续经典；只留 ["card","dock"] = 面板与菜单都经典
```

重启后九类受管桌面卡、Dock、通知/音频/网络/电量面板、Dock 右键菜单与壳托盘菜单走液态（壳托盘路径见 §4：桥接冒烟通过，真实托盘入口/完整壳集成未实跑）；`mode=classic` 或对应角色未列即整类回退经典 WUC。任何注册/挂载/LUID/健康失败仍整类回退 + 5s 退避。
