import { describe, expect, it } from 'vitest';

import {
  AGENT_ATTACHMENT_PICKER_ACCEPT,
  isAttachmentAcceptablePath,
} from '../attachment-picker';

// #3564: drop validation and the picker must agree on what is accepted.
describe('isAttachmentAcceptablePath', () => {
  it('accepts every extension on the picker accept list', () => {
    const extensions = AGENT_ATTACHMENT_PICKER_ACCEPT.split(',')
      .filter((token) => token.startsWith('.'))
      .map((token) => token.trim());
    expect(extensions.length).toBeGreaterThan(0);
    for (const extension of extensions) {
      expect(isAttachmentAcceptablePath(`/home/user/file${extension}`)).toBe(
        true,
      );
      expect(isAttachmentAcceptablePath(`C:\\Users\\me\\file${extension}`)).toBe(
        true,
      );
    }
  });

  it('accepts image, audio, and video files through the MIME wildcards', () => {
    expect(isAttachmentAcceptablePath('/tmp/photo.png')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/PHOTO.JPG')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/song.mp3')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/song.flac')).toBe(true);
    // #3759: video files pass the extension list and the MIME wildcard.
    expect(isAttachmentAcceptablePath('/tmp/clip.mp4')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/clip.mov')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/clip.m4v')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/clip.mkv')).toBe(true);
    expect(isAttachmentAcceptablePath('/tmp/CLIP.MP4')).toBe(true);
  });

  it('includes the video MIME wildcard in the picker accept list', () => {
    expect(AGENT_ATTACHMENT_PICKER_ACCEPT).toContain('video/*');
  });

  it('rejects unsupported types and extension-less paths', () => {
    expect(isAttachmentAcceptablePath('/tmp/archive.zip')).toBe(false);
    expect(isAttachmentAcceptablePath('/tmp/noextension')).toBe(false);
    expect(isAttachmentAcceptablePath('C:\\Users\\me\\setup.exe')).toBe(false);
  });
});