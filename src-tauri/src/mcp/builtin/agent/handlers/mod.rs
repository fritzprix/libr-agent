//! Agent builtin MCP tool handlers.
//!
//! Shared helpers live in sibling modules; tool entrypoints remain in
//! `check_session`, `configs`, `orgs`, and `sessions`.

mod check_session;
mod check_session_results;
mod configs;
mod delegation;
mod devices;
#[cfg(test)]
mod devices_tests;
mod enrichment;
#[cfg(test)]
mod missing_param_tests;
mod orgs;
mod sessions;
mod shared;

pub use check_session::check_session;
pub use check_session_results::{
    build_cancelled_wait_check_session_result_from_messages,
    build_paused_check_session_result_from_messages, build_paused_child_check_session_result,
    build_terminal_check_session_result_from_messages, build_wait_check_session_result,
};
pub use configs::{
    build_agent_config_echo_message, build_agent_config_response_data,
    config_needs_tool_configuration, create_agent, create_agent_follow_ups,
    create_agent_next_actions, list_agent_configs_for_test, list_agents_or_sessions,
    list_delegated_sessions_for_test, update_agent,
};
pub use delegation::{
    is_delegated_descendant_session, load_accessible_delegated_session, prepare_teamwork_workspace,
};
pub use devices::list_devices;
pub use enrichment::{
    append_check_session_context_to_message, apply_check_session_enrichment,
    check_session_enrichment_from_metadata, check_session_enrichment_from_metadata_with_caller,
    format_check_session_context_text, format_workspace_metadata_line,
    format_workspace_status_note, resolve_check_session_enrichment, CheckSessionEnrichment,
    WorkspaceRelation,
};
pub use orgs::{
    create_org, create_org_scaffold_preflight, existing_explicit_org_identity, get_org,
    inspect_teamwork_scaffold, stamp_org_identity_into_manifest,
    teamwork_scaffold_optional_host_script_guidance, teamwork_scaffold_writefile_guidance,
    TeamworkScaffoldStatus,
};
pub use sessions::{
    compact_session_context, delete_session, is_inherit_workspace_override, message_to_session,
    org_child_inherited_docker_workspace, parse_message_to_session_wait_config,
    resolve_spawn_workspace_binding, spawn_session, stop_session,
};
