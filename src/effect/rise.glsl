// It rises into place from a little way below, and goes on rising out
// of sight. It sets off at once and slows as it arrives, so that what
// goes is already on its way the moment it is let go of.
const float RISE = 160.0;

void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    float along = 1.0 - pow(1.0 - t, 3.0);
    if (!leaving) {
        shift = vec2(0.0, RISE * (1.0 - along));
        shown = smoothstep(0.0, 0.6, t);
    } else {
        shift = vec2(0.0, -RISE * along);
        shown = 1.0 - smoothstep(0.1, 1.0, t);
    }
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
