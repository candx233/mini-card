// Mini Card 液态玻璃 · 一维高斯霜化 pass（横向 / 纵向各跑一次；与 CPU 参考逐 tap 对齐）
// 输出 float RGBA（线性光；alpha 固定 1），供 surface_ps 的 HeavyFrostTex / LightFrostTex 采样。
// 定义 LIQUID_BLUR_DECODE 时用于横向 pass：从 sRGB 编码的捕获纹理 Load 后逐 tap 解码到线性光；
// 未定义时用于纵向 pass：输入 temp 已是线性光，直接加权。
// 直方使用整数偏移 + Load（clamp-to-edge），避免线性插值子像素差异，保证 CPU/GPU golden 可复现。

cbuffer BlurParams : register(b0)
{
    float4 b0; // dir.x, dir.y, sigma_px, radius_px
    float4 b1; // src_w, src_h, dst_w, dst_h
};

Texture2D<float4> SrcTex : register(t0);
SamplerState LinClamp : register(s0); // 未直接使用；占位保持与 surface 相同 sampler 槽约定

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float s2l(float v)
{
    v = saturate(v);
    return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4);
}

float4 main(VSOut input) : SV_Target
{
    int2 ip = int2(input.pos.xy);
    int2 size = int2(round(b1.xy));
    int radius = int(round(b0.w));
    float sigma = max(b0.z, 1e-3);
    float2 dir = b0.xy;
    float3 sum = float3(0.0, 0.0, 0.0);
    float wsum = 0.0;
    for (int k = -radius; k <= radius; k++)
    {
        float x = float(k) / sigma;
        float w = exp(-0.5 * x * x);
        int2 c = clamp(ip + int2(round(dir * float(k))), int2(0, 0), size - int2(1, 1));
        float3 s = SrcTex.Load(int3(c, 0)).rgb;
#ifdef LIQUID_BLUR_DECODE
        s = float3(s2l(s.r), s2l(s.g), s2l(s.b));
#endif
        sum += s * w;
        wsum += w;
    }
    return float4(sum / wsum, 1.0);
}
