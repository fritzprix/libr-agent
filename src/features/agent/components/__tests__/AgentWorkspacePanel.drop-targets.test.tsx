// AgentWorkspacePanel file tree drop target tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers drops onto file tree nodes: folder nodes
// import with the correct destRelPath, directories onto folder nodes are
// rejected, child file drops import into the parent folder, and dragging over
// a child highlights its parent folder.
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
import type {
  DragAndDropEvent,
  DragAndDropPayload,
} from '@/context/DnDContext';
import * as backend from '@/lib/backend';
import { toast } from 'sonner';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';

let folderNodeHandler:
  | ((event: DragAndDropEvent, payload: DragAndDropPayload) => void)
  | undefined;
let fileNodeHandler:
  | ((event: DragAndDropEvent, payload: DragAndDropPayload) => void)
  | undefined;
const mocks = vi.hoisted(() => ({
  sessionState: {
    session: { id: 'session-123' } as {
      id: string;
      workspaceIsolation?: string;
    },
  },
  subscribe: vi.fn(
    (
      _ref: unknown,
      handler: (event: DragAndDropEvent, payload: DragAndDropPayload) => void,
      options?: { priority?: number },
    ) => {
      if (options?.priority === 10) {
        folderNodeHandler = handler;
      } else if (options?.priority === 8) {
        fileNodeHandler = handler;
      }
      return vi.fn();
    },
  ),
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

describe('AgentWorkspacePanel – file tree drop targets (#3689)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    folderNodeHandler = undefined;
    fileNodeHandler = undefined;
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

    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    // In FileTreeNode, the directory node registers with priority: 10
    await act(async () => {
      folderNodeHandler?.('drop', {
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

    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('src')).toBeInTheDocument();
    });

    await act(async () => {
      folderNodeHandler?.('drop', {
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

    renderWorkspacePanel();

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
      fileNodeHandler?.('drop', {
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

    renderWorkspacePanel();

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
      fileNodeHandler?.('drag-over', {
        paths: ['/home/user/new-file.ts'],
      });
    });

    expect(srcFolderContainer).toHaveClass('ring-primary');

    // Leave child file -> parent folder highlight is removed
    await act(async () => {
      fileNodeHandler?.('leave', {});
    });

    expect(srcFolderContainer).not.toHaveClass('ring-primary');
  });
});
