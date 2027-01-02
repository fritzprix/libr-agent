import { describe, expect, it } from 'vitest';

import { applyFontFamily, FONT_MAP } from './fontFamily';

// #3889 gatekeeper G1.1: FONT_MAP['Maple Mono'] must drive both CSS
// variables, with the Pretendard fallback in the sans stack for Hangul.
describe('applyFontFamily', () => {
  it('applies the Maple Mono sans and mono stacks', () => {
    applyFontFamily('Maple Mono');
    const style = document.documentElement.style;
    expect(style.getPropertyValue('--app-font-sans')).toBe(
      FONT_MAP['Maple Mono'].sans,
    );
    expect(style.getPropertyValue('--app-font-sans')).toContain("'Maple Mono'");
    expect(style.getPropertyValue('--app-font-sans')).toContain('Pretendard');
    expect(style.getPropertyValue('--app-font-mono')).toBe(
      FONT_MAP['Maple Mono'].mono,
    );
    expect(style.getPropertyValue('--app-font-mono')).toContain("'D2Coding'");
  });

  it('falls back to Pretendard and drops the mono variable for unknown names', () => {
    applyFontFamily('Maple Mono');
    applyFontFamily('No Such Font');
    const style = document.documentElement.style;
    expect(style.getPropertyValue('--app-font-sans')).toBe(
      FONT_MAP.Pretendard.sans,
    );
    expect(style.getPropertyValue('--app-font-mono')).toBe('');
  });
});