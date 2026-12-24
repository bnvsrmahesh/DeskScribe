import { useEffect, useState } from "react";
import { Check, RotateCcw, AlertTriangle, RefreshCw } from "lucide-react";
import {
  type BatchMoveResult,
  type MovePreviewPlan,
  type OrgHistoryEntry,
  type OrgSuggestionItem,
  type ProjectSummary,
  type QuarantineEntry,
  fieldClear,
  fieldSet,
} from "../types/organization";

type DispatchFn = <T = unknown>(action: string, args?: Record<string, unknown>) => Promise<T>;

export function NeedsReviewView({
  call,
  onSelectMeeting,
  onNotice,
}: {
  call: DispatchFn;
  onSelectMeeting: (id: number) => void;
  onNotice: (msg: string) => void;
}) {
  const [items, setItems] = useState<OrgSuggestionItem[]>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [history, setHistory] = useState<OrgHistoryEntry[]>([]);
  const [quarantine, setQuarantine] = useState<QuarantineEntry[]>([]);
  const [selectedProj, setSelectedProj] = useState<Record<number, string>>({});
  const [loadErrors, setLoadErrors] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);

  async function refresh() {
    setBusy(true);
    try {
      const [suggRes, projsRes, histRes, quarRes] = await Promise.allSettled([
        call<OrgSuggestionItem[]>("org_suggestions_list", {}),
        call<ProjectSummary[]>("projects_list", { includeArchived: false }),
        call<OrgHistoryEntry[]>("org_history", { limit: 25 }),
        call<QuarantineEntry[]>("org_quarantine_list", {}),
      ]);

      const errs: string[] = [];
      if (suggRes.status === "fulfilled") {
        setItems(Array.isArray(suggRes.value) ? suggRes.value : []);
      } else {
        errs.push(`Suggestions: ${String(suggRes.reason)}`);
      }
      if (projsRes.status === "fulfilled") {
        setProjects(Array.isArray(projsRes.value) ? projsRes.value : []);
      } else {
        errs.push(`Projects: ${String(projsRes.reason)}`);
      }
      if (histRes.status === "fulfilled") {
        setHistory(Array.isArray(histRes.value) ? histRes.value : []);
      } else {
        errs.push(`History: ${String(histRes.reason)}`);
      }
      if (quarRes.status === "fulfilled") {
        setQuarantine(Array.isArray(quarRes.value) ? quarRes.value : []);
      } else {
        errs.push(`Recovery: ${String(quarRes.reason)}`);
      }
      setLoadErrors(errs);
      if (errs.length > 0) {
        onNotice(errs.join(" | "));
      }
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  async function applyAssignment(item: OrgSuggestionItem, projectIdStr: string) {
    setBusy(true);
    try {
      const patch = projectIdStr ? fieldSet(Number(projectIdStr)) : fieldClear<number>();
      const plan = await call<MovePreviewPlan>("org_preview", {
        requests: [
          {
            meetingId: item.meetingId,
            projectId: patch,
            expectedRevision: item.org?.placementRevision,
          },
        ],
      });
      const res = await call<BatchMoveResult>("org_apply", {
        handleId: plan.handleId,
        selectedIds: [item.meetingId],
        confirmedCrossDrive: false,
      });
      const outcome = res?.outcomes?.[0];
      await refresh();
      if (outcome && outcome.status !== "applied") {
        onNotice(outcome.error || `Organization status: ${outcome.status}`);
      } else {
        onNotice("Organization change applied.");
      }
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function toggleLearningExample(meetingId: number, enabled: boolean) {
    setBusy(true);
    try {
      await call("set_confirmed_example", { id: meetingId, enabled });
      await refresh();
      onNotice(enabled ? "Added to local learning examples." : "Removed from local learning examples.");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleUndo(historyId: number) {
    setBusy(true);
    try {
      await call("org_undo", { historyId });
      await refresh();
      onNotice("Organization change undone.");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div style={{ display: "grid", gap: 16 }} data-testid="needs-review-view">
      {loadErrors.length > 0 ? (
        <section className="card" role="alert" style={{ borderColor: "#dc2626" }}>
          <strong>Partial load error</strong>
          <ul style={{ margin: "6px 0 0", paddingLeft: 18 }}>
            {loadErrors.map((e, i) => (
              <li key={i} style={{ fontSize: 13 }}>
                {e}
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      <section className="card">
        <div className="row" style={{ justifyContent: "space-between", alignItems: "center" }}>
          <div>
            <h2 style={{ margin: 0 }}>Needs Review</h2>
            <p className="muted" style={{ margin: "4px 0 0" }}>
              Confirm or override suggested project assignments before moving folders.
            </p>
          </div>
          <button type="button" className="ghost" disabled={busy} onClick={() => void refresh()}>
            <RefreshCw size={15} /> Refresh
          </button>
        </div>

        {items.length === 0 ? (
          <p className="muted" style={{ marginTop: 14 }}>
            Nothing waiting for review right now.
          </p>
        ) : (
          <div className="list" style={{ marginTop: 14 }}>
            {items.map((m) => {
              const id = m.meetingId;
              const defaultChoice =
                m.suggestedProjectId != null
                  ? String(m.suggestedProjectId)
                  : m.currentProjectId != null
                    ? String(m.currentProjectId)
                    : "";
              const val = selectedProj[id] ?? defaultChoice;
              const confPct = Math.round((m.confidence ?? 0) * 100);
              return (
                <div
                  key={id}
                  className="item-row"
                  style={{ justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}
                >
                  <div style={{ cursor: "pointer", flex: 1 }} onClick={() => onSelectMeeting(id)}>
                    <div className="row" style={{ gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                      <strong>{m.title || "Untitled meeting"}</strong>
                      {m.suggestedProjectName ? (
                        <span className="pill">
                          Suggested: {m.suggestedProjectName} ({confPct}%)
                        </span>
                      ) : null}
                      {m.competingProjectName ? (
                        <span className="pill" style={{ background: "#fef3c7", color: "#92400e" }}>
                          Competing: {m.competingProjectName}
                        </span>
                      ) : null}
                    </div>
                    <div className="muted" style={{ fontSize: 12, marginTop: 2 }}>
                      {m.createdAt}
                      {m.currentProjectName ? ` · Current: ${m.currentProjectName}` : " · Current: Unfiled"}
                      {m.reasonCodes && m.reasonCodes.length > 0
                        ? ` · Evidence: ${m.reasonCodes.join(", ")}`
                        : ""}
                    </div>
                  </div>
                  <div className="row" style={{ gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                    <label className="row" style={{ gap: 4, fontSize: 12 }} title="Use this meeting as an opt-in historical learning example">
                      <input
                        type="checkbox"
                        checked={Boolean(m.confirmedExample)}
                        disabled={busy || m.currentProjectId == null}
                        onChange={(e) => void toggleLearningExample(id, e.target.checked)}
                      />
                      Learn
                    </label>
                    <select
                      aria-label={`Project for meeting ${id}`}
                      value={val}
                      onChange={(e) =>
                        setSelectedProj((prev) => ({ ...prev, [id]: e.target.value }))
                      }
                    >
                      <option value="">Unfiled (Clear)</option>
                      {projects.map((p) => (
                        <option key={p.project.id} value={String(p.project.id)}>
                          {p.project.name}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="primary"
                      disabled={busy}
                      onClick={() => void applyAssignment(m, val)}
                    >
                      <Check size={14} /> Apply
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {quarantine.length > 0 ? (
        <section className="card">
          <h3 style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <AlertTriangle size={16} /> Pending Recovery / Quarantined Moves ({quarantine.length})
          </h3>
          <div className="list">
            {quarantine.map((q) => (
              <div
                key={q.operationId}
                className="item-row"
                style={{ justifyContent: "space-between", alignItems: "center", gap: 8 }}
              >
                <div style={{ fontSize: 13 }}>
                  <strong>Meeting #{q.meetingId}</strong> ({q.phase})
                  <div className="muted" style={{ fontSize: 12 }}>
                    {q.oldRelativePath} → {q.newRelativePath}
                  </div>
                </div>
                {q.phase === "quarantined" ? (
                  <div className="row" style={{ gap: 6 }}>
                    <button
                      type="button"
                      className="ghost"
                      disabled={busy}
                      onClick={() =>
                        void call("org_quarantine_resolve", {
                          id: q.meetingId,
                          action: "keep_original",
                        })
                          .then(refresh)
                          .catch((e) => onNotice(String(e)))
                      }
                    >
                      Keep Original
                    </button>
                    <button
                      type="button"
                      className="primary"
                      disabled={busy}
                      onClick={() =>
                        void call("org_quarantine_resolve", {
                          id: q.meetingId,
                          action: "finish_move",
                        })
                          .then(refresh)
                          .catch((e) => onNotice(String(e)))
                      }
                    >
                      Finish Move
                    </button>
                  </div>
                ) : null}
              </div>
            ))}
          </div>
        </section>
      ) : null}

      <section className="card">
        <h3>Recent Organization History</h3>
        {history.length === 0 ? (
          <p className="muted">No organization changes recorded yet.</p>
        ) : (
          <div className="list">
            {history.slice(0, 10).map((h) => (
              <div
                key={h.id}
                className="item-row"
                style={{ justifyContent: "space-between", alignItems: "center" }}
              >
                <div style={{ fontSize: 13 }}>
                  <strong>Meeting #{h.meetingId}</strong> · {h.action} ({h.confirmedBy})
                  <div className="muted" style={{ fontSize: 12 }}>
                    {h.createdAt}
                    {h.undoneAt ? ` · Undone ${h.undoneAt}` : ""}
                  </div>
                </div>
                {!h.undoneAt ? (
                  <button
                    type="button"
                    className="ghost"
                    disabled={busy}
                    onClick={() => void handleUndo(h.id)}
                  >
                    <RotateCcw size={14} /> Undo
                  </button>
                ) : null}
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
