import '@testing-library/jest-dom';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { MessageError } from '@/models/chat';
import { ErrorBubble } from '../ErrorBubble';

const mockNavigate = vi.fn();

const loggerMocks = vi.hoisted(() => ({
  info: vi.fn(),
  error: vi.fn(),
}));

const toastMocks = vi.hoisted(() => ({
  error: vi.fn(),
  success: vi.fn(),
}));

vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (_key: string, fallback?: string) => fallback ?? '',
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    error: toastMocks.error,
    success: toastMocks.success,
  },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => loggerMocks,
}));

const clipboardMocks = vi.hoisted(() => ({
  writeText: vi.fn(),
}));

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  writeText: (...args: unknown[]) => clipboardMocks.writeText(...args),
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
    clipboardMocks.writeText.mockResolvedValue(undefined);

    render(<ErrorBubble error={serverFaultError} />);
    fireEvent.click(screen.getByRole('button', { name: /Copy details/i }));

    await waitFor(() => {
      expect(clipboardMocks.writeText).toHaveBeenCalledWith(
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

describe('ErrorBubble actions (#3397)', () => {
  const quotaError: MessageError = {
    displayMessage: 'Usage limit reached',
    type: 'RATE_LIMIT_ERROR',
    recoverable: false,
    errorClass: 'userFixable',
  };

  const transientError: MessageError = {
    displayMessage: '429',
    type: 'RATE_LIMIT_ERROR',
    recoverable: true,
    errorClass: 'transient',
  };

  it('offers Change model and Open settings for userFixable quota errors, and no Retry', () => {
    render(<ErrorBubble error={quotaError} onChangeModel={vi.fn()} />);

    expect(
      screen.getByRole('button', { name: /Change model/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: /Open settings/i }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /Try Again/i }),
    ).not.toBeInTheDocument();
  });

  it('calls onChangeModel once when Change model is clicked', () => {
    const onChangeModel = vi.fn();
    render(<ErrorBubble error={quotaError} onChangeModel={onChangeModel} />);

    fireEvent.click(screen.getByRole('button', { name: /Change model/i }));
    expect(onChangeModel).toHaveBeenCalledTimes(1);
  });

  it('hides Change model when no onChangeModel handler is provided', () => {
    render(<ErrorBubble error={quotaError} />);

    expect(
      screen.queryByRole('button', { name: /Change model/i }),
    ).not.toBeInTheDocument();
  });

  it('opens settings from the guide Open settings button', () => {
    render(<ErrorBubble error={quotaError} />);

    fireEvent.click(screen.getByRole('button', { name: /Open settings/i }));
    expect(mockNavigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('hides Retry when the error is not recoverable', () => {
    render(
      <ErrorBubble
        error={{ ...transientError, recoverable: false }}
        onRetry={vi.fn()}
      />,
    );

    expect(
      screen.queryByRole('button', { name: /Try Again/i }),
    ).not.toBeInTheDocument();
  });

  it('offers Retry again after a model change even when the error is not recoverable', async () => {
    const onRetry = vi.fn().mockResolvedValue(undefined);
    render(
      <ErrorBubble
        error={{ ...transientError, recoverable: false }}
        onRetry={onRetry}
        retryAfterModelChange
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: /Try Again/i }));
    await waitFor(() => {
      expect(onRetry).toHaveBeenCalledTimes(1);
    });
  });

  it('shows a toast and re-enables Retry when the retry fails', async () => {
    const onRetry = vi.fn().mockRejectedValue(new Error('nope'));
    render(<ErrorBubble error={transientError} onRetry={onRetry} />);

    fireEvent.click(screen.getByRole('button', { name: /Try Again/i }));

    await waitFor(() => {
      expect(toastMocks.error).toHaveBeenCalled();
      expect(loggerMocks.error).toHaveBeenCalled();
    });
    expect(
      screen.getByRole('button', { name: /Try Again/i }),
    ).toBeEnabled();
  });

  it('shows exactly one settings button for a userFixable authentication error', () => {
    render(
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
      screen.queryByRole('button', {
        name: /Configure API Key in Settings/i,
      }),
    ).not.toBeInTheDocument();
    const settingsButtons = screen
      .getAllByRole('button')
      .filter((button) => /settings/i.test(button.textContent ?? ''));
    expect(settingsButtons).toHaveLength(1);
  });

  // #3397 acceptance: one bubble test per guide key, with the visible
  // buttons matching the action table in errorGuide.ts.
  it.each([
    {
      key: 'contextLimit',
      error: {
        displayMessage: 'context overflow',
        type: 'CONTEXT_LIMIT_ERROR' as const,
        recoverable: true,
        errorClass: 'userFixable' as const,
      },
      buttons: { retry: false, changeModel: true, openSettings: true },
    },
    {
      key: 'requestRejected',
      error: {
        displayMessage: 'rejected',
        type: 'AI_SERVICE_ERROR' as const,
        recoverable: true,
        errorClass: 'userFixable' as const,
      },
      buttons: { retry: false, changeModel: true, openSettings: true },
    },
    {
      key: 'rateLimit',
      error: {
        displayMessage: '429',
        type: 'RATE_LIMIT_ERROR' as const,
        recoverable: true,
        errorClass: 'transient' as const,
      },
      buttons: { retry: true, changeModel: false, openSettings: false },
    },
    {
      key: 'network',
      error: {
        displayMessage: 'socket hang up',
        type: 'NETWORK_ERROR' as const,
        recoverable: true,
        errorClass: 'transient' as const,
      },
      buttons: { retry: true, changeModel: false, openSettings: false },
    },
    {
      key: 'serverFault',
      error: {
        displayMessage: '503',
        type: 'AI_SERVICE_ERROR' as const,
        recoverable: true,
        errorClass: 'serverFault' as const,
      },
      buttons: { retry: true, changeModel: true, openSettings: false },
    },
    {
      key: 'generic',
      error: {
        displayMessage: 'mcp failed',
        type: 'MCP_ERROR' as const,
        recoverable: true,
      },
      buttons: { retry: true, changeModel: false, openSettings: false },
    },
  ])(
    'shows the table buttons for the $key guide key',
    ({ error, buttons }) => {
      render(
        <ErrorBubble
          error={error}
          onChangeModel={vi.fn()}
          onRetry={vi.fn()}
        />,
      );

      const expected: Record<keyof typeof buttons, RegExp> = {
        retry: /Try Again/i,
        changeModel: /Change model/i,
        openSettings: /Open settings/i,
      };
      for (const [action, name] of Object.entries(expected) as [
        keyof typeof buttons,
        RegExp,
      ][]) {
        if (buttons[action]) {
          expect(
            screen.getByRole('button', { name }),
          ).toBeInTheDocument();
        } else {
          expect(screen.queryByRole('button', { name })).toBeNull();
        }
      }
    },
  );
});
