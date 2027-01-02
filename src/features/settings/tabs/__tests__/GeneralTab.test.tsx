import { fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import { beforeAll, describe, expect, it, vi } from 'vitest';

import { TEST_DISPLAY_SETTINGS } from '@/test/fixtures/settings';
import GeneralTab from '../GeneralTab';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, defaultValue?: string) => defaultValue || key,
  }),
}));

describe('GeneralTab', () => {
  it('rerenders when tool detail level changes', () => {
    const onChange = vi.fn();
    const onDisplaySettingsChange = vi.fn();

    const { rerender } = render(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={TEST_DISPLAY_SETTINGS}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    expect(
      screen.getByLabelText('Tool Detail Level'),
    ).toHaveTextContent('Simple (tool name only)');

    rerender(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={{
          ...TEST_DISPLAY_SETTINGS,
          toolDetailLevel: 'developer',
        }}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    expect(
      screen.getByLabelText('Tool Detail Level'),
    ).toHaveTextContent('Developer (params, errors, timing)');
  });

  it('rerenders when message layout changes', () => {
    const onChange = vi.fn();
    const onDisplaySettingsChange = vi.fn();

    const { rerender } = render(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={TEST_DISPLAY_SETTINGS}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    expect(screen.getByLabelText('Message Layout')).toHaveTextContent(
      'Document (full-width coding layout)',
    );

    rerender(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={{
          ...TEST_DISPLAY_SETTINGS,
          messageLayout: 'bubble',
        }}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    expect(screen.getByLabelText('Message Layout')).toHaveTextContent(
      'Bubble (classic chat bubbles)',
    );
  });

  it('rerenders when color theme changes and triggers change handler', () => {
    const onChange = vi.fn();
    const onDisplaySettingsChange = vi.fn();

    const { rerender } = render(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={TEST_DISPLAY_SETTINGS}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    const neutralRadio = screen.getByRole('radio', {
      name: /Neutral \(Monochrome\)/i,
    });
    expect(neutralRadio).toHaveAttribute('aria-checked', 'true');

    const amberRadio = screen.getByRole('radio', {
      name: /Libr Amber \(Warmth\)/i,
    });
    expect(amberRadio).toHaveAttribute('aria-checked', 'false');

    fireEvent.click(amberRadio);
    expect(onDisplaySettingsChange).toHaveBeenCalledWith('colorTheme', 'amber');

    rerender(
      <GeneralTab
        localLanguage="en"
        onChange={onChange}
        localDisplay={{
          ...TEST_DISPLAY_SETTINGS,
          colorTheme: 'amber',
        }}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    expect(amberRadio).toHaveAttribute('aria-checked', 'true');
    expect(neutralRadio).toHaveAttribute('aria-checked', 'false');
  });

  it('reports UI size choices and reset through onUiScaleChange', () => {
    const onUiScaleChange = vi.fn();

    render(
      <GeneralTab
        localLanguage="en"
        onChange={vi.fn()}
        localDisplay={{ ...TEST_DISPLAY_SETTINGS, uiScale: 1.25 }}
        onDisplaySettingsChange={vi.fn()}
        onUiScaleChange={onUiScaleChange}
      />,
    );

    expect(screen.getByRole('radio', { name: '125%' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    fireEvent.click(screen.getByRole('radio', { name: '150%' }));
    expect(onUiScaleChange).toHaveBeenCalledWith(1.5);
    fireEvent.click(screen.getByRole('button', { name: 'Reset to 100%' }));
    expect(onUiScaleChange).toHaveBeenCalledWith(1);
  });
});

describe('GeneralTab font family', () => {
  // Radix Select needs the pointer-capture and scroll APIs jsdom lacks (the
  // same mock the session-history-panel test harness uses), and jsdom has no
  // PointerEvent constructor at all, so mouse pointer events are dispatched
  // as MouseEvents with `pointerType` forced on the instance.
  beforeAll(() => {
    HTMLElement.prototype.hasPointerCapture = () => false;
    HTMLElement.prototype.releasePointerCapture = () => {};
    HTMLElement.prototype.scrollIntoView = () => {};
  });

  const dispatchPointer = (type: string, el: Element) => {
    const event = new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      button: 0,
    });
    Object.defineProperty(event, 'pointerType', { value: 'mouse' });
    Object.defineProperty(event, 'pointerId', { value: 1 });
    el.dispatchEvent(event);
  };

  it('lists Maple Mono and reports the selection (#3889)', async () => {
    const onDisplaySettingsChange = vi.fn();

    render(
      <GeneralTab
        localLanguage="en"
        onChange={vi.fn()}
        localDisplay={TEST_DISPLAY_SETTINGS}
        onDisplaySettingsChange={onDisplaySettingsChange}
      />,
    );

    // Radix opens the trigger only for mouse pointerdowns and selects an
    // item on the matching pointerup (#3889 gatekeeper G1.1).
    dispatchPointer(
      'pointerdown',
      screen.getByRole('combobox', { name: 'Font Family' }),
    );

    const option = await screen.findByRole('option', {
      name: /Maple Mono \(Rounded Developer Mono\)/,
    });
    // The item's own pointerType ref starts at "touch", so a plain click
    // takes the onClick select path.
    fireEvent.click(option);

    expect(onDisplaySettingsChange).toHaveBeenCalledWith(
      'fontFamily',
      'Maple Mono',
    );
  });
});
