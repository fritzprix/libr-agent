import { TestWrapper, useLLMServiceHarness } from "./llm-service-test-utils";
import { renderHook, waitFor, act } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { listen } from '@tauri-apps/api/event';
import { useLLMService } from '../LLMServiceContext';
import * as agentCommands from '@/lib/backend/agent-commands';
import { __resetLLMListenerStartupLogStateForTests } from '../llm/useLLMListener';

describe('LLMServiceContext – Core', () => {
  const mockUnlisten = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    __resetLLMListenerStartupLogStateForTests();
    (listen as ReturnType<typeof vi.fn>).mockResolvedValue(mockUnlisten);
  });

  describe('Provider Setup', () => {
    it('should provide context value', () => {
      const { result } = renderHook(() => useLLMServiceHarness(), {
        wrapper: TestWrapper,
      });

      expect(result.current).toBeDefined();
      expect(result.current.streamingMessages).toBeInstanceOf(Map);
      expect(typeof result.current.clearStreamingMessage).toBe('function');
    });

    it('hydrates persisted compacted range into frontend state', async () => {
      (agentCommands.getAgentCompactContext as ReturnType<typeof vi.fn>).mockResolvedValue({
        id: 'compact-1',
        sessionId: 'session-1',
        toId: 'msg-9',
        summary: 'Persisted summary',
        createdAt: Date.now(),
      });

      const { result } = renderHook(() => useLLMServiceHarness(), {
        wrapper: TestWrapper,
      });

      await act(async () => {
        await result.current.refreshCompactedRange('session-1');
      });

      expect(result.current.getCompactedRange('session-1')).toEqual({
        toId: 'msg-9',
        summary: 'Persisted summary',
      });
    });

    it('should throw error when used outside provider', () => {
      // Suppress console.error for this test
      const originalError = console.error;
      console.error = vi.fn();

      expect(() => {
        renderHook(() => useLLMService());
      }).toThrow('useLLMService must be used within LLMServiceProvider');

      console.error = originalError;
    });

    it('should register the compact state listener on mount', async () => {
      renderHook(() => useLLMService(), {
        wrapper: TestWrapper,
      });

      await waitFor(() => {
        expect(listen).toHaveBeenCalledWith(
          'llm:compact-state',
          expect.any(Function),
        );
      });
    });

    it('should cleanup on unmount', async () => {
      const { unmount } = renderHook(() => useLLMService(), {
        wrapper: TestWrapper,
      });

      await waitFor(() => {
        expect(listen).toHaveBeenCalled();
      });

      unmount();

      await waitFor(() => {
        expect(mockUnlisten).toHaveBeenCalled();
      });
    });

    it('does not listen for WebView LLM requests', async () => {
      renderHook(() => useLLMService(), {
        wrapper: TestWrapper,
      });

      await waitFor(() => {
        expect(listen).toHaveBeenCalled();
      });

      const events = (listen as ReturnType<typeof vi.fn>).mock.calls.map(
        ([name]) => name,
      );
      expect(events).not.toContain('llm:completion-request');
      expect(events).not.toContain('llm:compact-request');
    });
  });

});
