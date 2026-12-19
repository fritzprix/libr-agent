// AgentWorkspacePanel panel rendering and accessible chrome tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers what the panel renders across session and
// visibility states: hidden-visibility DnD gating, header accessibility
// labels, the workspace status line, the custom-workspace notice, Docker
// badges, and focus targets for disabled action buttons during native opening.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// is repeated per file because cross-file vi.mock does not apply in this
// vitest setup (#3685, #3682 precedents). The DnD handler capture is
// pruned to the handlers this suite reads (eslint no-unused-vars).

import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { ReactElement } from 'react';
import { AgentWorkspacePanel } from '../AgentWorkspacePanel';
import { AgentFilePreviewHost } from '../AgentFilePreviewHost';
import { AgentFilePreviewProvider } from '@/context/AgentFilePreviewContext';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
import * as backend from '@/lib/backend';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';

const mocks = vi.hoisted(() => ({
  sessionState: {
    session: { id: 'session-123' } as {
      id: string;
      workspaceIsolation?: string;
    },
  },
  subscribe: vi.fn(() => vi.fn()),
}));
const mockRustBackend = {
  listWorkspaceFiles: vi.fn().mockResolvedValue([]),
  openWorkspaceFileWithDefaultApp: vi.fn(),
  readWorkspaceFileContent: vi.fn().mockResolvedValue({
    content: 'test content',
    isBinary: false,
    size: 12,
    mimeType: 'text/markdown',
  }),
  agentCallBuiltinTool: vi.fn(),
  getWorkspaceOverride: vi.fn().mockResolvedValue(''),
  setWorkspaceOverride: vi.fn(),
  cancelWorkspaceOverride: vi.fn(),
  openWorkspaceInExplorer: vi.fn(),
  openWorkspaceInTerminal: vi.fn(),
};
const mockChatActions = {
  submit: vi.fn(),
  injectMessages: vi.fn(),
  appendToolMessages: vi.fn(),
};

// Mock dependencies
vi.mock('@/hooks/use-rust-backend', () => {
  return {
    useRustBackend: () => mockRustBackend,
  };
});

vi.mock('@/lib/backend', () => ({
  openWorkspaceInExplorer: vi.fn(),
  openWorkspaceInTerminal: vi.fn(),
  getWorkspaceOverride: vi.fn().mockResolvedValue(''),
  setWorkspaceOverride: vi.fn(),
  cancelWorkspaceOverride: vi.fn(),
  checkDroppedPathType: vi.fn(),
  registerDroppedFiles: vi.fn(),
}));

vi.mock('@/context/AgentSessionContext', () => {
  return {
    useAgentSessionState: () => mocks.sessionState,
  };
});

vi.mock('@/context/AgentChatContext', () => {
  return {
    useAgentChatActions: () => mockChatActions,
    useAgentChatState: () => ({}),
    useAgentChatMessages: () => ({ messages: [] }),
    useAgentChatMessageTail: () => ({ lastMessage: undefined }),
  };
});

vi.mock('@/context/DnDContext', () => {
  const mockDnD = {
    subscribe: mocks.subscribe,
  };
  return {
    useDnDContext: () => mockDnD,
    useOptionalDnDContext: () => mockDnD,
  };
});

vi.mock('@/lib/backend/dialog', () => ({
  openDialog: vi.fn(),
}));

vi.mock('@tauri-apps/api/path', () => ({
  join: vi.fn(),
}));

// Mock sonner toast
vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
  },
}));

// Mock logger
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

function renderWorkspacePanel(
  ui: ReactElement = <AgentWorkspacePanel />,
) {
  return render(
    <AgentFilePreviewProvider>
      {ui}
      <AgentFilePreviewHost />
    </AgentFilePreviewProvider>,
  );
}

