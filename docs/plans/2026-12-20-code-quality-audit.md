# Mini Card 代码质量审计与结构优化建议（只读）

> 审计日期：2026-12-20（Asia/Shanghai）
> 基线：`HEAD = 7afc4e5`，工作树开始审计前只有既有未跟踪文件 `docs/plans/2026-12-19-glass-feel-calibration.md`。
> 性质：**只读审计**。没有修改任何源码、Cargo 清单、构建产物或那份玻璃刻度方案；本文件是唯一新增文件。
> 范围：104 个 `.rs`（约 8.0 万行，含约 1.8 万行内联测试）+ `tools/verify/` + 构建/文档布局。
> 方法：源码全量交叉引用、`cargo test` 实跑、对现有 release exe 做字节扫描、Python 统计重复块/长度/依赖锁差异。环境未安装 `cargo clippy`，未做 Clippy 级 lint。

## 实施状态（2026-12-24 追加标注）

> 下方审计原文保留为历史证据；此处只追加各批次的最终实施状态，不改写原审计结论。
>
> 图例：✅ 已完成并验收　｜　◐ 主体完成，有明确保留项　｜　⬜ 未做

| 批次 | 状态 | 实施提交 | 说明 |
|---|---|---|---|
| **Batch 0：立刻可做的小修** | ✅ 已完成 | `814d4f7` | 一次性保护、空跑测试改 `#[ignore]`/系统字体重标定、发版工具小修与过期注释/Cargo 元数据更新均落地；后续最终门禁 0 failed。 |
| **Batch 1：release 卫生** | ✅ 代码/工具侧已完成 | `814d4f7` | 建立默认关闭的 `dev-hooks` 边界，probe/取证开关从默认 release 路径移出；`tools/verify/mc_release_scan.py` 及测试落地。按硬约束未重建、未覆盖封存的 0.1.7 release，因此未对旧封存二进制重新做发布级扫描。 |
| **Batch 2：构建与文档** | ✅ 代码/文档侧已完成 | `814d4f7` | 根 Cargo workspace + 单 lockfile + 统一 lints/release profile；`cargo xtask check/test/build-release/verify` 固化入口；`build.rs` native 新鲜度校验；`docs/README.md`、`docs/development.md`、归档 runbook 与 README 开发说明已补。`src-tauri` 更名仅按计划评估、未实际重命名。新 release 重建/E2E 属发版动作，未执行。 |
| **Batch 3：去重与边界** | ✅ 已完成并验收 | `4f653ce` | 卡片 chrome/文本工具统一；Dock 纯逻辑与图标缓存/提取共享到 core（含 shell 回退与并发保护）；notify 分组单一模型；live overlay host 与 Gfx 重建材质单点化；`minicard-ui` 删除零调用原语。两轮独立验收与 11 项静态像素探针通过。小保留：`minicard_ui::Rect` 与 `draw::layout::Rect` 两套类型仍并存（被使用的原语保留，未强行统一）。 |
| **Batch 4：拆巨模块** | ◐ 主体完成，部分深化保留 | `4f653ce`、`c83791b` | `live.rs`、`notify.rs`、`native_main.rs`、`mainui` 的 `desk`/`state`/持久化映射、`core` 的 `sysstatus`/`store` 均已拆成子模块并删大量死 API；`live` 的 13 个 static 收进 `LiveRuntime`，overlay host 与真实窗口测试落地。保留项：① `live/runtime.rs` 的 `run()` 仍约 1,458 行，剩余窗口交互 static 未全量迁入 Runtime；② `MainState` 仍为扁平字段，未拆 persisted/derived/ui/modal 子结构（避免与壳侧约 160 处访问及玻璃体感方案冲突）；③ 未做真实桌面手工验收、未重建 release/E2E。 |

**结论：** Batch 1–3 已完成；Batch 4 的大文件拆分与死代码清理主体已完成，只保留上述两项结构性深化和发布级手工验收。完整改动、测试计数、独立验收关闭项与约束核对见 [代码质量清理总结](../code-quality-cleanup-batches-3-4.md)。

---

## 0. 基线事实（可复现）

| 清单 | passed | failed | ignored | 备注 |
|---|---:|---:|---:|---|
| core | 103 | 0 | 4 | 运行时长的真环境用例如系统通知库被 ignore |
| mainui | 95 | 0 | 0 | |
| bin | 102 | 0 | 1 | 1 个真实把 QQ 拉到前台的用例被 ignore |
| draw | 113 | 0 | 0 | 其中 10 个是空跑（见 §1.2） |
| cards | 212 | 0 | 0 | 其中 2 个是空跑（见 §1.2） |
| menu | 13 | 0 | 1 | 需要真实桌面的弹窗用例 |
| shell | 8 | 0 | 0 | |
| ui | 5 | 0 | 0 | |
| src-tauri | 41 | 0 | 1 | |
| **合计** | **692** | **0** | **7** | 与 0.1.7 发版门禁计数一致 |

- 仅有 3 条非 linker 的编译 warning：`minicard-cards/src/clock.rs:410` 测试辅助 `at` 未使用、`minicard-draw/src/layout.rs:596` 测试常量 `R` 未使用、`minicard-core/src/notify_launch.rs:405` 测试函数名非 snake_case。
- 代码规模最大的 6 个文件：`live.rs` 11,472 行、`notify.rs` 4,976 行、`native_main.rs` 3,442 行、`store.rs` 2,921 行、`sysstatus.rs` 2,399 行、`dock.rs`（cards）2,171 行。
- 内联测试模块约 18,244 行，占 Rust 源码约 23%；大量纯函数、布局/动画/几何用确定性单测钉住，这是项目的明显优点。
- release 钩子扫描对象是现有的 `native/minicard-bin/target/release/minicard-bin.exe`（构建于 2026-12-19 20:12:49）与 `src-tauri/target/release/mini-card.exe`。`dc0333f..HEAD` 没有任何 `.rs`/`.toml` 变化（只有文档和校验脚本），Rust 源码与该产物对应；审计没有重建 release。

---

## 1. 优先处理的问题（高影响、证据确定）

### 1.1 [P1 / 高] `minicard-bin` 的 release 仍带大量取证/验收钩子和整套 probe 代码

**事实（字节扫描 + 源码交叉确认）：**

