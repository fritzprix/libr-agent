import '@testing-library/jest-dom';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { MessageError } from '@/models/chat';
import { ErrorBubble } from '../ErrorBubble';

const mockNavigate = vi.fn();

const loggerMocks = vi.hoisted(() => ({
  info: vi.fn(),
}));

vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (_key: string, fallback?: string) => fallback ?? '',
  }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => loggerMocks,
}));

describe('ErrorBubble', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockNavigate.mockClear();
  });

  it('logs the same error only once across rerenders', () => {
    const error: MessageError = {
      displayMessage: 'compact() received an empty response from the LLM',
      type: 'AI_SERVICE_ERROR',
      recoverable: true,
      details: {
        originalError: new Error('empty response'),
        timestamp: '2026-05-30T03:13:40.756Z',
      },
    };

    const { rerender } = render(<ErrorBubble error={error} />);

    rerender(<ErrorBubble error={error} />);
    rerender(<ErrorBubble error={{ ...error }} />);

    expect(loggerMocks.info).toHaveBeenCalledTimes(1);
    expect(loggerMocks.info).toHaveBeenCalledWith('Rendering error bubble', {
      error,
    });
  });

  it('logs a new error event when the error timestamp changes', () => {
    const firstOriginalError = new Error('empty response');
    const firstError: MessageError = {
      displayMessage: 'compact() received an empty response from the LLM',
      type: 'AI_SERVICE_ERROR',
      recoverable: true,
      details: {
        originalError: firstOriginalError,
        timestamp: '2026-05-30T03:13:40.756Z',
      },
    };

    const secondError: MessageError = {
      ...firstError,
      details: {
        originalError: firstOriginalError,
        timestamp: '2026-05-30T03:14:41.001Z',
      },
    };

    const { rerender } = render(<ErrorBubble error={firstError} />);

    rerender(<ErrorBubble error={secondError} />);

    expect(loggerMocks.info).toHaveBeenCalledTimes(2);
  });

  it('displays the "Go to Settings" button for AUTHENTICATION_ERROR and clicking navigates to /settings', () => {
    const error: MessageError = {
      displayMessage: 'Invalid API Key provided',
      type: 'AUTHENTICATION_ERROR',
      recoverable: false,
    };

    render(<ErrorBubble error={error} />);

    const settingsButton = screen.getByRole('button', {
      name: /Configure API Key in Settings/i,
    });
    expect(settingsButton).toBeInTheDocument();

    fireEvent.click(settingsButton);
    expect(mockNavigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('guides INVALID_CONTEXT_STATE to chat-interface context settings', () => {
    const error: MessageError = {
      displayMessage:
        'Prepared payload exceeds the effective context limit, but there is no ownership-safe compaction split that can reduce the live prompt. This session state is invalid and must not be committed.',
      type: 'CONTEXT_LIMIT_ERROR',
      recoverable: true,
      details: {
        originalError: {},
        errorCode: 'INVALID_CONTEXT_STATE',
        timestamp: '2026-10-08T11:35:39.894Z',
      },
    };

    render(<ErrorBubble error={error} />);

    expect(
      screen.getByText(
        /This session needs a larger context limit\. Open Settings, raise Max Input Context, then try again\./i,
      ),
    ).toBeInTheDocument();

    const settingsButton = screen.getByRole('button', {
      name: /Open Context Settings/i,
    });
    fireEvent.click(settingsButton);
    expect(mockNavigate).toHaveBeenCalledWith(
      '/settings?tab=chat-interface',
    );
  });
});

describe('ErrorBubble error guide (#3395)', () => {
  const serverFaultError: MessageError = {
    displayMessage: 'HTTP 503: upstream connect error',
    type: 'AI_SERVICE_ERROR',
    recoverable: true,
    errorClass: 'serverFault',
    details: {
      originalError: {},
      errorCode: 'RUST_EXECUTOR_HTTP',
      timestamp: '2026-12-11T00:00:00.000Z',
      context: { httpStatus: 503 },
    },
  };

  it('shows the localized body and hides the raw text behind a closed Details section', () => {
    const { container } = render(<ErrorBubble error={serverFaultError} />);

    expect(
      screen.getByText(
        /The AI service had a problem\. This is not your fault\./,
      ),
    ).toBeInTheDocument();

    const details = container.querySelector('details');
    expect(details).not.toBeNull();
    expect(details!.open).toBe(false);

    fireEvent.click(details!.querySelector('summary')!);
    expect(details!.open).toBe(true);

    const pre = details!.querySelector('pre');
    expect(pre!.textContent).toContain('HTTP 503: upstream connect error');
    expect(pre!.textContent).toContain('Code: RUST_EXECUTOR_HTTP');
    expect(pre!.textContent).toContain('Status: 503');
  });

  it('does not show the enum value anywhere', () => {
    render(<ErrorBubble error={serverFaultError} />);
    expect(screen.queryByText('AI_SERVICE_ERROR')).not.toBeInTheDocument();
  });

  it('copies the details text to the clipboard', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    render(<ErrorBubble error={serverFaultError} />);
    fireEvent.click(screen.getByRole('button', { name: /Copy details/i }));

    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(
        'HTTP 503: upstream connect error\nCode: RUST_EXECUTOR_HTTP\nStatus: 503',
      );
    });
  });

  it('uses the red border for userFixable and the orange border for transient and serverFault', () => {
    const { container: redContainer } = render(
      <ErrorBubble
        error={{
          displayMessage: 'bad key',
          type: 'AUTHENTICATION_ERROR',
          recoverable: false,
          errorClass: 'userFixable',
        }}
      />,
    );
    expect(
      redContainer.querySelector('[class*="border-destructive"]'),
    ).not.toBeNull();

    for (const errorClass of ['transient', 'serverFault'] as const) {
      const { container } = render(
        <ErrorBubble
          error={{
            displayMessage: 'raw',
            type: 'AI_SERVICE_ERROR',
            recoverable: true,
            errorClass,
          }}
        />,
      );
      expect(
        container.querySelector('[class*="border-warning"]'),
      ).not.toBeNull();
    }
  });

  it('shows the generic body and no Details section for an unclassified empty error', () => {
    const { container } = render(
      <ErrorBubble
        error={{
          displayMessage: '',
          type: 'AI_SERVICE_ERROR',
          recoverable: false,
        }}
      />,
    );

    expect(
      screen.getByText(
        /The request failed and we do not know the reason yet/,
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/An unknown error occurred/),
    ).not.toBeInTheDocument();
    expect(container.querySelector('details')).toBeNull();
  });
});
