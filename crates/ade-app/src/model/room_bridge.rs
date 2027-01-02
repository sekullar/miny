//! The open room inside [`AppModel`]: what its agents are doing, and typing the wake line.

use std::time::{Duration, Instant};

use ade_room::{Activity, AgentKind, RoomTool, SeatId};
use ade_sessions::{AgentKind as ProcessAgent, SessionId, SessionState as ProcessState};
use ade_ui::{SpringState, state::SessionStatus};

use super::{AppModel, FINISH_QUIET, MINISTUR_SCROLL_SPRING_SPEC, QUESTION_RECHECK};
use crate::{
    room_host::{RoomHost, SessionState},
    room_text,
    room_view::RoomView,
    text_edit::TextEdit,
    type_guard::{self, TypeBlock},
};

/// The room looks at its sessions at most this often; the main loop runs on every mouse move.
const LOOK_EVERY: Duration = Duration::from_millis(150);
/// Typed keys may take this long to show up on the screen.
const ECHO: Duration = Duration::from_millis(1_500);

const WAKE_LINE: &str =
    "Ortak odada seni bekleyen mesajlar var. room_read aracıyla oku, room_say ile yanıtla.";
/// agy reaches the tools through one general tool and needs the server's full name.
const WAKE_LINE_AGY: &str = "Ortak odada seni bekleyen mesajlar var. miny-room_miny_room sunucusunun room_read aracıyla oku, room_say ile yanıtla.";

/// The open room and the typing that belongs to it.
pub(super) struct OpenRoom {
    pub(super) host: RoomHost,
    /// Sessions whose wake line has to wait.
    wakes: Vec<SessionId>,
    next_look: Option<Instant>,
    look_again: bool,
    pub(super) view: RoomView,
    /// The message being written.
    pub(super) edit: TextEdit,
    pub(super) scroll: SpringState,
    /// The window shows the room, as long as no session is active.
    pub(super) front: bool,
    /// The plan covers the conversation in a narrow window.
    pub(super) plan_open: bool,
    /// Highlighted nickname suggestion.
    pub(super) picked: usize,
    /// Start of the tag whose suggestions were closed with Escape.
    pub(super) closed_tag: Option<usize>,
}

/// What the user typed into a terminal since the last Enter.
#[derive(Clone, Copy, Debug)]
pub(super) struct TypedKeys {
    at: Instant,
    backslash: bool,
}

impl OpenRoom {
    pub(super) fn new(host: RoomHost) -> OpenRoom {
        OpenRoom {
            host,
            wakes: Vec::new(),
            next_look: None,
            look_again: false,
            view: RoomView::default(),
            edit: TextEdit::default(),
            scroll: SpringState::settled(0.0, MINISTUR_SCROLL_SPRING_SPEC),
            front: false,
            plan_open: false,
            picked: 0,
            closed_tag: None,
        }
    }
}

impl AppModel {
    /// Answers what the agents asked through their tools, follows their sessions and wakes those it names. Returns whether the window
    /// has to be drawn again.
    pub fn tick_room(&mut self, now: Instant, now_ms: u64) -> bool {
        self.answer_room_calls(now_ms);
        let Some(mut open) = self.room.take() else {
            return false;
        };
        open.look_again = open.next_look.is_some_and(|at| now < at);
        if open.look_again {
            self.room = Some(open);
            return false;
        }
        open.next_look = Some(now + LOOK_EVERY);

        let bound: Vec<(SeatId, SessionId)> = open.host.sessions().collect();
        let states: Vec<SessionState> = bound
            .iter()
            .filter_map(|(_, id)| {
                let typing = open.wakes.contains(id)
                    || self.pending_submits.contains_key(id)
                    || self.queued_submits.contains_key(id);
                Some(SessionState { id: *id, activity: self.room_activity(*id, now)?, typing })
            })
            .collect();
        for (_, id) in &bound {
            if self.room_session_is_gone(*id) {
                self.room_ui.drop_key(*id);
                open.host.unbind(*id);
                continue;
            }
            if let Some(resume) = self.manager.resume_id(*id) {
                open.host.set_resume(*id, resume);
            }
            open.host.set_helpers(*id, &self.room_helpers(*id));
        }
        open.wakes.retain(|id| states.iter().any(|s| s.id == *id));
        for id in open.host.tick(&states, now_ms) {
            if !open.wakes.contains(&id) {
                open.wakes.push(id);
            }
        }
        let mut typed = false;
        open.wakes.retain(|id| {
            let free = !self.pending_submits.contains_key(id)
                && !self.queued_submits.contains_key(id)
                && self.wake_block(*id, now).is_none();
            let line = match self.manager.session(*id).map(|s| s.info.agent) {
                Some(ProcessAgent::Agy) => WAKE_LINE_AGY,
                _ => WAKE_LINE,
            };
            let sent = free && self.deliver(*id, line.to_owned(), false, now).is_ok();
            typed |= sent;
            !sent
        });
        self.room = Some(open);
        if typed {
            // Typing may have built the window while the room was taken out above.
            self.sync_ui();
            return true;
        }
        self.sync_room()
    }

