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
- Gate 3/4/5/6 起可选的液态运行时：`settings.toml` 顶层 `[liquid_glass]`（`mode = "auto" | "classic"`，默认 `classic`；`recipe_version = 1`；`intensity` 0.6–1.3；`enabled_roles = ["card"]` / `["dock"]` / `["panel"]` / `["menu"]` / `["card","dock","panel","menu"]` 等）。缺省或 `classic` 时不启动任何捕获/运行时，窗口行为与旧版完全一致。**Gate 4（2026-12-31）`enabled_roles = ["card"]` 接入九类受管桌面卡**（Performance/Disks/Clock/Weather/NetRate/Pomodoro/Music/Calendar/Todo；不含独立 `Notify` 与面板）；**Gate 5 第一轮新增 `dock` 角色**：`["card","dock"]` 时九卡 + Dock 底部玻璃条共 10 表面共用同一个 `LiquidGlassRuntime`（独立渲染线程 + 一次 WGC 主屏采集 + 对全部自有顶层窗设 `WDA_EXCLUDEFROMCAPTURE`）；只写 `["card"]` 时 Dock 保持经典 WUC，只写 `["dock"]` 时仅 Dock 走液态。每张卡按内容密度取 `CardDensity::{Dense,Regular,Compact}` 的 `TextFirst` 配方（仅吸收/清晰权重/护栏/边光微调，同 `frost_sigma_dip`）；Dock 取 `SurfaceRole::Dock` 的 `IconFirst` 配方（Clear σ=8.0 / Deep σ=9.0），运行时按 σ 排序分组共享霜化（10 表面每变化帧 2 次 blur）。Dock 使用固定最大条宽纹理（`bar_w_max × bar_h`，`offset_px` 定位到窗口底部条区域）+ `active_rect_px` 活动条矩形（悬停 `ease` 在 `bar_w0 ↔ bar_w_max` 居中展开；`ShaderUniforms` `g1.xy`=活动半宽高、`g11.xy`=活动中心、`g0.xy`=纹理尺寸），`capture_shift_px` 补偿自动避让根偏移；这些走 `update_style` 不重建纹理。`Gfx::set_liquid_destination_dip` 只把纹理铺到玻璃条区域；Dock 液态激活时 `paint_inner` 跳过经典 veil/描边。鼠标悬停不驱动卡片液态高光（不调用 `set_interaction`；`Gfx.hover` 只保留既有 D2D 前景控件态，用户 2026-12-31 指示）；Dock 例外：指针压在条内/按住/拖拽排序时送 `set_interaction` 驱动水线/倒角 boost 与指针湿润光斑（值不变不调/不 signal）。Dock 完全下潜（`slide≈1` 且不可交互）时撤销其表面，回浮重新注册；任何失败自动整类回退经典背板。空闲门控依赖 `SetMinUpdateInterval` 自适应节流（变化后 2s 内 16ms / 静置 500ms / 静置满 5s 后 1000ms）+ 64×36 派生摘要探针（静置帧直接从 WGC 帧纹理建 SRV 做探针，不再每帧整张 `CopyResource`，确认 changed 才拷入 `capture_tex`；只回读「有没有变」，不读回画面像素），先非阻塞 Acquire 成功再跑霜化，详见 [Gate 3 首通记录](evidence/liquid-glass-gate3/README.md)、[Gate 4 第一轮记录](evidence/liquid-glass-gate4/README.md) 与 [Gate 5 第一轮记录](evidence/liquid-glass-gate5/README.md)。**Gate 6 第一轮（2026-12-31）新增 `panel` / `menu` 角色**：通知/音频/网络/电量面板作为 `SurfaceRole::Panel`（`TextFirst`）——通知面板固定 360×460 整窗，音频/网络/电量用固定最大高度纹理（360/360/140 DIP）+ 底部活动矩形（当前窗口高映射到纹理底部，`offset_px` 与 `active_rect_px` 走 `update_style`；`Gfx::set_liquid_bottom_anchored` + `set_liquid_keep_on_resize` 让窗口原地 resize 保留消费者）；运行时越界检查只看活动矩形；面板只在可见/开合动画中注册，`paint_inner`（通知经 `card_chrome`）液态帧跳过经典 veil/外描边。Dock 右键菜单通过 `minicard_menu::set_liquid_host` 的 `MenuLiquidHost/MenuLiquidSession` 桥接在模态期间注册 `SurfaceRole::Menu`、挂接并等待首帧（≤60ms，超时保持经典、首帧到达补画），关闭前注销；`paint_sheet` 跳过 62% 暗纱/描边，hover/禁用降权/danger 不变。壳进程托盘菜单用 `LiquidGlassRuntime::start_for_menus()`（不批量设全进程 WDA，仅对新注册菜单窗设 WDA）+ `tray_menu_native::prepare_for_config` 幂等启停（**规格单测 + ignored 壳运行时/菜单桥接冒烟通过；真实托盘图标入口/完整壳集成未实跑**）。面板/菜单 dump：`panel_notify_frame.bgra` / `panel_audio_frame.bgra` / `panel_network_frame.bgra` / `panel_battery_frame.bgra` / `menu_frame.bgra`。dev-hooks 另提供 `MC_DOCK_MENU="<x_dip>,<y_dip>[,<hold_ms>]"` 自动派发 Dock 右键并延时 Esc 收起（不移动真实鼠标），面板可用 `MC_AUX_SCRIPT="<ms>:notify-open"` / `audio-open` / `aux-open:network|battery` 打开。证据见 [Gate 6 第一轮记录](evidence/liquid-glass-gate6/README.md)。隔离调试可用 `MC_CONFIG_DIR` + `MC_LIVE_INSTANCE=<后缀>` 跑第二份 live，不会碰用户配置/正在运行的实例；`MC_LIQUID_DUMP_DIR`（仅 dev-hooks）把统计写到 `stats.txt`（含 `surfaces_registered / frost_blur_passes / style_updates / interaction_updates / producer_timeouts`）、捕获帧与每张表面纯液态纹理写到 `capture_frame.*` / `surface_shared_frame_<i>.*`、每张卡的实际呈现帧写到 `card_frame_<Kind>_<id>_<hwnd>.*`、Dock 呈现帧写到 `dock_frame.*`、面板/菜单呈现帧写到 `panel_*_frame.*` / `menu_frame.*`。真实交互桌面才允许 WGC `CreateForMonitor`；受限/非交互会话会启动失败并按 5s 退避保持经典。
- 工程加固轮（2027-01-01）新增仅 debug/dev-hooks 的台架环境变量（正式 release 不读取、不生效）：
  - `MC_LIQUID_INJECT`（one-shot 故障注入，验证回退经典 + 5s 重试恢复）：`start-fail-once` / `register-fail-once` / `die-after-renders:<N>` / `consumer-fail-once`（消费端硬错误走 3s 宽限重建）。
  - `MC_LIQUID_PERF=1`：`stats.txt` 追加 `perf_*` 字段——`perf_gpu_*_ms` 为 D3D11 timestamp query 量的液态 GPU pass（拿到首个 key 后开始，不含等锁；`End(t1)` 后立即 `Flush` 防止等待被算进 pass；p50/p95/max），`perf_cpu_*_ms` 为运行线程单拍工作段 CPU 耗时（等待唤醒之后）。只有发生 changed/dirty 渲染的拍才采样。另始终有 `runtime_thread_cpu_ms`（`GetThreadTimes` 当前渲染线程累计 CPU），用于隔离量液态线程自身开销。
  - `MC_LIQUID_STATS_ONLY=1`（配 `MC_LIQUID_DUMP_DIR`）：只写运行时 `stats.txt`，跳过 `capture_frame/surface_shared_frame/card_frame/dock_frame/panel_*_frame/menu_frame` 所有画面落盘，避免性能测量被 staging 读回/写盘污染。
  - 壳进程（仅 debug 构建）：`MC_ALLOW_MULTI=1` + 隔离 `MC_CONFIG_DIR` 起第二壳；`MC_TRAY_MENU_DEMO="<delay_ms>[,<hold_ms>]"` 延时向壳窗投递与真实托盘右键相同的 `WM_APP_TRAY`（`WM_CONTEXTMENU` + uID），走真实 `on_tray_callback → tray_icon_rect → tray_menu_native::toggle → run_blocking` 路径，菜单出现 hold_ms 后自动 Esc；`MC_SHELL_EXIT_AFTER_MS=<ms>` 到点 `shell::request_exit()` 正常落盘退出。壳进程启动现会 `minicard_shell::log::init` 到 `%TEMP%\minicard-native.log`，`minicard_shell::mlog!`（托盘菜单/液态桥接）日志不再在 release 静默丢失。证据见 [Gate 3–6 工程加固轮](evidence/liquid-glass-gate3-6-hardening/README.md)。
