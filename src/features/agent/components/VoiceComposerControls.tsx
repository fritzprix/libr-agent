import {
  Button,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui';
import { Mic, Square, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn } from '@/lib/utils';

// #3890: static per-bar variation for the slim composer recording level
// indicator (no randomness, so renders stay deterministic).
const VOICE_LEVEL_BAR_VARIATION = [0.5, 0.85, 1, 0.7, 0.95] as const;

interface VoiceComposerControlsProps {
  isRecording: boolean;
  level: number;
  isMicDisabled: boolean;
  onToggleRecording: () => void;
  onCancelRecording: () => void;
}

/**
 * #3890 (FR-7) composer voice controls: the mic toggle button plus the live
 * recording level bar with its discard button. Click to record, click again
 * to finish and send, Esc or the X to discard. Recording does not block
 * typing or normal sends.
 *
 * Extracted from `AgentChatInput` to keep that file under the 1000-line
 * limit (G1.2, #3898). The recording hook (`useVoiceComposerInput`) stays
 * with the parent because it needs the chat submit path; this component is
 * purely presentational.
 */
export function VoiceComposerControls({
  isRecording,
  level,
  isMicDisabled,
  onToggleRecording,
  onCancelRecording,
}: VoiceComposerControlsProps) {
  const { t } = useTranslation();

  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={cn(
              'mb-1 shrink-0',
              isRecording && 'text-destructive hover:bg-destructive/10',
            )}
            disabled={isMicDisabled && !isRecording}
            onClick={onToggleRecording}
            aria-label={
              isRecording
                ? t('agent.voice.stopAriaLabel')
                : t('agent.voice.recordAriaLabel')
            }
            aria-pressed={isRecording}
            title={
              isRecording
                ? t('agent.voice.stopTooltip')
                : t('agent.voice.recordTooltip')
            }
            data-testid="agent-chat-input-voice-mic"
          >
            {isRecording ? (
              <Square className="h-4 w-4" />
            ) : (
              <Mic className="h-4 w-4" />
            )}
          </Button>
        </TooltipTrigger>
        <TooltipContent>
          {isRecording
            ? t('agent.voice.stopTooltip')
            : t('agent.voice.recordTooltip')}
        </TooltipContent>
      </Tooltip>
      {isRecording ? (
        <div
          className="mb-1 flex shrink-0 items-center gap-1"
          data-testid="voice-recording-indicator"
          role="status"
          aria-label={t('agent.voice.recordingStatus')}
        >
          <div className="flex h-4 items-center gap-[2px]" aria-hidden="true">
            {VOICE_LEVEL_BAR_VARIATION.map((variation, index) => (
              <span
                key={index}
                className="w-[3px] rounded-full bg-destructive"
                style={{
                  height: `${Math.max(3, Math.round(level * 16 * variation))}px`,
                }}
              />
            ))}
          </div>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="h-6 w-6 text-destructive hover:bg-destructive/10"
                onClick={onCancelRecording}
                aria-label={t('agent.voice.cancelAriaLabel')}
                title={t('agent.voice.cancelTooltip')}
                data-testid="agent-chat-input-voice-cancel"
              >
                <X className="h-3.5 w-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent>{t('agent.voice.cancelTooltip')}</TooltipContent>
          </Tooltip>
        </div>
      ) : null}
    </>
  );
}
