import type { MessageLayoutStyle } from '@/lib/services/settings-service';

/** Readable column width for document-mode chat turns (matches draft composer rail). */
export const DOCUMENT_CONTENT_RAIL_CLASS = 'mx-auto w-full max-w-5xl';

/**
 * Document-mode footer reveal rule (#3463): on fine-pointer (hover) devices
 * the footer — actions and timestamp together — stays hidden until hover or
 * keyboard focus; touch / coarse pointers keep it always visible. Shared by
 * the completed footer and the streaming timestamp so there is one decider.
 */
export const DOCUMENT_FOOTER_REVEAL_CLASS = [
  'transition-opacity',
  '[@media(hover:hover)_and_(pointer:fine)]:opacity-0',
  '[@media(hover:hover)_and_(pointer:fine)]:group-hover/message:opacity-100',
  '[@media(hover:hover)_and_(pointer:fine)]:focus-within:opacity-100',
].join(' ');

export function isDocumentMessageLayout(
  layout: MessageLayoutStyle | undefined,
): boolean {
  return layout === 'document';
}
