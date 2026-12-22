# Mini Card 0.1.7 发版前检查清单

> **历史快照（2026-12-19）**：本文只记录 0.1.7 发版当时的状态与证据（例如“未推送、未打 tag”均为当时状态），最新状态以 git 为准。现行开发见 [docs/development.md](development.md)。

> 记录日期：2026-12-19（Asia/Shanghai）。状态：**GO for publish review**——本地已构建、已签名、已通过全部自动化门禁，交由用户审阅并本人公开。**当前没有推送、没有打 tag、没有创建或公开任何 GitHub Release；“已准备好”不等于“已发布”。**

## 1. 发布范围与提交线

- **版本**：`0.1.7`（`src-tauri/Cargo.toml` 的 `[package] version`；Cargo/native 版本未改）。
- **构建与门禁源提交**：`dc0333fa2ed425b952adc32264376cd3faa78778`（`dc0333f Merge remote-tracking branch 'origin/main'`，也是第一次合入远端 README 的 `--no-ff` 合并提交）。首次 `git fetch origin main` 时 `origin/main = 741f27fa1bd73b8f11f6a07b4f98cf3c7be79c7b`（`741f27f Update README.md`，仅 README +2/−1）；本地基线 `06f8133` 相对它领先 23 / 落后 1，`dc0333f` 无冲突合并后本地领先 27 / 落后 0，保留了本地 `0.1.7 / 纯 Win32 壳，零 Tauri / WebView2 依赖`、四页 alt（`桌面卡片 / Dock / 外观 / 设置`）、远端标题 `+dock` 与当时的展示图说明，未带回 `0.1.6` 状态行。
- **远端在收口期间再次前进（外部提交，不是代理推送）**：复验时只读 `git ls-remote` 发现 `origin/main` 已由 `741f27f` 前进到 `31e5e24a2ba7efba809e9b469a6d98ae17e7c9ff`：`b69062f`（2026-12-19 20:19:41，`Update README.md`）删除整个“样式展示”旧截图段——被删的 `cards.png` alt 是桌面卡片旧四页，含“卡片库”的是被删的 `maininterface_dark.png` 旧 alt（`主界面：卡片库 / 桌面卡片 / 外观 / 设置`）；`31e5e24`（20:20:23，`Update README.md`）仅把“位置持久化”后的标点改为冒号；两者均只改 `README.md`。随后本地再次执行 `git merge --no-ff origin/main`（未 push），得文档合并提交 `33af15f9ab188186cad2ecb9d662aed356ca5544`；与本地保留下来的旧截图段产生冲突时，**按最新的远端变更删除整个旧“样式展示”段**，保留本地 `0.1.7 / 纯 Win32 壳，零 Tauri / WebView2 依赖` 状态行、远端 `+dock` 标题与标点修订。最终 `README.md` 相对最新 `origin/main` 只差本地版本状态行（以及文件末尾空行规范化），版本 `0.1.7`、无卡片库宣传；旧四页 alt 随远端删除而不再存在，不是遗漏保留。第二次 merge 仅改 `README.md`，不改产品代码、不重建产物。**未 push、未打 tag。**
- **候选内容**：B 段、D 段、E 段、A1 去 Tauri 纯 Win32 壳、B3 v3（统一选卡显隐、Dock 滚动、应用弹层、天气搜索等）、canonical v4 主界面重排（`06f8133`）。发版前只做三类改动：恢复 `tools/verify/` 最小发版工具、封掉 `MC_AUDIO_PANEL` 的 release 分支并同步注释、同步规范/发布正文/证据文档；未改产品功能或 UI。
- **液态玻璃**：**延期至下一版本，不在 0.1.7 包内**；本清单与面向用户的发布正文均不宣称本版支持液态玻璃。
- 本地提交顺序：`06f8133`（基线）→ `4366b37 chore(verify): restore native release gates under tools/verify` → `c693cd3 chore(release): gate audio panel fixture hook to debug` → `d3d6924 docs(release): plan 0.1.7 cleanup and sync typography status` → `dc0333f`（首次 Merge）→ `9d6f70c docs(verify): require exclusive formal instance for update E2E`（仅修正工具 README 的台架前置说明）→ `3f04624 docs(release): record 0.1.7 verification and waivers`（本清单首次落库）→ `33af15f`（最终 Merge 最新远端 README）→ `c598e41 docs(release): sync checklist with final remote README merge` → `286da9f fix(verify): align release checker with final artifacts and docs`（仅修正发版工具 `mc_rel_check.py`/工具 README/E2E 头注释并同步本清单，不改产品二进制）→ 随后仅同步本清单提交线的 docs 提交。`dc0333f` 之后只有文档与发版工具脚本/注释修正，不改产品代码、不重建产物；最终 `main` 干净、落后 `origin/main` 0，可直接 fast-forward push。

