# Mini Card 0.1.7 发版前清理与 P0 收口实施计划

> **已归档**：历史执行记录，以下命令、路径和状态均为 2026-12-19 当时的快照，不再维护；现行开发见 [docs/development.md](../development.md)。

> **For agentic workers:** 按任务顺序执行，每项以可核对的输出收口；代理只执行到 Task 7。Task 8 是用户本人执行最终发版的交接清单，代理不得代为公开 GitHub Release。步骤使用 `- [ ]` 跟踪。

**Goal:** 在不再追加真机验证、不加入液态玻璃的前提下，把 `06f8133` 的 0.1.7 整理成可交付用户发版的最终候选：工作树干净、发版工具受版本控制、全自动门禁在最终产物上通过、如实记录用户豁免项，并把已签名包、正文与发版步骤交接给用户本人公开。

**Architecture:** 产品功能冻结，只做三类改动：把清理时删掉的最小发版工具集恢复到 `tools/verify/`；封掉最后一个编进 release 的验收钩子并同步文档；在最终代码上重跑自动化门禁、重建双 exe、重新生成并签名安装包。代理的工作全部在本地，交付已测试的候选与操作说明；GitHub Release 的最终公开由用户本人操作。

**Tech Stack:** Rust / Cargo（现有 8 个 native crate + `src-tauri`）、Win32 release 构建、Python 3.12 本地发版与 E2E 脚本、Git / GitHub Releases API、现有 Ed25519 签名口径。

**Spec:** 本计划依据 2026-12-19 最后版 `goal-017.md`（本地执行单已清理，按会话记录还原）、`docs/typography-system.md`、A1 的 F0 门禁实测记录，以及用户 2026-12-19 19:35 的决定：真机验证不跑，按实际使用反馈接受；液态玻璃延期到下一版本。

## Global Constraints

- **版本固定 `0.1.7`**：不再改 Cargo/native 版本，不加新功能，不碰液态玻璃、CPU 壁纸采样、A2/P3，也不借清理重写 UI。
- **真机项是“负责人豁免”，不是 PASS**：125%/150% 真实 DPI、多屏/混合 DPI、真实游戏/F11、Explorer OLE、E 段物理硬件热插拔与空载 CPU A/B、非独立截图的交互态，以及 Lift 的 D0 台架，都在发布记录里写“未验，用户豁免（2026-12-19）”。用户以日常使用未发现问题为接受依据。
- **豁免只覆盖人工/物理硬件验证**：全 crate 单测、最终产物原生更新 E2E 五场景、本地打包与签名检查、发布一致性检查、构建/哈希/版本/内嵌校验仍必须执行；这些失败不能拿豁免顶掉。
- **液态玻璃不在 0.1.7**：安装包、README、GitHub Release 正文、验收单都不出现“本版支持液态玻璃”。仅在内部发布记录写明“延期至下一版本”。
- **密钥不落库**：签名私钥只在 `%APPDATA%\mini-card\keys` 运行时读取；GitHub 凭证只走环境变量或本机既有凭证。日志、清单、提交、回复均不输出私钥/token 内容。
- **不碰真实用户配置**：自动测试用隔离临时目录；正式实例只在最终 release 重建时走正常落盘退出，不复制测试配置到真实 `%APPDATA%\mini-card`。
- **最终公开权归用户**：GitHub Release 的最后发版公开必须由用户本人执行，代理不创建、不更新、不公开 GitHub Release，也不把公开说成自己完成。代理默认只交付到本地 Task 7；如用户另行明确委托非公开的推送、建 tag 或上传草稿，才可做被委托的那一段，且永远不越过公开这一步。
- **单一来源**：产物 SHA-256 以 `.release/0.1.7/` 实算值为准；不抄会话里的旧哈希或旧包。

## Review Focus

- **旧二进制冒充最终候选**：只跑测试不重建 release，或最终 exe 内嵌旧 native；由 Task 5 的全新构建、mtime/哈希/内嵌检查覆盖。
- **本地门禁全绿但公网更新失败**：包签名、清单版本/哈希、GitHub latest 资产不一致；由 Task 6 的本地清单校验和 Task 8 的 draft 远程核对覆盖。
- **夹具泄漏到正式包**：`MC_AUDIO_PANEL` 等测试开关仍在 release；由 Task 2 的 debug-only 隔离与 Task 6 的二进制字节扫描覆盖。
- **豁免被误写成通过**：发布记录只写“用户豁免”，同时保留自动化真实结果；由 Task 7 的记录模板与复核覆盖。
- **交接不完整导致用户无法发版**：包、正文、哈希、核对命令或豁免记录缺项，用户接手后还要返工；由 Task 4 预合并远端 README、Task 7 的交付清单和 Task 8 的用户发版步骤覆盖。

