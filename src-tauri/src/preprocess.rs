use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreprocessMode {
    Off,
    Auto,
    On,
}

impl PreprocessMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "enabled" => Self::On,
            "off" | "false" | "disabled" => Self::Off,
            _ => Self::Auto,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::On => "on",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreprocessConfig {
    pub noise_reduction: PreprocessMode,
    pub auto_gain: PreprocessMode,
    pub high_pass_hz: f32,
}

impl Default for PreprocessConfig {
    fn default() -> Self {
        Self {
            noise_reduction: PreprocessMode::Auto,
            auto_gain: PreprocessMode::Auto,
            high_pass_hz: 80.0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AudioQualityMetrics {
    pub rms: f32,
    pub peak: f32,
    pub clipping_ratio: f32,
    pub noise_floor_rms: f32,
    pub snr_db: f32,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreprocessReport {
    pub bypassed: bool,
    pub applied_high_pass: bool,
    pub applied_noise_reduction: bool,
    pub applied_auto_gain: bool,
    pub gain_applied: f32,
    pub before: AudioQualityMetrics,
    pub after: AudioQualityMetrics,
}

fn frame_rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f64 = frame.iter().map(|&x| (x as f64) * (x as f64)).sum();
    (sum / frame.len() as f64).sqrt() as f32
}

/// Analyze signal strength, clipping, noise floor (15th percentile frame RMS),
/// and estimated speech-to-noise ratio (dB) on 16 kHz mono PCM.
pub fn analyze_quality(samples: &[f32]) -> AudioQualityMetrics {
    if samples.is_empty() {
        return AudioQualityMetrics::default();
    }
    let rms = frame_rms(samples);
    let mut peak = 0.0f32;
    let mut clipped = 0usize;
    for &s in samples {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        if a >= 0.99 {
            clipped += 1;
        }
    }
    let clipping_ratio = clipped as f32 / samples.len() as f32;

    // 20 ms frames (320 samples at 16 kHz)
    let mut frame_energies: Vec<f32> = samples
        .chunks(320)
        .filter(|c| c.len() >= 160)
        .map(frame_rms)
        .collect();
    if frame_energies.is_empty() {
        frame_energies.push(rms);
    }
    frame_energies.sort_by(|a, b| a.total_cmp(b));
    let p15_idx = (frame_energies.len() * 15) / 100;
    let p90_idx = ((frame_energies.len() * 90) / 100).min(frame_energies.len() - 1);
    let noise_floor_rms = frame_energies[p15_idx];
    let speech_rms = frame_energies[p90_idx].max(rms);
    let snr_db = if speech_rms <= 1e-6 {
        0.0
    } else {
        let floor = noise_floor_rms.max(1e-5);
        20.0 * (speech_rms / floor).log10()
    };

    AudioQualityMetrics {
        rms,
        peak,
        clipping_ratio,
        noise_floor_rms,
        snr_db,
    }
}

/// 2nd-order Butterworth high-pass biquad filter at `cutoff_hz` for 16 kHz audio.
/// Removes DC offset, desk rumble, and AC hum while preserving speech consonants.
fn apply_high_pass(buf: &mut [f32], cutoff_hz: f32) {
    if buf.is_empty() || cutoff_hz <= 0.0 {
        return;
    }
    let fs = 16000.0f64;
    let w0 = 2.0 * std::f64::consts::PI * (cutoff_hz as f64) / fs;
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / std::f64::consts::SQRT_2;

    let b0 = (1.0 + cos_w0) / 2.0;
    let b1 = -(1.0 + cos_w0);
    let b2 = (1.0 + cos_w0) / 2.0;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cos_w0;
    let a2 = 1.0 - alpha;

    let nb0 = b0 / a0;
    let nb1 = b1 / a0;
    let nb2 = b2 / a0;
    let na1 = a1 / a0;
    let na2 = a2 / a0;

    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for sample in buf.iter_mut() {
        let x0 = *sample as f64;
        let y0 = nb0 * x0 + nb1 * x1 + nb2 * x2 - na1 * y1 - na2 * y2;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
        *sample = y0.clamp(-1.0, 1.0) as f32;
    }
}

/// Gentle smooth soft-expander for stationary background noise (fans/AC).
/// Attenuates only frames near the estimated noise floor by at most ~10 dB
/// with smooth attack/release so quiet consonants and short replies survive.
fn apply_gentle_noise_reduction(buf: &mut [f32], noise_floor_rms: f32) {
    if buf.is_empty() || noise_floor_rms <= 1e-5 {
        return;
    }
    let threshold = (noise_floor_rms * 2.1).clamp(0.004, 0.04);
    let floor_gain = 0.32f32; // ~-10 dB max attenuation, never hard mute
    let mut smoothed_gain = 1.0f32;

    for chunk in buf.chunks_mut(160) {
        let e = frame_rms(chunk);
        let target = if e >= threshold {
            1.0
        } else {
            let ratio = (e / threshold).clamp(0.0, 1.0);
            floor_gain + (1.0 - floor_gain) * ratio * ratio
        };
        // Fast attack (preserve speech onset), gentle release (avoid pumping)
        let alpha = if target > smoothed_gain { 0.45 } else { 0.15 };
        smoothed_gain += alpha * (target - smoothed_gain);
        for s in chunk.iter_mut() {
            *s *= smoothed_gain;
        }
    }
}

/// Soft-knee adaptive gain normalization with peak limiting (<= 0.92)
/// so quiet microphone tracks reach comfortable Whisper input levels without clipping.
fn apply_adaptive_gain(buf: &mut [f32], metrics: &AudioQualityMetrics) -> f32 {
    if buf.is_empty() || metrics.rms < 0.0015 {
        return 1.0;
    }
    let target_rms = 0.085f32;
    let desired = (target_rms / metrics.rms).clamp(1.0, 4.0);
    let max_safe = if metrics.peak > 1e-5 {
        (0.92 / metrics.peak).clamp(1.0, 4.0)
    } else {
        1.0
    };
    let gain = desired.min(max_safe);
    if (gain - 1.0).abs() < 0.08 {
        return 1.0;
    }
    for s in buf.iter_mut() {
        let v = *s * gain;
        // Soft limiter above 0.88 to prevent hard digital clipping
        *s = if v.abs() > 0.88 {
            v.signum() * (0.88 + 0.04 * ((v.abs() - 0.88) / 0.12).tanh())
        } else {
            v
        };
    }
    gain
}

/// Selectively preprocess a derived microphone inference buffer (channel 0 only).
/// Never modifies the original Audio.wav; leaves clean microphone tracks untouched in Auto mode.
pub fn process_mic_buffer(samples: &[f32], cfg: &PreprocessConfig) -> (Vec<f32>, PreprocessReport) {
    let before = analyze_quality(samples);
    if samples.is_empty()
        || (cfg.noise_reduction == PreprocessMode::Off && cfg.auto_gain == PreprocessMode::Off)
    {
        return (
            samples.to_vec(),
            PreprocessReport {
                bypassed: true,
                gain_applied: 1.0,
                before: before.clone(),
                after: before,
                ..Default::default()
            },
        );
    }

    let need_nr = match cfg.noise_reduction {
        PreprocessMode::On => true,
        PreprocessMode::Off => false,
        PreprocessMode::Auto => before.noise_floor_rms >= 0.006 && before.snr_db < 22.0,
    };
    let need_agc = match cfg.auto_gain {
        PreprocessMode::On => before.rms >= 0.0015 && before.rms < 0.075,
        PreprocessMode::Off => false,
        PreprocessMode::Auto => before.rms >= 0.0015 && before.rms < 0.035 && before.peak < 0.35,
    };

    if !need_nr && !need_agc {
        return (
            samples.to_vec(),
            PreprocessReport {
                bypassed: true,
                gain_applied: 1.0,
                before: before.clone(),
                after: before,
                ..Default::default()
            },
        );
    }

    let mut out = samples.to_vec();
    let applied_high_pass = cfg.high_pass_hz > 0.0;
    if applied_high_pass {
        apply_high_pass(&mut out, cfg.high_pass_hz);
    }
    if need_nr {
        let post_hp = analyze_quality(&out);
        apply_gentle_noise_reduction(&mut out, post_hp.noise_floor_rms);
    }
    let gain_applied = if need_agc {
        let post_nr = analyze_quality(&out);
        apply_adaptive_gain(&mut out, &post_nr)
    } else {
        1.0
    };
    let after = analyze_quality(&out);

    PreprocessReport {
        bypassed: false,
        applied_high_pass,
        applied_noise_reduction: need_nr,
        applied_auto_gain: gain_applied > 1.05,
        gain_applied,
        before,
        after,
    }
    .pipe(|report| (out, report))
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_track_is_bypassed_in_auto_mode() {
        // Clean 1 kHz speech-level tone with silent pauses (high SNR, healthy RMS)
        let mut buf = vec![0.0f32; 16000];
        for i in 3200..12800 {
            buf[i] = 0.25 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 16000.0).sin();
        }
        let (out, report) = process_mic_buffer(&buf, &PreprocessConfig::default());
        assert!(report.bypassed);
        assert_eq!(out, buf);
    }

    #[test]
    fn quiet_mic_receives_gain_without_clipping() {
        let mut buf = vec![0.0f32; 16000];
        for i in 0..16000 {
            buf[i] = 0.012 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16000.0).sin();
        }
        let (out, report) = process_mic_buffer(&buf, &PreprocessConfig::default());
        assert!(!report.bypassed);
        assert!(report.applied_auto_gain);
        assert!(report.after.rms > report.before.rms * 2.0);
        assert!(report.after.peak <= 0.93);
        assert_eq!(report.after.clipping_ratio, 0.0);
        assert_eq!(out.len(), buf.len());
    }

    #[test]
    fn off_mode_always_bypasses() {
        let buf = vec![0.01f32; 4000];
        let cfg = PreprocessConfig {
            noise_reduction: PreprocessMode::Off,
            auto_gain: PreprocessMode::Off,
            high_pass_hz: 80.0,
        };
        let (out, report) = process_mic_buffer(&buf, &cfg);
        assert!(report.bypassed);
        assert_eq!(out, buf);
    }

    #[test]
    fn noisy_hum_track_triggers_high_pass_and_noise_reduction() {
        let mut buf = vec![0.0f32; 16000];
        for i in 0..16000 {
            // 50 Hz mains hum + elevated stationary floor + brief speech burst
            let hum = 0.03 * (2.0 * std::f32::consts::PI * 50.0 * i as f32 / 16000.0).sin();
            let speech = if (6400..11200).contains(&i) {
                0.12 * (2.0 * std::f32::consts::PI * 800.0 * i as f32 / 16000.0).sin()
            } else {
                0.0
            };
            buf[i] = hum + speech;
        }
        let (_out, report) = process_mic_buffer(&buf, &PreprocessConfig::default());
        assert!(!report.bypassed);
        assert!(report.applied_high_pass);
        assert!(report.applied_noise_reduction);
        assert!(report.after.noise_floor_rms < report.before.noise_floor_rms);
    }
}
