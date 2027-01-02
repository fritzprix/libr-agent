//! Summary persistence and the post-compaction resume handoff: writes the
//! compact-context record, emits telemetry, resumes or continues pending
//! workflow, and fires the Compact hooks (issue #3669 split of
//! `persistence.rs`).

use super::super::context::save_compact_context;
use super::super::CompactResponseOutcome;
use super::runtime::{CompactPersistenceRuntime, ProductionCompactPersistenceRuntime};
use super::tokens::invalidate_retained_tail_prompt_token_checkpoints;
use super::{CompactSummaryPersistenceContext, CompactSummaryPersistenceData};
use crate::agent::compaction_telemetry::CompactionTelemetryEventDraft;
use crate::agent::llm::types::CompactStatePhase;
use crate::agent::state::CompactionResumeAction;
use crate::repositories::CompactContextRecord;

pub(in super::super) async fn persist_compact_summary_and_resume(
    context: CompactSummaryPersistenceContext<'_>,
    summary: String,
) -> Result<CompactResponseOutcome, String> {
    let CompactSummaryPersistenceContext {
        data,
        event_dispatcher,
        session_repo,
        proxy_manager,
    } = context;
    let runtime = ProductionCompactPersistenceRuntime {
        session_repo,
        active_sessions: data.active_sessions,
        proxy_manager,
        events: event_dispatcher,
    };
    let hook_dispatcher = crate::services::hooks::execute::DefaultHookDispatcher;
    persist_compact_summary_and_resume_with_runtime(data, &runtime, &hook_dispatcher, summary).await
}

