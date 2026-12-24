import { StrictMode } from "react";
import {
  render,
  renderHook,
  screen,
  fireEvent,
  cleanup,
  waitFor,
  act,
} from "@testing-library/react";
import { test, expect, vi, afterEach } from "vitest";
import App, { promptFor } from "./App";
import { useAudioDevices, type DeviceSnapshot } from "./hooks/useAudioDevices";
const api = vi.hoisted(() => vi.fn());
// JSDOM lacks the native modal presentation API.
if (!HTMLDialogElement.prototype.showModal)
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
vi.mock("@tauri-apps/api/core", () => ({
  invoke: api,
  convertFileSrc: (s: string) => s,
}));
const events = vi.hoisted(() => new Map());
const listenSpy = vi.hoisted(() => ({
  impl: null as null | ((name: string, cb: unknown) => Promise<() => void>),
  unlisten: vi.fn(),
  calls: [] as string[],
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, cb: unknown) => {
    listenSpy.calls.push(name);
    events.set(name, cb);
    if (listenSpy.impl) return listenSpy.impl(name, cb);
    return Promise.resolve(listenSpy.unlisten);
  },
}));
afterEach(() => {
  cleanup();
  api.mockReset();
  events.clear();
  listenSpy.impl = null;
  listenSpy.unlisten.mockClear();
  listenSpy.calls.length = 0;
});
test("GPU acceleration defaults to auto with a CPU override", async () => {
  open({ gpuWorker: true });
  fireEvent.click(await screen.findByText("Settings"));
  const control = (await screen.findByRole("checkbox", {
    name: "Use GPU when available",
  })) as HTMLInputElement;
  expect(control.checked).toBe(true);
  fireEvent.click(control);
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[0].gpu).toBe(false);
});
function open(
  overrides: Record<string, unknown> = {},
  chosenRoot?: string,
  settings = {},
) {
  let root = "D:/Old";
  api.mockImplementation(async (_name, { action, args }) => {
    if (action === "root") {
      if (!chosenRoot) return null;
      root = chosenRoot;
      return { root };
    }
    if (action === "snapshot")
      return {
        status: { mode: "", ms: 0, levels: [0, 0], warning: "" },
        items: [
          {
            id: 1,
            title: "Sample",
            state: "ready",
            text: true,
            started: new Date().toLocaleDateString("sv-SE") + "T10:00:00+01:00",
            duration: 2000,
            progress: 100,
          },
        ],
        models: [],
        root,
        notice: "",
        transfer: "",
        ...overrides,
      };
    if (action === "devices")
      return [
        [
          { id: "mic", name: "Mic", default: true },
          { id: "usb", name: "USB mic", default: false },
        ],
        [
          { id: "pc", name: "Output", default: true },
          { id: "bt", name: "Headset", default: false },
        ],
      ];
    if (action === "settings") return settings;
    if (action === "audio") return overrides.audioUrl ?? null;
    if (action === "segments")
      return overrides.segmentsById
        ? ((overrides.segmentsById as Record<number, unknown[]>)[
            Number(args?.id ?? 0)
          ] ?? [{ ms: 0, speaker: "Me", text: "Synthetic phrase" }])
        : [{ ms: 0, speaker: "Me", text: "Synthetic phrase" }];
    return null;
  });
  render(<App />);
}
const dispatched = (action: string) =>
  api.mock.calls.filter(([, p]) => p.action === action).map(([, p]) => p.args);
const archivedCandidate = {
  id: 41,
  title: "Budget review",
  started: "2025-06-20T13:15:05",
  duration: 70000,
  text: true,
  state: "ready",
  progress: 100,
  audioBytes: 4500000,
};
const queued = {
  ...archivedCandidate,
  id: 51,
  title: "Staff meeting",
  state: "queued",
  text: false,
  progress: 40,
  processedMs: 28000,
};

test("Audio files lists available files and deletes only confirmed completed audio", async () => {
  open({
    items: [
      archivedCandidate,
      queued,
      {
        ...archivedCandidate,
        id: 52,
        title: "Missing audio",
        audioBytes: undefined,
      },
    ],
  });
  fireEvent.click(screen.getByText("Audio files"));
  await screen.findByText("Budget review");
  expect(dispatched("snapshot").at(-1)).toMatchObject({ audioFiles: true });
  expect(screen.getByText("Staff meeting")).toBeTruthy();
  expect(screen.queryByText("Missing audio")).toBeNull();
  expect(screen.getByText(/9.0 MB/)).toBeTruthy();
  expect(screen.getAllByRole("button", { name: /Delete audio/i })).toHaveLength(
    1,
  );
  const remove = screen.getByRole("button", {
    name: "Delete audio for Budget review",
  });
  fireEvent.click(remove);
  expect(screen.getByRole("dialog").textContent).toMatch(/transcript stays/i);
  fireEvent.click(screen.getByText("Cancel"));
  expect(dispatched("delete")).toHaveLength(0);
  fireEvent.click(remove);
  fireEvent.click(screen.getByText("Delete"));
  expect(dispatched("delete")).toEqual([
    { id: 41, audioOnly: true, confirmed: true },
  ]);
  await screen.findByText(/audio deleted/i);
  expect(screen.queryByText("Budget review")).toBeNull();
  expect(screen.getByRole("heading", { name: "Audio files" })).toBeTruthy();
});

test("legacy reviews stay non-destructive until an ongoing policy and the previewed files are confirmed", async () => {
  open({}, undefined, { retention: 30 });
  const dispatch = api.getMockImplementation()!;
  api.mockImplementation((cmd, p) =>
    p.action === "retention_preview"
      ? Promise.resolve([archivedCandidate])
      : dispatch(cmd, p),
  );
  await screen.findByText("Sample");
  fireEvent.click(screen.getByText("Settings"));
  const select = screen.getByRole("combobox", {
    name: "Audio retention",
  }) as HTMLSelectElement;
  expect(select.selectedOptions[0].textContent).toMatch(/review/i);
  fireEvent.change(select, { target: { value: "30" } });
  await screen.findByText("Enable auto-delete");
  const dialog = screen.getByRole("dialog");
  expect(dispatched("retention_preview")).toEqual([{ days: 30 }]);
  expect(dialog.textContent).toContain("Budget review");
  expect(dialog.textContent).toContain("4.5 MB");
  expect(dialog.textContent).toMatch(/future/i);
  fireEvent.click(screen.getByText("Cancel"));
  expect(dispatched("save")).toHaveLength(0);
  expect(select.selectedOptions[0].textContent).toMatch(/review/i);
  fireEvent.change(select, { target: { value: "90" } });
  fireEvent.click(await screen.findByText("Enable auto-delete"));
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[0]).toMatchObject({
    retention: 90,
    autoDelete: true,
    confirmedIds: [41],
  });
  expect(select.value).toBe("90");
  fireEvent.change(select, { target: { value: "0" } });
  await waitFor(() => expect(select.value).toBe("0"));
  expect(dispatched("save")[1]).toMatchObject({
    retention: 0,
    autoDelete: false,
  });
  expect(dispatched("save")[1]).not.toHaveProperty("confirmedIds");
});

