use crate::agent::events::AgentEventDispatcher;
use crate::agent::session_manager::AgentSessionManager;
use crate::agent::state::AgentSession;
use crate::models::chat::Message;
use crate::repositories::{MessageRepository, SessionStatus};
use crate::search::message_index::{MessageSearchEngine, SearchResult};
use crate::state::get_message_repository;
use crate::utils::pagination::{paginate_in_memory, Page};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::RwLock;

/// Soft cap for in-memory BM25 engines (desktop: few concurrent sessions).
const MAX_INDEX_CACHE_ENTRIES: usize = 32;

struct IndexCache {
    engines: HashMap<String, Arc<MessageSearchEngine>>,
    /// Insertion order for FIFO eviction (KISS; not access-recency LRU).
    order: VecDeque<String>,
}

/// Global cache for loaded search indices (session_id -> shared engine).
/// Stored behind `Arc` so cache hits do not deep-clone the BM25 index.
static INDEX_CACHE: once_cell::sync::Lazy<Mutex<IndexCache>> = once_cell::sync::Lazy::new(|| {
    Mutex::new(IndexCache {
        engines: HashMap::new(),
        order: VecDeque::new(),
    })
});

/// Inserts `engine` into a locked index cache: replaces an existing entry
/// for the session (keeping its FIFO position) or inserts it fresh,
/// evicting the oldest entry when the cache is at capacity.
fn put_engine_in_cache(cache: &mut IndexCache, session_id: &str, engine: Arc<MessageSearchEngine>) {
    if cache.engines.contains_key(session_id) {
        cache.engines.insert(session_id.to_string(), engine);
        return;
    }
    while cache.engines.len() >= MAX_INDEX_CACHE_ENTRIES {
        match cache.order.pop_front() {
            Some(evict_key) => {
                cache.engines.remove(&evict_key);
            }
            None => break,
        }
    }
    cache.order.push_back(session_id.to_string());
    cache.engines.insert(session_id.to_string(), engine);
}

/// Publishes a freshly built engine for `session_id` into the global index
/// cache, replacing any stale entry (#3797). Background rebuilds call this
/// after `build_session_index` so the search path serves the new engine
/// immediately instead of a cached stale one until eviction or restart.
pub fn cache_session_index(session_id: &str, engine: MessageSearchEngine) -> Result<(), String> {
    let mut cache = INDEX_CACHE
        .lock()
        .map_err(|e| format!("Cache lock error: {e}"))?;
    put_engine_in_cache(&mut cache, session_id, Arc::new(engine));
    Ok(())
}