## 2. 最终产物、实算哈希与签名

以下均从本轮最终磁盘文件实算（权威本地记录：`.release/0.1.7/hashes.txt`、`source-commit.txt` 与 `logs/package-verify.log`、`logs/candidate-final-running.log`），不引用会话旧值；旧双 exe 只备份在 `.release/0.1.7/baseline/` 作回退参考，不是候选。

| 产物 | 大小（bytes） | mtime（+08:00） | SHA-256 |
|---|---:|---|---|
| 主壳 `src-tauri/target/release/mini-card.exe` | 10016768 | 2026-12-19T20:13:14.095 | `492f5effb38744528024ffc199ed1f1e390fce72d91702359202c94a3340fbd3` |
| native release `native/minicard-bin/target/release/minicard-bin.exe` | 4016128 | 2026-12-19T20:12:49.883 | `344b45db9bb2afd94888464d6ad2027531543b73091e7e27786120e09b49481a` |
| 已安装渲染器 `%APPDATA%\mini-card\native\0.1.7\minicard-bin.exe` | 4016128 | 2026-12-19T20:13:30.842 | `344b45db9bb2afd94888464d6ad2027531543b73091e7e27786120e09b49481a` |
| 签名包 `.release/0.1.7/dist/MiniCard-v0.1.7-win-x64.zip` | 4562860 | 2026-12-19T20:14:20.279 | `ee1110a6a368acef5023061ba38e021829d62b4d84e07e361b6af3dcbce3ad07` |
| 清单 `.release/0.1.7/dist/latest.json` | 393 | 2026-12-19T20:14:20.298 | `d20c9b14904273705619ec003a12fa4e96561dd0821c86d1b113b402a981614e` |

- **内嵌**：主壳 exe 逐字节包含本轮 native release（首次匹配偏移 `4427014`）；已安装渲染器与本轮 native release 字节完全相等。
- **PE 版本资源**：主壳 `FileVersion=0.1.7`、`ProductVersion=0.1.7`、`ProductName=Mini Card`；可提取图标数 `1`（`mc_pack_release.py` 实跑输出，独立复核一致）。
- **清单**：`version=0.1.7`、`tag=v0.1.7`、`asset=MiniCard-v0.1.7-win-x64.zip`、`size=4562860`、`sha256` 等于本轮 zip 实算值。
- **签名验证**：以 `src-tauri/src/update.rs` 的 `PUBKEY_B64`（`BrG25loJP5MVch7Y/KPYp1ADx8L5jGbvkQ+VsrVOwdY=`，并确认该公钥字面量存在于 release 主壳 exe；也等于清单 `pubkey`）对 `ed25519("0.1.7|<zip sha256>")` 独立验签 **PASS**（64 字节签名）。私钥仅由打包器/假更新服务器在运行时从 `%APPDATA%\mini-card\keys\minicard-signing.key` 读取，未复制、未写入仓库/日志/清单，本清单不记录其内容。
- **zip 内容白名单**：仅 `MiniCard-v0.1.7/mini-card.exe`、`MiniCard-v0.1.7/LICENSE`、`MiniCard-v0.1.7/使用说明.txt` 三个用户文件；无脚本、日志、密钥或配置。`testzip=OK`；包内 exe 与本地 release 主壳字节一致，`LICENSE` 与仓库一致，`使用说明.txt` 为带 BOM 的 UTF-8 且版本横幅为 `Mini Card v0.1.7`、未出现液态玻璃或旧本机打包脚本路径。