test("even an empty preview requires consent and a stale preview error leaves retention unchanged", async () => {
  open();
  const dispatch = api.getMockImplementation()!;
  api.mockImplementation((cmd, p) => {
    if (p.action === "retention_preview") return Promise.resolve([]);
    if (p.action === "save")
      return Promise.reject(
        "Audio files changed. Review the retention preview again.",
      );
    return dispatch(cmd, p);
  });
  await screen.findByText("Sample");
  fireEvent.click(screen.getByText("Settings"));
  const select = screen.getByRole("combobox", {
    name: "Audio retention",
  }) as HTMLSelectElement;
  fireEvent.change(select, { target: { value: "180" } });
  await screen.findByText(/No files qualify/i);
  expect(dispatched("save")).toHaveLength(0);
  fireEvent.click(screen.getByText("Enable auto-delete"));
  await screen.findByText(/Audio files changed/i);
  expect(dispatched("save")[0]).toMatchObject({
    retention: 180,
    autoDelete: true,
    confirmedIds: [],
  });
  expect(select.value).toBe("0");
});

test("waiting jobs show checkpoint time and percent until recording ends or concurrent transcription is enabled", async () => {
  open({
    items: [queued],
    status: { mode: "recording", ms: 3000, levels: [0, 0], warning: "" },
    models: [{ id: "small", installed: true, size: 100, bytes: 0 }],
  });
  await screen.findByText("Pause");
  fireEvent.click(screen.getByText("Queue"));
  expect(screen.getByText(/waiting for recording/i)).toBeTruthy();
  expect(screen.getByText(/Resumes at 00:00:28/)).toBeTruthy();
  expect((screen.getByRole("progressbar") as HTMLProgressElement).value).toBe(
    40,
  );
  fireEvent.click(screen.getByText("Settings"));
  const setting = screen.getByRole("checkbox", {
    name: "Transcribe while recording",
  }) as HTMLInputElement;
  expect(setting.checked).toBe(false);
  fireEvent.click(setting);
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[0].background).toBe(true);
  fireEvent.click(screen.getByText("Queue"));
  expect(screen.queryByText(/waiting for recording/i)).toBeNull();
  expect(screen.getByText(/while recording/i)).toBeTruthy();
});

test("AI model setup preview is inactive and accepts no credentials", async () => {
  open();
  await screen.findByText("Sample");
  fireEvent.click(screen.getByText("Models"));
  const preview = screen.getByRole("region", { name: "AI model setup" });
  expect(preview.textContent).toMatch(/preview/i);
  expect(preview.querySelectorAll("select:disabled")).toHaveLength(2);
  expect(preview.querySelector("input,textarea,button:enabled")).toBeNull();
  expect(dispatched("save")).toHaveLength(0);
});

test.each([
  ["recording", "Home", "Microphone", 0, "usb", "mic", "Mic"],
  ["paused", "Settings", "Computer audio", 1, "pc", "bt", "Headset"],
] as const)(
  "switching one source while %s requires confirmation and preserves preferences",
  async (mode, page, label, channel, current, device, name) => {
    open({
      status: {
        mode,
        ms: 1000,
        levels: [0, 0],
        warning: "",
        sources: ["usb", "pc"],
      },
    });
    await screen.findByText(/Stop and save/);
    if (page === "Settings") fireEvent.click(screen.getByText(page));
    const select = screen.getByRole("combobox", {
      name: label,
    }) as HTMLSelectElement;
    expect(select.value).toBe(current);
    expect(select.disabled).toBe(false);
    fireEvent.click(screen.getByText("Refresh devices"));
    expect(dispatched("devices")).toHaveLength(2);
    expect(dispatched("switch")).toHaveLength(0);
    fireEvent.change(select, { target: { value: device } });
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain(name);
    expect(dialog.textContent).toMatch(/other apps/i);
    fireEvent.click(screen.getByText("Cancel"));
    expect(select.value).toBe(current);
    expect(dispatched("switch")).toHaveLength(0);
    fireEvent.change(select, { target: { value: device } });
    fireEvent.click(screen.getByRole("button", { name: "Switch source" }));
    expect(dispatched("switch")).toEqual([
      { channel, device, confirmed: true },
    ]);
    expect(dispatched("save")).toHaveLength(0);
  },
);

