// It pops up out of half its size, past its size and back, like a
// bubble; going, it swells for a moment and shrinks away.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    if (!leaving) {
        // A spring that swings past once, a little.
        // It is at rest by the end.
        float sprung = 1.0 - exp(-7.0 * t) * cos(9.0 * t) * (1.0 - t);
        size = vec2(mix(0.5, 1.0, sprung));
        shown = clamp(t * 4.0, 0.0, 1.0);
    } else {
        float breath = sin(3.14159265 * clamp(t / 0.3, 0.0, 1.0));
        float rest = clamp((t - 0.3) / 0.7, 0.0, 1.0);
        size = vec2((1.0 + 0.06 * breath) * mix(1.0, 0.4, rest * rest));
        shown = 1.0 - smoothstep(0.3, 1.0, t);
    }
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
