// SPDX-License-Identifier: GPL-3.0-only
//! The floor: which coding agent session may talk to the user right now.
//!
//! Every agent session runs its own `fono mcp serve` process, and all of
//! them share one pair of speakers and one microphone. A session takes
//! the floor for each `fono.speak`, `fono.listen` or `fono.confirm`
//! call. The session that held it last gets it back at once, so its
//! sentences and its question-then-answer stay together. Any other
//! session has to wait until the floor has been free for [`FLOOR_GAP`].
//!
//! Fono's own news, such as the report of a job handed to an agent, belongs
//! to no session: it [interjects](Floor::interject), waiting only for whoever
//! is speaking to finish.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the floor must be free before a different session may take it.
pub const FLOOR_GAP: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    /// The session holding the floor and how many of its calls hold it.
    /// A session may hold it more than once: `fono.listen` holds it for
    /// the whole call and its spoken prompt asks again.
    holder: Option<(String, u32)>,
    /// The session that released the floor last, and when.
    last: Option<(String, Instant)>,
}

impl State {
    /// Give `session` the floor if it may have it at `now`. Otherwise
    /// return how long until it is worth asking again, or `None` when
    /// that depends on another session letting go.
    fn try_take(&mut self, session: &str, now: Instant) -> Result<(), Option<Duration>> {
        match &mut self.holder {
            Some((holder, count)) if holder == session => {
                *count += 1;
                return Ok(());
            }
            Some(_) => return Err(None),
            None => {}
        }
        if let Some((last, released)) = &self.last {
            let free_at = *released + FLOOR_GAP;
            if last != session && now < free_at {
                return Err(Some(free_at - now));
            }
        }
        self.holder = Some((session.to_string(), 1));
        Ok(())
    }

    /// Take the floor for an interjection, when nobody holds it.
    fn take_if_free(&mut self) -> bool {
        let free = self.holder.is_none();
        if free {
            self.holder = Some((String::new(), 1));
        }
        free
    }

    /// Undo one `try_take`. Returns `true` when the floor became free.
    #[cfg(test)]
    fn release(&mut self, now: Instant) -> bool {
        self.let_go(now, true)
    }

    /// Undo one take. An interjection is not a session, so it leaves the
    /// last session's place in line as it was (`counts` false).
    fn let_go(&mut self, now: Instant, counts: bool) -> bool {
        let Some((session, count)) = &mut self.holder else { return false };
        *count -= 1;
        if *count > 0 {
            return false;
        }
        if counts {
            self.last = Some((std::mem::take(session), now));
        }
        self.holder = None;
        true
    }
}

/// Shared floor state. One per daemon.
#[derive(Default)]
pub struct Floor {
    state: Mutex<State>,
    freed: Notify,
}

/// The floor, held. Dropping it lets go.
pub struct FloorHold {
    floor: Arc<Floor>,
    /// Whether letting go makes the holder the last session to have spoken.
    counts: bool,
}

impl Floor {
    /// Take the floor for `session`, waiting for as long as it takes.
    /// With `skippable` set, return `None` instead of waiting.
    pub async fn acquire(self: &Arc<Self>, session: &str, skippable: bool) -> Option<FloorHold> {
        loop {
            // Register for the wake-up before looking, so a release
            // between the look and the wait is not missed.
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let taken = self.lock().try_take(session, Instant::now());
            let wait = match taken {
                Ok(()) => return Some(FloorHold { floor: Arc::clone(self), counts: true }),
                Err(_) if skippable => return None,
                Err(wait) => wait,
            };
            match wait {
                Some(gap) => {
                    tokio::select! {
                        () = &mut freed => {}
                        () = tokio::time::sleep(gap) => {}
                    }
                }
                None => freed.await,
            }
        }
    }

    /// Take the floor as soon as nobody holds it, skipping the gap, without
    /// becoming the last session to have spoken: a coding agent that was
    /// talking a moment ago keeps its place.
    pub async fn interject(self: &Arc<Self>) -> FloorHold {
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if self.lock().take_if_free() {
                return FloorHold { floor: Arc::clone(self), counts: false };
            }
            freed.await;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for FloorHold {
    fn drop(&mut self) {
        if self.floor.lock().let_go(Instant::now(), self.counts) {
            self.floor.freed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_speaker_gets_the_floor_back_at_once() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert_eq!(s.try_take("a", t0), Ok(()));
        assert!(s.release(t0));
        assert_eq!(s.try_take("a", t0 + Duration::from_secs(1)), Ok(()));
    }

    #[test]
    fn another_session_waits_out_the_gap() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert_eq!(s.try_take("a", t0), Ok(()));
        assert_eq!(s.try_take("b", t0), Err(None));
        assert!(s.release(t0));
        let later = t0 + Duration::from_secs(20);
        assert_eq!(s.try_take("b", later), Err(Some(Duration::from_secs(40))));
        assert_eq!(s.try_take("b", t0 + FLOOR_GAP), Ok(()));
        // Now `a` is the one that waits.
        assert_eq!(s.try_take("a", t0 + FLOOR_GAP), Err(None));
    }

    #[test]
    fn a_session_can_hold_the_floor_twice() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert_eq!(s.try_take("a", t0), Ok(()));
        assert_eq!(s.try_take("a", t0), Ok(()));
        assert!(!s.release(t0));
        assert_eq!(s.try_take("b", t0 + FLOOR_GAP), Err(None));
        assert!(s.release(t0));
    }

    #[tokio::test]
    async fn a_skippable_request_is_refused_while_another_session_has_the_floor() {
        let floor = Arc::new(Floor::default());
        let hold = floor.acquire("a", false).await.expect("free floor");
        assert!(floor.acquire("b", true).await.is_none());
        // `a` asking again while holding does not wait.
        drop(floor.acquire("a", true).await.expect("same session"));
        assert!(floor.acquire("b", true).await.is_none());
        drop(hold);
        // Still inside the gap: `b` is refused, `a` is not.
        assert!(floor.acquire("b", true).await.is_none());
        assert!(floor.acquire("a", true).await.is_some());
    }

    #[tokio::test]
    async fn an_interjection_waits_for_the_speaker_but_not_the_gap() {
        let floor = Arc::new(Floor::default());
        let hold = floor.acquire("a", false).await.expect("free floor");
        let waiting = tokio::spawn({
            let floor = Arc::clone(&floor);
            async move { drop(floor.interject().await) }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "`a` is still speaking");
        drop(hold);
        // Well inside the gap, yet in at once.
        tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap();
        // While it speaks, sessions wait; afterwards `a` still comes first.
        let news = floor.interject().await;
        assert!(floor.acquire("a", true).await.is_none());
        drop(news);
        assert!(floor.acquire("a", true).await.is_some());
        assert!(floor.acquire("b", true).await.is_none());
    }
}
