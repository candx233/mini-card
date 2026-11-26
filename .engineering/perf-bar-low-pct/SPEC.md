# 性能卡低占用填充条溢出 · 修复契约

> 2026-11-26 用户报：性能卡当占用接近 0 时，填充条没有按轨道变化，会变成细长的小条、超出框。
> 缺陷版：0.1.5 + 工作树未提交的玻璃补间改动（native `minicard-bin.exe` sha256 见 EVIDENCE）。

## 现象

性能卡 CPU/GPU 占用 < 约 4.3% 时（填充宽度 < 条高 9.375px），填充不是轨道左圆头里的一小片，
而是一根**通高的竖椭圆/细线**：在轨道左端的上、下圆角处戳出轨道轮廓（240×120、1× 离屏实测
最大越界 1.19px；2× 超采样下 2.4 设备像素），视觉上就是「细长小条超出框」。

## 根因

`perf::paint_tree` 直接画填充：

```rust
let r = p.rect.h / 2.0;
let w = p.rect.w * (pct.clamp(0.0, 100.0) / 100.0);
fill_round(g, to_d2d(Rect { w, ..p.rect }), r);
```

Direct2D 的 `FillRoundedRectangle` 在 **rect 宽 < 2×圆角** 时会把圆角压缩（退化成竖椭圆），
形状仍填满整个条高；而轨道是药丸形，左圆头在 x 很小时高度不足 → 填充从轨道左圆头里溢出。
`card.html` 的 WebView 版没有这个问题，因为 `.bar` 带 `overflow: hidden; border-radius: 999px`，
SVG 填充被父级圆角裁掉 —— 原生绘制漏掉了这层裁剪。

磁盘卡 `disks::paint_tree` 的容量条是同一段写法、同一个缺陷（已一并修）。

## 修法

`minicard-draw/src/paint.rs` 新增公共函数 `fill_progress_pill()`：

- 先画轨道（药丸，半径 = 条高/2）；
- 填充宽度 `w >= 条高` 时直接画填充药丸（天然在轨道内，不开遮罩层）；
- `w < 条高`（低占用）时用轨道药丸做几何遮罩 `Gfx::push_clip_round` / `pop_clip_round`，
  把填充裁回框内 —— 等价于 WebView 版的 `overflow:hidden`；
- 对 `NaN` / 非正宽度直接只画轨道（防退化 rect 进 D2D）。

性能卡、磁盘卡都改走这个函数（`native/minicard-cards/src/perf.rs`、`disks.rs`），
圆角、轨道色、填充色、警告色一律沿用原参数。

## 验收判据

1. 离屏 `--freeze` 出图，填充像素不得超出轨道药丸轮廓：最大越界 ≤ 0.3px（1×）/ ≤ 0.3 设备像素（2×）。
   依据：轨道/填充边缘的抗锯齿本身允许 ~0.2px。
2. 低占用（0.2 / 0.4 / 0.8 / 1.5 / 3 / 5%）全部满足判据 1；修复前 0.4/0.8 档为 1.19px。
3. 高占用（10% / 48%）与修复前逐像素一致（除 GPU 3% 那一行），证明没有回归。
4. 磁盘卡正常态逐像素不劣化（轨道/填充/警告橙不变）。
5. `cargo test --release`：minicard-cards 130 项全绿；`cargo build --release` 0 警告。
6. live 路径部署的 `minicard-bin.exe` 与构建产物 sha256 一致（Tauri 内嵌会按字节比对后重解）。

## 回退

改动是纯绘制函数，回退 = 还原 `paint.rs` / `perf.rs` / `disks.rs` 三个文件；无配置、无数据迁移。
