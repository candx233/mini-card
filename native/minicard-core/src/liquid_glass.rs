//! 液态玻璃纯计算核心（Gate 1）：配方、配置、CPU 参考光学与 HLSL 常量契约。
//!
//! 边界：本模块只有 std + serde，不碰 HWND / D3D / WGC / 文件 / 网络；经典磨砂的
//! [`crate::glass::GlassProfile`] 语义完全不动。液态材质由本模块定义，GPU 实现（Gate 2）
//! 的 HLSL 像素着色器必须与 [`evaluate_pixel`] 逐像素对齐（sRGB8 目标容差 ≤1 码值）。
//!
//! 观感目标（生产方案 §1/§2）：iOS 控制中心式**有色磨砂液态**——继承背景色相与明暗
//! （绿植→灰绿/橄榄绿，冷底→冷灰蓝，暖底→暖灰粉），细节被柔和融化但颜色鲜活；
//! 低色散、轻微 dome + 边缘液唇、克制内亮边；文本密集表面允许更深吸收托住可读性。
//! 独立实现，不复制第三方源码；球冠/液唇只按公开几何光学模型自写。
//!
//! ## 色彩与坐标约定（与 HLSL 共享）
//! - 采样/模糊在**线性光**进行：霜化纹理是 sRGB 解码后的线性光高斯；清晰原图采样后由
//!   核心解码到线性光；体色/饱和度/吸收/散射/护栏/内阴影在线性域完成，`l2s` 编码后
//!   再加亮度与 sRGB 域高光。输出预乘 RGBA，sRGB 编码。
//! - 采样坐标：捕获纹理物理像素坐标，像素中心在 `i + 0.5`；边界外 **clamp-to-edge**，
//!   双线性插值；`sample(coord_px, blurred)` 的 `blurred=true` 表示已按 σ 霜化后的金字塔/纹理。
//! - 输出像素：表面局部物理像素中心 `p = (ix + 0.5, iy + 0.5)`（左上原点，y 向下）。
//! - DIP 长度在 [`ShaderUniforms::from_recipe`] 里按 `scale = dpi/96` 换算为物理像素。

use serde::{Deserialize, Serialize};

use crate::config::CardKind;

// ───────────────────────────── 版本与安全边界 ─────────────────────────────

/// 配方表版本；配置里版本不匹配时按经典磨砂处理（安全回退），不读取任意 shader/脚本。
pub const RECIPE_VERSION: u32 = 2;

/// 用户可见 `intensity` 的安全范围；默认 1.0，只缩放吸收/高光/弯折，不暴露细粒度光学参数。
pub const INTENSITY_MIN: f32 = 0.60;
pub const INTENSITY_MAX: f32 = 1.30;
pub const INTENSITY_DEFAULT: f32 = 1.0;

/// 默认主光方向（表面坐标系，y 向下；指向光源）：左上方。
pub const DEFAULT_LIGHT_DIR: [f32; 2] = [-0.6, -0.8];

pub const MIN_CURVATURE: f32 = 0.05;
pub const MAX_CURVATURE: f32 = 0.45;
pub const MIN_DOME_DEPTH: f32 = 0.0;
pub const MAX_DOME_DEPTH: f32 = 1.0;
pub const MIN_BEND_WIDTH_DIP: f32 = 6.0;
pub const MAX_BEND_WIDTH_DIP: f32 = 44.0;
pub const MAX_BEND_DIP: f32 = 22.0;
/// 液唇带内采样映射的最大径向斜率预算：`1.5 * bend / width <= MAX_MENISCUS_SLOPE`，
/// 配合 dome 的斜率预算保证采样映射单调、不折叠/重影。
pub const MAX_MENISCUS_SLOPE: f32 = 0.50;
pub const MAX_DOME_SLOPE: f32 = 0.40;
pub const MAX_DISPERSION: f32 = 0.18;
pub const MAX_CLARITY: f32 = 0.75;
pub const MAX_RIM_CLARITY: f32 = 0.75;
pub const MIN_FROST_SIGMA_DIP: f32 = 2.0;
pub const MAX_FROST_SIGMA_DIP: f32 = 22.0;
pub const MIN_EDGE_FROST_SIGMA_DIP: f32 = 0.5;
pub const MAX_EDGE_FROST_SIGMA_DIP: f32 = 6.0;
pub const MAX_INNER_SHADOW: f32 = 0.45;
pub const MIN_INNER_SHADOW_WIDTH_DIP: f32 = 2.0;
pub const MAX_INNER_SHADOW_WIDTH_DIP: f32 = 24.0;
pub const MAX_ABSORPTION: f32 = 0.75;
pub const MIN_SATURATION: f32 = 0.85;
pub const MAX_SATURATION: f32 = 1.60;
pub const MIN_BRIGHTNESS: f32 = -0.12;
pub const MAX_BRIGHTNESS: f32 = 0.14;
pub const MAX_SCATTER: f32 = 0.45;
pub const MIN_LUMA_GUARD: f32 = 0.05;
pub const MAX_LUMA_GUARD: f32 = 0.20;
pub const MAX_SHEEN: f32 = 1.3;
pub const MIN_SHEEN_WIDTH_DIP: f32 = 0.6;
pub const MAX_SHEEN_WIDTH_DIP: f32 = 4.0;
pub const MAX_BEVEL_ALPHA: f32 = 0.55;
pub const MAX_BEVEL_WIDTH_DIP: f32 = 18.0;
pub const MAX_GLOW: f32 = 0.55;
pub const MIN_HIGHLIGHT_MAX: f32 = 0.55;
pub const MAX_HIGHLIGHT_MAX: f32 = 0.92;

// ───────────────────────────── 领域类型 ─────────────────────────────

/// 表面角色：同一材质家族，按尺寸/文字密度分档（生产方案 §6 Gate 3–7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceRole {
    /// 桌面内容卡（九卡）：TextFirst，亮底允许更深吸收托住密集中文小字。
    Card,
    /// Dock 胶囊：IconFirst，最清透、水线/指针高光最明显。
    Dock,
    /// 通知/音频/网络/电量面板：TextFirst，大面积更厚更安静。
    Panel,
    /// 托盘与 Dock 菜单：TextFirst，小尺寸收窄折射带。
    Menu,
    /// 主界面玻璃预览（Gate 7）：只用于主界面预览区（卡堆卡片 / Dock 预览条），
    /// 与真实 Card / Dock 同一 HLSL/配方族，主窗实色面板不参与。
    Preview,
}

impl SurfaceRole {
    pub const ALL: [SurfaceRole; 5] = [
        SurfaceRole::Card,
        SurfaceRole::Dock,
        SurfaceRole::Panel,
        SurfaceRole::Menu,
        SurfaceRole::Preview,
    ];
}

/// 玻璃深浅两档材质（与主题深浅解耦：材质只跟玻璃深浅走）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialMode {
    /// 清透：吸收较轻、清晰样本更多，颜色更鲜活。
    Clear,
    /// 深色：更浓吸收/更深霜体，暗区域保持深度。
    Deep,
}

/// 可读性策略：文本密集表面在亮背景上允许更深吸收并守 WCAG 相对亮度上限；
/// 图标优先表面更接近参考图的轻盈通透。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePolicy {
    IconFirst,
    TextFirst,
}

/// 质量档：只允许降内部霜化分辨率 / 额外光泽，不允许降到 CPU 模糊或丢弃材质身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
    High,
    #[default]
    Balanced,
    Low,
}

/// 质量档对运行时 pass 的约束（QualityTier 默认 Balanced，范围 High/Balanced/Low）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualitySpec {
    /// 霜化金字塔底层分辨率除数（1=全分辨率 / 2=半分辨率 / 4=四分之一）。
    pub frost_resolution_divisor: u8,
    /// 霜化高斯 σ 的额外倍率（低档略减霜以节省 pass）。
    pub frost_scale: f32,
    /// 额外光泽（水线/倒角/内发光/镜面）倍率。
    pub highlight_scale: f32,
}

pub fn quality_spec(tier: QualityTier) -> QualitySpec {
    match tier {
        QualityTier::High => QualitySpec {
            frost_resolution_divisor: 1,
            frost_scale: 1.0,
            highlight_scale: 1.0,
        },
        QualityTier::Balanced => QualitySpec {
            frost_resolution_divisor: 2,
            frost_scale: 1.0,
            highlight_scale: 1.0,
        },
        QualityTier::Low => QualitySpec {
            frost_resolution_divisor: 4,
            frost_scale: 0.94,
            highlight_scale: 0.82,
        },
    }
}

/// 角色默认可读性策略：Dock 图标优先，其余文本密集表面文本优先。
pub const fn default_policy(role: SurfaceRole) -> SurfacePolicy {
    match role {
        SurfaceRole::Dock => SurfacePolicy::IconFirst,
        SurfaceRole::Card | SurfaceRole::Panel | SurfaceRole::Menu | SurfaceRole::Preview => {
            SurfacePolicy::TextFirst
        }
    }
}

/// 九类桌面卡在统一 `Card / TextFirst` 配方上的内容密度分档（Gate 4）。
///
/// 九张受管卡都承载密集中文小字，因此**全部保持 `TextFirst`**（守亮度护栏）；
/// 分档只调整吸收、清晰/霜化混合比与边缘高光，不改变霜化 σ —— 九张卡共用一次
/// GPU 霜化，不因分档重复跑高斯。`Notify` 不在九张受管卡内（由 Dock 通知面板
/// 承接，归 Gate 6），这里仅给出安全兜底分档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardDensity {
    /// 4×3 信息最密的大卡：吸收更深、清晰样本更少（更霜）、边光更克制。
    Dense,
    /// 4×2 常规卡：直接使用 `Card / TextFirst` 基准配方。
    Regular,
    /// 2×2 紧凑卡：大数字/图标占比高，略清透、边光略明显，护栏不减。
    Compact,
}

impl CardDensity {
    /// 按卡片类型的实际几何与文字密度分档（Gate 4 的九卡映射）。
    pub fn of_kind(kind: CardKind) -> Self {
        match kind {
            // 4×3：三日预报 / 磁盘列表 / 月历 + 节日，行数与最小字最多。
            CardKind::Disks | CardKind::Weather | CardKind::Calendar => CardDensity::Dense,
            // 2×2：网络速率 / 番茄钟，以大数字为主、文字行最少。
            CardKind::NetRate | CardKind::Pomodoro => CardDensity::Compact,
            // 4×2：性能 / 时钟 / 音乐 / 待办，维持基准。
            CardKind::Performance | CardKind::Clock | CardKind::Music | CardKind::Todo => {
                CardDensity::Regular
            }
            // 不在九卡范围内：取更保守的 Dense。
            CardKind::Notify => CardDensity::Dense,
        }
    }
}

// ───────────────────────────── 配方 ─────────────────────────────

/// 一套液态光学配方（所有字段无量纲或 DIP；写入 shader 前经 [`ShaderUniforms::from_recipe`] 换算）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpticsRecipe {
    // —— 折射几何 ——
    /// 球冠拱高系数 `h = curvature · min(halfW, halfH)`（无量纲）；决定球冠半径 R。
    pub curvature: f32,
    /// 主体 dome 强度门控 [0,1]：0=不弯折，1=满拱高对应峰值位移 `curvature·min(halfW,halfH)`。
    pub dome_depth: f32,
    /// 边缘液唇（meniscus）峰值向内位移（DIP）。
    pub meniscus_bend_dip: f32,
    /// 边缘液唇带宽（DIP）；带内平滑衰减到 0。
    pub meniscus_width_dip: f32,
    /// RGB 色散相对差；按局部位移量比例生效（纯色背景不凭空上色）。
    pub dispersion: f32,
    // —— 霜化 / 清晰 ——
    /// 体部清晰样本的混合权重 [0,1]；其余取重度霜化（heavy）样本。
    pub clarity: f32,
    /// 液唇带内清晰样本的混合权重 [0,0.75]；其余取边缘轻霜（light）样本。
    pub rim_clarity: f32,
    /// 体部重霜高斯 σ（DIP）。
    pub frost_sigma_dip: f32,
    /// 边缘轻霜高斯 σ（DIP）；只参与运行时 L2 模糊，不进 surface 常量缓冲。
    pub edge_frost_sigma_dip: f32,
    // —— 体色 / 体积 ——
    /// 背光侧边缘体积暗部强度 [0,0.45]（线性域乘法 `1 - inner_shadow·…`）。
    pub inner_shadow: f32,
    /// 内阴影带宽（DIP）。
    pub inner_shadow_width_dip: f32,
    // —— 环境继承 / 可读性 ——
    /// 吸收强度 [0,0.75]：线性暗化 + 霜体散射混合。
    pub absorption: f32,
    /// 饱和度增益（围绕编码亮度拉伸，>1 更鲜活）。
    pub saturation: f32,
    /// 亮度微调（加在 sRGB 编码值）。
    pub brightness: f32,
    /// 霜体中性散射混合量 [0,0.45]；暗背景自动减弱以保持深度。
    pub scatter: f32,
    /// TextFirst 的 WCAG 相对亮度上限（线性光）；超过时按线性等比压暗保色相。
    pub luma_guard: f32,
    /// 护栏混合强度 [0,1]；IconFirst 可少于 1 以保留通透。
    pub guard_strength: f32,
    // —— 高光 / 水线 ——
    /// 轮廓水线强度。
    pub sheen: f32,
    /// 轮廓水线半宽（DIP，高斯衰减）。
    pub sheen_width_dip: f32,
    /// 水线衰减指数（≥1 更收窄）。
    pub sheen_falloff: f32,
    /// 内倒角亮带强度。
    pub bevel_alpha: f32,
    /// 内倒角亮带宽度（DIP）。
    pub bevel_width_dip: f32,
    /// 指针/悬停内发光强度。
    pub glow: f32,
    /// 内发光落点半径倍率（× min(halfW,halfH) 与 glow_falloff 共同控制）。
    pub glow_falloff: f32,
    /// 镜面/指针高光响应强度。
    pub specular: f32,
    /// 高光总和的 sRGB 上限（headroom）：不让高光盖过白色正文/图标。
    pub highlight_max: f32,
}

impl Default for OpticsRecipe {
    fn default() -> Self {
        builtin_recipe(
            SurfaceRole::Card,
            MaterialMode::Clear,
            SurfacePolicy::TextFirst,
            QualityTier::Balanced,
        )
        .clamped()
    }
}

/// 默认配方回落值（不递归调 `clamped()`）：仅用于 NaN/Inf 字段的 fallback。
fn builtin_default_fallback() -> OpticsRecipe {
    builtin_recipe(
        SurfaceRole::Card,
        MaterialMode::Clear,
        SurfacePolicy::TextFirst,
        QualityTier::Balanced,
    )
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    finite_or(v, fallback).clamp(lo, hi)
}

/// 液唇带内 smoothstep 的最大导数（1.5）。
const SMOOTHSTEP_SLOPE: f32 = 1.5;

