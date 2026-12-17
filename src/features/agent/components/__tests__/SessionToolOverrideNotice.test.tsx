import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { SessionToolOverrideNotice } from '../SessionToolOverrideNotice';

const mocks = vi.hoisted(() => ({
  session: null as
    | {
        id: string;
        status: string;
        toolOverrideActive?: boolean;
      }
    | null,
  resetSessionToolOverride: vi.fn(),
  isCompacting: vi.fn(() => false),
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({ session: mocks.session }),
  useAgentSessionActions: () => ({
    resetSessionToolOverride: mocks.resetSessionToolOverride,
  }),
}));

vi.mock('@/context/LLMServiceContext', () => ({
  useOptionalLLMService: () => ({ isCompacting: mocks.isCompacting }),
}));

vi.mock('sonner', () => ({
  toast: {
    success: mocks.toastSuccess,
    error: mocks.toastError,
  },
}));

vi.mock('../AgentToolsModal', () => ({
  default: ({ isOpen }: { isOpen: boolean }) =>
    isOpen ? <div data-testid="tools-modal-open" /> : null,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) =>
      typeof fallback === 'string' ? fallback : key,
  }),
}));

describe('SessionToolOverrideNotice', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.session = { id: 'session-1', status: 'idle', toolOverrideActive: true };
    mocks.isCompacting.mockReturnValue(false);
    mocks.resetSessionToolOverride.mockResolvedValue(undefined);
  });

  it('renders nothing when the session has no tool override', () => {
    mocks.session = {
      id: 'session-1',
      status: 'idle',
      toolOverrideActive: false,
    };

    const { container } = render(<SessionToolOverrideNotice />);

    expect(container).toBeEmptyDOMElement();
    expect(screen.queryByTestId('tool-override-notice')).toBeNull();
  });

  it('shows the override status and reset action when an override is active', () => {
    render(<SessionToolOverrideNotice />);

    expect(screen.getByTestId('tool-override-notice')).toBeInTheDocument();
    expect(screen.getByTestId('tool-override-reset')).toBeEnabled();
    expect(screen.getByTestId('tool-override-view-tools')).toBeInTheDocument();
  });

  it('calls the reset action and reports success', async () => {
    render(<SessionToolOverrideNotice />);

    fireEvent.click(screen.getByTestId('tool-override-reset'));

    await waitFor(() =>
      expect(mocks.resetSessionToolOverride).toHaveBeenCalledTimes(1),
    );
    expect(mocks.toastSuccess).toHaveBeenCalled();
  });

  it('surfaces the backend rejection as an error toast', async () => {
    mocks.resetSessionToolOverride.mockRejectedValue(
      new Error('Cannot reload session while it is busy.'),
    );
    render(<SessionToolOverrideNotice />);

    fireEvent.click(screen.getByTestId('tool-override-reset'));

    await waitFor(() =>
      expect(mocks.toastError).toHaveBeenCalledWith(
        'Cannot reload session while it is busy.',
      ),
    );
  });

  it('disables the reset action while the session is busy', () => {
    mocks.session = { id: 'session-1', status: 'busy', toolOverrideActive: true };
    render(<SessionToolOverrideNotice />);

    expect(screen.getByTestId('tool-override-reset')).toBeDisabled();
    fireEvent.click(screen.getByTestId('tool-override-reset'));
    expect(mocks.resetSessionToolOverride).not.toHaveBeenCalled();
  });

  it('disables the reset action while the session is queued or provisioning', () => {
    for (const status of ['queued', 'provisioning']) {
      mocks.session = { id: 'session-1', status, toolOverrideActive: true };
      const { unmount } = render(<SessionToolOverrideNotice />);

      expect(screen.getByTestId('tool-override-reset')).toBeDisabled();
      unmount();
    }
  });

  it('disables the reset action while context compression is running', () => {
    mocks.isCompacting.mockReturnValue(true);
    render(<SessionToolOverrideNotice />);

    expect(screen.getByTestId('tool-override-reset')).toBeDisabled();
  });

  it('opens the tools modal from the secondary action', () => {
    render(<SessionToolOverrideNotice />);

    fireEvent.click(screen.getByTestId('tool-override-view-tools'));

    expect(screen.getByTestId('tools-modal-open')).toBeInTheDocument();
  });
});
