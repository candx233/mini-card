# P0 · 配置写入收敛：跨进程锁 + 原子替换 + 三方合并

> 来源：2026-12-04 架构讨论后用户拍板「先做 P0」。P0 原定两块——配置单写者、进程间协议。
> 勘察后修正：**实际不存在 WM_APP 协议**，shell ↔ `minicard-bin` 的跨进程通道就是
> 「config.toml + 50ms mtime 轮询 + `EnumWindows`/`ShowWindow`」。所以数据完整性这半边
> 就是 P0 的全部主体，本文件只管这一块。

## 目标

让 `Config` 在**两个写者**（Tauri 外壳、`minicard-bin --live`）并存时不再丢更新、不再被写坏：

1. 任一进程的「load → 改 → save」都不覆盖另一进程期间落盘的字段；
2. 读者任何时刻都不会读到写了一半的 TOML（旧实现会解析失败 → 回退默认值 → 再把默认值写回盘）；
3. 坏文件被覆盖前留下 `.bad` 取证副本；
4. **不要求调用点改动**——全仓 ~60 处 `let mut cfg = Config::load(); …; cfg.save()` 保持原样。

## 设计（三条不变量）

| 不变量 | 实现 |
|---|---|
| 写者互斥（含跨进程） | 命名互斥量 `Local\MiniCard.Config`，包住「读盘 → 合并 → 写盘」整段；3s 超时；RAII 释放；`WAIT_ABANDONED` 视为拿到锁 |
| 读者永不看到半文件 | 写同目录临时文件 → `sync_all` → `fs::rename` 原子替换；占用时重试 6 次；不降级成非原子写 |
| 不覆盖别人的字段 | 每个 `Config` 记 `base_text`（载入时原文，`#[serde(skip)]` 不落盘）；save 时盘上原文 ≠ base 就做三方合并：`base → self` 的差量打到盘上当前内容 |

三方合并规则：

- 表：逐键递归；
- 数组：元素是「带唯一 `id` 的表」时按 id 逐条合并（`cards` / `dock.items`），否则整数组取「我」的（与旧行为一致）；
- 叶子：我没改 → 盘上的；盘上没改 → 我的；两边都改 → 我的（唯一可能丢的一侧，无法仲裁）；
- 合并结果先回写成 `Config` 再序列化，保证字段顺序稳定、且结果一定能被读回。

## 非目标

- 不改 `Config` 的 TOML 结构、不改任何字段语义、不动迁移逻辑；
- 不新增 `Config::update()` 之类的新 API（后续可选，本次不让 60 处调用点返工）；
- 不改 shell ↔ bin 的显隐控制（枚举窗口 + `ShowWindow`）—— 那是 P0 剩余的另一小块，另立任务；
- 不做跨用户会话共享（`Local\` 命名空间，配置本来就按用户隔离）。

## 验收标准（AC）

| # | 判据（可判定） | 判定方式 |
|---|---|---|
| AC1 | 两个「进程」先后改不相交字段，两边都要落盘 | 单测 `config_store_is_multi_writer_safe` ① |
| AC2 | 8 线程各改自己那条 `dock.items`，全部保留 | 单测同函数 ②（按 id 合并） |
| AC3 | 写者不停 save、读者不停 load，不出现 `config.toml.bad` | 单测同函数 ③ |
| AC4 | **两真实进程**并发 60 轮各改各字段，两个字段都 = 初值+60 | `tests/config_cross_process.rs` |
| AC5 | 把合并关掉，AC4 必须失败（证明测试不空转） | 临时禁用合并的负控 |
| AC6 | `toml::to_string` 不含 `base_text`；`Config` 能正常从盘上读回 | 单测 + AC1–AC4 全绿 |
| AC7 | 全仓编译：`minicard-core` / `minicard-bin` / `src-tauri` 均 0 error | 三条 `cargo check` / `cargo test` |
| AC8 | 临时文件不残留：正常退出后目录里没有 `*.tmp`；被杀残留 60s 后下次写入自动清 | 代码审查 + 目录检查 |

## 已知边界（写清楚，别当成已解决）

- **同字段并发写**仍是后写者赢：两个进程同时从 42 各自 +1，最终是 43 不是 44 —— 通用三方合并无法推断「自增」语义。要彻底解决得上 `Config::update()`（锁内读改写），本次不做。
- 不带 `id` 的数组并发修改会整体取一方；当前只有 `cards`/`dock.items` 是带 id 的，已覆盖。
- 合并只在「盘上原文 ≠ 自己载入时的原文」时触发；单写者场景走原快路径，行为与旧版逐字节一致。

## 约束

- Windows / Rust 2021；`cargo` 在 `C:\Users\22088\.cargo\bin\cargo.exe`（PATH 里没有）。
- 不引新依赖；只给 `minicard-core` 的 `windows-sys` 补 `Win32_Security` / `Win32_System_Threading` 两个 feature。
- 工作区已有未提交改动（`_ref/`、`web/`、台账）一律不碰。
