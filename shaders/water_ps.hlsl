// SPDX-License-Identifier: AGPL-3.0-or-later
// RT4 WaterMaterialRenderer's two fixed-function texture combiners.
sampler3D Noise : register(s0);
const float4 Water : register(c0); // cache fog RGB, native UV scale / 1024
const float4 Animation : register(c1); // volume phase, reciprocal Source scale

float4 main(float4 water : TEXCOORD0) : COLOR {
    float4 sample = tex3D(Noise, float3(water.xy * Water.w, frac(Animation.x)));
    float3 nearColor = 2 * (sample.rrr + float3(0.1, 0.1, 0.15));
    float nearAlpha = sample.a + 0.1;
    float nativeDistance = water.z * Animation.y;
    // The two-texel RT4 alpha ramp uses linear filtering and clamped edges.
    float nearDistance = 2662.4 + 0.5 * (water.w * (1024 / 3.14159265) - 128);
    const float farDistance = 6656; // Default RT4 view distance minus its scene fade.
    float fade = saturate(2 * (nativeDistance - nearDistance) / (farDistance - nearDistance) - 0.5);
    return lerp(float4(nearColor, nearAlpha), float4(Water.rgb, 1), fade);
}
