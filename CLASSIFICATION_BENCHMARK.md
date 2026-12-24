# DeskScribe v0.4.0 — Classification Benchmark Report

**Benchmark Binary:** `src-tauri/src/bin/classification_eval.rs`  
**Fixed Seed:** `202612240040`  
**Raw JSON Output:** `src-tauri/target/classification_benchmark.json`  
**Runtime:** Offline CPU-only ONNX Runtime (`onnxruntime.dll` v1.31.1, `intra_threads = 2`, telemetry disabled)

## 1. Corpus Design & Zero-Leakage Splits

| Split | Transcripts | Purpose |
|---|---:|---|
| `train` (Historical) | 156 | Computes per-project historical centroids only (13 per project across 12 projects). Never evaluated. |
| `dev` (Calibration) | 120 | Grid-searches hybrid weights `[w_lex, w_sem, w_hist]` and decision thresholds subject to `0` safety violations. |
| `test` (Held-Out) | 264 | Frozen calibrated configuration evaluated **once** (216 known-project + 18 competing dual-project + 22 unrelated/unknown + 8 non-speech/corrupt). |
| **Total** | **540** | **12 overlapping projects** (6 pairs sharing client/domain prefixes: Phoenix Payments/Mobile, Atlas Core/Analytics, Vanguard Cloud/Compliance, Kaveri Retail/Logistics, Nakshatra AI/Data, Horizon CRM/Billing). |

## 2. Calibrated Parameters (Frozen from Dev Split)

| Strategy | Weights `[Lex, Sem, Hist]` | `needsReviewMin` | `proposedMin` | `autoFileMin` | `autoFileMargin` | `minMargin` |
|---|---|---:|---:|---:|---:|---:|
| `multilingual-e5-small` (hybrid) | `[0.50, 0.50, 0.00]` | 0.30 | 0.48 | 0.68 | 0.12 | 0.10 |
| `multilingual-e5-small` (hybrid+history) | `[0.40, 0.35, 0.25]` | 0.30 | 0.48 | 0.68 | 0.12 | 0.10 |
| `bge-small-en-v1.5` (hybrid+history) | `[0.35, 0.40, 0.25]` | 0.30 | 0.48 | 0.68 | 0.12 | 0.10 |
| `multilingual-e5-base` (hybrid+history) | `[0.40, 0.35, 0.25]` | 0.30 | 0.48 | 0.68 | 0.12 | 0.10 |

## 3. Held-Out Per-Category Breakdown (`multilingual-e5-small:hybrid+history`)

| Category | Held-Out Count | Top-1 / Safe Rejection | Notes |
|---|---:|---:|---|
| Standard English | 60 | 60 / 60 (100.0%) | Clean project + ticket/vocabulary cues |
| Indian English | 36 | 36 / 36 (100.0%) | Indian enterprise phrasing ("preponed", "do the needful", "revert back") |
| Hinglish (Latin) | 36 | 36 / 36 (100.0%) | Romanized Hindi + English technical terms |
| Hinglish (Devanagari) | 24 | 24 / 24 (100.0%) | Native Devanagari script + client/domain terms |
| ASR Typos | 24 | 24 / 24 (100.0%) | Phonetic ASR corruptions ("Fenix", "Attlas", "Kavery", "Horizen") |
| Semantic Paraphrase | 24 | 24 / 24 (100.0%) | Zero exact project name or ticket prefix mentions |
| Long Late-Clue | 12 | 12 / 12 (100.0%) | 28 filler segments before late project clues (strided 24-chunk sampling) |
| Competing Projects | 18 | 18 / 18 (100.0%) | Zero auto-files (`0` safety violations) |
| Unknown / Unrelated | 22 | 22 / 22 (100.0%) | HR, IT Wi-Fi, lunch, fire drill, cricket turf — 100% rejected |
| Non-Speech / Corrupt | 8 | 8 / 8 (100.0%) | Empty, `[Silence]`, `[Music]`, `(blank audio)` — 100% `Unassigned` |

## 4. Automatic Filing Gate Verification

Required gate: **Precision `>= 98.0%`**, **Coverage `>= 50.0%`**, **Held-out Auto Decisions `>= 100`**, **Safety Violations `== 0`**.

| Criterion | Threshold | `multilingual-e5-small` (hybrid+history) | `bge-small-en-v1.5` (hybrid+history) | `lexical-only` |
|---|---:|---:|---:|---:|
| Held-Out Auto Precision | `>= 98.0%` | **100.0%** (PASS) | **100.0%** (PASS) | 0.0% (FAIL) |
| Held-Out Auto Coverage | `>= 50.0%` | **86.1%** (PASS) | **75.5%** (PASS) | 0.0% (FAIL) |
| Held-Out Auto Decisions | `>= 100` | **186** (PASS) | **163** (PASS) | 0 (FAIL) |
| Safety Violations | `== 0` | **0** (PASS) | **0** (PASS) | 0 (PASS) |
| **Gate Result** | **ALL PASS** | **ELIGIBLE (Opt-In Only)** | **ELIGIBLE (Opt-In Only)** | **SUGGESTION MODE ONLY** |
