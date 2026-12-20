/**
 * Shared test kit for the AgentWorkspacePanel behaviour-split suites
 * (file-open, file-upload, panel-rendering, drop-handling, drop-targets).
 *
 * The ~116-line mock preamble that every split suite used to repeat lives
 * here once, following the agentChatViewTestKit pattern from #3709: the
 * hoisted session state, the DnD subscribe capture, the Rust-backend and
 * chat-action mock objects, one factory per mocked module, and
 * renderWorkspacePanel. Each suite keeps a one-line `vi.mock(path, factory)`
 * registration per module and imports the shared state it asserts on
 * (`mocks`, `mockRustBackend`, `mockChatActions`) from this kit.
 *
 * DnD capture superset: `mocks.dndHandlers` records every subscribed
 * handler (`latest`), the priority-8 file-node handler (`fileNode`) and the
 * priority-10 folder-node handler (`folderNode`). Each drop suite resets the
 * entries it asserts on in its beforeEach; the extra entries are inert for
 * suites that never read them.
 *
 * Module-shape mocks are singletons (`mockBackend`, `mockDialog`,
 * `mockPathApi`, `sonnerModule`): every factory returns the same object on
 * every call, so the component graph and a suite's own import of a mocked
 * module always resolve to the same spies.
 *
 * renderWorkspacePanel imports the real components through dynamic imports
 * at call time: a top-level `import '../AgentWorkspacePanel'` here makes the
 * module graph circular (kit -> component -> mocked module -> factory ->
 * kit) and vitest hangs on the cycle, so the kit must stay component-free
 * at its top level.
 */
import type { ReactElement } from 'react';
import { vi } from 'vitest';
import type {
  DragAndDropEvent,
  DragAndDropPayload,
} from '@/context/DnDContext';

const mocks = vi.hoisted(() => {
  type DnDHandler = (
    event: DragAndDropEvent,
    payload: DragAndDropPayload,
  ) => void;
  const dndHandlers: {
    latest?: DnDHandler;
    fileNode?: DnDHandler;
    folderNode?: DnDHandler;
  } = {};
  const subscribe = vi.fn(
    (_ref: unknown, handler: DnDHandler, options?: { priority?: number }) => {
      dndHandlers.latest = handler;
      if (options?.priority === 10) {
        dndHandlers.folderNode = handler;
      } else if (options?.priority === 8) {
        dndHandlers.fileNode = handler;
      }
      return vi.fn();
    },
  );
  return {
    sessionState: {
      session: { id: 'session-123' } as {
        id: string;
        workspaceIsolation?: string;
      },
    },
    dndHandlers,
    subscribe,
  };
});
export { mocks };

export const mockRustBackend = {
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

export const mockChatActions = {
  submit: vi.fn(),
  injectMessages: vi.fn(),
  appendToolMessages: vi.fn(),
};

// Module-shape singletons. Every factory below returns one of these objects
// instead of building fresh `vi.fn()`s per call: a factory that hands out a
// new spy each time can leave the component graph holding a different
// instance than the suite's own import, so the suite then asserts on a spy
// nothing ever calls ("Number of calls: 0").
export const mockBackend = {
  openWorkspaceInExplorer: vi.fn(),
  openWorkspaceInTerminal: vi.fn(),
  getWorkspaceOverride: vi.fn().mockResolvedValue(''),
  setWorkspaceOverride: vi.fn(),
  cancelWorkspaceOverride: vi.fn(),
  checkDroppedPathType: vi.fn(),
  registerDroppedFiles: vi.fn(),
};

export const mockDialog = {
  openDialog: vi.fn(),
};

export const mockPathApi = {
  join: vi.fn(),
};

export const mockToast = {
  success: vi.fn(),
  error: vi.fn(),
};

export const sonnerModule = {
  toast: mockToast,
};

// One factory per mocked module; suites register them with one-line
// `vi.mock(path, async () => (await import(kit)).factory())` calls.

export function rustBackendHookMock() {
  return {
    useRustBackend: () => mockRustBackend,
  };
}

export function backendModuleMock() {
  return mockBackend;
}

export function sessionContextMock() {
  return {
    useAgentSessionState: () => mocks.sessionState,
  };
}

export function chatContextMock() {
  return {
    useAgentChatActions: () => mockChatActions,
    useAgentChatState: () => ({}),
    useAgentChatMessages: () => ({ messages: [] }),
    useAgentChatMessageTail: () => ({ lastMessage: undefined }),
  };
}

export function dndContextMock() {
  const mockDnD = {
    get subscribe() {
      return mocks.subscribe;
    },
  };
  return {
    useDnDContext: () => mockDnD,
    useOptionalDnDContext: () => mockDnD,
  };
}

export function dialogModuleMock() {
  return mockDialog;
}

export function pathModuleMock() {
  return mockPathApi;
}

export function sonnerMock() {
  return sonnerModule;
}

export function loggerMock() {
  return {
    getLogger: () => ({
      info: vi.fn(),
      error: vi.fn(),
      warn: vi.fn(),
      debug: vi.fn(),
    }),
  };
}

export function i18nMock() {
  return {
    useTranslation: () => ({
      t: (key: string) => key,
    }),
  };
}

export async function renderWorkspacePanel(ui?: ReactElement) {
  const [
    { AgentWorkspacePanel },
    { AgentFilePreviewHost },
    { AgentFilePreviewProvider },
    { render },
  ] = await Promise.all([
    import('../AgentWorkspacePanel'),
    import('../AgentFilePreviewHost'),
    import('@/context/AgentFilePreviewContext'),
    import('@testing-library/react'),
  ]);
  return render(
    <AgentFilePreviewProvider>
      {ui ?? <AgentWorkspacePanel />}
      <AgentFilePreviewHost />
    </AgentFilePreviewProvider>,
  );
}
