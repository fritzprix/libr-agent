import { createRef } from 'react';
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import '@testing-library/jest-dom/vitest';

import { Select, SelectTrigger } from '../select';

// #3525 gatekeeper G5.1: the production tooltip wraps <SelectTrigger> in
// <TooltipTrigger asChild> (AgentModelPicker.tsx), and Radix attaches its
// Popper anchor ref to that child. Under React 18 a plain function component
// drops the ref, so the tooltip content enters the DOM but Popper never gets
// an anchor rect and the card renders off-screen. These tests exercise the
// real SelectTrigger without mocks, so a removed forwardRef fails the suite.
describe('SelectTrigger ref forwarding', () => {
  it('forwards its ref to the underlying trigger button', () => {
    const ref = createRef<HTMLButtonElement>();
    render(
      <Select>
        <SelectTrigger ref={ref}>pick a model</SelectTrigger>
      </Select>,
    );
    expect(ref.current).toBeInstanceOf(HTMLButtonElement);
    // Radix Select Trigger renders <button role="combobox"> (radix v2).
    expect(ref.current).toBe(screen.getByRole('combobox'));
  });
});