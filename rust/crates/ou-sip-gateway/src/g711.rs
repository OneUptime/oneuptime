//! ITU-T G.711 (PCMU mu-law and PCMA A-law), the WAV reader that brings speech
//! to telephony's 8 kHz mono, and the test tones (`G711Codec.ts`).
//!
//! RTP carries 8000 Hz, 8-bit companded G.711:
//!   - PCMU (payload type 0): mu-law (North America, Japan, the SIP default)
//!   - PCMA (payload type 8): A-law (Europe, international SIP trunks)

use crate::js;
use crate::GatewayError;

const MULAW_BIAS: i32 = 0x84;
const MULAW_CLIP: i32 = 32_635;

/// The segment of each biased magnitude's top byte: `floor(log2(i))`, and 0 for 0.
fn exponent_of(top_byte: i32) -> i32 {
    let byte = u8::try_from(top_byte & 0xff).unwrap_or_default();
    if byte == 0 {
        0
    } else {
        7 - i32::try_from(byte.leading_zeros()).unwrap_or_default()
    }
}

/// One sample to mu-law (`linearToMulaw`).
pub fn linear_to_mulaw(sample: i32) -> u8 {
    let mut s = sample;
    let sign = (s >> 8) & 0x80;
    if sign != 0 {
        s = s.wrapping_neg();
    }
    if s > MULAW_CLIP {
        s = MULAW_CLIP;
    }
    s += MULAW_BIAS;
    let exponent = exponent_of(s >> 7);
    let mantissa = (s >> (exponent + 3)) & 0x0f;
    u8::try_from(!(sign | (exponent << 4) | mantissa) & 0xff).unwrap_or_default()
}

/// One mu-law byte to a sample (`mulawToLinear`).
pub fn mulaw_to_linear(mulaw_byte: u8) -> i32 {
    let inverted = i32::from(!mulaw_byte);
    let sign = inverted & 0x80;
    let exponent = (inverted >> 4) & 0x07;
    let mantissa = inverted & 0x0f;
    let sample = (((mantissa << 3) + MULAW_BIAS) << exponent) - MULAW_BIAS;
    if sign != 0 {
        -sample
    } else {
        sample
    }
}

/// One sample to A-law (`linearToAlaw`).
pub fn linear_to_alaw(sample: i32) -> u8 {
    let mut s = sample;
    let mut mask = 0xd5;
    if s < 0 {
        s = s.wrapping_neg().wrapping_sub(1);
        mask = 0x55;
    }
    if s > 32_767 {
        s = 32_767;
    }
    let mut seg = 0;
    if s >= 256 {
        let mut val = s >> 8;
        seg = 1;
        while val > 1 && seg < 7 {
            val >>= 1;
            seg += 1;
        }
    }
    let aval = if seg == 0 {
        (s >> 4) & 0x0f
    } else {
        (seg << 4) | ((s >> (seg + 3)) & 0x0f)
    };
    u8::try_from((aval ^ mask) & 0xff).unwrap_or_default()
}

/// One A-law byte to a sample (`alawToLinear`).
pub fn alaw_to_linear(alaw_byte: u8) -> i32 {
    let val = i32::from(alaw_byte ^ 0x55);
    let sign = val & 0x80;
    let seg = (val & 0x70) >> 4;
    let mut t = (val & 0x0f) << 4;
    if seg == 0 {
        t += 8;
    } else if seg == 1 {
        t += 0x108;
    } else {
        t += 0x108;
        t <<= seg - 1;
    }
    if sign != 0 {
        t
    } else {
        -t
    }
}

/// Samples to mu-law bytes (`encodeMulawBuffer`).
pub fn encode_mulaw(pcm16: &[i16]) -> Vec<u8> {
    pcm16
        .iter()
        .map(|sample| linear_to_mulaw(i32::from(*sample)))
        .collect()
}

/// Mu-law bytes to samples (`decodeMulawBuffer`).
pub fn decode_mulaw(encoded: &[u8]) -> Vec<i16> {
    encoded
        .iter()
        .map(|byte| js::to_int16(f64::from(mulaw_to_linear(*byte))))
        .collect()
}

/// Samples to A-law bytes (`encodeAlawBuffer`).
pub fn encode_alaw(pcm16: &[i16]) -> Vec<u8> {
    pcm16
        .iter()
        .map(|sample| linear_to_alaw(i32::from(*sample)))
        .collect()
}

/// A-law bytes to samples (`decodeAlawBuffer`).
pub fn decode_alaw(encoded: &[u8]) -> Vec<i16> {
    encoded
        .iter()
        .map(|byte| js::to_int16(f64::from(alaw_to_linear(*byte))))
        .collect()
}

