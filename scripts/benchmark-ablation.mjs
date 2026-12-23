import { spawn, execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { once } from "node:events";
import assert from "node:assert/strict";

// Controlled evaluation harness comparing DeskScribe v0.2.0 baseline and v0.3.1 workers
// using synthetic local fixtures only (never private recordings or transcripts).
const evalDir = join(
  process.env.LOCALAPPDATA,
  "MeetingAssistant",
  "Temp",
  "Evaluation",
);
mkdirSync(evalDir, { recursive: true });

const v020Gpu = resolve(process.env.V020_GPU || ".superpowers/baseline-020/worker-gpu.exe");
const v030Gpu = resolve(process.env.V031_GPU || process.env.V030_GPU || "src-tauri/target/release/worker-gpu.exe");
const v030Cpu = resolve(process.env.V031_CPU || process.env.V030_CPU || "src-tauri/target/release/worker.exe");

function synthMonoWav(text, outPath) {
  if (existsSync(outPath) && statSync(outPath).size > 100) return;
  const ps = `
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
  $fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
  $s.SetOutputToWaveFile($env:OUT_WAV, $fmt)
  $s.Speak($env:SYNTH_TEXT)
} finally { $s.Dispose() }`;
  execFileSync("powershell.exe", ["-NoProfile", "-Command", ps], {
    windowsHide: true,
    env: { ...process.env, OUT_WAV: outPath, SYNTH_TEXT: text },
  });
}

function readMonoPcm(wavPath) {
  const raw = readFileSync(wavPath);
  const idx = raw.indexOf("data") + 8;
  const len = raw.readUInt32LE(idx - 4);
  return raw.subarray(idx, idx + len);
}

function makeStereoChunk(totalMs, leftEvents = [], rightEvents = []) {
  const frames = totalMs * 16;
  const buf = Buffer.alloc(frames * 4);
  for (const ev of leftEvents) {
    ev(buf, 0, frames);
  }
  for (const ev of rightEvents) {
    ev(buf, 2, frames);
  }
  return buf;
}

function copyMonoAt(pcmMono, startMs, gain = 1.0) {
  return (buf, byteOffset, totalFrames) => {
    const startFrame = startMs * 16;
    const count = Math.min(pcmMono.length / 2, totalFrames - startFrame);
    for (let i = 0; i < count; i++) {
      const sample = Math.max(-32767, Math.min(32767, Math.round(pcmMono.readInt16LE(i * 2) * gain)));
      buf.writeInt16LE(sample, (startFrame + i) * 4 + byteOffset);
    }
  };
}

function addClickAt(atMs, amplitude = 14000) {
  return (buf, byteOffset, totalFrames) => {
    const start = atMs * 16;
    for (let i = 0; i < 80 && start + i < totalFrames; i++) {
      const val = i % 2 === 0 ? amplitude : -amplitude;
      buf.writeInt16LE(val, (start + i) * 4 + byteOffset);
    }
  };
}

function addNoise(rmsLevel = 260) {
  return (buf, byteOffset, totalFrames) => {
    let seed = 1337;
    for (let i = 0; i < totalFrames; i++) {
      seed = (seed * 1664525 + 1013904223) >>> 0;
      const white = ((seed / 0xffffffff) * 2 - 1) * rmsLevel;
      const prev = buf.readInt16LE(i * 4 + byteOffset);
      buf.writeInt16LE(Math.max(-32767, Math.min(32767, Math.round(prev + white))), i * 4 + byteOffset);
    }
  };
}

function normWords(s) {
  return s.toLowerCase().replace(/[^a-z0-9 ]/g, " ").trim().split(/\s+/).filter(Boolean);
}

function wer(ref, hyp) {
  const a = normWords(ref);
  const b = normWords(hyp);
  if (!a.length) return b.length ? 100 : 0;
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const prev = row.slice();
    row[0] = i;
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      row[j] = Math.min(prev[j - 1] + cost, prev[j] + 1, row[j - 1] + 1);
    }
  }
  return +((row[b.length] * 100) / a.length).toFixed(2);
}

