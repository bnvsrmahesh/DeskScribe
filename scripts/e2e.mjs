import { spawn, execFileSync } from "node:child_process";
import { copyFileSync, truncateSync, statSync } from "node:fs";
import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { strict as assert } from "node:assert";
import {
  mkdtempSync,
  existsSync,
  linkSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Supply a locally verified, version-matched Microsoft WebDriver.
const driver = resolve(
  process.env.EDGE_DRIVER || ".superpowers/driver/msedgedriver.exe",
);
const app = resolve(
  process.env.TEST_BINARY || "src-tauri/target/release/meeting-assistant.exe",
);
const profile = mkdtempSync(join(tmpdir(), "meeting-ui-"));
const port = 19000 + Math.floor(Math.random() * 2000);
const child = spawn(driver, ["--port=" + port], {
  windowsHide: true,
  stdio: "ignore",
  env: {
    ...process.env,
    WEBVIEW2_USER_DATA_FOLDER: profile,
    MEETING_ASSISTANT_SMOKE: profile,
    MSEDGEDRIVER_TELEMETRY_OPTOUT: "1",
  },
});
let session = "";
async function request(path, body, method = body ? "POST" : "GET") {
  const r = await fetch("http://127.0.0.1:" + port + session + path, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(45000),
  });
  const { value } = await r.json();
  if (!r.ok)
    throw Error(
      (value.error || "WebDriver error") +
        " " +
        String(value.message).split("\n")[0].slice(0, 180),
    );
  return value;
}
async function find(text, tag = "*") {
  const value = await request("/element", {
    using: "xpath",
    value: "//" + tag + "[normalize-space(.)='" + text + "']",
  });
  return "/element/" + Object.values(value)[0];
}
const click = async (text) =>
  request((await find(text, "button")) + "/click", {});
const evaluate = async (script) =>
  request("/execute/sync", { script, args: [] });