/// Four bytes as Node's `"ascii"` decoding reads them: each byte's high bit
/// is unset first.
fn ascii_at(wav: &[u8], start: usize) -> [u8; 4] {
    let mut out = [0_u8; 4];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = wav.get(start + index).copied().unwrap_or_default() & 0x7f;
    }
    out
}

fn u16_le(wav: &[u8], at: usize) -> u16 {
    match (wav.get(at), wav.get(at + 1)) {
        (Some(lo), Some(hi)) => u16::from_le_bytes([*lo, *hi]),
        _ => 0,
    }
}

fn u32_le(wav: &[u8], at: usize) -> u32 {
    match wav.get(at..at + 4) {
        Some([a, b, c, d]) => u32::from_le_bytes([*a, *b, *c, *d]),
        _ => 0,
    }
}

/// A sample of 16-bit PCM at a position JavaScript computed, which may have a
/// fraction (Node's `readInt16LE` refuses one: the WAVs it reads have none).
fn i16_le_at(wav: &[u8], position: f64) -> Option<f64> {
    if !js::is_integer(position) || position < 0.0 {
        return None;
    }
    // A non-negative integer below the WAV's length (checked by the caller).
    let at = position as usize;
    match (wav.get(at), wav.get(at + 1)) {
        (Some(lo), Some(hi)) => Some(f64::from(i16::from_le_bytes([*lo, *hi]))),
        _ => None,
    }
}

/// A WAV file's speech as 8 kHz mono 16-bit samples (`parseWavToPcm16Mono8k`):
/// its channels averaged, and resampled by linear interpolation when it was
/// recorded at another rate. 16-bit and 8-bit PCM are read; other sample
/// sizes are read as silence, as the Node.js gateway read them.
pub fn parse_wav_to_pcm16_mono8k(wav: &[u8]) -> Result<Vec<i16>, GatewayError> {
    if wav.len() < 44 || &ascii_at(wav, 0) != b"RIFF" || &ascii_at(wav, 8) != b"WAVE" {
        return Err(GatewayError::Message("Invalid WAV header.".to_string()));
    }

    let len = wav.len();
    let mut offset: usize = 12;
    let mut channels: f64 = 1.0;
    let mut sample_rate: f64 = 8000.0;
    let mut bits_per_sample: f64 = 16.0;
    let mut data_start: Option<usize> = None;
    let mut data_size: usize = 0;

    while offset + 8 <= len {
        let chunk_id = ascii_at(wav, offset);
        let chunk_size = u32_le(wav, offset + 4);
        offset += 8;

        if &chunk_id == b"fmt " && offset + 16 <= len {
            channels = f64::from(u16_le(wav, offset + 2));
            sample_rate = f64::from(u32_le(wav, offset + 4));
            bits_per_sample = f64::from(u16_le(wav, offset + 14));
        } else if &chunk_id == b"data" {
            data_start = Some(offset);
            data_size = usize::try_from(chunk_size)
                .unwrap_or(usize::MAX)
                .min(len - offset);
            break;
        }

        let size = usize::try_from(chunk_size).unwrap_or(usize::MAX);
        offset = offset.saturating_add(size).saturating_add(size % 2);
    }

    let Some(data_start) = data_start.filter(|_| data_size > 0) else {
        return Ok(Vec::new());
    };

    let bytes_per_sample = (bits_per_sample / 8.0).max(1.0);
    let frame_size = bytes_per_sample * channels.max(1.0);
    let frame_count = (data_size as f64 / frame_size).floor();
    // At most the data's length in bytes.
    let frame_count = frame_count as usize;
    let mut mono: Vec<i16> = Vec::with_capacity(frame_count);

    for frame in 0..frame_count {
        let mut sum = 0.0_f64;
        // `channels`, not at least one: a WAV that names none sums nothing.
        let channel_count = channels as usize;
        for channel in 0..channel_count {
            let position =
                data_start as f64 + frame as f64 * frame_size + channel as f64 * bytes_per_sample;
            if bits_per_sample == 16.0 && position + 1.0 < len as f64 {
                sum += i16_le_at(wav, position).unwrap_or_default();
            } else if bits_per_sample == 8.0 && position < len as f64 {
                let byte = wav.get(position as usize).copied().unwrap_or_default();
                sum += f64::from((i32::from(byte) - 128) << 8);
            }
        }
        mono.push(js::to_int16(js::round(sum / channels.max(1.0))));
    }

    if sample_rate == 8000.0 {
        return Ok(mono);
    }

    // Linear-interpolation resample to the 8000 Hz telephony rate.
    let ratio = sample_rate / 8000.0;
    let frames = (mono.len() as f64 / ratio).floor();
    if frames.is_nan() {
        // No samples at a rate of 0: `Math.max(1, NaN)` is NaN, an empty array.
        return Ok(Vec::new());
    }
    let out_length = frames.max(1.0);
    if !out_length.is_finite() {
        return Err(GatewayError::Message(format!(
            "Invalid typed array length: {}",
            js::number_to_string(out_length)
        )));
    }
    // Finite and at least 1, at most the input's length times 8000.
    let out_length = out_length as usize;
    let sample = |index: f64| -> f64 {
        if index < 0.0 {
            return f64::NAN;
        }
        mono.get(index as usize)
            .map_or(f64::NAN, |value| f64::from(*value))
    };
    let last = mono.len() as f64 - 1.0;
    let mut resampled = Vec::with_capacity(out_length);
    for index in 0..out_length {
        let source = index as f64 * ratio;
        let lo = source.floor();
        let hi = (lo + 1.0).min(last);
        let frac = source - lo;
        resampled.push(js::to_int16(js::round(
            sample(lo) * (1.0 - frac) + sample(hi) * frac,
        )));
    }
    Ok(resampled)
}