    /// When [`AppModel::tick_room`] has to run again without an event.
    pub fn room_next_due(&self, now: Instant, now_ms: u64) -> Option<Instant> {
        let open = self.room.as_ref()?;
        let host = open.host.next_due().map(|ms| now + Duration::from_millis(ms.saturating_sub(now_ms)));
        let look = open.next_look.filter(|_| open.look_again);
        let wakes = (!open.wakes.is_empty()).then(|| now + QUESTION_RECHECK);
        let quiet = open.host.sessions().filter_map(|(_, id)| {
            let at = self.finish_watch.get(&id)?.last_change + FINISH_QUIET;
            (at > now).then_some(at)
        });
        let due = quiet.chain(host).chain(look).chain(wakes).min()?;
        // Looking more often than this changes nothing.
        Some(open.next_look.map_or(due, |at| due.max(at)))
    }

    /// Answers a tool call that came in for `session`.
    pub(super) fn room_call(&mut self, session: SessionId, tool: RoomTool, now_ms: u64) -> Result<String, String> {
        match &mut self.room {
            Some(open) => open.host.answer(session, tool, now_ms),
            None => Err(room_text::NOT_IN_ROOM.to_owned()),
        }
    }

    /// Whether an open room needs the sessions' state while the window is hidden.
    pub fn room_is_open(&self) -> bool {
        self.room.is_some()
    }

    /// What the agent in `id` is doing. `None` when it is not running.
    fn room_activity(&self, id: SessionId, now: Instant) -> Option<Activity> {
        let session = self.manager.session(id)?;
        if session.info.state != ProcessState::Running || session.terminal().is_none_or(|t| t.has_exited()) {
            return None;
        }
        Some(match self.type_block(id) {
            Some(TypeBlock::Question) => Activity::WaitingApproval,
            Some(TypeBlock::Starting | TypeBlock::UserDraft) => Activity::Busy,
            None if session.info.agent == ProcessAgent::Claude => {
                let ui_id = id.as_ui_id();
                match self.ui.sessions.iter().find(|e| e.id == ui_id).map(|e| e.status) {
                    Some(SessionStatus::Idle) => Activity::Idle,
                    _ => Activity::Busy,
                }
            }
            // Codex and agy report no status, but they write all the time while they work.
            None => match self.finish_watch.get(&id) {
                Some(w) if now.saturating_duration_since(w.last_change) >= FINISH_QUIET => Activity::Idle,
                _ => Activity::Busy,
            },
        })
    }

    fn room_helpers(&self, id: SessionId) -> Vec<(AgentKind, String)> {
        let delegates = self.manager.session(id).map(|s| s.delegates()).unwrap_or_default();
        let other_programs = delegates.iter().filter_map(|kind| match kind.as_str() {
            "claude" => Some((AgentKind::Claude, "Claude".to_owned())),
            "codex" => Some((AgentKind::Codex, "Codex".to_owned())),
            "agy" => Some((AgentKind::Agy, "agy".to_owned())),
            _ => None,
        });
        let own = self.claude_subagents.get(&id).into_iter().flatten();
        other_programs.chain(own.map(|a| (AgentKind::Claude, a.description.clone()))).collect()
    }

    /// Why the wake line may not be typed into `id` now.
    fn wake_block(&self, id: SessionId, now: Instant) -> Option<TypeBlock> {
        self.type_block(id).or_else(|| self.has_user_draft(id, now).then_some(TypeBlock::UserDraft))
    }