---

### Task 0：冻结候选与建立本地证据区

**Files:**
- Create（本地、忽略）：`.release/0.1.7/README.md`、`.release/0.1.7/logs/`、`.release/0.1.7/dist/`
- Read: `git rev-parse HEAD`、`git status --short`、`src-tauri/Cargo.toml`

- [ ] 记录基线：`git rev-parse HEAD` 应为 `06f8133…`，`git status --short` 只允许既有 `?? .oil-ui/` 与本计划文件。
- [ ] 保存本次审计的全量单测结论：9 个清单 `692 passed / 0 failed / 7 ignored`；仅作起点，Task 6 在最终代码上重跑。
- [ ] 建 `.release/0.1.7/{logs,dist,baseline}`，把当前 `src-tauri/target/release/mini-card.exe` 与 `native/minicard-bin/target/release/minicard-bin.exe` 仅备份到本地 `baseline/`（不提交、不替代最终重建）。

### Task 1：恢复最小发版工具链并入库

**Files:**
- Create: `tools/verify/mc_pack_release.py`、`tools/verify/mc_rel_check.py`、`tools/verify/mc_update_e2e.py`、`tools/verify/mc_update_test_server.py`、`tools/verify/README.md`
- Modify: `.gitignore`（只加 `/.release/`、`/.oil-ui/`）

**Interfaces:**
- `python tools/verify/mc_pack_release.py 0.1.7 <out_dir>`：从 release exe 生成 `MiniCard-v0.1.7-win-x64.zip`、`latest.json` 与签名；私钥运行时从 `%APPDATA%\mini-card\keys\minicard-signing.key` 取。
- `python tools/verify/mc_update_e2e.py`：隔离启动原生测试实例，输出五场景 good / badsig / badsha / badzip / readonly 的最终 PASS/FAIL。
- `python tools/verify/mc_rel_check.py`：以真实 `GH_TOK` 对已上传的 tag/Release 资产做最终一致性检查。

- [ ] **恢复，不重写历史功能**：从本机 DSH 项目会话记录中取出 A1 收口时（2026-12-17，`session-e3beca03…` 及其前序）这四个脚本的最后完整内容，先落到临时目录，再 `py_compile`；恢复时回放 `write/edit/apply_patch` 与必要的内联 Python 补丁，不凭记忆重写签名/五场景逻辑。
- [ ] 只收这四脚本与一份 README；旧 `docs/verify` 的截图、一次性台架、旧 WebView/CDP 脚本不恢复。
- [ ] 路径去本机硬编码：把仓库根改为 `Path(__file__).resolve().parents[2]`，默认输出改 `.release/<version>`；脚本内不再引用 `docs/verify`、`.engineering` 或写死 `F:\mini-card`。运行时读取 `%APPDATA%\mini-card\keys` 的私钥路径可保留，但绝不复制密钥。检查命令：`rg -n 'docs[/\\\\]verify|\.engineering|F:\\mini-card|C:\\Users' tools/verify` 应无命中（README 的说明性路径除外）。
- [ ] `tools/verify/README.md` 写清四个命令、输入/输出、`GH_TOK`、隔离配置、密钥前置条件、失败即停，不记录任何密钥值。
- [ ] 验证：`python -m py_compile tools/verify/*.py` 退出 0；`git diff --check` 退出 0；`git status --short --ignored` 中 `.oil-ui/`、`.release/` 不再作为待提交项出现。
- [ ] 提交：`chore(verify): restore native release gates under tools/verify`。

### Task 2：封掉 release 里的验收钩子，保持产品行为不变

**Files:**
- Modify: `native/minicard-bin/src/live.rs`（现有 `MC_AUDIO_PANEL` 验收钩子）
- Modify: `src-tauri/src/update.rs`（只改注释里的打包脚本路径）

