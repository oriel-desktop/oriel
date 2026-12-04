//! The shaders, as the text they are compiled from.

/// What every shader begins with.
pub(super) const HEADER: &str = "#version 300 es
precision highp float;
";

/// What stands in for an effect where nothing is in one: the two
/// functions the shaders below call, doing nothing.
pub(super) const PLAIN_VERTEX: &str = "
vec2 effect_place(vec2 point) { return point; }
";

pub(super) const PLAIN_FRAGMENT: &str = "
float effect_show() { return 1.0; }
";

/// What comes after the shader of an effect ([`crate::effect`]) in the
/// vertex shader: where a point of what is in the effect is at this
/// moment of it, by what the effect says of its shape.
pub(super) const EFFECT_VERTEX: &str = "
// From 0 to 1, and whether what is in the effect is going instead of
// coming.
uniform float effect_time;
uniform float effect_out;
// What is in it as a whole, in pixels of what is drawn into, and how
// many of those a logical pixel is.
uniform vec4 effect_box;
uniform float effect_unit;
out float effect_shown;
out vec2 effect_at;

vec2 effect_place(vec2 point) {
    float unit = max(effect_unit, 1.0);
    effect_at = (point - effect_box.xy) / unit;
    vec2 size = vec2(1.0);
    vec2 shift = vec2(0.0);
    effect_shown = 1.0;
    effect_shape(effect_time, effect_out > 0.5, size, shift, effect_shown);
    vec2 centre = effect_box.xy + effect_box.zw / 2.0;
    return centre + (point - centre) * size + shift * unit;
}
";

/// The same in the fragment shader: how much of a pixel shows.
pub(super) const EFFECT_FRAGMENT: &str = "
in float effect_shown;
in vec2 effect_at;

float effect_show() {
    return clamp(effect_pixel(effect_shown, effect_at), 0.0, 1.0);
}
";

/// What comes before every fragment shader: how much of a pixel shows
/// of what cuts an element beyond its own rectangle, in pixels of what
/// is drawn into. That is a box with round corners outside which none of
/// it shows, where the box is not empty, and a band towards whose left
/// and right ends it fades out over so far, where that is above nought.
pub(super) const MASK: &str = "
uniform vec4 cut;
uniform float cut_corner;
// Left, right, and how far in from them it fades.
uniform vec3 fade;

float masked() {
    vec2 at = gl_FragCoord.xy;
    float shown = 1.0;
    if (cut.z > 0.0) {
        vec2 half_size = cut.zw / 2.0;
        float r = min(cut_corner, min(half_size.x, half_size.y));
        vec2 d = abs(at - cut.xy - half_size) - (half_size - r);
        float dist = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r;
        shown = clamp(0.5 - dist, 0.0, 1.0);
    }
    if (fade.z > 0.0) {
        float t = clamp(min(at.x - fade.x, fade.y - at.x) / fade.z, 0.0, 1.0);
        shown *= t * t * (3.0 - 2.0 * t);
    }
    return shown;
}
";

pub(super) const VERTEX: &str = "
layout(location = 0) in vec2 pos;
uniform vec4 rect;
uniform vec2 screen;
uniform mat3x2 uv_map;
out vec2 uv;
out vec2 local;
void main() {
    uv = uv_map * vec3(pos, 1.0);
    local = pos * rect.zw;
    // Row 0 of a buffer is its top row, so y is not flipped.
    gl_Position = vec4(effect_place(rect.xy + local) / screen * 2.0 - 1.0, 0.0, 1.0);
}";

pub(super) const TEXTURED: &str = "
uniform sampler2D tex;
// For video: the second plane, and how the two are read.
uniform sampler2D tex_chroma;
uniform float yuv;
uniform vec3 yuv_offset;
uniform mat3 yuv_matrix;
uniform vec2 yuv_shift;
uniform float opaque;
uniform float alpha;
in vec2 uv;
out vec4 color;
void main() {
    color = texture(tex, uv);
    if (yuv > 0.5) {
        // Brightness from one plane, the two differences of colour from
        // the other, and red, green and blue of the three.
        vec3 samples = vec3(color.r, texture(tex_chroma, uv + yuv_shift).rg);
        color = vec4(yuv_matrix * (samples + yuv_offset), 1.0);
    }
    if (opaque > 0.5) color.a = 1.0;
    if (color_decode >= 0 && color.a > 0.0) {
        // What a colour means is said of it as it was before it was
        // multiplied by how much of it shows.
        color.rgb = color_convert(color.rgb / color.a) * color.a;
    }
    color *= alpha * effect_show() * masked();
}";

