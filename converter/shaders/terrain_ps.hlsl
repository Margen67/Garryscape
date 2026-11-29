// SPDX-License-Identifier: AGPL-3.0-or-later
// Use only the four VMT constant vectors supported by stock screenspace_general.
// c2.z packs the control origin in four-texel units. c3.w packs the region X and Y.
sampler Atlas : register(s0);
const float4 Rect : register(c0);
const float4 Tint : register(c1);
const float4 AtlasInfo : register(c2);
const float4 TerrainInfo : register(c3);

float2 UnpackPair(float packed, float radix) {
    float high = floor(packed / radix);
    return float2(packed - high * radix, high);
}

#define AtlasDimensions AtlasInfo
#define Control float3(UnpackPair(AtlasInfo.z, 2048) * 4, TerrainInfo.z)
#define TextureScale TerrainInfo
#define Water TerrainInfo.yyyy
#define Mapping float4(0, 0, UnpackPair(TerrainInfo.w, 256) * 8192)
#define BlendingEnabled float4(1, 0, 0, 0)
#define Filtering float4(1, 1, 1, 0)

// SHARED_ATLAS: insert shared atlas sampling and RT4 blending functions here.

float4 main(float3 input : TEXCOORD0) : COLOR {
    float3 terrain = float3(input.xy * AtlasInfo.w + 4096, 0);
    return TerrainColor(terrain, input.z, ddx(terrain.xy), ddy(terrain.xy));
}
