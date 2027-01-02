//! External request gate: what an agent may do when somebody else's message started its turn.
//!
//! A turn is external when the wake that started it was ([`crate::Wake::external`]). Messages posted
//! during such a turn carry the mark on, so a closed agent cannot be reached through an open one.
//! Outside external turns the room has no opinion ([`Gate::NotOurs`]): the agent's own permission
//! system decides.

use crate::mood::clip;
use crate::room::Room;
use crate::seat::{AgentKind, AgentPermissions, PersonId, RoomError, SeatId, SeatKind};

/// Maximum length of a sub-agent title in characters; longer titles are cut.
pub const MAX_CHILD_TITLE_CHARS: usize = 200;
/// Maximum length of a record summary or sub-agent result in characters; longer text is cut.
pub const MAX_SUMMARY_CHARS: usize = 2_000;
/// Maximum number of file paths kept in one external record.
pub const MAX_RECORD_FILES: usize = 500;
/// Maximum number of external records kept; the oldest are dropped first.
pub const MAX_RECORDS: usize = 5_000;
/// Maximum number of sub-agents kept; the oldest finished ones are dropped first.
pub const MAX_CHILDREN: usize = 100;

/// What an agent is about to do. Tools the host does not recognise must be passed as `Command`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Change a file inside the project folder.
    EditInProject,
    /// Change a file outside the project folder.
    EditOutside,
    /// Run a command or an unknown tool.
    Command,
}

/// The room's answer to an [`Action`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Not an external turn: the agent's own permission system decides.
    NotOurs,
    /// Allowed without asking.
    Allow,
    /// The owner has to answer this request first.
    AskOwner {
        /// Request number for [`Room::answer_request`].
        request: u64,
    },
    /// Refused: the plan is not approved, or the owner said no in this turn.
    Deny,
}

/// A question waiting for an agent's owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerRequest {
    /// Request number.
    pub id: u64,
    /// Agent that wants to act.
    pub agent: SeatId,
    /// What it wants to do.
    pub action: Action,
    /// Name of the person or agent that started the request.
    pub asked_by: String,
}

/// One finished external request, kept so the owner can review and undo it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalRecord {
    /// Record number.
    pub id: u64,
    /// Name of the person or agent that started the request.
    pub asked_by: String,
    /// Agent that did the work.
    pub agent: SeatId,
    /// Owner of that agent; stays known after the agent leaves.
    pub owner: PersonId,
    /// When it was recorded, in milliseconds.
    pub at_ms: u64,
    /// Short description of the change.
    pub summary: String,
    /// Changed files.
    pub files: Vec<String>,
    /// Git commit that holds the change, when there is one.
    pub commit: Option<String>,
    /// Whether the owner has undone it.
    pub undone: bool,
}

/// A sub-agent started by a seated agent. It has no seat and cannot be tagged; its actions are
/// gated with the parent's seat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    /// Sub-agent number.
    pub id: u32,
    /// Agent that started it.
    pub parent: SeatId,
    /// Which program runs it.
    pub kind: AgentKind,
    /// Short job title. Never the full prompt: the other side can see it.
    pub title: String,
    /// `None` while running, then its result or error.
    pub result: Option<Result<String, String>>,
}

/// State of the turn an agent is in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Turn {
    pub(crate) external: bool,
    pub(crate) asked_by: String,
    pub(crate) allowed: Vec<Action>,
    pub(crate) refused: Vec<Action>,
    pub(crate) handoff: Option<u32>,
}

/// Room-wide gate state.
#[derive(Clone, Debug, Default)]
pub(crate) struct GateState {
    pub(crate) next_id: u64,
    pub(crate) requests: Vec<OwnerRequest>,
    pub(crate) records: Vec<ExternalRecord>,
    pub(crate) next_child_id: u32,
    pub(crate) children: Vec<Child>,
}

impl GateState {
    fn take_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    pub(crate) fn forget_seat(&mut self, seat: SeatId) {
        self.requests.retain(|r| r.agent != seat);
        self.children.retain(|c| c.parent != seat);
    }
}

