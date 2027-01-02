import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import type { ReactNode } from 'react';
import { act } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentChatInput } from '../AgentChatInput';
import type { SessionWorkflowStatus } from '@/models/agent-ipc';
import { toast } from 'sonner';

const fileAttachmentProps = vi.hoisted(
  () =>
    ({
      current: null as null | Record<string, unknown>,
    }) as { current: null | Record<string, unknown> },
);

const mocks = vi.hoisted(() => ({
  attachFiles: vi.fn(),
  handleFileAttachment: vi.fn(),
  removeFile: vi.fn(),
  processFileDrop: vi.fn(),
  validateFiles: vi.fn<(paths: string[]) => boolean>(() => true),
  dndHandler: undefined as
    | ((event: string, payload: { paths?: string[] }) => void)
    | undefined,
  commitPendingFiles: vi.fn(),
  clearPendingFiles: vi.fn(),
  refetchSessionFiles: vi.fn(),
  cancel: vi.fn(),
  resume: vi.fn(),
  submit: vi.fn(),
  setPendingPromptTier: vi.fn(),
  refreshSkills: vi.fn(),
  clearSessionHistory: vi.fn(),
  applyExecutionMode: vi.fn(),
  setInput: vi.fn(),
  input: '',
  onTokenInputChange: vi.fn(),
  // #3573: mutable token-dropdown state so tests can open the listbox.
  tokenStage: { kind: 'idle' } as { kind: string },
  typeResults: [] as Array<{ name: string; label: string }>,
  handleSubmit: vi.fn((e?: Event) => e?.preventDefault?.()),
  workflowStatus: 'idle' as SessionWorkflowStatus,
  executionMode: 'safe' as 'safe' | 'yolo' | 'unsafe',
  isSubmitting: false,
  isSessionLoading: false,
  isProxyReady: true,
  pendingApprovals: [] as Array<{ toolCallId: string }>,
  pendingUserPrompt: null as null | { requestId: string },
  // #3862: mutable pending queue so promote tests can seed Tier 1/Tier 2 items.
  pendingQueue: [] as Array<{
    message: { id: string };
    tier: 'idle' | 'immediate';
  }>,
  isCompacting: vi.fn(() => false),
  pendingFiles: [] as Array<{ filename: string }>,
  // #3753: mutable composer prefill so tests can enter message-edit mode.
  composerPrefill: null as null | {
    seq: number;
    text: string;
    editingMessageId?: string | null;
  },
  // #3754 S1.1: the session message list; edit-mode tests seed the edited
  // message so `editingMessage` resolves.
  messages: [] as Array<{ id: string }>,
  editUserMessage: vi.fn(),
  exitMessageEdit: vi.fn(),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    info: vi.fn(),
    error: vi.fn(),
  },
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({
    session: {
      id: 'session-1',
      assistant: {
        id: 'assistant-1',
      },
    },
    messages: mocks.messages,
    executionMode: mocks.executionMode,
    isProxyReady: mocks.isProxyReady,
    pendingApprovals: mocks.pendingApprovals,
    pendingUserPrompt: mocks.pendingUserPrompt,
    runtimeState: {
      servers: [],
    },
  }),
  useAgentSessionActions: () => ({
    clearSessionHistory: mocks.clearSessionHistory,
    applyExecutionMode: mocks.applyExecutionMode,
  }),
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    isSessionLoading: mocks.isSessionLoading,
    workflowStatus: mocks.workflowStatus,
    pendingQueue: mocks.pendingQueue,
    composerPrefill: mocks.composerPrefill,
  }),
  useAgentChatActions: () => ({
    submit: mocks.submit,
    cancel: mocks.cancel,
    resume: mocks.resume,
    cancelPendingPrompt: vi.fn(),
    setPendingPromptTier: mocks.setPendingPromptTier,
    editUserMessage: mocks.editUserMessage,
    exitMessageEdit: mocks.exitMessageEdit,
  }),
}));

vi.mock('@/context/LLMServiceContext', () => ({
  useLLMService: () => ({
    isCompacting: mocks.isCompacting,
  }),
}));

vi.mock('@/context/DnDContext', () => ({
  useDnDContext: () => ({
    subscribe: (
      _ref: unknown,
      handler: (event: string, payload: { paths?: string[] }) => void,
    ) => {
      mocks.dndHandler = handler;
      return () => undefined;
    },
  }),
}));

