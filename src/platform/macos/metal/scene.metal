#include <metal_stdlib>
using namespace metal;
struct Vertex { packed_float3 position; uchar4 color; };
struct Sample { packed_float3 position; uchar4 color; float2 uv; };
struct Out { float4 position [[position]]; float4 color; float2 uv; };
inline Out project(float3 position, uchar4 color, float2 uv, float4x4 clip) {
    float4 p = clip * float4(position, 1);
    p.y = -p.y;
    return {p, float4(color) / 255.0f, uv};
}
vertex Out plain(uint i [[vertex_id]], device const Vertex *v [[buffer(0)]],
                 constant float4x4 &clip [[buffer(1)]]) {
    return project(v[i].position, v[i].color, float2(0), clip);
}
vertex Out mesh_vertex(uint i [[vertex_id]], uint j [[instance_id]],
                       device const Vertex *v [[buffer(0)]],
                       constant float4x4 &clip [[buffer(1)]],
                       device const float4x4 *models [[buffer(2)]]) {
    return project(v[i].position, v[i].color, float2(0), clip * models[j]);
}
vertex Out textured(uint i [[vertex_id]], device const Sample *v [[buffer(0)]],
                    constant float4x4 &clip [[buffer(1)]]) {
    return project(v[i].position, v[i].color, v[i].uv, clip);
}
fragment float4 solid(Out in [[stage_in]]) { return in.color; }
fragment float4 sample_image(Out in [[stage_in]], texture2d<float> tex [[texture(0)]],
                             constant uint &coverage [[buffer(0)]]) {
    constexpr sampler linear_filter(coord::normalized, address::clamp_to_edge, filter::linear);
    float4 value = tex.sample(linear_filter, in.uv);
    return in.color * (coverage ? float4(1, 1, 1, value.r) : value);
}
