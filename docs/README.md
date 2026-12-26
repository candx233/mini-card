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

## 已实施定稿方案

- [玻璃体感刻度调整方案：白纱淡霜起步、模糊低端细化（2026-12-19）](plans/2026-12-19-glass-feel-calibration.md) — **已实施，核心刻度/迁移/门禁与隔离实拍验收通过（2026-12-25）**，保留原定稿正文作实施依据；落地、实测与未实拍边界见[验收记录](glass-feel-calibration-acceptance.md)。

## 代码质量审计路线

- [代码质量审计与结构优化建议（2026-12-20）](plans/2026-12-20-code-quality-audit.md) — 只读审计报告与分批路线（Batch 0–4），记录基线、证据和建议；不代表每项建议都已落地，实施进度以代码和 git 历史为准。

## 0.1.7 历史发布材料

- [Mini Card 0.1.7 更新说明](release-notes-0.1.7.md) — 0.1.7 面向用户的发布正文，作为该版本的历史说明保留，不是当前版本状态或开发指南。
- [Mini Card 0.1.7 发版前检查清单](release-0.1.7-checklist.md) — **历史快照（2026-12-19）**：记录当时的产物、实算哈希、门禁、豁免与证据；其中的状态只代表当时，最新状态以 git 为准。

## 已归档 runbook

- [Mini Card 0.1.7 发版前清理与 P0 收口实施计划（2026-12-19）](archive/2026-12-19-release-017-cleanup-p0.md) — **已归档**的历史执行记录；命令、路径和“当前状态”均为当时快照，不再维护。现行开发见[开发与构建说明](development.md)。

> 已完成且不再执行的 runbook 移入 `archive/`，在开头注明已归档；索引只保留归档入口，不在原路径留副本。
