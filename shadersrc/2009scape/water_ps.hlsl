// SPDX-License-Identifier: AGPL-3.0-or-later
sampler2D BaseTexture : register(s0);
sampler2D SceneDepth : register(s1);
sampler3D Noise : register(s2);
const float4 Water : register(c0); // cache fog RGB, native UV scale / 1024
const float4 Animation : register(c1); // volume phase, reciprocal Source scale, ripple strength
const float4 Tint : register(c2);

float4 main(float2 uv : TEXCOORD0, float4 depthProjection : TEXCOORD1) : COLOR {
    float4 sample = tex3D(Noise, float3(uv * Water.w, frac(Animation.x)));
    float2 sampleUv = uv + (sample.ra - 0.5) * 0.025 * Animation.z;
    float4 surface = tex2D(BaseTexture, sampleUv);
    float3 surfaceColor = surface.rgb * Tint.rgb;
    float surfaceAlpha = max(0.001, surface.a * 0.55);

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
