use crate::models::chat::Message;
use crate::models::pending::PendingTier;
use std::collections::{HashMap, HashSet};
use tokio::sync::oneshot;

/// Tracks the state of pending tool executions for a conversational turn
#[derive(Debug)]
pub struct PendingToolExecution {
    pub message_id: String,
    pub total_expected: usize,
    /// Maps tool_call_id to tool_name for event emission
    pub tool_names: HashMap<String, String>,
    /// Tool call IDs expected for the current message execution
    pub expected_tool_call_ids: HashSet<String>,
    /// Tool call IDs already completed for the current message execution
    pub completed_tool_call_ids: HashSet<String>,
    /// History rows that must wait until this batch completes so tool-call /
    /// tool-result pairing stays contiguous for provider APIs.
    pub deferred_history_append: Vec<Message>,
}

/// Which waiting prompts an orchestration path may claim (#3804).
///
/// Tier 2 (`Immediate`, "Next turn") is claimed by turn-completion paths;
/// Tier 1 (`Idle`, "When idle") only drains when the session has nothing
/// else to do. A workflow that continues on the same session (stop-hook
/// restart, `continue_workflow_if_pending_events`, Docker pre-arm) must not
/// steal Tier 2 prompts — use [`ClaimScope::All`] there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClaimScope {
    /// Only Tier 2 prompts may be claimed.
    #[default]
    Tier2Only,
    /// Both tiers may be claimed.
    All,
}

/// Pending events waiting to be processed by the workflow
#[derive(Debug, Clone)]
pub enum PendingEvent {
    /// Stores Message ID plus its waiting tier (#3804).
    Message { id: String, tier: PendingTier },
}

impl PendingEvent {
    pub fn message_id(&self) -> &str {
        match self {
            PendingEvent::Message { id, .. } => id,
        }
    }

    pub fn tier(&self) -> PendingTier {
        match self {
            PendingEvent::Message { tier, .. } => *tier,
        }
    }
}

fn claimable(scope: ClaimScope, event: &PendingEvent) -> bool {
    !matches!(
        (scope, event.tier()),
        (ClaimScope::Tier2Only, PendingTier::Idle)
    )
}

/// Manages pending events for a session
#[derive(Debug, Default)]
pub struct PendingEventManager {
    events: Vec<PendingEvent>,
}

impl PendingEventManager {
    pub fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// Insert while keeping the internal order equal to claim order:
    /// Tier 2 events ahead of Tier 1, FIFO within a tier (#3804).
    pub fn add(&mut self, event: PendingEvent) {
        if event.tier() == PendingTier::Immediate {
            // Insert after the last Tier 2 event (before the first Tier 1).
            let index = self
                .events
                .iter()
                .position(|e| e.tier() == PendingTier::Idle)
                .unwrap_or(self.events.len());
            self.events.insert(index, event);
        } else {
            self.events.push(event);
        }
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    /// Whether any Tier 2 ("Next turn") prompt is waiting (#3804).
    pub fn has_tier2(&self) -> bool {
        self.events
            .iter()
            .any(|event| event.tier() == PendingTier::Immediate)
    }

    /// Drain the next claimable event — Tier 2 ahead of Tier 1, FIFO within
    /// a tier — leaving the rest queued. With [`ClaimScope::Tier2Only`] the
    /// scan skips Tier 1 prompts entirely.
    pub fn drain_one_message(&mut self, scope: ClaimScope) -> Option<PendingEvent> {
        let index = self
            .events
            .iter()
            .position(|event| claimable(scope, event))?;
        Some(self.events.remove(index))
    }

    /// Drain all claimable events (tier order, FIFO within a tier) and return
    /// their message ids.
    pub fn drain_messages(&mut self, scope: ClaimScope) -> Vec<String> {
        let mut messages = Vec::new();
        self.drain_events(scope).into_iter().for_each(|event| {
            messages.push(event.message_id().to_string());
        });
        messages
    }

    /// Drain all claimable events (tier order, FIFO within a tier).
    pub fn drain_events(&mut self, scope: ClaimScope) -> Vec<PendingEvent> {
        let mut drained = Vec::new();
        self.events.retain(|event| {
            if claimable(scope, event) {
                drained.push(event.clone());
                false
            } else {
                true
            }
        });
        drained
    }

    /// Re-insert events at the front, preserving their order and tiers.
    /// Re-sorts afterwards so the claim-order invariant survives a mixed-tier
    /// restore batch (stable: same-tier relative order is kept).
    pub fn restore_front_pending_messages(&mut self, events: &[PendingEvent]) {
        for event in events.iter().rev() {
            self.events.insert(0, event.clone());
        }
        self.events
            .sort_by_key(|event| matches!(event.tier(), PendingTier::Idle));
    }

    /// Whether a specific message id is currently waiting.
    pub fn contains_message(&self, message_id: &str) -> bool {
        self.events
            .iter()
            .any(|event| event.message_id() == message_id)
    }

    /// Remove a specific pending message id. Returns its tier when found so
    /// callers can restore it with the original tier (#3804).
    pub fn remove_message(&mut self, message_id: &str) -> Option<PendingTier> {
        let index = self
            .events
            .iter()
            .position(|event| event.message_id() == message_id)?;
        Some(match self.events.remove(index) {
            PendingEvent::Message { tier, .. } => tier,
        })
    }

    /// Change the tier of a waiting message and re-sort into claim order
    /// (#3804). Returns true when the message was waiting.
    pub fn set_tier(&mut self, message_id: &str, tier: PendingTier) -> bool {
        let mut found = false;
        for event in &mut self.events {
            let PendingEvent::Message { id, tier: current } = event;
            if id == message_id {
                *current = tier;
                found = true;
            }
        }
        if found {
            // Tier 2 before Tier 1, FIFO within each tier (stable sort).
            self.events
                .sort_by_key(|event| matches!(event.tier(), PendingTier::Idle));
        }
        found
    }

    /// Snapshot of pending message ids in claim order (tier, then FIFO).
    pub fn message_ids(&self) -> Vec<String> {
        self.events
            .iter()
            .map(|event| event.message_id().to_string())
            .collect()
    }

    /// Snapshot of `(message_id, tier)` pairs in claim order (#3804).
    pub fn entries(&self) -> Vec<(String, PendingTier)> {
        self.events
            .iter()
            .map(|event| (event.message_id().to_string(), event.tier()))
            .collect()
    }

    pub fn count(&self) -> usize {
        self.events.len()
    }

    #[allow(dead_code)]
    pub fn has_pending(&self) -> bool {
        !self.events.is_empty()
    }
}

/// Data for a pending tool execution approval
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingApprovalKind {
    Standard,
    Hard,
}

/// Data for a pending tool execution approval
#[derive(Debug)]
pub struct PendingApprovalData {
    pub sender: oneshot::Sender<bool>,
    pub tool_name: String,
    pub arguments: String,
    pub approval_kind: PendingApprovalKind,
    pub request_id: Option<String>,
    pub description: Option<String>,
    pub input_preview: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, tier: PendingTier) -> PendingEvent {
        PendingEvent::Message {
            id: id.to_string(),
            tier,
        }
    }

