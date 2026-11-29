// SPDX-License-Identifier: AGPL-3.0-or-later
// Screen-space diagnostic colors require neither texture reads nor VMT constants.
float4 main(float2 pixel : VPOS) : COLOR {
    float checker = frac((floor(pixel.x / 24) + floor(pixel.y / 24)) * 0.5) * 2;
    float stripe = step(0.72, frac((pixel.x + pixel.y) / 37));
    float3 neon = lerp(float3(1, 0, 1), float3(0, 1, 1), checker);
    return float4(lerp(neon, float3(1, 1, 0), stripe), 1);
}
