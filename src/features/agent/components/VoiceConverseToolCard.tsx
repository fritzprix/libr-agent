import { memo, useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { UnlistenFn } from '@tauri-apps/api/event';
import { Loader2 } from 'lucide-react';
import { Button } from '@/components/ui';
import { useOptionalAgentSessionState } from '@/context/AgentSessionContext';
import { getLogger } from '@/lib/logger';
import type { Message, ToolCall } from '@/models/chat';
import { hasToolCallError, parseToolArguments } from '@/lib/tool-call-utils';
import {
  cancelVoiceConverse,
  finishVoiceListening,
  onVoiceConverseState,
  onVoiceLevel,
  type VoiceConverseStateEvent,
} from '@/lib/backend/voice';

const logger = getLogger('VoiceConverseToolCard');

/** Number of waveform bars kept for the live level display. */
const WAVEFORM_BAR_COUNT = 12;

/** Static per-bar variation so the waveform looks organic without randomness. */
const WAVEFORM_VARIATION = [
  0.45, 0.8, 1, 0.65, 0.9, 0.55, 1, 0.7, 0.95, 0.6, 0.85, 0.75,
];

interface VoiceConverseToolCardProps {
  toolCall: ToolCall;
  toolResult?: Message;
}

/**
 * Parses the `media__voiceConverse` result text:
 * `you: … / user: … / status: ok|timeout|cancelled`.
 */
function parseConverseResultText(text: string): {
  transcript: string | null;
  status: 'ok' | 'timeout' | 'cancelled' | null;
} {
  const userMatch = /^user:[ \t]*(.*)$/m.exec(text);
  const statusMatch = /^status:[ \t]*(ok|timeout|cancelled)[ \t]*$/m.exec(text);
  return {
    transcript: userMatch ? userMatch[1].trim() : null,
    status: statusMatch
      ? (statusMatch[1] as 'ok' | 'timeout' | 'cancelled')
      : null,
  };
}

/**
 * Live body of a `media__voiceConverse` tool call card (#3890): the agent's
 * speech, the current phase, a waveform fed by `voice:level`, the listening
 * countdown, and the Done speaking / Cancel controls while running. Once the
 * tool result arrives it shows the recognized transcript and status instead.
 *
 * Rendered inside the generic tool-call chrome (ToolCallCompactItem); the
 * state stream is `voice:converse-state`, filtered by this session's id.
 */
const VoiceConverseToolCard = memo(function VoiceConverseToolCard({
  toolCall,
  toolResult,
}: VoiceConverseToolCardProps) {
  const { t } = useTranslation('common');
  const session = useOptionalAgentSessionState();
  const sessionId = session?.session?.id ?? null;

  const [converseState, setConverseState] =
    useState<VoiceConverseStateEvent | null>(null);
  const [levels, setLevels] = useState<number[]>([]);
  const [isActing, setIsActing] = useState(false);

  const isRunning = !toolResult;

  // Agent speech: the tool argument until the state stream says otherwise.
  const speech = useMemo(() => {
    if (converseState?.speech) {
      return converseState.speech;
    }
    const parsed = parseToolArguments(toolCall.function.arguments);
    const fromArgs = parsed.speech;
    return typeof fromArgs === 'string' && fromArgs.trim() ? fromArgs : null;
  }, [converseState?.speech, toolCall.function.arguments]);

  // Live state stream while the call is running.
  useEffect(() => {
    if (!isRunning || !sessionId) {
      return;
    }
    let active = true;
    let unlistens: UnlistenFn[] = [];
    Promise.all([
      onVoiceConverseState((payload) => {
        if (active && payload.sessionId === sessionId) {
          setConverseState(payload);
        }
      }),
      onVoiceLevel((payload) => {
        if (
          !active ||
          payload.target !== 'converse' ||
          (payload.sessionId !== undefined && payload.sessionId !== sessionId)
        ) {
          return;
        }
        setLevels((prev) => [
          ...prev.slice(-(WAVEFORM_BAR_COUNT - 1)),
          payload.level,
        ]);
      }),
    ])
      .then((fns) => {
        if (active) {
          unlistens = fns;
        } else {
          fns.forEach((fn) => fn());
        }
      })
      .catch((error) =>
        logger.warn('Failed to subscribe to voice conversation events', error),
      );
    return () => {
      active = false;
      unlistens.forEach((fn) => fn());
    };
  }, [isRunning, sessionId]);

  const handleFinishListening = async () => {
    setIsActing(true);
    try {
      await finishVoiceListening();
    } catch (error) {
      logger.warn('Failed to finish voice listening', error);
    } finally {
      setIsActing(false);
    }
  };

  const handleCancel = async () => {
    setIsActing(true);
    try {
      await cancelVoiceConverse();
    } catch (error) {
      logger.warn('Failed to cancel voice conversation', error);
    } finally {
      setIsActing(false);
    }
  };

  // Error results are handled by the generic tool-call error UI.
  if (toolResult && hasToolCallError(toolResult)) {
    return null;
  }

  if (isRunning) {
    const phase = converseState?.phase;
    const phaseLabel =
      phase === 'speaking'
        ? t('agent.voice.converse.speaking', 'Speaking')
        : phase === 'listening'
          ? t('agent.voice.converse.listening', 'Listening')
          : phase === 'transcribing'
            ? t('agent.voice.converse.transcribing', 'Transcribing')
            : null;
    const remainingSeconds =
      phase === 'listening' ? converseState?.remainingSeconds : null;
    const showWaveform = phase === 'listening' || phase === undefined;

    return (
      <div
        className="mt-2 rounded-lg border border-primary/30 bg-primary/5 px-3 py-2"
        data-testid="voice-converse-card"
        data-phase={phase ?? 'starting'}
      >
        {speech ? (
          <div
            className="mb-2 rounded-md border border-border/60 bg-background px-3 py-2"
            data-testid="voice-converse-speech"
          >
            <p className="text-xs font-medium text-muted-foreground">
              {t('agent.voice.converse.agentSpeech', 'Agent says')}
            </p>
            <p className="mt-0.5 text-sm text-foreground">{speech}</p>
          </div>
        ) : null}

        <div className="flex items-center justify-between gap-3">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className="h-2.5 w-2.5 shrink-0 animate-pulse rounded-full bg-destructive"
              aria-hidden="true"
              data-testid="voice-converse-pulse"
            />
            {phaseLabel ? (
              <span
                className="truncate text-sm font-medium text-foreground"
                data-testid="voice-converse-phase"
              >
                {phaseLabel}
              </span>
            ) : null}
            {remainingSeconds != null ? (
              <span
                className="shrink-0 text-xs text-muted-foreground"
                data-testid="voice-converse-countdown"
              >
                {t('agent.voice.converse.remaining', '{{seconds}}s left', {
                  seconds: remainingSeconds,
                })}
              </span>
            ) : null}
          </div>
          {showWaveform ? (
            <div
              className="flex h-5 shrink-0 items-center gap-[3px]"
              aria-hidden="true"
              data-testid="voice-converse-waveform"
            >
              {WAVEFORM_VARIATION.map((variation, index) => {
                const level = levels[index] ?? 0;
                const heightPx = Math.max(
                  3,
                  Math.round(level * 20 * variation),
                );
                return (
                  <span
                    key={index}
                    className="w-1 rounded-sm bg-primary"
                    style={{ height: `${heightPx}px` }}
                  />
                );
              })}
            </div>
          ) : null}
        </div>

        <div className="mt-2 flex justify-end gap-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 text-xs"
            disabled={isActing}
            onClick={() => void handleCancel()}
            data-testid="voice-converse-cancel"
          >
            {t('agent.voice.converse.cancel', 'Cancel')}
          </Button>
          <Button
            type="button"
            size="sm"
            className="h-7 text-xs"
            disabled={isActing}
            onClick={() => void handleFinishListening()}
            data-testid="voice-converse-done"
          >
            {isActing ? (
              <Loader2
                className="mr-1 h-3 w-3 animate-spin"
                aria-hidden="true"
              />
            ) : null}
            {t('agent.voice.converse.doneSpeaking', 'Done speaking')}
          </Button>
        </div>
      </div>
    );
  }

  // Completed: show the recognized transcript and status from the result.
  const resultText = (toolResult?.content ?? [])
    .flatMap((part) => (part.type === 'text' ? [part.text] : []))
    .join('');
  const { transcript, status } = parseConverseResultText(resultText);
  const statusLabel =
    status === 'ok'
      ? t('agent.voice.converse.statusOk', 'Completed')
      : status === 'timeout'
        ? t('agent.voice.converse.statusTimeout', 'Timed out')
        : status === 'cancelled'
          ? t('agent.voice.converse.statusCancelled', 'Cancelled')
          : null;

  return (
    <div
      className="mt-2 rounded-lg border border-border/60 bg-muted/30 px-3 py-2"
      data-testid="voice-converse-card"
      data-phase={status ?? 'done'}
    >
      {transcript ? (
        <div data-testid="voice-converse-transcript">
          <p className="text-xs font-medium text-muted-foreground">
            {t('agent.voice.converse.transcriptLabel', 'You said')}
          </p>
          <p className="mt-0.5 text-sm text-foreground">{transcript}</p>
        </div>
      ) : status === 'ok' || status === 'timeout' ? (
        <p
          className="text-sm text-muted-foreground"
          data-testid="voice-converse-no-speech"
        >
          {t('agent.voice.converse.noSpeech', 'No speech was recognized.')}
        </p>
      ) : null}
      {statusLabel ? (
        <p
          className="mt-1 text-xs text-muted-foreground"
          data-testid="voice-converse-status"
        >
          {t('agent.voice.converse.statusLabel', 'Result')}: {statusLabel}
        </p>
      ) : null}
    </div>
  );
});

export { VoiceConverseToolCard, parseConverseResultText };
