import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import UserPromptDialog from '../UserPromptDialog';
import type { PendingUserPromptSummary } from '@/context/agent-session/types';

const mocks = vi.hoisted(() => ({
  submitUserPrompt: vi.fn(),
  cancelUserPrompt: vi.fn(),
  toastError: vi.fn(),
  loggerError: vi.fn(),
}));

vi.mock('@/lib/backend/agent-commands', () => ({
  submitUserPrompt: (...args: unknown[]) => mocks.submitUserPrompt(...args),
  cancelUserPrompt: (...args: unknown[]) => mocks.cancelUserPrompt(...args),
}));

vi.mock('sonner', () => ({
  toast: { error: (...args: unknown[]) => mocks.toastError(...args) },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: (...args: unknown[]) => mocks.loggerError(...args),
  }),
}));

const secretPrompt: PendingUserPromptSummary = {
  requestId: 'req-secret',
  kind: 'secret',
  payload: {
    kind: 'secret',
    variableName: 'GITHUB_TOKEN',
    label: 'GitHub token for this repo',
    reuseNote: 'This value is reused for this session.',
  },
  createdAt: '2026-11-04T00:00:00.000Z',
};

const questionPrompt: PendingUserPromptSummary = {
  requestId: 'req-question',
  kind: 'question',
  payload: {
    kind: 'question',
    questions: [
      {
        id: 'name',
        question: 'Release name?',
        description: 'Shown in the changelog.',
        multiSelect: false,
        allowCustom: false,
      },
      {
        id: 'branch',
        question: 'Which branch?',
        options: ['main', 'dev'],
        multiSelect: false,
        allowCustom: true,
      },
      {
        id: 'targets',
        question: 'Which targets?',
        options: ['linux', 'mac', 'win'],
        multiSelect: true,
        allowCustom: false,
      },
    ],
  },
  createdAt: '2026-11-04T00:00:00.000Z',
};