/// Nine samples of a Gaussian in five texture reads, by sampling between
/// texels and letting the bilinear filter do the rest.
pub(super) const BLUR: &str = "
uniform sampler2D tex;
uniform vec2 offset;
in vec2 uv;
in vec2 local;
out vec4 color;
void main() {
    color = texture(tex, uv) * 0.2270270270;
    color += texture(tex, uv + offset * 1.3846153846) * 0.3162162162;
    color += texture(tex, uv - offset * 1.3846153846) * 0.3162162162;
    color += texture(tex, uv + offset * 3.2307692308) * 0.0702702703;
    color += texture(tex, uv - offset * 3.2307692308) * 0.0702702703;
}";

/// Frosted glass: the blurred picture of what is behind it, cut to a box
/// with round corners. With a tint it is more colourful than what is
/// behind it, so that it does not turn grey as the blur averages colours
/// out, and the darker (or, light glass, the lighter) the brighter that
/// is, so that what is written on the glass can be read over anything.
/// Nothing shines through it brighter than plain white.
pub(super) const FROSTED: &str = "
uniform sampler2D tex;
// 0 for none, 1 for dark glass, 2 for light.
uniform float tint;
uniform float alpha;
uniform vec4 rect;
uniform float radius;
in vec2 uv;
in vec2 local;
out vec4 color;
void main() {
    vec3 seen = texture(tex, uv).rgb;
    if (tint > 0.5) {
        float grey = dot(seen, vec3(0.2126, 0.7152, 0.0722));
        seen = clamp(mix(vec3(grey), seen, 1.8), 0.0, 1.0);
        if (tint > 1.5) {
            seen = 1.0 - (1.0 - seen) * (0.3 + 0.7 * grey);
        } else {
            seen *= 1.0 - 0.55 * grey;
        }
    }
    color = vec4(seen, 1.0);
    if (radius > 0.0) {
        vec2 half_size = rect.zw / 2.0;
        float r = min(radius, min(half_size.x, half_size.y));
        vec2 d = abs(local - half_size) - (half_size - r);
        float dist = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r;
        color *= clamp(0.5 - dist, 0.0, 1.0);
    }
    color *= alpha * masked();
}";

pub(super) const SOLID: &str = "
uniform vec4 fill;
uniform vec4 rect;
uniform float radius;
uniform float blur;
// Above nought, only a band this wide along the outline is drawn; below
// it, all but the shape: with a blur, a shadow cast inwards.
uniform float ring;
// A box where none of it is drawn, from its corner; none if empty.
uniform vec4 hole;
in vec2 uv;
in vec2 local;
out vec4 color;
void main() {
    // Distance to the outline of a rounded box, negative inside. With a
    // blur the box is that much smaller than the rectangle drawn.
    vec2 half_size = rect.zw / 2.0;
    vec2 box = half_size - blur;
    float r = min(radius, min(box.x, box.y));
    vec2 d = abs(local - half_size) - (box - r);
    float dist = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r;
    float coverage = 1.0;
    if (blur > 0.0) {
        float t = clamp(0.5 - dist / (2.0 * blur), 0.0, 1.0);
        coverage = t * t * (3.0 - 2.0 * t);
    } else if (radius > 0.0 || ring > 0.0) {
        coverage = clamp(0.5 - dist, 0.0, 1.0);
    }
    if (ring > 0.0) {
        coverage -= clamp(0.5 - dist - ring, 0.0, 1.0);
    } else if (ring < 0.0) {
        coverage = 1.0 - coverage;
    }
    if (hole.z > 0.0) {
        vec2 h = abs(local - hole.xy - hole.zw / 2.0) - hole.zw / 2.0;
        float inside = length(max(h, 0.0)) + min(max(h.x, h.y), 0.0);
        coverage *= clamp(0.5 + inside, 0.0, 1.0);
    }
    color = vec4(fill.rgb * fill.a, fill.a) * coverage * effect_show() * masked();
}";
