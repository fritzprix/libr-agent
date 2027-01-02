use super::AgentSessionManager;
use crate::models::chat::Message;

impl AgentSessionManager {
    /// Start an agent workflow for a session
    pub async fn start_workflow(
        &self,
        session_id: String,
        user_message: Message,
    ) -> Result<(), String> {
        self.ensure_session_active(&session_id).await?;
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::start_workflow(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &dispatcher,
            session_id,
            user_message,
        )
        .await
    }

    /// Pause a running workflow
    pub async fn pause_workflow(&self, session_id: String) -> Result<(), String> {
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::pause_workflow(
            &self.session_repo,
            &self.active_sessions,
            dispatcher.as_ref(),
            session_id,
        )
        .await
    }

    /// Resume a paused workflow
    /// Reload the session (this prepares the Docker runtime again, or fails when the container
    /// cannot be used) and then resume its workflow. Retry after an error must use this:
    /// [`Self::resume_workflow`] alone skips the runtime when the session is already in memory.
    ///
    /// Both callers (`agent_resume_workflow`, `POST /api/sessions/:id/resume`) are
    /// explicit user/API actions.
    pub async fn resume_session_and_workflow(&self, session_id: &str) -> Result<(), String> {
        self.resume_session(session_id)
            .await
            .map_err(|e| format!("Failed to resume session: {}", e))?;
        self.resume_workflow(session_id.to_string())
            .await
            .map_err(|e| format!("Failed to resume workflow: {}", e))
    }

    pub async fn resume_workflow(&self, session_id: String) -> Result<(), String> {
        self.ensure_session_active(&session_id).await?;
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::resume_workflow(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &dispatcher,
            session_id,
        )
        .await
    }

    /// Discard the last completed assistant turn (idle only) and re-run completion.
    pub async fn regenerate_last_turn(
        &self,
        session_id: String,
    ) -> Result<crate::agent::workflow::TruncateLastTurnPlan, String> {
        self.ensure_session_active(&session_id).await?;
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::regenerate_last_turn(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &dispatcher,
            session_id,
        )
        .await
    }

    /// Edit a user message (#3753): remove the edited message and every later
    /// message (idle only), then re-add the edited message and run the agent
    /// again from that point.
    pub async fn edit_user_message(
        &self,
        session_id: String,
        message_id: String,
        message: Message,
    ) -> Result<crate::agent::workflow::EditUserMessagePlan, String> {
        self.ensure_session_active(&session_id).await?;
        if message.session_id != session_id || message.role != "user" {
            return Err(format!(
                "Cannot edit: the new message must be a user message of session {session_id}"
            ));
        }
        let dispatcher = self.event_dispatcher();
        let plan = crate::agent::workflow::edit_user_message(
            &self.active_sessions,
            &dispatcher,
            session_id.clone(),
            message_id,
        )
        .await?;
        // Re-add the edited message and start the workflow from there. The
        // transcript now ends with the previous completed assistant turn,
        // where `resume_workflow` does nothing, so injection is the start
        // path for the rerun (#3753).
        self.inject_messages(session_id, vec![message]).await?;
        Ok(plan)
    }

    /// Terminate a running workflow
    pub async fn terminate_session(&self, session_id: String) -> Result<(), String> {
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::terminate_session(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            dispatcher.as_ref(),
            session_id,
        )
        .await
    }

    /// Cancel a running workflow
    pub async fn cancel_workflow(
        &self,
        session_id: String,
    ) -> Result<crate::commands::agent_commands::CancelWorkflowResult, String> {
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::cancel_workflow(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            dispatcher.as_ref(),
            session_id,
        )
        .await
    }

    /// Handle tool execution result from frontend
    pub async fn handle_tool_result(
        &self,
        session_id: String,
        tool_call_id: String,
        result: crate::commands::agent_commands::ToolExecutionResult,
    ) -> Result<(), String> {
        let dispatcher = self.event_dispatcher();
        crate::agent::workflow::continue_workflow_after_tool(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            dispatcher.as_ref(),
            session_id,
            tool_call_id,
            result,
        )
        .await
    }
}