impl Room {
    /// Sets what `seat` may do on external requests without asking. Applies to the running turn.
    pub fn set_permissions(
        &mut self,
        by: PersonId,
        seat: SeatId,
        permissions: AgentPermissions,
    ) -> Result<(), RoomError> {
        self.owned_agent(by, seat)?;
        if permissions.commands && !permissions.external_requests {
            return Err(RoomError::CommandsNeedExternal);
        }
        if let Some(target) = self.seats.iter_mut().find(|s| s.id == seat) {
            target.permissions = permissions;
        }
        Ok(())
    }

    /// Ends the running turn: one-time permissions and open questions of this agent are dropped.
    pub fn end_turn(&mut self, seat: SeatId) -> Result<(), RoomError> {
        self.agent_owner(seat)?;
        self.drop_turn(seat);
        Ok(())
    }

    /// Decides whether `seat` may perform `action` now. Asking again returns the same request.
    pub fn gate(&mut self, seat: SeatId, action: Action) -> Result<Gate, RoomError> {
        self.agent_owner(seat)?;
        let permissions = self.seat(seat).map(|s| s.permissions).unwrap_or_default();
        let Some(turn) = self.runtime.get(&seat).and_then(|rt| rt.turn.as_ref()) else {
            return Ok(Gate::NotOurs);
        };
        if !turn.external {
            return Ok(Gate::NotOurs);
        }
        if !self.plan_approved() || turn.refused.contains(&action) {
            return Ok(Gate::Deny);
        }
        let open = match action {
            Action::EditInProject => {
                permissions.external_requests || self.handoff_allows_edit(turn.handoff)
            }
            Action::Command => permissions.external_requests && permissions.commands,
            Action::EditOutside => false,
        };
        if open || turn.allowed.contains(&action) {
            return Ok(Gate::Allow);
        }
        let pending = self
            .gates
            .requests
            .iter()
            .find(|r| r.agent == seat && r.action == action);
        if let Some(request) = pending {
            return Ok(Gate::AskOwner {
                request: request.id,
            });
        }
        let asked_by = turn.asked_by.clone();
        let id = self.gates.take_id();
        self.gates.requests.push(OwnerRequest {
            id,
            agent: seat,
            action,
            asked_by,
        });
        Ok(Gate::AskOwner { request: id })
    }

    /// Questions waiting for an answer.
    pub fn requests(&self) -> &[OwnerRequest] {
        &self.gates.requests
    }

    /// Answers a question. Only the agent's owner may; the answer covers that kind of action
    /// until the turn ends.
    pub fn answer_request(
        &mut self,
        by: PersonId,
        request: u64,
        allow: bool,
    ) -> Result<(), RoomError> {
        let Some(index) = self.gates.requests.iter().position(|r| r.id == request) else {
            return Err(RoomError::NoSuchRequest);
        };
        let (agent, action) = match self.gates.requests.get(index) {
            Some(r) => (r.agent, r.action),
            None => return Err(RoomError::NoSuchRequest),
        };
        if self.agent_owner(agent)? != by {
            return Err(RoomError::NotOwner);
        }
        self.gates.requests.remove(index);
        if let Some(turn) = self.runtime.get_mut(&agent).and_then(|rt| rt.turn.as_mut()) {
            if allow {
                turn.allowed.push(action);
            } else {
                turn.refused.push(action);
            }
        }
        Ok(())
    }

    /// Records work done for an external request. Only valid during an external turn.
    pub fn record_external(
        &mut self,
        seat: SeatId,
        summary: &str,
        mut files: Vec<String>,
        commit: Option<String>,
        now_ms: u64,
    ) -> Result<u64, RoomError> {
        let owner = self.agent_owner(seat)?;
        let Some(asked_by) = self.external_turn(seat).map(|t| t.asked_by.clone()) else {
            return Err(RoomError::NoSuchRequest);
        };
        if summary.trim().is_empty() {
            return Err(RoomError::Empty);
        }
        files.truncate(MAX_RECORD_FILES);
        let id = self.gates.take_id();
        self.gates.records.push(ExternalRecord {
            id,
            asked_by,
            agent: seat,
            owner,
            at_ms: now_ms,
            summary: clip(summary, MAX_SUMMARY_CHARS),
            files,
            commit,
            undone: false,
        });
        let extra = self.gates.records.len().saturating_sub(MAX_RECORDS);
        self.gates.records.drain(..extra);
        Ok(id)
    }

