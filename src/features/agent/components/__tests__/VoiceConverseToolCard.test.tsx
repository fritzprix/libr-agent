import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import en from '@/locales/en/common.json';
import {
  ToolCallCompactItem,
} from '../ToolCallCompactItem';
import {
  VoiceConverseToolCard,
} from '../VoiceConverseToolCard';
import {
  cancelVoiceConverse,
  finishVoiceListening,
} from '@/lib/backend/voice';
import type { Message, ToolCall } from '@/models/chat';

const converseStateHandler = vi.hoisted(() => ({
  current: undefined as
    | ((payload: Record<string, unknown>) => void)
    | undefined,
}));
const levelHandler = vi.hoisted(() => ({
  current: undefined as
    | ((payload: Record<string, unknown>) => void)
    | undefined,
}));

vi.mock('@/lib/backend/voice', () => ({
  onVoiceConverseState: (
    handler: (payload: Record<string, unknown>) => void,
  ): Promise<() => void> => {
    converseStateHandler.current = handler;
    return Promise.resolve(() => {
      converseStateHandler.current = undefined;
    });
  },
  onVoiceLevel: (
    handler: (payload: Record<string, unknown>) => void,
  ): Promise<() => void> => {
    levelHandler.current = handler;
    return Promise.resolve(() => {
      levelHandler.current = undefined;
    });
  },
  finishVoiceListening: vi.fn(() => Promise.resolve()),
  cancelVoiceConverse: vi.fn(() => Promise.resolve()),
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useOptionalAgentSessionState: () => ({ session: { id: 'session-1' } }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({ value: {} }),
}));

vi.mock('../AgentToolCallDetails', () => ({
  AgentToolCallDetails: () => <div data-testid="details-stub" />,
}));

vi.mock('sonner', () => ({ toast: { error: vi.fn() } }));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

// Resolve keys against the real English locale; missing keys fail loudly.
function lookup(key: string, params?: Record<string, unknown>): string {
  const value = key
    .split('.')
    .reduce<unknown>(
      (node, part) =>
        node && typeof node === 'object'
          ? (node as Record<string, unknown>)[part]
          : undefined,
      en,
    );
  if (typeof value !== 'string') {
    return `missing:${key}`;
  }
  if (!params) {
    return value;
  }
  return value.replace(/\{\{(\w+)\}\}/g, (match, name) =>
    params[name] !== undefined ? String(params[name]) : match,
  );
}

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallbackOrParams?: unknown, maybeParams?: unknown) => {
      if (typeof fallbackOrParams === 'string' && maybeParams === undefined) {
        const resolved = lookup(key);
        return resolved.startsWith('missing:') ? fallbackOrParams : resolved;
      }
      const params =
        typeof fallbackOrParams === 'object' && fallbackOrParams !== null
          ? (fallbackOrParams as Record<string, unknown>)
          : ((maybeParams as Record<string, unknown>) ?? undefined);
      const resolved = lookup(key, params);
      return resolved.startsWith('missing:')
        ? typeof fallbackOrParams === 'string'
          ? fallbackOrParams
          : key
        : resolved;
    },
  }),
}));

function voiceToolCall(): ToolCall {
  return {
    id: 'voice-call-1',
    type: 'function',
    function: {
      name: 'media__voiceConverse',
      arguments: JSON.stringify({ speech: 'Hello there' }),
    },
  };
}

function toolResultMessage(
  text: string,
  metadata: Message['metadata'] = {},
): Message {
  return {
    id: 'result-1',
    sessionId: 'session-1',
    threadId: 'session-1',
    role: 'tool',
    content: [{ type: 'text', text }],
    metadata,
  };
}

function emitState(payload: Record<string, unknown>) {
  act(() => {
    converseStateHandler.current?.(payload);
  });
}

function emitLevel(payload: Record<string, unknown>) {
  act(() => {
    levelHandler.current?.(payload);
  });
}

