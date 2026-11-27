Texture2D<float4> desktop : register(t0);
SamplerState linearClamp : register(s0);
struct Vertex { float4 position : SV_Position; float2 uv : TEXCOORD0; };
Vertex vertex(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.position = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float4 pixel(Vertex input) : SV_Target {
    float3 rgb = desktop.SampleLevel(linearClamp, input.uv, 0).rgb;
    float y = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    float cb = (rgb.b - y) / 1.8556;
    float cr = (rgb.r - y) / 1.5748;
    // An R8G8B8A8 view maps V, U, Y, A to the corresponding AYUV bytes.
    return float4(128 + 224 * cr, 128 + 224 * cb, 16 + 219 * y, 255) / 255;
}

float3 studio709(float3 rgb) {
    float y = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    float cb = (rgb.b - y) / 1.8556;
    float cr = (rgb.r - y) / 1.5748;
    return float3(16 + 219 * y, 128 + 224 * cb, 128 + 224 * cr) / 255;
}
float3 sampleRgb(Vertex input) {
    return saturate(desktop.SampleLevel(linearClamp, input.uv, 0).rgb);
}
float3 sampleLinearRgb(Vertex input) {
    // FP16 desktop capture is linear scRGB. The SDR encode uses sRGB transfer
    // and clips values outside the negotiated 8-bit output range.
    float3 rgb = sampleRgb(input);
    return lerp(12.92 * rgb, 1.055 * pow(rgb, 1.0 / 2.4) - 0.055,
                step(0.0031308, rgb));
}
float luma(Vertex input) : SV_Target { return studio709(sampleRgb(input)).x; }
// Sampling at half-resolution centers filters the 2x2 source footprint.
float2 chroma(Vertex input) : SV_Target { return studio709(sampleRgb(input)).yz; }
float luma_linear(Vertex input) : SV_Target { return studio709(sampleLinearRgb(input)).x; }
float2 chroma_linear(Vertex input) : SV_Target { return studio709(sampleLinearRgb(input)).yz; }

float4 ayuv_linear(Vertex input) : SV_Target {
    return float4(studio709(sampleLinearRgb(input)).zyx, 1);
}
