mod assistants;
mod channel;
mod compact_context;
mod events;
mod health;
pub(crate) mod helpers;
pub(crate) mod messages;
mod pairing;
pub(crate) mod prompts;
mod sessions;
mod settings;
mod types;
mod wake;

// Re-export endpoints so existing routes.rs does not break
pub use assistants::{get_assistant, get_assistants};
pub use channel::{
    inject_channel_message, inject_channel_message_auto, respond_channel_permission,
};
pub use compact_context::get_compact_context;
pub use events::get_session_events;
pub use health::health;
pub use messages::{get_messages, send_message};
pub use pairing::handle_pairing_request;
pub use prompts::respond_channel_prompt;
pub use sessions::{
    create_session, delete_session, get_child_sessions, get_session, list_sessions, open_session,
    patch_session, resume_session_workflow, terminate_session,
};
// Re-exported for the remote Session API (#3659), which reads session status
// through the same snapshot function as `GET /api/sessions/:id`.
pub(crate) use sessions::session_status_snapshot;
pub use settings::{
    get_complexity_model_mapping, get_preferred_model, put_complexity_model_mapping,
};
pub use types::{ListSessionsResponse, SessionListItem, SessionStatusResponse};
pub use wake::wake_session;
