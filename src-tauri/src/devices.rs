use crate::timeline::Clock;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    thread,
    time::Duration,
};
use wasapi::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
pub type Sources = [String; 2];

pub fn check_sources(shown: &Sources, actual: &Sources, single: bool) -> Result<()> {
    ensure!(
        shown == actual,
        crate::policy::notice("Device changed. Check sources and refresh devices before starting.")
    );
    let count = actual.iter().filter(|v| !v.is_empty()).count();
    ensure!(
        count == 2 || (single && count == 1),
        crate::policy::notice("Select two devices or confirm one available source.")
    );
    Ok(())
}
pub fn devices() -> Result<Value> {
    thread::spawn(|| -> Result<Value> {
        initialize_mta().ok()?;
        let e = DeviceEnumerator::new()?;
        let mut lists = vec![];
        for direction in [Direction::Capture, Direction::Render] {
            let default = e
                .get_default_device(direction)
                .and_then(|x| x.get_id())
                .unwrap_or_default();
            let c = e.get_device_collection(direction)?;
            let mut list = vec![];
            for i in 0..c.get_nbr_devices()? {
                if let Ok(d) = c.get_device_at_index(i) {
                    if let (Ok(id), Ok(name)) = (d.get_id(), d.get_friendlyname()) {
                        list.push(json!({"id":id,"name":name,"default":default==id}))
                    }
                }
            }
            lists.push(list)
        }
        Ok(json!(lists))
    })
    .join()
    .map_err(|_| anyhow::anyhow!("Enumeration failed"))?
}
pub fn resolve(dev: &Value, settings: &Value) -> Sources {
    std::array::from_fn(|i| {
        let selected = settings[["mic", "output"][i]].as_str().unwrap_or("");
        dev[i]
            .as_array()
            .and_then(|devices| {
                devices.iter().find(|d| {
                    if selected.is_empty() {
                        d["default"] == true
                    } else {
                        d["id"] == selected
                    }
                })
            })
            .and_then(|d| d["id"].as_str())
            .unwrap_or("")
            .to_owned()
    })
}
pub enum Event {
    Samples(usize, u64, Vec<f32>, u32),
    Health(usize, bool),
    Gap(usize),
}
pub fn qpc() -> u64 {
    let (mut c, mut f) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as u128 * 10_000_000 / f.max(1) as u128) as u64
}
pub fn capture(
    ch: usize,
    id: String,
    send: SyncSender<Event>,
    stop: Arc<AtomicBool>,
    start: u64,
    offset: u64,
) {
    if id.is_empty() {
        return;
    }
    let _ = initialize_mta();
    while !stop.load(Ordering::Acquire) {
        let _ = stream(ch, &id, &send, &stop, start, offset);
        if stop.load(Ordering::Acquire) || send.send(Event::Health(ch, false)).is_err() {
            break;
        }
        for _ in 0..20 {
            if stop.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_millis(50))
        }
    }
}
fn stream(
    ch: usize,
    id: &str,
    tx: &SyncSender<Event>,
    stop: &AtomicBool,
    start: u64,
    offset: u64,
) -> Result<()> {
    let e = DeviceEnumerator::new()?;
    let d = e.get_device(id)?;
    ensure!(
        d.get_direction()
            == if ch == 0 {
                Direction::Capture
            } else {
                Direction::Render
            }
    );
    let mut client = d.get_iaudioclient()?;
    let mix = client.get_mixformat()?;
    let rate = mix.get_samplespersec();
    let channels = mix.get_nchannels() as usize;
    ensure!(channels > 0 && channels <= 32 && (8000..=384000).contains(&rate));
    let format = WaveFormat::new(32, 32, SampleType::Float, rate as usize, channels, None);
    client.initialize_client(
        &format,
        Direction::Capture,
        StreamMode::PollingShared {
            autoconvert: true,
            buffer_duration_hns: 1_000_000,
        },
        None,
    )?;
    let cap = client.get_audiocaptureclient()?;
    let mut bytes = vec![0u8; client.get_buffer_size()? as usize * channels * 4];
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    client.start_stream()?;
    let _ = tx.send(Event::Health(ch, true));
    let mut clock = Clock::default();
    let mut first = true;
    while !stop.load(Ordering::Acquire) {
        if cap.get_next_packet_size()?.unwrap_or(0) == 0 {
            thread::sleep(Duration::from_millis(4));
            continue;
        }
        let (n, b) = cap.read_from_device(&mut bytes)?;
        if n == 0 {
            continue;
        }
        let now = qpc();
        let time = if b.flags.timestamp_error
            || b.timestamp > now + 500000
            || b.timestamp < start.saturating_sub(2_000_000)
        {
            now.saturating_sub(n as u64 * 10_000_000 / rate as u64)
        } else {
            b.timestamp
        };
        let stamp = clock.start(
            offset + time.saturating_sub(start) * 16 / 10000,
            b.index,
            rate,
        );
        let samples = if b.flags.silent {
            vec![0.; n as usize]
        } else {
            bytes[..n as usize * channels * 4]
                .chunks_exact(channels * 4)
                .map(|frame| {
                    frame
                        .chunks_exact(4)
                        .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
                        .sum::<f32>()
                        / channels as f32
                })
                .collect()
        };
        if b.flags.data_discontinuity && !first {
            let _ = tx.try_send(Event::Gap(ch));
        }
        first = false;
        if tx
            .try_send(Event::Samples(ch, stamp, samples, rate))
            .is_err()
        {
            let _ = tx.send(Event::Gap(ch));
            break;
        }
    }
    client.stop_stream()?;
    Ok(())
}
