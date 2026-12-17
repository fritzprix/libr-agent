import '@testing-library/jest-dom';
import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Message } from '@/models/chat';
import type { SessionWorkflowStatus } from '@/models/agent-ipc';
import {
  useChatLiveAnnouncement,
  summarizeAnnouncementText,
  CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS,
} from '../useChatLiveAnnouncement';

const labels = {
  describeAssistantReply: (text: string) => `Agent replied: ${text}`,
  describeAssistantReplyEmpty: () => 'Agent finished with no text.',
  describeToolResult: (toolName: string) => `Tool ${toolName} finished.`,
  describeToolResultUnnamed: () => 'A tool finished.',
  turnComplete: 'Agent turn complete.',
};

function message(overrides: Partial<Message> & { id: string }): Message {
  return {
    sessionId: 'session-1',
    threadId: 'session-1',
    role: 'assistant',
    content: [],
    ...overrides,
  } as Message;
}

function renderAnnouncement(
  initialMessages: Message[],
  initialStatus: SessionWorkflowStatus = 'idle',
) {
  const state: {
    messages: Message[];
    workflowStatus: SessionWorkflowStatus;
  } = { messages: initialMessages, workflowStatus: initialStatus };

  const view = renderHook(() =>
    useChatLiveAnnouncement({
      sessionId: 'session-1',
      messages: state.messages,
      workflowStatus: state.workflowStatus,
      ...labels,
    }),
  );

  const update = (next: {
    messages?: Message[];
    workflowStatus?: SessionWorkflowStatus;
  }) => {
    if (next.messages) state.messages = next.messages;
    if (next.workflowStatus) state.workflowStatus = next.workflowStatus;
    view.rerender();
  };

  return { view, update };
}

describe('useChatLiveAnnouncement', () => {
  it('announces a finished assistant reply once, with no text while streaming', () => {
    const streaming = message({
      id: 'a-1',
      isStreaming: true,
      content: [{ type: 'text', text: 'partial token' }],
    });
    const { view, update } = renderAnnouncement([], 'busy');

    // Streaming text never reaches the live region.
    update({ messages: [streaming] });
    expect(view.result.current).toBe('');

    // Every token rewrite is still silent.
    update({
      messages: [
        {
          ...streaming,
          content: [{ type: 'text', text: 'partial token plus more' }],
        } as Message,
      ],
    });
    expect(view.result.current).toBe('');

    // The message finishes: one announcement, not one per token.
    const finished = {
      ...streaming,
      isStreaming: false,
      content: [{ type: 'text', text: 'Final answer.' }],
    } as Message;
    update({ messages: [finished], workflowStatus: 'idle' });
    expect(view.result.current).toBe('Agent replied: Final answer.');

    // A re-render with the same finished message does not repeat it.
    update({ messages: [finished] });
    expect(view.result.current).toBe('Agent replied: Final answer.');
  });

  it('does not read the history a session already loads with', () => {
    const history = [
      message({ id: 'u-1', role: 'user', content: [{ type: 'text', text: 'hi' }] }),
      message({ id: 'a-1', content: [{ type: 'text', text: 'old reply' }] }),
    ];
    const { view, update } = renderAnnouncement(history, 'idle');

    expect(view.result.current).toBe('');

    // A later arrival is announced, so the seeding is not a mute switch.
    update({
      messages: [
        ...history,
        message({ id: 'a-2', content: [{ type: 'text', text: 'new reply' }] }),
      ],
    });
    expect(view.result.current).toBe('Agent replied: new reply');
  });

  it('does not announce when older pages are prepended above the anchor', () => {
    const current = [
      message({ id: 'u-2', role: 'user', content: [{ type: 'text', text: 'q' }] }),
      message({ id: 'a-2', content: [{ type: 'text', text: 'answer' }] }),
    ];
    const { view, update } = renderAnnouncement(current, 'idle');
    expect(view.result.current).toBe('');

    update({
      messages: [
        message({ id: 'a-old', content: [{ type: 'text', text: 'ancient' }] }),
        message({ id: 'a-older', content: [{ type: 'text', text: 'older' }] }),
        ...current,
      ],
    });
    expect(view.result.current).toBe('');
  });

  it('announces a finished tool call by name and skips the empty tool-call message', () => {
    const toolCallMessage = message({
      id: 'a-3',
      tool_calls: [
        { id: 'call-1', type: 'function', function: { name: 'workspace__readFile', arguments: '{}' } },
      ],
    });
    const { view, update } = renderAnnouncement([], 'busy');

    // The assistant message that only requests a call says nothing yet.
    update({ messages: [toolCallMessage] });
    expect(view.result.current).toBe('');

    update({
      messages: [
        toolCallMessage,
        message({
          id: 't-1',
          role: 'tool',
          tool_call_id: 'call-1',
          content: [{ type: 'text', text: 'file contents' }],
        }),
      ],
    });
    expect(view.result.current).toBe('Tool workspace__readFile finished.');
  });

  it('falls back to the unnamed announcement when the call cannot be resolved', () => {
    const { view, update } = renderAnnouncement([], 'busy');

    update({
      messages: [
        message({
          id: 't-2',
          role: 'tool',
          tool_call_id: 'missing-call',
          content: [{ type: 'text', text: 'orphan result' }],
        }),
      ],
    });
    expect(view.result.current).toBe('A tool finished.');
  });

  it('announces turn completion when the turn ends without a new message', () => {
    const { view, update } = renderAnnouncement([], 'busy');

    update({ workflowStatus: 'idle' });
    expect(view.result.current).toBe('Agent turn complete.');
  });

  it('re-seeds silently when the anchor message disappears (compaction)', () => {
    const before = [
      message({ id: 'a-4', content: [{ type: 'text', text: 'before compaction' }] }),
    ];
    const { view, update } = renderAnnouncement(before, 'busy');
    expect(view.result.current).toBe('');

    update({
      messages: [
        message({ id: 'a-5', content: [{ type: 'text', text: 'summary' }] }),
      ],
      workflowStatus: 'idle',
    });
    expect(view.result.current).toBe('');
  });
});

describe('summarizeAnnouncementText', () => {
  it('collapses whitespace and keeps short text intact', () => {
    expect(summarizeAnnouncementText('  two\n lines  ')).toBe('two lines');
  });

  it('cuts long text to the announcement cap with an ellipsis', () => {
    const long = 'x'.repeat(CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS + 50);
    const result = summarizeAnnouncementText(long);
    expect(result).toHaveLength(CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS);
    expect(result.endsWith('…')).toBe(true);
  });
});

describe('useChatLiveAnnouncement throttling', () => {
  it('announces only the latest message when several finish at once', () => {
    const { view, update } = renderAnnouncement([], 'busy');

    act(() => {
      update({
        messages: [
          message({ id: 'a-6', content: [{ type: 'text', text: 'first' }] }),
          message({ id: 'a-7', content: [{ type: 'text', text: 'second' }] }),
        ],
      });
    });

    expect(view.result.current).toBe('Agent replied: second');
  });
});