**Interfaces:**
- debug 构建仍支持 `MC_AUDIO_PANEL=1` 三秒后打开音频面板；release 不再编译该分支。
- `MC_CONFIG_DIR`、`MC_LIVE_INSTANCE` 保留并记入发布记录：前者是便携/隔离配置入口，后者是并行实例后缀；`MC_ALLOW_MULTI`、`MC_UPDATE_*`、`MC_MAINUI_SS/DUMP/PAGE` 继续保持仅 debug。

- [ ] 把整个 `MC_AUDIO_PANEL` 延迟打开块放到 `#[cfg(debug_assertions)]` 守卫内（不改 debug 分支逻辑、不改正常 live 循环行为）。
- [ ] `src-tauri/src/update.rs` 顶部“打包脚本 docs/verify/…”改为 `tools/verify/mc_pack_release.py`；不改公钥、签名口径、更新协议。
- [ ] 验证 debug：`cargo test --manifest-path native/minicard-bin/Cargo.toml -- --test-threads=4`，期望 `passed ≥ 102`、`failed=0`、原 1 个 ignored 保留。
- [ ] release 字节扫描留到 Task 5 重建后：`MC_AUDIO_PANEL` 必须 `False`；`MC_CONFIG_DIR` / `MC_LIVE_INSTANCE` 为保留项，其余调试钩子为 `False`。
- [ ] 提交：`chore(release): gate audio panel fixture hook to debug`。

### Task 3：同步规范与准备 0.1.7 面向用户的发布正文

**Files:**
- Modify: `docs/typography-system.md`
- Create: `docs/release-notes-0.1.7.md`

- [ ] `typography-system.md` §7.2 第 3 条改为已施工口径：`line_y = B+8`，上一行盒底到线 8px、线到下一行盒顶 7px，线宽 1px，到两边行盒的几何距离为上 8.5 / 下 7.5；不写“各 7.5”。
- [ ] 把 §7.3 标题及首段改为“canonical v4 已于 2026-12-19 在 `06f8133` 落地；以下旧存量差距/迁移顺序保留作沿革”，并补一句“100% 实拍已做；真实 125%/150% 未验，用户豁免，见 docs/release-0.1.7-checklist.md”。规则数值与其余规范不动。
- [ ] 新写 `docs/release-notes-0.1.7.md`，300–800 个中文字符，只写用户感知到的现象，不写 Tauri/重写/工程词/液态玻璃，必须覆盖：四页更清爽且去掉了卡片库入口；卡片在桌面页统一选择并用“显示在桌面”开关；“卡片深浅/文字颜色”仍是两组手动选择；Dock 新增音量、网络、电量状态与对应面板，Wi‑Fi 可断开/连接/输密码；可在 Dock 页从开始菜单已安装应用里选择添加；窗口最大化时 Dock 自动下潜、鼠标碰屏幕底边唤出；天气城市搜索与各输入框位置修复；主界面字号层级与间距统一。
- [ ] 自检字数：`python -c "from pathlib import Path; s=Path('docs/release-notes-0.1.7.md').read_text(encoding='utf-8'); print(len(s))"`；人工删去“自适应自动翻墨”“已通过真机 125%/150%”等不实表述。
- [ ] 把本计划文件一并纳入版本控制：`git add docs/superpowers/plans/2026-12-19-release-017-cleanup-p0.md docs/release-notes-0.1.7.md docs/typography-system.md`，提交 `docs(release): plan 0.1.7 cleanup and sync typography status`。

### Task 4：整合远端 README 提交，形成唯一最终提交线

**Files:** 仅 Git 历史与 `README.md` 合并结果；预计无冲突。

- [ ] `git fetch origin main`，确认 `origin/main = 741f27f`（仅远端 README 改动）、本地领先 23/落后 1。
- [ ] 执行 `git merge --no-ff origin/main -m "Merge remote-tracking branch 'origin/main'"`。若冲突：保留本地 `0.1.7 / 纯 Win32 壳，零 Tauri / WebView2 依赖` 与四页 alt；可保留远端标题“+dock”与展示图自嘲说明，不带回 `0.1.6` 状态行。
- [ ] 核对最终 `README.md`：版本 `0.1.7`、四页 alt、无卡片库宣传；`git status --short` 干净（忽略目录除外）。**不 push。**

### Task 5：在最终代码上重建双 exe、启动自检并生成签名安装包

