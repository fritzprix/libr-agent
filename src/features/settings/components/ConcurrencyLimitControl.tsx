import { useEffect, useRef, useState } from 'react';
import { Switch } from '@/components/ui/switch';
import { Input } from '@/components/ui';
import { useTranslation } from 'react-i18next';
import { isIntegerInRange } from '@/features/settings/components/settings-number-utils';

const DEFAULT_LIMIT = 4;
const MIN_LIMIT = 1;

export interface ConcurrencyLimitControlProps {
  /**
   * Per-provider session concurrency limit value (#3538: sessions holding a
   * slot, not HTTP requests).
   * - `undefined`: unset → unlimited (switch OFF; the default, #3496)
   * - `number >= 1`: that cap
   * - `null`: unlimited
   */
  maxConcurrentRequests: number | null | undefined;
  onChange: (value: number | null | undefined) => void;
}

/**
 * Switch + number input for the per-provider session concurrency limit: how many
 * sessions may hold a slot on one provider at the same time (#3538). A session
 * keeps its slot across its tool calls, so this is not a per-request cap.
 * OFF = unlimited (unset or `null`; the default, #3496)
 * ON  = limited — toggling on writes 4, editable ≥ 1
 */
export function ConcurrencyLimitControl({
  maxConcurrentRequests,
  onChange,
}: ConcurrencyLimitControlProps) {
  const { t } = useTranslation('common');

  const isLimited = typeof maxConcurrentRequests === 'number';
  const effectiveLimit =
    typeof maxConcurrentRequests === 'number'
      ? maxConcurrentRequests
      : DEFAULT_LIMIT;

  const [draft, setDraft] = useState(() => String(effectiveLimit));
  const isFocusedRef = useRef(false);

  useEffect(() => {
    if (!isFocusedRef.current) {
      setDraft(String(effectiveLimit));
    }
  }, [effectiveLimit]);

  const handleSwitchChange = (checked: boolean) => {
    if (checked) {
      onChange(effectiveLimit);
    } else {
      onChange(null);
    }
  };

  return (
    <div className="min-w-0 space-y-2">
      <div className="flex items-center justify-between gap-2">
        <label className="block text-muted-foreground text-sm font-medium">
          {t('settings.provider.concurrencyLimit', 'Session Concurrency Limit')}
        </label>
        <div className="flex items-center gap-2">
          {!isLimited && (
            <span className="text-xs text-muted-foreground">
              {t('settings.provider.unlimited', 'Unlimited')}
            </span>
          )}
          <Switch
            checked={isLimited}
            onCheckedChange={handleSwitchChange}
            aria-label={t(
              'settings.provider.concurrencyLimitToggle',
              'Toggle session concurrency limit',
            )}
          />
        </div>
      </div>
      {isLimited && (
        <Input
          type="number"
          min={MIN_LIMIT}
          step={1}
          value={draft}
          onFocus={() => {
            isFocusedRef.current = true;
          }}
          onChange={(event) => {
            const rawValue = event.target.value;
            setDraft(rawValue);
            if (isIntegerInRange(rawValue, { min: MIN_LIMIT })) {
              onChange(Number(rawValue));
            }
          }}
          onBlur={() => {
            const parsed = Number(draft);
            const committed =
              Number.isFinite(parsed) && parsed >= MIN_LIMIT
                ? Math.round(parsed)
                : effectiveLimit;
            isFocusedRef.current = false;
            setDraft(String(committed));
            onChange(committed);
          }}
          className="bg-background border text-foreground w-full max-w-[8rem]"
          aria-label={t(
            'settings.provider.concurrencyLimitValue',
            'Max concurrent sessions',
          )}
        />
      )}
      <p className="text-xs text-muted-foreground">
        {t(
          'settings.provider.concurrencyLimitDescription',
          'How many sessions this provider may serve at the same time. A session keeps its place between its tool calls. Off means no limit.',
        )}
      </p>
    </div>
  );
}
