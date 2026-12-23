use std::collections::VecDeque;
pub fn ready(requested: [bool; 2], live: [bool; 2]) -> bool {
    requested.iter().any(|x| *x) && requested == live
}
pub fn cutoff(start: u64, offset: u64, command: Option<u64>, now: u64) -> u64 {
    offset + command.unwrap_or(now).saturating_sub(start) * 16 / 10000
}

pub fn header(len: u32) -> [u8; 44] {
    let mut bytes = [0; 44];
    bytes[..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&(36 + len).to_le_bytes());
    bytes[8..16].copy_from_slice(b"WAVEfmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..24].copy_from_slice(&[1, 0, 2, 0]);
    bytes[24..28].copy_from_slice(&16000u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&64000u32.to_le_bytes());
    bytes[32..36].copy_from_slice(&[4, 0, 16, 0]);
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..].copy_from_slice(&len.to_le_bytes());
    bytes
}

pub fn elapsed_frames(wall_ms: u64, paused_ms: u64) -> u64 {
    wall_ms.saturating_sub(paused_ms) * 16
}

#[derive(Default)]
pub struct Clock {
    last: Option<(u64, u64)>,
}
impl Clock {
    pub fn start(&mut self, stamp: u64, pos: u64, rate: u32) -> u64 {
        let next = if let Some((old, frame)) = self.last {
            let predicted = old + (pos.saturating_sub(frame) * 16000 / rate as u64);
            if predicted.abs_diff(stamp) < 320 && pos > frame {
                (predicted * 3 + stamp + 2) / 4
            } else {
                stamp
            }
        } else {
            stamp
        };
        self.last = Some((next, pos));
        next
    }
}

#[derive(Default)]
pub struct Timeline {
    at: u64,
    buffer: VecDeque<[i16; 2]>,
}
impl Timeline {
    pub fn clear_pending(&mut self) {
        self.buffer.clear()
    }
    pub fn clear_source_from(&mut self, ch: usize, stamp: u64) {
        for frame in self
            .buffer
            .iter_mut()
            .skip(stamp.saturating_sub(self.at) as usize)
        {
            frame[ch] = 0;
        }
    }
    /// Return the first missing frame and length if part of this packet was
    /// already written, or if the writer is more than ten seconds behind.
    pub fn push(&mut self, ch: usize, stamp: u64, mono: &[f32], rate: u32) -> Option<(u64, u64)> {
        if mono.is_empty() || rate == 0 {
            return None;
        }
        // Keep memory bounded even on implausible timestamps. Allow room
        // for both the input queues and a delayed disk checkpoint.
        const WINDOW: u64 = 10 * 16000;
        let count = (mono.len() * 16000 + rate as usize / 2) / rate as usize;
        let first = self.at.saturating_sub(stamp).min(count as u64);
        let end = (self.at + WINDOW).saturating_sub(stamp).min(count as u64);
        if first < end {
            let resampled = resample_to_16k(mono, rate, count, first as usize, end as usize);
            for (offset, x) in resampled.into_iter().enumerate() {
                let n = first as usize + offset;
                let ix = stamp + n as u64 - self.at;
                if ix as usize >= self.buffer.len() {
                    self.buffer.resize(ix as usize + 1, [0; 2]);
                }
                self.buffer[ix as usize][ch] = (x.clamp(-1., 1.) * 32767.) as i16;
            }
        }
        if first != 0 {
            Some((stamp, first))
        } else if end < count as u64 {
            Some((stamp + end, count as u64 - end))
        } else {
            None
        }
    }
    pub fn drain(&mut self, n: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(n * 2);
        for _ in 0..n {
            out.extend(self.buffer.pop_front().unwrap_or_default())
        }
        self.at += n as u64;
        out
    }
    pub fn position(&self) -> u64 {
        self.at
    }
}