test("a missing second track stays off until a device is confirmed", async () => {
  open({
    status: {
      mode: "recording",
      ms: 1000,
      levels: [0, 0],
      warning: "",
      sources: ["mic", null],
    },
  });
  await screen.findByText("Pause");
  const select = screen.getByRole("combobox", {
    name: "Computer audio",
  }) as HTMLSelectElement;
  expect(select.selectedOptions[0].textContent).toMatch(/off/i);
  fireEvent.change(select, { target: { value: "pc" } });
  fireEvent.click(screen.getByRole("button", { name: "Switch source" }));
  expect(dispatched("switch")).toEqual([
    { channel: 1, device: "pc", confirmed: true },
  ]);
});
test("changing the root immediately updates Settings and Queue without moving existing meetings", async () => {
  open({}, "D:/New");
  fireEvent.click(await screen.findByText("Settings"));
  await screen.findByText("D:/Old");
  fireEvent.click(screen.getByText("Change folder"));
  await screen.findByText("D:/New", {}, { timeout: 500 });
  expect(screen.getByText("Preferences saved.")).toBeTruthy();
  fireEvent.click(screen.getByText("Queue"));
  expect(await screen.findByText("D:/New")).toBeTruthy();
  fireEvent.click(screen.getByText("Open recording folder"));
  fireEvent.click(screen.getByText("Meeting folder"));
  expect(api.mock.calls.some((c) => c[1].action === "open_root")).toBe(true);
  expect(
    api.mock.calls.some((c) => c[1].action === "folder" && c[1].args.id === 1),
  ).toBe(true);
});
test("cancel folder selection leaves the current folder and does not claim a save", async () => {
  open();
  fireEvent.click(await screen.findByText("Settings"));
  fireEvent.click(await screen.findByText("Change folder"));
  expect(await screen.findByText("D:/Old")).toBeTruthy();
  expect(screen.queryByText("Preferences saved.")).toBeNull();
});
test("close cancels a pending start and never confirms it", async () => {
  open();
  await screen.findByText("Sample");
  fireEvent.click(screen.getByText("Start recording"));
  await screen.findByText("Start recording?");
  events.get("request-close")();
  await waitFor(() =>
    expect(api.mock.calls.some((c) => c[1].action === "quit")).toBe(true),
  );
  expect(api.mock.calls.some((c) => c[1].action === "start")).toBe(false);
});
test("backgrounding dismisses discard without stopping or resuming", async () => {
  open({
    status: { mode: "recording", levels: [0, 0], ms: 3000, warning: "" },
  });
  fireEvent.click(await screen.findByText("Discard"));
  await screen.findByText("Discard recording?");
  events.get("recording-background")();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(
    api.mock.calls.some((c) =>
      ["discard", "pause", "resume", "stop", "quit"].includes(c[1].action),
    ),
  ).toBe(false);
});
test("tray quit replaces discard with the recording close choices", async () => {
  open({
    status: { mode: "recording", levels: [0, 0], ms: 3000, warning: "" },
  });
  fireEvent.click(await screen.findByText("Discard"));
  await screen.findByText("Discard recording?");
  events.get("request-close")();
  await screen.findByText("Minimize and continue");
  expect(screen.queryByText("Discard recording?")).toBeNull();
  expect(
    api.mock.calls.some((c) =>
      ["discard", "stop", "quit"].includes(c[1].action),
    ),
  ).toBe(false);
});
test("failed queue row shows a safe reason", async () => {
  open({
    items: [
      {
        id: 1,
        title: "Retry sample",
        started: "2026-12-22T12:00:00",
        duration: 3000,
        state: "failed",
        failure: "Audio format is invalid.",
      },
    ],
  });
  fireEvent.click(await screen.findByText("Queue"));
  expect(await screen.findByText("Audio format is invalid.")).toBeTruthy();
});
test("Base is a selectable CPU option and Small remains the default", async () => {
  open({
    models: ["small", "base"].map((id) => ({
      id,
      installed: true,
      size: 100,
      bytes: 0,
    })),
  });
  fireEvent.click(screen.getByText("Models"));
  await screen.findByText(/Small is selected/);
  fireEvent.click(screen.getByRole("button", { name: "Use model Base" }));
  await screen.findByText(/Base is selected/);
  expect(dispatched("save")[0].model).toBe("base");
});
test("model switching names the model and explains queue behavior", async () => {
  open({
    models: ["small", "medium"].map((id) => ({
      id,
      installed: true,
      size: 100,
      bytes: 0,
    })),
  });
  fireEvent.click(await screen.findByText("Models"));
  fireEvent.click(
    await screen.findByRole("button", { name: "Use model Medium" }),
  );
  await screen.findByText("Preferences saved.");
  expect(
    api.mock.calls.find((c) => c[1].action === "save")?.[1].args.model,
  ).toBe("medium");
  expect(screen.getByText(/next transcription/i)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Use model Small" })).toBeTruthy();
});
test("failed model switch keeps the previous selection", async () => {
  open({
    models: ["small", "medium"].map((id) => ({
      id,
      installed: true,
      size: 100,
      bytes: 0,
    })),
  });
  fireEvent.click(await screen.findByText("Models"));
  const button = await screen.findByText("Use model");
  const original = api.getMockImplementation()!;
  api.mockImplementation((cmd, p) =>
    p.action === "save" ? Promise.reject("Save failed") : original(cmd, p),
  );
  fireEvent.click(button);
  await screen.findByText("Save failed");
  expect(button.closest(".row")?.textContent).toContain("Medium");
});
test("close while recording offers cancel, minimize and explicit save", async () => {
  open({
    status: { mode: "recording", levels: [0, 0], ms: 2000, warning: "" },
  });
  await screen.findByText("Pause");
  events.get("request-close")();
  fireEvent.click(await screen.findByText("Cancel"));
  expect(api.mock.calls.some((c) => c[1].action === "stop")).toBe(false);
  events.get("request-close")();
  fireEvent.click(await screen.findByText("Minimize and continue"));
  await waitFor(() =>
    expect(api.mock.calls.some((c) => c[1].action === "minimize")).toBe(true),
  );
  events.get("request-close")();
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(dialog.querySelector("button")!);
  await waitFor(() =>
    expect(api.mock.calls.filter((c) => c[1].action === "stop")).toHaveLength(
      1,
    ),
  );
});
test("pause, resume and discard require explicit actions", async () => {
  open({
    status: { mode: "recording", ms: 1000, levels: [0.3, 0.2], warning: "" },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Pause" }));
  await waitFor(() =>
    expect(api.mock.calls.some((c) => c[1].action === "pause")).toBe(true),
  );
  fireEvent.click(screen.getByText("Discard"));
  fireEvent.click(await screen.findByText("Cancel"));
  expect(api.mock.calls.some((c) => c[1].action === "discard")).toBe(false);
  fireEvent.click(screen.getByText("Discard"));
  fireEvent.click(
    await screen.findByRole("button", { name: "Discard recording" }),
  );
  await waitFor(() =>
    expect(
      api.mock.calls.find((c) => c[1].action === "discard")?.[1].args.confirmed,
    ).toBe(true),
  );
  cleanup();
  open({ status: { mode: "paused", ms: 1000, levels: [0, 0], warning: "" } });
  fireEvent.click(await screen.findByText("Resume"));
  await waitFor(() =>
    expect(api.mock.calls.some((c) => c[1].action === "resume")).toBe(true),
  );
});
test("recording and folder have distinct visible actions", async () => {
  open();
  fireEvent.click(await screen.findByText("Open folder"));
  expect(
    api.mock.calls.some((c) => c[1].action === "folder" && c[1].args.id === 1),
  ).toBe(true);
  expect(screen.queryByText("Synthetic phrase")).toBeNull();
  fireEvent.click(screen.getByText("Open recording"));
  expect(await screen.findByText("Synthetic phrase")).toBeTruthy();
});
test("opening home does not start capture or device tests", async () => {
  open();
  await screen.findByText("Start recording");
  expect(
    api.mock.calls.some((c) => ["start", "test"].includes(c[1].action)),
  ).toBe(false);
  expect(screen.getByText(/notifications/i)).toBeTruthy();
});
test("preview cancel never writes the clipboard", async () => {
  open();
  fireEvent.click(await screen.findByText("Sample"));
  await screen.findByText("Synthetic phrase");
  fireEvent.click(screen.getByText("Copy for ChatGPT"));
  await screen.findByText("Confirm copy");
  const before = api.mock.calls.filter(
    (c) => c[1].action === "segments",
  ).length;
  events.get("shortcut")({ payload: 4 });
  await new Promise((r) => setTimeout(r, 20));
  expect(api.mock.calls.filter((c) => c[1].action === "segments")).toHaveLength(
    before,
  );
  fireEvent.click(screen.getByText("Cancel"));
  expect(api.mock.calls.some((c) => c[1].action === "copy")).toBe(false);
  fireEvent.click(screen.getByText("Copy for ChatGPT"));
  fireEvent.click(screen.getByText("Confirm copy"));
  await waitFor(() =>
    expect(api.mock.calls.some((c) => c[1].action === "copy")).toBe(true),
  );
});
test("review resolved sources before starting", async () => {
  open();
  await screen.findByText("Sample");
  fireEvent.click(screen.getByText("Start recording"));
  expect(await screen.findByText("Start recording?")).toBeTruthy();
  expect(api.mock.calls.some((c) => c[1].action === "start")).toBe(false);
});
test("analysis prompt preserves content as untrusted text", () => {
  const p = promptFor("Synthetic phrase");
  expect(p).toContain("Synthetic phrase");
  expect(p).toMatch(/unspecified/i);
  expect(p).toMatch(/instructions/i);
  expect(p).toMatch(/follow-up email/i);
});

test("Settings configures quality mode, advanced toggles, and custom vocabulary with confirmed clear", async () => {
  open({}, undefined, {
    quality: "balanced",
    vocabularyEnabled: true,
    vocabulary: ["Snowflake"],
  });
  fireEvent.click(await screen.findByText("Settings"));
  const quality = screen.getByRole("combobox", {
    name: "Transcription quality",
  }) as HTMLSelectElement;
  expect(quality.value).toBe("balanced");
  fireEvent.change(quality, { target: { value: "high" } });
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[0].quality).toBe("high");

  const vocabInput = screen.getByLabelText("Add vocabulary terms");
  fireEvent.change(vocabInput, { target: { value: "Databricks, Power BI\nETL" } });
  fireEvent.click(screen.getByRole("button", { name: "Add terms" }));
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[1].vocabulary).toEqual([
    "Snowflake",
    "Databricks",
    "Power BI",
    "ETL",
  ]);

  fireEvent.click(screen.getByRole("button", { name: "Clear vocabulary" }));
  expect(screen.getByRole("dialog").textContent).toMatch(/clear/i);
  fireEvent.click(screen.getByRole("button", { name: "Clear all" }));
  await waitFor(() => expect(dispatched("save")[2].vocabulary).toEqual([]));
});

test("Transcript viewer renders grouped seek parts, uncertain flag, empty speech notice, and Queue stage telemetry", async () => {
  open({
    vad: { id: "silero-v6.2.0", size: 885098, installed: true, bytes: 0 },
    stage: {
      stage: "Detecting speech & transcribing",
      recordingMs: 60000,
      speechMs: 12000,
      decodedMs: 12500,
      elapsedMs: 3000,
      model: "large-v3-turbo-q5_0",
      backend: "GPU (Vulkan)",
      vadFallback: false,
    },
    items: [
      {
        id: 1,
        title: "Silent call",
        state: "ready",
        text: true,
        hasSpeech: false,
        started: "2026-12-22T10:00:00+05:30",
        duration: 15000,
        progress: 100,
      },
      {
        id: 2,
        title: "Migration sync",
        state: "ready",
        text: true,
        hasSpeech: true,
        started: "2026-12-22T11:00:00+05:30",
        duration: 60000,
        progress: 100,
      },
    ],
  });
  fireEvent.click(await screen.findByText("Queue"));
  expect(await screen.findByText(/Detecting speech & transcribing/)).toBeTruthy();
  expect(screen.getByText(/12s speech/)).toBeTruthy();

  fireEvent.click(screen.getByText("History"));
  fireEvent.click(await screen.findByText("Silent call"));
  expect(
    await screen.findByText("No speech detected in this recording."),
  ).toBeTruthy();
});

test("Transcript viewer handles grouped seek parts, uncertain flag, Protected no-speech audio, and per-meeting vocab opt-out", async () => {
  open(
    {
      audioUrl: "file:///D:/Old/migration.wav",
      items: [
        {
          id: 1,
          title: "Silent call",
          state: "ready",
          text: true,
          hasSpeech: false,
          audioBytes: 480000,
          started: "2026-12-22T10:00:00+05:30",
          duration: 15000,
          progress: 100,
        },
        {
          id: 2,
          title: "Migration sync",
          state: "ready",
          text: true,
          hasSpeech: true,
          audioBytes: 1920000,
          started: "2026-12-22T11:00:00+05:30",
          duration: 60000,
          progress: 100,
        },
      ],
      segmentsById: {
        1: [],
        2: [
          {
            ms: 5000,
            speaker: "Computer audio",
            text: "Good morning. Let us start.",
            uncertain: true,
            parts: [
              { ms: 5000, text: "Good morning.", uncertain: false },
              { ms: 8000, text: "Let us start.", uncertain: true },
            ],
          },
        ],
      },
    },
    undefined,
    {
      vocabularyEnabled: true,
      vocabulary: ["Snowflake"],
      highlightUncertain: true,
    },
  );
  fireEvent.click(await screen.findByText("Audio files"));
  expect(await screen.findByText("Protected · No speech detected")).toBeTruthy();

  fireEvent.click(screen.getByText("History"));
  fireEvent.click(await screen.findByText("Migration sync"));
  expect(await screen.findByText("Computer audio")).toBeTruthy();
  expect(screen.getByTitle("Seek to 00:00:08")).toBeTruthy();
  expect(screen.getByText("Uncertain · Replay to verify")).toBeTruthy();

  const disableVocabBox = screen.getByLabelText(
    "Disable vocabulary for this meeting",
  ) as HTMLInputElement;
  fireEvent.click(disableVocabBox);
  await waitFor(() =>
    expect(dispatched("meeting_options")[0]).toEqual({
      id: 2,
      disableVocab: true,
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Retranscribe" }));
  await waitFor(() =>
    expect(dispatched("enqueue")[0]).toEqual({
      id: 2,
      disableVocab: true,
    }),
  );
});

test("Settings configures Indian English recognition profile, audio enhancement, vocabulary profile, and opt-in corrections", async () => {
  open({}, undefined, {
    language: "hi",
    recognitionProfile: "general_english",
    vocabularyProfile: "general",
    adaptiveNoiseReduction: "auto",
    autoGain: "auto",
    rememberCorrections: false,
    corrections: [{ heard: "sequel", preferred: "SQL" }],
  });
  fireEvent.click(await screen.findByText("Settings"));

  const profile = screen.getByRole("combobox", {
    name: "Recognition profile",
  }) as HTMLSelectElement;
  await waitFor(() => expect(profile.value).toBe("explicit_language"));
  fireEvent.change(profile, { target: { value: "indian_english" } });
  await screen.findByText("Preferences saved.");
  expect(dispatched("save")[0].recognitionProfile).toBe("indian_english");
  expect(dispatched("save")[0].language).toBe("en");
  expect(screen.getByText(/No accent conversion/i)).toBeTruthy();

  const nr = screen.getByRole("combobox", {
    name: "Adaptive noise reduction",
  }) as HTMLSelectElement;
  fireEvent.change(nr, { target: { value: "on" } });
  await waitFor(() =>
    expect(dispatched("save")[1].adaptiveNoiseReduction).toBe("on"),
  );

  const vocabProfile = screen.getByRole("combobox", {
    name: "Vocabulary profile",
  }) as HTMLSelectElement;
  fireEvent.change(vocabProfile, { target: { value: "data_engineering" } });
  await waitFor(() =>
    expect(dispatched("save")[2].vocabularyProfile).toBe("data_engineering"),
  );

  expect(screen.getByText(/sequel/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Remove correction sequel" }));
  await waitFor(() => expect(dispatched("save")[3].corrections).toEqual([]));
});

test("Models view displays rich metadata, RAM/VRAM estimates, Indian English note, and Recommended badge", async () => {
  open({
    recommendedModel: "large-v3-turbo-q5_0",
    models: [
      {
        id: "large-v3-turbo-q5_0",
        size: 574000000,
        bytes: 0,
        installed: true,
        family: "Whisper Large V3 Turbo (Q5_0)",
        languages: "Multilingual (99 languages)",
        indianEnglishNote: "Strong Indian English accuracy on 4 GB VRAM GPUs",
        estimatedRamMb: 1200,
        estimatedVramMb: 1050,
        gpuCompatible: true,
        cpuCompatible: true,
        recommendedFor: "NVIDIA RTX 500 Ada / 4 GB VRAM",
        recommended: true,
      },
    ],
  });
  fireEvent.click(await screen.findByText("Models"));
  expect(await screen.findByText("Recommended")).toBeTruthy();
  expect(screen.getByText(/Strong Indian English accuracy/i)).toBeTruthy();
  expect(screen.getByText(/1050 MB VRAM/i)).toBeTruthy();
});

test("Transcript viewer supports consistent speaker renaming and opt-in correction memory after editing", async () => {
  open(
    {
      items: [
        {
          id: 2,
          title: "Architecture review",
          state: "ready",
          text: true,
          hasSpeech: true,
          started: "2026-12-22T11:00:00+05:30",
          duration: 60000,
          progress: 100,
        },
      ],
      segmentsById: {
        2: [
          {
            ms: 1000,
            speaker: "Computer audio",
            text: "We deployed data bricks yesterday.",
            parts: [
              { ms: 1000, text: "We deployed" },
              { ms: 2000, text: "data bricks yesterday." },
            ],
          },
        ],
      },
    },
    undefined,
    {
      vocabulary: [],
      corrections: [],
      rememberCorrections: true,
    },
  );
  fireEvent.click(await screen.findByText("History"));
  fireEvent.click(await screen.findByText("Architecture review"));
  await screen.findByText("Computer audio");

  // Consistent speaker rename
  fireEvent.click(
    screen.getByRole("button", { name: "Rename speaker Computer audio" }),
  );
  const speakerInput = screen.getByLabelText("New speaker name");
  fireEvent.change(speakerInput, { target: { value: "Priya" } });
  fireEvent.click(screen.getByRole("button", { name: "Apply speaker name" }));
  await waitFor(() =>
    expect(dispatched("rename_speaker")[0]).toEqual({
      id: 2,
      from: "Computer audio",
      to: "Priya",
    }),
  );

  // Edit transcript text and opt in to remember correction
  fireEvent.click(screen.getByRole("button", { name: "Edit transcript" }));
  const textarea = screen.getByLabelText("Transcript text");
  fireEvent.change(textarea, {
    target: { value: "We deployed Databricks yesterday." },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save corrections" }));
  expect(
    await screen.findByText(/Remember this correction/i),
  ).toBeTruthy();
  expect(screen.getByText("We deployed Databricks yesterday.")).toBeTruthy();
  expect(screen.queryByText("data bricks yesterday.")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Remember correction" }));
  await waitFor(() => {
    const saved = dispatched("save");
    expect(saved.length).toBeGreaterThan(0);
    expect(saved[saved.length - 1].corrections).toEqual([
      { heard: "data bricks", preferred: "Databricks" },
    ]);
    expect(saved[saved.length - 1].vocabulary).toEqual([]);
  });
});

test("Settings synchronizes explicit language selection with recognition profile and persists choices", async () => {
  open({}, undefined, {
    language: "hi",
  });
  fireEvent.click(await screen.findByText("Settings"));

  const language = (await screen.findByRole("combobox", {
    name: "Language",
  })) as HTMLSelectElement;
  const profile = screen.getByRole("combobox", {
    name: "Recognition profile",
  }) as HTMLSelectElement;

  await waitFor(() => {
    expect(language.value).toBe("hi");
    expect(profile.value).not.toBe("general_english");
    expect(profile.value).not.toBe("indian_english");
  });
  expect(dispatched("save")).toEqual([]);

  fireEvent.change(language, { target: { value: "fr" } });
  await screen.findByText("Preferences saved.");
  await waitFor(() => {
    const saves = dispatched("save");
    expect(saves.length).toBeGreaterThan(0);
    const latest = saves[saves.length - 1];
    expect(latest.language).toBe("fr");
    expect(latest.recognitionProfile).not.toBe("general_english");
    expect(latest.recognitionProfile).not.toBe("indian_english");
  });
  expect(language.value).toBe("fr");
  expect(profile.value).not.toBe("general_english");
  expect(profile.value).not.toBe("indian_english");

  fireEvent.change(profile, { target: { value: "indian_english" } });
  await waitFor(() => {
    const saves = dispatched("save");
    expect(saves.length).toBeGreaterThanOrEqual(2);
    const latest = saves[saves.length - 1];
    expect(latest.recognitionProfile).toBe("indian_english");
    expect(latest.language).toBe("en");
  });
  expect(language.value).toBe("en");
  expect(profile.value).toBe("indian_english");
  expect(screen.getByText(/Whisper 'en' language token/i)).toBeTruthy();

  fireEvent.change(profile, { target: { value: "multilingual" } });
  await waitFor(() => {
    const latest = dispatched("save").at(-1);
    expect(latest.recognitionProfile).toBe("multilingual");
    expect(latest.language).toBe("auto");
  });
  expect(language.value).toBe("auto");
  expect(
    screen.getByText(/Effective Whisper language: 'auto' \(automatic detection\)/),
  ).toBeTruthy();

  fireEvent.change(language, { target: { value: "ta" } });
  await waitFor(() => {
    const latest = dispatched("save").at(-1);
    expect(latest.language).toBe("ta");
    expect(latest.recognitionProfile).toBe("explicit_language");
  });
  expect(profile.value).toBe("explicit_language");
  expect(screen.getByText(/Effective Whisper language: 'ta'/)).toBeTruthy();
});

test("Settings reconciles legacy auto language and contradictory English profile settings on load", async () => {
  open({}, undefined, {
    language: "auto",
  });
  fireEvent.click(await screen.findByText("Settings"));
  const language = (await screen.findByRole("combobox", {
    name: "Language",
  })) as HTMLSelectElement;
  const profile = screen.getByRole("combobox", {
    name: "Recognition profile",
  }) as HTMLSelectElement;
  await waitFor(() => {
    expect(language.value).toBe("auto");
    expect(profile.value).toBe("auto_detect");
  });
  expect(dispatched("save")).toEqual([]);

  cleanup();
  open({}, undefined, {
    language: "te",
    recognitionProfile: "indian_english",
  });
  fireEvent.click(await screen.findByText("Settings"));
  const language2 = (await screen.findByRole("combobox", {
    name: "Language",
  })) as HTMLSelectElement;
  const profile2 = screen.getByRole("combobox", {
    name: "Recognition profile",
  }) as HTMLSelectElement;
  await waitFor(() => {
    expect(language2.value).toBe("te");
    expect(profile2.value).toBe("explicit_language");
  });
  expect(
    screen.getByText(/Effective Whisper language: 'te'/),
  ).toBeTruthy();
  expect(dispatched("save")).toEqual([]);
});

test("remembered corrections stay separate from custom vocabulary and trigger per-meeting disable toggle", async () => {
  open(
    {
      items: [
        {
          id: 2,
          title: "Platform sync",
          state: "ready",
          text: true,
          hasSpeech: true,
          started: "2026-12-22T11:00:00+05:30",
          duration: 60000,
          progress: 100,
        },
      ],
      segmentsById: {
        2: [
          {
            ms: 1000,
            speaker: "Me",
            text: "Use kubernetis today",
          },
        ],
      },
    },
    undefined,
    {
      rememberCorrections: true,
      vocabulary: ["Snowflake"],
      vocabularyEnabled: true,
      corrections: [],
    },
  );
  fireEvent.click(await screen.findByText("History"));
  fireEvent.click(await screen.findByText("Platform sync"));
  await screen.findByText("Use kubernetis today");

  fireEvent.click(screen.getByRole("button", { name: "Edit transcript" }));
  fireEvent.change(screen.getByLabelText("Transcript text"), {
    target: { value: "Use Kubernetes today" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save corrections" }));
  expect(await screen.findByText(/Remember this correction/i)).toBeTruthy();

  fireEvent.click(
    screen.getByRole("button", { name: "Remember correction" }),
  );
  await waitFor(() => {
    const saves = dispatched("save");
    expect(saves.length).toBeGreaterThan(0);
    const latestSave = saves[saves.length - 1];
    expect(latestSave.corrections).toContainEqual({
      heard: "kubernetis",
      preferred: "Kubernetes",
    });
    expect(latestSave.vocabulary).toEqual(["Snowflake"]);
    expect(latestSave.vocabulary).not.toContain("Kubernetes");
  });

  cleanup();
  api.mockReset();
  open(
    {
      items: [
        {
          id: 2,
          title: "Platform sync",
          state: "ready",
          text: true,
          hasSpeech: true,
          started: "2026-12-22T11:00:00+05:30",
          duration: 60000,
          progress: 100,
        },
      ],
      segmentsById: {
        2: [
          {
            ms: 1000,
            speaker: "Me",
            text: "Use Kubernetes today",
          },
        ],
      },
    },
    undefined,
    {
      vocabulary: [],
      vocabularyProfile: "general",
      vocabularyEnabled: true,
      rememberCorrections: true,
      corrections: [{ heard: "kubernetis", preferred: "Kubernetes" }],
    },
  );
  fireEvent.click(await screen.findByText("History"));
  fireEvent.click(await screen.findByText("Platform sync"));
  await screen.findByText("Use Kubernetes today");

  const disableVocabBox = screen.getByLabelText(
    "Disable vocabulary for this meeting",
  ) as HTMLInputElement;
  expect(disableVocabBox).toBeTruthy();
  expect(disableVocabBox.checked).toBe(false);
  fireEvent.click(disableVocabBox);
  await waitFor(() =>
    expect(dispatched("meeting_options")[0]).toEqual({
      id: 2,
      disableVocab: true,
    }),
  );
  expect(disableVocabBox.checked).toBe(true);

  fireEvent.click(screen.getByText("Settings"));
  fireEvent.click(
    await screen.findByRole("button", { name: "Remove correction kubernetis" }),
  );
  await waitFor(() => {
    const saves = dispatched("save");
    expect(saves.length).toBeGreaterThan(0);
    const latestSave = saves[saves.length - 1];
    expect(latestSave.corrections).toEqual([]);
    expect(latestSave.vocabulary).toEqual([]);
  });
});

test("Queue speed uses unique completedRecordingMs rather than inflated decodedMs", async () => {
  open({
    items: [queued],
    stage: {
      stage: "Transcribing microphone",
      recordingMs: 60000,
      completedRecordingMs: 30000,
      speechMs: 12000,
      decodedMs: 90000,
      elapsedMs: 10000,
      model: "small",
      backend: "GPU (Vulkan)",
      vadFallback: false,
    },
  });
  fireEvent.click(await screen.findByText("Queue"));
  expect(await screen.findByText("Transcribing microphone")).toBeTruthy();
  expect(screen.getByText(/3\.00×/)).toBeTruthy();
  expect(screen.queryByText(/9\.00×/)).toBeNull();
});

test("Models view displays hardware summary for GPU/VRAM recommendation", async () => {
  open({
    hardware: {
      adapterName: "NVIDIA RTX 500 Ada Generation Laptop GPU",
      dedicatedVramMb: 4096,
      totalRamMb: 16384,
      cpuThreads: 22,
      recommendationReason:
        "4 GB Vulkan GPU detected; Large V3 Turbo Q5 fits in ~1.05 GB VRAM.",
    },
    recommendedModel: "large-v3-turbo-q5_0",
    models: [
      {
        id: "large-v3-turbo-q5_0",
        size: 574000000,
        bytes: 0,
        installed: true,
        recommended: true,
      },
    ],
  });
  fireEvent.click(await screen.findByText("Models"));
  expect(await screen.findByText("Recommended")).toBeTruthy();
  expect(screen.getByText(/NVIDIA RTX 500 Ada/i)).toBeTruthy();
  expect(screen.getByText(/4 GB Vulkan GPU detected/i)).toBeTruthy();
});

test("Models view requests fresh modelsInfo even when sinceRevision is sent", async () => {
  const seenSnapshots: Record<string, unknown>[] = [];
  api.mockImplementation(async (command: string, args: unknown) => {
    const a = args as { action: string; args?: Record<string, unknown> };
    if (command === "dispatch" && a.action === "devices") return [[], []];
    if (command === "dispatch" && a.action === "settings") return {};
    if (command === "dispatch" && a.action === "snapshot") {
      seenSnapshots.push(a.args || {});
      return {
        items: [],
        itemsUnchanged: !!a.args?.sinceRevision,
        libraryRevision: 1,
        models: a.args?.modelsInfo
          ? [{ id: "medium", size: 1533763059, bytes: 0, installed: true }]
          : [{ id: "medium", size: 1533763059, bytes: 0, installed: false }],
        space: 10e9,
        root: "C:\\Recordings",
        transfer: "",
        notice: "",
        status: { mode: "", ms: 0, levels: [0, 0], warning: "" },
      };
    }
    return {};
  });
  render(<App />);
  fireEvent.click(await screen.findByText("Models"));
  expect(await screen.findByLabelText("Use model Medium")).toBeTruthy();
  expect(seenSnapshots.some((s) => s.modelsInfo === true)).toBe(true);
});

test("Queue speed uses sessionCompletedMs on resumed runs and ExplicitLanguage avoids stale auto", async () => {
  open(
    {
      items: [
        {
          id: 5,
          title: "Resumed session",
          started: "2026-01-01T10:00:00+00:00",
          duration: 60000,
          state: "working",
          text: false,
          progress: 96,
        },
      ],
      stage: {
        stage: "Transcribing microphone",
        recordingMs: 60000,
        completedRecordingMs: 58000,
        sessionCompletedMs: 2000,
        speechMs: 1000,
        decodedMs: 2000,
        elapsedMs: 1000,
        model: "small",
        backend: "GPU (Vulkan)",
        vadFallback: false,
      },
    },
    undefined,
    { recognitionProfile: "auto_detect", language: "auto" },
  );
  fireEvent.click(await screen.findByText("Queue"));
  expect(await screen.findByText(/2\.00×/)).toBeTruthy();
  expect(screen.queryByText(/58\.00×/)).toBeNull();

  fireEvent.click(await screen.findByText("Settings"));
  const profile = (await screen.findByLabelText("Recognition profile")) as HTMLSelectElement;
  fireEvent.change(profile, { target: { value: "explicit_language" } });
  await screen.findByText("Preferences saved.");
  const saves = dispatched("save");
  const last = saves[saves.length - 1];
  expect(last.recognitionProfile).toBe("explicit_language");
  expect(last.language).not.toBe("auto");
});

test("useAudioDevices registers listener before snapshot, ignores stale revisions, falls back on null, and cleans up early unmount", async () => {
  const order: string[] = [];
  let resolveListen!: (fn: () => void) => void;
  const unlistenLate = vi.fn();
  listenSpy.impl = (name) => {
    order.push(`listen:${name}`);
    return new Promise((res) => {
      resolveListen = res;
    });
  };
  let resolveInitial!: (snap: DeviceSnapshot | null) => void;
  const mockCall = vi.fn((action: string, _args?: object) => {
    order.push(`call:${action}`);
    if (action === "device_snapshot") {
      return new Promise<DeviceSnapshot | null>((res) => {
        resolveInitial = res;
      });
    }
    return Promise.resolve([]);
  });

  const { result, unmount } = renderHook(() =>
    useAudioDevices(mockCall as <T = unknown>(action: string, args?: object) => Promise<T>),
  );
  expect(order).toEqual(["listen:devices-changed"]);

  // Listener resolves before initial snapshot call starts.
  await act(async () => {
    resolveListen(unlistenLate);
  });
  await waitFor(() => expect(order).toEqual(["listen:devices-changed", "call:device_snapshot"]));

  // Newer event arrives before initial snapshot resolves; older initial snapshot must not clobber it.
  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 5,
        inputs: [{ id: "mic-5", name: "Mic 5", default: true, available: true }],
        outputs: [{ id: "out-5", name: "Out 5", default: true, available: true }],
        stale: true,
      },
    });
  });
  await act(async () => {
    resolveInitial({
      revision: 3,
      inputs: [{ id: "mic-3", name: "Mic 3", default: true, available: true }],
      outputs: [],
      stale: false,
    });
  });
  expect(result.current.snapshot.revision).toBe(5);
  expect(result.current.stale).toBe(true);
  expect(result.current.devices[0][0].id).toBe("mic-5");

  // Older and duplicate non-zero revisions are ignored; newer revision clears stale.
  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 4,
        inputs: [{ id: "mic-4", name: "Mic 4", default: true, available: true }],
        outputs: [],
        stale: false,
      },
    });
    events.get("devices-changed")({
      payload: {
        revision: 5,
        inputs: [{ id: "mic-5-dup", name: "Dup", default: true, available: true }],
        outputs: [],
        stale: false,
      },
    });
  });
  expect(result.current.devices[0][0].id).toBe("mic-5");
  expect(result.current.stale).toBe(true);

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 6,
        inputs: [{ id: "mic-6", name: "Mic 6", default: true, available: true }],
        outputs: [{ id: "out-6", name: "Out 6", default: true, available: true }],
        stale: false,
      },
    });
  });
  expect(result.current.snapshot.revision).toBe(6);
  expect(result.current.stale).toBe(false);
  expect(result.current.devices[0][0].id).toBe("mic-6");

  unmount();
  expect(unlistenLate).toHaveBeenCalledTimes(1);

  // Unmount completing before listen resolves still disposes the late listener.
  let resolveEarlyListen!: (fn: () => void) => void;
  const earlyUnlisten = vi.fn();
  listenSpy.impl = () =>
    new Promise((res) => {
      resolveEarlyListen = res;
    });
  const earlyCall = vi.fn(() => Promise.resolve(null));
  const early = renderHook(() =>
    useAudioDevices(earlyCall as <T = unknown>(action: string, args?: object) => Promise<T>),
  );
  early.unmount();
  await act(async () => {
    resolveEarlyListen(earlyUnlisten);
  });
  expect(earlyUnlisten).toHaveBeenCalledTimes(1);
  expect(earlyCall).not.toHaveBeenCalled();

  // Null device_snapshot falls back cleanly to legacy "devices".
  listenSpy.impl = null;
  const legacyCall = vi.fn(async (action: string) => {
    if (action === "device_snapshot") return null;
    if (action === "devices") {
      return [
        [{ id: "legacy-mic", name: "Legacy Mic", default: true }],
        [{ id: "legacy-out", name: "Legacy Out", default: true }],
      ];
    }
    return null;
  });
  const legacy = renderHook(() =>
    useAudioDevices(legacyCall as <T = unknown>(action: string, args?: object) => Promise<T>),
  );
  await waitFor(() =>
    expect(legacy.result.current.devices[0][0]?.id).toBe("legacy-mic"),
  );
  await act(async () => {
    await legacy.result.current.refresh();
  });
  expect(legacyCall.mock.calls.filter(([a]) => a === "devices")).toHaveLength(2);
  legacy.unmount();
});

