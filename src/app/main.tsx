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
import { E2eUiBridge } from '@/lib/e2e-ui-bridge';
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
      {/* #3836 G1.1: the e2e UI bridge must survive every app state —
          including the fatal settings load-failure alert, where
          SettingsProvider replaces its children (src/context/SettingsContext.tsx).
          Mounted under the provider it unmounted with them and stopped
          answering ui/elements, blinding the runner for exactly the screen
          that captures the alert. It renders null and needs only the router. */}
      <E2eUiBridge />
      <ThemeProvider attribute="class" defaultTheme="dark">
        <SettingsProvider>
          <ErrorBoundary>
            {/* The e2e bridge stays mounted while the startup gate holds the
                app shell (#3853): the UI-snapshot runner inspects and
                navigates through it even when the gate is showing. It only
                needs the router context, hence this location outside the
                gate (moved out of App.tsx). */}
            <E2eUiBridge />
            <StartupGate>
              <App />
            </StartupGate>
          </ErrorBoundary>
        </SettingsProvider>
      </ThemeProvider>
    </BrowserRouter>
  </React.StrictMode>,
);
