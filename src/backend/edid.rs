//! What a monitor says of itself: which one it is, and what it can do as
//! far as HDR goes.
//!
//! A monitor describes itself in a block of bytes, its EDID, which the
//! kernel hands on as it is. Who made it and which of them it is are in
//! the first block. Of the rest only two entries are read here: the one
//! that says which colours the monitor takes a signal in, and the one that
//! says which curves it knows and how bright it gets. Both are in the
//! extension that CTA-861 defines.

use super::Range;

/// A block is this long, and so is every extension after it.
const BLOCK: usize = 128;
const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
/// The tag of the extension of CTA-861.
const CTA: u8 = 0x02;
/// The tag of an entry that says in its first byte what it is.
const EXTENDED: u8 = 7;
/// What such an entry can be.
const COLORIMETRY: u8 = 0x05;
const HDR_STATIC_METADATA: u8 = 0x06;
/// In the colorimetry entry: the monitor takes RGB in BT.2020 primaries.
const BT2020_RGB: u8 = 1 << 7;
/// In the HDR entry: the monitor knows the perceptual quantizer.
const PQ: u8 = 1 << 2;
/// A monitor that knows the curve and does not say how bright it gets is
/// taken to reach what the least of the HDR labels asks for.
const UNSAID_PEAK: f32 = 400.0;
const UNSAID_MIN: f32 = 0.1;

/// Where the four descriptions of the first block start, each this long.
const DESCRIPTORS: [usize; 4] = [54, 72, 90, 108];
const DESCRIPTOR: usize = 18;
/// What a description that is text can be of.
const SERIAL: u8 = 0xff;
const NAME: u8 = 0xfc;

/// The text of the description of a kind in the first block, if it has
/// one: it ends at a line feed and is filled up with spaces.
fn text(edid: &[u8], kind: u8) -> Option<String> {
    let descriptors = DESCRIPTORS.iter().map(|&at| &edid[at..at + DESCRIPTOR]);
    let mut texts = descriptors.filter(|said| said[..3] == [0, 0, 0] && said[3] == kind);
    let said = &texts.next()?[5..];
    let end = said.iter().position(|&byte| byte == b'\n');
    let said = &said[..end.unwrap_or(said.len())];
    let plain = |byte: &u8| byte.is_ascii_graphic() || *byte == b' ';
    let text: String = said
        .iter()
        .filter(|byte| plain(byte))
        .map(|&b| b as char)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Which monitor it is, as far as it says: who made it, in the three
/// letters makers are registered by, what it is called, and its serial
/// number where it has one. Two of the same make that have none say the
/// same.
pub fn identity(edid: &[u8]) -> Option<String> {
    if edid.len() < BLOCK || edid[..8] != HEADER {
        return None;
    }
    // Three letters of five bits each, counted from A as one.
    let packed = u16::from_be_bytes([edid[8], edid[9]]);
    let letter = |shift: u16| (b'A' - 1 + ((packed >> shift) & 0x1f) as u8) as char;
    let maker: String = [letter(10), letter(5), letter(0)].into_iter().collect();
    if !maker.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return None;
    }
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    let model = text(edid, NAME).unwrap_or_else(|| format!("{product:04X}"));
    let number = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);
    let serial = text(edid, SERIAL).or_else(|| (number != 0).then(|| number.to_string()));
    Some(match serial {
        Some(serial) => format!("{maker} {model} {serial}"),
        None => format!("{maker} {model}"),
    })
}

/// The entries of the CTA extensions, each as its tag and what is in it.
fn entries(edid: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let blocks = edid.chunks_exact(BLOCK).skip(1);
    blocks.filter(|block| block[0] == CTA).flat_map(|block| {
        // Entries start after four bytes and end where the timings
        // begin, which the third byte says.
        let end = usize::from(block[2]).clamp(4, BLOCK);
        let mut rest = &block[4..end];
        std::iter::from_fn(move || {
            let (&head, body) = rest.split_first()?;
            let length = usize::from(head & 0x1f);
            let body = body.get(..length)?;
            rest = &rest[1 + length..];
            Some((head >> 5, body))
        })
    })
}

