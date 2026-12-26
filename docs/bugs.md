# Mini Card Bug 记录

这是长期维护的缺陷账本：只记用户反馈过或已经复现的 bug，方便集中回看、避免遗忘。修完并验证后**同时打勾 `[x]` 并划掉原文**，保留编号、原因和修复落点，不删历史条目。

## 待修复

- [ ] **BUG-002（测试稳定性，用户界面无直接表现）`cargo xtask test` 默认并行跑全量时，`minicard-core --lib` 测试进程在 `ntdll.dll` 访问冲突退出（0xc0000005）。**
  - **复现（2026-12-26）**：连续两次默认全量运行都在该进程崩溃，日志最后已完成的用例含 `recycle::tests::回收站空满双态图标都能取到高分辨率png`、`media::tests::local_clock_ticks_freezes_resets_and_resumes`，未打印出崩溃瞬间仍在跑的具体用例。
  - **边界证据**：`cargo test -p minicard-core --lib --locked -- --test-threads=1` 129 passed；设置 `RUST_TEST_THREADS=1` 后全量 `cargo xtask test` 全绿（808 passed / 13 ignored）；单独默认并行跑一次 `minicard-core --lib` 也通过。疑似既有的并行测试竞态/FFI 用例偶发崩溃，尚未定位根因；与 BUG-001 只涉及 `minicard-mainui` 与文档的改动无交集。

## 已修复

- [x] ~~**BUG-001　主界面左上角的标志不是 Mini Card 的官方标志。**~~
  - **现象**：四个页面共用的 rail 顶部画的是一个白底、深色描边的单圆角方框，蓝色小方块居中缩在框里；看起来像通用的「方框 + 蓝点」，不是应用图标里的 Mini Card 标志。
  - **根因**：`native/minicard-mainui/src/desk/pages.rs` 把 logo 当成三段硬编码的 `fill` / `stroke` / `fill` 单独绘画，没有沿用 `src-tauri/icons/logo.svg`（与应用图标 `icon.ico` 同形）的官方双卡几何：大卡同色淡填充 + 外框描边，天蓝迷你卡压在右下角并探出大卡边界。旧的单色 `icons::Icon::Logo` 字形也不是官方形状，且实际没有页面在使用。
  - **修复（2026-12-26）**：新增 `native/minicard-mainui/src/brand.rs` 作为品牌标志的唯一绘制入口，按官方 64×64 网格等比绘制：大卡 `currentColor` 8% 淡填充 + 4 单位描边，迷你卡固定品牌蓝 `#4C9AFF` 压住右下并向外探出；主窗浅色底上 `currentColor` 取 `theme::FG`，不跟随强调色。删除误导性的单色 `Icon::Logo` 字形，`pages.rs` 改调 `brand::paint_logo`。
  - **验证**：`brand` 单测锁定常量与官方 `logo.svg` 文本同源（几何、描边、不透明度、品牌蓝），并锁定小卡与大卡重叠且探出边界；`cargo test -p minicard-mainui --locked` 116 passed / 0 failed；`RUST_TEST_THREADS=1 cargo xtask test` 全量 808 passed / 13 ignored（默认并行崩溃见 BUG-002）。隔离配置的 debug 主窗实拍（992×672）里新标志仅占 rail 的 `(13,13)–(50,50)`，全部 1203 个变化像素都落在该区域内；实测大卡淡填充 `(219,221,223)`、描边 `(28,32,39)`、迷你卡 `(76,154,255)`，蓝色比描边右/下外沿各多出 8 px。