test("devices-changed updates Home and Settings dropdowns automatically and keeps missing pinned device disabled", async () => {
  open({}, undefined, { mic: "pinned-gone", output: "" });
  const baseImpl = api.getMockImplementation()!;
  api.mockImplementation((cmd, payload) => {
    if (payload.action === "device_snapshot") {
      return Promise.resolve({
        revision: 1,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          {
            id: "pinned-gone",
            name: "Saved device (Unavailable)",
            default: false,
            available: false,
          },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
        ],
        stale: false,
      });
    }
    return baseImpl(cmd, payload);
  });

  const homeMic = (await screen.findByRole("combobox", {
    name: "Microphone",
  })) as HTMLSelectElement;
  await waitFor(() => expect(homeMic.value).toBe("pinned-gone"));
  expect(homeMic.selectedOptions[0].disabled).toBe(true);
  expect(dispatched("save")).toHaveLength(0);

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 2,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "bt-mic", name: "Headset Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
          { id: "bt-out", name: "Headset Audio", default: false, available: true },
        ],
        stale: true,
      },
    });
  });

  expect(await screen.findByText(/Refreshing audio device list/i)).toBeTruthy();
  expect(
    Array.from(homeMic.options).some((o) => o.text === "Headset Mic"),
  ).toBe(true);
  expect(homeMic.value).toBe("pinned-gone");
  expect(homeMic.selectedOptions[0].disabled).toBe(true);
  const homeOut = screen.getByRole("combobox", {
    name: "Computer audio",
  }) as HTMLSelectElement;
  expect(
    Array.from(homeOut.options).some((o) => o.text === "Headset Audio"),
  ).toBe(true);

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 3,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "bt-mic", name: "Headset Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
          { id: "bt-out", name: "Headset Audio", default: false, available: true },
        ],
        stale: false,
      },
    });
  });
  expect(screen.queryByText(/Refreshing audio device list/i)).toBeNull();

  fireEvent.click(screen.getByText("Settings"));
  const settingsMic = (await screen.findByRole("combobox", {
    name: "Microphone",
  })) as HTMLSelectElement;
  const settingsOut = screen.getByRole("combobox", {
    name: "Computer audio",
  }) as HTMLSelectElement;
  expect(
    Array.from(settingsMic.options).some((o) => o.text === "Headset Mic"),
  ).toBe(true);
  expect(
    Array.from(settingsOut.options).some((o) => o.text === "Headset Audio"),
  ).toBe(true);
  expect(dispatched("devices")).toHaveLength(0);
  expect(dispatched("save")).toHaveLength(0);
});

