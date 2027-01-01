# Mini Card 文档索引

这里只做分类导航；每份文档是各自内容的唯一正文，避免多处重复维护。历史发布/归档材料只作当时的记录，最新状态以 git 为准。

## 现行规范

- [主界面字体与间距排版规则（canonical v4）](typography-system.md) — 主窗字体角色、间距、对齐、禁止项与验收的现行规则。
- [玻璃体感刻度调整验收记录（2026-12-25）](glass-feel-calibration-acceptance.md) — 白纱淡霜起步、模糊指数刻度的实现落点、自动化门禁、隔离实例 WUC 实拍测量与未取证边界。

## 开发与构建

- [开发与构建说明](development.md) — 前置条件、workspace/产物布局、`cargo xtask` 命令表、debug/release 开发循环、native 新鲜度失败、`legacy_config`、`dev-hooks` 边界与 `src-tauri/` 更名评估。
- 用户首页与项目说明：[根 README](../README.md)；发版工具用法：[tools/verify/README.md](../tools/verify/README.md)。

## 缺陷记录

- [Mini Card Bug 记录](bugs.md) — 集中记录用户反馈/已复现的缺陷；修完并验证后打勾并划掉，保留根因、修复落点与验证摘要。

## 当前执行路线

- [Mini Card 执行路线图（2026-12-26）](plans/2026-12-26-execution-roadmap.md) — **已确认；2026-12-29 回填：阶段 0、1 已收口；阶段 2「液态玻璃生产实现」已开工：Gate 0 捕获/共享纹理台架实测 GO（有条件）、Gate 1 `minicard-core::liquid_glass` 纯数学与配方、Gate 2 独立 HLSL + goldens 与 CPU 参考逐像素对齐（≤1 码值）已通过；Gate 3 运行时 + weather 卡首通完成，独立验收发现的阻塞/应修问题已修复，热切换复验通过。2026-12-31 续做：Gate 4 第一轮——九类受管桌面卡接入（共享一次采集/霜化、密度分档、整卡空态修复、Gfx 重建重挂）、用户要求「鼠标悬停不加高光」落地、合成底 Light/Clear 与 Dark/Deep 九卡实拍 + GPU golden；随后 Gate 5 第一轮——Dock 以 `SurfaceRole::Dock`（IconFirst）接入同一运行时（固定最大条宽纹理 + 活动条矩形、`Gfx` 只铺玻璃条、指针/按住/拖拽高光、同 σ 分组霜化、完全下潜撤销表面），受控合成底 10 表面 Clear/Deep + 悬停/拖拽实拍与 GPU golden；Gate 6 第一轮——live 通知/音频/网络/电量面板（`SurfaceRole::Panel`，固定最大高度纹理 + 底部活动矩形 + `Gfx` resize 保留消费者）与 Dock 右键菜单（`SurfaceRole::Menu`，`minicard_menu` 桥接）接入，受控合成底 Clear/Deep 实拍与 GPU golden 8 例；壳托盘菜单桥接代码落地，规格单测 + ignored 冒烟通过，真实托盘入口/完整壳集成未实跑。Gate 4、Gate 5、Gate 6 均尚未关门，Gate 3 其余收尾项与 Gate 7–8 未完成。**

## 已实施定稿方案

- [玻璃体感刻度调整方案：白纱淡霜起步、模糊低端细化（2026-12-19）](plans/2026-12-19-glass-feel-calibration.md) — **已实施，核心刻度/迁移/门禁与隔离实拍验收通过（2026-12-25）**，保留原定稿正文作实施依据；落地、实测与未实拍边界见[验收记录](glass-feel-calibration-acceptance.md)。

## 已定稿待实施

- [Mini Card 液态玻璃分层材质重构方案（2027-01-01）](plans/2027-01-01-liquid-glass-layered-material.md) — **讨论定稿，待实施，尚未改代码**。针对“过渡有棱有角、模糊只是单一 sRGB 高斯、折射被重霜化吃掉”的现状，把液态材质重排为 L0 采集 / L1 线性光预处理 / L2 双档线性霜化（体部重霜 + 边缘轻霜）/ L3 连续透镜位移场（椭圆 dome + 平滑 min 液唇，去 clamp 折痕与中轴线法线跳变）/ L4 body/rim clarity 拆分 / L5 线性体色与内阴影体积 / L6 平滑包裹光照 / L7 独立护栏 / L8 前景；含新配方字段、uniform 保留槽位分配、`RECIPE_VERSION` 1→2、运行时双霜化调度、CPU 参考/HLSL/golden 同步与验收步骤；L7 局部护栏/前景自适应与颗粒留后续。
- [Mini Card 液态玻璃视觉效果标准（方案 3：真·边缘折射，2026-12-26）](plans/2026-12-26-liquid-glass-visual-standard.md) — 原视觉讨论基准与约束背景；**用户最终观感以本地 `references/primary-control-center-olive.png` 与 `oss-prototype/` 为准**，旧白乳/手写波纹方案已作废。生产实现仍待阶段2.1计划批准，不表示已实现或已验收。
- [Dock 窗口飞出动画与小岛式任务栏替代（2026-12-31）](plans/2026-12-31-dock-genie-and-island-taskbar.md) — **方向已确认，定稿待实施，尚未开工、未写实现代码**。两个独立阶段：A 部分 Dock Genie（最小化收进图标、从 Dock 恢复时飞出，不依赖隐藏任务栏，建议先做）；B 部分隐藏主屏原生任务栏后用自建玻璃小岛接管开始/搜索与时钟，Dock 仍是唯一应用主体、四个弹层保留、副屏原生任务栏不动、托盘图标宿主后置。两个开关默认关闭，含恢复闭环与降级口径。

