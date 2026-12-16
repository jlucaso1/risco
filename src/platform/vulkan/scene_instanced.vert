#version 450
layout(location=0) in vec3 position;
layout(location=1) in vec4 rgba;
layout(location=2) in mat4 mvp;
layout(location=0) out vec4 color;
void main() {
    gl_Position = mvp * vec4(position, 1.0);
    color = rgba;
}
