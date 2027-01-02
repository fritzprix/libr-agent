//! Energy-based end-point detection (EPD) for voice recording (#3890 FR-1).
//!
//! Pure state machine over per-frame RMS levels so it is unit-testable without
//! audio hardware: after speech onset, `silence_after_speech` seconds of
//! consecutive quiet frames end the turn. A short calibration window estimates
//! the noise floor so quiet rooms and noisy ones both trigger sensibly.

/// Default silence that ends a turn after speech started (issue: ~1.5 s).
pub const DEFAULT_SILENCE_AFTER_SPEECH_SECS: f32 = 1.5;
/// Frames below this RMS never count as speech onset (linear amplitude).
pub const MIN_SPEECH_RMS: f32 = 0.012;
/// Speech onset must exceed `max(noise_floor * NOISE_MULTIPLIER, MIN_SPEECH_RMS)`.
pub const NOISE_MULTIPLIER: f32 = 3.0;
/// Calibration window length in frames (frame = 50 ms → 300 ms).
pub const CALIBRATION_FRAMES: usize = 6;
/// Ambient prior for the noise-floor estimate. Keeps the first-frame onset
/// bar at `NOISE_MULTIPLIER * CALIBRATION_PRIOR_RMS` (≈0.06): room noise
/// (~0.05) never triggers onset, while clear speech (≥0.1) does — including
/// when the user starts talking during the calibration window.
pub const CALIBRATION_PRIOR_RMS: f32 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpdEvent {
    /// First frame above the speech threshold: recording should keep going.
    SpeechStarted,
    /// Silence ran long enough after speech: the turn is over.
    SpeechEnded,
}

/// Energy end-point detector. Feed one RMS value per frame ([`frame_duration`]
/// seconds each); [`Self::push`] reports state transitions.
#[derive(Debug, Clone)]
pub struct Epd {
    silence_after_speech: f32,
    frame_duration: f32,
    /// Frames seen so far (calibration + speech + silence).
    frames: usize,
    /// Running noise-floor estimate (RMS) from the calibration window,
    /// seeded with [`CALIBRATION_PRIOR_RMS`] as a weighted pseudo-sample.
    noise_floor: f32,
    /// Weight of the noise-floor estimate (pseudo-sample + absorbed frames).
    floor_weight: f32,
    calibrated: bool,
    speech_started: bool,
    /// Consecutive quiet frames since the last voiced frame.
    silent_frames: usize,
    /// Highest RMS seen (diagnostics / mic test).
    pub peak_level: f32,
    /// Total speech frames observed.
    pub speech_frames: usize,
}

impl Default for Epd {
    fn default() -> Self {
        Self::new(DEFAULT_SILENCE_AFTER_SPEECH_SECS, 0.05)
    }
}

impl Epd {
    pub fn new(silence_after_speech: f32, frame_duration: f32) -> Self {
        Self {
            silence_after_speech: silence_after_speech.max(0.1),
            frame_duration: frame_duration.max(0.005),
            frames: 0,
            noise_floor: CALIBRATION_PRIOR_RMS,
            floor_weight: 1.0,
            calibrated: false,
            speech_started: false,
            silent_frames: 0,
            peak_level: 0.0,
            speech_frames: 0,
        }
    }

    fn speech_threshold(&self) -> f32 {
        (self.noise_floor * NOISE_MULTIPLIER).max(MIN_SPEECH_RMS)
    }

