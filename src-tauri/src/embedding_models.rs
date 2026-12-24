use crate::models::hf_https_client;
use anyhow::{Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const ORT_DLL_VERSION: &str = "1.31.1";
pub const ORT_DLL_SIZE: u64 = 31_736_672;
pub const ORT_DLL_SHA256: &str =
    "beb6e1edba0e74c132453fe4df113da2ea2b99ef8ea7dfc25696a872efd11c45";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedPrefixPolicy {
    E5QueryPassage,
    BgeNone,
    GemmaTaskPrompt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelArtifact {
    pub local_name: &'static str,
    pub remote_path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub repo_id: &'static str,
    pub revision: &'static str,
    pub dimensions: usize,
    pub max_tokens: usize,
    pub quantization: &'static str,
    pub license: &'static str,
    pub gated: bool,
    pub download_bytes: u64,
    pub est_ram_mb: u64,
    pub languages: &'static str,
    pub use_case: &'static str,
    pub prefix_policy: EmbedPrefixPolicy,
    pub artifacts: &'static [ModelArtifact],
}

// Pinned against immutable Hugging Face commits (MIT-licensed public ONNX exports).
// All artifact byte sizes and SHA-256 digests were independently fetched and verified.
pub const E5_SMALL_ARTIFACTS: &[ModelArtifact] = &[
    ModelArtifact {
        local_name: "model.onnx",
        remote_path: "onnx/model.onnx",
        size: 470_268_510,
        sha256: "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
    },
    ModelArtifact {
        local_name: "tokenizer.json",
        remote_path: "onnx/tokenizer.json",
        size: 17_082_730,
        sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
    },
    ModelArtifact {
        local_name: "config.json",
        remote_path: "config.json",
        size: 655,
        sha256: "69137736cab8b8903a07fe8afaafdda25aac55415a12a55d1bffa9f581abf959",
    },
    ModelArtifact {
        local_name: "tokenizer_config.json",
        remote_path: "tokenizer_config.json",
        size: 443,
        sha256: "a1d6bc8734a6f635dc158508bef000f8e2e5a759c7d92f984b2c86e5ff53425b",
    },
    ModelArtifact {
        local_name: "special_tokens_map.json",
        remote_path: "special_tokens_map.json",
        size: 167,
        sha256: "d05497f1da52c5e09554c0cd874037a083e1dc1b9cfd48034d1c717f1afc07a7",
    },
];

pub const E5_BASE_ARTIFACTS: &[ModelArtifact] = &[
    ModelArtifact {
        local_name: "model.onnx",
        remote_path: "onnx/model.onnx",
        size: 1_110_059_084,
        sha256: "84a4d426f7e87a6bf5bf195f0bae2c4a7d15f675b23ca96f42fab8326d7a77aa",
    },
    ModelArtifact {
        local_name: "tokenizer.json",
        remote_path: "onnx/tokenizer.json",
        size: 17_082_660,
        sha256: "62c24cdc13d4c9952d63718d6c9fa4c287974249e16b7ade6d5a85e7bbb75626",
    },
    ModelArtifact {
        local_name: "config.json",
        remote_path: "config.json",
        size: 694,
        sha256: "9dab198f24c8c0879e481cf7822005d5ecbceedbacb390ffafa594e28d31bac4",
    },
    ModelArtifact {
        local_name: "tokenizer_config.json",
        remote_path: "tokenizer_config.json",
        size: 418,
        sha256: "efb5c0d09722e5fe59a462cd2a9976ee216d55b037597d997cd3fe833216da15",
    },
    ModelArtifact {
        local_name: "special_tokens_map.json",
        remote_path: "special_tokens_map.json",
        size: 280,
        sha256: "06e405a36dfe4b9604f484f6a1e619af1a7f7d09e34a8555eb0b77b66318067f",
    },
];

pub const BGE_SMALL_ARTIFACTS: &[ModelArtifact] = &[
    ModelArtifact {
        local_name: "model.onnx",
        remote_path: "onnx/model.onnx",
        size: 133_093_490,
        sha256: "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
    },
    ModelArtifact {
        local_name: "tokenizer.json",
        remote_path: "tokenizer.json",
        size: 711_396,
        sha256: "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
    },
    ModelArtifact {
        local_name: "config.json",
        remote_path: "config.json",
        size: 683,
        sha256: "fa73f90bf92c8cace1fbcb709626306f2bdbc9ea3e5b5f94b440df9b6aa56350",
    },
    ModelArtifact {
        local_name: "tokenizer_config.json",
        remote_path: "tokenizer_config.json",
        size: 366,
        sha256: "9261e7d79b44c8195c1cada2b453e55b00aeb81e907a6664974b4d7776172ab3",
    },
    ModelArtifact {
        local_name: "special_tokens_map.json",
        remote_path: "special_tokens_map.json",
        size: 125,
        sha256: "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3",
    },
];

pub const CATALOG: [EmbeddingModelSpec; 5] = [
    EmbeddingModelSpec {
        id: "multilingual-e5-small",
        name: "Multilingual E5 Small",
        repo_id: "intfloat/multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        dimensions: 384,
        max_tokens: 512,
        quantization: "FP32",
        license: "MIT",
        gated: false,
        download_bytes: 487_352_505,
        est_ram_mb: 650,
        languages: "100 languages (English, Hindi, Telugu, Hinglish)",
        use_case: "Fast multilingual CPU embeddings for mixed English and Indian languages",
        prefix_policy: EmbedPrefixPolicy::E5QueryPassage,
        artifacts: E5_SMALL_ARTIFACTS,
    },
    EmbeddingModelSpec {
        id: "multilingual-e5-base",
        name: "Multilingual E5 Base",
        repo_id: "intfloat/multilingual-e5-base",
        revision: "cea84a7cfcd78e04bc1ef6c7182a06fc72a22fbb",
        dimensions: 768,
        max_tokens: 512,
        quantization: "FP32",
        license: "MIT",
        gated: false,
        download_bytes: 1_127_143_136,
        est_ram_mb: 1400,
        languages: "100 languages (English, Hindi, Telugu, Hinglish)",
        use_case: "Higher-capacity multilingual semantic matching on 16+ GB RAM laptops",
        prefix_policy: EmbedPrefixPolicy::E5QueryPassage,
        artifacts: E5_BASE_ARTIFACTS,
    },
    EmbeddingModelSpec {
        id: "bge-small-en-v1.5",
        name: "BGE Small English v1.5",
        repo_id: "Xenova/bge-small-en-v1.5",
        revision: "ea104dacec62c0de699686887e3f920caeb4f3e3",
        dimensions: 384,
        max_tokens: 512,
        quantization: "FP32",
        license: "MIT",
        gated: false,
        download_bytes: 133_806_060,
        est_ram_mb: 280,
        languages: "English",
        use_case: "Smallest, fastest English-focused CPU embedding model",
        prefix_policy: EmbedPrefixPolicy::BgeNone,
        artifacts: BGE_SMALL_ARTIFACTS,
    },
    EmbeddingModelSpec {
        id: "bge-m3",
        name: "BGE-M3 (Local Import)",
        repo_id: "BAAI/bge-m3",
        revision: "local-import",
        dimensions: 1024,
        max_tokens: 8192,
        quantization: "FP32",
        license: "MIT",
        gated: true,
        download_bytes: 0,
        est_ram_mb: 2800,
        languages: "100+ languages",
        use_case: "Long-context multilingual embeddings via local folder import (external ONNX data >2 GB)",
        prefix_policy: EmbedPrefixPolicy::BgeNone,
        artifacts: &[],
    },
    EmbeddingModelSpec {
        id: "embeddinggemma-300m",
        name: "Google EmbeddingGemma 300M (Local Import)",
        repo_id: "google/embeddinggemma-300m",
        revision: "local-import",
        dimensions: 768,
        max_tokens: 2048,
        quantization: "ONNX",
        license: "Gemma Terms of Use (gated)",
        gated: true,
        download_bytes: 0,
        est_ram_mb: 950,
        languages: "100+ languages",
        use_case: "Optional local folder import only (no Hugging Face login or token stored)",
        prefix_policy: EmbedPrefixPolicy::GemmaTaskPrompt,
        artifacts: &[],
    },
];

pub fn validate_model_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && !id.contains("..")
            && !id.contains('/')
            && !id.contains('\\')
            && !id.contains(':')
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
        "Invalid embedding model identifier."
    );
    Ok(())
}

