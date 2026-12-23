import { spawn, execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { once } from "node:events";
import assert from "node:assert/strict";

// Privacy-safe single-variable Indian English & accent-profile evaluation harness.
// Uses only synthetic TTS fixtures and CC-BY-4.0 MonsoonASR open benchmark rows cached under %LOCALAPPDATA%.
const evalDir = join(process.env.LOCALAPPDATA, "MeetingAssistant", "Temp", "Evaluation");
const monsoonDir = join(evalDir, "monsoon_en_in");
mkdirSync(evalDir, { recursive: true });
mkdirSync(monsoonDir, { recursive: true });

const v020Gpu = resolve(process.env.V020_GPU || ".superpowers/baseline-020/worker-gpu.exe");
const v031Gpu = resolve(process.env.V031_GPU || "src-tauri/target/release/worker-gpu.exe");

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

function readWavMono(wavPath) {
  const raw = readFileSync(wavPath);
  let pos = 12;
  let rate = 16000;
  let bits = 16;
  let ch = 1;
  while (pos + 8 <= raw.length) {
    const id = raw.toString("ascii", pos, pos + 4);
    const sz = raw.readUInt32LE(pos + 4);
    if (id === "fmt ") {
      ch = raw.readUInt16LE(pos + 10);
      rate = raw.readUInt32LE(pos + 12);
      bits = raw.readUInt16LE(pos + 22);
    } else if (id === "data") {
      const pcmBytes = raw.subarray(pos + 8, pos + 8 + sz);
      const frames = Math.floor(pcmBytes.length / ((bits / 8) * ch));
      const f32 = new Float32Array(frames);
      for (let i = 0; i < frames; i++) {
        let sum = 0;
        for (let c = 0; c < ch; c++) {
          sum += pcmBytes.readInt16LE((i * ch + c) * 2) / 32768;
        }
        f32[i] = sum / ch;
      }
      return { rate, samples: f32 };
    }
    pos += 8 + sz + (sz & 1);
  }
  throw new Error(`Missing data chunk in ${wavPath}`);
}

function f32ToI16(samples) {
  const buf = Buffer.alloc(samples.length * 2);
  for (let i = 0; i < samples.length; i++) {
    buf.writeInt16LE(Math.max(-32767, Math.min(32767, Math.round(samples[i] * 32767))), i * 2);
  }
  return buf;
}

function resampleBoxcarTo16k(samples, rate) {
  if (rate === 16000) return f32ToI16(samples);
  const outLen = Math.max(1, Math.round((samples.length * 16000) / rate));
  const out = new Float32Array(outLen);
  const ratio = rate / 16000;
  for (let i = 0; i < outLen; i++) {
    const s0 = Math.floor(i * ratio);
    const s1 = Math.min(samples.length, Math.max(s0 + 1, Math.floor((i + 1) * ratio)));
    let acc = 0;
    for (let j = s0; j < s1; j++) acc += samples[j];
    out[i] = acc / (s1 - s0);
  }
  return f32ToI16(out);
}

function resampleSincTo16k(samples, rate) {
  if (rate === 16000) return f32ToI16(samples);
  const ratio = rate / 16000;
  const outLen = Math.max(1, Math.round((samples.length * 16000) / rate));
  const out = new Float32Array(outLen);
  const taps = 16;
  const cutoff = Math.min(0.45 / Math.max(1, ratio), 0.45);
  for (let i = 0; i < outLen; i++) {
    const center = i * ratio;
    const base = Math.floor(center);
    let acc = 0;
    let wsum = 0;
    for (let k = -taps; k <= taps; k++) {
      const idx = base + k;
      if (idx < 0 || idx >= samples.length) continue;
      const d = idx - center;
      const x = 2 * Math.PI * cutoff * d;
      const sinc = Math.abs(d) < 1e-6 ? 2 * cutoff : Math.sin(x) / (Math.PI * d);
      const u = (d + taps) / (2 * taps);
      const blackman = 0.42 - 0.5 * Math.cos(2 * Math.PI * u) + 0.08 * Math.cos(4 * Math.PI * u);
      const w = sinc * blackman;
      acc += samples[idx] * w;
      wsum += w;
    }
    out[i] = wsum > 0 ? acc / wsum : 0;
  }
  return f32ToI16(out);
}

function readMonoPcm(wavPath) {
  const { rate, samples } = readWavMono(wavPath);
  return resampleSincTo16k(samples, rate);
}

function makeStereoChunk(totalMs, leftEvents = [], rightEvents = []) {
  const frames = Math.max(16000, totalMs * 16);
  const buf = Buffer.alloc(frames * 4);
  for (const ev of leftEvents) ev(buf, 0, frames);
  for (const ev of rightEvents) ev(buf, 2, frames);
  return buf;
}

function copyMonoAt(pcmMono, startMs, gain = 1.0) {
  return (buf, byteOffset, totalFrames) => {
    const startFrame = startMs * 16;
    const count = Math.min(Math.floor(pcmMono.length / 2), totalFrames - startFrame);
    for (let i = 0; i < count; i++) {
      const s = Math.max(-32767, Math.min(32767, Math.round(pcmMono.readInt16LE(i * 2) * gain)));
      buf.writeInt16LE(s, (startFrame + i) * 4 + byteOffset);
    }
  };
}

function addHumAndNoise(humAmp = 2400, noiseRms = 260) {
  return (buf, byteOffset, totalFrames) => {
    let seed = 99;
    for (let i = 0; i < totalFrames; i++) {
      seed = (seed * 1664525 + 1013904223) >>> 0;
      const white = ((seed / 0xffffffff) * 2 - 1) * noiseRms;
      const hum = Math.sin((2 * Math.PI * 50 * i) / 16000) * humAmp;
      const prev = buf.readInt16LE(i * 4 + byteOffset);
      buf.writeInt16LE(Math.max(-32767, Math.min(32767, Math.round(prev + hum + white))), i * 4 + byteOffset);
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
  }, 500);

  const proc = spawn(workerExe, [], { windowsHide: true, timeout: 300000 });
  const exited = once(proc, "exit");
  let stderr = "";
  proc.stderr.on("data", (d) => (stderr += d.toString()));
  proc.stdin.on("error", () => {});
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
  const started = performance.now();
  let coldMs = null;
  const warmList = [];
  const outputs = [];
  try {
    proc.stdin.write(JSON.stringify(config) + "\n");
    for (let i = 0; i < chunks.length; i++) {
      const c = chunks[i];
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
      assert.ok(!done, `Worker exited at ${i}: ${stderr}`);
      const dt = performance.now() - t0;
      if (i === 0) coldMs = dt;
      else warmList.push(dt);
      outputs.push(JSON.parse(value));
    }
    proc.stdin.end(Buffer.alloc(4));
    const [code] = await exited;
    assert.equal(code, 0, `Worker code ${code}: ${stderr}`);
    return {
      outputs,
      totalSec: +((performance.now() - started) / 1000).toFixed(2),
      coldSec: +(coldMs / 1000).toFixed(2),
      meanWarmSec: warmList.length ? +(warmList.reduce((a, b) => a + b, 0) / (warmList.length * 1000)).toFixed(2) : null,
      peakGpuMiB: peakGpu,
    };
  } finally {
    clearInterval(gpuTimer);
    if (proc.exitCode === null) proc.kill();
  }
}

const manifestPath = join(monsoonDir, "manifest.json");
assert.ok(existsSync(manifestPath), `Missing held-out MonsoonASR cache at ${manifestPath}`);
const monsoonClips = JSON.parse(readFileSync(manifestPath, "utf8"));
const totalRealSec = +monsoonClips.reduce((a, b) => a + b.durationSec, 0).toFixed(2);
const uniqueSpeakers = new Set(monsoonClips.map((c) => c.speakerId)).size;

const monsoonChunksBoxcar = monsoonClips.map((c) => {
  const { rate, samples } = readWavMono(c.wavPath);
  const mono = resampleBoxcarTo16k(samples, rate);
  const ms = Math.ceil(mono.length / 32) + 120;
  return { pcm: makeStereoChunk(ms, [copyMonoAt(mono, 40)]), preRollMs: 0, validMs: ms };
});

const monsoonChunksSinc = monsoonClips.map((c) => {
  const { rate, samples } = readWavMono(c.wavPath);
  const mono = resampleSincTo16k(samples, rate);
  const ms = Math.ceil(mono.length / 32) + 120;
  return { pcm: makeStereoChunk(ms, [copyMonoAt(mono, 40)]), preRollMs: 0, validMs: ms };
});

const monsoonRuns = [
  ...(existsSync(v020Gpu)
    ? [{ name: "v020_small_gpu", exe: v020Gpu, chunks: monsoonChunksBoxcar, cfg: { models: evalDir, id: "small", threads: 4, language: "en", offsetMs: 0 } }]
    : []),
  { name: "v031_q5_general_balanced", exe: v031Gpu, chunks: monsoonChunksSinc, cfg: { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "general_english", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 } },
  { name: "v031_q5_indian_balanced", exe: v031Gpu, chunks: monsoonChunksSinc, cfg: { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "indian_english", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 } },
  { name: "v031_q5_auto_detect_balanced", exe: v031Gpu, chunks: monsoonChunksSinc, cfg: { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "auto", recognitionProfile: "auto_detect", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 } },
];

const monsoonResults = [];
for (const run of monsoonRuns) {
  console.error(`[monsoon] ${run.name}`);
  const r = await runWorker(run.exe, run.cfg, run.chunks);
  let refAll = [], hypAll = [], ch1False = 0, speechMs = 0, decodedMs = 0, whisperCalls = 0;
  for (let i = 0; i < monsoonClips.length; i++) {
    refAll.push(monsoonClips[i].text);
    const out = r.outputs[i];
    const segs = Array.isArray(out) ? out : out.segments;
    if (!Array.isArray(out)) {
      speechMs += out.stats.speechMs;
      decodedMs += out.stats.decodedMs;
      whisperCalls += out.stats.whisperCalls;
    } else {
      whisperCalls += 2;
      decodedMs += run.chunks[i].validMs * 2;
    }
    ch1False += segs.filter((s) => s.source === 1).length;
    hypAll.push(segs.filter((s) => s.source === 0).map((s) => s.text).join(" "));
  }
  monsoonResults.push({
    name: run.name,
    clips: monsoonClips.length,
    uniqueSpeakers,
    totalAudioSec: totalRealSec,
    totalSec: r.totalSec,
    rtf: +(r.totalSec / totalRealSec).toFixed(3),
    coldSec: r.coldSec,
    meanWarmSec: r.meanWarmSec,
    peakGpuMiB: r.peakGpuMiB,
    wer: wer(refAll.join(" "), hypAll.join(" ")),
    cer: cer(refAll.join(" "), hypAll.join(" ")),
    ch1FalseLines: ch1False,
    speechMs,
    decodedMs,
    whisperCalls,
  });
}

const inText = "Ramesh and Priya from Bengaluru reviewed fifteen lakh rupees and fifty crore budget with Karthik and Ananya in Hyderabad using Snowflake, Databricks, PostgreSQL, Kubernetes, UPI, GST, and CI/CD before Friday.";
const repliesText = "Yes. No. Okay. Right. Sure. Go ahead. We did not approve fifty thousand, only fifteen thousand.";
const inWav = join(evalDir, "indian_terms.wav");
const repWav = join(evalDir, "short_negation.wav");
synthMonoWav(inText, inWav);
synthMonoWav(repliesText, repWav);
const inPcm = readMonoPcm(inWav);
const repPcm = readMonoPcm(repWav);

const inChunk = makeStereoChunk(Math.ceil(inPcm.length / 32) + 200, [copyMonoAt(inPcm, 50)]);
const noisyQuietMs = Math.ceil(repPcm.length / 32) + 400;
const noisyQuietChunk = makeStereoChunk(noisyQuietMs, [addHumAndNoise(2400, 260), copyMonoAt(repPcm, 150, 0.16)]);

const inVocab = ["Ramesh", "Priya", "Bengaluru", "Karthik", "Ananya", "Hyderabad", "lakh", "crore", "Snowflake", "Databricks", "PostgreSQL", "Kubernetes", "UPI", "GST", "CI/CD"];
const inNoVocab = await runWorker(v031Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "general_english", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: inChunk, preRollMs: 0, validMs: inChunk.length / 64 }]);
const inWithProfile = await runWorker(v031Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "indian_english", vocab: inVocab, quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: inChunk, preRollMs: 0, validMs: inChunk.length / 64 }]);

