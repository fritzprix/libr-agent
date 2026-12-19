//! Stdio manager tests (#3684), split from the former single-file `tests.rs`
//! into purposeful groups. The `#[cfg(test)]` gate lives on the `mod tests`
//! declaration in `stdio_manager/mod.rs` and covers this whole tree.

mod harness;
mod manager_config;
mod spawn_lifecycle;
mod startup_timeout;
