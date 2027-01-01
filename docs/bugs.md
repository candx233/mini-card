# Mini Card Bug 记录

这是长期维护的缺陷账本：只记用户反馈过或已经复现的 bug，方便集中回看、避免遗忘。修完并验证后**同时打勾 `[x]` 并划掉原文**，保留编号、原因和修复落点，不删历史条目。

## 待修复

## 已修复

- [x] ~~**BUG-003　主界面 Dock 页的「添加应用」按钮上沿紧贴标题栏最小化/最大化/关闭三键的下沿，两个区域看起来连在一起。**~~
  - **现象（2027-01-01，用户反馈）**：Dock 页右上角「添加应用」按钮的顶边与窗口右上角三个标题栏按钮（最小化 / 最大化 / 关闭）的底边齐平、没有间隙；三个标题栏按钮悬停时底色正好铺到 y=30，与「添加应用」按钮的顶边直接相接。需要把「添加应用」按钮往下调一点。
  - **根因**：`native/minicard-mainui/src/dock.rs` 的 `geometry()` 原先以 `header.title.y + theme::LH_PAGE_TITLE * 0.5` 作为按钮中心线；页面标题顶边 `header.title.y` 是 30（正好是 `Layout::TITLEBAR_H`），标题行高 32，居中后 32 高按钮顶边落回 30，于是按钮从页头带最顶端开始画，与标题栏三键底边零间距。
  - **修复（2027-01-01）**：`dock.rs::geometry()` 给「添加应用」按钮中心线增加 `theme::GAP_S = 8`，按钮矩形由 `Rect(868, 30, 108, 32)` 下移为 `Rect(868, 38, 108, 32)`（992 宽）；横向位置、宽度、右缘贴 `l.right()` 与按钮内图标/文字居中均不变，标题栏三键和其他页头元素未动。
  - **验证（2027-01-01）**：`header_is_fixed_and_uses_the_shared_template` 更新断言按钮顶边 `= Layout::TITLEBAR_H + GAP_S = 38` 且 `> TITLEBAR_H`；`cargo test --workspace --locked` 全绿（117 个 mainui 单测通过），按钮命中矩形独立由 `controls.add_button` 派生未受影响。未另做实机截图复验。
