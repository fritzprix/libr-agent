//! Session metadata types, search helpers, repository trait, and SQLite implementation.

mod contract;
mod search;
mod sqlite;
mod types;

pub use contract::SessionRepository;
pub use sqlite::SqliteSessionRepository;
pub use types::{
    SessionAttentionReason, SessionListCursor, SessionListPage, SessionMetadata, SessionStatus,
    SessionToolOverride,
};
