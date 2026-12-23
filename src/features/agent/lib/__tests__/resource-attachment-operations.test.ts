import { beforeEach, describe, expect, it, vi } from 'vitest';

// The module under test resolves its logger at import time, so mock the
// dependencies before importing it.
vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    debug: vi.fn(),
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));
vi.mock('@/lib/workspace-sync-service', () => ({
  syncFileToWorkspace: vi.fn(),
}));
vi.mock('@/lib/backend/workspace', () => ({
  getWorkspaceDir: vi.fn(),
}));
vi.mock('@/lib/file-url', () => ({
  workspacePathToFileUrl: vi.fn(),
}));
vi.mock('@/features/agent/api/agent-backend', () => ({
  saveAgentFile: vi.fn(),
}));

import { getWorkspaceDir } from '@/lib/backend/workspace';
import { workspacePathToFileUrl } from '@/lib/file-url';
import { syncFileToWorkspace } from '@/lib/workspace-sync-service';
import { addAgentAttachment } from '../resource-attachment-operations';

const mockedSyncFileToWorkspace = vi.mocked(syncFileToWorkspace);
const mockedGetWorkspaceDir = vi.mocked(getWorkspaceDir);
const mockedWorkspacePathToFileUrl = vi.mocked(workspacePathToFileUrl);

const WORKSPACE_FILE_URL =
  'file:///home/user/ws/session-1/attachments/clip.mp4';

function stubObjectUrls(): {
  createObjectURL: ReturnType<typeof vi.fn>;
  revokeObjectURL: ReturnType<typeof vi.fn>;
} {
  const createObjectURL = vi.fn(() => 'blob:mock-attachment-url');
  const revokeObjectURL = vi.fn();
  // jsdom does not implement object URLs; the blob fallback needs them.
  Object.defineProperty(URL, 'createObjectURL', {
    value: createObjectURL,
    configurable: true,
    writable: true,
  });
  Object.defineProperty(URL, 'revokeObjectURL', {
    value: revokeObjectURL,
    configurable: true,
    writable: true,
  });
  return { createObjectURL, revokeObjectURL };
}

function videoFile(): File {
  return new File([new Uint8Array([0, 0, 0, 24])], 'clip.mp4', {
    type: 'video/mp4',
  });
}

// jsdom 26 does not implement Blob.prototype.arrayBuffer, which the inline
// base64 path reads File bytes through. Polyfill per-instance for tests;
// the real Tauri webview provides it natively.
function fileWithBytes(bytes: Uint8Array, name: string, type: string): File {
  const file = new File([bytes], name, { type });
  if (typeof file.arrayBuffer !== 'function') {
    Object.defineProperty(file, 'arrayBuffer', {
      value: async (): Promise<ArrayBuffer> =>
        bytes.buffer.slice(
          bytes.byteOffset,
          bytes.byteOffset + bytes.byteLength,
        ) as ArrayBuffer,
      configurable: true,
    });
  }
  return file;
}

// #3759: videos attach as URI-only inline parts — the backend hydrates the
// workspace file:// URI, so no base64 is read or stored.
describe('addAgentAttachment video handling', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedSyncFileToWorkspace.mockResolvedValue('attachments/clip.mp4');
    mockedGetWorkspaceDir.mockResolvedValue('/home/user/ws/session-1');
    mockedWorkspacePathToFileUrl.mockReturnValue(WORKSPACE_FILE_URL);
  });

  it('stores a video inline with its file:// URI and no base64 data', async () => {
    const result = await addAgentAttachment({
      sessionId: 'session-1',
      url: '',
      mimeType: 'video/mp4',
      filename: 'clip.mp4',
      file: videoFile(),
    });

    expect(result.status).toBe('inline');
    expect(result.inlineContent).toBeDefined();
    expect(result.inlineContent!.type).toBe('video');
    expect(result.inlineContent!.uri).toBe(WORKSPACE_FILE_URL);
    expect(result.inlineContent!.mimeType).toBe('video/mp4');
    expect(result.inlineContent!.data).toBeUndefined();
    expect(mockedSyncFileToWorkspace).toHaveBeenCalled();
  });

  it('falls back to workspace-only when the video has no stable file:// URI', async () => {
    const { createObjectURL, revokeObjectURL } = stubObjectUrls();
    mockedSyncFileToWorkspace.mockRejectedValue(
      new Error('workspace sync failed'),
    );

    const result = await addAgentAttachment({
      sessionId: 'session-1',
      url: '',
      mimeType: 'video/mp4',
      filename: 'clip.mp4',
      file: videoFile(),
    });

    expect(createObjectURL).toHaveBeenCalled();
    expect(result.status).toBe('workspace-only');
    expect(result.inlineContent).toBeUndefined();
    // The finally block revokes the in-memory blob URL.
    expect(revokeObjectURL).toHaveBeenCalledWith('blob:mock-attachment-url');
  });

  it('keeps image attachments on the base64 inline path', async () => {
    const file = fileWithBytes(
      new Uint8Array([0xff, 0xd8, 0xff]),
      'photo.jpg',
      'image/jpeg',
    );

    const result = await addAgentAttachment({
      sessionId: 'session-1',
      url: '',
      mimeType: 'image/jpeg',
      filename: 'photo.jpg',
      file,
    });

    expect(result.status).toBe('inline');
    expect(result.inlineContent!.type).toBe('image');
    expect(result.inlineContent!.data).toBeTruthy();
    expect(result.inlineContent!.uri).toBe(WORKSPACE_FILE_URL);
  });

  it('keeps audio attachments on the base64 inline path', async () => {
    const file = fileWithBytes(
      new Uint8Array([0x49, 0x44, 0x33]),
      'track.mp3',
      'audio/mpeg',
    );

    const result = await addAgentAttachment({
      sessionId: 'session-1',
      url: '',
      mimeType: 'audio/mpeg',
      filename: 'track.mp3',
      file,
    });

    expect(result.status).toBe('inline');
    expect(result.inlineContent!.type).toBe('audio');
    expect(result.inlineContent!.data).toBeTruthy();
  });
});