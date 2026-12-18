import { createRef } from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import AgentDraftChatView from '../AgentDraftChatView';

const mockUseAgentDraftChat = vi.fn();
const mockUseWorkspaceFiles = vi.fn();

let dropdownMode:
  | { kind: 'types' | 'skills' | 'files' | 'tools' | 'playbooks'; items: unknown[] }
  | null = null;

const createDraftChatState = () => ({
  assistant: {
    id: 'assistant-1',
    name: 'Draft Assistant',
    description: 'Draft description',
    allowedBuiltInServiceAliases: [],
  },
  setAssistant: vi.fn(),
  isLoadingAssistant: false,
  input: '@file:src',
  setInput: vi.fn(),
  isSubmitting: false,
  overrideModel: undefined,
  setOverrideModel: vi.fn(),
  overrideProvider: undefined,
  setOverrideProvider: vi.fn(),
  builtinServices: [],
  mcpServers: [],
  pendingFiles: [],
  workspaceOverride: 'C:\\workspace',
  setWorkspaceOverride: vi.fn(),
  dragState: 'none',
  profileDragState: 'none',
  isAttachmentLoading: false,
  formRef: createRef<HTMLFormElement>(),
  profileAreaRef: createRef<HTMLDivElement>(),
  textareaRef: createRef<HTMLTextAreaElement>(),
  handleFileAdd: vi.fn(),
  handleFileRemove: vi.fn(),
  addFiles: vi.fn(),
  handleSubmit: vi.fn(),
  stage: { kind: 'typing-arg', typeName: 'file', query: 'src' } as const,
  typeResults: [],
  skillResults: [],
  onInputChange: vi.fn(),
  onTypeSelect: vi.fn(
    (typeName: string, currentValue: string) => currentValue + typeName,
  ),
  onArgSelect: vi.fn(
    (arg: string, currentValue: string) => `${currentValue}${arg}`,
  ),
  onDismiss: vi.fn(),
});

const mocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  toastError: vi.fn(),
  openDialog: vi.fn(),
}));

vi.mock('react-router-dom', async () => {
  const actual = await vi.importActual<typeof import('react-router-dom')>(
    'react-router-dom',
  );
  return {
    ...actual,
    useNavigate: () => mocks.navigate,
  };
});

vi.mock('sonner', () => ({
  toast: {
    error: (...args: unknown[]) => mocks.toastError(...args),
  },
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: string | { defaultValue?: string }) => {
      if (typeof options === 'string') return options;
      if (options && typeof options === 'object' && 'defaultValue' in options) {
        return options.defaultValue ?? key;
      }
      return key;
    },
  }),
}));

const settingsMock = {
  value: {
    advanced: {
      defaultMaxOutputTokens: 8192,
      thinkingEffort: 'off' as const,
    },
    serviceConfigs: {} as Record<string, unknown>,
    customProviders: [] as unknown[],
  },
  update: vi.fn(),
};

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => settingsMock,
}));

vi.mock('@/context/SettingsContext', () => ({
  useSettings: () => settingsMock,
}));

vi.mock('../hooks/useAgentDraftChat', () => ({
  useAgentDraftChat: () => mockUseAgentDraftChat(),
}));

vi.mock('../hooks/useWorkspaceFiles', () => ({
  useWorkspaceFiles: (...args: unknown[]) => mockUseWorkspaceFiles(...args),
}));

vi.mock('../components/AgentModelPicker', () => ({
  AgentModelPicker: () => <div data-testid="agent-model-picker" />,
}));

vi.mock('../components/InputTokenDropdown', () => ({
  InputTokenDropdown: ({
    mode,
  }: {
    mode: {
      kind: 'types' | 'skills' | 'files' | 'tools' | 'playbooks';
      items: unknown[];
    };
  }) => {
    dropdownMode = mode;
    return <div data-testid="input-token-dropdown" />;
  },
}));

vi.mock('../components/AgentDraftWorkspacePreviewPanel', () => ({
  AgentDraftWorkspacePreviewPanel: ({
    workspacePath,
  }: {
    workspacePath: string;
  }) => (
    <div
      data-testid="draft-workspace-preview"
      data-workspace-path={workspacePath}
    />
  ),
}));

vi.mock('@/features/assistant/AssistantEditor', () => {
  function MockAssistantEditor() {
    return <div data-testid="assistant-editor" />;
  }
  function MockAssistantEditorDialog({
    open,
  }: {
    open: boolean;
    onOpenChange: (open: boolean) => void;
    initialTab?: string;
  }) {
    return open ? <div data-testid="assistant-editor-dialog" /> : null;
  }
  MockAssistantEditor.Dialog = MockAssistantEditorDialog;
  return { default: MockAssistantEditor };
});

vi.mock('@/lib/backend/assistants', () => ({
  updateAssistant: vi.fn(),
}));

vi.mock('@/lib/backend/dialog', () => ({
  openDialog: (...args: unknown[]) => mocks.openDialog(...args),
}));

