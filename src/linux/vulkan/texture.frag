#version 450
layout(set=0, binding=0) uniform sampler2D tex;
layout(location=0) in vec4 color;
layout(location=1) in vec2 tex_uv;
layout(location=0) out vec4 result;
void main() {
    result = texture(tex, tex_uv) * color;
}
