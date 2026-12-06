import {
  useState,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  lazy,
  Suspense,
} from 'react';
import { useNavigate, Link, useSearchParams } from 'react-router-dom';
import { useTranslation } from 'react-i18next';
import {
  AlertCircle,
  RefreshCw,
  RotateCcw,
  Settings,
  Sparkles,
  Wrench,
  X,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Badge } from '@/components/ui/badge';
import { useAgentSessionListActions } from '@/context/AgentSessionListContext';
import { AssistantSelectionCard } from './components/AssistantSelectionCard';
import { getLogger } from '@/lib/logger';
import { toast } from 'sonner';
import { getPlaybook } from '@/lib/backend/playbooks';
import { getAssistant, type AssistantSummary } from '@/lib/backend/assistants';
import { getSession } from '@/lib/backend/session-crud';
import { restartApp } from '@/lib/backend/utils';
import { resolvePlaybookLaunchTarget } from '@/features/playbook/launchTarget';
import { playbookStartToastId } from './playbookStartFeedback';
import { useAssistantSummaries } from './hooks/useAssistantSummaries';
import { useRuntimeReadiness } from './hooks/useRuntimeReadiness';
import {
  APP_WIZARD_ONBOARDING_PROMPT,
  navigateToAppWizard,
} from './utils/openAppWizard';
import { useSettings } from '@/hooks/use-settings';
import { listConfiguredProviderGroups } from '@/lib/ai-service/configured-providers';
import {
  dismissSpotlight,
  HubHintCard,
  loadSpotlightState,
  markReleaseSeen,
  pickHubHint,
  pickReleaseSpotlights,
  ReleaseSpotlightCard,
  rotateHubHint,
  runSpotlightCta,
  type Spotlight,
  type SpotlightState,
} from '@/features/spotlight';

const RUNTIME_DISMISSED_KEY = 'libragent:runtime:onboarding-dismissed';

const MorningBriefingWalkthroughDialog = lazy(() =>
  import('@/features/recipes').then((m) => ({
    default: m.MorningBriefingWalkthroughDialog,
  })),
);

const logger = getLogger('AgentChatStartView');

type PlaybookMatch = {
  assistant: AssistantSummary;
  playbook: NonNullable<Awaited<ReturnType<typeof getPlaybook>>>;
};

async function findPlaybookMatch(
  playbookId: string,
  assistants: AssistantSummary[],
): Promise<PlaybookMatch | null> {
  const playbookChecks = assistants.map(async (assistant) => {
    try {
      const playbook = await getPlaybook(playbookId, assistant.id);
      return playbook ? { assistant, playbook } : null;
    } catch {
      return null;
    }
  });

  const matches = await Promise.all(playbookChecks);
  return (
    matches.find((match): match is PlaybookMatch => match !== null) ?? null
  );
}

/**
 * Agent Chat Start View – Hub Layout
 *
 * Clean, centered assistant picker. History has moved to the sidebar
 * and the dedicated History page. No session history panel here.
 *
 * Assistants are grouped into:
 *  - Built-in Assistants  (deletionProtected === true)
 *  - My Assistants        (deletionProtected === false), shown only if any exist.
 */
