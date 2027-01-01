# Gate 7 · 主界面玻璃预览（第一轮接入记录）

> 日期：2027-01-01（Asia/Shanghai）
>
> 状态：**Gate 7 主界面预览第一轮已完成并通过隔离 debug 壳实证**：主窗仍是实色面板 + 原排版（不改成透明整窗），`Desk` 页卡堆可见卡与 `Dock` 页预览条经壳进程 `LiquidGlassRuntime` 同源渲染液态并在主窗内铺底；`enabled_roles` 新增 `preview` 灰度角色，未启用/回退/首次出帧前仍走原经典 WUC 预览路径。**真实壁纸/视频下观感、指针逐帧视觉、DPI/多屏、30 分钟 soak、独立复验仍未完成；Gate 8 见 `../liquid-glass-gate8/README.md`；默认配置仍 `classic`，改动未 commit，用户 release 实例/`%APPDATA%` 未动。**

## 1. 本轮改动

| 位置 | 内容 |
|---|---|
| `native/minicard-core/src/liquid_glass.rs` | `SurfaceRole` 新增 `Preview`（serde `"preview"`，`ALL` 5 项）；`default_policy = TextFirst`；`base_recipe` 与 `Card` 共用同一 Clear/Deep 配方（不另造光学参数）；新增测试断言 Preview 配方与 Card 逐字段相等。 |
| `native/minicard-shell/src/gfx.rs` | 多预览消费者：`bind_preview_liquid(key, channel)` / `unbind_preview_liquid(key)` / `clear_preview_liquids()` / `preview_liquid_keys()` / `draw_preview_liquid(key, dst)`；抽出 `open_liquid_consumer` 与 `pump_liquid_consumer`（base 与预览共用同一套 keyed mutex / 回退 / 5s 重建标志逻辑）。`draw_preview_liquid` 在当前 D2D clip/transform 内绘制同源纹理，成功时置 `liquid_frame_active()=true`（`card_chrome` / Dock `paint_inner` 自动跳过经典 veil/描边），失败/回退/无帧返回 false（对应预览保持经典路径）。 |
| `native/minicard-mainui/src/preview.rs` | 定义预览槽位 key：`liquid_key_card(index)`（卡堆下标）/ `LIQUID_KEY_DOCK`；`paint_card` 新增 `liquid_key` 参数，在卡片自身圆角 clip + 缩放变换内先铺液态底；新增 key 唯一性测试。 |
| `native/minicard-mainui/src/desk/desktop.rs` | 卡堆每张可见滑动卡片调用 `preview::paint_card(..., Some(liquid_key_card(i)))`；未绑定/回退时逐卡保持经典。 |
| `native/minicard-mainui/src/dock.rs` | Dock 页预览条在 `set_anim_transform` 后用 `draw_preview_liquid(LIQUID_KEY_DOCK, lay.geo.bar)` 铺同源 Dock 液态底；`paint_inner` 自动跳过经典 veil/描边。 |
| `src-tauri/src/native_main/preview_liquid.rs`（新增） | 主界面预览表面宿主：`Desk` 页按卡堆当前可见卡片（最多 3 张，含滑入滑出/460ms 切换动画位置）生成 `SurfaceRole::Preview`（按卡种 `CardDensity` 分档）期望表面；`Dock` 页按 `dock::preview_layout` 的预览条矩形生成 `SurfaceRole::Dock` 表面（随滚动/页移 `dy` 与设置尺寸/放大/状态格变化）。只做样式/偏移变化走 `update_style`（不重建纹理），纹理尺寸变化才重建通道；指针在预览卡/条内移动经 `set_interaction` 更新湿润光斑/高光（指针坐标按纹理 px）；40ms 预览 timer 只在运行时 serial/fallback 更新或重试到点才重画主窗（静置不重绘）；主窗隐藏/销毁/离开预览页/关闭 `preview` 角色时清表面、释运行时、恢复主窗 WDA。 |
| `src-tauri/src/tray_menu_native.rs` | 壳进程运行时状态扩为 `ShellRuntimeScope::{MenuOnly, PreviewAll}`：`PreviewAll` 用 `LiquidGlassRuntime::start()`（批量 WDA 排除本进程可见顶层窗，防主窗/预览自采样）；`MenuOnly` 仍用 `start_for_menus()`（Gate 6 行为不变）。`preview_runtime_acquire/release`、5s 失败退避、不健康重建；菜单模态会话计数期间不切换作用域，菜单关完再切；停止 `PreviewAll` 后 `SetWindowDisplayAffinity(主窗, WDA_NONE)` 恢复主窗可捕获。 |
| `src-tauri/src/native_main.rs` / `paint.rs` / `wndproc.rs` | 新增 `preview_liquid` 字段、`PREVIEW_TIMER`（40ms）生命周期、`preview_liquid_sync` 在 `gfx.begin()` 前调用；`WM_MOUSEMOVE`/`WM_MOUSELEAVE` 同步指针交互；`WM_MOVE` 移动时同步 offset；`WM_CLOSE` 隐藏与 `WM_DESTROY` 释放预览运行时并停 timer。 |

