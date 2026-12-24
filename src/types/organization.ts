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

export type IntentMode = "auto" | "explicit_project" | "unfiled";

export interface StartOrgIntent {
  mode: IntentMode;
  projectId: number | null;
  title?: string | null;
}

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

export interface MeetingOrgSummary {
  meetingId: number;
  primaryProjectId: number | null;
  primaryProjectName: string | null;
  meetingType: string;
  audience: string;
  topic: string | null;
  organizationState: string;
  assignmentSource: string;
  projectLocked: boolean;
  titleLocked: boolean;
  typeLocked: boolean;
  audienceLocked: boolean;
  placementRevision: number;
  layoutVersion: number;
}

export interface OrgChangeRequest {
  meetingId: number;
  projectId?: FieldPatch<number>;
  title?: string | null;
  meetingType?: string | null;
  audience?: string | null;
  topic?: FieldPatch<string>;
  targetRoot?: string | null;
  expectedRevision?: number | null;
  neutral?: boolean;
}

export interface PlannedMoveItem {
  meetingId: number;
  expectedRevision: number;
  root: string;
  targetRoot: string;
  oldRelativePath: string;
  newRelativePath: string;
  oldLayoutVersion: number;
  projectId: number | null;
  projectRevision?: number | null;
  projectFolderKey?: string | null;
  assignmentSource: string;
  title: string;
  meetingType: string;
  audience: string;
  topic: string | null;
  crossDrive: boolean;
  blockedReason: string | null;
}

export interface MovePreviewPlan {
  handleId: string;
  expiresAtUtc: number;
  items: PlannedMoveItem[];
}

export interface BatchItemOutcome {
  meetingId: number;
  status: string;
  historyId: number | null;
  error: string | null;
  newFolder: string | null;
  needsOriginalRemovalConfirm: boolean;
}

export interface BatchMoveResult {
  outcomes: BatchItemOutcome[];
}

export interface HistoricalPreviewItem {
  meetingId: number;
  selected: boolean;
  currentFolder: string;
  proposedFolder: string;
  root: string;
  projectId: number | null;
  projectName: string | null;
  title: string;
  meetingType: string;
  audience: string;
  topic: string | null;
  eligible: boolean;
  skipReason: string | null;
  placementRevision: number;
}

export interface OrgSuggestionItem {
  meetingId: number;
  title: string;
  createdAt: string;
  folder: string;
  currentProjectId: number | null;
  currentProjectName: string | null;
  suggestedProjectId: number | null;
  suggestedProjectName: string | null;
  competingProjectId: number | null;
  competingProjectName: string | null;
  suggestedType: string;
  suggestedTitle: string;
  suggestedAudience: string;
  confidence: number;
  state: string;
  conflictDetected: boolean;
  reasonCodes: string[];
  evidence: unknown;
  candidates: unknown;
  confirmedExample: boolean;
  org: MeetingOrgSummary;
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
  autoFileEligible?: boolean;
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
