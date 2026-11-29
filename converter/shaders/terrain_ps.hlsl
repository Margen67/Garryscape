// SPDX-License-Identifier: AGPL-3.0-or-later
// Use only the four VMT constant vectors supported by stock screenspace_general.
// c2.z packs the control origin in four-texel units. c3.w packs the region X and Y.
sampler Atlas : register(s0);
sampler ControlAtlas : register(s1);
#define RAW_ATLAS_CONTROLS 1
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
#define Water float4(TerrainInfo.y < 0 ? 1 : 0, 0, 0, 0)
#define Mapping float4(0, 0, UnpackPair(TerrainInfo.w, 256) * 8192)
#define BlendingEnabled float4(1, 0, 0, 0)
float4 FilterSettings() {
    float packed = abs(TerrainInfo.y);
    float noMip = floor(packed / 64);
    packed -= noMip * 64;
    float noFilter = floor(packed / 32);
    return float4(packed - noFilter * 32, 1 - noFilter, 1 - noMip, 0);
}
#define Filtering FilterSettings()

// SHARED_ATLAS: insert shared atlas sampling and RT4 blending functions here.

float4 main(float4 input : TEXCOORD0) : COLOR {
    float3 terrain = float3(input.xy * AtlasInfo.w + 4096, 0);
    // Both UV lanes carry small, exactly representable tile indices.
    // Resolve the plan and mask origin from the triangle's own tile.
    float2 tileKey = floor(input.zw + 0.5);
    float2 tile = float2(tileKey.x - floor(tileKey.x / 64) * 64, tileKey.y);
    float2 local = clamp(terrain.xy - tile * 128, 0, 128);
    float address = 0;
    if (TerrainInfo.y >= 0) {
        address = Address(ReadControl(tileKey.x * 64 + tileKey.y).xyz);
    }
    return TerrainColor(terrain, local, address, ddx(terrain.xy), ddy(terrain.xy));
}
