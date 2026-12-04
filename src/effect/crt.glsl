// It comes on like an old picture tube: a dot that draws out into a
// line, the line opening into the picture, every other row of it first.
// It goes off the other way round.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    // How far it is on, from 0 to 1.
    float on = leaving ? 1.0 - t : t;
    float across = smoothstep(0.0, 0.4, on);
    float down = smoothstep(0.4, 1.0, on);
    size = vec2(max(across, 0.01), max(down, 0.02));
    shown = on;
}

float effect_pixel(float shown, vec2 at) {
    // The rows in between come in late and go out early.
    float odd = mod(floor(at.y / 2.0), 2.0);
    float even_rows = clamp(shown * 6.0, 0.0, 1.0);
    return odd > 0.5 ? smoothstep(0.6, 0.95, shown) : even_rows;
}
