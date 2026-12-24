import type { MessageError, MessageErrorType, RustMessage } from './chat';
import { MCPContent } from '@/lib/mcp';
import type { ExecutionMode } from '@/lib/generated/execution-mode';

/**
 * Agent configuration defining behavior and capabilities.
 * Mirrors `src-tauri/src/agent/config.rs`.
 */
export interface AgentConfig {
  /** Assistant ID (optional, generated if not provided) */
  id?: string;
  /** Alias for id, supported for compatibility */
  assistantId?: string;

  name: string;
  description?: string;
  systemPrompt: string;

  /** MCP server IDs to connect to */
  mcpServerIds: string[];

  /** Local services (legacy) */
  localServices: string[];

  /** Allowed built-in service aliases (undefined = all allowed) */
  allowedBuiltInServiceAliases?: string[];

  maxTokens?: number;

  /** Optional maximum recursive child depth */
  maxDepth?: number;

  /** Optional maximum direct children per parent session */
  maxFanout?: number;

  parentSessionId?: string;
  lineageId?: string;
  depth?: number;
}

export type WorkspaceIsolationMode = 'host' | 'docker';

export interface DockerWorkspaceConfig {
  /** Managed sessions without an image use the LibrAgent default image; ignored when attaching. */
  image?: string;
  /** Existing container id/name to attach (Harbor task containers). */
  attachContainer?: string;
  /** Container workdir / file-tool root. Defaults to `/workspace`. */
  workdir?: string;
  /** When false, session cleanup must not stop/remove the container. */
  manageLifecycle?: boolean;
  env?: Record<string, string>;
  portBindings?: DockerPortBinding[];
  /** When true, the managed container starts a virtual X display (Xvfb :99 + openbox); needs the desktop session image. Cannot be combined with attachContainer. */
  virtualDisplay?: boolean;
}

export interface DockerPortBinding {
  containerPort: number;
  hostPort?: number;
}

/**
 * Request payload for creating a new agent session.
 * `agentConfig` is a create-time payload only: backend persists `assistantId` and lineage
 * columns, not a session-level config blob. Assistant settings live in the assistants table.
 * Mirrors `CreateAgentSessionRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface CreateAgentSessionRequest {
  sessionId: string;
  name?: string;
  model?: string;
  provider?: string;
  agentConfig: AgentConfig;
  isEphemeral?: boolean;
  workspacePath?: string;
  workspaceIsolation?: WorkspaceIsolationMode;
  dockerConfig?: DockerWorkspaceConfig;
}

/**
 * Request payload for creating a new session with an initial message.
 * Mirrors `CreateAgentSessionWithMessageRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface CreateAgentSessionWithMessageRequest {
  sessionId: string;
  name?: string;
  model?: string;
  provider?: string;
  agentConfig: AgentConfig;
  message: RustMessage;
  workspacePath?: string;
  workspaceIsolation?: WorkspaceIsolationMode;
  dockerConfig?: DockerWorkspaceConfig;
}

/**
 * Request payload for sending a user message to trigger workflow.
 * Mirrors `SendUserMessageRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface SendUserMessageRequest {
  sessionId: string;
  message: RustMessage;
}

/**
 * Request payload for injecting messages.
 * Workflow continuation is decided by the backend from current session state.
 * `triggerWorkflow` is deprecated and ignored when provided.
 * Mirrors `InjectMessagesRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface InjectMessagesRequest {
  sessionId: string;
  messages: RustMessage[];
  triggerWorkflow?: boolean;
}

/**
 * Request payload for executing a UI-triggered Tauri action through the backend-owned message path.
 * Mirrors `ExecuteUiTauriActionRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface ExecuteUiTauriActionRequest {
  sessionId: string;
  toolName: string;
  params: Record<string, unknown>;
}

/**
 * Request payload for updating session model/provider binding.
 * Mirrors `UpdateAgentConfigRequest` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface UpdateAgentConfigRequest {
  sessionId: string;
  model?: string;
  provider?: string;
  assistantId?: string;
  recursive?: boolean;
}

/**
 * Standard response wrapper for agent operations.
 * Mirrors `AgentResponse` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface AgentResponse<T = unknown> {
  success: boolean;
  message: string;
  data?: T;
}

export type CancelWorkflowOutcome =
  | 'processStopped'
  | 'workflowPaused'
  | 'noActiveWork';

export interface CancelWorkflowResult {
  outcome: CancelWorkflowOutcome;
  stoppedResources: number;
}

export type StreamingIssueKind =
  | 'REPEATED_THINKING_LOOP'
  | 'REPEATED_TEXT_LOOP'
  | 'REASONING_BUDGET_EXCEEDED';

export interface StreamingIssueReport {
  sessionId: string;
  responseMessageId: string;
  issueKind: StreamingIssueKind;
  observedTailChars: number;
  /** For reasoning/output-budget: threshold tokens (floor(maxTokens * 0.9)). */
  patternLength: number;
  /** For reasoning/output-budget: estimated non-tool output tokens at abort. */
  repetitionCount: number;
  /** Reasoning/output-budget only: max output tokens in effect for the request. */
  maxOutputTokens?: number;
  /** Reasoning/output-budget only: where `maxOutputTokens` was resolved from. */
  maxOutputTokensSource?: MaxOutputTokensSource;
}