    /// Marks a record as undone after the host reverted its commit. Only the owner may.
    pub fn mark_undone(&mut self, by: PersonId, record: u64) -> Result<(), RoomError> {
        let Some(entry) = self.gates.records.iter_mut().find(|r| r.id == record) else {
            return Err(RoomError::NoSuchRequest);
        };
        if entry.owner != by {
            return Err(RoomError::NotOwner);
        }
        entry.undone = true;
        Ok(())
    }

    /// External work so far, oldest first.
    pub fn external_log(&self) -> &[ExternalRecord] {
        &self.gates.records
    }

    /// Notes that `parent` started a sub-agent, so both sides can see it.
    pub fn child_started(
        &mut self,
        parent: SeatId,
        kind: AgentKind,
        title: &str,
    ) -> Result<u32, RoomError> {
        self.agent_owner(parent)?;
        if self.gates.children.len() >= MAX_CHILDREN {
            match self.gates.children.iter().position(|c| c.result.is_some()) {
                Some(index) => drop(self.gates.children.remove(index)),
                None => return Err(RoomError::Full),
            }
        }
        self.gates.next_child_id = self.gates.next_child_id.saturating_add(1);
        let id = self.gates.next_child_id;
        self.gates.children.push(Child {
            id,
            parent,
            kind,
            title: clip(title, MAX_CHILD_TITLE_CHARS),
            result: None,
        });
        Ok(id)
    }

    /// Stores a sub-agent's outcome.
    pub fn child_finished(
        &mut self,
        child: u32,
        result: Result<String, String>,
    ) -> Result<(), RoomError> {
        let Some(entry) = self.gates.children.iter_mut().find(|c| c.id == child) else {
            return Err(RoomError::NoSuchRequest);
        };
        entry.result = Some(match result {
            Ok(text) => Ok(clip(&text, MAX_SUMMARY_CHARS)),
            Err(text) => Err(clip(&text, MAX_SUMMARY_CHARS)),
        });
        Ok(())
    }

    /// Sub-agents, oldest first.
    pub fn children(&self) -> &[Child] {
        &self.gates.children
    }

    /// Starts a turn for a new wake. If the host never ended the previous one it is replaced, but an
    /// external turn stays external until [`Room::end_turn`]: a forgetful host asks too often
    /// instead of too rarely. One-time permissions never carry over to the new wake.
    pub(crate) fn start_turn(&mut self, seat: SeatId, upto: u64, external: bool) {
        let previous = self.external_turn(seat).map(|t| t.asked_by.clone());
        let handoff = if external && previous.is_none() {
            self.single_handoff_for_wake(seat, upto)
        } else {
            None
        };
        let asked_by = if external {
            self.external_asker(seat, upto)
        } else {
            previous.clone().unwrap_or_default()
        };
        self.drop_turn(seat);
        if let Some(rt) = self.runtime.get_mut(&seat) {
            rt.turn = Some(Turn {
                external: external || previous.is_some(),
                asked_by,
                handoff,
                ..Turn::default()
            });
        }
    }

    pub(crate) fn drop_turn(&mut self, seat: SeatId) {
        self.gates.requests.retain(|r| r.agent != seat);
        if let Some(rt) = self.runtime.get_mut(&seat) {
            rt.turn = None;
        }
    }

    /// The running turn of `seat` when it is external.
    pub(crate) fn external_turn(&self, seat: SeatId) -> Option<&Turn> {
        self.runtime
            .get(&seat)
            .and_then(|rt| rt.turn.as_ref())
            .filter(|t| t.external)
    }

    /// Owner of an agent seat.
    pub(crate) fn agent_owner(&self, seat: SeatId) -> Result<PersonId, RoomError> {
        match self.seat(seat) {
            None => Err(RoomError::NoSuchSeat),
            Some(s) if !matches!(s.kind, SeatKind::Agent(_)) => Err(RoomError::NotAnAgent),
            Some(s) => Ok(s.owner),
        }
    }

    fn owned_agent(&self, by: PersonId, seat: SeatId) -> Result<(), RoomError> {
        match self.seat(seat) {
            None => Err(RoomError::NoSuchSeat),
            Some(s) if s.owner != by => Err(RoomError::NotOwner),
            Some(_) => self.agent_owner(seat).map(|_| ()),
        }
    }