/// How bright and how dark the monitor gets when it is sent HDR10, if it
/// takes that at all: BT.2020 primaries and the perceptual quantizer.
pub fn hdr_range(edid: &[u8]) -> Option<Range> {
    if edid.len() < BLOCK || edid[..8] != HEADER {
        return None;
    }
    let extended = |wanted: u8| {
        let mut found = entries(edid).filter_map(move |(tag, body)| {
            let (&kind, body) = body.split_first()?;
            (tag == EXTENDED && kind == wanted).then_some(body)
        });
        found.next()
    };
    let colors = extended(COLORIMETRY)?;
    let hdr = extended(HDR_STATIC_METADATA)?;
    if colors.first()? & BT2020_RGB == 0 || hdr.first()? & PQ == 0 {
        return None;
    }
    // How bright it gets, as steps of a thirty-second of a doubling from
    // 50; and how dark, as a part of that. Zero is nothing said.
    let said = |index: usize| hdr.get(index).copied().filter(|&code| code != 0);
    let peak = said(2).map(|code| 50.0 * 2f32.powf(f32::from(code) / 32.0));
    let peak = peak.unwrap_or(UNSAID_PEAK);
    let min = said(4).map(|code| peak * (f32::from(code) / 255.0).powi(2) / 100.0);
    Some(Range {
        peak,
        min: min.unwrap_or(UNSAID_MIN),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An EDID with one CTA extension that holds the entries given, each
    /// as its tag and what is in it.
    fn edid(entries: &[(u8, &[u8])]) -> Vec<u8> {
        let mut bytes = vec![0u8; BLOCK * 2];
        bytes[..8].copy_from_slice(&HEADER);
        bytes[126] = 1;
        bytes[BLOCK] = CTA;
        bytes[BLOCK + 1] = 3;
        let mut at = BLOCK + 4;
        for (tag, body) in entries {
            bytes[at] = tag << 5 | body.len() as u8;
            bytes[at + 1..][..body.len()].copy_from_slice(body);
            at += 1 + body.len();
        }
        bytes[BLOCK + 2] = (at - BLOCK) as u8;
        bytes
    }

    /// Writes a description that is text into the first block.
    fn describe(edid: &mut [u8], slot: usize, kind: u8, text: &[u8]) {
        let said = &mut edid[DESCRIPTORS[slot]..][..DESCRIPTOR];
        said[..5].copy_from_slice(&[0, 0, 0, kind, 0]);
        said[5..].fill(b' ');
        said[5..5 + text.len()].copy_from_slice(text);
        if text.len() < 13 {
            said[5 + text.len()] = b'\n';
        }
    }

    #[test]
    fn a_monitor_says_which_one_it_is() {
        let mut bytes = edid(&[]);
        // "DEL", product 0xA0D2, and a serial number that is only that.
        bytes[8..16].copy_from_slice(&[0x10, 0xac, 0xd2, 0xa0, 0x39, 0x30, 0x00, 0x00]);
        assert_eq!(identity(&bytes).as_deref(), Some("DEL A0D2 12345"));
        // What it is called and its serial number, as it writes them.
        describe(&mut bytes, 2, NAME, b"DELL U2720Q");
        describe(&mut bytes, 3, SERIAL, b"7XK1234567890");
        let named = identity(&bytes);
        assert_eq!(named.as_deref(), Some("DEL DELL U2720Q 7XK1234567890"));
        // A panel that is built in mostly says neither.
        bytes[12..16].fill(0);
        describe(&mut bytes, 3, 0xfe, b"B140HAN");
        assert_eq!(identity(&bytes).as_deref(), Some("DEL DELL U2720Q"));
        // No maker, no monitor to tell from another.
        bytes[8..10].fill(0);
        assert_eq!(identity(&bytes), None);
        assert_eq!(identity(&[]), None);
        assert_eq!(identity(&[0xff; 300]), None);
    }

    #[test]
    fn a_monitor_that_takes_hdr10_says_how_bright_it_gets() {
        // What the panel this was written on says of itself.
        let entries: [(u8, &[u8]); 3] = [
            (2, &[0x10, 0x1f]),
            (EXTENDED, &[COLORIMETRY, 0x80, 0x00]),
            (
                EXTENDED,
                &[HDR_STATIC_METADATA, 0x05, 0x01, 0x74, 0x60, 0x07],
            ),
        ];
        let range = hdr_range(&edid(&entries)).unwrap();
        assert!((range.peak - 616.9).abs() < 0.5, "{}", range.peak);
        assert!((range.min - 0.00465).abs() < 1e-4, "{}", range.min);
    }

    #[test]
    fn a_monitor_that_knows_the_curve_and_no_more_is_taken_to_be_dim() {
        let entries: [(u8, &[u8]); 2] = [
            (EXTENDED, &[COLORIMETRY, 0x80, 0x00]),
            (EXTENDED, &[HDR_STATIC_METADATA, 0x05, 0x01]),
        ];
        let range = hdr_range(&edid(&entries)).unwrap();
        assert_eq!((range.peak, range.min), (UNSAID_PEAK, UNSAID_MIN));
    }

    #[test]
    fn a_monitor_needs_both_the_curve_and_the_colours() {
        let colors: (u8, &[u8]) = (EXTENDED, &[COLORIMETRY, 0x80, 0x00]);
        let narrow: (u8, &[u8]) = (EXTENDED, &[COLORIMETRY, 0x00, 0x00]);
        let hdr: (u8, &[u8]) = (EXTENDED, &[HDR_STATIC_METADATA, 0x05, 0x01, 0x74]);
        // Only what came before HDR, and the curve of broadcasts.
        let hlg: (u8, &[u8]) = (EXTENDED, &[HDR_STATIC_METADATA, 0x09, 0x01, 0x74]);
        assert!(hdr_range(&edid(&[colors, hdr])).is_some());
        assert!(hdr_range(&edid(&[colors])).is_none());
        assert!(hdr_range(&edid(&[hdr])).is_none());
        assert!(hdr_range(&edid(&[narrow, hdr])).is_none());
        assert!(hdr_range(&edid(&[colors, hlg])).is_none());
        assert!(hdr_range(&edid(&[])).is_none());
    }

    #[test]
    fn bytes_that_are_no_edid_say_nothing_and_break_nothing() {
        assert!(hdr_range(&[]).is_none());
        assert!(hdr_range(&[0xff; 300]).is_none());
        // Every way a description can be cut short or lie about lengths.
        let entries: [(u8, &[u8]); 2] = [
            (EXTENDED, &[COLORIMETRY, 0x80, 0x00]),
            (
                EXTENDED,
                &[HDR_STATIC_METADATA, 0x05, 0x01, 0x74, 0x60, 0x07],
            ),
        ];
        let whole = edid(&entries);
        for length in 0..whole.len() {
            let _ = hdr_range(&whole[..length]);
            let _ = identity(&whole[..length]);
        }
        let mut state = 0x2545_f491u32;
        for _ in 0..20_000 {
            let mut bytes = whole.clone();
            for _ in 0..4 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = BLOCK + (state >> 8) as usize % BLOCK;
                bytes[at] = (state >> 24) as u8;
                bytes[8 + (state >> 4) as usize % (BLOCK - 8)] = (state >> 16) as u8;
            }
            let _ = hdr_range(&bytes);
            let _ = identity(&bytes);
        }
    }
}
