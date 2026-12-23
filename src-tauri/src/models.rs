use anyhow::{Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::Duration,
};
#[derive(Serialize, Clone, Copy)]
pub struct Model {
    pub id: &'static str,
    pub size: u64,
    pub hash: &'static str,
}
pub const CATALOG: [Model; 5] = [
    Model {
        id: "small",
        size: 487601967,
        hash: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    },
    Model {
        id: "medium",
        size: 1533763059,
        hash: "6c14d5adee5f86394037b4e4e8b59f1673b6cee10e3cf0b11bbdbee79c156208",
    },
    Model {
        id: "large-v3-turbo",
        size: 1624555275,
        hash: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
    },
    Model {
        id: "large-v3-turbo-q5_0",
        size: 574041195,
        hash: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    },
    Model {
        id: "base",
        size: 147951465,
        hash: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
    },
];
pub const VAD_MODEL: Model = Model {
    id: "silero-v6.2.0",
    size: 885098,
    hash: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
};

pub fn is_vad(name: &str) -> bool {
    name == VAD_MODEL.id
}

pub fn model(name: &str) -> Result<Model> {
    CATALOG
        .iter()
        .find(|m| m.id == name)
        .copied()
        .ok_or(anyhow::anyhow!("Unknown model"))
}

pub fn model_or_vad(name: &str) -> Result<Model> {
    if is_vad(name) {
        Ok(VAD_MODEL)
    } else {
        model(name)
    }
}

impl Model {
    pub fn file(&self) -> String {
        format!("ggml-{}.bin", self.id)
    }
    pub fn url(&self) -> String {
        if is_vad(self.id) {
            format!(
                "https://huggingface.co/ggml-org/whisper-vad/resolve/main/{}",
                self.file()
            )
        } else {
            format!(
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/{}",
                self.file()
            )
        }
    }
    pub fn metadata(&self) -> serde_json::Value {
        match self.id {
            "base" => serde_json::json!({
                "family": "Whisper Base",
                "languages": "99 languages (multilingual)",
                "indianEnglishNote": "Fastest; lower accuracy on regional accents and jargon.",
                "estimatedRamMb": 450,
                "estimatedVramMb": 380,
                "gpuCompatible": true,
                "cpuCompatible": true,
                "recommendedFor": "Quick drafts on low-memory CPUs"
            }),
            "small" => serde_json::json!({
                "family": "Whisper Small",
                "languages": "99 languages (multilingual)",
                "indianEnglishNote": "Provisional CPU baseline; good everyday speed.",
                "estimatedRamMb": 900,
                "estimatedVramMb": 780,
                "gpuCompatible": true,
                "cpuCompatible": true,
                "recommendedFor": "Everyday CPU-only laptops"
            }),
            "medium" => serde_json::json!({
                "family": "Whisper Medium",
                "languages": "99 languages (multilingual)",
                "indianEnglishNote": "Strong v0.2.0 baseline; slower than Turbo Q5 on 4 GB GPU.",
                "estimatedRamMb": 2100,
                "estimatedVramMb": 2060,
                "gpuCompatible": true,
                "cpuCompatible": true,
                "recommendedFor": "High-accuracy baseline when GPU memory permits"
            }),
            "large-v3-turbo-q5_0" => serde_json::json!({
                "family": "Whisper Large V3 Turbo (Q5_0)",
                "languages": "99 languages (transcription only, no translation)",
                "indianEnglishNote": "Recommended for Indian English on 4 GB RTX 500 Ada GPU (~1.0 GB VRAM).",
                "estimatedRamMb": 1200,
                "estimatedVramMb": 1050,
                "gpuCompatible": true,
                "cpuCompatible": true,
                "recommendedFor": "Best accuracy-to-speed balance on 4 GB GPUs"
            }),
            "large-v3-turbo" => serde_json::json!({
                "family": "Whisper Large V3 Turbo (F16)",
                "languages": "99 languages (transcription only, no translation)",
                "indianEnglishNote": "Full-precision Turbo; tight on 4 GB GPU if other apps use VRAM.",
                "estimatedRamMb": 2200,
                "estimatedVramMb": 2300,
                "gpuCompatible": true,
                "cpuCompatible": true,
                "recommendedFor": "Maximum Turbo precision with 6+ GB VRAM"
            }),
            _ => serde_json::json!({
                "family": "Silero VAD",
                "languages": "Language-agnostic speech detector",
                "indianEnglishNote": "Skips confirmed silence before Whisper inference.",
                "estimatedRamMb": 40,
                "estimatedVramMb": 0,
                "gpuCompatible": false,
                "cpuCompatible": true,
                "recommendedFor": "Required for speech-aware silence skipping"
            }),
        }
    }
}
pub fn verify(path: &Path, m: &Model) -> Result<bool> {
    if path.symlink_metadata()?.file_type().is_symlink() || path.metadata()?.len() != m.size {
        return Ok(false);
    }
    let mut sha = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()) == m.hash)
}
pub fn download(dir: &Path, m: Model) -> Result<()> {
    let path = dir.join(m.file());
    let part = path.with_extension("partial");
    ensure!(!part.is_symlink() && !path.is_symlink());
    if path.exists() && verify(&path, &m)? {
        return Ok(());
    }
    let url = m.url();
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(3600))
        .connect_timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            let h = a.url().host_str().unwrap_or("");
            if a.previous().len() < 5
                && a.url().scheme() == "https"
                && (h == "huggingface.co"
                    || h.ends_with(".huggingface.co")
                    || h.ends_with(".hf.co"))
            {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .build()?;
    let mut n = part.metadata().map(|s| s.len()).unwrap_or(0);
    if n >= m.size {
        n = 0
    }
    ensure!(fs2::available_space(dir)? > m.size - n + 256_000_000);
    let mut request = client.get(url);
    if n > 0 {
        request = request.header("Range", format!("bytes={n}-"))
    }
    let mut response = request.send()?;
    let append = response.status().as_u16() == 206 && n > 0;
    if !append {
        ensure!(response.status().as_u16() == 200);
        n = 0
    }
    let mut f = File::options()
        .write(true)
        .truncate(!append)
        .append(append)
        .create(true)
        .open(&part)?;
    let mut buf = vec![0; 131072];
    loop {
        let len = response.read(&mut buf)?;
        if len == 0 {
            break;
        }
        n += len as u64;
        ensure!(n <= m.size);
        f.write_all(&buf[..len])?;
    }
    f.sync_all()?;
    drop(f);
    ensure!(verify(&part, &m)?, "Invalid download");
    fs::rename(&part, path)?;
    Ok(())
}
