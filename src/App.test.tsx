import {
  render,
  screen,
  fireEvent,
  cleanup,
  waitFor,
} from "@testing-library/react";
import { test, expect, vi, afterEach } from "vitest";
import App, { promptFor } from "./App";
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
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: unknown) => {
    events.set(name, cb);
    return () => {};
  },
}));
afterEach(() => {
  cleanup();
  api.mockReset();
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
  api.mockImplementation(async (_name, { action }) => {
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
    if (action === "segments")
      return [{ ms: 0, speaker: "Me", text: "Synthetic phrase" }];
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