## 3. 构建与正式实例自检

- **旧正式实例正常退出握手**：对旧壳隐藏信箱窗（类 `MiniCardShellMailbox`、标题 `Mini Card Shell`，HWND 属 PID `37248`）投递 `WM_CLOSE`，走 `request_exit -> WM_APP_QUIT -> perform_exit -> stop_native_cards` 落盘握手；**没有 taskkill/强杀**。壳等待 `169.8 ms` 退出、退出码 **0**；子绘制进程退出码 **0**（App 日志记录“绘制进程自行退出：131 ms，code=Some(0)，落盘消息 15 个窗”；壳日志记录“消息泵结束，退出码 0”）。退出后进程列表为空，真实 `%APPDATA%\mini-card\` 下 `settings/cards/dock/runtime/window.toml` 均保留且握手前后大小、mtime 未变。证据：`logs/formal-exit-handshake.log`、`logs/formal-exit-applog.txt`。
- **依赖顺序 release 重建**（日志 `logs/build-native-release.log`、`logs/build-shell-release.log` 及 `.meta.txt`）：
  - `cargo build --release --manifest-path native/minicard-bin/Cargo.toml` → exit 0，36.82s，产物 mtime `2026-12-19T20:12:49.883`（本轮）。
  - `cargo build --release --manifest-path src-tauri/Cargo.toml` → exit 0，12.96s，主壳 mtime `2026-12-19T20:13:14.095` **晚于** native release。两次构建日志均无 warning。
- **正式候选启动**：从 `src-tauri/target/release/mini-card.exe` 启动，等待 6s 后核对壳 `PID 11228` 与子 `minicard-bin.exe` `PID 18564` 均存活且 `Responding=True`；子进程来自 `%APPDATA%\mini-card\native\0.1.7\`；安装渲染器与本轮 native release 哈希/字节一致；壳 exe 含该 native 字节流；版本资源 `0.1.7`。证据：`logs/candidate-selfcheck.log`。
- **E2E 后正式候选已拉回并复验**：最终 E2E 结束后用最终 release exe 正常启动，壳 `PID 29604`、子 `PID 17520`，均存活且 `Responding=True`，子路径 `%APPDATA%\mini-card\native\0.1.7\minicard-bin.exe`；再跑产物/内嵌/版本/进程/钩子自检仍 PASS。证据：`logs/formal-restore-after-e2e.log`、`logs/candidate-final-running.log`。
- **release 钩子字节扫描**（主壳 release 与 native release 两个 exe，同时扫 ASCII/UTF-8 与 UTF-16LE，证据 `logs/hook-scan.log` 同内容见 `candidate-*.log`）：

| 环境变量/前缀 | 分类 | 主壳 release | native release | 结论 |
|---|---|---|---|---|
| `MC_AUDIO_PANEL` | 验收钩子（Task 2 加 `#[cfg(debug_assertions)]`） | False | False | PASS（不编进 release） |
| `MC_UPDATE_AUTO_INSTALL` | 更新台架钩子 | False | False | PASS |
| `MC_UPDATE_RESULT_FILE` | 更新台架钩子 | False | False | PASS |
| `MC_UPDATE_API` | 更新台架钩子 | False | False | PASS |
| `MC_MAINUI_*`（按前缀 `MC_MAINUI_` 扫描） | 主界面取证钩子 | False | False | PASS |
| `MC_ALLOW_MULTI` | debug 并行沙箱 | False | False | PASS |
| `MC_CONFIG_DIR` | 保留入口 | True | True | 保留（见 §6） |
| `MC_LIVE_INSTANCE` | 保留入口 | True | True | 保留（见 §6） |

