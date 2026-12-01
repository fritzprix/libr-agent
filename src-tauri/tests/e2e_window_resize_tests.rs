//! Window resize read-back tests (debug builds only, #3158 / #3160 G1.2).
//!
//! `POST /api/e2e-control/window` cannot be exercised against a real Tauri
//! window from an integration test, so the full resize sequence (no-op
//! pre-check against the inner size, subscribe before apply, drain stale
//! signals, apply, bounded wait for the window system's `Resized` signal,
//! unsubscribe, read back the applied outer size) runs through the
//! production `resize_and_read_back` with a fake window that applies sizes
//! asynchronously on its own thread, like a real window system does.

#[cfg(debug_assertions)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use tauri_mcp_agent_lib::server::e2e_control::{
        resize_and_read_back, resize_was_swallowed, ResizeWindow,
    };

    /// Mutable window state, shared with the fake's apply thread.
    struct FakeState {
        inner: Mutex<(u32, u32)>,
        outer: Mutex<(u32, u32)>,
        /// Live `Resized` subscriptions, keyed by watch token.
        senders: Mutex<Vec<(u32, mpsc::Sender<()>)>>,
        /// Logical sizes the webview widget was pinned to, in call order
        /// (#3163 G1.2).
        pins: Mutex<Vec<(i32, i32)>>,
    }

    impl FakeState {
        fn signal_watchers(&self) {
            let senders = self.senders.lock().unwrap();
            for (_, sender) in senders.iter() {
                let _ = sender.send(());
            }
        }
    }

    /// A fake window system: `set_size` returns after queuing the apply on a
    /// separate thread which updates the sizes and signals later — exactly
    /// the round-trip that makes an immediate read-back stale (#3158).
    struct FakeWindow {
        state: Arc<FakeState>,
        scale: f64,
        next_token: AtomicU32,
        unwatch_count: AtomicU32,
        repairs: AtomicU32,
        /// `Some((delay, new_inner, new_outer))`: apply asynchronously.
        /// `None`: apply synchronously to the requested size.
        apply: Option<(Duration, (u32, u32), (u32, u32))>,
        signal_on_apply: bool,
        stale_signal: bool,
        fail_set_size: bool,
        /// `true`: `set_size` lands nowhere — no size change, no signal —
        /// like tao's swallowed `WindowRequest::Size` on X11/mutter (#3163).
        swallow_first_set_size: bool,
        /// `Some(size)`: the synchronous apply honours a window-manager
        /// clamp to this inner size instead of the requested one (#3160).
        clamp_to: Option<(u32, u32)>,
    }

    impl FakeWindow {
        fn new(inner: (u32, u32), outer: (u32, u32), scale: f64) -> Self {
            Self {
                state: Arc::new(FakeState {
                    inner: Mutex::new(inner),
                    outer: Mutex::new(outer),
                    senders: Mutex::new(Vec::new()),
                    pins: Mutex::new(Vec::new()),
                }),
                scale,
                next_token: AtomicU32::new(1),
                unwatch_count: AtomicU32::new(0),
                repairs: AtomicU32::new(0),
                apply: None,
                signal_on_apply: true,
                stale_signal: false,
                fail_set_size: false,
                swallow_first_set_size: false,
                clamp_to: None,
            }
        }

        fn unwatch_count(&self) -> u32 {
            self.unwatch_count.load(Ordering::SeqCst)
        }

        fn repair_count(&self) -> u32 {
            self.repairs.load(Ordering::SeqCst)
        }

        fn webview_pins(&self) -> Vec<(i32, i32)> {
            self.state.pins.lock().unwrap().clone()
        }
    }

    impl ResizeWindow for FakeWindow {
        fn inner_size(&self) -> Result<(u32, u32), String> {
            Ok(*self.state.inner.lock().unwrap())
        }
        fn scale_factor(&self) -> Result<f64, String> {
            Ok(self.scale)
        }
        fn watch_resized(&self) -> Result<(u32, mpsc::Receiver<()>), String> {
            let token = self.next_token.fetch_add(1, Ordering::SeqCst);
            let (sender, receiver) = mpsc::channel();
            if self.stale_signal {
                // A signal queued by an earlier resize, already pending when
                // this subscription starts (#3160 S1.1).
                let _ = sender.send(());
            }
            self.state.senders.lock().unwrap().push((token, sender));
            Ok((token, receiver))
        }
        fn unwatch(&self, token: u32) {
            self.state
                .senders
                .lock()
                .unwrap()
                .retain(|(id, _)| *id != token);
            self.unwatch_count.fetch_add(1, Ordering::SeqCst);
        }
        fn set_size(&self, width: f64, height: f64) -> Result<(), String> {
            if self.fail_set_size {
                return Err("set_size failed: fake window error".to_string());
            }
            if self.swallow_first_set_size && self.repairs.load(Ordering::SeqCst) == 0 {
                // The window system ignores the request outright: no size
                // change, no signal (#3163).
                return Ok(());
            }
            match self.apply {
                Some((delay, new_inner, new_outer)) => {
                    // Queue the apply on the window system thread: `set_size`
                    // returns before the size lands (#3158's root cause).
                    let state = self.state.clone();
                    let signal = self.signal_on_apply;
                    thread::spawn(move || {
                        thread::sleep(delay);
                        *state.inner.lock().unwrap() = new_inner;
                        *state.outer.lock().unwrap() = new_outer;
                        if signal {
                            state.signal_watchers();
                        }
                    });
                }
                None => {
                    let applied = self.clamp_to.unwrap_or((
                        (width * self.scale).round() as u32,
                        (height * self.scale).round() as u32,
                    ));
                    if *self.state.inner.lock().unwrap() != applied {
                        *self.state.inner.lock().unwrap() = applied;
                        *self.state.outer.lock().unwrap() = (applied.0 + 28, applied.1 + 28);
                    }
                    if self.signal_on_apply {
                        self.state.signal_watchers();
                    }
                }
            }
            Ok(())
        }
        fn repair_resize(&self, width: f64, height: f64) -> Result<(), String> {
            self.repairs.fetch_add(1, Ordering::SeqCst);
            // The platform repair applies synchronously and signals, like
            // the GTK min-size-hint path on Linux (#3163). Decorations
            // follow the fake window's initial state: (0, +28).
            let applied = (
                (width * self.scale).round() as u32,
                (height * self.scale).round() as u32,
            );
            *self.state.inner.lock().unwrap() = applied;
            *self.state.outer.lock().unwrap() = (applied.0, applied.1 + 28);
            self.state.signal_watchers();
            Ok(())
        }
        fn sync_webview_size(&self) -> Result<(), String> {
            // Records the logical content size the webview widget would be
            // allocated at this moment, like the Linux size_allocate of
            // #3163 G1.2.
            let inner = *self.state.inner.lock().unwrap();
            let logical = (
                (inner.0 as f64 / self.scale).round() as i32,
                (inner.1 as f64 / self.scale).round() as i32,
            );
            self.state.pins.lock().unwrap().push(logical);
            Ok(())
        }
        fn outer_size(&self) -> Result<(u32, u32), String> {
            Ok(*self.state.outer.lock().unwrap())
        }
    }

    const SETTLE_TIMEOUT: Duration = Duration::from_millis(300);

    /// The window system applies the size only after `set_size` returned, so
    /// the reply must carry the applied size — the old immediate read-back
    /// reported the pre-apply size (#3158).
    #[test]
    fn resize_reply_carries_the_async_applied_size_not_the_stale_one() {
        let window = FakeWindow {
            // Applies 30 ms after set_size returned.
            apply: Some((Duration::from_millis(30), (1024, 768), (1024, 796))),
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let applied = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap();
        assert_eq!(applied, (1024, 796));
        assert_eq!(window.unwatch_count(), 1, "subscription must be closed");
        assert_eq!(
            window.webview_pins(),
            vec![(1024, 768)],
            "G1.2: a normal apply must bring the webview to the applied size"
        );
    }

    /// G1.1: a request that equals the current *outer* size is not a no-op —
    /// outer includes decorations, so the content still has to change. The
    /// pre-check must compare against the inner size and keep the wait.
    #[test]
    fn resize_request_equal_to_outer_size_is_not_treated_as_no_op() {
        // inner 800x600, outer 800x628, scale 1.0: the request 800x628
        // equals the outer size but not the inner size. The window system
        // applies it asynchronously to inner 800x628 / outer 800x656.
        let window = FakeWindow {
            apply: Some((Duration::from_millis(30), (800, 628), (800, 656))),
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let applied = resize_and_read_back(&window, 800.0, 628.0, SETTLE_TIMEOUT).unwrap();
        // The buggy outer-size pre-check would have skipped the wait and
        // read back the stale outer size (800, 628).
        assert_eq!(applied, (800, 656));
        assert_eq!(window.unwatch_count(), 1);
    }

    /// A true no-op (request == current inner size) must not wait for a
    /// `Resized` signal the window system will never fire.
    #[test]
    fn true_no_op_resize_skips_the_wait() {
        // No signal on apply: only skipping the wait can keep this fast.
        let window = FakeWindow {
            signal_on_apply: false,
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let started = Instant::now();
        let applied = resize_and_read_back(&window, 800.0, 600.0, SETTLE_TIMEOUT * 5).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(applied, (800, 628));
        assert!(
            elapsed < SETTLE_TIMEOUT,
            "no-op resize waited {elapsed:?} for a signal that cannot come"
        );
        assert_eq!(window.unwatch_count(), 1);
        assert_eq!(
            window.webview_pins(),
            vec![(800, 600)],
            "G1.2: the no-op path must still pin the webview to the current content size"
        );
    }

    /// S1.1: a signal left over from an earlier resize must not satisfy the
    /// wait for this one — it is drained before waiting.
    #[test]
    fn stale_signal_is_drained_before_waiting() {
        let window = FakeWindow {
            stale_signal: true,
            signal_on_apply: false,
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let started = Instant::now();
        let applied = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap();
        let elapsed = started.elapsed();
        // `signal_on_apply: false` means the only signal that ever exists is
        // the stale one, so a correct drain forces the wait to run to its
        // bounded timeout instead of returning instantly.
        assert_eq!(applied, (1052, 796));
        assert!(
            elapsed >= SETTLE_TIMEOUT / 2,
            "wait returned in {elapsed:?}: the stale signal was not drained"
        );
        assert_eq!(window.unwatch_count(), 1);
    }

    /// The window system ignores the request and fires nothing: the wait is
    /// bounded and the reply still carries a real current window size.
    #[test]
    fn missing_signal_times_out_bounded_and_reads_back() {
        let window = FakeWindow {
            // Applies after the settle timeout expires, without signalling.
            apply: Some((Duration::from_millis(500), (1024, 768), (1024, 796))),
            signal_on_apply: false,
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let started = Instant::now();
        let applied = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed >= SETTLE_TIMEOUT / 2,
            "wait ended early: {elapsed:?}"
        );
        assert!(
            elapsed < SETTLE_TIMEOUT * 10,
            "wait was not bounded: {elapsed:?}"
        );
        // The late apply thread may or may not have landed by the read-back;
        // the contract is only that the reply is a real window size.
        assert!(applied == (800, 628) || applied == (1024, 796));
        assert_eq!(window.unwatch_count(), 1);
    }

    /// A failed apply propagates as an error after the subscription is
    /// closed, so repeated failing requests cannot leak listeners
    /// (#3160 S1.2).
    #[test]
    fn set_size_error_propagates_and_closes_subscription() {
        let window = FakeWindow {
            fail_set_size: true,
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let error = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap_err();
        assert!(
            error.contains("set_size failed"),
            "unexpected error: {error}"
        );
        assert_eq!(window.unwatch_count(), 1);
    }

    /// #3163: on X11/mutter tao's resize can be swallowed outright — no
    /// `Resized` signal and the inner size never moves. The bounded wait
    /// must then trigger the platform repair hook, and the reply carries
    /// the size the repair applied.
    #[test]
    fn swallowed_resize_triggers_the_repair_hook_and_recovers() {
        let window = FakeWindow {
            swallow_first_set_size: true,
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let started = Instant::now();
        let applied = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap();
        assert_eq!(applied, (1024, 796));
        assert_eq!(window.repair_count(), 1, "repair hook must run once");
        assert_eq!(window.unwatch_count(), 1);
        assert_eq!(
            window.webview_pins(),
            vec![(1024, 768)],
            "G1.2: after the repair the webview must follow the applied size"
        );
        // The repair signals, so only the first (timed-out) wait elapses.
        assert!(started.elapsed() >= SETTLE_TIMEOUT / 2);
        assert!(started.elapsed() < SETTLE_TIMEOUT * 5);
    }

    /// #3163: a request the window system legitimately clamps to another
    /// size is an apply, not a swallow — the repair hook must not run, and
    /// the reply carries the clamped size (#3160 read-back contract).
    #[test]
    fn clamped_resize_does_not_trigger_the_repair_hook() {
        // Applies synchronously to a clamped size without signalling.
        let window = FakeWindow {
            signal_on_apply: false,
            clamp_to: Some((900, 700)),
            ..FakeWindow::new((800, 600), (800, 628), 1.0)
        };
        let applied = resize_and_read_back(&window, 1024.0, 768.0, SETTLE_TIMEOUT).unwrap();
        assert_eq!(applied, (928, 728));
        assert_eq!(window.repair_count(), 0, "a clamp is not a swallow");
        assert_eq!(window.unwatch_count(), 1);
        assert_eq!(
            window.webview_pins(),
            vec![(900, 700)],
            "G1.2: the webview must follow the clamped size, not the request"
        );
    }

    /// A true no-op never reaches the wait, so it can never look like a
    /// swallow; an unreadable size cannot be compared either.
    #[test]
    fn swallow_detection_only_fires_on_an_unchanged_inner_size() {
        // Request differs from current inner and the inner never moved.
        assert!(resize_was_swallowed(
            Some((800, 600)),
            Some((800, 600)),
            Some((1024, 768))
        ));
        // The inner size moved (clamp or late apply): legitimate.
        assert!(!resize_was_swallowed(
            Some((800, 600)),
            Some((900, 700)),
            Some((1024, 768))
        ));
        // The request equals the current inner: no-op, not a swallow.
        assert!(!resize_was_swallowed(
            Some((800, 600)),
            Some((800, 600)),
            Some((800, 600))
        ));
        // Unreadable sizes are never compared.
        assert!(!resize_was_swallowed(
            None,
            Some((800, 600)),
            Some((1024, 768))
        ));
        assert!(!resize_was_swallowed(
            Some((800, 600)),
            None,
            Some((1024, 768))
        ));
        assert!(!resize_was_swallowed(
            Some((800, 600)),
            Some((800, 600)),
            None
        ));
    }
}
