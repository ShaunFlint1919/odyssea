// Uniform arrays of scalars violate the 16-byte stride rule, and two
// resources share group 0 binding 1.
struct Weights {
    count: u32,
    taps: array<f32, 8>,
}

@group(0) @binding(0) var<uniform> weights: Weights;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;

@fragment
fn fs(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(src_tex, src_smp, uv) * weights.taps[0];
}
