import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { describe, expect, it, vi } from 'vitest';

import { ConcurrencyLimitControl } from '../ConcurrencyLimitControl';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, defaultValue?: string) => defaultValue || key,
  }),
}));

describe('ConcurrencyLimitControl', () => {
  it('shows the default limit of 4 and a checked switch when unset', () => {
    render(
      <ConcurrencyLimitControl maxConcurrentRequests={undefined} onChange={vi.fn()} />,
    );

    expect(screen.getByRole('switch')).toBeChecked();
    expect(screen.getByLabelText('Max concurrent requests')).toHaveValue(4);
    expect(screen.queryByText('Unlimited')).toBeNull();
  });

  it('shows Unlimited and hides the input when the value is null', () => {
    const { rerender } = render(
      <ConcurrencyLimitControl maxConcurrentRequests={8} onChange={vi.fn()} />,
    );

    rerender(
      <ConcurrencyLimitControl maxConcurrentRequests={null} onChange={vi.fn()} />,
    );

    expect(screen.getByRole('switch')).not.toBeChecked();
    expect(screen.getByText('Unlimited')).toBeInTheDocument();
    expect(screen.queryByLabelText('Max concurrent requests')).toBeNull();
  });

  it('turning the switch off emits null', () => {
    const onChange = vi.fn();
    render(<ConcurrencyLimitControl maxConcurrentRequests={8} onChange={onChange} />);

    fireEvent.click(screen.getByRole('switch'));

    expect(onChange).toHaveBeenCalledWith(null);
  });

  it('turning the switch on from null restores the default cap', () => {
    const onChange = vi.fn();
    render(<ConcurrencyLimitControl maxConcurrentRequests={null} onChange={onChange} />);

    fireEvent.click(screen.getByRole('switch'));

    expect(onChange).toHaveBeenCalledWith(4);
  });

  it('emits valid numeric input as a number', () => {
    const onChange = vi.fn();
    render(<ConcurrencyLimitControl maxConcurrentRequests={4} onChange={onChange} />);

    fireEvent.change(screen.getByLabelText('Max concurrent requests'), {
      target: { value: '7' },
    });

    expect(onChange).toHaveBeenCalledWith(7);
  });

  it('ignores invalid input while typing and commits the effective limit on blur', () => {
    const onChange = vi.fn();
    render(<ConcurrencyLimitControl maxConcurrentRequests={6} onChange={onChange} />);

    const input = screen.getByLabelText('Max concurrent requests');

    // "0" is below the minimum: no emit mid-keystroke.
    fireEvent.change(input, { target: { value: '0' } });
    expect(onChange).not.toHaveBeenCalled();

    // Non-numeric drafts are also ignored mid-keystroke.
    fireEvent.change(input, { target: { value: 'abc' } });
    expect(onChange).not.toHaveBeenCalled();

    // Blur commits the last effective limit, not the invalid draft.
    fireEvent.blur(input);
    expect(onChange).toHaveBeenCalledWith(6);
    expect(input).toHaveValue(6);
  });
});