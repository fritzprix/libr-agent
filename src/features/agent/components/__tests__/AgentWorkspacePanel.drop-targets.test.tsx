// AgentWorkspacePanel file tree drop target tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers drops onto file tree nodes: folder nodes
// import with the correct destRelPath, directories onto folder nodes are
// rejected, child file drops import into the parent folder, and dragging over
// a child highlights its parent folder.
//
// Test bodies and the beforeEach logic moved verbatim; the mock preamble
// now lives once in agentWorkspacePanelTestKit (#3689 G1.1) and each module
// keeps a one-line vi.mock registration below. The DnD handler capture is
// a superset in the kit; this suite resets and reads what it asserts on.

import { act, fireEvent, screen, waitFor } from '@testing-library/react';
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

describe('AgentWorkspacePanel – file tree drop targets (#3689)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    mocks.dndHandlers.folderNode = undefined;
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

  it('imports dropped files into specific folder node with correct destRelPath', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('file');
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      { name: 'src', isDirectory: true },
    ]);

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    // In FileTreeNode, the directory node registers with priority: 10
    await act(async () => {
      mocks.dndHandlers.folderNode?.('drop', {
        paths: ['/home/user/test.ts'],
      });
    });

    await waitFor(() => {
      expect(mockRustBackend.agentCallBuiltinTool).toHaveBeenCalledWith(
        'session-123',
        'workspace__importFiles',
        expect.objectContaining({
          files: expect.arrayContaining([
            expect.objectContaining({
              srcAbsPath: '/home/user/test.ts',
              destRelPath: 'src/test.ts',
            }),
          ]),
        }),
      );
    });
  });

  it('rejects dropping a directory onto a folder node', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('directory');
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      { name: 'src', isDirectory: true },
    ]);

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    await act(async () => {
      mocks.dndHandlers.folderNode?.('drop', {
        paths: ['/home/user/nested-dir'],
      });
    });

    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith(
        'agent.workspace.dropFolderIntoSubfolderError',
      );
    });
    expect(mockRustBackend.agentCallBuiltinTool).not.toHaveBeenCalled();
  });

  it('imports dropped files on child file item into parent folder', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('file');
    mockRustBackend.listWorkspaceFiles.mockImplementation(
      async (dirPath?: string) => {
        if (!dirPath || dirPath === './') {
          return [{ name: 'src', isDirectory: true }];
        }
        if (dirPath === './src' || dirPath === 'src') {
          return [{ name: 'index.ts', isDirectory: false }];
        }
        return [];
      },
    );

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    // Expand 'src' directory via its expand button
    const expandButton = await screen.findByRole('button', { name: 'Expand' });
    await act(async () => {
      fireEvent.click(expandButton);
    });

    const indexFile = await screen.findByText('index.ts');
    expect(indexFile).toBeInTheDocument();

    // Drop onto child file index.ts (registered with priority: 8)
    await act(async () => {
      mocks.dndHandlers.fileNode?.('drop', {
        paths: ['/home/user/new-file.ts'],
      });
    });

    await waitFor(() => {
      expect(mockRustBackend.agentCallBuiltinTool).toHaveBeenCalledWith(
        'session-123',
        'workspace__importFiles',
        expect.objectContaining({
          files: expect.arrayContaining([
            expect.objectContaining({
              srcAbsPath: '/home/user/new-file.ts',
              destRelPath: 'src/new-file.ts',
            }),
          ]),
        }),
      );
    });
  });

  it('highlights parent folder when dragging over a child file node and clears on leave', async () => {
    mockRustBackend.listWorkspaceFiles.mockImplementation(
      async (dirPath?: string) => {
        if (!dirPath || dirPath === './') {
          return [{ name: 'src', isDirectory: true }];
        }
        if (dirPath === './src' || dirPath === 'src') {
          return [{ name: 'index.ts', isDirectory: false }];
        }
        return [];
      },
    );

    await renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    const expandButton = await screen.findByRole('button', { name: 'Expand' });
    await act(async () => {
      fireEvent.click(expandButton);
    });

    expect(await screen.findByText('index.ts')).toBeInTheDocument();

    const srcFolderContainer = screen.getByText('src').closest('.group');
    expect(srcFolderContainer).not.toHaveClass('ring-primary');

    // Drag over child file -> parent folder is highlighted
    await act(async () => {
      mocks.dndHandlers.fileNode?.('drag-over', {
        paths: ['/home/user/new-file.ts'],
      });
    });

    expect(srcFolderContainer).toHaveClass('ring-primary');

    // Leave child file -> parent folder highlight is removed
    await act(async () => {
      mocks.dndHandlers.fileNode?.('leave', {});
    });

    expect(srcFolderContainer).not.toHaveClass('ring-primary');
  });
});
