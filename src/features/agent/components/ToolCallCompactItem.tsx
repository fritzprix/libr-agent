import React, { useState, memo, useMemo, useRef } from 'react';
import type { Message, ToolCall } from '@/models/chat';
import {
  ChevronDown,
  CheckCircle,
  XCircle,
  Loader2,
  Pencil,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn } from '@/lib/utils';
import {
  hasToolCallError,
  parseToolName,
  formatExecutionTime,
  parseToolArguments,
  formatToolArgumentsSummary,
  getToolErrorText,
  splitToolErrorText,
} from '@/lib/tool-call-utils';
import { AgentToolCallDetails } from './AgentToolCallDetails';
import { VoiceConverseToolCard } from './VoiceConverseToolCard';
import { useSettings } from '@/hooks/use-settings';
import { resolveToolResultUiOverride } from './tool-structured/presentation';

export interface ToolCallCompactItemProps {
  toolCall: ToolCall;
  toolResult?: Message;
  isLast?: boolean;
  isStreaming?: boolean;
}

export interface ToolStatusIconProps {
  hasResult: boolean;
  hasError: boolean;
  isStreaming?: boolean;
}

/**
 * Status icon showing loading/calling/error/success state
 */
export const ToolStatusIcon: React.FC<ToolStatusIconProps> = ({
  hasResult,
  hasError,
  isStreaming = false,
}) => {
  const { t } = useTranslation('common');

  if (!hasResult) {
    if (isStreaming) {
      return (
        <Pencil
          className="w-3.5 h-3.5 text-primary animate-pulse flex-shrink-0"
          data-testid="tool-status-calling"
          aria-label={t('agent.toolCalling', 'Tool calling...')}
        />
      );
    }
    return (
      <Loader2
        className="w-3.5 h-3.5 text-primary animate-spin flex-shrink-0"
        data-testid="tool-status-executing"
        aria-label={t('agent.toolExecuting', 'Executing tool...')}
      />
    );
  }

  if (hasError) {
    return (
      <XCircle
        className="w-3.5 h-3.5 text-destructive flex-shrink-0"
        role="img"
        aria-label={t('agent.toolFailed', 'Tool failed')}
      />
    );
  }

  return (
    <CheckCircle
      className="w-3.5 h-3.5 text-success flex-shrink-0"
      role="img"
      aria-label={t('agent.toolSucceeded', 'Tool succeeded')}
    />
  );
};

interface CompactHeaderRowProps {
  toolResult?: Message;
  hasError: boolean;
  displayToolName: string;
  paramSummary: string;
  executionTime?: number;
  showChevron?: boolean;
  isExpanded?: boolean;
  isStreaming?: boolean;
}

const CompactHeaderRow: React.FC<CompactHeaderRowProps> = ({
  toolResult,
  hasError,
  displayToolName,
  paramSummary,
  executionTime,
  showChevron = false,
  isExpanded = false,
  isStreaming = false,
}) => (
  <div className="flex items-center gap-2">
    <ToolStatusIcon
      hasResult={!!toolResult}
      hasError={hasError}
      isStreaming={isStreaming}
    />
    <span className="flex-shrink-0 font-medium">{displayToolName}</span>
    {paramSummary ? (
      <span className="flex-1 text-xs text-muted-foreground truncate font-mono opacity-70 min-w-0">
        {paramSummary}
      </span>
    ) : (
      <span className="flex-1" />
    )}
    {executionTime !== undefined ? (
      <span className="text-xs text-muted-foreground flex-shrink-0">
        {formatExecutionTime(executionTime)}
      </span>
    ) : null}
    {showChevron ? (
      <ChevronDown
        className={cn(
          'w-3.5 h-3.5 transition-transform flex-shrink-0 text-muted-foreground',
          isExpanded && 'rotate-180',
        )}
      />
    ) : null}
  </div>
);

/**
 * Compact tool call item - no individual border, tight spacing.
 *
 * Renders differently based on the `toolDetailLevel` display setting:
 * - 'simple': tool name + status icon; success rows show a one-line params
 *             summary, failed rows a one-line error summary and expand so
 *             users can read it. Full params stay in the developer mode or
 *             the expanded details layer.
 * - 'developer': full detail view with params summary, execution time,
 *               error details, and expand/collapse.
 *
 * Results with a UI override (MCP UI resource or structured tool UI) always
 * show details and skip collapse — see {@link resolveToolResultUiOverride}.
 */
