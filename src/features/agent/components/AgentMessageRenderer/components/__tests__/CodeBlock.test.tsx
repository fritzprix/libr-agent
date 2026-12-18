import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { CodeBlock } from '../CodeBlock';

const clipboardMocks = vi.hoisted(() => ({
  writeText: vi.fn(),
}));

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  writeText: (...args: unknown[]) => clipboardMocks.writeText(...args),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultValueOrOptions?: string | Record<string, unknown>,
    ) =>
      typeof defaultValueOrOptions === 'string'
        ? defaultValueOrOptions
        : key,
  }),
}));

describe('CodeBlock', () => {
  const code = 'const answer = 42;\nconsole.log(answer);\n';

  beforeEach(() => {
    vi.clearAllMocks();
  });

  // #3567: copying code is the core post-answer action, so fenced blocks
  // carry a copy button instead of forcing drag-select over token spans.
  it('renders a keyboard-reachable copy button on block code', () => {
    render(
      <CodeBlock className="language-ts" isDark={false}>
        {code}
      </CodeBlock>,
    );
    const button = screen.getByRole('button', { name: 'Copy code' });
    expect(button.tagName).toBe('BUTTON');
    // Hidden until hover or keyboard focus reveals it.
    expect(button.className).toContain('opacity-0');
    expect(button.className).toContain('group-hover/code:opacity-100');
    expect(button.className).toContain('focus-visible:opacity-100');
    button.focus();
    expect(button).toHaveFocus();
  });

  it('copies the raw code text and shows success feedback (#3567)', async () => {
    render(
      <CodeBlock className="language-ts" isDark={false}>
        {code}
      </CodeBlock>,
    );
    const button = screen.getByRole('button', { name: 'Copy code' });
    fireEvent.click(button);
    await vi.waitFor(() => {
      expect(clipboardMocks.writeText).toHaveBeenCalledWith(
        'const answer = 42;\nconsole.log(answer);',
      );
    });
    // Success feedback: the label flips while the copied state is shown.
    await vi.waitFor(() => {
      expect(button).toHaveAttribute('aria-label', 'Copied');
    });
    expect(button.className).toContain('opacity-100');
  });

  it('leaves inline code without a copy button', () => {
    render(
      <CodeBlock className="inline-code" isDark={false}>
        {code}
      </CodeBlock>,
    );
    expect(screen.queryByRole('button')).not.toBeInTheDocument();
  });
});