import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import enCommon from '@/locales/en/common.json';
import koCommon from '@/locales/ko/common.json';
import type { AttachmentReference, Message } from '@/models/chat';
import { useChatSubmit } from '../useChatSubmit';

const mockState = vi.hoisted(() => ({
  submit: vi.fn(),
  commitPendingFiles: vi.fn(),
  clearPendingFiles: vi.fn(),
  refetchSessionFiles: vi.fn(),
  onSubmitted: vi.fn(),
  onClearSession: vi.fn(),
  toastError: vi.fn(),
  toastSuccess: vi.fn(),
  safeInvoke: vi.fn(),
  lang: 'en' as 'en' | 'ko',
}));

vi.mock('@paralleldrive/cuid2', () => ({
  createId: () => 'msg-test',
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: {
      maxInputContext: 10,
    },
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    error: mockState.toastError,
    success: mockState.toastSuccess,
  },
}));

vi.mock('react-i18next', async () => {
  const { default: en } = await import('@/locales/en/common.json');
  const { default: ko } = await import('@/locales/ko/common.json');
  return {
    useTranslation: () => ({
      // Resolves keys against the real locale files (#3404) so tests can
      // assert the exact toast text users see in each language.
      t: (key: string, fallback?: string) => {
        const dict = mockState.lang === 'ko' ? ko : en;
        const value = key.split('.').reduce<unknown>(
          (acc, part) =>
            acc && typeof acc === 'object'
              ? (acc as Record<string, unknown>)[part]
              : undefined,
          dict,
        );
        return typeof value === 'string' ? value : (fallback ?? key);
      },
    }),
  };
});

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: (...args: unknown[]) => mockState.safeInvoke(...args),
}));

