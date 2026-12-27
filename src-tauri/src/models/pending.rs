//! Two-tier pending queue domain types (#3804).
//!
//! `PendingTier` splits queued user prompts submitted during an active
//! workflow into a non-intrusive follow-up tier (claimed when the workflow
//! finishes) and an intrusive immediate tier (claimed at the start of the
//! next LLM turn). `PendingQueueItem` is the unified wire contract shared by
//! the `PendingQueueUpdated` agent event and the `agent_get_pending_queue`
//! command, so `Message` stays clean and the tier survives session
//! switches and app restarts.

use crate::models::chat::Message;

/// Waiting tier of a queued user prompt (#3804).
///
/// DB representation: `pending_queue.tier` INTEGER (`idle` = 1, `immediate`
/// = 2). Serde representation: snake_case strings for the wire contract.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PendingTier {
    /// Non-intrusive follow-up: stays queued while the current workflow runs
    /// and is claimed by the finish continuation (Tier 1, the default).
    #[default]
    Idle,
    /// Intrusive: claimed at the start of the next LLM turn, ahead of Tier 1
    /// (Tier 2 — the pre-#3804 behavior).
    Immediate,
}

impl PendingTier {
    /// The `pending_queue.tier` column value.
    pub fn as_db(self) -> i32 {
        match self {
            Self::Idle => 1,
            Self::Immediate => 2,
        }
    }

    /// Decode a `pending_queue.tier` column value; unknown values fall back
    /// to the non-intrusive default so a corrupt row never blocks the queue.
    pub fn from_db(value: i32) -> Self {
        match value {
            2 => Self::Immediate,
            _ => Self::Idle,
        }
    }
}

/// One durable waiting prompt with its tier — the unified wire contract for
/// [`crate::agent::events::AgentEvent::PendingQueueUpdated`] and the
/// `agent_get_pending_queue` / `agent_set_pending_prompt_tier` commands.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PendingQueueItem {
    pub message: Message,
    pub tier: PendingTier,
}
