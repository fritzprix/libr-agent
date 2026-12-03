//! Slash & plugin command execution and command-message formatting.

use crate::agent::{AgentSessionManager, ExecutionMode};
use tauri::{command, AppHandle, State};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResult {
    pub success: bool,
    pub message: String,
    /// Set when the command was a plugin slash command (#2922): the expanded
    /// Markdown body, ready to send as an ordinary chat message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expanded_prompt: Option<String>,
}

/// List the plugin slash commands available to a session (#2922).
#[command]
pub async fn agent_list_plugin_commands(
    session_id: String,
) -> Result<Vec<crate::services::skill_service::PluginCommandInfo>, String> {
    crate::services::skill_service::list_plugin_commands(&session_id)
}

/// Execute a CLI command like /clear or /permission yolo for a session
#[command]
pub async fn agent_execute_command(
    manager: State<'_, AgentSessionManager>,
    _app_handle: AppHandle,
    session_id: String,
    command_text: String,
) -> Result<CommandResult, String> {
    use crate::agent::command_parser::{Command, PluginCommand};
    use crate::services::skill_service::{self, PluginScope};

    let command = Command::parse(&command_text);
    let command = match command {
        Some(command) => command,
        None => {
            // Plugin slash commands (#2922) expand into the prompt only after
            // built-in parsing fails, so a plugin can never shadow a built-in.
            if let Some(expanded) =
                crate::services::skill_service::expand_plugin_command(&session_id, &command_text)?
            {
                if let Some(sources) =
                    crate::services::hooks::lifecycle::HookSources::for_session(&session_id)
                {
                    crate::services::hooks::lifecycle::user_prompt_expansion(
                        &sources,
                        &session_id,
                        &expanded.name,
                        &expanded.args,
                        command_text.trim(),
                    )
                    .await?;
                }
                return Ok(CommandResult {
                    success: true,
                    message: String::new(),
                    expanded_prompt: Some(expanded.body),
                });
            }
            return Err(format!("Invalid or unrecognized command: {}", command_text));
        }
    };

    match command {
        Command::Clear => {
            manager.reset_session(&session_id).await?;

            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message:
                    "Session history, planning data, and browser session cleared successfully."
                        .to_string(),
            })
        }
        Command::Reload => {
            manager.reload_session(&session_id).await?;

            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message: "Session tools and workspace context reloaded. Conversation history kept."
                    .to_string(),
            })
        }
        Command::Permission { mode } => {
            manager
                .set_execution_mode(&session_id, mode)
                .await
                .map_err(|e| format!("Failed to set permission mode: {}", e))?;

            let mode_str = match mode {
                ExecutionMode::Yolo => "YOLO",
                ExecutionMode::Unsafe => "Unsafe",
                ExecutionMode::Normal => "Normal",
            };

            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message: format!("Permission mode updated to {}.", mode_str),
            })
        }
        Command::Plugin(PluginCommand::Install { .. }) => Err(
            "/plugin install needs hook approval; run it from the chat input of the desktop app."
                .to_string(),
        ),
        // #2927 item 4: the desktop input intercepts `/plugin update` the
        // same way (D6 notice -> preview -> install), so it never executes
        // through this generic command path.
        Command::Plugin(PluginCommand::Update { .. }) => Err(
            "/plugin update needs update approval; run it from the chat input of the desktop app."
                .to_string(),
        ),
        Command::Plugin(PluginCommand::Uninstall { target }) => {
            let removed = skill_service::uninstall_session_plugin(&session_id, &target).await?;
            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message: format!("Removed session plugin {}.", removed.source_url),
            })
        }
        Command::Plugin(PluginCommand::Enable { target }) => {
            let entry = skill_service::set_plugin_enabled_by_target(&session_id, &target, true)?;
            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message: format!(
                    "Enabled {}. What the plugin provides applies when the session opens again; \
                     type /reload to apply it now.",
                    describe_plugin_entry(&entry)
                ),
            })
        }
        Command::Plugin(PluginCommand::Disable { target }) => {
            let entry = skill_service::set_plugin_enabled_by_target(&session_id, &target, false)?;
            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message: format!(
                    "Disabled {}. It stays installed; its hooks and skills stop when the session \
                     opens again. Type /reload to apply it now.",
                    describe_plugin_entry(&entry)
                ),
            })
        }
        Command::Plugin(PluginCommand::List) => {
            let overview = skill_service::list_session_plugins(&session_id)?;
            let message = if overview.active.is_empty() {
                "No plugins active in this session.".to_string()
            } else {
                overview
                    .active
                    .iter()
                    .map(|plugin| {
                        let scope = match plugin.scope {
                            PluginScope::Global => "global",
                            PluginScope::Session => "session",
                        };
                        let state = if plugin.enabled {
                            "enabled"
                        } else {
                            "disabled"
                        };
                        format!(
                            "[{scope}] {} ({state}, {})",
                            plugin.source_url,
                            describe_plugin_version(plugin)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(CommandResult {
                success: true,
                expanded_prompt: None,
                message,
            })
        }
    }
}

/// Name shown for one plugin in a command message (#2927).
fn describe_plugin_entry(entry: &crate::services::skill_service::SessionPluginEntry) -> String {
    format!(
        "plugin {} ({})",
        entry.source_url,
        describe_plugin_version(entry)
    )
}

/// Installed version, else the short source commit, else "version unknown"
/// (#2927 acceptance: `/plugin list` shows version or commit).
fn describe_plugin_version(entry: &crate::services::skill_service::SessionPluginEntry) -> String {
    if let Some(version) = entry.version.as_deref() {
        return format!("v{version}");
    }
    match entry.commit.as_deref() {
        Some(commit) if commit.len() >= 7 => format!("commit {}", &commit[..7]),
        Some(commit) => format!("commit {commit}"),
        None => "version unknown".to_string(),
    }
}
