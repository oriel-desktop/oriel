// It falls into place from above and bounces to rest; going, it drops
// away out of sight.
float bounced(float t) {
    // How far down it has come, bouncing at the bottom less each time.
    if (t < 1.0 / 2.75) {
        return 7.5625 * t * t;
    } else if (t < 2.0 / 2.75) {
        t -= 1.5 / 2.75;
        return 7.5625 * t * t + 0.75;
    } else if (t < 2.5 / 2.75) {
        t -= 2.25 / 2.75;
        return 7.5625 * t * t + 0.9375;
    }
    t -= 2.625 / 2.75;
    return 7.5625 * t * t + 0.984375;
}

void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    if (!leaving) {
        shift = vec2(0.0, -80.0 * (1.0 - bounced(t)));
        shown = clamp(t * 5.0, 0.0, 1.0);
    } else {
        shift = vec2(0.0, 80.0 * t * t);
        shown = 1.0 - smoothstep(0.4, 1.0, t);
    }
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
