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
pub fn hf_https_client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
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
        .build()?)
}

pub fn download(dir: &Path, m: Model) -> Result<()> {
    let path = dir.join(m.file());
    let part = path.with_extension("partial");
    ensure!(!part.is_symlink() && !path.is_symlink());
    if path.exists() && verify(&path, &m)? {
        return Ok(());
    }
    let url = m.url();
    let client = hf_https_client()?;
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

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HardwareProfile {
    pub adapter_name: Option<String>,
    pub dedicated_vram_mb: u64,
    pub total_ram_mb: u64,
    pub cpu_threads: usize,
    pub gpu_worker_available: bool,
    pub gpu_enabled: bool,
    pub recent_gpu_failures: u32,
    pub recommendation_reason: String,
}

pub fn recommend_model(
    _profile: crate::profiles::RecognitionProfile,
    hw: &HardwareProfile,
) -> &'static str {
    if hw.gpu_worker_available && hw.gpu_enabled && hw.recent_gpu_failures < 2 {
        if hw.dedicated_vram_mb >= 6144 {
            "large-v3-turbo"
        } else if hw.dedicated_vram_mb >= 2048 {
            "large-v3-turbo-q5_0"
        } else {
            "small"
        }
    } else if hw.total_ram_mb >= 6144 && hw.cpu_threads >= 6 {
        "small"
    } else {
        "base"
    }
}

fn build_recommendation_reason(hw: &HardwareProfile) -> String {
    let model = recommend_model(crate::profiles::RecognitionProfile::GeneralEnglish, hw);
    if hw.gpu_worker_available && hw.gpu_enabled && hw.recent_gpu_failures < 2 {
        let gpu_label = hw.adapter_name.as_deref().unwrap_or("Graphics adapter");
        match model {
            "large-v3-turbo" => format!(
                "{gpu_label} (~{} MB VRAM, Vulkan enabled): Large V3 Turbo gives maximum accuracy.",
                hw.dedicated_vram_mb
            ),
            "large-v3-turbo-q5_0" => format!(
                "{gpu_label} (~{} MB VRAM, Vulkan enabled): Large V3 Turbo (Q5_0) gives best accuracy within ~1.05 GB VRAM.",
                hw.dedicated_vram_mb
            ),
            _ => format!(
                "{gpu_label} (~{} MB VRAM): Whisper Small fits low GPU memory without risking out-of-memory errors.",
                hw.dedicated_vram_mb
            ),
        }
    } else {
        let model_label = if model == "small" {
            "Whisper Small"
        } else {
            "Whisper Base"
        };
        if hw.recent_gpu_failures >= 2 {
            format!(
                "CPU mode ({} MB RAM, {} threads) after recent GPU errors: {model_label} gives reliable local transcription.",
                hw.total_ram_mb, hw.cpu_threads
            )
        } else if hw.gpu_worker_available && !hw.gpu_enabled {
            format!(
                "CPU mode ({} MB RAM, {} threads, GPU acceleration turned off): {model_label} gives reliable local transcription.",
                hw.total_ram_mb, hw.cpu_threads
            )
        } else {
            format!(
                "CPU mode ({} MB RAM, {} threads): {model_label} gives reliable local transcription.",
                hw.total_ram_mb, hw.cpu_threads
            )
        }
    }
}

pub fn inspect_hardware(
    gpu_worker: bool,
    gpu_enabled: bool,
    recent_gpu_failures: u32,
) -> HardwareProfile {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let total_ram_mb = if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        mem.ullTotalPhys / (1024 * 1024)
    } else {
        0
    };
    let cpu_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let mut adapter_name: Option<String> = None;
    let mut dedicated_vram_mb: u64 = 0;
    let mut found_hw_adapter = false;

    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut idx = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(idx) } {
            idx += 1;
            if let Ok(desc) = unsafe { adapter.GetDesc1() } {
                if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
                    continue;
                }
                let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
                let len = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..len])
                    .trim()
                    .to_string();
                if !found_hw_adapter || vram_mb > dedicated_vram_mb {
                    found_hw_adapter = true;
                    dedicated_vram_mb = vram_mb;
                    adapter_name = if name.is_empty() { None } else { Some(name) };
                }
            }
        }
    }

    let mut hw = HardwareProfile {
        adapter_name,
        dedicated_vram_mb,
        total_ram_mb,
        cpu_threads,
        gpu_worker_available: gpu_worker,
        gpu_enabled,
        recent_gpu_failures,
        recommendation_reason: String::new(),
    };
    hw.recommendation_reason = build_recommendation_reason(&hw);
    hw
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::RecognitionProfile;

    fn sample_hw(
        dedicated_vram_mb: u64,
        total_ram_mb: u64,
        cpu_threads: usize,
        gpu_worker_available: bool,
        gpu_enabled: bool,
        recent_gpu_failures: u32,
    ) -> HardwareProfile {
        HardwareProfile {
            adapter_name: Some("NVIDIA RTX 500 Ada Generation Laptop GPU".to_string()),
            dedicated_vram_mb,
            total_ram_mb,
            cpu_threads,
            gpu_worker_available,
            gpu_enabled,
            recent_gpu_failures,
            recommendation_reason: String::new(),
        }
    }

    #[test]
    fn recommend_model_adapts_to_vram_ram_gpu_pref_and_failures() {
        let high_vram = sample_hw(8192, 16384, 8, true, true, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::GeneralEnglish, &high_vram),
            "large-v3-turbo"
        );

        let mid_vram = sample_hw(4096, 16384, 8, true, true, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::IndianEnglish, &mid_vram),
            "large-v3-turbo-q5_0"
        );

        let min_turbo_vram = sample_hw(2048, 8192, 8, true, true, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::Multilingual, &min_turbo_vram),
            "large-v3-turbo-q5_0"
        );

        let low_vram_igpu = sample_hw(1024, 16384, 8, true, true, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::GeneralEnglish, &low_vram_igpu),
            "small"
        );

        let gpu_disabled = sample_hw(8192, 16384, 8, true, false, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::GeneralEnglish, &gpu_disabled),
            "small"
        );

        let cpu_only_low_ram = sample_hw(4096, 4096, 4, false, true, 0);
        assert_eq!(
            recommend_model(RecognitionProfile::GeneralEnglish, &cpu_only_low_ram),
            "base"
        );

        let cpu_fallback_after_failures = sample_hw(4096, 16384, 8, true, true, 2);
        assert_eq!(
            recommend_model(
                RecognitionProfile::IndianEnglish,
                &cpu_fallback_after_failures
            ),
            "small"
        );

        let low_spec_after_failures = sample_hw(4096, 4096, 4, true, true, 3);
        assert_eq!(
            recommend_model(
                RecognitionProfile::GeneralEnglish,
                &low_spec_after_failures
            ),
            "base"
        );
    }

    #[test]
    fn inspect_hardware_reports_valid_ram_and_cpu_without_panicking() {
        let gpu_hw = inspect_hardware(true, true, 0);
        assert!(gpu_hw.total_ram_mb > 0);
        assert!(gpu_hw.cpu_threads >= 1);
        assert!(!gpu_hw.recommendation_reason.is_empty());

        let cpu_hw = inspect_hardware(false, false, 2);
        assert_eq!(cpu_hw.total_ram_mb, gpu_hw.total_ram_mb);
        assert_eq!(cpu_hw.cpu_threads, gpu_hw.cpu_threads);
        assert!(!cpu_hw.recommendation_reason.is_empty());
    }
}