pub(super) async fn persist_compact_summary_and_resume_with_runtime(
    context: CompactSummaryPersistenceData<'_>,
    runtime: &dyn CompactPersistenceRuntime,
    hook_dispatcher: &dyn crate::services::hooks::execute::HookDispatcher,
    summary: String,
) -> Result<CompactResponseOutcome, String> {
    let record = CompactContextRecord {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: context.session_id.to_string(),
        to_id: context.to_id.clone(),
        condensed_count: Some(context.compacted_delta_count),
        summary,
        created_at: chrono::Utc::now().timestamp_millis(),
    };
    invalidate_retained_tail_prompt_token_checkpoints(
        context.active_sessions,
        context.session_id,
        &context.to_id,
    )
    .await?;
    save_compact_context(context.active_sessions, context.session_id, record).await?;

    // Drop stale todos before resume Think so handoff is the post-compact
    // residue SSOT. Goal and scratchpad are retained.
    crate::agent::planning_reset::clear_todos_after_successful_compaction(context.session_id).await;

    {
        let compaction = {
            let active = context.active_sessions.read().await;
            active
                .get(context.session_id)
                .map(|session| session.compaction.clone())
        };
        if let Some(compaction) = compaction {
            compaction
                .push_telemetry_event(CompactionTelemetryEventDraft {
                    phase: context.telemetry_phase,
                    to_id: Some(context.to_id.clone()),
                    condensed_count: Some(context.compacted_delta_count),
                    error: None,
                    epoch_path: context.epoch_path.clone(),
                    fallback_path: context.fallback_path.clone(),
                    raw_output_path: context.raw_output_path.clone(),
                    prompt_tokens_before: None,
                    prompt_tokens_after_projection: None,
                })
                .await;
        }
    }

    let resume_action = {
        let active = context.active_sessions.read().await;
        if let Some(session) = active.get(context.session_id) {
            Some(session.compaction.complete_success().await)
        } else {
            None
        }
    };
    let resume_action = resume_action.unwrap_or(CompactionResumeAction::Nothing);

    log::info!(
        "📌 Compact completion decision for session {}: action={}",
        context.session_id,
        match &resume_action {
            CompactionResumeAction::Nothing => "nothing",
            CompactionResumeAction::ResumeCompletion => "resume_completion",
        }
    );
    if let Err(error) = runtime.emit_compact_finished(
        context.session_id.to_string(),
        context.session_name,
        CompactStatePhase::Succeeded,
        None,
    ) {
        log::warn!(
            "Failed to emit compact finished state for session {} after successful compaction: {}",
            context.session_id,
            error
        );
    }

    // #3007: the `PostCompact` matcher value is the compaction trigger
    // ("auto" / "manual"), matching the `PreCompact` convention: a resumed
    // completion means the compaction was auto-triggered by context
    // pressure, a bare settle means the user asked for it. Computed here
    // because `resume_action` is moved into `continue_pending_after_compaction_with`.
    let post_compact_trigger = match &resume_action {
        CompactionResumeAction::ResumeCompletion => "auto",
        CompactionResumeAction::Nothing => "manual",
    };
    // #3792: drop the frozen prompt snapshot so the resumed request — auto or
    // manual — rebuilds `stable_prefix`, `cacheable_context`, and `tools` from
    // the compacted state instead of reusing the pre-compaction prefix.
    {
        let active = context.active_sessions.read().await;
        if let Some(session) = active.get(context.session_id) {
            *session.cached_stable_prompt.write().await = None;
        }
    }
    // #3858: drop the process-wide remembered strip route alongside it. A
    // media rejection remembered before compaction described the pre-compaction
    // payload; the resumed session runs on a fresh compacted prefix and must
    // not pre-strip its media on the strength of that stale memory.
    crate::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory();
    crate::agent::workflow::compact_pending::continue_pending_after_compaction_with(
        context.active_sessions,
        context.session_id,
        resume_action,
        || {
            runtime.spawn_resume_completion(context.session_id, "LLM completion");
        },
        || runtime.start_workflow_from_pending_queue(context.session_id),
    )
    .await?;

    hook_dispatcher.spawn_session_start(
        context.session_id,
        crate::services::hooks::SessionStartSource::Compact,
    );

    // #3007 / #3071 G1.4: production emission site for PostCompact.
    let mut post_compact_params = crate::services::hooks::HookEnvelopeParams::new(
        context.session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PostCompact,
    );
    post_compact_params.compact_source = Some(post_compact_trigger.to_string());
    post_compact_params.compact_trigger = Some(post_compact_trigger.to_string());
    let _ = hook_dispatcher
        .dispatch(
            crate::services::hooks::HookEvent::PostCompact,
            post_compact_trigger,
            &post_compact_params,
            context.session_id,
        )
        .await;

    Ok(CompactResponseOutcome { retried: false })
}

#[cfg(test)]
mod tests {
    use super::super::super::OUTPUT_CAP_SUMMARY_ERROR;
    use super::super::retry::retry_invalid_compact_summary_if_possible;
    use super::*;
    use crate::agent::compaction_telemetry::CompactionTelemetryPhase;
    use crate::agent::context::registry::ContextRegistry;
    use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
    use crate::agent::llm::types::CompactRequest;
    use crate::agent::state::{AgentSession, CompactionKind};
    use crate::repositories::{SessionMetadata, SessionRepository, SqliteSessionRepository};
    use crate::services::hooks::execute::RecordingHookDispatcher;
    use crate::services::hooks::HookEvent;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    #[derive(Default)]
    struct RecordingCompactRuntime {
        finished_phases: std::sync::Mutex<Vec<CompactStatePhase>>,
        resumed_sessions: std::sync::Mutex<Vec<String>>,
        started_pending_sessions: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl CompactPersistenceRuntime for RecordingCompactRuntime {
        fn emit_compact_finished(
            &self,
            _session_id: String,
            _session_name: Option<String>,
            phase: CompactStatePhase,
            _error: Option<String>,
        ) -> Result<(), String> {
            self.finished_phases
                .lock()
                .expect("finished_phases lock")
                .push(phase);
            Ok(())
        }

        fn spawn_resume_completion(&self, session_id: &str, _log_label: &'static str) {
            self.resumed_sessions
                .lock()
                .expect("resumed_sessions lock")
                .push(session_id.to_string());
        }

        async fn start_workflow_from_pending_queue(&self, session_id: &str) -> Result<(), String> {
            self.started_pending_sessions
                .lock()
                .expect("started_pending_sessions lock")
                .push(session_id.to_string());
            Ok(())
        }
    }

