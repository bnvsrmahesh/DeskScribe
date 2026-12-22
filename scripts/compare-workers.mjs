import { spawn, execFile } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve, join } from "node:path";
import { createInterface } from "node:readline";
import { once } from "node:events";
import assert from "node:assert/strict";

// Development benchmark. Only use the synthetic speech fixture, never the meeting library.
const models = join(
  process.env.LOCALAPPDATA,
  "MeetingAssistant",
  "Temp",
  "Evaluation",
);
const worker = resolve(
  process.argv[2] || "src-tauri/target/release/worker-gpu.exe",
);
const raw = readFileSync(join(models, "synthetic.wav"));
const pos = raw.indexOf("data") + 8;
const length = raw.readUInt32LE(pos - 4);
assert.ok(pos >= 20 && length > 0 && length <= 14 * 32000);
const chunks = Array.from({ length: 4 }, (_, index) => {
  const frame = Buffer.alloc(4 + 64000 * 28);
  frame.writeUInt32LE(frame.length - 4);
  for (let i = 0; i < length; i += 2) {
    for (const start of [0, 14 * 64000]) {
      frame.writeInt16LE(
        raw.readInt16LE(pos + i),
        4 + start + 2 * i + 2 * (index % 2),
      );
    }
  }
  return frame;
});
async function run(first, end, started) {
  const proc = spawn(worker, [], { windowsHide: true, timeout: 240000 });
  const exited = once(proc, "exit");
  let backend = "";
  proc.stderr.on("data", (buf) => {
    backend += buf.toString();
  });
  proc.stdin.on("error", () => {});
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
  const results = [];
  const timings = [];
  try {
    proc.stdin.write(
      JSON.stringify({
        models,
        id: "medium",
        threads: 4,
        language: "en",
        offsetMs: first * 28000,
      }) + "\n",
    );
    for (let i = first; i < end; i++) {
      proc.stdin.write(chunks[i]);
      const { value, done } = await lines.next();
      assert.ok(!done, "GPU worker exited early");
      const segments = JSON.parse(value);
      assert.ok(
        segments.length &&
          segments.every(
            (s) =>
              s.source === i % 2 && s.ms >= i * 28000 && s.ms < (i + 1) * 28000,
          ),
      );
      results.push(...segments);
      timings.push(+(performance.now() / 1000 - started).toFixed(2));
    }
    proc.stdin.end(Buffer.alloc(4));
    assert.equal((await exited)[0], 0);
    assert.match(backend, /using Vulkan\d+ backend/);
    return { results, timings };
  } finally {
    if (proc.exitCode === null) proc.kill();
  }
}
async function trial(count) {
  let peak = 0;
  const timer = setInterval(
    () =>
      execFile(
        "nvidia-smi",
        ["--query-gpu=memory.used", "--format=csv,noheader,nounits"],
        { windowsHide: true, timeout: 3500 },
        (err, data) => {
          if (!err) peak = Math.max(peak, parseInt(data) || 0);
        },
      ),
    2000,
  );
  const started = performance.now() / 1000;
  try {
    const jobs = await Promise.all(
      Array.from({ length: count }, (_, i) =>
        run((i * 4) / count, ((i + 1) * 4) / count, started),
      ),
    );
    const seconds = +(performance.now() / 1000 - started).toFixed(2);
    const transcript = jobs.flatMap((j) => j.results);
    console.log(
      JSON.stringify({
        count,
        seconds,
        observedDeviceMiB: peak,
        completions: jobs.map((j) => j.timings),
        segments: transcript.length,
      }),
    );
    return { seconds, transcript };
  } finally {
    clearInterval(timer);
  }
}
const single = await trial(1);
const pair = await trial(2);
console.log(
  JSON.stringify({
    identical:
      JSON.stringify(single.transcript) === JSON.stringify(pair.transcript),
    speedup: +(single.seconds / pair.seconds).toFixed(2),
  }),
);