**Files:**
- Create（忽略）: `.release/0.1.7/source-commit.txt`、`*.sha256`、`logs/build-*.log`、`logs/pack.log`
- Artifacts（忽略）: `.release/0.1.7/dist/MiniCard-v0.1.7-win-x64.zip`、`latest.json`
- Build outputs: `native/minicard-bin/target/release/minicard-bin.exe`、`src-tauri/target/release/mini-card.exe`

- [ ] 记录 `git rev-parse HEAD > .release/0.1.7/source-commit.txt`；构建期间不再改任何产品代码。
- [ ] 先让当前正式实例走正常退出握手（旧壳隐藏消息窗 `WM_CLOSE`、等绘制进程落盘自退、确认退出码 0）；不强杀、不删用户配置。保留 `.release/0.1.7/baseline/` 仅作回退，不把备份当候选。
- [ ] 依赖顺序 release 重建，日志落盘：
  - `cargo build --release --manifest-path native/minicard-bin/Cargo.toml`，期望 exit 0，产物 mtime 为本轮。
  - `cargo build --release --manifest-path src-tauri/Cargo.toml`，期望 exit 0，且主 exe mtime 晚于 native release。
- [ ] 从 `src-tauri/target/release/mini-card.exe` 启动正式候选，等待后核对：壳与子 `minicard-bin.exe` 均存活且 Responding=True；子进程来自 `%APPDATA%\mini-card\native\0.1.7\`；本轮 native release 与已安装渲染器 SHA-256 完全一致；壳 exe 包含该 native 字节流；`FileVersion/ProductVersion=0.1.7`。记录哈希/大小/mtime 到 `.release/0.1.7/hashes.txt`。
- [ ] release 钩子扫描：`MC_AUDIO_PANEL`、`MC_UPDATE_AUTO_INSTALL`、`MC_UPDATE_RESULT_FILE`、`MC_UPDATE_API`、`MC_MAINUI_*`、`MC_ALLOW_MULTI` 均不得出现在两个 release exe；保留 `MC_CONFIG_DIR`、`MC_LIVE_INSTANCE` 并写入记录。
- [ ] 用恢复的打包器实跑：`python tools/verify/mc_pack_release.py 0.1.7 .release/0.1.7/dist`，期望退出 0、zip 与 `latest.json` 生成；核对清单 `version == "0.1.7"`、zip 的 SHA-256 与清单一致、签名可用内置公钥验证、zip 内只含预期用户文件（exe/使用说明，无脚本/日志/密钥/配置）。保存实算哈希，**不发布**。
- [ ] 提交需求：本任务只产生产物/日志，不提交二进制；若发现需改代码，退回对应任务重做并重新从 Task 5 开始。

### Task 6：在最终候选上重跑全自动门禁

**Files:** `.release/0.1.7/logs/*`（本地证据，不提交）。

- [ ] 全量单测（9 个清单，串行避免共享资源冲突）：core、mainui、bin、draw、cards、menu、shell、ui、src-tauri。期望 **0 failed**；基线为 `692 passed / 7 ignored`，若 Task 2 未增删测试应仍为该数。既有 snake_case/dead-code/linker 提示逐条注明是否历史已有，不把既有 warning 冒充新回归。
- [ ] 明确重跑 P0 自动化：`cargo test --manifest-path native/minicard-core/Cargo.toml --test p0_split_acceptance -- --test-threads=1`，期望 3 passed（并发/强拆/落盘握手仍绿）。独立人工 smoke 不在本次追加范围，历史上 A1 已跑过，发布记录不得写成“最终版重跑”。
- [ ] 重跑原生更新 E2E：`python tools/verify/mc_update_e2e.py`，输出保存 `logs/update-e2e.log`；A1 曾在 `c71b9a1` 上跑过 5/5，这次针对最终候选重跑。期望 **5/5 PASS**，good 分支重启后版本正确、卡片位置/Dock 自建条目保留；badsig/badsha/badzip/readonly 均按预期拒绝且不破坏现有 exe。此门禁不豁免。
- [ ] 打包自检：zip 重读、解压试运行不需要；由 `mc_pack_release.py` 的 PE/内嵌/版本检查加 Task 5 哈希核对完成。若脚本还提供 `--check` 或 dry-run，按 README 执行并留日志。
- [ ] 门禁收口判据：单测 0 failed、P0 3 passed、更新 E2E 5/5 PASS、打包 exit 0，全部针对 Task 5 的最终产物/最终源码。任一失败：停，不提交发布记录、不进 Task 8。

### Task 7：写下真实证据、豁免与发布清单，本地收口

**Files:**
- Create: `docs/release-0.1.7-checklist.md`

- [ ] 记录发布范围：HEAD/合并提交、版本 0.1.7、主要功能段 B/D/E/A1/B3 v3/canonical v4；**液态玻璃延期至下一版本，不在包内**。
- [ ] 贴实算证据而非旧值：最终源码提交、主 exe/native release/已安装渲染器 SHA-256 与大小、zip/`latest.json` SHA-256、签名验证结果、全量单测实际 passed/failed/ignored、P0 3 passed、更新 E2E 五场景逐项结果、调试钩子扫描结果。
- [ ] 单独建“用户豁免（非 PASS）”表，逐项列：真实 125%/150% DPI 逐页成像与多屏/混合 DPI；悬停/按下/焦点/禁用/空态/错误独立截图矩阵；E 段真实物理硬件/热插拔/26100 复验与空载 CPU A/B；Dock 避让真实独占游戏/F11、Explorer OLE、底部/自动隐藏任务栏；Lift 未过 D0 而按用户选定的平衡曲线入账。每项状态写“未验—用户豁免（2026-12-19）”，依据写“用户日常使用未发现问题，明确不追加真机验证”。
- [ ] 写清保留的环境入口与回退：`MC_CONFIG_DIR`/`MC_LIVE_INSTANCE` 保留原因；正式旧实例退出握手；v0.1.6 仍是公开回退；未推送前不产生远端影响。
- [ ] `git diff --check`；`git status --short` 仅应显示本清单待提交，忽略目录 `.oil-ui/`、`.release/` 不出现。`git add docs/release-0.1.7-checklist.md docs/release-notes-0.1.7.md docs/typography-system.md` 等明确路径，不用 `git add -A`；提交 `docs(release): record 0.1.7 verification and waivers`。
- [ ] 复核最终 `git status --short` 为空、`git log --oneline -5` 在本地线、无任何密钥/日志/截图/zip 被跟踪。到此处为 **GO for publish review**：把版本、提交、哈希、门禁结果、豁免表、草稿正文交给用户确认。

### Task 8：最终发版交接（用户本人执行，代理不执行）

**Files:** 远端 Git refs / GitHub Release；由用户控制。代理只读地准备说明，不改远端。

**Task 7 结束时交给用户的四样东西：**
- 干净且已验证的本地提交线（含提前合入的远端 README 提交，仍领先远端，可直接 fast-forward push）。
- `.release/0.1.7/dist/MiniCard-v0.1.7-win-x64.zip`、`latest.json` 及其实算 SHA-256/签名核对结果。
- `docs/release-notes-0.1.7.md`（Release 正文）与 `docs/release-0.1.7-checklist.md`（证据、豁免、回退）。
- 本任务下面的发版步骤与 `tools/verify/README.md` 的核对命令。

**用户最终发版步骤：**

- [ ] 用户审阅发布清单与正文，确认要公开的提交、产物与版本；**GitHub Release 的公开动作必须由用户本人执行**。
- [ ] 用户决定并执行远端提交：推送最终 `main`，打并推送 annotated tag `v0.1.7`（标题 `Mini Card 0.1.7`），核对远端 main/tag 指向最终提交。若用户另行明确委托代理只做推送/tag，代理也仅限该委托范围，不代点公开。
- [ ] 用户在 GitHub 创建 `v0.1.7` Release（可先存 draft），正文用发布说明，只上传签名 zip 与 `latest.json`；确认无液态玻璃宣称、无未验冒充实测、无密钥/日志混入。
- [ ] 用户在具备真实凭证的环境运行 `python tools/verify/mc_rel_check.py`（`GH_TOK` 只走环境），期望 ALL PASS；核对远端 `latest.json` 的版本与 zip 哈希、签名和本地一致。失败则停在草稿，不公开。
- [ ] **用户本人执行最后一步：公开 Release。** 代理不调用 GitHub API/网页/GitHub CLI 创建、编辑、上传或公开该 Release，不把“本地已准备好”说成“已发布”。
- [ ] 用户公开后可告知代理做只读回查：`GET /repos/candx233/mini-card/releases/latest` 应返回 `tag_name=v0.1.7`、非 draft/prerelease、两资产名与大小/哈希正确；那次只读核对仅汇报远程状态，不改变发布事实。
