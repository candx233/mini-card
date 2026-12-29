# 开发与构建

面向本地开发与验证的现行说明。本文只说明用法和边界，不记录某次构建/测试结果；是否通过以实际命令输出为准。文档导航见 [docs/README.md](README.md)，发版工具细节见 [tools/verify/README.md](../tools/verify/README.md)。

## 前置条件

- Windows x64。
- Rust stable，MSVC 工具链（`cargo`、`rustc` 可在终端调用）。
- Windows SDK（含 `rc.exe` 等资源工具；壳的版本资源与清单在构建时编译）。
- Python 3.12（可选）：只有 `cargo xtask verify` 和 `tools/verify/` 发版脚本需要；日常 `test` / `check` / `build-release` 及运行应用都不需要。`verify` 默认调用 `python`，可用 `PYTHON` 环境变量指定解释器；打包、验签等额外依赖与密钥要求见 [tools/verify/README.md](../tools/verify/README.md)。

以下命令都在仓库根目录执行。

## workspace 与产物布局

- 根 `Cargo.toml` 是唯一 workspace：8 个 `native/minicard-*` crate、`src-tauri/`（包名 `mini-card`，即壳）以及只负责编排的 `xtask/`。依赖版本、lints、release profile 和锁文件 `Cargo.lock` 都在根统一。
- 本次合并锁沿用两份旧锁已有的版本（同包取较新者），不随 workspace 收敛升级依赖：`ureq 3.5.0` 仍走 `rustls → ring`，`toml 1.1.8`、`serde_json 1.0.154`、`zip 2.4.2` 等保持旧解析。唯一例外是上游已撤回（yanked）的 `serde 1.0.229` 无法重新锁定，统一到兼容补丁 `1.0.230`。
- 默认输出统一在 `<repo>/target/`：debug 与测试产物在 `target/debug/`，release 在 `target/release/`。
- 设置非空 `CARGO_TARGET_DIR` 时，目标根改为该目录（纯空白视为未设置）；xtask 的产物在 `<target>/debug/`、`<target>/release/`，相对路径由 xtask 按仓库根解析。
- 历史上按包构建留下的 `target/`、以及 `.release/` 发版证据区，都不是现行构建输出位置；不要用新的构建覆盖或清理它们。

## 命令

| 用途 | 命令 | 说明 |
|---|---|---|
| 日常测试（唯一入口） | `cargo xtask test` | 等价 `cargo test --workspace --locked`；产物与测试二进制在 `target/debug/`。不接受额外参数。 |
| 全量编译检查 | `cargo xtask check` | 等价 `cargo check --workspace --all-targets --locked`。 |
| 有序 release 构建 + 自检 | `cargo xtask build-release` | 顺序与产物见下文；产物为 `target/release/minicard-bin.exe`、`target/release/mini-card.exe`。 |
| 旧配置回退的 release | `cargo xtask build-release --legacy-config` | 同时为两进程开启编译 feature `legacy_config`。 |
| 完整本地验证 | `cargo xtask verify` | 全 workspace 测试 → 有序 release 构建/自检 → Python 发版工具 `py_compile`、单测、release 字节白名单扫描。需要 Python；不签名、不上传、不跑 E2E；只验证默认构建，不接受 `--legacy-config`。 |
| 最短 debug 构建 | `cargo build -p mini-card -p minicard-bin` | 只编壳与 native 到 `target/debug/`；`cargo build` 也可作 workspace 默认构建。 |

`cargo xtask` 是仓库 `.cargo/config.toml` 里的别名，调用 `xtask/` 这个仅做编排的包：测试/构建仍由 Cargo 执行，xtask 统一带上 `--locked` 与 `--target-dir`。`cargo xtask verify`（以及 `build-release`）会重建并写入 `<target>/release/`；运行前确认那里的旧产物可以重建。它们不负责保存旧产物，也不会写入 `.release/`。

### 最短开发循环（debug）

```powershell
cargo build -p mini-card -p minicard-bin
.\target\debug\mini-card.exe
```

改代码后重新构建并启动；提交或交付前以 `cargo xtask test` 的全量结果为准。

debug 壳不内嵌 native：从 `target/debug/` 启动时，壳先找 sibling `target/release/minicard-bin.exe`（存在就优先复用，release native 的帧循环比 debug 版轻），没有才用同目录 `target/debug/minicard-bin.exe`。如果之前做过 release 构建，改了 native 之后要么重跑 `cargo xtask build-release` 更新 release native，要么在独立的 `CARGO_TARGET_DIR` 里只做 debug 构建，避免调试壳实际跑的是旧 release native。

### 有序 release 构建与 native 新鲜度

`cargo xtask build-release` 的固定顺序：