    async fn run_compaction_with_kind(
        kind: CompactionKind,
        expected_trigger: &str,
        expect_resume: bool,
    ) {
        let _lock = crate::state::lock_test_global_state().await;
        let env = init_isolated_test_env().await;
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(env.db.as_ref().clone()));

        let sid = format!("compact-hook-{}-{}", expected_trigger, uuid::Uuid::new_v4());
        let session = SessionMetadata::test_fixture(&sid);
        session_repo
            .upsert_session(&session)
            .await
            .expect("insert test session");
        let agent_session = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        agent_session
            .compaction
            .try_begin(kind, Some("msg-1".to_string()), 1_000)
            .await;

        let active_sessions = Arc::new(RwLock::new(HashMap::from([(sid.clone(), agent_session)])));
        let runtime = RecordingCompactRuntime::default();
        let hooks = RecordingHookDispatcher::new();

        persist_compact_summary_and_resume_with_runtime(
            CompactSummaryPersistenceData {
                active_sessions: &active_sessions,
                session_id: &sid,
                session_name: Some("compact-test".to_string()),
                to_id: "msg-1".to_string(),
                compacted_delta_count: 1,
                telemetry_phase: CompactionTelemetryPhase::Succeeded,
                epoch_path: None,
                fallback_path: None,
                raw_output_path: None,
            },
            &runtime,
            &hooks,
            "compacted summary".to_string(),
        )
        .await
        .expect("persist_compact_summary_and_resume should succeed with injected runtimes");

        assert!(matches!(
            runtime
                .finished_phases
                .lock()
                .expect("finished_phases")
                .as_slice(),
            [CompactStatePhase::Succeeded]
        ));
        assert_eq!(
            !runtime
                .resumed_sessions
                .lock()
                .expect("resumed_sessions")
                .is_empty(),
            expect_resume
        );

        let observed = hooks.events_for_session(&sid);
        assert!(
            observed.iter().any(|entry| {
                entry.event == HookEvent::PostCompact && entry.matcher_value == expected_trigger
            }),
            "expected PostCompact with trigger '{expected_trigger}', observed: {observed:?}"
        );
    }

    #[tokio::test]
    async fn persist_compact_summary_and_resume_dispatches_post_compact_for_auto_and_manual() {
        run_compaction_with_kind(CompactionKind::Preflight, "auto", true).await;
        run_compaction_with_kind(CompactionKind::Manual, "manual", false).await;
    }

    /// #3375: a summary cut at the provider output cap must not be re-sent.
    /// The retry ladder skips it, and the hard fallback still persists and
    /// resumes the session.
    #[tokio::test]
    async fn output_cap_error_skips_retry_and_hard_fallback_resumes() {
        let _lock = crate::state::lock_test_global_state().await;
        let env = init_isolated_test_env().await;
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(env.db.as_ref().clone()));

        let sid = "compact-output-cap-3375";
        let session = SessionMetadata::test_fixture(sid);
        session_repo
            .upsert_session(&session)
            .await
            .expect("insert test session");
        let agent_session = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        agent_session
            .compaction
            .try_begin(
                CompactionKind::Preflight,
                Some("tail-cap".to_string()),
                1_000,
            )
            .await;
        // Make the state retryable so the skip below proves the cap gate
        // itself, not an empty ladder: preflight blocks the workflow and a
        // current request exists.
        agent_session
            .compaction
            .set_current_request(CompactRequest {
                session_id: sid.to_string(),
                session_name: "compact-test".to_string(),
                messages: Vec::new(),
                to_id: "boundary-cap".to_string(),
                compacted_delta_count: 1,
                parent_request: None,
                resume_completion_after_compact: true,
            })
            .await;
        let active_sessions = Arc::new(RwLock::new(HashMap::from([(
            sid.to_string(),
            agent_session,
        )])));