impl OpticsRecipe {
    /// 安全归一：NaN/Inf 回落到给定 fallback 或安全默认；越界夹到物理安全范围；
    /// 并强制位移场不折叠（dome/液唇斜率预算）。所有渲染入口必须先 `.clamped()`。
    pub fn clamped(self) -> Self {
        let d = builtin_default_fallback();
        let curvature = clamp_finite(self.curvature, MIN_CURVATURE, MAX_CURVATURE, d.curvature);
        let meniscus_width_dip = clamp_finite(
            self.meniscus_width_dip,
            MIN_BEND_WIDTH_DIP,
            MAX_BEND_WIDTH_DIP,
            d.meniscus_width_dip,
        );
        // 液唇斜率预算：1.5·bend/width ≤ MAX_MENISCUS_SLOPE
        let bend_cap = (MAX_MENISCUS_SLOPE * meniscus_width_dip / SMOOTHSTEP_SLOPE)
            .min(MAX_BEND_DIP);
        let meniscus_bend_dip = clamp_finite(self.meniscus_bend_dip, 0.0, bend_cap, d.meniscus_bend_dip)
            .min(bend_cap);
        // 椭圆 dome 斜率预算：1.5·dome_depth·curvature ≤ MAX_DOME_SLOPE
        // （curvature=0.22 时上限约 1.21，不缩现有配方）。
        let depth_cap = (MAX_DOME_SLOPE / (SMOOTHSTEP_SLOPE * curvature).max(1e-4))
            .min(MAX_DOME_DEPTH);
        let dome_depth = clamp_finite(self.dome_depth, MIN_DOME_DEPTH, depth_cap, d.dome_depth)
            .min(depth_cap);
        Self {
            curvature,
            dome_depth,
            meniscus_bend_dip,
            meniscus_width_dip,
            dispersion: clamp_finite(self.dispersion, 0.0, MAX_DISPERSION, d.dispersion),
            clarity: clamp_finite(self.clarity, 0.0, MAX_CLARITY, d.clarity),
            rim_clarity: clamp_finite(self.rim_clarity, 0.0, MAX_RIM_CLARITY, d.rim_clarity),
            frost_sigma_dip: clamp_finite(
                self.frost_sigma_dip,
                MIN_FROST_SIGMA_DIP,
                MAX_FROST_SIGMA_DIP,
                d.frost_sigma_dip,
            ),
            edge_frost_sigma_dip: clamp_finite(
                self.edge_frost_sigma_dip,
                MIN_EDGE_FROST_SIGMA_DIP,
                MAX_EDGE_FROST_SIGMA_DIP,
                d.edge_frost_sigma_dip,
            ),
            inner_shadow: clamp_finite(self.inner_shadow, 0.0, MAX_INNER_SHADOW, d.inner_shadow),
            inner_shadow_width_dip: clamp_finite(
                self.inner_shadow_width_dip,
                MIN_INNER_SHADOW_WIDTH_DIP,
                MAX_INNER_SHADOW_WIDTH_DIP,
                d.inner_shadow_width_dip,
            ),
            absorption: clamp_finite(self.absorption, 0.0, MAX_ABSORPTION, d.absorption),
            saturation: clamp_finite(self.saturation, MIN_SATURATION, MAX_SATURATION, d.saturation),
            brightness: clamp_finite(self.brightness, MIN_BRIGHTNESS, MAX_BRIGHTNESS, d.brightness),
            scatter: clamp_finite(self.scatter, 0.0, MAX_SCATTER, d.scatter),
            luma_guard: clamp_finite(self.luma_guard, MIN_LUMA_GUARD, MAX_LUMA_GUARD, d.luma_guard),
            guard_strength: clamp_finite(self.guard_strength, 0.0, 1.0, d.guard_strength),
            sheen: clamp_finite(self.sheen, 0.0, MAX_SHEEN, d.sheen),
            sheen_width_dip: clamp_finite(
                self.sheen_width_dip,
                MIN_SHEEN_WIDTH_DIP,
                MAX_SHEEN_WIDTH_DIP,
                d.sheen_width_dip,
            ),
            sheen_falloff: clamp_finite(self.sheen_falloff, 1.0, 4.0, d.sheen_falloff),
            bevel_alpha: clamp_finite(self.bevel_alpha, 0.0, MAX_BEVEL_ALPHA, d.bevel_alpha),
            bevel_width_dip: clamp_finite(self.bevel_width_dip, 0.0, MAX_BEVEL_WIDTH_DIP, d.bevel_width_dip),
            glow: clamp_finite(self.glow, 0.0, MAX_GLOW, d.glow),
            glow_falloff: clamp_finite(self.glow_falloff, 0.3, 2.5, d.glow_falloff),
            specular: clamp_finite(self.specular, 0.0, 1.5, d.specular),
            highlight_max: clamp_finite(
                self.highlight_max,
                MIN_HIGHLIGHT_MAX,
                MAX_HIGHLIGHT_MAX,
                d.highlight_max,
            ),
        }
    }
}

/// 角色 × 材质档基础配方（清透/深色两档），再按策略/质量档/用户 intensity 调整。
fn base_recipe(role: SurfaceRole, mode: MaterialMode) -> OpticsRecipe {
    // 起始值来自阶段 1 原型（main.jsx 的 cardOptics/panelOptics/dockOptics 取向：低色散、
    // 较深霜、轻 dome/rim、柔内亮边、低吸收）与目标参考（有色磨砂控制中心）的读数换算；
    // 是 Gate 1 草案起始表，Gate 2/3 用真实桌面捕获与可读性门禁再标定。
    match (role, mode) {
        (SurfaceRole::Card | SurfaceRole::Preview, MaterialMode::Clear) => OpticsRecipe {
            curvature: 0.22,
            dome_depth: 0.72,
            meniscus_bend_dip: 8.0,
            meniscus_width_dip: 22.0,
            dispersion: 0.035,
            clarity: 0.12,
            rim_clarity: 0.58,
            frost_sigma_dip: 9.5,
            edge_frost_sigma_dip: 1.6,
            inner_shadow: 0.10,
            inner_shadow_width_dip: 12.0,
            absorption: 0.06,
            saturation: 1.36,
            brightness: 0.022,
            scatter: 0.025,
            luma_guard: 0.155,
            guard_strength: 1.0,
            sheen: 0.80,
            sheen_width_dip: 1.65,
            sheen_falloff: 1.45,
            bevel_alpha: 0.26,
            bevel_width_dip: 11.0,
            glow: 0.18,
            glow_falloff: 0.9,
            specular: 0.55,
            highlight_max: 0.74,
        },
        (SurfaceRole::Card | SurfaceRole::Preview, MaterialMode::Deep) => OpticsRecipe {
            curvature: 0.22,
            dome_depth: 0.70,
            meniscus_bend_dip: 8.0,
            meniscus_width_dip: 22.0,
            dispersion: 0.035,
            clarity: 0.08,
            rim_clarity: 0.52,
            frost_sigma_dip: 10.5,
            edge_frost_sigma_dip: 2.0,
            inner_shadow: 0.16,
            inner_shadow_width_dip: 12.0,
            absorption: 0.22,
            saturation: 1.32,
            brightness: 0.012,
            scatter: 0.02,
            luma_guard: 0.115,
            guard_strength: 1.0,
            sheen: 0.68,
            sheen_width_dip: 1.45,
            sheen_falloff: 1.5,
            bevel_alpha: 0.22,
            bevel_width_dip: 10.0,
            glow: 0.14,
            glow_falloff: 0.9,
            specular: 0.5,
            highlight_max: 0.70,
        },
        (SurfaceRole::Dock, MaterialMode::Clear) => OpticsRecipe {
            curvature: 0.22,
            dome_depth: 0.70,
            meniscus_bend_dip: 8.5,
            meniscus_width_dip: 26.0,
            dispersion: 0.05,
            clarity: 0.50,
            rim_clarity: 0.72,
            frost_sigma_dip: 8.0,
            edge_frost_sigma_dip: 1.4,
            inner_shadow: 0.08,
            inner_shadow_width_dip: 10.0,
            absorption: 0.10,
            saturation: 1.24,
            brightness: 0.015,
            scatter: 0.12,
            luma_guard: 0.140,
            guard_strength: 0.85,
            sheen: 1.05,
            sheen_width_dip: 1.30,
            sheen_falloff: 1.5,
            bevel_alpha: 0.26,
            bevel_width_dip: 9.5,
            glow: 0.34,
            glow_falloff: 0.72,
            specular: 0.90,
            highlight_max: 0.82,
        },
        (SurfaceRole::Dock, MaterialMode::Deep) => OpticsRecipe {
            curvature: 0.22,
            dome_depth: 0.68,
            meniscus_bend_dip: 8.5,
            meniscus_width_dip: 26.0,
            dispersion: 0.05,
            clarity: 0.42,
            rim_clarity: 0.66,
            frost_sigma_dip: 9.0,
            edge_frost_sigma_dip: 1.8,
            inner_shadow: 0.14,
            inner_shadow_width_dip: 10.0,
            absorption: 0.26,
            saturation: 1.28,
            brightness: 0.005,
            scatter: 0.06,
            luma_guard: 0.108,
            guard_strength: 0.9,
            sheen: 0.92,
            sheen_width_dip: 1.20,
            sheen_falloff: 1.6,
            bevel_alpha: 0.22,
            bevel_width_dip: 9.0,
            glow: 0.28,
            glow_falloff: 0.72,
            specular: 0.82,
            highlight_max: 0.78,
        },
        (SurfaceRole::Panel, MaterialMode::Clear) => OpticsRecipe {
            curvature: 0.18,
            dome_depth: 0.68,
            meniscus_bend_dip: 8.0,
            meniscus_width_dip: 24.0,
            dispersion: 0.03,
            clarity: 0.40,
            rim_clarity: 0.56,
            frost_sigma_dip: 11.0,
            edge_frost_sigma_dip: 1.8,
            inner_shadow: 0.10,
            inner_shadow_width_dip: 14.0,
            absorption: 0.19,
            saturation: 1.20,
            brightness: 0.010,
            scatter: 0.10,
            luma_guard: 0.118,
            guard_strength: 1.0,
            sheen: 0.82,
            sheen_width_dip: 1.20,
            sheen_falloff: 1.65,
            bevel_alpha: 0.22,
            bevel_width_dip: 10.0,
            glow: 0.16,
            glow_falloff: 0.95,
            specular: 0.5,
            highlight_max: 0.76,
        },
        (SurfaceRole::Panel, MaterialMode::Deep) => OpticsRecipe {
            curvature: 0.18,
            dome_depth: 0.66,
            meniscus_bend_dip: 8.0,
            meniscus_width_dip: 24.0,
            dispersion: 0.03,
            clarity: 0.32,
            rim_clarity: 0.50,
            frost_sigma_dip: 12.0,
            edge_frost_sigma_dip: 2.2,
            inner_shadow: 0.16,
            inner_shadow_width_dip: 14.0,
            absorption: 0.36,
            saturation: 1.25,
            brightness: 0.0,
            scatter: 0.045,
            luma_guard: 0.090,
            guard_strength: 1.0,
            sheen: 0.70,
            sheen_width_dip: 1.10,
            sheen_falloff: 1.75,
            bevel_alpha: 0.18,
            bevel_width_dip: 9.0,
            glow: 0.13,
            glow_falloff: 0.95,
            specular: 0.45,
            highlight_max: 0.72,
        },
        (SurfaceRole::Menu, MaterialMode::Clear) => OpticsRecipe {
            curvature: 0.16,
            dome_depth: 0.60,
            meniscus_bend_dip: 4.5,
            meniscus_width_dip: 14.0,
            dispersion: 0.025,
            clarity: 0.46,
            rim_clarity: 0.60,
            frost_sigma_dip: 9.0,
            edge_frost_sigma_dip: 1.6,
            inner_shadow: 0.08,
            inner_shadow_width_dip: 8.0,
            absorption: 0.20,
            saturation: 1.20,
            brightness: 0.010,
            scatter: 0.10,
            luma_guard: 0.120,
            guard_strength: 1.0,
            sheen: 0.72,
            sheen_width_dip: 1.0,
            sheen_falloff: 1.6,
            bevel_alpha: 0.18,
            bevel_width_dip: 6.0,
            glow: 0.12,
            glow_falloff: 1.0,
            specular: 0.4,
            highlight_max: 0.76,
        },
        (SurfaceRole::Menu, MaterialMode::Deep) => OpticsRecipe {
            curvature: 0.16,
            dome_depth: 0.58,
            meniscus_bend_dip: 4.5,
            meniscus_width_dip: 14.0,
            dispersion: 0.025,
            clarity: 0.40,
            rim_clarity: 0.54,
            frost_sigma_dip: 10.0,
            edge_frost_sigma_dip: 2.0,
            inner_shadow: 0.14,
            inner_shadow_width_dip: 8.0,
            absorption: 0.34,
            saturation: 1.24,
            brightness: 0.0,
            scatter: 0.045,
            luma_guard: 0.092,
            guard_strength: 1.0,
            sheen: 0.62,
            sheen_width_dip: 0.95,
            sheen_falloff: 1.7,
            bevel_alpha: 0.15,
            bevel_width_dip: 5.5,
            glow: 0.10,
            glow_falloff: 1.0,
            specular: 0.36,
            highlight_max: 0.72,
        },
    }
}

/// 取角色配方：角色 × 材质档基础表 → 策略调整 → 质量档光泽/霜化调整 → clamp。
///
/// - TextFirst 相对 IconFirst：吸收更深、霜化略重、光泽更克制；亮背景护栏更强。
/// - IconFirst：更清透轻盈，水线/倒角更明显，亮底仍以 guard_strength 守住图标对比。
pub fn recipe(
    role: SurfaceRole,
    mode: MaterialMode,
    policy: SurfacePolicy,
    tier: QualityTier,
) -> OpticsRecipe {
    builtin_recipe(role, mode, policy, tier).clamped()
}

/// 九卡入户配方（Gate 4）：在 `Card` 角色基础配方上按 [`CardDensity`] 做有界微调。
///
/// - `Dense`：吸收 +0.04、体部清晰权重 −0.04、边缘清晰度 −0.03、内阴影 +0.02、护栏更严 0.006、
///   水线/倒角/镜面/内发光略收（×0.92–0.94），保住 4×3 卡里最小字号的可读性。
/// - `Regular`：与 [`recipe`] 的 `Card` 结果完全一致。
/// - `Compact`：吸收 −0.03、体部清晰权重 +0.03、边缘清晰度 +0.02、边光/镜面略提（×1.06–1.07），护栏不变。
///
/// 三种分档的 `frost_sigma_dip` 相同：运行时只跑一次共享霜化。所有结果经 `.clamped()`。
pub fn recipe_for_card_density(
    density: CardDensity,
    mode: MaterialMode,
    policy: SurfacePolicy,
    tier: QualityTier,
) -> OpticsRecipe {
    let mut r = builtin_recipe(SurfaceRole::Card, mode, policy, tier);
    match density {
        CardDensity::Regular => {}
        CardDensity::Dense => {
            r.absorption += 0.040;
            r.clarity -= 0.040;
            r.rim_clarity -= 0.030;
            r.inner_shadow += 0.020;
            r.luma_guard -= 0.006;
            r.saturation += 0.020;
            r.sheen *= 0.92;
            r.bevel_alpha *= 0.92;
            r.glow *= 0.94;
            r.specular *= 0.93;
        }
        CardDensity::Compact => {
            r.absorption -= 0.030;
            r.clarity += 0.030;
            r.rim_clarity += 0.020;
            r.saturation += 0.020;
            r.sheen *= 1.07;
            r.bevel_alpha *= 1.06;
            r.glow *= 1.06;
            r.specular *= 1.06;
        }
    }
    r.clamped()
}

/// 按卡片类型取入户配方（[`CardDensity::of_kind`] + [`recipe_for_card_density`]）。
pub fn recipe_for_card(
    kind: CardKind,
    mode: MaterialMode,
    policy: SurfacePolicy,
    tier: QualityTier,
) -> OpticsRecipe {
    recipe_for_card_density(CardDensity::of_kind(kind), mode, policy, tier)
}

fn builtin_recipe(
    role: SurfaceRole,
    mode: MaterialMode,
    policy: SurfacePolicy,
    tier: QualityTier,
) -> OpticsRecipe {
    let mut r = base_recipe(role, mode);
    let was_text = default_policy(role) == SurfacePolicy::TextFirst;
    let want_text = policy == SurfacePolicy::TextFirst;
    if was_text != want_text {
        // 切换策略时相对于角色默认策略做有界调整。
        if want_text {
            r.frost_sigma_dip += 0.5;
            r.clarity -= 0.03;
            r.rim_clarity -= 0.03;
            r.inner_shadow += 0.02;
            r.absorption += 0.05;
            r.luma_guard -= 0.012;
            r.guard_strength = 1.0;
            r.sheen *= 0.9;
            r.bevel_alpha *= 0.9;
            r.specular *= 0.85;
        } else {
            r.frost_sigma_dip -= 0.5;
            r.clarity += 0.04;
            r.rim_clarity += 0.03;
            r.inner_shadow -= 0.02;
            r.absorption -= 0.04;
            r.luma_guard += 0.015;
            r.guard_strength = 0.85;
            r.sheen *= 1.12;
            r.bevel_alpha *= 1.1;
            r.specular *= 1.15;
        }
    }
    let q = quality_spec(tier);
    r.frost_sigma_dip *= q.frost_scale;
    r.sheen *= q.highlight_scale;
    r.bevel_alpha *= q.highlight_scale;
    r.glow *= q.highlight_scale;
    r.specular *= q.highlight_scale;
    r
}

