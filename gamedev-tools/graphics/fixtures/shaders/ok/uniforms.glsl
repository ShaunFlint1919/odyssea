#pragma once
layout(std140, set = 0, binding = 0) uniform Frame {
    mat4 view_proj;
    vec4 camera_pos;
    vec3 sun_dir;
    float time;
} frame;

layout(set = 1, binding = 0) uniform sampler2D u_albedo;
