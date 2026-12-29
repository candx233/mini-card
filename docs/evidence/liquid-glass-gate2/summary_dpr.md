# Gate 2 golden · dpr

> 由 `cargo test -p minicard-shell --lib liquid::tests -- --nocapture` 生成（`MC_LIQUID_GATE2_OUT`）。
> 容差：内部 RGB ≤1 码值；边缘 AA 带（自身/邻域 alpha 非全满）RGB ≤2、alpha ≤1；边界外 alpha=0。

| case | 尺寸 | 内部像素 | 内部最大 RGB 差 | 边缘最大 RGB 差 | 最大 alpha 差 | 内部超差 | 边缘超差 | 平均差 | 霜化最大浮点差 | 结果 |
|---|---|---|---|---|---|---|---|---|---|---|
| `dpr_100_photo` | 120x80 | 8960 | 1 | 1 | 0 | 0 | 0 | 0.0848 | 0.00000 | PASS |
| `dpr_125_photo` | 150x100 | 14136 | 1 | 1 | 1 | 0 | 0 | 0.0832 | 0.00000 | PASS |
| `dpr_150_photo` | 180x120 | 20472 | 1 | 1 | 1 | 0 | 0 | 0.0857 | 0.00000 | PASS |
| `dpr_175_photo` | 210x140 | 27984 | 1 | 1 | 0 | 0 | 0 | 0.0889 | 0.00000 | PASS |
| `dpr_200_photo` | 240x160 | 36680 | 1 | 1 | 0 | 0 | 0 | 0.0857 | 0.00000 | PASS |

设备丢失检查（GetDeviceRemovedReason）：ok
