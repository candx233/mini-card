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

- [Mini Card 执行路线图（2026-12-26）](plans/2026-12-26-execution-roadmap.md) — **已确认；2026-12-29 回填：阶段 0、1 已收口；阶段 2「液态玻璃生产实现」已开工：Gate 0 捕获/共享纹理台架实测 GO（有条件）、Gate 1 `minicard-core::liquid_glass` 纯数学与配方、Gate 2 独立 HLSL + goldens 与 CPU 参考逐像素对齐（≤1 码值）已通过；Gate 3 运行时 + weather 卡首通完成，独立验收发现的阻塞/应修问题已修复（重挂恢复、主题霜化、intensity 双重应用、丢帧重试、LUID 校验、WDA 前置等），热切换复验通过；Gate 3 其余交互/动态/预算项与 Gate 4+ 角色铺开未完成。**

## 已实施定稿方案

- [玻璃体感刻度调整方案：白纱淡霜起步、模糊低端细化（2026-12-19）](plans/2026-12-19-glass-feel-calibration.md) — **已实施，核心刻度/迁移/门禁与隔离实拍验收通过（2026-12-25）**，保留原定稿正文作实施依据；落地、实测与未实拍边界见[验收记录](glass-feel-calibration-acceptance.md)。

## 已定稿待实施

- [Mini Card 液态玻璃视觉效果标准（方案 3：真·边缘折射，2026-12-26）](plans/2026-12-26-liquid-glass-visual-standard.md) — 原视觉讨论基准与约束背景；**用户最终观感以本地 `references/primary-control-center-olive.png` 与 `oss-prototype/` 为准**，旧白乳/手写波纹方案已作废。生产实现仍待阶段2.1计划批准，不表示已实现或已验收。

## 生产实现计划（已开工，逐 Gate 验收）

- [Mini Card 液态玻璃生产实现方案（阶段 2.1，2026-12-28）](plans/2026-12-28-liquid-glass-production-implementation.md) — **用户已授权开工（2026-12-28 晚）；2026-12-29 晚回填的进度、实施决定与下一步见方案 §10 与 [路线图当前进度](plans/2026-12-26-execution-roadmap.md#当前进度2026-12-29-晚回填)。** Gate 0（[GO 报告](evidence/liquid-glass-gate0/README.md)，有条件 GO）、Gate 1（`minicard-core::liquid_glass`，19 单测）、Gate 2（[HLSL+golden 报告](evidence/liquid-glass-gate2/README.md)，内部/边缘最大差 1 码值、0 超差）、Gate 3 运行时 + weather 卡首通（[Gate 3 记录](evidence/liquid-glass-gate3/README.md)：4 轮独立验收无阻塞级问题；静置 10s `239 到达 / 12 变化 / 12 渲染 / 227 跳过 / 0 busy / 0 回退 / 500ms`；`auto↔classic` 热切换、全屏遮挡 3.5s 后恢复均已复验；默认 classic 不变）均已通过/完成。**下一步：① Gate 3 收尾（拖拽/跨屏、Light↔Dark 实拍、hover/按压实拍、动态壁纸/视频、失败注入、30s 预算/30 分钟 soak、完整 `cargo xtask build-release` + release 运行时实拍）；② Gate 4 九卡全量；③ Gate 5 Dock；④ Gate 6 面板/菜单；⑤ Gate 7 主界面预览；⑥ Gate 8 收口发布。** Gate 3 尚未完全关门；Gate 4+ 未开始。全部改动未 commit，用户运行中的实例/配置未动。

## 讨论中的方案草案

- [音乐伴随胶囊与任务栏接管：方案草案（2026-12-26）](plans/2026-12-26-music-capsule-and-taskbar.md) — **讨论稿，尚未定稿、未开工**；A 部分排在液态玻璃生产实现与验收之后并直接使用液态玻璃，B 部分为更后的独立阶段。待确认项见正文，不在当前主线开工。

## 代码质量审计路线

- [代码质量审计与结构优化建议（2026-12-20）](plans/2026-12-20-code-quality-audit.md) — 只读审计报告与分批路线（Batch 0–4），记录基线、证据和建议；不代表每项建议都已落地，实施进度以代码和 git 历史为准。

## 0.1.7 历史发布材料

- [Mini Card 0.1.7 更新说明](release-notes-0.1.7.md) — 0.1.7 面向用户的发布正文，作为该版本的历史说明保留，不是当前版本状态或开发指南。
- [Mini Card 0.1.7 发版前检查清单](release-0.1.7-checklist.md) — **历史快照（2026-12-19）**：记录当时的产物、实算哈希、门禁、豁免与证据；其中的状态只代表当时，最新状态以 git 为准。

## 已归档 runbook

- [Mini Card 0.1.7 发版前清理与 P0 收口实施计划（2026-12-19）](archive/2026-12-19-release-017-cleanup-p0.md) — **已归档**的历史执行记录；命令、路径和“当前状态”均为当时快照，不再维护。现行开发见[开发与构建说明](development.md)。

> 已完成且不再执行的 runbook 移入 `archive/`，在开头注明已归档；索引只保留归档入口，不在原路径留副本。