    /// Feeds one frame RMS (linear amplitude 0..1). Returns a transition event
    /// when this frame flips the detector state.
    pub fn push(&mut self, rms: f32) -> Option<EpdEvent> {
        self.frames += 1;
        self.peak_level = self.peak_level.max(rms);

        if !self.calibrated {
            // Calibration averages the window as ambient — but a clearly
            // loud frame is speech onset (the user may talk from the very
            // first frame). Onset compares against the floor estimated so
            // far, and speech frames are never absorbed into the ambient
            // estimate (they would poison the threshold for the whole turn).
            if rms >= self.speech_threshold() {
                self.speech_started = true;
                self.speech_frames += 1;
                self.silent_frames = 0;
                if self.frames >= CALIBRATION_FRAMES {
                    self.calibrated = true;
                }
                return if self.speech_frames == 1 {
                    Some(EpdEvent::SpeechStarted)
                } else {
                    None
                };
            }
            self.noise_floor =
                (self.noise_floor * self.floor_weight + rms) / (self.floor_weight + 1.0);
            self.floor_weight += 1.0;
            if self.frames >= CALIBRATION_FRAMES {
                self.calibrated = true;
            }
            return None;
        }

        let voiced = rms >= self.speech_threshold();
        if voiced {
            self.speech_started = true;
            self.speech_frames += 1;
            self.silent_frames = 0;
            // SpeechStarted is reported once, on the transition.
            if self.speech_frames == 1 {
                return Some(EpdEvent::SpeechStarted);
            }
            return None;
        }

        if !self.speech_started {
            return None;
        }
        self.silent_frames += 1;
        let quiet_secs = self.silent_frames as f32 * self.frame_duration;
        if quiet_secs >= self.silence_after_speech {
            return Some(EpdEvent::SpeechEnded);
        }
        None
    }

    /// `true` once speech has been detected (used to decide timeout vs ok).
    pub fn speech_started(&self) -> bool {
        self.speech_started
    }
}

/// Frames per second the detector expects (20 fps = 50 ms frames).
pub fn frame_duration() -> f32 {
    0.05
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud() -> f32 {
        0.2
    }
    fn quiet() -> f32 {
        0.001
    }

    #[test]
    fn quiet_room_never_starts_speech() {
        let mut epd = Epd::default();
        for _ in 0..100 {
            assert_eq!(epd.push(quiet()), None);
        }
        assert!(!epd.speech_started());
    }

    #[test]
    fn speech_then_silence_ends_turn_after_configured_window() {
        let mut epd = Epd::new(1.5, 0.05);
        // calibration (6 quiet frames)
        for _ in 0..CALIBRATION_FRAMES {
            assert_eq!(epd.push(quiet()), None);
        }
        // speech onset
        assert_eq!(epd.push(loud()), Some(EpdEvent::SpeechStarted));
        assert_eq!(epd.push(loud()), None);
        // 29 quiet frames = 1.45 s → still recording
        for i in 0..29 {
            assert_eq!(epd.push(quiet()), None, "frame {i}");
        }
        // frame 30 = 1.5 s → turn over
        assert_eq!(epd.push(quiet()), Some(EpdEvent::SpeechEnded));
    }

    #[test]
    fn silence_between_words_does_not_end_turn_prematurely() {
        let mut epd = Epd::default();
        for _ in 0..CALIBRATION_FRAMES {
            epd.push(quiet());
        }
        assert_eq!(epd.push(loud()), Some(EpdEvent::SpeechStarted));
        // 1.0 s pause (< 1.5 s) then more speech
        for _ in 0..20 {
            assert_eq!(epd.push(quiet()), None);
        }
        assert_eq!(epd.push(loud()), None); // already started; no second event
                                            // The voiced frame reset the silence counter: a full 1.5 s window of
                                            // quiet after it ends the turn.
        for i in 0..29 {
            assert_eq!(epd.push(quiet()), None, "frame {i}");
        }
        assert_eq!(epd.push(quiet()), Some(EpdEvent::SpeechEnded));
    }

    #[test]
    fn loud_calibration_window_triggers_immediate_onset() {
        let mut epd = Epd::default();
        // User speaks during the first frames: onset must fire even while
        // calibrating, otherwise the first word is never reported.
        assert_eq!(epd.push(loud()), Some(EpdEvent::SpeechStarted));
    }

    #[test]
    fn noisy_room_raises_threshold() {
        let mut epd = Epd::default();
        // Noisy calibration: floor ≈ 0.05 → threshold ≈ 0.15.
        for _ in 0..CALIBRATION_FRAMES {
            epd.push(0.05);
        }
        // 0.1 is above the old MIN_SPEECH_RMS but below 0.15 → not speech.
        assert_eq!(epd.push(0.1), None);
        assert_eq!(epd.push(0.2), Some(EpdEvent::SpeechStarted));
    }
}
