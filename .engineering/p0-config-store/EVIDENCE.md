# 验收证据 · P0 配置写入收敛

时间：2026-12-04；平台 Windows；改动文件：
`native/minicard-core/src/config.rs`、`native/minicard-core/Cargo.toml`、新增 `native/minicard-core/tests/config_cross_process.rs`。

## AC 对照表

| AC | 命令 / 步骤 | 实际输出摘要 | 结论 |
|---|---|---|---|
| AC1 | `cargo test config_store_is_multi_writer_safe -- --nocapture` | A 改 `glass_blur=42`、B 改 `autostart=true`，B 的 base 已过期；读回 `glass_blur=42` 且 `autostart=true` | 通过 |
| AC2 | 同一单测 ②：8 线程各改 `dock.items[i].name` | `fin.dock.items.len()==8`；`names == new0..new7` 全部保留 | 通过 |
| AC3 | 同上 ③：写者循环 save，读者 400 次 load | `config.toml.bad` 不存在（读到半文件才会生成） | 通过 |
| AC4 | `cargo test --test config_cross_process` | 两个子进程各 60 轮；`glass_blur=70`（10+60）、`glass_alpha=80`（20+60） | 通过 |
| AC5 | 负控：把 `if base != &cur_text` 临时改成 `&& MC_CFG_NO_MERGE.is_none()`，设 `MC_CFG_NO_MERGE=1` 复跑 AC4 | `panicked … blur 有更新丢失（期望 10+60） left: 10, right: 70` → **旧行为可复现**；改动已回滚，grep `MC_CFG_NO_MERGE` = 0 命中 | 通过（测试不空转） |
| AC6 | `cargo test`（含 `toml` 往返） | 序列化不再包含 `base_text`（`#[serde(skip)]`），56 个既有单测全绿 | 通过 |
| AC7 | `cargo test`（core）、`cargo check`（bin）、`cargo check`（src-tauri） | core `56 passed / 0 failed / 1 ignored` + 集成 `1 passed`；bin `Finished dev profile in 5.72s`；src-tauri `Finished dev profile in 33.96s` | 通过 |
| AC8 | 代码审查 `write_atomic` + `cleanup_stale_tmp` | 正常路径 rename 成功即无 tmp；异常退出残留由下次写入清理（>60s 才删，避免误删并发写者的 tmp） | 通过 |

## 关键原始输出

- `cargo test`（minicard-core）：
  `test result: ok. 56 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out`
  `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`（×3 = 父进程 + 两个子进程）
- 负控（关闭合并）：
  `assertion left == right failed: blur 有更新丢失（期望 10+60） left: 10 right: 70`
- `git diff --stat`：`config.rs +390/-13`、`Cargo.toml +7/-1`；无其它文件改动。

## 行为差异（上线前需知道）

1. 每次 `save()` 多一次「读盘 + TOML 解析」（5 KB 量级，~几十 µs；只在落盘时发生，不在 50ms 轮询里）。
2. 只有「盘上原文 ≠ 自己载入时原文」才走合并；单写者时输出与旧版逐字节一致（字段顺序、格式都不变）。
3. 盘上是坏文件时：先写 `config.toml.bad` 取证，再按默认值继续。旧实现是静默覆盖。
4. 本次**没有**改 `load()` 的迁移逻辑；迁移里的 `save()` 自动享受锁 + 原子写。
