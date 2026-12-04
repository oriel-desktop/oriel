use color::{Curve, PQ_PEAK};

use protocols::wayland::wl_output::Transform::{_90, Normal};

use super::*;

/// A renderer, on machines that have what one takes. The tests that
/// ask for one check that the GPU does to colours what
/// [`Transform::apply`] says, which only a GPU can show.
fn renderer() -> Option<Renderer> {
    let renderer = Renderer::new(None);
    if let Err(err) = &renderer {
        eprintln!("skipped, there is no renderer: {err}");
    }
    renderer.ok()
}

/// A screen that takes HDR10 and shows up to 600 candela per square
/// metre, with plain white at 200.
fn screen() -> Signal {
    Signal::hdr10(200.0, 600.0, 0.005)
}

/// Colours all over what eight bits can say.
fn samples() -> Vec<[u8; 3]> {
    let steps = [0u8, 1, 16, 64, 128, 148, 192, 235, 255];
    let greys = steps.iter().map(|&step| [step; 3]);
    let mixed = steps.iter().flat_map(|&step| {
        [
            [step, 0, 0],
            [0, step, 0],
            [0, 0, step],
            [step, 255 - step, 128],
        ]
    });
    greys.chain(mixed).collect()
}

/// Draws a row of colours that mean `from` into a picture whose
/// colours mean `to` and have room above 1, and reads that back.
fn converted(
    renderer: &mut Renderer,
    row: &[[u8; 3]],
    from: Description,
    to: Description,
) -> Vec<[f32; 3]> {
    converted_in(renderer, row, from, to, None)
}

/// The same, drawn in the middle of an effect if one is given.
fn converted_in(
    renderer: &mut Renderer,
    row: &[[u8; 3]],
    from: Description,
    to: Description,
    effect: Option<Effect>,
) -> Vec<[f32; 3]> {
    let size = Size::new(row.len() as i32, 1);
    let rgba: Vec<u8> = row.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect();
    let texture = renderer.upload_picture(&rgba, size).unwrap();
    let rect = Rect::new(0, 0, size.w, size.h);
    let element = Element::image(1, 1, rect, texture).described(from);
    let element = match effect {
        Some(effect) => element.with_effect(effect),
        None => element,
    };
    let deep = renderer.new_texture(size, None).unwrap();
    unsafe { renderer.allocate_pixels(size, true) };
    let canvas = renderer
        .canvas(deep)
        .expect("sixteen bits can be drawn into");
    renderer.paint(&canvas, &to, Scale::ONE, [0.0; 4], &[element], None, None);
    let mut bytes = vec![0u8; row.len() * 16];
    unsafe {
        let data = glow::PixelPackData::Slice(Some(&mut bytes));
        let gl = &renderer.gl;
        gl.read_pixels(0, 0, size.w, size.h, glow::RGBA, glow::FLOAT, data);
    }
    let floats = bytes.chunks_exact(4);
    let floats: Vec<f32> = floats
        .map(|four| f32::from_ne_bytes(four.try_into().unwrap()))
        .collect();
    floats
        .chunks_exact(4)
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect()
}

/// The GPU's answer to every sample against the arithmetic's.
fn check(from: Description, to: Description) {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let row = samples();
    let transform = Transform::between(&from, &to).expect("there is something to do");
    let drawn = converted(&mut renderer, &row, from, to);
    for (sample, drawn) in row.iter().zip(drawn) {
        let expected = transform.apply(sample.map(|channel| f32::from(channel) / 255.0));
        for (drawn, expected) in drawn.iter().zip(expected) {
            // Sixteen bits as floating point are good for three
            // digits and a bit.
            let within = 2e-3 + expected.abs() * 2e-3;
            assert!(
                (drawn - expected).abs() < within,
                "{sample:?}: {drawn} is not {expected}"
            );
        }
    }
}

#[test]
fn the_gpu_takes_plain_pictures_to_other_primaries() {
    let wide = Description {
        primaries: color::Primaries::DISPLAY_P3,
        ..Description::SRGB
    };
    check(Description::SRGB, wide);
}

