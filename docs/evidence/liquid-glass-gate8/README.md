# Gate 8 · 收口 / 发布准备记录

> 日期：2027-01-01（Asia/Shanghai）
>
> 状态：**收口/发布准备完成（文档、清理审计、性能与回退报告、灰度策略、自动门禁汇总）；未升级版本号、未打包、未发布、未 commit；不改动用户运行中的 release 实例与 `%APPDATA%`。** 发布前仍需完成的外部验收项见 §7；因此本轮**不宣称「生产液态完成」**。

## 1. 清理与边界审计

- **仅 debug/dev-hooks/测试可见的液态台架能力**（正式 release 不编译/不读取）：
  - `MC_LIQUID_INJECT`（`start-fail-once` / `register-fail-once` / `die-after-renders:N` / `consumer-fail-once`，`#[cfg(any(debug_assertions, feature = "dev-hooks"))]`）；
  - `MC_LIQUID_PERF`（性能计量；`PerfTracker::new` 在非 debug/dev-hooks 分支为编译期常量 `false`，不编入环境变量字符串；正式 release 不创建 query/不积累样本）；
  - `MC_LIQUID_DUMP_DIR` / `MC_LIQUID_STATS_ONLY` / `MC_MAINUI_DUMP_SEQ` / `MC_MAINUI_DUMP_N`（dump/逐帧读回，均 debug/dev-hooks）；
  - `MC_TRAY_MENU_DEMO` / `MC_SHELL_EXIT_AFTER_MS` / `MC_ALLOW_MULTI`（壳验收，仅 debug）；`MC_DOCK_MENU` / `MC_DOCK_SWEEP` / `MC_AUX_SCRIPT` 等旧 dev-hooks（`minicard-bin` 仅 `dev-hooks` feature/debug）。
  - `perf_probe_surface_and_blur_gpu_time` 为 `#[ignore]` 手动测试，不进默认门禁/发行产物；`tools/shaders/compile_liquid_glass.ps1`、`.oil-ui/` 合成底夹具与本地证据脚本不进发行（`.oil-ui/`、`tools/verify/` 均在 `.gitignore`）。
- **非 dev-hooks release 构建隔离审计**：使用独立 `CARGO_TARGET_DIR=.oil-ui/gate8-release-target` 构建 `cargo build --release -p minicard-bin --locked` 与 `cargo build --release -p mini-card --locked`（不覆盖 `target/release` 正式产物）。
  - `minicard-bin.exe`（非 dev-hooks release）字符串扫描 `MC_LIQUID_INJECT|MC_LIQUID_PERF|MC_LIQUID_DUMP_DIR|MC_LIQUID_STATS_ONLY|MC_TRAY_MENU_DEMO|MC_SHELL_EXIT_AFTER_MS|MC_MAINUI_DUMP_SEQ|MC_DOCK_MENU|MC_AUX_SCRIPT|MC_DOCK_SWEEP`：**0 命中**；剩余 `MC_` 仅既有的 `MC_CONFIG_DIR` / `MC_LEGACY_CONFIG` / `MC_LIVE_INSTANCE`（配置隔离/兼容开关，非本轮液态台架）。
  - `mini-card.exe`（非 dev-hooks release）同口径扫描结果：**0 命中**；`MC_` 字符串同样仅剩 `MC_CONFIG_DIR` / `MC_LEGACY_CONFIG` / `MC_LIVE_INSTANCE`（核心配置隔离/兼容开关；`MC_ALLOW_MULTI` 等壳验收钩子仅在 debug 编译）。
- **默认配置与运行实例边界**：配置文件默认仍 `[liquid_glass] mode = "classic"`（未写节/缺省同样经典）；本轮所有测试使用隔离 `MC_CONFIG_DIR`/独立 target，用户运行中的 `target/release/mini-card.exe` + `%APPDATA%\mini-card\native\0.1.7\minicard-bin.exe` 未被重启/覆盖，`%APPDATA%\mini-card\settings.toml` 未修改。
- **工作树**：本轮改动未 commit/push；`.oil-ui/` 本地实验脚本/截图/证据原始 dump 保持 ignored。

## 2. 用户文档与许可清单

