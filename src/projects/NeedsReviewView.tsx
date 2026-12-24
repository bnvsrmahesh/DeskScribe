import { useEffect, useState } from "react";
import { Check, RotateCcw, AlertTriangle, RefreshCw } from "lucide-react";
import {
  type MovePreviewPlan,
  type OrgHistoryEntry,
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
  const [items, setItems] = useState<Array<Record<string, unknown>>>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [history, setHistory] = useState<OrgHistoryEntry[]>([]);
  const [quarantine, setQuarantine] = useState<QuarantineEntry[]>([]);
  const [selectedProj, setSelectedProj] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);

  async function refresh() {
    setBusy(true);
    try {
      const [sugg, projs, hist, quar] = await Promise.all([
        call<Array<Record<string, unknown>>>("org_suggestions_list", {}),
        call<ProjectSummary[]>("projects_list", { includeArchived: false }),
        call<OrgHistoryEntry[]>("org_history", { limit: 25 }),
        call<QuarantineEntry[]>("org_quarantine_list", {}),
      ]);
      setItems(Array.isArray(sugg) ? sugg : []);
      setProjects(Array.isArray(projs) ? projs : []);
      setHistory(Array.isArray(hist) ? hist : []);
      setQuarantine(Array.isArray(quar) ? quar : []);
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  async function applyAssignment(meetingId: number, projectIdStr: string) {
    setBusy(true);
    try {
      const patch = projectIdStr ? fieldSet(Number(projectIdStr)) : fieldClear<number>();
      const plan = await call<MovePreviewPlan>("org_preview", {
        requests: [{ meetingId, projectId: patch }],
      });
      await call("org_apply", {
        handleId: plan.handleId,
        selectedIds: [meetingId],
        confirmedCrossDrive: false,
      });
      await refresh();
      onNotice("Organization change applied.");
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
              const id = Number(m.id);
              const val = selectedProj[id] ?? (m.projectId ? String(m.projectId) : "");
              return (
                <div
                  key={id}
                  className="item-row"
                  style={{ justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}
                >
                  <div style={{ cursor: "pointer", flex: 1 }} onClick={() => onSelectMeeting(id)}>
                    <strong>{String(m.title || "Untitled meeting")}</strong>
                    <div className="muted" style={{ fontSize: 12 }}>
                      {String(m.started || "")}
                      {m.projectName ? ` · Current: ${String(m.projectName)}` : " · Unfiled"}
                    </div>
                  </div>
                  <div className="row" style={{ gap: 8, alignItems: "center" }}>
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
                      onClick={() => void applyAssignment(id, val)}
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
