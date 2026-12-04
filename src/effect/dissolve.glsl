// It appears a small square at a time.
void effect_shape(float t, bool leaving, inout vec2 size, inout vec2 shift, inout float shown) {
    // Which squares show is for each pixel to say.
    shown = leaving ? 1.0 - t : t;
}

float effect_pixel(float shown, vec2 at) {
    // Each square of eight pixels has its turn, by a number that is as
    // good as random, and takes a little while over it.
    vec2 square = floor(at / 8.0);
    float turn = fract(sin(dot(square, vec2(12.9898, 78.233))) * 43758.5453);
    return smoothstep(turn * 0.8, turn * 0.8 + 0.2, shown);
}
