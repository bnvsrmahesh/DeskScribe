export type FieldPatch<T> =
  | { action: "keep" }
  | { action: "clear" }
  | { action: "set"; value: T };

export const fieldKeep = <T,>(): FieldPatch<T> => ({ action: "keep" });
export const fieldClear = <T,>(): FieldPatch<T> => ({ action: "clear" });
export const fieldSet = <T,>(value: T): FieldPatch<T> => ({ action: "set", value });

export type TermKind =
  | "alias"
  | "ticket_prefix"
  | "vocabulary"
  | "person"
  | "exclusion";

export interface ProjectTerm {
  id: number;
  projectId: number;
  kind: TermKind;
  value: string;
  normalizedValue: string;
}

export interface ProjectTermInput {
  kind: TermKind;
  value: string;
}

export interface ProjectRecord {
  id: number;
  name: string;
  normalizedName: string;
  folderKey: string;
  code: string;
  client: string;
  description: string;
  color: string;
  archivedAt: string | null;
  defaultAudience: string;
  revision: number;
  createdAt: string;
  updatedAt: string;
  terms: ProjectTerm[];
}

export interface ProjectSummary {
  project: ProjectRecord;
  meetingCount: number;
  lastMeetingAt: string | null;
}

export interface ProjectInput {
  id?: number | null;
  name: string;
  code: string;
  client: string;
  description: string;
  color: string;
  defaultAudience: string;
  terms: ProjectTermInput[];
}

export interface ProjectRemovePreview {
  projectId: number;
  projectName: string;
  primaryMeetingCount: number;
  secondaryMeetingCount: number;
}

export interface OrgChangeRequest {
  meetingId: number;
  projectId?: FieldPatch<number>;
  title?: string | null;
  meetingType?: string | null;
  audience?: string | null;
  topic?: FieldPatch<string>;
}

export interface PlannedMoveItem {
  meetingId: number;
  root: string;
  oldRelativePath: string;
  newRelativePath: string;
  oldTitle: string;
  newTitle: string;
  projectId: number | null;
  projectName: string | null;
  meetingType: string;
  audience: string;
  metadataOnly: boolean;
  crossDrive: boolean;
  blockedReason: string | null;
}

export interface MovePreviewPlan {
  handleId: string;
  expiresAt: number;
  items: PlannedMoveItem[];
}

export interface HistoricalPreviewItem {
  meetingId: number;
  currentPath: string;
  proposedPath: string;
  proposedProjectId: number | null;
  proposedProjectName: string | null;
  proposedTitle: string;
  meetingType: string;
  reason: string;
  blockedReason: string | null;
}

export interface OrgHistoryEntry {
  id: number;
  meetingId: number;
  action: string;
  confirmedBy: string;
  prevMeta: Record<string, unknown> | null;
  nextMeta: Record<string, unknown> | null;
  createdAt: string;
  undoneAt: string | null;
}

export interface QuarantineEntry {
  operationId: string;
  meetingId: number;
  phase: string;
  root: string;
  oldRelativePath: string;
  newRelativePath: string;
  createdAt: string;
}

export interface EmbeddingModelInfo {
  id: string;
  name: string;
  repoId: string;
  dimensions: number;
  license: string;
  gated: boolean;
  downloadBytes: number;
  estRamMb: number;
  languages: string;
  useCase: string;
  installed: boolean;
  recommended: boolean;
}

export interface ReindexStatus {
  running: boolean;
  projectsIndexed: number;
  meetingsIndexed: number;
  cancelled: boolean;
  cacheKey?: string;
  error: string | null;
}

export interface EmbeddingModelsPayload {
  models: EmbeddingModelInfo[];
  recommendedModel: string;
  autoFileEligible: boolean;
  ortAvailable: boolean;
  downloading: string;
  reindex: ReindexStatus;
}
