# 性能卡低占用填充条溢出 · 取证

> 缺陷版 = 0.1.5 + 工作树里未提交的玻璃补间改动；修复版在同一工作树上。
> 环境：Windows 11，D3D11 + Direct2D，96 DPI，离屏 `minicard-bin.exe --no-glass`。

## 1. 复现

```powershell
cd F:\mini-card
$exe = 'native\minicard-bin\target\release\minicard-bin.exe'
# --freeze CPU,RAM,GPU：固定三行百分比，出图可逐像素比对
& $exe --x 0 --y 0 --w 240 --h 120 --no-glass --freeze "0.4,48,3" --ss 1 `
       --dump .engineering\perf-bar-low-pct\after_0.4.bgra --exit-after 700
```

修复前：同一命令出 `before_*.bgra`（0.2 / 0.4 / 0.8 / 1.5 / 3 / 5 / 10 / 48 八档）。
修复后：`after_*.bgra`；另出 `after2x_*`（`--ss 2`，与 live 默认超采样同档）。

## 2. 判据与实测

`verify.py` 把每个填充像素（alpha > 90）投影到轨道药丸（圆角矩形 = 条本身）上，
算有符号距离；> 0 即越出框，判据 **≤ 0.30px**（轨道/填充边缘抗锯齿本身约 0.2px）。

### 1×（窗口像素）

| CPU 占用 | 修复前最大越界 | 修复后最大越界 | 修复后填充像素 |
|---:|---:|---:|---:|
| 0.2% | 0.53px | **-0.10px**（完全在内） | 4 |
| 0.4% | **1.19px** | 0.01px | 5 |
| 0.8% | **1.19px** | 0.01px | 12 |
| 1.5% | 0.53px | 0.01px | 25 |
| 3% | 0.52px | 0.01px | 52 |
| 5% / 10% / 48% | 0.20px | 0.20px | 91 / 201 / 1039 |

5% 以上填充宽度已 ≥ 条高，本来就不触发退化；0.20px 是边缘抗锯齿，不是缺陷。

### 2× 超采样（live 默认 ss=2；1 DIP = 2 设备 px）

| CPU 占用 | 修复后最大越界 |
|---:|---:|
| 0.2% | 0.08 设备 px（0.04 DIP） |
| 0.4% | 0.08 设备 px（0.04 DIP） |
| 3% | 0.19 设备 px（0.09 DIP） |

### 宽填充回归

before vs after 逐像素差（阈值 8/255），按条分行统计：

| CPU 占用 | CPU 条 | RAM 条 | GPU 条（固定 3%） |
|---:|---:|---:|---:|
| 3% | 16 处（窄条，修复目标） | 0 | 12 处（窄条，修复目标） |
| 5% | **0** | **0** | 12 处（窄条，修复目标） |
| 10% | **0** | **0** | 12 处（窄条，修复目标） |
| 48% | **0** | **0** | 12 处（窄条，修复目标） |

即：只有窄条被裁回轨道，宽条一个像素没变。

## 3. 视觉对照

- `.engineering/perf-bar-low-pct/ab_compare.png`：0.2% / 0.4% / 3% 三档，上=修复前、下=修复后（6× 放大）。
  修复前是通高竖线，从轨道左圆头上/下角戳出去；修复后是贴着左圆头的一小片。
- 磁盘卡（同一段代码修好后）：`--probe disks` 离屏出图，轨道/填充/95% 警告橙均正常。

## 4. 测试与构建

```text
minicard-cards  cargo test --release  →  130 passed, 0 failed
minicard-bin    cargo test --release  →   49 passed, 1 ignored, 0 failed
minicard-draw   cargo test --release  →   61 passed, 0 failed（lib test 1 条既有 dead_code 警告）
native          cargo build --release  →  0 警告
src-tauri       cargo build --release  →  0 警告
```

## 5. 部署核对

Tauri 主 exe 启动时会把内嵌的 `minicard-bin.exe` 按**字节比较**解到
`%APPDATA%\mini-card\native\<版本>\`。本次重启后核对：

```text
native/minicard-bin/target/release/minicard-bin.exe
  sha256 20C92C3345391ED8DCAAB9BEEBFFCBE551FA4A3187989FCFF1039F2178A86C22
%APPDATA%/mini-card/native/0.1.5/minicard-bin.exe
  sha256 20C92C3345391ED8DCAAB9BEEBFFCBE551FA4A3187989FCFF1039F2178A86C22  ← 一致
src-tauri/target/release/mini-card.exe
  sha256 9C17BFE22045FE6BAF76A3BE7384A6A5B345B5F2362950BA6E0915CD402B031F
```

进程：`mini-card.exe` 与 `minicard-bin.exe --live` 已用新构建重启（2026-11-26 16:46）。

## 6. 边界

- 离屏探针用 `--no-glass`（不截壁纸），但走的是 `perf::paint` / `disks::paint` 同一条绘制路径；
  玻璃只影响卡底，不影响条形状。
- 真机屏幕截图受桌面层遮挡限制，本次用离屏 BGRA + D2D 真渲染 + ss=2 还原 live 缩放；
  用户桌面上的卡已随重启更新。
