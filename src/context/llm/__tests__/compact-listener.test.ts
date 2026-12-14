import { beforeEach, describe, expect, it, vi } from 'vitest';
import { setupCompactStateListener } from '../compact-listener';

// #3400: the listener must stay quiet for a failed recovery step, report the
// final failure once in plain words, and keep the compaction flags in sync.
// The success/failure titles come from the locale files; the test setup
// initializes i18next with the en resources, so the assertions pin the real
// localized strings.

const toastMock = vi.hoisted(() => ({
  success: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
  dismiss: vi.fn(),
}));

vi.mock('sonner', () => ({
  toast: toastMock,
}));

const listenState = vi.hoisted(() => ({
  handler: null as null | ((event: { payload: EmitPayload }) => void),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(
    async (
      _eventName: string,
      handler: (event: { payload: EmitPayload }) => void,
    ) => {
      listenState.handler = handler;
      return () => {};
    },
  ),
}));

interface EmitPayload {
  sessionId: string;
  sessionName?: string;
  compacting: boolean;
  awaitingCompact: boolean;
  phase: 'STARTED' | 'SUCCEEDED' | 'FAILED';
  error?: string;
  recovering?: boolean;
}

const SESSION = 'session-abc123';
const TOAST_ID = `compact-${SESSION}`;

async function setupListener() {
  const setCompactingFromEvent = vi.fn();
  const setAwaitingCompactForSession = vi.fn();
  const onRegistered = vi.fn();

  const cleanup = await setupCompactStateListener({
    setCompactingFromEvent,
    setAwaitingCompactForSession,
    isMounted: () => true,
    onRegistered,
  });

  expect(listenState.handler).not.toBeNull();
  expect(cleanup).toBeTypeOf('function');
  return { setCompactingFromEvent, setAwaitingCompactForSession, onRegistered };
}

function emit(payload: Partial<EmitPayload>) {
  const full: EmitPayload = {
    sessionId: SESSION,
    sessionName: 'Test Session',
    compacting: false,
    awaitingCompact: false,
    phase: 'FAILED',
    ...payload,
  };
  listenState.handler?.({ payload: full });
}

describe('setupCompactStateListener', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    listenState.handler = null;
  });

  it('stays quiet and dismisses the toast for a failed step the app recovers from', async () => {
    const { setCompactingFromEvent, setAwaitingCompactForSession } =
      await setupListener();

    emit({
      phase: 'FAILED',
      error: 'connection reset by peer',
      recovering: true,
    });

    expect(toastMock.success).not.toHaveBeenCalled();
    expect(toastMock.warning).not.toHaveBeenCalled();
    expect(toastMock.error).not.toHaveBeenCalled();
    expect(toastMock.dismiss).toHaveBeenCalledWith(TOAST_ID);
    expect(setCompactingFromEvent).toHaveBeenCalledWith(SESSION, false);
    expect(setAwaitingCompactForSession).toHaveBeenCalledWith(SESSION, false);
  });

  it('shows one plain warning without the raw error for the final failure', async () => {
    const { setCompactingFromEvent, setAwaitingCompactForSession } =
      await setupListener();

    emit({
      phase: 'FAILED',
      error: 'connection reset by peer',
      recovering: false,
    });

    expect(toastMock.warning).toHaveBeenCalledTimes(1);
    expect(toastMock.error).not.toHaveBeenCalled();
    expect(toastMock.success).not.toHaveBeenCalled();

    const [title, options] = toastMock.warning.mock.calls[0];
    expect(title).toBe('Could not compact the conversation');
    expect(options).toMatchObject({ id: TOAST_ID, description: 'Test Session' });
    expect(JSON.stringify([title, options])).not.toContain(
      'connection reset by peer',
    );

    expect(setCompactingFromEvent).toHaveBeenCalledWith(SESSION, false);
    expect(setAwaitingCompactForSession).toHaveBeenCalledWith(SESSION, false);
  });

  it('shows the localized success title', async () => {
    const { setCompactingFromEvent, setAwaitingCompactForSession } =
      await setupListener();

    emit({ phase: 'SUCCEEDED' });

    expect(toastMock.success).toHaveBeenCalledTimes(1);
    const [title, options] = toastMock.success.mock.calls[0];
    expect(title).toBe('Context compacted');
    expect(options).toMatchObject({ id: TOAST_ID, description: 'Test Session' });
    expect(setCompactingFromEvent).toHaveBeenCalledWith(SESSION, false);
    expect(setAwaitingCompactForSession).toHaveBeenCalledWith(SESSION, false);
  });

  it('stays silent for the empty-delta abort as today', async () => {
    const { setCompactingFromEvent, setAwaitingCompactForSession } =
      await setupListener();

    emit({ phase: 'FAILED', error: 'empty_delta_noop' });

    expect(toastMock.success).not.toHaveBeenCalled();
    expect(toastMock.warning).not.toHaveBeenCalled();
    expect(toastMock.error).not.toHaveBeenCalled();
    expect(toastMock.dismiss).toHaveBeenCalledWith(TOAST_ID);
    expect(setCompactingFromEvent).toHaveBeenCalledWith(SESSION, false);
    expect(setAwaitingCompactForSession).toHaveBeenCalledWith(SESSION, false);
  });

  it('keeps the picker toast id and session-name fallback stable', async () => {
    await setupListener();

    emit({ phase: 'FAILED', error: 'boom', recovering: false, sessionName: undefined });

    const [title, options] = toastMock.warning.mock.calls[0];
    expect(title).toBe('Could not compact the conversation');
    expect(options).toMatchObject({ id: TOAST_ID, description: SESSION.slice(0, 8) });
  });
});
