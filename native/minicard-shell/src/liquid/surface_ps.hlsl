// Mini Card 液态玻璃 · 表面着色器（Gate 2 起的生产 HLSL，独立实现）
// 与 minicard-core::liquid_glass::evaluate_pixel 逐行对应；常量缓冲布局见 ShaderUniforms 文档。
// 颜色在 sRGB 编码空间混合/采样/加高光；仅在相对亮度护栏里线性化后等比压暗。
// 输出预乘 RGBA：默认 RGBA 顺序（R8G8B8A8_UNORM 目标）；定义 LIQUID_OUTPUT_BGRA 时输出 BGRA 顺序。

cbuffer LiquidParams : register(b0)
{
    float4 g0;   // size.x, size.y, radius_px, aa_px
    float4 g1;   // half.x, half.y, capture_origin.x, capture_origin.y
    float4 g2;   // capture_w, capture_h, curvature, dome_peak_px
    float4 g3;   // bend_px, bend_width_px, dispersion, clarity
    float4 g4;   // absorption, saturation, brightness, scatter
    float4 g5;   // luma_guard, guard_strength, sheen, sheen_width_px
    float4 g6;   // sheen_falloff, bevel_alpha, bevel_width_px, glow
    float4 g7;   // glow_falloff, glow_radius_px, highlight_max, texture_scale
    float4 g8;   // light_dir.x, light_dir.y, pointer_px.x, pointer_px.y
    float4 g9;   // pointer_on, hover, press, effective_intensity
    float4 g10;  // text_first, specular, tier_low, reserved
    float4 g11;  // active_center_px.x, active_center_px.y, reserved, reserved
};

Texture2D<float4> SharpTex : register(t0); // 捕获原图（sRGB/BGRA8 或 RGBA8；SRV 读出 RGBA 顺序）
Texture2D<float4> FrostTex : register(t1); // 霜化纹理（float；与 SharpTex 同尺寸/同坐标系）
SamplerState LinClamp : register(s0);      // D3D11_FILTER_MIN_MAG_MIP_LINEAR + CLAMP

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

static const float3 W_ENC = float3(0.2126, 0.7152, 0.0722);

float s2l(float v)
{
    v = saturate(v);
    return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4);
}

