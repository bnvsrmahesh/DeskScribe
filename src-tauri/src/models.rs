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
pub fn model(name: &str) -> Result<Model> {
    CATALOG
        .iter()
        .find(|m| m.id == name)
        .copied()
        .ok_or(anyhow::anyhow!("Unknown model"))
}
impl Model {
    pub fn file(&self) -> String {
        format!("ggml-{}.bin", self.id)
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
    let url = format!(
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/{}",
        m.file()
    );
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