        let outcome = retry_invalid_compact_summary_if_possible(
            &active_sessions,
            sid,
            OUTPUT_CAP_SUMMARY_ERROR,
        )
        .await
        .expect("the cap skip must not error");
        assert!(outcome.is_none(), "a cut summary must not be retried");
        assert_eq!(
            active_sessions
                .read()
                .await
                .get(sid)
                .expect("session should exist")
                .compaction
                .summary_retry_count()
                .await,
            0,
            "the retry ladder must not be touched for an output-cap error"
        );

        // The hard fallback that follows the skip still persists and resumes:
        // a preflight compaction continues the blocked turn (#3375).
        let runtime = RecordingCompactRuntime::default();
        let hooks = RecordingHookDispatcher::new();
        persist_compact_summary_and_resume_with_runtime(
            CompactSummaryPersistenceData {
                active_sessions: &active_sessions,
                session_id: &sid,
                session_name: Some("compact-test".to_string()),
                to_id: "boundary-cap".to_string(),
                compacted_delta_count: 1,
                telemetry_phase: CompactionTelemetryPhase::HardFallback,
                epoch_path: None,
                fallback_path: None,
                raw_output_path: None,
            },
            &runtime,
            &hooks,
            "deterministic hard-fallback summary".to_string(),
        )
        .await
        .expect("hard-fallback persistence should succeed");
        let resumed = runtime
            .resumed_sessions
            .lock()
            .expect("resumed_sessions")
            .clone();
        assert!(
            resumed.iter().any(|id| id == sid),
            "preflight hard fallback must resume the session, resumed: {resumed:?}"
        );
    }

    /// #3858: a successful compaction clears the remembered strip route, so
    /// the resumed session does not pre-strip its media because of a
    /// rejection remembered from the pre-compaction payload.
    #[tokio::test]
    async fn compaction_clears_remembered_strip_route() {
        use crate::agent::llm::rust_executor::media_assist_fallback::{
            clear_strip_route_memory, confirm_strip_mimes_for_route, should_strip_for_route,
        };
        let _lock = crate::state::lock_test_global_state().await;
        let env = init_isolated_test_env().await;
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(env.db.as_ref().clone()));

        let sid = "compact-strip-route-3858";
        let session = SessionMetadata::test_fixture(sid);
        session_repo
            .upsert_session(&session)
            .await
            .expect("insert test session");
        let agent_session = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        agent_session
            .compaction
            .try_begin(CompactionKind::Manual, Some("msg-1".to_string()), 1_000)
            .await;
        let active_sessions = Arc::new(RwLock::new(HashMap::from([(
            sid.to_string(),
            agent_session,
        )])));

        clear_strip_route_memory();
        confirm_strip_mimes_for_route("p3858", "m3858", &["image/png".to_string()]);
        assert!(should_strip_for_route("p3858", "m3858"));

        let runtime = RecordingCompactRuntime::default();
        let hooks = RecordingHookDispatcher::new();
        persist_compact_summary_and_resume_with_runtime(
            CompactSummaryPersistenceData {
                active_sessions: &active_sessions,
                session_id: &sid,
                session_name: Some("compact-test".to_string()),
                to_id: "msg-1".to_string(),
                compacted_delta_count: 1,
                telemetry_phase: CompactionTelemetryPhase::Succeeded,
                epoch_path: None,
                fallback_path: None,
                raw_output_path: None,
            },
            &runtime,
            &hooks,
            "compacted summary".to_string(),
        )
        .await
        .expect("persist_compact_summary_and_resume should succeed");

        assert!(
            !should_strip_for_route("p3858", "m3858"),
            "#3858: successful compaction must clear the remembered strip route"
        );
    }
}