describe('AgentDraftChatView', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    dropdownMode = null;

    mockUseWorkspaceFiles.mockReturnValue([]);
    mockUseAgentDraftChat.mockReturnValue(createDraftChatState());
  });

  it('renders the draft workspace preview when workspace override is set', () => {
    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(screen.getByTestId('draft-workspace-preview')).toBeInTheDocument();
  });

  it('does not render the draft workspace preview without workspace override', () => {
    mockUseAgentDraftChat.mockReturnValue({
      ...createDraftChatState(),
      workspaceOverride: null,
      stage: { kind: 'idle' },
      input: '',
    });

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(
      screen.queryByTestId('draft-workspace-preview'),
    ).not.toBeInTheDocument();
  });

  it('uses workspace-scoped file suggestions for draft @file autocomplete', () => {
    mockUseWorkspaceFiles.mockReturnValue(['src/main.ts']);

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(mockUseWorkspaceFiles).toHaveBeenCalledWith(
      undefined,
      'src',
      'C:\\workspace',
    );
    expect(screen.getByTestId('input-token-dropdown')).toBeInTheDocument();
    expect(dropdownMode).toEqual({
      kind: 'files',
      items: ['src/main.ts'],
    });
  });

  it('opens the assistant tools editor from + Add tools without leaving draft', () => {
    mockUseAgentDraftChat.mockReturnValue({
      ...createDraftChatState(),
      workspaceOverride: null,
      stage: { kind: 'idle' },
      input: '',
    });

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(
      screen.queryByTestId('assistant-editor-dialog'),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '+ Add tools' }));

    expect(screen.getByTestId('assistant-editor-dialog')).toBeInTheDocument();
  });

  it('prevents submit and shows toast navigating to /settings when pressing Enter without configured providers', () => {
    settingsMock.value.serviceConfigs = {};
    settingsMock.value.customProviders = [];

    const draftState = {
      ...createDraftChatState(),
      input: 'hello world',
      stage: { kind: 'idle' } as const,
    };
    mockUseAgentDraftChat.mockReturnValue(draftState);

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    const textarea = screen.getByRole('textbox');
    fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: false });

    expect(draftState.handleSubmit).not.toHaveBeenCalled();
    expect(mocks.toastError).toHaveBeenCalledWith(
      expect.stringMatching(/AI 모델 제공자|llmRequired/i),
      expect.objectContaining({
        action: expect.objectContaining({
          onClick: expect.any(Function),
        }),
      }),
    );
    const enterToastCall = mocks.toastError.mock.calls[0];
    enterToastCall[1].action.onClick();
    expect(mocks.navigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('prevents submit and shows toast navigating to /settings?tab=ai-models when clicking submit button without configured providers', () => {
    settingsMock.value.serviceConfigs = {};
    settingsMock.value.customProviders = [];

    const draftState = {
      ...createDraftChatState(),
      input: 'hello world',
      stage: { kind: 'idle' } as const,
    };
    mockUseAgentDraftChat.mockReturnValue(draftState);

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    const sendButton = screen.getByRole('button', { name: /Send message/i });
    fireEvent.click(sendButton);

    expect(draftState.handleSubmit).not.toHaveBeenCalled();
    expect(mocks.toastError).toHaveBeenCalledWith(
      expect.stringMatching(/AI 모델 제공자|llmRequired/i),
      expect.objectContaining({
        action: expect.objectContaining({
          onClick: expect.any(Function),
        }),
      }),
    );
    const clickToastCall = mocks.toastError.mock.calls[0];
    clickToastCall[1].action.onClick();
    expect(mocks.navigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('shows the pick-work-location button inside the drop zone when no workspace is set', () => {
    mockUseAgentDraftChat.mockReturnValue({
      ...createDraftChatState(),
      workspaceOverride: null,
      stage: { kind: 'idle' } as const,
      input: '',
    });

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(
      screen.getByRole('button', { name: 'agent.workspace.pickLocation' }),
    ).toBeInTheDocument();
    expect(screen.getByText('agent.workspace.dropFolderHint')).toBeInTheDocument();
  });

  it('sets the workspace and shows the preview panel when the picker resolves a path', async () => {
    const setWorkspaceOverride = vi.fn();
    let draftState = {
      ...createDraftChatState(),
      workspaceOverride: null as string | null,
      setWorkspaceOverride,
      stage: { kind: 'idle' } as const,
      input: '',
    };
    mockUseAgentDraftChat.mockImplementation(() => draftState);
    mocks.openDialog.mockResolvedValue('/tmp/picked-workspace');

    const mk = () => (
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>
    );
    const { rerender } = render(mk());

    fireEvent.click(
      screen.getByRole('button', { name: 'agent.workspace.pickLocation' }),
    );

    await waitFor(() =>
      expect(setWorkspaceOverride).toHaveBeenCalledWith(
        '/tmp/picked-workspace',
      ),
    );

    // The hook now reports the override; the preview panel replaces the zone.
    draftState = { ...draftState, workspaceOverride: '/tmp/picked-workspace' };
    // Fresh element object: React bails out of rerender on an identical one.
    rerender(mk());

    expect(screen.getByTestId('draft-workspace-preview')).toHaveAttribute(
      'data-workspace-path',
      '/tmp/picked-workspace',
    );
    expect(
      screen.queryByRole('button', { name: 'agent.workspace.pickLocation' }),
    ).not.toBeInTheDocument();
  });

  it('keeps the drop zone and does not set a workspace when the picker is cancelled', async () => {
    const setWorkspaceOverride = vi.fn();
    mockUseAgentDraftChat.mockReturnValue({
      ...createDraftChatState(),
      workspaceOverride: null,
      setWorkspaceOverride,
      stage: { kind: 'idle' } as const,
      input: '',
    });
    mocks.openDialog.mockResolvedValue(null);

    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole('button', { name: 'agent.workspace.pickLocation' }),
    );

    await waitFor(() => expect(mocks.openDialog).toHaveBeenCalled());
    expect(setWorkspaceOverride).not.toHaveBeenCalled();
    expect(
      screen.getByRole('button', { name: 'agent.workspace.pickLocation' }),
    ).toBeInTheDocument();
  });

  it('hides the pick-work-location button when a workspace is already set', () => {
    render(
      <MemoryRouter>
        <AgentDraftChatView />
      </MemoryRouter>,
    );

    expect(
      screen.queryByRole('button', { name: 'agent.workspace.pickLocation' }),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId('draft-workspace-preview')).toBeInTheDocument();
  });
});
