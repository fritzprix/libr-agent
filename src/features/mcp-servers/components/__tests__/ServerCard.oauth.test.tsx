import {
  baseServer,
  noop,
  renderCard,
  type FlowEndedHandler,
} from './serverCardTestHelpers';
import { act, screen, fireEvent } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, it, expect, vi } from 'vitest';
import { ServerCard } from '../ServerCard';
import { __resetAuthFlowsForTest } from '../../authFlowStore';
import {
  cancelOAuthFlow,
  takeOAuthFlowLastOutcome,
  hasOAuthToken,
  isOAuthFlowActive,
  revokeOAuthToken,
  startOAuthFlow,
} from '@/lib/backend';
import { listen } from '@tauri-apps/api/event';
import { safeInvoke } from '@/lib/backend/core';
import type { MCPServerEntity } from '@/models/chat';

describe('ServerCard', () => {
  // #3040: while Authorize is in progress the card shows Cancel.
  describe('OAuth authorize cancel (#3040)', () => {
    const oauthServer: MCPServerEntity = {
      ...baseServer,
      authentication: {
        type: 'oauth2.1',
        authorizationEndpoint: 'https://auth.example.com/authorize',
        tokenEndpoint: 'https://auth.example.com/token',
        clientId: 'client',
        redirectUri: 'http://localhost:14207/callback',
        usePKCE: true,
      },
    };

    const renderOauthCard = () =>
      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
        />,
      );

    let flowEndedHandler: FlowEndedHandler | null = null;

    beforeEach(() => {
      __resetAuthFlowsForTest();
      vi.clearAllMocks();
      flowEndedHandler = null;
      vi.mocked(listen).mockImplementation(async (event, handler) => {
        if (event === 'mcp-oauth-flow-ended') {
          flowEndedHandler = handler as FlowEndedHandler;
        }
        return () => undefined;
      });
      vi.mocked(hasOAuthToken).mockResolvedValue(false);
      vi.mocked(isOAuthFlowActive).mockResolvedValue(false);
      vi.mocked(takeOAuthFlowLastOutcome).mockResolvedValue(null);
      vi.mocked(cancelOAuthFlow).mockResolvedValue('cancelled');
      vi.mocked(revokeOAuthToken).mockResolvedValue('revoked');
      vi.mocked(safeInvoke).mockResolvedValue([]);
      vi.mocked(startOAuthFlow).mockImplementation(
        () =>
          new Promise<string>(() => {
            /* stay pending until the test settles it */
          }),
      );
    });

    async function emitFlowEnded(payload: {
      serverId: string;
      success: boolean;
      message?: string;
    }) {
      await act(async () => {
        // Listener registers asynchronously from ensureOAuthFlowEndedListener.
        await vi.waitFor(() => expect(flowEndedHandler).not.toBeNull());
        flowEndedHandler!({ payload });
      });
    }

    it('shows Cancel while authorization is in progress and invokes cancel', async () => {
      renderOauthCard();

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      expect(startOAuthFlow).toHaveBeenCalledWith(
        oauthServer.id,
        oauthServer.authentication,
      );

      fireEvent.click(screen.getByTestId('oauth-cancel'));
      expect(cancelOAuthFlow).toHaveBeenCalledWith(oauthServer.id);
    });

    it('interpolates the cause into the real authCancelFailed locale string (#3040 G2.1)', async () => {
      vi.mocked(cancelOAuthFlow).mockRejectedValueOnce(
        new Error('no matching OAuth authorization is in progress'),
      );
      renderOauthCard();

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      fireEvent.click(screen.getByTestId('oauth-cancel'));

      const toast = await import('sonner');
      await vi.waitFor(() =>
        expect(toast.toast.error).toHaveBeenCalledWith(
          'Could not cancel: no matching OAuth authorization is in progress',
        ),
      );
      expect(toast.toast.error).not.toHaveBeenCalledWith(
        expect.stringContaining('{{error}}'),
      );
    });

    it('after a refused cancel with no token, reports failure — never cancelled (#3068 G2.1)', async () => {
      // Mount sync sees the backend holding the flow; the refused cancel
      // then recovers the terminal provider ending via last-outcome (#3040 G3.1).
      vi.mocked(isOAuthFlowActive).mockResolvedValue(true);
      vi.mocked(takeOAuthFlowLastOutcome).mockResolvedValue({
        serverId: oauthServer.id,
        success: false,
        message: 'the authorization ended without storing a token',
      });
      renderOauthCard();

      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      vi.mocked(cancelOAuthFlow).mockRejectedValueOnce(
        new Error('no authorization in progress'),
      );
      fireEvent.click(screen.getByTestId('oauth-cancel'));

      expect(await screen.findByTestId('oauth-authorize')).toBeInTheDocument();
      const notice = await screen.findByTestId('oauth-result');
      expect(notice).toHaveTextContent(
        'Authorization failed: the authorization ended without storing a token',
      );
      expect(notice).not.toHaveTextContent('cancelled');
    });

    it('after a refused cancel that ended in success, shows the connected state (#3068 G2.1)', async () => {
      // The cancel is refused because the token is being stored; the flow
      // then ends with success and the last-outcome query lands Disconnect
      // only after hasOAuthToken reports true (#3040 G4.1).
      vi.mocked(isOAuthFlowActive).mockResolvedValue(true);
      vi.mocked(takeOAuthFlowLastOutcome).mockResolvedValue({
        serverId: oauthServer.id,
        success: true,
      });
      vi.mocked(hasOAuthToken)
        .mockResolvedValueOnce(false)
        .mockResolvedValue(true);
      renderOauthCard();

      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      vi.mocked(cancelOAuthFlow).mockRejectedValueOnce(
        new Error('OAuth flow is completing; token is being stored'),
      );
      fireEvent.click(screen.getByTestId('oauth-cancel'));

      expect(
        await screen.findByTestId('oauth-disconnect'),
      ).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-result')).not.toBeInTheDocument();
    });

    it('shows the cancelled notice when a cancel succeeds on a remounted card (#3068 G2.1)', async () => {
      // No local store record: the card only knows the cancel succeeded
      // because the cancel RPC resolved — "cancelled" is then truthful.
      vi.mocked(isOAuthFlowActive).mockResolvedValueOnce(true);
      renderOauthCard();

      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      fireEvent.click(screen.getByTestId('oauth-cancel'));

      expect(await screen.findByTestId('oauth-authorize')).toBeInTheDocument();
      expect(await screen.findByTestId('oauth-result')).toHaveTextContent(
        'Authorization cancelled.',
      );
    });

    it('lets a card remounted onto a running flow settle into success (#3040 G2.2)', async () => {
      let resolveFlow: (value: string) => void = () => {};
      vi.mocked(startOAuthFlow).mockImplementationOnce(
        () =>
          new Promise<string>((resolve) => {
            resolveFlow = resolve;
          }),
      );

      const first = renderOauthCard();
      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      // Navigate away while the flow is still running.
      first.unmount();

      // A fresh card shows Cancel (flow from the store, not from its own state)
      // and learns about success without any user action.
      renderOauthCard();
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-authorize')).not.toBeInTheDocument();

      vi.mocked(hasOAuthToken).mockResolvedValue(true);
      await act(async () => resolveFlow('authorized'));

      expect(await screen.findByTestId('oauth-disconnect')).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-cancel')).not.toBeInTheDocument();
      const toast = await import('sonner');
      expect(toast.toast.success).toHaveBeenCalledWith(
        'Successfully authenticated!',
      );
    });

    it('lets a card remounted onto a running flow recover after failure (#3040 G2.2)', async () => {
      let rejectFlow: (reason: Error) => void = () => {};
      vi.mocked(startOAuthFlow).mockImplementationOnce(
        () =>
          new Promise<string>((_resolve, reject) => {
            rejectFlow = reject;
          }),
      );

      const first = renderOauthCard();
      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      first.unmount();

      renderOauthCard();
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      await act(async () =>
        rejectFlow(new Error('AUTH_TIMEOUT: OAuth authorization timed out')),
      );

      // Authorize is available again and the timed-out cause is on the card.
      const authorize = await screen.findByTestId('oauth-authorize');
      expect(authorize).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-cancel')).not.toBeInTheDocument();
      expect(await screen.findByTestId('oauth-result')).toHaveTextContent(
        'timed out',
      );
    });

    it('shows Cancel when the backend already holds the flow (#3040 G1.5)', async () => {
      const { isOAuthFlowActive } = await import('@/lib/backend');
      vi.mocked(isOAuthFlowActive).mockResolvedValueOnce(true);

      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
        />,
      );

      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-authorize')).not.toBeInTheDocument();
    });

    it('reports a timed-out flow as timed out, not cancelled (#3040 G1.6)', async () => {
      const { startOAuthFlow } = await import('@/lib/backend');
      vi.mocked(startOAuthFlow).mockRejectedValueOnce(
        new Error('AUTH_TIMEOUT: OAuth authorization timed out after 5 minutes'),
      );

      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
        />,
      );

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      const notice = await screen.findByTestId('oauth-result');
      expect(notice).toHaveTextContent('timed out');
      expect(notice).not.toHaveTextContent('cancelled');
    });

    it('keeps a provider denial a provider error even when its text says cancelled (#3040 G1.6)', async () => {
      const { startOAuthFlow } = await import('@/lib/backend');
      vi.mocked(startOAuthFlow).mockRejectedValueOnce(
        new Error(
          'OAuth provider error (access_denied): The user cancelled the request',
        ),
      );

      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
        />,
      );

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      const notice = await screen.findByTestId('oauth-result');
      expect(notice).toHaveTextContent(
        'OAuth provider error (access_denied): The user cancelled the request',
      );
    });

    it('applies a backend timeout ending via mcp-oauth-flow-ended (#3040 G3.1 / G4.3)', async () => {
      vi.mocked(isOAuthFlowActive).mockResolvedValue(true);
      renderOauthCard();
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();
      expect(listen).toHaveBeenCalledWith(
        'mcp-oauth-flow-ended',
        expect.any(Function),
      );

      await emitFlowEnded({
        serverId: oauthServer.id,
        success: false,
        message: 'AUTH_TIMEOUT: OAuth authorization timed out after 5 minutes',
      });

      expect(await screen.findByTestId('oauth-authorize')).toBeInTheDocument();
      expect(await screen.findByTestId('oauth-result')).toHaveTextContent(
        'timed out',
      );
      expect(screen.queryByTestId('oauth-cancel')).not.toBeInTheDocument();
    });

    it('applies a backend provider-error ending via mcp-oauth-flow-ended (#3040 G4.3)', async () => {
      vi.mocked(isOAuthFlowActive).mockResolvedValue(true);
      renderOauthCard();
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      await emitFlowEnded({
        serverId: oauthServer.id,
        success: false,
        message:
          'OAuth provider error (access_denied): The user cancelled the request',
      });

      const notice = await screen.findByTestId('oauth-result');
      expect(notice).toHaveTextContent(
        'OAuth provider error (access_denied): The user cancelled the request',
      );
      expect(notice).not.toHaveTextContent('Authorization cancelled');
    });

    it('applies a backend success ending via mcp-oauth-flow-ended and revalidates (#3040 G4.2 / G4.3)', async () => {
      const onRevalidate = vi.fn();
      vi.mocked(isOAuthFlowActive).mockResolvedValue(true);
      vi.mocked(hasOAuthToken)
        .mockResolvedValueOnce(false)
        .mockResolvedValue(true);
      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
          onRevalidate={onRevalidate}
        />,
      );
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      await emitFlowEnded({
        serverId: oauthServer.id,
        success: true,
      });

      expect(
        await screen.findByTestId('oauth-disconnect'),
      ).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-cancel')).not.toBeInTheDocument();
      expect(screen.queryByTestId('oauth-result')).not.toBeInTheDocument();
      await vi.waitFor(() =>
        expect(safeInvoke).toHaveBeenCalledWith('probe_mcp_server', {
          serverId: oauthServer.id,
        }),
      );
      await vi.waitFor(() => expect(onRevalidate).toHaveBeenCalled());
      // Exactly one probe / revalidate per settle (#3068 G1.2).
      expect(
        vi
          .mocked(safeInvoke)
          .mock.calls.filter(([cmd]) => cmd === 'probe_mcp_server'),
      ).toHaveLength(1);
      expect(onRevalidate).toHaveBeenCalledTimes(1);
    });

    it('probes exactly once per settle on the card that owns the flow (#3068 G1.2)', async () => {
      // The initiating card also settles through the subscription path only;
      // handleAuthorize must not probe a second time (#3068 G1.2).
      const onRevalidate = vi.fn();
      vi.mocked(startOAuthFlow).mockResolvedValue('authorized');
      vi.mocked(hasOAuthToken)
        .mockResolvedValueOnce(false)
        .mockResolvedValue(true);
      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
          onRevalidate={onRevalidate}
        />,
      );

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(
        await screen.findByTestId('oauth-disconnect'),
      ).toBeInTheDocument();
      const toast = await import('sonner');
      await vi.waitFor(() =>
        expect(toast.toast.success).toHaveBeenCalledWith(
          'Successfully authenticated!',
        ),
      );
      await vi.waitFor(() => expect(onRevalidate).toHaveBeenCalled());

      expect(
        vi
          .mocked(safeInvoke)
          .mock.calls.filter(([cmd]) => cmd === 'probe_mcp_server'),
      ).toHaveLength(1);
      expect(onRevalidate).toHaveBeenCalledTimes(1);
    });

    it('probes exactly once when the card unmounts before the flow settles (#3068 G2.1)', async () => {
      // The verification must not depend on a mounted card: the store runs
      // it on settle even when the initiating card is gone (#3068 G2.1).
      let resolveStart: (value: string) => void = () => {};
      vi.mocked(startOAuthFlow).mockImplementation(
        () =>
          new Promise<string>((resolve) => {
            resolveStart = resolve;
          }),
      );
      const rendered = renderOauthCard();

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      expect(await screen.findByTestId('oauth-cancel')).toBeInTheDocument();

      rendered.unmount();
      await act(async () => {
        resolveStart('authorized');
      });

      await vi.waitFor(() =>
        expect(safeInvoke).toHaveBeenCalledWith('probe_mcp_server', {
          serverId: oauthServer.id,
        }),
      );
      expect(
        vi
          .mocked(safeInvoke)
          .mock.calls.filter(([cmd]) => cmd === 'probe_mcp_server'),
      ).toHaveLength(1);
    });

    it('revalidates even when the post-settle probe fails (#3068 G2.1)', async () => {
      // A probe failure is logged by the store, never swallowed silently,
      // and the card still revalidates (#3068 G2.1 review note).
      const onRevalidate = vi.fn();
      vi.mocked(startOAuthFlow).mockResolvedValue('authorized');
      vi.mocked(safeInvoke).mockRejectedValueOnce(new Error('probe down'));
      renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
          onRevalidate={onRevalidate}
        />,
      );

      fireEvent.click(screen.getByTestId('oauth-authorize'));
      await vi.waitFor(() => expect(onRevalidate).toHaveBeenCalledTimes(1));
    });

    it('does not resurrect Authorized after Disconnect remount (#3040 G4.1)', async () => {
      vi.mocked(hasOAuthToken).mockResolvedValue(true);
      vi.mocked(takeOAuthFlowLastOutcome).mockResolvedValue({
        serverId: oauthServer.id,
        success: true,
      });
      const first = renderOauthCard();
      expect(await screen.findByTestId('oauth-disconnect')).toBeInTheDocument();

      fireEvent.click(screen.getByTestId('oauth-disconnect'));
      await vi.waitFor(() =>
        expect(revokeOAuthToken).toHaveBeenCalledWith(oauthServer.id),
      );
      first.unmount();

      // Stale last-outcome may still exist until revoke clears it; a cold
      // remount must trust hasOAuthToken only (#3040 G4.1).
      vi.mocked(hasOAuthToken).mockResolvedValue(false);
      vi.mocked(isOAuthFlowActive).mockResolvedValue(false);
      renderOauthCard();
      expect(await screen.findByTestId('oauth-authorize')).toBeInTheDocument();
      expect(screen.queryByTestId('oauth-disconnect')).not.toBeInTheDocument();
      expect(screen.queryByTestId('oauth-result')).not.toBeInTheDocument();
    });

    it('does not re-run OAuth status queries when server.authentication is cloned with the same type (#3189)', async () => {
      vi.mocked(hasOAuthToken).mockResolvedValue(true);
      vi.mocked(isOAuthFlowActive).mockResolvedValue(false);

      const { rerender } = renderCard(
        <ServerCard
          server={oauthServer}
          onEdit={noop}
          onDelete={noop}
          onToggleActive={noop}
        />,
      );

      expect(
        await screen.findByTestId('oauth-disconnect'),
      ).toBeInTheDocument();
      expect(hasOAuthToken).toHaveBeenCalledTimes(1);
      expect(isOAuthFlowActive).toHaveBeenCalledTimes(1);

      // Re-render with a fresh server & authentication object whose type is unchanged.
      rerender(
        <MemoryRouter>
          <ServerCard
            server={{
              ...oauthServer,
              authentication: { ...oauthServer.authentication! },
            }}
            onEdit={noop}
            onDelete={noop}
            onToggleActive={noop}
          />
        </MemoryRouter>,
      );

      await act(async () => {
        await Promise.resolve();
      });

      expect(hasOAuthToken).toHaveBeenCalledTimes(1);
      expect(isOAuthFlowActive).toHaveBeenCalledTimes(1);
    });

    it('ignores late OAuth IPC completions after unmount (#3189)', async () => {
      let resolveToken!: (value: boolean) => void;
      let resolveActive!: (value: boolean) => void;
      vi.mocked(hasOAuthToken).mockImplementationOnce(
        () =>
          new Promise<boolean>((resolve) => {
            resolveToken = resolve;
          }),
      );
      vi.mocked(isOAuthFlowActive).mockImplementationOnce(
        () =>
          new Promise<boolean>((resolve) => {
            resolveActive = resolve;
          }),
      );

      const { unmount } = renderOauthCard();
      unmount();

      await act(async () => {
        resolveToken(true);
        resolveActive(true);
        await Promise.resolve();
      });

      expect(takeOAuthFlowLastOutcome).not.toHaveBeenCalled();
    });
  });
});