#[test]
fn the_gpu_takes_hdr_pictures_to_where_things_are_mixed() {
    check(
        Description::hdr10(203.0, 600.0, 0.005),
        screen().color.blending(),
    );
}

#[test]
fn the_gpu_takes_what_was_mixed_to_the_signal() {
    check(screen().color.blending(), screen().color);
}

#[test]
fn the_gpu_brings_highlights_down_for_a_plain_screen() {
    check(Description::hdr10(203.0, 4000.0, 0.005), Description::SRGB);
}

#[test]
fn the_gpu_leaves_alone_what_means_the_same() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let row = samples();
    let drawn = converted(&mut renderer, &row, Description::SRGB, Description::SRGB);
    for (sample, drawn) in row.iter().zip(drawn) {
        let expected = sample.map(|channel| f32::from(channel) / 255.0);
        assert_eq!(
            drawn.map(|c| (c * 255.0).round()),
            expected.map(|c| c * 255.0)
        );
    }
}

#[test]
fn plain_white_is_sent_as_the_signal_for_it() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let (size, signal) = (Size::new(8, 8), screen());
    let target = renderer.create_target(size, signal).unwrap();
    let mixer = renderer.create_mixer(size, signal, false).unwrap();
    let mixer = mixer.expect("things are not mixed in a signal");
    let white = Element::solid(1, Rect::new(0, 0, 8, 4), [1.0; 4], 0.0);
    renderer.mix(&mixer, Scale::ONE, [0.0; 3], &[white], None, None);
    renderer.encode(&mixer, &target, Scale::ONE, None, Normal);
    let pixels = renderer.read_pixels(&target);
    // Plain white at 200 candela per square metre, in eight of the
    // signal's ten bits; and below it, black.
    let expected = (Curve::Pq.encode(200.0 / PQ_PEAK) * 255.0).round() as i32;
    for channel in &pixels[..3] {
        assert!(
            (i32::from(*channel) - expected).abs() <= 1,
            "{channel} is not {expected}"
        );
    }
    assert_eq!(pixels[7 * 8 * 4..][..3], [0, 0, 0]);

    // Only what is damaged is sent anew.
    let red = Element::solid(1, Rect::new(0, 0, 8, 8), [1.0, 0.0, 0.0, 1.0], 0.0);
    renderer.mix(&mixer, Scale::ONE, [0.0; 3], &[red], None, None);
    let damage = [Rect::new(0, 4, 8, 4)];
    renderer.encode(&mixer, &target, Scale::ONE, Some(&damage), Normal);
    let pixels = renderer.read_pixels(&target);
    assert!(pixels[1] > 100, "the top is still white");
    let bottom = &pixels[7 * 8 * 4..][..3];
    assert!(
        bottom[0] > 100 && bottom[1] < bottom[0],
        "the bottom is red: {bottom:?}"
    );
}

/// Draws elements into a picture of a size whose colours mean `to`
/// and have room above 1, and reads that back.
fn drawn(
    renderer: &mut Renderer,
    size: Size,
    to: Description,
    elements: &[Element],
) -> Vec<[f32; 3]> {
    let deep = renderer.new_texture(size, None).unwrap();
    unsafe { renderer.allocate_pixels(size, true) };
    let canvas = renderer
        .canvas(deep)
        .expect("sixteen bits can be drawn into");
    renderer.paint(
        &canvas,
        &to,
        Scale::ONE,
        [0.1, 0.1, 0.1, 1.0],
        elements,
        None,
        None,
    );
    let mut bytes = vec![0u8; (size.w * size.h) as usize * 16];
    unsafe {
        let data = glow::PixelPackData::Slice(Some(&mut bytes));
        let gl = &renderer.gl;
        gl.read_pixels(0, 0, size.w, size.h, glow::RGBA, glow::FLOAT, data);
    }
    let floats = bytes.chunks_exact(4);
    let floats: Vec<f32> = floats
        .map(|four| f32::from_ne_bytes(four.try_into().unwrap()))
        .collect();
    floats
        .chunks_exact(4)
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect()
}

