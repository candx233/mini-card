// Mini Card 液态玻璃 · 表面着色器（L3–L7 分层生产 HLSL，独立实现）
// 与 minicard-core::liquid_glass::evaluate_pixel 逐行对应；常量缓冲布局见 ShaderUniforms 文档。
// L1/L2 霜化纹理（HeavyFrostTex / LightFrostTex）已是线性光；SharpTex 采样后在此解码。
// L5/L7 体色/护栏/内阴影在线性域完成，l2s 编码后加亮度与 sRGB 域高光。
// 输出预乘 RGBA：默认 RGBA 顺序（R8G8B8A8_UNORM 目标）；定义 LIQUID_OUTPUT_BGRA 时输出 BGRA 顺序。

cbuffer LiquidParams : register(b0)
{
    float4 g0;   // size.x, size.y, radius_px, aa_px
    float4 g1;   // half.x, half.y, capture_origin.x, capture_origin.y
    float4 g2;   // capture_w, capture_h, curvature, dome_peak_px
    float4 g3;   // bend_px, bend_width_px, dispersion, clarity (body)
    float4 g4;   // absorption, saturation, brightness, scatter
    float4 g5;   // luma_guard, guard_strength, sheen, sheen_width_px
    float4 g6;   // sheen_falloff, bevel_alpha, bevel_width_px, glow
    float4 g7;   // glow_falloff, glow_radius_px, highlight_max, texture_scale
    float4 g8;   // light_dir.x, light_dir.y, pointer_px.x, pointer_px.y
    float4 g9;   // pointer_on, hover, press, effective_intensity
    float4 g10;  // text_first, specular, rim_clarity, inner_shadow
    float4 g11;  // active_center_px.x, active_center_px.y, inner_shadow_width_px, reserved
};

Texture2D<float4> SharpTex : register(t0);      // 捕获原图（sRGB/BGRA8 或 RGBA8；SRV 读出 RGBA 顺序）
Texture2D<float4> HeavyFrostTex : register(t1); // 体部重霜（线性光；与 SharpTex 同尺寸/同坐标系）
Texture2D<float4> LightFrostTex : register(t2); // 边缘轻霜（线性光）
SamplerState LinClamp : register(s0);           // D3D11_FILTER_MIN_MAG_MIP_LINEAR + CLAMP

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

static const float3 W_LIN = float3(0.2126, 0.7152, 0.0722);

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

float smooth01(float lo, float hi, float x)
{
    float t = saturate((x - lo) / (hi - lo));
    return t * t * (3.0 - 2.0 * t);
}

float sign_zero(float v)
{
    return v > 0.0 ? 1.0 : (v < 0.0 ? -1.0 : 0.0);
}

// ── L3 透镜几何：椭圆 dome（无 clamp 折痕）+ 平滑 min 液唇（无中轴线跳变）──
float2 lens_body_displacement(float2 rel, float2 half_size, float dome_peak)
{
    float2 h = max(half_size, float2(1e-3, 1e-3));
    float2 r = rel / h;
    float rho = min(length(r), 1.0);
    float w = smooth01(0.0, 1.0, rho);
    float len = length(rel);
    float2 dir = len > 1e-6 ? rel / len : float2(0.0, 0.0);
    return -dir * (dome_peak * w);
}

