// AgentWorkspacePanel panel-level drop handling tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers drops on the panel itself (no tree node
// target): directory drops set the workspace override, file drops go through
// the import flow (single and batch), mixed and multi-folder drops are
// rejected, and folder drops on root-level files delegate to the workspace
// override.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// now lives once in agentWorkspacePanelTestKit (#3689 G1.1) and each module
// keeps a one-line vi.mock registration below. The DnD handler capture is
// a superset in the kit; this suite resets and reads what it asserts on.

import { act, screen, waitFor } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
import * as backend from '@/lib/backend';
import { toast } from 'sonner';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';
// Evaluate the component graph under the mocks registered below before the
// first render: the kit's renderWorkspacePanel imports them lazily, and a
// lazily-imported graph would otherwise bypass the vi.mock registrations.
import '@/context/AgentFilePreviewContext';
import '../AgentFilePreviewHost';
import '../AgentWorkspacePanel';
import {
  mockChatActions,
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

describe('AgentWorkspacePanel – panel-level drop handling (#3689)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    mocks.dndHandlers.latest = undefined;
    mocks.dndHandlers.fileNode = undefined;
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

  it('sets workspace override directly for a dropped directory', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('directory');

    await renderWorkspacePanel();

    await act(async () => {
      mocks.dndHandlers.latest?.('drop', { paths: ['C:\\workspace'] });
    });

    await waitFor(() => {
      expect(backend.setWorkspaceOverride).toHaveBeenCalledWith(
        'session-123',
        'C:\\workspace',
      );
    });

    expect(backend.registerDroppedFiles).toHaveBeenCalledWith(['C:\\workspace']);
  });

  it('keeps dropped files on the existing import flow', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('file');

    await renderWorkspacePanel();

    await act(async () => {
      mocks.dndHandlers.latest?.('drop', { paths: ['C:\\workspace\\notes.md'] });
    });

    await waitFor(() => {
      expect(mockRustBackend.agentCallBuiltinTool).toHaveBeenCalledWith(
        'session-123',
        'workspace__importFiles',
        expect.objectContaining({
          files: [
            expect.objectContaining({
              srcAbsPath: 'C:\\workspace\\notes.md',
              destRelPath: 'notes.md',
            }),
          ],
        }),
      );
      expect(mockChatActions.appendToolMessages).toHaveBeenCalledWith([
        expect.objectContaining({
          role: 'assistant',
          source: 'ui',
        }),
        expect.objectContaining({
          role: 'tool',
          source: 'ui',
        }),
      ]);
      expect(mockChatActions.injectMessages).not.toHaveBeenCalled();
    });

    expect(backend.setWorkspaceOverride).not.toHaveBeenCalled();
  });

  it('batch imports multiple dropped files without changing workspace override', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('file');

    await renderWorkspacePanel();

    await act(async () => {
      mocks.dndHandlers.latest?.('drop', {
        paths: ['C:\\workspace\\notes.md', 'C:\\workspace\\todo.txt'],
      });
    });

    await waitFor(() => {
      expect(mockRustBackend.agentCallBuiltinTool).toHaveBeenCalledWith(
        'session-123',
        'workspace__importFiles',
        {
          files: [
            {
              srcAbsPath: 'C:\\workspace\\notes.md',
              destRelPath: 'notes.md',
            },
            {
              srcAbsPath: 'C:\\workspace\\todo.txt',
              destRelPath: 'todo.txt',
            },
          ],
        },
      );
    });

    expect(backend.registerDroppedFiles).toHaveBeenCalledWith([
      'C:\\workspace\\notes.md',
      'C:\\workspace\\todo.txt',
    ]);
    expect(backend.setWorkspaceOverride).not.toHaveBeenCalled();
  });

  it('rejects mixed file and folder drops', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType)
      .mockResolvedValueOnce('file')
      .mockResolvedValueOnce('directory');

    await renderWorkspacePanel();

    await act(async () => {
      mocks.dndHandlers.latest?.('drop', {
        paths: ['C:\\workspace\\notes.md', 'C:\\workspace-folder'],
      });
    });

    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith(
        'agent.workspace.dropMixedFoldersError',
      );
    });

    expect(backend.setWorkspaceOverride).not.toHaveBeenCalled();
    expect(mockRustBackend.agentCallBuiltinTool).not.toHaveBeenCalled();
  });

  it('rejects dropping multiple folders at once', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType)
      .mockResolvedValueOnce('directory')
      .mockResolvedValueOnce('directory');

    await renderWorkspacePanel();

    await act(async () => {
      mocks.dndHandlers.latest?.('drop', {
        paths: ['C:\\workspace-a', 'C:\\workspace-b'],
      });
    });

    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith(
        'agent.workspace.dropMixedFoldersError',
      );
    });

    expect(backend.setWorkspaceOverride).not.toHaveBeenCalled();
  });

  it('delegates folder drops on root-level files to workspace override', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('directory');
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      { name: 'README.md', isDirectory: false },
    ]);

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('README.md')).toBeInTheDocument();
    });

    await act(async () => {
      mocks.dndHandlers.fileNode?.('drop', {
        paths: ['/home/user/new-workspace'],
      });
    });

    await waitFor(() => {
      expect(backend.setWorkspaceOverride).toHaveBeenCalledWith(
        'session-123',
        '/home/user/new-workspace',
      );
    });
    expect(toast.error).not.toHaveBeenCalledWith(
      'agent.workspace.dropFolderIntoSubfolderError',
    );
  });
});
