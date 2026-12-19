#version 450
layout(std140, binding = 0) uniform Params {
    float exposure;
    vec3 tint;
} params;
layout(binding = 1) uniform sampler2D u_main;
layout(binding = 1) uniform sampler2D u_bloom;
layout(binding = 2) uniform sampler2D u_unused;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_color;

void main() {
    o_color = (texture(u_main, v_uv) + texture(u_bloom, v_uv)) * params.exposure * vec4(params.tint, 1.0);
}
