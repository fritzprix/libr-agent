import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { AgentChatInput } from '../AgentChatInput';
import {
  recordVoiceClip,
  stopVoiceRecording,
  onVoiceLevel,
  type VoiceRecordClip,
} from '@/lib/backend/voice';

const mocks = vi.hoisted(() => ({
  sendChatText: vi.fn(),
  handleSubmit: vi.fn((e?: Event) => e?.preventDefault?.()),
  setInput: vi.fn(),
  input: '',
  isProxyReady: true,
  isSessionLoading: false,
  cancel: vi.fn(),
  workflowStatus: 'idle',
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

vi.mock('sonner', () => ({
  toast: { info: vi.fn(), error: vi.fn() },
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({
    session: { id: 'session-1', assistant: { id: 'assistant-1' } },
    messages: [],
    executionMode: 'safe',
    isProxyReady: mocks.isProxyReady,
    pendingApprovals: [],
    pendingUserPrompt: null,
    runtimeState: { servers: [] },
  }),
  useAgentSessionActions: () => ({
    clearSessionHistory: vi.fn(),
    applyExecutionMode: vi.fn(),
  }),
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    isSessionLoading: mocks.isSessionLoading,
    workflowStatus: mocks.workflowStatus,
    pendingQueue: [],
    composerPrefill: null,
  }),
  useAgentChatActions: () => ({
    submit: vi.fn(),
    cancel: mocks.cancel,
    resume: vi.fn(),
    cancelPendingPrompt: vi.fn(),
    setPendingPromptTier: vi.fn(),
    editUserMessage: vi.fn(),
    exitMessageEdit: vi.fn(),
  }),
}));

vi.mock('@/context/LLMServiceContext', () => ({
  useLLMService: () => ({ isCompacting: () => false }),
}));

vi.mock('@/context/DnDContext', () => ({
  useDnDContext: () => ({ subscribe: () => () => undefined }),
}));

vi.mock('@/features/agent/hooks/useScopedSkills', () => ({
  useScopedSkills: () => ({ skills: [], refresh: vi.fn() }),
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
    stage: { kind: 'idle' },
    typeResults: [],
    skillResults: [],
    toolResults: [],
    commandResults: [],
    onInputChange: vi.fn(),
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
    pendingFiles: [],
    commitPendingFiles: vi.fn(),
    clearPendingFiles: vi.fn(),
    isAttachmentLoading: false,
    attachFiles: vi.fn(),
    handleFileAttachment: vi.fn(),
    removeFile: vi.fn(),
    processFileDrop: vi.fn(),
    validateFiles: () => true,
    refetchSessionFiles: vi.fn(),
    maxAttachmentSizeMB: 50,
  }),
}));

