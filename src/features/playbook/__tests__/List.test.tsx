import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, waitFor, fireEvent } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { SWRConfig } from 'swr';
import PlaybookList from '../List';
import { listPlaybooks, deletePlaybook } from '@/lib/backend/playbooks';
import { listAssistants } from '@/lib/backend/assistants';
import type { Playbook } from '@/types/playbook';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) => {
      if (key === 'playbook.card.steps') return `${opts?.count ?? 0} Steps`;
      if (key === 'playbook.card.created') return `Created ${opts?.date ?? ''}`;
      if (key === 'playbook.deleteDialog.description') {
        return `Delete ${opts?.goal ?? ''}?`;
      }
      const labels: Record<string, string> = {
        'playbook.title': 'Playbooks',
        'playbook.description': 'Browse and execute automated workflows',
        'playbook.searchPlaceholder': 'Search playbooks...',
        'playbook.card.start': 'Start',
        'playbook.card.bookmark': 'Bookmark',
        'playbook.card.deleteTooltip': 'Delete Playbook',
        'playbook.deleteDialog.title': 'Delete Playbook',
        'playbook.deleteDialog.cancel': 'Cancel',
        'playbook.deleteDialog.confirm': 'Confirm Delete',
        'playbook.toasts.deleted': 'Playbook deleted',
        'playbook.toasts.deleteFailed': 'Failed to delete playbook',
      };
      return labels[key] ?? key;
    },
    i18n: { language: 'en' },
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
  },
}));

vi.mock('@/lib/backend/playbooks', () => ({
  listPlaybooks: vi.fn(),
  deletePlaybook: vi.fn(),
  togglePlaybookBookmark: vi.fn(),
}));

vi.mock('@/lib/backend/assistants', () => ({
  listAssistants: vi.fn(),
}));

vi.mock('@/lib/backend/agent-commands', () => ({
  getAgentSessionMetadata: vi.fn(),
}));

vi.mock('@/lib/date-utils', () => ({
  getDateFormatter: () => ({
    format: () => '10/6/2026',
  }),
}));

type PlaybookItem = Playbook & { id: string; createdAt: Date; updatedAt: Date };

function makePlaybook(overrides: Partial<PlaybookItem>): PlaybookItem {
  return {
    id: 'pb-1',
    agentId: 'asst-1',
    goal: 'Fix the nav bug',
    initialCommand: '',
    workflow: [
      {
        stepId: 's1',
        description: 'Step 1',
        action: { toolName: 't', purpose: 'p' },
        requiredData: [],
        outputVariable: 'out',
      },
    ],
    successCriteria: { description: 'done' },
    createdAt: new Date('2026-10-06T00:00:00Z'),
    updatedAt: new Date('2026-10-06T00:00:00Z'),
    isBookmarked: false,
    ...overrides,
  };
}

function renderList() {
  return render(
    <SWRConfig value={{ provider: () => new Map() }}>
      <MemoryRouter>
        <PlaybookList />
      </MemoryRouter>
    </SWRConfig>,
  );
}

describe('PlaybookList', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(listAssistants).mockResolvedValue([
      {
        id: 'asst-1',
        name: 'Coding Expert',
        systemPrompt: '',
        deletionProtected: false,
        createdAt: new Date(),
        updatedAt: new Date(),
      },
      {
        id: 'asst-2',
        name: 'Review Expert',
        systemPrompt: '',
        deletionProtected: false,
        createdAt: new Date(),
        updatedAt: new Date(),
      },
    ]);
  });

  it('displays total playbook count and decrements it after deleting one item', async () => {
    vi.mocked(listPlaybooks).mockResolvedValue([
      makePlaybook({ id: 'pb-1', agentId: 'asst-1', goal: 'Same Goal' }),
      makePlaybook({ id: 'pb-2', agentId: 'asst-1', goal: 'Same Goal' }),
    ]);
    vi.mocked(deletePlaybook).mockResolvedValue(undefined);

    renderList();

    await waitFor(() => {
      expect(screen.getByTestId('playbook-total-count')).toHaveTextContent('2');
    });

    const deleteButtons = screen.getAllByRole('button', {
      name: 'Delete Playbook',
    });
    expect(deleteButtons).toHaveLength(2);

    fireEvent.click(deleteButtons[0]);

    const confirmButton = await screen.findByRole('button', {
      name: 'Confirm Delete',
    });
    fireEvent.click(confirmButton);

    await waitFor(() => {
      expect(deletePlaybook).toHaveBeenCalledWith('pb-1', 'asst-1');
    });

    await waitFor(() => {
      expect(screen.getByTestId('playbook-total-count')).toHaveTextContent('1');
    });
  });

  it('uses composite (id, agentId) key when deleting playbooks that share an id', async () => {
    vi.mocked(listPlaybooks).mockResolvedValue([
      makePlaybook({
        id: 'shared-id',
        agentId: 'asst-1',
        goal: 'First Assistant Goal',
      }),
      makePlaybook({
        id: 'shared-id',
        agentId: 'asst-2',
        goal: 'Second Assistant Goal',
      }),
    ]);
    vi.mocked(deletePlaybook).mockResolvedValue(undefined);

    renderList();

    await waitFor(() => {
      expect(screen.getByText('Second Assistant Goal')).toBeInTheDocument();
    });

    const deleteButtons = screen.getAllByRole('button', {
      name: 'Delete Playbook',
    });
    fireEvent.click(deleteButtons[1]);

    const confirmButton = await screen.findByRole('button', {
      name: 'Confirm Delete',
    });
    fireEvent.click(confirmButton);

    await waitFor(() => {
      expect(deletePlaybook).toHaveBeenCalledWith('shared-id', 'asst-2');
    });

    await waitFor(() => {
      expect(
        screen.queryByText('Second Assistant Goal'),
      ).not.toBeInTheDocument();
    });
    expect(screen.getByText('First Assistant Goal')).toBeInTheDocument();
  });
});
