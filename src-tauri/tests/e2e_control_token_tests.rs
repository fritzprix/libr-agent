//! E2E control plane guard + handler tests (debug builds only).
//!
//! Two layers, both deterministic without env vars or process globals:
//!
//! 1. **Wiring**: the real production chain from
//!    `e2e_control_guarded_routes_with_capability` — the same function
//!    `server/routes.rs` uses — so removing the loopback Host guard or the
//!    loopback peer guard from the wiring fails these tests.
//! 2. **Handlers**: the pure dispatch decisions behind `handle_user_prompt`
//!    and `handle_tool_approval` (stale requestId, answer/cancel/unknown,
//!    approval status mapping). A live `AgentSessionManager` needs a Tauri
//!    app handle, which integration tests cannot construct, so the handlers
//!    delegate those decisions to the tested pure functions.

//!
//! Split by responsibility (#3445): `harness` (shared constants and the
//! production-chain builders), `capability_guard`, `wiring_routes`, `picker_route`,
//! `window`, `user_prompt`, `circuit_break`, `ui_routes`. Parts are declared below
//! with `#[path]` and keep the debug-only gate; the facade stays the single
//! top-level test binary entrypoint (no `main.rs`, see
//! scripts/run-rust-tests-sequential.cjs).

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/capability_guard.rs"]
mod capability_guard;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/devices_seed_route.rs"]
mod devices_seed_route;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/circuit_break.rs"]
mod circuit_break;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/harness.rs"]
mod harness;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/picker_route.rs"]
mod picker_route;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/ui_routes.rs"]
mod ui_routes;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/user_prompt.rs"]
mod user_prompt;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/window.rs"]
mod window;

#[cfg(debug_assertions)]
#[path = "e2e_control_token_tests/wiring_routes.rs"]
mod wiring_routes;

/// Shared integration-test DB helpers, used by the devices-seed route tests.
#[cfg(debug_assertions)]
mod common;

/// E-2 (#2672): release builds must never serve `/api/e2e-control/*`.
///
/// The guarantee is compile-time: the module declaration, the capability
/// token init, and both route-merge sites are gated behind a strictly
/// conjunctive debug-only `#[cfg(...)]` attribute — either
/// `#[cfg(debug_assertions)]` or `#[cfg(all(debug_assertions, feature =
/// "gui"))]` in either argument order — so release binaries cannot compile
/// the routes in at all. The headless libragent-cli build may stack the extra
/// `feature = "gui"` gate, which can only further restrict what compiles.
/// Disjunctive (`any(...)`) or negated (`not(...)`) gates would expose
/// `/api/e2e-control/*` in release builds, so the pin accepts only the
/// canonical conjunctive forms. Integration tests always run against a
/// debug build and cannot link a release binary, so this test pins the
/// source-level invariant directly: if the debug gate is removed from any
/// site and release could serve the control plane, this test fails.
#[test]
fn e2e_control_stays_compile_time_gated() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let gated_sites = [
        ("src/server/mod.rs", "pub mod e2e_control;"),
        ("src/server/mod.rs", "e2e_control::init_capability_token();"),
        ("src/server/routes.rs", "let e2e_routes ="),
        (
            "src/server/routes.rs",
            "let core = core.or(e2e_routes).boxed();",
        ),
    ];
    for (file, needle) in gated_sites {
        let source = std::fs::read_to_string(manifest.join(file))
            .unwrap_or_else(|err| panic!("cannot read {file}: {err}"));
        let gated = source
            .lines()
            .zip(source.lines().skip(1))
            .any(|(prev, line)| {
                let prev = prev.trim();
                line.contains(needle)
                    && matches!(
                        prev,
                        "#[cfg(debug_assertions)]"
                            | "#[cfg(all(debug_assertions, feature = \"gui\"))]"
                            | "#[cfg(all(feature = \"gui\", debug_assertions))]"
                    )
            });
        assert!(
            gated,
            "{file}: `{needle}` is no longer immediately preceded by \
             a strictly conjunctive debug-only #[cfg(...)] gate — \
             release builds could serve /api/e2e-control/* (2672 E-2)"
        );
    }
}