#[test]
fn a_picture_is_drawn_the_way_round_its_crop_says() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(2, 2);
    let (red, green, blue, white) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3]);
    // Red and green above blue and white.
    let rgba: Vec<u8> = [red, green, blue, white]
        .iter()
        .flat_map(|[r, g, b]| [*r, *g, *b, 255])
        .collect();
    let texture = renderer.upload_picture(&rgba, size).unwrap();
    let mut element = Element::image(1, 1, Rect::new(0, 0, 2, 2), texture);
    // From the top right corner of the picture, across is down it and
    // down is back along it: a quarter turn.
    let ElementKind::Texture { crop, .. } = &mut element.kind else {
        unreachable!("an image is a texture");
    };
    *crop = Crop {
        corner: [1.0, 0.0],
        across: [0.0, 1.0],
        down: [-1.0, 0.0],
    };
    let seen = drawn(&mut renderer, size, Description::SRGB, &[element]);
    let expected =
        [green, white, red, blue].map(|colour| colour.map(|part| f32::from(part) / 255.0));
    assert_eq!(seen, expected);
}

#[test]
fn an_interface_looks_the_same_mixed_for_any_screen() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    // A colourful picture, and over it things it shows through.
    let mut rgba = Vec::new();
    for y in 0..64u32 {
        for x in 0..64u32 {
            rgba.extend([
                (x * 4) as u8,
                (y * 4) as u8,
                ((x * 7 + y * 13) % 256) as u8,
                255,
            ]);
        }
    }
    let picture = renderer.upload_picture(&rgba, size).unwrap();
    let elements = vec![
        Element::image(1, 1, Rect::new(0, 0, 64, 64), picture),
        Element::solid(2, Rect::new(4, 4, 24, 24), [1.0, 0.0, 0.0, 0.5], 0.0),
        Element::solid(3, Rect::new(36, 4, 24, 24), [1.0, 1.0, 1.0, 0.3], 0.0),
        Element::solid(4, Rect::new(4, 36, 24, 24), [0.0, 0.4, 1.0, 0.7], 6.0),
        Element::shadow(5, Rect::new(40, 40, 16, 16), [0.0, 0.0, 0.0, 0.6], 4.0, 6),
        Element::backdrop(6, Rect::new(20, 20, 24, 24), 8.0, false),
        Element::backdrop(7, Rect::new(44, 20, 16, 24), 8.0, true),
        Element::blurred(8, Rect::new(4, 44, 16, 16), 8.0),
        Element::backdrop(9, Rect::new(24, 46, 16, 16), 8.0, false).rounded(4.0),
    ];
    let plain = drawn(&mut renderer, size, Description::SRGB, &elements);
    let mixed = drawn(&mut renderer, size, screen().color.blending(), &elements);
    for (index, (plain, mixed)) in plain.iter().zip(&mixed).enumerate() {
        for (plain, mixed) in plain.iter().zip(mixed) {
            // Mixed in the screen's own primaries instead, these are
            // off by up to a fifth of the way from black to white.
            let (x, y) = (index % 64, index / 64);
            assert!(
                (plain - mixed).abs() < 1e-3,
                "at {x},{y}: {plain} is not {mixed}"
            );
        }
    }
}

#[test]
fn glass_shows_only_in_its_parts() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    // Stripes of black and white, two pixels each.
    let rgba: Vec<u8> = (0..64 * 64)
        .map(|pixel| if pixel % 64 % 4 < 2 { 0 } else { 255 })
        .flat_map(|level| [level, level, level, 255])
        .collect();
    let picture = renderer.upload_picture(&rgba, size).unwrap();
    let all = Rect::new(0, 0, 64, 64);
    let parts = vec![Rect::new(0, 0, 64, 16), Rect::new(16, 16, 32, 32)];
    let elements = vec![
        Element::image(1, 1, all, picture),
        Element::blurred(2, all, 8.0).in_parts(parts.clone()),
    ];
    let seen = drawn(&mut renderer, size, Description::SRGB, &elements);
    for (index, pixel) in seen.iter().enumerate() {
        let (x, y) = ((index % 64) as i32, (index / 64) as i32);
        let glass = parts.iter().any(|part| part.contains(x, y));
        let sharp = pixel[0] < 0.01 || pixel[0] > 0.99;
        assert_eq!(sharp, !glass, "at {x},{y}: {pixel:?}");
    }
}

