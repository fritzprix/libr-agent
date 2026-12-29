import { createEvent, fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import type { ReactNode } from 'react';
import { act } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentChatInput } from '../AgentChatInput';
import {
  AGENT_ATTACHMENT_PICKER_ACCEPT,
  isAttachmentAcceptablePath,
} from '@/features/agent/lib/attachment-picker';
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

describe('AgentChatInput', () => {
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
  });

  it('does not show Cancel while idle even if a slash command is submitting', () => {
    mocks.workflowStatus = 'idle';
    mocks.isSubmitting = true;
    mocks.isSessionLoading = true;

    render(<AgentChatInput />);

    expect(
      screen.queryByLabelText('agent.input.cancelAriaLabel'),
    ).not.toBeInTheDocument();
  });

  it('shows Cancel when the workflow is busy', () => {
    mocks.workflowStatus = 'busy';

    render(<AgentChatInput />);

    expect(
      screen.getByLabelText('agent.input.cancelAriaLabel'),
    ).toBeInTheDocument();
  });

  it('shows Cancel when the workflow is queued', () => {
    mocks.workflowStatus = 'queued';

    render(<AgentChatInput />);

    expect(
      screen.getByLabelText('agent.input.cancelAriaLabel'),
    ).toBeInTheDocument();
  });

  it('shows the attach-to-next-message hint while busy with pending files', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingFiles = [{ filename: 'notes.txt' }];

    render(<AgentChatInput />);

    expect(screen.getByText('agent.input.busyAttachHint')).toBeInTheDocument();
  });

  it('hides the attach-to-next-message hint while idle even with pending files', () => {
    mocks.pendingFiles = [{ filename: 'notes.txt' }];

    render(<AgentChatInput />);

    expect(
      screen.queryByText('agent.input.busyAttachHint'),
    ).not.toBeInTheDocument();
  });

  it('shows a Queue submit affordance while busy and clicking it submits through the same path', () => {
    // #3560: while busy the send button is replaced by Cancel, so mouse-only
    // users need a visible click target to queue the message they typed.
    mocks.workflowStatus = 'busy';
    mocks.input = 'follow-up question';

    render(<AgentChatInput />);

    const queue = screen.getByLabelText('agent.input.queueAriaLabel');
    expect(queue).toBeInTheDocument();
    expect(queue).toHaveAttribute('type', 'submit');
    expect(
      screen.getByLabelText('agent.input.cancelAriaLabel'),
    ).toBeInTheDocument();

    fireEvent.click(queue);

    expect(mocks.handleSubmit).toHaveBeenCalledTimes(1);
  });

  it('disables the Queue affordance while busy when there is no content', () => {
    mocks.workflowStatus = 'busy';

    render(<AgentChatInput />);

    const matches = screen.getAllByLabelText('agent.input.queueAriaLabel');
    const button = matches.find((element) => element.tagName === 'BUTTON');
    expect(button).toBeDefined();
    expect(button).toBeDisabled();
  });

  it('cancels the active workflow when Escape is pressed', async () => {
    mocks.workflowStatus = 'busy';

    render(<AgentChatInput />);

    const event = createEvent.keyDown(window, { key: 'Escape' });
    await act(async () => {
      fireEvent(window, event);
    });

    expect(event.defaultPrevented).toBe(true);
    expect(mocks.cancel).toHaveBeenCalledTimes(1);
  });

  it('cancels while the chat textarea is focused', async () => {
    mocks.workflowStatus = 'busy';

    render(<AgentChatInput />);

    const textarea = screen.getByLabelText('agent.input.ariaLabel');
    await act(async () => {
      fireEvent.keyDown(textarea, { key: 'Escape' });
    });

    expect(mocks.cancel).toHaveBeenCalledTimes(1);
  });

  it('does not cancel while Escape is used in another editable target', () => {
    mocks.workflowStatus = 'busy';

    render(
      <>
        <input aria-label="other-input" />
        <AgentChatInput />
      </>,
    );

    const input = screen.getByLabelText('other-input');
    fireEvent.keyDown(input, { key: 'Escape' });

    expect(mocks.cancel).not.toHaveBeenCalled();
  });

  it('does not cancel while an approval or interactive prompt is pending', () => {
    mocks.workflowStatus = 'busy';
    mocks.pendingApprovals = [{ toolCallId: 'approval-1' }];

    render(<AgentChatInput />);
    fireEvent.keyDown(window, { key: 'Escape' });

    expect(mocks.cancel).not.toHaveBeenCalled();
  });

  it('does not cancel during compaction-only work', () => {
    mocks.isCompacting.mockReturnValue(true);

    render(<AgentChatInput />);
    fireEvent.keyDown(window, { key: 'Escape' });

    expect(mocks.cancel).not.toHaveBeenCalled();
  });

  it('does not cancel while a modal dialog is open', () => {
    mocks.workflowStatus = 'busy';
    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    document.body.appendChild(dialog);

    render(<AgentChatInput />);
    fireEvent.keyDown(window, { key: 'Escape' });

    expect(mocks.cancel).not.toHaveBeenCalled();
    dialog.remove();
  });

  it('does not issue duplicate cancellation requests', async () => {
    let resolveCancel: (() => void) | undefined;
    mocks.workflowStatus = 'busy';
    mocks.cancel.mockReturnValue(
      new Promise<void>((resolve) => {
        resolveCancel = resolve;
      }),
    );

    render(<AgentChatInput />);
    await act(async () => {
      fireEvent.keyDown(window, { key: 'Escape' });
      fireEvent.keyDown(window, { key: 'Escape' });
    });

    expect(mocks.cancel).toHaveBeenCalledTimes(1);
    await act(async () => {
      resolveCancel?.();
    });
  });

  it('explains when cancellation stopped a workspace process', async () => {
    mocks.workflowStatus = 'busy';
    mocks.cancel.mockResolvedValue({
      outcome: 'processStopped',
      stoppedResources: 1,
    });

    render(<AgentChatInput />);

    await act(async () => {
      fireEvent.click(screen.getByLabelText('agent.input.cancelAriaLabel'));
    });

    expect(toast.info).toHaveBeenCalledWith(
      'agent.input.cancelOutcome.processStopped',
    );
  });

  it('passes the explicit agent attachment accept policy to the picker', () => {
    render(<AgentChatInput />);

    expect(fileAttachmentProps.current).toMatchObject({
      accept: AGENT_ATTACHMENT_PICKER_ACCEPT,
    });
  });

  it('attaches pasted images from clipboard items', () => {
    render(<AgentChatInput />);

    const textarea = screen.getByLabelText('agent.input.ariaLabel');
    const imageFile = new File(['image-bytes'], 'clipboard.png', {
      type: 'image/png',
    });
    const pasteEvent = createEvent.paste(textarea);

    Object.defineProperty(pasteEvent, 'clipboardData', {
      value: {
        items: [
          {
            kind: 'file',
            type: 'image/png',
            getAsFile: () => imageFile,
          },
        ],
        files: [],
        getData: vi.fn(() => ''),
      },
    });

    fireEvent(textarea, pasteEvent);

    expect(pasteEvent.defaultPrevented).toBe(true);
    expect(mocks.attachFiles).toHaveBeenCalledWith([imageFile]);
  });

  it('preserves pasted text while attaching clipboard images', () => {
    render(<AgentChatInput />);

    const textarea = screen.getByLabelText('agent.input.ariaLabel');
    const imageFile = new File(['image-bytes'], 'clipboard.png', {
      type: 'image/png',
    });
    const pasteEvent = createEvent.paste(textarea);

    Object.defineProperty(pasteEvent, 'clipboardData', {
      value: {
        items: [
          {
            kind: 'file',
            type: 'image/png',
            getAsFile: () => imageFile,
          },
        ],
        files: [],
        getData: vi.fn((type: string) =>
          type === 'text/plain' ? 'pasted text' : '',
        ),
      },
    });

    fireEvent(textarea, pasteEvent);

    expect(mocks.setInput).toHaveBeenCalledWith('pasted text');
    expect(mocks.onTokenInputChange).toHaveBeenCalledWith('pasted text', 11);
    expect(mocks.attachFiles).toHaveBeenCalledWith([imageFile]);
  });

  it('ignores non-image paste payloads', () => {
    render(<AgentChatInput />);

    const textarea = screen.getByLabelText('agent.input.ariaLabel');
    const pasteEvent = createEvent.paste(textarea);

    Object.defineProperty(pasteEvent, 'clipboardData', {
      value: {
        items: [
          {
            kind: 'string',
            type: 'text/plain',
            getAsFile: () => null,
          },
        ],
        files: [],
        getData: vi.fn(() => 'plain text'),
      },
    });

    fireEvent(textarea, pasteEvent);

    expect(pasteEvent.defaultPrevented).toBe(false);
    expect(mocks.attachFiles).not.toHaveBeenCalled();
    expect(mocks.setInput).not.toHaveBeenCalled();
  });

  it('falls back to clipboard files when items are unavailable', () => {
    render(<AgentChatInput />);

    const textarea = screen.getByLabelText('agent.input.ariaLabel');
    const imageFile = new File(['image-bytes'], 'clipboard.png', {
      type: 'image/png',
    });
    const pasteEvent = createEvent.paste(textarea);

    Object.defineProperty(pasteEvent, 'clipboardData', {
      value: {
        items: [],
        files: [imageFile],
        getData: vi.fn(() => ''),
      },
    });

    fireEvent(textarea, pasteEvent);

    expect(mocks.attachFiles).toHaveBeenCalledWith([imageFile]);
  });

  it('renders the YOLO pill in normal flow so it cannot overlap the strips above', () => {
    mocks.executionMode = 'yolo';

    render(<AgentChatInput />);

    const pill = screen.getByText(/agent\.chat\.yoloModeActive/);
    expect(pill.className).not.toMatch(/absolute|-top-\d/);
    // #3577: the mode pill is static (the infinite pulse was dropped) and
    // 11px so the mode label stays readable.
    expect(pill.className).not.toContain('animate-pulse');
    expect(pill.className).toContain('text-[11px]');
    expect(pill.className).toContain('bg-amber-500/10');
  });

  it('renders the Full Auto pill in normal flow so it cannot overlap the strips above', () => {
    mocks.executionMode = 'unsafe';

    render(<AgentChatInput />);

    const pill = screen.getByText(/agent\.chat\.fullAutoModeActive/);
    expect(pill.className).not.toMatch(/absolute|-top-\d/);
    // #3577: the mode pill is static (the infinite pulse was dropped) and
    // 11px so the mode label stays readable.
    expect(pill.className).not.toContain('animate-pulse');
    expect(pill.className).toContain('text-[11px]');
    expect(pill.className).toContain('bg-indigo-500/10');
  });

  // #3564: drag-over runs the real accept list through the hook's
  // validation, so an unsupported file lights the invalid drop state and
  // an accepted file the valid one.
  it('shows the invalid drop state when dragging an unsupported file', () => {
    mocks.validateFiles.mockImplementation((paths: string[]) =>
      paths.every((path) => isAttachmentAcceptablePath(path)),
    );

    render(<AgentChatInput />);

    act(() => {
      mocks.dndHandler?.('drag-over', { paths: ['/tmp/archive.zip'] });
    });

    expect(
      screen.getByPlaceholderText('agent.input.placeholderDropInvalid'),
    ).toBeInTheDocument();
    // #3605: the snapshot runner gates on these attributes.
    expect(screen.getByTestId('agent-chat-input')).toHaveAttribute(
      'data-drag-state',
      'invalid',
    );
  });

  it('shows the valid drop state when dragging an accepted file', () => {
    mocks.validateFiles.mockImplementation((paths: string[]) =>
      paths.every((path) => isAttachmentAcceptablePath(path)),
    );

    render(<AgentChatInput />);

    act(() => {
      mocks.dndHandler?.('drag-over', { paths: ['/tmp/notes.md'] });
    });

    expect(
      screen.getByPlaceholderText('agent.input.placeholderDropValid'),
    ).toBeInTheDocument();
    // #3605: the snapshot runner gates on these attributes.
    expect(screen.getByTestId('agent-chat-input')).toHaveAttribute(
      'data-drag-state',
      'valid',
    );
  });

  // #3573: the composer textarea must carry combobox semantics toward the
  // @// suggestion listbox so screen readers announce its state.
  it('exposes combobox state on the textarea while the dropdown is open', () => {
    mocks.tokenStage = { kind: 'typing-type' };
    mocks.typeResults = [
      { name: 'file', label: '@file' },
      { name: 'tool', label: '@tool' },
    ];

    render(<AgentChatInput />);

    const textarea = screen.getByRole('textbox');
    expect(textarea).toHaveAttribute('aria-expanded', 'true');
    expect(textarea).toHaveAttribute('aria-controls', 'input-token-listbox');
    expect(textarea).toHaveAttribute(
      'aria-activedescendant',
      'input-token-listbox-option-0',
    );
    expect(textarea).toHaveAttribute(
      'aria-describedby',
      'agent-chat-input-keyboard-hints',
    );
    expect(document.getElementById('agent-chat-input-keyboard-hints')).not.toBeNull();
  });

  it('announces the highlighted option and follows arrow-key navigation', () => {
    mocks.tokenStage = { kind: 'typing-type' };
    mocks.typeResults = [
      { name: 'file', label: '@file' },
      { name: 'tool', label: '@tool' },
    ];

    render(<AgentChatInput />);

    const textarea = screen.getByRole('textbox');
    fireEvent.keyDown(textarea, { key: 'ArrowDown' });
    expect(textarea).toHaveAttribute(
      'aria-activedescendant',
      'input-token-listbox-option-1',
    );
    expect(
      document.getElementById('input-token-listbox-option-1'),
    ).toHaveAttribute('aria-selected', 'true');
  });

  it('reports closed combobox state when the dropdown is not open', () => {
    render(<AgentChatInput />);

    const textarea = screen.getByRole('textbox');
    expect(textarea).toHaveAttribute('aria-expanded', 'false');
    expect(textarea).not.toHaveAttribute('aria-controls');
    expect(textarea).not.toHaveAttribute('aria-activedescendant');
  });

  // #3753: edit-and-rerun. When the composer prefill carries an
  // editingMessageId, the composer shows an edit banner whose Cancel button
  // (or Escape while idle) leaves edit mode and restores the pre-edit text.
  describe('message edit mode (#3753)', () => {
    it('shows the edit banner and applies the prefilled text in edit mode', () => {
      mocks.composerPrefill = {
        seq: 1,
        text: 'rewritten prompt',
        editingMessageId: 'msg-1',
      };
      mocks.messages = [{ id: 'msg-1' }];

      render(<AgentChatInput />);

      expect(screen.getByTestId('message-edit-banner')).toBeInTheDocument();
      expect(
        screen.getByRole('button', { name: 'agent.input.editingCancel' }),
      ).toBeInTheDocument();
      // The prefill effect writes the edited text into the composer.
      expect(mocks.setInput).toHaveBeenCalledWith('rewritten prompt');
    });

    it('hides the edit banner when not editing a message', () => {
      render(<AgentChatInput />);

      expect(
        screen.queryByTestId('message-edit-banner'),
      ).not.toBeInTheDocument();
    });

    it('hides the edit banner for a plain prefill without an editing id', () => {
      mocks.composerPrefill = { seq: 1, text: 'draft text' };

      render(<AgentChatInput />);

      expect(
        screen.queryByTestId('message-edit-banner'),
      ).not.toBeInTheDocument();
      expect(mocks.setInput).toHaveBeenCalledWith('draft text');
    });

    it('hides the banner when the edited message is no longer in the list', () => {
      // #3754 S1.1: the banner gates on the resolved message, so a stale
      // editingMessageId never claims edit mode while the submit target
      // falls back to appending a new message.
      mocks.composerPrefill = {
        seq: 1,
        text: 'rewritten prompt',
        editingMessageId: 'msg-gone',
      };
      mocks.messages = [];

      render(<AgentChatInput />);

      expect(
        screen.queryByTestId('message-edit-banner'),
      ).not.toBeInTheDocument();
    });

    it('exits edit mode from the Cancel button without cancelling a workflow', () => {
      mocks.composerPrefill = {
        seq: 1,
        text: 'rewritten prompt',
        editingMessageId: 'msg-1',
      };
      mocks.messages = [{ id: 'msg-1' }];

      render(<AgentChatInput />);

      fireEvent.click(screen.getByTestId('message-edit-cancel'));

      expect(mocks.exitMessageEdit).toHaveBeenCalledTimes(1);
      expect(mocks.cancel).not.toHaveBeenCalled();
      // The pre-edit text (empty at mount) is restored into the composer.
      expect(mocks.setInput).toHaveBeenLastCalledWith('');
    });

    it('exits edit mode on Escape while the workflow is idle', async () => {
      mocks.composerPrefill = {
        seq: 1,
        text: 'rewritten prompt',
        editingMessageId: 'msg-1',
      };
      mocks.messages = [{ id: 'msg-1' }];
      mocks.workflowStatus = 'idle';

      render(<AgentChatInput />);

      const event = createEvent.keyDown(window, { key: 'Escape' });
      await act(async () => {
        fireEvent(window, event);
      });

      expect(mocks.exitMessageEdit).toHaveBeenCalledTimes(1);
      expect(mocks.cancel).not.toHaveBeenCalled();
    });

    it('keeps Escape as workflow-cancel while a workflow runs in edit mode', async () => {
      mocks.composerPrefill = {
        seq: 1,
        text: 'rewritten prompt',
        editingMessageId: 'msg-1',
      };
      mocks.messages = [{ id: 'msg-1' }];
      mocks.workflowStatus = 'busy';

      render(<AgentChatInput />);

      const event = createEvent.keyDown(window, { key: 'Escape' });
      await act(async () => {
        fireEvent(window, event);
      });

      expect(mocks.cancel).toHaveBeenCalledTimes(1);
      expect(mocks.exitMessageEdit).not.toHaveBeenCalled();
    });
  });

  // #3862: state-aware Ctrl/⌘+Enter promotion and the queue-button badge.
  describe('Ctrl/⌘+Enter promote shortcut (#3862)', () => {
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
});
