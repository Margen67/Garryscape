// SPDX-License-Identifier: AGPL-3.0-or-later
struct Light { float4 color, dir, pos, spot, atten; };
cbuffer VertexGlobals : register(b0) {
    Light lights[4] : packoffset(c27);
    float4x4 vp : packoffset(c8);
    float4x4 ModelViewProjection : packoffset(c4);
};
struct Raster {
    float4 position : SV_Position;
    float4 terrain : TEXCOORD0;
    float3 world : TEXCOORD1;
    float4 falloff : TEXCOORD2;

};
Raster main(float3 position : POSITION, float2 control : TEXCOORD0) {
    Raster output;
    output.position = mul(float4(position,1),ModelViewProjection);
    // StudioMDL maps DMX (x,y) to (-y,x). Recover tile-local axes.
    output.terrain = float4(position.y,-position.x,control);
    // Solve the projection rows for world position. DX12 stores bones outside b0.
    float4x4 v=transpose(vp);
    float3 x=v[0].xyz, y=v[1].xyz, z=v[3].xyz;
    float3 q=output.position.xyw-float3(v[0].w,v[1].w,v[3].w);
    if(dot(z,z)<1e-8) {
        z=v[2].xyz;
        q.z=output.position.z-v[2].w;
    }
    output.world=(q.x*cross(y,z)+q.y*cross(z,x)+q.z*cross(x,y))/dot(x,cross(y,z));
    [unroll] for (int i=0;i<4;i++) {
        Light l = lights[i];
        float3 delta = l.pos.xyz - output.world;
        float d = max(length(delta), 0.001);
        float attenuation = dot(l.atten.xyz,float3(1,d,d*d));
        float cone = (dot(l.dir.xyz,-delta/d)-l.spot.z)*l.spot.w;
        float spot = l.dir.w > 0 ? pow(clamp(cone,0.0001,1),l.spot.x) : 1;
        output.falloff[i] = l.color.w > 0 ? 1 : (attenuation > 0 ? spot/attenuation : 0);
    }
    return output;
}
