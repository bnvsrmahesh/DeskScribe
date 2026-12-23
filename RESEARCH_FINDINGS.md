# Research Findings — DeskScribe v0.3.0

This report summarizes verified technical findings from official documentation, model cards, crate repositories, and comparable meeting transcription tools evaluated for DeskScribe v0.3.0.

## 1. Inference Engine & VAD Architecture

### `whisper.cpp` / `whisper-rs` 0.16.0 (Retained)
- **Native Silero VAD**: `whisper.cpp` ships GGML Silero VAD (`ggml-silero-v6.2.0.bin`, 885,098 bytes, SHA-256 `2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`).
- **Critical `whisper-rs` caveat**: `WhisperState::full` invokes `whisper_full_with_state`, which bypasses `params.vad` ([silverstein/minutes#1417](https://github.com/silverstein/minutes/issues/1417)). DeskScribe therefore runs `WhisperVadContext::detect_speech` explicitly before decoding in `src-tauri/src/bin/worker.rs`.
- **Verified defaults**: `no_speech_thold=0.6`, `logprob_thold=-1.0`, `entropy_thold=2.4`, `suppress_nst=false`, `beam_size=5`, `initial_prompt=nullptr` ([ggml-org/whisper.cpp](https://github.com/ggml-org/whisper.cpp), [whisper-rs docs](https://docs.rs/whisper-rs/latest/whisper_rs/struct.WhisperVadContext.html)).
- **4 GB VRAM fit**: `large-v3-turbo-q5_0` (~574 MB on disk, ~1.0–1.2 GB VRAM) fits comfortably alongside Windows desktop VRAM overhead on an NVIDIA RTX 500 Ada Laptop GPU (4 GB VRAM) using Vulkan, with seamless CPU fallback.

### `faster-whisper` (CTranslate2) — Evaluated & Not Adopted for v0.3.0
- Requires a Python runtime plus CUDA 12 / cuDNN 9 DLLs for GPU acceleration, adding multi-gigabyte packaging overhead and losing Vulkan vendor neutrality on Intel/AMD/entry NVIDIA laptops. Retaining native Rust + `whisper.cpp` (Vulkan + CPU) is significantly leaner and more reliable for an offline Tauri desktop installer.

## 2. Indian English ASR Models & Evaluation Datasets

### `sorika-labs/vaani-1-asr`
- **Architecture & License**: Apache-2.0, ~809M parameters (`808,878,080`), `WhisperForConditionalGeneration` fine-tuned from `openai/whisper-large-v3-turbo` for English (`en`) and Hindi (`hi`) with timestamp support ([Hugging Face](https://huggingface.co/sorika-labs/vaani-1-asr), [Sorika Labs Research](https://sorikalabs.com/research/vaani-1)).
- **Developer-reported WER**: MonsoonASR en-IN (N=402) 4.67% vs 5.36% Turbo; Svarah en-IN (N=500) 6.88% vs 7.30% Turbo; Hindi macro 23.47% vs 36.30%.
- **Evaluation caveats**:
  1. **Train-split overlap confirmed** with `ai4bharat/Svarah` ([HF](https://huggingface.co/datasets/ai4bharat/Svarah), [GitHub](https://github.com/AI4Bharat/Svarah)) and `VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN` (CC-BY-4.0, 5.62 h, 1,444 speakers, [HF](https://huggingface.co/datasets/VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN)). Independent held-out evaluation is required before promoting Vaani-1 as a default.
  2. **Packaging gap**: CTranslate2 weights are verified, but no official pre-converted GGML Q5 binary is published yet. Converting and hosting verified GGML Q5 weights is deferred to a post-v0.3.0 model-pack milestone after explicit user approval.

## 3. Comparable Meeting Transcription Applications

| Product | Local / Cloud | Accent & Vocabulary Strategy | Key Takeaway for DeskScribe v0.3.0 |
| :--- | :--- | :--- | :--- |
| **Microsoft Teams** | Cloud | `English (India)` locale + Admin CSV [Custom Dictionary](https://learn.microsoft.com/en-us/microsoftteams/copilot-custom-dictionary) | Domain vocabulary + accent-aware recognition beats generic decoding for enterprise acronyms |
| **Buzz** | Local (MIT) | [Whisper.cpp / Faster-Whisper](https://chidiwilliams.github.io/buzz/docs), initial prompt support | Clean local model switcher and quality controls |
| **WhisperX** | Local | [Silero VAD + pyannote](https://github.com/m-bain/whisperx); explicitly warns overlapping speech degrades diarization | Silero VAD before Whisper is essential; speaker diarization needs careful overlap handling |
| **Meetily** | Local core (MIT, Tauri/Rust) | [Tauri/Rust desktop](https://github.com/Zackriya-Solutions/meetily) with VAD, custom words, and optional diarization | Validates Tauri + Rust + local VAD architecture |
| **MacWhisper** | Local (macOS) | [Replacements DB](https://www.macwhisper.com/) + ignore `[SILENCE]` | Opt-in user correction memory and silence suppression substantially improve perceived quality |
| **Krisp** | Hybrid / Cloud | 200-entry [Custom Vocabulary](https://help.krisp.ai/hc/en-us/articles/27706388060956-Custom-Dictionary-and-Custom-Vocabulary-for-Voice-Translation) + real-time accent conversion | DeskScribe deliberately rejects accent conversion in favor of accent-aware recognition |
| **Granola** | Cloud | 30 personal / 50 workspace [jargon terms](https://docs.granola.ai/help-center/customising-granola/customising-transcription), `Me`/`Them` labels | Clean two-channel attribution (`Me` / `Computer audio`) with easy manual speaker renaming |
| **Sarvam AI (`saaras:v4`)** | Cloud API (INR) | `en-IN`, 22 Indic languages, `codemix`, 50 keyterms ([docs](https://docs.sarvam.ai/api/api-guides-tutorials/models/saaras)) | Reference point for Indic/code-mixed benchmarks; incompatible with DeskScribe's 100% offline requirement |
| **GoogolX/Record-Bot** | Reference repo | Direct web browse was blocked by environment domain policy during research; only previously verified local plan notes in `docs/superpowers/plans/2026-12-22-transcription-quality.md` were referenced | No uninspected details were assumed or fabricated |

## 4. Rust Audio DSP & Local Diarization Crates

- **Resampling**: `rubato` 5.1.1 (MIT/Apache-2.0, [crates.io](https://crates.io/crates/rubato)) is a strong future option, but to keep `cargo test --locked` 100% offline without fetching new crates in v0.3.0, DeskScribe implements a zero-dependency Blackman-windowed sinc anti-aliasing resampler directly in `src-tauri/src/timeline.rs`.
- **Noise Suppression / APM**: `nnnoiseless` 0.5.2 (BSD-3-Clause, [crates.io](https://crates.io/crates/nnnoiseless)), `sonora` (BSD-3-Clause pure-Rust WebRTC APM, [GitHub](https://github.com/dignifiedquire/sonora)), `earshot` (MIT/Apache-2.0, [GitHub](https://github.com/pykeio/earshot)), and `DeepFilterNet` (MIT/Apache-2.0 code; verify DFN3 weight license, [GitHub](https://github.com/rikorose/deepfilternet)) were evaluated. For v0.3.0, DeskScribe ships a zero-dependency pure-Rust adaptive microphone preprocessor (`src-tauri/src/preprocess.rs`) that bypasses clean audio automatically and never alters `Audio.wav`.
- **Local Speaker Diarization (Future Milestone)**: `pyannote-rs` 0.3.4 (MIT, ONNX/DirectML, [crates.io](https://crates.io/crates/pyannote-rs)) and `sherpa-onnx` (Apache-2.0, [GitHub](https://github.com/k2-fsa/sherpa-onnx)) are viable offline candidates for multi-speaker separation on the `Computer audio` track in a future release after user approval for additional ONNX model downloads.
