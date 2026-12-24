//! 进程角色与段所有权：决定 `save()` 写哪些文件、对哪些段只能发意图。

use std::sync::atomic::{AtomicU8, Ordering};

// ─────────────────────────────── 角色（谁拥有哪些文件）───────────────────────────────

/// 进程角色：决定 `save()` 写哪些文件、对哪些段只能发意图。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 壳进程：拥有 `settings.toml` / `window.toml`
    Shell,
    /// 绘制进程：拥有 `cards.toml` / `dock.toml` / `runtime.toml`
    Render,
    /// 单进程工具 / 测试 / 迁移：五个都写（旧行为）。**不要**用在双进程运行时。
    Standalone,
}

impl Role {
    fn code(self) -> u8 {
        match self {
            Role::Shell => 1,
            Role::Render => 2,
            Role::Standalone => 3,
        }
    }
    fn from_code(c: u8) -> Role {
        match c {
            1 => Role::Shell,
            2 => Role::Render,
            _ => Role::Standalone,
        }
    }
}

/// 进程级默认角色。**默认 Standalone**：没声明角色的工具/测试按 0.1.6 行为写全部文件。
static GLOBAL_ROLE: AtomicU8 = AtomicU8::new(3);

thread_local! {
    /// 单进程内的角色覆盖（只给测试用：同一测试进程里要同时扮演壳与绘制）
    static TL_ROLE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

struct RoleGuard(u8);
impl Drop for RoleGuard {
    fn drop(&mut self) {
        TL_ROLE.with(|c| c.set(self.0));
    }
}

/// 声明本进程角色。壳在 `setup` 最前面调一次，绘制进程在 `live::start` 最前面调一次。
pub fn set_role(r: Role) {
    GLOBAL_ROLE.store(r.code(), Ordering::Relaxed);
}

/// 当前角色（线程覆盖优先）。
pub fn role() -> Role {
    let tl = TL_ROLE.with(|c| c.get());
    if tl != 0 {
        Role::from_code(tl)
    } else {
        Role::from_code(GLOBAL_ROLE.load(Ordering::Relaxed))
    }
}

/// 在本线程内临时切换角色（panic 安全）。测试专用，生产代码别用。
pub fn with_role<T>(r: Role, f: impl FnOnce() -> T) -> T {
    let prev = TL_ROLE.with(|c| c.replace(r.code()));
    let _g = RoleGuard(prev);
    f()
}

/// 本角色是否拥有该段（能直接写文件）。
pub fn owns(role: Role, sec: Section) -> bool {
    role == Role::Standalone || role == sec.owner()
}

// ─────────────────────────────────── 段 ───────────────────────────────────

/// 一个配置文件 = 一个所有权单元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Section {
    Settings = 0,
    Window = 1,
    Cards = 2,
    Dock = 3,
    Runtime = 4,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Settings,
        Section::Window,
        Section::Cards,
        Section::Dock,
        Section::Runtime,
    ];
    pub fn file(self) -> &'static str {
        match self {
            Section::Settings => "settings.toml",
            Section::Window => "window.toml",
            Section::Cards => "cards.toml",
            Section::Dock => "dock.toml",
            Section::Runtime => "runtime.toml",
        }
    }
    pub fn owner(self) -> Role {
        match self {
            Section::Settings | Section::Window => Role::Shell,
            Section::Cards | Section::Dock | Section::Runtime => Role::Render,
        }
    }
}
