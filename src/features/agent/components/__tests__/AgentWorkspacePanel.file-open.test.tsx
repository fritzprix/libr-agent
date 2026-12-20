// AgentWorkspacePanel file open and preview tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers opening files from the tree: previewable
// files open in the preview sheet via readWorkspaceFileContent, while
// non-previewable and oversized (>2MB) files go to the system default app.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// now lives once in agentWorkspacePanelTestKit (#3689 G1.1) and each module
// keeps a one-line vi.mock registration below.

import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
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

describe('AgentWorkspacePanel – file open and preview (#3689)', () => {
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

  it('opens preview sheet for previewable file without calling external default app', async () => {
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      {
        name: 'notes.md',
        isDirectory: false,
        path: 'notes.md',
        size: 100,
        modified: null,
      },
    ]);

    await renderWorkspacePanel();

    const fileNode = await screen.findByText('notes.md');
    expect(fileNode).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(fileNode);
    });

    // Should NOT call openWorkspaceFileWithDefaultApp
    expect(
      mockRustBackend.openWorkspaceFileWithDefaultApp,
    ).not.toHaveBeenCalled();

    // Should load content via readWorkspaceFileContent
    await waitFor(() => {
      expect(mockRustBackend.readWorkspaceFileContent).toHaveBeenCalledWith(
        './notes.md',
        'session-123',
      );
    });
  });

  it('calls openWorkspaceFileWithDefaultApp for non-previewable files (e.g. docx)', async () => {
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      {
        name: 'report.docx',
        isDirectory: false,
        path: 'report.docx',
        size: 5000,
        modified: null,
      },
    ]);

    await renderWorkspacePanel();

    const fileNode = await screen.findByText('report.docx');
    expect(fileNode).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(fileNode);
    });

    // Directly opens in system default app
    await waitFor(() => {
      expect(
        mockRustBackend.openWorkspaceFileWithDefaultApp,
      ).toHaveBeenCalledWith('./report.docx', 'session-123');
    });

    expect(mockRustBackend.readWorkspaceFileContent).not.toHaveBeenCalled();
  });

  it('calls openWorkspaceFileWithDefaultApp directly for oversized files (>2MB) via dual size gate', async () => {
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      {
        name: 'large_code.ts',
        isDirectory: false,
        path: 'large_code.ts',
        size: 3 * 1024 * 1024, // 3MB
        modified: null,
      },
    ]);

    await renderWorkspacePanel();

    const fileNode = await screen.findByText('large_code.ts');
    expect(fileNode).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(fileNode);
    });

    // Pre-blocked by dual size gate, calls default app
    await waitFor(() => {
      expect(
        mockRustBackend.openWorkspaceFileWithDefaultApp,
      ).toHaveBeenCalledWith('./large_code.ts', 'session-123');
    });

    expect(mockRustBackend.readWorkspaceFileContent).not.toHaveBeenCalled();
  });
});