/**
 * Where a request's max output tokens came from. Resolved in
 * `useRustStreamListener` (`resolveMaxOutputTokens`), which streams the
 * Rust-routed turns (#2788).
 */
export type MaxOutputTokensSource = 'assistant' | 'settings' | 'fallback';

export type AgentRuntimeError = MessageError;

export type SessionAttentionReason = 'recurringStop' | 'pendingApproval';

export type WorkflowCompletionReason =
  | 'natural'
  | 'recurringStop'
  | 'cancelled'
  | 'terminated'
  | 'hookStopped';

export type SessionRuntimePhase =
  | 'not_started'
  | 'hydrating'
  | 'initializing'
  | 'ready'
  | 'degraded'
  | 'failed';

export type SessionRuntimeInitResult =
  | 'pending'
  | 'success'
  | 'partial'
  | 'failed';

export type SessionRuntimeProxyMode = 'none' | 'builtin_only' | 'configured';

export type SessionRuntimeTransport = 'stdio' | 'http';

export type SessionRuntimeServerStatus =
  | 'not_started'
  | 'connecting'
  | 'discovering_tools'
  | 'ready'
  | 'failed'
  | 'timed_out';

export interface SessionRuntimeProxyState {
  exists: boolean;
  mode: SessionRuntimeProxyMode;
  ready: boolean;
}

export interface SessionRuntimeDockerState {
  /** Managed image ref, or `attach:<container>`. Absent when unknown. */
  image?: string;
  step?: string;
  progress?: number;
  error?: string;
}

export interface SessionRuntimeInitializationState {
  currentStep?: string;
  result: SessionRuntimeInitResult;
  error?: string;
  docker?: SessionRuntimeDockerState;
}

export interface SessionRuntimeServerState {
  name: string;
  transport: SessionRuntimeTransport;
  status: SessionRuntimeServerStatus;
  toolCount: number;
  error?: string;
}

export interface SessionRuntimeState {
  sequence: number;
  phase: SessionRuntimePhase;
  proxy: SessionRuntimeProxyState;
  initialization: SessionRuntimeInitializationState;
  servers: SessionRuntimeServerState[];
}

export interface PreflightTokenMetrics {
  conservativePromptTokens: number;
  promptAnchoredTotalTokens: number;
  safeInputTokenLimit: number;
  measuredOutputTokensReserve: number;
  effectiveInputBudget: number;
  totalBudgetTokens: number;
  systemPromptTokens: number;
  toolsTokens: number;
  selectedMessageCount: number;
  compactSummaryInjected: boolean;
  preservedCalibrationRatio?: number | null;
}

/**
 * Tool execution result from frontend.
 * Mirrors `ToolExecutionResult` in `src-tauri/src/commands/agent_commands.rs`.
 */
export interface ToolExecutionResult {
  success: boolean;
  content: string;
  mcpContent?: MCPContent[];
  structuredContent?: unknown;
  error?: string;
  isError: boolean;
  cancellation?: {
    cancelledBy: 'user' | 'timeout' | 'system';
  };
  /** Wall-clock execution duration in ms, recorded for real tool executions only. */
  executionDurationMs?: number;
}

/**
 * Per-session tool selection (#3517). Mirrors `SessionToolOverride` in
 * `src-tauri/src/repositories/session_repository/types.rs`.
 *
 * Each set field replaces the assistant's value for this session only; an
 * absent field leaves the assistant's value untouched. The backend requires at
 * least one field, so this object is never empty.
 */
export interface SessionToolOverride {
  builtinServices?: string[];
  mcpServerIds?: string[];
}

export type SessionWorkflowStatus =
  | 'idle'
  | 'busy'
  | 'paused'
  | 'error'
  | 'queued'
  | 'provisioning';

/**
 * Session metadata returned by `agent_get_session`.
 * Mirrors `SessionMetadata` in `src-tauri/src/repositories/mod.rs` (implied).
 */