- 非测试 native 源码里用 `env::var*("MC_...")` 读取的开关共 **62 个不同名字**；现有 release `minicard-bin.exe` 里能扫到 **60 个**，只有 `MC_AUDIO_PANEL`（唯一被 `#[cfg(debug_assertions)]` 包住的，`live.rs:6470`）和测试专用的 `MC_EVIDIR` 不在。
- 这 60 个里：`probe.rs` 占 20 个；其余 40 个在 `live.rs` / `main.rs` / `appwin.rs` / `display.rs` / `composition.rs` / `text.rs` / `config.rs` / `store.rs` 等正常代码路径。扣除发版记录声明保留的 `MC_CONFIG_DIR`、`MC_LIVE_INSTANCE` 和文档化的回退开关 `MC_LEGACY_CONFIG`，**仍有约 37 个调试/取证开关编进了 release**。
- 这些不是“死字符串”，其中不少在正常 `--live` 主循环里每帧/每秒读取并真实生效：
  - `MC_DOCK_RM`（`live.rs:6416-6433`）：2 秒后按 index 删除真实 `cfg.dock.items` 并 `save_cfg`。它**没有**兄弟钩子那样的 `DONE` 一次性保护，`MC_DOCK_RM=0` 会在后续每轮循环继续删除当前第 0 项，直到尾部被删空，且反复写盘。
  - `MC_DOCK_DROP=<路径>`（`live.rs:6435-6446`）3 秒后把任意路径写进 Dock 并落盘；`MC_DOCK_CLICK` 模拟点击；`MC_DOCK_SWEEP` / `MC_DOCK_DEMO` / `MC_DOCK_DRAG` 驱动交互演示。
  - `MC_AUX_SCRIPT`（`live.rs:6537-6665`）从环境变量读取脚本驱动辅助面板；`MC_AUX_PANEL`、`MC_AUX_TRACE`、`MC_AUX_DUMP_SEQ` 等成组存在。
  - `MC_TEST_DRAW_ERR`（`live.rs:5058`）注入一次绘制失败；`MC_DOCK_SLOW`（`appwin.rs:683`）、`MC_DOCK_ACTIVATE_HIDDEN`（`:730`）、`MC_REFRESH_HZ`（`display.rs:195`）、`MC_FORCE_DPI`（`main.rs:696`）、`MC_SS`（`live.rs:55`）、`MC_DOCK_HZ`（`live.rs:9988`）、`MC_FPS_LOG`、`MC_DRAW_LOG`、`MC_CAL_DEMO_MS`、`MC_FLIP_DEMO`、`MC_WUC_TIME`（`composition.rs:1051`）、`MC_DBG_WEIGHT`（`draw/src/text.rs:304`）等。
- 入口 `minicard-bin/src/main.rs:20` 无条件 `mod probe;`；`main.rs:369-464` 分发二十多个 `--probe` 生成器，`:600-659` 还有 4 个直接操作真实窗口/通知的 CLI 验收入口（`activate-app`、`click-app`、`notify-activation`、`window-content`）。`probe.rs` 1,543 行、27 个 `MC_*` 读取，`windows-numerics` 也只被它使用。release exe 中能扫到 `--probe` 及这些入口字符串。
- `probe.rs` 中的 `MC_*` 还包括 `MC_NOTIFY_MULTI/MAIL/MANY/SCROLL_PX/STATE/EXPANDED/MOTION/DUMP_FRAME`、`MC_DISKS_N`、`MC_CAL_DATE/...`、`MC_DOCK_NOICONS/INSERT/NOTIFY_DEMO` 等造数/取证开关。
- `main.rs:790-860` 的手动壁纸捕获/CPU 模糊路径仍调用 `draw::glass::capture/from_wallpaper/blur`，而正式 live 玻璃已经走 `minicard-shell::composition` 的 WUC；这条旧路径现在只剩 probe 使用。

**影响：**

- 发布产物携带验收后门/取证代码，环境变量被父进程或排障脚本误设就可能改真实用户配置（尤其 `MC_DOCK_RM` / `MC_DOCK_DROP`），或让渲染/刷新率/DPI 行为异常。
- 二进制更大、热路径多出多次 `env::var` 查询，且验收/取证逻辑与产品逻辑长期耦合，后续每次改动都要同时维护两套行为。
- 0.1.7 发版清单 §3 的“范围外观察”已如实承认这些原生存取变量存在，门禁只扫了 `MC_AUDIO_PANEL`、`MC_UPDATE_*`、`MC_MAINUI_*`、`MC_ALLOW_MULTI` 等短名单。所以这不是“发版记录造假”，而是**下一版最值得做的 release 卫生债**。

**建议：**

1. 先做一次性清单：逐个标注每个 `MC_*` 属于「保留的产品入口」「必须的 debug 验收入口」「可删除的旧取证」。保留 `MC_CONFIG_DIR` / `MC_LIVE_INSTANCE`（E2E 依赖，发版记录明确保留）；`MC_LEGACY_CONFIG` 随 §1.3 的决策一起定。
2. 把 probe、dump、demo、验收脚本、`--probe`/`--dump` 等全部收进默认关闭的 Cargo feature（如 `dev-hooks`）或独立 dev binary；release 不再编译，`windows-numerics` 随 probe 一起从 release 依赖消失。
3. 正常 live 路径的取证开关统一走一个 `#[cfg(debug_assertions)] mod devhooks`；release 若确需个别性能排查开关，只保留明确列白名单的少数几个，并写进发版清单扫描。
4. 之后把 release 钩子字节扫描扩展为「扫描所有源码中的 `MC_*` 字面量，逐一对照白名单」，而不是只扫固定短名单。加 `MC_DOCK_RM` 的 `DONE` 保护或直接随门控删除。

### 1.2 [P1 / 高（测试可信度）] 至少 12 个“passed”用例实际永远空跑

- `native/minicard-draw/src/text.rs:718-742` 的 `engine()` / `engine3()` 读取 `../assets/fonts/MiSans-*.ttf`；README 已说明 MiSans 自 0.1.6 起从仓库彻底移除，`native/assets` 目录不存在。两个函数找不到文件时只 `eprintln!("跳过…")` 并返回 `None`。
- `text.rs` 的 12 个 `#[test]` 中有 **10 个**调用这两个 fixture，并以 `let Some(te) = engine() else { return };`（或 `engine3()`）直接返回；只有 2 个真正执行的测试（`系统雅黑字面表与字重映射`、`系统字体集覆盖_gb2312_外汉字`）走系统字体路径。这 10 个在 `cargo test` 里全部计为 `ok`。
- `native/minicard-cards/src/disks.rs:481-483` 干脆写成 `fn engine() -> Option<TextEngine> { None }`，注释说旧期望值按 MiSans 标定、系统雅黑量不出同值，所以相关用例“按 text.rs 的既有风格跳过，不 panic”。因此 `磁盘数字串宽度与浏览器一致`（`:502-521`）和 `基线落位只挪半像素以上的相位`（`:548-574`）**永远**空跑，却计入 cards 的 212 passed。
- 另外 `native/minicard-bin/src/live.rs` 的 `gfx_tests` 有 4 个用例（`:10601`、`:10668`、`:10708`、`:10799`）在无窗口/D3D/字体时 `eprintln!("跳过…")` 后直接返回；`gfx_tests` 还引用已删除的 `MiSans-*.ttf` 作为量测字体，而产品实际用 Microsoft YaHei。它们在有桌面的机器上可能部分执行，但缺资源时同样是静默通过。

