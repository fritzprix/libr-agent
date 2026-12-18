import { describe, expect, it, vi, beforeEach } from 'vitest';
import { render, screen, waitFor, fireEvent, act } from '@testing-library/react';
import { SessionApiPairingDialog } from '../SessionApiPairingDialog';
import * as sessionApiBackend from '@/lib/backend/session-api-keys';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string, options?: Record<string, unknown>) => {
      let text = fallback ?? key;
      if (options) {
        for (const [k, v] of Object.entries(options)) {
          text = text.replace(new RegExp(`{{${k}}}`, 'g'), String(v));
        }
      }
      return text;
    },
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
  },
}));

const mockListen = vi.fn();
vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

describe('SessionApiPairingDialog', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockListen.mockResolvedValue(() => {});
  });

  it('does not render when no pending pairing request exists', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue(null);

    const { container } = render(<SessionApiPairingDialog />);
    await waitFor(() => {
      expect(container).toBeEmptyDOMElement();
    });
  });

  it('renders dialog when pending request exists and handles approval', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-1',
      name: 'Cursor External',
      expiresInSeconds: 120,
    });
    const approveSpy = vi.spyOn(sessionApiBackend, 'approveSessionApiPairing').mockResolvedValue({
      id: 'req-1',
      name: 'Cursor External',
      createdAt: new Date().toISOString(),
    });

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Agent Pairing Request/i)).toBeInTheDocument();
      expect(screen.getByText(/Cursor External/i)).toBeInTheDocument();
    });

    const input = screen.getByPlaceholderText(/abc-123/i);
    fireEvent.change(input, { target: { value: 'xyz-789' } });

    const approveButton = screen.getByRole('button', { name: /Approve/i });
    fireEvent.click(approveButton);

    expect(approveSpy).toHaveBeenCalledWith('xyz-789');
  });

  it('handles rejection when reject button is clicked', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-2',
      name: 'Another Agent',
      expiresInSeconds: 100,
    });
    const rejectSpy = vi.spyOn(sessionApiBackend, 'rejectSessionApiPairing').mockResolvedValue();

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Another Agent/i)).toBeInTheDocument();
    });

    const rejectButton = screen.getByRole('button', { name: /Reject/i });
    fireEvent.click(rejectButton);

    expect(rejectSpy).toHaveBeenCalled();
  });

  it('sets aria attributes on input and alert role on error message container', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-3',
      name: 'Agent Error Test',
      expiresInSeconds: 120,
    });
    vi.spyOn(sessionApiBackend, 'approveSessionApiPairing').mockRejectedValue(
      new Error('Invalid pairing code'),
    );

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Agent Error Test/i)).toBeInTheDocument();
    });

    const input = screen.getByPlaceholderText(/abc-123/i);
    expect(input).toHaveAttribute('aria-invalid', 'false');
    expect(input).not.toHaveAttribute('aria-describedby');

    fireEvent.change(input, { target: { value: 'bad-cod' } });
    const approveButton = screen.getByRole('button', { name: /Approve/i });
    fireEvent.click(approveButton);

    await waitFor(() => {
      expect(screen.getByRole('alert')).toBeInTheDocument();
    });

    const errorContainer = screen.getByRole('alert');
    expect(errorContainer).toHaveAttribute('id', 'pairing-code-error');
    expect(errorContainer).toHaveTextContent('Invalid pairing code');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(input).toHaveAttribute('aria-describedby', 'pairing-code-error');
  });

  it('labels the expiry countdown badge for assistive tech (#3582)', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-5',
      name: 'Labelled Agent',
      expiresInSeconds: 125,
    });

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Labelled Agent/i)).toBeInTheDocument();
    });

    const badge = screen.getByLabelText(/Expires in 2:05/i);
    expect(badge).toHaveAttribute('aria-live', 'off');
    expect(badge).toHaveTextContent('2:05');
  });

  it('dismisses the dialog when the backend reports a terminal error code (#3582)', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-6',
      name: 'Expiring Agent',
      expiresInSeconds: 120,
    });
    vi.spyOn(sessionApiBackend, 'approveSessionApiPairing').mockRejectedValue(
      new Error(
        JSON.stringify({ code: 'expired', message: 'Pairing request has expired' }),
      ),
    );

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Expiring Agent/i)).toBeInTheDocument();
    });

    fireEvent.change(screen.getByPlaceholderText(/abc-123/i), {
      target: { value: 'xyz-789' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Approve/i }));

    await waitFor(() => {
      expect(screen.queryByText(/Agent Pairing Request/i)).not.toBeInTheDocument();
    });
  });

  it('keeps the dialog open for a non-terminal error code (#3582)', async () => {
    vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
      id: 'req-7',
      name: 'Retry Agent',
      expiresInSeconds: 120,
    });
    vi.spyOn(sessionApiBackend, 'approveSessionApiPairing').mockRejectedValue(
      new Error(
        JSON.stringify({
          code: 'invalid_code',
          message: 'Incorrect code. Attempts remaining: 2',
        }),
      ),
    );

    render(<SessionApiPairingDialog />);

    await waitFor(() => {
      expect(screen.getByText(/Retry Agent/i)).toBeInTheDocument();
    });

    fireEvent.change(screen.getByPlaceholderText(/abc-123/i), {
      target: { value: 'xyz-789' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Approve/i }));

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        'Incorrect code. Attempts remaining: 2',
      );
    });
    expect(screen.getByText(/Agent Pairing Request/i)).toBeInTheDocument();
  });

  it('clears pending request when countdown timer reaches zero', async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(sessionApiBackend, 'getPendingSessionApiPairing').mockResolvedValue({
        id: 'req-4',
        name: 'Expiring Agent',
        expiresInSeconds: 2,
      });

      render(<SessionApiPairingDialog />);

      await vi.waitFor(() => {
        expect(screen.getByText(/Expiring Agent/i)).toBeInTheDocument();
      });

      // Advance timers by 2 seconds
      act(() => {
        vi.advanceTimersByTime(2000);
      });

      await vi.waitFor(() => {
        expect(screen.queryByText(/Expiring Agent/i)).not.toBeInTheDocument();
      });
    } finally {
      vi.useRealTimers();
    }
  });
});
