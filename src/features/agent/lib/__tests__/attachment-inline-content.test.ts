import { describe, expect, it } from 'vitest';

import type { AttachmentReference } from '@/models/chat';
import { buildInlineContentParts } from '../attachment-inline-content';

function inlineRef(
  inlineContent: NonNullable<AttachmentReference['inlineContent']>,
): AttachmentReference {
  return {
    sessionId: 'session-1',
    status: 'inline',
    filename: 'file',
    mimeType: inlineContent.mimeType,
    size: 1,
    lineCount: 0,
    preview: 'file',
    uploadedAt: new Date().toISOString(),
    inlineContent,
  };
}

// #3759: both send paths (useChatSubmit, useAgentDraftChat) share this mapper.
describe('buildInlineContentParts', () => {
  it('maps a video attachment to a URI-only video part without data', () => {
    const parts = buildInlineContentParts([
      inlineRef({
        type: 'video',
        uri: 'file:///ws/session-1/clip.mp4',
        mimeType: 'video/mp4',
      }),
    ]);
    expect(parts).toEqual([
      {
        type: 'video',
        uri: 'file:///ws/session-1/clip.mp4',
        mimeType: 'video/mp4',
      },
    ]);
    expect('data' in parts[0]).toBe(false);
  });

  it('keeps image and audio parts with their base64 data', () => {
    const parts = buildInlineContentParts([
      inlineRef({
        type: 'image',
        data: 'aW1hZ2U=',
        uri: 'file:///ws/session-1/photo.png',
        mimeType: 'image/png',
      }),
      inlineRef({
        type: 'audio',
        data: 'YXVkaW8=',
        uri: 'file:///ws/session-1/track.mp3',
        mimeType: 'audio/mpeg',
      }),
    ]);
    expect(parts).toEqual([
      {
        type: 'image',
        data: 'aW1hZ2U=',
        uri: 'file:///ws/session-1/photo.png',
        mimeType: 'image/png',
      },
      {
        type: 'audio',
        data: 'YXVkaW8=',
        uri: 'file:///ws/session-1/track.mp3',
        mimeType: 'audio/mpeg',
      },
    ]);
  });

  it('skips references without inlineContent', () => {
    const parts = buildInlineContentParts([
      {
        ...inlineRef({
          type: 'image',
          data: 'aW1hZ2U=',
          uri: 'file:///ws/photo.png',
          mimeType: 'image/png',
        }),
        inlineContent: undefined,
      },
    ]);
    expect(parts).toEqual([]);
  });
});