async function until(test, label, seconds = 15) {
  for (let i = 0; i < seconds * 4; i++) {
    if (await test()) return;
    await delay(250);
  }
  throw Error("Timeout waiting for " + label);
}
async function startApp() {
  const created = await request("/session", {
    capabilities: {
      alwaysMatch: {
        browserName: "webview2",
        "ms:edgeOptions": { binary: app },
      },
    },
  });
  session = "/session/" + created.sessionId;
  await request("/timeouts", { implicit: 10000 });
  await find("Start recording", "button");
}
async function restartApp() {
  await request("", undefined, "DELETE");
  session = "";
  await delay(1800);
  await startApp();
}
try {
  for (let i = 0; i < 40; i++) {
    try {
      await request("/status");
      break;
    } catch {
      await delay(250);
    }
  }
  await startApp();
  assert.ok(
    existsSync(join(profile, "TestData", "Database", "library.sqlite")),
    "Require isolated native profile",
  );
  await find("Home", "h1");
  console.log("PASS idle launch");
  for (const view of ["History", "Audio files", "Models", "Settings", "Home"]) {
    await request((await find(view, "button")) + "/click", {});
    await find(view, "h1");
    console.log("PASS " + view);
  }
  assert.equal(
    await request((await find("Start recording", "button")) + "/text"),
    "Start recording",
  );
  console.log("PASS still idle");
  if (process.env.TEST_MODEL_TRANSFER === "1") {
    assert.notEqual(
      process.env.TEST_SYNTHETIC,
      "1",
      "Use a separate test profile for transfers",
    );
    const full = join(profile, "TestData", "Models", "ggml-small.bin");
    const part = join(profile, "TestData", "Models", "ggml-small.partial");
    const fixture = join(
      process.env.LOCALAPPDATA,
      "MeetingAssistant",
      "Temp",
      "Evaluation",
      "ggml-small.bin",
    );
    assert.equal(statSync(fixture).size, 487601967);
    copyFileSync(fixture, part);
    truncateSync(part, 487601967 - 65536);
    await click("Models");
    await click("Retry download");
    await until(
      async () => {
        if (
          await evaluate(
            "return document.body.innerText.includes('verification failed')",
          )
        )
          throw Error("Download rejected");
        return existsSync(full);
      },
      "verify Small download",
      180,
    );
    assert.equal(
      createHash("sha256").update(readFileSync(full)).digest("hex"),
      "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    );
    assert.ok(!existsSync(part));
    await find("Selected");
    const remove = async () => {
      const value = await request("/element", {
        using: "css selector",
        value: 'button[aria-label="Remove Small"]',
      });
      await request("/element/" + Object.values(value)[0] + "/click", {});
    };
    await remove();
    await click("Cancel");
    assert.ok(existsSync(full));
    await remove();
    await click("Remove");
    await until(() => !existsSync(full), "remove test model");
    assert.equal(statSync(fixture).size, 487601967);
    console.log(
      "PASS partial model retry, digest verification, cancel and confirmed test model removal",
    );
  }
  if (process.env.TEST_SYNTHETIC === "1") {
    const { DatabaseSync } = await import("node:sqlite");
    const home = join(profile, "TestData"),
      root = join(home, "Recordings");
    const fixtures = join(
      process.env.LOCALAPPDATA,
      "MeetingAssistant",
      "Temp",
      "Evaluation",
    );
    const raw = readFileSync(join(fixtures, "synthetic.wav"));
    const n = raw.indexOf("data");
    const length = raw.readUInt32LE(n + 4);
    assert.ok(n >= 12 && length > 0 && length < 960000);
    const wav = Buffer.alloc(44 + length * 2);
    wav.write("RIFF");
    wav.writeUInt32LE(wav.length - 8, 4);
    wav.write("WAVEfmt ", 8);
    wav.writeUInt32LE(16, 16);
    wav.writeUInt16LE(1, 20);
    wav.writeUInt16LE(2, 22);
    wav.writeUInt32LE(16000, 24);
    wav.writeUInt32LE(64000, 28);
    wav.writeUInt16LE(4, 32);
    wav.writeUInt16LE(16, 34);
    wav.write("data", 36);
    wav.writeUInt32LE(length * 2, 40);
    for (let i = 0; i < length; i += 2)
      wav.writeInt16LE(raw.readInt16LE(n + 8 + i), 44 + 2 * i);
    const day = new Date().toLocaleDateString("sv-SE");
    const relative = day + "/12-00-00",
      folder = join(root, relative);
    mkdirSync(folder, { recursive: true });
    const chunk = 28 * 64000;
    const extended = Buffer.alloc(wav.length + chunk);
    wav.copy(extended);
    wav.copy(extended, 44 + chunk, 44);
    extended.writeUInt32LE(extended.length - 8, 4);
    extended.writeUInt32LE(extended.length - 44, 40);
    writeFileSync(join(folder, "Audio.wav"), extended);
    writeFileSync(join(folder, "Metadata.json"), '{"id":1}');
    linkSync(
      join(fixtures, "ggml-small.bin"),
      join(home, "Models", "ggml-small.bin"),
    );
    linkSync(
      join(fixtures, "ggml-medium.bin"),
      join(home, "Models", "ggml-medium.bin"),
    );
    await click("Models");
    await click("Use model");
    await find("Preferences saved.");
    const preferences = () =>
      JSON.parse(
        readFileSync(join(home, "Settings", "preferences.json"), "utf8"),
      );
    assert.equal(preferences().model, "medium");
    await restartApp();
    await click("Models");
    await until(
      () =>
        evaluate(
          "return !!document.querySelector('button[aria-label=\"Use model Small\"]')",
        ),
      "persisted choice",
    );
    assert.equal(preferences().model, "medium");
    await click("Use model");
    await until(() => preferences().model === "small", "Small preference");
    console.log(
      "PASS selected Medium in Models, restarted, verified persistence and switched to Small",
    );
    const db = new DatabaseSync(join(home, "Database", "library.sqlite"));
    db.exec("PRAGMA busy_timeout=5000");
    db.prepare(
      "INSERT INTO meetings(root,folder,started,title,duration,state) VALUES(?,?,?,?,?,'queued')",
    ).run(
      root,
      relative,
      day + "T12:00:00+00:00",
      "Synthetic check",
      28000 + Math.floor(length / 32),
    );
    const state = (id) =>
      db.prepare("SELECT state FROM meetings WHERE id=?").get(id).state;
    await until(() => state(1) === "working", "initial job");
    await until(
      () =>
        db.prepare("SELECT done FROM job_chunks WHERE meeting=1").get()
          ?.done === chunk,
      "first checkpoint",
      180,
    );
    const interrupted = "2026-01-01/12-02-00";
    const repairFolder = join(root, interrupted);
    mkdirSync(repairFolder, { recursive: true });
    writeFileSync(
      join(repairFolder, "Audio.wav.partial"),
      Buffer.concat([wav, Buffer.alloc(1)]),
    );
    writeFileSync(join(repairFolder, "Metadata.json"), '{"id":2}');
    db.prepare(
      "INSERT INTO meetings(root,folder,started,title,state) VALUES(?,?,?,?,?)",
    ).run(
      root,
      interrupted,
      "2026-01-01T12:02:00+00:00",
      "Recovery check",
      "recording",
    );
    await restartApp();
    assert.equal(
      db
        .prepare("SELECT min(done) AS done FROM job_chunks WHERE meeting=1")
        .get().done,
      chunk,
    );
    await until(() => state(2) === "saved", "startup audio repair");
    assert.ok(readFileSync(join(repairFolder, "Audio.wav")).equals(wav));
    console.log(
      "PASS restarted during recognition and recovered partial WAV without trailing fragment",
    );
    for (let i = 0; i < 180; i++) {
      const row = db.prepare("SELECT state FROM meetings WHERE id=1").get();
      if (row.state === "ready") break;
      assert.notEqual(row.state, "failed", "worker failed");
      await delay(1000);
    }
    const text = readFileSync(join(folder, "Transcript.txt"), "utf8");
    const segments = JSON.parse(
      readFileSync(join(folder, "Transcript.json"), "utf8"),
    );
    let prevMs = 0;
    for (const s of segments) {
      assert.ok(s.ms >= prevMs, `non-monotonic segment ms=${s.ms} < prev=${prevMs}`);
      if (typeof s.end === "number") {
        assert.ok(s.end >= s.ms, `inverted segment bounds ms=${s.ms} > end=${s.end}`);
      }
      prevMs = s.ms;
    }
    const dbMatches = segments.filter((s) => /database/i.test(s.text));
    assert.equal(dbMatches.length, 2, `expected exact 2 database utterances across blocks, got ${dbMatches.length}`);
    const flatParts = segments.flatMap((s) =>
      Array.isArray(s.parts) && s.parts.length ? s.parts : [s],
    );
    for (const t of [0, 28000]) {
      assert.ok(
        flatParts.some(
          (p) => p.ms >= t && p.ms < t + 28000 && /database/i.test(p.text),
        ),
        `missing database utterance in block starting at ${t}ms: ${JSON.stringify(segments)}`,
      );
    }
    assert.equal(
      db.prepare("SELECT count(*) AS n FROM job_chunks WHERE meeting=1").get()
        .n,
      0,
    );
    console.log(
      "PASS resumed real inference across restart at 28 s with both timestamp ranges and checkpoint cleanup",
    );
    assert.match(text, /database/i);
    assert.match(text, /Me/);
    assert.doesNotMatch(text, /Computer audio|Remote Participants/);
    assert.equal(
      db
        .prepare(
          "SELECT count(*) as n FROM searchable WHERE searchable MATCH 'database'",
        )
        .get().n,
      1,
    );
    assert.equal(state(1), "ready");
    assert.equal(
      db.prepare("SELECT COUNT(*) n FROM versions WHERE meeting=1").get().n,
      1,
    );
    await find("Home", "h1");
    await find("ready");
    const meetingAction = async (label) => {
      const value = await request("/element", {
        using: "css selector",
        value: 'button[aria-label="' + label + ' for Synthetic check"]',
      });
      await request("/element/" + Object.values(value)[0] + "/click", {});
    };
    if (process.env.TEST_EXPLORER === "1") {
      await meetingAction("Open folder");
      // Only match and close the Explorer window for this unique temporary fixture.
      execFileSync(
        "powershell.exe",
        [
          "-NoProfile",
          "-Command",
          `
        $shell=New-Object -ComObject Shell.Application
        for($i=0;$i -lt 50;$i++){
          foreach($window in $shell.Windows()){
            if($window.Document.Folder.Self.Path -eq $env:EXPECTED_TEST_FOLDER){
              $window.Quit()
              exit 0
            }
          }
          Start-Sleep -Milliseconds 200
        }
        exit 1`,
        ],
        {
          windowsHide: true,
          stdio: "ignore",
          env: { ...process.env, EXPECTED_TEST_FOLDER: folder },
        },
      );
      console.log("PASS Explorer opened exact dated recording directory");
    }
    await meetingAction("Open recording");
    await request((await find("Copy for ChatGPT", "button")) + "/click", {});
    await find("Confirm copy", "button");
    await request((await find("Cancel", "button")) + "/click", {});
    console.log(
      "PASS local worker, saved transcript, indexed search, viewer and canceled preview",
    );
    await until(
      () => evaluate("return document.querySelector('audio')?.duration > 10"),
      "native WAV metadata",
    );
    await evaluate(
      "const a=document.querySelector('audio');a.muted=true;a.currentTime=2;return a.play().then(()=>true)",
    );
    await until(
      () => evaluate("return document.querySelector('audio').currentTime>2.1"),
      "muted playback",
    );
    await evaluate("document.querySelector('audio').pause()");
    console.log("PASS muted playback and seek");
    await click("Edit transcript");
    const field = await request("/element", {
      using: "css selector",
      value: "textarea",
    });
    await request("/element/" + Object.values(field)[0] + "/value", {
      text: " quartz",
    });
    await click("Save corrections");
    await find("Corrections saved.");
    assert.equal(
      db
        .prepare(
          "SELECT count(*) n FROM searchable WHERE searchable MATCH 'quartz'",
        )
        .get().n,
      1,
    );
    await click("Show original");
    await find("Show current", "button");
    await until(
      () =>
        evaluate(
          "return document.querySelector('main').innerText.toLowerCase().includes('database')",
        ),
      "original transcript",
    );
    assert.ok(
      !(await evaluate(
        "return document.querySelector('main').innerText.includes('quartz')",
      )),
    );
    await click("Show current");
    await until(
      () =>
        evaluate(
          "return document.querySelector('main').innerText.includes('quartz')",
        ),
      "corrected transcript",
    );
    await click("Remove audio");
    await click("Cancel");
    assert.ok(existsSync(join(folder, "Audio.wav")));
    await click("Remove audio");
    await request((await find("Delete", "dialog//button")) + "/click", {});
    await until(() => state(1) === "archived", "archive");
    assert.ok(!existsSync(join(folder, "Audio.wav")));
    await click("Synthetic check");
    await find("Edit transcript", "button");
    await click("Edit transcript");
    await click("Save corrections");
    await find("Corrections saved.");
    assert.equal(state(1), "archived");
    assert.equal(
      db.prepare("SELECT COUNT(*) n FROM versions WHERE meeting=1").get().n,
      3,
    );
    await click("Delete");
    await request((await find("Delete", "dialog//button")) + "/click", {});
    await until(() => !existsSync(join(folder, "Metadata.json")), "delete");
    await restartApp();
    await until(
      () => !db.prepare("SELECT id FROM meetings WHERE id=1").get(),
      "confirmed deletion after restart",
    );
    assert.equal(db.prepare("SELECT COUNT(*) n FROM searchable").get().n, 0);
    assert.equal(db.prepare("SELECT COUNT(*) n FROM versions").get().n, 0);
    assert.ok(existsSync(join(repairFolder, "Audio.wav")));
    console.log(
      "PASS correction, full-text index, original, archive, cancellation and confirmed deletion",
    );
    // Reject a broken header, then retry a two-channel file with overlapping synthetic voices.
    const repaired = join(repairFolder, "Audio.wav");
    const damaged = Buffer.from(wav);
    damaged.writeUInt32LE(8000, 24);
    writeFileSync(repaired, damaged);
    await click("History");
    await click("Transcribe");
    await until(() => state(2) === "failed", "reject invalid WAV");
    const queueNav = await request("/element", {
      using: "xpath",
      value: "//nav//button[starts-with(normalize-space(.),'Queue')]",
    });
    await request("/element/" + Object.values(queueNav)[0] + "/click", {});
    await find("Open recording folder", "button");
    await find("Meeting folder", "button");
    await find(
      "Audio format is invalid. Check the original WAV before retrying.",
    );
    assert.ok(readFileSync(repaired).equals(damaged));
    const stereo = Buffer.from(wav);
    for (let pos = 44; pos < stereo.length; pos += 4)
      stereo.writeInt16LE(stereo.readInt16LE(pos), pos + 2);
    writeFileSync(repaired, stereo);
    await click("Retry");
    await until(() => state(2) === "ready", "both channels", 180);
    assert.equal(db.prepare("SELECT count(*) n FROM job_failures").get().n, 0);
    const result = JSON.parse(
      readFileSync(join(repairFolder, "Transcript.json"), "utf8"),
    );
    for (const speaker of ["Me", "Computer audio"])
      assert.ok(
        result.some((s) => s.speaker === speaker && /database/i.test(s.text)),
      );
    assert.ok(result.some((s) => s.possibleEcho));
    assert.ok(readFileSync(repaired).equals(stereo));
    console.log(
      "PASS failed job retained audio, UI retry, two-channel speech and possible echo",
    );
    await click("Audio files");
    await click("Delete audio");
    await click("Cancel");
    assert.ok(existsSync(repaired));
    await click("Settings");
    await evaluate(
      `const s=Array.from(document.querySelectorAll('select')).find(x=>x.querySelector('option[value="30"]'));s.value='30';s.dispatchEvent(new Event('change',{bubbles:true}));`,
    );
    await click("Enable auto-delete");
    await until(() => state(2) === "archived", "retention");
    assert.ok(!existsSync(repaired));
    assert.ok(existsSync(join(repairFolder, "Transcript.json")));
    assert.equal(preferences().autoDelete, true);
    assert.equal(preferences().confirmedIds, undefined);
    console.log(
      "PASS Audio files cancellation and confirmed immediate retention with transcript preserved",
    );
    db.close();
  }
} finally {
  if (session) await request("", undefined, "DELETE").catch(() => {});
  child.kill();
}
