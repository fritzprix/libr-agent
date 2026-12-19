// Workspace search integration tests, split by responsibility (#3441).
//
// The former single workspace_search_tests.rs (1851 lines) crossed the
// 1000-line red threshold of scripts/find_large_files.sh. The directory
// keeps the public module path workspace_search_tests stable for
// integration/mod.rs and groups the tests as:
//
// - harness — shared imports and workspace-server builders
// - search_core — filename/content search behavior (skips, rejects, gitignore, pagination)
// - write_file — write_file create/overwrite/append behavior
// - glob_grep — glob_files / grep_files tools and related search paths

mod glob_grep;
pub mod harness;
mod search_core;
mod write_file;
