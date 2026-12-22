# tools/verify — Mini Card 本地发版工具

这里是 0.1.7 发版门禁所需的最小工具集，从 A1 收口时记录的本机脚本恢复而来，仅去掉了本机路径依赖。所有命令都在**仓库根目录**执行，默认读写仓库内已被忽略的 `.release/<version>/`；任何脚本都**不会上传、创建 tag 或公开 GitHub Release**。

## 环境与密钥前置条件

- Python 3.12；打包、假更新服务器与验签需要 `cryptography`（Ed25519）。
- 构建统一在仓库根用根 Cargo workspace 的 xtask：`cargo xtask build-release` 按 native → shell 顺序构建并自检；`cargo xtask build-release --legacy-config` 为两者同时开启编译 feature `legacy_config`。本目录工具只消费产物，不代替构建。
- 正式构建产物（根 workspace 默认 target）：`target/release/minicard-bin.exe` 与 `target/release/mini-card.exe`。若设置了非空 `CARGO_TARGET_DIR`，target 根改为该目录，两产物位于 `<target>/release/`；相对路径按仓库根解析（不随调用者 cwd 变化），正常发版不要设置该变量。
- 调试构建产物（仅更新 E2E 的沙箱使用）：`target/debug/mini-card.exe`（同样受 `CARGO_TARGET_DIR` 覆盖，位于 `<target>/debug/mini-card.exe`），必须是当前最终源码的 debug 构建，才会启用 `MC_UPDATE_API` / `MC_UPDATE_AUTO_INSTALL` / `MC_UPDATE_RESULT_FILE` / `MC_ALLOW_MULTI` 等仅 debug 钩子。
- 产物路径统一由同目录 `mc_paths.py`（仅标准库）解析，`mc_pack_release.py`、`mc_rel_check.py`、`mc_release_scan.py`、`mc_update_e2e.py` 共用同一口径，不再各自硬编码旧 target 目录。
- **签名私钥**：运行时只从 `%APPDATA%\mini-card\keys\minicard-signing.key` 读取（打包与假更新服务器共用同一把真钥）。跑门禁前确认它已存在且是可用的 Ed25519 私钥；缺失时脚本直接失败。打包在写清单前还会核对私钥对应公钥与 `src-tauri/src/update.rs` 的 `PUBKEY_B64` 一致，不配对即拒绝。`genkey` 仅供首次建钥，**不要**为通过门禁或补回发布私钥而运行它生成新钥，也不要把私钥复制到仓库、`.release/`、日志、清单或提交里。本 README 与任何日志都不记录密钥值。
- `GH_TOK` 只从环境变量读取，供 `mc_rel_check.py` 调 GitHub API；不要写进脚本、README 或日志。本机没有真实凭证时不要运行远端核对。

## 五个命令

### 1. `mc_pack_release.py` — 打签名安装包

```powershell
python tools/verify/mc_pack_release.py 0.1.7 .release/0.1.7/dist
# 省略 outdir 时默认输出到 .release/<version>/
python -m py_compile tools/verify/mc_pack_release.py
```

- **输入**：命令行版本号（必须等于 `src-tauri/Cargo.toml` 的 `[package] version`）、release `mini-card.exe`、native release `minicard-bin.exe`（默认取 `<repo>/target/release/` 下两产物，受 `CARGO_TARGET_DIR` 覆盖）、仓库 `LICENSE`、运行时私钥。
- **校验**：签名前直接调用 `mc_release_scan.py` 的字节白名单门禁（误用 `dev-hooks` 的产物即便版本/PE 正确也拒绝打包）；`mini-card.exe` mtime 不早于 native release；主 exe 逐字节内嵌当前 native release；PE `FileVersion`/`ProductVersion` 等于发布版本且含可提取图标；exe 内含对应版本标记且无其它版本残留标记；生成的 zip 通过 `ZipFile.testzip()` CRC 校验。
- **输出**：`MiniCard-v<version>-win-x64.zip`（仅含 `MiniCard-v<version>/mini-card.exe`、`使用说明.txt`、`LICENSE`）与 `latest.json`（`version` / `tag` / `asset` / `size` / `sha256` / `sig` / `pubkey`）。签名口径 `ed25519(version|sha256)`，签名 base64 存于 `sig`。stdout 打印实算包哈希与校验结果。
- **退出**：任何断言失败即非零退出且不产出可用候选；成功退出 0。不发网络请求、不上传。

