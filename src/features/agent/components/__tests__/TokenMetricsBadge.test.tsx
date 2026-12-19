import '@testing-library/jest-dom';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { TokenUsage } from '@/lib/ai-service/types';
import type { PreflightTokenMetrics } from '@/models/agent-ipc';

import { TokenMetricsBadge } from '../TokenMetricsBadge';

const settingsMock = vi.hoisted(() => ({
  prefillDisplayFormat: 'time' as 'time' | 'tokensPerSecond',
}));

vi.mock('@/context/SettingsContext', () => ({
  useSettings: () => ({
    value: {
      display: {
        prefillDisplayFormat: settingsMock.prefillDisplayFormat,
        showTokenSpeed: true,
        compactMetrics: false,
      },
    },
  }),
}));

vi.mock('@/components/ui/LoadingSpinner', () => ({
  default: () => <div data-testid="compacting-spinner" />,
}));

// Radix tooltip content observes its anchor size; jsdom has no ResizeObserver.
global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

function makePreflight(
  overrides: Partial<PreflightTokenMetrics> = {},
): PreflightTokenMetrics {
  return {
    conservativePromptTokens: 1104,
    promptAnchoredTotalTokens: 0,
    safeInputTokenLimit: 262144,
    measuredOutputTokensReserve: 65536,
    effectiveInputBudget: 0,
    totalBudgetTokens: 66640,
    systemPromptTokens: 0,
    toolsTokens: 0,
    selectedMessageCount: 0,
    compactSummaryInjected: false,
    ...overrides,
  };
}

const usageWithCache: TokenUsage = {
  promptTokens: 228639,
  completionTokens: 120,
  totalTokens: 228759,
  cachedPromptTokens: 224218,
  details: {},
};

function headerText(): string {
  return screen.getByTestId('metrics-badge').textContent ?? '';
}

function openTooltip(): void {
  fireEvent.click(screen.getByTestId('metrics-badge'));
}

// Radix renders the tooltip text twice: once in the visible popper and once
// in the hidden accessibility clone. Assert on "at least one" instead.
function expectTooltipHas(text: string | RegExp): void {
  expect(screen.queryAllByText(text).length).toBeGreaterThan(0);
}

function expectTooltipLacks(text: string | RegExp): void {
  expect(screen.queryAllByText(text)).toHaveLength(0);
}

