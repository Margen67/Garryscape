// SPDX-License-Identifier: AGPL-3.0-or-later
Texture2D Atlas : register(t0);
Texture2D ControlAtlas : register(t1);
SamplerState ImageSampler : register(s0);
#ifdef PROJECTED
Texture2D Cookie : register(t13);
SamplerState Projector : register(s13);
#endif
cbuffer PixelGlobals : register(b0) {
#ifdef PROJECTED
    float4 attenuation : packoffset(c15);
    float4 source : packoffset(c16);
    float4x4 projection : packoffset(c17);
    float4 lamp : packoffset(c21);
#else
    float4 localLights[6] : packoffset(c14);
    float4 ambient[6] : packoffset(c20);
#endif
    float4 Rect : packoffset(c0);
    float4 Tint : packoffset(c1);
    float4 AtlasInfo : packoffset(c2);
    float4 TerrainInfo : packoffset(c3);
};
float4 Fetch(Texture2D tex,float4 p) {
    return tex.SampleLevel(ImageSampler,p.xy,p.w);
}
float2 UnpackPair(float packed, float radix) {
    float high = floor(packed / radix);
    return float2(packed - high * radix, high);
}

#define AtlasDimensions AtlasInfo
#define Control float3(UnpackPair(AtlasInfo.z, 2048) * 4, TerrainInfo.z)
#define TextureScale TerrainInfo
#define Water float4(TerrainInfo.y < 0 ? 1 : 0, 0, 0, 0)
#define Mapping float4(0, 0, UnpackPair(TerrainInfo.w, 256) * 8192)
float4 FilterSettings() {
    float packed = abs(TerrainInfo.y);
    float noMip = floor(packed / 64);
    packed -= noMip * 64;
    float noFilter = floor(packed / 32);
    return float4(packed - noFilter * 32, 1 - noFilter, 1 - noMip, 0);
}
#define Filtering FilterSettings()

