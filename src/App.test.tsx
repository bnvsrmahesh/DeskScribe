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
function open(overrides: Record<string, unknown> = {}, chosenRoot?: string) {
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
        [{ id: "mic", name: "Mic", default: true }],
        [{ id: "pc", name: "Output", default: true }],
      ];
    if (action === "settings") return {};
    if (action === "segments")
      return [{ ms: 0, speaker: "Me", text: "Synthetic phrase" }];
    return null;
  });
  render(<App />);
}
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