- [x] ~~**BUG-002（测试稳定性，用户界面无直接表现）`cargo xtask test` 默认并行跑全量时，`minicard-core --lib` 测试进程在 `ntdll.dll` 访问冲突退出（0xc0000005）。**~~
  - **复现与现场（2026-12-26）**：默认并行全量连续两次在 `minicard-core --lib` 以 `0xc0000005` 退出；串行全绿，单独默认并行也可能通过。崩溃日志最后完成的用例只是输出顺序，不能指向正在执行的测试。复核 `%LOCALAPPDATA%\CrashDumps` 中 `minicard_core-48af23fe52e63aa8.exe.4704.dmp`、`.9696.dmp`：异常线程都停在 `recycle::tests::只读查询返回自洽的整机汇总` → `recycle::query()` → `SHQueryRecycleBinW`；读访问地址 `0x7ff87fd9e1d4`、`0x7ff87fd7d2b4` 都落在 dump 的已卸载模块 `urlmon.dll` 范围内，RIP 位于 `ntdll.dll` 的访问冲突处理路径。并发线程正在 `dock_backend::tests::resolve_lnk_refreshes_when_shortcut_is_replaced_and_reports_custom_icon` 中创建/解析 ShellLink，并执行 `CoUninitialize`（一份 dump 的栈明确在 `CoUninitialize`，另一份 RIP 在 `Windows.FileExplorer.Common.dll`）。
  - **根因**：`SHQueryRecycleBinW` 查询线程没有初始化本线程的 COM 单线程套间，而并行的 ShellLink、Shell 图标入口各自反复 `CoInitializeEx` / `CoUninitialize`，短生命周期 STA 结束时把进程级 Shell/COM 组件卸载；未持有套间引用的查询线程仍在已卸载的 `urlmon`/`iertutil` 代码中执行，最终在原生层访问冲突。串行时没有别的线程在查询中途反初始化并卸载组件，所以只掩盖竞态。`recycle::open()` 与 `icon_cache::private_icon_bgra()` 也缺少同类套间守卫。
  - **修复（2026-12-26）**：新增 `native/minicard-core/src/com_guard.rs`，把原先分散在 `dock_backend` 与 `recycle` 的两份守卫合并为统一的每线程 `ComSta`（成功初始化含 `S_FALSE` 才在同一线程配对 `CoUninitialize`；`RPC_E_CHANGED_MODE` 不反初始化，守卫不可跨线程发送）。`recycle::query()`、`recycle::open()`、`icon_cache::private_icon_bgra()` 均持有守卫覆盖整个 Shell 调用及 COM 对象生命周期；ShellLink 读写、快捷方式 fixture、Shell 图标回退、回收站清空/系统图标统一复用该守卫。保留已有的进程级 Shell 图像列表互斥，不用全局长锁跨过清空回收站的模态对话框。
  - **验证（2026-12-26～27）**：新增回归 `com_guard::tests::concurrent_recycle_queries_and_icon_extraction_do_not_access_unloaded_shell_components`，并发混合回收站查询、ShellLink 解析与文件夹/文档/exe/默认及自定义快捷方式图标提取。仅撤掉 `query()` 的套间守卫时该回归复现原生崩溃（WER 记录 `ntdll.dll` `0xc0000005`）；修复后回归独立进程连续 8 次通过，最终版再随默认全量复核通过。默认并行 `cargo test -p minicard-core --lib --locked` 修复后累计 12 次全绿（130 passed / 0 failed / 4 ignored，其中最终版 4 次）；默认并行 `cargo xtask test` 修复后累计 8 次全绿（每次 809 passed / 0 failed / 12 ignored，其中最终版 2 次）；`cargo xtask check` 通过，改动文件 `rustfmt --check` 通过。`cargo xtask build-release` 自检通过，重启后新旧进程/窗口与二进制哈希核对正常。
- [x] ~~**BUG-001　主界面左上角的标志不是 Mini Card 的官方标志。**~~
  - **现象**：四个页面共用的 rail 顶部画的是一个白底、深色描边的单圆角方框，蓝色小方块居中缩在框里；看起来像通用的「方框 + 蓝点」，不是应用图标里的 Mini Card 标志。
  - **根因**：`native/minicard-mainui/src/desk/pages.rs` 把 logo 当成三段硬编码的 `fill` / `stroke` / `fill` 单独绘画，没有沿用 `src-tauri/icons/logo.svg`（与应用图标 `icon.ico` 同形）的官方双卡几何：大卡同色淡填充 + 外框描边，天蓝迷你卡压在右下角并探出大卡边界。旧的单色 `icons::Icon::Logo` 字形也不是官方形状，且实际没有页面在使用。
  - **修复（2026-12-26）**：新增 `native/minicard-mainui/src/brand.rs` 作为品牌标志的唯一绘制入口，按官方 64×64 网格等比绘制：大卡 `currentColor` 8% 淡填充 + 4 单位描边，迷你卡固定品牌蓝 `#4C9AFF` 压住右下并向外探出；主窗浅色底上 `currentColor` 取 `theme::FG`，不跟随强调色。删除误导性的单色 `Icon::Logo` 字形，`pages.rs` 改调 `brand::paint_logo`。
  - **验证**：`brand` 单测锁定常量与官方 `logo.svg` 文本同源（几何、描边、不透明度、品牌蓝），并锁定小卡与大卡重叠且探出边界；`cargo test -p minicard-mainui --locked` 116 passed / 0 failed；`RUST_TEST_THREADS=1 cargo xtask test` 全量 808 passed / 13 ignored（当时默认并行会触发 BUG-002；该缺陷现已修复，当前默认门禁见上条）。隔离配置的 debug 主窗实拍（992×672）里新标志仅占 rail 的 `(13,13)–(50,50)`，全部 1203 个变化像素都落在该区域内；实测大卡淡填充 `(219,221,223)`、描边 `(28,32,39)`、迷你卡 `(76,154,255)`，蓝色比描边右/下外沿各多出 8 px。