float4 SampleLevel(float2 uv,float level,float4 rect) {
    float divisor=exp2(level);
    float2 dimensions=rect.zw/divisor;
    float2 origin=rect.xy/divisor;
    float2 atlasSize=max(AtlasDimensions.xy/divisor,float2(1,1));
    if (Filtering.y<0.5) {
        float2 pixel=min(floor(frac(uv)*dimensions),dimensions-1);
        return Fetch(Atlas,float4((origin+pixel+0.5)/atlasSize,0,level));
    }
    float2 p=frac(uv)*dimensions-0.5;
    float2 i=floor(p),w=frac(p);
    float2 a=i-floor(i/dimensions)*dimensions;
    float2 b=(i+1)-floor((i+1)/dimensions)*dimensions;
    // Accumulate taps immediately instead of keeping four float4 samples live.
    float4 result=Fetch(Atlas,float4((origin+a+0.5)/atlasSize,0,level))*(1-w.x)*(1-w.y);
    result+=Fetch(Atlas,float4((origin+float2(b.x,a.y)+0.5)/atlasSize,0,level))*w.x*(1-w.y);
    result+=Fetch(Atlas,float4((origin+float2(a.x,b.y)+0.5)/atlasSize,0,level))*(1-w.x)*w.y;
    result+=Fetch(Atlas,float4((origin+b+0.5)/atlasSize,0,level))*w.x*w.y;
    return result;
}
float4 SampleNative(float2 uv,float4 rect,float2 du,float2 dv) {
    if (rect.z==0) return float4(1,1,1,1);
    float2 dx=du*rect.zw,dy=dv*rect.zw;
    // Principal axes of the pixel footprint in native texture texels.
    float xx=dx.x*dx.x+dy.x*dy.x;
    float yy=dx.y*dx.y+dy.y*dy.y;
    float xy=dx.x*dx.y+dy.x*dy.y;
    float spread=sqrt(max((xx-yy)*(xx-yy)+4*xy*xy,0));
    float major2=max(0.5*(xx+yy+spread),0);
    float minor2=max(0.5*(xx+yy-spread),0);
    float major=sqrt(major2);
    float2 axis=float2(xy,major2-xx);
    if (dot(axis,axis)<0.000001) axis=xx>=yy ? float2(1,0) : float2(0,1);
    else axis=normalize(axis);
    float limit=Filtering.y>0.5 ? clamp(Filtering.x,1,16) : 1;
    float width=max(max(sqrt(minor2),major/limit),1.0);
    int taps=(int)clamp(ceil(major/width),1,limit);
    // Retain the original isotropic footprint when anisotropy is disabled.
    float level=Filtering.z>0.5 ? clamp(log2(width),0,log2(rect.z)) : 0;
    if (Filtering.y<0.5) level=floor(level+0.5);
    float lo=floor(level),blend=frac(level);
    // Skip the second mip when its contribution would be zero.
    int mips=blend>0 ? 2 : 1;
    float2 stride=axis*major/(rect.zw*taps);
    float2 first=uv+stride*(0.5-0.5*taps);
    float4 result=0;
    [loop] for (int sampleIndex=0;sampleIndex<taps*mips;sampleIndex++) {
        int tap=sampleIndex/mips;
        int high=sampleIndex-tap*mips;
        result+=SampleLevel(first+stride*tap,lo+high,rect)*(high>0 ? blend : 1-blend);
    }
    return result/taps;
}
float4 ReadControl(float index) {
    float2 pixel=float2(index-floor(index/Control.z)*Control.z,floor(index/Control.z));
    float4 value=ControlAtlas.Load(int3(Control.xy+pixel,0));
    return floor(saturate(value)*255+0.5);
}
float Address(float3 v) {return dot(v,float3(1,256,65536));}
float2 Pair(float4 v) {return v.xz+v.yw*256;}
float Mask(float2 p,float4 a,float4 b,float4 c) {
    float2 ab=b.xy-a.xy,ac=c.xy-a.xy,q=p-a.xy;
    float det=ab.x*ac.y-ab.y*ac.x;
    if (abs(det)<0.5) return 0;
    float u=(q.x*ac.y-q.y*ac.x)/det;
    float v=(ab.x*q.y-ab.y*q.x)/det;
    if (min(min(u,v),1-u-v)<-0.00001) return 0;
    return saturate((a.z*(1-u-v)+b.z*u+c.z*v)/255);
}
// Feed the base material and blended layers through one sampler call site.
float4 TerrainColor(float3 terrain,float2 p,float address,float2 dx,float2 dy) {
    float4 result=0;
    int count=0;
    address=floor(address+0.5);
    if (Water.x<0.5 && Control.z>=2 && address>=1) {
        count=(int)ReadControl(address).x;
        address+=1;
    }
    [loop] for (int layer=-1;layer<count;layer++) {
        float4 rect=Rect;
        float scale=TextureScale.x;
        float descriptor=-1;
        float opacity=1;
        if (layer>=0) {
            float4 header=ReadControl(address);
            descriptor=Address(header.xyz);
            int triangles=(int)header.w;
            address+=1;
            opacity=0;
            [loop] for (int ti=0;ti<triangles;ti++) {
                opacity=max(opacity,Mask(p,ReadControl(address),ReadControl(address+1),ReadControl(address+2)));
                address+=3;
            }
            if (opacity>0) {
                rect=float4(Pair(ReadControl(descriptor)),Pair(ReadControl(descriptor+1)));
                scale=Pair(ReadControl(descriptor+4)).x;
            }
        }
        if (opacity>0) {
            float2 uv=terrain.xy/scale+frac(Mapping.zw/scale);
            float4 color=SampleNative(uv,rect,dx/scale,dy/scale);
            if (descriptor<0) color*=Tint;
            else color*=float4(Pair(ReadControl(descriptor+2)),Pair(ReadControl(descriptor+3)))/8192;
            result=lerp(result,color,opacity);
        }
    }
    return result;
}


// DX12 1.3.5 clustered light grid, shared with the native model shaders.
cbuffer Grid : register(b4) {
    float4 screenGrid : packoffset(c0);
    float4 depthGrid : packoffset(c1);
    uint lightCount : packoffset(c2);
    float4 viewDepth : packoffset(c6);
};
struct Entry { float3 position; float intensity; float3 color; uint flags; };
struct ProjectedLight {
    row_major float4x4 transform;
    float3 origin; float range;
    float3 color; float noLambert;
    float4 attenuation, shadow;
    uint4 indices;
};
ByteAddressBuffer masks : register(t16);
StructuredBuffer<Entry> entries : register(t17);
struct Cone { float3 axis; float inner; float outer; float3 padding; };
StructuredBuffer<Cone> cones : register(t18);
StructuredBuffer<ProjectedLight> projectors : register(t19);
Texture2D cookies[16] : register(t20);
SamplerState cookieSampler : register(s16);

