//! Sound as it passes through a pipe or a socket: 16-bit little-endian stereo
//! at the mixer's rate, read into and made from the floats the mixer works in.

use crate::clock::AUDIO_RATE;

/// What ffmpeg is told to write such sound as, before naming where to.
pub fn s16_args() -> [String; 6] {
    ["-f", "s16le", "-ar", &AUDIO_RATE.to_string(), "-ac", "2"].map(String::from)
}

/// The same with all the channels the filter before it gives.
pub fn s16_every_args() -> [String; 4] {
    ["-f", "s16le", "-ar", &AUDIO_RATE.to_string()].map(String::from)
}

/// One sample as a float, full scale being 1.
pub fn from_s16(sample: i16) -> f32 {
    sample as f32 / 32768.0
}

/// One sample as 16 bits, clipped at full scale.
pub fn to_s16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// Adds the samples of `bytes` to `out`; a last odd byte is left out.
pub fn read_s16le(bytes: &[u8], out: &mut Vec<f32>) {
    out.extend(bytes.as_chunks::<2>().0.iter().map(|b| from_s16(i16::from_le_bytes(*b))));
}

/// Adds the bytes of `samples` to `out`.
pub fn write_s16le(samples: &[f32], out: &mut Vec<u8>) {
    out.extend(samples.iter().flat_map(|v| to_s16(*v).to_le_bytes()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_out_of_range_is_clipped_not_wrapped() {
        assert_eq!(to_s16(1.5), i16::MAX);
        assert_eq!(to_s16(-1.5), -i16::MAX, "the same full scale both ways");
        let mut bytes = Vec::new();
        write_s16le(&[0.5, -0.25, 2.0], &mut bytes);
        let mut back = Vec::new();
        read_s16le(&bytes, &mut back);
        assert_eq!(back.len(), 3);
        assert!((back[0] - 0.5).abs() < 1e-4 && (back[1] + 0.25).abs() < 1e-4, "{back:?}");
        assert!(back[2] > 0.999, "{back:?}");
    }
}
