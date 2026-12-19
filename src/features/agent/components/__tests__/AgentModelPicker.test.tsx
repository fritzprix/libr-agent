import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@/components/ui/tooltip', () => ({
  Tooltip: ({
    children,
    open,
  }: {
    children: ReactNode;
    open?: boolean;
  }) => (
    <div data-open={open === false ? 'false' : 'true'}>{children}</div>
  ),
  TooltipTrigger: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
  TooltipContent: ({ children }: { children: ReactNode }) => (
    <span role="tooltip">{children}</span>
  ),
  TooltipProvider: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
}));

import { encodeModelChoice } from '@/lib/ai-service/model-choice-encoding';
import type { ModelInfo } from '@/lib/llm-config-manager';
import { AgentModelPicker } from '../AgentModelPicker';

const mockNavigate = vi.fn();

const mockGroupedModelsState = vi.hoisted(() => ({
  groupedModels: [
    {
      providerId: 'ollama',
      label: 'Ollama',
      models: {
        'model-1': {
          id: 'model-1',
          name: 'Model 1',
          contextWindow: 128000,
          supportReasoning: true,
          supportTools: true,
          supportStreaming: true,
          cost: { input: 0, output: 0 },
          description: 'Test model',
        },
      },
    },
    {
      providerId: 'custom:local1',
      label: 'Local vLLM',
      models: {},
    },
  ],
  hasConfiguredProviders: true,
  isRefreshing: false,
  refreshModels: vi.fn().mockResolvedValue(undefined),
  canRefresh: true,
  refreshBlockedReason: 'allowed',
  getModelInfo: vi.fn((): ModelInfo | undefined => undefined),
}));

vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: string | Record<string, unknown>) => {
      if (typeof options === 'string') {
        return options;
      }
      if (options && typeof options === 'object' && 'defaultValue' in options) {
        return String(options.defaultValue);
      }
      return key;
    },
  }),
}));

vi.mock('@/components/ui/select', () => ({
  Select: ({
    children,
    value,
    onValueChange,
    open,
    onOpenChange,
  }: {
    children: ReactNode;
    value?: string;
    onValueChange?: (value: string) => void;
    open?: boolean;
    onOpenChange?: (open: boolean) => void;
  }) => (
    <div
      data-testid="model-select"
      data-value={value ?? ''}
      data-open={open ? 'true' : 'false'}
    >
      <button
        type="button"
        data-testid="model-select-trigger"
        onClick={() => undefined}
      >
        {value}
      </button>
      <div data-testid="model-select-options">
        {children}
      </div>
      {onValueChange ? (
        <button
          type="button"
          data-testid="model-select-pick-custom"
          onClick={() =>
            onValueChange(encodeModelChoice('custom:local1', 'local-model'))
          }
        >
          pick-custom
        </button>
      ) : null}
      {onValueChange ? (
        <button
          type="button"
          data-testid="model-select-emit-empty"
          onClick={() => onValueChange('')}
        >
          emit-empty
        </button>
      ) : null}
      {onOpenChange ? (
        <button
          type="button"
          data-testid="model-select-close"
          onClick={() => onOpenChange(false)}
        >
          close
        </button>
      ) : null}
      {onOpenChange ? (
        <button
          type="button"
          data-testid="model-select-open"
          onClick={() => onOpenChange(true)}
        >
          open
        </button>
      ) : null}
    </div>
  ),
  SelectContent: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  SelectGroup: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  SelectItem: ({
    children,
    value,
  }: {
    children: ReactNode;
    value: string;
  }) => <div data-value={value}>{children}</div>,
  SelectLabel: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  SelectTrigger: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  SelectValue: ({ placeholder }: { placeholder?: string }) => (
    <span>{placeholder}</span>
  ),
}));

vi.mock('@/features/settings/components/ThinkingEffortControl', () => ({
  ThinkingEffortControl: ({
    onThinkingEffortChange,
    disabled,
  }: {
    onThinkingEffortChange: (effort: string) => void;
    disabled?: boolean;
  }) => (
    <button
      type="button"
      data-testid="thinking-effort-control"
      disabled={disabled}
      onClick={() => onThinkingEffortChange('high')}
    >
      effort
    </button>
  ),
}));

vi.mock('../../hooks/useGroupedAgentModels', () => ({
  useGroupedAgentModels: () => mockGroupedModelsState,
}));

