import '@testing-library/jest-dom';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import AgentSessionHeader from '../AgentSessionHeader';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) => fallback ?? key,
  }),
}));

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useOptionalAgentSessionState: () => ({
    session: { id: 'session-1', name: 'Stored Name' },
  }),
}));

describe('AgentSessionHeader – rename focus restore (#3583)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('returns focus to the rename trigger after saving', async () => {
    const onRenameSession = vi.fn().mockResolvedValue(undefined);
    render(<AgentSessionHeader onRenameSession={onRenameSession} />);

    fireEvent.click(screen.getByRole('button', { name: /Rename session/i }));

    const input = await screen.findByLabelText(/Edit session title/i);
    fireEvent.change(input, { target: { value: 'New Name' } });
    fireEvent.click(
      screen.getByRole('button', { name: /Save session title/i }),
    );

    await waitFor(() => {
      expect(onRenameSession).toHaveBeenCalledWith('New Name');
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: /Rename session/i }),
      );
    });
  });

  it('returns focus to the rename trigger after cancelling', async () => {
    render(
      <AgentSessionHeader
        onRenameSession={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: /Rename session/i }));
    fireEvent.click(
      await screen.findByRole('button', {
        name: /Cancel editing session title/i,
      }),
    );

    await waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: /Rename session/i }),
      );
    });
  });
});