use anyhow::{Context, Result, bail};
use meeting_assistant::embedding_models::{CATALOG, file_sha256};
use meeting_assistant::models::hf_https_client;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

fn eval_models_root() -> PathBuf {
    if let Ok(p) = std::env::var("DESKSCRIBE_EVAL_MODELS") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::temp_dir().join("deskscribe_eval_models")
}

fn fetch_file(client: &reqwest::blocking::Client, url: &str, dest: &Path) -> Result<(u64, String)> {
    if dest.exists() && dest.metadata()?.len() > 0 {
        let len = dest.metadata()?.len();
        let sha = file_sha256(dest)?;
        return Ok((len, sha));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("part");
    let mut resp = client
        .get(url)
        .send()
        .with_context(|| format!("GET {url}"))?
        .error_for_status()
        .with_context(|| format!("HTTP status for {url}"))?;
    if let Some(commit) = resp.headers().get("x-repo-commit").and_then(|v| v.to_str().ok()) {
        println!("    x-repo-commit={commit}");
    }
    let mut out = File::create(&tmp)?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = std::io::Read::read(&mut resp, &mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        total += n as u64;
    }
    out.flush()?;
    drop(out);
    fs::rename(&tmp, dest)?;
    let sha = file_sha256(dest)?;
    Ok((total, sha))
}

fn fetch_models(model_ids: &[&str]) -> Result<()> {
    let root = eval_models_root();
    fs::create_dir_all(&root)?;
    let client = hf_https_client()?;
    for id in model_ids {
        let spec = CATALOG
            .iter()
            .find(|m| m.id == *id)
            .with_context(|| format!("Unknown model id: {id}"))?;
        let dir = root.join(spec.id);
        fs::create_dir_all(&dir)?;
        println!("=== {} ({} @ {}) ===", spec.id, spec.repo_id, spec.revision);
        let files: Vec<(&str, &str)> = if spec.id == "bge-small-en-v1.5" {
            vec![
                ("model.onnx", "onnx/model.onnx"),
                ("tokenizer.json", "tokenizer.json"),
                ("config.json", "config.json"),
                ("tokenizer_config.json", "tokenizer_config.json"),
                ("special_tokens_map.json", "special_tokens_map.json"),
            ]
        } else {
            vec![
                ("model.onnx", "onnx/model.onnx"),
                ("tokenizer.json", "onnx/tokenizer.json"),
                ("config.json", "config.json"),
                ("tokenizer_config.json", "tokenizer_config.json"),
                ("special_tokens_map.json", "special_tokens_map.json"),
            ]
        };
        for (local_name, remote_path) in files {
            let url = format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                spec.repo_id, spec.revision, remote_path
            );
            let dest = dir.join(local_name);
            let (len, sha) = fetch_file(&client, &url, &dest)?;
            println!("  {local_name} ({remote_path}): size={len} sha256={sha}");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--fetch-models") {
        let ids: Vec<&str> = if args.len() > 2 && !args[2].starts_with("--") {
            args[2..].iter().map(|s| s.as_str()).collect()
        } else {
            vec![
                "bge-small-en-v1.5",
                "multilingual-e5-small",
                "multilingual-e5-base",
            ]
        };
        return fetch_models(&ids);
    }
    bail!("Usage: classification_eval --fetch-models [model_id ...]");
}
