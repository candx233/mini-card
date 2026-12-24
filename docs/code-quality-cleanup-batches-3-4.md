# MiniCard 代码质量清理总结（Batch 3–4）

> 完成日期：2026-12-24
>
> 实施范围：`docs/plans/2026-12-20-code-quality-audit.md` 的 Batch 3（去重与边界）与 Batch 4（拆巨模块）
>
> 代码提交：`4f653ce refactor(quality): complete code-quality cleanup batches 3-4`（138 个文件变更）

## 一、收尾状态

- 本轮优化已收尾：第二轮深化、独立复验、问题修复和最终提交全部完成。
- 工作树干净，未 push、未打 tag、未修改版本号。
- 现有安装和发布产物未触动：`.release/0.1.7` 的封存文件与校验哈希全部保持原样，未重建或覆盖任何 release 可执行文件。
- 玻璃体感方案 `docs/plans/2026-12-19-glass-feel-calibration.md` 未修改；未提前实现新公式或 30/30；`glass_thickness/glass_blur` 旧语义、默认值 45/5 及三处持久化入口保持兼容。
- 本次提交只更新源码；现有已安装版本和 release 包不会被自动替换。

## 二、主要改动

### 1. 绘制与通知：公共能力收敛，去掉重复实现

- 十张卡的外框、描边、圆角与背景统一到共享卡片 chrome；文字单行绘制、`with_alpha`、矩形绘制与命中判断等通用能力集中到 draw/core 公共层。
- 通知卡拆分为 token、模型、布局、绘制、命中、动画、测试与分组测试模块；`model::plan_groups` 作为唯一分组与配额模型，名义高度、视图和动画都消费同一份结果，不再各算一套。
- `minicard-ui` 裁掉 `Scroll`、`Focus`、`Rect::inset`、`HitTable::hits` 及对应测试等零调用 API。

### 2. Dock：外壳与 native 共用同一套后端

- 新增 `native/minicard-core/src/dock_backend.rs`：`win_path`、`is_url`、`normalize_path`、`same_app`、`item_running`、`match_key`、`.lnk` 解析与进程内缓存统一一份，外壳、native 与已安装应用扫描共同调用。
- `native/minicard-core/src/icon_cache.rs` 成为普通文件与快捷方式的唯一共享提取器：
  - 普通文件、默认 `.lnk` 优先走 `PrivateExtractIconsW` 取 256 档；
  - 文件夹、`.url`、普通文档、自定义图标或带参数（含 UWP）的快捷方式回退到 `SHGetFileInfoW + SHGetImageList` 三档择优；
  - 两个进程使用同一缓存键、同一新鲜度与尺寸/字节门槛、同一原子 PNG 落盘；
  - shell 图像列表调用与回收站图标提取共用进程级互斥锁，避免并行提取时互相干扰。
- `.lnk` 缓存只记录成功结果并按文件 mtime 失效；默认快捷方式还会检查目标 exe 是否更新；COM 初始化使用成对 guard，只有本次成功初始化的引用计数才 `CoUninitialize`。
- PNG 缓存校验要求合法签名、非零宽高及完整 `IEND` 结尾，拒绝截断、尾随垃圾和伪造头部的缓存文件。

### 3. live：拆分巨模块，统一弹层公共生命周期

- `native/minicard-bin/src/live.rs` 从约 1.17 万行拆成 25 个左右职责明确的模块。
- 新增 `live/runtime_state.rs`：`DockTasks`（9 个 static）、`TickerPollState`（2 个）、`DisplayDebounce`、`FlushDedupe` 共 13 个模块/函数级 static 收进 `LiveRuntime`；点击/扫描线程继续共享 `Arc<DockTasks>`，线程语义对应不变。
- `live/runtime.rs` 从约 3,441 行降至约 1,458 行；启动初始化、Dock tick、Dock 事件处理、dev-hooks 分别拆入 `live/runtime/setup.rs`、`dock_tick.rs`、`dock_events.rs`、`devhooks.rs`。
- 新增 `live/overlay_host.rs`：统一音频、网络、电量与通知弹层的建窗、材质传递、旧表面 detach/销毁、原地 resize、跟随搬窗、弹入/雾度动画公共步骤；各业务状态机保留独立，不强行合并。
- 修复 `create_overlay_window` 在 Gfx 创建失败时留下孤儿 HWND 的路径；新增真实隐藏窗测试，实际执行建窗 → 原地改尺寸 → 搬窗 → 退役并断言窗口状态。
- Gfx 重建统一接收当前背板材质 `BackdropMaterial{mode, sigma_dip}`，避免换高度/换 DPI 时漏设 σ 或继承旧 mode。