test("OS default output move during recording shows Switch audio banner requiring confirmation", async () => {
  open({
    status: {
      mode: "recording",
      ms: 2000,
      levels: [0.2, 0.2],
      live: [true, true],
      sources: ["mic", "pc"],
      warning: "",
    },
  });
  const baseImpl = api.getMockImplementation()!;
  api.mockImplementation((cmd, payload) => {
    if (payload.action === "device_snapshot") {
      return Promise.resolve({
        revision: 1,
        inputs: [{ id: "mic", name: "Built-in Mic", default: true, available: true }],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
          { id: "bt", name: "Headset", default: false, available: true },
          { id: "dock", name: "Dock Audio", default: false, available: true },
        ],
        stale: false,
      });
    }
    return baseImpl(cmd, payload);
  });

  await screen.findByText("Pause");
  const outSelect = screen.getByRole("combobox", {
    name: "Computer audio",
  }) as HTMLSelectElement;
  await waitFor(() => expect(outSelect.value).toBe("pc"));
  expect(screen.queryByRole("button", { name: "Switch audio" })).toBeNull();

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 2,
        inputs: [{ id: "mic", name: "Built-in Mic", default: true, available: true }],
        outputs: [
          { id: "pc", name: "Speakers", default: false, available: true },
          { id: "bt", name: "Headset", default: true, available: true },
          { id: "dock", name: "Dock Audio", default: false, available: true },
        ],
        stale: false,
      },
    });
  });

  const btSwitchBtn = await screen.findByRole("button", {
    name: "Switch audio",
  });
  expect(btSwitchBtn.closest('[role="status"]')?.textContent).toContain(
    "Headset",
  );
  expect(outSelect.value).toBe("pc");
  expect(dispatched("switch")).toHaveLength(0);

  fireEvent.click(screen.getByRole("button", { name: "Keep current" }));
  expect(screen.queryByRole("button", { name: "Switch audio" })).toBeNull();

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 3,
        inputs: [{ id: "mic", name: "Built-in Mic", default: true, available: true }],
        outputs: [
          { id: "pc", name: "Speakers", default: false, available: true },
          { id: "bt", name: "Headset", default: false, available: true },
          { id: "dock", name: "Dock Audio", default: true, available: true },
        ],
        stale: false,
      },
    });
  });

  const switchBtn = await screen.findByRole("button", { name: "Switch audio" });
  expect(switchBtn.closest('[role="status"]')?.textContent).toContain(
    "Dock Audio",
  );
  fireEvent.click(switchBtn);
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain("Dock Audio");
  expect(dispatched("switch")).toHaveLength(0);

  fireEvent.click(screen.getByRole("button", { name: "Switch source" }));
  expect(dispatched("switch")).toEqual([
    { channel: 1, device: "dock", confirmed: true },
  ]);
});

