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
    pub fn push(&mut self, ch: usize, stamp: u64, mono: &[f32], rate: u32) {
        if mono.is_empty() || rate == 0 {
            return;
        }
        let count = ((mono.len() * 16000 + rate as usize / 2) / rate as usize).min(32000);
        for n in 0..count {
            let Some(ix) = (stamp + n as u64).checked_sub(self.at) else {
                continue;
            };
            if ix >= 32000 {
                break;
            }
            if ix as usize >= self.buffer.len() {
                self.buffer.resize(ix as usize + 1, [0; 2]);
            }
            let a = n * mono.len() / count;
            let b = ((n + 1) * mono.len() / count).max(a + 1);
            let x = mono[a..b].iter().sum::<f32>() / (b - a) as f32;
            self.buffer[ix as usize][ch] = (x.clamp(-1., 1.) * 32767.) as i16;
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
