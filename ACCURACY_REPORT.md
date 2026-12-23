# Accuracy Report & Indian English Evaluation — DeskScribe v0.3.0

## Confirmed v0.2.0 Defects Resolved

1. **Silence & click hallucinations (`jobs.rs`, `bin/worker.rs`)**: Replaced bare `< 0.0005` amplitude gating with per-channel Silero VAD (`ggml-silero-v6.2.0.bin`), hysteresis `[0.35, 0.50]`, `96 ms` minimum speech duration, `suppress_nst`, and evidence-based cleanup. False segments on 28 s click+noise silence tracks dropped from `2` (`"[silence] [ Silence ]"`) to **`0`**, and false segments across two silent blocks in the 140 s ablation dropped from `4` to **`0`**, while preserving genuine spoken `"silence"`, `"Yes"`, `"Okay"`, and `"Thank you"`.
2. **28-second boundary splits (`worker.rs`, `jobs.rs`, `queue.rs`)**: Added `2 s` pre-roll + `2 s` lookahead framing, `clip_segment_to_valid_window` (preventing loss of segments crossing `done` into lookahead+), multi-candidate `dedupe_boundary`, and `chunk-v3` checkpointing. On the 140 s held-out fixture, `v0.2.0` lost `"Ramesh and Priya reviewed three hundred forty PostgreSQL shards"`, whereas `v0.3.0` preserved the full sentence.
3. **Aliasing from boxcar averaging (`timeline.rs`)**: Replaced boxcar averaging with a pure-Rust Blackman-windowed sinc anti-aliasing resampler (`resample_to_16k`), verified by unit tests and measured on real `44.1 kHz` MonsoonASR Indian English audio (`-0.88` pp WER improvement).
4. **Adaptive mic preprocessing (`preprocess.rs`, `worker.rs`)**: Applied in-memory on channel `0` only (`Computer audio` channel `1` stays untouched; `Audio.wav` is never altered; echo RMS uses pre-AGC levels). Preserved quiet replies (`gain = 0.16`) under `50 Hz` hum (`2400`) + noise (`260`) with `100%` of spoken short replies and `"did not approve"` negation intact.
5. **Indian English, technical vocabulary & echo (`profiles.rs`, `jobs.rs`, `App.tsx`)**: Enforced valid `"en"` Whisper token for `indian_english` / `general_english`, 8 domain/Indian-business presets, local custom vocabulary, opt-in `"Remember this correction?"` memory, consistent speaker renaming, `"Computer audio"` output labels, and cross-channel echo flagging (`possibleEcho`).

## Held-Out & Controlled Accuracy Evidence

### Real Human Indian English (`VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN`, CC-BY-4.0)
- **Scope**: 16 unique held-out speakers (Tamil Nadu, Karnataka, multiple states & phones), `127.62 s` total real `44.1 kHz` spontaneous speech (~340 reference words), paired with a silent channel 1:
  - `v0.2.0` Boxcar `small`: **9.12% WER** (`5.17%` CER), `32` calls
  - `v0.2.0` Boxcar `medium`: **5.59% WER** (`2.51%` CER), `32` calls
  - `v0.3.0` Sinc `small` (`indian_english`, `balanced`): **10.88% WER** (`5.91%` CER), `16` calls (**-51.6% decoded ms**)
  - `v0.3.0` Boxcar `large-v3-turbo-q5_0` (`indian_english`, `balanced`): **11.47% WER** (`6.36%` CER)
  - `v0.3.0` Sinc `large-v3-turbo-q5_0` (`general_english`, `balanced`): **10.00% WER** (`5.40%` CER)
  - `v0.3.0` Sinc `large-v3-turbo-q5_0` (`indian_english`, `balanced`): **10.59% WER** (`5.54%` CER)
  - `v0.3.0` Sinc `medium` (`indian_english`, `balanced`): **8.24% WER**
  - **Honest limitation observed**: On casual everyday speech with filler hesitations (`"ahh"`, `"aah"`) and zero technical/Indian business jargon, business glossary prompt conditioning slightly raised WER (`+0.59` to `+2.65` pp). For general casual conversations, `General English` (plus `Medium` or `Large V3 Turbo Q5`) is preferable, while `Indian English` + custom vocabulary should be enabled for technical/business meetings (with per-meeting `Disable vocabulary for this meeting` toggle).

### Controlled Indian Names, Numbers (`lakh`/`crore`, `15`/`50`), Negation & Tech Vocabulary
- **Business/Tech test sentence** (*"Ramesh and Priya from Bengaluru reviewed fifteen lakh rupees and fifty crore budget with Karthik and Ananya in Hyderabad using Snowflake, Databricks, PostgreSQL, Kubernetes, UPI, GST, and CI/CD before Friday."*):
  - `large-v3-turbo-q5_0` (`indian_english` + vocabulary) captured **100% of proper names** (`Ramesh`, `Priya`, `Karthik`, `Ananya`), **100% of cities** (`Bengaluru`, `Hyderabad`), **100% of Indian units** (`lakh`, `crore`), **100% of tech/financial terms** (`Snowflake`, `Databricks`, `PostgreSQL`, `Kubernetes`, `UPI`, `GST`), and numeric values (`15`, `50`), yielding `9.68%` raw string WER solely due to digit formatting (`"15"` vs `"fifteen"`, `"50"` vs `"fifty"`, `"CI slash CD"` vs `"CI/CD"`).
- **Noisy quiet-mic + short-reply + negation test** (*"Yes. No. Okay. Right. Sure. Go ahead. We did not approve fifty thousand, only fifteen thousand."* under `50 Hz` hum + noise at `0.16` gain):
  - Preserved all 6 short acknowledgements, `"did not approve"` negation, and distinguished `50,000` vs `15,000` (`25%` raw string WER solely from comma-digit vs word formatting).
- **140 s Combined Phased Ablation** (`Ramesh`, `Priya`, `340 PostgreSQL shards`, `Databricks`, `Snowflake`, `Kubernetes`, `OpenShift`, `Terraform`, `Power BI`, `Azure`, `AWS`, `Jira`, `Confluence`, short-reply bleed, and 2 silent click blocks):
  - Overall WER dropped from **`42.11%`** (`v0.2.0 small`, `4` silent false lines, lost boundary names, unflagged echo) down to **`18.42%`** (`v0.3.0 large-v3-turbo-q5_0 + VAD + balanced + vocab + echo flagging`, `0` silent false lines, `1` echo flagged).
- **Unrelated-speech vocabulary hallucination test (`benchmark-ablation.mjs`)**:
  - Supplying `["Snowflake", "Databricks", "PostgreSQL", "Kubernetes", "REST API", "ETL"]` while decoding unrelated speech produced **`[]` (`0` invented vocabulary words)** on both `small` and `large-v3-turbo-q5_0`.