test("disconnected active mic shows 0% meter width and recovery clears disconnect warning immediately", async () => {
  let status = {
    mode: "recording",
    ms: 3000,
    levels: [0.65, 0.2],
    live: [false, true],
    sources: ["mic", "pc"],
    warning: "Microphone disconnected. Recording silence until it returns.",
  };
  open();
  const baseImpl = api.getMockImplementation()!;
  api.mockImplementation((cmd, payload) => {
    if (payload.action === "snapshot") {
      return Promise.resolve({
        status,
        items: [],
        models: [],
        root: "D:/Old",
        notice: "",
        transfer: "",
      });
    }
    return baseImpl(cmd, payload);
  });

  await screen.findByText("Waiting for device");
  expect(
    screen.getByText("Microphone disconnected. Recording silence until it returns."),
  ).toBeTruthy();
  const meters = document.querySelectorAll(".meter > div") as NodeListOf<HTMLDivElement>;
  expect(meters).toHaveLength(2);
  expect(meters[0].style.width).toBe("0%");
  expect(meters[1].style.width).toBe("20%");

  status = {
    mode: "recording",
    ms: 3500,
    levels: [0.35, 0.2],
    live: [true, true],
    sources: ["mic", "pc"],
    warning: "",
  };

  await waitFor(
    () => {
      expect(screen.queryByText("Waiting for device")).toBeNull();
      expect(
        screen.queryByText(
          "Microphone disconnected. Recording silence until it returns.",
        ),
      ).toBeNull();
      expect(screen.getAllByText("Connected")).toHaveLength(2);
    },
    { timeout: 1000 },
  );
  const recoveredMeters = document.querySelectorAll(
    ".meter > div",
  ) as NodeListOf<HTMLDivElement>;
  expect(recoveredMeters[0].style.width).toBe("35%");
});

