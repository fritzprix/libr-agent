/**
 * Layout contract for `AppSidebar` (#3779): `SidebarContent` is the single
 * vertical scroll surface for Main nav, Library nav, and Recent Sessions, so
 * every navigation item stays reachable on short viewports in both expanded
 * and collapsed icon mode.
 */
import { fireEvent, render } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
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

const useIsMobileMock = vi.hoisted(() => vi.fn(() => false));
vi.mock('@/hooks/use-mobile', () => ({
  useIsMobile: useIsMobileMock,
}));

vi.mock('@/context/AgentSessionListContext', () => ({
  useAgentSessionListState: () => ({
    sessions: [
      {
        id: 'session-1',
        name: 'Alpha session',
        status: 'idle',
        model: 'test-model',
        provider: 'test-provider',
        createdAt: new Date('2026-03-20T00:00:00Z'),
        updatedAt: new Date('2026-03-20T00:00:00Z'),
        executionMode: 'normal',
      },
    ],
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

const useInfiniteScrollMock = vi.hoisted(() => vi.fn());
vi.mock('@/features/agent/components/use-list-infinite-scroll', () => ({
  useInfiniteScroll: useInfiniteScrollMock,
}));

vi.mock('@/features/agent/components/use-known-direct-child-counts', () => ({
  useKnownDirectChildCounts: () => new Map<string, number>(),
}));

vi.mock('@/features/scheduled-tasks/hooks/useScheduledTasks', () => ({
  useScheduledTasks: () => ({ tasks: [] }),
}));

import { SidebarProvider, SidebarTrigger } from '@/components/ui/sidebar';
import AppSidebar from '../AppSidebar';

function renderSidebar(options?: { defaultOpen?: boolean }) {
  return render(
    <MemoryRouter initialEntries={['/']}>
      <SidebarProvider defaultOpen={options?.defaultOpen}>
        <SidebarTrigger />
        <AppSidebar />
      </SidebarProvider>
    </MemoryRouter>,
  );
}

function sidebarContent(): HTMLElement {
  const content = document.querySelector('[data-slot="sidebar-content"]');
  expect(content).not.toBeNull();
  return content as HTMLElement;
}

describe('AppSidebar single scroll surface (#3779)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useIsMobileMock.mockReturnValue(false);
  });

  it('SidebarContent scrolls vertically in expanded and icon modes', () => {
    renderSidebar();

    const classes = sidebarContent().className.split(/\s+/);
    expect(classes).toContain('overflow-y-auto');
    expect(classes).toContain('overflow-x-hidden');
    expect(classes).toContain('no-scrollbar');
    // Overrides sidebar.tsx's icon-mode `overflow-hidden` default.
    expect(classes).toContain('group-data-[collapsible=icon]:overflow-y-auto');
    expect(classes).not.toContain('overflow-hidden');
  });

  it('renders Recent Sessions without a nested scroll container', () => {
    renderSidebar();

    const content = sidebarContent();
    expect(content.textContent).toContain('Alpha session');

    const nestedScrollers = Array.from(
      content.querySelectorAll<HTMLElement>('div'),
    ).filter(
      (element) =>
        element !== content && element.className.includes('overflow-y-auto'),
    );
    expect(nestedScrollers).toHaveLength(0);
  });

  it('keeps the infinite-scroll rootRef inside SidebarContent', () => {
    renderSidebar();

    expect(useInfiniteScrollMock).toHaveBeenCalled();
    const args = useInfiniteScrollMock.mock.calls.at(-1)?.[0] as {
      rootRef: React.RefObject<HTMLElement | null>;
    };
    expect(args.rootRef.current).toBeInstanceOf(HTMLElement);
    // findScrollParent walks up from rootRef and must resolve SidebarContent.
    expect(sidebarContent().contains(args.rootRef.current)).toBe(true);
  });

  it('keeps Main and Library groups at natural height (shrink-0)', () => {
    renderSidebar();

    const groups = Array.from(
      document.querySelectorAll<HTMLElement>('[data-sidebar="group"]'),
    );
    expect(groups.length).toBeGreaterThanOrEqual(3);
    for (const group of groups) {
      expect(group.className).toContain('shrink-0');
    }
  });

  it('shows Recent Sessions and labels in the mobile Sheet even when desktop state is collapsed', () => {
    useIsMobileMock.mockReturnValue(true);
    renderSidebar({ defaultOpen: false });

    const trigger = document.querySelector<HTMLButtonElement>(
      '[data-slot="sidebar-trigger"]',
    );
    expect(trigger).not.toBeNull();
    fireEvent.click(trigger!);

    const content = sidebarContent();
    expect(content.textContent).toContain('Alpha session');

    const footer = document.querySelector('[data-slot="sidebar-footer"]');
    expect(footer?.textContent).toContain('Settings');
  });

  it('still hides Recent Sessions when desktop sidebar is collapsed to icon mode', () => {
    useIsMobileMock.mockReturnValue(false);
    renderSidebar({ defaultOpen: false });

    const content = sidebarContent();
    expect(content.textContent).not.toContain('Alpha session');
  });
});