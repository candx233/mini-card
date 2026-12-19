# Mini Card

> Rust 原生自绘的 Windows 桌面玻璃卡片+dock。

**当前版本：`0.1.7` （纯 Win32 壳，零 Tauri / WebView2 依赖）。**

有问题随时反馈哦，我会收集问题逐一修复的

## 样式展示
版本持续更新，样式可能已经发生变化
为什么不换新图？因为lazy...

<img src="https://img.candx.cn/blog/minicard/cards.png" width="820" alt="桌面卡片：桌面时钟 / 天气 / 性能监控 / 磁盘容量 / 网络速率 / 番茄钟">

<img src="https://img.candx.cn/blog/minicard/maininterface_dark.png" width="820" alt="主界面：桌面卡片 / Dock / 外观 / 设置">

## 特性

- **桌面卡片 Rust 原生自绘**：所有前端都由Rust自绘，享受极致低占用
- **真桌面层**：卡片常驻壁纸之上、普通窗口之下，点击不激活、不抢焦点、不遮住工作窗口
- **真磨砂玻璃**：通过WUC实现真实的背景采集，再加上磨砂玻璃模糊效果
- **整洁性**：卡片尺寸都是固定比例，位置自由拖动；拖动时与别的卡片或屏幕边对上就磁吸并画出辅助线
- **主界面管理**：所有你想调整的功能，都在这里
- **托盘、单实例、开机自启、位置持久化**一次设置即可，享受懒人生活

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

## License

[GPL-3.0](LICENSE)

Copyright (c) 2026 candx233 (https://candx.cn)
