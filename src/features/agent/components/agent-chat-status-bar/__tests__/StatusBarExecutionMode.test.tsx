import '@testing-library/jest-dom';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { StatusBarExecutionMode } from '../StatusBarExecutionMode';

// Echo the key: every rendered label must come from t(), so a hard-coded
// string cannot return without the key assertions below failing (#3467).
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

const LABEL_KEYS = [
  'agent.statusBar.executionModeLabel',
  'agent.statusBar.executionModeNormal',
  'agent.statusBar.executionModeYolo',
  'agent.statusBar.executionModeUnsafe',
] as const;

describe('StatusBarExecutionMode', () => {
  it('renders the four execution-mode labels through translation keys', () => {
    render(
      <StatusBarExecutionMode
        executionMode="normal"
        onExecutionModeChange={vi.fn()}
      />,
    );

    for (const key of LABEL_KEYS) {
      expect(screen.getByText(key)).toBeInTheDocument();
    }

    // The English fallbacks must not appear as literal text: a hard-coded
    // label would render the raw string instead of its key.
    for (const english of ['Execution', 'Normal', 'YOLO', 'Full Auto']) {
      expect(screen.queryByText(english)).not.toBeInTheDocument();
    }
  });

  it('reports the selected mode when a pill is clicked', () => {
    const onExecutionModeChange = vi.fn();
    render(
      <StatusBarExecutionMode
        executionMode="normal"
        onExecutionModeChange={onExecutionModeChange}
      />,
    );

    fireEvent.click(screen.getByText('agent.statusBar.executionModeYolo'));
    expect(onExecutionModeChange).toHaveBeenCalledWith('yolo');

    fireEvent.click(screen.getByText('agent.statusBar.executionModeUnsafe'));
    expect(onExecutionModeChange).toHaveBeenCalledWith('unsafe');
  });

  it('uses soft-pill chrome and Unlock for Full Auto (#3532)', () => {
    const { container } = render(
      <StatusBarExecutionMode
        executionMode="unsafe"
        onExecutionModeChange={vi.fn()}
      />,
    );

    const control = screen.getByTestId('execution-mode-control');
    expect(control.className).toContain('rounded-lg');
    expect(control.className).toContain('bg-muted/50');
    expect(control.className).toContain('border-border/40');
    // Narrow viewports must not clip a wrapped second row (G1.3).
    expect(control.className).toContain('h-auto');
    expect(control.className).toContain('min-h-7');

    // lucide `Unlock` ships as `lucide-lock-open`; DatabaseZap must be gone.
    expect(container.querySelector('.lucide-lock-open')).toBeTruthy();
    expect(container.querySelector('.lucide-database-zap')).toBeNull();
  });
});