## 生产实现计划（已开工，逐 Gate 验收）

- [液态玻璃已完成工作总结（截至 2027-01-01）](liquid-glass-progress-summary.md) — 一页看清已做完的 Gate 0–3、Gate 4 第一轮、Gate 5 第一轮、Gate 6 第一轮、2027-01-01 工程加固轮与 Gate 7 主界面预览第一轮（`preview` 角色 + 预览液态表面宿主）、Gate 8 收口准备（清理/文档/灰度/门禁），以及仍未关门项与启用方式；细节以各专项文档为准。
- [Gate 3–6 工程加固轮记录（2027-01-01）](evidence/liquid-glass-gate3-6-hardening/README.md) — 故障注入日志与统计、微基准与静置/Dock 连续悬停性能计量实测、探针优化回归、隔离 debug 壳真实托盘菜单入口实跑与限制、非 dev release 启动冒烟；遗留项。
- [Gate 7 主界面玻璃预览记录（2027-01-01）](evidence/liquid-glass-gate7/README.md) — 主窗实色不变、`preview` 角色、Desk 卡堆/Dock 预览条同源液态表面、首帧经典→液态对比帧、指针交互统计与关闭角色回退；已知边界（WDA 全局性）与未完成项。
- [Gate 8 收口/发布准备记录（2027-01-01）](evidence/liquid-glass-gate8/README.md) — dev 探针与 release 清理审计、用户文档/许可清单、性能与回退报告、灰度顺序、自动化门禁汇总、证据索引与发布前仍需完成的外部验收项。
- [主界面行槽/去说明与卡片调校记录（2027-01-01）](evidence/row-slot-and-card-tuning-2027-01-01/README.md) — 外观/设置去静态说明、四页行槽量距（分割线/面板留白从控件外框算 8/7 与 12）、卡片 Card/Preview 首轮配方实拍、Dock 悬停湿润高光修复与对比帧。
- [Mini Card 液态玻璃生产实现方案（阶段 2.1，2026-12-28）](plans/2026-12-28-liquid-glass-production-implementation.md) — **用户已授权开工（2026-12-28 晚）；进度与实施决定见方案 §10（2026-12-29 快照）与 §10.4（2026-12-31 续做）。** Gate 0（[GO 报告](evidence/liquid-glass-gate0/README.md)，有条件 GO）、Gate 1（`minicard-core::liquid_glass`）、Gate 2（[HLSL+golden 报告](evidence/liquid-glass-gate2/README.md)，内部/边缘最大差 1 码值、0 超差）、Gate 3 运行时 + weather 卡首通（[Gate 3 记录](evidence/liquid-glass-gate3/README.md)：4 轮独立验收无阻塞级问题；默认 classic 不变）均已通过/完成。**2026-12-31 续做（Gate 4 第一轮，尚未关门）**：九类受管桌面卡全部接入同一运行时（密度分档 Dense/Regular/Compact、同一次霜化、空态/异常态不再叠经典纱、Gfx 重建立即重挂）、按用户要求移除鼠标悬停的液态高光；隔离 debug 在非产品合成色块底上完成九卡 Light/Clear 10s 与 Dark/Deep 8s 实拍（`surfaces_registered=9 / healthy=true / fallback=0 / cur_interval_ms=500`，Clear `106 到达 / 1 变化 / 9 渲染 / 105 跳过`），GPU golden 新增六例通过，见 [Gate 4 第一轮记录](evidence/liquid-glass-gate4/README.md)。** **2026-12-31 续做（Gate 5 Dock 第一轮，尚未关门）**：`SurfaceRole::Dock`（IconFirst）接入同一运行时；固定最大条宽纹理 + 活动条矩形（`SurfaceFrame::active_rect_px` / shader `g1.xy` 半宽高 / `g11.xy` 中心）、`Gfx::set_liquid_destination_dip` 只铺玻璃条、避让采样偏移、指针/按住/拖拽交互、同 σ 分组霜化（10 表面每变化帧 2 次 blur）、完全下潜撤销表面；隔离 debug 在合成底安全裁切上完成 10 表面 Clear 8s 与 Deep 7s 实拍（`surfaces_registered=10 / healthy=true / fallback=0 / producer_timeouts=0 / cur_interval_ms=500`，`frost_blur_passes=4`，Clear `145 到达 / 2 变化 / 20 渲染`）、悬停活动条 1273→1325 px 与拖拽呈现帧、GPU golden 新增四例通过，见 [Gate 5 第一轮记录](evidence/liquid-glass-gate5/README.md)。** **2026-12-31 续做（Gate 6 第一轮，尚未关门）**：`enabled_roles` 新增 `panel` / `menu`；live 通知/音频/网络/电量面板以 `SurfaceRole::Panel`（TextFirst）接入，音频/网络/电量用固定最大高度纹理 + 底部活动矩形（高度变化只走 `update_style`，`Gfx` resize 保留消费者、底边对齐）；Dock 右键菜单通过 `minicard_menu` 的 `MenuLiquidHost/MenuLiquidSession` 桥接在模态期间注册 `SurfaceRole::Menu` 表面并等待首帧；壳托盘菜单新增 `LiquidGlassRuntime::start_for_menus()` + `ShellMenuLiquidHost` 桥接（规格单测 + ignored 壳运行时/菜单桥接冒烟通过，真实托盘入口/完整壳集成未实跑）；受控合成底 Clear/Deep 面板与菜单实拍、GPU golden 新增 8 例（maxRGB ≤1、超差 0/0），见 [Gate 6 第一轮记录](evidence/liquid-glass-gate6/README.md)。** 默认仍 `classic`；**下一步：① Gate 3 收尾（拖拽/跨屏、动态壁纸/视频、失败注入、30s 预算/30 分钟 soak、release 运行时实拍等）；② Gate 4 收尾（真实壁纸/照片/动态背景九卡实拍、最差可读性、重叠遮挡/主题热切/recover 实跑、性能预算、独立复验）；③ Gate 5 收尾（真实桌面 Dock 观感/调参、真实鼠标悬停/拖拽/弹层逐帧、四档图标尺寸/多屏/DPI、重建首帧/滑移逐帧、性能预算、失败注入、release 实拍、独立复验）；④ Gate 6 收尾（真实桌面面板/菜单观感与可读性、高度补间逐帧、真实鼠标/IME/滚动/失焦、真实托盘图标入口/完整壳集成实跑与双进程 WGC 验证、DPI/多屏、性能预算/失败注入/release 实拍/独立复验）；⑤ Gate 7 主界面预览；⑥ Gate 8 收口发布。** 全部改动未 commit，用户运行中的实例/配置未动。

