import { describe, expect, it, vi } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { ProjectsView } from "./ProjectsView";
import { NeedsReviewView } from "./NeedsReviewView";
import { EmbeddingModelsSection } from "./EmbeddingModelsSection";

describe("DeskScribe v0.4.0 Organization UI", () => {
  it("renders ProjectsView, opens new project modal, and saves a project", async () => {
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
    fireEvent.click(screen.getByTestId("new-project-btn"));
    fireEvent.change(screen.getByPlaceholderText("e.g. Phoenix Payments"), {
      target: { value: "Atlas Core" },
    });
    fireEvent.click(screen.getByText("Save Project"));

    await waitFor(() => {
      expect(call).toHaveBeenCalledWith(
        "project_save",
        expect.objectContaining({ name: "Atlas Core" })
      );
    });
  });

  it("renders NeedsReviewView with suggestions, quarantine, and history undo", async () => {
    const call = vi.fn(async (action: string) => {
      if (action === "org_suggestions_list") {
        return [{ id: 10, title: "Weekly Sync", started: "2026-12-24", projectId: 1, projectName: "Phoenix Payments" }];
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
        return [
          {
            id: 99,
            meetingId: 10,
            action: "apply",
            confirmedBy: "user",
            prevMeta: null,
            nextMeta: null,
            createdAt: "2026-12-24T12:00:00Z",
            undoneAt: null,
          },
        ];
      }
      if (action === "org_quarantine_list") {
        return [];
      }
      return {};
    });

    render(
      <NeedsReviewView
        call={call as <T = unknown>(a: string, args?: Record<string, unknown>) => Promise<T>}
        onSelectMeeting={vi.fn()}
        onNotice={vi.fn()}
      />
    );

    expect(await screen.findByText("Weekly Sync")).toBeTruthy();
    fireEvent.click(screen.getByText("Undo"));
    await waitFor(() => {
      expect(call).toHaveBeenCalledWith("org_undo", { historyId: 99 });
    });
  });

  it("disables opt-in auto-file in EmbeddingModelsSection when no semantic model is installed", async () => {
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
              installed: false,
              recommended: true,
            },
          ],
          recommendedModel: "multilingual-e5-small",
          autoFileEligible: true,
          ortAvailable: true,
          downloading: "",
          reindex: { running: false, projectsIndexed: 0, meetingsIndexed: 0, cancelled: false, error: null },
        };
      }
      return {};
    });

    render(
      <EmbeddingModelsSection
        call={call as <T = unknown>(a: string, args?: Record<string, unknown>) => Promise<T>}
        semanticEnabled={true}
        autoFileEnabled={false}
        selectedModel="multilingual-e5-small"
        onChangeSetting={vi.fn()}
        onNotice={vi.fn()}
      />
    );

    expect(await screen.findByText("Multilingual E5 Small")).toBeTruthy();
    const autoCheckbox = screen.getByLabelText(/Opt-in Automatic Filing/i) as HTMLInputElement;
    expect(autoCheckbox.disabled).toBe(true);
  });
});
