// Scheduled-task session-callback integration tests, split by responsibility (#3443).
//
// The former single scheduled_task_session_callback_tests.rs (1074 lines) crossed
// the 1000-line red threshold of scripts/find_large_files.sh. The directory keeps
// the public module path scheduled_task_session_callback_tests stable for
// integration/mod.rs and groups the tests as:
//
// - harness — shared imports, extract_text_content, make_session
// - callback_crud — create/delete session-callback tests
// - callback_listing — session-callback listing filters
// - toggle — enable/disable/pause semantics and guards
// - session_isolation — cascade cleanup, server isolation, service-context scope
// - runner_and_one_shot — runner cleanup and one-shot remaining-count semantics

mod callback_crud;
mod callback_listing;
mod harness;
mod runner_and_one_shot;
mod session_isolation;
mod toggle;