function cer(ref, hyp) {
  const a = ref.toLowerCase().replace(/[^a-z0-9]/g, "");
  const b = hyp.toLowerCase().replace(/[^a-z0-9]/g, "");
  if (!a.length) return b.length ? 100 : 0;
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const prev = row.slice();
    row[0] = i;
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      row[j] = Math.min(prev[j - 1] + cost, prev[j] + 1, row[j - 1] + 1);
    }
  }
  return +((row[b.length] * 100) / a.length).toFixed(2);
}

async function runWorker(workerExe, config, chunks) {
  let peakGpu = 0;
  const gpuTimer = setInterval(() => {
    execFile("nvidia-smi", ["--query-gpu=memory.used", "--format=csv,noheader,nounits"], { windowsHide: true }, (err, out) => {
      if (!err) peakGpu = Math.max(peakGpu, parseInt(out, 10) || 0);
    });
  }, 400);

  const proc = spawn(workerExe, [], { windowsHide: true, timeout: 420000 });
  const exited = once(proc, "exit");
  let stderr = "";
  proc.stderr.on("data", (d) => (stderr += d.toString()));
  proc.stdin.on("error", () => {});
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();

  const started = performance.now();
  let warmMs = null;
  const outputs = [];
  try {
    proc.stdin.write(JSON.stringify(config) + "\n");
    for (let idx = 0; idx < chunks.length; idx++) {
      const c = chunks[idx];
      const passStart = performance.now();
      const lenBuf = Buffer.alloc(4);
      lenBuf.writeUInt32LE(c.pcm.length, 0);
      proc.stdin.write(lenBuf);
      if (config.framed) {
        const hdr = Buffer.alloc(8);
        hdr.writeUInt32LE(c.preRollMs || 0, 0);
        hdr.writeUInt32LE(c.validMs || c.pcm.length / 64, 4);
        proc.stdin.write(hdr);
      }
      proc.stdin.write(c.pcm);
      const { value, done } = await lines.next();
      assert.ok(!done, `Worker exited early: ${stderr}`);
      if (idx === 1) warmMs = performance.now() - passStart;
      outputs.push(JSON.parse(value));
    }
    proc.stdin.end(Buffer.alloc(4));
    const [code] = await exited;
    assert.equal(code, 0, `Worker failed (${code}): ${stderr}`);
    const elapsedSec = +((performance.now() - started) / 1000).toFixed(2);
    return { outputs, elapsedSec, warmSec: warmMs ? +(warmMs / 1000).toFixed(2) : null, peakGpuMiB: peakGpu, stderr };
  } finally {
    clearInterval(gpuTimer);
    if (proc.exitCode === null) proc.kill();
  }
}

// Prepare synthetic fixtures
const baseText = "The team approved the revised budget on Monday. Please send the updated report before Friday. The database migration needs a backup. We have three open questions and twelve pending requests.";
const shortReplyText = "Yes. Okay. Thank you.";
const spokenSilenceText = "We need complete silence during the database migration.";
const techText = "Please connect Snowflake and Databricks to PostgreSQL using our REST API and ETL pipeline in Kubernetes.";

const shortWav = join(evalDir, "short_reply.wav");
const silenceWordWav = join(evalDir, "spoken_silence.wav");
const techWav = join(evalDir, "tech_vocab.wav");
synthMonoWav(shortReplyText, shortWav);
synthMonoWav(spokenSilenceText, silenceWordWav);
synthMonoWav(techText, techWav);

const basePcm = readMonoPcm(join(evalDir, "synthetic.wav"));
const shortPcm = readMonoPcm(shortWav);
const spokenSilencePcm = readMonoPcm(silenceWordWav);
const techPcm = readMonoPcm(techWav);

const results = { models: [], scenarios: [] };

