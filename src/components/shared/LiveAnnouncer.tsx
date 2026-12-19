/**
 * Shared screen-reader live region.
 *
 * The region is always mounted and empty at first paint, so a later text
 * change is what makes an assistive technology announce. Callers own what
 * text goes in and when (see `useChatLiveAnnouncement` for the chat stream);
 * this component only carries the sr-only element and its ARIA contract.
 */
export interface LiveAnnouncerProps {
  /** Text to announce. An empty string announces nothing. */
  message: string;
  /** `polite` waits for a pause; `assertive` interrupts (use sparingly). */
  politeness?: 'polite' | 'assertive';
  'data-testid'?: string;
}

export function LiveAnnouncer({
  message,
  politeness = 'polite',
  'data-testid': testId,
}: LiveAnnouncerProps) {
  return (
    <div
      className="sr-only"
      aria-live={politeness}
      aria-atomic="true"
      data-testid={testId}
    >
      {message}
    </div>
  );
}
