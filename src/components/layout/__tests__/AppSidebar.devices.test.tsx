import { fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), dismiss: vi.fn() },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    debug: vi.fn(),
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

vi.mock('@/hooks/use-mobile', () => ({
  useIsMobile: () => false,
}));

vi.mock('@/context/AgentSessionListContext', () => ({
  useAgentSessionListState: () => ({
    sessions: [],
    hasMoreSessions: false,
    isLoadingMoreSessions: false,
    loadingChildrenParentIds: new Set<string>(),
  }),
  useAgentSessionListActions: () => ({
    loadMoreSessions: vi.fn(),
    ensureChildrenLoaded: vi.fn(),
  }),
}));

vi.mock('@/context/UpdateContext', () => ({
  useUpdateContext: () => ({ status: 'idle' }),
}));

vi.mock('@/features/agent/components/use-list-infinite-scroll', () => ({
  useInfiniteScroll: vi.fn(),
}));

vi.mock('@/features/agent/components/use-known-direct-child-counts', () => ({
  useKnownDirectChildCounts: () => new Map<string, number>(),
}));

vi.mock('@/features/scheduled-tasks/hooks/useScheduledTasks', () => ({
  useScheduledTasks: () => ({ tasks: [] }),
}));

import { SidebarProvider } from '@/components/ui/sidebar';
import AppSidebar from '../AppSidebar';

function renderSidebar() {
  return render(
    <MemoryRouter initialEntries={['/']}>
      <SidebarProvider>
        <AppSidebar />
        <Routes>
          <Route
            path="/devices"
            element={<div data-testid="devices-route-marker" />}
          />
        </Routes>
      </SidebarProvider>
    </MemoryRouter>,
  );
}

describe('AppSidebar Devices item (#3660)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('shows a Devices link in the sidebar', () => {
    renderSidebar();

    expect(
      screen.getByRole('link', { name: /Devices/ }),
    ).toBeInTheDocument();
  });

  it('navigates to /devices when the Devices link is clicked', async () => {
    renderSidebar();

    fireEvent.click(screen.getByRole('link', { name: /Devices/ }));

    expect(await screen.findByTestId('devices-route-marker')).toBeInTheDocument();
  });
});