#[test]
fn a_window_s_shadow_is_not_under_the_window() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    // A window of nothing but glass, casting a shadow down.
    let window = Rect::new(16, 16, 32, 24);
    let elements = vec![
        Element::solid(1, Rect::new(0, 0, 64, 64), [1.0, 1.0, 1.0, 1.0], 0.0),
        Element::shadow(2, window.translate(0, 6), [0.0, 0.0, 0.0, 0.6], 4.0, 8).holed(window),
    ];
    let seen = drawn(&mut renderer, size, Description::SRGB, &elements);
    let at = |x: usize, y: usize| seen[y * 64 + x][0];
    for (x, y) in [(17, 17), (32, 28), (46, 38), (17, 38)] {
        assert!(at(x, y) > 0.99, "under the window at {x},{y}: {}", at(x, y));
    }
    // Below it, and to its sides, there is still a shadow.
    assert!(at(32, 42) < 0.8, "{}", at(32, 42));
    assert!(at(13, 32) < 0.9, "{}", at(13, 32));
}

#[test]
fn a_shadow_cast_inwards_is_darkest_at_the_edges_and_gone_in_the_middle() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    let all = Rect::new(0, 0, 64, 64);
    let elements = vec![
        Element::solid(1, all, [1.0, 1.0, 1.0, 1.0], 0.0),
        Element::inner_shadow(2, all, [0.0, 0.0, 0.0, 1.0], 0.0, 16.0),
    ];
    let seen = drawn(&mut renderer, size, Description::SRGB, &elements);
    let at = |x: usize, y: usize| seen[y * 64 + x][0];
    assert!(at(0, 32) < 0.1, "{}", at(0, 32));
    assert!(at(32, 0) < 0.1, "{}", at(32, 0));
    // Lighter going in, and nothing of it past how far it reaches.
    assert!(at(0, 32) < at(6, 32) && at(6, 32) < at(12, 32));
    assert!(at(20, 32) > 0.99 && at(32, 32) > 0.99, "{}", at(20, 32));
}

#[test]
fn frosted_glass_is_round_at_its_corners() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    // Stripes of black and white, two pixels each, which the blur turns
    // grey wherever the glass is.
    let rgba: Vec<u8> = (0..64 * 64)
        .map(|pixel| if pixel % 64 % 4 < 2 { 0 } else { 255 })
        .flat_map(|level| [level, level, level, 255])
        .collect();
    let picture = renderer.upload_picture(&rgba, size).unwrap();
    let all = Rect::new(0, 0, 64, 64);
    let elements = vec![
        Element::image(1, 1, all, picture),
        Element::blurred(2, Rect::new(8, 8, 48, 48), 8.0).rounded(12.0),
    ];
    let seen = drawn(&mut renderer, size, Description::SRGB, &elements);
    let sharp = |x: usize, y: usize| {
        let pixel = seen[y * 64 + x];
        pixel[0] < 0.01 || pixel[0] > 0.99
    };
    // Outside the glass and in the very corner of its rectangle the
    // stripes show as they are; in the middle and along its edges,
    // blurred.
    for (x, y) in [(4, 4), (8, 8), (9, 9), (55, 55)] {
        assert!(sharp(x, y), "at {x},{y}: {:?}", seen[y * 64 + x]);
    }
    for (x, y) in [(32, 32), (8, 32), (32, 8), (20, 20)] {
        assert!(!sharp(x, y), "at {x},{y}: {:?}", seen[y * 64 + x]);
    }
}

