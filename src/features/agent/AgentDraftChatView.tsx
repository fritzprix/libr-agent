import { useTranslation } from 'react-i18next';
import { useCallback, useState, useMemo, type CSSProperties } from 'react';
import { useNavigate } from 'react-router-dom';
import { toast } from 'sonner';

import {
  Button,
  FileAttachment,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui';
import { AgentDraftWorkspacePreviewPanel } from './components/AgentDraftWorkspacePreviewPanel';
import { AgentAttachedFilesBar } from './components/AgentAttachedFilesBar';
import AgentSessionHeader from './components/AgentSessionHeader';
import { DraftCapabilitiesSection } from './components/DraftCapabilitiesSection';
import { Send, Loader2, Bot, FolderOpen } from 'lucide-react';
import { useSettings } from '@/context/SettingsContext';
import { listConfiguredProviderGroups } from '@/lib/ai-service/configured-providers';
import { EditorProvider } from '@/context/EditorContext';
import { updateAssistant } from '@/lib/backend/assistants';
import { getLogger } from '@/lib/logger';
import { cn } from '@/lib/utils';
import type { Assistant } from '@/models/chat';
import AssistantEditor from '@/features/assistant/AssistantEditor';
import { InputTokenDropdown } from './components/InputTokenDropdown';
import { useAgentDraftChat } from './hooks/useAgentDraftChat';
import { useWorkspaceFiles } from './hooks/useWorkspaceFiles';
import { DockerErrorModal } from './components/DockerErrorModal';

import { AGENT_ATTACHMENT_PICKER_ACCEPT } from './lib/attachment-picker';
import { openDialog } from '@/lib/backend/dialog';
import { useTextareaAutosize } from '@/hooks/useTextareaAutosize';
import { useClipboardImage } from './hooks/useClipboardImage';

const logger = getLogger('AgentDraftChatView');

const textareaStyle = {
  msOverflowStyle: 'none',
  scrollbarWidth: 'none',
} as const;

function DraftChatInner() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { value: settings } = useSettings();
  const [toolsEditorOpen, setToolsEditorOpen] = useState(false);

  const hasConfiguredProviders = useMemo(
    () => listConfiguredProviderGroups(settings).length > 0,
    [settings],
  );

  const {
    assistant,
    setAssistant,
    isLoadingAssistant,
    input,
    setInput,
    isSubmitting,
    overrideModel,
    setOverrideModel,
    overrideProvider,
    setOverrideProvider,
    builtinServices,
    mcpServers,
    pendingFiles,
    workspaceOverride,
    setWorkspaceOverride,
    workspaceIsolation,
    setWorkspaceIsolation,
    dockerImage,
    setDockerImage,
    dragState,
    profileDragState,
    isAttachmentLoading,
    formRef,
    profileAreaRef,
    textareaRef,
    handleFileAdd,
    handleFileRemove,
    addFiles,
    handleSubmit,
    retryDraftSubmit,
    stage,
    typeResults,
    skillResults,
    onInputChange,
    onTypeSelect,
    onArgSelect,
    onDismiss,
    dockerError,
    setDockerError,
  } = useAgentDraftChat();

  const handleAssistantToolsSave = useCallback(
    async (updated: Assistant) => {
      try {
        const saved = await updateAssistant(updated);
        setAssistant(saved);
      } catch (error) {
        logger.error('Failed to save assistant tools from draft view', error);
        toast.error(
          t('agent.draft.failedToSaveTools', 'Failed to save assistant tools'),
        );
        throw error;
      }
    },
    [setAssistant, t],
  );

  const handleFormSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!hasConfiguredProviders) {
      toast.error(
        t('agent.draft.llmRequired', {
          defaultValue: 'AI 모델 제공자를 먼저 설정해야 합니다.',
        }),
        {
          action: {
            label: t('common.settings', { defaultValue: '설정' }),
            onClick: () => navigate('/settings?tab=ai-models'),
          },
        },
      );
      return;
    }
    handleSubmit(e);
  };

  const fileQuery =
    stage.kind === 'typing-arg' && stage.typeName === 'file'
      ? stage.query
      : null;
  const workspaceFileResults = useWorkspaceFiles(
    undefined,
    fileQuery,
    workspaceOverride,
  );

  useTextareaAutosize({
    textareaRef,
    value: input,
    maxHeight: 128,
  });

  const { handlePaste } = useClipboardImage({
    input,
    setInput,
    onInputChange,
    textareaRef,
    attachFiles: addFiles,
  });

  // #3619: pick the work location through the Tauri dialog (`openDialog`
  // honors the E2E picker override). The backend pre-registers the persisted
  // override at session creation (agent/lifecycle/creation.rs
  // `resolve_workspace_override`), so no `registerDroppedFiles` is needed.
  const handlePickWorkspace = useCallback(async () => {
    try {
      const result = await openDialog({
        directory: true,
        multiple: false,
        title: t('agent.workspace.selectDirectoryTitle'),
      });
      if (typeof result === 'string' && result) {
        setWorkspaceOverride(result);
      }
    } catch (err) {
      logger.error('Workspace picker dialog failed', err);
      toast.error(t('agent.workspace.setOverrideError'));
    }
  }, [t, setWorkspaceOverride]);

  if (isLoadingAssistant) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="h-8 w-8 animate-spin text-muted-foreground" />
      </div>
    );
  }

  if (!assistant) return null;

  // Synchronized placeholder logic from AgentChatInput
  const inputPlaceholder = (() => {
    if (dragState !== 'none') {
      return dragState === 'valid'
        ? t('agent.input.placeholderDropValid')
        : t('agent.input.placeholderDropInvalid');
    }
    if (isAttachmentLoading) return t('agent.input.placeholderUploading');
    return t('agent.input.placeholderDefault');
  })();

  const hasAttachedFiles = pendingFiles.length > 0;

  return (
    <EditorProvider
      key={assistant.id}
      initialValue={assistant}
      onFinalize={handleAssistantToolsSave}
    >
      <div className="flex h-full w-full overflow-hidden rounded-2xl border border-border/50 bg-background font-sans shadow-chat-surface">
        {/* Workspace Side Panel */}
        {workspaceOverride && (
          <AgentDraftWorkspacePreviewPanel
            workspacePath={workspaceOverride}
            workspaceIsolation={workspaceIsolation}
            setWorkspaceIsolation={setWorkspaceIsolation}
            dockerImage={dockerImage}
            setDockerImage={setDockerImage}
            onClear={() => setWorkspaceOverride(null)}
          />
        )}

        {/* Main Chat Area */}
        <div
          className="flex min-h-0 min-w-0 flex-1 flex-col"
          style={
            {
              '--agent-chat-composer-overlap': '64px',
            } as CSSProperties
          }
        >
          <AgentSessionHeader
            assistantName={`[${assistant.name}]`}
            assistantNameClassName="text-xs font-semibold text-primary"
            sessionName={t('agent.draft.newSession', 'New Session')}
            sessionNameClassName="max-w-xs truncate text-xs italic text-muted-foreground/80"
          />

          {/* Scrollable Content Area */}
          <div className="flex-1 overflow-y-auto no-scrollbar relative">
            <div
              ref={profileAreaRef}
              className={cn(
                'min-h-full p-8 pb-32 flex flex-col items-center justify-center text-center gap-10 transition-all duration-500',
                profileDragState === 'valid' &&
                  'bg-primary/5 ring-2 ring-primary/30 ring-inset',
                profileDragState === 'invalid' &&
                  'bg-destructive/10 ring-2 ring-destructive/30 ring-inset',
              )}
            >
              {/* Identity Section */}
              <div className="flex flex-col items-center space-y-6 animate-in fade-in zoom-in duration-700">
                <div className="w-24 h-24 bg-primary/10 rounded-[1.5rem] flex items-center justify-center shadow-xl ring-1 ring-primary/20 transition-transform hover:scale-105 duration-300">
                  <Bot className="w-12 h-12 text-primary" />
                </div>
                <div className="space-y-3 max-w-xl">
                  <h1 className="text-4xl font-bold tracking-tight text-foreground">
                    {assistant.name}
                  </h1>
                  {assistant.description && (
                    <p className="text-muted-foreground text-base leading-relaxed max-w-md mx-auto font-sans">
                      {assistant.description}
                    </p>
                  )}
                </div>
              </div>

              {/* Workspace State / Drop Zone (#3619): a visible pick button
                  with the drag-and-drop hint as secondary text; the zone keeps
                  the primary highlight while a valid folder is dragged over. */}
              {!workspaceOverride && (
                <div
                  className={cn(
                    'flex flex-col items-center gap-1.5 font-sans transition-all duration-300 border border-dashed rounded-2xl px-6 py-3 bg-background/50 backdrop-blur-sm shadow-sm',
                    profileDragState === 'valid'
                      ? 'opacity-100 border-primary/50 bg-primary/5 scale-105'
                      : 'opacity-70 border-border hover:opacity-100',
                  )}
                >
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    data-testid="workspace-pick-button"
                    onClick={() => void handlePickWorkspace()}
                    className="gap-2"
                  >
                    <FolderOpen className="h-4 w-4" />
                    {t('agent.workspace.pickLocation')}
                  </Button>
                  <span
                    className={cn(
                      'text-[11px] uppercase tracking-wider',
                      profileDragState === 'valid'
                        ? 'font-bold text-primary'
                        : 'text-muted-foreground',
                    )}
                  >
                    {t('agent.workspace.dropFolderHint')}
                  </span>
                </div>
              )}

              <DraftCapabilitiesSection
                assistant={assistant}
                builtinServices={builtinServices}
                mcpServers={mcpServers}
                currentModel={
                  overrideModel ?? settings?.preferredModel?.model ?? 'gpt-4'
                }
                currentProvider={
                  overrideProvider ??
                  settings?.preferredModel?.provider ??
                  'openai'
                }
                onConfigUpdate={(model, provider) => {
                  setOverrideModel(model);
                  setOverrideProvider(provider);
                }}
                workspaceIsolation={workspaceIsolation}
                setWorkspaceIsolation={setWorkspaceIsolation}
                dockerImage={dockerImage}
                setDockerImage={setDockerImage}
                workspaceOverride={workspaceOverride}
                onAddTools={() => setToolsEditorOpen(true)}
              />
            </div>
          </div>

          <div className="relative shrink-0 px-4 pb-4">
            <div
              aria-hidden="true"
              style={{ height: 'var(--agent-chat-composer-overlap, 64px)' }}
            />
            <div
              className="relative z-10"
              style={{
                marginTop:
                  'calc(var(--agent-chat-composer-overlap, 64px) * -1)',
              }}
            >
              <div className="pointer-events-none absolute inset-x-0 -top-12 h-32 bg-gradient-to-t from-background/80 via-background/28 to-transparent" />
              <div className="pointer-events-auto mx-auto w-full max-w-5xl">
                {/* Attached Files List - Mirrored from AgentChatAttachedFiles */}
                {hasAttachedFiles && (
                  <AgentAttachedFilesBar
                    files={pendingFiles.map((file, index) => ({
                      id: `${file.name}-${index}`,
                      name: file.name,
                      onRemove: () => handleFileRemove(index),
                    }))}
                    title={t('agent.draft.attachedFiles', 'Attached Files:')}
                  />
                )}

                {/* Input Form - Exact match for AgentChatInput formClassName */}
                <div className="relative group">
                  {stage.kind !== 'idle' &&
                    (typeResults.length > 0 ||
                      skillResults.length > 0 ||
                      workspaceFileResults.length > 0) && (
                      <InputTokenDropdown
                        mode={
                          stage.kind === 'typing-type'
                            ? { kind: 'types', items: typeResults }
                            : stage.kind === 'typing-arg' &&
                                stage.typeName === 'file'
                              ? { kind: 'files', items: workspaceFileResults }
                              : { kind: 'skills', items: skillResults }
                        }
                        onSelectType={(typeName) => {
                          const cursorPos =
                            textareaRef.current?.selectionStart ?? input.length;
                          const newValue = onTypeSelect(
                            typeName,
                            input,
                            cursorPos,
                          );
                          setInput(newValue);
                          requestAnimationFrame(() => {
                            if (textareaRef.current) {
                              const pos =
                                newValue.length - (input.length - cursorPos);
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
                          requestAnimationFrame(() =>
                            textareaRef.current?.focus(),
                          );
                        }}
                        onDismiss={onDismiss}
                      />
                    )}

                  <form
                    ref={formRef}
                    onSubmit={handleFormSubmit}
                    className={cn(
                      'flex items-end gap-2 bg-background/60 backdrop-blur-md p-3 border border-border/50 shadow-2xl focus-within:ring-1 focus-within:ring-primary/20 transition-all duration-300',
                      hasAttachedFiles
                        ? 'rounded-b-xl border-t-0'
                        : 'rounded-xl',
                      dragState === 'valid' &&
                        'bg-success/5 border-success/50 shadow-success/10',
                      dragState === 'invalid' &&
                        'bg-destructive/5 border-destructive/50 shadow-destructive/10',
                    )}
                  >
                    <FileAttachment
                      files={pendingFiles.map((file) => ({
                        name: file.name,
                        content: '',
                      }))}
                      onAdd={handleFileAdd}
                      compact={true}
                      disabled={isSubmitting || isAttachmentLoading}
                      showFileCount={false}
                      accept={AGENT_ATTACHMENT_PICKER_ACCEPT}
                      buttonClassName="mb-1 h-8 w-8 hover:text-primary hover:bg-primary/5 transition-colors"
                    />

                    <textarea
                      ref={textareaRef}
                      value={input}
                      onChange={(e) => {
                        setInput(e.target.value);
                        onInputChange(
                          e.target.value,
                          e.target.selectionStart ?? e.target.value.length,
                        );
                      }}
                      onPaste={handlePaste}
                      placeholder={inputPlaceholder}
                      rows={1}
                      autoComplete="off"
                      spellCheck="false"
                      style={textareaStyle}
                      className="flex-1 resize-none bg-transparent outline-none border-none py-3 px-2 text-sm leading-relaxed max-h-32 min-h-[44px] overflow-y-auto no-scrollbar transition-colors"
                      onKeyDown={(e) => {
                        if (
                          stage.kind !== 'idle' &&
                          (typeResults.length > 0 ||
                            skillResults.length > 0 ||
                            workspaceFileResults.length > 0) &&
                          [
                            'ArrowUp',
                            'ArrowDown',
                            'Enter',
                            'Tab',
                            'Escape',
                          ].includes(e.key)
                        ) {
                          return;
                        }

                        if (e.key === 'Enter' && !e.shiftKey) {
                          e.preventDefault();
                          if (!hasConfiguredProviders) {
                            toast.error(
                              t('agent.draft.llmRequired', {
                                defaultValue:
                                  'AI 모델 제공자를 먼저 설정해야 합니다.',
                              }),
                              {
                                action: {
                                  label: t('common.settings', {
                                    defaultValue: '설정',
                                  }),
                                  onClick: () =>
                                    navigate('/settings?tab=ai-models'),
                                },
                              },
                            );
                            return;
                          }
                          if (
                            !isAttachmentLoading &&
                            (input.trim() || hasAttachedFiles)
                          ) {
                            handleSubmit(e);
                          }
                        }
                      }}
                      disabled={isSubmitting || isAttachmentLoading}
                    />

                    <Tooltip>
                      <TooltipTrigger asChild>
                        <span
                          tabIndex={
                            (!input.trim() && !hasAttachedFiles) ||
                            isSubmitting ||
                            isAttachmentLoading
                              ? 0
                              : undefined
                          }
                          className={cn(
                            'inline-block rounded-md focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none mb-1 shrink-0',
                            ((!input.trim() && !hasAttachedFiles) ||
                              isSubmitting ||
                              isAttachmentLoading) &&
                              'cursor-not-allowed',
                          )}
                          aria-label={
                            (!input.trim() && !hasAttachedFiles) ||
                            isSubmitting ||
                            isAttachmentLoading
                              ? t('agent.input.sendAriaLabel', 'Send message')
                              : undefined
                          }
                          aria-disabled={
                            (!input.trim() && !hasAttachedFiles) ||
                            isSubmitting ||
                            isAttachmentLoading
                              ? true
                              : undefined
                          }
                          role={
                            (!input.trim() && !hasAttachedFiles) ||
                            isSubmitting ||
                            isAttachmentLoading
                              ? 'button'
                              : undefined
                          }
                        >
                          <Button
                            type="submit"
                            disabled={
                              (!input.trim() && !hasAttachedFiles) ||
                              isSubmitting ||
                              isAttachmentLoading
                            }
                            onClick={(e) => {
                              if (!hasConfiguredProviders) {
                                e.preventDefault();
                                toast.error(
                                  t('agent.draft.llmRequired', {
                                    defaultValue:
                                      'AI 모델 제공자를 먼저 설정해야 합니다.',
                                  }),
                                  {
                                    action: {
                                      label: t('common.settings', {
                                        defaultValue: '설정',
                                      }),
                                      onClick: () =>
                                        navigate('/settings?tab=ai-models'),
                                    },
                                  },
                                );
                              }
                            }}
                            size="icon"
                            className={cn(
                              'shadow-lg transition-all active:scale-95',
                              ((!input.trim() && !hasAttachedFiles) ||
                                isSubmitting ||
                                isAttachmentLoading) &&
                                'pointer-events-none',
                            )}
                            aria-label={t(
                              'agent.input.sendAriaLabel',
                              'Send message',
                            )}
                          >
                            {isSubmitting || isAttachmentLoading ? (
                              <Loader2 className="animate-spin h-4 w-4" />
                            ) : (
                              <Send className="h-4 w-4" />
                            )}
                          </Button>
                        </span>
                      </TooltipTrigger>
                      <TooltipContent>
                        {!hasConfiguredProviders
                          ? t('agent.draft.llmRequired', {
                              defaultValue:
                                'AI 모델 제공자를 먼저 설정해야 합니다.',
                            })
                          : t('agent.input.sendTooltip', 'Send')}
                      </TooltipContent>
                    </Tooltip>
                  </form>
                </div>
              </div>
            </div>
          </div>
        </div>
        <DockerErrorModal
          isOpen={!!dockerError}
          onClose={() => setDockerError(null)}
          onRetry={() => {
            void retryDraftSubmit();
          }}
          onRunInHostMode={() => {
            void retryDraftSubmit('host');
          }}
          errorDetails={dockerError?.message}
          notInstalled={dockerError?.kind === 'not-installed'}
        />
        <AssistantEditor.Dialog
          open={toolsEditorOpen}
          onOpenChange={setToolsEditorOpen}
          initialTab="tools"
        />
      </div>
    </EditorProvider>
  );
}

export default function AgentDraftChatView() {
  return <DraftChatInner />;
}
