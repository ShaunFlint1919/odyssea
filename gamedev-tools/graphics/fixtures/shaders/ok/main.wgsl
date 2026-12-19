#include "common.wgsl"
#include "lighting.wgsl"

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> light: Light;
@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var albedo_smp: sampler;
@group(2) @binding(0) var<storage, read> instances: array<Instance>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
}

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) nrm: vec3<f32>, @location(2) uv: vec2<f32>,
      @builtin(instance_index) ii: u32) -> VsOut {
    var o: VsOut;
    let world = instances[ii].model * vec4<f32>(pos, 1.0);
    o.clip = camera.view_proj * world;
    o.uv = uv;
    o.normal = nrm;
    return o;
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    let base = textureSample(albedo_tex, albedo_smp, i.uv);
    return base * light.color * lambert(normalize(i.normal), light.direction) * light.intensity;
}
