import { render } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { vi } from 'vitest';
import '@testing-library/jest-dom';
import type { MCPServerEntity } from '@/models/chat';
import type { ReactElement } from 'react';

export type FlowEndedHandler = (event: {
  payload: {
    serverId: string;
    success: boolean;
    message?: string;
  };
}) => void;

vi.mock('react-i18next', async () => {
  // Minimal i18next stand-in backed by the REAL en locale file, so tests
  // exercise production locale strings and {{interpolation}} (#3040 G2.1).
  const en = (await import('@/locales/en/common.json')).default;
  const lookup = (key: string): unknown =>
    key
      .split('.')
      .reduce<unknown>(
        (obj, part) =>
          obj && typeof obj === 'object'
            ? (obj as Record<string, unknown>)[part]
            : undefined,
        en,
      );
  return {
    useTranslation: () => ({
      t: (key: string, second?: unknown) => {
        const raw = lookup(key);
        const opts =
          typeof second === 'object' && second !== null
            ? (second as Record<string, unknown>)
            : {};
        const fallback =
          typeof second === 'string'
            ? second
            : typeof opts.defaultValue === 'string'
              ? opts.defaultValue
              : key;
        const template = typeof raw === 'string' ? raw : fallback;
        return template.replace(
          /\{\{\s*(\w+)\s*\}\}/g,
          (_match, variable: string) => String(opts[variable] ?? ''),
        );
      },
    }),
  };
});

vi.mock('@/lib/backend/assistants', () => ({
  listAssistants: vi.fn().mockResolvedValue([]),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async () => () => undefined),
}));

vi.mock('@/lib/backend', () => ({
  hasOAuthToken: vi.fn().mockResolvedValue(false),
  startOAuthFlow: vi.fn(
    () =>
      new Promise(() => {
        /* leave authorizing until cancelled */
      }),
  ),
  cancelOAuthFlow: vi.fn().mockResolvedValue('cancelled'),
  revokeOAuthToken: vi.fn().mockResolvedValue('revoked'),
  isOAuthFlowActive: vi.fn().mockResolvedValue(false),
  takeOAuthFlowLastOutcome: vi.fn().mockResolvedValue(null),
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: vi.fn().mockResolvedValue([]),
}));

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), message: vi.fn() },
}));

export function renderCard(ui: ReactElement) {
  return render(<MemoryRouter>{ui}</MemoryRouter>);
}

// Mock ServerToolsModal to avoid safeInvoke() calls in tests
vi.mock('../ServerToolsModal', () => ({
  ServerToolsModal: ({
    isOpen,
    onClose,
    serverName,
  }: {
    isOpen: boolean;
    onClose: () => void;
    serverName: string;
  }) =>
    isOpen ? (
      <div data-testid="tools-modal">
        <span>{serverName}</span>
        <button onClick={onClose}>Close</button>
      </div>
    ) : null,
}));

global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

export const baseServer: MCPServerEntity = {
  id: 'srv-001',
  name: 'test-server',
  isActive: true,
  transport: { type: 'stdio', command: 'npx', args: [], env: {} },
  createdAt: new Date(),
  updatedAt: new Date(),
};

export const noop = () => {};