pub fn find_spec(id: &str) -> Result<&'static EmbeddingModelSpec> {
    validate_model_id(id)?;
    CATALOG
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown embedding model: {id}"))
}

pub fn models_root(home: &Path) -> PathBuf {
    home.join("embeddings")
}

pub fn model_dir(home: &Path, id: &str) -> Result<PathBuf> {
    validate_model_id(id)?;
    Ok(models_root(home).join(id))
}

pub fn artifact_url(spec: &EmbeddingModelSpec, artifact: &ModelArtifact) -> String {
    format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        spec.repo_id, spec.revision, artifact.remote_path
    )
}

pub fn file_sha256(path: &Path) -> Result<String> {
    ensure!(!path.symlink_metadata()?.file_type().is_symlink());
    let mut sha = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

pub fn verify_file_exact(path: &Path, expected_size: u64, expected_sha256: &str) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let meta = path.symlink_metadata()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(false);
    }
    if meta.len() != expected_size {
        return Ok(false);
    }
    if expected_sha256.len() != 64 || expected_sha256.chars().all(|c| c == '0') {
        return Ok(false);
    }
    Ok(file_sha256(path)? == expected_sha256.to_ascii_lowercase())
}

pub fn verify_ort_dll(path: &Path) -> Result<bool> {
    verify_file_exact(path, ORT_DLL_SIZE, ORT_DLL_SHA256)
}

