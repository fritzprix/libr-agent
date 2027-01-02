import { attachConsole } from '@tauri-apps/plugin-log';
import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
// i18n side-effect initialization (must come before components using useTranslation)
import '@/lib/i18n';
import { BrowserRouter } from 'react-router-dom';
import { ThemeProvider } from 'next-themes';
import { logUtils } from '@/lib/logger';
import { markStartupMilestone } from '@/lib/performance/startup-metrics';
import ErrorBoundary from '@/components/common/ErrorBoundary';
import { SettingsProvider } from '@/context/SettingsContext';
import { E2eUiBridge } from '@/lib/e2e-ui-bridge';
import { applyUiScale, readCachedUiScale } from '@/lib/ui-scale';
import { StartupGate } from './startup-gate';

markStartupMilestone('bootstrap-script-start');

// Initialize Tauri logger
attachConsole().catch(console.error);

// Initialize global logger with default settings
// 설정은 localStorage에서 자동으로 로드되고, 없으면 기본값 사용
logUtils.initialize().catch(console.error);

// Zoom with the last applied scale before first render so the UI does not flash small-then-large.
applyUiScale(readCachedUiScale()).catch(console.error);

markStartupMilestone('root-render-start');

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
  <React.StrictMode>
    <BrowserRouter>
      {/* The e2e UI bridge stays mounted through every app state.
          #3836 G1.1: it must survive the fatal settings load-failure alert,
          where SettingsProvider replaces its children — a provider-mounted
          bridge unmounts with them and stops answering ui/elements, blinding
          the runner for exactly the screen that captures the alert.
          #3853/#3856 G1.2: it must also stay mounted while the startup gate
          holds the app shell, so the UI-snapshot runner can inspect and
          navigate through it when the gate is showing. It renders null and
          needs only the router context, hence this location directly inside
          <BrowserRouter> — outside both the gate and SettingsProvider. */}
      <E2eUiBridge />
      <ThemeProvider attribute="class" defaultTheme="dark">
        <ErrorBoundary>
          {/* Window-first startup gate (#3853): the app shell — including
              SettingsProvider, whose mount-time `list_settings` would hit
              the uninitialized repositories OnceLock on a fatal DB error
              (#3856 G1.2) — mounts only after the backend reports `ready`. */}
          <StartupGate>
            <SettingsProvider>
              <App />
            </SettingsProvider>
          </StartupGate>
        </ErrorBoundary>
      </ThemeProvider>
    </BrowserRouter>
  </React.StrictMode>,
);