    /// Who is behind an external wake: the newest unread message from somebody else. A relayed
    /// message names the original asker, not the agent that passed it on.
    fn external_asker(&self, seat: SeatId, upto: u64) -> String {
        let Some(target) = self.seat(seat) else {
            return String::new();
        };
        self.messages
            .iter()
            .rev()
            .filter(|m| m.seq <= upto && m.seq > target.cursor && m.from != seat)
            .find(|m| m.external || self.seat(m.from).map(|s| s.owner) != Some(target.owner))
            .map(|m| m.asked_by.clone().unwrap_or_else(|| m.from_name.clone()))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Activity, Display, TaskDraft, WriteMode};

    struct Fixture {
        room: Room,
        sen: PersonId,
        ortak: PersonId,
        sen_seat: SeatId,
        ortak_seat: SeatId,
        bidik: SeatId,
        jole: SeatId,
        zilli: SeatId,
        now: u64,
    }

    impl Fixture {
        /// Posts a message and returns the agents it woke.
        fn say(&mut self, from: SeatId, text: &str) -> Vec<(SeatId, bool)> {
            self.now += 10;
            self.room.post(from, text, self.now).unwrap();
            let wakes = self.room.poll_wakes(self.now);
            wakes.iter().map(|w| (w.seat, w.external)).collect()
        }

        fn read(&mut self, seat: SeatId) {
            self.room.read(seat).unwrap();
        }

        fn permit(&mut self, seat: SeatId, external_requests: bool, commands: bool) {
            let by = self.room.seat(seat).unwrap().owner;
            let permissions = AgentPermissions {
                external_requests,
                commands,
            };
            self.room.set_permissions(by, seat, permissions).unwrap();
        }

        fn gate(&mut self, seat: SeatId, action: Action) -> Gate {
            self.room.gate(seat, action).unwrap()
        }

        fn ask(&mut self, seat: SeatId, action: Action) -> u64 {
            match self.gate(seat, action) {
                Gate::AskOwner { request } => request,
                other => panic!("expected a question, got {other:?}"),
            }
        }
    }

    fn without_plan() -> Fixture {
        let (mut room, sen) = Room::new("Sen");
        let ortak = room.add_person("Ortak").unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        let jole = room.add_agent(sen, AgentKind::Agy, "Jöle").unwrap();
        let zilli = room.add_agent(ortak, AgentKind::Codex, "Zilli").unwrap();
        for seat in [bidik, jole, zilli] {
            room.set_activity(seat, Activity::Idle).unwrap();
        }
        room.confirm_permissions(sen).unwrap();
        room.confirm_permissions(ortak).unwrap();
        Fixture {
            sen_seat: room.human_seat(sen).unwrap(),
            ortak_seat: room.human_seat(ortak).unwrap(),
            room,
            sen,
            ortak,
            bidik,
            jole,
            zilli,
            now: 0,
        }
    }

    fn setup() -> Fixture {
        let mut f = without_plan();
        let task = TaskDraft {
            title: "Giriş".into(),
            writer: f.bidik,
            reviewer: None,
            area: "src/login".into(),
        };
        let version = f.room.propose_plan(f.bidik, "Plan", vec![task]).unwrap();
        f.room.approve_plan(f.sen, version).unwrap();
        f.room.approve_plan(f.ortak, version).unwrap();
        f
    }

    const ALL: [Action; 3] = [Action::EditInProject, Action::Command, Action::EditOutside];

    #[test]
    fn decision_table() {
        // Columns: edit in project, command, edit outside. 'd' deny, 'q' question, 'a' allow.
        let rows = [
            (false, true, true, "ddd"),
            (true, false, false, "qqq"),
            (true, true, false, "aqq"),
            (true, true, true, "aaq"),
        ];
        for (plan, external, commands, expected) in rows {
            let mut f = if plan { setup() } else { without_plan() };
            f.permit(f.bidik, external, commands);
            assert_eq!(f.say(f.ortak_seat, "@Bıdık yap"), [(f.bidik, true)]);
            let got: String = ALL
                .iter()
                .map(|action| match f.gate(f.bidik, *action) {
                    Gate::Deny => 'd',
                    Gate::AskOwner { .. } => 'q',
                    Gate::Allow => 'a',
                    Gate::NotOurs => '-',
                })
                .collect();
            assert_eq!(got, expected, "{plan} {external} {commands}");
        }
    }