describe('VoiceConverseToolCard (#3890)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    converseStateHandler.current = undefined;
    levelHandler.current = undefined;
  });

  it('renders the running state with the speech preview from tool args', () => {
    render(<VoiceConverseToolCard toolCall={voiceToolCall()} />);

    expect(screen.getByTestId('voice-converse-card')).toBeInTheDocument();
    expect(screen.getByTestId('voice-converse-speech')).toHaveTextContent(
      'Hello there',
    );
    expect(
      screen.getByText(lookup('agent.voice.converse.agentSpeech')),
    ).toBeInTheDocument();
    expect(screen.getByTestId('voice-converse-done')).toBeInTheDocument();
    expect(screen.getByTestId('voice-converse-cancel')).toBeInTheDocument();
    expect(
      screen.getByText(lookup('agent.voice.converse.doneSpeaking')),
    ).toBeInTheDocument();
    expect(
      screen.getByText(lookup('agent.voice.converse.cancel')),
    ).toBeInTheDocument();
  });

  it('shows the phase label and countdown from the state stream', async () => {
    render(<VoiceConverseToolCard toolCall={voiceToolCall()} />);

    emitState({
      sessionId: 'session-1',
      phase: 'listening',
      remainingSeconds: 11,
      speech: 'Hello there',
    });

    await waitFor(() =>
      expect(screen.getByTestId('voice-converse-phase')).toHaveTextContent(
        lookup('agent.voice.converse.listening'),
      ),
    );
    expect(screen.getByTestId('voice-converse-countdown')).toHaveTextContent(
      lookup('agent.voice.converse.remaining', { seconds: 11 }),
    );
  });

  it('drives the waveform from converse level events', () => {
    render(<VoiceConverseToolCard toolCall={voiceToolCall()} />);

    const waveform = screen.getByTestId('voice-converse-waveform');
    expect(waveform).toBeInTheDocument();

    // Three events fill bars 0..2; bar 2 has variation 1, so its height is
    // max(3, round(0.7 * 20 * 1)) = 14px.
    emitLevel({ target: 'converse', sessionId: 'session-1', level: 0.7 });
    emitLevel({ target: 'converse', sessionId: 'session-1', level: 0.7 });
    emitLevel({ target: 'converse', sessionId: 'session-1', level: 0.7 });

    const bars = Array.from(waveform.querySelectorAll('span'));
    expect((bars[2] as HTMLElement).style.height).toBe('14px');
  });

  it('ignores state and level events for other sessions', () => {
    render(<VoiceConverseToolCard toolCall={voiceToolCall()} />);

    emitState({
      sessionId: 'other-session',
      phase: 'synthesizing',
      remainingSeconds: 9,
      speech: 'ignored',
    });
    emitLevel({ target: 'converse', sessionId: 'other-session', level: 1 });

    expect(screen.queryByTestId('voice-converse-phase')).not.toBeInTheDocument();
    expect(screen.queryByTestId('voice-converse-countdown')).not.toBeInTheDocument();
    const bars = Array.from(
      screen.getByTestId('voice-converse-waveform').querySelectorAll('span'),
    );
    expect(
      bars.every((bar) => (bar as HTMLElement).style.height === '3px'),
    ).toBe(true);
  });

  it('Done speaking and Cancel call the frozen commands', async () => {
    render(<VoiceConverseToolCard toolCall={voiceToolCall()} />);

    fireEvent.click(screen.getByTestId('voice-converse-done'));
    await waitFor(() =>
      expect(finishVoiceListening).toHaveBeenCalledTimes(1),
    );
    // Both buttons stay disabled while a command is in flight; once it
    // settles they re-enable, so Cancel can be exercised in a second pass.
    fireEvent.click(screen.getByTestId('voice-converse-cancel'));
    await waitFor(() =>
      expect(cancelVoiceConverse).toHaveBeenCalledTimes(1),
    );
  });

  it('renders the completed transcript and status from the tool result', () => {
    render(
      <VoiceConverseToolCard
        toolCall={voiceToolCall()}
        toolResult={toolResultMessage(
          'you: Hi there\nuser: book a meeting tomorrow\nstatus: ok',
        )}
      />,
    );

    expect(screen.getByTestId('voice-converse-transcript')).toHaveTextContent(
      'book a meeting tomorrow',
    );
    expect(
      screen.getByText(lookup('agent.voice.converse.transcriptLabel')),
    ).toBeInTheDocument();
    expect(screen.getByTestId('voice-converse-status')).toHaveTextContent(
      `${lookup('agent.voice.converse.statusLabel')}: ${lookup(
        'agent.voice.converse.statusOk',
      )}`,
    );
    // No live controls once the call is done.
    expect(
      screen.queryByTestId('voice-converse-done'),
    ).not.toBeInTheDocument();
  });

  it('renders the timeout status without a transcript', () => {
    render(
      <VoiceConverseToolCard
        toolCall={voiceToolCall()}
        toolResult={toolResultMessage('status: timeout')}
      />,
    );

    expect(screen.getByTestId('voice-converse-no-speech')).toHaveTextContent(
      lookup('agent.voice.converse.noSpeech'),
    );
    expect(screen.getByTestId('voice-converse-status')).toHaveTextContent(
      lookup('agent.voice.converse.statusTimeout'),
    );
  });

  it('renders the cancelled status', () => {
    render(
      <VoiceConverseToolCard
        toolCall={voiceToolCall()}
        toolResult={toolResultMessage('status: cancelled')}
      />,
    );

    expect(screen.getByTestId('voice-converse-status')).toHaveTextContent(
      lookup('agent.voice.converse.statusCancelled'),
    );
    expect(
      screen.queryByTestId('voice-converse-transcript'),
    ).not.toBeInTheDocument();
  });

  it('renders nothing for errored calls (generic error UI handles them)', () => {
    const { container } = render(
      <VoiceConverseToolCard
        toolCall={voiceToolCall()}
        toolResult={toolResultMessage('', { toolError: true })}
      />,
    );

    expect(container.innerHTML).toBe('');
  });

  it('ToolCallCompactItem mounts the card for media__voiceConverse only', () => {
    const { unmount } = render(
      <ToolCallCompactItem toolCall={voiceToolCall()} />,
    );
    expect(screen.getByTestId('voice-converse-card')).toBeInTheDocument();
    unmount();

    const { container } = render(
      <ToolCallCompactItem
        toolCall={{
          id: 'say-1',
          type: 'function',
          function: { name: 'media__say', arguments: '{"text":"hi"}' },
        }}
      />,
    );
    expect(
      screen.queryByTestId('voice-converse-card'),
    ).not.toBeInTheDocument();
    expect(container.innerHTML).not.toBe('');
  });

  it('ToolCallCompactItem keeps the generic error UI for failed voice calls', () => {
    render(
      <ToolCallCompactItem
        toolCall={voiceToolCall()}
        toolResult={toolResultMessage('voice stack unavailable', {
          toolError: true,
        })}
      />,
    );

    expect(
      screen.queryByTestId('voice-converse-card'),
    ).not.toBeInTheDocument();
  });
});