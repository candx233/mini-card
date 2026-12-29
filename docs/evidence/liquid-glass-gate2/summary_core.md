# Gate 2 golden · core

> 由 `cargo test -p minicard-shell --lib liquid::tests -- --nocapture` 生成（`MC_LIQUID_GATE2_OUT`）。
> 容差：内部 RGB ≤1 码值；边缘 AA 带（自身/邻域 alpha 非全满）RGB ≤2、alpha ≤1；边界外 alpha=0。

| case | 尺寸 | 内部像素 | 内部最大 RGB 差 | 边缘最大 RGB 差 | 最大 alpha 差 | 内部超差 | 边缘超差 | 平均差 | 霜化最大浮点差 | 结果 |
|---|---|---|---|---|---|---|---|---|---|---|
| `card_clear_text_green` | 160x100 | 15184 | 1 | 1 | 0 | 0 | 0 | 0.0844 | 0.00000 | PASS |
| `card_deep_text_blue` | 160x100 | 15184 | 1 | 1 | 0 | 0 | 0 | 0.0870 | 0.00000 | PASS |
| `card_clear_icon_warm` | 160x100 | 15184 | 1 | 1 | 0 | 0 | 0 | 0.0920 | 0.00000 | PASS |
| `dock_clear_icon_stripes` | 220x44 | 8708 | 1 | 1 | 0 | 0 | 0 | 0.0926 | 0.00000 | PASS |
| `dock_deep_icon_gray` | 220x44 | 8708 | 1 | 1 | 0 | 0 | 0 | 0.0866 | 0.00000 | PASS |
| `panel_clear_text_smalltext` | 160x130 | 19692 | 1 | 1 | 1 | 0 | 0 | 0.1731 | 0.00000 | PASS |
| `panel_deep_text_photo` | 160x130 | 19692 | 1 | 1 | 1 | 0 | 0 | 0.0876 | 0.00000 | PASS |
| `menu_clear_text_stripes` | 120x64 | 7176 | 1 | 1 | 1 | 0 | 0 | 0.0849 | 0.00000 | PASS |
| `odd_size_menu_deep` | 127x73 | 8751 | 1 | 1 | 0 | 0 | 0 | 0.0869 | 0.00000 | PASS |
| `menu_deep_text_pointer_pressed` | 120x64 | 7176 | 1 | 1 | 1 | 0 | 0 | 0.0882 | 0.00000 | PASS |
| `dock_low_tier_green` | 200x42 | 7512 | 1 | 1 | 1 | 0 | 0 | 0.0922 | 0.00000 | PASS |

设备丢失检查（GetDeviceRemovedReason）：ok
