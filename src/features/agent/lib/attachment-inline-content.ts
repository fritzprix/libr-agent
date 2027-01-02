import type { MCPContent } from '@/lib/mcp';
import type { AttachmentReference } from '@/models/chat';

/**
 * #3759: Build message content parts for inline media attachments.
 *
 * Images and audio carry their base64 `data` (plus the stable `uri`);
 * videos are URI-only — the backend hydrates the workspace `file://` URI,
 * so no base64 is read or sent for video. Shared by the send paths
 * (useChatSubmit, useAgentDraftChat) so both produce identical parts.
 */
export function buildInlineContentParts(
  refs: AttachmentReference[],
): MCPContent[] {
  const parts: MCPContent[] = [];
  for (const ref of refs) {
    const inline = ref.inlineContent;
    if (!inline) {
      continue;
    }
    if (inline.type === 'video') {
      parts.push({
        type: 'video',
        uri: inline.uri,
        mimeType: inline.mimeType,
      });
      continue;
    }
    if (inline.type === 'image') {
      parts.push({
        type: 'image',
        data: inline.data,
        uri: inline.uri,
        mimeType: inline.mimeType,
      });
      continue;
    }
    parts.push({
      type: 'audio',
      data: inline.data,
      uri: inline.uri,
      mimeType: inline.mimeType,
    });
  }
  return parts;
}
