use super::*;
use crate::agent::context::registry::ContextRegistry;
use crate::mcp::service_proxy::MCPServiceProxy;
use std::sync::Arc;

#[tokio::test]
async fn first_prompt_waits_for_inflight_hook_context() {
    // #2812 G3.1: the prompt path must wait for an in-flight SessionStart
    // hook and carry its context on the very first LLM request.
    use crate::services::hooks::context::{
        begin_hook_run, clear_hook_context, end_hook_run, set_hook_context,
    };
    use std::time::Duration;

    let sid = "test-prompt-hook-wait-1";
    clear_hook_context(sid);
    begin_hook_run(sid);
    let sid_task = sid.to_string();
    let task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        set_hook_context(&sid_task, "superpowers bootstrap".to_string());
        end_hook_run(&sid_task);
    });

    let (cacheable, _volatile, has_turn_hook_context) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(!has_turn_hook_context);
    assert!(cacheable.contains("## Plugin Hook Context"));
    assert!(
        cacheable.contains("superpowers bootstrap"),
        "first prompt must carry the hook output: {cacheable}"
    );
    task.await.unwrap();
    clear_hook_context(sid);
}

#[tokio::test]
async fn turn_hook_context_is_injected_once_into_volatile_prompt() {
    use crate::services::hooks::context::{clear_hook_context, push_turn_hook_context};

    let sid = "prompt-turn-hook-context-once";
    clear_hook_context(sid);
    push_turn_hook_context(sid, "user-prompt-submit extra context");

    let (cacheable_1, volatile_1, has_turn_hook_context_1) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(has_turn_hook_context_1);
    assert!(!cacheable_1.contains("user-prompt-submit extra context"));
    assert!(volatile_1.render().contains("## Plugin Hook Turn Context"));
    assert!(volatile_1
        .render()
        .contains("user-prompt-submit extra context"));

    let (_cacheable_2, volatile_2, has_turn_hook_context_2) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(!has_turn_hook_context_2);
    assert!(
        !volatile_2
            .render()
            .contains("user-prompt-submit extra context"),
        "turn hook context must be consumed on the first LLM request of the turn"
    );
    clear_hook_context(sid);
}

#[tokio::test]
async fn turn_hook_context_reaches_the_next_request_as_a_delta_block() {
    use crate::agent::llm::{build_request_layout_with_epoch_state, SessionContextLayoutInput};
    use crate::models::chat::{Message, MessageSource};
    use crate::services::hooks::context::{clear_hook_context, push_turn_hook_context};

    let sid = "prompt-turn-hook-context-delta";
    clear_hook_context(sid);

    let messages = vec![
        Message::new_compact_summary_message(sid, "compacted summary".to_string(), 1),
        Message {
            id: "assistant-1".to_string(),
            role: "assistant".to_string(),
            ..Message::new_user_message(sid.to_string(), "previous reply".to_string(), None, None)
        },
        Message::new_user_message(
            sid.to_string(),
            "next turn".to_string(),
            Some(MessageSource::Ui),
            None,
        ),
    ];

    // Request 1: no turn hook context yet; it establishes the epoch state.
    let (_cacheable, volatile_1, has_turn_hook_context_1) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(!has_turn_hook_context_1);
    let (_layout_1, outcome_1) = build_request_layout_with_epoch_state(
        "openai",
        sid,
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: volatile_1,
            compact_record_id: None,
            epoch: None,
        },
        messages.clone(),
    );
    assert!(outcome_1.new_epoch);

    // The hook arrives and must reach the very next request as a delta block.
    push_turn_hook_context(sid, "precompact-marker-xyz");
    let (_cacheable, volatile_2, has_turn_hook_context_2) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(has_turn_hook_context_2);
    assert!(volatile_2.render().contains("precompact-marker-xyz"));

    let (layout_2, outcome_2) = build_request_layout_with_epoch_state(
        "openai",
        sid,
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: volatile_2,
            compact_record_id: None,
            epoch: Some(outcome_1.next_state),
        },
        messages.clone(),
    );
    let injected = layout_2
        .messages
        .iter()
        .find(|m| m.is_request_layout_scaffolding_message())
        .expect("the hook turn context must reach the request as a session-context block");
    let text = match &injected.content[0] {
        crate::mcp::types::MCPContent::Text { text, .. } => text.as_str(),
        other => panic!("expected text content, got {other:?}"),
    };
    assert!(text.contains("precompact-marker-xyz"));
    // The hook section is event data: it never enters the diff baseline.
    assert!(
        !outcome_2
            .next_state
            .sections
            .values()
            .any(|section_text| section_text.contains("precompact-marker-xyz")),
        "the hook section must never enter the baseline"
    );
    clear_hook_context(sid);
}

