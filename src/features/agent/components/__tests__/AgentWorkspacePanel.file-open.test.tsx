// AgentWorkspacePanel file open and preview tests.
//
// Split from the 802-line AgentWorkspacePanel.test.tsx monolith (#3689,
// epic #3657). This suite covers opening files from the tree: previewable
// files open in the preview sheet via readWorkspaceFileContent, while
// non-previewable and oversized (>2MB) files go to the system default app.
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
