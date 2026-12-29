// Mini Card 液态玻璃 · 变化探测探针（Gate 3 空闲门控）
// 把整幅捕获帧下采样成 GRID_W×GRID_H（64×36）的小代理图：每个代理格取 4×4=16 个双线性
// 采样点的均值（1080p 下约每 7.5px 一个采样点），覆盖比 2×2 更密。
// CPU 端只回读这 64×36 个派生摘要格（RGB 三通道）判断「有没有变」的布尔门控，不读回画面
// 像素原文、不落盘/日志。已知局限：探针仍是采样摘要而非整格面积平均，落在采样间隙里的
// 极小（约 <8px）局部变化或极短闪烁可能漏检/触发一次额外重渲染（Gate 3 验收记录 R-2）。

cbuffer ProbeParams : register(b0)
{
    float4 p0; // grid_w, grid_h, src_w, src_h
};

Texture2D<float4> SrcTex : register(t0);
SamplerState LinClamp : register(s0);

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 main(VSOut input) : SV_Target
{
    float2 cell = input.pos.xy; // 代理纹理像素中心
    float2 cell_uv = 1.0 / p0.xy;
    float3 sum = float3(0.0, 0.0, 0.0);
    for (int j = 0; j < 4; j++)
    {
        for (int i = 0; i < 4; i++)
        {
            // 4×4 采样点覆盖整格：偏移 ∈ {-0.375, -0.125, 0.125, 0.375} 个代理格
            float2 off = (float2(float(i), float(j)) + 0.5) * 0.25 - 0.5;
            float2 uv = (cell + off) * cell_uv;
            sum += SrcTex.SampleLevel(LinClamp, uv, 0).rgb;
        }
    }
    return float4(sum * 0.0625, 1.0);
}