float l2s(float v)
{
    v = saturate(v);
    return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

// 圆角矩形 SDF（相对中心的坐标；内部为负）
float sd_round_box(float2 rel, float2 half_size, float r)
{
    float2 q = abs(rel) - (half_size - r);
    return length(max(q, float2(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// 圆角矩形轮廓向外单位法线（与 CPU sd_round_box_outward 一致）
float2 sd_outward(float2 rel, float2 half_size, float r)
{
    float2 q = abs(rel) - (half_size - r);
    float2 s = float2(rel.x < 0.0 ? -1.0 : 1.0, rel.y < 0.0 ? -1.0 : 1.0);
    if (q.x > 0.0 || q.y > 0.0)
    {
        float2 n = normalize(max(q, float2(0.0, 0.0)));
        return n * s;
    }
    else if (q.x > q.y)
    {
        return float2(s.x, 0.0);
    }
    else if (q.y > q.x)
    {
        return float2(0.0, s.y);
    }
    return float2(0.0, 0.0);
}

float smooth01(float lo, float hi, float x)
{
    float t = saturate((x - lo) / (hi - lo));
    return t * t * (3.0 - 2.0 * t);
}

float4 main(VSOut input) : SV_Target
{
    float2 px = input.pos.xy; // 输出像素中心 (ix+0.5, iy+0.5)
    float2 half_size = g1.xy;        // 活动矩形半宽高（整纹理时 = size/2）
    float2 center = g11.xy;          // 活动矩形中心（纹理局部 px；整纹理时 = half_size）
    float2 rel = px - center;
    float radius_px = g0.z;
    float aa_px = max(g0.w, 1e-3);
    float sd = sd_round_box(rel, half_size, radius_px);
    float alpha = saturate(0.5 - sd / aa_px);
    if (alpha <= 0.0)
    {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float d_in = max(-sd, 0.0);

    // ── 球冠 dome（向内采样 = 中心放大；边缘归一化梯度）──
    float a = max(min(half_size.x, half_size.y), 1e-3);
    float len = length(rel);
    float rho = clamp(len / a, 0.0, 1.0);
    float c = clamp(g2.z, 0.05, 0.45);
    float rn = (1.0 + c * c) / (2.0 * c);
    float g = rho / sqrt(max(rn * rn - rho * rho, 1e-4)) * sqrt(max(rn * rn - 1.0, 1e-4));
    float ghat = clamp(g, 0.0, 1.0);
    float2 dir = len > 1e-8 ? rel / len : float2(0.0, 0.0);
    float2 dome = -dir * (g2.w * ghat);

    // ── 边缘 meniscus（同一连续位移场里的向内采样/压缩项）──
    float bend_w = max(g3.y, 1e-3);
    float t = clamp(1.0 - d_in / bend_w, 0.0, 1.0);
    float band = t * t * (3.0 - 2.0 * t);
    float2 n_out = sd_outward(rel, half_size, radius_px);
    float2 inward = -n_out;
    float2 disp = dome + inward * (g3.x * band);
    float dispersion = g3.z;
    float clarity = g3.w;

    // ── 折射采样（R/G/B 坐标只在液唇带内分离；带外三通道同坐标）──
    float2 base = g1.zw + px;
    float2 coord_r = base + disp * (1.0 - dispersion * band);
    float2 coord_g = base + disp;
    float2 coord_b = base + disp * (1.0 + dispersion * band);
    float2 cap = max(g2.xy, float2(1.0, 1.0));
    float3 s_r = SharpTex.SampleLevel(LinClamp, coord_r / cap, 0).rgb;
    float3 f_r = FrostTex.SampleLevel(LinClamp, coord_r / cap, 0).rgb;
    float3 s_g = SharpTex.SampleLevel(LinClamp, coord_g / cap, 0).rgb;
    float3 f_g = FrostTex.SampleLevel(LinClamp, coord_g / cap, 0).rgb;
    float3 s_b = SharpTex.SampleLevel(LinClamp, coord_b / cap, 0).rgb;
    float3 f_b = FrostTex.SampleLevel(LinClamp, coord_b / cap, 0).rgb;
    float3 seen;
    seen.r = saturate(saturate(s_r.r) * clarity + saturate(f_r.r) * (1.0 - clarity));
    seen.g = saturate(saturate(s_g.g) * clarity + saturate(f_g.g) * (1.0 - clarity));
    seen.b = saturate(saturate(s_b.b) * clarity + saturate(f_b.b) * (1.0 - clarity));

    // ── 环境继承：饱和度增益 → 吸收压暗 → 中性霜体散射 → 可读性亮度护栏 ──
    float y_enc = dot(seen, W_ENC);
    float3 vivid = clamp(y_enc + (seen - y_enc) * g4.y, 0.0, 1.0);
    float3 lit = vivid * (1.0 - g4.x * 0.55);
    float temp = smooth01(0.18, 0.75, y_enc);
    float3 scatter_col = float3(0.58 + 0.15 * temp, 0.62 + 0.10 * temp, 0.68 + 0.01 * temp);
    float milk = clamp(g4.w * smooth01(0.06, 0.40, y_enc), 0.0, 0.6);
    float3 tinted = clamp(lit + (scatter_col - lit) * milk + g4.z, 0.0, 1.0);
    float3 lin = float3(s2l(tinted.r), s2l(tinted.g), s2l(tinted.b));
    float luma = dot(lin, W_ENC);
    float k = min(1.0, g5.x / max(luma, 1e-5));
    float3 guarded = float3(l2s(lin.r * k), l2s(lin.g * k), l2s(lin.b * k));
    float3 base_col = tinted + (guarded - tinted) * g5.y;

    // ── 高光 / 水线 / 内倒角 / 指针湿润光斑 ──
    float sheen = g5.z;
    float sheen_width = max(g5.w, 1e-3);
    float sheen_falloff = max(g6.x, 1.0);
    float bevel_alpha = g6.y;
    float bevel_width = max(g6.z, 1e-3);
    float glow = g6.w;
    float glow_falloff = max(g7.x, 0.1);
    float glow_radius = max(g7.y, 1e-3);
    float highlight_max = g7.z;
    float2 light = g8.xy;
    float2 ptr = g8.zw;
    float pointer_on = g9.x;
    float hover = g9.y;
    float press = g9.z;
    float facing = clamp(dot(-inward, light), -1.0, 1.0);
    float dir_mod = 0.55 + 0.45 * facing;
    float boost = 1.0 + 0.30 * press + 0.12 * hover;
    float rim = sheen * exp(-pow(d_in / sheen_width, sheen_falloff)) * dir_mod * boost;
    float bevel = bevel_alpha * exp(-pow(d_in / bevel_width, 1.4))
        * (0.35 + 0.65 * clamp(facing, 0.0, 1.0)) * boost;
    float2 pd = px - ptr;
    float pd2 = pd.x * pd.x + pd.y * pd.y;
    float ptr_glow = glow * pointer_on
        * exp(-(pd2 / (glow_radius * glow_radius)) * glow_falloff * 2.0) * boost;
    float spec_r = glow_radius * 0.42;
    float specular = max(g10.y, 0.0);
    float spec_term = specular * pointer_on * exp(-pd2 / max(spec_r * spec_r, 1e-6)) * boost;
    float hi_temp = smooth01(0.10, 0.70, y_enc);
    float3 hi_col = lerp(float3(0.86, 0.93, 1.0), float3(1.0, 0.985, 0.96), hi_temp);
    float hi_amount = rim + bevel + ptr_glow + spec_term;
    float3 out_col = clamp(base_col + clamp(hi_col * hi_amount, 0.0, highlight_max), 0.0, 1.0);

#ifdef LIQUID_OUTPUT_BGRA
    return float4(out_col.b * alpha, out_col.g * alpha, out_col.r * alpha, alpha);
#else
    return float4(out_col.r * alpha, out_col.g * alpha, out_col.b * alpha, alpha);
#endif
}