- **Gate 7 主界面玻璃预览（2027-01-01 第一轮）**：`enabled_roles` 新增 `"preview"`（`SurfaceRole::Preview`，配方与真实 `Card` 同源；`["card","dock","panel","menu","preview"]` 才四类桌面角色 + 主界面预览全开；只写 `"preview"` 仅主界面预览走液态）。主窗仍是不透明实色面板 + 原有排版，不改成透明整窗；只有预览区同源接入：
  - `Desk` 页卡堆当前可见的卡片（最多 3 张）注册 `SurfaceRole::Preview` 表面（按卡种密度分档）；`Dock` 页预览 Dock 条注册 `SurfaceRole::Dock` 表面。
  - 壳进程按需持有 `LiquidGlassRuntime`（`PreviewAll` 作用域：`start()` 会 WDA 排除本进程全部可见顶层窗，防主窗/预览自采样；离开预览页/主窗隐藏/关闭 preview 角色即停运行时并**恢复主窗 WDA_NONE**；与 Gate 6 托盘菜单共用同一壳进程运行时并按作用域协调，菜单模态期间不切换）。注意：预览开启时主窗被 WDA 排除是全局的——此时 live 进程捕获桌面也看不到主窗（已知边界，见 Gate 7 证据）。
  - 主窗 `Gfx` 新增多预览消费者 `bind_preview_liquid(key, channel)` / `draw_preview_liquid(key, dst)`：在原有圆角 clip / 卡片缩放变换内铺同源液态纹理；成功铺上时 `card_chrome` / Dock `paint_inner` 自动跳过经典 veil/描边；未启用/回退/尚无帧时 `draw_preview_liquid` 返回 false，主界面完全走原经典 WUC 预览路径（逐像素不变）。指针在预览卡/Dock 条上移动经 `set_interaction` 驱动同一套湿润光斑/高光；40ms 预览 timer 只检查运行时 serial/fallback 是否更新，有新帧才重画（静置不重绘）。
  - 隔离 debug 壳验收：`MC_ALLOW_MULTI=1` + 隔离 `MC_CONFIG_DIR` + `MC_MAINUI_PAGE=desk|dock` + `MC_MAINUI_DUMP_SEQ=<dir>` + `MC_LIQUID_DUMP_DIR=<dir>`；支持 `MC_SHELL_EXIT_AFTER_MS` 自动退出。证据见 [Gate 7 记录](evidence/liquid-glass-gate7/README.md)。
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
