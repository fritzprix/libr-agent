// AgentWorkspacePanel panel rendering and accessible chrome tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers what the panel renders across session and
// visibility states: hidden-visibility DnD gating, header accessibility
// labels, the workspace status line, the custom-workspace notice, Docker
// badges, and focus targets for disabled action buttons during native opening.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// now lives once in agentWorkspacePanelTestKit (#3689 G1.1) and each module
// keeps a one-line vi.mock registration below.

import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
import { AgentWorkspacePanel } from '../AgentWorkspacePanel';
import * as backend from '@/lib/backend';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';
// Evaluate the component graph under the mocks registered below before the
// first render: the kit's renderWorkspacePanel imports them lazily, and a
// lazily-imported graph would otherwise bypass the vi.mock registrations.
import '@/context/AgentFilePreviewContext';
import '../AgentFilePreviewHost';
import {
  mockRustBackend,
  mocks,
  renderWorkspacePanel,
} from './agentWorkspacePanelTestKit';

// ---------------------------------------------------------------------------
// Module mocks are registered against the shared test kit
// (agentWorkspacePanelTestKit): the hoisted session/DnD state, the backend
// and chat-action mocks, and renderWorkspacePanel live there (#3689 G1.1).
// ---------------------------------------------------------------------------
vi.mock('@/hooks/use-rust-backend', async () =>
  (await import('./agentWorkspacePanelTestKit')).rustBackendHookMock(),
);
vi.mock('@/lib/backend', async () =>
  (await import('./agentWorkspacePanelTestKit')).backendModuleMock(),
);
vi.mock('@/context/AgentSessionContext', async () =>
  (await import('./agentWorkspacePanelTestKit')).sessionContextMock(),
);
vi.mock('@/context/AgentChatContext', async () =>
  (await import('./agentWorkspacePanelTestKit')).chatContextMock(),
);
vi.mock('@/context/DnDContext', async () =>
  (await import('./agentWorkspacePanelTestKit')).dndContextMock(),
);
vi.mock('@/lib/backend/dialog', async () =>
  (await import('./agentWorkspacePanelTestKit')).dialogModuleMock(),
);
vi.mock('@tauri-apps/api/path', async () =>
  (await import('./agentWorkspacePanelTestKit')).pathModuleMock(),
);
vi.mock('sonner', async () =>
  (await import('./agentWorkspacePanelTestKit')).sonnerMock(),
);
vi.mock('@/lib/logger', async () =>
  (await import('./agentWorkspacePanelTestKit')).loggerMock(),
);
vi.mock('react-i18next', async () =>
  (await import('./agentWorkspacePanelTestKit')).i18nMock(),
);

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
    await renderWorkspacePanel(<AgentWorkspacePanel isVisible={false} />);

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    expect(mocks.subscribe).not.toHaveBeenCalled();
  });

  it('renders accessibility labels correctly', async () => {
    await renderWorkspacePanel();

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
    await renderWorkspacePanel();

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

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.usingCustom')).toHaveLength(1);
    });
  });

  it('renders the Docker badge in the header for Docker-isolated sessions', async () => {
    mocks.sessionState.session = { id: 'session-123', workspaceIsolation: 'docker' };

    await renderWorkspacePanel();

    expect(screen.getAllByText('🐳 DOCKER')).toHaveLength(1);
  });

  it('renders the Docker badge in the tab variant header', async () => {
    mocks.sessionState.session = { id: 'session-123', workspaceIsolation: 'docker' };

    await renderWorkspacePanel(<AgentWorkspacePanel variant="tab" />);

    expect(screen.getAllByText('🐳 DOCKER')).toHaveLength(1);
  });

  it('does not render the Docker badge for non-Docker sessions', async () => {
    await renderWorkspacePanel();

    expect(screen.queryByText('🐳 DOCKER')).not.toBeInTheDocument();
  });

  it('provides accessible focus targets for disabled action buttons during native opening', async () => {
    // Keep the native opening pending
    let resolveOpening: () => void;
    const openingPromise = new Promise<void>((resolve) => {
      resolveOpening = resolve;
    });
    vi.mocked(backend.openWorkspaceInExplorer).mockReturnValue(openingPromise);

    await renderWorkspacePanel();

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