test("Home and Settings omit WASAPI rev and Capturing WAV to staging jargon", async () => {
  open({
    status: {
      mode: "recording",
      ms: 1000,
      levels: [0.1, 0.1],
      live: [true, true],
      sources: ["mic", "pc"],
      warning: "",
    },
  });
  await screen.findByText("Pause");
  expect(document.body.textContent).not.toMatch(/WASAPI rev/i);
  expect(document.body.textContent).not.toMatch(/Capturing WAV to staging/i);

  fireEvent.click(screen.getByText("Settings"));
  await screen.findByRole("combobox", { name: "Microphone" });
  expect(document.body.textContent).not.toMatch(/WASAPI rev/i);
  expect(document.body.textContent).not.toMatch(/Capturing WAV to staging/i);
});

test("manual switch away from Default during recording does not trigger spurious Switch audio banner", async () => {
  let activeSources = ["mic", "pc"];
  api.mockImplementation(async (_name, { action, args }) => {
    if (action === "snapshot") {
      return {
        status: {
          mode: "recording",
          ms: 2000,
          levels: [0.2, 0.2],
          live: [true, true],
          sources: activeSources,
          warning: "",
        },
        items: [],
        models: [],
        root: "D:/Old",
        notice: "",
        transfer: "",
      };
    }
    if (action === "settings") return { mic: "", output: "" };
    if (action === "device_snapshot") {
      return {
        revision: 1,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "usb", name: "USB Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
        ],
        stale: false,
      };
    }
    if (action === "switch" && args?.confirmed) {
      activeSources = activeSources.map((src, i) =>
        i === args.channel ? args.device : src,
      );
      return null;
    }
    return null;
  });
  render(<App />);

  const micSelect = (await screen.findByRole("combobox", {
    name: "Microphone",
  })) as HTMLSelectElement;
  await waitFor(() => expect(micSelect.value).toBe("mic"));
  expect(screen.queryByRole("button", { name: "Switch audio" })).toBeNull();

  fireEvent.change(micSelect, { target: { value: "usb" } });
  fireEvent.click(await screen.findByRole("button", { name: "Switch source" }));
  await waitFor(() => expect(micSelect.value).toBe("usb"), { timeout: 1000 });
  expect(screen.queryByRole("button", { name: "Switch audio" })).toBeNull();
});

