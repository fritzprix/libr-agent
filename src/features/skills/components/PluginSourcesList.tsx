import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  ChevronDown,
  Loader2,
  RefreshCw,
  ToggleLeft,
  ToggleRight,
  Trash2,
} from 'lucide-react';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import { Button } from '@/components/ui';
import { cn } from '@/lib/utils';
import type { PluginSourceOverview } from '@/types/skills';

interface PluginSourcesListProps {
  sources: PluginSourceOverview[];
  isBusy: boolean;
  removingId: string | null;
  /** Source ids with a newer commit on GitHub (#2927 D6 badge). */
  updatesAvailable?: Record<string, boolean>;
  /** Names of user skills that no plugin owns (#3279). */
  standaloneSkills?: string[];
  onUpdate: (sourceUrl: string) => void | Promise<void>;
  onToggleEnabled: (sourceId: string, enabled: boolean) => void | Promise<void>;
  onRemove: (sourceId: string) => void | Promise<void>;
}

const EXECUTED_HOOK_EVENTS = new Set([
  'SessionStart',
  'SessionEnd',
  'UserPromptSubmit',
  'PreToolUse',
  'PostToolUse',
  'Stop',
  'SubagentStop',
  'PreCompact',
  'Notification',
]);

export function PluginSourcesList({
  sources,
  isBusy,
  removingId,
  updatesAvailable = {},
  standaloneSkills = [],
  onUpdate,
  onToggleEnabled,
  onRemove,
}: PluginSourcesListProps) {
  const { t } = useTranslation('common');
  const [expandedId, setExpandedId] = useState<string | null>(null);
  // #3279: removal is confirmed first; the dialog names every part the
  // removal deletes so the user knows what leaves the machine.
  const [removingSource, setRemovingSource] =
    useState<PluginSourceOverview | null>(null);

  if (sources.length === 0 && standaloneSkills.length === 0) {
    return (
      <div className="rounded-lg border bg-muted/20 p-3 space-y-1">
        <p className="text-sm font-medium">
          {t('settings.skills.pluginSourcesTitle', 'Installed plugins')}
        </p>
        <p className="text-xs text-muted-foreground">
          {t(
            'settings.skills.pluginSourcesEmpty',
            'No plugins installed yet. Install one from a git repository below, or drag a plugin folder onto this panel.',
          )}
        </p>
      </div>
    );
  }

  return (
    <div className="rounded-lg border bg-muted/20 p-3 space-y-2">
      {sources.length > 0 ? (
        <>
          <p className="text-sm font-medium">
            {t('settings.skills.pluginSourcesTitle', 'Installed plugins')}
          </p>
          <div className="space-y-2">
            {sources.map((source) => {
              const expanded = expandedId === source.id;
              const canUpdate =
                source.sourceUrl.startsWith('https://github.com');
              // #3279: every part the plugin ships, counted on the row.
              const partCounts = [
                t('settings.skills.partCountSkills', {
                  count: source.skillNames.length,
                  defaultValue: '{{count}} skills',
                }),
                t('settings.skills.partCountAgents', {
                  count: source.agentCount,
                  defaultValue: '{{count}} agents',
                }),
                t('settings.skills.partCountServers', {
                  count: source.mcpServerCount,
                  defaultValue: '{{count}} MCP servers',
                }),
                t('settings.skills.partCountCommands', {
                  count: source.commandCount,
                  defaultValue: '{{count}} commands',
                }),
                t('settings.skills.partCountHooks', {
                  count: source.hookCount,
                  defaultValue: '{{count}} hooks',
                }),
              ];
              return (
                <div
                  key={source.id}
                  className="rounded-md border bg-background p-3"
                >
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0 space-y-1">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <p className="text-sm font-medium break-all">
                          {source.pluginName ?? source.id}
                        </p>
                        {source.pluginVersion ? (
                          <span className="text-xs text-muted-foreground">
                            v{source.pluginVersion}
                          </span>
                        ) : source.installedCommit ? (
                          <span className="text-xs text-muted-foreground">
                            {source.installedCommit.slice(0, 7)}
                          </span>
                        ) : null}
                        {source.enabled ? null : (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                            {t(
                              'settings.skills.pluginDisabledBadge',
                              'disabled',
                            )}
                          </span>
                        )}
                        {updatesAvailable[source.id] ? (
                          <span className="rounded bg-primary/10 px-1.5 py-0.5 text-xs text-primary">
                            {t(
                              'settings.skills.pluginUpdateAvailable',
                              'update available',
                            )}
                          </span>
                        ) : null}
                      </div>
                      {source.pluginDescription ? (
                        <p className="text-xs text-muted-foreground">
                          {source.pluginDescription}
                        </p>
                      ) : null}
                      <p className="text-xs text-muted-foreground break-all">
                        {source.sourceUrl}
                      </p>
                      <p className="text-xs text-muted-foreground">
                        {partCounts.join(' · ')}
                      </p>
                      <p className="text-xs text-muted-foreground">
                        {source.hooksApproved
                          ? t(
                              'settings.skills.hooksApproved',
                              'Hooks approved and may run',
                            )
                          : t(
                              'settings.skills.hooksNotApproved',
                              'Hooks installed but not approved to run',
                            )}
                      </p>
                    </div>
                    <div className="flex items-center gap-2">
                      <div className="flex flex-col items-end gap-0.5">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={isBusy || removingId === source.id}
                          aria-pressed={source.enabled}
                          aria-label={
                            source.enabled
                              ? t(
                                  'settings.skills.disablePlugin',
                                  'Disable plugin',
                                )
                              : t(
                                  'settings.skills.enablePlugin',
                                  'Enable plugin',
                                )
                          }
                          title={
                            source.enabled
                              ? t(
                                  'settings.skills.disablePlugin',
                                  'Disable plugin',
                                )
                              : t(
                                  'settings.skills.enablePlugin',
                                  'Enable plugin',
                                )
                          }
                          onClick={() =>
                            void onToggleEnabled(source.id, !source.enabled)
                          }
                        >
                          {source.enabled ? (
                            <ToggleRight className="w-4 h-4" />
                          ) : (
                            <ToggleLeft className="w-4 h-4" />
                          )}
                          {source.enabled
                            ? t(
                                'settings.skills.pluginToggleEnabled',
                                'Enabled',
                              )
                            : t(
                                'settings.skills.pluginToggleDisabled',
                                'Disabled',
                              )}
                        </Button>
                        {/* #3279: the toggle takes effect when a session starts. */}
                        <span className="text-[11px] text-muted-foreground">
                          {t(
                            'settings.skills.pluginToggleHint',
                            'Applies from the next session',
                          )}
                        </span>
                      </div>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={isBusy}
                        aria-expanded={expanded}
                        aria-label={t(
                          'settings.skills.pluginDetails',
                          'Details',
                        )}
                        title={t('settings.skills.pluginDetails', 'Details')}
                        onClick={() =>
                          setExpandedId(expanded ? null : source.id)
                        }
                      >
                        <ChevronDown
                          className={cn(
                            'w-4 h-4 transition-transform',
                            expanded && 'rotate-180',
                          )}
                        />
                      </Button>
                      {canUpdate ? (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={isBusy}
                          aria-label={t(
                            'settings.skills.pluginUpdateAria',
                            'Update plugin',
                          )}
                          title={t(
                            'settings.skills.pluginUpdateAria',
                            'Update plugin',
                          )}
                          onClick={() => void onUpdate(source.sourceUrl)}
                        >
                          <RefreshCw className="w-4 h-4" />
                        </Button>
                      ) : null}
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={isBusy || removingId === source.id}
                        aria-label={t(
                          'settings.skills.removePlugin',
                          'Remove plugin',
                        )}
                        title={t(
                          'settings.skills.removePlugin',
                          'Remove plugin',
                        )}
                        onClick={() => setRemovingSource(source)}
                      >
                        {removingId === source.id ? (
                          <Loader2 className="w-4 h-4 animate-spin" />
                        ) : (
                          <Trash2 className="w-4 h-4" />
                        )}
                      </Button>
                    </div>
                  </div>
                  {expanded ? (
                    <div className="mt-3 space-y-2 text-sm">
                      <div>
                        <p className="font-medium">
                          {t('settings.skills.skillsToInstall', 'Skills')}
                        </p>
                        <ul className="list-disc pl-5 text-muted-foreground">
                          {source.skillNames.map((name) => (
                            <li key={name}>{name}</li>
                          ))}
                        </ul>
                      </div>
                      {source.hookEvents.length > 0 ? (
                        <div>
                          <p className="font-medium">
                            {t('settings.skills.hookEvents', 'Hook events')}
                          </p>
                          <ul className="list-disc pl-5 text-muted-foreground">
                            {source.hookEvents.map((event) => (
                              <li key={event}>
                                {event}
                                <span className="ml-2 text-xs">
                                  (
                                  {EXECUTED_HOOK_EVENTS.has(event)
                                    ? t(
                                        'settings.skills.hookStatusExecuted',
                                        'Executed',
                                      )
                                    : t(
                                        'settings.skills.hookStatusStubbed',
                                        'Not supported',
                                      )}
                                  )
                                </span>
                              </li>
                            ))}
                          </ul>
                        </div>
                      ) : null}
                    </div>
                  ) : null}
                </div>
              );
            })}
          </div>
        </>
      ) : null}
      {standaloneSkills.length > 0 ? (
        <div className="rounded-md border bg-background p-3 space-y-1">
          <p className="text-sm font-medium">
            {t('settings.skills.standaloneSkillsTitle', 'Standalone skills')}
          </p>
          <p className="text-xs text-muted-foreground">
            {t(
              'settings.skills.standaloneSkillsDescription',
              'Skills installed on their own, without a plugin.',
            )}
          </p>
          <ul className="list-disc pl-5 text-sm text-muted-foreground">
            {standaloneSkills.map((name) => (
              <li key={name}>{name}</li>
            ))}
          </ul>
        </div>
      ) : null}
      <AlertDialog
        open={removingSource !== null}
        onOpenChange={(open) => {
          if (!open) setRemovingSource(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t(
                'settings.skills.removePluginDialogTitle',
                'Remove this plugin?',
              )}
            </AlertDialogTitle>
            <AlertDialogDescription asChild>
              <div className="space-y-2">
                <p>
                  {t(
                    'settings.skills.removePluginDialogLead',
                    'Removing a plugin deletes everything it installed:',
                  )}
                </p>
                <ul className="list-disc pl-5">
                  {removingSource ? (
                    <>
                      <li>
                        {t('settings.skills.partCountSkills', {
                          count: removingSource.skillNames.length,
                          defaultValue: '{{count}} skills',
                        })}
                      </li>
                      <li>
                        {t('settings.skills.partCountAgents', {
                          count: removingSource.agentCount,
                          defaultValue: '{{count}} agents',
                        })}
                      </li>
                      <li>
                        {t('settings.skills.partCountServers', {
                          count: removingSource.mcpServerCount,
                          defaultValue: '{{count}} MCP servers',
                        })}
                      </li>
                      <li>
                        {t(
                          'settings.skills.removePluginRemovesData',
                          'the plugin data folder',
                        )}
                      </li>
                      <li>
                        {t(
                          'settings.skills.removePluginRemovesConfig',
                          'the stored config and secure values',
                        )}
                      </li>
                    </>
                  ) : null}
                </ul>
              </div>
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>
              {t('common.cancel', 'Cancel')}
            </AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (removingSource) void onRemove(removingSource.id);
              }}
            >
              {t('settings.skills.removePlugin', 'Remove plugin')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