#[tokio::test]
async fn first_prompt_waits_through_session_start_runner() {
    // #2812 G4.1: `run_session_start_in` arms a blank placeholder before
    // the command finishes. The prompt path must still wait and carry
    // the hook output. Observing the blank entry first proves the call
    // happens inside that window, not before the runner starts.
    use crate::services::hooks::context::{
        begin_hook_run, clear_hook_context, end_hook_run, get_hook_context,
    };
    use crate::services::hooks::envelope::SessionStartSource;
    use crate::services::hooks::execute::run_session_start_in;
    use crate::services::hooks::registry::{
        compute_handler_approval_hashes, save_source_in, PluginSourceManifest,
    };
    use crate::services::hooks::schema::load_hooks_from_root;
    use std::fs;
    use std::time::{Duration, Instant};

    #[cfg(target_os = "windows")]
    let hooks_json = r#"{ "hooks": { "SessionStart": [ { "command": "ping -n 3 127.0.0.1 >nul && echo slow hook body" } ] } }"#;
    #[cfg(not(target_os = "windows"))]
    let hooks_json =
        r#"{ "hooks": { "SessionStart": [ { "command": "sleep 0.8 && echo slow hook body" } ] } }"#;

    let temp = tempfile::tempdir().expect("tempdir");
    let source_id = "plugin-0123456789abcdef".to_string();
    let root = temp.path().join(&source_id);
    fs::create_dir_all(root.join("hooks")).unwrap();
    fs::write(root.join("hooks").join("hooks.json"), hooks_json).unwrap();
    let cfg = load_hooks_from_root(&root).unwrap();
    let hashes = compute_handler_approval_hashes(&root, &cfg);
    save_source_in(
        temp.path(),
        PluginSourceManifest {
            mcp_servers: Vec::new(),
            mcp_approved: false,
            source_url: "test://local".to_string(),
            source_id,
            skill_names: vec![],
            hooks: None,
            hooks_approved: true,
            approval_hashes: hashes,
            created_at: 0,
            plugin: None,
            hook_files: vec![],
            inline_hooks: vec![],
            enabled: true,
            installed_commit: None,
        },
    )
    .unwrap();

    let sid = format!("prompt-runner-{}", uuid::Uuid::new_v4());
    clear_hook_context(&sid);
    begin_hook_run(&sid);
    let dir = temp.path().to_path_buf();
    let run_sid = sid.clone();
    let run_root = root.clone();
    let run = tokio::spawn(async move {
        run_session_start_in(&dir, &run_sid, SessionStartSource::Startup, Some(run_root)).await;
        end_hook_run(&run_sid);
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let blank = get_hook_context(&sid).is_some_and(|text| text.trim().is_empty());
        if blank {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "runner never stored the blank placeholder"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let (cacheable, _volatile, has_turn_hook_context) =
        build_volatile_sections_split(None, None, None, Some(&sid)).await;
    assert!(!has_turn_hook_context);
    assert!(
        cacheable.contains("slow hook body"),
        "first prompt must carry the hook output: {cacheable}"
    );
    assert!(cacheable.contains("## Plugin Hook Context"));
    run.await.unwrap();
    clear_hook_context(&sid);
}

#[tokio::test]
async fn prompt_without_hook_run_does_not_wait() {
    // No marker, no context: the prompt path proceeds immediately.
    let sid = "test-prompt-hook-wait-none";
    crate::services::hooks::clear_hook_context(sid);
    let (cacheable, _volatile, has_turn_hook_context) =
        build_volatile_sections_split(None, None, None, Some(sid)).await;
    assert!(!has_turn_hook_context);
    assert!(!cacheable.contains("## Plugin Hook Context"));
}

#[tokio::test]
async fn test_build_system_prompt_all_sections() {
    // 1. Agent Identity
    let agent_config = crate::agent::AgentConfig {
        id: Some("test-assistant".to_string()),
        name: "Test Assistant".to_string(),
        system_prompt: "You are a test assistant.".to_string(),
        ..Default::default()
    };

    // 2. Persona Template
    let soul_instruction = Some((".github/SOUL.md".to_string(), "Soul rule".to_string()));

    // 3. Workspace Instructions
    let workspace_instructions =
        vec![("agents.md".to_string(), "Custom agents.md rule".to_string())];

    // 4. Read-only Context Providers (Simulate empty for unit test simplicty, or mock)
    let context_registry = Some(Arc::new(ContextRegistry::new()));

    // 5. Service Contexts (Simulate None representing no MCPs for now)
    let proxy: Option<Arc<MCPServiceProxy>> = None;

    let prompt = build_system_prompt(
        &agent_config,
        proxy,
        context_registry,
        soul_instruction,
        workspace_instructions,
    )
    .await
    .unwrap();

    // Assert 1: Agent Identity
    assert!(prompt.contains("You are a test assistant."));
    assert!(prompt.contains("External wake (this session): hooks, webhooks"));
    assert!(prompt.contains("must POST to $LIBRAGENT_WAKE_URL"));
    assert!(
        !prompt.contains("/api/sessions/(unknown-session)/messages"),
        "external hooks must not be pointed at the main Session API"
    );
    assert!(prompt.contains(r#"curl -s -X POST "$LIBRAGENT_WAKE_URL""#));
    assert!(
        !prompt.contains("/wake/"),
        "wake token URL must never be placed in the prompt"
    );

    // Assert 2: Persona Template
    assert!(prompt.contains("## Persona Template (.github/SOUL.md)"));
    assert!(prompt.contains("Soul rule"));

    // Assert 3: Workspace Instructions
    assert!(prompt.contains("## Workspace Instructions (agents.md)"));
    assert!(prompt.contains("Custom agents.md rule"));

    let persona_pos = prompt.find("## Persona Template").unwrap();
    let workspace_pos = prompt.find("## Workspace Instructions").unwrap();
    assert!(persona_pos < workspace_pos);
}

#[tokio::test]
async fn test_build_system_prompt_missing_optional_sections() {
    let agent_config = crate::agent::AgentConfig {
        system_prompt: "Base prompt only.".to_string(),
        ..Default::default()
    };

    let prompt = build_system_prompt(
        &agent_config,
        None,   // No proxy
        None,   // No context registry
        None,   // No soul instruction
        vec![], // No workspace instructions
    )
    .await
    .unwrap();

    assert!(prompt.starts_with(
        "Base prompt only.\n\n\n## Agent Runtime Identity\n\
        - Agent Name: Default Assistant\n\
        - Agent ID (Config ID): (unknown)\n\
        - Session ID: (unknown-session)"
    ));
    assert!(prompt.contains("External wake (this session): hooks, webhooks"));
    assert!(!prompt.contains("/api/sessions/(unknown-session)/messages"));
    assert!(prompt.contains("## Session Context"));
    assert!(prompt.contains("<session-context>"));
    assert!(!prompt.contains("passive environment reference only"));
    assert!(!prompt.contains("## Session Context Handling"));
    assert!(!prompt.contains("## Workspace Instructions"));
    assert!(!prompt.contains("## Available Tools & Current State"));
}

fn identity_with_workspace(workspace_root: Option<&str>) -> String {
    let agent_config = crate::agent::AgentConfig {
        id: Some("a".to_string()),
        name: "Agent".to_string(),
        ..Default::default()
    };
    build_stable_prefix(&agent_config, "s-1", workspace_root, None, vec![])
}

#[test]
fn docker_session_shows_the_container_workdir_as_workspace_root() {
    let host = std::path::Path::new("/home/user/.libragent/workspaces/s-1");
    let root = workspace_root_for_prompt(true, host, "/app/");
    assert_eq!(root, "/app");

    let prompt = identity_with_workspace(Some(&root));
    assert!(prompt.contains("- Workspace root (absolute): /app\n"));
    assert!(!prompt.contains("/home/user/.libragent"));
    assert!(prompt.contains("workspaceOverride=\"current\""));
    assert_eq!(workspace_root_for_prompt(true, host, "/"), "/");
}

#[test]
fn host_session_keeps_the_host_workspace_root() {
    let host = std::path::Path::new("/home/user/.libragent/workspaces/s-1");
    let root = workspace_root_for_prompt(false, host, "/workspace");
    assert_eq!(root, host.display().to_string());
    assert!(identity_with_workspace(Some(&root))
        .contains("- Workspace root (absolute): /home/user/.libragent/workspaces/s-1\n"));
    assert!(!identity_with_workspace(None).contains("Workspace root"));
}

#[test]
fn test_active_http_port_prefers_in_process_bound_port() {
    crate::server::set_active_http_port(34567);
    assert_eq!(crate::server::active_http_port(), 34567);
    // Reset so other tests keep the default fallback behavior.
    crate::server::set_active_http_port(0);
}

#[test]
fn test_split_service_context_prompts_deterministic_order() {
    // Create mock service contexts out of order with mixed volatility.
    let mut contexts = std::collections::HashMap::new();

    contexts.insert(
        "tool_c".to_string(),
        crate::mcp::types::ServiceContext::<serde_json::Value> {
            context_prompt: "Context for tool C.".to_string(),
            structured_state: None,
            volatility: crate::mcp::types::ContextVolatility::Volatile,
        },
    );
    contexts.insert(
        "tool_a".to_string(),
        crate::mcp::types::ServiceContext::<serde_json::Value> {
            context_prompt: "Context for tool A.".to_string(),
            structured_state: None,
            volatility: crate::mcp::types::ContextVolatility::Stable,
        },
    );
    contexts.insert(
        "tool_b".to_string(),
        crate::mcp::types::ServiceContext::<serde_json::Value> {
            context_prompt: "Context for tool B.".to_string(),
            structured_state: None,
            volatility: crate::mcp::types::ContextVolatility::Medium,
        },
    );

    let (cacheable_parts, volatile_sections) = split_service_context_prompts(contexts);

    assert_eq!(cacheable_parts, vec!["Context for tool A.".to_string()]);
    // Medium before Volatile; the tool id is the section key (#3383).
    let keys: Vec<&str> = volatile_sections.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, vec!["tool_b", "tool_c"]);
    let texts: Vec<&str> = volatile_sections.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["Context for tool B.", "Context for tool C."]);
}

/// A copy of the volatile-side join logic before the container existed
/// (#3383): `build_volatile_sections_split` pushed the turn-hook header and
/// text, the provider block, then the service header and prompts, and joined
/// the parts with `"\n"`. The fixtures below assert the container renders
/// byte-identically to this.
fn reference_volatile_string(
    hook_turn_text: Option<&str>,
    context_provider_text: Option<&str>,
    volatile_service_prompts: &[String],
) -> String {
    let mut volatile_parts: Vec<String> = Vec::new();
    if let Some(text) = hook_turn_text {
        volatile_parts.push("\n\n## Plugin Hook Turn Context\n".to_string());
        volatile_parts.push(text.to_string());
    }
    if let Some(context) = context_provider_text {
        volatile_parts.push(context.to_string());
    }
    if !volatile_service_prompts.is_empty() {
        volatile_parts.push("\n\n## Available Tools & Current State\n".to_string());
        for prompt in volatile_service_prompts {
            volatile_parts.push(prompt.clone());
        }
    }
    volatile_parts.join("\n")
}

#[test]
fn volatile_sections_render_is_byte_identical_to_the_pre_container_join() {
    let service = |prompt: &str, volatility: crate::mcp::types::ContextVolatility| {
        crate::mcp::types::ServiceContext::<serde_json::Value> {
            context_prompt: prompt.to_string(),
            structured_state: None,
            volatility,
        }
    };
    let section = |key: &str, text: &str| SessionContextSection {
        key: key.to_string(),
        text: text.to_string(),
    };

    // 1. Hook turn text, provider text, one Medium and one Volatile service.
    let mut contexts = std::collections::HashMap::new();
    contexts.insert(
        "tool_c".to_string(),
        service(
            "Context for tool C.",
            crate::mcp::types::ContextVolatility::Volatile,
        ),
    );
    contexts.insert(
        "tool_b".to_string(),
        service(
            "Context for tool B.",
            crate::mcp::types::ContextVolatility::Medium,
        ),
    );
    let (stable, services) = split_service_context_prompts(contexts);
    assert!(stable.is_empty());
    let container = SessionContextSections {
        hook_turn: Some(section("hook_turn", "turn hook text")),
        context_providers: Some(section("context_providers", "provider block")),
        services,
    };
    assert_eq!(container.hook_turn.as_ref().unwrap().key, "hook_turn");
    assert_eq!(
        container.context_providers.as_ref().unwrap().key,
        "context_providers"
    );
    let keys: Vec<&str> = container.services.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, vec!["tool_b", "tool_c"]);
    let prompts: Vec<String> = container.services.iter().map(|s| s.text.clone()).collect();
    assert_eq!(
        container.render(),
        reference_volatile_string(Some("turn hook text"), Some("provider block"), &prompts)
    );

    // 2. No hook turn text.
    let container = SessionContextSections {
        hook_turn: None,
        context_providers: Some(section("context_providers", "provider block")),
        services: Vec::new(),
    };
    assert_eq!(
        container.render(),
        reference_volatile_string(None, Some("provider block"), &[])
    );

    // 3. Empty context-provider text: the builder's trim guard leaves the
    // section unset, exactly where the old code skipped the push.
    let container = SessionContextSections {
        hook_turn: Some(section("hook_turn", "turn hook text")),
        context_providers: None,
        services: Vec::new(),
    };
    assert_eq!(
        container.render(),
        reference_volatile_string(Some("turn hook text"), None, &[])
    );

    // 4. Only Stable services: the volatile side renders empty.
    let mut contexts = std::collections::HashMap::new();
    contexts.insert(
        "tool_a".to_string(),
        service(
            "Stable context.",
            crate::mcp::types::ContextVolatility::Stable,
        ),
    );
    let (stable, services) = split_service_context_prompts(contexts);
    assert_eq!(stable, vec!["Stable context.".to_string()]);
    assert!(services.is_empty());
    let container = SessionContextSections {
        hook_turn: None,
        context_providers: None,
        services,
    };
    assert_eq!(
        container.render(),
        reference_volatile_string(None, None, &[])
    );
    assert!(container.render().is_empty());
    assert_eq!(container.render_or_none(), None);

    // 5. A whitespace-only service prompt is skipped by the split.
    let mut contexts = std::collections::HashMap::new();
    contexts.insert(
        "tool_a".to_string(),
        service(
            "Context for tool A.",
            crate::mcp::types::ContextVolatility::Medium,
        ),
    );
    contexts.insert(
        "tool_ws".to_string(),
        service("   ", crate::mcp::types::ContextVolatility::Volatile),
    );
    let (_, services) = split_service_context_prompts(contexts);
    let keys: Vec<&str> = services.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, vec!["tool_a"]);
    let container = SessionContextSections {
        hook_turn: None,
        context_providers: None,
        services,
    };
    let prompts: Vec<String> = container.services.iter().map(|s| s.text.clone()).collect();
    assert_eq!(
        container.render(),
        reference_volatile_string(None, None, &prompts)
    );

    // 6. Everything empty: the render is empty and the orchestration value
    // stays `None`, as the pre-container `Option<String>` did.
    let container = SessionContextSections::default();
    assert_eq!(
        container.render(),
        reference_volatile_string(None, None, &[])
    );
    assert!(container.render().is_empty());
    assert_eq!(container.render_or_none(), None);
}

// ---- #3792: compaction-mode prompt freeze ----

use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
use crate::agent::state::build_test_session;
use crate::repositories::assistant_repository::AssistantRepository;

fn active_map_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
    let mut map = HashMap::new();
    map.insert(session.metadata.id.clone(), session);
    Arc::new(RwLock::new(map))
}