1. 构建 native release（`minicard-bin`）→ `<target>/release/minicard-bin.exe`。
2. 构建壳 release（`mini-card`）→ `<target>/release/mini-card.exe`。壳的 `build.rs` 在 release 下读取同一目标目录的 native，检查新鲜度后逐字节内嵌进主 exe。
3. xtask 自检：主 exe 必须逐字节包含当前 native，且主 exe 的 mtime 不早于 native。

**不要用普通 `cargo build --release` 作为发布构建入口**：它不保证 native 先于壳完成，壳可能找不到 native，或把未含最新改动的旧 native 嵌进去。`--legacy-config` 属于 `build-release`；不要用裸 `cargo build --release --features legacy_config` 代替。

失败时的含义与处理：

| 失败信息（摘要） | 含义 | 处理 |
|---|---|---|
| `release 构建缺少原生绘制进程` | 壳开始 release 构建时，同一目标目录里还没有 `minicard-bin.exe`。 | 不要手工复制 exe；在仓库根运行 `cargo xtask build-release`（回退构建加 `--legacy-config`）。 |
| `release 构建拒绝嵌入陈旧的原生绘制进程`（列出比 native 新的输入） | 任一参与 native 的源码/资源/清单、根 `Cargo.toml` 或 `Cargo.lock` 的 mtime 比现有 native 新，壳拒绝内嵌旧 native。 | 按提示重跑 `cargo xtask build-release`，让 native 先重建、壳再内嵌；不要改时间戳绕过。 |
| xtask 自检 `未逐字节内嵌当前 …` | 壳 exe 里的 native 字节与当前 `<target>/release/minicard-bin.exe` 不一致，通常是没有按 xtask 一轮完成，或目标目录里留有上一轮/手工复制的产物。 | 用同一环境和同一选项重跑 `cargo xtask build-release`。 |
| xtask 自检 `…比…旧` | 壳 exe 的 mtime 早于 native，不是同一轮“先 native 后壳”的配套产物。 | 同样重跑；不配套的产物不要当作发布候选。 |

新鲜度只统计默认 release 真正编译的 native 输入；仅存在于 debug / `dev-hooks` 的 `minicard-bin/src/anim.rs`、`minicard-bin/src/probe.rs`、`minicard-draw/src/glass.rs` 不计入，所以修改探测/台架代码不会误报默认 release 过期（实际参与链接的输入可用 `target/release/minicard-bin.d` 核对）。

新鲜度判断看 mtime（自检另看内嵌字节），不是内容哈希。不要修改文件时间、手工替换/复制 exe 来糊弄检查；有疑问时以 xtask 的退出码和自检输出为准。

### `legacy_config`：两进程要一起开

`legacy_config` 回到旧单文件 `config.toml` 的读写与热载；默认是分段文件 + inbox 意图队列。两进程必须使用同一口径：

- **运行期回退**：启动两进程的环境里设 `MC_LEGACY_CONFIG=1`（壳拉起的 native 继承环境）。这只是运行时开关，不改编译产物；默认测试里的 `legacy_config_hot_reload` 用例在独立环境验证运行期模式的热载。
- **编译期回退**：用 `cargo xtask build-release --legacy-config` 一次产出两进程都带该 feature 的配套 exe。不要只给 `mini-card` 或只给 `minicard-bin` 开 feature，也不要拿普通 native 配 feature 壳（或反过来）。
- `cargo xtask test` 默认不开启编译 feature；`native/minicard-core/tests/legacy_config_feature_hot_reload.rs` 只在 feature 开启时才有测试体。只验证 core 的编译期回退热载可用：

  ```powershell
  cargo test -p minicard-core --features legacy_config --test legacy_config_feature_hot_reload --locked
  ```

  它不等同于整套产品级回退验证，也不能代替 `cargo xtask test`。默认门禁里的分段协议测试假定默认模式；不要用回退模式下跑整套测试的结果替换默认门禁。

### 液态玻璃台架与着色器（dev-hooks）

