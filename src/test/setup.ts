import { expect, afterEach, vi } from 'vitest';
import { cleanup } from '@testing-library/react';
import * as matchers from '@testing-library/jest-dom/matchers';
import 'fake-indexeddb/auto';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import enCommon from '@/locales/en/common.json';
import koCommon from '@/locales/ko/common.json';

// Initialize dummy i18next instance to silence NO_I18NEXT_INSTANCE warnings.
// initImmediate: false makes init synchronous so translations are ready before
// any test code runs, preventing flaky NO_I18NEXT_INSTANCE warnings.
// ko is registered alongside en so locale-resolving code paths (e.g. #3569
// date-utils "Yesterday") can be exercised in tests.
i18n.use(initReactI18next).init({
  lng: 'en',
  fallbackLng: 'en',
  ns: ['common'],
  defaultNS: 'common',
  resources: {
    en: { common: enCommon },
    ko: { common: koCommon },
  },
  interpolation: { escapeValue: false }, // not needed for React as it escapes by default
  react: { useSuspense: false },
  initImmediate: false,
});

// Mock Tauri APIs for testing environment. Guarded so non-DOM test files
// (e.g. `@vitest-environment node` specs such as the CDP helper test) can
// load this setup without a `window` (#3727).
if (typeof window !== 'undefined') {
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    value: {
      invoke: vi.fn().mockResolvedValue(undefined),
      // Mock transformCallback for event listeners
      transformCallback: vi.fn((callback?: unknown) => callback),
    },
  });

  // Mock Tauri event plugin internals
  Object.defineProperty(window, '__TAURI_EVENT_PLUGIN_INTERNALS__', {
    value: {
      unregisterListener: vi.fn(),
    },
  });
}

// Mock CSS.escape if not available
if (typeof CSS === 'undefined' || !CSS.escape) {
  (global as unknown as { CSS: { escape: (str: string) => string } }).CSS = {
    escape: (str: string) =>
      str.replace(/([!"#$%&'()*+,\-./:;<=>?@[\\\]^`{|}~])/g, '\\$1'),
  };
}

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      const normalized = String(key);
      return store.has(normalized) ? (store.get(normalized) ?? null) : null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(String(key));
    },
    setItem(key: string, value: string) {
      store.set(String(key), String(value));
    },
  };
}

function hasWorkingStorage(storage: unknown): storage is Storage {
  if (!storage || typeof storage !== 'object') {
    return false;
  }
  const candidate = storage as Partial<Storage>;
  return (
    typeof candidate.getItem === 'function' &&
    typeof candidate.setItem === 'function' &&
    typeof candidate.removeItem === 'function' &&
    typeof candidate.clear === 'function'
  );
}

// Node 25 exposes an inert global localStorage when --localstorage-file is not
// configured, shadowing jsdom's Storage in Vitest. Install an in-memory shim
// when window.localStorage lacks the standard Storage methods (#3192).
// Skipped outside DOM environments (#3727).
if (typeof window !== 'undefined' && !hasWorkingStorage(window.localStorage)) {
  const storage = createMemoryStorage();
  Object.defineProperty(window, 'localStorage', {
    value: storage,
    configurable: true,
    writable: true,
  });
  Object.defineProperty(globalThis, 'localStorage', {
    value: storage,
    configurable: true,
    writable: true,
  });
}

// Extend expect with jest-dom matchers
expect.extend(matchers);

// Clean up after each test
afterEach(async () => {
  cleanup();
  // Reset IndexedDB to ensure isolation between tests
  // Delete all databases to ensure complete isolation
  const databases = await indexedDB.databases();
  for (const db of databases) {
    if (db.name) {
      indexedDB.deleteDatabase(db.name);
    }
  }
});
