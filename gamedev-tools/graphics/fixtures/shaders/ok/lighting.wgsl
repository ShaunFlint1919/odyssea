#include "common.wgsl"

struct Light {
    direction: vec3<f32>,
    intensity: f32,
    color: vec4<f32>,
}

fn lambert(n: vec3<f32>, l: vec3<f32>) -> f32 {
    return max(dot(n, -l), 0.0);
}