#[test]
fn glass_that_is_cut_off_takes_in_nothing_beyond_where_it_is_cut() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(64, 64);
    // White on the left, black on the right.
    let rgba: Vec<u8> = (0..64 * 64)
        .map(|pixel| if pixel % 64 < 32 { 255 } else { 0 })
        .flat_map(|level| [level, level, level, 255])
        .collect();
    let picture = renderer.upload_picture(&rgba, size).unwrap();
    let all = Rect::new(0, 0, 64, 64);
    let mut glass = Element::blurred(2, Rect::new(8, 8, 32, 48), 8.0);
    glass.clip = Some(Rect::new(0, 0, 32, 64));
    let elements = vec![Element::image(1, 1, all, picture), glass];
    let seen = drawn(&mut renderer, size, Description::SRGB, &elements);
    // Up to where it is cut off, the black beyond does not darken it.
    for x in [8, 20, 31] {
        let pixel = seen[32 * 64 + x];
        assert!(pixel[0] > 0.99, "at {x}: {pixel:?}");
    }
}

/// A buffer of video all of one colour, as a texture: eight bits to
/// a sample or ten, in the two planes decoders make. `None` on
/// machines that will not make one.
///
/// Nothing here hands out buffers of video, so one of plain numbers,
/// half again as tall as the picture, is said to be one: brightness
/// first, the colour of every four pixels below.
fn video(renderer: &mut Renderer, deep: bool, [luma, blue, red]: [u16; 3]) -> Option<Texture> {
    let (layout, format, bytes) = match deep {
        true => (gbm::Format::R16, &format::P010, 2),
        false => (gbm::Format::R8, &format::NV12, 1),
    };
    let flags = gbm::BufferObjectFlags::LINEAR;
    let made = renderer
        .gbm
        .create_buffer_object::<()>(16, 24, layout, flags);
    let mut bo = made.ok()?;
    let written = bo.map_mut(0, 0, 16, 24, |map| {
        let stride = map.stride() as usize;
        let buffer = map.buffer_mut();
        for y in 0..24 {
            for x in 0..16 {
                let value = match (y < 16, x % 2) {
                    (true, _) => luma,
                    (false, 0) => blue,
                    (false, _) => red,
                };
                let at = y * stride + x * bytes;
                match deep {
                    // Ten bits lie in the upper end of sixteen.
                    true => buffer[at..at + 2].copy_from_slice(&(value << 6).to_le_bytes()),
                    false => buffer[at] = value as u8,
                }
            }
        }
    });
    written.ok()?;
    let fd = bo.fd().ok()?;
    let stride = bo.stride();
    let plane = |offset| DmabufPlane {
        fd: fd.as_fd(),
        offset,
        stride,
    };
    let planes = [plane(0), plane(stride * 16)];
    let modifier: u64 = bo.modifier().into();
    let texture = renderer.import_dmabuf(Size::new(16, 16), format, modifier, &planes);
    texture.ok()
}

/// Red, green and blue of a colour of video, by the figures of the
/// standards, written out apart from [`Yuv::to_rgb`].
fn reconstructed(deep: bool, [luma, blue, red]: [u16; 3], yuv: Yuv) -> [f32; 3] {
    // In the steps of eight bits, which the standards count in.
    let (steps, most) = if deep {
        (4.0, 1023.0 / 4.0)
    } else {
        (1.0, 255.0)
    };
    let (black, bright, coloured) = match yuv.full {
        true => (0.0, most, most),
        false => (16.0, 219.0, 224.0),
    };
    let y = (f32::from(luma) / steps - black) / bright;
    let cb = (f32::from(blue) / steps - 128.0) / coloured;
    let cr = (f32::from(red) / steps - 128.0) / coloured;
    let (kr, kb) = match yuv.matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        YuvMatrix::Bt2020 => (0.2627, 0.0593),
        YuvMatrix::Smpte240 => (0.212, 0.087),
        YuvMatrix::Fcc => (0.30, 0.11),
    };
    let (r, b) = (y + 2.0 * (1.0 - kr) * cr, y + 2.0 * (1.0 - kb) * cb);
    [r, (y - kr * r - kb * b) / (1.0 - kr - kb), b]
}

