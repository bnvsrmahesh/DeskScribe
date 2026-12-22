use anyhow::{Result, ensure};
use meeting_assistant::{jobs::*, models::*};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::PathBuf,
};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
fn main() {
    if run().is_err() {
        std::process::exit(1)
    }
}

#[cfg(feature = "gpu")]
fn select_adapter() -> Result<i32> {
    use whisper_rs::whisper_rs_sys::{
        ggml_backend_vk_get_device_count, ggml_backend_vk_get_device_description,
    };
    // SAFETY: the Vulkan backend provides the count, and the output array is
    // writable for the advertised byte count. Keep adapter names out of logs.
    let count = unsafe { ggml_backend_vk_get_device_count() };
    ensure!(count > 0);
    for index in 0..count {
        let mut name = [0u8; 256];
        unsafe {
            ggml_backend_vk_get_device_description(index, name.as_mut_ptr().cast(), name.len())
        };
        if String::from_utf8_lossy(&name)
            .to_ascii_lowercase()
            .contains("nvidia")
        {
            return Ok(index);
        }
    }
    Ok(0)
}
fn initial_offset(config: &Value) -> u64 {
    config["offsetMs"].as_u64().unwrap_or(0)
}

fn timed_segment(
    channel: u8,
    offset: u64,
    duration: u64,
    start: i64,
    end: i64,
    text: &str,
) -> Option<Value> {
    let start = start.max(0) as u64 * 10;
    if text.trim().is_empty() || start >= duration {
        return None;
    }
    let end = (end.max(0) as u64 * 10).clamp(start, duration);
    Some(segment(channel, offset + start, offset + end, text))
}

fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let config: Value = serde_json::from_str(&line)?;
    let m = model(config["id"].as_str().unwrap_or(""))?;
    let file = PathBuf::from(config["models"].as_str().unwrap_or("")).join(m.file());
    ensure!(verify(&file, &m)?);
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(cfg!(feature = "gpu"));
    #[cfg(feature = "gpu")]
    cp.gpu_device(select_adapter()?);
    let engine = WhisperContext::new_with_params(file.to_str().unwrap(), cp)?;
    let mut state = engine.create_state()?;
    let lang = config["language"].as_str().unwrap_or("en");
    let mut offset = initial_offset(&config);
    loop {
        let mut size = [0; 4];
        input.read_exact(&mut size)?;
        let len = u32::from_le_bytes(size) as usize;
        if len == 0 {
            break;
        }
        ensure!(len <= 64000 * 30 && len % 4 == 0);
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes)?;
        let (a, b) = channels(&bytes);
        let mut out = vec![];
        for (ch, mut data) in [a, b].into_iter().enumerate() {
            if silent(&data) {
                continue;
            }
            if data.len() < 16000 {
                data.resize(16000, 0.)
            }
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            p.set_n_threads(config["threads"].as_i64().unwrap_or(4).clamp(1, 8) as i32);
            p.set_language(Some(lang));
            p.set_translate(false);
            p.set_no_context(true);
            p.set_print_progress(false);
            p.set_print_realtime(false);
            p.set_print_special(false);
            p.set_print_timestamps(false);
            state.full(p, &data)?;
            for s in state.as_iter() {
                let t = s.to_str_lossy()?;
                out.extend(timed_segment(
                    ch as u8,
                    offset,
                    len as u64 / 64,
                    s.start_timestamp(),
                    s.end_timestamp(),
                    &t,
                ));
            }
        }
        merge(&mut out);
        println!("{}", json!(out));
        io::stdout().flush()?;
        offset += len as u64 / 64;
    }
    Ok(())
}

#[test]
fn resumed_worker_offsets_and_clips_both_channel_timestamps() {
    let config = json!({"offsetMs":56000});
    let mut offset = initial_offset(&config);
    assert_eq!(
        timed_segment(1, offset, 1000, 37, 130, "remote"),
        Some(segment(1, 56370, 57000, "remote"))
    );
    offset += 1000;
    assert_eq!(
        timed_segment(0, offset, 1000, 0, 55, "local"),
        Some(segment(0, 57000, 57550, "local"))
    );
    assert_eq!(initial_offset(&json!({})), 0);
    assert_eq!(timed_segment(0, offset, 1000, 101, 110, "padding"), None);
}
