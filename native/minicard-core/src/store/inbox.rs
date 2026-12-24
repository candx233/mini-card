//! 意图队列落盘与消费：inbox 文件命名/seq 单调、游标、enqueue、failed 归档、poll_inbox。

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::Config;

use super::fs::{write_atomic, CfgLock};
use super::op::{Intent, Op};
use super::paths::{legacy_mode, store_dir, INBOX_DIR};
use super::role::{owns, role, Role, Section};
use super::save::save_locked;
use super::schema::{RuntimeFile, SettingsFile};
use super::SCHEMA_VERSION;

// ─────────────────────────────── 意图：落盘 / 消费 ───────────────────────────────

pub(super) fn inbox_dir(dir: &Path) -> PathBuf {
    dir.join(INBOX_DIR)
}

/// 某个角色的意图消费游标（本进程角色用；Standalone 按绘制那条算，它拥有全部段）。
pub fn applied_of(cfg: &Config, role: Role) -> u64 {
    match role {
        Role::Shell => cfg.shell_applied_seq,
        Role::Render | Role::Standalone => cfg.render_applied_seq,
    }
}

fn set_applied_of(cfg: &mut Config, role: Role, v: u64) {
    match role {
        Role::Shell => cfg.shell_applied_seq = v,
        Role::Render | Role::Standalone => cfg.render_applied_seq = v,
    }
}

/// 新意图的 seq 下界：两条游标里更大的那个，保证 seq 永远单调不回退。
pub(super) fn applied_floor(cfg: &Config) -> u64 {
    cfg.shell_applied_seq.max(cfg.render_applied_seq)
}

fn failed_dir(dir: &Path) -> PathBuf {
    inbox_dir(dir).join("failed")
}

pub(super) fn seq_of(name: &str) -> Option<u64> {
    let head = name.split('-').next()?;
    if head.len() != 10 || !head.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    head.parse().ok()
}

pub(super) fn intent_name(i: &Intent) -> String {
    format!("{:010}-{}.json", i.seq, i.op.replace('.', "-"))
}

/// 扫**一个**目录拿最大的意图 seq（一次 `read_dir`）。
pub(super) fn scan_max_seq(d: &Path) -> u64 {
    let mut max = 0u64;
    if let Ok(rd) = fs::read_dir(d) {
        for e in rd.flatten() {
            if let Some(s) = e.file_name().to_str().and_then(seq_of) {
                max = max.max(s);
            }
        }
    }
    max
}

/// 扫 `inbox/`（含 `failed/`）拿最大的 seq；`floor` 是 `last_applied_seq`。
/// **精确**：投意图时用，保证 seq 单调不撞号（走不了缓存）。
pub(super) fn max_seq(dir: &Path, floor: u64) -> u64 {
    floor
        .max(scan_max_seq(&inbox_dir(dir)))
        .max(scan_max_seq(&failed_dir(dir)))
}

/// 往队列里投一条（调用方已持锁）。
pub(super) fn enqueue_locked(dir: &Path, op: &Op, floor: u64) -> Result<u64, String> {
    let seq = max_seq(dir, floor) + 1;
    let it = Intent {
        schema_version: SCHEMA_VERSION,
        seq,
        op: op.name().to_owned(),
        body: op.body(),
    };
    let text = serde_json::to_string_pretty(&it).map_err(|e| e.to_string())?;
    write_atomic(&inbox_dir(dir).join(intent_name(&it)), &text)?;
    Ok(seq)
}

/// 投一条意图（自己取锁；`save()` 之外要发意图时用）。
pub fn enqueue(op: Op) -> Result<u64, String> {
    let dir = store_dir();
    let _lock = CfgLock::acquire()?;
    enqueue_locked(&dir, &op, read_cursors(&dir).0)
}

/// 某条意图（按 `enqueue` 返回的 seq）是否已经**失败**（被消费方移进了 `inbox/failed/`）。
///
/// 壳的显隐 pending 拿它做确认的另一半口径：消费成功看渲染游标是否越过 seq，
/// 文件出现在 `failed/` 就是失败、要撤掉目标态并按盘上真值刷新。不读文件内容、
/// 不拿锁，只按文件名前缀判断——失败目录里的意图不会再被任何人等。
pub fn intent_failed(seq: u64) -> bool {
    let prefix = format!("{seq:010}-");
    let d = failed_dir(&store_dir());
    let Ok(rd) = fs::read_dir(&d) else {
        return false;
    };
    rd.flatten().any(|e| {
        e.file_name()
            .to_str()
            .map_or(false, |n| n.starts_with(&prefix) && n.ends_with(".json"))
    })
}

