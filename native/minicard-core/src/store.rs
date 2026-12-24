//! 配置存储层（P0）：**拆文件 + 单写者 + 意图队列**。
//!
//! # 为什么拆
//! 0.1.6 里壳（`mini-card.exe`）与绘制进程（`minicard-bin.exe --live`）都做
//! `Config::load()` → 改字段 → `Config::save()`（整文件覆盖）。文件级覆盖意味着
//! **即使改的是不同字段也会互相丢**（现场痕迹 `config.toml.clobbered_2056`）。
//! 0.1.6 的三方合并（见 git 历史 `merge3_*`）把丢更新压到「同一个叶子字段」，
//! 但两个进程仍在同一个文件上互相踩：合并是事后补救，不是所有权。
//!
//! P0 改成：**每个文件只有一个写者**。
//!
//! | 文件 | 唯一写者 | 读者 | 内容 |
//! |---|---|---|---|
//! | `settings.toml` | 壳 | 双方 | `[settings]` + 各迁移版本位 |
//! | `window.toml` | 壳 | 壳 | 主窗几何 / 最大化 |
//! | `cards.toml` | 绘制 | 双方 | `[[cards]]` |
//! | `dock.toml` | 绘制 | 双方 | `[dock]` |
//! | `runtime.toml` | 绘制 | 绘制 | 番茄钟 + `[intent] last_applied_seq` |
//! | `inbox/<seq>-<op>.json` | 壳（一次性） | 绘制（消费后删） | 意图 |
//!
//! 非自己拥有的段：`save()` 不写盘，而是按**载入时的快照（[`Bases`]）与本对象的差量**
//! 生成意图投进 `inbox/`；拥有者下一拍吃掉并落盘。所以调用点仍然是
//! `load → 改 → save`，一行都不用动。
//!
//! # 意图 schema（P0 定死，P3 换命名管道不改）
//! 一条意图就是一个 JSON 文件：
//! ```json
//! { "schema_version": 1, "seq": 42, "op": "card.enable", "body": { "id": "weather-1", "kind": null, "enabled": false } }
//! ```
//! 规则（P0 定下的 7 条消息契约）：
//! 1. `op` 前缀分域（`card.*` / `dock.*` / `settings.*` / `window.*` / `runtime.*`）；
//! 2. `body` 只传值，不传句柄；
//! 3. 命令语义：消费方必须真的生效或进 `inbox/failed/`；
//! 4. 幂等：同 `seq` 不重复生效（`last_applied_seq` 记在 `runtime.toml`）；
//! 5. 丢失：文件还在就说明没生效，下次启动继续吃；
//! 6. 顺序：文件名 `{:010}-<op>.json` 定长 → 字典序 == seq 序；
//! 7. 版本：`schema_version` 不匹配 → 进 `failed/` 并记账，不静默降级。
//!
//! # 迁移
//! 只有旧 `config.toml`：按归属拆成 5 个文件 → 旧文件改名 `config.toml.v016.bak`（**不删**）。
//! 新文件缺失时回退读旧文件（只读）。一次性版本位（`size_version` 等）留在
//! `settings.toml` 里继续用。
//!
//! # 回退
//! 编译期 feature `legacy_config`（或运行期 `MC_LEGACY_CONFIG=1`）→ 完全回到 0.1.6 的
//! 单文件读写（含三方合并），出问题一个开关回去。
//!
//! # 子模块（Batch 4 机械拆分；`minicard_core::store::*` / `minicard_core::config::*` 公开路径不变）
//! - `role`     —— [`Role`] / [`Section`] 与进程级、线程级角色状态；
//! - `paths`    —— 存储目录、各段文件名、legacy 路径与回退模式开关；
//! - `schema`   —— [`Bases`] / [`Versions`]、各段 serde 形状与聚合投影/规范化；
//! - `fs`       —— 原子写、残留临时文件清理、坏文件取证、跨进程命名互斥锁；
//! - `merge3`   —— 旧版三方合并（legacy 回退/恢复兜底）；
//! - `load`     —— 五段聚合读取与旧单文件只读回退；
//! - `save`     —— 单写者落盘/意图分流、legacy 整份保存；
//! - `migrate`  —— 一次性版本迁移与 `ensure_migrated`；
//! - `json`     —— JSON 差量/patch 小工具；
//! - `dock_ids` —— Dock 条目确定性 id 与空 id 自愈；
//! - `op`       —— [`Intent`] / [`Op`] 模型、编解码与应用语义；
//! - `plan`     —— 差量 → 意图规划（含条目移动）；
//! - `inbox`    —— inbox 文件、seq/游标、入队、失败归档与 `poll_inbox`；
//! - `stamp`    —— 热载指纹；`tests` —— 单元测试。

mod dock_ids;
mod fs;
mod inbox;
mod json;
mod load;
mod merge3;
mod migrate;
mod op;
mod paths;
mod plan;
mod role;
mod save;
mod schema;
mod stamp;

#[cfg(all(test, not(feature = "legacy_config")))]
mod tests;

/// 意图 schema 版本（P3 换命名管道时不改）
pub const SCHEMA_VERSION: u32 = 1;

pub use dock_ids::{heal_dock_item_ids, new_dock_item_id};
pub use inbox::{applied_of, enqueue, intent_failed, poll_inbox};
pub use load::load;
pub use migrate::{ensure_migrated, run_version_migrations};
pub use op::{Intent, Op};
pub use paths::{legacy_path, store_dir, INBOX_DIR, LEGACY_BAK, LEGACY_FILE};
pub use role::{owns, role, set_role, with_role, Role, Section};
pub use save::save;
pub use schema::{Bases, Versions};
pub use stamp::stamp;

#[cfg(test)]
use std::sync::Mutex;

/// 测试用：串行化所有会碰配置目录的用例（`MC_CONFIG_DIR` 是进程级环境变量）。
#[cfg(test)]
pub(crate) static FS_LOCK: Mutex<()> = Mutex::new(());