void meniscus_field(float2 rel, float2 half_size, float bend_w, out float ds, out float band, out float2 n_in)
{
    float sx = half_size.x - abs(rel.x);
    float sy = half_size.y - abs(rel.y);
    float eps = 0.5 * bend_w;
    float diff = sx - sy;
    float sq = max(sqrt(diff * diff + eps * eps), 1e-6);
    ds = 0.5 * (sx + sy - sq);
    float t = clamp(ds / bend_w, 0.0, 1.0);
    band = 1.0 - t * t * (3.0 - 2.0 * t);
    float gx = 0.5 * (-sign_zero(rel.x)) * (1.0 - diff / sq);
    float gy = 0.5 * (-sign_zero(rel.y)) * (1.0 + diff / sq);
    float gl = length(float2(gx, gy));
    n_in = gl > 1e-8 ? float2(gx, gy) / gl : float2(0.0, 0.0);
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

    // ── L3 透镜几何 ──
    float dome_peak = g2.w;
    float bend_px = g3.x;
    float bend_w = max(g3.y, 1e-3);
    float2 body = lens_body_displacement(rel, half_size, dome_peak);
    float ds;
    float band;
    float2 n_in;
    meniscus_field(rel, half_size, bend_w, ds, band, n_in);
    float2 disp = body + n_in * (bend_px * band);
    float dispersion = g3.z;
    float body_clarity = g3.w;
    float rim_clarity = g10.z;
    float inner_shadow = g10.w;
    float inner_shadow_width = g11.z;

    // ── L4 折射采样（线性光）：色散按位移量比例；体部重霜 / 边缘轻霜清晰度分开 ──
    float max_disp = max(bend_px + dome_peak, 1e-3);
    float dw = clamp(length(disp) / max_disp, 0.0, 1.0);
    float cr = 1.0 - dispersion * dw;
    float cb = 1.0 + dispersion * dw;
    float2 base = g1.zw + px;
    float2 coord_r = base + disp * cr;
    float2 coord_g = base + disp;
    float2 coord_b = base + disp * cb;
    float2 cap = max(g2.xy, float2(1.0, 1.0));
    float2 uv_r = coord_r / cap;
    float2 uv_g = coord_g / cap;
    float2 uv_b = coord_b / cap;

    float3 s_r = saturate(SharpTex.SampleLevel(LinClamp, uv_r, 0).rgb);
    float3 h_r = saturate(HeavyFrostTex.SampleLevel(LinClamp, uv_r, 0).rgb);
    float3 l_r = saturate(LightFrostTex.SampleLevel(LinClamp, uv_r, 0).rgb);
    float3 s_g = saturate(SharpTex.SampleLevel(LinClamp, uv_g, 0).rgb);
    float3 h_g = saturate(HeavyFrostTex.SampleLevel(LinClamp, uv_g, 0).rgb);
    float3 l_g = saturate(LightFrostTex.SampleLevel(LinClamp, uv_g, 0).rgb);
    float3 s_b = saturate(SharpTex.SampleLevel(LinClamp, uv_b, 0).rgb);
    float3 h_b = saturate(HeavyFrostTex.SampleLevel(LinClamp, uv_b, 0).rgb);
    float3 l_b = saturate(LightFrostTex.SampleLevel(LinClamp, uv_b, 0).rgb);

    float3 seen;
    {
        float sr = s2l(s_r.r);
        float body_r = h_r.r + (sr - h_r.r) * body_clarity;
        float rim_r = l_r.r + (sr - l_r.r) * rim_clarity;
        seen.r = saturate(body_r + (rim_r - body_r) * band);
    }
    {
        float sg = s2l(s_g.g);
        float body_g = h_g.g + (sg - h_g.g) * body_clarity;
        float rim_g = l_g.g + (sg - l_g.g) * rim_clarity;
        seen.g = saturate(body_g + (rim_g - body_g) * band);
    }
    {
        float sb = s2l(s_b.b);
        float body_b = h_b.b + (sb - h_b.b) * body_clarity;
        float rim_b = l_b.b + (sb - l_b.b) * rim_clarity;
        seen.b = saturate(body_b + (rim_b - body_b) * band);
    }

    // ── L5 体色（线性光）：饱和度 → 吸收 → 中性散射 ──
    float y = dot(seen, W_LIN);
    float y_e = l2s(y);
    float3 vivid = max(y + (seen - y) * g4.y, 0.0);
    float3 lit = vivid * (1.0 - g4.x * 0.55);
    float temp = smooth01(0.18, 0.75, y_e);
    float3 scatter_target_enc = float3(0.58 + 0.15 * temp, 0.62 + 0.10 * temp, 0.68 + 0.01 * temp);
    float3 scatter_lin = float3(s2l(scatter_target_enc.r), s2l(scatter_target_enc.g), s2l(scatter_target_enc.b));
    float milk = clamp(g4.w * smooth01(0.06, 0.40, y_e), 0.0, 0.6);
    float3 tinted = clamp(lit + (scatter_lin - lit) * milk, 0.0, 1.0);

    // ── L7 可读性护栏（线性域整面等比压暗）──
    float luma = dot(tinted, W_LIN);
    float k = min(1.0, g5.x / max(luma, 1e-5));
    float3 guarded = tinted * k;
    float3 base_lin = tinted + (guarded - tinted) * g5.y;

    // ── L5 内阴影/体积（线性域）：背光侧边缘厚度带柔和压暗 ──
    float2 light = g8.xy;
    float2 n_out = -n_in;
    float facing = clamp(dot(n_out, light), -1.0, 1.0);
    float back = smooth01(0.15, 0.95, -facing);
    float sh_t = clamp(ds / max(inner_shadow_width, 1e-3), 0.0, 1.0);
    float sh_band = 1.0 - smooth01(0.0, 1.0, sh_t);
    float shadow = 1.0 - inner_shadow * back * sh_band;
    base_lin *= shadow;

    // ── 输出编码 + 亮度（sRGB 编码域、高光之前）──
    float3 base_enc = clamp(float3(l2s(base_lin.r), l2s(base_lin.g), l2s(base_lin.b)) + g4.z, 0.0, 1.0);

    // ── L6 光与高光（平滑包裹光照；sRGB 域叠加）──
    // 预留扩展点：颗粒/噪声层如后续加入，放在编码输出之后、返回预乘 alpha 之前。
    float sheen = g5.z;
    float sheen_width = max(g5.w, 1e-3);
    float sheen_falloff = max(g6.x, 1.0);
    float bevel_alpha = g6.y;
    float bevel_width = max(g6.z, 1e-3);
    float glow = g6.w;
    float glow_falloff = max(g7.x, 0.1);
    float glow_radius = max(g7.y, 1e-3);
    float highlight_max = g7.z;
    float2 ptr = g8.zw;
    float pointer_on = g9.x;
    float hover = g9.y;
    float press = g9.z;
    float dir_mod = 0.42 + 0.58 * smooth01(-0.9, 0.9, facing);
    float bevel_mod = 0.35 + 0.65 * smooth01(-0.8, 0.9, facing);
    float boost = 1.0 + 0.30 * press + 0.12 * hover;
    float rim = sheen * exp(-pow(d_in / sheen_width, sheen_falloff)) * dir_mod * boost;
    float bevel = bevel_alpha * exp(-pow(d_in / bevel_width, 1.4)) * bevel_mod * boost;
    float2 pd = px - ptr;
    float pd2 = pd.x * pd.x + pd.y * pd.y;
    float ptr_glow = glow * pointer_on
        * exp(-(pd2 / (glow_radius * glow_radius)) * glow_falloff * 2.0) * boost;
    float spec_r = glow_radius * 0.42;
    float specular = max(g10.y, 0.0);
    float spec_term = specular * pointer_on * exp(-pd2 / max(spec_r * spec_r, 1e-6)) * boost;
    float hi_temp = smooth01(0.10, 0.70, y_e);
    float3 hi_col = lerp(float3(0.86, 0.93, 1.0), float3(1.0, 0.985, 0.96), hi_temp);
    float hi_amount = rim + bevel + ptr_glow + spec_term;
    float3 out_col = clamp(base_enc + clamp(hi_col * hi_amount, 0.0, highlight_max), 0.0, 1.0);

#ifdef LIQUID_OUTPUT_BGRA
    return float4(out_col.b * alpha, out_col.g * alpha, out_col.r * alpha, alpha);
#else
    return float4(out_col.r * alpha, out_col.g * alpha, out_col.b * alpha, alpha);
#endif
}