const mockSettingsState = vi.hoisted(() => ({
  customProviders: [
    {
      id: 'local1',
      name: 'Local vLLM',
      baseUrl: 'http://127.0.0.1:8000/v1',
    },
  ],
  serviceConfigs: {},
  temperature: 0.7,
  temperatureOverrideEnabled: false,
  contextStrategy: 'compact',
  maxInputContext: 49152,
  advanced: {
    thinkingEffort: 'medium',
    defaultMaxOutputTokens: 4096,
  },
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({ value: mockSettingsState }),
}));

describe('AgentModelPicker', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockGroupedModelsState.hasConfiguredProviders = true;
    mockGroupedModelsState.isRefreshing = false;
    mockGroupedModelsState.canRefresh = true;
    mockGroupedModelsState.refreshBlockedReason = 'allowed';
    mockGroupedModelsState.getModelInfo.mockReset();
    mockGroupedModelsState.getModelInfo.mockReturnValue(undefined);
    mockSettingsState.temperatureOverrideEnabled = false;
    mockSettingsState.contextStrategy = 'compact';
    mockSettingsState.temperature = 0.7;
  });

  it('revalidates models when refresh is available', () => {
    render(
      <AgentModelPicker currentModel="model-1" currentProvider="ollama" />,
    );

    const refreshButton = screen.getByRole('button', {
      name: 'agent.modelPicker.refreshModels',
    });

    fireEvent.click(refreshButton);

    expect(mockGroupedModelsState.refreshModels).toHaveBeenCalledTimes(1);
    expect(refreshButton).toBeEnabled();
  });

  it('keeps the refresh button visible but disabled when an API key is required', () => {
    mockGroupedModelsState.canRefresh = false;
    mockGroupedModelsState.refreshBlockedReason = 'missing-api-key';

    render(
      <AgentModelPicker currentModel="model-1" currentProvider="anthropic" />,
    );

    const refreshButtonWrapper = screen.getByRole('button', {
      name: 'Add an API key to enable model refresh',
    });

    expect(refreshButtonWrapper).toHaveAttribute('aria-disabled', 'true');

    const innerButton = refreshButtonWrapper.querySelector('button');
    expect(innerButton).toBeDisabled();
    expect(innerButton).not.toHaveAttribute('title');
  });

  it('hides refresh when custom openai model discovery is intentionally disabled', () => {
    mockGroupedModelsState.canRefresh = false;
    mockGroupedModelsState.refreshBlockedReason = 'custom-openai-model';

    render(
      <AgentModelPicker currentModel="model-1" currentProvider="openai" />,
    );

    expect(
      screen.queryByRole('button', {
        name: /refresh/i,
      }),
    ).not.toBeInTheDocument();
  });

  it('updates provider and model atomically from grouped selection', () => {
    const onConfigUpdate = vi.fn();

    render(
      <AgentModelPicker
        currentModel="gpt-4o"
        currentProvider="openai"
        onConfigUpdate={onConfigUpdate}
      />,
    );

    fireEvent.click(screen.getByTestId('model-select-pick-custom'));

    expect(onConfigUpdate).toHaveBeenCalledWith('local-model', 'custom:local1');

    onConfigUpdate.mockClear();
    fireEvent.click(screen.getByTestId('model-select-emit-empty'));
    expect(onConfigUpdate).not.toHaveBeenCalled();
  });

  it('renders thinking effort control when enabled', () => {
    const onThinkingEffortChange = vi.fn();

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        showThinkingEffort
        onThinkingEffortChange={onThinkingEffortChange}
      />,
    );

    fireEvent.click(screen.getByTestId('thinking-effort-control'));
    expect(onThinkingEffortChange).toHaveBeenCalledWith('high');
  });

  it('keeps thinking effort enabled for models without supportReasoning metadata', () => {
    mockGroupedModelsState.getModelInfo.mockReturnValue({
      id: 'gpt-4o',
      name: 'GPT-4o',
      contextWindow: 128000,
      supportReasoning: false,
      supportTools: true,
      supportStreaming: true,
      cost: { input: 0, output: 0 },
      description: 'Non-reasoning OpenAI model',
    });

    const onThinkingEffortChange = vi.fn();

    render(
      <AgentModelPicker
        currentModel="gpt-4o"
        currentProvider="openai"
        showThinkingEffort
        onThinkingEffortChange={onThinkingEffortChange}
      />,
    );

    const control = screen.getByTestId('thinking-effort-control');
    expect(control).not.toBeDisabled();
    fireEvent.click(control);
    expect(onThinkingEffortChange).toHaveBeenCalledWith('high');
  });

  it('renders configure button and navigates to /settings?tab=ai-models when no providers are configured', () => {
    mockGroupedModelsState.hasConfiguredProviders = false;

    render(
      <AgentModelPicker currentModel="model-1" currentProvider="ollama" />,
    );

    expect(screen.queryByTestId('model-select')).not.toBeInTheDocument();

    const configureButton = screen.getByRole('button', {
      name: 'Configure AI Model',
    });
    expect(configureButton).toBeInTheDocument();

    fireEvent.click(configureButton);
    expect(mockNavigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('supports keyboard navigation on configure button when no providers are configured', () => {
    mockGroupedModelsState.hasConfiguredProviders = false;

    render(<AgentModelPicker />);

    const configureButton = screen.getByRole('button', {
      name: 'Configure AI Model',
    });
    expect(configureButton).toHaveAttribute('tabIndex', '0');

    fireEvent.keyDown(configureButton, { key: 'Enter' });
    expect(mockNavigate).toHaveBeenCalledWith('/settings?tab=ai-models');

    mockNavigate.mockClear();
    fireEvent.keyDown(configureButton, { key: ' ' });
    expect(mockNavigate).toHaveBeenCalledWith('/settings?tab=ai-models');
  });

  it('does not render configure button when disableConfigureAction is true or in configuration context', () => {
    mockGroupedModelsState.hasConfiguredProviders = false;

    const { rerender } = render(
      <AgentModelPicker
        disableConfigureAction
        currentModel="model-1"
        currentProvider="ollama"
      />,
    );

    expect(
      screen.queryByRole('button', { name: 'Configure AI Model' }),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId('model-select')).toBeInTheDocument();

    rerender(
      <AgentModelPicker
        customProviders={[]}
        currentModel="model-1"
        currentProvider="ollama"
      />,
    );
    expect(
      screen.queryByRole('button', { name: 'Configure AI Model' }),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId('model-select')).toBeInTheDocument();
  });

  it('opens the list when openRequest increases and reopens after the user closes it', () => {
    const { rerender } = render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        openRequest={0}
      />,
    );

    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'false',
    );

    rerender(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        openRequest={1}
      />,
    );
    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'true',
    );

    fireEvent.click(screen.getByTestId('model-select-close'));
    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'false',
    );

    rerender(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        openRequest={2}
      />,
    );
    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'true',
    );
  });

  it('behaves as today when openRequest is not provided', () => {
    const onConfigUpdate = vi.fn();

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        onConfigUpdate={onConfigUpdate}
      />,
    );

    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'false',
    );

    fireEvent.click(screen.getByTestId('model-select-pick-custom'));
    expect(onConfigUpdate).toHaveBeenCalledWith('local-model', 'custom:local1');
  });

  it('does not open the list when mounting with openRequest above 0', () => {
    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        openRequest={1}
      />,
    );

    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'false',
    );
  });

  it('does not open the list when disabled', () => {
    const { rerender } = render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
        openRequest={0}
      />,
    );

    rerender(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
        openRequest={1}
      />,
    );

    expect(screen.getByTestId('model-select')).toHaveAttribute(
      'data-open',
      'false',
    );
  });

  it('shows tooltip with model config when a model is selected', () => {
    mockGroupedModelsState.getModelInfo.mockReturnValue({
      id: 'model-1',
      name: 'Model 1',
      contextWindow: 128000,
      supportReasoning: true,
      supportTools: true,
      supportStreaming: true,
      cost: { input: 0, output: 0 },
      description: 'Test model',
    });

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    // Find tooltip content containing model config keys
    const tooltips = screen.getAllByRole('tooltip');
    const modelTooltip = tooltips.find((el) =>
      el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
    );
    expect(modelTooltip).toBeInTheDocument();
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.maxOutputTokens',
    );
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.temperature',
    );
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.thinkingEffort',
    );
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.contextStrategy',
    );
    // Trigger label is shown at top of tooltip
    expect(modelTooltip?.textContent).toContain('Ollama · Model 1');
    // native context is shown because contextWindow is set
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.nativeContext',
    );
  });

  it('shows no model-config tooltip when no model is selected', () => {
    render(<AgentModelPicker currentProvider="ollama" />);

    const tooltips = screen.queryAllByRole('tooltip');
    const hasModelTooltip = tooltips.some((el) =>
      el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
    );
    expect(hasModelTooltip).toBe(false);
  });

  it('renders no model-config tooltip when the picker is enabled', () => {
    render(
      <AgentModelPicker currentModel="model-1" currentProvider="ollama" />,
    );

    // #3543: an enabled picker is opened directly, so hovering it must not
    // show the model-config tooltip.
    const tooltips = screen.queryAllByRole('tooltip');
    const modelTooltip = tooltips.find((el) =>
      el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
    );
    expect(modelTooltip).toBeUndefined();
  });

  it('wraps the disabled model trigger in a focusable tooltip trigger', () => {
    const { container } = render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    // #3543: while disabled, the model-config tooltip renders with its
    // trigger wrapped in a focusable span so hover and keyboard focus open
    // it (a disabled native button swallows pointer events).
    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();

    const tooltipWrapper = modelTooltip?.closest('[data-open]');
    expect(tooltipWrapper).toHaveAttribute('data-open', 'true');
    expect(tooltipWrapper?.querySelector('[tabindex="0"]')).not.toBeNull();

    // The outer pill stays visible but interactive: `opacity-50` only,
    // never `pointer-events-none` (#3543).
    const pill = container.firstElementChild;
    expect(pill).toHaveClass('opacity-50');
    expect(pill?.className).not.toContain('pointer-events-none');
  });

  it('suppresses tooltip while the dropdown is open', () => {
    mockGroupedModelsState.getModelInfo.mockReturnValue({
      id: 'model-1',
      name: 'Model 1',
      contextWindow: 128000,
      supportReasoning: true,
      supportTools: true,
      supportStreaming: true,
      cost: { input: 0, output: 0 },
      description: 'Test model',
    });

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    // Before opening: tooltip wrapper should be open (data-open="true")
    const tooltips = screen.getAllByRole('tooltip');
    const modelTooltip = tooltips.find((el) =>
      el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
    );
    expect(modelTooltip).toBeInTheDocument();
    const tooltipWrapper = modelTooltip?.closest('[data-open]');
    expect(tooltipWrapper).toHaveAttribute('data-open', 'true');

    // Open the dropdown
    fireEvent.click(screen.getByTestId('model-select-open'));

    // Tooltip wrapper should now have data-open="false"
    expect(tooltipWrapper).toHaveAttribute('data-open', 'false');

    // Close the dropdown
    fireEvent.click(screen.getByTestId('model-select-close'));

    // Tooltip wrapper should be enabled again
    expect(tooltipWrapper).toHaveAttribute('data-open', 'true');
  });

  it('shows a localized thinking effort label instead of the raw enum', () => {
    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();
    // Default effort is 'medium'; the tooltip must show the localized label,
    // never the raw internal enum value.
    expect(modelTooltip?.textContent).toContain('Medium');
    expect(modelTooltip?.textContent).not.toContain('medium');
  });

  it('shows the configured temperature when the override is enabled', () => {
    mockSettingsState.temperatureOverrideEnabled = true;

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();
    expect(modelTooltip?.textContent).toContain('0.7');
    expect(modelTooltip?.textContent).not.toContain(
      'agent.modelPicker.tooltip.temperatureDefault',
    );
  });

  it('shows the window context strategy when selected', () => {
    mockSettingsState.contextStrategy = 'window';

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();
    expect(modelTooltip?.textContent).toContain(
      'agent.modelPicker.tooltip.contextStrategyWindow',
    );
    expect(modelTooltip?.textContent).not.toContain(
      'agent.modelPicker.tooltip.contextStrategyCompact',
    );
  });

  it('shows the model ID line when the display name differs from the ID', () => {
    mockGroupedModelsState.getModelInfo.mockReturnValue({
      id: 'model-1',
      name: 'Model One Display',
      contextWindow: 128000,
      supportReasoning: true,
      supportTools: true,
      supportStreaming: true,
      cost: { input: 0, output: 0 },
      description: 'Test model',
    });

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();
    expect(modelTooltip?.textContent).toContain('ID: model-1');
  });

  it('omits the native context line when contextWindow is zero', () => {
    mockGroupedModelsState.getModelInfo.mockReturnValue({
      id: 'model-1',
      name: 'Model 1',
      contextWindow: 0,
      supportReasoning: true,
      supportTools: true,
      supportStreaming: true,
      cost: { input: 0, output: 0 },
      description: 'Test model',
    });

    render(
      <AgentModelPicker
        currentModel="model-1"
        currentProvider="ollama"
        disabled
      />,
    );

    const modelTooltip = screen
      .getAllByRole('tooltip')
      .find((el) =>
        el.textContent?.includes('agent.modelPicker.tooltip.maxInputContext'),
      );
    expect(modelTooltip).toBeInTheDocument();
    expect(modelTooltip?.textContent).not.toContain(
      'agent.modelPicker.tooltip.nativeContext',
    );
  });
});