## 讨论中的方案草案

- [音乐伴随胶囊与任务栏接管：方案草案（2026-12-26）](plans/2026-12-26-music-capsule-and-taskbar.md) — **A 部分（音乐胶囊）仍是讨论稿，尚未定稿、未开工**，排在液态玻璃生产实现与验收之后并直接使用液态玻璃；其中 B 部分「任务栏接管」已由[小岛任务栏实施方案（2026-12-31）](plans/2026-12-31-dock-genie-and-island-taskbar.md)细化并替代（旧文保留作早期调研记录），Genie 窗口飞出动画也归入新方案。

## 代码质量审计路线

- [代码质量审计与结构优化建议（2026-12-20）](plans/2026-12-20-code-quality-audit.md) — 只读审计报告与分批路线（Batch 0–4），记录基线、证据和建议；不代表每项建议都已落地，实施进度以代码和 git 历史为准。

## 0.1.7 历史发布材料

- [Mini Card 0.1.7 更新说明](release-notes-0.1.7.md) — 0.1.7 面向用户的发布正文，作为该版本的历史说明保留，不是当前版本状态或开发指南。
- [Mini Card 0.1.7 发版前检查清单](release-0.1.7-checklist.md) — **历史快照（2026-12-19）**：记录当时的产物、实算哈希、门禁、豁免与证据；其中的状态只代表当时，最新状态以 git 为准。

## 已归档 runbook

- [Mini Card 0.1.7 发版前清理与 P0 收口实施计划（2026-12-19）](archive/2026-12-19-release-017-cleanup-p0.md) — **已归档**的历史执行记录；命令、路径和“当前状态”均为当时快照，不再维护。现行开发见[开发与构建说明](development.md)。

> 已完成且不再执行的 runbook 移入 `archive/`，在开头注明已归档；索引只保留归档入口，不在原路径留副本。