vi.mock('@/features/agent/hooks/useScopedSkills', () => ({
  useScopedSkills: () => ({
    skills: [],
    refresh: mocks.refreshSkills,
  }),
}));

vi.mock('@/features/agent/hooks/useSessionAgentTools', () => ({
  useSessionAgentTools: () => ({
    availableTools: [],
    isLoading: false,
    error: null,
  }),
}));

vi.mock('@/features/agent/hooks/useWorkspaceFiles', () => ({
  useWorkspaceFiles: () => [],
}));

vi.mock('@/features/agent/hooks/usePlaybookSearch', () => ({
  usePlaybookSearch: () => [],
}));

vi.mock('@/features/agent/hooks/useInputToken', () => ({
  useInputToken: () => ({
    stage: mocks.tokenStage,
    typeResults: mocks.typeResults,
    skillResults: [],
    toolResults: [],
    commandResults: [],
    onInputChange: mocks.onTokenInputChange,
    onTypeSelect: vi.fn(),
    onArgSelect: vi.fn(),
    onDismiss: vi.fn(),
  }),
}));

vi.mock('@/hooks/useTextareaAutosize', () => ({
  useTextareaAutosize: vi.fn(),
}));

vi.mock('@/features/agent/hooks/useAgentFileAttachment', () => ({
  useAgentFileAttachment: () => ({
    pendingFiles: mocks.pendingFiles,
    commitPendingFiles: mocks.commitPendingFiles,
    clearPendingFiles: mocks.clearPendingFiles,
    isAttachmentLoading: false,
    attachFiles: mocks.attachFiles,
    handleFileAttachment: mocks.handleFileAttachment,
    removeFile: mocks.removeFile,
    processFileDrop: mocks.processFileDrop,
    validateFiles: mocks.validateFiles,
    refetchSessionFiles: mocks.refetchSessionFiles,
    maxAttachmentSizeMB: 50,
  }),
}));

vi.mock('@/features/agent/hooks/useChatSubmit', () => ({
  useChatSubmit: () => ({
    input: mocks.input,
    setInput: mocks.setInput,
    isSubmitting: mocks.isSubmitting,
    handleSubmit: mocks.handleSubmit,
  }),
}));

// #3890: the composer voice hook reads the mic device from settings.
vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { voice: { micDeviceId: null } },
  }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

