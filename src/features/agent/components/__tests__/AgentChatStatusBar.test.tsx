import { fireEvent, render, screen, waitFor, act } from '@testing-library/react';
import '@testing-library/jest-dom';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { TokenUsage } from '@/lib/ai-service/types';
import type { PreflightTokenMetrics } from '@/models/agent-ipc';
import type { Message, MessageError } from '@/models/chat';
import type { ExecutionMode } from '@/context/agent-session/types';
import {
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
} from '@/lib/waiting-slot';
import { AgentChatStatusBar } from '../AgentChatStatusBar';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
  updateSessionConfig: vi.fn(),
  setExecutionMode: vi.fn(),
  retryMessage: vi.fn(),
  resume: vi.fn(),
  markModelChangedSinceError: vi.fn(),
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));

const viewportState = vi.hoisted(() => ({
  isMobile: false,
}));

const metricsBadgeState = vi.hoisted(() => ({
  usage: null as TokenUsage | null,
  compact: false,
  preflight: null as PreflightTokenMetrics | null,
  pending: false,
  compacting: false,
}));

const tokenMetricsState = vi.hoisted(() => ({
  metrics: null as TokenUsage | null,
}));

const llmServiceState = vi.hoisted(() => ({
  compacting: false,
  awaitingCompact: false,
}));

type WorkflowStatus = 'idle' | 'busy' | 'paused' | 'error';

interface MockSession {
  id: string;
  model: string;
  provider: string;
  assistant: {
    id: string;
    name: string;
    systemPrompt: string;
    allowedBuiltInServiceAliases: string[];
  };
}

interface MockAgentSessionContextValue {
  session: MockSession;
  executionMode: ExecutionMode;
  preflightTokenMetrics: PreflightTokenMetrics | null;
  pendingApprovals: Array<{ toolCallId: string }>;
  setExecutionMode: typeof mocks.setExecutionMode;
  updateSessionConfig: typeof mocks.updateSessionConfig;
  markModelChangedSinceError: typeof mocks.markModelChangedSinceError;
  isProxyReady: boolean;
  runtimeState: {
    servers: Array<{ name: string; status: string; toolCount: number }>;
  };
}

const mockSession: MockSession = {
  id: 'session-123',
  model: 'gpt-4.1',
  provider: 'openai',
  assistant: {
    id: 'assistant-123',
    name: 'Assistant',
    systemPrompt: 'You are helpful.',
    allowedBuiltInServiceAliases: [],
  },
};

const mockAgentSession: MockAgentSessionContextValue = {
  session: mockSession,
  executionMode: 'normal' as ExecutionMode,
  preflightTokenMetrics: null,
  pendingApprovals: [],
  setExecutionMode: mocks.setExecutionMode,
  updateSessionConfig: mocks.updateSessionConfig,
  markModelChangedSinceError: mocks.markModelChangedSinceError,
  isProxyReady: true,
  runtimeState: {
    servers: [],
  },
};

const mockAgentChat = {
  messages: [] as Message[],
  workflowStatus: 'idle' as WorkflowStatus,
  error: null as MessageError | null,
  llmError: null as MessageError | null,
  llmRetry: null as { attempt: number; maxRetries: number } | null,
  retryMessage: mocks.retryMessage,
  resume: mocks.resume,
};

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSession: () => mockAgentSession,
  useAgentSessionState: () => mockAgentSession,
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    workflowStatus: mockAgentChat.workflowStatus,
    error: mockAgentChat.error,
    llmError: mockAgentChat.llmError,
    llmRetry: mockAgentChat.llmRetry,
  }),
  useAgentChatActions: () => ({
    retryMessage: mockAgentChat.retryMessage,
    resume: mockAgentChat.resume,
  }),
  useAgentChatMessages: () => ({
    messages: mockAgentChat.messages,
  }),
}));

vi.mock('@/context/LLMServiceContext', () => ({
  useLLMService: () => ({
    isCompacting: vi.fn(() => llmServiceState.compacting),
    isAwaitingCompact: vi.fn(() => llmServiceState.awaitingCompact),
  }),
}));

