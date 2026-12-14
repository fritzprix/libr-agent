import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { ComposerBusyTipStrip } from '../ComposerBusyTipStrip';
import {
  hrefToPath,
  pickWaitTip,
  SPOTLIGHT_STATE_KEY,
  WAIT_TIP_ROTATE_MS,
} from '@/features/spotlight';
import { DEFAULT_SPOTLIGHT_STATE } from '@/features/spotlight/types';

const mockNavigate = vi.fn();
let workflowStatus: 'idle' | 'busy' = 'idle';
const settingsMock = { showFeatureTips: true };

const { mockT, waitLineFor } = vi.hoisted(() => {
  function mockT(
    key: string,
    options?: { defaultValue?: string; title?: string },
  ): string {
    if (key === 'spotlight.waitLine' && options?.title) {
      return `Tip · ${options.title}`;
    }
    const item = /^spotlight\.items\.([^.]+)\.(title|body)$/.exec(key);
    if (item) {
      return `${item[1]}.${item[2]}`;
    }
    return options?.defaultValue ?? key;
  }

  function waitLineFor(titleKey: string): string {
    return mockT('spotlight.waitLine', { title: mockT(titleKey) });
  }

  return { mockT, waitLineFor };
});

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
  },
}));

vi.mock('@/features/scheduled-tasks/setupKnowledgeDistillSchedule', () => ({
  setupKnowledgeDistillSchedule: vi.fn().mockResolvedValue({
    created: true,
    assistantId: 'ast-1',
    task: { id: 'task-1' },
  }),
}));

vi.mock('swr', async () => {
  const actual = await vi.importActual<typeof import('swr')>('swr');
  return {
    ...actual,
    mutate: vi.fn(),
  };
});

vi.mock('react-router-dom', async () => {
  const actual =
    await vi.importActual<typeof import('react-router-dom')>(
      'react-router-dom',
    );
  return {
    ...actual,
    useNavigate: () => mockNavigate,
  };
});

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    get workflowStatus() {
      return workflowStatus;
    },
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: {
      display: {
        get showFeatureTips() {
          return settingsMock.showFeatureTips;
        },
      },
    },
  }),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: mockT,
  }),
}));

function createMemoryStorage() {
  const store = new Map<string, string>();
  return {
    getItem: vi.fn((key: string) => store.get(key) ?? null),
    setItem: vi.fn((key: string, value: string) => {
      store.set(key, String(value));
    }),
    removeItem: vi.fn((key: string) => {
      store.delete(key);
    }),
    clear: vi.fn(() => {
      store.clear();
    }),
  };
}

describe('ComposerBusyTipStrip', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('localStorage', createMemoryStorage());
    mockNavigate.mockReset();
    workflowStatus = 'idle';
    settingsMock.showFeatureTips = true;
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('hides when workflow is idle', () => {
    workflowStatus = 'idle';
    render(
      <MemoryRouter>
        <ComposerBusyTipStrip />
      </MemoryRouter>,
    );
    expect(screen.queryByTestId('composer-busy-tip-strip')).toBeNull();
  });

  it('shows a tip while busy and rotates', async () => {
    workflowStatus = 'busy';
    render(
      <MemoryRouter>
        <ComposerBusyTipStrip />
      </MemoryRouter>,
    );

    const first = pickWaitTip(DEFAULT_SPOTLIGHT_STATE);
    const second = pickWaitTip({
      ...DEFAULT_SPOTLIGHT_STATE,
      waitTipIndex: 1,
    });
    expect(first).not.toBeNull();
    expect(second).not.toBeNull();
    if (!first || !second) {
      return;
    }

    const tip = screen.getByTestId('composer-busy-tip');
    expect(tip).toHaveTextContent(waitLineFor(first.titleKey));

    await act(async () => {
      fireEvent.click(screen.getByTestId('composer-busy-tip'));
    });
    expect(mockNavigate).toHaveBeenCalledWith(hrefToPath(first.href));

    act(() => {
      vi.advanceTimersByTime(WAIT_TIP_ROTATE_MS);
    });

    // Settings CTA does not dismiss; rotation advances to the next wait tip.
    expect(screen.getByTestId('composer-busy-tip')).toHaveTextContent(
      waitLineFor(second.titleKey),
    );

    const stored = JSON.parse(
      localStorage.getItem(SPOTLIGHT_STATE_KEY) ?? '{}',
    ) as { waitTipIndex?: number };
    expect(stored.waitTipIndex).toBeGreaterThanOrEqual(1);
  });
});