**影响：** 门禁“692 passed”里至少 12 个不验证任何东西，draw/cards 的真实覆盖被高估；这些残留还绑着已删除的字体资产，后续维护者会误以为字体行为仍受测试保护。

**建议：** 把永久空跑用例改成 `#[ignore = "MiSans 参考字体已移除"]`（让计数诚实），或删除旧期望值并用系统字体重新标定；更好的做法是把 `engine()` fixture 改为 `from_system("Microsoft YaHei")` 并对新基线写断言。`gfx_tests` 缺资源时考虑 `eprintln` + 明确忽略策略，而不是静默通过。

### 1.3 [P1 / 中高] `legacy_config` 回退路径半接好，且回退模式热载失效

- feature `legacy_config` 只定义在 `native/minicard-core/Cargo.toml:52-57`；`minicard-bin`、`src-tauri` 都没有转发。按注释里的 `cargo build --release --features legacy_config` 在应用清单上会报 “package does not contain this feature”，无法产出应用（在 core 清单上开只能编库）。
- 运行时 `MC_LEGACY_CONFIG` 路径确实存在（`store.rs:207-218`，且 `load/save/save_as/ensure_migrated/poll_inbox` 都有分支），但 release 两个 exe 中都能扫到这个变量名。
- `store.rs:1969-1998` 的 `stamp()` 只哈希五个分片文件 + inbox 最大 seq，**不包含旧单文件 `config.toml`**。回退模式下 `config.toml` 才是真源，`live.rs` 依赖 `Config::stamp()` 做热载，因此壳改主题/玻璃/设置等，绘制进程在 `MC_LEGACY_CONFIG=1` 下看不到变化，直到重启。
- 没有任何测试启用该 feature 或设置该环境变量；`config.rs` 里的 `legacy_config_*` 测试只覆盖老文件迁移。

**建议：** 明确取舍：若还要保留“出问题发旧行为”的回退能力，就转发 feature、修 `stamp()` 并补一个回退模式热载测试；否则删掉这条约 60 行的运行时分支及未用的 feature。注意 `merge3_*` 仍被 `write_section` 用于崩溃/手改恢复，不能一起删。

### 1.4 [P2 / 中] `sysstatus` 在 GUI release 的错误路径用 `eprintln!`

- `native/minicard-core/src/sysstatus.rs:1550, 1604, 1815, 1845` 用 `eprintln!` 记录音频/COM 失败。
- 项目自己的 `minicard-shell/src/log.rs:1-8` 写明：GUI 子系统下没有 stderr，日志统一落 `%TEMP%`；`minicard-bin/src/main.rs:7` 确实在 release 使用 `windows_subsystem = "windows"`。
- 第 1815 行尤其矛盾：注释说 COM 初始化失败**不能退出**，要让网络/电量继续工作，紧接着却走 `eprintln!`。按项目自己的口径这至少丢失诊断，也可能让 worker 线程 panic。

**建议：** 给 core 一个可注入的轻量日志回调（壳/绘制进程各自接到 `mlog`），这四处走回调或直接 `minicard_shell::mlog!`；并补一条失败路径单测。

### 1.5 [P2 / 中] `tools/verify` 的几处漂移/危险默认值

- `tools/verify/README.md:10` 写“缺 key 直接失败、不要 genkey”，但 `mc_pack_release.py:5-7,98-118,183-192` 仍保留 `genkey`，且缺 key 的错误信息（`:103`）就是提示去跑 `genkey`。新生成一把 key 签出的 `latest.json` 自带新公钥，只有后面的 `mc_rel_check.py` 才核对它与 `update.rs` 的 `PUBKEY_B64` 是否一致；单跑打包不会拦截。
- `mc_pack_release.py:257-261` 的 `zz.testzip()` 只打印不 assert，但 README:26 把它列为“任何断言失败即非零退出”的校验项。
- 打包进 zip 的 `使用说明.txt` 第 59 行仍写“主界面右上角「添加卡片」是页内面板……点击启用/停用”（`mc_pack_release.py:59`）。当前 0.1.7 已经把卡片库入口去掉，改为桌面页的“显示在桌面”开关（`docs/release-notes-0.1.7.md:5`），说明用户拿到的包内说明与产品不一致。
- `mc_update_e2e.py:118-151,440-456` 默认模式会 `taskkill /T /F` 所有非沙箱路径的 `mini-card.exe` 再重启 release exe；README 已说明，但这对便携副本/用户正在用的实例都生效，默认行为偏激进，建议改成显式 `--stop-existing` 或检测到外部实例就拒绝运行。
- E2E 夹具目录名/默认版本仍硬编码 `0.1.1`（`mc_update_e2e.py:172-178,372`、`mc_update_test_server.py:28,60`），只因 `update.rs` 不解顶层目录名才没炸；升级版本或改解包规则时会变成假通过/假失败。另有小 lint：`mc_update_e2e.py:317` 的 `expect_kw` 参数未使用、`mc_update_test_server.py:21` 的 `threading` 未使用。

这些脚本是发版工具，不是产品运行时代码，但在本轮“junk code”口径内属于应一起清理的漂移。

---

## 2. 已确认的 junk code 清单（按类型）

### 2.1 死代码 / 无人调用的公共 API

以下是全仓交叉引用（含测试）后确认生产零调用或仅测试/探针调用的代表项；未列出的同级别小项不改变结论。

