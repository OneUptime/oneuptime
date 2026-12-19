//! In-band DTMF detection with the Goertzel algorithm (`GoertzelDtmf.ts`): the
//! fallback for a PBX that plays keypad tones in the G.711 audio instead of
//! sending RFC 4733 telephone-events.

const ROW_FREQS: [f64; 4] = [697.0, 770.0, 852.0, 941.0];
const COL_FREQS: [f64; 4] = [1209.0, 1336.0, 1477.0, 1633.0];

const DTMF_GRID: [[char; 4]; 4] = [
    ['1', '2', '3', 'A'],
    ['4', '5', '6', 'B'],
    ['7', '8', '9', 'C'],
    ['*', '0', '#', 'D'],
];

fn goertzel_power(samples: &[i16], target_freq: f64, sample_rate: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let omega = (2.0 * std::f64::consts::PI * target_freq) / sample_rate;
    let coeff = 2.0 * omega.cos();
    let mut s_prev = 0.0_f64;
    let mut s_prev2 = 0.0_f64;
    for sample in samples {
        let s = f64::from(*sample) / 32768.0 + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2
}

/// The strongest of `powers`, and the runner-up as the Node.js detector
/// tracked it while scanning.
fn best_and_second(powers: &[f64; 4]) -> (usize, f64) {
    let mut best = 0;
    let mut second = 0.0_f64;
    for (index, power) in powers.iter().enumerate() {
        if *power > powers[best] {
            second = powers[best];
            best = index;
        } else if index != best && *power > second {
            second = *power;
        }
    }
    (best, second)
}

/// The key one frame of audio holds, if it holds one (`detectDtmfFromPcm16`).
pub fn detect_dtmf_from_pcm16(samples: &[i16], sample_rate: f64) -> Option<char> {
    if samples.len() < 80 {
        return None;
    }

    let total_energy: f64 = samples
        .iter()
        .map(|sample| {
            let norm = f64::from(*sample) / 32768.0;
            norm * norm
        })
        .sum();

    // Silence floor.
    if total_energy < 0.05 {
        return None;
    }

    let row_powers = ROW_FREQS.map(|freq| goertzel_power(samples, freq, sample_rate));
    let col_powers = COL_FREQS.map(|freq| goertzel_power(samples, freq, sample_rate));

    let (best_row, second_row_power) = best_and_second(&row_powers);
    let (best_col, second_col_power) = best_and_second(&col_powers);
    let best_row_power = row_powers[best_row];
    let best_col_power = col_powers[best_col];

    // The winners must carry the frame's energy and beat the runners-up.
    let min_peak_power = samples.len() as f64 * 0.4;
    if best_row_power < min_peak_power || best_col_power < min_peak_power {
        return None;
    }
    if second_row_power > 0.0 && best_row_power / second_row_power < 4.0 {
        return None;
    }
    if second_col_power > 0.0 && best_col_power / second_col_power < 4.0 {
        return None;
    }

    // Twist: the row and column tones must be about as loud as each other.
    let twist =
        best_row_power.max(best_col_power) / 1e-9_f64.max(best_row_power.min(best_col_power));
    if twist > 12.0 {
        return None;
    }

    Some(DTMF_GRID[best_row][best_col])
}

/// Frames in, each key out once (`GoertzelDtmfStream`): a key is taken after
/// `required_hits` frames in a row hold it, and again only after a frame
/// that holds none.
#[derive(Debug, Clone)]
pub struct GoertzelDtmfStream {
    last_candidate: Option<char>,
    consecutive_hits: u32,
    active_emitted: Option<char>,
    required_hits: u32,
}

impl GoertzelDtmfStream {
    pub fn new(required_hits: u32) -> Self {
        Self {
            last_candidate: None,
            consecutive_hits: 0,
            active_emitted: None,
            required_hits: required_hits.max(1),
        }
    }

    /// The key this frame completes, if it completes one.
    pub fn push_frame(&mut self, pcm16_frame: &[i16], sample_rate: f64) -> Option<char> {
        let Some(detected) = detect_dtmf_from_pcm16(pcm16_frame, sample_rate) else {
            self.last_candidate = None;
            self.consecutive_hits = 0;
            self.active_emitted = None;
            return None;
        };

        if Some(detected) == self.last_candidate {
            self.consecutive_hits += 1;
        } else {
            self.last_candidate = Some(detected);
            self.consecutive_hits = 1;
        }

        if self.consecutive_hits >= self.required_hits && self.active_emitted != Some(detected) {
            self.active_emitted = Some(detected);
            return Some(detected);
        }
        None
    }
}

impl Default for GoertzelDtmfStream {
    fn default() -> Self {
        Self::new(2)
    }
}
