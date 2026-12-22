use meeting_assistant::timeline::*;
#[test]
fn accelerated_two_hour_wav_writes_every_frame_and_repairs_header() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Audio.wav.partial");
    let mut wav = std::fs::File::create(&path).unwrap();
    wav.write_all(&header(0)).unwrap();
    let mut timeline = Timeline::default();
    let mut bytes = vec![0u8; 64000];
    for second in 0..7200u64 {
        let start = second * 16000;
        timeline.push(0, start, &[0.5; 480], 48000);
        timeline.push(1, start, &[-0.5; 441], 44100);
        let samples = timeline.drain(16000);
        assert_eq!(samples.len(), 32000);
        for (out, sample) in bytes.chunks_exact_mut(2).zip(samples) {
            out.copy_from_slice(&sample.to_le_bytes());
        }
        wav.write_all(&bytes).unwrap();
        if second == 3599 {
            assert_eq!(wav.metadata().unwrap().len(), 230400044);
        }
    }
    wav.sync_all().unwrap();
    drop(wav);
    let ms = meeting_assistant::library::repair(temp.path()).unwrap();
    assert_eq!(ms, 7200000);
    let mut saved = std::fs::File::open(temp.path().join("Audio.wav")).unwrap();
    let mut h = [0; 44];
    saved.read_exact(&mut h).unwrap();
    assert_eq!(h, header(460800000));
    for second in [0, 3599, 3600, 7199] {
        saved.seek(SeekFrom::Start(44 + second * 64000)).unwrap();
        saved.read_exact(&mut bytes).unwrap();
        assert_eq!(i16::from_le_bytes(bytes[0..2].try_into().unwrap()), 16383);
        assert_eq!(i16::from_le_bytes(bytes[2..4].try_into().unwrap()), -16383);
        assert!(bytes[640..].iter().all(|v| *v == 0));
    }
}
#[test]
fn cutoff_drops_buffered_private_speech() {
    let mut timeline = Timeline::default();
    timeline.push(0, 0, &[1.; 10], 16000);
    let until = cutoff(10000, 0, Some(12500), 20000);
    assert_eq!(until, 4);
    timeline.drain(until as usize);
    timeline.clear_pending();
    assert_eq!(timeline.drain(6), vec![0; 12]);
}
#[test]
fn startup_requires_all_requested_sources() {
    assert!(!ready([true, true], [true, false]));
    assert!(!ready([true, true], [false, false]));
    assert!(ready([false, true], [false, true]));
}
#[test]
fn different_rates_keep_alignment_over_two_hours() {
    for rate in [44100, 48000] {
        let mut clock = Clock::default();
        let mut pos = 0;
        for tick in 0..7200 {
            let synced = clock.start(tick * 16000, pos, rate);
            assert!(synced.abs_diff(tick * 16000) < 1600);
            pos += rate as u64 + 4;
        }
    }
}
#[test]
fn missing_and_overlapping_channels() {
    let mut t = Timeline::default();
    t.push(0, 0, &[1., 1., 1., 1.], 16000);
    t.push(1, 1, &[-1., -1.], 16000);
    assert_eq!(
        t.drain(4),
        [32767, 0, 32767, -32767, 32767, -32767, 32767, 0]
    );
    t.push(1, 0, &[1., 1.], 16000);
    assert_eq!(t.drain(1), [0, 0]);
}
#[test]
fn stereo_header_and_paused_clock() {
    let header = header(64000);
    assert_eq!(&header[0..4], b"RIFF");
    assert_eq!(&header[40..], &64000u32.to_le_bytes());
    assert_eq!(elapsed_frames(5000, 2000), 48000);
}
