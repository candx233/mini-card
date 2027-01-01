# Mini Card

> Rust 原生自绘的 Windows 桌面玻璃卡片+dock。

**当前版本：`0.1.7` （纯 Win32 壳，零 Tauri / WebView2 依赖）。**

有问题随时反馈哦，我会收集问题逐一修复的


## 特性

- **桌面卡片 Rust 原生自绘**：所有前端都由Rust自绘，享受极致低占用
- **真桌面层**：卡片常驻壁纸之上、普通窗口之下，点击不激活、不抢焦点、不遮住工作窗口
- **真磨砂玻璃**：通过WUC实现真实的背景采集，再加上磨砂玻璃模糊效果
- **整洁性**：卡片尺寸都是固定比例，位置自由拖动；拖动时与别的卡片或屏幕边对上就磁吸并画出辅助线
- **主界面管理**：所有你想调整的功能，都在这里
- **托盘、单实例、开机自启、位置持久化**：一次设置即可，享受懒人生活

## 可选：液态玻璃（开发/灰度，默认关闭）

本仓库包含自研的液态玻璃管线（D3D11/WGC/HLSL，无 WebView/npm 运行时）。**默认 `mode = "classic"` 时完全不启用**，外观与经典磨砂一致；可直接在主界面「外观」页的「液态玻璃」行选择「经典 / 液态」即时切换，也可在配置目录的 `settings.toml` 顶层加：

```toml
[liquid_glass]
mode = "auto"                 # 改回 "classic" 或删除本节 = 立即回退经典 WUC
recipe_version = 1
intensity = 1.0               # 安全范围 0.6–1.3
enabled_roles = ["card", "dock", "panel", "menu", "preview"]
# 可按角色灰度：card 九卡 / dock / panel 四面板 / menu 菜单 / preview 主界面预览
```

- 采集与中间纹理仅在 GPU/进程内使用，不落盘、不进日志；WGC 不可用/设备丢失/挂接失败等会自动整角色回退经典背板（并 5s 退避重试）。
- 当前限制：`preview`（主界面预览）开启时主窗会临时被系统排除出屏幕捕获（防自采样），主窗隐藏/离开预览页即恢复；真实壁纸/视频观感、30 分钟长稳与多屏/高 DPI 仍待最终验收。详细状态见 [docs/liquid-glass-progress-summary.md](docs/liquid-glass-progress-summary.md)。

## 其他

欢迎访问我的BLOG：candx.cn

## 数据来源

- 天气实况：中国天气网
- 预报 / 空气质量 / 地理编码：Open-Meteo（CC-BY 4.0）
- 城市代码表：基于 ruixingchen/ChinaCityList（MIT）

## 字体

界面字体使用 **Windows 系统默认字体**（中文 = 微软雅黑 Microsoft YaHei，西文/数字 = Segoe UI），
随系统安装与更新，无需随包分发字体文件。

历史版本曾内嵌 MiSans（小米免费提供）子集，2026-11-19 全栈换系统字体后停用，
0.1.6 起已从仓库彻底移除，仓库中不再保留 MiSans 字体文件。
MiSans 字体版权归小米科技有限责任公司所有，适用《MiSans 字体知识产权许可协议》，
**不在本仓库 GPL-3.0 的授权范围内**。

## 开发与验证

前置：Windows x64、Rust stable（MSVC 工具链）与 Windows SDK，在仓库根目录执行。

```powershell
cargo xtask test            # 全 workspace 测试
cargo xtask build-release   # 按 native → 壳顺序构建 release 并自检
```

最短开发循环、命令表与产物布局见 [docs/development.md](docs/development.md)；全部文档索引见 [docs/README.md](docs/README.md)。

## License

[GPL-3.0](LICENSE)

Copyright (c) 2026 candx233 (https://candx.cn)
