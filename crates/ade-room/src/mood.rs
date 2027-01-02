//! Visual display state and transient moods for room seats.

use crate::room::{Activity, Room};
use crate::seat::{RoomError, SeatId, SeatKind};

/// Duration in milliseconds that a transient mood remains displayed before reverting to real state.
pub const MOOD_DURATION_MS: u64 = 6_000;
/// Number of consecutive identical failures required to trigger [`Mood::Angry`].
pub const ANGRY_FAILURE_STREAK: u32 = 3;
/// Maximum length of a remembered failure signature in characters.
const MAX_SIGNATURE_CHARS: usize = 500;

/// Transient emotional reaction displayed on a seat's avatar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mood {
    /// Pleased (e.g. plan approved).
    Happy,
    /// Celebratory (e.g. task completed).
    Joy,
    /// Disappointed (e.g. command or test failure).
    Sad,
    /// Frustrated after repeated identical failures.
    Angry,
    /// Affectionate reaction; allowed only for human seats.
    Love,
}

/// Real work activity shown when no higher-priority state or active mood applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Work {
    /// Seat is idle.
    #[default]
    None,
    /// Seat is thinking or reading.
    Thinking,
    /// Seat is editing code.
    Coding,
    /// Seat is composing a room message.
    Writing,
}

/// Lifecycle events emitted by an agent that may trigger automatic moods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    /// Agent completed a task ([`Mood::Joy`]).
    TaskDone,
    /// Shared plan was approved ([`Mood::Happy`]).
    PlanApproved,
    /// A test or command failed with a normalized error signature ([`Mood::Sad`], or [`Mood::Angry`]
    /// after three consecutive identical signatures).
    Failed {
        /// Identifier grouping identical consecutive failures.
        signature: String,
    },
    /// A subsequent test or command succeeded, resetting the consecutive failure streak.
    Succeeded,
}

/// Resolved visual state for a seat, ordered from highest to lowest display priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Display {
    /// Seat is disconnected / [`Activity::Absent`].
    Disconnected,
    /// Agent has exhausted its quota.
    QuotaOut,
    /// Seat is waiting on an owner approval prompt.
    WaitingApproval,
    /// Transient mood active within [`MOOD_DURATION_MS`].
    Mood(Mood),
    /// Composing a message.
    Writing,
    /// Editing code.
    Coding,
    /// Thinking or reading.
    Thinking,
    /// Idle.
    Idle,
}

/// Cuts `text` to at most `max` characters.
pub(crate) fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MoodState {
    pub(crate) work: Work,
    pub(crate) quota_out: bool,
    pub(crate) active_mood: Option<(Mood, u64)>,
    pub(crate) last_failure_sig: Option<String>,
    pub(crate) failure_streak: u32,
}