// 1. Model matrix (warm + cold) comparing v0.2.0 vs v0.3.0
for (const id of ["base", "small", "medium", "large-v3-turbo-q5_0", "large-v3-turbo"]) {
  if (!existsSync(join(evalDir, `ggml-${id}.bin`))) continue;
  console.error(`[bench] model=${id}`);
  const stereo = makeStereoChunk(Math.ceil(basePcm.length / 32) + 200, [copyMonoAt(basePcm, 0)]);
  const c020 = { models: evalDir, id, threads: 4, language: "en", offsetMs: 0 };
  const r020 = await runWorker(v020Gpu, c020, [{ pcm: stereo }, { pcm: stereo }]);
  const text020 = r020.outputs[0].map((s) => s.text).join(" ");

  const c030 = { models: evalDir, id, vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 };
  const r030 = await runWorker(v030Gpu, c030, [{ pcm: stereo, preRollMs: 0, validMs: stereo.length / 64 }, { pcm: stereo, preRollMs: 0, validMs: stereo.length / 64 }]);
  const segs030 = r030.outputs[0].segments;
  const text030 = segs030.map((s) => s.text).join(" ");

  results.models.push({
    model: id,
    v020: { totalSec: r020.elapsedSec, warmSec: r020.warmSec, wer: wer(baseText, text020), cer: cer(baseText, text020), peakGpuMiB: r020.peakGpuMiB },
    v030: { totalSec: r030.elapsedSec, warmSec: r030.warmSec, wer: wer(baseText, text030), cer: cer(baseText, text030), peakGpuMiB: r030.peakGpuMiB, stats: r030.outputs[0].stats },
  });
}

// 2. Noisy click & fan-hum silence block (28s) + sparse call (28s with 2 clicks + 2s short reply)
{
  console.error("[bench] noisy_clicks_silence_28s");
  const noisySilence = makeStereoChunk(28000, [addNoise(220), addClickAt(3000), addClickAt(19000)], [addNoise(180), addClickAt(12000)]);
  const r020 = await runWorker(v020Gpu, { models: evalDir, id: "small", threads: 4, language: "en", offsetMs: 0 }, [{ pcm: noisySilence }]);
  const r030 = await runWorker(v030Gpu, { models: evalDir, id: "small", vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: noisySilence, preRollMs: 0, validMs: 28000 }]);
  results.scenarios.push({
    name: "noisy_clicks_silence_28s",
    v020: { sec: r020.elapsedSec, lines: r020.outputs[0].length, text: r020.outputs[0].map((s) => s.text).join(" ") },
    v030: { sec: r030.elapsedSec, lines: r030.outputs[0].segments.length, stats: r030.outputs[0].stats, text: r030.outputs[0].segments.map((s) => s.text).join(" ") },
  });
}

// 3. Sparse call: short reply + clicks + spoken "silence"
{
  console.error("[bench] sparse_short_reply_and_spoken_silence_28s");
  const sparse = makeStereoChunk(28000, [addNoise(140), addClickAt(1500), copyMonoAt(shortPcm, 5000), copyMonoAt(spokenSilencePcm, 15000)], [addNoise(120), addClickAt(22000)]);
  const r020 = await runWorker(v020Gpu, { models: evalDir, id: "small", threads: 4, language: "en", offsetMs: 0 }, [{ pcm: sparse }]);
  const r030 = await runWorker(v030Gpu, { models: evalDir, id: "small", vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: sparse, preRollMs: 0, validMs: 28000 }]);
  const t030 = r030.outputs[0].segments.map((s) => s.text).join(" ");
  results.scenarios.push({
    name: "sparse_short_reply_and_spoken_silence_28s",
    v020: { sec: r020.elapsedSec, lines: r020.outputs[0].length, ch1Lines: r020.outputs[0].filter((s) => s.source === 1).length, text: r020.outputs[0].map((s) => s.text).join(" ") },
    v030: { sec: r030.elapsedSec, lines: r030.outputs[0].segments.length, ch1Lines: r030.outputs[0].segments.filter((s) => s.source === 1).length, preservedSilenceWord: /silence/i.test(t030), preservedShortReplies: /yes/i.test(t030) && /okay/i.test(t030), stats: r030.outputs[0].stats, text: t030 },
  });
}

