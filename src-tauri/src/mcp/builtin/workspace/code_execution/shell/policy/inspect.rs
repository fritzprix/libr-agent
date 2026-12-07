use std::collections::HashMap;
use std::path::{Path, PathBuf};

use glob::glob;

use crate::mcp::builtin::utils::{matches_app_database_path, matches_sensitive_path_policy};

use super::path_expand::{
    apply_shell_variable_assignments, build_initial_shell_variables, expand_path_token_string,
    resolve_candidate_path, resolve_cd_target, token_contains_glob,
};
use super::tokenize::{split_shell_segments, split_shell_words};

pub(super) struct ShellPathInspection {
    pub(super) blocked_reason: Option<String>,
    pub(super) blocked_is_app_database: bool,
    pub(super) approval_reasons: Vec<String>,
}

pub(super) fn inspect_command_paths(
    command: &str,
    workspace_dir: Option<&Path>,
    current_dir: Option<&Path>,
    environment: Option<&HashMap<String, String>>,
) -> ShellPathInspection {
    let mut cwd = current_dir
        .map(Path::to_path_buf)
        .or_else(|| workspace_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let mut shell_variables = build_initial_shell_variables(environment);
    let mut sensitive_path_cache = HashMap::new();
    let approval_reasons = Vec::new();

    if candidate_targets_sensitive_path(&cwd, &mut sensitive_path_cache) {
        return ShellPathInspection {
            blocked_is_app_database: false,
            blocked_reason: Some(format!(
                "current shell directory '{}' is protected",
                cwd.display()
            )),
            approval_reasons,
        };
    }

    for segment in split_shell_segments(command) {
        let words = split_shell_words(&segment);
        if words.is_empty() {
            continue;
        }

        let executable_words = apply_shell_variable_assignments(&words, &mut shell_variables);
        if executable_words.is_empty() {
            continue;
        }

        if let Some(next_cwd) = resolve_cd_target(&executable_words, &cwd, &shell_variables) {
            cwd = next_cwd;
            if candidate_targets_sensitive_path(&cwd, &mut sensitive_path_cache) {
                return ShellPathInspection {
                    blocked_is_app_database: false,
                    blocked_reason: Some(format!(
                        "command changes into protected directory '{}'",
                        cwd.display()
                    )),
                    approval_reasons,
                };
            }
            continue;
        }

        for word in executable_words {
            if let Some(matched) = detect_app_database_reference(&word, &cwd, &shell_variables) {
                return ShellPathInspection {
                    blocked_is_app_database: true,
                    blocked_reason: Some(app_database_block_reason(&matched)),
                    approval_reasons,
                };
            }

            if let Some(reason) = detect_sensitive_path_reference(
                &word,
                &cwd,
                &shell_variables,
                &mut sensitive_path_cache,
            ) {
                return ShellPathInspection {
                    blocked_is_app_database: false,
                    blocked_reason: Some(reason),
                    approval_reasons,
                };
            }
        }
    }

    ShellPathInspection {
        blocked_is_app_database: false,
        blocked_reason: None,
        approval_reasons,
    }
}

pub(super) fn detect_destructive_command(command: &str) -> Option<String> {
    let lower = command.to_lowercase();
    let normalized = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let hard_block_patterns = [
        (
            "rm -rf /",
            "command attempts to recursively remove the filesystem root",
        ),
        (
            "rm -fr /",
            "command attempts to recursively remove the filesystem root",
        ),
        (
            "rm -rf ~",
            "command attempts to recursively remove the user home directory",
        ),
        (
            "rm -fr ~",
            "command attempts to recursively remove the user home directory",
        ),
        (
            "rm -rf $home",
            "command attempts to recursively remove the user home directory",
        ),
        (
            "rm -rf ${home}",
            "command attempts to recursively remove the user home directory",
        ),
        (
            "remove-item -recurse -force c:\\",
            "command attempts to recursively remove a Windows drive root",
        ),
        (
            "del /s /q c:\\",
            "command attempts to recursively delete a Windows drive root",
        ),
        (
            "rd /s /q c:\\",
            "command attempts to recursively delete a Windows drive root",
        ),
        ("format c:", "command attempts to format a Windows drive"),
    ];

    hard_block_patterns
        .iter()
        .find_map(|(pattern, reason)| normalized.contains(pattern).then(|| (*reason).to_string()))
}

pub(super) fn detect_dynamic_shell_evaluation(command: &str) -> Option<String> {
    if command.contains("$(")
        || command.contains('`')
        || command.contains("<(")
        || command.contains(">(")
    {
        return Some(
            "command uses shell substitution syntax that cannot be safely policy-checked"
                .to_string(),
        );
    }

    let lowered_words = split_shell_words(command)
        .into_iter()
        .map(|word| word.to_lowercase())
        .collect::<Vec<_>>();
    if lowered_words
        .iter()
        .any(|word| matches!(word.as_str(), "eval" | "source"))
    {
        return Some(
            "command uses dynamic shell evaluation that cannot be safely policy-checked"
                .to_string(),
        );
    }

    None
}

fn app_database_block_reason(path: &Path) -> String {
    format!(
        "LibrAgent's own database ('{}') is protected: shell access to it (read, copy, link, replace) is not allowed by any method. Change MCP servers, agents, skills, and settings with the tool__* / agent__* tools instead",
        path.display()
    )
}

/// First protected-path hit for `token`: the token itself, a glob match inside it,
/// or the value part of a `--flag=<path>` or `key=<path>` token (#3255). The `=`
/// handling mirrors `detect_app_database_reference`.
fn detect_sensitive_path_reference(
    token: &str,
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
    sensitive_path_cache: &mut HashMap<PathBuf, bool>,
) -> Option<String> {
    // `dd of=<path>`, `--output=<path>`: the path follows the last '='.
    if let Some((_, value)) = token.rsplit_once('=') {
        if let Some(reason) =
            detect_sensitive_path_reference(value, cwd, shell_variables, sensitive_path_cache)
        {
            return Some(reason);
        }
    }

    if let Some(reason) =
        detect_sensitive_glob_match(token, cwd, shell_variables, sensitive_path_cache)
    {
        return Some(reason);
    }

    let candidate_path = resolve_candidate_path(token, cwd, shell_variables)?;
    if candidate_targets_sensitive_path(&candidate_path, sensitive_path_cache) {
        return Some(format!(
            "command references protected path '{}' (resolved to '{}')",
            token,
            candidate_path.display()
        ));
    }

    None
}

/// First path (direct or glob match) in `token` that is one of LibrAgent's database files.
fn detect_app_database_reference(
    token: &str,
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
) -> Option<PathBuf> {
    // `dd of=<path>`, `--output=<path>`: the path follows the last '='.
    if let Some((_, value)) = token.rsplit_once('=') {
        if let Some(found) = detect_app_database_reference(value, cwd, shell_variables) {
            return Some(found);
        }
    }

    if token_contains_glob(token) {
        let expanded = expand_path_token_string(token, cwd, shell_variables)?;
        let matches = glob(&expanded.to_string_lossy()).ok()?;
        return matches
            .flatten()
            .find(|matched| matches_app_database_path(matched));
    }

    resolve_candidate_path(token, cwd, shell_variables)
        .filter(|candidate| matches_app_database_path(candidate))
}

fn detect_sensitive_glob_match(
    token: &str,
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
    sensitive_path_cache: &mut HashMap<PathBuf, bool>,
) -> Option<String> {
    if !token_contains_glob(token) {
        return None;
    }

    let expanded = expand_path_token_string(token, cwd, shell_variables)?;
    let pattern = expanded.to_string_lossy().to_string();
    let matches = glob(&pattern).ok()?;

    for matched_path in matches.flatten() {
        if candidate_targets_sensitive_path(&matched_path, sensitive_path_cache) {
            return Some(format!(
                "command glob '{}' resolves to protected path '{}'",
                token,
                matched_path.display()
            ));
        }
    }

    None
}

fn candidate_targets_sensitive_path(
    candidate_path: &Path,
    sensitive_path_cache: &mut HashMap<PathBuf, bool>,
) -> bool {
    let cache_key = candidate_path.to_path_buf();
    if let Some(cached) = sensitive_path_cache.get(&cache_key) {
        return *cached;
    }

    if matches_sensitive_path_policy(candidate_path) {
        sensitive_path_cache.insert(cache_key, true);
        return true;
    }

    if let Ok(canonical_path) = candidate_path.canonicalize() {
        let is_sensitive = matches_sensitive_path_policy(&canonical_path);
        sensitive_path_cache.insert(canonical_path, is_sensitive);
        sensitive_path_cache.insert(cache_key, is_sensitive);
        return is_sensitive;
    }

    let mut current = Some(candidate_path);
    while let Some(path) = current {
        if let Some(cached) = sensitive_path_cache.get(path).copied() {
            sensitive_path_cache.insert(cache_key.clone(), cached);
            return cached;
        }
        if let Ok(canonical_path) = path.canonicalize() {
            let is_sensitive = matches_sensitive_path_policy(&canonical_path);
            sensitive_path_cache.insert(path.to_path_buf(), is_sensitive);
            sensitive_path_cache.insert(canonical_path, is_sensitive);
            sensitive_path_cache.insert(cache_key.clone(), is_sensitive);
            return is_sensitive;
        }
        current = path.parent();
    }

    sensitive_path_cache.insert(cache_key, false);
    false
}
