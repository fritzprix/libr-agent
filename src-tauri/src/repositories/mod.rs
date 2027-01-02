pub mod assistant_repository;
pub mod attachments_repository;
pub mod compact_context_repository;
pub mod error;
pub mod in_memory_session_repository;
pub mod knowledge_repository;
pub mod knowledge_v2_repository;
pub mod known_peers_repository;
pub mod mcp_server_repository;
pub mod message_repository;
pub mod pending_queue_repository;
pub mod planning_repository;
pub mod playbook_repository;
pub mod scheduled_task_repository;
pub mod session_child_context;
pub mod session_org_context;
pub mod session_repository;
pub mod settings_repository;

// Re-export core types for easier imports
pub use crate::utils::pagination::{Page, PaginationParams};
pub use assistant_repository::{AssistantRepository, SqliteAssistantRepository};
pub use attachments_repository::{AttachmentsRepository, SqliteAttachmentsRepository};
pub use compact_context_repository::{
    CompactContextRecord, CompactContextRepository, SqliteCompactContextRepository,
};
pub use error::DbError;
pub use in_memory_session_repository::InMemorySessionRepository;
pub use knowledge_repository::{KnowledgeRepository, SqliteKnowledgeRepository};
pub use knowledge_v2_repository::{
    KnowledgeChunkDetail, KnowledgeChunkPage, KnowledgeDeleteSummary, KnowledgeGraphEntity,
    KnowledgeGraphRelationship, KnowledgeListCursor, KnowledgeV2Repository,
    SqliteKnowledgeV2Repository,
};
pub use known_peers_repository::{KnownPeersRepository, SqliteKnownPeersRepository};
pub use mcp_server_repository::{MCPServerRepository, SqliteMCPServerRepository};
pub use message_repository::{
    MessageForwardPage, MessageIndexDocument, MessageRepository, SqliteMessageRepository,
};
pub use pending_queue_repository::{
    PendingQueueEntry, PendingQueueRepository, SqlitePendingQueueRepository,
};
pub use planning_repository::{PlanningRepository, SqlitePlanningRepository};
pub use playbook_repository::{PlaybookRepository, SqlitePlaybookRepository};
pub use scheduled_task_repository::{
    CreateScheduledTaskParams, ScheduledTaskRepository, SqliteScheduledTaskRepository,
    UpdateScheduledTaskParams,
};
pub use session_child_context::{
    build_child_sessions_context, format_active_sessions_notice, format_child_sessions_context,
};
pub use session_org_context::build_explicit_org_layer_context;
pub use session_repository::{
    SessionListCursor, SessionListPage, SessionMetadata, SessionRepository, SessionStatus,
    SessionToolOverride, SqliteSessionRepository,
};
pub use settings_repository::{SettingsRepository, SqliteSettingsRepository};

pub(crate) fn format_session_label(session: &SessionMetadata) -> String {
    let display_id = crate::utils::session_id::display_session_id(&session.id);
    match session.name.as_deref() {
        Some(name) if !name.is_empty() => format!("{} — {}", display_id, name),
        _ => display_id,
    }
}