pub fn is_model_installed(home: &Path, spec: &EmbeddingModelSpec) -> Result<bool> {
    let dir = model_dir(home, spec.id)?;
    if !dir.try_exists()? {
        return Ok(false);
    }
    if spec.gated {
        return Ok(dir.join("model.onnx").is_file() && dir.join("tokenizer.json").is_file());
    }
    if spec.artifacts.is_empty() {
        return Ok(false);
    }
    for art in spec.artifacts {
        if !verify_file_exact(&dir.join(art.local_name), art.size, art.sha256)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn download_and_verify(
    home: &Path,
    spec: &EmbeddingModelSpec,
    mut progress: impl FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    validate_model_id(spec.id)?;
    if spec.gated {
        bail!(
            "{} is a gated model and cannot be downloaded automatically. Use local folder import instead.",
            spec.name
        );
    }
    ensure!(
        !spec.artifacts.is_empty(),
        "Model {} has no downloadable artifacts configured.",
        spec.id
    );
    for art in spec.artifacts {
        ensure!(
            art.sha256.len() == 64 && !art.sha256.chars().all(|c| c == '0'),
            "Model {} artifact {} does not have a pinned SHA-256 digest.",
            spec.id,
            art.local_name
        );
    }

    let root = models_root(home);
    fs::create_dir_all(&root)?;
    let final_dir = root.join(spec.id);
    if is_model_installed(home, spec)? {
        return Ok(final_dir);
    }

    let total_bytes: u64 = spec.artifacts.iter().map(|a| a.size).sum();
    ensure!(
        fs2::available_space(&root)? > total_bytes + 256_000_000,
        "Insufficient disk space to download embedding model."
    );

    let staging = root.join(format!("{}.staging", spec.id));
    if staging.try_exists()? {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;

    let client = hf_https_client()?;
    let mut downloaded_total = 0u64;

    let result: Result<()> = (|| {
        for art in spec.artifacts {
            ensure!(!cancel.load(Ordering::Acquire), "Download cancelled.");
            let dst = staging.join(art.local_name);
            let url = artifact_url(spec, art);
            let mut resp = client.get(&url).send()?;
            ensure!(
                resp.status().is_success(),
                "Failed to download {} (HTTP {}).",
                art.local_name,
                resp.status()
            );
            let mut f = File::create(&dst)?;
            let mut sha = Sha256::new();
            let mut buf = vec![0u8; 131_072];
            let mut file_bytes = 0u64;
            loop {
                ensure!(!cancel.load(Ordering::Acquire), "Download cancelled.");
                let n = resp.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                file_bytes += n as u64;
                ensure!(
                    file_bytes <= art.size,
                    "Downloaded file {} exceeded expected size.",
                    art.local_name
                );
                sha.update(&buf[..n]);
                f.write_all(&buf[..n])?;
                downloaded_total += n as u64;
                progress(downloaded_total, total_bytes);
            }
            f.sync_all()?;
            ensure!(
                file_bytes == art.size,
                "Incomplete download for {} ({} of {} bytes).",
                art.local_name,
                file_bytes,
                art.size
            );
            let digest = format!("{:x}", sha.finalize());
            ensure!(
                digest == art.sha256.to_ascii_lowercase(),
                "SHA-256 verification failed for {}.",
                art.local_name
            );
        }
        Ok(())
    })();

    if let Err(err) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    if final_dir.try_exists()? {
        fs::remove_dir_all(&final_dir)?;
    }
    fs::rename(&staging, &final_dir)?;
    Ok(final_dir)
}

pub fn import_local_gemma(home: &Path, source_folder: &Path) -> Result<PathBuf> {
    ensure!(
        source_folder.is_dir(),
        "Local EmbeddingGemma folder does not exist."
    );
    let src_onnx = if source_folder.join("model.onnx").is_file() {
        source_folder.join("model.onnx")
    } else if source_folder.join("onnx").join("model.onnx").is_file() {
        source_folder.join("onnx").join("model.onnx")
    } else {
        bail!("Local folder must contain model.onnx (or onnx/model.onnx).");
    };
    let src_tok = if source_folder.join("tokenizer.json").is_file() {
        source_folder.join("tokenizer.json")
    } else if source_folder.join("onnx").join("tokenizer.json").is_file() {
        source_folder.join("onnx").join("tokenizer.json")
    } else {
        bail!("Local folder must contain tokenizer.json.");
    };
    ensure!(
        !src_onnx.symlink_metadata()?.file_type().is_symlink()
            && !src_tok.symlink_metadata()?.file_type().is_symlink(),
        "Symlinks are not allowed in local model import."
    );
    ensure!(
        src_onnx.metadata()?.len() > 0 && src_tok.metadata()?.len() > 0,
        "Imported ONNX model and tokenizer files must be non-empty."
    );

    let root = models_root(home);
    fs::create_dir_all(&root)?;
    let staging = root.join("embeddinggemma-300m.staging");
    if staging.try_exists()? {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    fs::copy(&src_onnx, staging.join("model.onnx"))?;
    fs::copy(&src_tok, staging.join("tokenizer.json"))?;

    let final_dir = root.join("embeddinggemma-300m");
    if final_dir.try_exists()? {
        fs::remove_dir_all(&final_dir)?;
    }
    fs::rename(&staging, &final_dir)?;
    Ok(final_dir)
}

pub fn remove_model(home: &Path, id: &str) -> Result<()> {
    let dir = model_dir(home, id)?;
    if dir.try_exists()? {
        fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_traversal_model_ids_are_rejected() {
        assert!(validate_model_id("../evil").is_err());
        assert!(validate_model_id("foo/bar").is_err());
        assert!(validate_model_id("foo\\bar").is_err());
        assert!(validate_model_id("C:evil").is_err());
        assert!(validate_model_id("").is_err());
        assert!(validate_model_id("multilingual-e5-small").is_ok());
    }

    #[test]
    fn gated_gemma_rejects_automatic_download_and_supports_local_import() {
        let dir = tempfile::tempdir().unwrap();
        let spec = find_spec("embeddinggemma-300m").unwrap();
        assert!(spec.gated);

        let cancel = AtomicBool::new(false);
        let err = download_and_verify(dir.path(), spec, |_, _| {}, &cancel);
        assert!(err.is_err(), "gated model must reject automatic HF download");

        let local_src = dir.path().join("user_gemma");
        fs::create_dir_all(&local_src).unwrap();
        fs::write(local_src.join("model.onnx"), b"fake-onnx-bytes").unwrap();
        fs::write(local_src.join("tokenizer.json"), b"{\"version\":\"1.0\"}").unwrap();

        let imported = import_local_gemma(dir.path(), &local_src).unwrap();
        assert!(imported.join("model.onnx").is_file());
        assert!(imported.join("tokenizer.json").is_file());
        assert!(is_model_installed(dir.path(), spec).unwrap());
    }

    #[test]
    fn verify_file_exact_rejects_wrong_size_and_wrong_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.bin");
        fs::write(&path, b"hello deskscribe").unwrap();
        let digest = file_sha256(&path).unwrap();

        assert!(verify_file_exact(&path, 16, &digest).unwrap());
        assert!(!verify_file_exact(&path, 15, &digest).unwrap());
        assert!(!verify_file_exact(&path, 16, &"a".repeat(64)).unwrap());
        assert!(!verify_file_exact(&path, 16, &"0".repeat(64)).unwrap());
    }
}
