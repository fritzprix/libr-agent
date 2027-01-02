#[cfg(feature = "gui")]
mod channel_commands;
#[cfg(feature = "gui")]
mod compaction_commands;
mod contracts;
#[cfg(feature = "gui")]
mod session_commands;
#[cfg(feature = "gui")]
mod ui_actions;
#[cfg(feature = "gui")]
mod workflow_commands;

#[cfg(feature = "gui")]
pub use channel_commands::{
    agent_inject_channel_message, agent_inject_channel_message_auto,
    agent_respond_channel_permission,
};
#[cfg(feature = "gui")]
pub use compaction_commands::{
    agent_get_compact_context, agent_handle_compact_error, agent_handle_compact_response,
};
pub use contracts::{
    AgentOpenSessionResponse, AgentResponse, AgentSessionListResponse, CancelWorkflowOutcome,
    CancelWorkflowResult, CreateAgentSessionRequest, CreateAgentSessionWithMessageRequest,
    ExecuteUiTauriActionRequest, InjectChannelMessageAutoRequest, InjectChannelMessageRequest,
    InjectMessagesRequest, ListAgentSessionsRequest, PendingApprovalSnapshot,
    RespondChannelPermissionRequest, SendUserMessageRequest, SessionListCursorDto,
    ToolCancellation, ToolExecutionResult, UpdateAgentConfigRequest,
};
#[cfg(feature = "gui")]
pub use session_commands::{
    agent_add_attachment, agent_call_builtin_tool, agent_cancel_user_prompt,
    agent_clear_all_sessions, agent_count_sessions, agent_create_session,
    agent_create_session_with_initial_message, agent_delete_attachment, agent_delete_session,
    agent_delete_session_only, agent_execute_command, agent_factory_reset, agent_fork_session,
    agent_get_all_sessions, agent_get_available_tools, agent_get_child_session_ids,
    agent_get_child_sessions, agent_get_descendant_session_ids, agent_get_service_contexts,
    agent_get_session, agent_get_tools, agent_get_user_prompt, agent_init_session_with_messages,
    agent_list_attention_sessions, agent_list_plugin_commands, agent_list_sessions,
    agent_mark_session_viewed, agent_open_session, agent_reset_session_tool_override,
    agent_resume_session, agent_set_execution_mode, agent_submit_user_prompt,
    agent_toggle_session_bookmark, agent_update_session_config, agent_update_session_name,
};
#[cfg(feature = "gui")]
pub use ui_actions::agent_execute_ui_tauri_action;
#[cfg(feature = "gui")]
pub use workflow_commands::{
    agent_append_tool_messages, agent_cancel_pending_prompt, agent_cancel_workflow,
    agent_edit_user_message, agent_get_pending_approval_counts, agent_get_pending_queue,
    agent_handle_llm_error, agent_handle_llm_response, agent_handle_tool_result,
    agent_inject_messages, agent_pause_workflow, agent_regenerate_last_turn,
    agent_report_llm_streaming_issue, agent_respond_tool_approval, agent_resume_workflow,
    agent_send_message, agent_set_pending_prompt_tier, agent_terminate_workflow,
};