async fn assistant_with_prompt(id: &str, system_prompt: &str) {
    crate::state::get_assistant_repository()
        .create_assistant(
            id.to_string(),
            "Freeze test".to_string(),
            serde_json::json!({
                "systemPrompt": system_prompt,
                "allowedBuiltInServiceAliases": []
            })
            .to_string(),
        )
        .await
        .expect("assistant row");
}

async fn drift_assistant_prompt(id: &str, system_prompt: &str) {
    crate::state::get_assistant_repository()
        .update_assistant(
            id,
            None,
            Some(
                serde_json::json!({
                    "systemPrompt": system_prompt,
                    "allowedBuiltInServiceAliases": []
                })
                .to_string(),
            ),
        )
        .await
        .expect("assistant drift");
}

/// #3792 (a)+(b): compaction mode keeps `stable_prompt` byte-identical across
/// mid-session drift, keeps the volatile sections live, and rebuilds from the
/// current state once a compaction-style clear drops the snapshot.
#[tokio::test]
async fn compaction_mode_freezes_the_prompt_until_it_is_cleared() {
    use crate::services::hooks::context::{clear_hook_context, push_turn_hook_context};

    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;
    let session_id = "prompt-freeze-frozen";
    clear_hook_context(session_id);

    let mut session = build_test_session(session_id);
    session.metadata.assistant_id = Some("assistant-frozen".to_string());
    assistant_with_prompt("assistant-frozen", "FROZEN-IDENTITY").await;
    let active = active_map_with(session);

    let first = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, true)
        .await
        .expect("first frozen build");
    assert!(
        first.stable_prompt.contains("FROZEN-IDENTITY"),
        "the first request builds from the live assistant config"
    );

    // Mid-session drift: the assistant's systemPrompt changes and a new turn
    // hook context arrives.
    drift_assistant_prompt("assistant-frozen", "DRIFTED-IDENTITY").await;
    push_turn_hook_context(session_id, "turn-drift-probe");

    let second = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, true)
        .await
        .expect("second frozen build");
    assert_eq!(
        second.stable_prompt, first.stable_prompt,
        "the frozen prompt must be byte-identical despite mid-session drift"
    );
    assert!(
        second.session_context.render().contains("turn-drift-probe"),
        "the volatile per-turn sections stay live in compaction mode"
    );

    // The compaction-finish clear: the next request rebuilds from the drift.
    {
        let sessions = active.read().await;
        *sessions
            .get(session_id)
            .expect("session")
            .cached_stable_prompt
            .write()
            .await = None;
    }
    let third = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, true)
        .await
        .expect("post-clear rebuild");
    assert!(
        third.stable_prompt.contains("DRIFTED-IDENTITY"),
        "after the clear, the rebuild picks up the current live state"
    );

    clear_hook_context(session_id);
}

