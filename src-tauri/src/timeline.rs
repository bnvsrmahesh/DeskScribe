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
        for n in first as usize..end as usize {
            let ix = stamp + n as u64 - self.at;
            if ix as usize >= self.buffer.len() {
                self.buffer.resize(ix as usize + 1, [0; 2]);
            }
            let a = n * mono.len() / count;
            let b = ((n + 1) * mono.len() / count).max(a + 1);
            let x = mono[a..b].iter().sum::<f32>() / (b - a) as f32;
            self.buffer[ix as usize][ch] = (x.clamp(-1., 1.) * 32767.) as i16;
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