### 4. mainui 与 shell/native_main：拆分与声明式持久化

- mainui：
  - `desk.rs` 拆成门面、`desk/pages.rs`（整窗路由/滚动）与 `desk/desktop.rs`（桌面页绘制/几何），保留原有 `desk::*` 公共路径和绘制顺序；
  - 新增 `state/nav.rs`、`state/weather.rs`、`state/pending.rs`、`widgets.rs` 等逻辑模块；
  - `state/persist.rs` 用单一声明式 `PERSIST_FIELDS` 表（28 条）统一驱动 `apply_to_config`、`apply_diff_to_config`、`persisted_diff`，并用冻结旧实现 oracle 覆盖逐字段、边界、组合与选中态门控等价测试；
  - 删除零调用公共 helper：`secondary_ink`、`row_pitch`、`draw_file_cover`。
- shell/native 主程序：`native_main.rs` 拆入 `native_main/{apps,edit_ime,input,paint,persist,preview,update_ui,weather_ui,wndproc,tests}.rs`，删除 hide/show/refresh 等旧消息与包装路径；`update/icons` 增强测试。
- core：`sysstatus.rs` 拆为 9 个子模块，`store.rs` 拆为 16 个子模块；删除若干零调用 API。
- draw：删除零调用的文字加载/测量接口 `new/format/leading/layout/family_pcwstr`，`new_weights` 收为 `#[cfg(test)]`；单行文字统一到共享 `draw_single_line*`。

### 5. 死代码、旧探针与依赖特性清理

- 清理卡片只写字段、转发挥手、恒等偏移等：如 `perf` 的 `k/r/bar_w/row_geom`、`todo` 的 `row_radius/ck_stroke`、`calendar.nav_r`、`dock.Geo.ease`、net 恒零 `arrow_shift`、`glyphs::snap_boundary`、`notify::Motion::is_expanded`、`core::Dock::bell_center_x`、`netpanel::Ui.editing` 等。
- 删除 5 个会接触真实播放器的历史研究示例探针：`dock_probe`、`smtc_dump_probe`、`smtc_pos_probe`、`smtc_probe`、`smtc_thumb_probe`；同步更新相关注释。
- `src-tauri/Cargo.toml` 的 `image` 特性从 `png/ico/jpeg/bmp` 收为仅 `png`；`Cargo.lock` 只移除不再需要的 `zune-core`、`zune-jpeg`，未升级其他依赖版本。
- Windows 保留设备名问题：拆分出的 `aux.rs` 无法被 Git 正常收录，仅重命名为 `native/minicard-bin/src/live/aux_panel.rs` 并同步模块引用，行为不变。

## 三、最终验收

| 验收项 | 结果 |
|---|---|
| `cargo xtask check` | exit 0；全 workspace 全 targets，0 warning / 0 error |
| `cargo xtask test` | exit 0；0 failed / 12 ignored；实际顶层 **777 passed** |
| `cargo test -p minicard-core --features legacy_config --test legacy_config_feature_hot_reload --locked` | 1 passed |
| 隔离目录 `cargo check -p minicard-bin --release --locked` | 通过，0 warning |
| core 默认并行压力测试 | 连续 8/8 全绿，每次 117 passed / 4 ignored |
| 静态离屏探针 | clock、disks、music、net、todo、weather、pomo、calendar、notify、dock、menu 共 **11/11 与基线逐字节一致** |
| `notify-live` 探针 | 读取真实通知中心动态数据，图片随通知与相对时间变化，不作静态字节判等 |
| music 像素稳定性 | 当前版与 HEAD 旧版各跑 20 次，双方均 20/20 与基线一致；独立验收曾偶发 2/15 次在标题右缘出现 2 像素抗锯齿差异，属探针偶发噪声 |
| 独立验收 | 两轮只读验收完成；所有发现均已修复并复验关闭 |
| 约束核对 | `.release/0.1.7` 五份封存 SHA-256 全部匹配；tag 与旧提交未变；本次仅增加代码提交 `4f653ce` |

### 分目标测试计数

