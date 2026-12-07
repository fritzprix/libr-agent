use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(super) fn resolve_cd_target(
    words: &[String],
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
) -> Option<PathBuf> {
    let command = words.first()?.to_lowercase();
    if command == "cd" || command == "pushd" {
        return words
            .get(1)
            .and_then(|target| resolve_candidate_path(target, cwd, shell_variables));
    }

    if command == "set-location" {
        if let Some(target) = words.get(1) {
            if target.starts_with('-') {
                return words
                    .get(2)
                    .and_then(|path| resolve_candidate_path(path, cwd, shell_variables));
            }
            return resolve_candidate_path(target, cwd, shell_variables);
        }
    }

    None
}

pub(super) fn resolve_candidate_path(
    token: &str,
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
) -> Option<PathBuf> {
    let expanded = expand_path_token_string(token, cwd, shell_variables)?;
    if token_contains_glob(token) && !expanded.exists() {
        return None;
    }
    Some(expanded)
}

pub(super) fn expand_path_token_string(
    token: &str,
    cwd: &Path,
    shell_variables: &HashMap<String, String>,
) -> Option<PathBuf> {
    let trimmed = token.trim_matches(|ch| matches!(ch, '"' | '\'' | ',' | ';' | '(' | ')'));
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains("://") {
        return None;
    }

    if let Some(path) = expand_home_token(trimmed) {
        return Some(path);
    }

    if let Some(expanded) = expand_shell_variable_token(trimmed, shell_variables) {
        return expand_path_token_string(&expanded, cwd, shell_variables);
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }

    if trimmed.len() >= 3
        && trimmed.as_bytes()[1] == b':'
        && matches!(trimmed.as_bytes()[2], b'\\' | b'/')
    {
        return Some(PathBuf::from(trimmed));
    }

    if looks_like_relative_path(trimmed) || token_contains_glob(trimmed) {
        return Some(cwd.join(trimmed));
    }

    None
}

pub(super) fn build_initial_shell_variables(
    environment: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let mut variables = HashMap::new();

    if let Some(environment) = environment {
        for (key, value) in environment {
            variables.insert(key.clone(), value.clone());
        }
    }

    if let Ok(home) = std::env::var("HOME") {
        variables.entry("HOME".to_string()).or_insert(home);
    }
    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        variables
            .entry("USERPROFILE".to_string())
            .or_insert(user_profile);
    }
    if let Ok(home_path) = std::env::var("HOMEPATH") {
        variables.entry("HOMEPATH".to_string()).or_insert(home_path);
    }

    variables
}

pub(super) fn apply_shell_variable_assignments(
    words: &[String],
    shell_variables: &mut HashMap<String, String>,
) -> Vec<String> {
    let mut executable_words = Vec::new();
    let mut index = 0usize;

    while index < words.len() {
        let word = &words[index];
        let lower = word.to_lowercase();

        if lower == "export" || lower == "setenv" {
            if let Some(assignment) = words.get(index + 1) {
                capture_shell_assignment(assignment, shell_variables);
                index += 2;
                continue;
            }
        }

        if lower == "set" {
            if let Some(assignment) = words.get(index + 1) {
                if capture_shell_assignment(assignment, shell_variables) {
                    index += 2;
                    continue;
                }
            }
        }

        if executable_words.is_empty() && capture_shell_assignment(word, shell_variables) {
            index += 1;
            continue;
        }

        executable_words.push(word.clone());
        index += 1;
    }

    executable_words
}

pub(super) fn token_contains_glob(token: &str) -> bool {
    token.contains('*') || token.contains('?') || token.contains('[')
}

fn capture_shell_assignment(token: &str, shell_variables: &mut HashMap<String, String>) -> bool {
    let Some((name, value)) = token.split_once('=') else {
        return false;
    };

    if !is_valid_shell_variable_name(name) {
        return false;
    }

    let normalized_value = value.trim_matches(|ch| matches!(ch, '"' | '\''));
    shell_variables.insert(name.to_string(), normalized_value.to_string());
    true
}

fn is_valid_shell_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(ch) if ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn expand_shell_variable_token(
    token: &str,
    shell_variables: &HashMap<String, String>,
) -> Option<String> {
    if let Some(rest) = token.strip_prefix("${") {
        let (var_name, suffix) = rest.split_once('}')?;
        let value = shell_variables.get(var_name)?;
        return Some(format!("{value}{suffix}"));
    }

    if let Some(rest) = token.strip_prefix('$') {
        let var_name = extract_shell_variable_name(rest)?;
        let suffix = &rest[var_name.len()..];
        let value = shell_variables.get(var_name)?;
        return Some(format!("{value}{suffix}"));
    }

    if let Some((var_name, suffix)) = extract_windows_variable_parts(token) {
        let value = shell_variables.get(var_name)?;
        return Some(format!("{value}{suffix}"));
    }

    None
}

fn extract_shell_variable_name(value: &str) -> Option<&str> {
    let end = value
        .char_indices()
        .take_while(|(_, ch)| *ch == '_' || ch.is_ascii_alphanumeric())
        .last()
        .map(|(index, ch)| index + ch.len_utf8())?;
    value.get(..end)
}

fn extract_windows_variable_parts(value: &str) -> Option<(&str, &str)> {
    let remainder = value.strip_prefix('%')?;
    let closing = remainder.find('%')?;
    let (name, suffix_with_percent) = remainder.split_at(closing);
    let suffix = suffix_with_percent.strip_prefix('%')?;
    Some((name, suffix))
}

fn expand_home_token(token: &str) -> Option<PathBuf> {
    let home = dirs::home_dir()?;

    if token == "~" {
        return Some(home);
    }
    if let Some(rest) = token.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    if let Some(rest) = token.strip_prefix("$HOME/") {
        return Some(home.join(rest));
    }
    if let Some(rest) = token.strip_prefix("${HOME}/") {
        return Some(home.join(rest));
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(token, "%userprofile%\\") {
        return Some(home.join(rest));
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(token, "%homepath%\\") {
        return Some(home.join(rest));
    }

    None
}

fn looks_like_relative_path(token: &str) -> bool {
    token.starts_with("./")
        || token.starts_with("../")
        || token.starts_with(".\\")
        || token.starts_with("..\\")
        || token.starts_with('.')
        || token.contains('/')
        || token.contains('\\')
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|candidate| candidate.eq_ignore_ascii_case(prefix))
        .and_then(|_| value.get(prefix.len()..))
}
