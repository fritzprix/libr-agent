// Workflow settlement durability integration tests, split by responsibility (#3443).
//
// The former single workflow_settlement_durability_tests.rs (1583 lines) crossed
// the 1000-line red threshold of scripts/find_large_files.sh. The directory keeps
// the public module path workflow_settlement_durability_tests stable for
// integration/mod.rs and groups the tests as:
//
// - harness — shared imports, dispatchers, restart stubs, SettlementHarness, builders
// - settlement_persistence — terminal-message persistence and settle-to-idle paths
// - process_wake — real-process completion, wake delivery, and idle preservation
// - hook_stop — stop_turn_from_hook settlement and queued-prompt restarts

mod harness;
mod hook_stop;
mod process_wake;
mod settlement_persistence;