/// The two frequencies of each DTMF key.
#[cfg(any(test, feature = "testkit"))]
fn dtmf_frequencies(digit: char) -> Option<(f64, f64)> {
    Some(match digit {
        '1' => (697.0, 1209.0),
        '2' => (697.0, 1336.0),
        '3' => (697.0, 1477.0),
        'A' => (697.0, 1633.0),
        '4' => (770.0, 1209.0),
        '5' => (770.0, 1336.0),
        '6' => (770.0, 1477.0),
        'B' => (770.0, 1633.0),
        '7' => (852.0, 1209.0),
        '8' => (852.0, 1336.0),
        '9' => (852.0, 1477.0),
        'C' => (852.0, 1633.0),
        '*' => (941.0, 1209.0),
        '0' => (941.0, 1336.0),
        '#' => (941.0, 1477.0),
        'D' => (941.0, 1633.0),
        _ => return None,
    })
}

fn sample_count(duration_ms: f64, sample_rate: f64) -> usize {
    // At least 1; a duration of hours is still far below usize's range.
    ((duration_ms * sample_rate) / 1000.0).floor().max(1.0) as usize
}

/// A sine tone (`generateSineTonePcm16`).
pub fn generate_sine_tone_pcm16(
    duration_ms: f64,
    freq_hz: f64,
    sample_rate: f64,
    amplitude: f64,
) -> Vec<i16> {
    (0..sample_count(duration_ms, sample_rate))
        .map(|index| {
            let phase = (2.0 * std::f64::consts::PI * freq_hz * index as f64) / sample_rate;
            js::to_int16(js::round(amplitude * phase.sin()))
        })
        .collect()
}

/// A DTMF key's tone (`generateDtmfTonePcm16`).
#[cfg(any(test, feature = "testkit"))]
pub fn generate_dtmf_tone_pcm16(
    digit: &str,
    duration_ms: f64,
    sample_rate: f64,
) -> Result<Vec<i16>, GatewayError> {
    let upper = digit.to_uppercase();
    let mut chars = upper.chars();
    let pair = match (chars.next(), chars.next()) {
        (Some(key), None) => dtmf_frequencies(key),
        _ => None,
    };
    let Some((low, high)) = pair else {
        return Err(GatewayError::Message(format!(
            "Unsupported DTMF digit \"{digit}\"."
        )));
    };
    Ok((0..sample_count(duration_ms, sample_rate))
        .map(|index| {
            let i = index as f64;
            let s1 = ((2.0 * std::f64::consts::PI * low * i) / sample_rate).sin();
            let s2 = ((2.0 * std::f64::consts::PI * high * i) / sample_rate).sin();
            js::to_int16(js::round(8000.0 * (s1 + s2)))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_segment_table_is_floor_log2() {
        assert_eq!(exponent_of(0), 0);
        assert_eq!(exponent_of(1), 0);
        assert_eq!(exponent_of(2), 1);
        assert_eq!(exponent_of(3), 1);
        assert_eq!(exponent_of(4), 2);
        assert_eq!(exponent_of(127), 6);
        assert_eq!(exponent_of(128), 7);
        assert_eq!(exponent_of(255), 7);
    }

    #[test]
    fn silence_encodes_to_the_codecs_quiet_bytes() {
        assert_eq!(linear_to_mulaw(0), 0xff);
        assert_eq!(linear_to_alaw(0), 0xd5);
        assert_eq!(mulaw_to_linear(0xff), 0);
        assert_eq!(alaw_to_linear(0xd5), 8);
    }
}