配置：`settings.toml` 顶层 `[liquid_glass] enabled_roles = ["preview"]`（或全角色全开）才启用主界面预览。`mode = "classic"` / 删除节 / 未列 `preview` 时完全不启动壳进程预览运行时，主界面与旧版逐像素一致。

## 2. 隔离 debug 壳实证（`MC_ALLOW_MULTI=1` + 隔离 `MC_CONFIG_DIR`）

测试配置 `.oil-ui/gate7-config`：`mode="auto"`、`enabled_roles=["preview"]`、`update_auto=false`、卡片/Dock 桌面态禁用（只跑主界面预览，不启动 live 桌面表面）。运行 `target/debug/mini-card.exe`（5s 自动正常退出，`MC_SHELL_EXIT_AFTER_MS`）；`MC_LIQUID_DUMP_DIR` 收集运行时统计，`MC_MAINUI_DUMP_SEQ` 收集主窗逐帧 BGRA。

### 2.1 Desk 页卡堆

> 图像证据使用非产品合成底夹具放在主窗后方（`docs/evidence/liquid-glass-gate4/synthetic_backdrop.png`，无真实桌面/私有画面入库）；另在真实桌面会话复跑 2 次验证同样出帧（`stats_desk.txt` / `events_desk.log`：`surface_renders=34 / 2`，均 `healthy=true/fallback=0`，仅统计入库）。

- 合成底事件见 `events_desk_synthetic.log`：`preview liquid: 新运行时接入，期望 2 个预览表面`（选中卡 Performance + 下方邻卡 Disks）；native log `壳进程液态运行时：PreviewAll 启动完成`；退出时线程正常回收。
- 合成底统计见 `stats_desk_synthetic.txt`（退出前快照）：`frames_arrived=12 / frames_changed=1 / surface_renders=2 / frost_blur_passes=1 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500 / last_error=`；`surfaces_registered=0` 是退出时宿主已清空表面后的终值（运行中主日志显示 2 个预览表面在册）。
- 主窗帧对比（992×672，1:1，非产品合成底）：
  - [`desk_classic_first_frame.png`](desk_classic_first_frame.png)：首帧（运行时尚未产出首帧，`draw_preview_liquid` 返回 false）→ 卡片走原经典 WUC 透底 + 白纱路径。
  - [`desk_liquid_frame.png`](desk_liquid_frame.png)：运行时首帧到达后 → 两张可见卡均显示同源液态玻璃底（圆角/边缘亮线/透底，颜色随背后合成底蓝/绿区继承，前景文字与排版不变）。
  - [`surface_shared_perf_card_336x168.png`](surface_shared_perf_card_336x168.png)：运行时产出的 Performance 预览卡纯液态纹理（336×168 = 240×120×1.4 DIP），带圆角 alpha，内容层不参与折射。

### 2.2 Dock 页预览条