describe('AgentWorkspacePanel – panel rendering and accessible chrome (#3689)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    mockRustBackend.agentCallBuiltinTool.mockResolvedValue({
      content: [{ type: 'text', text: 'Imported files successfully' }],
      isError: false,
    });
    vi.mocked(pathApi.join).mockImplementation(
      async (basePath: string, childPath: string) => {
        if (basePath === './') {
          return `./${childPath}`;
        }
        return `${basePath}/${childPath}`;
      },
    );
  });

  it('skips DnD subscription while hidden', async () => {
    renderWorkspacePanel(<AgentWorkspacePanel isVisible={false} />);

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    expect(mocks.subscribe).not.toHaveBeenCalled();
  });

  it('renders accessibility labels correctly', async () => {
    renderWorkspacePanel();

    // Wait for initial load
    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    // Check buttons by aria-label
    expect(screen.getByLabelText('agent.workspace.openInExplorerAria')).toBeInTheDocument();
    expect(screen.getByLabelText('agent.workspace.openInTerminalAria')).toBeInTheDocument();
    expect(screen.getByLabelText('agent.workspace.refreshAria')).toBeInTheDocument();

    // Check input by aria-label
    expect(screen.getByLabelText('agent.workspace.overrideAria')).toBeInTheDocument();

    // Check upload zone by aria-label
    const uploadZone = screen.getByLabelText('agent.workspace.uploadAria');
    expect(uploadZone).toBeInTheDocument();
    expect(uploadZone).toHaveAttribute('role', 'button');
    expect(uploadZone).toHaveAttribute('tabIndex', '0');
  });

  it('does not render the root path or a duplicate workspace status line', async () => {
    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    // #3617: the hardcoded `./` heading is gone from the header.
    expect(screen.queryByText('./')).not.toBeInTheDocument();
    // The workspace title is shown once, in the panel eyebrow.
    expect(screen.getAllByText('agent.workspace.title')).toHaveLength(1);
  });

  it('shows the custom-workspace notice only once when an override is active', async () => {
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('/custom/ws');

    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.usingCustom')).toHaveLength(1);
    });
  });

  it('renders the Docker badge in the header for Docker-isolated sessions', () => {
    mocks.sessionState.session = { id: 'session-123', workspaceIsolation: 'docker' };

    renderWorkspacePanel();

    expect(screen.getAllByText('🐳 DOCKER')).toHaveLength(1);
  });

  it('renders the Docker badge in the tab variant header', () => {
    mocks.sessionState.session = { id: 'session-123', workspaceIsolation: 'docker' };

    renderWorkspacePanel(<AgentWorkspacePanel variant="tab" />);

    expect(screen.getAllByText('🐳 DOCKER')).toHaveLength(1);
  });

  it('does not render the Docker badge for non-Docker sessions', () => {
    renderWorkspacePanel();

    expect(screen.queryByText('🐳 DOCKER')).not.toBeInTheDocument();
  });

  it('provides accessible focus targets for disabled action buttons during native opening', async () => {
    // Keep the native opening pending
    let resolveOpening: () => void;
    const openingPromise = new Promise<void>((resolve) => {
      resolveOpening = resolve;
    });
    vi.mocked(backend.openWorkspaceInExplorer).mockReturnValue(openingPromise);

    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    const explorerButton = screen.getByLabelText(
      'agent.workspace.openInExplorerAria',
    );

    // Trigger the opening
    await act(async () => {
      fireEvent.click(explorerButton);
    });

    // Button should be disabled
    expect(explorerButton).toBeDisabled();

    // The wrapper span should now be focusable and have accessibility labels
    // We look for role="button" and the specific aria-label on the span
    const wrappers = screen.getAllByRole('button', {
      name: 'agent.workspace.openInExplorerAria',
    });
    // One is the disabled button, the other is the focusable span wrapper
    const focusableWrapper = wrappers.find(
      (el) => el.tagName.toLowerCase() === 'span',
    );

    expect(focusableWrapper).toBeInTheDocument();
    expect(focusableWrapper).toHaveAttribute('tabIndex', '0');
    expect(focusableWrapper).toHaveAttribute('aria-disabled', 'true');

    // Clean up
    await act(async () => {
      resolveOpening!();
    });
  });
});