const prepOff = await runWorker(v031Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "indian_english", adaptiveNoiseReduction: "off", autoGain: "off", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: noisyQuietChunk, preRollMs: 0, validMs: noisyQuietMs }]);
const prepAuto = await runWorker(v031Gpu, { models: evalDir, id: "large-v3-turbo-q5_0", vadId: "silero-v6.2.0", threads: 4, language: "en", recognitionProfile: "indian_english", adaptiveNoiseReduction: "auto", autoGain: "auto", quality: "balanced", skipSilence: true, suppressNst: true, structured: true, framed: true, offsetMs: 0 }, [{ pcm: noisyQuietChunk, preRollMs: 0, validMs: noisyQuietMs }]);

const textNoV = inNoVocab.outputs[0].segments.map((s) => s.text).join(" ");
const textWithP = inWithProfile.outputs[0].segments.map((s) => s.text).join(" ");
const textPrepOff = prepOff.outputs[0].segments.map((s) => s.text).join(" ");
const textPrepAuto = prepAuto.outputs[0].segments.map((s) => s.text).join(" ");

console.log(JSON.stringify({
  monsoonResults,
  indianBusinessTerms: {
    generalWer: wer(inText, textNoV),
    indianProfilePlusVocabWer: wer(inText, textWithP),
    textNoVocab: textNoV,
    textIndianProfilePlusVocab: textWithP,
  },
  noisyQuietMicPreprocessing: {
    preprocessOffWer: wer(repliesText, textPrepOff),
    preprocessAutoWer: wer(repliesText, textPrepAuto),
    textPreprocessOff: textPrepOff,
    textPreprocessAuto: textPrepAuto,
  },
}, null, 2));
