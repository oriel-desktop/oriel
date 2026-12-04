// It swells past its size and settles, wobbling, like jelly.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    if (!leaving) {
        // A spring let go at half the size: it swings past the full size
        // and back, less each time, and what it gains in width it loses
        // in height a moment later.
        float swing = exp(-6.0 * t);
        float grown = 1.0 - 0.5 * swing * cos(14.0 * t);
        float squash = 0.12 * swing * sin(14.0 * t);
        size = grown * vec2(1.0 + squash, 1.0 - squash);
        shown = clamp(t * 6.0, 0.0, 1.0);
    } else {
        // It swells first, as if taking a breath, then shrinks away with
        // a last wobble.
        float breath = sin(3.14159265 * clamp(t / 0.3, 0.0, 1.0));
        float rest = clamp((t - 0.3) / 0.7, 0.0, 1.0);
        float squash = 0.1 * sin(18.0 * rest) * (1.0 - rest);
        float shrunk = (1.0 + 0.08 * breath) * mix(1.0, 0.5, rest * rest);
        size = shrunk * vec2(1.0 + squash, 1.0 - squash);
        shown = 1.0 - smoothstep(0.35, 1.0, t);
    }
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