- `MC_MAINUI_PAGE=dock` 启动（合成底主窗帧 + 统计 `stats_dock_synthetic.txt` / `events_dock_synthetic.log`）：`preview liquid: 新运行时接入，期望 1 个预览表面`；`frames_arrived=13 / frames_changed=1 / surface_renders=1 / frost_blur_passes=1 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500`；真实桌面复跑 `stats_dock.txt` 为 `surface_renders=31 / frost_blur_passes=31 / healthy=true / fallback=0`（仅统计）。
- [`dock_classic_first_frame.png`](dock_classic_first_frame.png) 首帧未铺液态（经典路径）；[`dock_liquid_frame.png`](dock_liquid_frame.png) 运行时首帧后预览条显示同源 Dock 液态条（图标/状态格/分隔线等 D2D 前景清晰，条底玻璃随背后合成底色相透出）。
- 预览条几何随 Dock 页滚动（`outer_dy`）、页面切换 6px 补间与设置滑杆（图标大小/放大/状态格开关）走宿主 `update_style` 更新 offset/配方，不重建纹理。

### 2.3 指针交互

- 用 `PostMessage(WM_MOUSEMOVE)` 在主窗预览卡内依次投递 5 个点（真实桌面会话，仅统计入库 `stats_pointer.txt` / `events_pointer.log`）：`interaction_updates=10`、`surface_renders=53`、`healthy=true/fallback=0`（每次移动更新指针坐标/on，runtime 重渲表面；主窗由 40ms timer 发现 serial 更新后补画）。证明预览区指针移动走真实 `set_interaction` 通道驱动同一套高光/湿润光斑。按下/拖拽状态未接入（`press=0`，属后续微调）。

### 2.4 关闭角色回退

- 隔离配置 `enabled_roles=["card"]`（不含 `preview`）+ 卡片/Dock 禁用：主窗正常绘制（`seq/f000,f001` 为原经典帧），主日志无 `preview liquid` 行、dump 目录无 `stats.txt`/`capture_frame`/`surface_shared_frame`（未启动预览运行时）。原经典预览路径无改动。

## 3. 自动化验证

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **22 passed**（含新增 Preview 配方 == Card 断言；`SurfaceRole::ALL` 5 项全组合 validity 通过） |
| `cargo test -p minicard-mainui --locked liquid_preview_keys` | **1 passed**（key 唯一且与 Dock key 不冲突） |
| `cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1` | **7 passed / 1 ignored**（Gate 2–6 GPU golden 原样通过） |
| `cargo test -p minicard-bin --locked liquid_host` | **8 passed**（Gate 4–6 规格不回归） |
| `cargo test -p mini-card --locked tray_menu_native` | **8 passed / 1 ignored**（Gate 6 托盘菜单规格不回归） |
| `cargo check --release -p minicard-shell -p minicard-bin -p mini-card --locked` | **通过，0 warning** |
| `cargo check -p mini-card --locked` | **通过** |

## 4. 已知边界 / 未完成（Gate 7 未完全关门项）

- **WDA 全局性**：预览运行时 `start()` 会对主窗设 `WDA_EXCLUDEFROMCAPTURE`（防主窗自采样）；WDA 是窗口级系统属性，预览开启且主窗可见期间，live 进程的 WGC 也看不到主窗（若主窗恰好挡在桌面卡后面，卡片背景会透出壁纸而非主窗）。预览关闭/主窗隐藏/离开 Desk/Dock 页时立即停运行时并恢复 `WDA_NONE`。这是当前单运行时架构的边界，需在最终验收中确认可接受或后续评估分区遮罩。
- **真实壁纸/照片/动态视频、深/浅主题实际观感**与**预览指针逐帧视觉**未做人工评审（按用户指示视觉最后统一调整）。
- **DPI/多屏**、**窗口拖动/缩放/跨屏**、**页面切换/滚动动画逐帧**、**30 分钟 soak**、**非 dev release 像素实拍**（`mini-card` release 隔离编译/字符串审计已通过；因用户运行中的 release 壳占单实例锁且 release 无 `MC_ALLOW_MULTI`，未另起 release 壳实跑）、**独立复验**未做。预览 timer 已做自适应节拍（活跃 40ms / 静置 1.5s 后 500ms，≤2 次/s 唤醒）。
- 预览只覆盖 Desk 卡堆与 Dock 预览条（不含外观页标题/滑杆等自身控件；主界面实色面板按方案不变）；未实现预览指针 `press` 态。
- 帧 dump 只归档 `surface_shared_frame_0`（运行时按 hwnd 去重，同主窗的第二个预览表面不重复落盘）；`stats_desk/dock` 的 `surfaces_registered=0` 是退出清空后的终值，数量以 `events_*.log` 为准。
