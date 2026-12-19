# tools/verify — Mini Card 本地发版工具

这里是 0.1.7 发版门禁所需的最小工具集，从 A1 收口时记录的本机脚本恢复而来，仅去掉了本机路径依赖。所有命令都在**仓库根目录**执行，默认读写仓库内已被忽略的 `.release/<version>/`；任何脚本都**不会上传、创建 tag 或公开 GitHub Release**。

## 环境与密钥前置条件

- Python 3.12；打包、假更新服务器与验签需要 `cryptography`（Ed25519）。
- 正式构建产物：`src-tauri/target/release/mini-card.exe` 与 `native/minicard-bin/target/release/minicard-bin.exe`（若设置了 `CARGO_TARGET_DIR`，打包器按 `<CARGO_TARGET_DIR>/release` 定位；正常发版不要设置该变量）。
- 调试构建产物（仅更新 E2E 的沙箱使用）：`src-tauri/target/debug/mini-card.exe`，必须是当前最终源码的 debug 构建，才会启用 `MC_UPDATE_API` / `MC_UPDATE_AUTO_INSTALL` / `MC_UPDATE_RESULT_FILE` / `MC_ALLOW_MULTI` 等仅 debug 钩子。
- **签名私钥**：运行时只从 `%APPDATA%\mini-card\keys\minicard-signing.key` 读取（打包与假更新服务器共用同一把真钥）。跑门禁前确认它已存在且是可用的 Ed25519 私钥；缺失时脚本直接失败。**不要**为通过门禁而运行 `genkey` 生成新钥，也不要把私钥复制到仓库、`.release/`、日志、清单或提交里。本 README 与任何日志都不记录密钥值。
- `GH_TOK` 只从环境变量读取，供 `mc_rel_check.py` 调 GitHub API；不要写进脚本、README 或日志。本机没有真实凭证时不要运行远端核对。

## 四个命令

### 1. `mc_pack_release.py` — 打签名安装包

```powershell
python tools/verify/mc_pack_release.py 0.1.7 .release/0.1.7/dist
# 省略 outdir 时默认输出到 .release/<version>/
python -m py_compile tools/verify/mc_pack_release.py
```

- **输入**：命令行版本号（必须等于 `src-tauri/Cargo.toml` 的 `[package] version`）、release `mini-card.exe`、native release `minicard-bin.exe`、仓库 `LICENSE`、运行时私钥。
- **校验**：`mini-card.exe` mtime 不早于 native release；主 exe 逐字节内嵌当前 native release；PE `FileVersion`/`ProductVersion` 等于发布版本且含可提取图标；exe 内含对应版本标记且无其它版本残留标记。
- **输出**：`MiniCard-v<version>-win-x64.zip`（仅含 `MiniCard-v<version>/mini-card.exe`、`使用说明.txt`、`LICENSE`）与 `latest.json`（`version` / `tag` / `asset` / `size` / `sha256` / `sig` / `pubkey`）。签名口径 `ed25519(version|sha256)`，签名 base64 存于 `sig`。stdout 打印实算包哈希与校验结果。
- **退出**：任何断言失败即非零退出且不产出可用候选；成功退出 0。不发网络请求、不上传。

### 2. `mc_update_e2e.py` — 原生更新端到端门禁（五场景）

```powershell
python tools/verify/mc_update_e2e.py
# 只调试拒绝类场景、且明确不要求 good 通过时，可保留正式实例：
python tools/verify/mc_update_e2e.py --no-restore
# 只跑某几个场景：
python tools/verify/mc_update_e2e.py good badsha
```

