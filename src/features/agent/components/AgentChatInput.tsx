import { useState, useRef, useCallback, useMemo, useEffect } from 'react';
import {
  useAgentChatActions,
  useAgentChatState,
} from '@/context/AgentChatContext';
import {
  useAgentSessionActions,
  useAgentSessionState,
} from '@/context/AgentSessionContext';
import { useLLMService } from '@/context/LLMServiceContext';
import {
  Button,
  FileAttachment,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui';
import { Send, Square, Loader2, Play, Zap, Mic, X } from 'lucide-react';
import { toast } from 'sonner';
import type { AttachmentReference } from '@/models/chat';
import { getLogger } from '@/lib/logger';
import { cn } from '@/lib/utils';
import { useTranslation } from 'react-i18next';
import { useAgentFileAttachment } from '../hooks/useAgentFileAttachment';
import { useChatSubmit } from '../hooks/useChatSubmit';
import { useVoiceComposerInput } from '../hooks/useVoiceComposerInput';
import { isDialogOpen } from '../hooks/usePanelShortcuts';
import { useSessionPluginInstall } from '../hooks/useSessionPluginInstall';
import { PluginUpdateNoticeDialog } from '@/features/skills/components/PluginUpdateNoticeDialog';
import { SkillsConflictDialog } from '@/features/skills/components/SkillsConflictDialog';
import { useInputToken } from '../hooks/useInputToken';
import { usePluginCommands } from '../hooks/usePluginCommands';
import { usePlaybookSearch } from '../hooks/usePlaybookSearch';
import {
  InputTokenDropdown,
  INPUT_TOKEN_LISTBOX_ID,
  inputTokenOptionId,
} from './InputTokenDropdown';
import {
  useDnDContext,
  type DragAndDropEvent,
  type DragAndDropPayload,
} from '@/context/DnDContext';
import { useScopedSkills } from '../hooks/useScopedSkills';
import { useSessionAgentTools } from '../hooks/useSessionAgentTools';
import { useWorkspaceFiles } from '../hooks/useWorkspaceFiles';
import { useTextareaAutosize } from '@/hooks/useTextareaAutosize';
import { AGENT_ATTACHMENT_PICKER_ACCEPT } from '../lib/attachment-picker';
import { useClipboardImage } from '../hooks/useClipboardImage';
import { LayeredPendingQueue } from './LayeredPendingQueue';
import {
  findNextPromotableItem,
  getPromoteShortcutLabel,
} from './pending-queue-helpers';

const logger = getLogger('AgentChatInput');

// #3573: id of the sr-only keyboard-hint element the composer textarea
// references via aria-describedby.
const CHAT_INPUT_KEYBOARD_HINTS_ID = 'agent-chat-input-keyboard-hints';

const textareaStyle = {
  msOverflowStyle: 'none',
  scrollbarWidth: 'none',
} as const;

interface AgentChatInputProps {
  children?: React.ReactNode;
}

// #3586 B-9: single source of truth for the composer autosize ceiling. The
// textarea className used to clamp with max-h-32 (128px) as a second, silent
// cap that disagreed with the hook value; the CSS clamp is gone and this
// constant (passed to useTextareaAutosize) is the only ceiling.
const COMPOSER_AUTOSIZE_MAX_HEIGHT_PX = 128;

// #3890: static per-bar variation for the slim composer recording level
// indicator (no randomness, so renders stay deterministic).
const VOICE_LEVEL_BAR_VARIATION = [0.5, 0.85, 1, 0.7, 0.95] as const;

export function AgentChatInput({ children }: AgentChatInputProps) {
  const { t } = useTranslation();
  const {
    session,
    messages,
    executionMode,
    isProxyReady,
    pendingApprovals,
    pendingUserPrompt,
  } = useAgentSessionState();
  const { clearSessionHistory, applyExecutionMode } = useAgentSessionActions();
  const { isSessionLoading, workflowStatus, pendingQueue, composerPrefill } =
    useAgentChatState();
  const {
    submit,
    cancel,
    resume,
    cancelPendingPrompt,
    setPendingPromptTier,
    editUserMessage,
    exitMessageEdit,
  } = useAgentChatActions();
  const { isCompacting } = useLLMService();
  const [pendingCancel, setPendingCancel] = useState(false);
  const pendingCancelRef = useRef(false);
  const [dragState, setDragState] = useState<'none' | 'valid' | 'invalid'>(
    'none',
  );
  const chatInputRef = useRef<HTMLFormElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const previousWorkflowStatusRef = useRef(workflowStatus);
  // #3862: in-flight guard so a rapid Ctrl/⌘+Enter double-press cannot fire
  // two promote IPCs for the same queue item.
  const promotingRef = useRef(false);
  const { subscribe } = useDnDContext();
  const { skills, refresh: refreshSkills } = useScopedSkills({
    assistantId: session?.assistant?.id,
    sessionId: session?.id,
  });
  const { availableTools: tools } = useSessionAgentTools();

  // Plugin slash commands for the `/` dropdown (#2922).
  const { commands: pluginCommands, refresh: refreshPluginCommands } =
    usePluginCommands(session?.id);

  const {
    stage,
    typeResults,
    skillResults,
    toolResults,
    commandResults,
    onInputChange: onTokenInputChange,
    onTypeSelect,
    onArgSelect,
    onDismiss,
  } = useInputToken(skills, tools, pluginCommands);

  // null = dropdown not active; string (incl. '') = active with current query
  const fileQuery =
    stage.kind === 'typing-arg' && stage.typeName === 'file'
      ? stage.query
      : null;
  const fileResults = useWorkspaceFiles(session?.id, fileQuery);

  const playbookQuery =
    stage.kind === 'typing-arg' && stage.typeName === 'playbook'
      ? stage.query
      : null;
  const playbookResults = usePlaybookSearch(
    session?.assistant?.id,
    playbookQuery,
  );

  // #3573: mirror the dropdown state on the textarea so screen readers get
  // combobox semantics (expanded, controlled listbox, active option).
  const [tokenActiveIndex, setTokenActiveIndex] = useState(0);
  const tokenDropdownOpen =
    stage.kind !== 'idle' &&
    (typeResults.length > 0 ||
      skillResults.length > 0 ||
      toolResults.length > 0 ||
      fileResults.length > 0 ||
      playbookResults.length > 0 ||
      commandResults.length > 0);

  const {
    pendingFiles,
    commitPendingFiles,
    clearPendingFiles,
    isAttachmentLoading,
    attachFiles,
    handleFileAttachment,
    removeFile,
    processFileDrop,
    validateFiles,
    refetchSessionFiles,
    maxAttachmentSizeMB,
  } = useAgentFileAttachment();

  const refreshScopedSkills = useCallback(async () => {
    await refreshSkills();
  }, [refreshSkills]);

  const {
    startInstall: startPluginInstall,
    startUpdate: startPluginUpdate,
    dialogProps: pluginDialogProps,
    updateNoticeProps: pluginUpdateNoticeProps,
  } = useSessionPluginInstall(session?.id);

  // #3753: the message being edited and rerun, when the composer is in edit
  // mode (`composerPrefill.editingMessageId`).
  const editingMessage = useMemo(() => {
    const editingId = composerPrefill?.editingMessageId;
    if (!editingId) {
      return null;
    }
    return messages.find((message) => message.id === editingId) ?? null;
  }, [composerPrefill?.editingMessageId, messages]);
  // #3754 S1.1: derive the edit state from the resolved message so the
  // banner and the submit target stay aligned — when the edited message is
  // no longer in `messages`, `useChatSubmit` falls back to appending a new
  // message, and the banner must not claim edit mode in that state.
  const isEditingMessage = editingMessage !== null;

  const { input, setInput, handleSubmit, sendChatText } = useChatSubmit({
    session,
    submit,
    pendingFiles,
    commitPendingFiles,
    clearPendingFiles,
    refetchSessionFiles,
    hasPersistedMessages: messages.length > 0,
    isProxyReady,
    editingMessage,
    editUserMessage,
    // Leave edit mode after a successful edit send; the input was already
    // cleared by the submit path. Cancel/Escape use handleExitMessageEdit,
    // which restores the pre-edit text.
    onEditSent: exitMessageEdit,
    onSubmitted: refreshScopedSkills,
    onClearSession: clearSessionHistory,
    onExecutionModeChange: applyExecutionMode,
    onPluginInstall: startPluginInstall,
    onPluginUpdate: startPluginUpdate,
    onPluginCommandsChanged: refreshPluginCommands,
  });

  // #3890 (FR-7): composer voice input. Recording runs independently of the
  // workflow; the finished clip auto-sends through `sendChatText`.
  const {
    isRecording: isVoiceRecording,
    level: voiceLevel,
    isMicDisabled,
    toggleRecording: toggleVoiceRecording,
    cancelRecording: cancelVoiceRecording,
  } = useVoiceComposerInput({
    sessionId: session?.id,
    isProxyReady,
    isDisabled: isSessionLoading,
    sendChatText,
  });

  // #3578: edit-and-resend from a user bubble replaces the composer text.
  // #3753: when the prefill carries an `editingMessageId`, the composer is in
  // edit mode; the pre-edit text is kept so Cancel/Escape can restore it.
  const lastComposerPrefillSeq = useRef(0);
  const preEditInputRef = useRef<string | null>(null);
  useEffect(() => {
    if (!composerPrefill) {
      lastComposerPrefillSeq.current = 0;
      return;
    }
    if (composerPrefill.seq <= lastComposerPrefillSeq.current) {
      return;
    }
    lastComposerPrefillSeq.current = composerPrefill.seq;
    if (composerPrefill.editingMessageId && preEditInputRef.current === null) {
      preEditInputRef.current = textareaRef.current?.value ?? '';
    }
    setInput(composerPrefill.text);
    textareaRef.current?.focus();
  }, [composerPrefill, setInput]);

  // #3753: forget the pre-edit text once edit mode ends (cancel, successful
  // send, or session switch) so the next edit captures a fresh baseline.
  useEffect(() => {
    if (!isEditingMessage) {
      preEditInputRef.current = null;
    }
  }, [isEditingMessage]);

  const handleExitMessageEdit = useCallback(() => {
    if (preEditInputRef.current !== null) {
      setInput(preEditInputRef.current);
    }
    preEditInputRef.current = null;
    exitMessageEdit();
    textareaRef.current?.focus();
  }, [exitMessageEdit, setInput]);

  const attachedFiles = pendingFiles;
  const hasContent = input.trim().length > 0 || attachedFiles.length > 0;

  const hasProcessingFiles = useMemo(
    () => pendingFiles.some((f) => f.status === 'processing'),
    [pendingFiles],
  );

  // Cancel is only for an active agent turn. Do NOT map slash-command
  // `isSubmitting` (e.g. in-flight `/clear`) or session hydrate onto Cancel —
  // that falsely enables Cancel while workflowStatus is still idle.
  // `/clear` itself must finish quickly on the backend (browser dispose is
  // detached); FE also clears history optimistically and ignores nested submit.
  const isBusy = useMemo(() => {
    return (
      workflowStatus === 'busy' ||
      workflowStatus === 'queued' ||
      (session?.id ? isCompacting(session.id) : false)
    );
  }, [workflowStatus, session?.id, isCompacting]);

  const isWorkflowActive =
    workflowStatus === 'busy' || workflowStatus === 'queued';
  const isCompactionOnly =
    !isWorkflowActive && Boolean(session?.id && isCompacting(session.id));
  const isPaused = workflowStatus === 'paused' && !isBusy;

  // #3862: the oldest Tier 1 queued prompt — the item Ctrl/⌘+Enter promotes
  // — and the platform-correct label used in the tooltip and a11y hints.
  const nextPromotableItem = useMemo(
    () => findNextPromotableItem(pendingQueue),
    [pendingQueue],
  );
  const promoteShortcutLabel = useMemo(() => getPromoteShortcutLabel(), []);

  const isSendDisabled = useMemo(() => {
    return (
      !hasContent ||
      isAttachmentLoading ||
      hasProcessingFiles ||
      isSessionLoading ||
      !isProxyReady
    );
  }, [
    hasContent,
    isAttachmentLoading,
    hasProcessingFiles,
    isSessionLoading,
    isProxyReady,
  ]);

  const inputPlaceholder = useMemo(() => {
    if (dragState !== 'none') {
      return dragState === 'valid'
        ? t('agent.input.placeholderDropValid')
        : t('agent.input.placeholderDropInvalid');
    }
    if (isAttachmentLoading) return t('agent.input.placeholderUploading');

    if (!isProxyReady) {
      return t('agent.input.placeholderWaitingMcp');
    }

    if (isBusy) {
      return t('agent.input.placeholderBusy');
    }
    return t('agent.input.placeholderDefault');
  }, [dragState, isBusy, isAttachmentLoading, isProxyReady, t]);

  useTextareaAutosize({
    textareaRef,
    value: input,
    maxHeight: COMPOSER_AUTOSIZE_MAX_HEIGHT_PX,
  });

  useEffect(() => {
    const previousWorkflowStatus = previousWorkflowStatusRef.current;
    previousWorkflowStatusRef.current = workflowStatus;

    if (
      session?.id &&
      workflowStatus === 'idle' &&
      previousWorkflowStatus !== 'idle'
    ) {
      void refreshScopedSkills();
    }
  }, [refreshScopedSkills, session?.id, workflowStatus]);

  const handleAgentInputChange = useCallback(
    (e: React.ChangeEvent<HTMLTextAreaElement>) => {
      setInput(e.target.value);
      onTokenInputChange(
        e.target.value,
        e.target.selectionStart ?? e.target.value.length,
      );
    },
    [setInput, onTokenInputChange],
  );

  const handleFocus = useCallback(() => {
    void refreshScopedSkills();
  }, [refreshScopedSkills]);

  const handleResume = useCallback(async () => {
    try {
      await resume();
    } catch (err) {
      logger.error('Failed to resume workflow:', err);
    }
  }, [resume]);

  // #3862: promote the oldest Tier 1 queued prompt to Tier 2 (immediate).
  // The context action rethrows without toasting, so the failure toast is
  // raised here; on success the backend re-emits PendingQueueUpdated and
  // `pendingQueue` refreshes itself.
  const handlePromoteNext = useCallback(async () => {
    if (promotingRef.current) {
      return;
    }
    const next = findNextPromotableItem(pendingQueue);
    if (!next) {
      return;
    }
    promotingRef.current = true;
    try {
      await setPendingPromptTier(next.message.id, 'immediate');
    } catch (err) {
      logger.error('Failed to promote queued prompt:', err);
      toast.error(t('agent.pendingQueue.tierUpdateFailed'));
    } finally {
      promotingRef.current = false;
    }
  }, [pendingQueue, setPendingPromptTier, t]);

  // Handle Enter/Shift+Enter for line breaks and submission
  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      // Let InputTokenDropdown handle navigation keys when dropdown is open
      if (
        stage.kind !== 'idle' &&
        (typeResults.length > 0 ||
          skillResults.length > 0 ||
          toolResults.length > 0 ||
          fileResults.length > 0 ||
          playbookResults.length > 0 ||
          commandResults.length > 0)
      ) {
        if (
          ['ArrowUp', 'ArrowDown', 'Enter', 'Tab', 'Escape'].includes(e.key)
        ) {
          return; // InputTokenDropdown's capture listener has priority
        }
      }
      // #3862: state-aware Ctrl/⌘+Enter. busy/queued promotes the oldest
      // Tier 1 queued prompt; paused submits an existing draft or resumes
      // an empty one; idle (and compaction-only) submits like plain Enter.
      if (
        e.key === 'Enter' &&
        (e.ctrlKey || e.metaKey) &&
        !e.shiftKey &&
        !e.altKey
      ) {
        // CJK IME: ignore while a composition session is active.
        if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) {
          return;
        }
        if (isWorkflowActive) {
          e.preventDefault();
          void handlePromoteNext();
          return;
        }
        if (isPaused) {
          e.preventDefault();
          if (hasContent) {
            // Submit through the same path Enter uses; when send is
            // disabled this is a no-op and must not fall through to resume.
            if (
              !isSendDisabled &&
              !isAttachmentLoading &&
              (input.trim() || attachedFiles.length > 0)
            ) {
              chatInputRef.current?.dispatchEvent(
                new Event('submit', { bubbles: true, cancelable: true }),
              );
            }
          } else {
            void handleResume();
          }
          return;
        }
        // idle / isCompactionOnly: fall through to the plain-Enter submit
        // below, which applies the same send guards.
      }
      if (e.key === 'Enter' && !e.shiftKey) {
        // CJK IME: do not submit while a composition session is active.
        if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) {
          return;
        }
        e.preventDefault();
        if (
          !isSendDisabled &&
          !isAttachmentLoading &&
          (input.trim() || attachedFiles.length > 0)
        ) {
          chatInputRef.current?.dispatchEvent(
            new Event('submit', { bubbles: true, cancelable: true }),
          );
        }
      }
    },
    [
      isSendDisabled,
      isAttachmentLoading,
      input,
      attachedFiles.length,
      stage.kind,
      typeResults.length,
      skillResults.length,
      toolResults.length,
      fileResults.length,
      playbookResults.length,
      commandResults.length,
      isWorkflowActive,
      isPaused,
      handlePromoteNext,
      handleResume,
    ],
  );

  const handleCancel = useCallback(async () => {
    if (pendingCancelRef.current) {
      return;
    }

    pendingCancelRef.current = true;
    setPendingCancel(true);
    try {
      const cancellationResult = await cancel();
      if (cancellationResult) {
        switch (cancellationResult.outcome) {
          case 'processStopped':
            toast.info(
              t('agent.input.cancelOutcome.processStopped', {
                count: cancellationResult.stoppedResources,
              }),
            );
            break;
          case 'workflowPaused':
            toast.info(t('agent.input.cancelOutcome.workflowPaused'));
            break;
          case 'noActiveWork':
            logger.info('Cancellation request found no active workflow');
            break;
        }
        logger.info('Cancellation request completed', cancellationResult);
      } else {
        logger.info('Cancellation request completed without outcome data');
      }
    } catch (err) {
      logger.error('Failed to cancel workflow:', err);
    } finally {
      pendingCancelRef.current = false;
      setPendingCancel(false);
    }
  }, [cancel, t]);

  useEffect(() => {
    const handleWindowKeyDown = (event: KeyboardEvent) => {
      if (
        event.key !== 'Escape' ||
        event.defaultPrevented ||
        pendingCancelRef.current
      ) {
        return;
      }

      // #3753: while editing a message and the workflow is idle, Escape
      // leaves edit mode like the banner's Cancel button. While a workflow
      // is active, Escape keeps its existing meaning (cancel the turn).
      const exitEditOnEscape = isEditingMessage && !isWorkflowActive;
      if (
        !exitEditOnEscape &&
        (!isWorkflowActive ||
          isCompactionOnly ||
          pendingApprovals.length > 0 ||
          Boolean(pendingUserPrompt))
      ) {
        return;
      }

      const target = event.target;
      if (
        target instanceof HTMLElement &&
        target !== textareaRef.current &&
        (target.isContentEditable ||
          ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName) ||
          target.closest('[role="dialog"], [role="alertdialog"]'))
      ) {
        return;
      }

      if (isDialogOpen()) {
        return;
      }

      event.preventDefault();
      if (exitEditOnEscape) {
        handleExitMessageEdit();
      } else {
        void handleCancel();
      }
    };

    window.addEventListener('keydown', handleWindowKeyDown);
    return () => window.removeEventListener('keydown', handleWindowKeyDown);
  }, [
    handleCancel,
    handleExitMessageEdit,
    isCompactionOnly,
    isEditingMessage,
    isWorkflowActive,
    pendingApprovals.length,
    pendingUserPrompt,
  ]);

  const { handlePaste } = useClipboardImage({
    input,
    setInput,
    onInputChange: onTokenInputChange,
    textareaRef,
    attachFiles,
  });

  // Drag-and-drop handlers
  useEffect(() => {
    const handler = (event: DragAndDropEvent, payload: DragAndDropPayload) => {
      if (event === 'drag-over') {
        const isValid = payload.paths ? validateFiles(payload.paths) : false;
        setDragState(isValid ? 'valid' : 'invalid');
      } else if (event === 'drop') {
        setDragState('none');
        if (payload.paths) {
          // Defer heavy file processing to unblock the UI thread
          // This ensures the visual drop state resets immediately
          const paths = payload.paths;
          setTimeout(() => {
            processFileDrop(paths);
          }, 0);
        }
      } else if (event === 'leave') {
        setDragState('none');
      }
    };

    const unsub = subscribe(chatInputRef, handler, { priority: 10 });
    return () => unsub();
  }, [subscribe, processFileDrop, validateFiles]);

  const removeAttachedFile = useCallback(
    (filename: string) => {
      const fileToRemove = attachedFiles.find(
        (f: AttachmentReference) => f.filename === filename,
      );
      if (fileToRemove) {
        removeFile(fileToRemove);
      }
    },
    [attachedFiles, removeFile],
  );

  const fileAttachmentFiles = useMemo(
    () =>
      attachedFiles.map((file: AttachmentReference) => ({
        name: file.filename,
        content: file.preview || '',
        status: file.status,
      })),
    [attachedFiles],
  );

  const handleRemoveFile = useCallback(
    (index: number) => {
      const file = attachedFiles[index];
      if (file) {
        removeAttachedFile(file.filename);
      }
    },
    [attachedFiles, removeAttachedFile],
  );

  const inputClassName = cn(
    'flex-1 resize-none transition-colors bg-transparent outline-none border-none py-3 px-2 text-sm leading-relaxed min-h-[44px] overflow-y-auto no-scrollbar',
  );

  const hasAttachedFiles = attachedFiles.length > 0;

  const formClassName = cn(
    'flex items-end gap-2 border border-border/40 bg-background/45 p-3 shadow-[0_20px_48px_-28px_rgba(0,0,0,0.55)] transition-all supports-[backdrop-filter]:bg-background/30 backdrop-blur-xl focus-within:ring-1 focus-within:ring-primary/20',
    hasAttachedFiles ? 'rounded-b-xl border-t-0' : 'rounded-xl',
    dragState === 'valid' && 'bg-success/5 border-success/50 shadow-success/10',
    dragState === 'invalid' &&
      'bg-destructive/5 border-destructive/50 shadow-destructive/10',
  );

  return (
    <div className="relative">
      {executionMode === 'yolo' && (
        <div
          className="mb-1 ml-auto flex w-fit items-center gap-1.5 rounded-full bg-amber-500/10 border border-amber-500/20 px-2.5 py-0.5 text-[11px] font-medium text-amber-600 dark:text-amber-400 select-none"
          data-testid="execution-mode-pill"
        >
          ⚡ {t('agent.chat.yoloModeActive')}
        </div>
      )}
      {executionMode === 'unsafe' && (
        <div
          className="mb-1 ml-auto flex w-fit items-center gap-1.5 rounded-full bg-indigo-500/10 border border-indigo-500/20 px-2.5 py-0.5 text-[11px] font-medium text-indigo-600 dark:text-indigo-400 select-none"
          data-testid="execution-mode-pill"
        >
          ⚡ {t('agent.chat.fullAutoModeActive')}
        </div>
      )}
      {tokenDropdownOpen && (
        <InputTokenDropdown
          mode={
            stage.kind === 'typing-type'
              ? { kind: 'types', items: typeResults }
              : stage.kind === 'typing-command'
                ? { kind: 'commands', items: commandResults }
                : stage.typeName === 'tool'
                  ? { kind: 'tools', items: toolResults }
                  : stage.typeName === 'file'
                    ? { kind: 'files', items: fileResults }
                    : stage.typeName === 'playbook'
                      ? { kind: 'playbooks', items: playbookResults }
                      : { kind: 'skills', items: skillResults }
          }
          onSelectType={(typeName) => {
            const cursorPos =
              textareaRef.current?.selectionStart ?? input.length;
            const newValue = onTypeSelect(typeName, input, cursorPos);
            setInput(newValue);
            requestAnimationFrame(() => {
              if (textareaRef.current) {
                const pos = newValue.length - (input.length - cursorPos);
                textareaRef.current.setSelectionRange(pos, pos);
                textareaRef.current.focus();
              }
            });
          }}
          onSelectArg={(arg) => {
            const cursorPos =
              textareaRef.current?.selectionStart ?? input.length;
            const newValue = onArgSelect(arg, input, cursorPos);
            setInput(newValue);
            requestAnimationFrame(() => {
              textareaRef.current?.focus();
            });
          }}
          onDismiss={onDismiss}
          onActiveIndexChange={setTokenActiveIndex}
        />
      )}
      <LayeredPendingQueue
        items={pendingQueue}
        onCancel={cancelPendingPrompt}
        onSetTier={setPendingPromptTier}
        disabled={isSessionLoading || !isProxyReady}
      />
      {isEditingMessage && (
        // #3753: edit-and-rerun banner. Sending replaces the edited message
        // and every later one and runs the agent again from there; Cancel
        // (or Escape) restores the composer text from before the edit.
        <div
          className="mb-1 flex items-center justify-between gap-2 rounded-lg border border-primary/25 bg-primary/5 px-3 py-1.5 text-xs text-foreground select-none"
          data-testid="message-edit-banner"
          role="status"
        >
          <span className="truncate">{t('agent.input.editingBanner')}</span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 shrink-0 px-2 text-xs"
            onClick={handleExitMessageEdit}
            data-testid="message-edit-cancel"
          >
            {t('agent.input.editingCancel')}
          </Button>
        </div>
      )}
      <form
        ref={chatInputRef}
        onSubmit={handleSubmit}
        className={formClassName}
        data-testid="agent-chat-input"
        data-drag-state={dragState}
      >
        <FileAttachment
          files={fileAttachmentFiles}
          onRemove={handleRemoveFile}
          onAdd={handleFileAttachment}
          compact={true}
          accept={AGENT_ATTACHMENT_PICKER_ACCEPT}
          maxFileSize={maxAttachmentSizeMB}
        />
        {isWorkflowActive && fileAttachmentFiles.length > 0 && (
          <span role="status" className="px-2 text-xs text-muted-foreground">
            {t('agent.input.busyAttachHint')}
          </span>
        )}
        {children}
        <textarea
          ref={textareaRef}
          value={input}
          onChange={handleAgentInputChange}
          onFocus={handleFocus}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          placeholder={inputPlaceholder}
          className={inputClassName}
          style={textareaStyle}
          autoComplete="off"
          spellCheck="false"
          rows={1}
          aria-label={t('agent.input.ariaLabel')}
          aria-expanded={tokenDropdownOpen}
          aria-controls={tokenDropdownOpen ? INPUT_TOKEN_LISTBOX_ID : undefined}
          aria-activedescendant={
            tokenDropdownOpen ? inputTokenOptionId(tokenActiveIndex) : undefined
          }
          aria-describedby={CHAT_INPUT_KEYBOARD_HINTS_ID}
        />
        <span id={CHAT_INPUT_KEYBOARD_HINTS_ID} className="sr-only">
          {t('agent.input.keyboardHints', {
            shortcut: promoteShortcutLabel,
          })}
        </span>
        {/* #3890 (FR-7): composer voice input. Click to record, click again
          to finish and send, Esc or the X to discard. Recording does not
          block typing or normal sends. */}
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className={cn(
                'mb-1 shrink-0',
                isVoiceRecording && 'text-destructive hover:bg-destructive/10',
              )}
              disabled={isMicDisabled && !isVoiceRecording}
              onClick={toggleVoiceRecording}
              aria-label={
                isVoiceRecording
                  ? t('agent.voice.stopAriaLabel')
                  : t('agent.voice.recordAriaLabel')
              }
              aria-pressed={isVoiceRecording}
              title={
                isVoiceRecording
                  ? t('agent.voice.stopTooltip')
                  : t('agent.voice.recordTooltip')
              }
              data-testid="agent-chat-input-voice-mic"
            >
              {isVoiceRecording ? (
                <Square className="h-4 w-4" />
              ) : (
                <Mic className="h-4 w-4" />
              )}
            </Button>
          </TooltipTrigger>
          <TooltipContent>
            {isVoiceRecording
              ? t('agent.voice.stopTooltip')
              : t('agent.voice.recordTooltip')}
          </TooltipContent>
        </Tooltip>
        {isVoiceRecording ? (
          <div
            className="mb-1 flex shrink-0 items-center gap-1"
            data-testid="voice-recording-indicator"
            role="status"
            aria-label={t('agent.voice.recordingStatus')}
          >
            <div className="flex h-4 items-center gap-[2px]" aria-hidden="true">
              {VOICE_LEVEL_BAR_VARIATION.map((variation, index) => (
                <span
                  key={index}
                  className="w-[3px] rounded-full bg-destructive"
                  style={{
                    height: `${Math.max(3, Math.round(voiceLevel * 16 * variation))}px`,
                  }}
                />
              ))}
            </div>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-6 w-6 text-destructive hover:bg-destructive/10"
                  onClick={cancelVoiceRecording}
                  aria-label={t('agent.voice.cancelAriaLabel')}
                  title={t('agent.voice.cancelTooltip')}
                  data-testid="agent-chat-input-voice-cancel"
                >
                  <X className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent>{t('agent.voice.cancelTooltip')}</TooltipContent>
            </Tooltip>
          </div>
        ) : null}
        {isBusy ? (
          <>
            {/* #3560: a visible click target to queue while busy. The send
              button is replaced by Cancel here, so mouse-only users had no
              way to act on the "Message will be queued" promise; this
              submits through the same form path Enter uses (busy → FIFO
              enqueue in AgentChatContext). */}
            <Tooltip>
              <TooltipTrigger asChild>
                <span
                  tabIndex={isSendDisabled ? 0 : undefined}
                  className={cn(
                    'relative inline-block rounded-md focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none mb-1 shrink-0',
                    isSendDisabled && 'cursor-not-allowed',
                  )}
                  aria-label={
                    isSendDisabled ? t('agent.input.queueAriaLabel') : undefined
                  }
                  aria-disabled={isSendDisabled ? true : undefined}
                  role={isSendDisabled ? 'button' : undefined}
                >
                  <Button
                    type="submit"
                    disabled={isSendDisabled}
                    size="icon"
                    className={cn(isSendDisabled && 'pointer-events-none')}
                    aria-label={t('agent.input.queueAriaLabel')}
                    title={t('agent.input.queueAriaLabel')}
                  >
                    <Send className="h-4 w-4" />
                  </Button>
                  {/* #3862: amber ⚡ micro-badge — a queued prompt can be
                    promoted to run next with Ctrl/⌘+Enter. Shown only while
                    a workflow is active and a Tier 1 item is waiting (not
                    during compaction-only, an empty queue, or an all-Tier-2
                    no-op state). */}
                  {isWorkflowActive && nextPromotableItem && (
                    <Zap
                      aria-hidden="true"
                      data-testid="promote-micro-badge"
                      className="pointer-events-none absolute -right-1 -top-1 h-3 w-3 text-amber-500 dark:text-amber-400"
                    />
                  )}
                </span>
              </TooltipTrigger>
              <TooltipContent>
                {t('agent.input.queueTooltip', {
                  shortcut: promoteShortcutLabel,
                })}
              </TooltipContent>
            </Tooltip>
            <Tooltip>
              <TooltipTrigger asChild>
                <span
                  tabIndex={pendingCancel ? 0 : undefined}
                  className={cn(
                    'inline-block rounded-md focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none mb-1 shrink-0 h-8 w-8',
                    pendingCancel && 'cursor-not-allowed',
                  )}
                  aria-label={
                    pendingCancel ? t('agent.input.cancelAriaLabel') : undefined
                  }
                  aria-disabled={pendingCancel ? true : undefined}
                  role={pendingCancel ? 'button' : undefined}
                >
                  <Button
                    type="button"
                    onClick={handleCancel}
                    variant="ghost"
                    size="icon"
                    className={cn(
                      'h-full w-full text-destructive hover:bg-destructive/10',
                      pendingCancel && 'pointer-events-none',
                    )}
                    disabled={pendingCancel}
                    aria-label={t('agent.input.cancelAriaLabel')}
                    title={t('agent.input.cancelAriaLabel')}
                  >
                    {pendingCancel ? (
                      <Loader2 className="h-4 w-4 animate-spin" />
                    ) : (
                      <Square className="h-4 w-4" />
                    )}
                  </Button>
                </span>
              </TooltipTrigger>
              <TooltipContent>
                {pendingCancel
                  ? t('agent.input.cancellingTooltip')
                  : t('agent.input.cancelTooltip')}
              </TooltipContent>
            </Tooltip>
          </>
        ) : isPaused ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                type="button"
                onClick={handleResume}
                variant="ghost"
                size="icon"
                className="mb-1 shrink-0"
                aria-label={t('agent.input.resumeAriaLabel')}
                title={t('agent.input.resumeAriaLabel')}
              >
                <Play className="h-4 w-4" />
              </Button>
            </TooltipTrigger>
            <TooltipContent>{t('agent.input.resumeTooltip')}</TooltipContent>
          </Tooltip>
        ) : (
          <Tooltip>
            <TooltipTrigger asChild>
              <span
                tabIndex={isSendDisabled ? 0 : undefined}
                className={cn(
                  'inline-block rounded-md focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none mb-1 shrink-0',
                  isSendDisabled && 'cursor-not-allowed',
                )}
                aria-label={
                  isSendDisabled ? t('agent.input.sendAriaLabel') : undefined
                }
                aria-disabled={isSendDisabled ? true : undefined}
                role={isSendDisabled ? 'button' : undefined}
              >
                <Button
                  type="submit"
                  disabled={isSendDisabled}
                  size="icon"
                  className={cn(isSendDisabled && 'pointer-events-none')}
                  aria-label={t('agent.input.sendAriaLabel')}
                  title={t('agent.input.sendAriaLabel')}
                >
                  {hasProcessingFiles ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    <Send className="h-4 w-4" />
                  )}
                </Button>
              </span>
            </TooltipTrigger>
            <TooltipContent>{t('agent.input.sendTooltip')}</TooltipContent>
          </Tooltip>
        )}
      </form>
      {pluginDialogProps.pendingInstall ? (
        <SkillsConflictDialog {...pluginDialogProps} />
      ) : null}
      <PluginUpdateNoticeDialog {...pluginUpdateNoticeProps} />
    </div>
  );
}