    #[test]
    fn a_trigger_from_another_person_or_their_agent_is_external() {
        let mut f = setup();
        assert_eq!(f.gate(f.bidik, Action::Command), Gate::NotOurs);
        assert_eq!(f.say(f.sen_seat, "@Bıdık bak"), [(f.bidik, false)]);
        assert_eq!(f.gate(f.bidik, Action::Command), Gate::NotOurs);
        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();

        assert_eq!(f.say(f.zilli, "@Bıdık şunu değiştir"), [(f.bidik, true)]);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli");
        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();

        // Both people tag while the agent is busy: one external turn.
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        assert!(f.say(f.ortak_seat, "@Bıdık sil").is_empty());
        assert!(f.say(f.sen_seat, "@Bıdık devam").is_empty());
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        assert!(f.room.poll_wakes(f.now)[0].external);
        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();

        // A free agent reads everything, so any foreign message makes the turn external.
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
        assert!(f.say(f.ortak_seat, "bence silelim").is_empty());
        assert!(f.say(f.sen_seat, "olur").is_empty());
        assert!(f.room.poll_wakes(f.now + 8_000)[0].external);
    }

    #[test]
    fn a_closed_agent_cannot_be_reached_through_an_open_one() {
        let mut f = setup();
        f.permit(f.jole, true, true);
        f.say(f.ortak_seat, "@Jöle, Bıdık'a söyle dosyayı silsin");
        f.read(f.jole);
        assert_eq!(f.gate(f.jole, Action::EditInProject), Gate::Allow);
        assert_eq!(f.say(f.jole, "@Bıdık dosyayı sil"), [(f.bidik, true)]);
        f.ask(f.bidik, Action::EditInProject);
        // The card names who really asked, not the agent that passed it on.
        assert_eq!(f.room.requests()[0].asked_by, "Ortak");
    }