| 位置 | 现状 | 建议 | 级别 |
|---|---|---|---|
| `native/minicard-mainui/src/lib.rs:34-114` | `Host` / `UiMsg` / `probe()` 是 Tauri 时代命令桥；全仓只有 `MockHost` 与自身单测使用，真实桥是 `native_main.rs` 的私有 `WeatherUiMsg` + 直接操作 `MainState`。模块头仍在描述不存在的 `TauriHost`。 | 删除整套 trait/enum/probe 与过时文档；lib.rs 只保留 re-export。 | 中 |
| `native/minicard-mainui/src/data.rs:528-681` | `PreviewData::demo()` 约 154 行，仓库内零调用（注释称仅视觉回归台架用）；若台架仍依赖应移到 feature/tests，不应留在产品库公开 API。 | 移到 tests/feature 或删除；同步清掉 `gpu_name`、`ClockView.weekday0`、`CardView.todo` 这类只写不读字段。 | 中 |
| `native/minicard-mainui/src/data.rs:466-488` | `PreviewData::tick()` 每秒构造完整 `Config::default()` 并跑整遍 `build()`，再只拷贝 7 个动态字段；`ClockView::now()` 被调两次，calendar/lunar 重复算一次即丢，`map_weather` 的 `now` 参数也未用。 | 改成直接的动态字段更新函数，不重新映射卡片/磁盘/天气。 | 中 |
| `native/minicard-mainui/src/state.rs:721-779` | `impl Default for MainState` 内置一组真实用户样式值（`accent: [241,151,194]`、`x:1662,y:240`、绍兴等），仅测试/探针使用，生产由 `from_config` 覆盖。 | 明确测试 fixture 与生产默认；避免把个人配置硬编码进库默认实现。 | 低 |
| `native/minicard-draw/src/text.rs:275-339, 201-272, 548-550` | 真死：`format`、`leading`、`layout`、`family_pcwstr`；`new_weights`/`new` 私有字体加载器无生产调用；`ink_descent` 仅测试；`MC_DBG_WEIGHT` + `eprintln!` 在热点 `format_w` 里。 | 删死与私加载器；`MC_DBG_WEIGHT` 进 debug 门控；probe 迁移到 `format_spec/layout_spec` 后再收掉旧 `layout_mode/layout_cached` 一套。 | 低-中 |
| `native/minicard-draw/src/glass.rs:76-195, 346-386` | 整块 CPU 盒模糊/分数半径/降采样实验只被自身测试/bench 调用；正式玻璃走 `minicard-shell::composition` 的 WUC。整个模块的 `capture/blur/from_wallpaper` 仅被 `bin/main.rs` 的 probe 壁纸分支调用。 | 若不再需 CPU 壁纸探针，整模块可退役（同步去 probe 分支）；若保留作对照实验，移入 feature/bench，不要混在绘制库。 | 中 |
| `native/minicard-shell/src/gfx.rs:147-149, 196-215, 853-856` | `Gfx::new`、`Gfx::new_scaled_with_backdrop` 零调用；`target_bitmap` 由 `allow(dead_code)` 保活但零调用。`factory` 字段的 `allow(dead_code)` 也是过期的（实际被读取）。 | 删未用构造器与 getter，去掉过期 allow。 | 低 |
| `native/minicard-ui/src/lib.rs:125-224` | 只有 `Rect`/`Hit`/`HitTable` 被主界面和壳使用；`Scroll`、`Focus` 与自身测试外零引用；`Rect::inset`、`HitTable::hits()` 也无人用。主界面另写了 `ScrollSpec`。 | 删死原语；长期统一到一套 `Rect`（现在 `minicard_ui::Rect` 与 `minicard_draw::layout::Rect` 并存）。 | 低 |
| `native/minicard-cards/src/netpanel.rs:144` | `Ui.editing: Option<PasswordEdit>` 从未被读取（测试只写），但 `live.rs:3914` 每帧把密码编辑态 `clone()` 进去。 | 删除字段与每帧克隆。 | 低（涉及密码态卫生） |
| `native/minicard-cards/src/perf.rs:34-37,69-80` | `Tokens::{k,r}` 为 CSS 迁移遗留、`bar_w()`、`row_geom()` 已无人调用。 | 删除；`row_geom` 注释同步改掉。 | 低 |
| `native/minicard-cards/src/dock.rs:149,883-893`；`todo.rs:110,113`；`net.rs:64,342-346`；`calendar.rs:312,332`；`notify.rs:985-987`；`glyphs.rs:67` | 只写不读/零调用：`Geo.ease`、转发壳 `paint_audio_glyph`、`row_radius/ck_stroke`、永远 0 的 `arrow_shift` 导致分支成 no-op、`r/nav_r`、`Motion::is_expanded`、`PixelGrid::snap_boundary`（仅测试）。 | 分批删；注意 `holiday_dy` 产品恒 0 仅 probe 可改（`calendar.rs:329,371,578,603`，`probe.rs:913-915`），随 probe 门控一起简化。 | 低 |
| `native/minicard-bin/src/live.rs:454`；`appwin.rs:185-188`；`winevent.rs:69`；`live.rs:9135-9140`；`menu.rs` 全文件 | `CardWin.hwnd` 的 allow 已过期（实际被读）；`is_running()` 零调用；`got && DIRTY.swap(false) \|\| DIRTY.swap(false)` 的 `got` 无效果；`matches_theme_str(ZOrder, ZOrder)` 用 `format!("{:?}")` 比较已派生 `PartialEq` 的枚举；`menu.rs` 只是 9 行 `pub use minicard_menu::*` 兼容层，`live.rs` 仍有 8 处 `crate::menu::`。 | 全是低风险机械清理。 | 低 |
| `native/minicard-core/src/store.rs:103,198,891`；`config.rs:520,525,542,1019`、`:294`；`sysstatus.rs:479,490` | `Role::name`、`section_path`、`save_as`、`bell_center_x` 零调用；`window_size/insert_index_for_x/main_restore` 仅测试；`Dock::snap_size` 被 allow 保活等 C 段未实现功能；`net_bubble_text/power_bubble_text` 仅测试。`config.rs:293-552` 还把 Dock 展示几何算法放在配置模块里。 | 删除真死与未落地预留；Dock 几何单独成模块或归位到 Dock 域。 | 低 |
| `src-tauri/src/native_main.rs:373-419, 3176-3180`；`main.rs:890-893`；`update.rs:142-143`；`examples/` 5 文件 | `hide/show_page/refresh` 注释明确“暂无调用方”，对应 `WM_APP_HIDE/PAGE/REFRESH` 无发送者；`WM_APP_SAVE` 无发送者；`sync_dock(_cfg)` 空函数仍被调用；`examples/dock_probe.rs` 等 5 个 0.1.1/0.1.2 调研探针（约 850 行）仍作为 cargo targets 编译且部分会操作真实播放器。 | 删死 API/消息；探针移出 examples 或删除；`image` 依赖的 `ico/jpeg/bmp` feature 壳侧未用（只解码/编码 PNG，ICO 是自解析）。 | 低-中 |

