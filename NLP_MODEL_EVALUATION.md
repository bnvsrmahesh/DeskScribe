# DeskScribe v0.4.0 — Local NLP Embedding Model Evaluation

**Date:** 2026-12-24  
**Platform:** Windows x64, offline CPU-only ONNX Runtime (`onnxruntime.dll` v1.31.1, SHA-256 `beb6e1edba0e74c132453fe4df113da2ea2b99ef8ea7dfc25696a872efd11c45`, Authenticode `CN=Microsoft Corporation`, `ORT_DISABLE_TELEMETRY=1`, `intra_threads = 2`)  
**Evaluation Harness:** `src-tauri/src/bin/classification_eval.rs` (`seed = 202612240040`, 540 transcripts across 12 overlapping projects: 156 train/history, 120 dev, 264 held-out test, zero split leakage)

## 1. Candidate Models & Verified Artifacts

All downloadable models are pinned to immutable Hugging Face commit revisions with exact byte-size and SHA-256 verification for all 5 required files (`model.onnx`, `tokenizer.json`, `config.json`, `tokenizer_config.json`, `special_tokens_map.json`). No Hugging Face token, login, or external API is required.

| Model ID | Source Repo & Immutable Revision | License | Dims | Pooling / Prefix | Disk (MB) | Peak RAM (MB) | Cold Start (ms) | Median / P95 Latency (ms) | Status |
|---|---|---|---:|---|---:|---:|---:|---:|---|
| `multilingual-e5-small` | `intfloat/multilingual-e5-small` @ `614241f622f53c4eeff9890bdc4f31cfecc418b3` | MIT | 384 | Mean / `query:` & `passage:` | 464.8 | 837.3 | 13,627 | 96.7 / 132.4 | **Recommended Default** |
| `bge-small-en-v1.5` | `Xenova/bge-small-en-v1.5` @ `ea104dacec62c0de699686887e3f920caeb4f3e3` | MIT | 384 | CLS / none | 127.6 | 239.8 | 6,578 | 80.5 / 135.1 | **Low-RAM English Option** |
| `multilingual-e5-base` | `intfloat/multilingual-e5-base` @ `cea84a7cfcd78e04bc1ef6c7182a06fc72a22fbb` | MIT | 768 | Mean / `query:` & `passage:` | 1,074.9 | 1,460.3 | 21,438 | 311.6 / 477.3 | Optional High-Accuracy |
| `bge-m3` | `BAAI/bge-m3` | MIT | 1024 | Mean / none | ~2,200 | ~2,600 | — | — | Local-import only (`gated: true`) |
| `embeddinggemma-300m` | `google/embeddinggemma-300m` | Gemma | 768 | Mean / task prompt | ~620 | ~950 | — | — | Local-import only (gated license) |

> Note: `BAAI/bge-small-en-v1.5` publishes PyTorch weights only; the verified MIT ONNX export `Xenova/bge-small-en-v1.5` (`ea104dacec62c0de699686887e3f920caeb4f3e3`) was independently downloaded, hashed, and benchmarked.

## 2. Held-Out Test Comparison (264 Transcripts: 216 Known, 18 Competing, 22 Unknown, 8 Non-Speech)

| Model & Strategy | Top-1 | Top-3 | F1 (Prop+Auto) | Auto Decisions | Auto Precision | Auto Coverage | Unknown Rejection | Safety Violations | Auto-File Gate |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `lexical-only` | 100.0% | 100.0% | 86.3% | 0 / 216 | 0.0% | 0.0% | 100.0% | 0 | FAIL (Suggestion Mode) |
| `bge-small-en-v1.5` (semantic-only) | 99.1% | 100.0% | 83.2% | 0 / 216 | 0.0% | 0.0% | 100.0% | 0 | FAIL |
| `bge-small-en-v1.5` (hybrid) | 100.0% | 100.0% | 96.9% | 146 / 216 | 100.0% | 67.6% | 100.0% | 0 | PASS |
| `bge-small-en-v1.5` (hybrid+history) | 100.0% | 100.0% | 99.1% | 163 / 216 | 100.0% | 75.5% | 100.0% | 0 | PASS |
| `multilingual-e5-small` (semantic-only) | 96.3% | 99.1% | 51.0% | 0 / 216 | 0.0% | 0.0% | 100.0% | 0 | FAIL |
| `multilingual-e5-small` (hybrid) | 100.0% | 100.0% | 100.0% | 164 / 216 | 100.0% | 75.9% | 100.0% | 0 | PASS |
| `multilingual-e5-small` (hybrid+history) | 100.0% | 100.0% | 96.7% | 186 / 216 | 100.0% | 86.1% | 100.0% | 0 | **PASS (Selected)** |
| `multilingual-e5-base` (semantic-only) | 100.0% | 100.0% | 56.0% | 0 / 216 | 0.0% | 0.0% | 100.0% | 0 | FAIL |
| `multilingual-e5-base` (hybrid) | 100.0% | 100.0% | 100.0% | 164 / 216 | 100.0% | 75.9% | 100.0% | 0 | PASS |
| `multilingual-e5-base` (hybrid+history) | 100.0% | 100.0% | 97.1% | 186 / 216 | 100.0% | 86.1% | 100.0% | 0 | PASS |

## 3. Selection Decision & Trade-Offs

1. **Selected Default Model: `multilingual-e5-small`**
   - Achieves identical held-out auto-filing coverage (`86.1%`, `186/216` decisions) and precision (`100.0%`, `0` safety violations) to `multilingual-e5-base` while using **56.8% less disk space** (464.8 MB vs. 1,074.9 MB), **42.7% less peak RAM** (837.3 MB vs. 1,460.3 MB), and **3.2x faster median CPU latency** (96.7 ms vs. 311.6 ms).
   - Handles Indian English, Hinglish (Latin), and Hinglish (Devanagari) with `100.0%` Top-1 accuracy in hybrid and hybrid+history modes.
2. **Low-RAM English Alternative: `bge-small-en-v1.5`**
   - Uses only `127.6 MB` on disk and `239.8 MB` peak RAM with `80.5 ms` median latency, passing the auto-file gate at `75.5%` coverage and `100.0%` precision (`0` safety violations). Ideal for 8 GB RAM laptops with primarily English meetings.
3. **Runtime Safety Policy**
   - **Suggestion Mode remains the default** (`allowAutoFile: false`).
   - Because `multilingual-e5-small` (and `bge-small-en-v1.5` / `multilingual-e5-base`) passed the strict automatic-filing gate (`>= 98%` precision, `>= 50%` coverage, `>= 100` held-out decisions, `0` safety violations), users may explicitly opt in to Automatic Filing once a verified semantic model is installed.
   - When no semantic model is downloaded (`lexical-only` fallback), automatic filing is **never** enabled; DeskScribe stays strictly in Suggestion Mode.
   - Embedding inference always yields to active recording and Whisper transcription, caps CPU intra-op threads at `2`, and unloads the ONNX session after `90s` of inactivity.
