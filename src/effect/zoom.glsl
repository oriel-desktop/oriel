// It grows a little as it fades in.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    float near = effect_near(t, leaving);
    size = vec2(mix(0.85, 1.0, near));
    shown = near;
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
