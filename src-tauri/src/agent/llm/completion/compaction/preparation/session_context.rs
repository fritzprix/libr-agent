//! Epoch-frozen session-context block restoration (#3384) for the compacted
//! payload: re-inserts the frozen blocks whose anchors survived, byte-identical
//! to the last normal request.

use crate::agent::llm::SessionContextBlock;
use crate::agent::state::AgentSession;
use crate::models::chat::Message;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Re-inserts the epoch-frozen `<session-context>` blocks (#3384) of the
/// stored epoch state into the compacted payload, byte-identical to the
/// last normal request and placed around each anchor exactly as the
/// request layout places them (before the anchor, or after it for the
/// rule 4 tail placement). Blocks whose anchor message the payload dropped
/// are skipped — the anchor and its block leave the prefix together, and
/// the next normal request's epoch validation replaces the block anyway.
pub(super) async fn restore_frozen_session_context_blocks(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    compact_messages: Vec<Message>,
) -> Vec<Message> {
    let blocks: Vec<SessionContextBlock> = {
        let active = active_sessions.read().await;
        match active.get(session_id) {
            Some(session) => session
                .session_context_epoch
                .read()
                .await
                .as_ref()
                .map(|state| state.blocks.clone())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    };
    if blocks.is_empty() {
        return compact_messages;
    }
    crate::agent::llm::reinsert_frozen_session_context_blocks(session_id, &blocks, compact_messages)
}
