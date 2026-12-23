# Indian English Accent-Aware Speech Recognition — DeskScribe v0.3.0

## Architecture Principle: Recognition, Not Conversion

DeskScribe v0.3.0 uses **accent-aware speech recognition**. It does **not** perform accent conversion, voice modification, or speech synthesis. The speaker's original voice and accent remain completely untouched in `Audio.wav`; improvements focus on helping the local Whisper model decode Indian English pronunciation, cadence, business terminology, and technical acronyms accurately.

## Recognition Profiles (`src-tauri/src/profiles.rs`)

DeskScribe exposes four explicit recognition profiles in Settings:

| Profile ID | UI Label | Active Whisper Language Token | Behavior |
| :--- | :--- | :--- | :--- |
| `general_english` | General English (en) | `Some("en")` | Standard English decoding with user vocabulary hints |
| `indian_english` | Indian English (Whisper 'en' + domain hints) | `Some("en")` | Forces valid Whisper `"en"` token (never invalid `"en-IN"`), applies accent-aware decoding defaults and curated domain/Indian business hints |
| `auto_detect` | Auto-detect language | `None` (Whisper auto) | Lets Whisper detect the spoken language per chunk |
| `multilingual` | Multilingual / code-switching | `None` (Whisper auto) | Supports mixed-language meetings (e.g., English + Hindi/Telugu/Tamil terms) |

### Why `"en"` Instead of `"en-IN"`?
Whisper's tokenizer recognizes ISO-639-1 language tokens (`"en"`, `"hi"`, `"te"`, etc.) and does not have a valid `"en-IN"` token. Passing `"en-IN"` either fails or falls back unpredictably. `RecognitionProfile::whisper_language_token()` enforces `"en"` at the Rust type level, and the Settings UI discloses this transparently whenever Indian English is selected.

## Domain Vocabulary Profiles & Token Budget

Indian enterprise and engineering meetings frequently combine global technical acronyms with Indian business terminology. `src-tauri/src/profiles.rs` defines 8 curated presets:

1. `general` — Common meeting/project terms
2. `data_engineering` — SQL, ETL, Databricks, Snowflake, Parquet, Airflow, Spark, dbt, Power BI, PostgreSQL, etc.
3. `cloud_infrastructure` — AWS, Azure, GCP, Kubernetes, Terraform, Docker, VPC, IAM, CI/CD, etc.
4. `ai` — LLM, RAG, embeddings, PyTorch, ONNX, Vulkan, Whisper, fine-tuning, latency, etc.
5. `software_development` — TypeScript, Rust, React, Tauri, REST, GraphQL, microservices, PR, sprint, etc.
6. `project_management` — OKR, SLA, RACI, UAT, Go-Live, Jira, Confluence, stakeholder, milestone, etc.
7. `indian_business` — INR, crore, lakh, GST, PAN, UPI, NEFT, RTGS, IST, FY, Q1–Q4, L1/L2, KT, etc.
8. `custom` — Uses only the user's local custom vocabulary list

`profiles::merged_vocabulary()` combines the active profile terms, user custom vocabulary, and approved correction target terms (when opt-in correction memory is enabled), deduplicating case-insensitively and capping the Whisper prompt hint within a strict 96-token budget so prompt conditioning never crowds out acoustic context or induces hallucinations. Users can disable vocabulary per meeting (`Disable vocabulary for this meeting`) before retranscribing.

## Opt-In Correction Memory

When a user edits a transcript and clicks **Save corrections**, DeskScribe detects single-phrase substitutions locally and displays an optional banner:
> *Remember this correction for future vocabulary hints? "heard" → "preferred"*

Nothing is saved automatically. Only when the user clicks **Remember correction** is the preferred term added to local `vocabulary` and `{ heard, preferred }` stored in local `corrections` (never committed to Git, fully removable in Settings, and exportable/importable as local JSON).

## Model Guidance for Indian English

- **Recommended on 4 GB VRAM GPU (e.g., RTX 500 Ada)**: `large-v3-turbo-q5_0` (~574 MB disk, ~1,050 MB VRAM) provides the strongest Indian English recognition accuracy among verified offline GGML models while leaving ample VRAM headroom.
- **CPU-only / Low-RAM Systems**: `small` (balanced) or `base` (fastest CPU).
- **Future Candidate**: `sorika-labs/vaani-1-asr` (Apache-2.0, fine-tuned from `whisper-large-v3-turbo` on Indian English and Hindi) is documented in `RESEARCH_FINDINGS.md` for future GGML Q5 evaluation once independent held-out WER testing (without Svarah/Monsoon train-split overlap) is completed.