    #[test]
    fn test_pending_event_manager_flow() {
        let mut manager = PendingEventManager::new();
        assert!(!manager.has_pending());

        manager.add(event("msg1", PendingTier::Idle));
        manager.add(event("msg2", PendingTier::Idle));
        assert!(manager.has_pending());
        assert_eq!(manager.count(), 2);
        assert_eq!(manager.message_ids(), vec!["msg1", "msg2"]);

        let first = manager.drain_one_message(ClaimScope::All);
        assert_eq!(
            first.map(|e| e.message_id().to_string()).as_deref(),
            Some("msg1")
        );
        assert_eq!(manager.count(), 1);

        assert_eq!(manager.remove_message("msg2"), Some(PendingTier::Idle));
        assert!(!manager.has_pending());
        assert_eq!(manager.count(), 0);
    }

    #[test]
    fn test_clear_events() {
        let mut manager = PendingEventManager::new();
        manager.add(event("msg1", PendingTier::Idle));

        manager.clear();
        assert!(!manager.has_pending());
        assert_eq!(manager.count(), 0);
        assert!(manager.drain_messages(ClaimScope::All).is_empty());
    }

    #[test]
    fn test_tier_ordering_and_claim_scope() {
        let mut manager = PendingEventManager::new();
        manager.add(event("idle-1", PendingTier::Idle));
        manager.add(event("imm-1", PendingTier::Immediate));
        manager.add(event("idle-2", PendingTier::Idle));

        // Insert keeps claim order: Tier 2 first, FIFO within a tier.
        assert_eq!(manager.message_ids(), vec!["imm-1", "idle-1", "idle-2"]);

        // Tier2Only skips Tier 1 entirely.
        let claimed = manager.drain_one_message(ClaimScope::Tier2Only);
        assert_eq!(
            claimed.map(|e| e.message_id().to_string()).as_deref(),
            Some("imm-1")
        );

        // After the Tier 2 prompt is gone, Tier2Only finds nothing.
        assert!(manager.drain_one_message(ClaimScope::Tier2Only).is_none());
        assert!(!manager.has_tier2());

        // All drains both tiers, Tier 2 ahead of Tier 1.
        let all = manager.drain_events(ClaimScope::All);
        assert_eq!(
            all.iter().map(|e| e.message_id()).collect::<Vec<_>>(),
            vec!["idle-1", "idle-2"]
        );
    }

    #[test]
    fn test_set_tier_reorders_and_reports() {
        let mut manager = PendingEventManager::new();
        manager.add(event("a", PendingTier::Idle));
        manager.add(event("b", PendingTier::Idle));

        assert!(manager.set_tier("a", PendingTier::Immediate));
        assert_eq!(manager.message_ids(), vec!["a", "b"]);
        assert!(manager.has_tier2());

        assert!(manager.set_tier("b", PendingTier::Immediate));
        // Stable within the tier: insertion order is kept.
        assert_eq!(manager.message_ids(), vec!["a", "b"]);

        assert!(manager.set_tier("a", PendingTier::Idle));
        assert_eq!(manager.message_ids(), vec!["b", "a"]);

        assert!(!manager.set_tier("missing", PendingTier::Immediate));
    }

    #[test]
    fn test_restore_front_preserves_tiers() {
        let mut manager = PendingEventManager::new();
        manager.add(event("kept", PendingTier::Idle));

        manager.restore_front_pending_messages(&[
            event("r1", PendingTier::Immediate),
            event("r2", PendingTier::Idle),
        ]);
        assert_eq!(manager.message_ids(), vec!["r1", "r2", "kept"]);
        assert_eq!(
            manager.remove_message("r1"),
            Some(PendingTier::Immediate),
            "restored event keeps its original tier"
        );
    }
}