float3 clustered(float2 screen,float3 world,float3 normal) {
    float depth=max(1e-6,dot(viewDepth,float4(world,1)));
    uint2 xy=uint2(clamp(screen*screenGrid.xy+screenGrid.zw,0,float2(15,7)));
    uint z=uint(clamp(log(depth)*depthGrid.x+depthGrid.y,0,23));
    uint cell=(xy.x*8+xy.y)*24+z;
    float3 result=0;
    uint count=min(lightCount,128u);
    for(uint offset=0;offset<count;offset+=32) {
        uint bits=masks.Load(cell*16+offset/8);
        while(bits) {
            uint index=offset+firstbitlow(bits);
            bits &= bits-1;
            if(index>=count) continue;
            Entry e=entries[index];
            if((e.flags&2)==0) continue;
            if((e.flags&16)==0) {
                float3 toLight=e.position-world;
                float d2=max(dot(toLight,toLight),0.0001);
                float radius=f16tof32(e.flags>>16);
                if(d2>=radius*radius) continue;
                float3 direction=toLight*rsqrt(d2);
                float power=min(2.0,e.intensity*(1-d2/(radius*radius))/d2);
                if(e.flags&4) {
                    Cone cone=cones[index];
                    power*=saturate((dot(cone.axis,-direction)-cone.outer)/max(cone.inner-cone.outer,0.0001));
                }
                result+=e.color*power*saturate(dot(normal,direction));
                continue;
            }
            ProjectedLight p=projectors[(e.flags>>8)&255];
            float4 clipPos=mul(p.transform,float4(world,1));
            if(clipPos.w<=0) continue;
            float2 uv=clipPos.xy/clipPos.w;
            if(any(uv<0)||any(uv>1)) continue;
            float3 cookie=1;
            if(p.indices.x<16)
                cookie=cookies[NonUniformResourceIndex(p.indices.x)].SampleLevel(cookieSampler,uv,0).rgb;
            float3 delta=p.origin-world;
            float d=max(length(delta),0.01);
            float fall=saturate(dot(p.attenuation.xyz,float3(1,1/d,1/(d*d))));
            fall*=saturate((p.range-d)/max(0.4*p.range,0.001));
            result+=cookie*p.color*fall*saturate(dot(normal,delta/d)+p.noLambert);
        }
    }
    return result;
}

float4 main(float4 screen : SV_Position, float4 input : TEXCOORD0, float3 world : TEXCOORD1, float4 falloff : TEXCOORD2) : SV_Target {
    float3 terrain = float3(input.xy * AtlasInfo.w + 4096, 0);
    // Both UV lanes carry small, exactly representable tile indices.
    // Resolve the plan and mask origin from the triangle's own tile.
    float2 tileKey = floor(input.zw + 0.5);
    float2 tile = float2(tileKey.x - floor(tileKey.x / 64) * 64, tileKey.y);
    float2 local = clamp(terrain.xy - tile * 128, 0, 128);
    float address = 0;
    if (TerrainInfo.y >= 0 && TerrainInfo.z >= 2) {
        address = Address(ReadControl(tileKey.x * 64 + tileKey.y).xyz);
    }
    float4 base = TerrainColor(terrain, local, address, ddx(terrain.xy), ddy(terrain.xy));
    // Rigid, single-sided terrain. Derive the face normal before atlas wrapping.
    float3 n = normalize(cross(ddy(world),ddx(world)));
#ifdef PROJECTED
    float4 projected=mul(float4(world,1),projection);
    float3 uv=projected.xyz/max(projected.w,0.0001);
    float3 cookie=Cookie.SampleLevel(Projector,uv.xy,0).rgb;
    if(projected.w<=0 || any(uv.xy<0) || any(uv.xy>1)) discard;
    float3 delta=source.xyz-world;
    float d=max(length(delta),0.001);
    float fall=saturate(dot(attenuation.xyz,float3(1,1/d,1/(d*d))));
    fall*=1-smoothstep(attenuation.w*0.6,attenuation.w,d);
    float3 light=lamp.rgb*cookie*fall*saturate(dot(n,delta/d)+lamp.w);
#else
    float3 w = n*n;
    float3 light = clustered(screen.xy,world,n) + w.x*ambient[n.x<0 ? 1:0].rgb
                 + w.y*ambient[n.y<0 ? 3:2].rgb
                 + w.z*ambient[n.z<0 ? 5:4].rgb;
    [unroll] for(int i=0;i<4;i++) {
        float3 color, pos;
        if (i==3) {
            color=float3(localLights[0].w,localLights[1].w,localLights[2].w);
            pos=float3(localLights[3].w,localLights[4].w,localLights[5].w);
        } else {
            color=localLights[2*i].rgb;
            pos=localLights[2*i+1].xyz;
        }
        float3 delta=pos-world;
        light += color*falloff[i]*saturate(dot(n,delta)/max(length(delta),0.001));
    }
#endif
    return float4(base.rgb*light,base.a);
}
