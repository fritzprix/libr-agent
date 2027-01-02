//! Process-wide memory of the `(provider, model)` route that required media
//! fallback, plus the MIME types confirmed rejected on it (#3864).
//!
//! Split out of `media_assist_fallback` to keep that module focused (G1.2,
//! #3898). Every item is re-exported from `media_assist_fallback`, so all
//! existing call sites — including `src-tauri/tests/` integration tests that
//! import `media_assist_fallback::clear_strip_route_memory` — keep their paths.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

/// The remembered route plus the MIME types confirmed rejected on it
/// (#3864). One route is remembered at a time; a route change or
/// [`clear_strip_route_memory`] resets the whole entry.
type StripRouteMemory = Option<(String, HashSet<String>)>;

static REMEMBERED_STRIP_ROUTE_KEY: LazyLock<Mutex<StripRouteMemory>> =
    LazyLock::new(|| Mutex::new(None));

pub fn media_assist_capability_route_key(provider: &str, model: &str) -> String {
    format!("{}\0{}", provider.trim(), model.trim())
}

/// Confirm `mimes` as rejected by the `(provider, model)` route (#3864):
/// outbound payloads for this route pre-strip/convert exactly these MIME
/// types and leave every other media type untouched. Confirmations on the
/// same route union; a route change or [`clear_strip_route_memory`] resets
/// the memory.
pub fn confirm_strip_mimes_for_route(provider: &str, model: &str, mimes: &[String]) {
    let key = media_assist_capability_route_key(provider, model);
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return;
    };
    let stale = match guard.as_ref() {
        Some((route, _)) => *route != key,
        None => true,
    };
    if stale {
        *guard = Some((key, HashSet::new()));
    }
    if let Some((_, confirmed)) = guard.as_mut() {
        for mime in mimes {
            let normalized = mime.trim().to_lowercase();
            if !normalized.is_empty() {
                confirmed.insert(normalized);
            }
        }
    }
}

/// True when outbound messages for this route should be pre-converted/stripped.
/// Changing provider or model clears the remembered route.
pub fn should_strip_for_route(provider: &str, model: &str) -> bool {
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return false;
    };
    let Some((ref remembered, _)) = *guard else {
        return false;
    };
    let key = media_assist_capability_route_key(provider, model);
    if key != *remembered {
        *guard = None;
        return false;
    }
    true
}

/// The MIME types confirmed rejected on this route (#3864). Empty when the
/// route is unknown or the memory moved to a different route.
pub fn confirmed_strip_mimes_for_route(provider: &str, model: &str) -> HashSet<String> {
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return HashSet::new();
    };
    let key = media_assist_capability_route_key(provider, model);
    match guard.as_mut() {
        Some((route, mimes)) if *route == key => mimes.clone(),
        Some(_) => {
            *guard = None;
            HashSet::new()
        }
        None => HashSet::new(),
    }
}

/// Drop the remembered strip route. Also used by the integration tests to
/// isolate each other from the process-wide route memory.
pub fn clear_strip_route_memory() {
    if let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() {
        *guard = None;
    }
}
