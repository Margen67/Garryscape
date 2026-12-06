// SPDX-License-Identifier: AGPL-3.0-or-later
// Source DX9 view-projection and model-to-world matrices.
const float4x4 ViewProjection : register(c8);
const float4x3 Model : register(c58);

struct Raster {
    float4 position : POSITION;
    float2 uv : TEXCOORD0;
    float4 depthProjection : TEXCOORD1;
};

Raster main(float4 position : POSITION, float2 uv : TEXCOORD0) {
    Raster output;
    float3 world = mul(float4(position.xyz, 1), Model);
    float4 clip = mul(float4(world, 1), ViewProjection);
    output.position = clip;
    output.uv = uv;

    // Undo the perspective projection along the world Z axis. For a centered
    // projection the X and Y columns are scaled, orthogonal camera basis vectors.
    float4 vertical = mul(float4(0, 0, 1, 0), ViewProjection);
    float3 clipX = float3(ViewProjection[0].x, ViewProjection[1].x, ViewProjection[2].x);
    float3 clipY = float3(ViewProjection[0].y, ViewProjection[1].y, ViewProjection[2].y);
    float rayHeight = clip.w * vertical.w
        + clip.x * vertical.x / dot(clipX, clipX)
        + clip.y * vertical.y / dot(clipY, clipY);
    output.depthProjection = float4(clip.xy, clip.w, rayHeight);
    return output;
}
