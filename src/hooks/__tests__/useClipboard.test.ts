import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';

import { useClipboard } from '../useClipboard';

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  writeText: vi.fn(),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

const writeTextMock = vi.mocked(writeText);

describe('useClipboard', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('writes the text through the Tauri clipboard plugin (#3555)', async () => {
    writeTextMock.mockResolvedValue(undefined);
    const { result } = renderHook(() => useClipboard());

    await act(async () => {
      await result.current.copyToClipboard('hello clipboard');
    });

    expect(writeTextMock).toHaveBeenCalledWith('hello clipboard');
    await waitFor(() => {
      expect(result.current.copied).toBe(true);
    });
  });

  it('rethrows when the plugin rejects (#3555)', async () => {
    writeTextMock.mockRejectedValue(new Error('denied'));
    const { result } = renderHook(() => useClipboard());

    await expect(
      act(async () => {
        await result.current.copyToClipboard('hello clipboard');
      }),
    ).rejects.toThrow('denied');
  });
});