**明确不算 junk、不要误删：** `#[allow(dead_code)]` 的 `composition.rs:560-564`（`graphics`/`dq` 是保活字段）、`glyphs.rs` 的几何度量字段虽只被测试读但对几何回归有价值（应改为 `#[cfg(test)]` 视图或保留注释，而不是盲删）；`colors::with_theme`、Lift/Darken/ColorMatrix 在玻璃方案里仍被引用；`merge3_*` 仍用于恢复；`native_main.rs` 大量注释里的 Tauri/WebView 对比只是沿革说明，但文档头应更新。

### 2.2 重复实现与漂移风险

| 位置 | 事实 | 建议 |
|---|---|---|
| 卡片玻璃壳 7 份完全相同 | `clock.rs:197-237`、`disks.rs:169-210`、`music.rs:635-673`、`net.rs:203-263`、`perf.rs:115-171`、`todo.rs:206-244`、`weather.rs:229-267`：去掉注释/空白后是**逐行相同的 38 行**（`push_clip` → DrawBitmap → veil `fill_round` → hover/border `stroke_round`）。`calendar.rs:427-497`、`pomo.rs:305-346`、`notify.rs:1667-1717` 与 `dock.rs:1061` 是近似副本。 | 抽 `draw` 层 `paint_card_chrome(g, glass, pal, radius, size, hover)`；先加像素对照，保证不动观感。 |
| 文本/颜色小工具 | `audiopanel.rs:341-398` 与 `netpanel.rs:427-474` 有 46 行连续相同 `text_mode/text` 模板；`powerpanel.rs:69-93` 重复子集；`rect/in_rect` 各 7 行相同；`with_alpha` 出现在 audiopanel/dock/glyphs/netpanel/powerpanel 5 处（dock 还多 clamp）；42 处 9 字段 `TextSpec` 字面量。 | 在 `minicard-draw` 提供 `text_spec`/`with_alpha`/`rect` 单点工具；颜色 alpha 规则统一。 |
| 通知分组/配额两套管线 | `notify.rs:329-397 group_items_limit_ex`（模型/内容高度）与 `:1290-1463 build_groups`（视图）各自实现同套规则，注释自己写“两处口径必须逐位一致”（`:275,:1408`）。 | 一份分组函数输出 `GroupView` 同时喂高度计算与绘制；用现有滚动/展开用例和新增黄金对照验证。 |
| 图标提取双实现 | `minicard-core/src/recycle.rs:242-310` 与 `minicard-bin/src/icon.rs:266-334` 的 `icon_to_bgra` 69 行 token 级相同；`save_png` 同源但已漂移：recycle 走临时文件+rename（跨进程并发安全），icon 直接写（两者共享图标缓存时可能读到半写文件）；`wide/png_side/icons_dir` 也重复；`src-tauri/src/dock.rs` 与 `src-tauri/src/icons.rs` 还有第三套图标/命名逻辑。 | 把图标缓存（规范化 key、FNV 命名、HICON→BGRA、PNG 原子写、无预乘）提成 core 的单一服务，所有进程复用；统一用原子写。 |
| Dock 后端在两进程重复 | `src-tauri/src/dock.rs:45-64,70-265,575-737` 重复 `bin/src/icon.rs`、`bin/src/appwin.rs:44-184` 的图标命名、`.lnk` 解析、`match_key/same_app/item_running/running_set/ShellExecuteW`；且壳用 `SHGetImageList`+覆盖率启发式，native 用 `PrivateExtractIconsW` 并明确否定前者策略。二者读写同一缓存目录，结果取决于谁先填充。 | 先统一“一个缓存键对应一套提取器”，把纯逻辑放 `minicard-core` 或新共享 crate；进程间只保留窗口枚举等 Win32 胶水差异。 |
| `live.rs` 的 AudioPanel / AuxPanel 兄弟 | 归一化后 22 个 ≥6 行匹配块共 261 行，最长 29 行（`live.rs:2710` vs `:3948`）；`ap_create`（`:1996-2060`）与 `aux_create`（`:3114-3165`）的 `CreateWindowExW` 建窗模板约 22 行相同；`Gfx::new_scaled_mode` 7 处、`detach` 8 处手动重建。 | 提 `OverlayHost`/`rebuild_card_gfx` 收敛窗口与 swapchain 生命周期；面板差异用参数保留。玻璃刻度方案也强调每条重建路径必须带最新材质参数，单点化直接降低回归概率。 |
| 主界面小工具重复 | `desk::mix`≈`theme::mix`、`desk::rgba`≈`theme::color_a`、`fill/stroke` 重叠；`preview::d` 重复 `desk::d`；`preview::palette` 重复 `dock.rs:589-592` 的内联 Palette；`app_dialog::ellipsis_text`≈`desk::text_aligned_ellipsis`；滑杆轨道+滑块手画三处（`appearance.rs:306-325`、`dock.rs:709-766`、`desk.rs:1337-1348`）。 | 合并到 `theme`/`widgets` 单点；`desk.rs:261-771` 的工具集拆成 `widgets.rs`，与页面路由分离。 |
| 缓动/滚动小重复 | `roll.rs:60` 内联 quart 与 `notify.rs:467-471` 重复；`notify` 自己写 cubic-bezier Newton 求解，`music.rs:263-300` 另有一份；`pomo.rs:32,769-771` 只为压 warning 保留 `ROLL_MS` 哑常量，`calendar.rs:32` 又重定义 `ROLL_MS=300` 而 `roll.rs:19` 已有。 | 统一到 `anim`/`roll` 共享工具；删哑常量。 |

### 2.3 测试/探针专用状态混入产品结构

- `native/minicard-cards/src/glyphs.rs`：7 个 `*Geom` 结构里约 31 个字段每次计算都写入，但只被 `#[cfg(test)]` 读取；6 个结构用 `#[allow(dead_code)]` 压警告（`:155,239,425,778,1002,1096`）。几何测试是有价值的，可把这些字段改成 `#[cfg(test)]` 条件字段或返回独立的 `GeomMetrics`（仅在测试/探针构建生成）。
- `native/minicard-cards` 各卡片对外暴露 9 份几乎相同的 `dump_layout`（约 20 行）与 9 个 `tree_hook` 包装（weather/todo/pomo/notify/net/music/disks/clock/calendar），调用者只有 `bin/probe.rs` 和测试；`notify::Motion::jump_scroll`、`netpanel::paint_static` 也只服务探针。应随 probe 一起隔离；`dump_layout` 应该只有一份共享实现。
- `perf.rs:159-170` 的 `--debug-alpha` 红色调试覆盖层仅靠 CLI 私有标志进入；随 probe 参数门控。
- `glyphs.rs` 头注释称“自绘图标唯一来源”，但 `weather.rs:64-110` 用字符串路径表 + 17 个未用的零圆占位；`music.rs:168-175`、`pomo.rs:372-410` 直接把 SVG path 字符串写在 match 里。它们不算死代码，但“图标单一来源”的架构声明名不副实；长期把图标数据收敛为静态表/资源。

