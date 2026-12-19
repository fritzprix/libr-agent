import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  shouldShowWorkflowBanner,
  StatusBarWorkflowBanner,
} from '../StatusBarWorkflowBanner';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultValueOrOptions?: string | Record<string, unknown>,
    ) =>
      typeof defaultValueOrOptions === 'string'
        ? defaultValueOrOptions
        : key,
  }),
}));

vi.mock('@/components/ui/LoadingSpinner', () => ({
  default: () => <div>spinner</div>,
}));

describe('StatusBarWorkflowBanner', () => {
  const defaultProps = {
    workflowStatus: 'idle' as const,
    error: null,
    llmError: null,
    llmRetry: null,
    awaitingCompact: false,
    compacting: false,
    hasPendingApprovals: false,
    isRetrying: false,
    isResuming: false,
    onRetry: vi.fn(),
    onResume: vi.fn(),
  };

  beforeEach(() => {
    vi.clearAllMocks();
  });

  describe('shouldShowWorkflowBanner', () => {
    it('returns false for idle state without errors or approvals', () => {
      expect(
        shouldShowWorkflowBanner({
          error: null,
          llmError: null,
          awaitingCompact: false,
          compacting: false,
          hasPendingApprovals: false,
          workflowStatus: 'idle',
        }),
      ).toBe(false);
    });

    it('returns true when busy', () => {
      expect(
        shouldShowWorkflowBanner({
          error: null,
          llmError: null,
          awaitingCompact: false,
          compacting: false,
          hasPendingApprovals: false,
          workflowStatus: 'busy',
        }),
      ).toBe(true);
    });

    it('returns true when error is present', () => {
      expect(
        shouldShowWorkflowBanner({
          error: {
            displayMessage: 'LLM failed',
            type: 'AI_SERVICE_ERROR',
            recoverable: true,
          },
          llmError: null,
          awaitingCompact: false,
          compacting: false,
          hasPendingApprovals: false,
          workflowStatus: 'idle',
        }),
      ).toBe(true);
    });

    it('returns true when approvals are pending', () => {
      expect(
        shouldShowWorkflowBanner({
          error: null,
          llmError: null,
          awaitingCompact: false,
          compacting: false,
          hasPendingApprovals: true,
          workflowStatus: 'idle',
        }),
      ).toBe(true);
    });
  });

  it('renders nothing when idle and no banner conditions met', () => {
    render(<StatusBarWorkflowBanner {...defaultProps} />);
    expect(
      screen.queryByTestId('agent-workflow-status'),
    ).not.toBeInTheDocument();
  });

  it('renders busy state when workflowStatus is busy', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="busy"
      />,
    );
    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner).toBeInTheDocument();
    // #3398: the workflow state is exposed on the banner so the UI snapshot
    // runner can gate on it by selector, and busy is neutral — the old
    // warning orange is gone.
    expect(banner).toHaveAttribute('data-workflow-status', 'busy');
    expect(banner.className).toContain('bg-secondary/50');
    expect(banner.className).not.toContain('bg-warning');
  });

  it('announces non-error status transitions through a polite live region (#3562)', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="busy"
      />,
    );
    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner).toHaveAttribute('role', 'status');
    expect(banner).toHaveAttribute('aria-live', 'polite');
  });

  it('escalates error states to an assertive alert region (#3562)', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        error={{
          displayMessage: 'LLM failed',
          type: 'AI_SERVICE_ERROR',
          recoverable: true,
        }}
      />,
    );
    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner).toHaveAttribute('role', 'alert');
    expect(banner).toHaveAttribute('aria-live', 'assertive');
  });

  it('renders the queued state neutrally while an agent slot is awaited (#3398)', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="queued"
      />,
    );
    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner).toHaveAttribute('data-workflow-status', 'queued');
    expect(
      screen.getByText('Queued (Waiting for available agent slot...)'),
    ).toBeInTheDocument();
    expect(banner.className).toContain('bg-secondary/50');
    expect(banner.className).not.toContain('bg-warning');
  });

  it('renders paused state and fires onResume when continue button is clicked', () => {
    const onResume = vi.fn();
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="paused"
        onResume={onResume}
      />,
    );

    const continueBtn = screen.getByRole('button', { name: /continue/i });
    expect(continueBtn).toBeInTheDocument();
    fireEvent.click(continueBtn);
    expect(onResume).toHaveBeenCalledTimes(1);
  });

  it('summarizes the error with the guide title and offers no Retry in the banner (#3397)', () => {
    const onRetry = vi.fn();
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="error"
        error={{
          displayMessage: 'Connection failed',
          type: 'AI_SERVICE_ERROR',
          recoverable: true,
          errorClass: 'serverFault',
        }}
        onRetry={onRetry}
      />,
    );

    expect(screen.getByTestId('agent-workflow-status')).toBeInTheDocument();
    // The banner shows the same guide title the error bubble shows.
    expect(screen.getByText(/Service problem/)).toBeInTheDocument();
    // Raw technical text stays out of the banner.
    expect(
      screen.queryByText(/Connection failed/),
    ).not.toBeInTheDocument();
    // Actions live in the bubble, not the banner.
    expect(
      screen.queryByRole('button', { name: /retry/i }),
    ).not.toBeInTheDocument();
    expect(onRetry).not.toHaveBeenCalled();
  });

  it('keeps Retry for the workflow error state without an error object', () => {
    const onRetry = vi.fn();
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="error"
        onRetry={onRetry}
      />,
    );

    const retryBtn = screen.getByRole('button', { name: /retry/i });
    expect(retryBtn).toBeInTheDocument();
    fireEvent.click(retryBtn);
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it('uses the orange style for transient errors and red for userFixable ones (#3397)', () => {
    const { rerender } = render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        error={{
          displayMessage: 'raw',
          type: 'RATE_LIMIT_ERROR',
          recoverable: true,
          errorClass: 'transient',
        }}
      />,
    );

    let banner = screen.getByTestId('agent-workflow-status');
    expect(banner.className).toContain('bg-warning/10');
    expect(banner.className).toContain('text-warning-foreground');

    rerender(
      <StatusBarWorkflowBanner
        {...defaultProps}
        error={{
          displayMessage: 'bad key',
          type: 'AUTHENTICATION_ERROR',
          recoverable: false,
          errorClass: 'userFixable',
        }}
      />,
    );

    banner = screen.getByTestId('agent-workflow-status');
    expect(banner.className).toContain('bg-destructive/10');
    expect(banner.className).toContain('text-destructive');
  });

  it('renders awaiting approval message when hasPendingApprovals is true', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        hasPendingApprovals={true}
      />,
    );

    expect(screen.getByText(/Awaiting approval/i)).toBeInTheDocument();
  });

  it('shows the neutral reconnecting line while the client retries (#3398)', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="busy"
        llmRetry={{ attempt: 1, maxRetries: 2 }}
      />,
    );

    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner).toBeInTheDocument();
    // The i18n mock returns the key when options are passed.
    expect(screen.getByText(/statusReconnecting/)).toBeInTheDocument();
    // Neutral, like the compacting state — not the warning orange.
    expect(banner.className).toContain('bg-secondary/50');
    expect(banner.className).toContain('text-muted-foreground');
    expect(banner.className).not.toContain('bg-warning/10');
  });

  it('lets the error win over the reconnecting line (#3398)', () => {
    render(
      <StatusBarWorkflowBanner
        {...defaultProps}
        workflowStatus="busy"
        llmRetry={{ attempt: 1, maxRetries: 2 }}
        error={{
          displayMessage: 'raw',
          type: 'RATE_LIMIT_ERROR',
          recoverable: true,
          errorClass: 'transient',
        }}
      />,
    );

    const banner = screen.getByTestId('agent-workflow-status');
    expect(banner.className).toContain('bg-warning/10');
    expect(
      screen.queryByText(/statusReconnecting/),
    ).not.toBeInTheDocument();
  });

  it('uses neutral classes for busy and queued instead of warning (#3398)', () => {
    const { rerender } = render(
      <StatusBarWorkflowBanner {...defaultProps} workflowStatus="busy" />,
    );

    let banner = screen.getByTestId('agent-workflow-status');
    expect(banner.className).toContain('bg-secondary/50');
    expect(banner.className).not.toContain('bg-warning/10');

    rerender(
      <StatusBarWorkflowBanner {...defaultProps} workflowStatus="queued" />,
    );

    banner = screen.getByTestId('agent-workflow-status');
    expect(banner.className).toContain('bg-secondary/50');
    expect(banner.className).not.toContain('bg-warning/10');
    expect(screen.getByText(/Queued/)).toBeInTheDocument();
  });
});