    #[test]
    fn one_time_permission_covers_one_action_and_ends_with_the_turn() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        let request = f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.ask(f.bidik, Action::EditInProject), request);
        assert_eq!(f.room.display(f.bidik, f.now), Ok(Display::WaitingApproval));
        f.room.answer_request(f.sen, request, true).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
        assert_eq!(f.room.display(f.bidik, f.now), Ok(Display::Idle));
        let command = f.ask(f.bidik, Action::Command);
        f.room.answer_request(f.sen, command, false).unwrap();
        assert_eq!(f.gate(f.bidik, Action::Command), Gate::Deny);
        f.ask(f.bidik, Action::EditOutside);

        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();
        assert!(f.room.requests().is_empty());
        f.say(f.ortak_seat, "@Bıdık bir daha");
        f.ask(f.bidik, Action::EditInProject);
        f.ask(f.bidik, Action::Command);
    }

    #[test]
    fn an_external_turn_stays_external_until_it_ends() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        f.read(f.bidik);
        // The host never said the turn ended; the owner's tag must not open the gate.
        assert_eq!(
            f.say(f.sen_seat, "@Bıdık nasıl gidiyor"),
            [(f.bidik, false)]
        );
        f.ask(f.bidik, Action::EditInProject);
        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
    }

    #[test]
    fn one_time_permission_does_not_leak_into_the_next_wake() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        let request = f.ask(f.bidik, Action::EditInProject);
        f.room.answer_request(f.sen, request, true).unwrap();
        f.read(f.bidik);
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
        // No end_turn in between: the new request needs its own answer and names its own asker.
        f.say(f.zilli, "@Bıdık şunu da yap");
        assert_ne!(f.ask(f.bidik, Action::EditInProject), request);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli");
    }

    #[test]
    fn reading_a_foreign_tag_late_arms_the_gate() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık sil");
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
        f.read(f.bidik);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Ortak");
    }

    #[test]
    fn only_the_owner_sets_answers_and_undoes() {
        let mut f = setup();
        let open = AgentPermissions {
            external_requests: true,
            commands: false,
        };
        let alone = AgentPermissions {
            external_requests: false,
            commands: true,
        };
        let set = |f: &mut Fixture, by, seat, p| f.room.set_permissions(by, seat, p);
        let (sen, ortak, bidik, seat) = (f.sen, f.ortak, f.bidik, f.sen_seat);
        assert_eq!(set(&mut f, ortak, bidik, open), Err(RoomError::NotOwner));
        assert_eq!(set(&mut f, sen, seat, open), Err(RoomError::NotAnAgent));
        assert_eq!(
            set(&mut f, sen, bidik, alone),
            Err(RoomError::CommandsNeedExternal)
        );

        f.say(f.ortak_seat, "@Bıdık yap");
        let request = f.ask(f.bidik, Action::EditInProject);
        assert_eq!(
            f.room.answer_request(f.ortak, request, true),
            Err(RoomError::NotOwner)
        );
        f.room.answer_request(f.sen, request, true).unwrap();
        assert_eq!(
            f.room.answer_request(f.sen, request, true),
            Err(RoomError::NoSuchRequest)
        );

        let files = vec!["src/login/form.rs".to_owned()];
        let id = f
            .room
            .record_external(f.bidik, "Form eklendi", files, Some("abc123".into()), 5)
            .unwrap();
        assert_eq!(f.room.external_log()[0].asked_by, "Ortak");
        assert_eq!(f.room.mark_undone(f.ortak, id), Err(RoomError::NotOwner));
        f.room.mark_undone(f.sen, id).unwrap();
        assert!(f.room.external_log()[0].undone);
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(
            f.room.record_external(f.bidik, "x", vec![], None, 6),
            Err(RoomError::NoSuchRequest)
        );
    }

    #[test]
    fn closing_the_switch_or_replacing_the_plan_applies_immediately() {
        let mut f = setup();
        f.permit(f.bidik, true, true);
        f.say(f.ortak_seat, "@Bıdık yap");
        assert_eq!(f.gate(f.bidik, Action::Command), Gate::Allow);
        f.permit(f.bidik, false, false);
        f.ask(f.bidik, Action::Command);
        f.ask(f.bidik, Action::EditInProject);
        f.permit(f.bidik, true, true);
        f.room.propose_plan(f.zilli, "Yeni plan", vec![]).unwrap();
        for action in ALL {
            assert_eq!(f.gate(f.bidik, action), Gate::Deny);
        }
    }

    #[test]
    fn children_are_not_taggable_and_do_not_use_seats() {
        let mut f = setup();
        for i in 0..5 {
            let name = format!("Ek{i}");
            f.room.add_agent(f.sen, AgentKind::Claude, &name).unwrap();
        }
        let long = "ş".repeat(500);
        let child = f.room.child_started(f.bidik, AgentKind::Codex, &long);
        let child = child.unwrap();
        assert_eq!(f.room.children()[0].title.chars().count(), 200);
        assert!(f.say(f.sen_seat, "@Codex sen yap").is_empty());
        f.room.child_finished(child, Ok("6 test".into())).unwrap();
        assert_eq!(f.room.children()[0].result, Some(Ok("6 test".into())));
        assert_eq!(
            f.room.child_finished(99, Ok(String::new())),
            Err(RoomError::NoSuchRequest)
        );
        // Finished ones make room; a hundred running ones do not.
        for _ in 0..MAX_CHILDREN {
            f.room
                .child_started(f.bidik, AgentKind::Codex, "iş")
                .unwrap();
        }
        assert_eq!(
            f.room.child_started(f.bidik, AgentKind::Codex, "iş"),
            Err(RoomError::Full)
        );
        f.room.remove_agent(f.sen, f.bidik).unwrap();
        assert!(f.room.children().is_empty());
    }

    #[test]
    fn a_closed_session_or_a_removed_agent_leaves_no_question_behind() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        f.ask(f.bidik, Action::Command);
        f.room.set_activity(f.bidik, Activity::Absent).unwrap();
        assert!(f.room.requests().is_empty());
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        f.say(f.ortak_seat, "@Bıdık yine");
        f.ask(f.bidik, Action::Command);
        f.room.remove_agent(f.sen, f.bidik).unwrap();
        assert!(f.room.requests().is_empty());
        assert_eq!(
            f.room.gate(f.bidik, Action::Command),
            Err(RoomError::NoSuchSeat)
        );
    }
}
