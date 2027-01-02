import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { listen } from '@tauri-apps/api/event';
import { safeInvoke } from '@/lib/backend/core';
import {
  isAppControlPayload,
  type AppControlPayload,
} from '@/features/app-control/types';
import {
  applyAppControlReload,
  EVENT_NAME as APP_CONTROL_EVENT_NAME,
} from '@/features/app-control/useAppControlBridge';

// Coarse GUI startup phases published by the backend (#3853). Wire names
// match `StartupPhase` in `src-tauri/src/lifecycle/startup_status.rs`.
export type StartupPhase =
  | 'pending'
  | 'encrypting_db'
  | 'backing_up'
  | 'migrating'
  | 'ready'
  | 'error';

export type StartupErrorDetails = {
  title: string;
  guidance: string;
  detail: string;
};

export type StartupStatus = {
  phase: StartupPhase;
  error: StartupErrorDetails | null;
};

const TERMINAL_PHASES: StartupPhase[] = ['ready', 'error'];

// Localized label per non-terminal progress phase; anything else falls back
// to the pending label so an unknown backend phase still renders sensibly.
const PHASE_LABEL_KEY: Record<string, string> = {
  pending: 'startup.gate.phasePending',
  encrypting_db: 'startup.gate.phaseEncryptingDb',
  backing_up: 'startup.gate.phaseBackingUp',
  migrating: 'startup.gate.phaseMigrating',
};

/**
 * Window-first GUI startup gate (#3853).
 *
 * The backend creates the Tauri window before running the database bootstrap,
 * so this component shows a localized progress view (and an error view on a
 * fatal database failure) instead of a blank window while heavy migration
 * work runs. It combines a pull (`get_startup_status`) with live
 * `startup-phase` events: events emitted while the webview was still loading
 * can be missed, so the mount-time pull is the source of truth and the
 * listener keeps the view current afterwards.
 *
 * Fail-open: outside Tauri (plain-browser dev, headless tests) the pull
 * rejects and the children render immediately — the gate must never be the
 * reason the app stays blank.
 */
export function StartupGate({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<StartupStatus | null>(null);
  const terminal = useRef(false);

  useEffect(() => {
    let cancelled = false;
    let dispose: (() => void) | null = null;

    const apply = (next: StartupStatus): void => {
      // Terminal guard: once ready/error, late events must not reopen the
      // gate (a reconnect republishing an old phase would otherwise flash it).
      if (terminal.current) return;
      setStatus(next);
      if (TERMINAL_PHASES.includes(next.phase)) terminal.current = true;
    };

    // Listen FIRST, then pull: a phase transition between the two calls must
    // not be lost — the pull can be stale by the time it lands.
    void listen<StartupStatus>('startup-phase', (event) => {
      if (!cancelled) apply(event.payload);
    })
      .then((unlisten) => {
        if (cancelled) unlisten();
        else dispose = unlisten;
      })
      .catch(() => {
        // Non-Tauri environment: the pull below decides (fail open).
      });

    void safeInvoke<StartupStatus>('get_startup_status')
      .then((pulled) => {
        if (!cancelled) apply(pulled);
      })
      .catch(() => {
        // Fail open: never strand the app behind the gate.
        if (!cancelled) {
          terminal.current = true;
          setStatus({ phase: 'ready', error: null });
        }
      });

    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);

  // The app-control bridge that normally applies `op: reload` mounts inside
  // the app shell (AppControlBridge in App.tsx), so it is unmounted while
  // this gate holds the window. Handle the reload op for as long as the gate
  // holds, so a `ui/reload` control step re-mounts the gate from any gate
  // view — otherwise the emitted event has no listener and the page never
  // reloads (the UI-snapshot error-gate screen hangs on this, #3853).
  const holding = !(status !== null && status.phase === 'ready');
  useEffect(() => {
    if (!holding) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<AppControlPayload>(APP_CONTROL_EVENT_NAME, (event) => {
      const payload = event.payload;
      if (!isAppControlPayload(payload) || payload.op !== 'reload') return;
      applyAppControlReload(payload.clearStorage);
    })
      .then((dispose) => {
        if (cancelled) dispose();
        else unlisten = dispose;
      })
      .catch(() => {
        // Non-Tauri environment: nothing emits app-control events here.
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [holding]);

  // S1.1 (#3856): stay blank until the first status lands. Rendering the
  // pending spinner here flashes on warm starts where the pull resolves
  // straight to `ready`. Children never mount before `ready` either way.
  if (status === null) {
    return null;
  }
  if (status.phase === 'ready') {
    return <>{children}</>;
  }
  if (status.phase === 'error') {
    return <StartupGateError error={status.error} />;
  }
  return <StartupGateProgress phase={status.phase} />;
}

function StartupGateProgress({ phase }: { phase: StartupPhase }) {
  const { t } = useTranslation();
  return (
    <div
      data-testid="startup-gate-progress"
      className="flex h-screen w-screen flex-col items-center justify-center gap-6 bg-background text-foreground"
    >
      <div className="text-2xl font-semibold">{t('appName')}</div>
      <div
        aria-hidden
        className="h-8 w-8 animate-spin rounded-full border-2 border-t-transparent border-muted-foreground"
      />
      <div className="text-sm text-muted-foreground">
        {t(PHASE_LABEL_KEY[phase] ?? PHASE_LABEL_KEY.pending)}
      </div>
    </div>
  );
}

function StartupGateError({ error }: { error: StartupErrorDetails | null }) {
  const { t } = useTranslation();
  const title = error?.title ?? t('startup.gate.errorTitleFallback');
  const guidance = error?.guidance ?? '';
  const detail = error?.detail ?? '';
  return (
    <div
      data-testid="startup-gate-error"
      className="flex h-screen w-screen flex-col items-center justify-center gap-4 bg-background px-8 text-foreground"
    >
      <div className="text-2xl font-semibold">{t('appName')}</div>
      <div className="max-w-xl text-center">
        <div className="text-lg font-medium">{title}</div>
        {guidance ? (
          <div className="mt-2 text-sm text-muted-foreground">{guidance}</div>
        ) : null}
        {detail ? (
          <details className="mt-4 text-left">
            <summary className="cursor-pointer text-sm text-muted-foreground">
              {t('startup.gate.errorDetails')}
            </summary>
            <pre className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-md bg-muted p-3 text-xs">
              {detail}
            </pre>
          </details>
        ) : null}
      </div>
    </div>
  );
}