/// Windowed-sinc (Blackman-windowed low-pass) resampler for converting WASAPI
/// capture rates (e.g. 44.1 kHz, 48 kHz, 96 kHz) to 16 kHz mono PCM with
/// anti-aliasing attenuation above 8 kHz Nyquist and zero sample-clock drift.
pub fn resample_to_16k(
    mono: &[f32],
    rate: u32,
    total_out: usize,
    first: usize,
    end: usize,
) -> Vec<f32> {
    if mono.is_empty() || total_out == 0 || first >= end {
        return Vec::new();
    }
    let out_len = end - first;
    // Fast exact pass-through when already at 16 kHz and matching length.
    if rate == 16000 && total_out == mono.len() {
        return mono[first..end.min(mono.len())].to_vec();
    }

    let ratio = rate as f64 / 16000.0;
    // Cutoff slightly below Nyquist (0.92) for clean stopband suppression.
    let cutoff = if ratio > 1.0 { 0.92 / ratio } else { 0.92 };
    // Filter half-width scaled with decimation ratio, bounded for real-time speed.
    let half_width = ((6.0 * ratio.max(1.0)).ceil() as isize).clamp(6, 24);
    let max_idx = (mono.len() - 1) as isize;
    let mut out = Vec::with_capacity(out_len);

    for n in first..end {
        // Map output sample center onto input sample timeline.
        let center = ((n as f64 + 0.5) * mono.len() as f64 / total_out as f64) - 0.5;
        let center_i = center.floor() as isize;
        let mut sum = 0.0f64;
        let mut w_sum = 0.0f64;
        let radius = half_width as f64;

        for k in (center_i - half_width)..=(center_i + half_width) {
            let x = k as f64 - center;
            let u = x / radius;
            if u.abs() >= 1.0 {
                continue;
            }
            // Blackman window over [-1, 1]
            let angle = std::f64::consts::PI * (u + 1.0);
            let win = 0.42 - 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos();
            let sinc_arg = std::f64::consts::PI * cutoff * x;
            let sinc = if sinc_arg.abs() < 1e-9 {
                1.0
            } else {
                sinc_arg.sin() / sinc_arg
            };
            let w = win * sinc;
            let idx = k.clamp(0, max_idx) as usize;
            sum += mono[idx] as f64 * w;
            w_sum += w;
        }
        let sample = if w_sum.abs() > 1e-12 { sum / w_sum } else { 0.0 };
        out.push(sample.clamp(-1.0, 1.0) as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_preserves_dc_and_exact_frame_count_at_48k_and_44k1() {
        for rate in [44100u32, 48000u32] {
            let input = vec![0.5f32; rate as usize / 10]; // 100 ms
            let count = (input.len() * 16000 + rate as usize / 2) / rate as usize;
            assert_eq!(count, 1600);
            let out = resample_to_16k(&input, rate, count, 0, count);
            assert_eq!(out.len(), 1600);
            for &s in &out {
                assert!((s - 0.5).abs() < 1e-4, "DC drift: {s}");
            }
        }
    }

    #[test]
    fn resampler_attenuates_aliasing_tone_above_8khz_nyquist() {
        let rate = 48000u32;
        let len = 4800usize; // 100 ms
        // 12 kHz tone is above 8 kHz Nyquist for 16 kHz output and should be strongly attenuated
        let high_tone: Vec<f32> = (0..len)
            .map(|i| (2.0 * std::f32::consts::PI * 12000.0 * i as f32 / rate as f32).sin())
            .collect();
        let out = resample_to_16k(&high_tone, rate, 1600, 0, 1600);
        // Check interior samples away from edge padding
        let interior_rms = (out[100..1500].iter().map(|&x| (x as f64).powi(2)).sum::<f64>()
            / 1400.0)
            .sqrt();
        assert!(
            interior_rms < 0.05,
            "Expected strong anti-aliasing attenuation for 12 kHz tone, got RMS {interior_rms}"
        );
    }

    #[test]
    fn resampler_preserves_in_band_1khz_speech_tone() {
        let rate = 44100u32;
        let len = 4410usize; // 100 ms
        let tone: Vec<f32> = (0..len)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin())
            .collect();
        let out = resample_to_16k(&tone, rate, 1600, 0, 1600);
        let rms = (out[100..1500].iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / 1400.0).sqrt();
        let expected_rms = 0.5 / std::f64::consts::SQRT_2;
        assert!(
            (rms - expected_rms).abs() < 0.03,
            "In-band 1 kHz RMS {rms} drifted from expected {expected_rms}"
        );
    }

    #[test]
    fn packet_boundary_resampling_vs_continuous_sinc_measurement() {
        // Measure MSE / max boundary step difference across 20 ms 48 kHz WASAPI packets vs full-buffer resampling.
        let rate = 48000u32;
        let total_in = 48000usize; // 1.0 s
        let mono: Vec<f32> = (0..total_in)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin())
            .collect();
        let continuous = resample_to_16k(&mono, rate, 16000, 0, 16000);

        let mut tl = Timeline::default();
        let pkt_in = 960usize; // 20 ms @ 48 kHz = 320 frames @ 16 kHz
        for (idx, chunk) in mono.chunks(pkt_in).enumerate() {
            assert_eq!(tl.push(0, idx as u64 * 320, chunk, rate), None);
        }
        let drained = tl.drain(16000);
        let packet: Vec<f32> = drained.chunks_exact(2).map(|f| f[0] as f32 / 32767.0).collect();

        let mut max_edge_diff = 0.0f32;
        let mut sq_sum = 0.0f64;
        for i in 160..15840 {
            let d = (packet[i] - continuous[i]).abs();
            if d > max_edge_diff {
                max_edge_diff = d;
            }
            sq_sum += (d as f64) * (d as f64);
        }
        let rmse = (sq_sum / 15680.0).sqrt();
        eprintln!("[P3.4 timeline measurement] 48kHz->16kHz 20ms packet vs continuous: rmse={rmse:.6}, max_diff={max_edge_diff:.6}");
        assert!(rmse < 0.02, "packet resampling RMSE {rmse} too high");
    }
}