/// #3792 (d): window mode keeps the `source_key` prefix reuse while
/// `cacheable_context` stays live and the snapshot's `tools` stays `None`.
#[tokio::test]
async fn window_mode_reuses_the_prefix_and_keeps_the_rest_live() {
    use crate::services::hooks::context::{clear_hook_context, set_hook_context};

    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;
    let session_id = "prompt-freeze-window";
    clear_hook_context(session_id);

    let mut session = build_test_session(session_id);
    session.metadata.assistant_id = Some("assistant-window".to_string());
    assistant_with_prompt("assistant-window", "WINDOW-IDENTITY").await;
    let active = active_map_with(session);

    let first = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, false)
        .await
        .expect("first window build");
    assert!(first.stable_prompt.contains("WINDOW-IDENTITY"));

    // Hook context that lands after the first request must reach the second
    // prompt: window mode keeps the cacheable fragment live.
    set_hook_context(session_id, "window-cacheable-probe".to_string());
    let second = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, false)
        .await
        .expect("second window build");
    assert!(
        second.stable_prompt.contains("window-cacheable-probe"),
        "window mode must keep cacheable_context live, not frozen"
    );
    assert!(
        second.stable_prompt.contains("WINDOW-IDENTITY"),
        "the stable prefix keeps its source_key reuse"
    );

    let stored = active
        .read()
        .await
        .get(session_id)
        .expect("session")
        .cached_stable_prompt
        .read()
        .await
        .clone()
        .expect("snapshot");
    assert!(
        stored.tools.is_none(),
        "window mode does not freeze the tool array"
    );

    // Drift: window mode re-resolves through the source_key fingerprint.
    drift_assistant_prompt("assistant-window", "WINDOW-DRIFTED").await;
    let third = build_session_system_prompt_split(&active, &env.proxy_manager, session_id, false)
        .await
        .expect("third window build");
    assert!(
        third.stable_prompt.contains("WINDOW-DRIFTED"),
        "window mode picks up drift via the source_key fingerprint"
    );

    clear_hook_context(session_id);
}
