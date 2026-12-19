import { act, fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { describe, expect, it, vi } from 'vitest';

import { LayeredPendingQueue } from '../LayeredPendingQueue';
import type { Message } from '@/models/chat';

const mockToastError = vi.hoisted(() => vi.fn());

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, defaultValue?: string) => defaultValue ?? key,
  }),
}));

vi.mock('sonner', () => ({
  toast: { error: mockToastError },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

function queued(id: string, text: string): Message {
  return {
    id,
    sessionId: 'session',
    threadId: 'session',
    role: 'user',
    content: [{ type: 'text', text }],
  };
}

function card(front: boolean): HTMLElement {
  const element = document.querySelector(
    `[data-pending-card][data-front="${front ? 'true' : 'false'}"]`,
  );
  if (!(element instanceof HTMLElement)) {
    throw new Error(`missing ${front ? 'front' : 'back'} card`);
  }
  return element;
}

describe('LayeredPendingQueue', () => {
  it('keeps the front card in flow when collapsed and when expanded', () => {
    render(
      <LayeredPendingQueue
        items={[queued('front', 'First prompt'), queued('back', 'Second prompt')]}
        onCancel={vi.fn()}
      />,
    );

    expect(card(true).className).toContain('relative');
    expect(card(true).className).not.toContain('absolute');
    expect(card(false).className).toContain('absolute');
    expect(card(false).className).not.toContain('relative');

    fireEvent.mouseEnter(screen.getByRole('status').parentElement as HTMLElement);

    expect(card(true).className).toContain('relative');
    expect(card(true).className).not.toContain('absolute');
    expect(card(false).className).toContain('relative');
    expect(card(false).className).not.toContain('absolute');
  });

  it('toasts and swallows a rejected cancel so the card is not silent (#3565)', async () => {
    // #3565: cancelPendingPrompt rethrows after recording the error, and the
    // cancel button calls this handler with `void`. Without a catch the
    // rejection escaped as an unhandled rejection and the card did nothing.
    mockToastError.mockClear();
    const onCancel = vi.fn().mockRejectedValue(new Error('cancel failed'));

    render(
      <LayeredPendingQueue
        items={[queued('front', 'First prompt')]}
        onCancel={onCancel}
      />,
    );

    await act(async () => {
      fireEvent.click(
        screen.getByRole('button', { name: /Cancel queued prompt/ }),
      );
    });

    await vi.waitFor(() => {
      expect(mockToastError).toHaveBeenCalledWith(
        'agent.pendingQueue.cancelFailed',
      );
    });
    expect(onCancel).toHaveBeenCalledWith('front');
  });
});
