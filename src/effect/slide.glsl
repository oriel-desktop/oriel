// It comes into place from a little way off, on the side TOWARDS points
// to, and goes back there.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    float near = effect_near(t, leaving);
    shift = TOWARDS * (1.0 - near) * 24.0;
    shown = near;
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
