use crate::device_monitor::{DeviceEndpoint, DeviceSnapshot};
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
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
pub type Sources = [String; 2];

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { deinitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_flag_is_not_proof_of_lost_packets() {
        let mut clock = PacketClock::default();
        assert_eq!(clock.packet(0, 0, 480, 48000, true), (0, None));
        // Computer audio can be idle for seconds without any packet loss.
        assert_eq!(
            clock.packet(32000, 480, 480, 48000, true),
            (32000, Some(Discontinuity::Unknown))
        );
        // A skipped 960 device frames at 48 kHz is a measured 20 ms.
        assert_eq!(
            clock.packet(32480, 1920, 480, 48000, true),
            (32480, Some(Discontinuity::Missing(320)))
        );
        assert_eq!(clock.packet(32640, 2400, 480, 48000, false), (32640, None));
    }
    #[test]
    fn full_queue_keeps_packet_without_restarting_stream() {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let producer = thread::spawn(move || send_packet(&tx, 0, 160, vec![0.5; 480], 48000, None));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Event::Samples(0, 160, _, 48000))
        ));
        assert!(producer.join().unwrap());
    }
    fn ep(id: &str, name: &str, available: bool, default: bool) -> DeviceEndpoint {
        DeviceEndpoint {
            id: id.to_owned(),
            name: name.to_owned(),
            available,
            default,
        }
    }
    #[test]
    fn missing_pinned_device_preserves_saved_id_never_falls_back_to_default() {
        let dev = [
            vec![
                ep("mic-default", "Built-in Mic", true, true),
                ep("mic-usb", "USB Mic", true, false),
                ep("mic-off", "Disabled Mic", false, false),
            ],
            vec![ep("spk-default", "Speakers", true, true)],
        ];
        let missing = resolve_detailed(&dev, &json!({"mic": "mic-gone", "output": ""}));
        assert_eq!(
            missing[0],
            ResolvedSource {
                saved_id: "mic-gone".into(),
                effective_id: "".into(),
                available: false,
                is_default: false,
            }
        );
        assert_eq!(
            missing[1],
            ResolvedSource {
                saved_id: "".into(),
                effective_id: "spk-default".into(),
                available: true,
                is_default: true,
            }
        );
        let serialized = serde_json::to_value(&missing[0]).unwrap();
        assert_eq!(
            serialized,
            json!({
                "savedId": "mic-gone",
                "effectiveId": "",
                "available": false,
                "isDefault": false
            })
        );

        let unavailable = resolve_detailed(&dev, &json!({"mic": "mic-off", "output": "spk-gone"}));
        assert_eq!(
            unavailable[0],
            ResolvedSource {
                saved_id: "mic-off".into(),
                effective_id: "".into(),
                available: false,
                is_default: false,
            }
        );
        assert_eq!(
            unavailable[1],
            ResolvedSource {
                saved_id: "spk-gone".into(),
                effective_id: "".into(),
                available: false,
                is_default: false,
            }
        );

        let no_default = [
            vec![ep("mic-nondef", "USB Mic", true, false)],
            vec![ep("spk-off", "Speakers", false, true)],
        ];
        let resolved_default = resolve_detailed(&no_default, &json!({"mic": "", "output": ""}));
        assert_eq!(
            resolved_default[0],
            ResolvedSource {
                saved_id: "".into(),
                effective_id: "".into(),
                available: false,
                is_default: true,
            }
        );
        assert_eq!(
            resolved_default[1],
            ResolvedSource {
                saved_id: "".into(),
                effective_id: "".into(),
                available: false,
                is_default: true,
            }
        );

        let pinned_ok = resolve_detailed(&dev, &json!({"mic": "mic-usb", "output": ""}));
        assert_eq!(
            pinned_ok[0],
            ResolvedSource {
                saved_id: "mic-usb".into(),
                effective_id: "mic-usb".into(),
                available: true,
                is_default: false,
            }
        );
    }
    #[test]
    fn inject_missing_endpoints_keeps_unavailable_pinned_and_active_sources() {
        let snapshot = crate::device_monitor::DeviceSnapshot {
            revision: 7,
            inputs: vec![ep("mic-default", "Built-in Mic", true, true)],
            outputs: vec![ep("spk-default", "Speakers", true, true)],
            stale: false,
        };
        let injected = inject_missing_endpoints(
            &snapshot,
            ["mic-saved-missing", "spk-saved-missing"],
            ["mic-active-missing", "spk-saved-missing"],
        );
        assert_eq!(injected.revision, 7);
        assert!(!injected.stale);
        assert_eq!(snapshot.inputs.len(), 1);
        assert_eq!(snapshot.outputs.len(), 1);
        assert_eq!(injected.inputs.len(), 3);
        assert_eq!(
            injected.inputs[1],
            ep("mic-saved-missing", "Saved device (Unavailable)", false, false)
        );
        assert_eq!(
            injected.inputs[2],
            ep("mic-active-missing", "Saved device (Unavailable)", false, false)
        );
        assert_eq!(injected.outputs.len(), 2);
        assert_eq!(
            injected.outputs[1],
            ep("spk-saved-missing", "Saved device (Unavailable)", false, false)
        );

        let with_empty = inject_missing_endpoints(&snapshot, ["", ""], ["mic-default", ""]);
        assert_eq!(with_empty.inputs.len(), 1);
        assert_eq!(with_empty.outputs.len(), 1);
    }
    #[test]
    fn check_resolved_sources_rejects_unavailable_pinned_and_stale_pairs() {
        let ok_mic = ResolvedSource {
            saved_id: "mic-1".into(),
            effective_id: "mic-1".into(),
            available: true,
            is_default: false,
        };
        let other_mic = ResolvedSource {
            saved_id: "mic-2".into(),
            effective_id: "mic-2".into(),
            available: true,
            is_default: false,
        };
        let missing_mic = ResolvedSource {
            saved_id: "mic-1".into(),
            effective_id: "".into(),
            available: false,
            is_default: false,
        };
        let missing_default_mic = ResolvedSource {
            saved_id: "".into(),
            effective_id: "".into(),
            available: false,
            is_default: true,
        };
        let ok_spk = ResolvedSource {
            saved_id: "".into(),
            effective_id: "spk-1".into(),
            available: true,
            is_default: true,
        };

        assert!(check_resolved_sources(&[ok_mic.clone(), ok_spk.clone()], &[ok_mic.clone(), ok_spk.clone()], false).is_ok());

        let stale_err = check_resolved_sources(
            &[ok_mic.clone(), ok_spk.clone()],
            &[other_mic, ok_spk.clone()],
            false,
        )
        .unwrap_err();
        assert_eq!(
            crate::policy::public_message(&stale_err, "fallback"),
            "Device changed. Check sources and refresh devices before starting."
        );

        let pinned_err = check_resolved_sources(
            &[missing_mic.clone(), ok_spk.clone()],
            &[missing_mic.clone(), ok_spk.clone()],
            true,
        )
        .unwrap_err();
        assert_eq!(
            crate::policy::public_message(&pinned_err, "fallback"),
            "Selected device is unavailable. Choose another device or switch to Default before starting."
        );

        let unplugged_after_render = check_resolved_sources(
            &[ok_mic, ok_spk.clone()],
            &[missing_mic, ok_spk.clone()],
            false,
        )
        .unwrap_err();
        assert_eq!(
            crate::policy::public_message(&unplugged_after_render, "fallback"),
            "Selected device is unavailable. Choose another device or switch to Default before starting."
        );

        assert!(
            check_resolved_sources(
                &[missing_default_mic.clone(), ok_spk.clone()],
                &[missing_default_mic.clone(), ok_spk.clone()],
                false,
            )
            .is_err()
        );
        assert!(
            check_resolved_sources(
                &[missing_default_mic.clone(), ok_spk.clone()],
                &[missing_default_mic.clone(), ok_spk],
                true,
            )
            .is_ok()
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSource {
    pub saved_id: String,
    pub effective_id: String,
    pub available: bool,
    pub is_default: bool,
}

pub fn resolve_detailed(dev: &[Vec<DeviceEndpoint>; 2], settings: &Value) -> [ResolvedSource; 2] {
    std::array::from_fn(|i| {
        let saved = settings[["mic", "output"][i]].as_str().unwrap_or("");
        if saved.is_empty() {
            match dev[i].iter().find(|d| d.default && d.available) {
                Some(d) => ResolvedSource {
                    saved_id: String::new(),
                    effective_id: d.id.clone(),
                    available: true,
                    is_default: true,
                },
                None => ResolvedSource {
                    saved_id: String::new(),
                    effective_id: String::new(),
                    available: false,
                    is_default: true,
                },
            }
        } else {
            match dev[i].iter().find(|d| d.id == saved && d.available) {
                Some(d) => ResolvedSource {
                    saved_id: saved.to_owned(),
                    effective_id: d.id.clone(),
                    available: true,
                    is_default: false,
                },
                None => ResolvedSource {
                    saved_id: saved.to_owned(),
                    effective_id: String::new(),
                    available: false,
                    is_default: false,
                },
            }
        }
    })
}

pub fn inject_missing_endpoints(
    snapshot: &DeviceSnapshot,
    saved: [&str; 2],
    active: [&str; 2],
) -> DeviceSnapshot {
    let mut out = snapshot.clone();
    for (ch, list) in [&mut out.inputs, &mut out.outputs].into_iter().enumerate() {
        for id in [saved[ch], active[ch]] {
            if !id.is_empty() && !list.iter().any(|d| d.id == id) {
                list.push(DeviceEndpoint {
                    id: id.to_owned(),
                    name: "Saved device (Unavailable)".to_owned(),
                    available: false,
                    default: false,
                });
            }
        }
    }
    out
}

pub fn check_sources(shown: &Sources, actual: &Sources, single: bool) -> Result<()> {
    ensure!(
        shown == actual,
        crate::policy::notice("Device changed. Check sources and refresh devices before starting.")
    );
    let count = actual.iter().filter(|v| !v.trim().is_empty()).count();
    ensure!(
        count == 2 || (single && count == 1),
        crate::policy::notice("Select two devices or confirm one available source.")
    );
    Ok(())
}

pub fn check_resolved_sources(
    shown: &[ResolvedSource; 2],
    actual: &[ResolvedSource; 2],
    single: bool,
) -> Result<()> {
    ensure!(
        !actual
            .iter()
            .any(|s| !s.saved_id.is_empty() && (!s.available || s.effective_id.is_empty())),
        crate::policy::notice(
            "Selected device is unavailable. Choose another device or switch to Default before starting."
        )
    );
    ensure!(
        shown == actual,
        crate::policy::notice("Device changed. Check sources and refresh devices before starting.")
    );
    let shown_ids: Sources = std::array::from_fn(|i| {
        if shown[i].available {
            shown[i].effective_id.clone()
        } else {
            String::new()
        }
    });
    let actual_ids: Sources = std::array::from_fn(|i| {
        if actual[i].available {
            actual[i].effective_id.clone()
        } else {
            String::new()
        }
    });
    check_sources(&shown_ids, &actual_ids, single)
}
pub fn enumerate_pair() -> Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)> {
    let hr = initialize_mta();
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        hr.ok()?;
    }
    let _com = ComGuard(hr.is_ok());
    let e = DeviceEnumerator::new()?;
    let mut pairs = [Vec::new(), Vec::new()];
    for (idx, direction) in [Direction::Capture, Direction::Render].into_iter().enumerate() {
        let default = e
            .get_default_device(direction)
            .and_then(|x| x.get_id())
            .unwrap_or_default();
        let c = e.get_device_collection(direction)?;
        let mut list = Vec::new();
        for i in 0..c.get_nbr_devices()? {
            if let Ok(d) = c.get_device_at_index(i) {
                if let (Ok(id), Ok(name)) = (d.get_id(), d.get_friendlyname()) {
                    list.push(DeviceEndpoint {
                        default: default == id,
                        id,
                        name,
                        available: true,
                    });
                }
            }
        }
        pairs[idx] = list;
    }
    let [inputs, outputs] = pairs;
    Ok((inputs, outputs))
}

