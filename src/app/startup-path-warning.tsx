import { useEffect, useRef } from 'react';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import { safeInvoke } from '@/lib/backend/core';

// One `get_startup_path_warnings` entry (#3788).
export type StartupPathWarning = {
  var: string;
  path: string;
  reason: 'outside_home' | 'shared_writable';
};

// Startup path-override warning (#3788): surface unsafe
// LIBRAGENT_DATA_DIR / LIBRAGENT_DB_PATH locations once per mount,
// dismissibly. The `t` identity changes when the UI language changes, which
// re-fires the effect; the ref keeps the "once at startup" contract across
// those re-fires (#3796 G1.4). Warn-only — an IPC failure must never affect
// the app shell, and a failed attempt stays retryable.
export function useStartupPathWarning(): void {
  const { t } = useTranslation();
  const shown = useRef(false);

  useEffect(() => {
    if (shown.current) return;
    let cancelled = false;
    void safeInvoke<StartupPathWarning[]>('get_startup_path_warnings')
      .then((warnings) => {
        if (cancelled) return;
        shown.current = true;
        if (warnings.length === 0) return;
        toast.warning(t('startup.pathWarningTitle'), {
          description: warnings.map((warning) => (
            <div key={`${warning.var}=${warning.path}`}>
              {`${warning.var}=${warning.path} (${
                warning.reason === 'outside_home'
                  ? t('startup.reasonOutsideHome')
                  : t('startup.reasonSharedWritable')
              })`}
            </div>
          )),
          // #3798: outlive the ~2 s UI-snapshot probe cycle. The default 4 s
          // auto-dismiss made the toast miss every probe whenever the first
          // inspect landed before the render (the page was still reloading),
          // and a warning about the data location deserves more than 4 s of
          // attention anyway.
          duration: 10_000,
        });
      })
      .catch(() => {
        // Headless or pre-startup IPC failure: stay quiet; the next `t`
        // change may retry because `shown` is still false.
      });
    return () => {
      cancelled = true;
    };
  }, [t]);
}