### 2.4 过时文档、注释与元数据

- **源码/清单中引用了至少 20 个仓库里不存在的本地路径**（按引用次数）：`docs/shell-plan-v1.md`（5 处：`live.rs`、`core/Cargo.toml`、`store.rs`、`p0_split_acceptance.rs`）、`docs/TODO-012-renderer.md`（4 处：`bin/Cargo.toml`、`bin/main.rs`、`core/lib.rs`、`src-tauri/Cargo.toml`）、`.engineering/font-render-.../S1-RESULT.md`（3 处）、`docs/verify/*` 多处、`docs/dock-plan.md`、`docs/dock-spike.md`、`docs/composition-wuc-plan.md`、`docs/mainui-native/P2-PLAN.md`、`docs/luminance-adaptive-plan.md`、`docs/goal-017.md`、`docs/bench-*-report.md`、`.engineering/*` 等。多数是已删除的 `.engineering` 实验记录和清理掉的旧 docs/verify；注释仍把它们当现役设计文档。
- **Cargo 元数据停留在旧年代**：`minicard-bin/Cargo.toml:6` 还写“0.1.2 只接性能卡；其余 8 张逐张接”（实际已有 10 种 CardKind、17 个卡片模块）；`minicard-core/Cargo.toml:6` 写“Tauri 外壳与自绘外壳共用”；`minicard-cards/Cargo.toml:6` 写“9 种”但包含 Notify 共 10；`minicard-mainui/Cargo.toml:6` 仍“P0 骨架…不依赖 tauri”；`minicard-ui/Cargo.toml:6` 仍“P1”；`minicard-bin/src/main.rs:1-5`、`live.rs:4`、`guide.rs:3`（引用的 `src-tauri/src/guide.rs` 已不存在）、`appwin.rs:427`（引用旧的 `dock.rs:784-851` 行号）都在描述已不存在的 Tauri/旧行号。
- `src-tauri/build.rs:42-43` 说“设置页 400/700 两档、层级靠字号/颜色”，与当前 `docs/typography-system.md` “主仓只用 400、层级靠字号+颜色+字重例外时钟”口径不一致；`src-tauri/src/main.rs:15` 还引用已迁走的 `docs/verify/mc_pack_release.py`（现 `tools/verify/`），`:28` 写 typography v3 而文档已是 canonical v4；`src-tauri/src/display.rs:3-4,19` 仍有 CSS px/`tao become_dpi_aware` 注释。
- `native/minicard-draw/src/text.rs:46,593`、`weight.rs:1-37` 等大段解释 MiSans 内部 OS/2 值；其中 `declared_css_weight` 对非标准 OS/2 值的泛化映射仍有意义，但专门为已删除字体保留的 doc、测试常量与 `new_weights` 路径增加认知负担，应改写成通用规则并移除已不存在的资源名。
- `src-tauri` 如今是纯 Win32 壳、crate 名 `mini-card` 0.1.7，却仍叫 `src-tauri`；`tools/verify` 和 `build.rs` 也按这个历史路径来。短期可保留，中长期建议改名为 `crates/mini-card-shell` 一类并更新脚本；`native/*` 版本仍全是 0.1.0，而发布版本由 `src-tauri/Cargo.toml` 单独维护。
- `docs/` 混合了三类东西：当前规范（typography）、已完成的 agent 运行手册（`docs/superpowers/plans/...cleanup-p0.md`，含会话私有哈希与已过时的“当前没有打 tag”表述——本地实际已存在 `v0.1.7` tag）、未跟踪的定稿待实施方案（`docs/plans/glass...`）。没有 docs 索引，README 只有 43 行、没有构建/测试/开发说明。建议补 `docs/README.md` 索引 + `CONTRIBUTING` 式最短开发循环，把已完成 runbook 归 `docs/archive/`，将玻璃方案纳入版本控制（由你决定何时 add，本审计未动它）。
- 另：`docs/release-0.1.7-checklist.md` 记录的是当时快照（尚无 tag/未推送），现在 `v0.1.7` 已存在且 `main` 与 `origin/main` 同步；作为历史证据可保留，但应标注“历史快照，最新状态以 git 为准”。

---

## 3. 结构优化路线（按投入产出排序）

### 3.1 [P1] 构建结构：没有 Cargo workspace，九套依赖图/锁/目标目录

**证据：**

- 根目录没有 `Cargo.toml`；8 个 native crate + `src-tauri` 共 9 个独立包、9 个 `target/`。实测本地 target 总占用约 **29.6 GB**（`src-tauri/target` 15.0 GB、`native/minicard-bin/target` 8.9 GB，其余约 5.7 GB）；这是本机缓存，不会随产品发布，但重复编译/磁盘成本真实。
- 只跟踪了两个 lockfile：`native/minicard-bin/Cargo.lock` 与 `src-tauri/Cargo.lock`（`native/.gitignore` 把其余 native lock 忽略）。两者对 **21 个共享包解析出不同版本**：`ureq 3.5.0 vs 3.4.2`、`toml 1.1.8 vs 1.1.6`、`serde_json 1.0.154 vs 1.0.151`、`syn 2.0.119+3.0.9 vs …+3.0.6` 等；`src-tauri` 锁里还同时存在 `base64 0.22.1/0.23.1`、`toml 0.5.11/1.1.6`、`windows-sys 0.52.0/0.61.2`、`miniz_oxide`/`syn` 多版本。壳与 native 子进程实际编译的是不同的依赖版本。
- feature 不统一已经真实咬过人：`minicard-shell/Cargo.toml:24-27` 注释记录独立构建因缺 `Gdi` feature 编不过，只靠 bin 的 feature 顺带打开；`legacy_config` 不转发是同类问题。
- release profile 只写在 `minicard-bin/Cargo.toml:51-56`（lto/codegen-units=1/panic=abort/strip），壳 `mini-card.exe` 用默认 profile；两进程发布优化策略不一致（未必是 bug，但应有意为之并写在一处）。
- `src-tauri/build.rs:28-45` 依赖“先手工编好 `native/minicard-bin/target/release/minicard-bin.exe`，再从固定路径读入内嵌”。路径支持 `CARGO_TARGET_DIR`，但没有新鲜度/哈希校验；注释自己记载“换环境后嵌入旧 native，native 层改动全失效”曾发生。`mc_pack_release.py` 事后校验 mtime/内嵌字节，仍属于事后补救。

