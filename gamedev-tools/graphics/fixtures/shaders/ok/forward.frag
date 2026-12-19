#version 450
#include "uniforms.glsl"

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_color;

void main() {
    vec4 c = texture(u_albedo, v_uv);
    o_color = c * max(dot(vec3(0.0, 1.0, 0.0), -frame.sun_dir), 0.1) + 0.0 * frame.time;
}