describe('useChatSubmit', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockState.lang = 'en';
    mockState.commitPendingFiles.mockResolvedValue([]);
    mockState.submit.mockResolvedValue(undefined);
    mockState.safeInvoke.mockResolvedValue({
      success: true,
      message: 'cleared',
    });
  });

  it('blocks an obvious oversize first input before submit', async () => {
    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: false,
        onSubmitted: mockState.onSubmitted,
      }),
    );

    act(() => {
      result.current.setInput('x'.repeat(21));
    });

    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.chat.firstInputTooLarge,
    );
    expect(mockState.submit).not.toHaveBeenCalled();
    expect(mockState.commitPendingFiles).not.toHaveBeenCalled();
    expect(result.current.input).toBe('x'.repeat(21));
  });

  it('allows large input once the session already has persisted messages', async () => {
    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: true,
      }),
    );

    act(() => {
      result.current.setInput('x'.repeat(11));
    });

    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).not.toHaveBeenCalled();
    expect(mockState.submit).toHaveBeenCalledTimes(1);
  });

  it('blocks non-command submit while proxy is not ready', async () => {
    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: false,
        isProxyReady: false,
      }),
    );

    act(() => {
      result.current.setInput('hello');
    });

    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.input.proxyNotReadyToast,
    );
    expect(mockState.submit).not.toHaveBeenCalled();
    expect(result.current.input).toBe('hello');
  });

  it('allows submit once proxy is ready', async () => {
    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: false,
        isProxyReady: true,
      }),
    );

    act(() => {
      result.current.setInput('hello');
    });

    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).not.toHaveBeenCalled();
    expect(mockState.submit).toHaveBeenCalledTimes(1);
  });

  it('clears session history optimistically for /clear before invoke resolves', async () => {
    let resolveInvoke:
      | ((value: { success: boolean; message: string }) => void)
      | undefined;
    mockState.safeInvoke.mockImplementation(
      () =>
        new Promise<{ success: boolean; message: string }>((resolve) => {
          resolveInvoke = resolve;
        }),
    );

    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: true,
        onClearSession: mockState.onClearSession,
      }),
    );

    act(() => {
      result.current.setInput('/clear');
    });

    let submitPromise: Promise<void> | undefined;
    act(() => {
      submitPromise = result.current.handleSubmit();
    });

    expect(mockState.onClearSession).toHaveBeenCalledTimes(1);
    expect(mockState.clearPendingFiles).toHaveBeenCalledTimes(1);
    expect(mockState.safeInvoke).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveInvoke?.({ success: true, message: 'Session cleared' });
      await submitPromise;
    });

    expect(mockState.toastSuccess).toHaveBeenCalledWith('Session cleared');
    expect(mockState.onClearSession).toHaveBeenCalledTimes(1);
  });

  it('executes /reload command without calling onClearSession', async () => {
    let resolveInvoke:
      | ((value: { success: boolean; message: string }) => void)
      | undefined;
    mockState.safeInvoke.mockImplementation(
      () =>
        new Promise<{ success: boolean; message: string }>((resolve) => {
          resolveInvoke = resolve;
        }),
    );

    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: true,
        onClearSession: mockState.onClearSession,
      }),
    );

    act(() => {
      result.current.setInput('/reload');
    });

    let submitPromise: Promise<void> | undefined;
    act(() => {
      submitPromise = result.current.handleSubmit();
    });

    expect(mockState.onClearSession).not.toHaveBeenCalled();
    expect(mockState.safeInvoke).toHaveBeenCalledWith('agent_execute_command', {
      sessionId: 'session-1',
      commandText: '/reload',
    });

    await act(async () => {
      resolveInvoke?.({
        success: true,
        message:
          'Session tools and workspace context reloaded. Conversation history kept.',
      });
      await submitPromise;
    });

    expect(mockState.toastSuccess).toHaveBeenCalledWith(
      'Session tools and workspace context reloaded. Conversation history kept.',
    );
    expect(mockState.onClearSession).not.toHaveBeenCalled();
  });

  it('ignores nested submit while a command invoke is in flight', async () => {
    let resolveInvoke:
      | ((value: { success: boolean; message: string }) => void)
      | undefined;
    mockState.safeInvoke.mockImplementation(
      () =>
        new Promise<{ success: boolean; message: string }>((resolve) => {
          resolveInvoke = resolve;
        }),
    );

    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: true,
        onClearSession: mockState.onClearSession,
      }),
    );

    act(() => {
      result.current.setInput('/clear');
    });

    let firstSubmit: Promise<void> | undefined;
    act(() => {
      firstSubmit = result.current.handleSubmit();
    });

    act(() => {
      result.current.setInput('/clear');
    });

    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.safeInvoke).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveInvoke?.({ success: true, message: 'Session cleared' });
      await firstSubmit;
    });
  });

  const baseProps = () => ({
    session: { id: 'session-1' },
    submit: mockState.submit,
    pendingFiles: [],
    commitPendingFiles: mockState.commitPendingFiles,
    clearPendingFiles: mockState.clearPendingFiles,
    refetchSessionFiles: mockState.refetchSessionFiles,
    hasPersistedMessages: true,
  });

  it('routes /plugin install to the approval flow instead of agent_execute_command', async () => {
    const onPluginInstall = vi.fn().mockResolvedValue(true);
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), onPluginInstall }),
    );

    act(() => {
      result.current.setInput('/plugin install https://github.com/o/r');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(onPluginInstall).toHaveBeenCalledWith('https://github.com/o/r');
    expect(mockState.safeInvoke).not.toHaveBeenCalled();
    expect(result.current.input).toBe('');
  });

  it('restores the input when /plugin install is not consumed', async () => {
    const onPluginInstall = vi.fn().mockResolvedValue(false);
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), onPluginInstall }),
    );

    act(() => {
      result.current.setInput('/plugin install https://github.com/o/r');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(result.current.input).toBe('/plugin install https://github.com/o/r');
  });

  it('sends /plugin list and /plugin uninstall through agent_execute_command', async () => {
    const onPluginInstall = vi.fn();
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), onPluginInstall }),
    );

    for (const command of ['/plugin list', '/plugin uninstall my-plugin']) {
      act(() => {
        result.current.setInput(command);
      });
      await act(async () => {
        await result.current.handleSubmit();
      });
    }

    expect(onPluginInstall).not.toHaveBeenCalled();
    expect(mockState.safeInvoke).toHaveBeenCalledTimes(2);
    expect(mockState.safeInvoke).toHaveBeenLastCalledWith(
      'agent_execute_command',
      { sessionId: 'session-1', commandText: '/plugin uninstall my-plugin' },
    );
  });

  it('sends an expanded plugin command as an ordinary chat message (#2922)', async () => {
    mockState.safeInvoke.mockResolvedValue({
      success: true,
      message: '',
      expandedPrompt: 'Run the demo with a b',
    });
    const { result } = renderHook(() => useChatSubmit(baseProps()));

    act(() => {
      result.current.setInput('/demo a b');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.submit).toHaveBeenCalledTimes(1);
    const message = mockState.submit.mock.calls[0][0];
    expect(message.content[0].text).toBe('Run the demo with a b');
    expect(mockState.toastSuccess).not.toHaveBeenCalled();
    expect(result.current.input).toBe('');
  });

  it('restores the typed plugin command when nothing was sent (#2922)', async () => {
    mockState.safeInvoke.mockResolvedValue({
      success: true,
      message: '',
      expandedPrompt: 'Run the demo with a b',
    });
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), isProxyReady: false }),
    );

    act(() => {
      result.current.setInput('/demo a b');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.input.proxyNotReadyToast,
    );
    expect(mockState.submit).not.toHaveBeenCalled();
    expect(result.current.input).toBe('/demo a b');
  });

  it('notifies onPluginCommandsChanged after reload and plugin commands (#2922)', async () => {
    const onPluginCommandsChanged = vi.fn();
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), onPluginCommandsChanged }),
    );

    for (const command of ['/reload', '/plugin uninstall my-plugin']) {
      act(() => {
        result.current.setInput(command);
      });
      await act(async () => {
        await result.current.handleSubmit();
      });
    }

    expect(onPluginCommandsChanged).toHaveBeenCalledTimes(2);
  });

  it('does not notify onPluginCommandsChanged for plain commands', async () => {
    const onPluginCommandsChanged = vi.fn();
    const { result } = renderHook(() =>
      useChatSubmit({ ...baseProps(), onPluginCommandsChanged }),
    );

    act(() => {
      result.current.setInput('/permission yolo');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(onPluginCommandsChanged).not.toHaveBeenCalled();
  });

  it('toasts the localized upload failure when committing pending files fails (#3404)', async () => {
    mockState.commitPendingFiles.mockRejectedValueOnce(
      new Error('upload failed'),
    );
    const { result } = renderHook(() =>
      useChatSubmit({
        ...baseProps(),
        pendingFiles: [
          { filename: 'a.txt' },
        ] as unknown as Parameters<typeof useChatSubmit>[0]['pendingFiles'],
      }),
    );

    act(() => {
      result.current.setInput('hello');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.chat.fileUploadFailed,
    );
    expect(mockState.submit).not.toHaveBeenCalled();
  });

  it('toasts the localized command failure fallback when a command fails (#3404)', async () => {
    mockState.safeInvoke.mockResolvedValueOnce({
      success: false,
      message: '',
    });
    const { result } = renderHook(() => useChatSubmit(baseProps()));

    act(() => {
      result.current.setInput('/do-thing');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.chat.commandFailed,
    );
    expect(result.current.input).toBe('/do-thing');
  });

  it('toasts the localized command execution failure for non-string errors (#3404)', async () => {
    mockState.safeInvoke.mockRejectedValueOnce(new Error('invoke boom'));
    const { result } = renderHook(() => useChatSubmit(baseProps()));

    act(() => {
      result.current.setInput('/do-thing');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.chat.commandExecutionFailed,
    );
    expect(result.current.input).toBe('/do-thing');
  });

  it('toasts the localized failure when a message send fails (#3565)', async () => {
    // #3565: the catch path restored the typed text and logged only, so the
    // text reappearing had no local explanation (the error bubble lives in the
    // message list, which may be scrolled out of view).
    mockState.submit.mockRejectedValueOnce(new Error('inject failed'));
    const { result } = renderHook(() => useChatSubmit(baseProps()));

    act(() => {
      result.current.setInput('hello there');
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      enCommon.agent.chat.sendFailed,
    );
    expect(result.current.input).toBe('hello there');
  });

  it('toasts the Korean oversize text when the ko locale is loaded (#3404)', async () => {
    mockState.lang = 'ko';
    const { result } = renderHook(() =>
      useChatSubmit({
        session: { id: 'session-1' },
        submit: mockState.submit,
        pendingFiles: [],
        commitPendingFiles: mockState.commitPendingFiles,
        clearPendingFiles: mockState.clearPendingFiles,
        refetchSessionFiles: mockState.refetchSessionFiles,
        hasPersistedMessages: false,
        onSubmitted: mockState.onSubmitted,
      }),
    );

    act(() => {
      result.current.setInput('x'.repeat(21));
    });
    await act(async () => {
      await result.current.handleSubmit();
    });

    expect(mockState.toastError).toHaveBeenCalledWith(
      koCommon.agent.chat.firstInputTooLarge,
    );
  });

  // #3753: edit-and-rerun. In edit mode the send goes through
  // editUserMessage instead of submit, keeps the non-text content parts and
  // the attachments of the edited message, and only leaves edit mode after
  // the backend accepted the edit.
  describe('message edit mode (#3753)', () => {
    const attachmentRef = (filename: string): AttachmentReference => ({
      sessionId: 'session-1',
      filename,
      mimeType: 'text/markdown',
      size: 12,
      lineCount: 1,
      preview: '# notes',
      uploadedAt: '2026-01-01T00:00:00.000Z',
      status: 'committed',
    });

    const editedMessage = (): Message => ({
      id: 'msg-old',
      sessionId: 'session-1',
      threadId: 'session-1',
      role: 'user',
      content: [
        { type: 'text', text: 'old prompt' },
        {
          type: 'image',
          data: 'Zm9v',
          uri: 'file:///tmp/foo.png',
          mimeType: 'image/png',
        },
      ],
      attachments: [attachmentRef('notes.md')],
      createdAt: new Date(),
      updatedAt: new Date(),
    });

    it('sends the edit through editUserMessage, keeps parts and attachments, and exits edit mode', async () => {
      const editUserMessage = vi.fn().mockResolvedValue(undefined);
      const onEditSent = vi.fn();
      const { result } = renderHook(() =>
        useChatSubmit({
          ...baseProps(),
          editingMessage: editedMessage(),
          editUserMessage,
          onEditSent,
        }),
      );

      act(() => {
        result.current.setInput('new prompt');
      });
      await act(async () => {
        await result.current.handleSubmit();
      });

      expect(editUserMessage).toHaveBeenCalledTimes(1);
      const [messageId, message] = editUserMessage.mock.calls[0] as [
        string,
        Message,
      ];
      expect(messageId).toBe('msg-old');
      // The edited text replaces the old one; the inline image part and the
      // original attachments are kept.
      expect(message.content).toEqual([
        { type: 'text', text: 'new prompt' },
        {
          type: 'image',
          data: 'Zm9v',
          uri: 'file:///tmp/foo.png',
          mimeType: 'image/png',
        },
      ]);
      expect(message.attachments).toEqual([attachmentRef('notes.md')]);
      expect(mockState.submit).not.toHaveBeenCalled();
      expect(onEditSent).toHaveBeenCalledTimes(1);
      expect(result.current.input).toBe('');
    });

    it('does not duplicate an attachment that is attached again in edit mode', async () => {
      mockState.commitPendingFiles.mockResolvedValue([
        attachmentRef('notes.md'),
      ]);
      const editUserMessage = vi.fn().mockResolvedValue(undefined);
      const { result } = renderHook(() =>
        useChatSubmit({
          ...baseProps(),
          pendingFiles: [
            { filename: 'notes.md' },
          ] as unknown as Parameters<typeof useChatSubmit>[0]['pendingFiles'],
          editingMessage: editedMessage(),
          editUserMessage,
        }),
      );

      act(() => {
        result.current.setInput('new prompt');
      });
      await act(async () => {
        await result.current.handleSubmit();
      });

      const [, message] = editUserMessage.mock.calls[0] as [string, Message];
      // The newly committed ref wins; the same-named original is dropped.
      expect(message.attachments).toEqual([attachmentRef('notes.md')]);
    });

    it('restores the input and toasts editFailed when the edit send fails', async () => {
      const editUserMessage = vi
        .fn()
        .mockRejectedValue(new Error('backend rejected'));
      const onEditSent = vi.fn();
      const { result } = renderHook(() =>
        useChatSubmit({
          ...baseProps(),
          editingMessage: editedMessage(),
          editUserMessage,
          onEditSent,
        }),
      );

      act(() => {
        result.current.setInput('new prompt');
      });
      await act(async () => {
        await result.current.handleSubmit();
      });

      expect(mockState.toastError).toHaveBeenCalledWith(
        enCommon.agent.chat.editFailed,
      );
      expect(result.current.input).toBe('new prompt');
      expect(onEditSent).not.toHaveBeenCalled();
    });
  });

  // #3890: the composer voice auto-send path.
  describe('sendChatText', () => {
    const audioPart = {
      type: 'audio' as const,
      data: 'V0FWRGF0YQ==',
      mimeType: 'audio/wav',
    };

    it('appends extra content parts after the text and preserves the draft', async () => {
      const { result } = renderHook(() => useChatSubmit(baseProps()));

      act(() => {
        result.current.setInput('typed draft');
      });
      let sent: boolean | undefined;
      await act(async () => {
        sent = await result.current.sendChatText(
          '[voice input]: hi',
          [audioPart],
          { preserveInput: true },
        );
      });

      expect(sent).toBe(true);
      expect(mockState.submit).toHaveBeenCalledTimes(1);
      const [message] = mockState.submit.mock.calls[0] as [Message];
      expect(message.content).toEqual([
        { type: 'text', text: '[voice input]: hi' },
        audioPart,
      ]);
      // The voice auto-send must not wipe what the user typed.
      expect(result.current.input).toBe('typed draft');
    });

    it('clears the input on a normal text send', async () => {
      const { result } = renderHook(() => useChatSubmit(baseProps()));

      act(() => {
        result.current.setInput('draft');
      });
      await act(async () => {
        await result.current.sendChatText('hello');
      });

      expect(mockState.submit).toHaveBeenCalledTimes(1);
      const [message] = mockState.submit.mock.calls[0] as [Message];
      expect(message.content).toEqual([{ type: 'text', text: 'hello' }]);
      expect(result.current.input).toBe('');
    });

    it('blocks the send while the proxy is not ready', async () => {
      const { result } = renderHook(() =>
        useChatSubmit({ ...baseProps(), isProxyReady: false }),
      );

      let sent: boolean | undefined;
      await act(async () => {
        sent = await result.current.sendChatText('[voice input]', [audioPart]);
      });

      expect(sent).toBe(false);
      expect(mockState.submit).not.toHaveBeenCalled();
      expect(mockState.toastError).toHaveBeenCalled();
    });

    it('restores the input when the send fails (without preserveInput)', async () => {
      mockState.submit.mockRejectedValueOnce(new Error('boom'));
      const { result } = renderHook(() => useChatSubmit(baseProps()));

      act(() => {
        result.current.setInput('draft');
      });
      await act(async () => {
        await result.current.sendChatText('hello');
      });

      expect(result.current.input).toBe('draft');
      expect(mockState.toastError).toHaveBeenCalled();
    });

    it('does not restore the input when a preserved voice send fails', async () => {
      mockState.submit.mockRejectedValueOnce(new Error('boom'));
      const { result } = renderHook(() => useChatSubmit(baseProps()));

      act(() => {
        result.current.setInput('typed draft');
      });
      await act(async () => {
        await result.current.sendChatText('[voice input]: hi', [audioPart], {
          preserveInput: true,
        });
      });

      // The draft was never cleared, so nothing is restored; the input stays.
      expect(result.current.input).toBe('typed draft');
    });
  });
});
