use crate::mcp::{schema::SchemaProperties, utils::schema_builder::*, MCPTool};
use serde_json::json;

// Unix platform tool (bash/sh) - PRIMARY TOOL (Isolated Shell)
#[cfg(any(unix, windows))]
/// Upper bound for `runShell.script`; longer logic belongs in a file run via `command`.
pub const RUN_SHELL_SCRIPT_MAX_CHARS: u32 = 20_000;

/// How a stored value is read in a shell, and what the tool says about sudo.
#[derive(Clone, Copy)]
enum StoredInputShell {
    /// Has the `sudo` wrapper that reads `$SUDO_PASSWORD`.
    PersistentBash,
    /// Gets the value but not the `sudo` wrapper.
    OneOffBash,
    #[cfg(windows)]
    PowerShell,
}

impl StoredInputShell {
    fn env_ref(self) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::PowerShell => "$env:NAME",
            Self::PersistentBash | Self::OneOffBash => "$NAME",
        }
    }

    fn sudo_note(self) -> &'static str {
        match self {
            Self::PersistentBash => {
                " For sudo: inputType=password, storeAs=SUDO_PASSWORD, then plain sudo."
            }
            Self::OneOffBash => {
                " For sudo use runInPersistentShell: plain sudo with a stored password works only there."
            }
            #[cfg(windows)]
            Self::PowerShell => "",
        }
    }
}

/// `requireUserInput` / `inputPrompt` / `inputType` / `storeAs`, shared by every
/// synchronous shell tool so a value can be stored from any of them.
fn insert_stored_input_props(props: &mut SchemaProperties, shell: StoredInputShell) {
    let env_ref = shell.env_ref();
    let require_description = format!(
        "Ask the user for a value before execution. Requires storeAs: the value is kept as {env_ref} and the command reads it; the shell never sends input to a command.{}",
        shell.sudo_note()
    );
    props.insert("requireUserInput".to_string(), {
        let mut schema = boolean_prop(Some(&require_description));
        schema.default = Some(json!(false));
        schema
    });
    props.insert(
        "inputPrompt".to_string(),
        string_prop(None, None, Some("Custom prompt message for user input")),
    );
    props.insert(
        "inputType".to_string(),
        enum_prop(
            vec!["password", "text"],
            "text",
            Some("Input type: 'password' (hidden) or 'text' (visible)"),
        ),
    );
    props.insert(
        "storeAs".to_string(),
        string_prop(
            Some(1),
            Some(64),
            Some(&format!("With requireUserInput=true: ask the user once for a secret and keep it as env var {env_ref} for this session (uppercase name, e.g. API_TOKEN). Every later shell call in this session (one-off or persistent) sees it. The value is never shown to you; the result names the variable only.")),
        ),
    );
}

