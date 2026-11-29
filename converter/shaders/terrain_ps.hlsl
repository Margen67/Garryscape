// SPDX-License-Identifier: AGPL-3.0-or-later
// screenspace_general supplies these registers from the VMT $cN_* values.
sampler Atlas : register(s0);
const float4 Rect : register(c0);
const float4 Tint : register(c1);
const float4 AtlasAndControlOrigin : register(c2);
const float4 ScaleWaterSide : register(c3);
const float4 RegionMapping : register(c4);
#define AtlasDimensions AtlasAndControlOrigin
#define Control float3(AtlasAndControlOrigin.zw, ScaleWaterSide.z)
#define TextureScale ScaleWaterSide
#define Water ScaleWaterSide.yyyy
#define Mapping RegionMapping
#define BlendingEnabled float4(1, 0, 0, 0)
#define Filtering float4(1, 1, 1, 0)

// SHARED_ATLAS: insert shared atlas sampling and RT4 blending functions here.

float4 main(float3 input : TEXCOORD0) : COLOR {
    float3 terrain = float3(input.xy * RegionMapping.x + RegionMapping.y, 0);
    return TerrainColor(terrain, input.z, ddx(terrain.xy), ddy(terrain.xy));
}
