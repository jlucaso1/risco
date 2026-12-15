#version 450
layout(location=0) in vec3 position;
layout(location=1) in vec4 rgba;
layout(location=0) out vec4 color;
layout(push_constant) uniform Transform { mat4 clip; };
void main() {
    gl_Position = clip * vec4(position, 1.0);
    color = rgba;
}
