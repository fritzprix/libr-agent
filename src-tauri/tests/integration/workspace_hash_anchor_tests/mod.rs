#![cfg(feature = "workspace-edit-file")]
//
// Workspace hash-anchor edit-file integration tests, split by responsibility (#3441).
//
// The former single workspace_hash_anchor_tests.rs (1238 lines) crossed the
// 1000-line red threshold of scripts/find_large_files.sh. The directory
// keeps the public module path workspace_hash_anchor_tests stable for
// integration/mod.rs, preserves the workspace-edit-file feature gate,
// and groups the tests as:
//
// - harness — shared imports and anchor/line helpers
// - anchor_format — anchor format and schema tests
// - edit_file_single — single-file edit_file tests
// - edit_files_batch — batch edit_files tests (order, diffs, truncation)
// - edit_edge_cases — multiline, legacy aliases, and guardrail tests

mod anchor_format;
mod edit_edge_cases;
mod edit_file_single;
mod edit_files_batch;
mod harness;
