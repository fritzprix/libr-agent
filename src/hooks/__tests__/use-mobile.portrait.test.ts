import '@testing-library/jest-dom';
import { renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PORTRAIT_PUSH_FIT_WIDTH_PX, useIsPortrait } from '../use-mobile';

const viewport = { width: 1280, orientation: 'portrait' as 'portrait' | 'landscape' };

/** Evaluates the simple media queries this hook issues against `viewport`. */
function evaluateQuery(query: string): boolean {
  let matches = true;
  const maxWidth = query.match(/max-width:\s*(\d+)px/);
  if (maxWidth) {
    matches = matches && viewport.width <= Number(maxWidth[1]);
  }
  const orientation = query.match(/orientation:\s*(portrait|landscape)/);
  if (orientation) {
    matches = matches && viewport.orientation === orientation[1];
  }
  return matches;
}

function stubMatchMedia() {
  window.matchMedia = ((query: string) => ({
    media: query,
    matches: evaluateQuery(query),
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}

describe('useIsPortrait (#3584)', () => {
  beforeEach(() => {
    stubMatchMedia();
    viewport.width = 1280;
    viewport.orientation = 'portrait';
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('treats a wide portrait window as landscape so push fits', () => {
    viewport.width = PORTRAIT_PUSH_FIT_WIDTH_PX;
    viewport.orientation = 'portrait';

    const { result } = renderHook(() => useIsPortrait());

    expect(result.current).toBe(false);
  });

  it('keeps a narrow portrait window in portrait (overlay sheet) mode', () => {
    viewport.width = PORTRAIT_PUSH_FIT_WIDTH_PX - 1;
    viewport.orientation = 'portrait';

    const { result } = renderHook(() => useIsPortrait());

    expect(result.current).toBe(true);
  });

  it('never reports portrait for a landscape window', () => {
    viewport.width = 500;
    viewport.orientation = 'landscape';

    const { result } = renderHook(() => useIsPortrait());

    expect(result.current).toBe(false);
  });
});