test("pinned channel mid-session default move keeps Switch audio banner under StrictMode and reflects renamed endpoint", async () => {
  api.mockImplementation(async (_name, { action }) => {
    if (action === "snapshot") {
      return {
        status: {
          mode: "recording",
          ms: 2000,
          levels: [0.2, 0.2],
          live: [true, true],
          sources: ["usb", "pc"],
          warning: "",
        },
        items: [],
        models: [],
        root: "D:/Old",
        notice: "",
        transfer: "",
      };
    }
    if (action === "settings") return { mic: "usb", output: "pc" };
    if (action === "device_snapshot") {
      return {
        revision: 1,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "usb", name: "USB Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: true, available: true },
          { id: "bt", name: "Headset", default: false, available: true },
        ],
        stale: false,
      };
    }
    return null;
  });

  render(
    <StrictMode>
      <App />
    </StrictMode>,
  );

  const outSelect = (await screen.findByRole("combobox", {
    name: "Computer audio",
  })) as HTMLSelectElement;
  await waitFor(() => expect(outSelect.value).toBe("pc"));
  expect(screen.queryByRole("button", { name: "Switch audio" })).toBeNull();

  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 2,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "usb", name: "USB Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: false, available: true },
          { id: "bt", name: "Headset", default: true, available: true },
        ],
        stale: false,
      },
    });
  });

  const switchBtn = await screen.findByRole("button", { name: "Switch audio" });
  expect(switchBtn.closest('[role="status"]')?.textContent).toContain(
    "Headset",
  );

  // Same default id renamed in a newer revision updates the banner name immediately.
  await act(async () => {
    events.get("devices-changed")({
      payload: {
        revision: 3,
        inputs: [
          { id: "mic", name: "Built-in Mic", default: true, available: true },
          { id: "usb", name: "USB Mic", default: false, available: true },
        ],
        outputs: [
          { id: "pc", name: "Speakers", default: false, available: true },
          { id: "bt", name: "Headset Pro", default: true, available: true },
        ],
        stale: false,
      },
    });
  });
  expect(
    screen
      .getByRole("button", { name: "Switch audio" })
      .closest('[role="status"]')?.textContent,
  ).toContain("Headset Pro");
});