- 根 `README.md` 新增「可选：液态玻璃（开发/灰度，默认关闭）」小节：配置示例（`[liquid_glass] mode/recipe_version/intensity/enabled_roles`，`preview` 角色说明）、手动回退（`mode="classic"` 或删除节）、GPU-only 隐私说明、自动回退与已知限制（`preview` 的 WDA 全局性、待最终验收项）；不宣称已发布默认开启。
- `docs/development.md` 更新：Gate 7 `preview` 角色与壳进程 `PreviewAll`/`MenuOnly` 运行时作用域、主窗 WDA 恢复边界、预览宿主/40ms timer/指针交互说明、台架命令（`MC_MAINUI_PAGE=desk|dock` + `MC_MAINUI_DUMP_SEQ` + `MC_LIQUID_DUMP_DIR`）；Gate 3–6 加固轮台架环境变量与 `MC_LIQUID_STATS_ONLY` 说明；`stats.txt` 新字段（`perf_*` / `runtime_thread_cpu_ms`）。
- `docs/liquid-glass-progress-summary.md` / `docs/plans/2026-12-28-liquid-glass-production-implementation.md`（§10.7–§10.9）/ `docs/plans/2026-12-26-execution-roadmap.md` / `docs/README.md` 索引同步 Gate 7/Gate 8 进度。
- **许可**：仓库仍为 GPL-3.0（`LICENSE` 未改）；本轮未新增任何第三方 crate（`Cargo.toml` / `Cargo.lock` 未改）。液态玻璃为独立自写 Rust/HLSL 实现，不复制 OpenGL/OSS 原型源码；参考截图与 `oss-prototype` 仅本地 `.oil-ui` 研究、不进入发行；天气/字体等既有数据来源与许可声明不变（见根 `README.md`）。

## 3. 性能与回退报告（汇总）

| 项目 | 结果 | 证据 |
|---|---|---|
| 静置（渲染线程） | **0.347% 单核**（62.5ms / 18.006s，≤0.5% 预算）；WGC 1.06 次/s（`cur_interval_ms` 深静置 1000ms）；`frames_changed/renders/blur` 启动后不变 | Gate 3–6 加固轮 §3.4 |
| 静置（整应用，九卡+Dock） | 8.6–11.2% 单核；classic 基线同样 ~9–11%（既有九卡动画约 63 次/s 重绘），**未达 §7.1 整应用 0.5% 绝对值**，属既有基线问题需另优化 | Gate 3–6 加固轮 §3.4 |
| 交互（Dock 连续悬停 15s） | 运行线程 CPU 单拍 p50 0.119 / **p95 0.604ms**（<2.0ms）；GPU pass p50 0.012 / **p95 0.025ms**（<4.0ms）；首轮 8.73ms 为 `End(t1)` 未 Flush 口径假象已修正；离屏微基准 surface p50 0.015/p95 0.056ms、blur p50 0.401/p95 0.664ms | Gate 3–6 加固轮 §3.1–3.3 |
| 资源 | 静置 20s：WorkingSet 162.4→162.9MB、句柄 2214→2245（无单调增长）；未做 30 分钟 soak | Gate 3–6 加固轮 §3.1（旧记录） |
| 自动回退-故障注入 | 4 例（启动失败/注册失败/运行线程失败/消费端硬错误）→ 回退经典 → 5s 退避恢复（消费端 3s 宽限）；最终 10 表面 healthy/0 fallback | Gate 3–6 加固轮 §2 |
| 自动回退-角色关闭/未启用 | `preview` 关闭（`enabled_roles=["card"]`）：无预览运行时/统计，主窗经典逐帧路径不变；`card`/角色未列同理不注册该角色表面 | Gate 7 §2.4；Gate 3–6 记录 |
| 非 dev-hooks release 冒烟 | 隔离 release 构建 `minicard-bin` + 受控合成底：运行时启动 + 10 表面共享采集，退出码 0，无回退/失败/线程退出日志（live 路径）；`mini-card` 非 dev release 只做隔离编译与字符串审计（运行中的用户 release 壳占单实例锁且 release 无 `MC_ALLOW_MULTI` 隔离开关，未另起 release 壳实例；Gate 7 壳预览由隔离 debug 壳实证） | Gate 3–6 加固轮 §4.1；本文件 §1 |

## 4. 灰度与回退策略

- **开关**：`settings.toml` 顶层 `[liquid_glass]`：`mode = "classic" | "auto"`（默认 `classic`）、`recipe_version = 1`、`intensity` 0.6–1.3、`enabled_roles = [...]`。`recipe_version` 不匹配按经典回退。
- **推荐灰度顺序**：`card`（九类桌面卡）→ `dock` → `panel`（通知/音频/网络/电量）→ `menu`（Dock 右键菜单 + 壳托盘菜单）→ `preview`（主界面 Desk 卡堆 / Dock 预览条）。每一步只增加对应角色到 `enabled_roles`，重启/现有配置热载后检查该角色与既有角色无回归。
- **自动回退**：WGC 启动/捕获失败、WDA 排除失败、注册/挂接失败、设备丢失/健康检查失败、LUID 不一致、消费端硬错误持续 3s、越界等 → 该运行时整类回退经典 WUC 并 5s 退避重建；预览/菜单逐表面禁用时保留经典路径（主窗/窗口位置/前景/交互不变）。
- **手动回退**：删除 `[liquid_glass]` 或 `mode = "classic"`（整类经典）；单独删 `enabled_roles` 里的角色（该角色经典，其余不受影响）；`preview` 关闭会自动停壳进程预览运行时并恢复主窗 WDA。旧配置/旧版本二进制忽略未知节，回退无需回退用户数据/布局。
- **风险边界告知**：`preview` 开启且主窗可见时主窗被 `WDA_EXCLUDEFROMCAPTURE`（防自采样），此时 live 进程 WGC 也看不到主窗；关闭预览/主窗隐藏/离开预览页立即恢复。发布前需确认该边界可接受或实现分区遮罩替代。