- **输入**：当前 debug `mini-card.exe`（沙箱被更新前）、当前 release `mini-card.exe`（打进假更新包并被 good 场景替换进沙箱）、运行时私钥（假服务器给测试清单签名）。
- **隔离配置**：工作目录固定在仓库 `.release/<version>/e2e/`（`WORK`），其中 `sandbox/` 是沙箱可执行目录，`cfg_<场景>/` 是隔离配置目录，`req_<场景>.log` 是假 API 请求日志，`result_<场景>.txt` 是自动安装结果文件。沙箱用 `MC_CONFIG_DIR` 指向隔离目录、用 `MC_LIVE_INSTANCE` 区分并行实例后缀，**不会**读写真实 `%APPDATA%\mini-card\` 的用户配置，也不会把测试配置复制进去。假 API 只监听 `127.0.0.1` 的本地端口（`PORT = 8700 + pid % 200`，范围 8700–8899，由进程 PID 推导以减少碰撞，并非真随机），不访问真实 GitHub。
- **输出**：对每个场景打印 `[PASS]/[FAIL]`、结果文件原文、假服务器收到的请求、沙箱 exe 哈希与各项判据；结尾 `总计：N/5 场景通过`。全部通过退出 0，否则退出 1。
- **场景**：`good`（替换后沙箱 exe == 假包内 release exe、26s 后沙箱新实例仍存活、隔离 `cards.toml` 的卡片位置与 `dock.toml` 自建条目保留）；`badsig`（签名坏，下载前拒绝）；`badsha`（清单 sha 改坏后用同一把真钥重签，验签通过并下载，最终由 sha256 比对拒绝）；`badzip`（服务字节被改坏，下载后 sha256 拒绝）；`readonly`（沙箱目录只读，提前报目录不可写）。拒绝类四个场景都要求沙箱 exe 未被改动。
- **正式实例与单实例锁（跑前必读）**：`good` 分支会把沙箱 exe 换成**最终 release exe** 并验证它 26s 后仍存活。release 构建忽略仅 debug 的 `MC_ALLOW_MULTI`，新 release 实例会按正常单实例规则等待全局互斥锁（`--after-update` 最多等 20s 后自行退出），因此**全量五场景门禁要求跑前没有任何正式 release 实例在运行**。最终候选在跑时，先用正常退出握手（隐藏壳窗 `WM_CLOSE`，等待壳与绘制进程落盘自退、退出码 0）停掉正式实例，再运行本脚本；此时脚本检测不到非沙箱实例，不会强停任何进程，跑完也不会自动拉回，需再正常启动最终 release exe 并核对壳/子进程存活且 Responding=True。
- **不要用 `--no-restore` 跑最终五场景门禁**：它不会停正式实例，调试沙箱可因 `MC_ALLOW_MULTI` 并存，但 `good` 替换成的 release 新版会被正在运行的正式实例挡在单实例锁外而退出，实测表现为 `good` FAIL（其余拒绝类可 PASS）。该开关只适合在不干扰正式实例的前提下单独调试 `badsig`/`badsha`/`badzip`/`readonly`。不带 `--no-restore` 的默认模式若检测到正式实例会按 PID 树强停它并在结束时拉回，不符合最终候选“正常落盘退出”的口径，所以最终验证应先正常退出正式实例再跑默认模式。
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

- **输入**：环境变量 `GH_TOK`；本地 annotated tag（必须指向发布提交）；`src-tauri/Cargo.toml` 版本；`src-tauri/src/update.rs` 的 `PUBKEY_B64`；本地签名包与清单（由 `mc_pack_release.py` 产出）：优先读 `.release/<version>/dist/MiniCard-v<version>-win-x64.zip` 与 `dist/latest.json`（`0.1.7` 发版目录即如此），该目录没有产物时回退读 `.release/<version>/` 下同名产物（`mc_pack_release.py` 省略 outdir 时的默认位置）；`src-tauri/target/release/mini-card.exe`。脚本用上述本机 release exe 与本地包作为期望值现场推导，不手抄旧哈希。
- **核对**：GitHub 上对应 draft/release 的 `tag_name` 指向本地 tag，`target_commitish` 解析后的提交等于该 tag 指向的发布提交（接受完整 SHA、本地可解析的短 SHA/分支或 tag 名，以及仅远端可见时经 GitHub commits 只读 API 解析的 ref）；资产恰为 `[zip, latest.json]` 且大小与本地一致；远端 zip SHA-256 == 本地清单 == 本地发布 exe 所在包；远端 `latest.json` 与本地逐字段一致且 `version/tag/size/sha256/pubkey` 自洽；Ed25519 签名可用 `latest.json` 公钥（应等于 `update.rs` 内公钥）验过；包内 exe 哈希 == 本地 release exe。
- **输出**：逐项打印本地/远端摘要，全部通过打印 `ALL RELEASE CHECKS PASS` 并退出 0；缺 `GH_TOK`、缺本地 tag、任何不一致都会断言失败非零退出。
- **凭证边界**：只做 GitHub API 的读取核对，不上传、不修改 Release、不打 tag；`GH_TOK` 只从环境注入，本仓库不保存 token。

## 门禁纪律：失败即停

- 上述自动化门禁**不可用豁免顶掉**：打包非零、单测有 failed、P0 自动化失败、更新 E2E 非 5/5、清单/签名/远端一致性任一失败，立即停止发版流程并修复根因；不得用旧包、旧哈希或手工改写清单绕过。
- 仅人工/物理硬件验证可按发布清单记录为“未验—用户豁免（2026-12-19）”，自动化结果必须如实记录为实际运行值。
- 失败即停也意味着不能把失败的 E2E 运行改写成 PASS：保留失败日志、定位是产品缺陷还是台架前置条件，再按正确前置条件在最终候选上重跑，只有实跑达到 5/5 才进入发布记录。
- 最后公开 GitHub Release 必须由用户本人操作；代理与这些脚本都不执行公开动作。