pub fn devices() -> Result<Value> {
    thread::spawn(|| -> Result<Value> {
        let (inputs, outputs) = enumerate_pair()?;
        let map_list = |list: Vec<DeviceEndpoint>| -> Vec<Value> {
            list.into_iter()
                .map(|d| json!({"id": d.id, "name": d.name, "default": d.default}))
                .collect()
        };
        Ok(json!([map_list(inputs), map_list(outputs)]))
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
                    let available = d.get("available").is_none_or(|v| v == true);
                    if !available {
                        false
                    } else if selected.is_empty() {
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
    Gap(usize, u64, Discontinuity),
}
#[derive(Debug, PartialEq)]
pub enum Discontinuity {
    Unknown,
    Missing(u64),
}

#[derive(Default)]
struct PacketClock {
    clock: Clock,
    next: Option<u64>,
}
impl PacketClock {
    fn packet(
        &mut self,
        stamp: u64,
        index: u64,
        n: u32,
        rate: u32,
        flagged: bool,
    ) -> (u64, Option<Discontinuity>) {
        let gap = self.next.filter(|_| flagged).map(|expected| {
            self.clock = Clock::default();
            let frames = index.saturating_sub(expected).saturating_mul(16000) / rate as u64;
            if frames == 0 || frames > stamp {
                Discontinuity::Unknown
            } else {
                Discontinuity::Missing(frames)
            }
        });
        self.next = Some(index.saturating_add(n as u64));
        (self.clock.start(stamp, index, rate), gap)
    }
}

fn send_packet(
    tx: &SyncSender<Event>,
    ch: usize,
    stamp: u64,
    samples: Vec<f32>,
    rate: u32,
    gap: Option<Discontinuity>,
) -> bool {
    // A brief writer stall should backpressure this source, not discard the
    // packet and tear down a healthy WASAPI stream. Dropping rx unblocks send.
    if let Some(gap) = gap {
        if tx.send(Event::Gap(ch, stamp, gap)).is_err() {
            return false;
        }
    }
    tx.send(Event::Samples(ch, stamp, samples, rate)).is_ok()
}

pub struct Stop {
    pub session: Arc<AtomicBool>,
    pub source: AtomicBool,
}
impl Stop {
    pub fn stopped(&self) -> bool {
        self.session.load(Ordering::Acquire) || self.source.load(Ordering::Acquire)
    }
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
    stop: Arc<Stop>,
    start: u64,
    offset: u64,
) {
    if id.is_empty() {
        return;
    }
    let _ = initialize_mta();
    while !stop.stopped() {
        let _ = stream(ch, &id, &send, &stop, start, offset);
        if stop.stopped() || send.send(Event::Health(ch, false)).is_err() {
            break;
        }
        for _ in 0..20 {
            if stop.stopped() {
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
    stop: &Stop,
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
    if stop.stopped() {
        return Ok(());
    }
    client.start_stream()?;
    let _ = tx.send(Event::Health(ch, true));
    let mut clock = PacketClock::default();
    while !stop.stopped() {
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
        let (stamp, gap) = clock.packet(
            offset + time.saturating_sub(start) * 16 / 10000,
            b.index,
            n,
            rate,
            b.flags.data_discontinuity,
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
        if !send_packet(tx, ch, stamp, samples, rate, gap) {
            break;
        }
    }
    client.stop_stream()?;
    Ok(())
}
