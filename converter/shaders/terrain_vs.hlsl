// SPDX-License-Identifier: AGPL-3.0-or-later
// Standard Source DX9 view-projection and model-to-world registers.
const float4x4 ViewProjection : register(c8);
const float4x3 Model : register(c58);

struct Vertex {
    float4 position : POSITION;
    float2 control : TEXCOORD0;
};

struct Raster {
    float4 position : POSITION;
    float3 terrain : TEXCOORD0;
};

Raster main(Vertex input) {
    Raster output;
    float3 world = mul(float4(input.position.xyz, 1), Model);
    output.position = mul(float4(world, 1), ViewProjection);
    output.terrain = float3(input.position.xy, input.control.x);
    return output;
}
