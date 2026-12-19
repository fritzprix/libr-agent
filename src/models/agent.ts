import { Assistant } from './chat';
import type {
  SessionAttentionReason,
  SessionToolOverride,
  SessionWorkflowStatus,
  WorkspaceIsolationMode,
  DockerWorkspaceConfig,
} from './agent-ipc';
import type { ExecutionMode } from '@/lib/generated/execution-mode';

/**
 * Runtime agent session metadata from Rust backend.
 * Assistant settings are loaded live from the assistants table via `assistantId`.
 */
export interface AgentSession {
  id: string;
  name?: string;
  status: SessionWorkflowStatus;
  model: string;
  provider: string;
  createdAt: Date;
  updatedAt?: Date;
  lastViewedAt?: Date;
  lastMessageAt?: Date;
  lastAttentionAt?: Date;
  lastAttentionReason?: SessionAttentionReason;
  assistant?: Assistant; // Runtime config, not persistent Assistant
  parentSessionId?: string;
  lineageId?: string;
  depth?: number;
  orgId?: string;
  orgName?: string;
  orgRootSessionId?: string;
  isBookmarked?: boolean;
  executionMode: ExecutionMode;
  pendingApprovalCount?: number;
  workspaceIsolation?: WorkspaceIsolationMode;
  dockerConfig?: DockerWorkspaceConfig;
  /** Lightweight provisioning step for session list UI */
  provisioningStep?: string;
  /** Why the session has its current status, for example a Docker setup failure. */
  statusReason?: string;
  /** Forked from another session id by a headless write-back (#2860). */
  forkedFrom?: string;
  /**
   * Tool selection this session overrides its assistant with (#3517).
   * Absent/`null` means the session uses the assistant's tools unchanged.
   */
  toolConfigOverride?: SessionToolOverride | null;
  /**
   * True when {@link toolConfigOverride} is set — the session's tools differ
   * from the assistant configuration (#3522). Derived in
   * `mapSessionMetadataToAgentSession` so the UI checks one field.
   */
  toolOverrideActive?: boolean;
  /**
   * Owned by another frontend process (#2759): the backend refuses entry.
   * Set only for session-list rows.
   */
  openElsewhere?: boolean;
}
/**
 * Agent configuration for creating a new session
 */
export interface CreateSessionParams {
  assistant: Assistant;
  name?: string;
}
