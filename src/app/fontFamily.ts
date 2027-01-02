/**
 * Font family stacks for Settings > General > Font Family.
 *
 * Kept in its own module so the CSS variable application can be unit tested
 * without mounting the whole App shell (#3889 gatekeeper G1.1).
 */
export const FONT_MAP: Record<string, { sans: string; mono?: string }> = {
  Pretendard: {
    sans: "'Pretendard Variable', Pretendard, -apple-system, BlinkMacSystemFont, system-ui, sans-serif",
  },
  Inter: {
    sans: "'Inter Variable', Inter, -apple-system, BlinkMacSystemFont, system-ui, sans-serif",
  },
  'NanumSquare Neo': {
    sans: "'NanumSquareNeoVariable', 'NanumSquare Neo', -apple-system, BlinkMacSystemFont, system-ui, sans-serif",
  },
  D2Coding: {
    sans: "'D2Coding', monospace",
    mono: "'D2Coding', 'Cascadia Code', 'Source Code Pro', Menlo, Consolas, monospace",
  },
  'Maple Mono': {
    sans: "'Maple Mono', 'Pretendard Variable', Pretendard, -apple-system, BlinkMacSystemFont, system-ui, sans-serif",
    mono: "'Maple Mono', 'D2Coding', 'Cascadia Code', 'Source Code Pro', Menlo, Consolas, monospace",
  },
};

/**
 * Applies one font family choice to the document CSS variables: `sans`
 * always, `mono` when the entry defines one, otherwise the mono variable is
 * removed so the previous choice never leaks.
 */
export function applyFontFamily(fontName: string): void {
  const config = FONT_MAP[fontName] || FONT_MAP.Pretendard;

  document.documentElement.style.setProperty('--app-font-sans', config.sans);
  if (config.mono) {
    document.documentElement.style.setProperty('--app-font-mono', config.mono);
  } else {
    document.documentElement.style.removeProperty('--app-font-mono');
  }
}
