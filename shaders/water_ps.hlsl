// SPDX-License-Identifier: AGPL-3.0-or-later
sampler3D Noise : register(s0);
sampler2D SceneDepth : register(s1);
const float4 Water : register(c0); // cache fog RGB, native UV scale / 1024
const float4 Animation : register(c1); // volume phase, reciprocal Source scale

float4 main(float2 uv : TEXCOORD0, float4 depthProjection : TEXCOORD1) : COLOR {
    float4 sample = tex3D(Noise, float3(uv * Water.w, frac(Animation.x)));
    float3 surfaceColor = 2 * (sample.rrr + float3(0.1, 0.1, 0.15));
    float surfaceAlpha = saturate(sample.a) * 0.45 + 0.12;

    float surfaceW = max(depthProjection.z, 0.001);
    float2 screenUv = depthProjection.xy / surfaceW * float2(0.5, -0.5) + 0.5;
    // Garry's Mod's DepthWrite stores projected W divided by 4000.
    float sceneW = 4000 * tex2D(SceneDepth, screenUv).r;
    float verticalDepth = max(0, (surfaceW - sceneW) * depthProjection.w / surfaceW);
    float fog = sceneW > surfaceW && sceneW < 4000
        ? 1 - exp2(-verticalDepth * Animation.y / 64)
        : 0;

    // Composite the surface over the fog, then return straight alpha for Source.
    float fogAlpha = fog * (0.75 - surfaceAlpha);
    float alpha = surfaceAlpha + fogAlpha;
    return float4((surfaceColor * surfaceAlpha + Water.rgb * fogAlpha) / alpha, alpha);
}
