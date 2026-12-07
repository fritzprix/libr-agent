import { safeInvoke } from './core';
import type {
  ManagedSkillsOverview,
  PluginSourceOverview,
  PluginUpdateStatus,
  SessionPluginEntry,
  SkillImportPreview,
  SkillImportResult,
  SessionPluginsOverview,
  SkillMetadata,
} from '@/types/skills';

interface SkillScopeOptions {
  sessionId?: string;
  workspacePath?: string;
}

/**
 * Fetches the aggregated skills for a given assistant, merging global and
 * assistant/workspace-specific skills.
 */
export async function getAggregatedSkills(
  assistantId?: string,
  options?: SkillScopeOptions,
): Promise<SkillMetadata[]> {
  const args: {
    assistantId?: string;
    sessionId?: string;
    workspacePath?: string;
  } = {};

  if (assistantId) {
    args.assistantId = assistantId;
  }
  if (options?.sessionId) {
    args.sessionId = options.sessionId;
  }
  if (options?.workspacePath) {
    args.workspacePath = options.workspacePath;
  }

  return safeInvoke<SkillMetadata[]>('get_aggregated_skills', args);
}

export async function getManagedSkillsOverview(): Promise<ManagedSkillsOverview> {
  return safeInvoke<ManagedSkillsOverview>('get_managed_skills_overview');
}

/**
 * Imports skills from a skill package file into an assistant's skill set.
 */
export async function importAssistantSkills(
  assistantId: string,
  filePath: string,
): Promise<string> {
  return safeInvoke<string>('import_assistant_skills', {
    assistantId,
    filePath,
  });
}

export async function previewUserSkillImport(
  filePath: string,
): Promise<SkillImportPreview> {
  return safeInvoke<SkillImportPreview>('preview_user_skill_import', {
    filePath,
  });
}

export async function importUserSkills(
  filePath: string,
  overwriteExisting: boolean,
  excludedSkillNames?: string[],
  approveHooks?: boolean,
): Promise<SkillImportResult> {
  return safeInvoke<SkillImportResult>('import_user_skills', {
    filePath,
    overwriteExisting,
    excludedSkillNames,
    approveHooks,
  });
}

export async function previewGitHubSkillInstall(
  source: string,
): Promise<SkillImportPreview> {
  return safeInvoke<SkillImportPreview>('preview_github_skill_install', {
    source,
  });
}

export async function installGitHubSkills(
  source: string,
  overwriteExisting: boolean,
  excludedSkillNames?: string[],
  approveHooks?: boolean,
  pluginOptions?: Record<string, string>,
): Promise<SkillImportResult> {
  return safeInvoke<SkillImportResult>('install_github_skills', {
    source,
    overwriteExisting,
    excludedSkillNames,
    approveHooks,
    pluginOptions,
  });
}

export async function listPluginSources(): Promise<PluginSourceOverview[]> {
  return safeInvoke<PluginSourceOverview[]>('list_plugin_sources');
}

export async function deletePluginSource(sourceId: string): Promise<void> {
  return safeInvoke<void>('delete_plugin_source', { sourceId });
}

/**
 * Turn a global plugin on or off (#2927). Its files stay in place, so
 * enabling again needs no download; an open session applies the change when
 * it opens again or on `/reload`.
 */
export async function setPluginSourceEnabled(
  sourceId: string,
  enabled: boolean,
): Promise<void> {
  return safeInvoke<void>('set_plugin_source_enabled', { sourceId, enabled });
}

/**
 * Check every global plugin for a newer source (#2927 D6 update indicator).
 * Only plugins with a recorded install commit are queried; a failed remote
 * check reports "no update".
 */
export async function checkPluginSourceUpdates(): Promise<
  PluginUpdateStatus[]
> {
  return safeInvoke<PluginUpdateStatus[]>('check_plugin_source_updates');
}

/**
 * Resolve a `/plugin update <name|git-url>` target to the installed plugin
 * (#2927 item 4): the session install wins, then a global one.
 */
export async function resolvePluginTarget(
  sessionId: string,
  target: string,
): Promise<SessionPluginEntry> {
  return safeInvoke<SessionPluginEntry>('resolve_plugin_target', {
    sessionId,
    target,
  });
}

/** Previews a plugin install scoped to a single session (#2928: any git URL or local path). */
export async function previewSessionPluginInstall(
  sessionId: string,
  source: string,
): Promise<SkillImportPreview> {
  return safeInvoke<SkillImportPreview>('preview_session_plugin_install', {
    sessionId,
    source,
  });
}

/** Installs a plugin for one session only (survives resume). */
export async function installSessionPlugin(
  sessionId: string,
  source: string,
  overwriteExisting: boolean,
  excludedSkillNames?: string[],
  approveHooks?: boolean,
  pluginOptions?: Record<string, string>,
): Promise<SkillImportResult> {
  return safeInvoke<SkillImportResult>('install_session_plugin', {
    sessionId,
    source,
    overwriteExisting,
    excludedSkillNames,
    approveHooks,
    pluginOptions,
  });
}

/** Lists active (global + session) plugins and the session install history. */
export async function listSessionPlugins(
  sessionId: string,
): Promise<SessionPluginsOverview> {
  return safeInvoke<SessionPluginsOverview>('list_session_plugins', {
    sessionId,
  });
}

/**
 * Copies a global skill into the assistant's local skill set (override).
 */
export async function copyGlobalToAssistant(
  assistantId: string,
  skillName: string,
): Promise<string> {
  return safeInvoke<string>('copy_global_to_assistant', {
    assistantId,
    skillName,
  });
}

/**
 * Deletes an assistant-specific skill, reverting to the global version.
 */
export async function deleteAssistantSkill(
  assistantId: string,
  skillName: string,
): Promise<string> {
  return safeInvoke<string>('delete_assistant_skill', {
    assistantId,
    skillName,
  });
}

export async function deleteUserSkill(skillName: string): Promise<string> {
  return safeInvoke<string>('delete_user_skill', {
    skillName,
  });
}

/**
 * Resets all assistant-specific skills, removing all overrides.
 */
export async function resetAssistantSkills(
  assistantId: string,
): Promise<string> {
  return safeInvoke<string>('reset_assistant_skills', { assistantId });
}

export async function resetUserSkills(): Promise<string> {
  return safeInvoke<string>('reset_user_skills');
}

/**
 * Reads the full content of a skill's SKILL.md file.
 * `skillPath` is the absolute path as returned in `SkillMetadata.path`.
 */
export async function getSkillContent(
  skillPath: string,
  options?: SkillScopeOptions & { assistantId?: string },
): Promise<string> {
  const args: {
    skillPath: string;
    assistantId?: string;
    sessionId?: string;
    workspacePath?: string;
  } = { skillPath };

  if (options?.assistantId) {
    args.assistantId = options.assistantId;
  }
  if (options?.sessionId) {
    args.sessionId = options.sessionId;
  }
  if (options?.workspacePath) {
    args.workspacePath = options.workspacePath;
  }

  return safeInvoke<string>('get_skill_content', args);
}
