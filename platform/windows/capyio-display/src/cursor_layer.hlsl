Texture2D<float4> desktop : register(t0);
Texture2D<uint4> cursor : register(t1);
cbuffer Pointer : register(b0) {
    float2 origin;
    float2 inverseScale;
    uint2 size;
    uint kind;
    uint visible;
};
float4 vertex(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
float4 pixel(float4 location : SV_Position) : SV_Target {
    float4 bg = desktop.Load(int3(int2(location.xy), 0));
    int2 p = int2(floor((location.xy - origin) * inverseScale));
    if (!visible || any(p < 0) || any(uint2(p) >= size)) return bg;
    uint4 c = cursor.Load(int3(p, 0));
    uint3 rgb = uint3(round(saturate(bg.rgb) * 255));
    if (kind == 1) return float4(((rgb & c.rrr) ^ c.ggg) / 255.0, 1);
    if (kind == 4) return float4((c.a == 255 ? (rgb ^ c.rgb) : c.rgb) / 255.0, 1);
    return float4(lerp(bg.rgb, c.rgb / 255.0, c.a / 255.0), 1);
}