impl Room {
    /// Sets a transient [`Mood`] on `seat` starting at `now_ms`.
    ///
    /// Does not modify the seat's underlying [`Activity`] or [`Work`]. Rejects [`Mood::Love`] on
    /// agent seats with [`RoomError::MoodNotAllowed`].
    pub fn set_mood(&mut self, seat: SeatId, mood: Mood, now_ms: u64) -> Result<(), RoomError> {
        let Some(target) = self.seats.iter().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if mood == Mood::Love && !matches!(target.kind, SeatKind::Human) {
            return Err(RoomError::MoodNotAllowed);
        }
        let Some(rt) = self.runtime.get_mut(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        rt.mood.active_mood = Some((mood, now_ms));
        Ok(())
    }

    /// Sets the current [`Work`] indicator for `seat`.
    pub fn set_work(&mut self, seat: SeatId, work: Work) -> Result<(), RoomError> {
        let Some(rt) = self.runtime.get_mut(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        rt.mood.work = work;
        Ok(())
    }

    /// Sets whether an agent seat is currently out of quota.
    pub fn set_quota_out(&mut self, seat: SeatId, out: bool) -> Result<(), RoomError> {
        let Some(target) = self.seats.iter().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return Err(RoomError::NotAnAgent);
        }
        let Some(rt) = self.runtime.get_mut(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        rt.mood.quota_out = out;
        Ok(())
    }

    /// Feeds an [`AgentEvent`] for an agent seat, updating automatic mood and failure streaks.
    pub fn agent_event(
        &mut self,
        seat: SeatId,
        event: AgentEvent,
        now_ms: u64,
    ) -> Result<(), RoomError> {
        let Some(target) = self.seats.iter().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return Err(RoomError::NotAnAgent);
        }
        let Some(rt) = self.runtime.get_mut(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };

        match event {
            AgentEvent::TaskDone => {
                rt.mood.last_failure_sig = None;
                rt.mood.failure_streak = 0;
                rt.mood.active_mood = Some((Mood::Joy, now_ms));
            }
            AgentEvent::PlanApproved => {
                rt.mood.active_mood = Some((Mood::Happy, now_ms));
            }
            AgentEvent::Failed { signature } => {
                let signature = clip(&signature, MAX_SIGNATURE_CHARS);
                if rt.mood.last_failure_sig.as_deref() == Some(signature.as_str()) {
                    rt.mood.failure_streak = rt.mood.failure_streak.saturating_add(1);
                } else {
                    rt.mood.last_failure_sig = Some(signature);
                    rt.mood.failure_streak = 1;
                }
                let mood = if rt.mood.failure_streak >= ANGRY_FAILURE_STREAK {
                    Mood::Angry
                } else {
                    Mood::Sad
                };
                rt.mood.active_mood = Some((mood, now_ms));
            }
            AgentEvent::Succeeded => {
                rt.mood.last_failure_sig = None;
                rt.mood.failure_streak = 0;
            }
        }

        Ok(())
    }

    /// Computes the current [`Display`] state for `seat` at `now_ms` without mutating room state.
    ///
    /// Priority follows [`Display`] declaration order: `Disconnected`, `QuotaOut`,
    /// `WaitingApproval`, active `Mood`, `Writing`/`Coding`/`Thinking`, and `Idle`. If the clock
    /// moves backward (`now_ms < mood_started_ms`), the mood is treated as expired so it never
    /// gets stuck.
    pub fn display(&self, seat: SeatId, now_ms: u64) -> Result<Display, RoomError> {
        let Some(rt) = self.runtime.get(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };

        if rt.activity == Activity::Absent {
            return Ok(Display::Disconnected);
        }
        if rt.mood.quota_out {
            return Ok(Display::QuotaOut);
        }
        let asking = self.gates.requests.iter().any(|r| r.agent == seat);
        if asking || rt.activity == Activity::WaitingApproval {
            return Ok(Display::WaitingApproval);
        }
        if let Some((mood, started_ms)) = rt.mood.active_mood
            && now_ms >= started_ms
            && now_ms - started_ms < MOOD_DURATION_MS
        {
            return Ok(Display::Mood(mood));
        }

        Ok(match rt.mood.work {
            Work::Writing => Display::Writing,
            Work::Coding => Display::Coding,
            Work::Thinking => Display::Thinking,
            Work::None => Display::Idle,
        })
    }

    /// When the next shown [`Mood`] ends, so the host can draw the seats again.
    pub fn next_mood_end(&self, now_ms: u64) -> Option<u64> {
        let moods = self.runtime.values().filter_map(|rt| rt.mood.active_mood);
        moods
            .filter(|(_, started)| *started <= now_ms)
            .map(|(_, started)| started.saturating_add(MOOD_DURATION_MS))
            .filter(|end| *end > now_ms)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{Activity, Room};
    use crate::seat::{AgentKind, RoomError, SeatId};

    fn setup() -> (Room, SeatId, SeatId) {
        let (mut room, sen) = Room::new("Sen");
        let sen_seat = room.human_seat(sen).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        room.set_activity(bidik, Activity::Idle).unwrap();
        room.confirm_permissions(sen).unwrap();
        (room, sen_seat, bidik)
    }

    #[test]
    fn love_is_for_humans() {
        let (mut room, sen_seat, bidik) = setup();
        assert_eq!(room.set_mood(sen_seat, Mood::Love, 1_000), Ok(()));
        assert_eq!(room.display(sen_seat, 1_000), Ok(Display::Mood(Mood::Love)));
        assert_eq!(
            room.set_mood(bidik, Mood::Love, 1_000),
            Err(RoomError::MoodNotAllowed)
        );
        assert_eq!(room.display(bidik, 1_000), Ok(Display::Idle));
    }

    #[test]
    fn mood_lasts_six_seconds_then_real_state_returns() {
        let (mut room, _sen_seat, bidik) = setup();
        room.set_work(bidik, Work::Coding).unwrap();
        room.set_mood(bidik, Mood::Joy, 1_000).unwrap();

        assert_eq!(room.display(bidik, 1_000), Ok(Display::Mood(Mood::Joy)));
        assert_eq!(room.display(bidik, 6_999), Ok(Display::Mood(Mood::Joy)));
        assert_eq!(room.display(bidik, 7_000), Ok(Display::Coding));
    }

    #[test]
    fn important_states_win_over_moods() {
        let (mut room, _sen_seat, bidik) = setup();
        room.set_work(bidik, Work::Coding).unwrap();
        room.set_mood(bidik, Mood::Joy, 1_000).unwrap();
        assert_eq!(room.display(bidik, 1_500), Ok(Display::Mood(Mood::Joy)));

        // WaitingApproval suppresses Joy.
        room.set_activity(bidik, Activity::WaitingApproval).unwrap();
        assert_eq!(room.display(bidik, 1_500), Ok(Display::WaitingApproval));

        // QuotaOut suppresses WaitingApproval and Joy.
        room.set_quota_out(bidik, true).unwrap();
        assert_eq!(room.display(bidik, 1_500), Ok(Display::QuotaOut));

        // Disconnected (Absent) suppresses QuotaOut, WaitingApproval, and Joy.
        room.set_activity(bidik, Activity::Absent).unwrap();
        assert_eq!(room.display(bidik, 1_500), Ok(Display::Disconnected));

        // Restoring states reveals the still-valid Joy mood underneath.
        room.set_activity(bidik, Activity::Idle).unwrap();
        room.set_quota_out(bidik, false).unwrap();
        assert_eq!(room.display(bidik, 1_500), Ok(Display::Mood(Mood::Joy)));
    }

    #[test]
    fn same_failure_three_times_is_angry() {
        let (mut room, _sen_seat, bidik) = setup();

        let fail = |sig: &str| AgentEvent::Failed {
            signature: sig.to_owned(),
        };

        room.agent_event(bidik, fail("compile_err"), 1_000).unwrap();
        assert_eq!(room.display(bidik, 1_000), Ok(Display::Mood(Mood::Sad)));

        room.agent_event(bidik, fail("compile_err"), 2_000).unwrap();
        assert_eq!(room.display(bidik, 2_000), Ok(Display::Mood(Mood::Sad)));

        room.agent_event(bidik, fail("compile_err"), 3_000).unwrap();
        assert_eq!(room.display(bidik, 3_000), Ok(Display::Mood(Mood::Angry)));

        // Different failure resets streak -> Sad.
        room.agent_event(bidik, fail("test_err"), 4_000).unwrap();
        assert_eq!(room.display(bidik, 4_000), Ok(Display::Mood(Mood::Sad)));

        room.agent_event(bidik, fail("test_err"), 5_000).unwrap();
        assert_eq!(room.display(bidik, 5_000), Ok(Display::Mood(Mood::Sad)));

        // Succeeded in between resets streak -> next same failure is Sad, not Angry.
        room.agent_event(bidik, AgentEvent::Succeeded, 6_000)
            .unwrap();
        room.agent_event(bidik, fail("test_err"), 7_000).unwrap();
        assert_eq!(room.display(bidik, 7_000), Ok(Display::Mood(Mood::Sad)));
    }

    #[test]
    fn clock_going_back_expires_mood_instead_of_getting_stuck() {
        let (mut room, _sen_seat, bidik) = setup();
        room.set_work(bidik, Work::Thinking).unwrap();
        room.set_mood(bidik, Mood::Happy, 50_000).unwrap();
        assert_eq!(room.display(bidik, 50_000), Ok(Display::Mood(Mood::Happy)));

        // Clock moves backward: mood started in the future is treated as expired.
        assert_eq!(room.display(bidik, 10_000), Ok(Display::Thinking));
        assert_eq!(room.display(bidik, 49_999), Ok(Display::Thinking));
    }

    #[test]
    fn mood_does_not_change_real_state_and_agent_events_work() {
        let (mut room, sen_seat, bidik) = setup();

        // Newly added agent starts Absent -> Disconnected.
        let jole = room.add_agent(room.host(), AgentKind::Agy, "Jöle").unwrap();
        assert_eq!(room.display(jole, 0), Ok(Display::Disconnected));

        // Mood does not prevent wake (real activity remains Idle).
        room.set_mood(bidik, Mood::Joy, 1_000).unwrap();
        room.post(sen_seat, "@Bıdık bak", 1_100).unwrap();
        assert_eq!(room.poll_wakes(1_100).len(), 1);

        // AgentEvent::TaskDone -> Joy, PlanApproved -> Happy.
        room.agent_event(bidik, AgentEvent::TaskDone, 10_000)
            .unwrap();
        assert_eq!(room.display(bidik, 10_000), Ok(Display::Mood(Mood::Joy)));

        room.agent_event(bidik, AgentEvent::PlanApproved, 20_000)
            .unwrap();
        assert_eq!(room.display(bidik, 20_000), Ok(Display::Mood(Mood::Happy)));

        // All Work variants display accurately once mood expires.
        for (work, expected) in [
            (Work::Writing, Display::Writing),
            (Work::Coding, Display::Coding),
            (Work::Thinking, Display::Thinking),
            (Work::None, Display::Idle),
        ] {
            room.set_work(bidik, work).unwrap();
            assert_eq!(room.display(bidik, 30_000), Ok(expected));
        }

        // Human seat rejects agent-only calls; unknown seat returns NoSuchSeat.
        assert_eq!(
            room.set_quota_out(sen_seat, true),
            Err(RoomError::NotAnAgent)
        );
        assert_eq!(
            room.agent_event(sen_seat, AgentEvent::TaskDone, 30_000),
            Err(RoomError::NotAnAgent)
        );
        assert_eq!(room.display(SeatId(999), 0), Err(RoomError::NoSuchSeat));
    }
}