> **如实标注扫描范围（不改变上述门禁结论）**：以上为计划 Task 2/5 要求的门禁清单，全部通过。对两个 release exe 做额外的 `MC_*` 字符串盘点时，仍可见基线已有的原生取证/追踪环境变量（例如 `MC_DOCK_DROP`、`MC_DOCK_CLICK`、`MC_AUX_PANEL`、`MC_AUX_SCRIPT`、`MC_DOCK_DEMO`、`MC_DOCK_HZ`、`MC_FORCE_DPI`、`MC_REFRESH_HZ`、`MC_FPS_LOG`、`MC_NOTIFY_*` 等）。它们不属于 Task 2 指定的 `MC_AUDIO_PANEL` 封堵对象，也不是 Task 5 的扫描清单；本轮遵守产品功能冻结，没有新增、没有扩大改动去清理这些既有开关。若后续要求“release 不保留任何取证环境变量”，应另立版本评估，不应把它写成 0.1.7 已全部清除。

## 4. 最终源码/产物上的全自动门禁

全部在构建源提交 `dc0333f` 的最终 release 产物与最终源码上重跑；日志在 `.release/0.1.7/logs/`，摘要 `logs/gate-summary.txt`。**以下没有用任何豁免顶替自动化失败。**

### 4.1 全量单测：9 个清单，按 core → mainui → bin → draw → cards → menu → shell → ui → src-tauri 串行

| 清单 | 日志 | 退出码 | passed | failed | ignored |
|---|---|---:|---:|---:|---:|
| `native/minicard-core/Cargo.toml` | `test-core.log` | 0 | 103 | 0 | 4 |
| `native/minicard-mainui/Cargo.toml` | `test-mainui.log` | 0 | 95 | 0 | 0 |
| `native/minicard-bin/Cargo.toml` | `test-bin.log` | 0 | 102 | 0 | 1 |
| `native/minicard-draw/Cargo.toml` | `test-draw.log` | 0 | 113 | 0 | 0 |
| `native/minicard-cards/Cargo.toml` | `test-cards.log` | 0 | 212 | 0 | 0 |
| `native/minicard-menu/Cargo.toml` | `test-menu.log` | 0 | 13 | 0 | 1 |
| `native/minicard-shell/Cargo.toml` | `test-shell.log` | 0 | 8 | 0 | 0 |
| `native/minicard-ui/Cargo.toml` | `test-ui.log` | 0 | 5 | 0 | 0 |
| `src-tauri/Cargo.toml` | `test-src-tauri.log` | 0 | 41 | 0 | 1 |
| **合计** |  |  | **692** | **0** | **7** |

基线为 `692 passed / 0 failed / 7 ignored`，最终一致；Task 2 未增删测试。编译器提示逐条归类（与规划审计在 `06f8133` 上记录的历史清单逐项一致，均非本轮新增回归）：

- `minicard-core`：`function 没有_activationType_默认前台 should have a snake case name`（历史已有，测试标识符命名）；`linker stdout: 正在创建库 ...minicard_core-*.lib/.exp`、`config_cross_process-*.lib/.exp`、`p0_split_acceptance-*.lib/.exp`（历史已有，`linker_messages` 的 MSVC 正常 .lib/.exp 输出提示，不是链接失败）。
- `minicard-mainui`：`linker stdout: 正在创建库 ...minicard_mainui-*.lib/.exp`（历史已有，同类 linker 提示）。
- `minicard-draw`：`associated constant R is never used`（历史已有 dead_code，仅测试构建）；同类 `linker stdout ...minicard_draw-*.lib/.exp` 提示（历史已有）。
- `minicard-cards`：`function at is never used`（历史已有 dead_code，仅测试构建）；同类 `linker stdout ...minicard_cards-*.lib/.exp` 提示（历史已有）。
- `bin`、`menu`、`shell`、`ui`、`src-tauri`：本次日志无 warning。release 构建两次也无 warning。

### 4.2 P0 自动化：并发 / 强拆 / 落盘握手

