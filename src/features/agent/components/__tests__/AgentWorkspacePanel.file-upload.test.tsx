// AgentWorkspacePanel file upload dialog tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers the upload zone triggering the native
// file dialog via click, Enter, and Space.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// now lives once in agentWorkspacePanelTestKit (#3689 G1.1) and each module
// keeps a one-line vi.mock registration below.

import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
import { openDialog } from '@/lib/backend/dialog';
import * as backend from '@/lib/backend';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';
// Evaluate the component graph under the mocks registered below before the
// first render: the kit's renderWorkspacePanel imports them lazily, and a
// lazily-imported graph would otherwise bypass the vi.mock registrations.
import '@/context/AgentFilePreviewContext';
import '../AgentFilePreviewHost';
import '../AgentWorkspacePanel';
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

describe('AgentWorkspacePanel – file upload dialog triggers (#3689)', () => {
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

  it('triggers file upload dialog on click', async () => {
    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    const uploadZone = screen.getByLabelText('agent.workspace.uploadAria');
    await act(async () => {
      fireEvent.click(uploadZone);
    });

    expect(vi.mocked(openDialog)).toHaveBeenCalledWith({
      multiple: true,
      title: 'agent.workspace.selectFilesTitle',
    });
  });

  it('triggers file upload dialog on Enter key', async () => {
    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    const uploadZone = screen.getByLabelText('agent.workspace.uploadAria');
    await act(async () => {
      fireEvent.keyDown(uploadZone, { key: 'Enter' });
    });

    expect(vi.mocked(openDialog)).toHaveBeenCalledWith({
      multiple: true,
      title: 'agent.workspace.selectFilesTitle',
    });
  });

  it('triggers file upload dialog on Space key', async () => {
    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getAllByText('agent.workspace.title').length).toBeGreaterThan(
        0,
      );
    });

    const uploadZone = screen.getByLabelText('agent.workspace.uploadAria');
    await act(async () => {
      fireEvent.keyDown(uploadZone, { key: ' ' });
    });

    expect(vi.mocked(openDialog)).toHaveBeenCalledWith({
      multiple: true,
      title: 'agent.workspace.selectFilesTitle',
    });
  });
});