#[test]
fn video_is_read_by_the_matrix_and_the_range_it_is_said_to_have() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let size = Size::new(16, 16);
    // A grey, and something strongly coloured, in eight bits and
    // ten; and what is plain white in HDR10, which must have no
    // colour to it at all.
    let colours = [
        (false, [126, 128, 128]),
        (false, [126, 90, 240]),
        (true, [504, 360, 960]),
        (true, [573, 512, 512]),
    ];
    let matrices = [
        YuvMatrix::Bt601,
        YuvMatrix::Bt709,
        YuvMatrix::Bt2020,
        YuvMatrix::Fcc,
    ];
    for (deep, colour) in colours {
        let Some(texture) = video(&mut renderer, deep, colour) else {
            eprintln!("skipped, no buffer of video can be made here");
            return;
        };
        for matrix in matrices {
            for full in [false, true] {
                let yuv = Yuv {
                    matrix,
                    full,
                    between: (false, true),
                };
                let rect = Rect::new(0, 0, 16, 16);
                let element = Element::image(1, 1, rect, texture.clone()).read_as(yuv);
                let shown = drawn(&mut renderer, size, Description::SRGB, &[element]);
                let expected = reconstructed(deep, colour, yuv);
                for (shown, expected) in shown[8 * 16 + 8].iter().zip(expected) {
                    // Sixteen bits as floating point are good for
                    // three digits and a bit.
                    let within = 1e-3 + expected.abs() * 1e-3;
                    let off = (shown - expected).abs();
                    assert!(
                        off < within,
                        "{colour:?} as {yuv:?}: {shown} is not {expected}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_plain_screen_needs_no_mixer() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    let mixer = renderer
        .create_mixer(Size::new(8, 8), Signal::SDR, false)
        .unwrap();
    assert!(mixer.is_none());
}

#[test]
fn a_turned_screen_gets_the_picture_turned() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    // Seen 8 wide and 4 high; the monitor stands on its side, and its
    // buffers are 4 wide and 8 high.
    let target = renderer
        .create_target(Size::new(4, 8), Signal::SDR)
        .unwrap();
    let mixer = renderer
        .create_mixer(Size::new(8, 4), Signal::SDR, true)
        .unwrap();
    let mixer = mixer.expect("a turned picture is turned in a mixer");
    let red = Element::solid(1, Rect::new(0, 0, 2, 2), [1.0, 0.0, 0.0, 1.0], 0.0);
    renderer.mix(&mixer, Scale::ONE, [0.0; 3], &[red], None, None);
    renderer.encode(&mixer, &target, Scale::ONE, None, _90);
    let at = |pixels: &[u8], x: usize, y: usize| {
        <[u8; 3]>::try_from(&pixels[(y * 4 + x) * 4..][..3]).unwrap()
    };
    let pixels = renderer.read_pixels(&target);
    // Turned clockwise, the top left corner is at the top right.
    assert_eq!(at(&pixels, 3, 0), [255, 0, 0]);
    assert_eq!(at(&pixels, 0, 0), [0, 0, 0]);

    // Only what is damaged is turned anew: the bottom right corner of
    // what is seen, which is the bottom left of the buffer.
    let green = Element::solid(1, Rect::new(0, 0, 8, 4), [0.0, 1.0, 0.0, 1.0], 0.0);
    renderer.mix(&mixer, Scale::ONE, [0.0; 3], &[green], None, None);
    let damage = [Rect::new(6, 2, 2, 2)];
    renderer.encode(&mixer, &target, Scale::ONE, Some(&damage), _90);
    let pixels = renderer.read_pixels(&target);
    assert_eq!(at(&pixels, 0, 7), [0, 255, 0]);
    assert_eq!(at(&pixels, 3, 0), [255, 0, 0]);
    assert_eq!(at(&pixels, 0, 0), [0, 0, 0]);
}

#[test]
fn blur_passes_add_up_to_what_was_asked_for() {
    for sigma in [1.75, 2.0, 6.0, 12.0, 40.0] {
        let spreads = blur_spreads(sigma);
        assert!(spreads.len() <= BLUR_PASSES);
        // Variances add, and each pass has the kernel's times its spread.
        let reached = spreads.iter().map(|s| s * s).sum::<f32>().sqrt() * BLUR_SIGMA;
        assert!((reached - sigma).abs() < 0.1, "{sigma}: {spreads:?}");
        // The first pass skips nothing.
        assert!(spreads[0] <= 1.0);
    }
}

#[test]
fn what_is_drawn_in_an_effect_keeps_its_colours() {
    use crate::effect::{BUILTIN, EffectId};
    let Some(mut renderer) = renderer() else {
        return;
    };
    let row = samples();
    let (from, to) = (Description::SRGB, screen().color.blending());
    let plain = converted(&mut renderer, &row, from, to);
    // Every effect there is, at the moment it is all but over: what is
    // in it looks as it does in none.
    for (at, known) in BUILTIN.iter().enumerate() {
        let id = EffectId(at as u16);
        renderer.compile_effect(id, known.shader).unwrap();
        let effect = Effect {
            id,
            time: 0.9999,
            leaving: false,
            frame: Rect::new(0, 0, row.len() as i32, 1),
            growth: known.growth,
            shift: known.shift,
        };
        let drawn = converted_in(&mut renderer, &row, from, to, Some(effect));
        for (drawn, plain) in drawn.iter().zip(&plain) {
            for (drawn, plain) in drawn.iter().zip(plain) {
                assert!(
                    (drawn - plain).abs() < 1e-2,
                    "{}: {drawn} is not {plain}",
                    known.name
                );
            }
        }
    }
    // A shader that is none is said so, and leaves things as they were.
    assert!(renderer.compile_effect(EffectId(9), "nothing").is_err());
}

#[test]
fn a_part_drawn_anew_at_a_scale_that_is_no_whole_number_is_as_if_all_were() {
    let Some(mut renderer) = renderer() else {
        return;
    };
    // Edges that fall within physical pixels, to either side of their
    // middle.
    let scale: Scale = "1.25".parse().unwrap();
    let columns = [
        Rect::new(0, 0, 1, 2),
        Rect::new(1, 0, 5, 2),
        Rect::new(6, 0, 3, 2),
    ];
    let colors = [
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    ];
    let scene = |changed: Option<usize>| -> Vec<Element> {
        let column = |(index, (rect, color)): (usize, (&Rect, &[f32; 4]))| {
            let color = if changed == Some(index) {
                [1.0; 4]
            } else {
                *color
            };
            Element::solid(index as u64 + 1, *rect, color, 0.0)
        };
        columns
            .iter()
            .zip(&colors)
            .enumerate()
            .map(column)
            .collect()
    };
    let size = scale.cover(Rect::new(0, 0, 9, 2)).size();
    let to = Description::SRGB;
    let background = [0.0, 0.0, 0.0, 1.0];
    for (changed, column) in columns.iter().enumerate() {
        let whole = renderer.create_offscreen(size).unwrap();
        let all = renderer.render_offscreen(&whole, scale, background, &scene(Some(changed)));
        let partly = renderer.create_offscreen(size).unwrap();
        renderer.render_offscreen(&partly, scale, background, &scene(None));
        let damage = damage::fringed(vec![*column], scale);
        let elements = scene(Some(changed));
        renderer.paint(
            &partly.0,
            &to,
            scale,
            background,
            &elements,
            Some(&damage),
            None,
        );
        assert_eq!(renderer.read(&partly.0), all, "column {changed}");
    }
}

#[test]
fn a_picture_is_not_read_past_the_pixels_there_are() {
    let size = Size::new(3, 2);
    // Two rows of three pixels, a row every 16 bytes: the last row ends
    // with its last pixel.
    assert!(fills(&[0; 28], size, 16, 4));
    assert!(!fills(&[0; 27], size, 16, 4));
    assert!(fills(&[0; 24], size, 12, 4));
    // Rows that are closer together than they are long.
    assert!(!fills(&[0; 64], size, 8, 4));
    // Nothing is read of a picture with nothing in it.
    assert!(fills(&[], Size::new(0, 5), 0, 4));
    assert!(!fills(&[0; 64], Size::new(i32::MAX, i32::MAX), i32::MAX, 8));
}

#[test]
fn a_frame_handed_over_without_waiting_says_when_the_gpu_is_done() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let Some(mut renderer) = renderer() else {
        return;
    };
    let target = renderer
        .create_target(Size::new(64, 64), Signal::SDR)
        .unwrap();
    renderer.render(&target, Scale::ONE, [0.2, 0.4, 0.6], &[], None, None);
    let Some(fence) = renderer.fence() else {
        eprintln!("skipped, the driver makes no sync files");
        return;
    };
    assert!(
        renderer.drawing().borrow().is_some(),
        "kept for buffers to wait on"
    );
    let mut fds = [PollFd::new(&fence, PollFlags::IN)];
    let second = Timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    assert_eq!(poll(&mut fds, Some(&second)).unwrap(), 1, "the GPU is done");
    renderer.finish();
    assert!(
        renderer.drawing().borrow().is_none(),
        "nothing left to wait on"
    );
}

#[test]
fn what_cuts_an_element_goes_along_when_it_moves() {
    // An output to the right of another draws what is on it moved by
    // its place on the desktop: the box it fades towards has to go too.
    let band = Rect::new(2000, 300, 800, 200);
    let element = Element::solid(1, band, [1.0; 4], 0.0)
        .fading(band, 64.0)
        .cut_round(band, 12.0)
        .moved(-1920, 0);
    let there = Rect::new(80, 300, 800, 200);
    assert_eq!(element.mask.fade, Some((there, 64.0)));
    assert_eq!(element.mask.round, Some((there, 12.0)));
}

#[test]
fn glass_shows_the_picture_kept_of_what_was_behind_it_until_that_is_old() {
    use std::time::Instant;

    use super::glass::LIMIT;

    let Some(mut renderer) = renderer() else {
        return;
    };
    let all = Rect::new(0, 0, 64, 64);
    let scene = |color: [f32; 4]| {
        vec![
            Element::solid(1, all, color, 0.0),
            Element::blurred(2, Rect::new(16, 16, 32, 32), 4.0),
        ]
    };
    let (red, blue) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
    let picture = renderer.create_offscreen(all.size()).unwrap();
    let glasses = Glasses::default();
    // A frame in which all that is behind the glass is another colour:
    // what shows in the middle of the glass, and beside it.
    let mut frame = |color: [f32; 4], now: Instant| {
        let elements = scene(color);
        let mut changes = vec![(Some(0), all)];
        glasses.plan(&elements, &mut changes, now);
        let damage: Vec<Rect> = changes.into_iter().map(|(_, part)| part).collect();
        let (to, black) = (Description::SRGB, [0.0, 0.0, 0.0, 1.0]);
        let (damage, kept) = (Some(&damage[..]), Some(&glasses));
        renderer.paint(&picture.0, &to, Scale::ONE, black, &elements, damage, kept);
        let pixels = renderer.read(&picture.0);
        let at = |x: usize, y: usize| pixels[(y * 64 + x) * 4..][..3].to_vec();
        (at(32, 32), at(4, 4))
    };
    let start = Instant::now();
    assert_eq!(frame(red, start), (vec![255, 0, 0], vec![255, 0, 0]));
    // Soon after, the glass shows what it did.
    let soon = frame(blue, start + LIMIT / 2);
    assert_eq!(soon, (vec![255, 0, 0], vec![0, 0, 255]));
    assert!(glasses.deadline(Instant::now()).is_some());
    let late = frame(blue, Instant::now() + LIMIT);
    assert_eq!(late, (vec![0, 0, 255], vec![0, 0, 255]));
    assert_eq!(glasses.deadline(Instant::now()), None);
}
