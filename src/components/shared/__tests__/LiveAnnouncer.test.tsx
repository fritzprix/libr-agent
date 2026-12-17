import '@testing-library/jest-dom';
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { LiveAnnouncer } from '../LiveAnnouncer';

describe('LiveAnnouncer', () => {
  it('renders a polite, atomic, visually hidden live region', () => {
    render(<LiveAnnouncer message="Agent replied: hi" data-testid="live" />);

    const region = screen.getByTestId('live');
    expect(region).toHaveAttribute('aria-live', 'polite');
    expect(region).toHaveAttribute('aria-atomic', 'true');
    expect(region).toHaveClass('sr-only');
    expect(region).toHaveTextContent('Agent replied: hi');
  });

  it('stays mounted and empty for an empty message so later text announces', () => {
    const { rerender } = render(
      <LiveAnnouncer message="" data-testid="live" />,
    );

    const region = screen.getByTestId('live');
    expect(region).toBeInTheDocument();
    expect(region).toHaveTextContent('');

    rerender(<LiveAnnouncer message="now speaking" data-testid="live" />);
    expect(screen.getByTestId('live')).toHaveTextContent('now speaking');
  });

  it('supports assertive politeness when asked', () => {
    render(
      <LiveAnnouncer
        message="urgent"
        politeness="assertive"
        data-testid="live-assertive"
      />,
    );

    expect(screen.getByTestId('live-assertive')).toHaveAttribute(
      'aria-live',
      'assertive',
    );
  });
});