vi.mock('@/context/AgentSessionListContext', () => ({
  useAgentSessionListState: () => ({
    sessions: [],
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: {
      contextStrategy: 'default',
      advanced: {
        thinkingEffort: 'medium',
      },
    },
    update: vi.fn(),
  }),
}));

vi.mock('@/features/agent/hooks/useSessionAgentTools', () => ({
  useSessionAgentTools: () => ({
    availableTools: [],
    isLoading: false,
    error: null,
  }),
}));

vi.mock('@/hooks/use-token-metrics', () => ({
  useTokenMetrics: () => ({
    metrics: tokenMetricsState.metrics,
  }),
}));

vi.mock('@/hooks/use-mobile', () => ({
  useIsMobile: () => viewportState.isMobile,
}));

interface MockAgentModelPickerProps {
  currentModel?: string;
  currentProvider?: string;
  disabled?: boolean;
  onConfigUpdate?: (model: string, provider: string) => void;
}

vi.mock('@/features/agent/components/AgentModelPicker', () => ({
  AgentModelPicker: ({
    currentModel,
    currentProvider,
    disabled,
    onConfigUpdate,
  }: MockAgentModelPickerProps) => (
    <button
      type="button"
      data-testid="model-picker"
      data-model={currentModel}
      data-provider={currentProvider}
      data-disabled={disabled ? 'true' : 'false'}
      disabled={disabled}
      onClick={() => onConfigUpdate?.('claude-3-7-sonnet', 'anthropic')}
    >
      mock-model-picker
    </button>
  ),
}));

vi.mock('@/components/ui', () => ({
  Tooltip: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipContent: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipTrigger: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

vi.mock('../AgentToolsModal', () => ({
  default: () => null,
}));

vi.mock('../TokenMetricsBadge', () => ({
  TokenMetricsBadge: ({
    usage,
    compact,
    preflight,
    pending,
    compacting,
  }: {
    usage: TokenUsage | null;
    compact?: boolean;
    preflight?: PreflightTokenMetrics | null;
    pending?: boolean;
    compacting?: boolean;
  }) => {
    metricsBadgeState.usage = usage;
    metricsBadgeState.compact = compact ?? false;
    metricsBadgeState.preflight = preflight ?? null;
    metricsBadgeState.pending = pending ?? false;
    metricsBadgeState.compacting = compacting ?? false;
    return (
      <div data-testid="metrics-badge" data-compact={compact ? 'true' : 'false'}>
        {usage?.promptTokens ?? '\u2014'} {usage?.completionTokens ?? '\u2014'}
      </div>
    );
  },
}));
vi.mock('@/components/ui/LoadingSpinner', () => ({
  default: () => <div>spinner</div>,
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: mocks.safeInvoke,
}));

vi.mock('@/lib/assistant/runtime-builtins', () => ({
  enforceRuntimeBuiltinAliases: (aliases: string[]) => aliases,
}));

vi.mock('@/lib/tool-call-utils', () => ({
  isBuiltinTool: () => false,
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    error: vi.fn(),
    warn: vi.fn(),
    debug: vi.fn(),
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    success: mocks.toastSuccess,
    error: mocks.toastError,
  },
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultValueOrOptions?: string | Record<string, unknown>,
    ) =>
      typeof defaultValueOrOptions === 'string'
        ? defaultValueOrOptions
        : key,
  }),
}));