export interface AgentSessionMetadata {
  id: string;
  name?: string;
  status: SessionWorkflowStatus;
  model: string;
  provider: string;
  /** FK to assistants table; authoritative assistant binding for the session */
  assistantId?: string;
  parentSessionId?: string;
  lineageId?: string;
  depth?: number;
  maxDepth?: number;
  maxFanout?: number;
  orgId?: string;
  orgName?: string;
  orgRootSessionId?: string;
  createdAt: number;
  updatedAt?: number;
  lastViewedAt?: number;
  lastMessageAt?: number;
  lastAttentionAt?: number;
  lastAttentionReason?: SessionAttentionReason;
  isBookmarked?: boolean;
  executionMode: ExecutionMode;
  workspaceOverride?: string;
  workspaceIsolation: WorkspaceIsolationMode;
  dockerConfig?: DockerWorkspaceConfig;
  dockerContainerName?: string;
  dockerHostWorkspacePath?: string;
  /** Why the session has its current status, for example a Docker setup failure. */
  statusReason?: string | null;
  /**
   * Original session id when a `--session` headless run was written back as
   * a fork instead of a merge (#2860).
   */
  forkedFrom?: string | null;
  /**
   * Per-session tool selection set by the agent through `tool__selectTools`
   * (#3517/#3519). `null`/absent means the session uses the assistant's tool
   * configuration unchanged. The backend never stores an empty object, so a
   * non-null value always means "this session differs from its assistant".
   */
  toolConfigOverride?: SessionToolOverride | null;
  /**
   * True while a different frontend process owns the session (#2759).
   * Only present on `agent_list_sessions` items; opening/resuming/sending to
   * such a session is refused by the backend.
   */
  openElsewhere?: boolean;
  /**
   * True while the session waits for an active concurrency slot before its
   * next LLM turn (#3435). Display state only — the stored `status` stays
   * `busy`.
   */
  waitingForSlot?: boolean;
}

export interface AgentSessionListCursor {
  updatedAt: number;
  id: string;
}

export interface AgentSessionListRequest {
  cursor?: AgentSessionListCursor;
  limit?: number;
  search?: string;
  bookmarkedOnly?: boolean;
  status?: AgentSessionMetadata['status'];
  /** When true, only sessions owned by a `GLOBAL` scheduled task (#3340). */
  scheduledOnly?: boolean;
}

export interface AgentSessionListResponse {
  items: AgentSessionMetadata[];
  nextCursor?: AgentSessionListCursor;
}

export interface MessageCursor {
  createdAt: number;
  rowId: number;
}

export interface MessageSlice<TMessage = RustMessage> {
  items: TMessage[];
  hasMoreBefore: boolean;
  oldestCursor?: MessageCursor | null;
}

export type PendingApprovalKind = 'standard' | 'hard';

export interface PendingApprovalSnapshot {
  toolCallId: string;
  toolName: string;
  arguments: string;
  approvalKind: PendingApprovalKind;
  requestId?: string;
  description?: string;
  inputPreview?: string;
}

/**
 * What a waiting user prompt asks for (#2543). Serde-tagged with `kind`, so the
 * dialog switches on `kind` alone. A `secret` prompt never carries a value.
 */
export type UserPromptPayload =
  | {
      kind: 'secret';
      variableName: string;
      label: string;
      /** Optional line telling the user the value is reused for the session. */
      reuseNote?: string;
    }
  | {
      kind: 'question';
      questions: UserQuestion[];
    };

/** One `ui__askUser` question (#2547). Without `options` it is free text. */
export interface UserQuestion {
  id: string;
  question: string;
  description?: string;
  options?: string[];
  multiSelect: boolean;
  /** Adds an "Other" free-text choice to `options`. */
  allowCustom: boolean;
}

/** How a user prompt ended; Stop reports `cancelled` (#2543). */
export type UserPromptOutcome =
  | 'answered'
  | 'cancelled'
  | 'timeout'
  | 'restart';

/** The prompt waiting for a session. No field can carry a secret value. */
export interface PendingUserPromptSummary {
  requestId: string;
  kind: 'secret' | 'question';
  payload: UserPromptPayload;
  createdAt: string;
}

export interface AgentOpenSessionResponse {
  session: AgentSessionMetadata;
  messages: MessageSlice<RustMessage>;
  pendingApprovals: PendingApprovalSnapshot[];
  /** The prompt still waiting when this session was opened (#2543). */
  pendingUserPrompt?: PendingUserPromptSummary | null;
  /** True while the session waits for an active concurrency slot (#3435). */
  waitingForSlot?: boolean;
  runtimeState: SessionRuntimeState;
  /** Summary of the error that ended the last turn (#3399); never raw text. */
  lastError?: {
    errorType: MessageErrorType;
    errorClass?: 'userFixable' | 'transient' | 'serverFault' | null;
    errorCode?: string | null;
    recoverable?: boolean;
  } | null;
  /**
   * Newest preflight token metrics stored with the session (#3526), so the
   * status bar context gauge paints the last known usage on a session switch or
   * an app restart instead of `—` until the next message.
   */
  preflightTokenMetrics?: PreflightTokenMetrics | null;
}
