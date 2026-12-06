// SPDX-License-Identifier: GPL-3.0-only
//! Uncompressed FLAC: 16-bit PCM in FLAC framing, with every subframe
//! stored "verbatim". The same samples go to every channel.
//!
//! A Cast speaker group passes a FLAC stream on to all of its members and
//! keeps the rooms in sync; a WAV stream plays on the group's leader only
//! (Google Nest Hubs, 2026-12-06). Nothing is compressed here, on purpose:
//! a Nest Hub starts playing after a fixed number of bytes, so a bulky
//! stream starts sooner, and an encoder that compresses would cost code.
//!
//! The stream has a fixed block size. Frame headers spell out the sample
//! rate: a Nest Hub fails at the end of a stream whose frames say "see the
//! stream header" for the rate (code `0000`), though it plays all of it
//! first.

/// Length of [`stream_header`].
pub const STREAM_HEADER_LEN: usize = 42;

/// The stream marker and the one metadata block, for a stream of unknown
/// length at `rate` Hz with 1 or 2 `channels`, in blocks of `block` samples.
pub fn stream_header(rate: u32, channels: u8, block: u16) -> [u8; STREAM_HEADER_LEN] {
    let mut h = [0u8; STREAM_HEADER_LEN];
    h[0..4].copy_from_slice(b"fLaC");
    // Last metadata block, type 0 (STREAMINFO), 34 bytes long.
    h[4..8].copy_from_slice(&[0x80, 0, 0, 34]);
    // Smallest and largest block size. The frame sizes that follow stay 0,
    // which means unknown.
    h[8..10].copy_from_slice(&block.to_be_bytes());
    h[10..12].copy_from_slice(&block.to_be_bytes());
    // 20 bits of sample rate, 3 of channels - 1, 5 of bits per sample - 1,
    // 36 of total samples (0: unknown). The MD5 after them stays 0, which
    // also means unknown.
    let info = (u64::from(rate) << 44) | (u64::from(channels - 1) << 41) | (15 << 36);
    h[18..26].copy_from_slice(&info.to_be_bytes());
    h
}

/// Append one frame holding `samples` on each of 1 or 2 `channels`. `rate`
/// must be a multiple of 10 Hz below 655,360, and `samples` at most 65,536
/// long.
pub fn frame(out: &mut Vec<u8>, number: u32, rate: u32, channels: u8, samples: &[i16]) {
    let start = out.len();
    // Sync code, fixed block size. Then: block size and sample rate follow
    // the frame number as 16-bit fields (codes 0111 and 1110). Then: the
    // channels, each on its own, 16 bits per sample.
    out.extend_from_slice(&[0xFF, 0xF8, 0x7E, ((channels - 1) << 4) | 0x08]);
    push_number(out, number);
    out.extend_from_slice(&(samples.len() as u16).wrapping_sub(1).to_be_bytes());
    out.extend_from_slice(&((rate / 10) as u16).to_be_bytes());
    out.push(crc8(&out[start..]));
    for _channel in 0..channels {
        // Subframe header: verbatim, no wasted bits.
        out.push(0x02);
        for sample in samples {
            out.extend_from_slice(&sample.to_be_bytes());
        }
    }
    let crc = crc16(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// The frame number, in the variable-length code UTF-8 uses.
fn push_number(out: &mut Vec<u8>, n: u32) {
    if n < 0x80 {
        out.push(n as u8);
        return;
    }
    let extra = match n {
        0x80..=0x7FF => 1,
        0x800..=0xFFFF => 2,
        0x1_0000..=0x1F_FFFF => 3,
        0x20_0000..=0x3FF_FFFF => 4,
        _ => 5,
    };
    out.push((0xFF00u32 >> (extra + 1)) as u8 | (n >> (6 * extra)) as u8);
    for i in (0..extra).rev() {
        out.push(0x80 | ((n >> (6 * i)) & 0x3F) as u8);
    }
}

/// CRC-8 with polynomial `x^8 + x^2 + x + 1`, over a frame header.
fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 == 0 { crc << 1 } else { (crc << 1) ^ 0x07 };
        }
    }
    crc
}

/// CRC-16 with polynomial `x^16 + x^15 + x^2 + 1`, over a whole frame.
fn crc16(bytes: &[u8]) -> u16 {
    const TABLE: [u16; 256] = {
        let mut table = [0u16; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = (i as u16) << 8;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 0x8000 == 0 { crc << 1 } else { (crc << 1) ^ 0x8005 };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    bytes.iter().fold(0u16, |crc, byte| (crc << 8) ^ TABLE[usize::from((crc >> 8) as u8 ^ byte)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
    }

    // The expected bytes come from a reference encoder whose output the
    // `flac` command-line tool verified and a Google Nest Hub played.
    #[test]
    fn stream_header_matches_the_reference() {
        assert_eq!(
            hex(&stream_header(96_000, 2, 4)),
            "664c6143800000220004000400000000000017700\
             2f00000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn frames_match_the_reference() {
        let mut out = Vec::new();
        frame(&mut out, 130, 96_000, 2, &[0, 1, -2, 32767]);
        assert_eq!(hex(&out), "fff87e18c28200032580440200000001fffe7fff0200000001fffe7fff2d82");

        out.clear();
        frame(&mut out, 5, 88_200, 2, &[7, -8]);
        assert_eq!(hex(&out), "fff87e18050001227424020007fff8020007fff8fdc7");
    }

    #[test]
    fn mono_matches_the_reference() {
        assert_eq!(
            hex(&stream_header(48_000, 1, 4)),
            "664c614380000022000400040000000000000bb80\
             0f00000000000000000000000000000000000000000"
        );
        let mut out = Vec::new();
        frame(&mut out, 3, 48_000, 1, &[0, 1, -2, 32767]);
        assert_eq!(hex(&out), "fff87e0803000312c0db0200000001fffe7fffac77");
    }

    #[test]
    fn frame_numbers_use_the_utf8_code() {
        for (n, expected) in [
            (0x7F, "7f"),
            (0x80, "c280"),
            (0x7FF, "dfbf"),
            (0x800, "e0a080"),
            (0x1_0000, "f0908080"),
        ] {
            let mut out = Vec::new();
            push_number(&mut out, n);
            assert_eq!(hex(&out), expected, "{n:#x}");
        }
    }
}
