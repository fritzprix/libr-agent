import { act, render, screen, fireEvent, waitFor } from '@testing-library/react';
import type { ReactElement } from 'react';
import { AgentWorkspacePanel } from '../AgentWorkspacePanel';
import { AgentFilePreviewHost } from '../AgentFilePreviewHost';
import { AgentFilePreviewProvider } from '@/context/AgentFilePreviewContext';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom';
import { openDialog } from '@/lib/backend/dialog';
import type {
  DragAndDropEvent,
  DragAndDropPayload,
} from '@/context/DnDContext';
import * as backend from '@/lib/backend';
import { toast } from 'sonner';
import * as pathApi from '@tauri-apps/api/path';
import { clearWorkspaceExpandedPathsCache } from '../workspace-panel/useWorkspaceFiles';

let latestHandler:
  | ((event: DragAndDropEvent, payload: DragAndDropPayload) => void)
  | undefined;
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
      latestHandler = handler;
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

describe('AgentWorkspacePanel', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    latestHandler = undefined;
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

  it('triggers file upload dialog on click', async () => {
    renderWorkspacePanel();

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
    renderWorkspacePanel();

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
    renderWorkspacePanel();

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

  it('sets workspace override directly for a dropped directory', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('directory');

    renderWorkspacePanel();

    await act(async () => {
      latestHandler?.('drop', { paths: ['C:\\workspace'] });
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

    renderWorkspacePanel();

    await act(async () => {
      latestHandler?.('drop', { paths: ['C:\\workspace\\notes.md'] });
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

    renderWorkspacePanel();

    await act(async () => {
      latestHandler?.('drop', {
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

    renderWorkspacePanel();

    await act(async () => {
      latestHandler?.('drop', {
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

    renderWorkspacePanel();

    await act(async () => {
      latestHandler?.('drop', {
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

  it('delegates folder drops on root-level files to workspace override', async () => {
    vi.mocked(backend.registerDroppedFiles).mockResolvedValue();
    vi.mocked(backend.checkDroppedPathType).mockResolvedValue('directory');
    mockRustBackend.listWorkspaceFiles.mockResolvedValueOnce([
      { name: 'README.md', isDirectory: false },
    ]);

    renderWorkspacePanel();

    await waitFor(() => {
      expect(screen.getByText('README.md')).toBeInTheDocument();
    });

    await act(async () => {
      fileNodeHandler?.('drop', {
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

    renderWorkspacePanel();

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

    renderWorkspacePanel();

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

    renderWorkspacePanel();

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

