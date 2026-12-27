import { act, fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { describe, expect, it, vi } from 'vitest';

import { LayeredPendingQueue } from '../LayeredPendingQueue';
import type { Message, PendingQueueItem, PendingQueueTier } from '@/models/chat';

const mockToastError = vi.hoisted(() => vi.fn());

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, defaultValue?: string, vars?: Record<string, string>) => {
      const template = defaultValue ?? key;
      return vars
        ? template.replace(/\{\{(\w+)\}\}/g, (_match, name) => vars[name] ?? '')
        : template;
    },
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

function queued(
  id: string,
  text: string,
  tier: PendingQueueTier = 'idle',
): PendingQueueItem {
  const message: Message = {
    id,
    sessionId: 'session',
    threadId: 'session',
    role: 'user',
    content: [{ type: 'text', text }],
  };
  return { message, tier };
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

  it('renders a tier badge per waiting tier (#3804)', () => {
    render(
      <LayeredPendingQueue
        items={[
          queued('front', 'Next turn prompt', 'immediate'),
          queued('back', 'Idle prompt', 'idle'),
        ]}
        onCancel={vi.fn()}
      />,
    );

    expect(card(true)).toHaveAttribute('data-tier', 'immediate');
    expect(card(false)).toHaveAttribute('data-tier', 'idle');
    const badges = screen.getAllByTestId('pending-tier-badge');
    expect(badges[0]).toHaveTextContent('Next turn');
    expect(badges[1]).toHaveTextContent('When idle');
  });

  it('promotes and demotes through onSetTier (#3804)', async () => {
    const onSetTier = vi.fn().mockResolvedValue(undefined);
    render(
      <LayeredPendingQueue
        items={[
          queued('front', 'Idle prompt', 'idle'),
          queued('back', 'Immediate prompt', 'immediate'),
        ]}
        onCancel={vi.fn()}
        onSetTier={onSetTier}
      />,
    );

    // Expand so the back card's tier button is reachable.
    fireEvent.mouseEnter(screen.getByRole('status').parentElement as HTMLElement);

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Run next: Idle prompt/ }));
    });
    expect(onSetTier).toHaveBeenCalledWith('front', 'immediate');

    onSetTier.mockClear();
    await act(async () => {
      fireEvent.click(
        screen.getByRole('button', { name: /Wait for idle: Immediate prompt/ }),
      );
    });
    expect(onSetTier).toHaveBeenCalledWith('back', 'idle');
  });

  it('toasts and swallows a rejected tier update (#3804)', async () => {
    mockToastError.mockClear();
    const onSetTier = vi.fn().mockRejectedValue(new Error('tier failed'));

    render(
      <LayeredPendingQueue
        items={[queued('front', 'Idle prompt', 'idle')]}
        onCancel={vi.fn()}
        onSetTier={onSetTier}
      />,
    );

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Run next: Idle prompt/ }));
    });

    await vi.waitFor(() => {
      expect(mockToastError).toHaveBeenCalledWith(
        'agent.pendingQueue.tierUpdateFailed',
      );
    });
    expect(onSetTier).toHaveBeenCalledWith('front', 'immediate');
  });

  it('renders without tier buttons when onSetTier is omitted (#3804)', () => {
    render(
      <LayeredPendingQueue
        items={[queued('front', 'Idle prompt', 'idle')]}
        onCancel={vi.fn()}
      />,
    );

    expect(
      screen.queryByRole('button', { name: /Run next|Wait for idle/ }),
    ).toBeNull();
    expect(screen.getByTestId('pending-tier-badge')).toBeInTheDocument();
  });
});