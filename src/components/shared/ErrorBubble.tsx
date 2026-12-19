import React, { memo, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { Message } from '@/models/chat';
import { BaseBubble } from '@/components/ui/BaseBubble';
import { Button } from '@/components/ui/button';
import {
  AlertTriangle,
  Wifi,
  Wrench,
  FileX,
  RefreshCw,
  Loader2,
  Key,
  Clock,
  Settings,
  Copy,
  Check,
  ArrowLeftRight,
} from 'lucide-react';
import { getLogger } from '@/lib/logger';
import { useClipboard } from '@/hooks/useClipboard';
import { toast } from 'sonner';
import { ReasoningStopGuide, isReasoningStopCode } from './ReasoningStopGuide';
import {
  ERROR_GUIDE_FALLBACKS,
  getErrorGuide,
  type ErrorGuideTone,
} from './errorGuide';

const logger = getLogger('ErrorBubble');

interface ErrorBubbleProps {
  // New: allow passing only the error object (transient UI error state).
  error?: Message['error'] | null;
  onRetry?: () => Promise<void>;
  /** Opens the model picker so the user can switch to another model (#3397). */
  onChangeModel?: () => void;
  /**
   * True when the model changed while this error was showing (#3397):
   * Retry is offered again even when the error itself is not recoverable.
   */
  retryAfterModelChange?: boolean;
}

export const ErrorBubble: React.FC<ErrorBubbleProps> = memo(
  ({ error, onRetry, onChangeModel, retryAfterModelChange }) => {
    const { t } = useTranslation('common');
    const navigate = useNavigate();
    const [retrying, setRetrying] = useState(false);
    const lastLoggedErrorKeyRef = useRef<string | null>(null);

    useEffect(() => {
      if (!error) {
        lastLoggedErrorKeyRef.current = null;
        return;
      }

      const errorKey =
        error.details?.timestamp ??
        `${error.type}:${error.displayMessage}:${error.recoverable}`;

      if (lastLoggedErrorKeyRef.current === errorKey) {
        return;
      }

      lastLoggedErrorKeyRef.current = errorKey;
      logger.info('Rendering error bubble', { error });
    }, [error]);

    const getErrorIcon = (errorType: string, tone: ErrorGuideTone) => {
      const iconColor = tone === 'red' ? 'text-destructive' : 'text-warning';
      switch (errorType) {
        case 'NETWORK_ERROR':
          return <Wifi size={16} className={iconColor} />;
        case 'MALFORMED_FUNCTION_CALL':
          return <Wrench size={16} className={iconColor} />;
        case 'JSON_PARSING_ERROR':
          return <FileX size={16} className={iconColor} />;
        case 'AUTHENTICATION_ERROR':
          return <Key size={16} className={iconColor} />;
        case 'RATE_LIMIT_ERROR':
          return <Clock size={16} className={iconColor} />;
        default:
          return <AlertTriangle size={16} className={iconColor} />;
      }
    };

    const errorType = error?.type || 'UNKNOWN_ERROR';
    const errorCode =
      typeof error?.details?.errorCode === 'string'
        ? error.details.errorCode
        : undefined;
    const isInvalidContextState = errorCode === 'INVALID_CONTEXT_STATE';
    const reasoningStopCode = isReasoningStopCode(errorCode)
      ? errorCode
      : undefined;
    const displayMessage = isInvalidContextState
      ? t(
          'errorBubble.invalidContextState',
          'This session needs a larger context limit. Open Settings, raise Max Input Context, then try again.',
        )
      : error?.displayMessage || '';
    const guide = getErrorGuide(error);
    const guideFallback = ERROR_GUIDE_FALLBACKS[guide.key];
    const guideTitle = t(
      `errorBubble.guide.${guide.key}.title`,
      guideFallback.title,
    );
    const guideBody = t(
      `errorBubble.guide.${guide.key}.body`,
      guideFallback.body,
    );

    // #3397: Retry is shown only when the guide offers it for this error, or
    // when the model changed while this error was showing.
    const showRetry =
      guide.actions.includes('retry') || retryAfterModelChange === true;

    const handleRetry = async () => {
      if (!onRetry || !showRetry) return;

      setRetrying(true);
      try {
        await onRetry();
      } catch {
        // #3397: surface the failure instead of silently freezing the spinner.
        logger.error('ErrorBubble: retry failed');
        toast.error(t('agent.statusBar.retryError'));
      } finally {
        setRetrying(false);
      }
    };

    // Raw technical values live only in the collapsed Details section (#3395).
    const httpStatusValue = error?.details?.context?.httpStatus;
    const httpStatus =
      typeof httpStatusValue === 'number' || typeof httpStatusValue === 'string'
        ? String(httpStatusValue)
        : undefined;
    const detailsLines = [
      displayMessage,
      errorCode ? `Code: ${errorCode}` : '',
      httpStatus ? `Status: ${httpStatus}` : '',
    ].filter((line) => line.length > 0);
    const detailsText = detailsLines.join('\n');
    const showDetails =
      !reasoningStopCode && !isInvalidContextState && detailsLines.length > 0;

    const { copyToClipboard } = useClipboard();
    const [copiedDetails, setCopiedDetails] = useState(false);
    const handleCopyDetails = async () => {
      try {
        await copyToClipboard(detailsText);
        setCopiedDetails(true);
        setTimeout(() => setCopiedDetails(false), 2000);
      } catch (err) {
        logger.error('Failed to copy error details: ', err);
      }
    };

    return (
      <BaseBubble
        title={guideTitle}
        defaultExpanded={true}
        testId="error-bubble"
        icon={getErrorIcon(errorType, guide.tone)}
        className={
          guide.tone === 'red'
            ? 'border-destructive/30 border-l-4 border-l-destructive bg-destructive/5'
            : 'border-warning/30 border-l-4 border-l-warning bg-warning/5'
        }
      >
        <div className="space-y-3">
          {reasoningStopCode ? (
            <ReasoningStopGuide
              code={reasoningStopCode}
              details={error?.details?.originalError}
            />
          ) : isInvalidContextState ? (
            <p className="text-muted-foreground break-words whitespace-pre-wrap">
              {displayMessage}
            </p>
          ) : (
            <p className="text-muted-foreground break-words whitespace-pre-wrap">
              {guideBody}
            </p>
          )}

          {showDetails ? (
            <details className="mt-1.5">
              <summary className="cursor-pointer select-none text-xs opacity-70 hover:opacity-100">
                {t('errorBubble.details', 'Details')}
              </summary>
              <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded bg-background/40 p-2 text-xs">
                {detailsText}
              </pre>
              <Button
                onClick={handleCopyDetails}
                variant="outline"
                size="sm"
                className="mt-1.5 flex items-center gap-2"
              >
                {copiedDetails ? (
                  <Check className="w-4 h-4" />
                ) : (
                  <Copy className="w-4 h-4" />
                )}
                {t('errorBubble.copyDetails', 'Copy details')}
              </Button>
            </details>
          ) : null}

          {/* Legacy key-less path: only AUTHENTICATION_ERROR without an
              errorClass reaches this button. The backend never sends an
              AUTHENTICATION_ERROR with a transient/serverFault class (#3397
              S1.1); if it ever did, the guide would resolve to network or
              serverFault and this bubble would offer no Settings button. */}
          {errorType === 'AUTHENTICATION_ERROR' && !error?.errorClass && (
            <Button
              onClick={() => navigate('/settings?tab=ai-models')}
              variant="outline"
              size="sm"
              className="flex items-center gap-2"
            >
              <Settings className="w-4 h-4" />
              {t('errorBubble.goToSettings', 'Configure API Key in Settings')}
            </Button>
          )}

          {isInvalidContextState ? (
            <Button
              onClick={() => navigate('/settings?tab=chat-interface')}
              variant="outline"
              size="sm"
              className="flex items-center gap-2"
            >
              <Settings className="w-4 h-4" />
              {t('errorBubble.openContextSettings', 'Open Context Settings')}
            </Button>
          ) : null}

          {showRetry && (
            <Button
              onClick={handleRetry}
              disabled={retrying}
              variant="outline"
              size="sm"
              className="flex items-center gap-2"
            >
              {retrying ? (
                <>
                  <Loader2 className="w-4 h-4 animate-spin" />
                  {t('errorBubble.retrying', 'Retrying...')}
                </>
              ) : (
                <>
                  <RefreshCw className="w-4 h-4" />
                  {t('errorBubble.tryAgain', 'Try Again')}
                </>
              )}
            </Button>
          )}

          {onChangeModel && guide.actions.includes('changeModel') && (
            <Button
              onClick={onChangeModel}
              variant="outline"
              size="sm"
              className="flex items-center gap-2"
            >
              <ArrowLeftRight className="w-4 h-4" />
              {t('errorBubble.changeModel', 'Change model')}
            </Button>
          )}

          {guide.actions.includes('openSettings') && (
            <Button
              onClick={() => navigate('/settings?tab=ai-models')}
              variant="outline"
              size="sm"
              className="flex items-center gap-2"
            >
              <Settings className="w-4 h-4" />
              {t('errorBubble.openSettings', 'Open settings')}
            </Button>
          )}
        </div>
      </BaseBubble>
    );
  },
);

ErrorBubble.displayName = 'ErrorBubble';
