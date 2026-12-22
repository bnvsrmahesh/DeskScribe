# Offline speech recognition evaluation

## 0.2.0 GPU package

For the same 13.60 seconds of synthetic speech on one active channel, the release Medium worker using Vulkan on a 4 GB NVIDIA laptop GPU took 57.54 seconds on first use, including loading. Another launch took 29.24 seconds. Once loaded, Medium processed a second copy of the clip in 7.29 and 7.35 seconds respectively. The release CPU worker took 45.71 seconds including loading and 33.68 seconds for its second copy. Loaded Small and Base took 3.00 and 1.06 seconds on the GPU. All first-pass results had one word error out of 30. The test used four CPU threads and English. The test is too small to rank real meeting accuracy. Two active channels require separate inference.

Use `scripts/evaluation.ps1 -Worker <executable> -Warm` after preparing local fixtures. The repeated pass checks offset handling. The numbers below are earlier CPU-only results.

## Worker count experiment

Run `node scripts/compare-workers.mjs` with the evaluation fixtures and the Vulkan worker. Four consecutive 28-second blocks contain repeated synthetic speech, alternating the active channel. The single worker took 67.09 seconds total. Two concurrent workers each processed two blocks and took 84.75 seconds together. Their 32 segments, words and timestamps matched exactly. Observed device-wide peak memory rose from 2,063 to 3,612 MiB, sampled every two seconds. These measurements include model startup. Other tasks on the PC, driver caching and run order can affect the result. This test supports keeping a single worker on this machine. It does not establish speed on a full meeting or other hardware.

## Earlier CPU decision

Use multilingual **Small** as the provisional CPU default. On this one short clip it matched Medium's word error rate and used substantially less memory. None of these runs processed audio faster than playback. Large V3 Turbo remains available. These observations do not predict accuracy or throughput on meetings.

## Observed preliminary results

One cold worker launch per model, same 13.60-second synthetic English utterance, one silent channel, four CPU threads, greedy decoding and no GPU. Worker time includes startup, file integrity verification and model loading. Other development work ran concurrently. CPU percentage is an approximate share of total machine capacity and peak working set was sampled. The optimized release worker ran on Windows 11 x64 with roughly 16 GB RAM. No application audio was captured.

| Model | WER | Elapsed | Time / audio | Peak working set | CPU | GPU | Lines on silent channel |
|---|---:|---:|---:|---:|---:|---|---:|
| Small | 3.33% | 22.56 s | 1.66× | 785 MiB | 13.0% | Disabled | 0 |
| Medium | 3.33% | 43.92 s | 3.23× | 1,969 MiB | 14.4% | Disabled | 0 |
| Large V3 Turbo | 6.67% | 63.69 s | 4.68× | 1,969 MiB | 15.1% | Disabled | 0 |

The earlier unoptimized development build took 74.65, 248.04 and 364.72 seconds respectively. The release build explicitly enables optimization in the native compiler. These runs differed in system load. Do not attribute all timing differences to compilation flags.

## Method and limits

The [evaluation script](scripts/evaluation.ps1) generates offline Windows synthetic speech from an original 30-word reference sentence sequence. There are no real meeting files in this project. The reference is the exact synthesis input, without independent human listening verification. WER uses case-folded words with punctuation removed and edit distance divided by reference length. One error moves this score by 3.33 percentage points. The silent channel is skipped by application logic, so zero lines there does not characterize raw Whisper hallucinations.

For reproduction, place the pinned binaries listed in [models.rs](src-tauri/src/models.rs) in the application Temp/Evaluation directory outside the repository. Run the script with `-Prepare` then with `-Worker` pointing at a release worker copy. Keep a separate copy during packaging to avoid Windows file locks. Model downloads are from the [upstream collection](https://huggingface.co/ggerganov/whisper.cpp/tree/5359861c739e955e79d9a303bcbc70fb988958b1).

**Outstanding** — Independently verified licensed real speech, Indian English, business and technical terminology subsets, names, dates and numbers, mixed languages, overlap, nonzero background noise, timing reference annotations, long recordings, warm repetitions, GPU tests and actual call contention. No quality recommendation for those categories is implied.