/// Compares two messages for content equality to detect duplicate user messages.
/// - ⚠️ Designed to work ONLY with user-role messages (user-message-only).
/// - Returns false if either message is not role "user".
/// - Returns false if attachments differ.
/// - Normalizes text content (collapses whitespace) before comparison.
/// - Returns false if content contains non-Text variants (e.g., Image) for safety.
fn messages_content_equal(a: &Message, b: &Message) -> bool {
    if a.role != b.role || a.role != "user" {
        return false;
    }

    if a.attachments != b.attachments {
        return false;
    }

    if a.content.len() != b.content.len() {
        return false;
    }

    for (ca, cb) in a.content.iter().zip(b.content.iter()) {
        match (ca, cb) {
            (
                crate::mcp::types::MCPContent::Text { text: ta, .. },
                crate::mcp::types::MCPContent::Text { text: tb, .. },
            ) => {
                let normalize = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                if normalize(ta) != normalize(tb) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}
fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Generates a normalized signature for a message to detect consecutive duplicates.
/// Compares content items, thinking, tool_call_id, and tool calls while ignoring volatile fields.
///
/// `tool_call_id` must be part of the signature: loop-prevention (and similar) can emit
/// multiple tool results with identical text for different calls in one batch. Dropping
/// those breaks the tool_call → tool_result chain and leaves the UI in a loading state.
pub(crate) fn message_signature(msg: &Message) -> Option<String> {
    let mut parts = Vec::new();

    // 0. tool_call_id — distinguishes otherwise-identical tool result messages
    if let Some(tool_call_id) = &msg.tool_call_id {
        parts.push(format!("tool_call_id:{}", tool_call_id));
    }

    // 1. content (Text, Thinking, Image, Audio, Resource, ToolCall)
    for c in &msg.content {
        match c {
            crate::mcp::types::MCPContent::Text { text, .. } => {
                parts.push(format!("text:{}", normalize_whitespace(text)));
            }
            crate::mcp::types::MCPContent::Thinking { thinking, .. } => {
                parts.push(format!("thinking:{}", normalize_whitespace(thinking)));
            }
            crate::mcp::types::MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                parts.push(format!(
                    "image:{}:{}:{}",
                    data.as_deref().unwrap_or(""),
                    uri.as_deref().unwrap_or(""),
                    mime_type
                ));
            }
            crate::mcp::types::MCPContent::Audio {
                data,
                uri,
                mime_type,
            } => {
                parts.push(format!(
                    "audio:{}:{}:{}",
                    data.as_deref().unwrap_or(""),
                    uri.as_deref().unwrap_or(""),
                    mime_type
                ));
            }
            crate::mcp::types::MCPContent::Video {
                data,
                uri,
                mime_type,
            } => {
                parts.push(format!(
                    "video:{}:{}:{}",
                    data.as_deref().unwrap_or(""),
                    uri.as_deref().unwrap_or(""),
                    mime_type
                ));
            }
            crate::mcp::types::MCPContent::Resource { resource, .. } => {
                parts.push(format!(
                    "resource:{}",
                    serde_json::to_string(resource).unwrap_or_default()
                ));
            }
            crate::mcp::types::MCPContent::ToolCall {
                name, arguments, ..
            } => {
                parts.push(format!(
                    "toolcall_content:{}:{}",
                    name,
                    normalize_whitespace(arguments)
                ));
            }
        }
    }

    // 2. thinking 별도 필드
    if let Some(t) = &msg.thinking {
        parts.push(format!("thinking_field:{}", normalize_whitespace(t)));
    }

    // 3. tool_calls
    if let Some(tcs) = &msg.tool_calls {
        for tc in tcs {
            parts.push(format!(
                "toolcall:{}:{}",
                tc.function.name,
                normalize_whitespace(&tc.function.arguments)
            ));
        }
    }

    if parts.is_empty() {
        return None;
    }
    Some(parts.join("|||"))
}

pub struct MessageService;

impl MessageService {
    /// Delete a single message by ID.
    /// Also removes the message from the in-memory cache of active sessions to maintain consistency.
    pub async fn delete_message(
        message_id: String,
        session_manager: &AgentSessionManager,
    ) -> Result<(), String> {
        // First, get the message to find which session it belongs to
        let repo = get_message_repository();

        // Find the message's session_id before deleting
        // We need to load it to identify which session cache to update
        let message = repo
            .get_by_id(&message_id)
            .await
            .map_err(|e| format!("Failed to query message by id {}: {}", message_id, e))?;

        if message.is_none() {
            log::warn!(
                "delete_message: message {} not found in database, nothing to delete",
                message_id
            );
        }

        let session_id = message.map(|m| m.session_id);

        // Delete from database
        repo.delete_by_id(&message_id)
            .await
            .map_err(|e| e.to_string())?;

        // Update in-memory cache if this session is active
        if let Some(sid) = session_id {
            if let Err(e) = session_manager
                .remove_message_from_cache(&sid, &message_id)
                .await
            {
                log::warn!(
                    "Failed to remove message {} from in-memory cache for session {}: {}",
                    message_id,
                    sid,
                    e
                );
                // Don't fail the entire operation - DB is already updated
            }
        }

        Ok(())
    }

    /// Load or rebuild the search index for a session.
    async fn get_or_build_index(session_id: &str) -> Result<Arc<MessageSearchEngine>, String> {
        let repo = get_message_repository();

        // Check if index exists and is up to date
        let is_dirty = repo
            .is_index_dirty(session_id)
            .await
            .map_err(|e| e.to_string())?;

        // Try to load from cache first
        {
            let cache = INDEX_CACHE
                .lock()
                .map_err(|e| format!("Cache lock error: {e}"))?;
            if let Some(engine) = cache.engines.get(session_id) {
                if !is_dirty {
                    return Ok(Arc::clone(engine));
                }
            }
        }

        // If dirty or not cached, rebuild
        let engine = Arc::new(crate::search::service::build_session_index(session_id).await?);

        // Cache the engine with bounded FIFO eviction
        {
            let mut cache = INDEX_CACHE
                .lock()
                .map_err(|e| format!("Cache lock error: {e}"))?;
            put_engine_in_cache(&mut cache, session_id, Arc::clone(&engine));
        }

        Ok(engine)
    }

    /// Search messages using BM25 full-text search.
    ///
    /// # Arguments
    /// * `query` - Search query string
    /// * `session_id` - Optional session ID to search within (if None, searches all sessions)
    /// * `page` - Page number (1-indexed)
    /// * `page_size` - Number of results per page
    ///
    /// # Returns
    /// Paginated search results with relevance scores
    pub async fn search_messages(
        query: String,
        session_id: Option<String>,
        page: u64,
        page_size: u64,
    ) -> Result<Page<SearchResult>, String> {
        if query.trim().is_empty() {
            return Ok(Page::new(Vec::new(), page, page_size, 0));
        }

        // Calculate search limit to ensure we fetch enough results for the requested page
        // We multiply by 2 to account for potential relevance variance or future filtering
        let search_limit = page
            .saturating_mul(page_size)
            .saturating_mul(2)
            .min(usize::MAX as u64) as usize;

        let all_results = if let Some(target_session) = session_id {
            // Per-session behavior (cached index)
            let engine = Self::get_or_build_index(&target_session).await?;
            engine.search(&query, search_limit)?
        } else {
            // Global search: build a temporary index from messages across all sessions
            let engine = crate::search::service::build_global_temporary_index().await?;
            engine.search(&query, search_limit)?
        };

        // Use shared in-memory pagination logic
        Ok(paginate_in_memory(all_results, page, page_size))
    }

    /// Queues a user message for a busy session.
    /// Persists to DB + durable pending_queue index without touching `session.messages`.
    pub async fn queue_user_message(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        user_message: &Message,
    ) -> Result<(), String> {
        crate::agent::pending_queue::enqueue_pending_user_message(
            active_sessions,
            dispatcher,
            session_id,
            user_message,
        )
        .await
    }

    /// Same as [`queue_user_message`] with an explicit waiting tier (#3804).
    /// Used to re-queue taken prompts with their original tier.
    pub async fn queue_user_message_with_tier(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        user_message: &Message,
        tier: crate::models::pending::PendingTier,
    ) -> Result<(), String> {
        crate::agent::pending_queue::enqueue_pending_user_message_with_tier(
            active_sessions,
            dispatcher,
            session_id,
            user_message,
            tier,
        )
        .await
    }

    /// Appends a user message to the session cache and persists it to the database.
    /// This handles deduplication, caching, UI event emission, and DB persistence
    /// explicitly for the `start_workflow` execution path.
    /// Callers must ensure `ensure_cache_initialized` has been called before invoking this.
    pub async fn append_user_message_to_session(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        user_message: &Message,
    ) -> Result<(), String> {
        // 1. Add user message to in-memory cache FIRST (immediate, non-blocking)
        {
            let sessions = active_sessions.read().await;
            let session = sessions
                .get(session_id)
                .ok_or_else(|| format!("Session not found: {}", session_id))?;

            let mut messages = session.messages.write().await;

            // Deduplicate: Check if message ID already exists
            if messages.iter().any(|m| m.id == user_message.id) {
                log::warn!(
                    "Ignoring duplicate user message in session cache: {}",
                    user_message.id
                );
                return Ok(());
            }

            messages.push(user_message.clone());
            crate::agent::state::enforce_cached_message_limit(&mut messages);

            log::info!(
                "📥 Message stack after user message: session={}, count={}, latest_message={}",
                session_id,
                messages.len(),
                user_message.id
            );
        } // Lock released

        // 2. Emit UI event (immediate)
        let message_added_event = crate::agent::events::AgentEvent::MessageAdded {
            session_id: session_id.to_string(),
            message: Box::new(user_message.clone()),
        };
        dispatcher
            .emit_agent_event(message_added_event)
            .map_err(|e| format!("Failed to emit MessageAdded event: {}", e))?;

        // 3. Persist to DB synchronously to ensure data integrity
        let repo = get_message_repository();
        if let Err(e) = repo.insert(user_message).await {
            log::error!(
                "Failed to save user message to DB: session={}, msg_id={}, error={}",
                session_id,
                user_message.id,
                e
            );
            return Err(format!("Failed to persist message: {}", e));
        }

        Ok(())
    }

    /// Append messages into a session cache and DB without triggering workflow or touching pending_queue.
    pub async fn append_messages_without_workflow(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String> {
        Self::inject_messages_to_session(active_sessions, dispatcher, session_id, messages, true)
            .await
    }

    /// Injects messages into a session cache, optionally triggering events immediately
    /// or queueing them for a running workflow. Messages deferred into the
    /// busy session's pending queue wait in Tier 1 (`idle`, the non-intrusive
    /// default); use [`inject_messages_to_session_with_tier`] for another
    /// tier (#3859).
    pub async fn inject_messages_to_session(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        messages: Vec<Message>,
        emit_events_immediately: bool,
    ) -> Result<(), String> {
        Self::inject_messages_to_session_with_tier(
            active_sessions,
            dispatcher,
            session_id,
            messages,
            emit_events_immediately,
            crate::models::pending::PendingTier::Idle,
        )
        .await
    }

    /// Same as [`inject_messages_to_session`], with an explicit waiting tier
    /// for messages deferred into a busy session's pending queue (#3859):
    /// `PendingTier::Immediate` (Tier 2) is claimed at the start of the next
    /// LLM turn ahead of Tier 1 prompts.
    pub async fn inject_messages_to_session_with_tier(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &dyn AgentEventDispatcher,
        session_id: &str,
        mut messages: Vec<Message>,
        emit_events_immediately: bool,
        tier: crate::models::pending::PendingTier,
    ) -> Result<(), String> {
        crate::agent::lifecycle::ensure_cache_initialized(active_sessions, session_id).await?;

        // Busy/queued path: durable FIFO waiting prompts only (no active-context pollution).
        if !emit_events_immediately {
            let mut user_messages = Vec::new();
            let mut non_user_messages = Vec::new();

            for msg in messages {
                if msg.role == "user" {
                    user_messages.push(msg);
                } else {
                    log::warn!(
                        "Non-user message (role: {}, id: {}) bypassed pending_queue during busy/queued session: {}",
                        msg.role,
                        msg.id,
                        session_id
                    );
                    non_user_messages.push(msg);
                }
            }

            for msg in user_messages {
                crate::agent::pending_queue::enqueue_pending_user_message_with_tier(
                    active_sessions,
                    dispatcher,
                    session_id,
                    &msg,
                    tier,
                )
                .await?;
            }

            if non_user_messages.is_empty() {
                return Ok(());
            }

            // Non-user messages bypass pending_queue and are committed to history
            // (deferred when a tool batch is open — see below).
            messages = non_user_messages;
        }

        // Open tool batches require contiguous assistant→tool pairing. Park any
        // non-completing history rows only while the session is still Busy with
        // a live batch — otherwise a stale pending_execution would hang forever.
        {
            let mut sessions = active_sessions.write().await;
            let session = sessions
                .get_mut(session_id)
                .ok_or_else(|| format!("Session not found: {}", session_id))?;
            if session.metadata.status == SessionStatus::Busy {
                if let Some(pending) = session.pending_execution.as_mut() {
                    let completes_open_batch = !messages.is_empty()
                        && messages.iter().all(|msg| {
                            msg.role == "tool"
                                && msg
                                    .tool_call_id
                                    .as_ref()
                                    .is_some_and(|id| pending.expected_tool_call_ids.contains(id))
                        });
                    if !completes_open_batch {
                        log::info!(
                            "Deferring {} history message(s) until open tool batch completes for session {}",
                            messages.len(),
                            session_id
                        );
                        pending.deferred_history_append.append(&mut messages);
                        return Ok(());
                    }
                }
            } else if let Some(pending) = session.pending_execution.take() {
                // Ghost batch outside Busy: release parked rows into this commit
                // so they are not lost, then clear the stale marker.
                if !pending.deferred_history_append.is_empty() {
                    log::warn!(
                        "Flushing {} deferred history message(s) for non-Busy session {} (status={:?})",
                        pending.deferred_history_append.len(),
                        session_id,
                        session.metadata.status
                    );
                    let mut released = pending.deferred_history_append;
                    released.append(&mut messages);
                    messages = released;
                }
            }
        }

        // ── Phase 1: Message dedup + In-memory push ───────────────────────
        // Hold `active_sessions` only for the in-memory mutation. Drop before
        // SQLite persistence so session spawn/switch/reset are not blocked.
        {
            let sessions = active_sessions.read().await;
            let session = sessions
                .get(session_id)
                .ok_or_else(|| format!("Session not found: {}", session_id))?;

            // 1a. Capture last-message signature while holding the lock
            let last_msg_sig = {
                let session_messages = session.messages.read().await;
                session_messages.last().and_then(message_signature)
            };

            // 1b. Filter out repeated messages (no lock needed)
            // Note: User messages are bypassed here as they have custom pop-and-replace
            // logic in Phase 1c and need to be recorded in the database.
            let mut current_last_sig = last_msg_sig;
            messages.retain(|msg| {
                if msg.role == "user" {
                    if let Some(sig) = message_signature(msg) {
                        current_last_sig = Some(sig);
                    }
                    return true;
                }
                let sig = message_signature(msg);
                if let Some(ref last_sig) = current_last_sig {
                    if sig == Some(last_sig.clone()) {
                        log::info!(
                            "Skipping repeated message: session={}, msg_id={}, role={}",
                            session_id,
                            msg.id,
                            msg.role
                        );
                        return false;
                    }
                }
                if let Some(ref s) = sig {
                    current_last_sig = Some(s.clone());
                }
                true
            });

            // Early return if all messages were deduped
            if messages.is_empty() {
                return Ok(());
            }

            // 1c. Push remaining messages (re-acquire write lock)
            {
                let mut session_messages = session.messages.write().await;

                for msg in &messages {
                    // Trailing duplicate user messages discard
                    if msg.role == "user" {
                        while let Some(last) = session_messages.last() {
                            if !messages_content_equal(msg, last) {
                                break;
                            }
                            session_messages.pop();
                            log::info!(
                                "Discarded trailing duplicate user message (content match): \
                                 session={}, new={}",
                                session_id,
                                msg.id
                            );
                        }
                    }

                    session_messages.push(msg.clone());
                }

                crate::agent::state::enforce_cached_message_limit(&mut session_messages);
            }
        } // active_sessions + session.messages locks released

        // ── Phase 2: Persist to DB (SYNC — crash-safe) ──────────────────────
        {
            let repo = get_message_repository();
            for msg in &messages {
                if let Err(e) = repo.insert(msg).await {
                    log::error!(
                        "Failed to persist injected message to DB: session={}, msg_id={}, error={}",
                        session_id,
                        msg.id,
                        e
                    );
                    return Err(format!("Failed to persist message: {}", e));
                }
            }
        }

        // ── Phase 3: Emit UI events ─────────────────────────────────────────
        for msg in &messages {
            let event = crate::agent::events::AgentEvent::MessageAdded {
                session_id: session_id.to_string(),
                message: Box::new(msg.clone()),
            };
            if let Err(e) = dispatcher.emit_agent_event(event) {
                // Headless / mock app contexts may not have a live event loop.
                log::warn!("Failed to emit MessageAdded event: {e}");
            }
        }

        Ok(())
    }
}
#[cfg(test)]
mod index_cache_tests {
    //! #3797: a background rebuild must publish its fresh engine into
    //! `INDEX_CACHE`, replacing any stale entry for the session.
    use super::{cache_session_index, put_engine_in_cache, IndexCache, MAX_INDEX_CACHE_ENTRIES};
    use crate::search::message_index::{MessageDocument, MessageSearchEngine};
    use std::sync::Arc;

    fn engine_with(session_id: &str, doc_count: usize) -> MessageSearchEngine {
        let documents = (0..doc_count)
            .map(|i| MessageDocument {
                id: format!("{session_id}-doc-{i}"),
                session_id: session_id.to_string(),
                content: format!("needle {i} for {session_id}"),
                created_at: 1_700_000_000_000 + i as i64,
            })
            .collect();
        MessageSearchEngine::build_from_documents(session_id.to_string(), documents, 1000)
            .expect("engine builds from documents")
    }

    fn cached_doc_count(session_id: &str) -> Option<usize> {
        super::INDEX_CACHE
            .lock()
            .expect("cache lock")
            .engines
            .get(session_id)
            .map(|engine| engine.doc_count())
    }

    #[test]
    fn put_engine_in_cache_replaces_existing_entry_without_reordering() {
        let mut cache = IndexCache {
            engines: Default::default(),
            order: Default::default(),
        };
        put_engine_in_cache(&mut cache, "s1", Arc::new(engine_with("s1", 1)));
        put_engine_in_cache(&mut cache, "s2", Arc::new(engine_with("s2", 1)));
        // Replace s1: value updates, FIFO order keeps s1 first.
        put_engine_in_cache(&mut cache, "s1", Arc::new(engine_with("s1", 7)));
        assert_eq!(cache.engines.get("s1").unwrap().doc_count(), 7);
        assert_eq!(cache.order, ["s1", "s2"]);
        assert_eq!(cache.engines.len(), 2);
    }

    #[test]
    fn put_engine_in_cache_evicts_oldest_at_capacity() {
        let mut cache = IndexCache {
            engines: Default::default(),
            order: Default::default(),
        };
        for i in 0..MAX_INDEX_CACHE_ENTRIES {
            let key = format!("filler-{i}");
            put_engine_in_cache(&mut cache, &key, Arc::new(engine_with(&key, 1)));
        }
        assert_eq!(cache.engines.len(), MAX_INDEX_CACHE_ENTRIES);
        put_engine_in_cache(&mut cache, "overflow", Arc::new(engine_with("overflow", 1)));
        assert!(cache.engines.contains_key("overflow"));
        assert!(!cache.engines.contains_key("filler-0"));
        assert_eq!(cache.engines.len(), MAX_INDEX_CACHE_ENTRIES);
    }

    #[test]
    fn cache_session_index_publishes_fresh_engine_globally() {
        // Unique key per run: the global cache is shared with other tests.
        let session_id = "3797-publishes-fresh-engine";
        assert!(
            cached_doc_count(session_id).is_none(),
            "precondition: no stale entry for the test key"
        );
        cache_session_index(session_id, engine_with(session_id, 1)).expect("cache insert");
        assert_eq!(cached_doc_count(session_id), Some(1));

        // The rebuild path replaces the stale engine in place.
        cache_session_index(session_id, engine_with(session_id, 2)).expect("cache replace");
        assert_eq!(cached_doc_count(session_id), Some(2));
    }
}
