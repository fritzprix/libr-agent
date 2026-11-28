import { describe, it, expect, vi, beforeEach } from 'vitest';
import {
  createBrowserSession,
  closeBrowserSession,
  listBrowserSessions,
  navigateToUrl,
  getExtensionUnpackedPath,
  isExtensionFolderNotFoundError,
} from './browser';
import { safeInvoke } from './core';

vi.mock('./core', () => ({
  safeInvoke: vi.fn(),
}));

describe('backend/browser', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('should create browser session via create_browser_session', async () => {
    vi.mocked(safeInvoke).mockResolvedValueOnce({ session_id: 'sess-1', message: 'ok' });
    const res = await createBrowserSession({ url: 'http://test' });
    expect(safeInvoke).toHaveBeenCalledWith('create_browser_session', { url: 'http://test' });
    expect(res).toEqual({ session_id: 'sess-1', message: 'ok' });
  });

  it('should close browser session via close_browser_session', async () => {
    vi.mocked(safeInvoke).mockResolvedValueOnce(undefined);
    await closeBrowserSession('sess-1');
    expect(safeInvoke).toHaveBeenCalledWith('close_browser_session', { sessionId: 'sess-1' });
  });

  it('should list browser sessions via list_browser_sessions', async () => {
    vi.mocked(safeInvoke).mockResolvedValueOnce([{ id: 'sess-1' }]);
    const res = await listBrowserSessions();
    expect(safeInvoke).toHaveBeenCalledWith('list_browser_sessions');
    expect(res).toEqual([{ id: 'sess-1' }]);
  });

  it('should navigate to url via navigate_to_url', async () => {
    vi.mocked(safeInvoke).mockResolvedValueOnce('success');
    const res = await navigateToUrl('sess-1', 'http://test2');
    expect(safeInvoke).toHaveBeenCalledWith('navigate_to_url', { sessionId: 'sess-1', url: 'http://test2' });
    expect(res).toBe('success');
  });

  it('getExtensionUnpackedPath suppresses only the expected folder-not-found error (#3109 G2.3)', async () => {
    vi.mocked(safeInvoke).mockResolvedValueOnce('C:\\data\\chrome-extension');

    await getExtensionUnpackedPath();

    const call = vi.mocked(safeInvoke).mock.calls[0];
    expect(call[0]).toBe('get_extension_unpacked_path');
    const shouldSuppress = call[2]?.shouldSuppressErrorLogging;
    expect(shouldSuppress).toBe(isExtensionFolderNotFoundError);
    if (!shouldSuppress) {
      throw new Error('getExtensionUnpackedPath must pass a suppression predicate');
    }

    // The expected miss on a machine without the folder: not an error.
    expect(
      shouldSuppress(
        'Could not locate chrome-extension/ (expected next to the repo or app resources)',
      ),
    ).toBe(true);
    expect(
      shouldSuppress(
        new Error(
          'Could not locate chrome-extension/ (expected next to the repo or app resources)',
        ),
      ),
    ).toBe(true);

    // Staging failures are real problems and must still log at error level.
    expect(
      shouldSuppress('Could not copy bundle to staging: access denied'),
    ).toBe(false);
    expect(
      shouldSuppress('Could not move chrome-extension aside: in use'),
    ).toBe(false);
    expect(
      shouldSuppress(
        'No app data directory to stage the bundled chrome-extension/ folder into',
      ),
    ).toBe(false);
    expect(shouldSuppress(new Error('Could not activate the staged folder'))).toBe(
      false,
    );
  });
});