const ToolCallCompactItemImpl: React.FC<ToolCallCompactItemProps> = ({
  toolCall,
  toolResult,
  isStreaming = false,
}) => {
  const { t } = useTranslation('common');
  const {
    value: { display },
  } = useSettings();
  const isSimpleMode = (display?.toolDetailLevel ?? 'simple') === 'simple';
  const detailMode = isSimpleMode ? 'simple' : 'developer';

  const [isExpanded, setIsExpanded] = useState(false);
  const prevHasErrorRef = useRef(false);

  const toolName = useMemo(
    () => parseToolName(toolCall.function.name),
    [toolCall.function.name],
  );
  const displayToolName = toolName || t('agent.toolDetails.preparingTool');

  const parsedArgs = useMemo(
    () => parseToolArguments(toolCall.function.arguments),
    [toolCall.function.arguments],
  );

  const paramSummary = useMemo(
    () => formatToolArgumentsSummary(parsedArgs),
    [parsedArgs],
  );

  const hasError = hasToolCallError(toolResult);
  // One-line failure summary for simple mode: keeps a failed call
  // discoverable while the row stays collapsed (#3566).
  const errorText = hasError ? getToolErrorText(toolResult) : '';
  const { summary: errorSummary } = splitToolErrorText(errorText);
  const uiOverride = resolveToolResultUiOverride(
    toolCall.function.name,
    toolResult,
    detailMode,
  );
  const forceVisible = uiOverride?.alwaysVisible === true;

  const executionTime = toolResult?.metadata?.executionTime;
  const detailsId = `tool-call-details-${toolCall.id}`;

  // #3890: `media__voiceConverse` renders a live voice panel as the card
  // body (speech, phase, waveform, countdown, controls). Failed calls keep
  // the generic error UI.
  const voicePanel =
    toolCall.function.name === 'media__voiceConverse' && !hasError ? (
      <VoiceConverseToolCard toolCall={toolCall} toolResult={toolResult} />
    ) : null;

  // Auto-expand on error transition (non-forced results only).
  // Forced-visible results already mount details without expand state.
  // In simple mode, keep collapsed by default; auto-expand in developer mode only.
  if (!forceVisible && hasError !== prevHasErrorRef.current) {
    const errorBecameVisible = !prevHasErrorRef.current && hasError;
    prevHasErrorRef.current = hasError;
    if (errorBecameVisible && !isSimpleMode) {
      setIsExpanded(true);
    }
  } else if (hasError !== prevHasErrorRef.current) {
    prevHasErrorRef.current = hasError;
  }

  const details = toolResult ? (
    <div id={detailsId} className="mt-2 pt-2 border-t border-muted/50 min-w-0">
      <AgentToolCallDetails
        toolCall={toolCall}
        toolResult={toolResult}
        hasError={hasError}
        isLoading={false}
        showDetails={true}
        parsedArgs={parsedArgs}
        hideParameters={uiOverride?.hideParameters ?? false}
      />
    </div>
  ) : null;

  // ── Simple Mode ─────────────────────────────────────────────────────────
  if (isSimpleMode) {
    // Failures stay inspectable; successful calls stay collapsed unless forced.
    if (!forceVisible && hasError) {
      return (
        <div
          // Stable hook for the UI snapshot runner (#3428 G1.1): a failed
          // tool call inside a turn renders here, collapsed by default.
          data-testid="tool-call-error"
          className={cn(
            'rounded px-3 py-2 text-sm transition-colors',
            'bg-muted/50 hover:bg-muted',
          )}
          style={{ overflowAnchor: 'none' }}
        >
          <button
            type="button"
            className="w-full text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none rounded-md"
            aria-expanded={isExpanded}
            aria-controls={detailsId}
            aria-label={t(
              'agent.toolDetails.toggleAriaLabel',
              'Toggle {{toolName}} details',
              { toolName: displayToolName },
            )}
            onClick={() => setIsExpanded((prev) => !prev)}
          >
            <CompactHeaderRow
              toolResult={toolResult}
              hasError={hasError}
              displayToolName={displayToolName}
              paramSummary=""
              showChevron
              isExpanded={isExpanded}
              isStreaming={isStreaming}
            />
          </button>
          {isExpanded ? (
            details
          ) : errorSummary ? (
            // Collapsed failed row: one-line truncated error summary so the
            // failure is visible without expanding (#3566).
            <p
              className="truncate text-xs text-destructive"
              data-testid="tool-error-summary"
              title={errorText}
            >
              {errorSummary}
            </p>
          ) : null}
        </div>
      );
    }

    return (
      <div
        className="rounded px-3 py-2 text-sm bg-background"
        style={{ overflowAnchor: 'none' }}
      >
        <CompactHeaderRow
          toolResult={toolResult}
          hasError={hasError}
          displayToolName={displayToolName}
          paramSummary={paramSummary}
          isStreaming={isStreaming}
        />
        {voicePanel}
        {forceVisible ? details : null}
      </div>
    );
  }

  // ── Developer Mode — forced visible (static header, no collapse) ────────
  if (forceVisible) {
    return (
      <div
        data-testid={hasError ? 'tool-call-error' : undefined}
        className={cn(
          'rounded px-3 py-2 text-sm transition-colors',
          hasError
            ? 'bg-muted/50 hover:bg-muted'
            : 'bg-background hover:bg-muted/50',
        )}
        style={{ overflowAnchor: 'none' }}
      >
        <CompactHeaderRow
          toolResult={toolResult}
          hasError={hasError}
          displayToolName={displayToolName}
          paramSummary={paramSummary}
          executionTime={
            typeof executionTime === 'number' ? executionTime : undefined
          }
          isStreaming={isStreaming}
        />
        {voicePanel}
        {details}
      </div>
    );
  }

  // ── Developer Mode — default expand/collapse ────────────────────────────
  return (
    <div
      data-testid={hasError ? 'tool-call-error' : undefined}
      className={cn(
        'rounded px-3 py-2 text-sm transition-colors',
        hasError
          ? 'bg-muted/50 hover:bg-muted'
          : 'bg-background hover:bg-muted/50',
      )}
      style={{ overflowAnchor: 'none' }}
    >
      <button
        type="button"
        className="w-full text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none rounded-md"
        aria-expanded={isExpanded}
        aria-controls={detailsId}
        aria-label={t(
          'agent.toolDetails.toggleAriaLabel',
          'Toggle {{toolName}} details',
          { toolName: displayToolName },
        )}
        onClick={() => setIsExpanded((prev) => !prev)}
      >
        <CompactHeaderRow
          toolResult={toolResult}
          hasError={hasError}
          displayToolName={displayToolName}
          paramSummary={paramSummary}
          executionTime={
            typeof executionTime === 'number' ? executionTime : undefined
          }
          showChevron
          isExpanded={isExpanded}
          isStreaming={isStreaming}
        />
      </button>

      {voicePanel}

      {isExpanded ? (
        <div
          id={detailsId}
          className="mt-3 pt-3 border-t border-muted/50 min-w-0"
        >
          <AgentToolCallDetails
            toolCall={toolCall}
            toolResult={toolResult}
            hasError={hasError}
            isLoading={!toolResult}
            showDetails={true}
            parsedArgs={parsedArgs}
          />
        </div>
      ) : null}
    </div>
  );
};

function arePropsEqual(
  prev: ToolCallCompactItemProps,
  next: ToolCallCompactItemProps,
) {
  if (prev.isLast !== next.isLast) return false;
  if (prev.isStreaming !== next.isStreaming) return false;
  if (prev.toolResult !== next.toolResult) return false;
  if (prev.toolCall.id !== next.toolCall.id) return false;
  if (prev.toolCall.function.name !== next.toolCall.function.name) return false;
  if (prev.toolCall.function.arguments !== next.toolCall.function.arguments)
    return false;

  return true;
}

export { arePropsEqual };
export const ToolCallCompactItem = memo(ToolCallCompactItemImpl, arePropsEqual);