### 2. `mc_update_e2e.py` — 原生更新端到端门禁（五场景）

```powershell
python tools/verify/mc_update_e2e.py
# 只调试拒绝类场景、且明确不要求 good 通过时，可保留正在运行的正式实例（必须显式列出场景，不要带 good）：
python tools/verify/mc_update_e2e.py --no-restore badsig
# 仅当明确接受脚本临时强停正式实例并在结束后尝试拉回时，才显式开启：
python tools/verify/mc_update_e2e.py --stop-existing
# 只跑某几个场景：
python tools/verify/mc_update_e2e.py good badsha
# 用隔离构建的当前候选验收（推荐；全新空夹具目录，不覆盖旧 e2e 证据/已安装渲染器）：
python tools/verify/mc_update_e2e.py --debug-exe <当前debug壳> --release-exe <候选release壳> --work-dir <全新夹具目录>
```

- **输入**：当前 debug `mini-card.exe`（沙箱被更新前）、当前 release `mini-card.exe`（打进假更新包并被 good 场景替换进沙箱）、运行时私钥（假服务器给测试清单签名）。默认取 `<target>/debug/mini-card.exe` 与 `<target>/release/mini-card.exe`（`<target>` 默认仓库根 `target/`，受 `CARGO_TARGET_DIR` 覆盖，相对路径按仓库根解析）；`--debug-exe` / `--release-exe` / `--work-dir` 可显式指向隔离构建的当前候选和夹具目录。自定义 `--work-dir` 必须是**不存在或为空**的目录，拒绝当前目录、仓库根及其祖先、已有内容的旧证据目录（不提供覆盖开关）；默认目录保持旧行为。
- **隔离配置**：默认工作目录为仓库 `.release/<version>/e2e/`（`WORK`），其中 `sandbox/` 是沙箱可执行目录，`cfg_<场景>/` 是隔离配置目录，`appdata/` 是沙箱与 seed/更新后等**被测子进程**的隔离 `APPDATA`，`req_<场景>.log` 是假 API 请求日志，`result_<场景>.txt` 是自动安装结果文件。沙箱用 `MC_CONFIG_DIR` 指向隔离目录、用 `MC_LIVE_INSTANCE` 区分并行实例后缀，且这些子进程的环境 `APPDATA` 指向隔离目录：**不会**读写真实 `%APPDATA%\mini-card\` 的用户配置，也不会把新候选内嵌的 native 解到真实已安装目录，还不把测试配置复制进去。假 API 只监听 `127.0.0.1` 的本地端口（`PORT = 8700 + pid % 200`，范围 8700–8899，由进程 PID 推导以减少碰撞，并非真随机），不访问真实 GitHub；假服务器仍由父 Python 读取既有私钥，不复制密钥。
- **输出**：对每个场景打印 `[PASS]/[FAIL]`、结果文件原文、假服务器收到的请求、沙箱 exe 哈希与各项判据；结尾 `总计：N/5 场景通过`。全部通过退出 0，否则退出 1。
- **场景**：`good`（替换后沙箱 exe == 假包内 release exe、26s 后沙箱新实例仍存活、隔离 `cards.toml` 的卡片位置与 `dock.toml` 自建条目保留）；`badsig`（签名坏，下载前拒绝）；`badsha`（清单 sha 改坏后用同一把真钥重签，验签通过并下载，最终由 sha256 比对拒绝）；`badzip`（服务字节被改坏，下载后 sha256 拒绝）；`readonly`（沙箱目录只读，提前报目录不可写）。拒绝类四个场景都要求沙箱 exe 未被改动。
- **正式实例保护与单实例锁（跑前必读）**：`good` 分支会把沙箱 exe 换成**最终 release exe** 并验证它 26s 后仍存活。release 构建忽略仅 debug 的 `MC_ALLOW_MULTI`，新 release 实例会按正常单实例规则等待全局互斥锁（`--after-update` 最多等 20s 后自行退出），因此**全量五场景门禁要求跑前没有任何正式 release 实例在运行**。默认模式一旦检测到任何非沙箱 `mini-card.exe` 就直接报错退出（非零），不会停止或拉回任何进程；此时应先用正常退出握手（隐藏壳窗 `WM_CLOSE`，等待壳与绘制进程落盘自退、退出码 0）停掉正式实例，再重跑默认完整五场景。跑完不会自动拉回，需再正常启动最终 release exe 并核对壳/子进程存活且 Responding=True。
- **`--stop-existing` 与 `--no-restore` 的取舍**：仅显式 `--stop-existing` 才会按 PID 树强停检测到的正式实例，并在结束时只用**被停进程原来的 exe 路径**拉回（不会用 `--release-exe` 候选去恢复，因此候选不会写真实已安装目录；拉回的原正式实例仍按正常启动读写真实配置/已安装 native）。它不符合最终候选“正常落盘退出”的口径，最终门禁不要使用。`--no-restore` 不拦截也不停止/拉回/修改正式实例（检测到时只打印提示），仅适合单独调试 `badsig`/`badsha`/`badzip`/`readonly` 拒绝类场景；不要用它跑最终五场景，调试沙箱虽可因 `MC_ALLOW_MULTI` 与正式实例并存，但 `good` 替换出的 release 新实例会被正式实例的单实例锁挡住而退出，实测表现为 `good` FAIL。两开关互斥。
- 脚本内部依赖同目录 `mc_update_test_server.py`；每轮启动假服务器前会清理命令行含 `mc_update_test_server` 的遗留 Python 服务器，因此不要与另一轮 E2E 并发运行。

### 3. `mc_update_test_server.py` — 假 GitHub API（E2E 内部助手）

```powershell
# 通常不需要手工启动，由 mc_update_e2e.py 自动以子进程运行：
python tools/verify/mc_update_test_server.py <port> <zip> <mode> [reqlog]
```

- **输入**：监听端口、假更新包 zip、模式（`good` / `badsig` / `badsha` / `badzip` / `nosig`）、可选请求日志路径；环境变量 `MC_TEST_VER` 指定假版本（E2E 传入 Cargo 版本 +1）。导入 `mc_pack_release.load_key` 读取运行时私钥，为 `good`/`badsha` 生成有效签名或按模式改坏签名/sha/字节。
- **输出**：仅监听 `127.0.0.1:<port>`，路由 `GET /releases/latest`、`/latest.json`、`/pkg.zip`；写 `reqlog` 供 E2E 断言。仅用于测试，**不是**发布服务器，不连接真实 GitHub。

### 4. `mc_rel_check.py` — 已上传 tag/Release 的最终一致性核对

```powershell
$env:GH_TOK = '<只走本机环境变量的真实凭证>'
python tools/verify/mc_rel_check.py
# 也可显式指定 release_id 与 tag（默认取 Cargo 版本 tag）：
python tools/verify/mc_rel_check.py <release_id> v0.1.7
```

- **输入**：环境变量 `GH_TOK`；本地 annotated tag（必须指向发布提交）；`src-tauri/Cargo.toml` 版本；`src-tauri/src/update.rs` 的 `PUBKEY_B64`；本地签名包与清单（由 `mc_pack_release.py` 产出）：优先读 `.release/<version>/dist/MiniCard-v<version>-win-x64.zip` 与 `dist/latest.json`（`0.1.7` 发版目录即如此），该目录没有产物时回退读 `.release/<version>/` 下同名产物（`mc_pack_release.py` 省略 outdir 时的默认位置）；`target/release/mini-card.exe`（`<target>` 默认仓库根 `target/`，受 `CARGO_TARGET_DIR` 覆盖，相对路径按仓库根解析）。脚本用上述本机 release exe 与本地包作为期望值现场推导，不手抄旧哈希。
- **核对**：GitHub 上对应 draft/release 的 `tag_name` 指向本地 tag，`target_commitish` 解析后的提交等于该 tag 指向的发布提交（接受完整 SHA、本地可解析的短 SHA/分支或 tag 名，以及仅远端可见时经 GitHub commits 只读 API 解析的 ref）；资产恰为 `[zip, latest.json]` 且大小与本地一致；远端 zip SHA-256 == 本地清单 == 本地发布 exe 所在包；远端 `latest.json` 与本地逐字段一致且 `version/tag/size/sha256/pubkey` 自洽；Ed25519 签名可用 `latest.json` 公钥（应等于 `update.rs` 内公钥）验过；包内 exe 哈希 == 本地 release exe。
- **输出**：逐项打印本地/远端摘要，全部通过打印 `ALL RELEASE CHECKS PASS` 并退出 0；缺 `GH_TOK`、缺本地 tag、任何不一致都会断言失败非零退出。
- **凭证边界**：只做 GitHub API 的读取核对，不上传、不修改 Release、不打 tag；`GH_TOK` 只从环境注入，本仓库不保存 token。

### 5. `mc_release_scan.py` — release 卫生字节白名单门禁

```powershell
python tools/verify/mc_release_scan.py
# 或指向隔离构建的候选产物（不覆盖既有 release）：
python tools/verify/mc_release_scan.py --native <target>/release/minicard-bin.exe --shell <target>/release/mini-card.exe
```

- **输入**：`native/` 与 `src-tauri/` 下全部 Rust 源码里的 `MC_*` 名字（含注释/测试名），以及两个 release exe；缺省路径为 `<target>/release/minicard-bin.exe` 与 `<target>/release/mini-card.exe`（`<target>` 默认仓库根 `target/`；`CARGO_TARGET_DIR` 非空时覆盖，相对路径按仓库根解析）。
- **白名单**：release 只允许且必须保留 `MC_CONFIG_DIR`、`MC_LIVE_INSTANCE`、`MC_LEGACY_CONFIG`（最后一个为旧单文件回退保留，见下；shell 进程自身只要求 `MC_CONFIG_DIR` 与 `MC_LEGACY_CONFIG`，`MC_LIVE_INSTANCE` 属于内嵌 native）。其余源码里出现的 `MC_*`（包括仅 debug/测试/feature 的）一律不得以 ASCII/UTF-8 或 UTF-16LE 出现在两个 exe 中；`--probe`、`--dump`、`--wall-raw`、`--hold-ms`、`--roll-ms` 等仅 probe 的 CLI 开关、`MiniCardDebugClick`、读回错误文案等旧取证标记同样应零命中（连续字节标记是辅助，`MC_*` 与源码门控才是主判据）。源码根缺失/为空/读取失败/白名单名字未在源码出现会直接失败，不静默放行。
- **dev-hooks 边界**：`minicard-bin` 默认 release 不编译 probe/dump/demo/验收后门；debug 构建自动保留，release 测试/台架不是自动启用，只能在独立 `CARGO_TARGET_DIR` 显式 `--features dev-hooks` 构建（仅 native 侧；壳的既有 debug 钩子仍只在 debug 构建）。产物不得拿来发版，`mc_pack_release.py` 会在签名前调用本门禁拒绝。`MC_*` 清单从源码实时收集，不是固定短名单。
- **输出**：只读打印源码名字计数、白名单命中、任一混入/缺失；全过打印 `ALL RELEASE SCAN CHECKS PASS` 并退出 0，否则非零。不读私钥、不联网、不修改产物。纯内存/临时目录回归见下文「纯本地单测」。
- **legacy_config 回退**：`MC_LEGACY_CONFIG=1` 或编译 feature `legacy_config` 回到旧单文件 `config.toml`，`stamp()` 在该模式下跟踪旧单文件以保持热载。需要编译期回退时，在仓库根用根 workspace 的 xtask 一次给两个进程同时开启该 feature（按 native → shell 顺序构建并自检；两进程必须一致）：
  ```powershell
  cargo xtask build-release --legacy-config
  ```
  需要隔离产物时可指定 `CARGO_TARGET_DIR`（绝对路径，或相对仓库根的路径），校验脚本按同一口径定位 `<target>/release/` 两产物。日常默认构建 `cargo xtask build-release` 不启用该 feature；`cargo xtask test` 默认跑完整 workspace。回退模式的指纹热载由 `legacy_config_feature_hot_reload`（仅开 feature 的测试进程运行）与默认 `legacy_config_hot_reload`（运行期 env 模式）分别验证；需要时可单独运行 `cargo test -p minicard-core --features legacy_config --test legacy_config_feature_hot_reload --locked`，不宣称整套单测都适用于回退模式。

## 纯本地单测（不读私钥、不碰产物/网络）

`tools/verify` 没有 `__init__.py`，从仓库根按命名空间包运行，或让 `unittest` 自动发现全部 `test_*.py`：

```powershell
python -m unittest discover -s tools/verify -p "test_*.py" -v
# 等价地显式点名两个测试模块：
python -m unittest tools.verify.test_mc_paths tools.verify.test_mc_release_scan -v
# 只跑既有白名单/源码扫描回归：
python -m unittest tools.verify.test_mc_release_scan -v
```

- `test_mc_paths.py`：覆盖 `<repo>/target` 默认值、绝对/相对 `CARGO_TARGET_DIR`（相对路径锚定仓库根，不受调用者 cwd 影响）、空/空白覆盖回退，以及四个脚本的默认产物定位是否复用 `mc_paths`。全部只在内存/临时目录中计算或加载脚本顶层定义，不读取真实 release/debug 产物、私钥，不访问网络。
- `test_mc_release_scan.py`：纯内存/临时目录的字节白名单与源码扫描回归（沿用既有测试）。
- 上述单测都不启动打包、更新 E2E 或假更新服务器，也不读写 `.release/` 或 `target/`。

## 门禁纪律：失败即停

- 上述自动化门禁**不可用豁免顶掉**：打包非零、单测有 failed、P0 自动化失败、更新 E2E 非 5/5、清单/签名/远端一致性任一失败，立即停止发版流程并修复根因；不得用旧包、旧哈希或手工改写清单绕过。
- 仅人工/物理硬件验证可按发布清单记录为“未验—用户豁免（2026-12-19）”，自动化结果必须如实记录为实际运行值。
- 失败即停也意味着不能把失败的 E2E 运行改写成 PASS：保留失败日志、定位是产品缺陷还是台架前置条件，再按正确前置条件在最终候选上重跑，只有实跑达到 5/5 才进入发布记录。
- 最后公开 GitHub Release 必须由用户本人操作；代理与这些脚本都不执行公开动作。

## 本地检查与路径适配

- Python 文件检查：Windows PowerShell 下 Python 不自动展开 `*.py`，请用 `$files = (Get-ChildItem tools/verify/*.py).FullName; python -m py_compile $files`，或直接运行 `cargo xtask verify`（会编译检查全部工具、发现并运行 `test_*.py`，再对当前 release 产物执行字节白名单扫描）。
- 路径回归：`mc_paths.py` 统一解析 workspace target，`test_mc_paths.py` 覆盖默认/相对/绝对 `CARGO_TARGET_DIR` 以及四个脚本的默认定位；`test_mc_release_scan.py` 保留白名单与源码扫描回归。这些单测不读私钥、不访问网络、不启动打包或 E2E。
- 这里不替代真实发版门禁：实际候选仍需按上文执行有序 release 构建、签名打包、隔离的更新 E2E 以及（有凭证时的）远端一致性核对。