vi.mock('@/features/agent/hooks/useChatSubmit', () => ({
  useChatSubmit: () => ({
    input: mocks.input,
    setInput: mocks.setInput,
    isSubmitting: false,
    handleSubmit: mocks.handleSubmit,
    sendChatText: mocks.sendChatText,
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({ value: { voice: { micDeviceId: 'mic-1' } } }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

vi.mock('@/lib/backend/voice', () => ({
  recordVoiceClip: vi.fn(),
  stopVoiceRecording: vi.fn(() => Promise.resolve()),
  onVoiceLevel: vi.fn(() => Promise.resolve(() => undefined)),
  finishVoiceListening: vi.fn(() => Promise.resolve()),
  cancelVoiceConverse: vi.fn(() => Promise.resolve()),
}));

vi.mock('@/components/ui', () => ({
  Button: ({
    children,
    ...props
  }: React.ButtonHTMLAttributes<HTMLButtonElement>) => (
    <button {...props}>{children}</button>
  ),
  FileAttachment: () => <div data-testid="file-attachment" />,
  Tooltip: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipTrigger: ({
    children,
  }: {
    children: ReactNode;
    asChild?: boolean;
  }) => <>{children}</>,
  TooltipContent: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
}));

function micButton() {
  return screen.getByLabelText('agent.voice.recordAriaLabel');
}

describe('AgentChatInput voice input (#3890)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.isProxyReady = true;
    mocks.isSessionLoading = false;
    mocks.input = '';
    mocks.workflowStatus = 'idle';
    vi.mocked(onVoiceLevel).mockImplementation(() =>
      Promise.resolve(() => undefined),
    );
  });

  it('shows an enabled mic button and starts recording on click', async () => {
    vi.mocked(recordVoiceClip).mockReturnValue(new Promise(() => undefined));

    render(<AgentChatInput />);

    const mic = micButton();
    expect(mic).toBeInTheDocument();
    expect(mic).not.toBeDisabled();
    expect(mic).toHaveAttribute('aria-pressed', 'false');

    fireEvent.click(mic);

    await waitFor(() =>
      expect(recordVoiceClip).toHaveBeenCalledWith('mic-1', true),
    );
    expect(
      screen.getByLabelText('agent.voice.stopAriaLabel'),
    ).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByTestId('voice-recording-indicator')).toBeInTheDocument();
    expect(
      screen.getByLabelText('agent.voice.cancelAriaLabel'),
    ).toBeInTheDocument();
  });

  it('re-click finishes the clip and auto-sends the marker text with audio', async () => {
    let resolveClip!: (value: VoiceRecordClip) => void;
    vi.mocked(recordVoiceClip).mockReturnValue(
      new Promise<VoiceRecordClip>((resolve) => {
        resolveClip = resolve;
      }),
    );

    render(<AgentChatInput />);

    fireEvent.click(micButton());
    await waitFor(() => expect(recordVoiceClip).toHaveBeenCalled());
    fireEvent.click(screen.getByLabelText('agent.voice.stopAriaLabel'));

    expect(stopVoiceRecording).toHaveBeenCalledWith('finish');

    await act(async () => {
      resolveClip({
        status: 'ok',
        transcript: ' hi ',
        wavBase64: 'WAVDATA',
      });
    });

    await waitFor(() => expect(mocks.sendChatText).toHaveBeenCalledTimes(1));
    expect(mocks.sendChatText).toHaveBeenCalledWith(
      '[voice input]: hi',
      [{ type: 'audio', data: 'WAVDATA', mimeType: 'audio/wav' }],
      { preserveInput: true },
    );
  });

  it('the cancel button discards the recording without sending', async () => {
    let resolveClip!: (value: VoiceRecordClip) => void;
    vi.mocked(recordVoiceClip).mockReturnValue(
      new Promise<VoiceRecordClip>((resolve) => {
        resolveClip = resolve;
      }),
    );

    render(<AgentChatInput />);

    fireEvent.click(micButton());
    await waitFor(() => expect(recordVoiceClip).toHaveBeenCalled());
    fireEvent.click(screen.getByLabelText('agent.voice.cancelAriaLabel'));

    expect(stopVoiceRecording).toHaveBeenCalledWith('cancel');

    await act(async () => {
      resolveClip({ status: 'cancelled', transcript: null, wavBase64: '' });
    });

    await waitFor(() =>
      expect(
        screen.queryByTestId('voice-recording-indicator'),
      ).not.toBeInTheDocument(),
    );
    expect(mocks.sendChatText).not.toHaveBeenCalled();
  });

  it('Escape discards the recording without touching the workflow', async () => {
    vi.mocked(recordVoiceClip).mockReturnValue(new Promise(() => undefined));

    render(<AgentChatInput />);

    fireEvent.click(micButton());
    await waitFor(() => expect(recordVoiceClip).toHaveBeenCalled());

    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });

    expect(stopVoiceRecording).toHaveBeenCalledWith('cancel');
    // The workflow is idle: Escape must not have cancelled a run.
    expect(mocks.cancel).not.toHaveBeenCalled();
    expect(mocks.sendChatText).not.toHaveBeenCalled();
  });

  it('disables the mic while the session proxy is not ready', () => {
    mocks.isProxyReady = false;

    render(<AgentChatInput />);

    expect(micButton()).toBeDisabled();
  });

  it('disables the mic while the session is hydrating', () => {
    mocks.isSessionLoading = true;

    render(<AgentChatInput />);

    expect(micButton()).toBeDisabled();
  });
});