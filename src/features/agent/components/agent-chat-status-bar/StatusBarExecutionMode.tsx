import { Button } from '@/components/ui/button';
import type { ExecutionMode } from '@/context/agent-session/types';
import { cn } from '@/lib/utils';
import { Shield, Unlock, Zap } from 'lucide-react';
import { useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import { STATUS_BAR_PILL_CLASS } from './statusBarChrome';

export interface StatusBarExecutionModeProps {
  executionMode: ExecutionMode;
  onExecutionModeChange: (mode: ExecutionMode) => void;
}

export function StatusBarExecutionMode({
  executionMode,
  onExecutionModeChange,
}: StatusBarExecutionModeProps) {
  const { t } = useTranslation();

  const executionModeOptions = useMemo(
    () => [
      {
        mode: 'normal' as const,
        label: t('agent.statusBar.executionModeNormal', 'Normal'),
        icon: Shield,
        title: t(
          'agent.statusBar.executionModeNormalTitle',
          'Normal mode. Policy blocks and approval rules are enforced.',
        ),
        activeClass: 'bg-background/80 text-foreground',
        iconClass: 'text-foreground',
      },
      {
        mode: 'yolo' as const,
        label: t('agent.statusBar.executionModeYolo', 'YOLO'),
        icon: Zap,
        title: t(
          'agent.statusBar.executionModeYoloTitle',
          'YOLO mode. Standard approvals are auto-approved, but hard approvals still require manual approval.',
        ),
        activeClass: 'bg-background/80 text-foreground',
        iconClass: 'text-foreground',
      },
      {
        mode: 'unsafe' as const,
        label: t('agent.statusBar.executionModeUnsafe', 'Full Auto'),
        // Unlock = approval gate open (#3532). DatabaseZap read as storage.
        icon: Unlock,
        title: t(
          'agent.statusBar.executionModeUnsafeTitle',
          'Full Auto mode. All tool executions are automatically approved for uninterrupted workflow.',
        ),
        // Caution tone — not a premium indigo highlight.
        activeClass: 'bg-warning/15 text-warning-foreground dark:text-warning',
        iconClass: 'text-warning',
      },
    ],
    [t],
  );

  return (
    <div
      className={cn(
        STATUS_BAR_PILL_CLASS,
        // h-7 + overflow-hidden would clip a wrapped second row on narrow viewports.
        'h-auto min-h-7 flex-wrap py-0.5 sm:h-7 sm:flex-nowrap sm:py-0',
      )}
      data-testid="execution-mode-control"
    >
      <span className="shrink-0 text-[11px] text-muted-foreground sm:text-xs">
        {t('agent.statusBar.executionModeLabel', 'Execution')}
      </span>
      <div className="inline-flex shrink-0 items-center gap-0.5">
        {executionModeOptions.map((option) => {
          const Icon = option.icon;
          const isActive = executionMode === option.mode;

          return (
            <Button
              key={option.mode}
              variant="ghost"
              size="sm"
              onClick={() => onExecutionModeChange(option.mode)}
              className={cn(
                'flex h-6 items-center gap-1 rounded-md px-1.5 text-[11px] sm:px-2 sm:text-xs',
                isActive
                  ? option.activeClass
                  : 'text-muted-foreground hover:bg-background/60',
              )}
              title={option.title}
            >
              <Icon
                size={14}
                className={isActive ? option.iconClass : 'text-current'}
              />
              {option.label}
            </Button>
          );
        })}
      </div>
    </div>
  );
}
