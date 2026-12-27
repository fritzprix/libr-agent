import { act, fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { LayeredPendingQueue } from '../LayeredPendingQueue';
import type {
  AttachmentReference,
  Message,
  PendingQueueItem,
  PendingQueueTier,
} from '@/models/chat';

const mockToastError = vi.hoisted(() => vi.fn());

// #3830: test-controlled "locale" dictionary. A key present here simulates a
// translated string from the locale files; the component must read previews
// through t() so these strings can reach the card, tooltip, and aria-labels.
const localeDict = vi.hoisted(() => ({ current: {} as Record<string, string> }));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultValue?: string,
      vars?: Record<string, string | number>,
    ) => {
      const dict = localeDict.current;
      let template = dict[key];
      if (template === undefined && typeof vars?.count === 'number') {
        // Mimic i18next plural resolution: count selects _one/_other.
        template = dict[`${key}${vars.count === 1 ? '_one' : '_other'}`];
      }
      const resolved = template ?? defaultValue ?? key;
      return vars
        ? resolved.replace(
            /\{\{(\w+)\}\}/g,
            (_match, name) => String(vars[name] ?? ''),
          )
        : resolved;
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
  beforeEach(() => {
    localeDict.current = {};
  });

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

  it('localizes the preview, tooltip, and aria-label (#3830)', () => {
    // Simulate a non-English locale: the dictionary stands in for the locale
    // files. If previewText bypassed t(), these strings could never appear.
    localeDict.current = {
      'agent.pendingQueue.attachmentCount_other': '{{count}} 件の添付ファイル',
      'agent.pendingQueue.queuedPrompt': '保留中のプロンプト',
    };

    const attachment = (filename: string): AttachmentReference => ({
      sessionId: 'session',
      filename,
      mimeType: 'image/png',
      size: 1024,
      lineCount: 0,
      preview: '',
      uploadedAt: '2026-01-01T00:00:00Z',
      status: 'committed',
    });

    render(
      <LayeredPendingQueue
        items={[
          {
            message: {
              id: 'with-files',
              sessionId: 'session',
              threadId: 'session',
              role: 'user',
              content: [],
              attachments: [attachment('a.png'), attachment('b.png')],
            },
            tier: 'idle',
          },
          {
            message: {
              id: 'empty',
              sessionId: 'session',
              threadId: 'session',
              role: 'user',
              content: [],
            },
            tier: 'idle',
          },
        ]}
        onCancel={vi.fn()}
      />,
    );

    // Attachment-count preview: the translated string reaches the card text
    // and its tooltip (title attribute).
    const frontPreview = card(true).querySelector('p[title]');
    expect(frontPreview).toHaveTextContent('2 件の添付ファイル');
    expect(frontPreview).toHaveAttribute('title', '2 件の添付ファイル');

    // The empty-prompt fallback is translated too.
    const backPreview = card(false).querySelector('p[title]');
    expect(backPreview).toHaveTextContent('保留中のプロンプト');
    expect(backPreview).toHaveAttribute('title', '保留中のプロンプト');

    // The screen-reader label interpolates the translated preview.
    expect(
      screen.getByRole('button', { name: /2 件の添付ファイル/ }),
    ).toBeInTheDocument();
  });
});