**建议：**

1. 在仓库根加 workspace `Cargo.toml`，成员包含 8 个 native crate 与 `src-tauri`（或迁移到 `crates/`）；统一 `workspace.dependencies`、`workspace.lints`、`[profile.release]`，**只保留根 `Cargo.lock`**。这一步会统一 ureq/toml/serde_json 等版本，需要在最终产物上重跑 692 单测、P0、更新 E2E 和打包校验。
2. 提供 `xtask`/Cargo alias 固化「check/test（9 个清单或 workspace）→ build native release → build shell release → 自检」顺序；`build.rs` 对嵌入的 native 做版本/哈希或源码 mtime 断言，陈旧就失败并给出命令，而不是静默嵌入旧产物。
3. 不再让每个 crate 单独 `cargo test`（缺少 feature 统一、重复编译）；workspace 级 `cargo test --workspace` 一次跑全。`tools/verify` 的三处 `Cargo.toml`/`update.rs` 正则解析可改为 `cargo metadata`/共享版本常量，降低命名/路径耦合。

### 3.2 [P1] 开发/取证代码与发布产物的边界

目标：release 的 `minicard-bin.exe` 只含产品路径 + 明确白名单入口；所有 `probe.rs`、dump 序列、demo 驱动、验收 CLI 在默认构建里不存在。可选两种落地：

- **方案 A（推荐）：** `native/minicard-bin` 拆成 `lib`（live/runtime/cards 接线）+ 两个 bin：`minicard-bin`（release 产品入口，只解析 `--live`/`--live-topmost`/`--exit-after` 等必要参数）与 `minicard-probe`（`required-features = ["dev-hooks"]` 或单独 package），共用库。这样 27 个探针 env 与大量 `Args` 字段自动离开产品二进制。
- **方案 B（较快）：** 保留单 bin，加 `dev-hooks` feature 默认关，`#[cfg(feature = "dev-hooks")] mod probe;` 并给 live 内每个取证块加 cfg；需逐项审计，工作量大且容易漏。

同时把 `glyphs` 测试度量、`notify` 探针开关等 `#[cfg(test)]`/`#[cfg(feature="dev-hooks")]` 化。

### 3.3 [P2] 拆分巨型模块（增量、不推倒重写）

| 模块 | 现状 | 拆分目标 |
|---|---|---|
| `native/minicard-bin/src/live.rs` | 11,472 行（生产 10,151 + 测试 1,322）；197 个顶层项；43 个模块级 static + 30 个函数内 static；`run()` `5037-8319` = **3,283 行**；`wndproc` 9474-9898；AudioPanel 约 2077-3081、AuxPanel 约 3167-4605 各千行；9 处 `thread::spawn`。 | 先机械拆文件不改逻辑：`live/runtime.rs`（收拢 static 到 `Runtime` 结构）、`live/ipc.rs`（inbox/flush/单实例/退出）、`live/dock.rs`、`live/overlay.rs`（通知/音频/网络/电量共用 overlay host）、`live/cards.rs`（CardWin/建窗/换高/draw_one）、`live/window.rs`（wndproc 路由）、`live/draw.rs`、`live/devhooks.rs`。`run()` 切成消息处理/帧 tick/绘制分发方法。每次只搬一块 + 跑 bin 单测与 `--probe` 像素对照。 |
| `native/minicard-cards/src/notify.rs` | 4,976 行（生产约 3,000 + 测试 1,978，占 40%）；148 个函数/方法；Tokens 47 字段、Motion 25 字段；模型/布局/绘制/命中/动画全在一起。 | `notify/{tokens,model,motion,layout,paint,hit}.rs`；先统一分组/配额为一份模型，测试随模块迁移。 |
| `src-tauri/src/native_main.rs` | 3,442 行，占壳非测试代码约 44%；`wndproc_inner` 481 行；更新 UI、应用对话框、天气控制、EDIT/IME 子类化、拖拽、绘制全在一个文件。 | `native_main/{paint,input,update_ui,app_dialog,weather,edit,wndproc}.rs`；`update.rs`/`icons.rs` 目前零单测，关键签名/解包/替换路径先补 fixture-key 单测。 |
| `native/minicard-mainui/src/state.rs` + `data.rs` + `desk.rs` | `state.rs` 1,279 行：53 字段 `MainState` 把持久 config、派生快照、悬停/按下/滚动、模态、更新文案、250 行天气状态机混在一起；`selected_card` 与 `PreviewData.selected` 双份状态靠壳同步；持久字段的读/写/差异逻辑在 `apply_to_config`（仅测试用）、`apply_diff_to_config`、`persisted_diff` 三处重复。`desk.rs` 1,531 行同时是公共绘制工具库 + 桌面页 + 整窗页面路由。 | `state` 拆 `persisted/derived/ui/modal/weather` 子结构；用一份字段映射驱动 apply/diff/persist（玻璃方案实施前先做最合适，免得三处都要改）；`desk` 抽 `widgets.rs` + `pages.rs`。图片解码/文件 I/O 从 `imgcache` 移到壳服务，恢复视图层纯函数边界。 |
| `native/minicard-core/src/sysstatus.rs`、`store.rs` | `sysstatus` 2,399 行混合 WASAPI、IP Helper、WLAN 连接/配置、电源、COM worker；`store` 2,921 行混合角色/所有权、原子写、三方合并、迁移、意图规划/解析/应用、inbox、stamp；`config.rs` 还放 Dock 布局几何。 | 触及相关功能时再拆：`sysstatus/{audio,net,wifi,power}`、`store/{fs,migrate,intents,inbox}`；Dock 几何单列。每块已有不少测试，适合小步搬。 |

### 3.4 [P2] 共享层收敛（先加对照，再去重）

