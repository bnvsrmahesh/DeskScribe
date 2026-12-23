import { spawn, execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { once } from "node:events";
import assert from "node:assert/strict";

// Privacy-safe phase-by-phase ablation benchmark (synthetic TTS fixtures in %LOCALAPPDATA% only).
const evalDir = join(process.env.LOCALAPPDATA, "MeetingAssistant", "Temp", "Evaluation");
mkdirSync(evalDir, { recursive: true });

const v020Gpu = resolve(process.env.V020_GPU || ".superpowers/baseline-020/worker-gpu.exe");
const v031Gpu = resolve(process.env.V031_GPU || "src-tauri/target/release/worker-gpu.exe");

function synthMonoWav(text, outPath, rate = 0) {
  if (existsSync(outPath) && statSync(outPath).size > 100) return;
  const ps = `
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
  $s.Rate = ${rate}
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
  for (const ev of leftEvents) ev(buf, 0, frames);
  for (const ev of rightEvents) ev(buf, 2, frames);
  return buf;
}

function copyMonoAt(pcmMono, startMs, gain = 1.0, offsetInSrcMs = 0, lenMs = null) {
  return (buf, byteOffset, totalFrames) => {
    const startFrame = startMs * 16;
    const srcStart = offsetInSrcMs * 16;
    const available = Math.floor(pcmMono.length / 2) - srcStart;
    const req = lenMs == null ? available : lenMs * 16;
    const count = Math.max(0, Math.min(available, req, totalFrames - startFrame));
    for (let i = 0; i < count; i++) {
      const sample = Math.max(-32767, Math.min(32767, Math.round(pcmMono.readInt16LE((srcStart + i) * 2) * gain)));
      buf.writeInt16LE(sample, (startFrame + i) * 4 + byteOffset);
    }
  };
}

function addClickAt(atMs, amplitude = 12000) {
  return (buf, byteOffset, totalFrames) => {
    const start = atMs * 16;
    for (let i = 0; i < 80 && start + i < totalFrames; i++) {
      buf.writeInt16LE(i % 2 === 0 ? amplitude : -amplitude, (start + i) * 4 + byteOffset);
    }
  };
}

function addNoise(rmsLevel = 180) {
  return (buf, byteOffset, totalFrames) => {
    let seed = 42;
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

async function runWorker(workerExe, config, chunks) {
  let peakGpu = 0;
  const gpuTimer = setInterval(() => {
    execFile("nvidia-smi", ["--query-gpu=memory.used", "--format=csv,noheader,nounits"], { windowsHide: true }, (err, out) => {
      if (!err) peakGpu = Math.max(peakGpu, parseInt(out, 10) || 0);
    });
  }, 800);

  const proc = spawn(workerExe, [], { windowsHide: true, timeout: 120000 });
  const exited = once(proc, "exit");
  let stderr = "";
  proc.stderr.on("data", (d) => (stderr += d.toString()));
  proc.stdin.on("error", () => {});
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();

  const started = performance.now();
  let chunk0Ms = null;
  const warmMs = [];
  const outputs = [];
  try {
    proc.stdin.write(JSON.stringify(config) + "\n");
    for (let idx = 0; idx < chunks.length; idx++) {
      const c = chunks[idx];
      const t0 = performance.now();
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
      assert.ok(!done, `Worker exited early at chunk ${idx}: ${stderr}`);
      const dt = performance.now() - t0;
      if (idx === 0) chunk0Ms = dt;
      else warmMs.push(dt);
      outputs.push(JSON.parse(value));
    }
    proc.stdin.end(Buffer.alloc(4));
    const [code] = await exited;
    assert.equal(code, 0, `Worker exited ${code}: ${stderr}`);
    const totalSec = +((performance.now() - started) / 1000).toFixed(2);
    const meanWarmSec = warmMs.length ? +(warmMs.reduce((a, b) => a + b, 0) / (warmMs.length * 1000)).toFixed(2) : null;
    return { outputs, totalSec, coldFirstSec: +(chunk0Ms / 1000).toFixed(2), meanWarmSec, peakGpuMiB: peakGpu };
  } finally {
    clearInterval(gpuTimer);
    if (proc.exitCode === null) proc.kill();
  }
}

async function runMultiJobWarmTrial(workerExe, initCfg, jobCfgs, chunksPerJob) {
  const proc = spawn(workerExe, [], { windowsHide: true, timeout: 180000 });
  const exited = once(proc, "exit");
  let stderr = "";
  proc.stderr.on("data", (d) => (stderr += d.toString()));
  proc.stdin.on("error", () => {});
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
  const started = performance.now();
  const perJobSec = [];
  try {
    proc.stdin.write(JSON.stringify({ ...initCfg, multiJob: true }) + "\n");
    const ready = await lines.next();
    assert.ok(!ready.done && JSON.parse(ready.value).ready === true, `Expected ready handshake: ${stderr}`);
    for (let j = 0; j < jobCfgs.length; j++) {
      const jt0 = performance.now();
      proc.stdin.write(JSON.stringify(jobCfgs[j]) + "\n");
      for (const c of chunksPerJob) {
        const lenBuf = Buffer.alloc(4);
        lenBuf.writeUInt32LE(c.pcm.length, 0);
        proc.stdin.write(lenBuf);
        const hdr = Buffer.alloc(8);
        hdr.writeUInt32LE(c.preRollMs || 0, 0);
        hdr.writeUInt32LE(c.validMs || c.pcm.length / 64, 4);
        proc.stdin.write(hdr);
        proc.stdin.write(c.pcm);
        const { value, done } = await lines.next();
        assert.ok(!done, `Warm worker chunk exited: ${stderr}`);
        JSON.parse(value);
      }
      proc.stdin.write(Buffer.alloc(4));
      const { value: doneLine, done } = await lines.next();
      assert.ok(!done && JSON.parse(doneLine).jobDone === true, `Expected jobDone marker: ${stderr}`);
      perJobSec.push(+((performance.now() - jt0) / 1000).toFixed(2));
    }
    proc.stdin.end();
    const [code] = await exited;
    assert.equal(code, 0, `Warm worker exited ${code}: ${stderr}`);
    return { totalSec: +((performance.now() - started) / 1000).toFixed(2), perJobSec };
  } finally {
    if (proc.exitCode === null) proc.kill();
  }
}

const boundarySentence = "Ramesh and Priya reviewed three hundred forty PostgreSQL shards during the Databricks and Snowflake rollout before noon.";
const shortWav = join(evalDir, "short_reply.wav");
const boundaryWav = join(evalDir, "heldout_boundary.wav");
const heldoutTechWav = join(evalDir, "heldout_tech.wav");
synthMonoWav("Yes. Okay. Thank you.", shortWav);
synthMonoWav(boundarySentence, boundaryWav);
synthMonoWav("Please configure Kubernetes, OpenShift, Terraform, Power BI, Azure, and AWS CI/CD workflows for Jira and Confluence.", heldoutTechWav);

const boundaryPcm = readMonoPcm(boundaryWav);
const heldoutTechPcm = readMonoPcm(heldoutTechWav);
const shortPcm = readMonoPcm(shortWav);
const refTranscript = `Yes. Okay. Thank you. ${boundarySentence} Please configure Kubernetes, OpenShift, Terraform, Power BI, Azure, and AWS CI/CD workflows for Jira and Confluence.`;

const boundaryDurMs = Math.ceil(boundaryPcm.length / 32);
const bSplitMs = Math.max(2000, Math.min(boundaryDurMs - 1500, 4000));
const boundaryChunk1AtMs = 28000 - bSplitMs;

const rawBlocks = [
  makeStereoChunk(28000, [addNoise(170), addClickAt(4000), addClickAt(18000)], [addNoise(150), addClickAt(11000)]),
  makeStereoChunk(28000, [addNoise(120), copyMonoAt(shortPcm, 4000, 0.7), copyMonoAt(boundaryPcm, boundaryChunk1AtMs, 0.9)], [addNoise(100), copyMonoAt(shortPcm, 4120, 0.14)]),
  makeStereoChunk(28000, [addNoise(120), copyMonoAt(boundaryPcm, 0, 0.9, bSplitMs)], [addNoise(120), copyMonoAt(heldoutTechPcm, 12000, 0.8)]),
  makeStereoChunk(28000, [addNoise(190), addClickAt(2000), addClickAt(9000), addClickAt(21000)], [addNoise(160), addClickAt(15000)]),
  makeStereoChunk(28000),
];

const framed = rawBlocks.map((blk, i) => {
  const pre = i > 0 ? rawBlocks[i - 1].subarray(rawBlocks[i - 1].length - 2000 * 64) : Buffer.alloc(0);
  const look = i + 1 < rawBlocks.length ? rawBlocks[i + 1].subarray(0, 2000 * 64) : Buffer.alloc(0);
  const pcm = Buffer.concat([pre, blk, look]);
  return { pcm, preRollMs: i > 0 ? 2000 : 0, validMs: (i > 0 ? 2000 : 0) + 28000 };
});
const unframed = rawBlocks.map((pcm) => ({ pcm }));

const configs = [
  ...(existsSync(v020Gpu)
    ? [{ label: "1_v020_small_baseline", exe: v020Gpu, chunks: unframed, cfg: { models: evalDir, id: "small", threads: 4, language: "en", offsetMs: 0 } }]
    : []),
  { label: "2_v031_q5_vad_fast", exe: v031Gpu, chunks: framed, cfg: { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "fast", skipSilence: true, suppressNst: true, dedupeEcho: true, structured: true, framed: true, offsetMs: 0 } },
  { label: "3_v031_q5_vad_balanced_vocab", exe: v031Gpu, chunks: framed, cfg: { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", quality: "balanced", skipSilence: true, suppressNst: true, dedupeEcho: true, vocab: ["Ramesh", "Priya", "PostgreSQL", "Databricks", "Snowflake", "Kubernetes", "OpenShift", "Terraform", "Power BI", "CI/CD", "Jira", "Confluence"], structured: true, framed: true, offsetMs: 0 } },
];

const report = [];
for (const c of configs) {
  console.error(`[phases] ${c.label}`);
  const res = await runWorker(c.exe, c.cfg, c.chunks);
  let whisperCalls = 0, speechMs = 0, decodedMs = 0, allSegs = [];
  for (const out of res.outputs) {
    if (Array.isArray(out)) {
      allSegs.push(...out);
      whisperCalls += 2;
      decodedMs += 56000;
    } else {
      allSegs.push(...out.segments);
      whisperCalls += out.stats.whisperCalls;
      speechMs += out.stats.speechMs;
      decodedMs += out.stats.decodedMs;
    }
  }
  const nonEchoText = allSegs.filter((s) => !s.possibleEcho).map((s) => s.text).join(" ");
  const silentBlockFalseLines = allSegs.filter((s) => s.ms < 28000 || s.ms >= 84000).length;
  report.push({
    label: c.label,
    totalSec: res.totalSec,
    rtf: +(res.totalSec / 140).toFixed(3),
    coldFirstSec: res.coldFirstSec,
    meanWarmSec: res.meanWarmSec,
    peakGpuMiB: res.peakGpuMiB,
    whisperCalls,
    speechMs,
    decodedMs,
    silentBlockFalseLines,
    wer: wer(refTranscript, nonEchoText),
  });
}

// Measure P2.2 multiJob warm reuse across 5 consecutive runs of the short active clip
const shortChunk = makeStereoChunk(Math.ceil(shortPcm.length / 32) + 200, [copyMonoAt(shortPcm, 50)]);
const fiveJobs = Array.from({ length: 5 }, (_, idx) => ({
  recognitionProfile: "general_english",
  language: "en",
  quality: "balanced",
  skipSilence: true,
  suppressNst: true,
  structured: true,
  framed: true,
  offsetMs: 0,
  vocab: idx === 0 ? ["UniqueWarmTest"] : [],
  disableVocab: idx > 0,
}));
const cold5Start = performance.now();
for (const jCfg of fiveJobs) {
  await runWorker(v031Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, ...jCfg }, [{ pcm: shortChunk, preRollMs: 0, validMs: shortChunk.length / 64 }]);
}
const cold5Sec = +((performance.now() - cold5Start) / 1000).toFixed(2);
const warm5 = await runMultiJobWarmTrial(
  v031Gpu,
  { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4 },
  fiveJobs,
  [{ pcm: shortChunk, preRollMs: 0, validMs: shortChunk.length / 64 }],
);

console.log(JSON.stringify({
  phases: report,
  warmReuse5JobsQ5: {
    cold5ProcessesSec: cold5Sec,
    warm1PersistentProcessSec: warm5.totalSec,
    perJobSec: warm5.perJobSec,
    speedupFactor: +(cold5Sec / Math.max(0.01, warm5.totalSec)).toFixed(2),
  },
}, null, 2));