describe('AgentChatStatusBar', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    viewportState.isMobile = false;
    metricsBadgeState.usage = null;
    metricsBadgeState.compact = false;
    metricsBadgeState.preflight = null;
    metricsBadgeState.pending = false;
    metricsBadgeState.compacting = false;
    llmServiceState.compacting = false;
    llmServiceState.awaitingCompact = false;
    tokenMetricsState.metrics = null;
    mockAgentSession.session = { ...mockSession };
    mockAgentSession.executionMode = 'normal';
    mockAgentSession.preflightTokenMetrics = null;
    mockAgentSession.pendingApprovals = [];
    mockAgentChat.messages = [];
    mockAgentChat.workflowStatus = 'idle';
    mockAgentChat.error = null;
    mockAgentChat.llmError = null;
    resetWaitingForSlotRegistry();
    tokenMetricsState.metrics = null;
    mocks.safeInvoke.mockImplementation((command) => {
      if (command === 'agent_get_descendant_session_ids') {
        return Promise.resolve([]);
      }
      return Promise.resolve({
        success: true,
        message: 'updated',
      });
    });
  });

  it('hides the idle workflow banner to reduce chrome', () => {
    mockAgentChat.workflowStatus = 'idle';

    render(<AgentChatStatusBar />);

    expect(
      screen.queryByTestId('agent-workflow-status'),
    ).not.toBeInTheDocument();
  });

  it('shows the workflow banner while the agent is busy', () => {
    mockAgentChat.workflowStatus = 'busy';

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
  });

  it('shows the workflow banner when idle but an error is present', () => {
    mockAgentChat.workflowStatus = 'idle';
    mockAgentChat.error = {
      displayMessage: 'Something broke',
      type: 'AI_SERVICE_ERROR',
      recoverable: true,
    };

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
    // #3397: the banner only summarizes an error object; actions (Retry)
    // live in the error bubble, so the banner offers no Retry here.
    expect(
      screen.queryByRole('button', { name: /retry/i }),
    ).not.toBeInTheDocument();
  });

  it('shows the workflow banner when idle but approvals are pending', () => {
    mockAgentChat.workflowStatus = 'idle';
    mockAgentSession.pendingApprovals = [{ toolCallId: 'call-idle' }];

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
    expect(screen.getByText(/Awaiting approval/i)).toBeInTheDocument();
  });

  it('keeps the model picker enabled in error state for recovery', () => {
    mockAgentChat.workflowStatus = 'error';

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('model-picker')).toHaveAttribute(
      'data-disabled',
      'false',
    );
  });

  it('keeps the model picker enabled while the workflow is paused', () => {
    mockAgentChat.workflowStatus = 'paused';

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('model-picker')).toHaveAttribute(
      'data-disabled',
      'false',
    );
  });

  it('disables the model picker while the workflow is busy', () => {
    mockAgentChat.workflowStatus = 'busy';

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('model-picker')).toHaveAttribute(
      'data-disabled',
      'true',
    );
  });

  it('shows awaiting approval status when tool approvals are pending', () => {
    mockAgentChat.workflowStatus = 'busy';
    mockAgentSession.pendingApprovals = [{ toolCallId: 'call-1' }];

    render(<AgentChatStatusBar />);

    expect(
      screen.getByText(/Awaiting approval/i),
    ).toBeInTheDocument();
  });

  it('renders a single execution mode control and switches to unsafe mode', () => {
    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('execution-mode-control')).toBeInTheDocument();
    expect(screen.queryByText('YOLO Mode')).not.toBeInTheDocument();
    expect(screen.queryByText('Full Auto Mode')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /full auto/i }));

    expect(mocks.setExecutionMode).toHaveBeenCalledWith('unsafe');
  });

  it('explains that hard approvals still require manual confirmation in YOLO mode', () => {
    mockAgentSession.executionMode = 'yolo';

    render(<AgentChatStatusBar />);

    expect(
      screen.getByTitle(/hard approvals still require manual approval/i),
    ).toBeInTheDocument();
  });

  it('updates provider and model during error recovery', async () => {
    mockAgentChat.workflowStatus = 'error';

    render(<AgentChatStatusBar />);
    fireEvent.click(screen.getByTestId('model-picker'));

    await waitFor(() => {
      expect(mocks.safeInvoke).toHaveBeenCalledWith('agent_update_session_config', {
        request: {
          sessionId: 'session-123',
          model: 'claude-3-7-sonnet',
          provider: 'anthropic',
          assistantId: mockSession.assistant?.id,
          recursive: false,
        },
      });
    });

    expect(mocks.updateSessionConfig).toHaveBeenCalledWith(
      'claude-3-7-sonnet',
      'anthropic',
    );
    // #3397: changing the model during error state re-arms Retry in the bubble.
    expect(mocks.markModelChangedSinceError).toHaveBeenCalledTimes(1);
    expect(mocks.toastSuccess).toHaveBeenCalledWith(
      'Model updated. Retry to recover the session.',
    );
  });

  it('renders a compact metrics badge on mobile', () => {
    viewportState.isMobile = true;

    tokenMetricsState.metrics = {
      promptTokens: 120,
      completionTokens: 45,
      totalTokens: 165,
      details: {
        evalDuration: 321,
      },
    };

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('metrics-badge')).toHaveAttribute(
      'data-compact',
      'true',
    );
  });

  it('keeps showing the last token metrics when streaming clears before persistence catches up', () => {
    tokenMetricsState.metrics = {
      promptTokens: 120,
      completionTokens: 45,
      totalTokens: 165,
      details: {
        evalDuration: 321,
      },
    };

    const { rerender } = render(<AgentChatStatusBar />);

    expect(screen.getByTestId('metrics-badge')).toHaveTextContent('120');
    expect(screen.getByTestId('metrics-badge')).toHaveTextContent('45');

    tokenMetricsState.metrics = null;
    rerender(<AgentChatStatusBar />);

    expect(screen.getByTestId('metrics-badge')).toHaveTextContent('120');
    expect(screen.getByTestId('metrics-badge')).toHaveTextContent('45');
  });

  it('reuses the last stable preflight metrics while compaction is in progress', () => {
    const stablePreflight: PreflightTokenMetrics = {
      conservativePromptTokens: 21035,
      promptAnchoredTotalTokens: 21940,
      safeInputTokenLimit: 65536,
      measuredOutputTokensReserve: 4096,
      effectiveInputBudget: 61440,
      totalBudgetTokens: 25131,
      systemPromptTokens: 2048,
      toolsTokens: 1024,
      selectedMessageCount: 44,
      compactSummaryInjected: false,
      preservedCalibrationRatio: 0.93,
    };
    const overflowPreflight: PreflightTokenMetrics = {
      ...stablePreflight,
      conservativePromptTokens: 67990,
      promptAnchoredTotalTokens: 68894,
      compactSummaryInjected: true,
    };

    mockAgentSession.preflightTokenMetrics = stablePreflight;
    tokenMetricsState.metrics = {
      promptTokens: 120,
      completionTokens: 45,
      totalTokens: 165,
      details: {},
    };

    const { rerender } = render(<AgentChatStatusBar />);

    expect(metricsBadgeState.preflight?.conservativePromptTokens).toBe(21035);

    llmServiceState.awaitingCompact = true;
    mockAgentSession.preflightTokenMetrics = overflowPreflight;
    rerender(<AgentChatStatusBar />);

    expect(metricsBadgeState.preflight?.conservativePromptTokens).toBe(21035);
  });

  it('renders the badge with placeholders when no usage is known', () => {
    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('metrics-badge')).toBeInTheDocument();
    expect(screen.getByTestId('metrics-badge')).toHaveTextContent('\u2014');
    expect(metricsBadgeState.usage).toBeNull();
  });

  // #3435: the banner's queued state derives from the live waiting-slot
  // flag; the stored workflow status stays busy while the session waits.
  it('shows the queued banner while a stored-busy session waits for an active slot', () => {
    mockAgentChat.workflowStatus = 'busy';
    setWaitingForSlot('session-123', true);

    render(<AgentChatStatusBar />);

    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
    expect(
      screen.getByText('Queued (Waiting for available agent slot...)'),
    ).toBeInTheDocument();
  });

  it('returns to the busy banner after the waiting flag clears', () => {
    mockAgentChat.workflowStatus = 'busy';
    setWaitingForSlot('session-123', true);

    render(<AgentChatStatusBar />);
    expect(
      screen.getByText('Queued (Waiting for available agent slot...)'),
    ).toBeInTheDocument();

    act(() => {
      setWaitingForSlot('session-123', false);
    });

    expect(
      screen.queryByText('Queued (Waiting for available agent slot...)'),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
  });
});