vi.mock('@/components/ui', () => ({
  Button: ({
    children,
    ...props
  }: React.ButtonHTMLAttributes<HTMLButtonElement>) => (
    <button {...props}>{children}</button>
  ),
  FileAttachment: (props: Record<string, unknown>) => {
    fileAttachmentProps.current = props;
    return <div data-testid="file-attachment" />;
  },
  Tooltip: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipTrigger: ({ children }: { children: ReactNode; asChild?: boolean }) => (
    <>{children}</>
  ),
  TooltipContent: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

// #3862: state-aware Ctrl/⌘+Enter promotion and the queue-button badge.
describe('Ctrl/⌘+Enter promote shortcut (#3862)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    fileAttachmentProps.current = null;
    mocks.workflowStatus = 'idle';
    mocks.executionMode = 'safe';
    mocks.isSubmitting = false;
    mocks.isSessionLoading = false;
    mocks.input = '';
    mocks.pendingApprovals = [];
    mocks.pendingUserPrompt = null;
    mocks.pendingQueue = [];
    mocks.pendingFiles = [];
    mocks.composerPrefill = null;
    mocks.messages = [];
    mocks.tokenStage = { kind: 'idle' };
    mocks.typeResults = [];
    mocks.isCompacting.mockReturnValue(false);
    vi.mocked(toast.info).mockClear();
    vi.mocked(toast.error).mockClear();
  });

  function textarea(): HTMLElement {
    return screen.getByLabelText('agent.input.ariaLabel');
  }

  function queued(id: string, tier: 'idle' | 'immediate') {
    return { message: { id }, tier };
  }

  it('promotes the oldest Tier 1 item while busy, skipping Tier 2', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [
      queued('m1', 'immediate'),
      queued('m2', 'idle'),
      queued('m3', 'idle'),
    ];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).toHaveBeenCalledTimes(1);
    expect(mocks.setPendingPromptTier).toHaveBeenCalledWith(
      'm2',
      'immediate',
    );
  });

  it('promotes while the workflow is queued', () => {
    mocks.workflowStatus = 'queued';
    mocks.pendingQueue = [queued('m1', 'idle')];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).toHaveBeenCalledWith(
      'm1',
      'immediate',
    );
  });

  it('accepts Cmd+Enter (metaKey)', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', metaKey: true });

    expect(mocks.setPendingPromptTier).toHaveBeenCalledWith(
      'm1',
      'immediate',
    );
  });

  it('is a no-op when every queued item is already Tier 2', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'immediate')];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).not.toHaveBeenCalled();
  });

  it('is a no-op when the queue is empty', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).not.toHaveBeenCalled();
  });

  it('ignores a second press while the first promote is in flight', async () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle'), queued('m2', 'idle')];
    let resolvePromote: (() => void) | undefined;
    mocks.setPendingPromptTier.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolvePromote = resolve;
        }),
    );

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvePromote?.();
    });
  });

  it('toasts the tierUpdateFailed key when the promote IPC rejects', async () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];
    mocks.setPendingPromptTier.mockRejectedValueOnce(new Error('ipc failed'));

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    await vi.waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith(
        'agent.pendingQueue.tierUpdateFailed',
      );
    });
  });

  it('resumes a paused workflow on Ctrl+Enter with an empty draft', () => {
    mocks.workflowStatus = 'paused';
    mocks.input = '';

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.resume).toHaveBeenCalledTimes(1);
    expect(mocks.handleSubmit).not.toHaveBeenCalled();
  });

  it('submits a paused workflow draft without resuming', () => {
    mocks.workflowStatus = 'paused';
    mocks.input = 'draft to continue';

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.handleSubmit).toHaveBeenCalledTimes(1);
    expect(mocks.resume).not.toHaveBeenCalled();
  });

  it('does nothing on Ctrl+Enter when a paused draft cannot be sent', () => {
    mocks.workflowStatus = 'paused';
    mocks.input = 'draft';
    // isSendDisabled with content present: no submit, and no resume
    // fall-through either.
    mocks.isSessionLoading = true;

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.handleSubmit).not.toHaveBeenCalled();
    expect(mocks.resume).not.toHaveBeenCalled();
  });

  it('submits like Enter when idle', () => {
    mocks.workflowStatus = 'idle';
    mocks.input = 'hello';

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.handleSubmit).toHaveBeenCalledTimes(1);
  });

  it('submits like Enter during compaction-only work', () => {
    mocks.workflowStatus = 'idle';
    mocks.isCompacting.mockReturnValue(true);
    mocks.input = 'hello';

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.handleSubmit).toHaveBeenCalledTimes(1);
  });

  it('ignores Ctrl+Enter during IME composition', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];
    mocks.input = 'hello';

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), {
      key: 'Enter',
      ctrlKey: true,
      isComposing: true,
    });

    expect(mocks.setPendingPromptTier).not.toHaveBeenCalled();
    expect(mocks.handleSubmit).not.toHaveBeenCalled();
  });

  it('does not promote on Ctrl+Alt+Enter', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), {
      key: 'Enter',
      ctrlKey: true,
      altKey: true,
    });

    expect(mocks.setPendingPromptTier).not.toHaveBeenCalled();
  });

  it('lets the open token dropdown consume Ctrl+Enter', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];
    mocks.tokenStage = { kind: 'typing' };
    mocks.typeResults = [{ name: 'skill', label: 'skill' }];

    render(<AgentChatInput />);
    fireEvent.keyDown(textarea(), { key: 'Enter', ctrlKey: true });

    expect(mocks.setPendingPromptTier).not.toHaveBeenCalled();
    expect(mocks.handleSubmit).not.toHaveBeenCalled();
  });

  it('shows the promote micro-badge while busy with a Tier 1 item waiting', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'idle')];

    render(<AgentChatInput />);

    expect(screen.getByTestId('promote-micro-badge')).toBeInTheDocument();
  });

  it('hides the promote micro-badge when every item is Tier 2', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingQueue = [queued('m1', 'immediate')];

    render(<AgentChatInput />);

    expect(screen.queryByTestId('promote-micro-badge')).not.toBeInTheDocument();
  });

  it('hides the promote micro-badge during compaction-only work', () => {
    mocks.workflowStatus = 'idle';
    mocks.isCompacting.mockReturnValue(true);
    mocks.pendingQueue = [queued('m1', 'idle')];

    render(<AgentChatInput />);

    expect(screen.queryByTestId('promote-micro-badge')).not.toBeInTheDocument();
  });
});
