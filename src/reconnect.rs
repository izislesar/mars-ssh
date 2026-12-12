//! One policy per pane. This timer owns neither a connection nor any input.
use std::time::{Duration, Instant};

// A flapping host can authenticate and immediately drop TCP forever. Only
// replenish the automatic retry budget after a stable reconnection.
const STABLE_FOR: Duration = Duration::from_secs(30);
const BACKOFF_SECS: [u64; 5] = [1, 2, 4, 8, 16];

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    Established {
        retry: Option<(usize, Instant)>,
    },
    Scheduled {
        deadline: Instant,
        step: usize,
    },
    Attempting {
        step: usize,
    },
}

#[derive(Debug, Default)]
pub struct Reconnect {
    enabled: bool,
    state: State,
}

impl Reconnect {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        // Switching off does not close an established session. A pending
        // series, however, must not restart if the switch is turned on again.
        if !enabled && !matches!(self.state, State::Established { .. }) {
            self.cancel();
        }
    }

    /// The current connection has *proved* authentication. Spawning ssh,
    /// observing a banner or reaching a password prompt is not sufficient.
    pub fn connected(&mut self) {
        self.connected_at(Instant::now())
    }

    fn connected_at(&mut self, now: Instant) {
        let retry = match self.state {
            State::Attempting { step } => Some((step, now)),
            State::Established { .. } => return,
            _ => None,
        };
        self.state = State::Established { retry };
    }

    /// Report a terminated session once, after its child has stopped. A failed
    /// spawn during a scheduled attempt also counts against the retry budget.
    pub fn disconnected(&mut self, unexpected: bool, now: Instant) {
        if !unexpected || !self.enabled {
            self.cancel();
            return;
        }
        let step = match self.state {
            State::Established {
                retry: Some((step, since)),
            } if now.saturating_duration_since(since) < STABLE_FOR => step + 1,
            State::Established { .. } => 0,
            State::Attempting { step } => step + 1,
            State::Scheduled { .. } | State::Idle => return,
        };
        self.state = match BACKOFF_SECS.get(step) {
            Some(&secs) => State::Scheduled {
                deadline: now + Duration::from_secs(secs),
                step,
            },
            None => State::Idle,
        };
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        match self.state {
            State::Scheduled { deadline, .. } => Some(deadline.saturating_duration_since(now)),
            _ => None,
        }
    }

    pub fn due(&self, now: Instant) -> bool {
        self.remaining(now) == Some(Duration::ZERO)
    }

    /// Consume the timer once, after checking due(). Prefer take_due() in
    /// frame loops to avoid triggering a retry before its deadline.
    pub fn begin_attempt(&mut self) -> bool {
        let State::Scheduled { step, .. } = self.state else {
            return false;
        };
        self.state = State::Attempting { step };
        true
    }

    pub fn take_due(&mut self, now: Instant) -> bool {
        self.due(now) && self.begin_attempt()
    }

    /// Disarm before an explicit disconnect, manual connection or pane close.
    /// The caller still owns stopping and reaping any active process.
    pub fn cancel(&mut self) {
        self.state = State::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn disabled_by_default_and_first_failure_never_retries() {
        let now = Instant::now();
        let mut policy = Reconnect::default();
        assert!(!policy.enabled());
        policy.connected();
        policy.disconnected(true, now);
        assert_eq!(policy.remaining(now), None);
        policy.set_enabled(true);
        // A bad hostname, rejected key or failed password is not a lost session.
        policy.disconnected(true, now);
        assert!(!policy.take_due(now + SECOND));
    }

    #[test]
    fn only_a_proven_link_can_start_a_bounded_retry_series() {
        let mut now = Instant::now();
        let mut policy = Reconnect::default();
        policy.connected();
        policy.set_enabled(true);
        policy.disconnected(true, now);
        for delay in [1, 2, 4, 8, 16] {
            let wait = SECOND * delay;
            assert_eq!(policy.remaining(now), Some(wait));
            assert!(!policy.take_due(now + wait - Duration::from_nanos(1)));
            now += wait;
            assert_eq!(policy.remaining(now), Some(Duration::ZERO));
            assert!(policy.due(now));
            assert!(policy.take_due(now));
            assert!(!policy.begin_attempt());
            assert!(!policy.take_due(now + SECOND * 20));
            assert_eq!(policy.remaining(now), None);
            policy.disconnected(true, now);
        }
        assert_eq!(policy.remaining(now), None);
        policy.disconnected(true, now);
        assert!(!policy.due(now + SECOND * 60));
    }

    #[test]
    fn duplicate_failure_does_not_postpone_or_skip_a_retry() {
        let now = Instant::now();
        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        policy.connected();
        policy.disconnected(true, now);
        policy.disconnected(true, now + SECOND / 2);
        assert!(policy.due(now + SECOND));
        assert!(policy.begin_attempt());
        policy.disconnected(true, now + SECOND);
        assert_eq!(policy.remaining(now + SECOND), Some(SECOND * 2));
    }

    #[test]
    fn intentional_exit_and_cancel_disarm_stale_events() {
        let now = Instant::now();
        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        policy.connected();
        policy.disconnected(false, now);
        policy.disconnected(true, now);
        assert_eq!(policy.remaining(now), None);
        policy.connected();
        policy.disconnected(true, now);
        policy.cancel();
        policy.disconnected(true, now);
        assert!(!policy.take_due(now + SECOND));
        assert!(policy.enabled());
    }

    #[test]
    fn toggle_is_per_pane_and_never_resurrects_cancelled_work() {
        let now = Instant::now();
        let mut a = Reconnect::default();
        let mut b = Reconnect::default();
        for policy in [&mut a, &mut b] {
            policy.set_enabled(true);
            policy.connected();
            policy.disconnected(true, now);
        }
        a.set_enabled(false);
        a.set_enabled(true);
        assert!(!a.take_due(now + SECOND));
        assert!(b.take_due(now + SECOND));
        b.set_enabled(false);
        b.set_enabled(true);
        b.disconnected(true, now + SECOND);
        assert_eq!(b.remaining(now + SECOND), None);
    }

    #[test]
    fn immediate_disconnects_after_handshake_cannot_reset_the_budget_forever() {
        let mut now = Instant::now();
        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        policy.connected_at(now);
        for delay in BACKOFF_SECS {
            policy.disconnected(true, now);
            let wait = Duration::from_secs(delay);
            assert_eq!(policy.remaining(now), Some(wait));
            now += wait;
            assert!(policy.take_due(now));
            policy.connected_at(now);
            now += SECOND;
        }
        policy.disconnected(true, now);
        assert!(policy.remaining(now).is_none());
    }

    #[test]
    fn stable_reconnect_resets_attempt_budget() {
        let now = Instant::now();
        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        policy.connected();
        policy.disconnected(true, now);
        assert!(policy.take_due(now + SECOND));
        policy.connected_at(now + SECOND);
        let later = now + SECOND + STABLE_FOR;
        policy.disconnected(true, later);
        assert_eq!(policy.remaining(later), Some(SECOND));
    }
}