    /// Whether the user has started a line of their own in the agent's terminal.
    fn has_user_draft(&self, id: SessionId, now: Instant) -> bool {
        let Some(typed) = self.typed_keys.get(&id) else {
            return false;
        };
        if now.saturating_duration_since(typed.at) < ECHO {
            return true;
        }
        let terminal = self.manager.session(id).and_then(|s| s.terminal());
        terminal.is_some_and(|t| type_guard::input_has_text(&t.term.lock()) != Some(false))
    }

    /// Notes keys the user typed or pasted into the terminal of `id`.
    pub(super) fn note_typed_keys(&mut self, id: SessionId, bytes: &[u8]) {
        if bytes.is_empty() || self.type_block(id) == Some(TypeBlock::Question) {
            return;
        }
        let continues_line = self.typed_keys.get(&id).is_some_and(|t| t.backslash);
        // Escape is left out: agents keep the text when it is pressed once.
        if matches!(bytes, b"\r" | b"\x03") && !(bytes == b"\r" && continues_line) {
            self.typed_keys.remove(&id);
        } else {
            let keys = TypedKeys { at: self.activity_now(), backslash: bytes.ends_with(b"\\") };
            self.typed_keys.insert(id, keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{FakeAgent, MODEL_PTY_LOCK};
    use crate::room_host::tests::temp_dir;

    const INPUT: &str = "● Tamam.\n────\n>";
    const ASKS: &str = "Run this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ navigate";

    /// A room with one agent that only shows what the test puts on its screen.
    struct Desk {
        f: FakeAgent,
        dir: std::path::PathBuf,
        seat: SeatId,
        start: Instant,
    }

    impl Desk {
        fn new(agent: ProcessAgent, kind: AgentKind) -> Desk {
            let dir = temp_dir("bridge");
            let mut f = FakeAgent::new(agent);
            f.show(INPUT);
            let mut host = RoomHost::create(&dir.join("rooms"), "Deneme", "Efe", 0).unwrap();
            let seat = host.add_agent(kind, "Zilli", &dir).unwrap();
            host.bind(seat, f.id);
            let me = host.me();
            host.act(|room| room.confirm_permissions(me)).unwrap();
            f.model.room = Some(OpenRoom::new(host));
            f.model.note_terminal_activity(f.now);
            let start = f.now;
            Desk { f, dir, seat, start }
        }

        fn clock(&self) -> u64 {
            1_000_000 + u64::try_from((self.f.now - self.start).as_millis()).unwrap()
        }

        fn pass(&mut self, ms: u64) {
            self.f.pass(ms);
            let clock = self.clock();
            self.f.model.tick_room(self.f.now, clock);
        }

        /// Time in steps, as the main loop would take it.
        fn wait(&mut self, secs: u64) {
            for _ in 0..secs * 4 {
                self.pass(250);
            }
        }

        fn say(&mut self, text: &str) {
            let clock = self.clock();
            self.f.model.room.as_mut().unwrap().host.say(text, clock).unwrap();
        }

        fn shown(&self) -> ade_room::Display {
            self.f.model.room.as_ref().unwrap().host.room().display(self.seat, self.clock()).unwrap()
        }

        fn due(&self) -> Option<Duration> {
            let due = self.f.model.room_next_due(self.f.now, self.clock())?;
            Some(due.saturating_duration_since(self.f.now))
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            self.f.model.manager.terminate_all();
            self.f.model.room = None;
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn an_idle_agent_gets_only_the_fixed_line() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.say("@Zilli gizli-metin");
        // It has just written something, so it may still be working.
        d.wait(3);
        assert!(d.f.typed().is_empty());
        assert!(d.due().is_some_and(|due| due <= Duration::from_secs(1)));
        d.wait(4);
        assert_eq!(d.f.typed(), [WAKE_LINE_AGY, "\r"]);
        let read = d.f.model.room_call(d.f.id, RoomTool::Read, d.clock()).unwrap();
        assert!(read.contains("gizli-metin"));
        d.wait(60);
        assert!(d.f.typed().is_empty());
        assert_eq!(d.due(), None, "nothing to do: the main loop sleeps");
    }

    #[test]
    fn many_events_in_a_row_lead_to_one_look() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.wait(6);
        d.say("@Zilli bak");
        d.pass(10);
        assert!(d.f.typed().is_empty());
        assert!(d.due().is_some_and(|due| due < LOOK_EVERY));
        d.pass(150);
        assert_eq!(d.f.typed(), [WAKE_LINE_AGY]);
    }

    #[test]
    fn nothing_is_typed_while_a_question_or_a_draft_is_open() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.wait(6);
        d.f.show(ASKS);
        d.say("@Zilli bak");
        d.wait(30);
        assert!(d.f.typed().is_empty(), "a question is open");
        assert_eq!(d.shown(), ade_room::Display::WaitingApproval);

        // Keys for the menu are no draft; the letters after it are.
        d.f.model.write_active_input(b"\x1b[B");
        assert!(!d.f.model.has_user_draft(d.f.id, d.f.now));
        d.f.show(INPUT);
        d.f.model.write_active_input(b"yar");
        d.f.show("────\n> yar");
        d.wait(120);
        assert!(d.f.typed().is_empty(), "the user is writing");
        assert!(!d.f.model.room.as_ref().unwrap().host.ignores_messages(d.seat), "it was not told yet");
        assert!(d.due().is_some_and(|due| due <= Duration::from_secs(1)));

        // Deleted again: only the dim hint of an empty line is left.
        d.f.model.write_active_input(b"\x7f\x7f\x7f");
        d.f.show("────\n> \x1b[2mTry something\x1b[0m");
        d.pass(1_000);
        assert!(d.f.typed().is_empty(), "the screen may lag behind the keys");
        d.wait(2);
        assert_eq!(d.f.typed(), [WAKE_LINE_AGY, "\r"]);
    }

    #[test]
    fn a_question_that_opens_after_the_wake_line_holds_its_enter() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.wait(6);
        d.say("@Zilli bak");
        d.pass(250);
        assert_eq!(d.f.typed(), [WAKE_LINE_AGY]);
        d.f.show(ASKS);
        d.wait(30);
        assert!(d.f.typed().is_empty());
        d.f.show(&format!("────\n> {WAKE_LINE_AGY}"));
        d.wait(3);
        assert_eq!(d.f.typed(), ["\r"]);
    }

    #[test]
    fn typed_keys_become_a_draft_until_they_are_sent() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.f.show("────\n> metin");
        let later = d.f.now + Duration::from_secs(60);
        for (keys, draft) in [
            (&b"a"[..], true),
            (b"\r", false),
            (b"\x1b[A", true),
            (b"\x1b", true),
            (b"\x03", false),
            (b"satir \\", true),
            (b"\r", true),
            (b"b", true),
            (b"\r", false),
        ] {
            d.f.model.write_active_input(keys);
            assert_eq!(d.f.model.has_user_draft(d.f.id, later), draft, "{keys:?}");
        }
        assert!(d.f.model.paste_into_active("yapistirilan"));
        assert!(d.f.model.has_user_draft(d.f.id, later));
        d.f.show("────\n>");
        assert!(!d.f.model.has_user_draft(d.f.id, later));
        assert!(d.f.model.has_user_draft(d.f.id, d.f.now), "not on the screen yet");
    }

