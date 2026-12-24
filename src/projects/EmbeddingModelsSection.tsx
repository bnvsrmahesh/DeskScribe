import { useEffect, useState } from "react";
import { Download, FolderUp, Trash2, RefreshCw, RotateCcw, X } from "lucide-react";
import type { EmbeddingModelsPayload } from "../types/organization";

type DispatchFn = <T = unknown>(action: string, args?: Record<string, unknown>) => Promise<T>;

function formatMb(bytes: number): string {
  return `${Math.round(bytes / (1024 * 1024))} MB`;
}

export function EmbeddingModelsSection({
  call,
  semanticEnabled,
  autoFileEnabled,
  selectedModel,
  onChangeSetting,
  onNotice,
}: {
  call: DispatchFn;
  semanticEnabled: boolean;
  autoFileEnabled: boolean;
  selectedModel: string;
  onChangeSetting: (patch: Record<string, unknown>) => void;
  onNotice: (msg: string) => void;
}) {
  const [data, setData] = useState<EmbeddingModelsPayload | null>(null);
  const [importModelId, setImportModelId] = useState<string | null>(null);
  const [importPath, setImportPath] = useState("");
  const [busy, setBusy] = useState(false);

  async function refresh() {
    try {
      const payload = await call<EmbeddingModelsPayload>("embedding_models_list", {});
      setData(payload);
    } catch {
      // Non-fatal in minimal test mocks
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  const activeModel = data?.models.find(
    (m) => m.id === selectedModel || (!selectedModel && m.recommended)
  );
  const activeInstalled = Boolean(activeModel?.installed);
  const activeAutoFileEligible = Boolean(
    data?.autoFileEligible && activeInstalled && (activeModel?.autoFileEligible ?? data?.autoFileEligible)
  );

  async function handleImportModel() {
    if (!importModelId || !importPath.trim()) {
      onNotice("Enter a local folder path containing model.onnx and tokenizer.json.");
      return;
    }
    setBusy(true);
    try {
      await call("embedding_model_import", {
        modelId: importModelId,
        sourceDir: importPath.trim(),
      });
      setImportModelId(null);
      setImportPath("");
      await refresh();
      onNotice("Embedding model imported and verified.");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleResetLearning() {
    setBusy(true);
    try {
      const res = await call<{ cleared?: number }>("reset_learning", { confirmed: true });
      const count = res?.cleared ?? 0;
      onNotice(`Cleared ${count} local learning example${count === 1 ? "" : "s"}.`);
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="card" style={{ marginTop: 14 }} data-testid="embedding-models-section">
      <h3 style={{ marginTop: 0 }}>Project Organization &amp; Local Semantic Embeddings</h3>
      <p className="muted" style={{ fontSize: 13 }}>
        Offline CPU-only ONNX embeddings improve Indian English, Hinglish, and paraphrase project suggestions.
        Suggestion Mode is enabled by default.
      </p>

      <div style={{ display: "grid", gap: 8, marginBottom: 12 }}>
        <label className="row" style={{ gap: 8 }}>
          <input
            type="checkbox"
            checked={semanticEnabled}
            onChange={(e) => onChangeSetting({ semanticEnabled: e.target.checked })}
          />
          Enable local semantic embeddings (falls back to lexical-only if no model is installed)
        </label>
        <label className="row" style={{ gap: 8 }}>
          <input
            type="checkbox"
            checked={autoFileEnabled}
            disabled={!activeAutoFileEligible}
            onChange={(e) => onChangeSetting({ autoFileEnabled: e.target.checked })}
          />
          Opt-in Automatic Filing (requires benchmark-verified semantic model; off by default)
        </label>
      </div>

      {data && !data.ortAvailable ? (
        <p className="muted" style={{ fontSize: 12, color: "#b45309" }}>
          ONNX Runtime library not found — running in lexical-only Suggestion Mode.
        </p>
      ) : null}

      {data ? (
        <div className="list">
          {data.models.map((m) => (
            <div
              key={m.id}
              className="item-row"
              style={{ justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}
            >
              <div style={{ flex: 1 }}>
                <div className="row" style={{ gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                  <strong>{m.name}</strong>
                  {m.recommended ? <span className="pill">Recommended</span> : null}
                  {m.installed ? <span className="pill">Installed</span> : null}
                  {m.autoFileEligible ? (
                    <span className="pill">Auto-File Verified</span>
                  ) : null}
                  {m.gated ? <span className="pill">Local Import Only</span> : null}
                </div>
                <div className="muted" style={{ fontSize: 12 }}>
                  {m.dimensions}d · {formatMb(m.downloadBytes)} disk · ~{m.estRamMb} MB RAM · {m.languages}
                </div>
              </div>
              <div className="row" style={{ gap: 6 }}>
                {m.installed ? (
                  <>
                    <button
                      type="button"
                      className={selectedModel === m.id ? "primary" : "ghost"}
                      onClick={() => onChangeSetting({ embeddingModel: m.id })}
                    >
                      {selectedModel === m.id ? "Active" : "Use"}
                    </button>
                    <button
                      type="button"
                      className="ghost"
                      title="Remove model"
                      onClick={() =>
                        void call("embedding_model_remove", { modelId: m.id, confirmed: true })
                          .then(refresh)
                          .catch((e) => onNotice(String(e)))
                      }
                    >
                      <Trash2 size={14} />
                    </button>
                  </>
                ) : m.gated ? (
                  <button
                    type="button"
                    className="ghost"
                    disabled={busy}
                    onClick={() => {
                      setImportModelId(m.id);
                      setImportPath("");
                    }}
                  >
                    <FolderUp size={14} /> Import Local Folder
                  </button>
                ) : (
                  <button
                    type="button"
                    className="ghost"
                    disabled={Boolean(data.downloading)}
                    onClick={() =>
                      void call("embedding_model_download", { modelId: m.id })
                        .then(refresh)
                        .catch((e) => onNotice(String(e)))
                    }
                  >
                    <Download size={14} /> {data.downloading === m.id ? "Downloading…" : "Download"}
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      ) : null}

      {importModelId ? (
        <div className="item-row" style={{ marginTop: 10, gap: 8, flexWrap: "wrap", alignItems: "center" }}>
          <input
            type="text"
            value={importPath}
            onChange={(e) => setImportPath(e.target.value)}
            placeholder="Path to local folder with model.onnx & tokenizer.json"
            style={{ flex: 1, minWidth: 260 }}
          />
          <button type="button" className="primary" disabled={busy} onClick={() => void handleImportModel()}>
            Verify &amp; Import
          </button>
          <button type="button" className="ghost" onClick={() => setImportModelId(null)}>
            Cancel
          </button>
        </div>
      ) : null}

      <div className="row" style={{ gap: 8, marginTop: 12, alignItems: "center", flexWrap: "wrap" }}>
        {data && activeInstalled ? (
          <>
            <button
              type="button"
              className="ghost"
              disabled={data.reindex.running}
              onClick={() =>
                void call("embedding_reindex", {
                  modelId: selectedModel || data.recommendedModel,
                })
                  .then(refresh)
                  .catch((e) => onNotice(String(e)))
              }
            >
              <RefreshCw size={14} /> {data.reindex.running ? "Reindexing…" : "Reindex Embeddings"}
            </button>
            {data.reindex.running ? (
              <button
                type="button"
                className="ghost"
                onClick={() => void call("embedding_reindex_cancel", {}).then(refresh)}
              >
                <X size={14} /> Cancel
              </button>
            ) : null}
            {data.reindex.meetingsIndexed > 0 ? (
              <span className="muted" style={{ fontSize: 12 }}>
                Indexed {data.reindex.projectsIndexed} projects, {data.reindex.meetingsIndexed} meetings.
              </span>
            ) : null}
          </>
        ) : null}
        <button
          type="button"
          className="ghost"
          disabled={busy}
          onClick={() => void handleResetLearning()}
        >
          <RotateCcw size={14} /> Reset Learning Examples
        </button>
      </div>
    </section>
  );
}
