//! The smallest WAV writer whisper.cpp accepts: mono, 16-bit PCM.
//!
//! Hand-rolled rather than a crate because the format is a fixed 44-byte
//! header and nothing else; whisper.cpp resamples whatever rate it gets to
//! 16 kHz on its side, so the device's native rate goes through untouched.

/// Encodes mono `f32` samples in `[-1, 1]` as a 16-bit PCM WAV file.
/// Out-of-range samples are clipped rather than wrapped — wrapping turns a
/// loud syllable into a burst of noise.
pub fn encode_pcm16_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    const CHANNELS: u16 = 1;
    const BITS: u16 = 16;
    let block_align = CHANNELS * BITS / 8;
    let byte_rate = sample_rate * u32::from(block_align);
    let data_len = (samples.len() * usize::from(block_align)) as u32;

    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let clipped = sample.clamp(-1.0, 1.0);
        out.extend_from_slice(&((clipped * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn u16_at(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
    }

    #[test]
    fn header_describes_mono_pcm16_at_the_given_rate() {
        let wav = encode_pcm16_mono(&[0.0; 480], 48_000);

        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u16_at(&wav, 20), 1, "format tag must be PCM");
        assert_eq!(u16_at(&wav, 22), 1, "mono");
        assert_eq!(u32_at(&wav, 24), 48_000);
        assert_eq!(u32_at(&wav, 28), 96_000, "byte rate = rate * 2 bytes");
        assert_eq!(u16_at(&wav, 34), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32_at(&wav, 40), 960, "data length = samples * 2");
        assert_eq!(u32_at(&wav, 4), 36 + 960, "RIFF length = everything after the first 8 bytes");
        assert_eq!(wav.len(), 44 + 960);
    }

    #[test]
    fn samples_are_scaled_and_clipped() {
        let wav = encode_pcm16_mono(&[1.0, -1.0, 2.0, -3.0, 0.5], 16_000);
        let pcm: Vec<i16> = wav[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();

        assert_eq!(pcm, vec![i16::MAX, -i16::MAX, i16::MAX, -i16::MAX, i16::MAX / 2]);
    }
}
