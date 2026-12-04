// It turns into place like a card, edge first, and turns away again.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    // How far it has turned towards facing the user: coming, it turns a
    // little past and back.
    float facing = leaving
        ? cos(1.5707963 * t * t)
        : 1.0 - exp(-6.0 * t) * cos(7.0 * t) * (1.0 - t);
    // The far side looks shorter while it is turned away.
    size = vec2(max(facing, 0.0), mix(0.85, 1.0, clamp(facing, 0.0, 1.0)));
    shown = clamp(facing * 3.0, 0.0, 1.0);
}

float effect_pixel(float shown, vec2 at) {
    return shown;
}
