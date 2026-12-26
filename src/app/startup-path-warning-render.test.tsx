import '@testing-library/jest-dom';
import { render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

// Real-render companion of startup-path-warning.test.tsx (#3796 G1.3/G1.4):
// that suite mocks `sonner` to assert the invocation contract; this one keeps
// the real `Toaster` so the warning text is asserted in the DOM the user
// actually sees.
const h = vi.hoisted(() => ({ safeInvoke: vi.fn() }));

vi.mock('@/lib/backend/core', () => ({ safeInvoke: h.safeInvoke }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) =>
      key === 'startup.pathWarningTitle'
        ? 'Unsafe data location'
        : key === 'startup.reasonSharedWritable'
          ? 'group- or world-writable'
          : key,
  }),
}));

import { Toaster } from 'sonner';

import { useStartupPathWarning } from './startup-path-warning';

function Harness(): JSX.Element {
  useStartupPathWarning();
  return <Toaster />;
}

describe('useStartupPathWarning rendered toast', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('renders the warning title and the reason line in the real toast', async () => {
    h.safeInvoke.mockResolvedValue([
      {
        var: 'LIBRAGENT_DATA_DIR',
        path: '/tmp/libragent-data',
        reason: 'shared_writable' as const,
      },
    ]);

    render(<Harness />);

    expect(await screen.findByText('Unsafe data location')).toBeInTheDocument();
    expect(
      screen.getByText(/LIBRAGENT_DATA_DIR=\/tmp\/libragent-data \(group- or world-writable\)/),
    ).toBeInTheDocument();
  });
});