// It fades in where it is.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    shown = effect_near(t, leaving);
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