/// 把原始配方按 `intensity`（clamp 到 [INTENSITY_MIN, INTENSITY_MAX]）调整允许项：
/// 吸收 / 弯折（dome、液唇、色散）/ 高光（水线、倒角、内发光、镜面）。其余项不动。
pub fn apply_intensity(recipe: &OpticsRecipe, intensity: f32) -> OpticsRecipe {
    let i = clamp_finite(intensity, INTENSITY_MIN, INTENSITY_MAX, INTENSITY_DEFAULT);
    let soft = 0.5 + 0.5 * i; // 强度 1.0 → 1.0；范围 [0.8, 1.15]
    let mut r = recipe.clamped();
    r.dome_depth *= i;
    r.meniscus_bend_dip *= i;
    r.dispersion *= i;
    r.absorption *= soft;
    r.scatter *= soft;
    r.inner_shadow *= soft;
    r.sheen *= soft;
    r.bevel_alpha *= soft;
    r.glow *= soft;
    r.specular *= soft;
    r.clamped()
}

// ───────────────────────────── 配置结构 ─────────────────────────────

/// 液态玻璃开关模式：`auto` 跟随角色灰度与采集健康；`classic` 是用户显式永久回退。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LiquidGlassMode {
    #[default]
    Classic,
    Auto,
}

/// `[liquid_glass]` 独立配置节（纯 serde；旧 `config.toml/cards.toml/dock.toml/runtime.toml`
/// 没有该节时读默认 = 经典磨砂，不破坏任何旧配置与经典 `GlassProfile` 语义）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiquidGlassConfig {
    /// `auto | classic`；alpha 阶段默认 `classic`（台架通过后由上层策略/默认值切 `auto`）。
    pub mode: LiquidGlassMode,
    /// 配方表版本；不等于 [`RECIPE_VERSION`] 时 [`Self::effective_mode`] 回退 `Classic`。
    pub recipe_version: u32,
    /// 用户强度：默认 1.0，clamp 到 [0.6, 1.3]；只调吸收/高光/弯折安全范围。
    pub intensity: f32,
    /// 内部角色灰度（构建/配置策略决定）；默认四角色全列，但 `mode=classic` 时不生效。
    pub enabled_roles: Vec<SurfaceRole>,
}

impl Default for LiquidGlassConfig {
    fn default() -> Self {
        Self {
            mode: LiquidGlassMode::Classic,
            recipe_version: RECIPE_VERSION,
            intensity: INTENSITY_DEFAULT,
            enabled_roles: SurfaceRole::ALL.to_vec(),
        }
    }
}

impl<'de> Deserialize<'de> for LiquidGlassConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            mode: LiquidGlassMode,
            #[serde(default = "default_recipe_version")]
            recipe_version: u32,
            #[serde(default = "default_intensity")]
            intensity: f32,
            #[serde(default = "default_enabled_roles")]
            enabled_roles: Vec<SurfaceRole>,
        }
        fn default_recipe_version() -> u32 {
            RECIPE_VERSION
        }
        fn default_intensity() -> f32 {
            INTENSITY_DEFAULT
        }
        fn default_enabled_roles() -> Vec<SurfaceRole> {
            SurfaceRole::ALL.to_vec()
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(Self {
            mode: raw.mode,
            recipe_version: raw.recipe_version,
            intensity: clamp_finite(raw.intensity, INTENSITY_MIN, INTENSITY_MAX, INTENSITY_DEFAULT),
            enabled_roles: raw.enabled_roles,
        })
    }
}

impl LiquidGlassConfig {
    /// 生效模式：版本不匹配（未知配方）→ 强制经典，安全回退。
    pub fn effective_mode(&self) -> LiquidGlassMode {
        if self.recipe_version != RECIPE_VERSION {
            LiquidGlassMode::Classic
        } else {
            self.mode
        }
    }

    /// 某角色此刻是否允许走液态（模式 + 内部角色灰度）；经典/空列表/未知版本返回 false。
    pub fn role_enabled(&self, role: SurfaceRole) -> bool {
        self.effective_mode() == LiquidGlassMode::Auto && self.enabled_roles.contains(&role)
    }

    /// 归一化强度（NaN/越界安全）。
    pub fn safe_intensity(&self) -> f32 {
        clamp_finite(self.intensity, INTENSITY_MIN, INTENSITY_MAX, INTENSITY_DEFAULT)
    }

    /// 取该角色生效配方（已按本配置的 intensity 调整）。
    pub fn recipe_for(&self, role: SurfaceRole) -> OpticsRecipe {
        apply_intensity(
            &recipe(
                role,
                MaterialMode::Clear,
                default_policy(role),
                QualityTier::Balanced,
            ),
            self.safe_intensity(),
        )
    }
}

// ───────────────────────────── 几何与位移（CPU 参考） ─────────────────────────────

fn len2(a: [f32; 2]) -> f32 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}

fn normalize2(a: [f32; 2]) -> [f32; 2] {
    let l = len2(a);
    if l > 1e-8 {
        [a[0] / l, a[1] / l]
    } else {
        [0.0, 0.0]
    }
}

