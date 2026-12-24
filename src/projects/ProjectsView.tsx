import { useEffect, useState } from "react";
import {
  Archive,
  FolderOpen,
  Plus,
  RotateCcw,
  Trash2,
  ArrowLeft,
  Wand2,
  Pencil,
} from "lucide-react";
import {
  type BatchMoveResult,
  type HistoricalPreviewItem,
  type MovePreviewPlan,
  type ProjectInput,
  type ProjectRecord,
  type ProjectRemovePreview,
  type ProjectSummary,
  type ProjectTermInput,
  type TermKind,
  fieldKeep,
  fieldSet,
} from "../types/organization";

type DispatchFn = <T = unknown>(action: string, args?: Record<string, unknown>) => Promise<T>;

const COLORS = ["#2563eb", "#0f766e", "#7c3aed", "#d97706", "#dc2626", "#059669"];

function splitTerms(raw: string, kind: TermKind): ProjectTermInput[] {
  return raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((value) => ({ kind, value }));
}

function joinTerms(proj: ProjectRecord | null, kind: TermKind): string {
  if (!proj) return "";
  return proj.terms
    .filter((t) => t.kind === kind)
    .map((t) => t.value)
    .join(", ");
}

export function ProjectsView({
  call,
  onSelectMeeting,
  onNotice,
}: {
  call: DispatchFn;
  onSelectMeeting: (id: number) => void;
  onNotice: (msg: string) => void;
}) {
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [includeArchived, setIncludeArchived] = useState(false);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [detailMeetings, setDetailMeetings] = useState<Array<Record<string, unknown>>>([]);
  const [editing, setEditing] = useState<ProjectRecord | "new" | null>(null);
  const [removing, setRemoving] = useState<ProjectRemovePreview | null>(null);
  const [reassignTarget, setReassignTarget] = useState<string>("");
  const [historicalOpen, setHistoricalOpen] = useState(false);
  const [historicalItems, setHistoricalItems] = useState<HistoricalPreviewItem[]>([]);
  const [historicalSelected, setHistoricalSelected] = useState<Record<number, boolean>>({});
  const [busy, setBusy] = useState(false);

  // Form state for ProjectModal
  const [name, setName] = useState("");
  const [code, setCode] = useState("");
  const [client, setClient] = useState("");
  const [description, setDescription] = useState("");
  const [color, setColor] = useState(COLORS[0]);
  const [defaultAudience, setDefaultAudience] = useState("Internal");
  const [aliases, setAliases] = useState("");
  const [tickets, setTickets] = useState("");
  const [vocab, setVocab] = useState("");
  const [people, setPeople] = useState("");
  const [exclusions, setExclusions] = useState("");

  async function refresh() {
    try {
      const list = await call<ProjectSummary[]>("projects_list", { includeArchived });
      setProjects(Array.isArray(list) ? list : []);
    } catch (err) {
      onNotice(String(err));
    }
  }

  useEffect(() => {
    void refresh();
  }, [includeArchived]);

  useEffect(() => {
    if (selectedId == null) {
      setDetailMeetings([]);
      return;
    }
    void call<Array<Record<string, unknown>>>("meetings_filtered", {
      projectId: selectedId,
    })
      .then((rows) => setDetailMeetings(Array.isArray(rows) ? rows : []))
      .catch((err) => onNotice(String(err)));
  }, [selectedId]);

  function openModal(proj: ProjectRecord | "new") {
    setEditing(proj);
    if (proj === "new") {
      setName("");
      setCode("");
      setClient("");
      setDescription("");
      setColor(COLORS[0]);
      setDefaultAudience("Internal");
      setAliases("");
      setTickets("");
      setVocab("");
      setPeople("");
      setExclusions("");
    } else {
      setName(proj.name);
      setCode(proj.code);
      setClient(proj.client);
      setDescription(proj.description);
      setColor(proj.color || COLORS[0]);
      setDefaultAudience(proj.defaultAudience || "Internal");
      setAliases(joinTerms(proj, "alias"));
      setTickets(joinTerms(proj, "ticket_prefix"));
      setVocab(joinTerms(proj, "vocabulary"));
      setPeople(joinTerms(proj, "person"));
      setExclusions(joinTerms(proj, "exclusion"));
    }
  }

  async function handleSaveProject() {
    if (!name.trim()) {
      onNotice("Enter a project name.");
      return;
    }
    setBusy(true);
    try {
      const payload: ProjectInput = {
        id: editing && editing !== "new" ? editing.id : null,
        name: name.trim(),
        code: code.trim(),
        client: client.trim(),
        description: description.trim(),
        color,
        defaultAudience,
        terms: [
          ...splitTerms(aliases, "alias"),
          ...splitTerms(tickets, "ticket_prefix"),
          ...splitTerms(vocab, "vocabulary"),
          ...splitTerms(people, "person"),
          ...splitTerms(exclusions, "exclusion"),
        ],
      };
      await call("project_save", payload as unknown as Record<string, unknown>);
      setEditing(null);
      await refresh();
      onNotice("Project saved.");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleOpenHistorical() {
    setBusy(true);
    try {
      const items = await call<HistoricalPreviewItem[]>("org_historical_preview", {});
      const list = Array.isArray(items) ? items : [];
      setHistoricalItems(list);
      // Historical items MUST start unchecked by default so nothing moves without explicit user selection.
      const sel: Record<number, boolean> = {};
      for (const item of list) {
        if (item.eligible && item.selected) {
          sel[item.meetingId] = true;
        }
      }
      setHistoricalSelected(sel);
      setHistoricalOpen(true);
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleApplyHistorical() {
    const chosen = historicalItems.filter(
      (i) => historicalSelected[i.meetingId] && i.eligible
    );
    if (chosen.length === 0) {
      onNotice("Select at least one eligible meeting to organize.");
      return;
    }
    setBusy(true);
    try {
      const requests = chosen.map((item) => ({
        meetingId: item.meetingId,
        projectId:
          item.projectId != null
            ? fieldSet(item.projectId)
            : fieldKeep<number>(),
        title: item.title,
        meetingType: item.meetingType || "General",
        audience: item.audience || "Internal",
        expectedRevision: item.placementRevision,
      }));
      const plan = await call<MovePreviewPlan>("org_preview", { requests });
      const ids = plan.items.filter((i) => !i.blockedReason).map((i) => i.meetingId);
      if (ids.length === 0) {
        onNotice("No selected meetings were eligible to move.");
        return;
      }
      const res = await call<BatchMoveResult>("org_apply", {
        handleId: plan.handleId,
        selectedIds: ids,
        confirmedCrossDrive: false,
        batch: true,
      });
      const outcomes = Array.isArray(res?.outcomes) ? res.outcomes : [];
      const applied = outcomes.filter((o) => o.status === "applied").length;
      const skipped = outcomes.filter((o) => o.status === "skipped").length;
      const failed = outcomes.filter((o) => o.status === "failed").length;
      setHistoricalOpen(false);
      await refresh();
      if (failed > 0 || skipped > 0) {
        onNotice(`Organized ${applied} meeting(s); ${skipped} skipped, ${failed} failed.`);
      } else {
        onNotice(`Organized ${applied} meeting${applied === 1 ? "" : "s"}.`);
      }
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  const activeSummary = projects.find((p) => p.project.id === selectedId) ?? null;

  if (activeSummary) {
    const proj = activeSummary.project;
    return (
      <section className="card" data-testid="project-detail-view">
        <div className="row" style={{ justifyContent: "space-between", alignItems: "center" }}>
          <button type="button" className="ghost" onClick={() => setSelectedId(null)}>
            <ArrowLeft size={16} /> Back to Projects
          </button>
          <div className="row" style={{ gap: 8 }}>
            <button
              type="button"
              className="ghost"
              onClick={() => void call("project_folders", { id: proj.id, open: true }).catch((e) => onNotice(String(e)))}
            >
              <FolderOpen size={15} /> Open folder
            </button>
            <button type="button" className="ghost" onClick={() => openModal(proj)}>
              <Pencil size={15} /> Edit
            </button>
          </div>
        </div>
        <h2 style={{ display: "flex", alignItems: "center", gap: 8, marginTop: 12 }}>
          <span
            style={{
              width: 12,
              height: 12,
              borderRadius: 999,
              background: proj.color || COLORS[0],
              display: "inline-block",
            }}
          />
          {proj.name}
          {proj.code ? <span className="pill">{proj.code}</span> : null}
          {proj.archivedAt ? <span className="pill">Archived</span> : null}
        </h2>
        {proj.client || proj.description ? (
          <p className="muted">
            {proj.client ? `${proj.client} · ` : ""}
            {proj.description}
          </p>
        ) : null}
        <h3 style={{ marginTop: 16 }}>Meetings ({detailMeetings.length})</h3>
        {detailMeetings.length === 0 ? (
          <p className="muted">No meetings assigned to this project yet.</p>
        ) : (
          <div className="list">
            {detailMeetings.map((m) => (
              <div
                key={Number(m.id)}
                className="item-row"
                style={{ justifyContent: "space-between", cursor: "pointer" }}
                onClick={() => onSelectMeeting(Number(m.id))}
              >
                <div>
                  <strong>{String(m.title || "Untitled meeting")}</strong>
                  <div className="muted" style={{ fontSize: 12 }}>
                    {String(m.started || "")} · {String(m.state || "")}
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}
      </section>
    );
  }

  return (
    <section className="card" data-testid="projects-view">
      <div className="row" style={{ justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
        <div>
          <h2 style={{ margin: 0 }}>Projects</h2>
          <p className="muted" style={{ margin: "4px 0 0" }}>
            Organize local transcripts and recordings by project with deterministic rules and offline semantic matching.
          </p>
        </div>
        <div className="row" style={{ gap: 8 }}>
          <label className="row" style={{ gap: 6, fontSize: 13 }}>
            <input
              type="checkbox"
              checked={includeArchived}
              onChange={(e) => setIncludeArchived(e.target.checked)}
            />
            Show archived
          </label>
          <button type="button" className="ghost" disabled={busy} onClick={() => void handleOpenHistorical()}>
            <Wand2 size={15} /> Organize Existing
          </button>
          <button type="button" className="primary" onClick={() => openModal("new")} data-testid="new-project-btn">
            <Plus size={15} /> New Project
          </button>
        </div>
      </div>

      {projects.length === 0 ? (
        <p className="muted" style={{ marginTop: 16 }}>
          No projects yet. Create a project with aliases, ticket prefixes, and domain keywords to get started.
        </p>
      ) : (
        <div className="list" style={{ marginTop: 14 }}>
          {projects.map(({ project, meetingCount, lastMeetingAt }) => (
            <div
              key={project.id}
              className="item-row"
              style={{ justifyContent: "space-between", alignItems: "center", gap: 12 }}
            >
              <div style={{ cursor: "pointer", flex: 1 }} onClick={() => setSelectedId(project.id)}>
                <div className="row" style={{ alignItems: "center", gap: 8 }}>
                  <span
                    style={{
                      width: 10,
                      height: 10,
                      borderRadius: 999,
                      background: project.color || COLORS[0],
                    }}
                  />
                  <strong>{project.name}</strong>
                  {project.code ? <span className="pill">{project.code}</span> : null}
                  {project.archivedAt ? <span className="pill">Archived</span> : null}
                </div>
                <div className="muted" style={{ fontSize: 12, marginTop: 2 }}>
                  {project.client ? `${project.client} · ` : ""}
                  {meetingCount} meeting{meetingCount === 1 ? "" : "s"}
                  {lastMeetingAt ? ` · Last: ${lastMeetingAt.slice(0, 10)}` : ""}
                </div>
              </div>
              <div className="row" style={{ gap: 6 }}>
                <button type="button" className="ghost" onClick={() => openModal(project)} title="Edit project">
                  <Pencil size={14} />
                </button>
                {project.archivedAt ? (
                  <button
                    type="button"
                    className="ghost"
                    title="Restore project"
                    onClick={() => void call("project_restore", { id: project.id }).then(refresh).catch((e) => onNotice(String(e)))}
                  >
                    <RotateCcw size={14} />
                  </button>
                ) : (
                  <button
                    type="button"
                    className="ghost"
                    title="Archive project"
                    onClick={() => void call("project_archive", { id: project.id }).then(refresh).catch((e) => onNotice(String(e)))}
                  >
                    <Archive size={14} />
                  </button>
                )}
                <button
                  type="button"
                  className="ghost"
                  title="Remove project"
                  onClick={() =>
                    void call<ProjectRemovePreview>("project_remove_preview", { id: project.id })
                      .then((prev) => {
                        setRemoving(prev);
                        setReassignTarget("");
                      })
                      .catch((e) => onNotice(String(e)))
                  }
                >
                  <Trash2 size={14} />
                </button>
              </div>
            </div>
          ))}
        </div>
      )}

      {editing ? (
        <div className="modal-backdrop" role="dialog" aria-label="Project editor">
          <div className="modal card" style={{ maxWidth: 540, width: "100%" }}>
            <h3>{editing === "new" ? "New Project" : `Edit ${editing.name}`}</h3>
            <div style={{ display: "grid", gap: 10 }}>
              <label>
                Name *
                <input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Phoenix Payments" />
              </label>
              <div className="row" style={{ gap: 8 }}>
                <label style={{ flex: 1 }}>
                  Code / Prefix
                  <input value={code} onChange={(e) => setCode(e.target.value)} placeholder="e.g. PHXP" />
                </label>
                <label style={{ flex: 1 }}>
                  Client
                  <input value={client} onChange={(e) => setClient(e.target.value)} placeholder="e.g. Meridian Bank" />
                </label>
              </div>
              <label>
                Description
                <textarea rows={2} value={description} onChange={(e) => setDescription(e.target.value)} />
              </label>
              <div className="row" style={{ gap: 8, alignItems: "center" }}>
                <span style={{ fontSize: 13 }}>Color:</span>
                {COLORS.map((c) => (
                  <button
                    key={c}
                    type="button"
                    onClick={() => setColor(c)}
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: 999,
                      background: c,
                      border: color === c ? "2px solid currentColor" : "none",
                      cursor: "pointer",
                    }}
                  />
                ))}
              </div>
              <label>
                Aliases (comma-separated)
                <input value={aliases} onChange={(e) => setAliases(e.target.value)} placeholder="Phoenix Pay, PHX" />
              </label>
              <label>
                Ticket Prefixes (comma-separated)
                <input value={tickets} onChange={(e) => setTickets(e.target.value)} placeholder="PHXP, PAY" />
              </label>
              <label>
                Domain Vocabulary (comma-separated, also improves Whisper hints)
                <input value={vocab} onChange={(e) => setVocab(e.target.value)} placeholder="UPI, ISO 8583, chargeback" />
              </label>
              <label>
                People (comma-separated)
                <input value={people} onChange={(e) => setPeople(e.target.value)} placeholder="Ananya, Karthik" />
              </label>
              <label>
                Exclusion Terms (comma-separated)
                <input value={exclusions} onChange={(e) => setExclusions(e.target.value)} placeholder="Phoenix Mobile" />
              </label>
            </div>
            <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 14 }}>
              <button type="button" className="ghost" onClick={() => setEditing(null)}>
                Cancel
              </button>
              <button type="button" className="primary" disabled={busy} onClick={() => void handleSaveProject()}>
                Save Project
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {removing ? (
        <div className="modal-backdrop" role="dialog" aria-label="Remove project">
          <div className="modal card" style={{ maxWidth: 460, width: "100%" }}>
            <h3>Remove “{removing.projectName}”?</h3>
            <p className="muted">
              {removing.primaryMeetingCount} primary meeting(s) and {removing.secondaryMeetingCount} secondary reference(s).
              Meeting files are never deleted.
            </p>
            <label style={{ display: "block", marginTop: 10 }}>
              Reassign meetings to (leave blank to unassign):
              <select value={reassignTarget} onChange={(e) => setReassignTarget(e.target.value)}>
                <option value="">Unassign meetings</option>
                {projects
                  .filter((p) => p.project.id !== removing.projectId && !p.project.archivedAt)
                  .map((p) => (
                    <option key={p.project.id} value={String(p.project.id)}>
                      {p.project.name}
                    </option>
                  ))}
              </select>
            </label>
            <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 14 }}>
              <button type="button" className="ghost" onClick={() => setRemoving(null)}>
                Cancel
              </button>
              <button
                type="button"
                className="primary"
                onClick={() =>
                  void call("project_remove_confirm", {
                    id: removing.projectId,
                    confirmed: true,
                    action: reassignTarget ? "reassign" : "unassign",
                    targetProjectId: reassignTarget ? Number(reassignTarget) : null,
                  })
                    .then(() => {
                      setRemoving(null);
                      return refresh();
                    })
                    .catch((e) => onNotice(String(e)))
                }
              >
                Confirm Remove
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {historicalOpen ? (
        <div className="modal-backdrop" role="dialog" aria-label="Organize existing meetings">
          <div className="modal card" style={{ maxWidth: 680, width: "100%", maxHeight: "80vh", overflow: "auto" }}>
            <h3>Organize Existing Meetings ({historicalItems.length})</h3>
            <p className="muted">
              Review proposed folders before moving files. All rows start unchecked; only checked eligible meetings will move.
            </p>
            {historicalItems.length > 0 ? (
              <div className="row" style={{ gap: 8, marginBottom: 8 }}>
                <button
                  type="button"
                  className="ghost"
                  onClick={() => {
                    const sel: Record<number, boolean> = {};
                    for (const item of historicalItems) {
                      if (item.eligible) sel[item.meetingId] = true;
                    }
                    setHistoricalSelected(sel);
                  }}
                >
                  Select all eligible
                </button>
                <button type="button" className="ghost" onClick={() => setHistoricalSelected({})}>
                  Clear selection
                </button>
              </div>
            ) : null}
            {historicalItems.length === 0 ? (
              <p className="muted">All meetings are already organized in v1 layout.</p>
            ) : (
              <div className="list" style={{ marginTop: 10 }}>
                {historicalItems.map((item) => (
                  <label key={item.meetingId} className="item-row" style={{ alignItems: "flex-start", gap: 8 }}>
                    <input
                      type="checkbox"
                      disabled={!item.eligible}
                      checked={Boolean(historicalSelected[item.meetingId])}
                      onChange={(e) =>
                        setHistoricalSelected((prev) => ({
                          ...prev,
                          [item.meetingId]: e.target.checked,
                        }))
                      }
                    />
                    <div style={{ fontSize: 13 }}>
                      <strong>{item.title}</strong>
                      {item.projectName ? (
                        <span className="pill" style={{ marginLeft: 6 }}>
                          {item.projectName}
                        </span>
                      ) : null}
                      <div className="muted" style={{ fontSize: 12 }}>
                        {item.currentFolder} → {item.proposedFolder}
                      </div>
                      {!item.eligible && item.skipReason ? (
                        <div style={{ color: "#dc2626", fontSize: 12 }}>{item.skipReason}</div>
                      ) : null}
                    </div>
                  </label>
                ))}
              </div>
            )}
            <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 14 }}>
              <button type="button" className="ghost" onClick={() => setHistoricalOpen(false)}>
                Close
              </button>
              <button
                type="button"
                className="primary"
                disabled={
                  busy ||
                  !historicalItems.some((item) => item.eligible && historicalSelected[item.meetingId])
                }
                onClick={() => void handleApplyHistorical()}
              >
                Apply Selected Moves
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </section>
  );
}
