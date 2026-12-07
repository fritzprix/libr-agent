import { describe, it, expect } from 'vitest';

type ToastCall = {
  kind: 'loading' | 'success' | 'error' | 'dismiss';
  title?: string;
  id: string;
  description?: string;
  duration?: number;
};

interface MockToast {
  loading: (title: string, opts: { id: string; description: string; duration: number }) => void;
  success: (title: string, opts: { id: string; description: string; duration: number }) => void;
  error: (title: string, opts: { id: string; description: string; duration: number }) => void;
  dismiss: (id: string) => void;
  calls: ToastCall[];
}

function makeToast(): MockToast {
  const calls: ToastCall[] = [];
  return {
    calls,
    loading: (title, opts) => calls.push({ kind: 'loading', title, ...opts }),
    success: (title, opts) => calls.push({ kind: 'success', title, ...opts }),
    error: (title, opts) => calls.push({ kind: 'error', title, ...opts }),
    dismiss: (id) => calls.push({ kind: 'dismiss', id }),
  };
}

interface CompactStatePayload {
  sessionId: string;
  sessionName?: string;
  compacting: boolean;
  awaitingCompact: boolean;
  phase: 'STARTED' | 'SUCCEEDED' | 'FAILED';
  error?: string;
}

function handleCompactStateEvent(payload: CompactStatePayload, toast: MockToast): void {
  const toastId = `compact-${payload.sessionId}`;
  const description = payload.sessionName ?? payload.sessionId.slice(0, 8);

  // In-flight progress is StatusBar-only; no STARTED toast.
  if (payload.phase === 'STARTED') {
    return;
  }

  if (payload.phase === 'SUCCEEDED') {
    toast.success('Context compacted', {
      id: toastId,
      description,
      duration: 3000,
    });
    return;
  }

  if (payload.phase === 'FAILED' && payload.error === 'empty_delta_noop') {
    toast.dismiss(toastId);
    return;
  }

  toast.error('Compaction failed', {
    id: toastId,
    description,
    duration: 4000,
  });
}

const SESSION_ID = 'abc-123-session';
const SESSION_NAME = 'My Agent';
describe('compact state toast flow', () => {
  it('uses compact-${sessionId} as the toast id for outcome phases', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      {
        sessionId: SESSION_ID,
        sessionName: SESSION_NAME,
        compacting: false,
        awaitingCompact: false,
        phase: 'SUCCEEDED',
      },
      toast,
    );
    handleCompactStateEvent(
      { sessionId: SESSION_ID, sessionName: SESSION_NAME, compacting: false, awaitingCompact: false, phase: 'FAILED' },
      toast,
    );

    expect(toast.calls.every((call) => call.id === `compact-${SESSION_ID}`)).toBe(true);
  });

  it('does not show a toast for STARTED phase', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      { sessionId: SESSION_ID, sessionName: SESSION_NAME, compacting: true, awaitingCompact: false, phase: 'STARTED' },
      toast,
    );

    expect(toast.calls).toEqual([]);
  });

  it('shows success for SUCCEEDED phase', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      {
        sessionId: SESSION_ID,
        sessionName: SESSION_NAME,
        compacting: false,
        awaitingCompact: false,
        phase: 'SUCCEEDED',
      },
      toast,
    );

    expect(toast.calls[0]).toMatchObject({
      kind: 'success',
      title: 'Context compacted',
      id: `compact-${SESSION_ID}`,
      description: SESSION_NAME,
    });
  });

  it('shows error for FAILED phase', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      { sessionId: SESSION_ID, sessionName: SESSION_NAME, compacting: false, awaitingCompact: false, phase: 'FAILED' },
      toast,
    );

    expect(toast.calls[0]).toMatchObject({
      kind: 'error',
      title: 'Compaction failed',
      id: `compact-${SESSION_ID}`,
      description: SESSION_NAME,
    });
  });

  it('silently dismisses toast for empty_delta_noop FAILED phase', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      {
        sessionId: SESSION_ID,
        sessionName: SESSION_NAME,
        compacting: false,
        awaitingCompact: false,
        phase: 'FAILED',
        error: 'empty_delta_noop',
      },
      toast,
    );

    expect(toast.calls).toEqual([{ kind: 'dismiss', id: `compact-${SESSION_ID}` }]);
  });

  it('falls back to short session id when sessionName is missing', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      { sessionId: SESSION_ID, compacting: false, awaitingCompact: false, phase: 'SUCCEEDED' },
      toast,
    );

    expect(toast.calls[0].description).toBe(SESSION_ID.slice(0, 8));
  });

  it('stays silent when joining an in-flight compaction', () => {
    const toast = makeToast();

    handleCompactStateEvent(
      { sessionId: SESSION_ID, sessionName: SESSION_NAME, compacting: true, awaitingCompact: false, phase: 'STARTED' },
      toast,
    );
    handleCompactStateEvent(
      { sessionId: SESSION_ID, sessionName: SESSION_NAME, compacting: true, awaitingCompact: false, phase: 'STARTED' },
      toast,
    );

    expect(toast.calls).toHaveLength(0);
  });
});