/// 从盘上读两条游标，返回 (floor, render_seq)。
pub(super) fn read_cursors(dir: &Path) -> (u64, u64) {
    let mut shell = 0u64;
    if let Ok(text) = fs::read_to_string(dir.join(Section::Settings.file())) {
        if let Ok(f) = toml::from_str::<SettingsFile>(&text) {
            shell = f.intent_shell_seq;
        }
    }
    let render = fs::read_to_string(dir.join(Section::Runtime.file()))
        .ok()
        .and_then(|t| toml::from_str::<RuntimeFile>(&t).ok())
        .map(|f| f.intent.render_seq)
        .unwrap_or(0);
    (shell.max(render), render)
}

fn move_failed(dir: &Path, path: &Path, why: &str) {
    let dst_dir = failed_dir(dir);
    let _ = fs::create_dir_all(&dst_dir);
    if let Some(name) = path.file_name() {
        let dst = dst_dir.join(name);
        if dst.exists() {
            // 同名（同 seq 重放）已经失败过：覆盖掉旧的，别堆垃圾
            let _ = fs::remove_file(&dst);
        }
        if fs::rename(path, &dst).is_err() {
            let _ = fs::remove_file(path);
        }
        // 失败原因写在旁边，排障时不用猜
        let _ = fs::write(dst_dir.join(format!("{}.why", name.to_string_lossy())), why);
    }
}

/// 扫 inbox 拿待处理意图（按 seq 升序）。解析不了的文件当场进 `failed/`。
fn scan_pending(dir: &Path) -> Vec<(Intent, PathBuf)> {
    let d = inbox_dir(dir);
    let Ok(rd) = fs::read_dir(&d) else {
        return Vec::new();
    };
    let mut out: Vec<(Intent, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".json") {
            continue;
        }
        if seq_of(name).is_none() {
            continue; // 不是我们的文件（用户手放的）→ 不碰
        }
        match fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str::<Intent>(&t).ok())
        {
            Some(mut i) => {
                if i.schema_version == 0 {
                    i.schema_version = SCHEMA_VERSION; // 老手写文件没带版本位：按当前版本认
                }
                out.push((i, p));
            }
            None => move_failed(dir, &p, "意图文件不是合法 JSON"),
        }
    }
    out.sort_by_key(|(i, _)| i.seq);
    out
}

/// 消费 inbox：按 seq 升序应用，成功的落盘后删文件，失败的进 `failed/`。
///
/// 幂等来自 `runtime.toml` 的 `intent.last_applied_seq`：已经生效过的 seq 只做清理，
/// 不再应用第二次（扛「落盘成功但删文件前被杀」）。
pub fn poll_inbox(cfg: &mut Config) -> Result<usize, String> {
    if legacy_mode() {
        return Ok(0);
    }
    let dir = store_dir();
    let _lock = CfgLock::acquire()?;
    let pending = scan_pending(&dir);
    if pending.is_empty() {
        return Ok(0);
    }
    let me = role();
    let cursor = applied_of(cfg, me);
    let mut applied = 0usize;
    let mut new_max = cursor;
    let mut done: Vec<PathBuf> = Vec::new();
    for (intent, path) in pending {
        if intent.seq <= cursor {
            done.push(path); // 已经生效过：只清理
            continue;
        }
        if intent.schema_version != SCHEMA_VERSION {
            move_failed(
                &dir,
                &path,
                &format!(
                    "schema_version {} != {SCHEMA_VERSION}",
                    intent.schema_version
                ),
            );
            continue;
        }
        let op = match Op::parse(&intent.op, &intent.body) {
            Ok(op) => op,
            Err(e) => {
                // 未知 op 不阻塞后面的：当场进 failed/
                move_failed(&dir, &path, &e);
                continue;
            }
        };
        if !owns(me, op.section()) {
            // 不是我的段：留在队列里，等拥有者来吃（文件不动、seq 不动）
            continue;
        }
        match op.apply(cfg) {
            Ok(()) => {
                applied += 1;
                new_max = new_max.max(intent.seq);
                done.push(path);
            }
            Err(e) => move_failed(&dir, &path, &e),
        }
    }
    if new_max != cursor {
        set_applied_of(cfg, me, new_max);
        // 先落盘（含 last_applied_seq）再删文件：宁可变慢重放清理，也不重复应用。
        // ⚠️ 落盘**必须**用「载入时的基线」去做三方合并 —— 所以 mark_synced 放在 save 之后：
        // 提前盖基线会被 merge3 判成「我没改」，刚吃进来的意图就被盘上的旧值顶回去了。
        save_locked(cfg, me)?;
        cfg.mark_synced();
    }
    for p in &done {
        let _ = fs::remove_file(p);
    }
    Ok(applied)
}