1. `minicard-draw`：新增 `card_chrome`、`text_spec/with_alpha/rect`、`slider` 等可复用件；先替换卡片 7 份完全相同 chrome，再处理 4 份近似副本和 Dock；用现有 probe 像素输出或离屏 dump 做前后逐字节/逐像素对照。
2. `minicard-core`（或新 `minicard-platform`）：统一图标缓存与 Dock 后端纯逻辑（app key、.lnk 解析、图标提取、原子 PNG 写入）。先明确一个缓存写者/同一算法，避免两进程同缓存输出不一致。
3. `notify` 分组模型统一、`live` overlay host 统一、`Gfx` 重建路径统一。
4. `minicard-ui` 与 `Rect`：决定“彻底采用 `minicard-ui`”还是删掉未用原语，避免两套 `Rect`、两套滚动实现长期漂移。

依赖图本身是健康的：core/shell/ui 为叶子，draw→shell 是有意的设备/绘制上下文边界，menu→draw+shell，cards→core+draw+shell，bin→cards/draw/menu/shell/core，mainui→core/draw/shell/cards/ui，src-tauri→core/draw/mainui/shell/menu/ui，无环。不要为了“层次漂亮”引入重型框架；现有 crates 边界基本合理，问题主要在文件体积与跨进程重复。

---

## 4. 建议施工顺序

| 批次 | 内容 | 风险/规模 | 验收 |
|---|---|---|---|
| **Batch 0：立刻可做的小修**（约 0.5–1 天） | ① `MC_DOCK_RM` 加一次性保护（或随门控删除）；② 12 个空跑测试改 `#[ignore]` 或用系统字体重标定；③ 仓库杂项清理：过期 allow、`assert!(zz.testzip() is None)`、`使用说明.txt` 第 59 行同步当前 UI、修 `mc_update_e2e.py` 未用参数/导入、误导性的 `genkey` 缺 key 提示改掉；④ 更新 Cargo 描述/模块头/明显错行号。 | 低 | `cargo test` 9 清单 0 failed；打包脚本 `py_compile`；不改产品行为。 |
| **Batch 1：release 卫生**（约 1–2 天） | 建 `dev-hooks` 边界；`probe.rs` 移出产品二进制（独立 probe bin 或 feature）；逐项处理约 37 个非保留 `MC_*`；`windows-numerics` 随 probe 移出；`draw::glass`/旧壁纸探针一并评估；扩展 release 字节扫描为全量白名单核对。 | 中；高收益 | release native exe 不含任何未列白名单的 `MC_*`/`--probe` 字符串；产品 E2E（保留 `MC_CONFIG_DIR`/`MC_LIVE_INSTANCE`）5/5 PASS；单测通过。 |
| **Batch 2：构建与文档**（约 1–2 天） | 根 workspace + 单 lockfile + 统一 profile/lints；`xtask`/alias 固化构建测试顺序；`build.rs` native 新鲜度断言；`src-tauri` 更名评估；补 docs 索引与最短开发说明，归档已完成 runbook，清掉指向不存在文档的注释。 | 中 | 单条命令跑全 workspace 测试；两进程依赖版本一致；在干净 clone 可按 README 构建；release 产物重建后重跑 E2E/打包。 |
| **Batch 3：去重与边界**（约 3–5 天，可拆多个 PR） | 卡片 chrome/文本小工具；图标与 Dock 共享后端；notify 分组单一模型；live overlay host / Gfx 重建单点；minicard-ui 取舍。 | 中；需像素/行为回归 | 每项单独提交；现有单测全绿；探针像素对照/离屏 dump 无差异；重点验证玻璃、Dock、通知滚动。 |
| **Batch 4：拆巨模块**（每个 1–3 天，逐文件进行） | live.rs → 子模块 + Runtime；notify.rs；native_main.rs（先补 update/icons 单测）；mainui state/desk；core sysstatus/store。 | 中-高，但机械搬运多 | 纯搬移提交不改逻辑；每步 `cargo test --workspace` + 关键探针；最后再删死 API（glass 旧管线、Host 桥、demo 等）。 |

### 硬约束（下一轮清理必须守住）

- **玻璃刻度方案优先/并存**：`docs/plans/2026-12-19-glass-feel-calibration.md` 已定稿未实施。它依赖 `Palette.veil`、`Lift/Darken/ColorMatrix`、`appearance.rs` 滑杆、`MainState` 的 `glass_thickness/glass_blur` 及 `apply_to_config`/`apply_diff_to_config`/`persisted_diff`、`with_theme` 等。不要在本轮把它们当死代码删掉；若要重构 state 三处字段映射，先和该方案实施顺序对齐。`draw::glass`（CPU 盒模糊）与 WUC `composition` 玻璃是两回事，不要把 WUC 的 Lift/wipe 当旧实验删掉。
- **保留 release 入口**：`MC_CONFIG_DIR`、`MC_LIVE_INSTANCE` 是 E2E 隔离依赖，发版记录明确保留；`MC_LEGACY_CONFIG` 先做 §1.3 的产品取舍。
- **不要盲删 test-only 度量**：`glyphs.rs` 的几何断言覆盖较全，先迁到测试可见结构，再移除产品字段。
- **release 产物/标签已存在**：本地已有 `v0.1.7` 与 `.release/0.1.7` 证据；任何重建 release、改版本或重打包属于发版动作，本轮审计没有做，也不应被当作普通清理顺手覆盖。
- **不碰未跟踪文件**：`docs/plans/2026-12-19-glass-feel-calibration.md` 原样保留；本次只新增本审计报告。

---

## 5. 给下一轮实施会话的可粘贴开场

```text
在 F:\mini-card 按 docs/plans/2026-12-20-code-quality-audit.md 执行清理。先只做 Batch 0（小修）
并汇报 diff 与测试结果，不要顺手改产品行为或重构大文件。

硬约束：
- docs/plans/2026-12-19-glass-feel-calibration.md 是已定稿未实施方案；不要改它，也不要删
  Palette.veil / Lift / Darken / ColorMatrix / appearance 滑杆 / MainState 的
  glass_thickness、glass_blur / apply_to_config、apply_diff_to_config、persisted_diff / with_theme。
- release 必须保留 MC_CONFIG_DIR、MC_LIVE_INSTANCE；MC_LEGACY_CONFIG 等做决策后再动。
- 不要覆盖已有 release 产物、.release/0.1.7、v0.1.7 tag，不要跑上传/更新脚本。
- Batch 0 验收：workspace 的 9 个测试清单 0 failed（修完空跑测试后计数如实变化即可）；
  python -m py_compile tools/verify/*.py 退出 0；git diff --check 通过；新增行为修法要带测试。
```

> 本报告只给结论与顺序，没有实施任何修复。若需要，下一轮可以从 Batch 0 开始，每批单独提交、单独验收。
