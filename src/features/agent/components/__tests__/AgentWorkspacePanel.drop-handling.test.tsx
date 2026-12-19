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
// is repeated per file because cross-file vi.mock does not apply in this
// vitest setup (#3685, #3682 precedents). The DnD handler capture is
// pruned to the handlers this suite reads (eslint no-unused-vars).

import { act, render, screen, waitFor } from '@testing-library/react';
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

let latestHandler:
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
      if (options?.priority === 8) {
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

describe('AgentWorkspacePanel – panel-level drop handling (#3689)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionState.session = { id: 'session-123' };
    vi.mocked(backend.getWorkspaceOverride).mockResolvedValue('');
    clearWorkspaceExpandedPathsCache();
    latestHandler = undefined;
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
});
