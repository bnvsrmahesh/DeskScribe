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
fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let config: Value = serde_json::from_str(&line)?;
    let m = model(config["id"].as_str().unwrap_or(""))?;
    let file = PathBuf::from(config["models"].as_str().unwrap_or("")).join(m.file());
    ensure!(verify(&file, &m)?);
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(false);
    let engine = WhisperContext::new_with_params(file.to_str().unwrap(), cp)?;
    let mut state = engine.create_state()?;
    let lang = config["language"].as_str().unwrap_or("en");
    let mut offset = 0u64;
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
                let start = s.start_timestamp().max(0) as u64 * 10;
                if !t.trim().is_empty() && start < len as u64 / 64 {
                    out.push(segment(
                        ch as u8,
                        offset + start,
                        offset + (s.end_timestamp().max(0) as u64 * 10).min(len as u64 / 64),
                        &t,
                    ))
                }
            }
        }
        merge(&mut out);
        println!("{}", json!(out));
        io::stdout().flush()?;
        offset += len as u64 / 64;
    }
    Ok(())
}
