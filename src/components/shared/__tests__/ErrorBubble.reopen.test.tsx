import '@testing-library/jest-dom';
import { fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { MessageError } from '@/models/chat';
import { messageErrorFromLastError } from '@/lib/session-last-error';
import { ErrorBubble } from '../ErrorBubble';

const mockNavigate = vi.fn();

vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (_key: string, fallback?: string) => fallback ?? '',
  }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

/** The raw provider text a live error carries; the stored summary must
 * never contain it and the reopened Details must never show it. */
const RAW_PROVIDER_TEXT = 'sample-provider-text';

function liveAuthError(recoverable: boolean): MessageError {
  return {
    displayMessage: RAW_PROVIDER_TEXT,
    type: 'AUTHENTICATION_ERROR',
    recoverable,
    errorClass: 'userFixable',
  };
}

describe('ErrorBubble reopened from the stored summary (#3399)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockNavigate.mockClear();
  });

  it('shows the same guide title as the live error', () => {
    const { unmount } = render(<ErrorBubble error={liveAuthError(true)} />);
    const liveTitles = screen.getAllByText(/API key problem/);
    expect(liveTitles.length).toBeGreaterThan(0);
    unmount();

    const rebuilt = messageErrorFromLastError({
      errorType: 'AUTHENTICATION_ERROR',
      errorClass: 'userFixable',
      errorCode: 'KEY_EXPIRED',
      recoverable: true,
    });
    render(<ErrorBubble error={rebuilt as MessageError} />);

    const rebuiltTitles = screen.getAllByText(/API key problem/);
    expect(rebuiltTitles.length).toBeGreaterThan(0);
    expect(rebuiltTitles[0].textContent).toBe(liveTitles[0].textContent);
  });

  it('shows the stored code in Details and no provider text', () => {
    const rebuilt = messageErrorFromLastError({
      errorType: 'AUTHENTICATION_ERROR',
      errorClass: 'userFixable',
      errorCode: 'KEY_EXPIRED',
      recoverable: true,
    });
    const { container } = render(<ErrorBubble error={rebuilt as MessageError} />);

    const details = container.querySelector('details');
    expect(details).not.toBeNull();
    fireEvent.click(details!.querySelector('summary')!);

    const pre = details!.querySelector('pre');
    expect(pre?.textContent).toContain('Code: KEY_EXPIRED');
    expect(pre?.textContent).not.toContain(RAW_PROVIDER_TEXT);
    expect(container.textContent).not.toContain(RAW_PROVIDER_TEXT);
  });

  it('shows Retry only when the stored recoverable is true', () => {
    // #3397 moved Retry gating into the guide: the button only appears for
    // guides that offer 'retry' (e.g. transient/network), and errorGuide.ts
    // drops that action again when the stored recoverable is false. Auth
    // errors never offer Retry, so the parity check uses a transient error.
    const rebuild = (recoverable: boolean) =>
      messageErrorFromLastError({
        errorType: 'NETWORK_ERROR',
        errorClass: 'transient',
        errorCode: 'CONNECTION_RESET',
        recoverable,
      }) as MessageError;

    const { unmount } = render(<ErrorBubble error={rebuild(true)} />);
    expect(
      screen.getByRole('button', { name: /Try Again/i }),
    ).toBeInTheDocument();
    unmount();

    render(<ErrorBubble error={rebuild(false)} />);
    expect(
      screen.queryByRole('button', { name: /Try Again/i }),
    ).toBeNull();
  });
});