describe('UserPromptDialog', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.submitUserPrompt.mockResolvedValue({ success: true });
    mocks.cancelUserPrompt.mockResolvedValue({ success: true });
  });

  it('masks a secret value and submits it for the request id', async () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    expect(screen.getByText('A password is needed')).toBeInTheDocument();
    expect(screen.getByText('GitHub token for this repo')).toBeInTheDocument();
    expect(
      screen.getByText('This value is reused for this session.'),
    ).toBeInTheDocument();

    const input = screen.getByLabelText('GITHUB_TOKEN');
    expect(input).toHaveAttribute('type', 'password');

    fireEvent.change(input, { target: { value: 'ghp_supersecret' } });
    fireEvent.click(screen.getByRole('button', { name: 'Submit' }));

    await waitFor(() => {
      expect(mocks.submitUserPrompt).toHaveBeenCalledWith(
        'session-1',
        'req-secret',
        'ghp_supersecret',
      );
    });
  });

  it('submits all question answers together once each is answered', async () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={questionPrompt} />,
    );

    expect(screen.getByText('Your answer is needed')).toBeInTheDocument();
    expect(
      screen.getByText('The agent is waiting for your answer.'),
    ).toBeInTheDocument();
    expect(screen.getByText('Shown in the changelog.')).toBeInTheDocument();
    const submit = screen.getByRole('button', { name: 'Submit' });
    // #3587 B-11: Submit is no longer silently disabled while questions are
    // unanswered — the validation happens on the attempt instead.
    expect(submit).toBeEnabled();

    fireEvent.change(screen.getByLabelText('Release name?'), {
      target: { value: 'v0.9.1' },
    });
    fireEvent.click(screen.getByLabelText('Other'));
    fireEvent.change(screen.getByLabelText('Which branch? (other)'), {
      target: { value: 'release/0.9' },
    });

    // #3587 B-11: an attempt with one question still unanswered marks that
    // question and shows the remaining-count hint instead of submitting.
    fireEvent.click(submit);
    expect(mocks.submitUserPrompt).not.toHaveBeenCalled();
    expect(
      screen.getByTestId('user-prompt-remaining-hint'),
    ).toHaveTextContent('1 questions remaining');
    expect(
      screen
        .getAllByTestId('ask-user-question')
        .map((field) => field.getAttribute('data-unanswered')),
    ).toEqual([null, null, 'true']);

    fireEvent.click(screen.getByLabelText('linux'));
    fireEvent.click(screen.getByLabelText('win'));
    // The hint clears as soon as the last question is answered.
    expect(
      screen.queryByTestId('user-prompt-remaining-hint'),
    ).toBeNull();
    fireEvent.click(submit);

    await waitFor(() => {
      expect(mocks.submitUserPrompt).toHaveBeenCalledTimes(1);
    });
    const [sessionId, requestId, value] = mocks.submitUserPrompt.mock.calls[0];
    expect(sessionId).toBe('session-1');
    expect(requestId).toBe('req-question');
    expect(JSON.parse(String(value))).toEqual({
      name: 'v0.9.1',
      branch: 'release/0.9',
      targets: ['linux', 'win'],
    });
  });

  // #3587 B-11: the hint counts every unanswered question, and the first
  // attempt marks all of them — with 3-5 questions the user no longer hunts
  // for the missing answer.
  it('counts every unanswered question in the remaining hint', () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={questionPrompt} />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Submit' }));

    expect(mocks.submitUserPrompt).not.toHaveBeenCalled();
    expect(
      screen.getByTestId('user-prompt-remaining-hint'),
    ).toHaveTextContent('3 questions remaining');
    expect(
      screen
        .getAllByTestId('ask-user-question')
        .every((field) => field.getAttribute('data-unanswered') === 'true'),
    ).toBe(true);
  });

  it('hides the Other text field when a single choice moves to an option', () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={questionPrompt} />,
    );

    fireEvent.click(screen.getByLabelText('Other'));
    expect(screen.getByLabelText('Which branch? (other)')).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText('main'));
    expect(
      screen.queryByLabelText('Which branch? (other)'),
    ).not.toBeInTheDocument();
  });

  it('cancels through the backend instead of dismissing silently', async () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    await waitFor(() => {
      expect(mocks.cancelUserPrompt).toHaveBeenCalledWith(
        'session-1',
        'req-secret',
      );
    });
  });

  it('states the consequence of cancelling a question prompt', () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={questionPrompt} />,
    );

    expect(
      screen.getByText('Cancel and the agent continues without your answer.'),
    ).toBeInTheDocument();
  });

  it('states that cancelling a secret prompt saves nothing', () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    expect(
      screen.getByText(
        'Cancel and the agent continues without this value. Nothing is saved.',
      ),
    ).toBeInTheDocument();
  });

  it('shows the cancel hint before Escape cancels the prompt', async () => {
    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    const hint = screen.getByTestId('user-prompt-cancel-hint');
    expect(hint).toBeVisible();
    // The hint is visible before the Escape keypress, so the user knows the
    // consequence at the moment of the action (#3571).
    expect(mocks.cancelUserPrompt).not.toHaveBeenCalled();

    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });

    await waitFor(() => {
      expect(mocks.cancelUserPrompt).toHaveBeenCalledWith(
        'session-1',
        'req-secret',
      );
    });
  });

  it('surfaces a toast when cancelling fails', async () => {
    mocks.cancelUserPrompt.mockRejectedValue(new Error('backend down'));

    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    await waitFor(() => {
      expect(mocks.toastError).toHaveBeenCalledWith(
        'Failed to cancel the prompt.',
      );
    });
  });

  it('stays closed when no prompt waits', () => {
    render(<UserPromptDialog sessionId="session-1" promptState={null} />);

    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('keeps a failed submit visible and never logs the value', async () => {
    mocks.submitUserPrompt.mockRejectedValue(new Error('backend down'));

    render(
      <UserPromptDialog sessionId="session-1" promptState={secretPrompt} />,
    );

    fireEvent.change(screen.getByLabelText('GITHUB_TOKEN'), {
      target: { value: 'ghp_supersecret' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Submit' }));

    await waitFor(() => {
      expect(mocks.toastError).toHaveBeenCalledWith(
        'Failed to send your answer.',
      );
    });

    const logged = JSON.stringify(mocks.loggerError.mock.calls);
    expect(logged).not.toContain('ghp_supersecret');
  });
});