// 4. Vocabulary prompt ablation (tech clip + unrelated clip) on Small & Large V3 Turbo Q5
{
  const techStereo = makeStereoChunk(Math.ceil(techPcm.length / 32) + 200, [copyMonoAt(techPcm, 0)]);
  const unrelatedStereo = makeStereoChunk(Math.ceil(basePcm.length / 32) + 200, [copyMonoAt(basePcm, 0)]);
  const vocab = ["Snowflake", "Databricks", "PostgreSQL", "Kubernetes", "REST API", "ETL"];
  for (const id of ["small", "large-v3-turbo-q5_0"]) {
    console.error(`[bench] vocab_ablation_${id}`);
    const noVocab = await runWorker(v030Gpu, { models: evalDir, id, vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: techStereo, preRollMs: 0, validMs: techStereo.length / 64 }]);
    const withVocab = await runWorker(v030Gpu, { models: evalDir, id, vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, vocab, structured: true, framed: true, offsetMs: 0 }, [{ pcm: techStereo, preRollMs: 0, validMs: techStereo.length / 64 }]);
    const unrelatedWithVocab = await runWorker(v030Gpu, { models: evalDir, id, vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, vocab, structured: true, framed: true, offsetMs: 0 }, [{ pcm: unrelatedStereo, preRollMs: 0, validMs: unrelatedStereo.length / 64 }]);
    const tNo = noVocab.outputs[0].segments.map((s) => s.text).join(" ");
    const tYes = withVocab.outputs[0].segments.map((s) => s.text).join(" ");
    const tUnrel = unrelatedWithVocab.outputs[0].segments.map((s) => s.text).join(" ");
    results.scenarios.push({
      name: `vocab_ablation_${id}`,
      werWithoutVocab: wer(techText, tNo),
      werWithVocab: wer(techText, tYes),
      inventedTermsOnUnrelated: vocab.filter((term) => new RegExp(`\\b${term}\\b`, "i").test(tUnrel)),
      textWithoutVocab: tNo,
      textWithVocab: tYes,
    });
  }
}

// 5. Quality modes comparison (fast vs balanced vs high) + CPU vs GPU on Large V3 Turbo Q5
{
  const techStereo = makeStereoChunk(Math.ceil(techPcm.length / 32) + 200, [copyMonoAt(techPcm, 0)]);
  for (const quality of ["fast", "balanced", "high"]) {
    console.error(`[bench] quality_mode_${quality}_gpu_q5`);
    const r = await runWorker(v030Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", quality, skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: techStereo, preRollMs: 0, validMs: techStereo.length / 64 }]);
    const t = r.outputs[0].segments.map((s) => s.text).join(" ");
    results.scenarios.push({
      name: `quality_mode_${quality}_gpu_q5`,
      sec: r.elapsedSec,
      wer: wer(techText, t),
      cer: cer(techText, t),
      peakGpuMiB: r.peakGpuMiB,
      stats: r.outputs[0].stats,
      text: t,
    });
  }
  console.error("[bench] cpu_fallback_balanced_q5");
  const rCpu = await runWorker(v030Cpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: techStereo, preRollMs: 0, validMs: techStereo.length / 64 }]);
  const tCpu = rCpu.outputs[0].segments.map((s) => s.text).join(" ");
  results.scenarios.push({
    name: "cpu_fallback_balanced_q5",
    sec: rCpu.elapsedSec,
    wer: wer(techText, tCpu),
    stats: rCpu.outputs[0].stats,
    text: tCpu,
  });
}

console.log(JSON.stringify(results, null, 2));
