import { useTranslation } from 'react-i18next';
import { History, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';
import { HISTORY_CONTENT_RAIL_CLASS } from '../session-history-utils';

interface SessionHistoryHeaderProps {
  heading: string;
  description: string;
  /** Loaded sessions matching the current filters (the visible number). */
  matchedSessionCount: number;
  /**
   * All sessions in the database matching the current filters (#3353).
   * `undefined` means "not loaded yet": show the visible number only.
   */
  totalSessionCount?: number;
  isLoading: boolean;
  onRefresh: () => void;
}

export function SessionHistoryHeader({
  heading,
  description,
  matchedSessionCount,
  totalSessionCount,
  isLoading,
  onRefresh,
}: SessionHistoryHeaderProps) {
  const { t } = useTranslation('common');

  return (
    <div
      className={cn(
        HISTORY_CONTENT_RAIL_CLASS,
        'mb-8 flex items-center justify-between gap-3',
      )}
    >
      <div className="flex items-center gap-4">
        <div className="rounded-xl bg-primary/10 p-2.5 text-primary">
          <History size={28} />
        </div>
        <div>
          <h1
            className="text-2xl font-semibold tracking-tight text-foreground"
            id="session-heading"
          >
            {heading}
          </h1>
          <p className="mt-0.5 text-sm text-muted-foreground">
            {description} (
            <span className="text-foreground">{matchedSessionCount}</span>
            {totalSessionCount !== undefined ? (
              <span className="text-muted-foreground">
                {' / '}
                {totalSessionCount}
              </span>
            ) : null}
            )
          </p>
        </div>
      </div>
      <Button
        variant="ghost"
        size="icon"
        onClick={onRefresh}
        disabled={isLoading}
        aria-label={t('sessionHistory.refreshAria', 'Refresh sessions')}
        className="h-9 w-9"
      >
        <RefreshCw className={cn('h-4 w-4', isLoading && 'animate-spin')} />
      </Button>
    </div>
  );
}
