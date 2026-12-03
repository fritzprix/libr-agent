import { fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { SessionPluginsOverview } from '@/types/skills';
import { SessionPluginsSection } from '../SessionPluginsSection';

const mockState = vi.hoisted(() => ({
  overview: undefined as SessionPluginsOverview | undefined,
  isLoading: false,
  error: undefined as Error | undefined,
  refresh: vi.fn(),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: { time?: string }) =>
      options?.time ? `${key}:${options.time}` : key,
  }),
}));

vi.mock('@/features/agent/hooks/useSessionPlugins', () => ({
  useSessionPlugins: () => ({
    overview: mockState.overview,
    isLoading: mockState.isLoading,
    error: mockState.error,
    refresh: mockState.refresh,
  }),
}));

describe('SessionPluginsSection', () => {
  beforeEach(() => {
    mockState.overview = undefined;
    mockState.isLoading = false;
    mockState.error = undefined;
    mockState.refresh = vi.fn();
  });

  it('shows a loading message while the plugin list is still loading', () => {
    mockState.isLoading = true;
    render(<SessionPluginsSection sessionId="s1" />);
    expect(
      screen.getByRole('status'),
    ).toHaveTextContent('agent.toolsModal.plugins.loading');
    expect(
      screen.queryByText('agent.toolsModal.plugins.empty'),
    ).not.toBeInTheDocument();
  });

  it('shows an error and retries when the plugin list fails to load', () => {
    mockState.error = new Error('offline');
    render(<SessionPluginsSection sessionId="s1" />);
    expect(screen.getByRole('alert')).toHaveTextContent(
      'agent.toolsModal.plugins.error',
    );
    expect(
      screen.queryByText('agent.toolsModal.plugins.empty'),
    ).not.toBeInTheDocument();
    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.toolsModal.plugins.retry',
      }),
    );
    expect(mockState.refresh).toHaveBeenCalledTimes(1);
  });

  it('shows the empty hint when no plugin is active', () => {
    mockState.overview = { active: [], history: [] };
    render(<SessionPluginsSection sessionId="s1" />);
    expect(
      screen.getByText('agent.toolsModal.plugins.empty'),
    ).toBeInTheDocument();
  });

  it('lists active plugins with scope, hooks and skills, plus history', () => {
    mockState.overview = {
      active: [
        {
          id: 'plugin-aaaa',
          sourceUrl: 'https://github.com/o/session-plugin',
          scope: 'session',
          installedAt: 1767323045,
          skillNames: ['alpha', 'beta'],
          hookEvents: ['SessionStart'],
          hooksApproved: true,
          enabled: true,
        },
        {
          id: 'plugin-bbbb',
          sourceUrl: 'https://github.com/o/global-plugin',
          scope: 'global',
          installedAt: 1767225600,
          skillNames: [],
          hookEvents: ['SessionStart'],
          hooksApproved: false,
          enabled: false,
        },
      ],
      history: [
        {
          sourceId: 'plugin-cccc',
          sourceUrl: 'https://github.com/o/old',
          action: 'uninstall',
          at: 1767398400,
        },
      ],
    };
    render(<SessionPluginsSection sessionId="s1" />);

    expect(
      screen.getByText('https://github.com/o/session-plugin'),
    ).toBeInTheDocument();
    expect(
      screen.getByText('https://github.com/o/global-plugin'),
    ).toBeInTheDocument();
    expect(
      screen.getByText('agent.toolsModal.plugins.scopeSession'),
    ).toBeInTheDocument();
    expect(
      screen.getByText('agent.toolsModal.plugins.scopeGlobal'),
    ).toBeInTheDocument();
    expect(screen.getByText(/alpha, beta/)).toBeInTheDocument();
    expect(
      screen.getByText(/agent\.toolsModal\.plugins\.hooksNotApproved/),
    ).toBeInTheDocument();
    expect(
      screen.getByText('agent.toolsModal.plugins.actionUninstall'),
    ).toBeInTheDocument();
  });
});
