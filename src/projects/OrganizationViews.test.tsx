import { describe, expect, it, vi } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { ProjectsView } from "./ProjectsView";
import { NeedsReviewView } from "./NeedsReviewView";
import { EmbeddingModelsSection } from "./EmbeddingModelsSection";

describe("DeskScribe v0.4.0 Organization UI (Real Rust JSON Contracts)", () => {
  it("renders ProjectsView, keeps historical rows unchecked by default, disables ineligible rows, and uses fieldKeep for absent projectId", async () => {
    const call = vi.fn(async (action: string) => {
      if (action === "projects_list") {
        return [
          {
            project: {
              id: 1,
              name: "Phoenix Payments",
              normalizedName: "phoenix payments",
              folderKey: "Phoenix Payments",
              code: "PHXP",
              client: "Meridian Bank",
              description: "UPI settlement",
              color: "#2563eb",
              archivedAt: null,
              defaultAudience: "Internal",
              revision: 1,
              createdAt: "2026-12-24T00:00:00Z",
              updatedAt: "2026-12-24T00:00:00Z",
              terms: [],
            },
            meetingCount: 4,
            lastMeetingAt: "2026-12-24T10:00:00Z",
          },
        ];
      }
      if (action === "org_historical_preview") {
        // Exact Rust HistoricalPreviewItem serialized fields
        return [
          {
            meetingId: 101,
            selected: false,
            currentFolder: "2026-12-20_09-00",
            proposedFolder: "Phoenix Payments/2026-12/2026-12-20_09-00_Design-Review",
            root: "C:\\Recordings",
            projectId: 1,
            projectName: "Phoenix Payments",
            title: "Phoenix Architecture",
            meetingType: "Design Review",
            audience: "External",
            topic: null,
            eligible: true,
            skipReason: null,
            placementRevision: 2,
          },
          {
            meetingId: 102,
            selected: false,
            currentFolder: "2026-12-21_10-00",
            proposedFolder: "Unfiled/2026-12/2026-12-21_10-00_General",
            root: "C:\\Recordings",
            projectId: null,
            projectName: null,
            title: "General Catchup",
            meetingType: "General",
            audience: "Internal",
            topic: null,
            eligible: true,
            skipReason: null,
            placementRevision: 1,
          },
          {
            meetingId: 103,
            selected: false,
            currentFolder: "2026-12-22_11-00",
            proposedFolder: "Unfiled/2026-12/2026-12-22_11-00_General",
            root: "C:\\Recordings",
            projectId: null,
            projectName: null,
            title: "Active Recording",
            meetingType: "General",
            audience: "Internal",
            topic: null,
            eligible: false,
            skipReason: "Meeting is currently recording or transcribing",
            placementRevision: 1,
          },
        ];
      }
      if (action === "org_preview") {
        return {
          handleId: "plan-h1",
          expiresAtUtc: 9999999999,
          items: [
            {
              meetingId: 102,
              expectedRevision: 1,
              root: "C:\\Recordings",
              targetRoot: "C:\\Recordings",
              oldRelativePath: "2026-12-21_10-00",
              newRelativePath: "Unfiled/2026-12/2026-12-21_10-00_General",
              oldLayoutVersion: 0,
              projectId: null,
              assignmentSource: "none",
              title: "General Catchup",
              meetingType: "General",
              audience: "Internal",
              topic: null,
              crossDrive: false,
              blockedReason: null,
            },
          ],
        };
      }
      if (action === "org_apply") {
        return {
          outcomes: [
            {
              meetingId: 102,
              status: "applied",
              historyId: 55,
              error: null,
              newFolder: "Unfiled/2026-12/2026-12-21_10-00_General",
              needsOriginalRemovalConfirm: false,
            },
          ],
        };
      }
      return {};
    });
    const onNotice = vi.fn();

    render(
      <ProjectsView
        call={call as <T = unknown>(a: string, args?: Record<string, unknown>) => Promise<T>}
        onSelectMeeting={vi.fn()}
        onNotice={onNotice}
      />
    );

    expect(await screen.findByText("Phoenix Payments")).toBeTruthy();
    fireEvent.click(screen.getByText(/Organize Existing/i));

    expect(await screen.findByText("Phoenix Architecture")).toBeTruthy();
    expect(screen.getByText(/Meeting is currently recording or transcribing/i)).toBeTruthy();

    const checkboxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
    // Checkbox 0 is "Show archived", checkboxes 1..3 are the 3 historical preview items
    const histBoxes = checkboxes.slice(1);
    expect(histBoxes.length).toBe(3);
    // All historical items start UNCHECKED
    expect(histBoxes.every((cb) => !cb.checked)).toBe(true);
    // Ineligible item is disabled
    expect(histBoxes[2].disabled).toBe(true);

    // Apply button disabled when nothing selected
    const applyBtn = screen.getByText("Apply Selected Moves") as HTMLButtonElement;
    expect(applyBtn.disabled).toBe(true);

    // Select only meeting 102 (which has projectId: null) -> must send fieldKeep(), NOT fieldClear()!
    fireEvent.click(histBoxes[1]);
    expect(applyBtn.disabled).toBe(false);
    fireEvent.click(applyBtn);

    await waitFor(() => {
      expect(call).toHaveBeenCalledWith(
        "org_preview",
        expect.objectContaining({
          requests: [
            expect.objectContaining({
              meetingId: 102,
              projectId: { action: "keep" },
              expectedRevision: 1,
            }),
          ],
        })
      );
      expect(call).toHaveBeenCalledWith("org_apply", {
        handleId: "plan-h1",
        selectedIds: [102],
        confirmedCrossDrive: false,
        batch: true,
      });
    });
  });

  it("renders NeedsReviewView with explicit Rust OrgSuggestionItem payload and survives partial panel failure", async () => {
    const call = vi.fn(async (action: string) => {
      if (action === "org_suggestions_list") {
        // Exact Rust OrgSuggestionItem serialized fields
        return [
          {
            meetingId: 10,
            title: "Weekly Sync",
            createdAt: "2026-12-24T09:00:00Z",
            folder: "Unfiled/2026-12/2026-12-24_09-00",
            currentProjectId: null,
            currentProjectName: null,
            suggestedProjectId: 1,
            suggestedProjectName: "Phoenix Payments",
            competingProjectId: 2,
            competingProjectName: "Atlas Core",
            suggestedType: "Design Review",
            suggestedTitle: "Phoenix vs Atlas Sync",
            suggestedAudience: "External",
            confidence: 0.72,
            state: "needs_review",
            conflictDetected: true,
            reasonCodes: ["competing_projects", "alias:PHXP"],
            evidence: [],
            candidates: [],
            confirmedExample: false,
            org: {
              meetingId: 10,
              primaryProjectId: null,
              primaryProjectName: null,
              meetingType: "General",
              audience: "Internal",
              topic: null,
              organizationState: "needs_review",
              assignmentSource: "none",
              projectLocked: false,
              titleLocked: false,
              typeLocked: false,
              audienceLocked: false,
              placementRevision: 3,
              layoutVersion: 0,
            },
          },
        ];
      }
      if (action === "projects_list") {
        return [
          {
            project: {
              id: 1,
              name: "Phoenix Payments",
              normalizedName: "phoenix payments",
              folderKey: "Phoenix Payments",
              code: "PHXP",
              client: "",
              description: "",
              color: "#2563eb",
              archivedAt: null,
              defaultAudience: "Internal",
              revision: 1,
              createdAt: "2026-12-24T00:00:00Z",
              updatedAt: "2026-12-24T00:00:00Z",
              terms: [],
            },
            meetingCount: 1,
            lastMeetingAt: null,
          },
        ];
      }
      if (action === "org_history") {
        throw new Error("Simulated history error");
      }
      if (action === "org_quarantine_list") {
        return [];
      }
      return {};
    });
    const onNotice = vi.fn();

    render(
      <NeedsReviewView
        call={call as <T = unknown>(a: string, args?: Record<string, unknown>) => Promise<T>}
        onSelectMeeting={vi.fn()}
        onNotice={onNotice}
      />
    );

    // Suggestions still render even though org_history rejected!
    expect(await screen.findByText("Weekly Sync")).toBeTruthy();
    expect(screen.getByText(/Suggested: Phoenix Payments \(72%\)/i)).toBeTruthy();
    expect(screen.getByText(/Competing: Atlas Core/i)).toBeTruthy();
    expect(screen.getByText(/competing_projects/i)).toBeTruthy();
    // Partial failure alert is visibly displayed
    expect(screen.getByText(/Partial load error/i)).toBeTruthy();
    expect(screen.getByText(/Simulated history error/i)).toBeTruthy();
  });

  it("renders local import for gated models, per-model auto-file eligibility, and reset learning in EmbeddingModelsSection", async () => {
    const call = vi.fn(async (action: string) => {
      if (action === "embedding_models_list") {
        return {
          models: [
            {
              id: "multilingual-e5-small",
              name: "Multilingual E5 Small",
              repoId: "intfloat/multilingual-e5-small",
              dimensions: 384,
              license: "MIT",
              gated: false,
              downloadBytes: 487352505,
              estRamMb: 650,
              languages: "100 languages",
              useCase: "Multilingual CPU",
              installed: true,
              recommended: true,
              autoFileEligible: false,
            },
            {
              id: "embeddinggemma-300m",
              name: "EmbeddingGemma 300M",
              repoId: "google/embeddinggemma-300m",
              dimensions: 768,
              license: "Gemma Terms",
              gated: true,
              downloadBytes: 310000000,
              estRamMb: 900,
              languages: "Multilingual",
              useCase: "Local import",
              installed: false,
              recommended: false,
              autoFileEligible: false,
            },
          ],
          recommendedModel: "multilingual-e5-small",
          autoFileEligible: false,
          ortAvailable: true,
          downloading: "",
          reindex: { running: false, projectsIndexed: 0, meetingsIndexed: 0, cancelled: false, error: null },
        };
      }
      if (action === "reset_learning") {
        return { cleared: 3 };
      }
      return {};
    });
    const onNotice = vi.fn();

    render(
      <EmbeddingModelsSection
        call={call as <T = unknown>(a: string, args?: Record<string, unknown>) => Promise<T>}
        semanticEnabled={true}
        autoFileEnabled={false}
        selectedModel="multilingual-e5-small"
        onChangeSetting={vi.fn()}
        onNotice={onNotice}
      />
    );

    expect(await screen.findByText("Multilingual E5 Small")).toBeTruthy();
    const autoCheckbox = screen.getByLabelText(/Opt-in Automatic Filing/i) as HTMLInputElement;
    expect(autoCheckbox.disabled).toBe(true);
    expect(screen.getByText(/Import Local Folder/i)).toBeTruthy();

    fireEvent.click(screen.getByText(/Reset Learning Examples/i));
    await waitFor(() => {
      expect(call).toHaveBeenCalledWith("reset_learning", { confirmed: true });
    });
  });
});
