#pragma once
// Shared structs for the forward pass.
struct Camera {
    view_proj: mat4x4<f32>,
    position: vec4<f32>,
}

struct Instance {
    model: mat4x4<f32>,
    tint: vec4<f32>,
}