命令 `cargo test --manifest-path native/minicard-core/Cargo.toml --test p0_split_acceptance -- --test-threads=1` → exit 0，**3 passed / 0 failed / 0 ignored**（7.70s，日志 `logs/p0-split-acceptance.log`）：`killed_writer_leaves_no_half_written_file`、`old_single_file_structure_does_lose_updates`、`two_processes_200_rounds_keep_both_sides`。

独立人工 smoke **不在本次追加范围**：历史上 A1 已跑过，本清单不写“最终版重跑”；本轮最终版实际重跑的是上述自动化 P0 3/3。

### 4.3 原生更新 E2E：最终候选 5/5 PASS

- 台架调试壳从最终源码重建：`cargo build --manifest-path src-tauri/Cargo.toml`（debug）→ exit 0，mtime `2026-12-19T20:19:17.119`，`sha256=4a319fa37f00772690d26772560c8515b1d25fe6a1830b004c392601bace000e`（`logs/build-debug-shell-for-e2e.log`）；debug 壳调用的 release native 即本轮最终 `344b45db…`。最终 release 主壳作为假更新包内被替换的新版。
- 前置：先用同一 `WM_CLOSE` 正常握手退出正式候选（壳/子进程退出码均 0，约 278ms，日志 `logs/formal-exit-before-e2e.log`），E2E 开始时无任何非沙箱 `mini-card.exe`。
- 最终运行：`python tools/verify/mc_update_e2e.py`（默认模式，不带 `--no-restore`）→ **exit 0，79.3s，`总计：5/5 场景通过`**，日志 `logs/update-e2e.log`。全程只读写 `.release/0.1.7/e2e/` 下的隔离沙箱与 `cfg_*`；假 API 仅监听 `127.0.0.1`，端口由本进程 PID 推导（`8700 + pid % 200`，范围 8700–8899，并非真随机），不碰真实 `%APPDATA%\mini-card\` 用户配置，也不连接真实 GitHub。

| 场景 | 结果 | 实跑判据 |
|---|---|---|
| `good` | **PASS** | 结果文件 `OK`；收到 `/releases/latest`、`/latest.json`、`/pkg.zip`；沙箱 exe 由 debug `4a319fa37f007726` 换成包内最终 release `492f5effb3874452`；**26s 后沙箱新实例 PID 25768 仍存活**；隔离 `cards.toml` 卡片位置 `333.5/221.25` 与自建 Dock 条目 `a1-update-probe` 均保留（`cards.pos=True/True dock.id=True`）。 |
| `badsig` | **PASS** | 结果原文“签名校验失败：更新包不是官方签名（可能被篡改）”；服务器未收到 `/pkg.zip`；沙箱 exe 未变 `4a319fa37f007726`。 |
| `badsha` | **PASS** | 清单 sha 改坏后用同一把真钥重签：验签通过、服务器收到 `/pkg.zip`，最终结果“校验失败：下载到的文件与清单的 sha256 不一致”；沙箱 exe 未变 `4a319fa37f007726`。 |
| `badzip` | **PASS** | 服务字节被改坏：收到 `/pkg.zip`，下载后 sha256 校验拒绝；沙箱 exe 未变 `4a319fa37f007726`。 |
| `readonly` | **PASS** | 沙箱目录拒绝写入后结果“程序目录不可写（.release/0.1.7/e2e/sandbox），请到 Release 页手动下载”；未收到 `/pkg.zip`；沙箱 exe 未变 `4a319fa37f007726`。 |

**台架过程如实记录**：本轮首次曾用 `--no-restore` 在正式候选仍运行时试跑，得 4/5，仅 `good` FAIL。壳日志确认原因：release 按设计忽略仅 debug 的 `MC_ALLOW_MULTI`，沙箱内替换出的 release 新版按正常单实例规则等正式实例的全局互斥锁，`--after-update` 20s 后自行退出，26s 判据因此看不到它；拒绝类四场景均 PASS，E2E 结束时正式候选 PID 未被动过。这是台架前置条件错误（不是产品缺陷，也未用豁免掩盖）：随后先正常退出正式候选、以默认完整五场景命令在最终产物上重跑，得到上述 **5/5 PASS**；失败日志保留在 `logs/update-e2e-attempt1-no-restore-FAIL.log`，工具 README 的 `--no-restore` 说明已更正。E2E 后已正常重启最终正式候选并复验。

### 4.4 打包/签名自检与本地一致性

- `python tools/verify/mc_pack_release.py 0.1.7 .release/0.1.7/dist` → **exit 0**（日志 `logs/pack.log`）：`PE 资源：FileVersion=0.1.7 ProductVersion=0.1.7 icons=1；内嵌绘制进程偏移=4427014`、`testzip=OK`，输出 zip 与 `latest.json`。
- 独立复核（`logs/package-verify.log`）→ exit 0：zip 重读、清单版本/大小/SHA-256 自洽、内置公钥 Ed25519 验签、zip 内容白名单、包内 exe 哈希与本地最终主壳一致；无 `--check`/dry-run 选项，未解压试运行（计划说明不需要）。
- `python -m py_compile tools/verify/*.py` exit 0；`git diff --check` exit 0。`mc_rel_check.py` 已随工具恢复并通过语法检查；独立审查发现其本地产物目录需与 Task 5 的 `.release/0.1.7/dist/` 对齐后，已修正为优先读 `dist/`、缺失时回退默认 `.release/<version>/`，并把 `target_commitish`（可能是 SHA、短 SHA 或分支名）解析后再与 tag 指向提交比较；相应说明已同步到工具 README，这些是工具脚本改动，不涉及产品二进制、不使前述产物/门禁结果失效，修正后重新 `py_compile` 并对本地解析函数做了只读抽查。远端 Release 核对本身需要用户后续推送/打 tag/上传草稿后在有真实 `GH_TOK` 的环境运行，本地尚无远端 tag/Release，**不声称已执行或已 ALL PASS**。
- **门禁收口**：单测 0 failed、P0 3 passed、更新 E2E 5/5 PASS、打包 exit 0、候选内嵌/版本/哈希/签名/钩子扫描全部通过，均针对最终产物/最终源码。

## 5. 用户豁免（非 PASS）

以下项目由负责人用户明确豁免；**状态是“未验”，不是 PASS**。豁免只覆盖人工/物理硬件验证，不覆盖 §4 的任何自动化门禁。

| 项目 | 状态 | 依据 |
|---|---|---|
| 真实 125% / 150% DPI 逐页成像，以及多屏 / 混合 DPI | 未验—用户豁免（2026-12-19） | 用户日常使用未发现问题，明确不追加真机验证 |
| 悬停 / 按下 / 焦点 / 禁用 / 空态 / 错误态的独立截图矩阵 | 未验—用户豁免（2026-12-19） | 用户日常使用未发现问题，明确不追加真机验证 |
| E 段真实物理硬件、热插拔、Windows 26100 复验与空载 CPU A/B | 未验—用户豁免（2026-12-19） | 用户日常使用未发现问题，明确不追加真机验证 |
| Dock 避让真实独占游戏 / F11、Explorer OLE、底部 / 自动隐藏任务栏 | 未验—用户豁免（2026-12-19） | 用户日常使用未发现问题，明确不追加真机验证 |
| Lift 未过 D0 台架而按用户选定的平衡曲线入账 | 未验—用户豁免（2026-12-19） | 用户日常使用未发现问题，明确不追加真机验证 |

说明：`docs/typography-system.md` 记录的 **100% 实拍已做**属于既有 100% 证据，不替代上表真实 125%/150%/多屏等未验项；上表任何一项都不得写入发布正文冒充实测通过。液态玻璃是延期范围，不属于“未验豁免”。A1 历史报告中的独立人工 smoke 等人工项同样不冒充最终版重跑，见 §4.2。

## 6. 保留环境入口、隔离与回退

- **`MC_CONFIG_DIR`（保留）**：便携/隔离配置目录入口，release 仍识别；自动 E2E 用 `MC_CONFIG_DIR=.release/0.1.7/e2e/cfg_<场景>` 隔离沙箱配置，不把测试配置写进真实 `%APPDATA%\mini-card\`，也不把真实用户配置复制进测试目录。
- **`MC_LIVE_INSTANCE`（保留）**：并行实例后缀入口，release 仍识别；E2E 用 `MC_LIVE_INSTANCE=e2e_<场景>_<pid>` 隔离沙箱实例，避免干扰正式实例。
- **仅 debug（release 字节均不可见）**：`MC_AUDIO_PANEL`（0.1.7 本轮封堵，debug 三秒后打开音频面板逻辑不变）、`MC_ALLOW_MULTI`、`MC_UPDATE_API`、`MC_UPDATE_AUTO_INSTALL`、`MC_UPDATE_RESULT_FILE`、`MC_MAINUI_SS` / `MC_MAINUI_DUMP_SEQ` 等 `MC_MAINUI_*`。基线既有原生取证环境变量的范围外观察见 §3 注。
- **正式实例退出/回退**：旧实例在最终重建前及最终候选在独占式 E2E 前均走隐藏壳窗 `WM_CLOSE` 正常落盘退出握手，壳与绘制进程退出码 0，无强杀、无删配置；E2E 结束已正常重启最终候选。`%APPDATA%\mini-card\native\0.1.7\minicard-bin.exe` 是最终 native release 正常落盘的安装副本，SHA-256 与本轮 release 一致。
- **回退**：`v0.1.6` 仍是当前公开可用的回退版本；按 0.1.7 使用说明，0.1.6 只认旧 `config.toml`，不能只覆盖 exe 直接回退，需要相应旧配置备份（真实配置目录保留的历史备份未被本轮改动）；同代更优先使用同格式的 0.1.7 构建。`.release/0.1.7/baseline/` 只是 `06f8133` 旧产物本地备份，不替代公开 v0.1.6，也不是最终候选。
- **远端影响**：本地只读 `git fetch origin main` / `git ls-remote` 同步并两次本地 `--no-ff` 合入远端 README；未 push、未建/移 tag、未调用 GitHub API 写 Release、未上传资产。收口期间 `origin/main` 的两次前进是外部 `Update README.md` 提交（见 §1），不是代理写入；代理对远端零写入，推送前无代理造成的远端影响。

## 7. Task 8 最终发版步骤（仅用户本人执行）

1. 审阅本清单、[0.1.7 发布正文](release-notes-0.1.7.md)与本地最终提交线，确认要公开的提交、版本 `0.1.7`、产物与上述实算哈希。
2. 用户本人决定并执行远端提交：推送最终 `main`，打并推送 annotated tag `v0.1.7`（标题 `Mini Card 0.1.7`），核对远端 `main`/tag 指向最终提交。默认代理不推送；除非用户另行明确委托非公开的 push/tag，才可仅做被委托的那一段，且永不代点公开。
3. 用户在 GitHub 创建 `v0.1.7` Release（可先存 draft），正文用 `docs/release-notes-0.1.7.md`，**只上传** `.release/0.1.7/dist/MiniCard-v0.1.7-win-x64.zip` 与 `.release/0.1.7/dist/latest.json`。上传前确认正文无液态玻璃宣称、无未验冒充实测、无密钥/日志混入。
4. 用户在具备真实凭证的环境仅通过环境变量注入 `GH_TOK`，运行 `python tools/verify/mc_rel_check.py`（详见 [tools/verify/README.md](../tools/verify/README.md)），期望 `ALL RELEASE CHECKS PASS`；核对远端 `latest.json` 的版本 `0.1.7`、zip SHA-256 `ee1110a6…3ad07`、大小 `4562860`、Ed25519 签名与本地一致。失败则停在草稿，不公开。
5. **用户本人执行最后一步：公开 Release。** 代理不创建、不编辑、不上传、不公开 GitHub Release，不把本地已准备好说成已发布。
6. 公开后如告知代理做只读回查：`GET /repos/candx233/mini-card/releases/latest` 应返回 `tag_name=v0.1.7`、非 draft/prerelease、两资产名/大小/哈希正确；该只读核对只汇报远程状态，不改变发布事实。