## 5. 自动化门禁（本轮最终复跑）

| 命令 | 结果 |
|---|---|
| `cargo test -p minicard-core --lib liquid_glass --locked` | **22 passed / 0 failed**（含 Preview 配方 == Card 断言、`SurfaceRole::ALL` 5 角色全矩阵） |
| `cargo test -p minicard-mainui --locked liquid_preview_keys` | **1 passed**（预览 key 唯一且与 Dock key 不冲突） |
| `cargo test -p minicard-shell --lib liquid::runtime --locked` | **1 passed**（故障注入解析单测） |
| `cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1` | **7 passed / 0 failed / 1 ignored**（Gate 2–6 GPU golden 原样通过；ignored 为手动性能探针） |
| `cargo test -p minicard-shell --lib liquid::tests::perf_probe_surface_and_blur_gpu_time --locked -- --ignored --nocapture --test-threads=1` | **1 passed**（性能微基准，手动） |
| `cargo test -p minicard-bin --locked liquid_host` | **8 passed / 0 failed** |
| `cargo test -p mini-card --locked tray_menu_native` | **8 passed / 0 failed / 1 ignored** |
| `cargo test -p mini-card --locked tray_menu_native::tests::smoke_tray_liquid_menu_registers_renders_and_disables -- --ignored --nocapture` | **1 passed**（Gate 6 托盘菜单真实桌面冒烟回归） |
| `cargo check --release -p minicard-shell -p minicard-bin -p minicard-mainui --locked` | **通过，0 warning** |
| `cargo check -p minicard-bin --features dev-hooks --locked` | **通过** |
| `cargo check -p mini-card --locked` | **通过，0 warning** |
| `cargo build --release -p minicard-bin --locked` + `cargo build --release -p mini-card --locked`（隔离 `CARGO_TARGET_DIR`） | **通过**（见 §1 清理审计；release 二进制字符串扫描 0 命中） |

未重跑全量 `cargo xtask test`：既有测试桌面环境探针仍在（`minicard-bin` 可见 explorer 窗口集合 / AUMID 图标缓存 `os error 183`；`minicard-core` 回收站图标提取失败），与本轮改动无关，但发布前需在合适桌面会话清掉并跑通全量门禁。

## 6. 证据索引

- [Gate 0 捕获/共享纹理台架](../liquid-glass-gate0/README.md) — 有条件 GO、预算基线。
- [Gate 2 HLSL/CPU golden](../liquid-glass-gate2/README.md) — 逐像素对齐 ≤1 码值。
- [Gate 3 运行时 + weather 首卡](../liquid-glass-gate3/README.md) — 运行时/回退/四轮独立验收。
- [Gate 4 九卡](../liquid-glass-gate4/README.md) / [Gate 5 Dock](../liquid-glass-gate5/README.md) / [Gate 6 面板菜单](../liquid-glass-gate6/README.md)。
- [Gate 3–6 工程加固轮](../liquid-glass-gate3-6-hardening/README.md) — 故障注入、性能计量修正与优化、壳托盘入口、release 冒烟。
- [Gate 7 主界面预览](../liquid-glass-gate7/README.md) — 预览接入、首帧经典→液态对比、指针交互、关闭角色回退、WDA 边界。
- 本文（Gate 8）— 清理/文档/许可/性能回退/灰度/门禁汇总。

## 7. 发布前仍需完成的外部验收项（不得宣称生产液态完成）

1. 真实壁纸/照片/视频、浅/深主题下九卡/Dock/面板/菜单/主界面预览的人工观感与最差可读性确认（用户指定视觉最后统一调整；尚未经用户验收）。
2. 30 分钟 soak（GPU/CPU 内存、句柄、纹理无单调泄漏）、30s 静置整应用 CPU 绝对值（受既有九卡动画基线拖累未达）与卡动画/刷新节拍优化。
3. DPI 100%–200%、多屏/混合 DPI 实拍；动态高度面板（网络页列表↔密码页）逐帧；真实鼠标 hover/点击/拖拽/滚动、IME/失焦；托盘菜单物理右键入口。
4. Gate 7 预览：真实桌面/视频下观感、指针逐帧视觉、窗口拖动缩放/切页滚动逐帧、非 dev release 像素实拍、`PreviewAll` WDA 边界确认或替代方案、独立复验。
5. 测试桌面环境探针清理后的全量 `cargo xtask test` 全绿、正式版本号/打包/发布说明/Git 提交与发布（由用户决定）。
