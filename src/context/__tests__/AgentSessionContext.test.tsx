import { TEST_SESSION_ID, SessionWrapper, mockMarkSessionViewed, mockRefreshCompactedRange, listenMock, openAgentSessionMock, safeInvokeMock, createOpenSessionResponse, createReadyRuntimeState, AgentSessionStateObserver, AgentSessionStateSnapshot, OpenAgentSessionResponse } from "./agent-session-test-utils";
import { clearOpenSessionViewCache, putOpenSessionView } from '../agent-session/openSessionViewCache';
import { render, renderHook, waitFor, act } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import {
    useAgentSessionState,
} from '../AgentSessionContext';
import { listen } from '@tauri-apps/api/event';

// #3821 S1.1: the slow-getAssistant window needs getAssistant to be
// controllable; every other export of the module stays real.
const { getAssistantMock } = vi.hoisted(() => ({ getAssistantMock: vi.fn() }));

vi.mock('@/lib/backend/assistants', async (importOriginal) => {
  const actual =
    await importOriginal<typeof import('@/lib/backend/assistants')>();
  return { ...actual, getAssistant: getAssistantMock };
});

describe('AgentSessionContext (Local)', () => {
  const mockUnlisten = vi.fn();
  const defaultWrapper = ({ children }: React.PropsWithChildren) => (
    <SessionWrapper sessionId={TEST_SESSION_ID}>{children}</SessionWrapper>
  );

  beforeEach(() => {
    vi.clearAllMocks();
    clearOpenSessionViewCache();
    mockMarkSessionViewed.mockResolvedValue(undefined);
    mockRefreshCompactedRange.mockResolvedValue(undefined);
    listenMock.mockResolvedValue(mockUnlisten);
    openAgentSessionMock.mockResolvedValue(
      createOpenSessionResponse(TEST_SESSION_ID, {
        session: {
          name: 'Test Session',
        },
      }),
    );
    safeInvokeMock.mockResolvedValue(undefined);
  });

    it('should initialize with session state', async () => {
        const { result } = renderHook(() => useAgentSessionState(), {
            wrapper: defaultWrapper,
        });

        // Initially loading
        expect(result.current.isSessionLoading).toBe(true);

        // Wait for load
        await waitFor(() => {
            expect(result.current.isSessionLoading).toBe(false);
        });

        expect(result.current.session?.id).toBe(TEST_SESSION_ID);
        expect(result.current.workflowStatus).toBe('idle');
        expect(result.current.messages).toEqual([]);

        expect(openAgentSessionMock).toHaveBeenCalledWith(TEST_SESSION_ID);
        expect(mockRefreshCompactedRange).toHaveBeenCalledWith(TEST_SESSION_ID);
    });

    it('keeps isSessionLoading true on the initial render before hydration effects run', async () => {
        const renders: boolean[] = [];
        render(
            <SessionWrapper sessionId={TEST_SESSION_ID}>
                <AgentSessionStateObserver
                    onRender={(state) => {
                        renders.push(state.isSessionLoading);
                    }}
                />
            </SessionWrapper>,
        );

        expect(renders[0]).toBe(true);

        await waitFor(() => {
            expect(renders.at(-1)).toBe(false);
        });
    });

    it.each(['initializing', 'ready'] as const)(
        'keeps isSessionLoading true when sessionRuntimeStateUpdated (%s) arrives before openAgentSession settles',
        async (phase) => {
            let eventHandler: ((event: unknown) => void) | undefined;
            let resolveOpen:
                | ((value: OpenAgentSessionResponse) => void)
                | undefined;

            listenMock.mockImplementation(async (_eventName, handler) => {
                eventHandler = handler;
                return mockUnlisten;
            });
            openAgentSessionMock.mockImplementation(
                () =>
                    new Promise((resolve) => {
                        resolveOpen = resolve;
                    }),
            );

            let latestState: AgentSessionStateSnapshot | undefined;
            const currentState = () => {
                if (!latestState) {
                    throw new Error('Expected session state snapshot');
                }
                return latestState;
            };

            render(
                <SessionWrapper sessionId={TEST_SESSION_ID}>
                    <AgentSessionStateObserver
                        onRender={(state) => {
                            latestState = state;
                        }}
                    />
                </SessionWrapper>,
            );

            await waitFor(() => {
                expect(eventHandler).toBeDefined();
                expect(resolveOpen).toBeDefined();
            });

            act(() => {
                eventHandler?.({
                    payload: {
                        type: 'sessionRuntimeStateUpdated',
                        sessionId: TEST_SESSION_ID,
                        runtimeState: createReadyRuntimeState({
                            sequence: 2,
                            phase,
                        }),
                    },
                });
            });

            expect(currentState().session).toBeNull();
            expect(currentState().runtimeState.phase).toBe(phase);
            expect(currentState().isSessionLoading).toBe(true);

            await act(async () => {
                resolveOpen?.(createOpenSessionResponse(TEST_SESSION_ID));
            });

            await waitFor(() => {
                expect(currentState().isSessionLoading).toBe(false);
                expect(currentState().session?.id).toBe(TEST_SESSION_ID);
            });
        },
    );

    it('keeps isSessionLoading true while getAssistant is pending after openAgentSession resolves (#3821 slow-assistant window)', async () => {
        let eventHandler: ((event: unknown) => void) | undefined;
        let resolveOpen:
            | ((value: OpenAgentSessionResponse) => void)
            | undefined;
        let resolveAssistant: ((value: undefined) => void) | undefined;

        listenMock.mockImplementation(async (_eventName, handler) => {
            eventHandler = handler;
            return mockUnlisten;
        });
        openAgentSessionMock.mockImplementation(
            () =>
                new Promise((resolve) => {
                    resolveOpen = resolve;
                }),
        );
        getAssistantMock.mockImplementation(
            () =>
                new Promise((resolve) => {
                    resolveAssistant = resolve;
                }),
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };

        render(
            <SessionWrapper sessionId={TEST_SESSION_ID}>
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>,
        );

        await waitFor(() => {
            expect(eventHandler).toBeDefined();
            expect(resolveOpen).toBeDefined();
        });

        // The open resolves with an assistantId: the hook now awaits
        // getAssistant before applying the payload (the #3821 slow window).
        await act(async () => {
            resolveOpen?.(
                createOpenSessionResponse(TEST_SESSION_ID, {
                    session: { assistantId: 'assistant-slow' },
                }),
            );
        });

        await waitFor(() => {
            expect(resolveAssistant).toBeDefined();
        });

        // A runtime event arrives while getAssistant is still pending: the
        // session must stay in the loading state, not fail or settle early.
        act(() => {
            eventHandler?.({
                payload: {
                    type: 'sessionRuntimeStateUpdated',
                    sessionId: TEST_SESSION_ID,
                    runtimeState: createReadyRuntimeState({
                        sequence: 2,
                        phase: 'ready',
                    }),
                },
            });
        });

        expect(currentState().session).toBeNull();
        expect(currentState().isSessionLoading).toBe(true);

        // The slow assistant lookup settles: hydration may now complete.
        await act(async () => {
            resolveAssistant?.(undefined);
        });

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe(TEST_SESSION_ID);
        });
    });

    it('clears isSessionLoading after openAgentSession rejects even if a runtime event already arrived', async () => {
        let eventHandler: ((event: unknown) => void) | undefined;
        let rejectOpen: ((reason?: unknown) => void) | undefined;

        listenMock.mockImplementation(async (_eventName, handler) => {
            eventHandler = handler;
            return mockUnlisten;
        });
        openAgentSessionMock.mockImplementation(
            () =>
                new Promise((_, reject) => {
                    rejectOpen = reject;
                }),
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };

        render(
            <SessionWrapper sessionId={TEST_SESSION_ID}>
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>,
        );

        await waitFor(() => {
            expect(eventHandler).toBeDefined();
            expect(rejectOpen).toBeDefined();
        });

        act(() => {
            eventHandler?.({
                payload: {
                    type: 'sessionRuntimeStateUpdated',
                    sessionId: TEST_SESSION_ID,
                    runtimeState: createReadyRuntimeState({
                        sequence: 2,
                        phase: 'ready',
                    }),
                },
            });
        });

        expect(currentState().isSessionLoading).toBe(true);
        expect(currentState().session).toBeNull();

        await act(async () => {
            rejectOpen?.(new Error('Session open failed'));
        });

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session).toBeNull();
        });
    });

    it('should register event listener for the session', async () => {
        renderHook(() => useAgentSessionState(), {
            wrapper: defaultWrapper,
        });

        await waitFor(() => {
            expect(listen).toHaveBeenCalledWith('agent:event', expect.any(Function));
        });
    });

    it('does not reinitialize the session when rerendered with the same sessionId', async () => {
        openAgentSessionMock.mockImplementation(async (sessionId: string) =>
            createOpenSessionResponse(sessionId)
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };
        const { rerender } = render(
            <SessionWrapper sessionId="session-1">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-1');
        });

        expect(mockRefreshCompactedRange).toHaveBeenCalledTimes(1);
        expect(mockMarkSessionViewed).toHaveBeenCalledTimes(1);

        const initialOpenSessionCalls = openAgentSessionMock.mock.calls.length;

        rerender(
            <SessionWrapper sessionId="session-1">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        expect(openAgentSessionMock).toHaveBeenCalledTimes(
            initialOpenSessionCalls
        );
        expect(mockRefreshCompactedRange).toHaveBeenCalledTimes(1);
        expect(mockMarkSessionViewed).toHaveBeenCalledTimes(1);
    });

    it('reinitializes exactly once when the active sessionId changes', async () => {
        openAgentSessionMock.mockImplementation(async (sessionId: string) =>
            createOpenSessionResponse(sessionId)
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };
        const { rerender } = render(
            <SessionWrapper sessionId="session-1">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-1');
        });

        rerender(
            <SessionWrapper sessionId="session-2">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-2');
        });

        expect(mockRefreshCompactedRange).toHaveBeenNthCalledWith(1, 'session-1');
        expect(mockRefreshCompactedRange).toHaveBeenNthCalledWith(2, 'session-2');

        expect(openAgentSessionMock).toHaveBeenCalledWith('session-2');
        expect(mockMarkSessionViewed).toHaveBeenNthCalledWith(
            2,
            'session-2',
            expect.any(Date)
        );
    });

    it('paints a warm cached session immediately without hydrating flash', async () => {
        putOpenSessionView(
            'session-warm',
            createOpenSessionResponse('session-warm', {
                session: { name: 'Warm Session' },
                messages: [
                    {
                        id: 'cached-msg',
                        sessionId: 'session-warm',
                        threadId: 'session-warm',
                        role: 'user',
                        content: [{ type: 'text', text: 'Cached' }],
                        createdAt: Date.now(),
                        updatedAt: Date.now(),
                    },
                ],
            }),
        );

        let resolveOpen:
            | ((value: OpenAgentSessionResponse) => void)
            | undefined;
        openAgentSessionMock.mockImplementation(
            () =>
                new Promise((resolve) => {
                    resolveOpen = resolve;
                }),
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };

        render(
            <SessionWrapper sessionId="session-warm">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>,
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().isProxyReady).toBe(true);
            expect(currentState().session?.id).toBe('session-warm');
            expect(currentState().messages[0]?.id).toBe('cached-msg');
        });

        await waitFor(() => {
            expect(resolveOpen).toBeDefined();
        });

        await act(async () => {
            resolveOpen?.(
                createOpenSessionResponse('session-warm', {
                    session: { name: 'Warm Session' },
                    messages: [
                        {
                            id: 'fresh-msg',
                            sessionId: 'session-warm',
                            threadId: 'session-warm',
                            role: 'user',
                            content: [{ type: 'text', text: 'Fresh' }],
                            createdAt: Date.now(),
                            updatedAt: Date.now(),
                        },
                    ],
                }),
            );
        });

        await waitFor(() => {
            expect(currentState().messages[0]?.id).toBe('fresh-msg');
        });
    });

    it('keeps the previous session state visible while the next session hydrates', async () => {
        let resolveNextSession:
            | ((
                  value: OpenAgentSessionResponse,
              ) => void)
            | undefined;

        openAgentSessionMock.mockImplementation((sessionId: string) => {
                if (sessionId === 'session-2') {
                    return new Promise((resolve) => {
                        resolveNextSession = resolve;
                    });
                }

                return Promise.resolve(createOpenSessionResponse(sessionId));
            }
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };
        const { rerender } = render(
            <SessionWrapper sessionId="session-1">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-1');
        });

        rerender(
            <SessionWrapper sessionId="session-2">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(true);
        });

        expect(currentState().session?.id).toBe('session-1');

        await waitFor(() => {
            expect(resolveNextSession).toBeDefined();
        });

        await act(async () => {
            resolveNextSession?.(createOpenSessionResponse('session-2'));
        });

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-2');
        });
    });

    it('clears stale session state when the next session fails to hydrate', async () => {
        let rejectNextSession: ((reason?: unknown) => void) | undefined;

        openAgentSessionMock.mockImplementation((sessionId: string) => {
                if (sessionId === 'session-2') {
                    return new Promise((_, reject) => {
                        rejectNextSession = reject;
                    });
                }

                return Promise.resolve(
                    createOpenSessionResponse(sessionId, {
                        session: {
                            executionMode: 'yolo',
                        },
                messages: [
                    {
                        id: 'message-1',
                        sessionId,
                        threadId: sessionId,
                        role: 'assistant',
                        content: [{ type: 'text', text: 'Existing message' }],
                        createdAt: Date.now(),
                        updatedAt: Date.now(),
                    },
                ],
                        pendingApprovals: [
                            {
                                toolCallId: 'tool-1',
                                toolName: 'write_file',
                                arguments: '{}',
                                approvalKind: 'standard',
                                requestId: 'req-1',
                                description: 'Approve write_file',
                                inputPreview: '{}',
                            },
                        ],
                    })
                );
            }
        );

        let latestState: AgentSessionStateSnapshot | undefined;
        const currentState = () => {
            if (!latestState) {
                throw new Error('Expected session state snapshot');
            }
            return latestState;
        };
        const { rerender } = render(
            <SessionWrapper sessionId="session-1">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session?.id).toBe('session-1');
            expect(currentState().messages).toHaveLength(1);
            expect(currentState().pendingApprovals).toHaveLength(1);
        });
        expect(currentState().pendingApprovals[0]).toMatchObject({
            toolCallId: 'tool-1',
            approvalKind: 'standard',
            requestId: 'req-1',
            description: 'Approve write_file',
            inputPreview: '{}',
        });

        rerender(
            <SessionWrapper sessionId="session-2">
                <AgentSessionStateObserver
                    onRender={(state) => {
                        latestState = state;
                    }}
                />
            </SessionWrapper>
        );

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(true);
        });

        expect(currentState().session?.id).toBe('session-1');

        await act(async () => {
            rejectNextSession?.(new Error('Session open failed'));
        });

        await waitFor(() => {
            expect(currentState().isSessionLoading).toBe(false);
            expect(currentState().session).toBeNull();
        });

        expect(currentState().messages).toEqual([]);
        expect(currentState().pendingApprovals).toEqual([]);
        expect(currentState().workflowStatus).toBe('error');
        expect(currentState().error?.displayMessage).toContain('Session open failed');
    });

    it('correctly sets isProxyReady strictly from runtimeState.proxy.ready', async () => {
        openAgentSessionMock.mockResolvedValue(
            createOpenSessionResponse(TEST_SESSION_ID, {
                runtimeState: createReadyRuntimeState({
                    phase: 'degraded',
                    proxy: { exists: true, mode: 'configured', ready: true },
                }),
            }),
        );

        const { result } = renderHook(() => useAgentSessionState(), {
            wrapper: defaultWrapper,
        });

        await waitFor(() => {
            expect(result.current.isSessionLoading).toBe(false);
        });

        expect(result.current.isProxyReady).toBe(true);
        expect(result.current.runtimeState.phase).toBe('degraded');
    });

    it('keeps isSessionLoading false during MCP initialization so chat can render', async () => {
        openAgentSessionMock.mockResolvedValue(
            createOpenSessionResponse(TEST_SESSION_ID, {
                runtimeState: createReadyRuntimeState({
                    phase: 'initializing',
                    proxy: { exists: true, mode: 'configured', ready: false },
                }),
            }),
        );

        const { result } = renderHook(() => useAgentSessionState(), {
            wrapper: defaultWrapper,
        });

        await waitFor(() => {
            expect(result.current.runtimeState.phase).toBe('initializing');
        });

        expect(result.current.isSessionLoading).toBe(false);
        expect(result.current.isProxyReady).toBe(false);
    });

    it('keeps isProxyReady true when all external MCP failed but proxy exists', async () => {
        openAgentSessionMock.mockResolvedValue(
            createOpenSessionResponse(TEST_SESSION_ID, {
                runtimeState: createReadyRuntimeState({
                    phase: 'failed',
                    proxy: { exists: true, mode: 'configured', ready: true },
                    initialization: {
                        result: 'failed',
                        error: 'All external servers failed during initialization',
                        currentStep: 'Tool loading complete',
                    },
                    servers: [
                        {
                            name: 'harbor-mcp',
                            transport: 'stdio',
                            status: 'failed',
                            toolCount: 0,
                            error: 'No such file or directory',
                        },
                    ],
                }),
            }),
        );

        const { result } = renderHook(() => useAgentSessionState(), {
            wrapper: defaultWrapper,
        });

        await waitFor(() => {
            expect(result.current.isSessionLoading).toBe(false);
        });

        expect(result.current.isProxyReady).toBe(true);
        expect(result.current.runtimeState.phase).toBe('failed');
    });

});