export default function AgentChatStartView() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { value: settings } = useSettings();
  const { assistants, loading, error } = useAssistantSummaries();
  const { createSession } = useAgentSessionListActions();
  const [isCreating, setIsCreating] = useState(false);
  const [startingAssistantId, setStartingAssistantId] = useState<string | null>(
    null,
  );
  const [walkthroughOpen, setWalkthroughOpen] = useState(false);
  const [isOpeningWizard, setIsOpeningWizard] = useState(false);
  const [isRestarting, setIsRestarting] = useState(false);
  const [searchParams] = useSearchParams();
  const processingPlaybookRef = useRef(false);
  const playbookId = searchParams.get('playbookId');
  const {
    isNpxReady,
    loading: runtimeLoading,
    refresh: refreshRuntime,
  } = useRuntimeReadiness();

  const [isRecipeDismissed, setIsRecipeDismissed] = useState(() => {
    if (typeof window === 'undefined') return false;
    try {
      return (
        localStorage.getItem('libragent:morning-briefing:completed') ===
          'true' ||
        localStorage.getItem('libragent:morning-briefing:dismissed') === 'true'
      );
    } catch {
      return false;
    }
  });

  const [isRuntimeDismissed, setIsRuntimeDismissed] = useState(() => {
    if (typeof window === 'undefined') return false;
    try {
      return localStorage.getItem(RUNTIME_DISMISSED_KEY) === 'true';
    } catch {
      return false;
    }
  });

  const hasConfiguredProviders = useMemo(
    () => listConfiguredProviderGroups(settings).length > 0,
    [settings],
  );

  const showRuntimeBanner =
    hasConfiguredProviders &&
    !runtimeLoading &&
    !isNpxReady &&
    !isRuntimeDismissed;

  const isRecipeVisible =
    hasConfiguredProviders &&
    !runtimeLoading &&
    isNpxReady &&
    !isRecipeDismissed;

  const [spotlightState, setSpotlightState] = useState<SpotlightState>(() =>
    loadSpotlightState(),
  );

  const tipsEnabled = settings.display?.showFeatureTips !== false;
  const setupBlocking =
    !hasConfiguredProviders || showRuntimeBanner || runtimeLoading;

  const releaseItems = useMemo(() => {
    if (!tipsEnabled || setupBlocking) {
      return [];
    }
    return pickReleaseSpotlights(spotlightState, __APP_VERSION__);
  }, [setupBlocking, spotlightState, tipsEnabled]);

  const showReleaseSpotlight = releaseItems.length > 0;

  const hubHint = useMemo(() => {
    if (!tipsEnabled || setupBlocking || showReleaseSpotlight) {
      return null;
    }
    return pickHubHint(spotlightState);
  }, [setupBlocking, showReleaseSpotlight, spotlightState, tipsEnabled]);

  const handleSpotlightCta = useCallback(
    async (tip: Spotlight) => {
      try {
        const result = await runSpotlightCta(tip, { t });
        if (result.successMessage) {
          toast.success(result.successMessage);
        }
        const dismissId = result.dismissTipId;
        if (dismissId) {
          setSpotlightState((prev) => dismissSpotlight(prev, dismissId));
        }
        navigate(result.path);
      } catch (error) {
        const message =
          error instanceof Error
            ? error.message
            : t('scheduledTasks.setupKnowledgeDistill.failed', {
                defaultValue: 'Could not create the scheduled task.',
              });
        toast.error(message);
      }
    },
    [navigate, t],
  );

  const handleDismissRelease = useCallback(() => {
    setSpotlightState((prev) => markReleaseSeen(prev, __APP_VERSION__));
  }, []);

  const handleHideHubHint = useCallback(() => {
    if (!hubHint) {
      return;
    }
    setSpotlightState((prev) => dismissSpotlight(prev, hubHint.id));
  }, [hubHint]);

  const handleNextHubHint = useCallback(() => {
    setSpotlightState((prev) => rotateHubHint(prev));
  }, []);

  const handleDismissRecipe = () => {
    try {
      localStorage.setItem('libragent:morning-briefing:dismissed', 'true');
    } catch (e) {
      logger.warn('Failed to set recipe dismissal flag in localStorage', e);
    }
    setIsRecipeDismissed(true);
  };

  const handleDismissRuntime = () => {
    try {
      localStorage.setItem(RUNTIME_DISMISSED_KEY, 'true');
    } catch (e) {
      logger.warn('Failed to set runtime dismissal flag in localStorage', e);
    }
    setIsRuntimeDismissed(true);
  };

  const handleOpenAppWizard = useCallback(async () => {
    setIsOpeningWizard(true);
    try {
      await navigateToAppWizard(navigate, {
        prompt: t('onboarding.appWizardPrompt', {
          defaultValue: APP_WIZARD_ONBOARDING_PROMPT,
        }),
        t: (key, defaultValue) => t(key, { defaultValue }),
      });
    } catch (error) {
      logger.error('Failed to open App Wizard from hub', error);
    } finally {
      setIsOpeningWizard(false);
    }
  }, [navigate, t]);

  const handleRestartApp = useCallback(async () => {
    setIsRestarting(true);
    try {
      await restartApp();
    } catch (error) {
      logger.warn('App restart failed', error);
      const message = error instanceof Error ? error.message : String(error);
      toast.error(
        t('agent.start.restartFailed', {
          message,
          defaultValue: message,
        }),
      );
      setIsRestarting(false);
    }
  }, [t]);

  // Handle Playbook Auto-Start
  useEffect(() => {
    if (
      !playbookId ||
      processingPlaybookRef.current ||
      assistants.length === 0
    ) {
      return;
    }

    const toastId = playbookStartToastId(playbookId);

    const initPlaybookSession = async () => {
      try {
        processingPlaybookRef.current = true;
        setIsCreating(true);
        logger.info('Auto-starting playbook session', { playbookId });

        toast.loading(t('agent.start.preparingPlaybook'), { id: toastId });

        const match = await findPlaybookMatch(playbookId, assistants);

        if (!match) {
          toast.error(t('agent.start.playbookNotFound'), { id: toastId });
          return;
        }

        const { assistant: targetAssistant, playbook } = match;
        const fullAssistant = await getAssistant(targetAssistant.id);

        if (!fullAssistant) {
          toast.error(t('agent.start.assistantNotFound'), { id: toastId });
          return;
        }

        const launch = await resolvePlaybookLaunchTarget(
          playbook,
          async (sessionRef) => {
            // Backend agent_get_session resolves legacy short / session- refs.
            const session = await getSession(sessionRef);
            return session?.id ?? null;
          },
        );

        if (launch.kind === 'pinned') {
          // Keep the same toast id so AgentChatView can continue the feedback
          // without a silent gap after navigation.
          toast.loading(t('agent.chat.startingPlaybookWorkflow'), {
            id: toastId,
          });
          logger.info('Opening pinned playbook session', {
            playbookId,
            sessionId: launch.sessionId,
          });
          navigate(`/agent/${launch.sessionId}?playbookId=${playbookId}`);
          return;
        }

        if (launch.reason === 'session-missing') {
          toast.warning(t('agent.start.pinnedSessionMissing'));
        }

        toast.loading(
          t('agent.start.startingPlaybook', { goal: playbook.goal }),
          { id: toastId },
        );

        const session = await createSession({
          assistant: fullAssistant,
          name: playbook.goal,
        });

        // Leave loading toast for AgentChatView (same id) after navigation.
        toast.loading(t('agent.chat.startingPlaybookWorkflow'), {
          id: toastId,
        });
        navigate(`/agent/${session.id}?playbookId=${playbookId}`);
      } catch (error) {
        toast.error(t('agent.start.failedToStartPlaybookSession'), {
          id: toastId,
        });
        logger.error('Failed to start playbook session', error);
      } finally {
        processingPlaybookRef.current = false;
        setIsCreating(false);
      }
    };

    void initPlaybookSession();
  }, [assistants, createSession, navigate, playbookId, t]);

  const handleAssistantSelect = useCallback(
    (assistantId: string) => {
      setStartingAssistantId(assistantId);
      navigate(`/agent/draft?assistantId=${assistantId}`);
    },
    [navigate],
  );

  const handleStartSelection = useCallback(
    (assistantId: string) => {
      setIsCreating(true);
      handleAssistantSelect(assistantId);
    },
    [handleAssistantSelect],
  );

  const { builtinAssistants, customAssistants } = useMemo(() => {
    const builtin: AssistantSummary[] = [];
    const custom: AssistantSummary[] = [];

    for (const assistant of assistants) {
      if (assistant.deletionProtected) {
        builtin.push(assistant);
      } else {
        custom.push(assistant);
      }
    }

    return {
      builtinAssistants: builtin,
      customAssistants: custom,
    };
  }, [assistants]);

  const renderGrid = (list: AssistantSummary[]) => (
    <ul className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3 list-none">
      {list.map((assistant) => {
        const isThisStarting = startingAssistantId === assistant.id;
        return (
          <li key={assistant.id}>
            <AssistantSelectionCard
              assistant={assistant}
              isStarting={isThisStarting}
              disabled={isCreating}
              onSelect={handleStartSelection}
            />
          </li>
        );
      })}
    </ul>
  );

  return (
    <main className="h-full w-full flex flex-col items-center overflow-y-auto no-scrollbar bg-background/50">
      <div className="w-full max-w-5xl px-8 py-20 flex flex-col gap-16">
        {/* Hero Header */}
        <div className="text-center space-y-4 animate-in fade-in slide-in-from-top-4 duration-700">
          <h1 className="text-4xl font-bold tracking-tight text-foreground sm:text-5xl">
            {t('agent.start.heroTitle')}
          </h1>
          <p className="text-muted-foreground text-lg max-w-2xl mx-auto font-sans">
            {t('agent.start.heroSubtitle')}
          </p>
        </div>

        {/* Step 1: LLM provider */}
        {!hasConfiguredProviders && (
          <div
            data-testid="onboarding-banner"
            className="flex flex-col sm:flex-row items-start sm:items-center justify-between gap-4 rounded-xl border border-amber-500/30 bg-amber-500/10 p-5 text-card-foreground shadow-sm dark:border-amber-400/30 dark:bg-amber-400/10 animate-in fade-in slide-in-from-top-2 duration-500"
          >
            <div className="flex items-start gap-3">
              <AlertCircle className="h-5 w-5 shrink-0 text-amber-500 dark:text-amber-400 mt-0.5" />
              <div className="space-y-1">
                <h3 className="text-sm font-semibold text-foreground">
                  {t('agent.start.onboardingBannerTitle', {
                    defaultValue: 'AI Model Configuration Required',
                  })}
                </h3>
                <p className="text-xs text-muted-foreground">
                  {t('agent.start.onboardingBannerDesc', {
                    defaultValue:
                      'To start using agent sessions, please configure an AI model provider (OpenAI, Anthropic, Ollama, etc.) first.',
                  })}
                </p>
              </div>
            </div>
            <Button
              onClick={() => navigate('/settings?tab=ai-models')}
              size="sm"
              className="shrink-0 gap-1.5 self-end sm:self-center"
            >
              <Settings className="h-4 w-4" />
              {t('agent.start.goToSettings', {
                defaultValue: 'Configure AI Model',
              })}
            </Button>
          </div>
        )}

        {/* Step 2: Runtime environment (App Wizard) */}
        {showRuntimeBanner ? (
          <div
            data-testid="runtime-onboarding-banner"
            className="relative flex flex-col gap-4 rounded-xl border border-sky-500/30 bg-sky-500/10 p-5 text-card-foreground shadow-sm dark:border-sky-400/30 dark:bg-sky-400/10 animate-in fade-in slide-in-from-top-2 duration-500"
          >
            <Button
              variant="ghost"
              size="icon"
              data-testid="dismiss-runtime-button"
              className="absolute top-2 right-2 h-7 w-7 text-muted-foreground hover:text-foreground"
              aria-label={t('agent.start.dismissRuntime', {
                defaultValue: 'Dismiss runtime notice',
              })}
              onClick={handleDismissRuntime}
            >
              <X className="h-4 w-4" />
            </Button>
            <div className="flex items-start gap-3 pr-8">
              <Wrench className="h-5 w-5 shrink-0 text-sky-600 dark:text-sky-400 mt-0.5" />
              <div className="space-y-1">
                <h3 className="text-sm font-semibold text-foreground">
                  {t('agent.start.runtimeBannerTitle', {
                    defaultValue: 'Runtime environment setup (Node.js / npx)',
                  })}
                </h3>
                <p className="text-xs text-muted-foreground">
                  {t('agent.start.runtimeBannerDesc', {
                    defaultValue:
                      'Node.js is required to use extended MCP servers (npx). Install it with App Wizard, then restart the app so the PATH change takes effect.',
                  })}
                </p>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2 self-end sm:self-start">
              <Button
                onClick={() => {
                  handleOpenAppWizard().catch((error: unknown) => {
                    logger.error('Open App Wizard failed', error);
                  });
                }}
                size="sm"
                className="gap-1.5"
                disabled={isOpeningWizard}
              >
                <Wrench className="h-4 w-4" />
                {t('agent.start.openAppWizard', {
                  defaultValue: 'Open App Wizard',
                })}
              </Button>
              <Button
                variant="outline"
                size="sm"
                className="gap-1.5"
                onClick={() => {
                  refreshRuntime().catch((error: unknown) => {
                    logger.error('Runtime recheck failed', error);
                  });
                }}
              >
                <RefreshCw className="h-4 w-4" />
                {t('agent.start.recheckRuntime', {
                  defaultValue: 'Recheck',
                })}
              </Button>
              <Button
                variant="outline"
                size="sm"
                className="gap-1.5"
                onClick={() => {
                  handleRestartApp().catch((error: unknown) => {
                    logger.error('App restart failed', error);
                  });
                }}
                disabled={isRestarting}
              >
                <RotateCcw className="h-4 w-4" />
                {t('agent.start.restartApp', {
                  defaultValue: 'Restart app',
                })}
              </Button>
            </div>
          </div>
        ) : null}

        {showReleaseSpotlight ? (
          <ReleaseSpotlightCard
            appVersion={__APP_VERSION__}
            items={releaseItems}
            onCta={handleSpotlightCta}
            onDismissAll={handleDismissRelease}
          />
        ) : null}

        {hubHint ? (
          <HubHintCard
            tip={hubHint}
            onCta={handleSpotlightCta}
            onNext={handleNextHubHint}
            onHide={handleHideHubHint}
          />
        ) : null}

        {/* Step 3: Featured Recipe Card (only after LLM + runtime) */}
        {isRecipeVisible && (
          <div
            data-testid="featured-recipe-card"
            className="relative flex flex-col sm:flex-row items-start sm:items-center justify-between gap-4 rounded-xl border border-primary/20 bg-primary/5 p-5 text-card-foreground shadow-sm animate-in fade-in slide-in-from-top-2 duration-500"
          >
            <Button
              variant="ghost"
              size="icon"
              data-testid="dismiss-recipe-button"
              className="absolute top-2 right-2 h-7 w-7 text-muted-foreground hover:text-foreground"
              aria-label={t('agent.start.dismissRecipe', {
                defaultValue: 'Dismiss featured recipe',
              })}
              onClick={handleDismissRecipe}
            >
              <X className="h-4 w-4" />
            </Button>
            <div className="flex items-start gap-3 pr-8 sm:pr-0">
              <div className="rounded-lg bg-primary/10 p-2.5 text-primary shrink-0 mt-0.5">
                <Sparkles className="h-5 w-5" />
              </div>
              <div className="space-y-1">
                <div className="flex items-center gap-2">
                  <h3 className="text-sm font-semibold text-foreground">
                    {t(
                      'agent.start.featuredRecipeTitle',
                      '🌅 5분 만에 만드는 나만의 모닝 브리핑 비서',
                    )}
                  </h3>
                  <Badge
                    variant="default"
                    className="text-[10px] px-1.5 py-0 h-4 bg-primary/80"
                  >
                    YOLO
                  </Badge>
                </div>
                <p className="text-xs text-muted-foreground">
                  {t(
                    'agent.start.featuredRecipeDesc',
                    'Hacker News의 테크 트렌드와 Yahoo Finance 실시간 지표를 결합해 매일 아침 브리핑합니다.',
                  )}
                </p>
              </div>
            </div>
            <Button
              onClick={() => setWalkthroughOpen(true)}
              size="sm"
              className="shrink-0 gap-1.5 self-end sm:self-center"
            >
              {t('agent.start.startWalkthrough', 'Start Guided Walkthrough')}
            </Button>
          </div>
        )}

        {/* Built-in Assistants */}
        {builtinAssistants.length > 0 && (
          <section
            aria-labelledby="builtin-heading"
            className="animate-in fade-in slide-in-from-bottom-4 duration-700 delay-150"
          >
            <h2
              id="builtin-heading"
              className="text-[10px] font-bold uppercase tracking-[0.2em] text-muted-foreground/60 mb-6 font-sans ml-1"
            >
              {t('agent.start.builtinAssistants')}
            </h2>
            {renderGrid(builtinAssistants)}
          </section>
        )}

        {/* My Assistants */}
        {customAssistants.length > 0 && (
          <section
            aria-labelledby="custom-heading"
            className="animate-in fade-in slide-in-from-bottom-4 duration-700 delay-300"
          >
            <h2
              id="custom-heading"
              className="text-[10px] font-bold uppercase tracking-[0.2em] text-muted-foreground/60 mb-6 font-sans ml-1"
            >
              {t('agent.start.myAssistants')}
            </h2>
            {renderGrid(customAssistants)}
          </section>
        )}

        {/* Empty state */}
        {loading && (
          <div className="text-center text-muted-foreground py-16">
            <p className="text-sm">{t('common.loading')}</p>
          </div>
        )}

        {!loading && error && (
          <div className="text-center text-muted-foreground py-16">
            <p className="text-sm">{t('agent.start.assistantsLoadFailed')}</p>
          </div>
        )}

        {!loading && !error && assistants.length === 0 && (
          <div className="text-center text-muted-foreground py-16">
            <p className="text-sm">{t('agent.start.noAssistantsAvailable')}</p>
            <Link to="/assistants">
              <Button className="mt-4">
                {t('agent.start.createAssistant')}
              </Button>
            </Link>
          </div>
        )}

        {/* Footer action */}
        {!loading && !error && assistants.length > 0 && (
          <div className="flex justify-center pt-2">
            <Link to="/assistants">
              <Button
                variant="outline"
                disabled={isCreating}
                size="sm"
                className="text-xs"
              >
                {t('agent.start.manageAssistants')}
              </Button>
            </Link>
          </div>
        )}
      </div>

      {walkthroughOpen && (
        <Suspense fallback={null}>
          <MorningBriefingWalkthroughDialog
            open={walkthroughOpen}
            onOpenChange={(open) => {
              setWalkthroughOpen(open);
              if (!open) {
                try {
                  const completed =
                    localStorage.getItem(
                      'libragent:morning-briefing:completed',
                    ) === 'true';
                  if (completed) {
                    setIsRecipeDismissed(true);
                  }
                } catch {
                  // ignore localStorage read error
                }
              }
            }}
          />
        </Suspense>
      )}
    </main>
  );
}
