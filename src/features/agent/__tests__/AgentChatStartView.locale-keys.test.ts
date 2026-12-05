import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

/**
 * Regression guard for #3291.
 *
 * Every `agent.start.*` key that `AgentChatStartView.tsx` passes to `t()`
 * must exist in the reference locale (`en`). When a key is missing from all
 * locales, `t()` falls back to the inline `defaultValue` — which used to be
 * Korean, so non-Korean UIs showed Korean text (e.g. the featured-recipe
 * dismiss `aria-label` in #3197).
 *
 * Locale-to-locale key parity is enforced separately by `pnpm i18n:audit`
 * (scripts/audit-i18n.cjs), which compares every locale against `en`.
 */

function flattenKeys(value: unknown, prefix = ''): Set<string> {
  const keys = new Set<string>();
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return keys;
  }
  for (const [key, child] of Object.entries(
    value as Record<string, unknown>,
  )) {
    const fullKey = prefix ? `${prefix}.${key}` : key;
    if (child && typeof child === 'object' && !Array.isArray(child)) {
      for (const nested of flattenKeys(child, fullKey)) {
        keys.add(nested);
      }
    } else {
      keys.add(fullKey);
    }
  }
  return keys;
}

describe('AgentChatStartView agent.start locale keys', () => {
  it('every t("agent.start.*") key in the component exists in en/common.json', () => {
    const componentSource = readFileSync(
      resolve(__dirname, '..', 'AgentChatStartView.tsx'),
      'utf8',
    );

    const usedKeys = new Set<string>();
    const keyPattern = /\bt\(\s*['"`](agent\.start\.[A-Za-z0-9_]+)['"`]/g;
    for (const match of componentSource.matchAll(keyPattern)) {
      usedKeys.add(match[1]);
    }
    // Sanity: the scan must actually find keys, otherwise the test is vacuous.
    expect(usedKeys.size).toBeGreaterThan(0);

    const enLocale = JSON.parse(
      readFileSync(
        resolve(__dirname, '..', '..', '..', 'locales', 'en', 'common.json'),
        'utf8',
      ),
    );
    const enKeys = flattenKeys(enLocale);

    const missing = [...usedKeys].filter((key) => !enKeys.has(key)).sort();
    expect(missing).toEqual([]);
  });
});