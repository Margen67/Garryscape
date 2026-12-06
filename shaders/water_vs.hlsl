// SPDX-License-Identifier: AGPL-3.0-or-later
// Source DX9 view-projection and model-to-world matrices.
const float4x4 ViewProjection : register(c8);
const float4x3 Model : register(c58);

struct Raster {
    float4 position : POSITION;
    float4 water : TEXCOORD0;
};

Raster main(float4 position : POSITION, float2 uv : TEXCOORD0) {
    Raster output;
    float3 world = mul(float4(position.xyz, 1), Model);
    output.position = mul(float4(world, 1), ViewProjection);
    float vertical = mul(float4(0, 0, -1, 0), ViewProjection).w;
    float pitch = asin(clamp(vertical, -1, 1));
    output.water = float4(uv, output.position.w, pitch);
    return output;
}