/// 圆角矩形 SDF（相对中心 `rel`，半宽高 `half`，圆角 `radius`）：内部为负，外部为正。
pub fn sd_round_box(rel: [f32; 2], half: [f32; 2], radius: f32) -> f32 {
    let r = radius.clamp(0.0, half[0].min(half[1]).max(0.0));
    let qx = rel[0].abs() - (half[0] - r);
    let qy = rel[1].abs() - (half[1] - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// 1 物理像素抗锯齿覆盖率：轮廓上 0.5，向内 0.5px 到 1，向外 0。
pub fn shell_coverage(sd_px: f32, aa_px: f32) -> f32 {
    let aa = if aa_px.is_finite() { aa_px.max(1e-3) } else { 1.0 };
    (0.5 - sd_px / aa).clamp(0.0, 1.0)
}

/// 体部椭圆 dome 位移（表面局部 px；向内采样 = 向中心）：
/// `rho = min(|rel|_椭圆, 1)`，`w = smoothstep(0, 1, rho)`，
/// `body = -dir(rel) · dome_peak_px · w`。
///
/// 椭圆归一化让宽卡左右两侧也保持渐变；`rho ≥ 1` 处 smoothstep 导数为 0（C1 连续），
/// 不再像旧圆形 `rho` 那样在半径 `a` 处出现导数不连续与圈状折痕。
pub fn lens_body_displacement(rel: [f32; 2], half: [f32; 2], dome_peak_px: f32) -> [f32; 2] {
    let hx = if half[0].is_finite() { half[0].max(1e-3) } else { 1.0 };
    let hy = if half[1].is_finite() { half[1].max(1e-3) } else { 1.0 };
    let rx = rel[0] / hx;
    let ry = rel[1] / hy;
    let rho = (rx * rx + ry * ry).sqrt().min(1.0);
    let w = smoothstep(0.0, 1.0, rho);
    let l = len2(rel);
    let dir = if l > 1e-6 {
        [rel[0] / l, rel[1] / l]
    } else {
        [0.0, 0.0]
    };
    let k = if dome_peak_px.is_finite() { dome_peak_px } else { 0.0 };
    [-dir[0] * k * w, -dir[1] * k * w]
}

/// 液唇平滑最小距离场的采样结果（表面局部 px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeniscusField {
    /// 平滑 `min(sx, sy)` 距离（到最近直边；角部平滑混合）。
    pub ds: f32,
    /// 液唇带权重：轮廓处 1 → 带内缘 0，两端导数 0。
    pub band: f32,
    /// `ds` 的向内单位梯度（直边为法向，角部连续转 45° 对角）；退化时为 (0,0)。
    pub n_in: [f32; 2],
}

/// HLSL `sign()` 同义：正 1、负 -1、零 0。
fn sign_zero(v: f32) -> f32 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// 边缘液唇（平滑 min 距离 + 解析梯度方向，无中轴线跳变）。
///
/// `sx = half.x - |rel.x|`，`sy = half.y - |rel.y|`，`eps = 0.5 · bend_width_px`，
/// `ds = 0.5 · (sx + sy - sqrt((sx-sy)² + eps²))`，
/// `band = 1 - smoothstep(clamp(ds / bend_width_px, 0, 1))`，
/// `n_in = normalize(grad ds)`（向内）。
pub fn meniscus_field(rel: [f32; 2], half: [f32; 2], bend_width_px: f32) -> MeniscusField {
    let w = if bend_width_px.is_finite() {
        bend_width_px.max(1e-3)
    } else {
        1.0
    };
    let sx = half[0] - rel[0].abs();
    let sy = half[1] - rel[1].abs();
    let eps = 0.5 * w;
    let diff = sx - sy;
    let sq = (diff * diff + eps * eps).sqrt().max(1e-6);
    let ds = 0.5 * (sx + sy - sq);
    let t = (ds / w).clamp(0.0, 1.0);
    let band = 1.0 - t * t * (3.0 - 2.0 * t);
    let gx = 0.5 * (-sign_zero(rel[0])) * (1.0 - diff / sq);
    let gy = 0.5 * (-sign_zero(rel[1])) * (1.0 + diff / sq);
    let n_in = normalize2([gx, gy]);
    MeniscusField { ds, band, n_in }
}

/// 完整透镜位移场（表面局部 px）：`disp = body + n_in · bend_px · band`（均向内采样）。
/// 返回 `(disp, band, n_in, ds)`：`band` 供 L4 清晰度权重复用，`n_in` 供 L6 平滑外法线/光照，
/// `ds` 供 L5 内阴影厚度带。
pub fn displacement_field(
    rel: [f32; 2],
    half: [f32; 2],
    dome_peak_px: f32,
    bend_px: f32,
    bend_width_px: f32,
) -> ([f32; 2], f32, [f32; 2], f32) {
    let body = lens_body_displacement(rel, half, dome_peak_px);
    let men = meniscus_field(rel, half, bend_width_px);
    let k = if bend_px.is_finite() { bend_px } else { 0.0 } * men.band;
    let men_vec = [men.n_in[0] * k, men.n_in[1] * k];
    (
        [body[0] + men_vec[0], body[1] + men_vec[1]],
        men.band,
        men.n_in,
        men.ds,
    )
}

// ───────────────────────────── 色彩辅助（CPU 参考） ─────────────────────────────

fn srgb_to_linear_ch(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_ch(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB 编码 RGB → WCAG 相对亮度（线性光，权重 0.2126/0.7152/0.0722）。
pub fn relative_luminance(rgb: [f32; 3]) -> f32 {
    let r = srgb_to_linear_ch(rgb[0]);
    let g = srgb_to_linear_ch(rgb[1]);
    let b = srgb_to_linear_ch(rgb[2]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

// ───────────────────────────── Shader 常量契约 ─────────────────────────────

/// 一帧一个表面的几何/交互输入（全部物理像素或归一化量）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceFrame {
    /// 表面输出纹理尺寸（px）。
    pub size_px: [f32; 2],
    /// 输出纹理内实际圆角表面矩形 `[left, top, right, bottom]`（纹理局部物理 px）。
    ///
    /// `None` = 整个纹理就是表面（卡片/面板/菜单）。Dock 这类「窗口固定、玻璃条宽度随
    /// 悬停动画变化」的补偿表面使用固定尺寸纹理 + 活动子矩形：矩形外输出透明，折射/水线/
    /// 霜化几何全部按活动子矩形计算，避免每帧重建共享纹理。
    pub active_rect_px: Option<[f32; 4]>,
    /// 圆角半径（px）。
    pub radius_px: f32,
    /// 表面左上角在捕获纹理里的坐标（px，整数像素原点）。
    pub capture_origin_px: [f32; 2],
    /// 捕获纹理尺寸（px）。
    pub capture_size_px: [f32; 2],
    /// 物理像素 / DIP = dpi / 96。
    pub scale: f32,
    /// 表面坐标系里的主光方向（指向光源；y 向下；自动归一化）。
    pub light_dir: [f32; 2],
    /// 指针在表面局部坐标系的位置（px）；`pointer_on=0` 时忽略。
    pub pointer_px: [f32; 2],
    /// 指针光权重 [0,1]。
    pub pointer_on: f32,
    /// 悬停强度 [0,1]。
    pub hover: f32,
    /// 按压强度 [0,1]。
    pub press: f32,
}

impl SurfaceFrame {
    /// 默认主光、无指针的静止帧。
    pub fn new(
        size_px: [f32; 2],
        radius_px: f32,
        capture_origin_px: [f32; 2],
        capture_size_px: [f32; 2],
        scale: f32,
    ) -> Self {
        Self {
            size_px,
            active_rect_px: None,
            radius_px,
            capture_origin_px,
            capture_size_px,
            scale,
            light_dir: DEFAULT_LIGHT_DIR,
            pointer_px: [0.0, 0.0],
            pointer_on: 0.0,
            hover: 0.0,
            press: 0.0,
        }
    }
}

/// HLSL 常量缓冲契约（`cbuffer LiquidParams : register(b0)` 按 vec4 分组，每组 16 字节）。
///
/// ```text
/// g0 = [ size_px.x, size_px.y, radius_px, aa_px ]          // 输出纹理尺寸；aa_px = 1.0（物理像素 AA 宽度）
/// g1 = [ half_w_px, half_h_px, capture_origin_px.x, capture_origin_px.y ]  // 活动矩形半宽高（整纹理时 = size/2）
/// g2 = [ capture_size_px.x, capture_size_px.y, curvature, dome_peak_px ]
/// g3 = [ bend_px, bend_width_px, dispersion, clarity ]
/// g4 = [ absorption, saturation, brightness, scatter ]
/// g5 = [ luma_guard, guard_strength, sheen, sheen_width_px ]
/// g6 = [ sheen_falloff, bevel_alpha, bevel_width_px, glow ]
/// g7 = [ glow_falloff, glow_radius_px, highlight_max, texture_scale ]
/// g8 = [ light_dir.x, light_dir.y, pointer_px.x, pointer_px.y ]   // pointer 为纹理局部 px
/// g9 = [ pointer_on, hover, press, effective_intensity ]
/// g10= [ text_first, specular, rim_clarity, inner_shadow ]
/// g11= [ active_center_px.x, active_center_px.y, inner_shadow_width_px, reserved ] // 活动矩形中心（纹理局部 px；整纹理时 = half）
/// ```
/// `glow_radius_px` = 0.55·min(halfW, halfH) 作为内发光落点半径基准。
/// 表面 SDF/球冠/液唇/高光几何全部以 `active_rect_px` 为准；着色采样坐标仍是
/// `capture_origin + px`（`px` 为纹理局部像素中心），所以固定纹理内可滑动/缩放活动玻璃条。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShaderUniforms {
    pub g0: [f32; 4],
    pub g1: [f32; 4],
    pub g2: [f32; 4],
    pub g3: [f32; 4],
    pub g4: [f32; 4],
    pub g5: [f32; 4],
    pub g6: [f32; 4],
    pub g7: [f32; 4],
    pub g8: [f32; 4],
    pub g9: [f32; 4],
    pub g10: [f32; 4],
    pub g11: [f32; 4],
}

impl ShaderUniforms {
    /// 由配方 + 帧输入 + 策略/强度生成常量缓冲。所有长度在此换算为物理像素。
    pub fn from_recipe(
        recipe: &OpticsRecipe,
        frame: &SurfaceFrame,
        policy: SurfacePolicy,
        intensity: f32,
    ) -> Self {
        let r = apply_intensity(recipe, intensity);
        let scale = if frame.scale.is_finite() && frame.scale > 0.0 {
            frame.scale
        } else {
            1.0
        };
        let w = finite_or(frame.size_px[0], 1.0).max(1.0);
        let h = finite_or(frame.size_px[1], 1.0).max(1.0);
        let rect = resolve_active_rect(frame.active_rect_px, w, h);
        let half = [(rect[2] - rect[0]) * 0.5, (rect[3] - rect[1]) * 0.5];
        let center = [(rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5];
        let a = half[0].min(half[1]);
        let radius_px = clamp_finite(frame.radius_px, 0.0, a, 0.0);
        let dome_peak_px = r.dome_depth * r.curvature * a;
        let bend_px = r.meniscus_bend_dip * scale;
        let bend_width_px = r.meniscus_width_dip * scale;
        let light = normalize2([
            finite_or(frame.light_dir[0], DEFAULT_LIGHT_DIR[0]),
            finite_or(frame.light_dir[1], DEFAULT_LIGHT_DIR[1]),
        ]);
        let light = if light == [0.0, 0.0] {
            DEFAULT_LIGHT_DIR
        } else {
            light
        };
        let ptr = [
            finite_or(frame.pointer_px[0], 0.0),
            finite_or(frame.pointer_px[1], 0.0),
        ];
        let i_eff = clamp_finite(intensity, INTENSITY_MIN, INTENSITY_MAX, INTENSITY_DEFAULT);
        Self {
            g0: [w, h, radius_px, 1.0],
            g1: [half[0], half[1], finite_or(frame.capture_origin_px[0], 0.0), finite_or(frame.capture_origin_px[1], 0.0)],
            // g11 在下方填充：活动矩形中心（纹理局部 px）。
            g2: [finite_or(frame.capture_size_px[0], w).max(1.0), finite_or(frame.capture_size_px[1], h).max(1.0), r.curvature, dome_peak_px],
            g3: [bend_px, bend_width_px, r.dispersion, r.clarity],
            g4: [r.absorption, r.saturation, r.brightness, r.scatter],
            g5: [r.luma_guard, r.guard_strength, r.sheen, r.sheen_width_dip * scale],
            g6: [r.sheen_falloff, r.bevel_alpha, r.bevel_width_dip * scale, r.glow],
            g7: [r.glow_falloff, 0.55 * a, r.highlight_max, scale],
            g8: [light[0], light[1], ptr[0], ptr[1]],
            g9: [clamp_finite(frame.pointer_on, 0.0, 1.0, 0.0), clamp_finite(frame.hover, 0.0, 1.0, 0.0), clamp_finite(frame.press, 0.0, 1.0, 0.0), i_eff],
            g10: [
                if policy == SurfacePolicy::TextFirst { 1.0 } else { 0.0 },
                r.specular,
                r.rim_clarity,
                r.inner_shadow,
            ],
            g11: [center[0], center[1], r.inner_shadow_width_dip * scale, 0.0],
        }
    }
}

/// 归一化活动矩形：`None` / 非有限 / 退化（宽或高 < 1px）→ 整纹理 `[0,0,w,h]`；
/// 其余夹到纹理范围内。保持确定性，供 CPU 参考与 GPU uniforms 共用。
pub fn resolve_active_rect(rect: Option<[f32; 4]>, w: f32, h: f32) -> [f32; 4] {
    let full = [0.0, 0.0, w, h];
    let Some(r) = rect else {
        return full;
    };
    if r.iter().any(|v| !v.is_finite()) {
        return full;
    }
    let l = r[0].clamp(0.0, w);
    let t = r[1].clamp(0.0, h);
    let rr = r[2].clamp(0.0, w);
    let b = r[3].clamp(0.0, h);
    if rr - l < 1.0 || b - t < 1.0 {
        return full;
    }
    [l, t, rr, b]
}

// ───────────────────────────── CPU 参考像素函数 ─────────────────────────────

/// 采样层：`Sharp` 返回 sRGB 编码值（核心解码到线性光）；两个 Frost 层返回线性光值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleLayer {
    Sharp,
    HeavyFrost,
    LightFrost,
}

fn level_mix(frost: f32, sharp: f32, clarity: f32) -> f32 {
    frost + (sharp - frost) * clarity
}

/// L4 单通道折射合成（线性光）：体部用 heavy+body_clarity，液唇带用 light+rim_clarity，
/// 按 `band` 混合（轮廓 1 → 带内缘 0）。
fn refractive_sample_linear(
    sharp_lin: f32,
    heavy: f32,
    light: f32,
    body_clarity: f32,
    rim_clarity: f32,
    band: f32,
) -> f32 {
    let body = level_mix(heavy, sharp_lin, body_clarity);
    let rim = level_mix(light, sharp_lin, rim_clarity);
    body + (rim - body) * band
}

/// L5 体色（线性光）：饱和度 → 吸收 → 中性散射。返回线性 `tinted`（[0,1]）。
fn body_tone_linear(seen: [f32; 3], absorption: f32, saturation: f32, scatter: f32) -> [f32; 3] {
    let y = 0.2126 * seen[0] + 0.7152 * seen[1] + 0.0722 * seen[2];
    let y_e = linear_to_srgb_ch(y);
    let absorb_gain = 1.0 - absorption * 0.55;
    let temp = smoothstep(0.18, 0.75, y_e);
    let scatter_target_enc = [
        0.58 + 0.15 * temp,
        0.62 + 0.10 * temp,
        0.68 + 0.01 * temp,
    ];
    let scatter_lin = [
        srgb_to_linear_ch(scatter_target_enc[0]),
        srgb_to_linear_ch(scatter_target_enc[1]),
        srgb_to_linear_ch(scatter_target_enc[2]),
    ];
    let milk = (scatter * smoothstep(0.06, 0.40, y_e)).clamp(0.0, 0.6);
    let mut tinted = [0.0f32; 3];
    for c in 0..3 {
        let vivid = (y + (seen[c] - y) * saturation).max(0.0);
        let lit = vivid * absorb_gain;
        tinted[c] = (lit + (scatter_lin[c] - lit) * milk).clamp(0.0, 1.0);
    }
    tinted
}

/// L7 可读性护栏（线性域整面等比压暗，保色相/饱和度）。
fn luma_guard_linear(tinted: [f32; 3], luma_guard: f32, guard_strength: f32) -> [f32; 3] {
    let luma = 0.2126 * tinted[0] + 0.7152 * tinted[1] + 0.0722 * tinted[2];
    let k = (luma_guard / luma.max(1e-5)).min(1.0);
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let guarded = tinted[c] * k;
        out[c] = tinted[c] + (guarded - tinted[c]) * guard_strength;
    }
    out
}

/// L5 内阴影/体积（线性域）：背光侧边缘厚度带柔和压暗。
fn inner_shadow_linear(
    base_lin: [f32; 3],
    ds: f32,
    n_in: [f32; 2],
    light: [f32; 2],
    inner_shadow: f32,
    inner_shadow_width: f32,
) -> [f32; 3] {
    let n_out = [-n_in[0], -n_in[1]];
    let facing = (n_out[0] * light[0] + n_out[1] * light[1]).clamp(-1.0, 1.0);
    let back = smoothstep(0.15, 0.95, -facing);
    let w = if inner_shadow_width.is_finite() {
        inner_shadow_width.max(1e-3)
    } else {
        1.0
    };
    let sh_t = (ds / w).clamp(0.0, 1.0);
    let sh_band = 1.0 - smoothstep(0.0, 1.0, sh_t);
    let shadow = 1.0 - inner_shadow * back * sh_band;
    [
        base_lin[0] * shadow,
        base_lin[1] * shadow,
        base_lin[2] * shadow,
    ]
}

/// CPU 参考像素实现（与 HLSL 像素着色器逐行对应；L3 几何 → L4 线性采样 → L5/L7 线性
/// 体色与护栏 → 内阴影 → 编码 → L6 高光）。
///
/// - `px`：输出表面局部物理像素中心 `(ix + 0.5, iy + 0.5)`。
/// - `sample(coord_px, layer)`：在捕获纹理坐标 `coord_px` 处采样；`Sharp` 返回 sRGB 编码值，
///   `HeavyFrost` / `LightFrost` 返回线性光值。调用方负责 clamp-to-edge 与双线性；GPU 侧用
///   `D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT` + `CLAMP` sampler 对齐。
/// - 返回预乘 RGBA（sRGB 编码，alpha 为 1px 覆盖率 AA）。
pub fn evaluate_pixel(
    u: &ShaderUniforms,
    px: [f32; 2],
    sample: &impl Fn([f32; 2], SampleLayer) -> [f32; 3],
) -> [f32; 4] {
    let half = [u.g1[0], u.g1[1]];
    // 活动矩形中心（g11.xy；整纹理时等于 half）。`half` 只作 SDF 半宽高，不再假定中心=半宽高。
    let center = [u.g11[0], u.g11[1]];
    let rel = [px[0] - center[0], px[1] - center[1]];
    let radius = u.g0[2];
    let sd = sd_round_box(rel, half, radius);
    let alpha = shell_coverage(sd, u.g0[3]);
    if alpha <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let d_in = (-sd).max(0.0);

    // —— L3 透镜几何：椭圆 dome + 平滑 min 液唇 → 连续位移场 ——
    let dome_peak_px = u.g2[3];
    let bend_px = u.g3[0];
    let bend_width_px = u.g3[1];
    let (disp, band, n_in, ds) =
        displacement_field(rel, half, dome_peak_px, bend_px, bend_width_px);
    let dispersion = u.g3[2];
    let body_clarity = u.g3[3];
    let rim_clarity = u.g10[2];
    let inner_shadow = u.g10[3];
    let inner_shadow_width = u.g11[2];

    // —— L4 折射采样（线性光）：色散按位移量比例；体部/边缘清晰度分开 ——
    let max_disp = (bend_px + dome_peak_px).max(1e-3);
    let dw = (len2(disp) / max_disp).clamp(0.0, 1.0);
    let cr = 1.0 - dispersion * dw;
    let cb = 1.0 + dispersion * dw;
    let base = [u.g1[2] + px[0], u.g1[3] + px[1]];
    let coords = [
        [base[0] + disp[0] * cr, base[1] + disp[1] * cr],
        [base[0] + disp[0], base[1] + disp[1]],
        [base[0] + disp[0] * cb, base[1] + disp[1] * cb],
    ];
    let cw = u.g2[0];
    let ch = u.g2[1];
    let clamp_coord = |c: [f32; 2]| -> [f32; 2] {
        let cxp = if cw.is_finite() && cw > 0.0 { c[0] } else { 0.5 };
        let cyp = if ch.is_finite() && ch > 0.0 { c[1] } else { 0.5 };
        // 纹理坐标在像素中心空间：0.5 是首像素中心，size-0.5 是末像素中心（采样器 CLAMP 等价）。
        [cxp, cyp]
    };
    let mut seen = [0.0f32; 3];
    for (c, coord) in coords.iter().enumerate() {
        let cc = clamp_coord(*coord);
        let sharp_enc = sample(cc, SampleLayer::Sharp)[c].clamp(0.0, 1.0);
        let sharp = srgb_to_linear_ch(sharp_enc);
        let heavy = sample(cc, SampleLayer::HeavyFrost)[c].clamp(0.0, 1.0);
        let light = sample(cc, SampleLayer::LightFrost)[c].clamp(0.0, 1.0);
        seen[c] = refractive_sample_linear(sharp, heavy, light, body_clarity, rim_clarity, band)
            .clamp(0.0, 1.0);
    }

    // —— L5 体色（线性光）→ L7 护栏（线性域整面）→ L5 内阴影（线性域）——
    let tinted = body_tone_linear(seen, u.g4[0], u.g4[1], u.g4[3]);
    let guarded = luma_guard_linear(tinted, u.g5[0], u.g5[1]);
    let light = [u.g8[0], u.g8[1]];
    let base_lin = inner_shadow_linear(
        guarded,
        ds,
        n_in,
        light,
        inner_shadow,
        inner_shadow_width,
    );
    let brightness = u.g4[2];
    let mut base_enc = [0.0f32; 3];
    for c in 0..3 {
        base_enc[c] = (linear_to_srgb_ch(base_lin[c]) + brightness).clamp(0.0, 1.0);
    }
    let y = 0.2126 * seen[0] + 0.7152 * seen[1] + 0.0722 * seen[2];
    let y_e = linear_to_srgb_ch(y);

    // —— L6 光与高光（平滑包裹光照；sRGB 编码域叠加）——
    let sheen = u.g5[2];
    let sheen_width = u.g5[3].max(1e-3);
    let sheen_falloff = u.g6[0].max(1.0);
    let bevel_alpha = u.g6[1];
    let bevel_width = u.g6[2].max(1e-3);
    let glow = u.g6[3];
    let glow_falloff = u.g7[0].max(0.1);
    let glow_radius = u.g7[1].max(1e-3);
    let highlight_max = u.g7[2];
    let ptr = [u.g8[2], u.g8[3]];
    let pointer_on = u.g9[0];
    let hover = u.g9[1];
    let press = u.g9[2];
    let n_out = [-n_in[0], -n_in[1]];
    let facing = (n_out[0] * light[0] + n_out[1] * light[1]).clamp(-1.0, 1.0);
    let dir_mod = 0.42 + 0.58 * smoothstep(-0.9, 0.9, facing);
    let bevel_mod = 0.35 + 0.65 * smoothstep(-0.8, 0.9, facing);
    let boost = 1.0 + 0.30 * press + 0.12 * hover;
    let rim = sheen
        * (-(d_in / sheen_width).powf(sheen_falloff)).exp()
        * dir_mod
        * boost;
    let bevel = bevel_alpha
        * (-(d_in / bevel_width).powf(1.4)).exp()
        * bevel_mod
        * boost;
    // 指针湿润光斑（高斯衰减）+ 指针方向对水线的聚拢由上层写入 light_dir。
    let pdx = px[0] - ptr[0];
    let pdy = px[1] - ptr[1];
    let pd2 = pdx * pdx + pdy * pdy;
    let ptr_glow = glow
        * pointer_on
        * (-(pd2 / (glow_radius * glow_radius)) * glow_falloff * 2.0).exp()
        * boost;
    // 镜面：指针附近一小片更亮的水光。
    let spec_r = glow_radius * 0.42;
    let specular = u.g10[1].max(0.0);
    let spec_term = specular
        * pointer_on
        * (-pd2 / (spec_r * spec_r).max(1e-6)).exp()
        * boost;
    // 高光色随环境明暗：暗底冷白、亮底暖白（不固定贴一种白）。
    let hi_temp = smoothstep(0.10, 0.70, y_e);
    let hi_col = [
        0.86 + (1.0 - 0.86) * hi_temp,
        0.93 + (0.985 - 0.93) * hi_temp,
        1.0 + (0.96 - 1.0) * hi_temp,
    ];
    let hi_amount = rim + bevel + ptr_glow + spec_term;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let hi = (hi_col[c] * hi_amount).clamp(0.0, highlight_max);
        out[c] = (base_enc[c] + hi).clamp(0.0, 1.0);
    }
    [out[0] * alpha, out[1] * alpha, out[2] * alpha, alpha]
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    if (e1 - e0).abs() < 1e-8 {
        return if x < e0 { 0.0 } else { 1.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 渲染整块表面（CPU 参考/测试用）：`w×h` 物理像素，逐像素调用 [`evaluate_pixel`]。
pub fn evaluate_surface(
    u: &ShaderUniforms,
    w: u32,
    h: u32,
    sample: &impl Fn([f32; 2], SampleLayer) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity((w as usize) * (h as usize));
    for y in 0..h {
        for x in 0..w {
            let px = [x as f32 + 0.5, y as f32 + 0.5];
            out.push(evaluate_pixel(u, px, sample));
        }
    }
    out
}

// ───────────────────────────── 测试 ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    fn solid(c: [f32; 3]) -> impl Fn([f32; 2], SampleLayer) -> [f32; 3] {
        move |_, _| c
    }

    fn frame_for(role: SurfaceRole, mode: MaterialMode, policy: SurfacePolicy, w: f32, h: f32, scale: f32) -> SurfaceFrame {
        let cap = [1920.0, 1080.0];
        let origin = [400.0, 300.0];
        let radius = if role == SurfaceRole::Dock { 29.0 * scale } else { 22.0 * scale };
        let _ = (mode, policy);
        SurfaceFrame::new([w, h], radius, origin, cap, scale)
    }

    #[test]
    fn uniforms_layout_is_frozen() {
        assert_eq!(std::mem::size_of::<ShaderUniforms>(), 12 * 16);
        assert_eq!(std::mem::align_of::<ShaderUniforms>(), 4);
        assert_eq!(core::mem::offset_of!(ShaderUniforms, g0), 0);
        assert_eq!(core::mem::offset_of!(ShaderUniforms, g5), 5 * 16);
        assert_eq!(core::mem::offset_of!(ShaderUniforms, g11), 11 * 16);
    }

    #[test]
    fn uniforms_contract_units_and_flags() {
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 270.0 * 1.5, 224.0 * 1.5, 1.5);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
        assert_eq!(u.g0[0], 405.0);
        assert_eq!(u.g0[1], 336.0);
        assert_eq!(u.g0[2], 33.0);
        assert_eq!(u.g0[3], 1.0);
        assert_eq!(u.g1[0], 202.5);
        assert_eq!(u.g1[1], 168.0);
        assert_eq!((u.g1[2], u.g1[3]), (400.0, 300.0));
        assert_eq!((u.g2[0], u.g2[1]), (1920.0, 1080.0));
        // bend/width 已按 scale 换算为 px
        assert!(close(u.g3[0], r.meniscus_bend_dip * 1.5, 1e-4));
        assert!(close(u.g3[1], r.meniscus_width_dip * 1.5, 1e-4));
        assert!(close(u.g5[3], r.sheen_width_dip * 1.5, 1e-4));
        assert!(close(u.g7[3], 1.5, 1e-6));
        assert_eq!(u.g10[0], 1.0, "TextFirst 标志");
        assert!(close(u.g10[1], r.specular, 1e-6), "specular 峰值契约在 g10.y");
        assert!(close(u.g10[2], r.rim_clarity, 1e-6), "rim_clarity 在 g10.z");
        assert!(close(u.g10[3], r.inner_shadow, 1e-6), "inner_shadow 在 g10.w");
        assert!(close(u.g11[2], r.inner_shadow_width_dip * 1.5, 1e-4), "inner_shadow_width_px 在 g11.z（DIP×scale）");
        assert_eq!(u.g11[3], 0.0, "g11.w 保留 0");
        // 主光自动归一化
        let l = (u.g8[0] * u.g8[0] + u.g8[1] * u.g8[1]).sqrt();
        assert!(close(l, 1.0, 1e-5));
    }

    #[test]
    fn active_rect_uniforms_keep_texture_size_and_use_subrect_geometry() {
        let r = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        // 固定 300×80 纹理，活动条 [30, 0, 270, 80]（宽 240、高 80、中心 (150,40)）
        let mut sub = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 300.0, 80.0, 1.0);
        sub.active_rect_px = Some([30.0, 0.0, 270.0, 80.0]);
        let us = ShaderUniforms::from_recipe(&r, &sub, SurfacePolicy::IconFirst, 1.0);
        // 等价整纹理表面 240×80、纹理左上角比父纹理多偏移 30px
        let mut full = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 240.0, 80.0, 1.0);
        full.capture_origin_px = [sub.capture_origin_px[0] + 30.0, sub.capture_origin_px[1]];
        let uf = ShaderUniforms::from_recipe(&r, &full, SurfacePolicy::IconFirst, 1.0);
        assert_eq!((us.g0[0], us.g0[1]), (300.0, 80.0), "g0 仍是输出纹理尺寸");
        assert_eq!((us.g1[0], us.g1[1]), (120.0, 40.0), "g1 是活动矩形半宽高");
        assert_eq!((us.g11[0], us.g11[1]), (150.0, 40.0), "g11 是活动矩形中心");
        // 除纹理尺寸 g0.xy 与采样原点（已补偿）外，几何/光学参数逐位一致
        for (a, b, what) in [
            (us.g0[2], uf.g0[2], "radius"),
            (us.g2[3], uf.g2[3], "dome_peak"),
            (us.g7[1], uf.g7[1], "glow_radius"),
            (us.g3[0], uf.g3[0], "bend"),
        ] {
            assert!(close(a, b, 1e-6), "{what}: sub={a} full={b}");
        }
        // 非有限/退化/越界活动矩形：回落整纹理或夹回纹理内
        assert_eq!(resolve_active_rect(None, 300.0, 80.0), [0.0, 0.0, 300.0, 80.0]);
        assert_eq!(resolve_active_rect(Some([f32::NAN, 0.0, 10.0, 10.0]), 300.0, 80.0), [0.0, 0.0, 300.0, 80.0]);
        assert_eq!(resolve_active_rect(Some([100.0, 0.0, 100.5, 80.0]), 300.0, 80.0), [0.0, 0.0, 300.0, 80.0]);
        assert_eq!(resolve_active_rect(Some([-20.0, -5.0, 400.0, 100.0]), 300.0, 80.0), [0.0, 0.0, 300.0, 80.0]);
    }

    #[test]
    fn active_rect_pixels_match_equivalent_standalone_surface() {
        let r = recipe(SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let mut sub = frame_for(SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, 320.0, 64.0, 1.0);
        sub.active_rect_px = Some([48.0, 0.0, 272.0, 64.0]);
        sub.pointer_px = [180.0, 30.0];
        sub.pointer_on = 1.0;
        sub.hover = 0.7;
        let us = ShaderUniforms::from_recipe(&r, &sub, SurfacePolicy::IconFirst, 1.0);
        let mut full = frame_for(SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, 224.0, 64.0, 1.0);
        full.capture_origin_px = [sub.capture_origin_px[0] + 48.0, sub.capture_origin_px[1]];
        // 指针同样换算到子表面坐标系
        full.pointer_px = [sub.pointer_px[0] - 48.0, sub.pointer_px[1]];
        full.pointer_on = sub.pointer_on;
        full.hover = sub.hover;
        let uf = ShaderUniforms::from_recipe(&r, &full, SurfacePolicy::IconFirst, 1.0);
        let s = solid([0.3, 0.5, 0.25]);
        for y in 0..64 {
            for x in 0..320 {
                let px = [x as f32 + 0.5, y as f32 + 0.5];
                let got = evaluate_pixel(&us, px, &s);
                if (48..272).contains(&x) {
                    let want = evaluate_pixel(&uf, [px[0] - 48.0, px[1]], &s);
                    for c in 0..4 {
                        assert!(close(got[c], want[c], 1e-6), "({x},{y}) c{c}: sub={} full={}", got[c], want[c]);
                    }
                } else {
                    assert_eq!(got, [0.0, 0.0, 0.0, 0.0], "活动矩形外必须透明 ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn sdf_basics_and_aa() {
        let half = [100.0, 60.0];
        assert!(sd_round_box([0.0, 0.0], half, 16.0) < 0.0);
        assert!(close(sd_round_box([100.0, 0.0], half, 16.0), 0.0, 1e-6));
        assert!(close(sd_round_box([100.0, 60.0], half, 16.0), 16.0 * (std::f32::consts::SQRT_2 - 1.0), 1e-4));
        assert!(sd_round_box([130.0, 0.0], half, 16.0) > 0.0);
        assert_eq!(shell_coverage(1.0, 1.0), 0.0);
        assert_eq!(shell_coverage(-1.0, 1.0), 1.0);
        assert!(close(shell_coverage(0.0, 1.0), 0.5, 1e-6));
        let mut prev = 0.0;
        for i in (-4..=4).rev() {
            let a = shell_coverage(i as f32 * 0.25, 1.0);
            assert!(a >= prev - 1e-6, "AA 覆盖率必须随向内单调不减");
            prev = a;
        }
        // 平滑 min 液唇方向：直边为法向，角部为连续 45° 对角向内（无中轴线跳变）
        let w = 36.0;
        let edge = meniscus_field([100.0, 0.0], half, w);
        assert!(edge.n_in[0] < -0.99 && edge.n_in[1].abs() < 1e-3, "右直边向内法线: {:?}", edge.n_in);
        let top = meniscus_field([0.0, -60.0], half, w);
        assert!(top.n_in[1] > 0.99 && top.n_in[0].abs() < 1e-3, "上直边向内法线: {:?}", top.n_in);
        // 圆角对角（sd_round_box 角弧圆心 + 对角外侧）：平滑 min 的梯度为 (-√½, -√½)
        let d = 4.0;
        let corner = meniscus_field(
            [100.0 - 16.0 + d * std::f32::consts::FRAC_1_SQRT_2, 60.0 - 16.0 + d * std::f32::consts::FRAC_1_SQRT_2],
            half,
            w,
        );
        assert!(close(corner.n_in[0], -std::f32::consts::FRAC_1_SQRT_2, 1e-4));
        assert!(close(corner.n_in[1], -std::f32::consts::FRAC_1_SQRT_2, 1e-4));
        // 角部邻域连续：跨过旧 q.x==q.y 中轴线两侧方向不跳变
        let mut prev: Option<[f32; 2]> = None;
        for i in 0..=40 {
            let ang = std::f32::consts::FRAC_PI_4 - 0.5 + i as f32 * 0.025;
            let c = [84.0 + 10.0 * ang.cos(), 44.0 + 10.0 * ang.sin()];
            let n = meniscus_field(c, half, w).n_in;
            if let Some(p) = prev {
                let dot = p[0] * n[0] + p[1] * n[1];
                assert!(dot > 0.999, "角部方向跳变 i={i}: {p:?} → {n:?}");
            }
            prev = Some(n);
        }
    }

    #[test]
    fn lens_body_displacement_elliptic_and_c1() {
        let half = [135.0f32, 60.0];
        let peak = 10.0;
        let center = lens_body_displacement([0.0, 0.0], half, peak);
        assert_eq!(center, [0.0, 0.0]);
        let edge = lens_body_displacement([135.0, 0.0], half, peak);
        assert!(close(edge[0], -peak, 1e-4) && close(edge[1], 0.0, 1e-5));
        // 椭圆归一化：宽卡 x=60（旧圆形 rho=1 处）仍有渐变，不提前饱和
        let wide = lens_body_displacement([60.0, 0.0], half, peak);
        let rho = 60.0 / 135.0;
        let w = 3.0 * rho * rho - 2.0 * rho * rho * rho;
        assert!(close(wide[0], -peak * w, 1e-4), "wide={wide:?}");
        // 沿 x 单调增强（位移幅值）且在 rho=1 附近 C1：相邻差分有界、无跳变
        let mut prev_x = 0.0f32;
        for i in 0..=135 {
            let x = i as f32;
            let d = lens_body_displacement([x, 0.0], half, peak);
            assert!(d[0] <= prev_x + 1e-4, "x={x} 位移应向外单调增强: {} vs {prev_x}", d[0]);
            prev_x = d[0];
        }
        let max_slope = 1.5 * peak / half[0].min(half[1]);
        let y = 20.0f32;
        let mut prev: Option<[f32; 2]> = None;
        for i in 0..=270 {
            let x = i as f32 * 0.5;
            let d = lens_body_displacement([x, y], half, peak);
            if let Some(p) = prev {
                let diff = ((d[0] - p[0]).powi(2) + (d[1] - p[1]).powi(2)).sqrt() / 0.5;
                assert!(diff <= max_slope * 1.05 + 1e-3, "x={x} 差分 {diff} 超过斜率预算 {max_slope}");
            }
            prev = Some(d);
        }
        assert!(lens_body_displacement([f32::NAN, 0.0], half, peak).iter().all(|v| v.is_finite()));
        assert_eq!(lens_body_displacement([10.0, 0.0], half, f32::NAN), [0.0, 0.0]);
    }

    #[test]
    fn displacement_points_inward_and_decays_inward() {
        let half = [135.0, 112.0];
        // 右边缘中点：法线 +x；液唇向内(-x)衰减到带内 0
        let rel_edge = [135.0, 0.0];
        let (d_edge, band_edge, inward, _) = displacement_field(rel_edge, half, 18.0, 12.0, 36.0);
        assert!(close(band_edge, 1.0, 1e-4));
        assert!(inward[0] < -0.99);
        assert!(d_edge[0] < -12.0, "靠近轮廓应明显向内采样: {d_edge:?}");
        let rel_in = [135.0 - 40.0, 0.0];
        let (d_in30, band_in30, _, _) = displacement_field(rel_in, half, 18.0, 12.0, 36.0);
        assert_eq!(band_in30, 0.0);
        assert!(d_in30[0] > d_edge[0], "带外 40px 处位移应小于轮廓处（向内衰减）: {d_in30:?} vs {d_edge:?}");
        // 中心：无方向、位移为 0
        let (d_center, band_center, _, _) = displacement_field([0.0, 0.0], half, 18.0, 12.0, 36.0);
        assert_eq!(band_center, 0.0);
        assert!(len2(d_center) < 1e-4);
        // 带内连续：沿 +x 轴细扫，位移幅值单调（从中心到轮廓），无 NaN
        let mut prev_x = 0.0f32;
        for i in 0..=134 {
            let x = i as f32;
            let (d, _, _, _) = displacement_field([x, 0.0], half, 18.0, 12.0, 36.0);
            assert!(d[0].is_finite() && d[1].is_finite());
            assert!(d[0] <= prev_x + 1e-4, "x={x} 位移应沿向外单调增强: {} vs {prev_x}", d[0]);
            prev_x = d[0];
        }
    }

    #[test]
    fn displacement_field_is_continuous_and_never_folds() {
        // 极端越界配方 → clamp 后检查位移场 Jacobian 行列式处处为正（采样映射不折叠/重影）
        let extreme = OpticsRecipe {
            curvature: 9.0,
            dome_depth: 9.0,
            meniscus_bend_dip: 99.0,
            meniscus_width_dip: 0.1,
            dispersion: 9.0,
            clarity: 9.0,
            rim_clarity: 9.0,
            frost_sigma_dip: 999.0,
            edge_frost_sigma_dip: 99.0,
            inner_shadow: 9.0,
            inner_shadow_width_dip: 99.0,
            absorption: 9.0,
            saturation: 9.0,
            brightness: 9.0,
            scatter: 9.0,
            luma_guard: 0.9,
            guard_strength: 9.0,
            sheen: 9.0,
            sheen_width_dip: 99.0,
            sheen_falloff: 9.0,
            bevel_alpha: 9.0,
            bevel_width_dip: 99.0,
            glow: 9.0,
            glow_falloff: 9.0,
            specular: 9.0,
            highlight_max: 0.99,
        };
        let r = extreme.clamped();
        let half = [135.0f32, 112.0];
        let recipes = [
            recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced),
            recipe(SurfaceRole::Dock, MaterialMode::Deep, SurfacePolicy::IconFirst, QualityTier::Balanced),
            r,
        ];
        let h = 0.05f32;
        for rec in recipes {
            for scale in [1.0f32, 1.5, 2.0] {
                // 同一 DIP 表面在 DPR=scale 下：几何与位移参数全部按 scale 缩放，斜率不变
                let half_s = [half[0] * scale, half[1] * scale];
                let radius_s = 22.0 * scale;
                let dome_peak = rec.dome_depth * rec.curvature * half[0].min(half[1]) * scale;
                let bend = rec.meniscus_bend_dip * scale;
                let width = rec.meniscus_width_dip * scale;
                let h_s = h * scale;
                let field = |rel: [f32; 2]| -> [f32; 2] {
                    displacement_field(rel, half_s, dome_peak, bend, width).0
                };
                // 避开精确坐标轴（sign(0) 退化点），全域网格采样 Jacobian
                let step = 4.0f32 * scale;
                let mut yy = -half_s[1] + 1.3 * scale;
                while yy < half_s[1] {
                    let mut xx = -half_s[0] + 1.7 * scale;
                    while xx < half_s[0] {
                        let p = [xx, yy];
                        // 只在可见圆角矩形内部检查（圆角裁掉的方形角隅输出透明，不参与采样映射）
                        if sd_round_box(p, half_s, radius_s) > -0.5 * scale {
                            xx += step;
                            continue;
                        }
                        let disp = field(p);
                        let fx = |q: [f32; 2]| -> [f32; 2] {
                            let d = field(q);
                            [q[0] + d[0], q[1] + d[1]]
                        };
                        let x0 = fx([p[0] - h_s, p[1]]);
                        let x1 = fx([p[0] + h_s, p[1]]);
                        let y0 = fx([p[0], p[1] - h_s]);
                        let y1 = fx([p[0], p[1] + h_s]);
                        let d00 = (x1[0] - x0[0]) / (2.0 * h_s);
                        let d10 = (x1[1] - x0[1]) / (2.0 * h_s);
                        let d01 = (y1[0] - y0[0]) / (2.0 * h_s);
                        let d11 = (y1[1] - y0[1]) / (2.0 * h_s);
                        let det = d00 * d11 - d01 * d10;
                        assert!(
                            det > 0.0 && disp.iter().all(|v| v.is_finite()),
                            "p={p:?} scale={scale} 位移场折叠 det={det}"
                        );
                        xx += step;
                    }
                    yy += step;
                }
            }
        }
        // 连续/不跳变：宽卡 rho=1 圈附近与角部旧中轴线上，相邻像素位移差有界
        let half = [135.0f32, 60.0];
        let peak = 9.0;
        let bend = 8.0;
        let width = 24.0;
        let max_step = 1.5 * peak / half[1] + 2.0 * std::f32::consts::SQRT_2 * bend / width + 0.02;
        let mut prev: Option<[f32; 2]> = None;
        for i in 0..=220 {
            let x = 40.0 + i as f32 * 0.5; // 横跨椭圆 rho=1 附近（y=30 时 x≈117）
            let d = displacement_field([x, 30.0], half, peak, bend, width).0;
            if let Some(p) = prev {
                let step = ((d[0] - p[0]).powi(2) + (d[1] - p[1]).powi(2)).sqrt() / 0.5;
                assert!(step <= max_step, "x={x} 位移邻域差分 {step} 超过界 {max_step}");
            }
            prev = Some(d);
        }
        // 角部旧 sd_outward 中轴线（qx==qy）附近：位移连续（跨过对角线无跳变）
        let half = [120.0f32, 64.0];
        let peak = 6.0;
        let bend = 4.5;
        let width = 14.0;
        let bound = 1.5 * peak / half[1] + 2.0 * std::f32::consts::SQRT_2 * bend / width + 0.05;
        let corner_c = [104.0f32, 48.0]; // 圆角半径 16 的角弧圆心
        let d = 8.0 / std::f32::consts::SQRT_2;
        let mut prev: Option<[f32; 2]> = None;
        for i in 0..=62 {
            let t = -5.0 + i as f32 * 0.16;
            // 穿过旧 qx==qy 中轴线（t=0）且保持在圆角内部（离角弧圆心约 8–11px < 16）
            let rel = [corner_c[0] + d + t, corner_c[1] + d - t];
            let disp = displacement_field(rel, half, peak, bend, width).0;
            if let Some(p) = prev {
                let step = ((disp[0] - p[0]).powi(2) + (disp[1] - p[1]).powi(2)).sqrt() / 0.16;
                assert!(step <= bound, "角部中轴线附近跳变 t={t} step={step} bound={bound}");
            }
            prev = Some(disp);
        }
    }

    #[test]
    fn recipes_are_valid_and_ordered_across_roles_modes_policies_tiers() {
        for role in SurfaceRole::ALL {
            for mode in [MaterialMode::Clear, MaterialMode::Deep] {
                for policy in [SurfacePolicy::IconFirst, SurfacePolicy::TextFirst] {
                    for tier in [QualityTier::High, QualityTier::Balanced, QualityTier::Low] {
                        let r = recipe(role, mode, policy, tier);
                        let c = r.clamped();
                        assert_eq!(r, c, "recipe() 必须已 clamp 到安全范围 {role:?}/{mode:?}/{policy:?}/{tier:?}");
                        for v in [
                            r.curvature, r.dome_depth, r.meniscus_bend_dip, r.meniscus_width_dip,
                            r.dispersion, r.clarity, r.rim_clarity, r.frost_sigma_dip,
                            r.edge_frost_sigma_dip, r.inner_shadow, r.inner_shadow_width_dip,
                            r.absorption, r.saturation, r.brightness, r.scatter, r.luma_guard,
                            r.guard_strength, r.sheen, r.sheen_width_dip, r.sheen_falloff,
                            r.bevel_alpha, r.bevel_width_dip, r.glow, r.glow_falloff, r.specular,
                            r.highlight_max,
                        ] {
                            assert!(v.is_finite(), "非有限参数 {role:?}/{mode:?}");
                        }
                        assert!(r.meniscus_bend_dip * SMOOTHSTEP_SLOPE <= r.meniscus_width_dip * MAX_MENISCUS_SLOPE + 1e-4);
                        assert!(r.dome_depth * SMOOTHSTEP_SLOPE * r.curvature <= MAX_DOME_SLOPE + 1e-4, "dome 斜率预算");
                        assert!(r.dome_depth <= MAX_DOME_DEPTH + 1e-6);
                        assert!(r.luma_guard <= MAX_LUMA_GUARD && r.luma_guard >= MIN_LUMA_GUARD);
                        assert!(r.rim_clarity >= 0.0 && r.rim_clarity <= MAX_RIM_CLARITY);
                        assert!(r.edge_frost_sigma_dip >= MIN_EDGE_FROST_SIGMA_DIP && r.edge_frost_sigma_dip <= MAX_EDGE_FROST_SIGMA_DIP);
                        assert!(r.inner_shadow >= 0.0 && r.inner_shadow <= MAX_INNER_SHADOW);
                        assert!(r.inner_shadow_width_dip >= MIN_INNER_SHADOW_WIDTH_DIP && r.inner_shadow_width_dip <= MAX_INNER_SHADOW_WIDTH_DIP);
                    }
                    // Deep 比 Clear 吸收更深、霜更重或相等；TextFirst 吸收不低于 IconFirst、护栏不高于 IconFirst
                    let clear = recipe(role, MaterialMode::Clear, policy, QualityTier::Balanced);
                    let deep = recipe(role, MaterialMode::Deep, policy, QualityTier::Balanced);
                    assert!(deep.absorption >= clear.absorption, "{role:?} Deep 吸收应 ≥ Clear");
                    assert!(deep.clarity <= clear.clarity, "{role:?} Deep 清晰权重应 ≤ Clear");
                    assert!(deep.rim_clarity <= clear.rim_clarity, "{role:?} Deep 边缘清晰度应 ≤ Clear");
                    assert!(deep.inner_shadow >= clear.inner_shadow, "{role:?} Deep 内阴影应 ≥ Clear");
                    let text = recipe(role, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
                    let icon = recipe(role, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
                    assert!(text.absorption >= icon.absorption, "{role:?} TextFirst 吸收应 ≥ IconFirst");
                    assert!(text.luma_guard <= icon.luma_guard, "{role:?} TextFirst 护栏应更严");
                    assert!(text.guard_strength >= icon.guard_strength);
                    assert!(text.rim_clarity <= icon.rim_clarity + 1e-6, "{role:?} TextFirst 边缘清晰度应更克制");
                    assert!(text.inner_shadow >= icon.inner_shadow - 1e-6, "{role:?} TextFirst 内阴影应更深");
                }
            }
        }
        // 角色排序：Dock 最清透（清晰样本最多、霜最轻），卡片走深霜 + 护栏守住文字可读性，Panel 霜最重。
        let dock = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let card = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let panel = recipe(SurfaceRole::Panel, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        assert!(dock.clarity > card.clarity && dock.clarity > panel.clarity);
        assert!(card.clarity < panel.clarity);
        assert!(card.absorption < panel.absorption);
        assert!(panel.frost_sigma_dip > dock.frost_sigma_dip && card.frost_sigma_dip > dock.frost_sigma_dip);
        // 质量档：Low 只降光泽与霜化，不把 bend/curvature 归零
        let high = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::High);
        let low = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Low);
        assert!(low.sheen < high.sheen && low.frost_sigma_dip <= high.frost_sigma_dip);
        assert!(low.meniscus_bend_dip == high.meniscus_bend_dip && low.curvature == high.curvature);
        assert_eq!(default_policy(SurfaceRole::Dock), SurfacePolicy::IconFirst);
        for r in [SurfaceRole::Card, SurfaceRole::Panel, SurfaceRole::Menu, SurfaceRole::Preview] {
            assert_eq!(default_policy(r), SurfacePolicy::TextFirst);
        }
        // Gate 7 预览角色与真实卡片同配方（只多一个可灰度开关，不另造一套光学）。
        assert_eq!(
            recipe(SurfaceRole::Preview, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced),
            recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced)
        );
        assert_eq!(
            recipe(SurfaceRole::Preview, MaterialMode::Deep, SurfacePolicy::TextFirst, QualityTier::Balanced),
            recipe(SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, QualityTier::Balanced)
        );
    }

    #[test]
    fn card_density_maps_all_nine_managed_kinds_and_stays_bounded() {
        use crate::config::MANAGED_CARD_KINDS;

        assert_eq!(CardDensity::of_kind(CardKind::Disks), CardDensity::Dense);
        assert_eq!(CardDensity::of_kind(CardKind::Weather), CardDensity::Dense);
        assert_eq!(CardDensity::of_kind(CardKind::Calendar), CardDensity::Dense);
        assert_eq!(CardDensity::of_kind(CardKind::Performance), CardDensity::Regular);
        assert_eq!(CardDensity::of_kind(CardKind::Clock), CardDensity::Regular);
        assert_eq!(CardDensity::of_kind(CardKind::Music), CardDensity::Regular);
        assert_eq!(CardDensity::of_kind(CardKind::Todo), CardDensity::Regular);
        assert_eq!(CardDensity::of_kind(CardKind::NetRate), CardDensity::Compact);
        assert_eq!(CardDensity::of_kind(CardKind::Pomodoro), CardDensity::Compact);
        assert_eq!(CardDensity::of_kind(CardKind::Notify), CardDensity::Dense);
        assert_eq!(MANAGED_CARD_KINDS.len(), 9);

        for mode in [MaterialMode::Clear, MaterialMode::Deep] {
            for tier in [QualityTier::High, QualityTier::Balanced, QualityTier::Low] {
                let regular = recipe_for_card_density(
                    CardDensity::Regular,
                    mode,
                    SurfacePolicy::TextFirst,
                    tier,
                );
                assert_eq!(
                    regular,
                    recipe(SurfaceRole::Card, mode, SurfacePolicy::TextFirst, tier),
                    "Regular 分档必须与既有 Card 配方逐位一致"
                );
                let dense = recipe_for_card_density(
                    CardDensity::Dense,
                    mode,
                    SurfacePolicy::TextFirst,
                    tier,
                );
                let compact = recipe_for_card_density(
                    CardDensity::Compact,
                    mode,
                    SurfacePolicy::TextFirst,
                    tier,
                );
                for r in [dense, regular, compact] {
                    assert_eq!(r, r.clamped(), "分档配方必须已夹到安全范围");
                    assert!(r.absorption <= MAX_ABSORPTION);
                    assert!(r.clarity >= 0.0 && r.clarity <= MAX_CLARITY);
                    assert!(r.rim_clarity >= 0.0 && r.rim_clarity <= MAX_RIM_CLARITY);
                    assert!(r.inner_shadow >= 0.0 && r.inner_shadow <= MAX_INNER_SHADOW);
                    assert!(r.luma_guard >= MIN_LUMA_GUARD && r.luma_guard <= MAX_LUMA_GUARD);
                    // 九卡共用一次霜化：分档绝不改 σ（重霜与轻霜均同档）。
                    assert_eq!(r.frost_sigma_dip, regular.frost_sigma_dip);
                    assert_eq!(r.edge_frost_sigma_dip, regular.edge_frost_sigma_dip);
                }
                // 密度越高越深、越霜、边光越克制；紧凑卡更清透、边光更明显，但护栏不减。
                assert!(dense.absorption > regular.absorption);
                assert!(regular.absorption > compact.absorption);
                assert!(dense.clarity < regular.clarity);
                assert!(regular.clarity < compact.clarity);
                assert!(dense.rim_clarity < regular.rim_clarity);
                assert!(regular.rim_clarity < compact.rim_clarity);
                assert!(dense.inner_shadow > regular.inner_shadow);
                assert_eq!(compact.inner_shadow, regular.inner_shadow);
                assert!(dense.luma_guard < regular.luma_guard);
                assert_eq!(compact.luma_guard, regular.luma_guard);
                assert_eq!(compact.guard_strength, regular.guard_strength);
                assert!(dense.sheen < regular.sheen && regular.sheen < compact.sheen);
                assert!(dense.bevel_alpha < regular.bevel_alpha);
                assert!(regular.bevel_alpha < compact.bevel_alpha);
                assert!(dense.specular < regular.specular && regular.specular < compact.specular);
                assert!(dense.glow < regular.glow && regular.glow < compact.glow);
            }
        }
        for kind in MANAGED_CARD_KINDS {
            for mode in [MaterialMode::Clear, MaterialMode::Deep] {
                assert_eq!(
                    recipe_for_card(kind, mode, SurfacePolicy::TextFirst, QualityTier::Balanced),
                    recipe_for_card_density(
                        CardDensity::of_kind(kind),
                        mode,
                        SurfacePolicy::TextFirst,
                        QualityTier::Balanced
                    )
                );
            }
        }
    }

    #[test]
    fn clamped_handles_nan_and_extremes() {
        let nan = OpticsRecipe {
            curvature: f32::NAN,
            dome_depth: f32::INFINITY,
            meniscus_bend_dip: f32::NAN,
            meniscus_width_dip: -50.0,
            dispersion: f32::NAN,
            clarity: 100.0,
            rim_clarity: f32::NAN,
            frost_sigma_dip: f32::NAN,
            edge_frost_sigma_dip: f32::NAN,
            inner_shadow: f32::NAN,
            inner_shadow_width_dip: f32::NAN,
            absorption: f32::INFINITY,
            saturation: f32::NEG_INFINITY,
            brightness: f32::NAN,
            scatter: -1.0,
            luma_guard: f32::NAN,
            guard_strength: 5.0,
            sheen: f32::NAN,
            sheen_width_dip: 100.0,
            sheen_falloff: -9.0,
            bevel_alpha: 99.0,
            bevel_width_dip: f32::NAN,
            glow: 9.0,
            glow_falloff: f32::NAN,
            specular: -3.0,
            highlight_max: 9.0,
        };
        let c = nan.clamped();
        let d = OpticsRecipe::default().clamped();
        assert_eq!(c.curvature, d.curvature);
        assert_eq!(c.dome_depth, d.dome_depth.min(MAX_DOME_DEPTH));
        assert!(c.dome_depth.is_finite() && (0.0..=1.0).contains(&c.dome_depth));
        assert_eq!(c.clarity, MAX_CLARITY);
        assert_eq!(c.rim_clarity, d.rim_clarity, "NaN fallback 回到默认配方");
        assert_eq!(c.edge_frost_sigma_dip, d.edge_frost_sigma_dip);
        assert_eq!(c.inner_shadow, d.inner_shadow);
        assert_eq!(c.inner_shadow_width_dip, d.inner_shadow_width_dip);
        assert_eq!(c.saturation, d.saturation, "NaN fallback 回到默认配方");
        assert_eq!(c.scatter, 0.0);
        assert_eq!(c.guard_strength, 1.0);
        assert_eq!(c.sheen_falloff, 1.0);
        assert_eq!(c.specular, 0.0);
        assert_eq!(c.highlight_max, MAX_HIGHLIGHT_MAX);
        assert_eq!(c.meniscus_width_dip, MIN_BEND_WIDTH_DIP);
        let valid = OpticsRecipe::default().clamped();
        for v in [
            c.absorption, c.brightness, c.luma_guard, c.sheen, c.bevel_alpha, c.glow, c.dispersion,
            c.rim_clarity, c.edge_frost_sigma_dip, c.inner_shadow, c.inner_shadow_width_dip,
        ] {
            assert!(v.is_finite());
        }
        // 新字段越界夹紧（含下限/上限）
        let high = OpticsRecipe {
            rim_clarity: 99.0,
            edge_frost_sigma_dip: 99.0,
            inner_shadow: 99.0,
            inner_shadow_width_dip: 99.0,
            ..OpticsRecipe::default()
        }
        .clamped();
        assert_eq!(high.rim_clarity, MAX_RIM_CLARITY);
        assert_eq!(high.edge_frost_sigma_dip, MAX_EDGE_FROST_SIGMA_DIP);
        assert_eq!(high.inner_shadow, MAX_INNER_SHADOW);
        assert_eq!(high.inner_shadow_width_dip, MAX_INNER_SHADOW_WIDTH_DIP);
        let low = OpticsRecipe {
            rim_clarity: -5.0,
            edge_frost_sigma_dip: -5.0,
            inner_shadow: -5.0,
            inner_shadow_width_dip: -5.0,
            ..OpticsRecipe::default()
        }
        .clamped();
        assert_eq!(low.rim_clarity, 0.0);
        assert_eq!(low.edge_frost_sigma_dip, MIN_EDGE_FROST_SIGMA_DIP);
        assert_eq!(low.inner_shadow, 0.0);
        assert_eq!(low.inner_shadow_width_dip, MIN_INNER_SHADOW_WIDTH_DIP);
        assert!(valid == OpticsRecipe::default(), "默认配方必须本身就在安全范围内");
    }

    #[test]
    fn intensity_only_scales_allowed_terms_and_clamps() {
        let base = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let hi = apply_intensity(&base, 99.0);
        let lo = apply_intensity(&base, -99.0);
        let one = apply_intensity(&base, 1.0);
        assert_eq!(one, base, "intensity=1.0 不应改变配方");
        assert_eq!(hi, apply_intensity(&base, INTENSITY_MAX));
        assert_eq!(lo, apply_intensity(&base, INTENSITY_MIN));
        // NaN / Inf → 默认 1.0
        assert_eq!(apply_intensity(&base, f32::NAN), base);
        assert_eq!(apply_intensity(&base, f32::INFINITY), base);
        // 允许项随 intensity 单调：吸收/弯折/高光
        assert!(hi.absorption >= lo.absorption);
        assert!(hi.dome_depth >= lo.dome_depth);
        assert!(hi.meniscus_bend_dip >= lo.meniscus_bend_dip);
        assert!(hi.sheen >= lo.sheen);
        assert!(hi.bevel_alpha >= lo.bevel_alpha);
        assert!(hi.glow >= lo.glow);
        assert!(hi.inner_shadow >= lo.inner_shadow, "inner_shadow 随 intensity soft 缩放");
        // 不允许动的项：几何形状/霜化/可读性护栏/配色/边缘清晰度与轻霜 σ
        for (a, b) in [
            (hi.curvature, lo.curvature),
            (hi.meniscus_width_dip, lo.meniscus_width_dip),
            (hi.clarity, lo.clarity),
            (hi.rim_clarity, lo.rim_clarity),
            (hi.frost_sigma_dip, lo.frost_sigma_dip),
            (hi.edge_frost_sigma_dip, lo.edge_frost_sigma_dip),
            (hi.inner_shadow_width_dip, lo.inner_shadow_width_dip),
            (hi.luma_guard, lo.luma_guard),
            (hi.guard_strength, lo.guard_strength),
            (hi.saturation, lo.saturation),
            (hi.brightness, lo.brightness),
            (hi.highlight_max, lo.highlight_max),
        ] {
            assert!(close(a, b, 1e-6), "intensity 不应改变 {a} vs {b}");
        }
        // soft = 0.5 + 0.5*i：i=1.0 → 1.0；i=1.3 → 1.15；i=0.6 → 0.8
        assert!(close(hi.inner_shadow, (base.inner_shadow * 1.15).clamp(0.0, MAX_INNER_SHADOW), 1e-5));
        assert!(close(lo.inner_shadow, base.inner_shadow * 0.8, 1e-5));
    }

    #[test]
    fn recipe_version_is_two_and_old_version_falls_back_classic() {
        assert_eq!(RECIPE_VERSION, 2);
        let old: LiquidGlassConfig = toml::from_str("mode = \"auto\"\nrecipe_version = 1\n").unwrap();
        assert_eq!(old.recipe_version, 1);
        assert_eq!(old.effective_mode(), LiquidGlassMode::Classic, "旧配方版本显式回退经典");
        assert!(!old.role_enabled(SurfaceRole::Card));
    }

    #[test]
    fn serde_config_defaults_roundtrip_and_tolerates_unknown() {
        let d = LiquidGlassConfig::default();
        assert_eq!(d.mode, LiquidGlassMode::Classic, "alpha 阶段默认经典");
        assert_eq!(d.recipe_version, RECIPE_VERSION);
        assert_eq!(d.intensity, 1.0);
        assert_eq!(d.enabled_roles, SurfaceRole::ALL.to_vec());
        assert_eq!(d.effective_mode(), LiquidGlassMode::Classic);
        assert!(!d.role_enabled(SurfaceRole::Card));
        // 空表（旧配置缺节语义）→ 默认
        let empty: LiquidGlassConfig = toml::from_str("").unwrap();
        assert_eq!(empty, d);
        // 未知字段容忍
        let extra: LiquidGlassConfig = toml::from_str("mode = \"auto\"\nunknown_future_key = 7\n").unwrap();
        assert_eq!(extra.mode, LiquidGlassMode::Auto);
        assert_eq!(extra.recipe_version, RECIPE_VERSION);
        // 往返
        let cfg = LiquidGlassConfig {
            mode: LiquidGlassMode::Auto,
            recipe_version: RECIPE_VERSION,
            intensity: 1.15,
            enabled_roles: vec![SurfaceRole::Dock, SurfaceRole::Card],
        };
        let text = toml::to_string(&cfg).unwrap();
        assert!(text.contains("mode = \"auto\""));
        let back: LiquidGlassConfig = toml::from_str(&text).unwrap();
        assert_eq!(back, cfg);
        assert!(back.role_enabled(SurfaceRole::Dock));
        assert!(!back.role_enabled(SurfaceRole::Panel));
        // clamp 与 NaN（TOML 无 NaN，构造后直接测 raw 反序列化数值越界）
        let over: LiquidGlassConfig = toml::from_str("mode = \"auto\"\nintensity = 99.0\n").unwrap();
        assert_eq!(over.intensity, INTENSITY_MAX);
        let under: LiquidGlassConfig = toml::from_str("mode = \"auto\"\nintensity = -3.0\n").unwrap();
        assert_eq!(under.intensity, INTENSITY_MIN);
        let nan_cfg = LiquidGlassConfig { intensity: f32::NAN, ..LiquidGlassConfig::default() };
        assert_eq!(nan_cfg.safe_intensity(), 1.0);
        // 未知配方版本 → 生效经典（安全回退）
        let future: LiquidGlassConfig = toml::from_str("mode = \"auto\"\nrecipe_version = 99\n").unwrap();
        assert_eq!(future.effective_mode(), LiquidGlassMode::Classic);
        assert!(!future.role_enabled(SurfaceRole::Dock));
        assert_eq!(future.recipe_for(SurfaceRole::Dock), apply_intensity(&recipe(SurfaceRole::Dock, MaterialMode::Clear, default_policy(SurfaceRole::Dock), QualityTier::Balanced), 1.0));
        // 序列化字段名
        for s in ["mode", "recipe_version", "intensity", "enabled_roles"] {
            assert!(text.contains(s));
        }
        // 旧 GlassProfile 文本不受影响（同名模块共存）
        let gp: crate::glass::GlassProfile = toml::from_str("thickness = 30\nblur = 30").unwrap();
        assert_eq!(gp, crate::glass::GlassProfile::default());
    }

    #[test]
    fn evaluate_pixel_is_deterministic_and_bounded() {
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 270.0, 224.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
        let s = solid([0.35, 0.52, 0.28]);
        let a = evaluate_pixel(&u, [135.0, 112.0], &s);
        let b = evaluate_pixel(&u, [135.0, 112.0], &s);
        assert_eq!(a, b, "确定性：同输入逐位一致");
        assert!(a.iter().all(|v| v.is_finite()));
        for y in 0..3 {
            for x in 0..3 {
                let p = evaluate_pixel(&u, [x as f32 + 0.5, y as f32 + 0.5], &s);
                assert!(p.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            }
        }
        assert_eq!(evaluate_pixel(&u, [0.5, 0.5], &s), [0.0, 0.0, 0.0, 0.0], "圆角外透明");
        assert_eq!(evaluate_pixel(&u, [-5.0, 10.0], &s), [0.0, 0.0, 0.0, 0.0], "表面外透明");
        let center = evaluate_pixel(&u, [135.0, 112.0], &s);
        assert!(close(center[3], 1.0, 1e-6));
        assert!(center[0] <= center[3] && center[1] <= center[3] && center[2] <= center[3] + 1e-6, "预乘 alpha 约束");
    }

    #[test]
    fn edge_aa_is_one_pixel_and_premultiplied() {
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 270.0, 224.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
        let s = solid([0.3, 0.6, 0.2]);
        // 上边缘 y=0 是轮廓：像素中心 y=0.5 时 sd≈-0.5 → alpha≈1；y=0.5处已完全在内。
        let inside = evaluate_pixel(&u, [135.0, 0.5], &s);
        assert!(inside[3] > 0.99, "第一行像素中心在轮廓内 0.5px 应为全覆盖: {}", inside[3]);
        let outside = evaluate_pixel(&u, [135.0, -0.5], &s);
        assert_eq!(outside[3], 0.0);
        // sd = 0 处 alpha = 0.5；中心颜色预乘 = rgb*0.5
        let u_edge = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
        let px_edge = [u_edge.g1[0], 0.0]; // 上边缘中点 sd=0
        let edge = evaluate_pixel(&u_edge, px_edge, &s);
        assert!(close(edge[3], 0.5, 1e-4));
        for c in 0..3 {
            assert!(close(edge[c], edge[c] / edge[3] * edge[3], 1e-5));
        }
    }

    #[test]
    fn green_blue_warm_and_gray_inherit_environment_not_fixed_olive() {
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::IconFirst, 270.0, 224.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::IconFirst, 1.0);
        let center_px = [135.0, 112.0];
        let out = |c: [f32; 3]| evaluate_pixel(&u, center_px, &solid(c))[..3].to_vec();
        let green = out([0.22, 0.52, 0.16]);
        let blue = out([0.18, 0.36, 0.72]);
        let warm = out([0.82, 0.48, 0.38]);
        let gray = out([0.50, 0.50, 0.50]);
        // 继承背景色相：绿底仍 G 最大且 R 明显高于 B 或至少接近（偏橄榄/灰绿，而非蓝）
        assert!(green[1] > green[0] && green[1] > green[2]);
        // 冷底仍以蓝为主
        assert!(blue[2] > blue[0] && blue[2] > blue[1]);
        // 暖底以红为主，且暖底/冷底/绿底不是同一颜色
        assert!(warm[0] > warm[2]);
        assert!((green[1] - blue[1]).abs() > 0.05 || (blue[2] - green[2]).abs() > 0.08, "不同背景必须产生不同玻璃色");
        // 纯灰底不凭空产生高彩度（无假色相）：r≈g≈b
        let spread = gray.iter().cloned().fold(f32::MIN, f32::max) - gray.iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread < 0.10, "中性灰底不应被染成明显彩色: {gray:?}");
        // 饱和度增益：绿底输出比输入的（按亮度归一后的）彩度更高或相当
        let chroma = |c: &[f32]| c.iter().cloned().fold(f32::MIN, f32::max) - c.iter().cloned().fold(f32::MAX, f32::min);
        assert!(chroma(&green) >= chroma(&[0.22f32, 0.52, 0.16]) * 0.85, "颜色应鲜活而非灰板: {green:?}");
    }

    #[test]
    fn text_first_luma_guard_holds_on_bright_and_colorful_backgrounds() {
        // 线性光输出亮度 L 与纯白正文（L=1.0）对比 ≥4.5:1 → L ≤ 0.18333。
        let assert_white_text_readable = |label: &str, out: [f32; 4]| {
            assert!(close(out[3], 1.0, 1e-6), "{label}: 内部点应全覆盖 alpha={}", out[3]);
            let l = relative_luminance([out[0], out[1], out[2]]);
            let contrast = (1.0 + 0.05) / (l + 0.05);
            assert!(
                contrast >= 4.5,
                "{label}: 输出相对亮度 {l}（白字对比 {contrast:.2}:1）低于 4.5:1"
            );
        };
        for role in [SurfaceRole::Card, SurfaceRole::Panel, SurfaceRole::Menu] {
            let r = recipe(role, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
            let f = frame_for(role, MaterialMode::Clear, SurfacePolicy::TextFirst, 300.0, 240.0, 1.0);
            let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
            for bg in [
                [0.98f32, 0.98, 0.98],
                [0.95, 0.85, 0.25],
                [0.2, 0.9, 0.25],
                [0.15, 0.4, 0.95],
                [0.95, 0.35, 0.3],
            ] {
                // 取内部远离高光水线的点（中心略偏内）避免水线叠加
                let out = evaluate_pixel(&u, [150.0, 130.0], &solid(bg));
                assert_white_text_readable(&format!("{role:?} Clear {bg:?}"), out);
            }
            // Deep 同样守门且比 Clear 更暗
            let rd = recipe(role, MaterialMode::Deep, SurfacePolicy::TextFirst, QualityTier::Balanced);
            let ud = ShaderUniforms::from_recipe(&rd, &f, SurfacePolicy::TextFirst, 1.0);
            let deep_out = evaluate_pixel(&ud, [150.0, 130.0], &solid([0.98, 0.98, 0.98]));
            let clear_out = evaluate_pixel(&u, [150.0, 130.0], &solid([0.98, 0.98, 0.98]));
            assert_white_text_readable(&format!("{role:?} Deep"), deep_out);
            let deep_l = relative_luminance([deep_out[0], deep_out[1], deep_out[2]]);
            let clear_l = relative_luminance([clear_out[0], clear_out[1], clear_out[2]]);
            assert!(deep_l <= clear_l + 1e-4, "{role:?} Deep 应不比 Clear 亮: {deep_l} vs {clear_l}");
        }
        // Gate 4：九类桌面卡（含 Dense/Compact 密度分档）在清透/深色两档都守白字护栏；
        // Dense 的护栏更严，Compact 不放松护栏。
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 270.0, 224.0, 1.0);
        for kind in crate::config::MANAGED_CARD_KINDS {
            for mode in [MaterialMode::Clear, MaterialMode::Deep] {
                let r = recipe_for_card(kind, mode, SurfacePolicy::TextFirst, QualityTier::Balanced);
                let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
                for bg in [
                    [0.98f32, 0.98, 0.98],
                    [0.95, 0.85, 0.25],
                    [0.2, 0.9, 0.25],
                    [0.15, 0.4, 0.95],
                    [0.95, 0.35, 0.3],
                ] {
                    let out = evaluate_pixel(&u, [135.0, 112.0], &solid(bg));
                    assert_white_text_readable(&format!("{kind:?}/{mode:?} {bg:?}"), out);
                }
            }
        }
    }

    #[test]
    fn dark_background_keeps_depth() {
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, 300.0, 240.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
        let dark = evaluate_pixel(&u, [150.0, 130.0], &solid([0.02, 0.025, 0.03]));
        let l = relative_luminance([dark[0], dark[1], dark[2]]);
        assert!(l < 0.03, "暗背景保持深度而不是被抬成灰板: {dark:?} L={l}");
        assert!(dark[2] >= dark[0] - 0.02, "暗底轻微冷调");
        // 深色档比清透档更暗
        let rd = recipe(SurfaceRole::Card, MaterialMode::Deep, SurfacePolicy::TextFirst, QualityTier::Balanced);
        let ud = ShaderUniforms::from_recipe(&rd, &f, SurfacePolicy::TextFirst, 1.0);
        let deep = evaluate_pixel(&ud, [150.0, 130.0], &solid([0.5, 0.5, 0.5]));
        let clear = evaluate_pixel(&u, [150.0, 130.0], &solid([0.5, 0.5, 0.5]));
        assert!(relative_luminance([deep[0], deep[1], deep[2]]) < relative_luminance([clear[0], clear[1], clear[2]]));
    }

    #[test]
    fn dispersion_only_in_meniscus_band_and_zero_on_solid() {
        let r = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 420.0, 72.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::IconFirst, 1.0);
        // 中心：RGB split 权重 band=0 → 三个通道采样坐标一致 → 纯色输出完全相等（无假彩边）
        let solid_center = evaluate_pixel(&u, [210.0, 36.0], &solid([0.4, 0.5, 0.6]));
        let gray = evaluate_pixel(&u, [210.0, 36.0], &solid([0.5, 0.5, 0.5]));
        let spread = gray[..3].iter().cloned().fold(f32::MIN, f32::max) - gray[..3].iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread < 0.06, "中心/纯色不应出现彩虹描边: {solid_center:?} {gray:?}");
        // 液唇带内（轮廓内 1px）：同样纯灰底，RGB split 也只会采样同一灰色 → 不凭空上色
        let edge_gray = evaluate_pixel(&u, [420.0 - 1.0, 36.0], &solid([0.5, 0.5, 0.5]));
        assert!(edge_gray[..3].iter().cloned().fold(f32::MIN, f32::max) - edge_gray[..3].iter().cloned().fold(f32::MAX, f32::min) < 0.12);
        // 高对比竖纹：无障碍处 dome 向内采样，阶跃边界在输出上向内移动（可测位移）
        // 捕获原点 (400,300)；阶跃边界放在捕获坐标 400+383.5 处。
        let threshold = 400.0 + 383.5;
        let step = |coord: [f32; 2], _layer: SampleLayer| -> [f32; 3] {
            if coord[0] >= threshold { [0.95, 0.95, 0.95] } else { [0.05, 0.05, 0.05] }
        };
        // 该点距右缘 36.5px（> 液唇带 26px，band=0）：不位移时应采到白，位移后被拉回边界左侧（暗）。
        let before = evaluate_pixel(&u, [383.5, 36.0], &step);
        assert!(before[0] < 0.5, "dome 应把背景向内拉：{before:?}");
        // 离边界更远处应仍采到白（亮底经护栏压暗后仍明显高于暗侧）
        let after = evaluate_pixel(&u, [405.0, 36.0], &step);
        assert!(after[0] > before[0] + 0.2, "更内侧应更亮: before={before:?} after={after:?}");
    }

    #[test]
    fn clarity_split_uses_light_plus_rim_clarity_at_edge_and_heavy_plus_body_clarity_inside() {
        // L4 直接断言：band=0 取 body clarity + heavy；band=1 取 rim_clarity + light
        let (bc, rc) = (0.12f32, 0.58f32);
        let deep = refractive_sample_linear(1.0, 0.1, 0.4, bc, rc, 0.0);
        assert!(close(deep, 0.1 + (1.0 - 0.1) * bc, 1e-6));
        let rim = refractive_sample_linear(1.0, 0.1, 0.4, bc, rc, 1.0);
        assert!(close(rim, 0.4 + (1.0 - 0.4) * rc, 1e-6));
        assert!(rim > deep + 0.4, "边缘清晰度显著高于体部");
        assert!(close(refractive_sample_linear(1.0, 0.1, 0.4, bc, rc, 0.5), 0.5 * (deep + rim), 1e-6));

        // 隔离 L4：关闭高光/护栏/体色/内阴影，只观察清晰度分层
        let mut r = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        r.sheen = 0.0;
        r.bevel_alpha = 0.0;
        r.glow = 0.0;
        r.specular = 0.0;
        r.guard_strength = 0.0;
        r.inner_shadow = 0.0;
        r.brightness = 0.0;
        r.absorption = 0.0;
        r.saturation = 1.0;
        r.scatter = 0.0;
        let f = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 420.0, 72.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::IconFirst, 1.0);
        let mk = |sharp: [f32; 3], heavy: [f32; 3], light: [f32; 3]| {
            move |_c: [f32; 2], layer: SampleLayer| match layer {
                SampleLayer::Sharp => sharp,
                SampleLayer::HeavyFrost => heavy,
                SampleLayer::LightFrost => light,
            }
        };
        let sharp = [0.2, 0.2, 0.2];
        let heavy_a = [0.05, 0.05, 0.05];
        let heavy_b = [0.55, 0.55, 0.55];
        let light_a = [0.05, 0.05, 0.05];
        let light_b = [0.55, 0.55, 0.55];
        let center = [210.0, 36.0];
        let rim_px = [210.0, 0.5]; // 上边缘第一行像素中心，band≈0.9996
        // band=0：换 heavy 影响输出，换 light 不影响
        let c_h0 = evaluate_pixel(&u, center, &mk(sharp, heavy_a, light_a));
        let c_h1 = evaluate_pixel(&u, center, &mk(sharp, heavy_b, light_a));
        let c_l1 = evaluate_pixel(&u, center, &mk(sharp, heavy_a, light_b));
        assert!((c_h1[0] - c_h0[0]).abs() > 0.01, "体部应使用 heavy: {c_h0:?} vs {c_h1:?}");
        assert!((c_l1[0] - c_h0[0]).abs() < 1e-6, "体部不应受 light 影响: {c_h0:?} vs {c_l1:?}");
        // band≈1：换 light 影响输出，换 heavy 影响被 band 残量压到极小
        let r_l0 = evaluate_pixel(&u, rim_px, &mk(sharp, heavy_a, light_a));
        let r_l1 = evaluate_pixel(&u, rim_px, &mk(sharp, heavy_a, light_b));
        let r_h1 = evaluate_pixel(&u, rim_px, &mk(sharp, heavy_b, light_a));
        let light_effect = (r_l1[0] - r_l0[0]).abs();
        let heavy_effect = (r_h1[0] - r_l0[0]).abs();
        assert!(light_effect > 0.01, "液唇带应使用 light: {r_l0:?} vs {r_l1:?}");
        assert!(heavy_effect < 0.002 && heavy_effect < light_effect * 0.1, "液唇带应主要由 light+rim_clarity 决定: {r_l0:?} vs {r_h1:?}");
    }

    #[test]
    fn chromatic_dispersion_is_visible_on_high_contrast_background() {
        let r = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 420.0, 72.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::IconFirst, 1.0);
        // 高对比竖条纹：捕获坐标 x 按 6px 周期黑白交替（原点 400）
        let stripe_sample = |coord: [f32; 2], layer: SampleLayer| -> [f32; 3] {
            let x = (coord[0] - 400.0).floor() as i32;
            let on = ((x / 6) & 1) == 0;
            match layer {
                SampleLayer::Sharp => {
                    if on { [0.97, 0.97, 0.97] } else { [0.03, 0.03, 0.03] }
                }
                SampleLayer::HeavyFrost => {
                    if on { [0.85, 0.85, 0.85] } else { [0.1, 0.1, 0.1] }
                }
                SampleLayer::LightFrost => {
                    if on { [0.9, 0.9, 0.9] } else { [0.06, 0.06, 0.06] }
                }
            }
        };
        // 在右缘与液唇带扫描：默认色散应相对无支配色散产生可见的 R/B 分离（强对比背景）
        let mut max_effect = 0.0f32;
        let mut r_no_disp = r;
        r_no_disp.dispersion = 0.0;
        let u_no = ShaderUniforms::from_recipe(&r_no_disp, &f, SurfacePolicy::IconFirst, 1.0);
        for yi in 0..72 {
            for xi in 380..420 {
                let px = [xi as f32 + 0.5, yi as f32 + 0.5];
                let with = evaluate_pixel(&u, px, &stripe_sample);
                let without = evaluate_pixel(&u_no, px, &stripe_sample);
                let sep_with = (with[0] - with[2]).abs();
                let sep_without = (without[0] - without[2]).abs();
                max_effect = max_effect.max((sep_with - sep_without).abs());
            }
        }
        assert!(max_effect > 0.02, "强对比背景上应出现可见色边，实测 R/B 分离增量 {max_effect}");
        // 纯色背景：有色散与无色散输出逐位一致（位移坐标不同不会凭空上色）
        let gray = solid([0.5, 0.5, 0.5]);
        for px in [[210.0, 36.0], [210.0, 0.5], [419.5, 36.0]] {
            let with = evaluate_pixel(&u, px, &gray);
            let without = evaluate_pixel(&u_no, px, &gray);
            for c in 0..4 {
                assert!(close(with[c], without[c], 1e-5), "纯色不应因色散变化: {with:?} vs {without:?}");
            }
            // 色散只采样同一灰色，R/G/B 差异只来自高光色（极小）
            let spread = (with[0] - with[2]).abs();
            assert!(spread < 0.02, "纯色不应产生明显色边 (px={px:?}): {with:?}");
        }
    }

    #[test]
    fn linear_body_tone_guard_and_brightness_are_monotonic_and_hue_preserving() {
        let seen = [0.20f32, 0.05, 0.10]; // 线性光
        let lo = body_tone_linear(seen, 0.1, MIN_SATURATION, 0.05);
        let hi = body_tone_linear(seen, 0.1, MAX_SATURATION, 0.05);
        let chroma = |c: [f32; 3]| c.iter().cloned().fold(f32::MIN, f32::max) - c.iter().cloned().fold(f32::MAX, f32::min);
        assert!(chroma(hi) >= chroma(lo) - 1e-5, "线性饱和度增益应单调提高彩度");
        assert!(hi[0] > hi[1] && hi[0] > hi[2], "保持色相：红仍最大");
        // L7 护栏：线性域等比压暗，亮度不超过上限且保持色相比例
        let tinted = body_tone_linear([0.9, 0.6, 0.4], 0.0, 1.0, 0.0);
        let guarded = luma_guard_linear(tinted, 0.15, 1.0);
        let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        assert!(luma(guarded) <= 0.15 + 1e-5);
        assert!(close(guarded[0] / guarded[1], tinted[0] / tinted[1], 1e-4), "护栏保持色相比例");
        let partial = luma_guard_linear(tinted, 0.15, 0.5);
        assert!(luma(partial) > luma(guarded) && luma(partial) < luma(tinted));
        // 亮度（编码域）：同一中暗底的输出亮度随 brightness 单调
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::Balanced);
        let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::IconFirst, 270.0, 224.0, 1.0);
        let mut bright = r;
        bright.brightness = MAX_BRIGHTNESS;
        let mut dark = r;
        dark.brightness = MIN_BRIGHTNESS;
        let ub = ShaderUniforms::from_recipe(&bright, &f, SurfacePolicy::IconFirst, 1.0);
        let ud = ShaderUniforms::from_recipe(&dark, &f, SurfacePolicy::IconFirst, 1.0);
        let s = solid([0.35, 0.3, 0.28]);
        let lb = relative_luminance(evaluate_pixel(&ub, [135.0, 112.0], &s)[..3].try_into().unwrap());
        let ld = relative_luminance(evaluate_pixel(&ud, [135.0, 112.0], &s)[..3].try_into().unwrap());
        assert!(lb > ld, "brightness 增大应提高输出亮度: {lb} vs {ld}");
    }

    #[test]
    fn highlights_respond_to_light_pointer_hover_and_press() {
        let r = recipe(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, QualityTier::High);
        let mut f = frame_for(SurfaceRole::Dock, MaterialMode::Clear, SurfacePolicy::IconFirst, 420.0, 72.0, 1.0);
        let s = solid([0.18, 0.22, 0.20]);
        let edge_px = [411.0, 36.0]; // 右缘内侧 2px
        let center_px = [210.0, 36.0];
        let sample = |f: &SurfaceFrame, px: [f32; 2]| -> [f32; 4] {
            let u = ShaderUniforms::from_recipe(&r, f, SurfacePolicy::IconFirst, 1.0);
            evaluate_pixel(&u, px, &s)
        };
        // 主光改方向：右缘在左上方主光下背光（facing<0），改到右侧光源应更亮
        let default_r = sample(&f, edge_px);
        f.light_dir = [1.0, 0.0];
        let lit_r = sample(&f, edge_px);
        assert!(lit_r[0] + lit_r[1] + lit_r[2] > default_r[0] + default_r[1] + default_r[2] + 0.005, "迎光边应更亮");
        // 指针光斑：指针放在中心 → 中心比无指针亮；边缘水线也随 press/hover 增亮
        f.light_dir = DEFAULT_LIGHT_DIR;
        let base_center = sample(&f, center_px);
        f.pointer_px = center_px;
        f.pointer_on = 1.0;
        let ptr_center = sample(&f, center_px);
        assert!(ptr_center[0] > base_center[0] + 0.005, "指针湿光应提亮所在处: {:?} vs {:?}", ptr_center, base_center);
        // 指针光斑只局部：远离指针的边缘不应比静止时更亮太多
        let far_with_ptr = sample(&f, [20.0, 36.0]);
        f.pointer_on = 0.0;
        let far_no_ptr = sample(&f, [20.0, 36.0]);
        assert!((far_with_ptr[0] - far_no_ptr[0]).abs() < 0.02);
        // press/hover 只放大高光，不改几何/文字层
        f.pointer_on = 0.0;
        let still = sample(&f, edge_px);
        f.press = 1.0;
        f.hover = 1.0;
        let pressed = sample(&f, edge_px);
        assert!(pressed[0] + pressed[1] + pressed[2] >= still[0] + still[1] + still[2] - 1e-4);
        for v in pressed {
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
        }
        // 高光不超过 highlight_max（headroom）：在极限参数+高亮底上仍 ≤ clamp
        let bright = solid([0.95, 0.95, 0.95]);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::IconFirst, 1.0);
        let out = evaluate_pixel(&u, edge_px, &bright);
        assert!(out.iter().all(|v| *v <= 1.0 + 1e-6));
    }

    #[test]
    fn blur_sigma_and_scale_preserve_visual_size() {
        // 同一 DIP 表面在 DPR 1 / 1.25 / 1.5 / 1.75 / 2：λ=σ_px/size_px 恒定 → 位移/宽度/u 同构
        let r = recipe(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, QualityTier::Balanced);
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let w = 270.0 * scale;
            let h = 224.0 * scale;
            let f = frame_for(SurfaceRole::Card, MaterialMode::Clear, SurfacePolicy::TextFirst, w, h, scale);
            let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 1.0);
            // bend/width/sheen/bevel/glow 半径与 scale 成正比；无量纲项不变
            assert!(close(u.g3[0] / scale, r.meniscus_bend_dip, 1e-4));
            assert!(close(u.g3[1] / scale, r.meniscus_width_dip, 1e-4));
            assert!(close(u.g5[3] / scale, r.sheen_width_dip, 1e-4));
            assert!(close(u.g6[2] / scale, r.bevel_width_dip, 1e-4));
            assert!(close(u.g7[1] / scale, 0.55 * 112.0, 1e-3));
            assert_eq!(u.g2[2], r.curvature);
            // 相对位置的椭圆 dome 位移与 scale 无关（dip → px 一致缩放）
            let rel = [0.8 * 135.0 * scale, 0.3 * 112.0 * scale];
            let half = [135.0 * scale, 112.0 * scale];
            let d = lens_body_displacement(rel, half, u.g2[3]);
            let peak_dip = r.dome_depth * r.curvature * 112.0;
            let d0 = lens_body_displacement([0.8 * 135.0, 0.3 * 112.0], [135.0, 112.0], peak_dip);
            assert!(close(d[0] / scale, d0[0], 1e-3));
            assert!(close(d[1] / scale, d0[1], 1e-3));
            // 新 uniform 槽位同样按 scale 换算/保持无量纲
            assert!(close(u.g10[2], r.rim_clarity, 1e-6));
            assert!(close(u.g10[3], r.inner_shadow, 1e-6));
            assert!(close(u.g11[2] / scale, r.inner_shadow_width_dip, 1e-4));
        }
        // 视觉 σ 一致：σ_px = σ_dip × scale（重霜与轻霜同口径）
        assert_eq!(r.frost_sigma_dip * 1.5, 14.25);
        assert!((r.edge_frost_sigma_dip * 1.5 - 2.4).abs() < 1e-4);
    }

    #[test]
    fn evaluate_surface_matches_per_pixel_and_handles_odd_sizes() {
        let r = recipe(SurfaceRole::Menu, MaterialMode::Deep, SurfacePolicy::TextFirst, QualityTier::Low);
        let f = frame_for(SurfaceRole::Menu, MaterialMode::Deep, SurfacePolicy::TextFirst, 63.0, 47.0, 1.0);
        let u = ShaderUniforms::from_recipe(&r, &f, SurfacePolicy::TextFirst, 0.9);
        let s = solid([0.4, 0.45, 0.5]);
        let surf = evaluate_surface(&u, 63, 47, &s);
        assert_eq!(surf.len(), 63 * 47);
        let p = evaluate_pixel(&u, [10.5, 20.5], &s);
        assert_eq!(surf[20 * 63 + 10], p);
        assert!(surf.iter().all(|v| v.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c))));
    }
}