describe('TokenMetricsBadge', () => {
  beforeEach(() => {
    settingsMock.prefillDisplayFormat = 'time';
  });

  it('shows the gauge percent computed from preflight metrics', () => {
    render(
      <TokenMetricsBadge
        usage={null}
        preflight={makePreflight({
          conservativePromptTokens: 120000,
          totalBudgetTokens: 185536,
        })}
      />,
    );

    expect(screen.getByTestId('context-gauge-percent')).toHaveTextContent(
      '71%',
    );
  });

  // #3577: the cache label moves from 10px to 11px so the chrome text
  // stays readable for laymen.
  it('keeps the cache label at 11px (#3577)', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    expect(screen.getByTestId('context-gauge-cache').className).toContain(
      'text-[11px]',
    );
  });

  it('moves the exact input number into the tooltip', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    expect(headerText()).not.toContain('1,104');
    openTooltip();
    expectTooltipHas('Input: 1,104');
  });

  it('formats the reserve and window with the settings K notation', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    expect(headerText()).not.toContain('65,536');
    expect(headerText()).not.toContain('262,144');

    openTooltip();
    expectTooltipHas('Output reserve: 64K');
    expectTooltipHas('Context window: 256K');
    expectTooltipLacks(/65k|262k/);
  });

  it('shows only the cache hit rate in the header', () => {
    render(
      <TokenMetricsBadge usage={usageWithCache} preflight={makePreflight()} />,
    );

    expect(screen.getByTestId('context-gauge-cache')).toHaveTextContent(
      'Cache 98%',
    );
    expect(headerText()).not.toContain('↑');
    expect(headerText()).not.toContain('↓');
    expect(headerText()).not.toContain('224,218');
    expect(headerText()).not.toContain('·');

    openTooltip();
    expectTooltipHas('Cached tokens: 224,218 (98%)');
  });

  it('shows an em dash cache badge when no cached count is known', () => {
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 1200,
          completionTokens: 120,
          totalTokens: 1320,
          details: {},
        }}
        preflight={makePreflight()}
      />,
    );

    expect(screen.getByTestId('context-gauge-cache')).toHaveTextContent(
      'Cache —',
    );
  });

  it('never shows provider prompt tokens as the gauge value', () => {
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 228639,
          completionTokens: 120,
          totalTokens: 228759,
          details: {},
        }}
        preflight={null}
      />,
    );

    expect(screen.getByTestId('context-gauge-percent')).toHaveTextContent(
      '—',
    );
    expect(headerText()).not.toContain('228,639');
    expect(headerText()).not.toContain('/');
    expect(screen.getByTestId('context-gauge-bar')).toBeInTheDocument();
  });

  it('renders every slot with placeholders when there is no usage and no preflight', () => {
    render(<TokenMetricsBadge usage={null} preflight={null} />);

    expect(screen.getByTestId('context-gauge-bar')).toBeInTheDocument();
    expect(screen.getByTestId('context-gauge-percent')).toHaveTextContent(
      '—',
    );
    expect(screen.getByTestId('context-gauge-cache')).toHaveTextContent(
      'Cache —',
    );
    expect(screen.getByTestId('context-gauge-speed')).toHaveTextContent('—');
  });

  it('turns the bar to the warning color at 90 percent and not below', () => {
    const { unmount } = render(
      <TokenMetricsBadge
        usage={null}
        preflight={makePreflight({
          safeInputTokenLimit: 1000,
          measuredOutputTokensReserve: 0,
          conservativePromptTokens: 900,
          totalBudgetTokens: 900,
        })}
      />,
    );
    expect(screen.getByTestId('context-gauge-input')).toHaveClass(
      'bg-warning',
    );
    unmount();

    render(
      <TokenMetricsBadge
        usage={null}
        preflight={makePreflight({
          safeInputTokenLimit: 1000,
          measuredOutputTokensReserve: 0,
          conservativePromptTokens: 890,
          totalBudgetTokens: 890,
        })}
      />,
    );
    expect(screen.getByTestId('context-gauge-input')).not.toHaveClass(
      'bg-warning',
    );
    expect(screen.getByTestId('context-gauge-input')).toHaveClass(
      'bg-primary',
    );
  });

  it('keeps the last stable value dimmed with a spinner while compaction is pending', () => {
    render(
      <TokenMetricsBadge
        usage={usageWithCache}
        preflight={makePreflight({
          conservativePromptTokens: 188726,
          totalBudgetTokens: 254262,
        })}
        pending
        compacting
      />,
    );

    expect(screen.getByTestId('context-gauge-percent')).toHaveTextContent(
      'Summarizing…',
    );
    expect(screen.getByTestId('compacting-spinner')).toBeInTheDocument();
    // The bar keeps the stable value but is not the warning color and is dimmed.
    expect(screen.getByTestId('context-gauge-input')).toHaveClass(
      'bg-primary',
    );
    expect(screen.getByTestId('context-gauge-input')).not.toHaveClass(
      'bg-warning',
    );
    expect(screen.getByTestId('context-gauge-bar')).toHaveClass('opacity-50');
    expect(screen.getByTestId('context-gauge-cache')).toHaveClass(
      'opacity-50',
    );
    expect(screen.getByTestId('context-gauge-speed')).toHaveClass(
      'opacity-50',
    );
    // The spinner text itself is not dimmed.
    expect(screen.getByTestId('context-gauge-percent')).not.toHaveClass(
      'opacity-50',
    );

    openTooltip();
    expectTooltipHas('Compacting earlier conversation…');
    expectTooltipLacks('Context 97%');
  });

  it('shows the near-full note at 90 percent and above only', () => {
    const { unmount } = render(
      <TokenMetricsBadge
        usage={null}
        preflight={makePreflight({
          conservativePromptTokens: 188726,
          totalBudgetTokens: 254262,
        })}
      />,
    );

    openTooltip();
    expectTooltipHas('Summarizing starts soon. Your work continues.');
    expectTooltipHas('At 100%, the earlier conversation is summarized.');
    // Neither note lives in the header itself.
    expect(headerText()).not.toContain('summarized');
    expect(headerText()).not.toContain('Summarizing starts');
    unmount();

    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);
    openTooltip();
    expectTooltipLacks('Summarizing starts soon. Your work continues.');
    expectTooltipHas('At 100%, the earlier conversation is summarized.');
  });

  it('opens the tooltip on click', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    expectTooltipLacks('Context 25%');
    fireEvent.click(screen.getByTestId('metrics-badge'));
    expectTooltipHas('Context 25%');
  });

  // #3574: the trigger must be a focusable control with an accessible name,
  // operable from the keyboard, not mouse-only.
  it('exposes button semantics and an accessible name (#3574)', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    const trigger = screen.getByTestId('metrics-badge');
    expect(trigger.tagName).toBe('BUTTON');
    expect(trigger).toHaveAccessibleName('Context 25%');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    trigger.focus();
    expect(document.activeElement).toBe(trigger);
  });

  it('opens the tooltip via keyboard activation (#3574)', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    const trigger = screen.getByTestId('metrics-badge');
    expectTooltipLacks('Context 25%');
    fireEvent.keyDown(trigger, { key: 'Enter' });
    expectTooltipHas('Context 25%');
    fireEvent.keyDown(trigger, { key: ' ' });
    fireEvent.keyUp(trigger, { key: ' ' });
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
  });

  // #3574 G1.1: the e2e bridge focuses the trigger before clicking
  // (e2e-ui-bridge.tsx dispatches focus() + pointerdown/up + click in one
  // sequence, falling back to MouseEvent where PointerEvent is missing —
  // jsdom has no PointerEvent). Radix's TooltipTrigger composes its own
  // onFocus (open) and onClick (close) around the component's handlers, so
  // the focus-then-click sequence must still end with the tooltip open.
  it('keeps the tooltip open after a focus-then-click sequence (#3574 G1.1)', () => {
    render(<TokenMetricsBadge usage={null} preflight={makePreflight()} />);

    const PointerEventImpl =
      typeof PointerEvent !== 'undefined' ? PointerEvent : MouseEvent;
    const trigger = screen.getByTestId('metrics-badge');
    act(() => {
      trigger.focus();
      trigger.dispatchEvent(
        new PointerEventImpl('pointerdown', {
          bubbles: true,
          cancelable: true,
          button: 0,
          buttons: 1,
        }),
      );
      trigger.dispatchEvent(
        new MouseEvent('mousedown', {
          bubbles: true,
          cancelable: true,
          button: 0,
          buttons: 1,
        }),
      );
      trigger.dispatchEvent(
        new PointerEventImpl('pointerup', {
          bubbles: true,
          cancelable: true,
          button: 0,
          buttons: 0,
        }),
      );
      trigger.dispatchEvent(
        new MouseEvent('mouseup', {
          bubbles: true,
          cancelable: true,
          button: 0,
          buttons: 0,
        }),
      );
      trigger.dispatchEvent(
        new MouseEvent('click', {
          bubbles: true,
          cancelable: true,
          button: 0,
          buttons: 0,
        }),
      );
    });

    expectTooltipHas('Context 25%');
  });

  it('keeps slot ids and width classes stable across states', () => {
    const { unmount } = render(
      <TokenMetricsBadge usage={usageWithCache} preflight={makePreflight()} />,
    );
    const fullClasses = {
      bar: screen.getByTestId('context-gauge-bar').className,
      cache: screen.getByTestId('context-gauge-cache').className,
      speed: screen.getByTestId('context-gauge-speed').className,
    };
    unmount();

    render(<TokenMetricsBadge usage={null} preflight={null} />);

    expect(screen.getByTestId('context-gauge-bar').className).toBe(
      fullClasses.bar,
    );
    expect(screen.getByTestId('context-gauge-cache').className).toBe(
      fullClasses.cache,
    );
    expect(screen.getByTestId('context-gauge-speed').className).toBe(
      fullClasses.speed,
    );
  });

  it('keeps the speed and cache slots on a single line', () => {
    render(
      <TokenMetricsBadge usage={usageWithCache} preflight={makePreflight()} />,
    );

    // A fixed width without whitespace-nowrap wraps "87.4 t/s" onto two
    // lines (issue #3461); both slots must stay on one line.
    expect(screen.getByTestId('context-gauge-speed')).toHaveClass(
      'whitespace-nowrap',
    );
    expect(screen.getByTestId('context-gauge-cache')).toHaveClass(
      'whitespace-nowrap',
    );
  });

  it('reserves the widest cache label so streaming values never shift neighbours', () => {
    const { unmount } = render(
      <TokenMetricsBadge usage={usageWithCache} preflight={makePreflight()} />,
    );

    // The invisible sizer holds the widest possible label+value
    // ("Cache 100%", calculateCacheHitPercent caps at 100), so the slot
    // width is constant while values stream in and the visible label keeps
    // no dead space behind it (#3465 owner report).
    expect(screen.getByTestId('context-gauge-cache-sizer')).toHaveTextContent(
      'Cache 100%',
    );
    expect(screen.getByTestId('context-gauge-cache-sizer')).toHaveClass(
      'invisible',
    );
    expect(screen.getByTestId('context-gauge-cache')).not.toHaveClass('w-24');
    expect(screen.getByTestId('context-gauge-speed')).toHaveClass('min-w-20');
    const sizerText =
      screen.getByTestId('context-gauge-cache-sizer').textContent;
    unmount();

    render(<TokenMetricsBadge usage={null} preflight={null} />);

    // The reserved width is identical in the placeholder state, so the speed
    // badge and the tools control do not move when usage arrives.
    expect(
      screen.getByTestId('context-gauge-cache-sizer').textContent,
    ).toBe(sizerText);
  });

  it('shows tokens per second when evalDuration is valid and a dash otherwise', () => {
    const { unmount } = render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 500,
          completionTokens: 100,
          totalTokens: 600,
          details: { evalDuration: 2000 },
        }}
        preflight={null}
      />,
    );
    expect(screen.getByTestId('context-gauge-speed')).toHaveTextContent(
      '50.0 t/s',
    );
    unmount();

    const cases: Array<number | undefined> = [
      undefined,
      0,
      -50,
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ];
    for (const evalDuration of cases) {
      const { unmount: unmountCase } = render(
        <TokenMetricsBadge
          usage={{
            promptTokens: 500,
            completionTokens: 96,
            totalTokens: 596,
            details: evalDuration !== undefined ? { evalDuration } : {},
          }}
          preflight={null}
        />,
      );
      expect(screen.getByTestId('context-gauge-speed')).toHaveTextContent(
        '—',
      );
      unmountCase();
    }
  });

  it('prioritizes provider promptEvalDuration over timeToFirstToken in the tooltip', () => {
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 1000,
          completionTokens: 100,
          totalTokens: 1100,
          details: {
            evalDuration: 2000,
            promptEvalDuration: 250,
            timeToFirstToken: 900,
          },
        }}
        preflight={makePreflight()}
      />,
    );

    openTooltip();
    expectTooltipHas('Prefill: 250ms');
    expectTooltipLacks(/TTFT/);
  });

  it('computes prefill tok/s from provider promptEvalDuration, not timeToFirstToken', () => {
    settingsMock.prefillDisplayFormat = 'tokensPerSecond';
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 1000,
          completionTokens: 100,
          totalTokens: 1100,
          details: {
            evalDuration: 2000,
            promptEvalDuration: 250,
            timeToFirstToken: 900,
          },
        }}
        preflight={makePreflight()}
      />,
    );

    openTooltip();
    // Provider duration wins: 1000 / 0.250 s = 4000.0 tok/s
    // (a TTFT-based computation would show 1111.1).
    expectTooltipHas('Prefill: 4000.0 tok/s');
  });

  it('falls back to timeToFirstToken for tok/s when provider duration is invalid', () => {
    settingsMock.prefillDisplayFormat = 'tokensPerSecond';
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 1000,
          completionTokens: 100,
          totalTokens: 1100,
          details: {
            evalDuration: 2000,
            promptEvalDuration: 0,
            timeToFirstToken: 500,
          },
        }}
        preflight={makePreflight()}
      />,
    );

    openTooltip();
    // Zero provider duration is rejected; TTFT 500 ms gives 1000 / 0.5 s.
    expectTooltipHas('Prefill: 2000.0 tok/s');
  });

  it('shows no prefill line when both prefill durations are missing or invalid', () => {
    const cases: Array<Record<string, number>> = [
      {},
      { promptEvalDuration: 0, timeToFirstToken: 0 },
      { promptEvalDuration: -50, timeToFirstToken: -900 },
      {
        promptEvalDuration: Number.NaN,
        timeToFirstToken: Number.NaN,
      },
      {
        promptEvalDuration: Number.POSITIVE_INFINITY,
        timeToFirstToken: Number.POSITIVE_INFINITY,
      },
    ];
    for (const details of cases) {
      const { unmount } = render(
        <TokenMetricsBadge
          usage={{
            promptTokens: 1000,
            completionTokens: 100,
            totalTokens: 1100,
            details,
          }}
          preflight={makePreflight()}
        />,
      );
      openTooltip();
      expectTooltipLacks(/Prefill|TTFT/);
      unmount();
    }
  });

  it('shows no prefill section when both prefill durations are missing in time mode', () => {
    render(
      <TokenMetricsBadge
        usage={{
          promptTokens: 1000,
          completionTokens: 100,
          totalTokens: 1100,
          details: {},
        }}
        preflight={makePreflight()}
      />,
    );
    openTooltip();
    expectTooltipLacks(/Prefill|TTFT/);
  });

  it('uses soft-pill chrome and muted cache/speed colors (#3532)', () => {
    render(
      <TokenMetricsBadge
        usage={usageWithCache}
        preflight={makePreflight()}
        showSpeed
      />,
    );

    const badge = screen.getByTestId('metrics-badge');
    expect(badge.className).toContain('rounded-lg');
    expect(badge.className).toContain('bg-muted/50');
    expect(badge.className).toContain('border-border/40');

    const cache = screen.getByTestId('context-gauge-cache');
    expect(cache.className).toContain('text-muted-foreground');
    expect(cache.className).not.toContain('text-cyan-400');

    const speed = screen.getByTestId('context-gauge-speed');
    expect(speed.className).toContain('text-muted-foreground');
    expect(speed.className).not.toContain('text-warning');
  });
});
