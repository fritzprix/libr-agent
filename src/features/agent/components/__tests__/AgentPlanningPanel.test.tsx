import { render, screen } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentPlanningPanel } from '../AgentPlanningPanel';

const mockUpdateServiceContexts = vi.fn();

const chatState = vi.hoisted(() => ({
  serviceContexts: {} as Record<string, unknown>,
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({
    session: {
      id: 'session-1',
    },
  }),
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    serviceContexts: chatState.serviceContexts,
  }),
  useAgentChatActions: () => ({
    updateServiceContexts: mockUpdateServiceContexts,
  }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    error: vi.fn(),
    warn: vi.fn(),
    debug: vi.fn(),
  }),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

describe('AgentPlanningPanel', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    chatState.serviceContexts = {};
  });

  it('refreshes planning contexts when it becomes visible', () => {
    const { rerender } = render(<AgentPlanningPanel isVisible={false} />);

    expect(mockUpdateServiceContexts).not.toHaveBeenCalled();

    rerender(<AgentPlanningPanel isVisible />);

    expect(mockUpdateServiceContexts).toHaveBeenCalledTimes(1);
  });

  it('does not refresh again on rerender while still visible', () => {
    const { rerender } = render(<AgentPlanningPanel isVisible />);

    expect(mockUpdateServiceContexts).toHaveBeenCalledTimes(1);

    rerender(<AgentPlanningPanel isVisible />);

    expect(mockUpdateServiceContexts).toHaveBeenCalledTimes(1);
  });

  it('shows one progress summary and keeps each count in its section header', () => {
    chatState.serviceContexts = {
      planning: {
        structuredState: {
          goal: 'Fix the planning tab',
          todos: [
            { id: 1, title: 'First task', checked: true },
            { id: 2, title: 'Second task', checked: false },
          ],
        },
      },
    };

    render(<AgentPlanningPanel isVisible />);

    // #3329: the summary pills are gone; the percent appears exactly once
    // (getByText throws on multiple matches) and so does the task count.
    expect(screen.queryByText('1/2 agent.planning.tasks')).not.toBeInTheDocument();
    expect(screen.getByText('50%')).toBeInTheDocument();
    expect(screen.getByText('1/2')).toBeInTheDocument();
  });

  it('marks done todos with a Lucide check icon instead of text glyphs', () => {
    chatState.serviceContexts = {
      planning: {
        structuredState: {
          todos: [
            { id: 1, title: 'Done task', checked: true },
            { id: 2, title: 'Open task', checked: false },
          ],
        },
      },
    };

    const { container } = render(<AgentPlanningPanel isVisible />);

    expect(container.querySelectorAll('.lucide-check')).toHaveLength(1);
    expect(container.textContent).not.toContain('✓');
    expect(container.textContent).not.toContain('○');
  });
});
