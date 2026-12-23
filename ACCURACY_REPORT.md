# Accuracy Report & Indian English Evaluation — DeskScribe v0.3.1

## v0.3.1 Accuracy & Recognition Restorations

1. **Auto-detect & Multilingual Fixed (`worker.rs`)**: Removed `set_detect_language(true)` early-return bug. On 16 real held-out speakers in `VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN` (`127.62 s`), `v031_q5_auto_detect_balanced` went from **`0` segments (`v0.3.0`)** to **10.59% WER / 5.25% CER** with `0` false channel-1 lines (taking `165.1 s` total vs `89.65 s` for explicit `"en"` `General English` / `90.15 s` for `Indian English` due to per-span language scoring).
2. **Explicit Language Precedence (`profiles.rs`, `queue.rs`, `App.tsx`)**: Restored honor for explicit languages (`"hi"`, `"te"`, `"ta"`, `"fr"`, etc.) and automatic migration of `v0.2.0` non-English settings via `ExplicitLanguage` and `reconcile_profile_and_language`, while continuing to normalize `"en-IN"` -> `"en"`.
3. **Speech Preservation at Boundaries, Intra-Block Splits & Cleanup (`jobs.rs`, `worker.rs`)**:
   - Protected genuine repeated replies (`"Yes."` / `"Yes."` across gap), conflicting numbers (`"seven"` vs `"eight"`, `"15 lakh"` vs `"50 lakh"`), negations (`"approved"` vs `"did not approve"`), parenthetical clauses (`"(Please pause the recording)"`), Indic Unicode matras, and `ms <= end` timestamp invariants.
   - Verified deterministic continuous vs resumed recognition parity across 28 s checkpoints via `initialContext` + `v2` payloads (`tests/worker_p1.rs` + `scripts/e2e.mjs`).
   - Added causal acoustic echo correlation (`echoCorr`) + short-utterance RMS gating (`tests/inference.rs` 8 scenarios).

## Held-Out & Controlled Accuracy Evidence (`v0.3.1` Re-Verified)

### Real Human Indian English (`VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN`, CC-BY-4.0)
- **Scope**: 16 unique held-out speakers, `127.62 s` real `44.1 kHz` spontaneous speech:
  - `v0.2.0` Boxcar `small`: **9.12% WER** (`5.17%` CER), `32` calls
  - `v0.3.1` Sinc `large-v3-turbo-q5_0` (`general_english`, `balanced`): **10.00% WER** (`5.40%` CER), `17` calls (`89.65 s`)
  - `v0.3.1` Sinc `large-v3-turbo-q5_0` (`indian_english`, `balanced`): **10.59% WER** (`5.54%` CER), `17` calls (`90.15 s`)
  - `v0.3.1` Sinc `large-v3-turbo-q5_0` (`auto_detect`, `balanced`): **10.59% WER** (`5.25%` CER), `17` calls (`165.10 s`) — **restored from 0 segments**
  - **Guidance preserved**: On casual conversational audio without domain jargon, `General English` avoids glossary prompt bias; enable `Indian English` + custom vocabulary for business/technical meetings (or toggle `Disable vocabulary for this meeting`).

### Controlled Technical, Indian Business, Negation & Silence Evidence (`v0.3.1` Re-Verified)
- **Business/Tech test sentence** (*"Ramesh and Priya from Bengaluru reviewed fifteen lakh rupees and fifty crore budget with Karthik and Ananya in Hyderabad using Snowflake, Databricks, PostgreSQL, Kubernetes, UPI, GST, and CI/CD before Friday."*):
  - `large-v3-turbo-q5_0` (`indian_english` + vocabulary) captured **100% of proper names** (`Ramesh`, `Priya`, `Karthik`, `Ananya`), **100% of cities** (`Bengaluru`, `Hyderabad`), **100% of Indian units** (`lakh`, `crore`), **100% of tech/financial terms** (`Snowflake`, `Databricks`, `PostgreSQL`, `Kubernetes`, `UPI`, `GST`), and numeric values (`15`, `50`), yielding `9.68%` raw string WER solely due to digit formatting (`"15"` vs `"fifteen"`, `"50"` vs `"fifty"`, `"CI slash CD"` vs `"CI/CD"`).
- **Noisy quiet-mic + short-reply + negation test** (*"Yes. No. Okay. Right. Sure. Go ahead. We did not approve fifty thousand, only fifteen thousand."* under `50 Hz` hum + noise at `0.16` gain):
  - Preserved all 6 short acknowledgements, `"did not approve"` negation, and distinguished `50,000` vs `15,000` (`25%` raw string WER solely from comma-digit vs word formatting).
- **140 s Combined Phased Ablation** (`Ramesh`, `Priya`, `340 PostgreSQL shards`, `Databricks`, `Snowflake`, `Kubernetes`, `OpenShift`, `Terraform`, `Power BI`, `Azure`, `AWS`, `Jira`, `Confluence`, short-reply bleed, and 2 silent click blocks):
  - Overall WER dropped from **`42.11%`** (`v0.2.0 small`, `4` silent false lines, lost boundary names, unflagged echo) down to **`18.42%`** (`v0.3.0 large-v3-turbo-q5_0 + VAD + balanced + vocab + echo flagging`, `0` silent false lines, `1` echo flagged).
- **Unrelated-speech vocabulary hallucination test (`benchmark-ablation.mjs`)**:
  - Supplying `["Snowflake", "Databricks", "PostgreSQL", "Kubernetes", "REST API", "ETL"]` while decoding unrelated speech produced **`[]` (`0` invented vocabulary words)** on both `small` and `large-v3-turbo-q5_0`.
