// shared lighting helpers v2
vec3 lambert(vec3 n, vec3 l) { return vec3(max(dot(n, l), 0.0)); }
