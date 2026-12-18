import { act, fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { safeInvoke } from '@/lib/backend/core';
import type { SessionRuntimeServerState } from '@/models/agent-ipc';
import { SessionLoadingOverlay } from '../SessionLoadingOverlay';

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: vi.fn().mockResolvedValue(null),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

describe('SessionLoadingOverlay', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  // #3577: dimmed chrome text sits at opacity-90 and the blocking-label
  // pulse stops under prefers-reduced-motion.
  it('dims chrome at opacity-90 and guards the pulse with motion-reduce (#3577)', () => {
    const servers: SessionRuntimeServerState[] = [
      { name: 's1', transport: 'stdio', status: 'ready', toolCount: 1 },
    ];

    const { container } = render(
      <SessionLoadingOverlay
        label="Loading session"
        variant="blocking"
        servers={servers}
      />,
    );

    expect(container.querySelector('.opacity-90')).not.toBeNull();
    const pulsing = container.querySelector('.animate-pulse');
    expect(pulsing).not.toBeNull();
    expect(pulsing?.className).toContain('motion-reduce:animate-none');
  });

  it('renders servers list and shows retry button for failed servers when sessionId is provided', async () => {
    const servers: SessionRuntimeServerState[] = [
      {
        name: 'test-server',
        transport: 'stdio',
        status: 'failed',
        toolCount: 0,
        error: 'Process exited with code 1',
      },
      {
        name: 'ready-server',
        transport: 'http',
        status: 'ready',
        toolCount: 5,
      },
    ];

    render(
      <SessionLoadingOverlay
        label="Loading session"
        sessionId="sess-123"
        variant="blocking"
        servers={servers}
      />,
    );

    expect(screen.getByText('test-server')).toBeInTheDocument();
    expect(screen.getByText('ready-server')).toBeInTheDocument();

    const retryButton = screen.getByRole('button', { name: /common\.retry/i });
    expect(retryButton).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(retryButton);
    });

    expect(safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 'sess-123',
      serverName: 'test-server',
    });
  });

  it('does not render retry button if sessionId is not provided', () => {
    const servers: SessionRuntimeServerState[] = [
      {
        name: 'test-server',
        transport: 'stdio',
        status: 'failed',
        toolCount: 0,
        error: 'Process exited with code 1',
      },
    ];

    render(
      <SessionLoadingOverlay
        label="Loading session"
        variant="blocking"
        servers={servers}
      />,
    );

    expect(screen.getByText('test-server')).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /common\.retry/i }),
    ).not.toBeInTheDocument();
  });

  it('renders the alert role and both recovery actions in the failed state', () => {
    // #3561: the failed state was a dead end with no announcement; the
    // error block carries role="alert" and the actions row offers
    // session-level retry and back-to-sessions.
    const onRetry = vi.fn();
    const onBack = vi.fn();

    render(
      <SessionLoadingOverlay
        label="Loading session"
        sessionId="sess-123"
        variant="blocking"
        initializationError="Docker failed to start"
        initResult="failed"
        onRetry={onRetry}
        onBack={onBack}
      />,
    );

    expect(screen.getByRole('alert')).toHaveTextContent(
      'Docker failed to start',
    );

    const retryButton = screen.getByRole('button', {
      name: /agent\.chat\.retrySessionStart/i,
    });
    const backButton = screen.getByRole('button', {
      name: /agent\.chat\.backToSessions/i,
    });

    fireEvent.click(retryButton);
    expect(onRetry).toHaveBeenCalledTimes(1);
    fireEvent.click(backButton);
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it('announces the failed state even when no error message is provided', () => {
    // #3561: `initResult === 'failed'` can arrive with no initializationError
    // string. Before the fix the heading was aria-hidden and the alert region
    // was empty, so screen readers announced nothing at all.
    render(
      <SessionLoadingOverlay
        label="Loading session"
        sessionId="sess-123"
        variant="blocking"
        initResult="failed"
      />,
    );

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Loading session');
    expect(alert).not.toHaveTextContent(/^\s*$/);
  });

  it('does not render the alert role or recovery actions while loading', () => {
    render(
      <SessionLoadingOverlay
        label="Loading session"
        sessionId="sess-123"
        variant="blocking"
        onRetry={vi.fn()}
        onBack={vi.fn()}
      />,
    );

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /agent\.chat\./i }),
    ).not.toBeInTheDocument();
  });

  it('omits the retry action when no sessionId is available', () => {
    render(
      <SessionLoadingOverlay
        label="Loading session"
        variant="blocking"
        initializationError="Startup failed"
        initResult="failed"
        onRetry={vi.fn()}
        onBack={vi.fn()}
      />,
    );

    expect(screen.getByRole('alert')).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /agent\.chat\.retrySessionStart/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: /agent\.chat\.backToSessions/i }),
    ).toBeInTheDocument();
  });
});