pub fn create_run_shell_tool(allow_root: bool) -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("Single-line shell command to execute (bash/sh). Provide exactly one of command or script."),
            vec![
                json!("pwd"),
                json!("python3 --version"),
                json!("git status --short"),
            ],
        ),
    );
    props.insert(
        "script".to_string(),
        string_prop(
            Some(1),
            Some(RUN_SHELL_SCRIPT_MAX_CHARS),
            Some(
                "Multi-line bash script run verbatim (no quote escaping needed; newlines separate commands). Use instead of command for loops or nested quotes; command substitution ($(...) and backticks) still requires user approval. Provide exactly one of command or script.",
            ),
        ),
    );
    props.insert(
        "timeout".to_string(),
        integer_prop_with_default(
            Some(1),
            Some(crate::mcp::builtin::workspace::utils::max_sync_execution_timeout() as i64),
            crate::mcp::builtin::workspace::utils::default_sync_execution_timeout() as i64,
            Some(
                "Max seconds to wait for this call to finish. If the command ends (success or failure) within this window, stdout/stderr are returned here with no processId. Only if it is still running after this timeout does the call hand off a processId.",
            ),
        ),
    );
    props.insert(
        "cwd".to_string(),
        string_prop(
            None,
            None,
            Some(
                "Optional working directory for THIS call only (under the session workspace). Directory changes inside the command still do not persist to the next call.",
            ),
        ),
    );
    insert_stored_input_props(&mut props, StoredInputShell::OneOffBash);
    if allow_root {
        props.insert(
            "asRoot".to_string(),
            boolean_prop_with_default(
                false,
                Some(
                    "Run this call as root in the session container. Use it only to install system packages (for example: apt-get update && apt-get install -y nodejs npm). When the call ends, every process it left running (background jobs, daemons) is stopped, so start long-running services in a call without asRoot. Workspace files it writes are given back to the host user afterwards. Not available for an attached container.",
                ),
            ),
        );
    }

    MCPTool {
        name: "runShell".to_string(),
        title: Some("Run Shell Command (Isolated)".to_string()),
        description: "Run a synchronous shell command (bash/sh). Stateless — each call starts fresh at workspace root (or at optional cwd).\n\
                       `cd` inside a command does NOT persist across tool calls. Prefer cwd='subdir' or 'cd dir && command'.\n\
                       Two outcomes:\n\
                       1) Finished within timeout (exit success or failure): this response already has stdout/stderr and exit code. No processId — do not call workspace__waitForProcess/workspace__readProcessOutput for this run.\n\
                       2) Still running after the sync timeout: response includes processId; only then use workspace__waitForProcess/workspace__readProcessOutput/workspace__stopProcess.\n\
                       For loops, nested quotes, or multi-step logic: pass script instead of command (runs verbatim, no escaping).\n\
                       The shell has no terminal and never sends input to a command. For a password or token, set requireUserInput=true with storeAs=NAME: the UI asks once, the value is kept as $NAME for this session (later calls see it too), then the command runs. Plain sudo with a stored password works only in runInPersistentShell.\n\
                       For persistent cd/env vars: runInPersistentShell. For explicitly non-blocking tasks: spawnProcess."
            .to_string(),
        input_schema: object_schema(props, Vec::new()),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Unix platform tool (bash/sh) - ADVANCED TOOL (Persistent Shell)
#[cfg(any(unix, windows))]
pub fn create_run_persistent_shell_tool() -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("Shell command to execute (bash/sh)"),
            vec![
                json!("pwd"),
                json!("cd src && pwd"),
                json!("export VAR=value && echo $VAR"),
            ],
        ),
    );
    props.insert(
        "timeout".to_string(),
        integer_prop_with_default(
            Some(1),
            Some(crate::mcp::builtin::workspace::utils::max_sync_execution_timeout() as i64),
            crate::mcp::builtin::workspace::utils::default_sync_execution_timeout() as i64,
            Some("Timeout in seconds for synchronous execution."),
        ),
    );
    insert_stored_input_props(&mut props, StoredInputShell::PersistentBash);

    MCPTool {
        name: "runInPersistentShell".to_string(),
        title: Some("Execute Shell Command (Persistent Session)".to_string()),
        description: "Run a shell command in a persistent session that preserves working directory and env vars across calls.\n\
                       Use when you need 'cd' to stick or 'export' to carry forward.\n\
                       The shell has no terminal and never sends input to a command. For a password or token, set requireUserInput=true with storeAs=NAME: the UI asks once, the value is kept as $NAME, then the command runs. For sudo use storeAs=SUDO_PASSWORD and plain sudo.\n\
                       File tools accept relative paths from the workspace or absolute paths, but they do not follow the shell's current directory automatically.\n\
                       For longer work: spawnProcess.\n\
                       For simple stateless commands: runShell."
            .to_string(),
        input_schema: object_schema(props, vec!["command".to_string()]),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Background process spawning tool (platform-agnostic)
#[cfg(unix)]
pub fn create_spawn_process_tool() -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("Shell command to execute as background process"),
            vec![
                json!("cd src && npm run build"),
                json!("python train_model.py --epochs 100"),
                json!("cd ./project && make all"),
            ],
        ),
    );

    props.insert(
        "name".to_string(),
        string_prop(
            None,
            Some(100),
            Some("Optional label shown in spawnProcess/listProcesses results. Control tools still require the returned processId."),
        ),
    );
    props.insert(
        "cwd".to_string(),
        string_prop(
            None,
            None,
            Some(
                "Optional working directory for THIS process only (under the session workspace). Starts from workspace root when omitted.",
            ),
        ),
    );

    MCPTool {
        name: "spawnProcess".to_string(),
        title: Some("Spawn Background Process".to_string()),
        description: "Start a command as a non-blocking background process. Returns the background process ID immediately.\n\
                       Optional name is a label only; workspace__waitForProcess, workspace__stopProcess, and workspace__readProcessOutput still require processId.\n\
                       Stateless — starts from workspace root (or optional cwd) each call. No interactive input.\n\
                       Use workspace__waitForProcess(processId, timeout) to block until the process exits or the timeout elapses (timeout 0 returns the current status without waiting), workspace__readProcessOutput(processId) to get output.\n\
                       After a reported failure of a mutation (commit, push, PR create, comment), check the output or the remote state before retrying."
            .to_string(),
        input_schema: object_schema(props, vec!["command".to_string()]),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Windows platform tool (PowerShell) - PRIMARY TOOL (Isolated PowerShell)
#[cfg(windows)]
pub fn create_run_powershell_tool() -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("Single-line PowerShell command to execute. Provide exactly one of command or script."),
            vec![
                json!("Get-Location"),
                json!("python --version"),
                json!("git status --short"),
            ],
        ),
    );
    props.insert(
        "script".to_string(),
        string_prop(
            Some(1),
            Some(RUN_SHELL_SCRIPT_MAX_CHARS),
            Some(
                "Multi-line PowerShell script run verbatim (no quote escaping needed; newlines separate statements). Use instead of command for jq filters, JSON bodies, inline Python, loops, or nested quotes. Provide exactly one of command or script.",
            ),
        ),
    );
    props.insert(
        "timeout".to_string(),
        integer_prop_with_default(
            Some(1),
            Some(crate::mcp::builtin::workspace::utils::max_sync_execution_timeout() as i64),
            crate::mcp::builtin::workspace::utils::default_sync_execution_timeout() as i64,
            Some(
                "Max seconds to wait for this call to finish. If the command ends (success or failure) within this window, stdout/stderr are returned here with no processId. Only if it is still running after this timeout does the call hand off a processId.",
            ),
        ),
    );
    props.insert(
        "cwd".to_string(),
        string_prop(
            None,
            None,
            Some(
                "Optional working directory for THIS call only (under the session workspace). Set-Location / cd inside the command still do not persist to the next call.",
            ),
        ),
    );
    insert_stored_input_props(&mut props, StoredInputShell::PowerShell);

    MCPTool {
        name: "runPowerShell".to_string(),
        title: Some("Run PowerShell Command (Isolated)".to_string()),
        description: format!(
            "Execute a synchronous PowerShell command on Windows. This is the primary tool for Windows command-line tasks.\n\
             Guidelines:\n\
             - Use ';' to chain multiple commands (e.g. 'cd src; pnpm test'). Note: '&&' is not supported in PowerShell 5.1.\n\
             - Access environment variables using '$env:VARNAME'.\n\
             - Each call starts fresh at the workspace root (or at optional cwd). `cd`/`Set-Location` does NOT persist across tool calls.\n\
             - Prefer cwd='subdir' when the next commands need a different directory, or use workspace__runInPersistentPowerShell for sticky state.\n\
             - For jq filters, JSON bodies, inline Python, loops, or nested quotes: pass script instead of command (runs verbatim, no escaping).\n\
             - The shell never sends input to a command. For a password or token, set requireUserInput=true with storeAs=NAME: the UI asks once, the value is kept as $env:NAME for this session (later calls see it too), then the command runs.\n\
             - {}\n\
             Two outcomes:\n\
             1) Finished within timeout (exit success or failure): this response already has stdout/stderr and exit code. No processId — do not call workspace__waitForProcess/workspace__readProcessOutput for this run.\n\
             2) Still running after the sync timeout: response includes processId; only then use workspace__waitForProcess/workspace__readProcessOutput/workspace__stopProcess.\n\
             - For explicitly non-blocking tasks: spawnProcess.",
            crate::utils::powershell_exit::TOOL_DESCRIPTION_EXIT_RULE
        ),
        input_schema: object_schema(props, Vec::new()),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Windows platform tool (PowerShell) - ADVANCED TOOL (Persistent Shell)
#[cfg(windows)]
pub fn create_run_persistent_powershell_tool() -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("Command to execute using PowerShell"),
            vec![
                json!("Get-Location"),
                json!("Set-Location src; Get-Location"),
                json!("$env:VAR = 'value'; Write-Output $env:VAR"),
            ],
        ),
    );
    props.insert(
        "timeout".to_string(),
        integer_prop_with_default(
            Some(1),
            Some(crate::mcp::builtin::workspace::utils::max_sync_execution_timeout() as i64),
            crate::mcp::builtin::workspace::utils::default_sync_execution_timeout() as i64,
            Some("Timeout in seconds for synchronous execution."),
        ),
    );
    insert_stored_input_props(&mut props, StoredInputShell::PowerShell);

    MCPTool {
        name: "runInPersistentPowerShell".to_string(),
        title: Some("Execute PowerShell Command (Persistent Session)".to_string()),
        description: format!(
            "Run PowerShell in a persistent session that preserves location (Set-Location) and env vars across calls.\n\
             - Use ';' to chain commands.\n\
             - The shell never sends input to a command. For a password or token, set requireUserInput=true with storeAs=NAME: the UI asks once, the value is kept as $env:NAME, then the command runs.\n\
             - File tools accept relative paths from the workspace or absolute paths, but they do not follow the shell's current location automatically.\n\
             - {}\n\
             - For longer work: spawnProcess.\n\
             - For simple stateless commands: runPowerShell.",
            crate::utils::powershell_exit::TOOL_DESCRIPTION_EXIT_RULE
        ),
        input_schema: object_schema(props, vec!["command".to_string()]),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Background process spawning tool (platform-agnostic)
#[cfg(windows)]
pub fn create_spawn_process_tool() -> MCPTool {
    let mut props = SchemaProperties::new();
    props.insert(
        "command".to_string(),
        string_prop_with_examples(
            Some(1),
            Some(1000),
            Some("PowerShell command to execute as background process"),
            vec![
                json!("Set-Location src; npm run build"),
                json!("python train_model.py --epochs 100"),
                json!("Set-Location ./project; make all"),
            ],
        ),
    );

    props.insert(
        "name".to_string(),
        string_prop(
            None,
            Some(100),
            Some("Optional label shown in spawnProcess/listProcesses results. Control tools still require the returned processId."),
        ),
    );
    props.insert(
        "cwd".to_string(),
        string_prop(
            None,
            None,
            Some(
                "Optional working directory for THIS process only (under the session workspace). Starts from workspace root when omitted.",
            ),
        ),
    );

    MCPTool {
        name: "spawnProcess".to_string(),
        title: Some("Spawn Background Process".to_string()),
        description: "Start a command as a non-blocking background process. Returns the background process ID immediately.\n\
                       Optional name is a label only; workspace__waitForProcess, workspace__stopProcess, and workspace__readProcessOutput still require processId.\n\
                       Stateless — starts from workspace root (or optional cwd) each call. No interactive input.\n\
                       The command already runs in PowerShell: do not wrap it in a nested `powershell -Command` — the nested shell skips the LibrAgent exit rule and can report exit 1 when a native command only wrote stderr.\n\
                       Use workspace__waitForProcess(processId, timeout) to block until the process exits or the timeout elapses (timeout 0 returns the current status without waiting), workspace__readProcessOutput(processId) to get output.\n\
                       After a reported failure of a mutation (commit, push, PR create, comment), check the output or the remote state before retrying."
            .to_string(),
        input_schema: object_schema(props, vec!["command".to_string()]),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

// Macro to unify tool constant definition and creation function
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tool_name_platform_specific() {
        #[cfg(unix)]
        {
            let tool = create_run_persistent_shell_tool();
            assert_eq!(tool.name, "runInPersistentShell");
        }

        #[cfg(windows)]
        {
            let tool = create_run_persistent_powershell_tool();
            assert_eq!(tool.name, "runInPersistentPowerShell");
        }
    }

    #[test]
    fn test_tool_schema_has_required_properties() {
        use crate::mcp::schema::JSONSchemaType;

        #[cfg(unix)]
        let tool = create_run_persistent_shell_tool();
        #[cfg(windows)]
        let tool = create_run_persistent_powershell_tool();
        let schema = &tool.input_schema;

        // Check that input_schema is an Object type with properties
        match &schema.schema_type {
            JSONSchemaType::Object { properties, .. } => {
                assert!(properties.is_some());
                let props = properties.as_ref().unwrap();
                assert!(props.contains_key("command"));
                assert!(props.contains_key("timeout"));
                assert!(props.contains_key("requireUserInput"));
            }
            _ => panic!("Expected Object schema type"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_unix_tool_has_unix_examples() {
        use crate::mcp::schema::JSONSchemaType;

        let tool = create_run_persistent_shell_tool();
        let schema = &tool.input_schema;

        // Get the command property and check its examples
        match &schema.schema_type {
            JSONSchemaType::Object { properties, .. } => {
                let props = properties.as_ref().unwrap();
                let command_schema = props.get("command").unwrap();
                let examples = command_schema.examples.as_ref().unwrap();

                // Unix examples: shell cwd/env — not listDirectory/readFile/grepFiles
                assert!(examples.iter().any(|e| e.as_str().unwrap().contains("pwd")));
                assert!(examples.iter().any(|e| e.as_str().unwrap().contains("cd")));
                assert!(examples
                    .iter()
                    .any(|e| e.as_str().unwrap().contains("export")));
            }
            _ => panic!("Expected Object schema type"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_tool_has_windows_examples() {
        use crate::mcp::schema::JSONSchemaType;

        let tool = create_run_persistent_powershell_tool();
        let schema = &tool.input_schema;

        // Get the command property and check its examples
        match &schema.schema_type {
            JSONSchemaType::Object { properties, .. } => {
                let props = properties.as_ref().unwrap();
                let command_schema = props.get("command").unwrap();
                let examples = command_schema.examples.as_ref().unwrap();

                // Windows examples: shell cwd/env — not listDirectory/readFile
                assert!(examples
                    .iter()
                    .any(|e| e.as_str().unwrap().contains("Get-Location")));
                assert!(examples
                    .iter()
                    .any(|e| e.as_str().unwrap().contains("Set-Location")));
                assert!(examples
                    .iter()
                    .any(|e| e.as_str().unwrap().contains("$env:VAR")));
            }
            _ => panic!("Expected Object schema type"),
        }
    }

    /// #3116: `runPowerShell` accepts `script` like `runShell` — the schema
    /// must expose it, keep `command` optional, and tell the model to use it
    /// for jq/JSON/nested-quote payloads.
    #[cfg(windows)]
    #[test]
    fn run_powershell_tool_offers_verbatim_script() {
        let tool = create_run_powershell_tool();
        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        let script = schema
            .pointer("/properties/script")
            .expect("runPowerShell must expose a script property");
        assert_eq!(
            script["maxLength"].as_u64(),
            Some(u64::from(RUN_SHELL_SCRIPT_MAX_CHARS))
        );
        // `object_schema` serializes an empty required list as absent
        // (same as runShell), so treat absent-or-empty as optional.
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        assert!(
            !required
                .iter()
                .any(|value| value.as_str() == Some("command")),
            "command must be optional so script-only calls validate: {required:?}"
        );
        assert!(
            tool.description.contains("script"),
            "description must mention script"
        );
    }

    #[test]
    fn one_off_shell_tools_accept_store_as_like_the_persistent_ones() {
        let input_props = |tool: MCPTool| {
            let schema = serde_json::to_value(tool.input_schema).unwrap();
            ["requireUserInput", "inputPrompt", "inputType", "storeAs"]
                .map(|name| schema.pointer(&format!("/properties/{name}")).cloned())
        };
        let one_off = input_props(create_run_shell_tool(false));
        assert!(one_off.iter().all(Option::is_some));
        #[cfg(unix)]
        assert_eq!(
            one_off[1..],
            input_props(create_run_persistent_shell_tool())[1..]
        );
        #[cfg(windows)]
        assert_eq!(
            input_props(create_run_powershell_tool()),
            input_props(create_run_persistent_powershell_tool())
        );
    }

    /// The `sudo` wrapper exists only in the persistent shell, so `runShell` must not
    /// promise that plain sudo reads a stored password.
    #[test]
    fn only_the_persistent_shell_offers_sudo_with_a_stored_password() {
        let tool_text = |tool: MCPTool| {
            let schema = serde_json::to_value(&tool.input_schema).unwrap();
            let require = schema
                .pointer("/properties/requireUserInput/description")
                .and_then(|value| value.as_str())
                .unwrap()
                .to_string();
            format!("{} {require}", tool.description)
        };
        let one_off = tool_text(create_run_shell_tool(false));
        assert!(!one_off.contains("then plain sudo"), "{one_off}");
        assert!(!one_off.contains("For sudo use storeAs"), "{one_off}");
        assert!(one_off.contains("runInPersistentShell"), "{one_off}");
        let persistent = tool_text(create_run_persistent_shell_tool());
        assert!(persistent.contains("then plain sudo"), "{persistent}");
    }

    #[test]
    fn as_root_is_offered_only_when_the_session_allows_root() {
        use crate::mcp::schema::JSONSchemaType;

        let has_as_root = |tool: MCPTool| match tool.input_schema.schema_type {
            JSONSchemaType::Object { properties, .. } => properties
                .as_ref()
                .is_some_and(|props| props.contains_key("asRoot")),
            _ => panic!("Expected Object schema type"),
        };
        assert!(has_as_root(create_run_shell_tool(true)));
        assert!(!has_as_root(create_run_shell_tool(false)));
    }

    #[test]
    fn as_root_description_states_the_cleanup_after_the_call() {
        let schema = serde_json::to_value(create_run_shell_tool(true).input_schema).unwrap();
        let text = schema
            .pointer("/properties/asRoot/description")
            .and_then(|value| value.as_str())
            .expect("asRoot description");
        assert!(text.contains("every process it left running"), "{text}");
        assert!(
            text.contains("long-running services in a call without asRoot"),
            "{text}"
        );
        assert!(text.contains("given back to the host user"), "{text}");
        assert!(!text.contains("belong to root"), "{text}");
    }
}
