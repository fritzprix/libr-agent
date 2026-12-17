use crate::repositories::session_repository::SessionRepository;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct SessionToolAccess {
    pub session_id: Option<String>,
    pub allowed_builtin_aliases: Option<HashSet<String>>,
    pub allowed_external_server_ids: Option<HashSet<String>>,
    pub agent_id: Option<String>,
}

impl SessionToolAccess {
    pub fn builtin_status(&self, alias: &str) -> (&'static str, Option<String>) {
        match &self.allowed_builtin_aliases {
            Some(allowed) if allowed.contains(alias) => ("[Ready]", None),
            Some(_) => ("[Unsupported in current session]", None),
            None => ("[Ready]", None),
        }
    }

    pub fn external_status(
        &self,
        server_id: &str,
        server_name: &str,
    ) -> (&'static str, Option<String>) {
        match &self.allowed_external_server_ids {
            Some(allowed) if allowed.contains(server_id) => ("[Ready]", None),
            Some(_) => ("[Unsupported in current session]", None),
            None => {
                let _ = (server_name, server_id);
                ("[Unsupported in current session]", None)
            }
        }
    }

    /// Session-access label for verify/list reports.
    ///
    /// Without a session context, returns `"Unknown"` instead of `"Unsupported…"`,
    /// so text and structured `sessionStatus` stay aligned and do not imply a deny decision.
    pub fn external_access_report(
        &self,
        session_id: Option<&str>,
        server_id: &str,
        server_name: &str,
    ) -> (&'static str, String) {
        match session_id {
            Some(sid) => {
                let (status, _) = self.external_status(server_id, server_name);
                (
                    status,
                    format!(
                        "Session access for '{}': {} — verification does not grant tools to an already-running session.",
                        sid, status
                    ),
                )
            }
            None => (
                "Unknown",
                "Session access: unknown (no session context) — verification only checks connectivity."
                    .to_string(),
            ),
        }
    }
}

pub async fn load_session_tool_access(session_id: Option<&str>) -> SessionToolAccess {
    let Some(session_id) = session_id else {
        return SessionToolAccess {
            session_id: None,
            allowed_builtin_aliases: None,
            allowed_external_server_ids: None,
            agent_id: None,
        };
    };

    let repo = crate::state::get_session_repository();
    let session = match repo.get_session(session_id).await {
        Ok(Some(session)) => session,
        _ => {
            return SessionToolAccess {
                session_id: Some(session_id.to_string()),
                allowed_builtin_aliases: None,
                allowed_external_server_ids: None,
                agent_id: None,
            };
        }
    };

    let agent_config = match crate::agent::resolve_agent_config(&session).await {
        Ok(config) => config,
        Err(_) => {
            return SessionToolAccess {
                session_id: Some(session_id.to_string()),
                allowed_builtin_aliases: None,
                allowed_external_server_ids: None,
                agent_id: None,
            };
        }
    };

    let agent_id = agent_config.id.clone().or(session.assistant_id.clone());

    let allowed_builtin_aliases = Some(
        crate::agent::tools::runtime_allowed_builtin_service_aliases(&agent_config)
            .into_iter()
            .collect::<HashSet<_>>(),
    );

    let allowed_external_server_ids = Some(
        agent_config
            .mcp_server_ids
            .into_iter()
            .collect::<HashSet<_>>(),
    );

    SessionToolAccess {
        session_id: Some(session_id.to_string()),
        allowed_builtin_aliases,
        allowed_external_server_ids,
        agent_id,
    }
}

#[cfg(test)]
mod tests {
    use super::load_session_tool_access;
    use crate::repositories::session_repository::{
        SessionMetadata, SessionRepository, SessionToolOverride,
    };

    /// Store the assistant row this session points at, then the session itself.
    async fn init_session_with_assistant(session: SessionMetadata) -> String {
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;

        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_session_repository(
            crate::repositories::session_repository::SqliteSessionRepository::new(db.clone()),
        );
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
        );
        let assistant_id = session.assistant_id.clone().expect("assistant-backed");
        crate::state::get_assistant_repository()
            .create_assistant(
                assistant_id,
                "Tool access".to_string(),
                serde_json::json!({
                    "systemPrompt": "base",
                    "mcpServerIds": ["assistant-server"],
                    "allowedBuiltInServiceAliases": ["planning"]
                })
                .to_string(),
            )
            .await
            .expect("assistant row");

        let session_id = session.id.clone();
        crate::state::get_session_repository()
            .upsert_session(&session)
            .await
            .expect("session row");
        session_id
    }

    fn session_with(access: Option<SessionToolOverride>) -> SessionMetadata {
        let mut session = SessionMetadata::test_fixture("tool-access");
        session.assistant_id = Some("assistant-tool-access".to_string());
        session.tool_config_override = access;
        session
    }

    /// #3518: the `tool` list/verify report reads the resolved config, so it
    /// must show the session override instead of the assistant's values.
    #[tokio::test]
    async fn tool_access_reflects_the_session_tool_override() {
        let _guard = crate::state::lock_test_global_state().await;
        let session_id = init_session_with_assistant(session_with(Some(SessionToolOverride {
            builtin_services: Some(vec!["browser".to_string()]),
            mcp_server_ids: Some(vec!["session-server".to_string()]),
        })))
        .await;

        let access = load_session_tool_access(Some(&session_id)).await;

        let builtin = access.allowed_builtin_aliases.expect("builtin list");
        assert!(builtin.contains("browser"), "{builtin:?}");
        assert!(
            !builtin.contains("planning"),
            "an optional service outside the override is dropped: {builtin:?}"
        );
        let external = access.allowed_external_server_ids.expect("external list");
        assert!(external.contains("session-server"), "{external:?}");
        assert!(!external.contains("assistant-server"), "{external:?}");
        assert_eq!(access.agent_id.as_deref(), Some("assistant-tool-access"));
    }

    /// Without an override the report keeps the assistant's configuration.
    #[tokio::test]
    async fn tool_access_without_an_override_keeps_the_assistant_values() {
        let _guard = crate::state::lock_test_global_state().await;
        let session_id = init_session_with_assistant(session_with(None)).await;

        let access = load_session_tool_access(Some(&session_id)).await;

        let builtin = access.allowed_builtin_aliases.expect("builtin list");
        assert!(builtin.contains("planning"), "{builtin:?}");
        let external = access.allowed_external_server_ids.expect("external list");
        assert!(external.contains("assistant-server"), "{external:?}");
    }
}