- Gate 0 捕获/共享纹理台架是独立 bin `liquid-bench`（`required-features = ["dev-hooks"]`，默认 release/全量 `cargo xtask test` 不编译它）：

  ```powershell
  cargo run -p minicard-bin --features dev-hooks --bin liquid-bench -- gate0 `
      --static-secs 10 --anim-secs 6 --out docs\evidence\liquid-glass-gate0 --full-out .oil-ui\liquid-glass-gate0
  ```

  它会短暂创建置顶测试窗（静置测量时用全屏纯绿夹具盖住桌面约 `static-secs` 秒），仅用于本地台架；`--no-exclude` 是可捕获自身窗的正对照（预期 NO-GO），`--min-idle-ms 0` 复现不节流时 WGC 静置持续送帧。报告与 go/no-go 解读见 [Gate 0 证据报告](evidence/liquid-glass-gate0/README.md)。
- Gate 3 起可选的液态运行时：`settings.toml` 顶层 `[liquid_glass]`（`mode = "auto" | "classic"`，默认 `classic`；`recipe_version = 1`；`intensity` 0.6–1.3；`enabled_roles = ["card"]` 等）。缺省或 `classic` 时不启动任何捕获/运行时，窗口行为与旧版完全一致。Gate 3 仅接入第一张启用的 weather 卡，其它窗口/Dock 仍走经典 WUC。`mode=auto` 时进程会创建 `LiquidGlassRuntime`（独立渲染线程 + WGC 主屏采集 + 对全部自有顶层窗设 `WDA_EXCLUDEFROMCAPTURE`）；任何失败自动整类回退经典背板。空闲门控依赖 `SetMinUpdateInterval` 500ms↔16ms 自适应与 64×36 派生摘要探针（只回读「有没有变」，不读回画面像素），详见 [Gate 3 首通记录](evidence/liquid-glass-gate3/README.md)。隔离调试可用 `MC_CONFIG_DIR` + `MC_LIVE_INSTANCE=<后缀>` 跑第二份 live，不会碰用户配置/正在运行的实例；`MC_LIQUID_DUMP_DIR`（仅 dev-hooks）可把捕获帧/液态纹理/呈现帧/统计落到指定目录。
- 液态光学 HLSL 在 `native/minicard-shell/src/liquid/`。修改 `.hlsl` 后用 `pwsh -File tools/shaders/compile_liquid_glass.ps1`（Windows SDK `fxc.exe`）重新生成 `compiled/*.cso` 并提交——运行时只用 `include_bytes!` 嵌入的字节码，不依赖 SDK fxc 路径。Gate 2 golden 测试：`cargo test -p minicard-shell --lib liquid::tests --locked -- --nocapture --test-threads=1`（需硬件 D3D11；设 `MC_LIQUID_GATE2_OUT=<dir>` 可落盘 GPU/CPU/diff PNG 与 summary），说明见 [Gate 2 报告](evidence/liquid-glass-gate2/README.md)。

### `dev-hooks` 与正式产物边界

- debug 构建自动带调试/取证能力；默认 release 不编译 probe、dump、demo、验收后门。`dev-hooks` 是 native 侧的按需台架 feature，只用于开发排查。
- 不要在正式产物上使用 `dev-hooks`：不要用它构建或覆盖正式候选、待发布的 `target/release/` 产物或 `.release/` 证据，也不要在正式安装实例上运行带该 feature 的 exe。确需 release 级台架时，只在隔离的 `CARGO_TARGET_DIR` 中给 native 显式开启；这类产物不得分发，发布字节白名单扫描与打包器会拒绝它。
- `.release/` 是被 git 忽略的本地历史发版证据区，不是构建目录。不要在 `.release/` 或任何旧构建产物上执行重建/覆盖；`target/release/` 也需要在确认可重建后再运行 `build-release` / `verify`。

### 常见 `cargo -p` 用法

`-p` 接包名（不是目录名或产物名）：native 的 8 个包是 `minicard-core`、`minicard-shell`、`minicard-ui`、`minicard-draw`、`minicard-menu`、`minicard-cards`、`minicard-mainui`、`minicard-bin`；壳是 `mini-card`；编排器是 `xtask`。

```powershell
cargo build -p minicard-bin                         # 只编 native（debug）
cargo build -p mini-card                            # 只编壳（debug）
cargo check -p minicard-draw                        # 快速检查单个 crate
cargo test -p minicard-core                         # 只跑 core 的测试
cargo test -p minicard-core --lib                   # 只跑 core 的库内单测
cargo test -p minicard-bin <测试名过滤> -- --nocapture   # 只跑某包中匹配的测试并显示输出
```

`-p` 只缩小编译/测试范围，方便迭代；它不改变两进程的 feature/构建顺序，不提供 release 内嵌自检，也不替代 `cargo xtask test` 的最终全量门禁。完整 release 仍用 `cargo xtask build-release`。

### 关于 `src-tauri/` 目录名

本批保留 `src-tauri/` 目录。包的对外身份早已是 `mini-card`（二进制 `mini-card.exe`），目录名只是历史沿革，并不表示仍依赖 Tauri。改名会波及路径、历史工具和已有产物引用，带来大范围机械改动（churn），而且当前工作树已有未提交改动，此时更名的收益抵不过冲突与回归风险；评估为**低紧迫度**。若将来要做，应作为独立的纯改名变更，在稳定期连同脚本一起更新。本次只让新构建统一到根 workspace（输出不再默认假设旧目录下的构建路径），不把保留目录名当作任何实测收益。