    #[test]
    fn claude_is_idle_when_it_says_so() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Claude, AgentKind::Claude);
        d.f.show("● Tamam.\n────\n❯ \n────\n? for shortcuts");
        d.say("@zilli bak");
        d.wait(30);
        assert!(d.f.typed().is_empty(), "no status yet counts as busy");
        let ui_id = d.f.id.as_ui_id();
        d.f.model.ui.sessions.iter_mut().find(|e| e.id == ui_id).unwrap().status = SessionStatus::Idle;
        d.wait(3);
        assert_eq!(d.f.typed(), [WAKE_LINE, "\r"]);
    }

    #[test]
    fn a_closed_room_has_no_thread_and_no_timer() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        assert!(d.f.model.room_is_open() && d.f.model.needs_hidden_finish_poll());
        d.f.model.room = None;
        assert!(!d.f.model.tick_room(d.f.now, 0));
        assert_eq!(d.f.model.room_next_due(d.f.now, 0), None);
        assert!(!d.f.model.needs_hidden_finish_poll());
        assert_eq!(d.f.model.room_call(d.f.id, RoomTool::Status, 0), Err(room_text::NOT_IN_ROOM.to_owned()));
    }

    #[test]
    fn an_agent_whose_program_ended_is_absent() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Desk::new(ProcessAgent::Agy, AgentKind::Agy);
        d.wait(6);
        assert_eq!(d.shown(), ade_room::Display::Idle);
        d.f.model.manager.terminate_all();
        d.say("@Zilli bak");
        d.wait(10);
        assert_eq!(d.shown(), ade_room::Display::Disconnected);
        assert!(d.f.typed().is_empty());
    }
}