| 目标 | passed | ignored | failed |
|---|---:|---:|---:|
| `mini-card`（src-tauri） | 69 | 1 | 0 |
| `minicard-bin` | 111 | 1 | 0 |
| `minicard-cards` | 219 | 2 | 0 |
| `minicard-core` lib | 117 | 4 | 0 |
| core 集成测试合计（config_cross_process、legacy 热重载、p0_split_acceptance 等） | 5 | 0 | 0 |
| `minicard-draw` | 119 | 3 | 0 |
| `minicard-mainui` | 112 | 0 | 0 |
| `minicard-menu` | 13 | 1 | 0 |
| `minicard-shell` | 8 | 0 | 0 |
| `minicard-ui` | 2 | 0 | 0 |
| `xtask` | 2 | 0 | 0 |
| **实际顶层合计** | **777** | **12** | **0** |

> 说明：`xtask test` 原始日志中会出现 779 行 passed，其中两行是 `config_cross_process` 子进程回显的重复输出，不是新增测试目标。

## 四、独立验收发现并已修复的问题

独立验收不是走形式，实际发现并阻断了以下问题：

1. **Dock 通用图标能力回归**：初版统一到 `PrivateExtractIconsW` 后，文件夹、普通文档、`.url`、自定义图标快捷方式在壳侧失去图标。已改为共享提取器内“私有 256 提取 + shell 三档回退”的策略，并补充真实文件夹、`win.ini`、自定义图标 `.lnk` 测试，断言自定义图标与目标 exe 默认图标像素不同。
2. **shell 图像列表并发冲突**：新增 shell 回退与既有回收站图标提取在并行测试中相互干扰，出现 `SHGetFileInfoW` 失败甚至访问冲突。已用同一进程级互斥锁覆盖两条路径，修复后默认并行 core 测试 8/8 稳定通过。
3. **快捷方式缓存陈旧**：`.lnk` 缓存原会永久保存失败结果、忽略目标更新。已改为只缓存成功结果、按快捷方式 mtime 重解析、默认快捷方式同时检查目标 exe 新鲜度。
4. **COM/GDI 与缓存校验**：COM 初始化改为配对 guard；PNG 缓存新增签名、IHDR、非零宽高和 IEND 校验，并补充伪造头/截断/尾随垃圾反例测试。
5. **overlay 孤儿窗口**：Gfx 创建失败时原会遗留刚创建的隐藏 HWND，现失败分支先销毁窗口；正常路径补真实隐藏窗测试。
6. **验收证据补强**：核心持久化逐字段 oracle、通知分组模型恒等、Gfx 背板 σ/Dark 断言、真实窗口 overlay host、Dock 真实图标提取等均补齐自动化测试。

## 五、有意保留的边界（后续可选）

### 1. 主循环仍偏大

`live/runtime.rs` 的 `run()` 仍有约 1,458 行，部分窗口回调/消息交互状态仍在模块级 static。当前已完成高收益的局部机械抽取与 13 个 static 迁移，但未做全量上下文对象化；继续拆需要改写消息循环与所有权，风险和收益不如本轮明确，因此作为后续可选深化。

### 2. `MainState` 仍保持扁平字段

未拆成 persisted/derived/ui/modal 子结构。原因：壳侧约 160 处直接访问这些字段，且玻璃体感方案下一步会调整玻璃相关字段的接线；在方案落地前硬拆既扩大壳侧改动，也容易与玻璃方案冲突。当前通过单一 `PERSIST_FIELDS` 表与等价测试保证行为一致，属于按硬约束有意暂缓。

### 3. 未做真实桌面与发布级手工验收

未在真实桌面上运行新版 `--live` 完成鼠标交互、拖拽、多屏 DPI、overlay 开合动画观感、真实通知点击、安装更新全流程验收；未重建 release、未做字节钩子扫描或更新 E2E。自动化测试真实执行了隐藏窗口和离屏探针，但不能替代人工桌面验收和正式发布验证。

### 4. 既有格式债与探针噪声

- 仓库老文件本来就有格式债，本次只保证新拆分文件通过 `rustfmt`、`git diff --check` 通过，未做全仓格式化。
- 离屏 music 探针在独立验收中曾偶发标题右缘 2 像素抗锯齿抖动；HEAD 旧版与当前版各 20 次 A/B 均稳定一致。若以后把该图设为严格逐字节门禁，需要单独记录或容忍此现象。
- 玻璃新公式/30/30 按约定未提前实现，不在此次清理范围内。

## 六、结论

本次 Batch 3–4 清理的主目标已完成并通过两轮独立验收：重复能力已收敛到共享边界，巨模块已拆出清晰职责，死代码与旧工具已清理，关键行为、玻璃前置约束、发布封存产物均守住。剩余项属于有意暂缓的结构深化与真实环境发布验证，不阻塞本次代码质量优化收尾。
