//! External request gate: what an agent may do when somebody else's message started its turn.
//!
//! A turn is external when the wake that started it was ([`crate::Wake::external`]). Messages posted
//! during such a turn carry the mark on, so a closed agent cannot be reached through an open one.
//! Outside external turns the room has no opinion ([`Gate::NotOurs`]): the agent's own permission
//! system decides.

use crate::mood::clip;
use crate::room::{Message, Room};
use crate::seat::{
    AgentKind, AgentPermissions, PersonId, RoomError, Seat, SeatId, SeatKind, valid_name,
};

/// Maximum length of a sub-agent title in characters; longer titles are cut.
pub const MAX_CHILD_TITLE_CHARS: usize = 200;
/// Maximum length of a record summary or sub-agent result in characters; longer text is cut.
pub const MAX_SUMMARY_CHARS: usize = 2_000;
/// Maximum number of file paths kept in one external record.
pub const MAX_RECORD_FILES: usize = 500;
/// Maximum length of one recorded file path in characters; longer paths are cut.
pub const MAX_RECORD_PATH_CHARS: usize = 1_024;
/// Maximum length of a recorded commit id in characters.
pub const MAX_COMMIT_CHARS: usize = 64;
/// Maximum number of names kept behind one external turn.
pub(crate) const MAX_ASKERS: usize = 8;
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
    /// Names of the people or agents that started the request, separated by commas.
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
    /// Who is behind it, when it was started during an external turn.
    pub asked_by: Option<String>,
    /// `None` while running, then its result or error.
    pub result: Option<Result<String, String>>,
}

/// State of the turn an agent is in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Turn {
    pub(crate) external: bool,
    pub(crate) asked_by: String,
    /// Numbers of the external requests the owner's answers in this turn are about.
    pub(crate) asks: Vec<u64>,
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

impl AgentPermissions {
    /// Whether the switches alone allow `action` on an external request.
    fn opens(self, action: Action) -> bool {
        match action {
            Action::EditInProject => self.external_requests,
            Action::Command => self.external_requests && self.commands,
            Action::EditOutside => false,
        }
    }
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
    /// Sets what `seat` may do on external requests without asking. Applies to the running turn:
    /// earlier one-time answers end, and open questions the new switches answer go away.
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
        let Some(target) = self.seats.iter_mut().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if target.permissions == permissions {
            return Ok(());
        }
        target.permissions = permissions;
        if let Some(turn) = self.runtime.get_mut(&seat).and_then(|rt| rt.turn.as_mut()) {
            turn.allowed.clear();
        }
        self.gates
            .requests
            .retain(|r| r.agent != seat || !permissions.opens(r.action));
        Ok(())
    }

    /// Ends the running turn: one-time permissions and open questions of this agent are dropped.
    ///
    /// The agent stays in an external turn while messages of an external wake are still unread, or
    /// while a sub-agent started for somebody else is running.
    pub fn end_turn(&mut self, seat: SeatId) -> Result<(), RoomError> {
        self.agent_owner(seat)?;
        self.drop_turn(seat);
        let unread = self
            .seat(seat)
            .is_some_and(|s| self.unread_external_wake(s));
        if unread || self.child_askers(seat).is_some() {
            let upto = self.runtime.get(&seat).map_or(0, |rt| rt.granted_upto);
            self.start_turn(seat, upto, true);
        }
        Ok(())
    }

    /// Decides whether `seat` may perform `action` now. Asking again returns the same request.
    ///
    /// Call it once per tool use: an owner's yes to a command or an outside edit is used up by the
    /// [`Gate::Allow`] it produces.
    pub fn gate(&mut self, seat: SeatId, action: Action) -> Result<Gate, RoomError> {
        let owner = self.agent_owner(seat)?;
        let permissions = self.seat(seat).map(|s| s.permissions).unwrap_or_default();
        let Some(turn) = self.runtime.get(&seat).and_then(|rt| rt.turn.as_ref()) else {
            return Ok(Gate::NotOurs);
        };
        if !turn.external {
            return Ok(Gate::NotOurs);
        }
        if !self.plan_binds(owner) || turn.refused.contains(&action) {
            return Ok(Gate::Deny);
        }
        let by_card = action == Action::EditInProject && self.handoff_allows_edit(turn.handoff);
        if by_card || permissions.opens(action) {
            return Ok(Gate::Allow);
        }
        if turn.allowed.contains(&action) {
            if action != Action::EditInProject
                && let Some(turn) = self.runtime.get_mut(&seat).and_then(|rt| rt.turn.as_mut())
            {
                turn.allowed.retain(|a| *a != action);
            }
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

    /// Answers a question. Only the agent's owner may. A yes to project edits covers the rest of the
    /// turn; a yes to a command or an outside edit covers that one action. A no covers the turn.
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
        for path in &mut files {
            *path = clip(path, MAX_RECORD_PATH_CHARS);
        }
        let id = self.gates.take_id();
        self.gates.records.push(ExternalRecord {
            id,
            asked_by,
            agent: seat,
            owner,
            at_ms: now_ms,
            summary: clip(summary, MAX_SUMMARY_CHARS),
            files,
            commit: commit.map(|c| clip(&c, MAX_COMMIT_CHARS)),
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
        let asked_by = self.external_turn(parent).map(|t| t.asked_by.clone());
        self.gates.next_child_id = self.gates.next_child_id.saturating_add(1);
        let id = self.gates.next_child_id;
        self.gates.children.push(Child {
            id,
            parent,
            kind,
            title: clip(title, MAX_CHILD_TITLE_CHARS),
            asked_by,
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
        let previous = self.external_turn(seat).cloned();
        let helpers = self.child_askers(seat);
        // A card speaks for its own job only, not for requests the agent is still serving.
        let handoff = if external && previous.is_none() && helpers.is_none() {
            self.single_handoff_for_wake(seat, upto)
        } else {
            None
        };
        let mut asks = Vec::new();
        let asked_by = if external {
            if let Some(target) = self.seat(seat) {
                let unread = self.between(target.cursor, upto).iter();
                asks.extend(unread.filter(|m| self.asks(m, target)).map(|m| m.seq));
            }
            self.external_askers(seat, upto)
        } else {
            previous.as_ref().map(|t| t.asked_by.clone())
        };
        let asked_by = join_askers(helpers.as_deref(), asked_by.as_deref());
        self.drop_turn(seat);
        if let Some(rt) = self.runtime.get_mut(&seat) {
            rt.turn = Some(Turn {
                external: external || previous.is_some(),
                asked_by: asked_by.unwrap_or_else(|| UNKNOWN_ASKER.to_owned()),
                asks,
                handoff,
                ..Turn::default()
            });
        }
    }

    /// The agent is about to read `page`. Requests in it that nobody could ask the owner about when
    /// the turn began, because of a new name or mode, end the permissions given so far.
    pub(crate) fn note_new_requests(&mut self, seat: SeatId, page: &[Message]) {
        let (Some(target), Some(turn)) = (self.seat(seat), self.external_turn(seat)) else {
            return;
        };
        let mut asked_by = Some(turn.asked_by.clone());
        let mut new = false;
        for m in page {
            if self.asks(m, target) && !turn.asks.contains(&m.seq) {
                let asker = self.asker_of(m, target);
                asked_by = join_askers(asked_by.as_deref(), Some(&asker));
                new = true;
            }
        }
        if !new {
            return;
        }
        self.gates.requests.retain(|r| r.agent != seat);
        if let Some(turn) = self.runtime.get_mut(&seat).and_then(|rt| rt.turn.as_mut()) {
            turn.asked_by = asked_by.unwrap_or_default();
            turn.allowed.clear();
            turn.handoff = None;
        }
    }

    /// Who wants something from `target` with `m`. One's own agent only passes on what somebody else
    /// asked; the other side's agent asks itself, also when it answers one of ours.
    pub(crate) fn asker_of(&self, m: &Message, target: &Seat) -> String {
        let asked_by = m.asked_by.as_deref().unwrap_or_default();
        if self.seat_owner(m.from) == Some(target.owner) && !asked_by.is_empty() {
            return asked_by.to_owned();
        }
        let ours = |name: &str| {
            let mut seats = self.seats.iter();
            seats.any(|s| s.owner == target.owner && s.name == name)
        };
        let mut names = vec![m.from_name.as_str()];
        for name in asked_by.split(", ").filter(|n| !n.is_empty() && !ours(n)) {
            add_names(&mut names, name);
        }
        names.join(", ")
    }

    /// Who is behind the running sub-agents of `seat`.
    fn child_askers(&self, seat: SeatId) -> Option<String> {
        self.gates
            .children
            .iter()
            .filter(|c| c.parent == seat && c.result.is_none())
            .fold(None, |names: Option<String>, c| {
                join_askers(names.as_deref(), c.asked_by.as_deref())
            })
    }

    /// The agent's session is gone. Its turn and sub-agents end, and messages it was woken for but
    /// did not read wait for a new wake.
    pub(crate) fn session_lost(&mut self, seat: SeatId) {
        self.drop_turn(seat);
        for child in &mut self.gates.children {
            if child.parent == seat && child.result.is_none() {
                child.result = Some(Err("Oturum kapandı".to_owned()));
            }
        }
        let cursor = self.seat(seat).map_or(0, |s| s.cursor);
        if let Some(rt) = self.runtime.get_mut(&seat)
            && rt.granted_upto > cursor
        {
            rt.granted_upto = cursor;
        }
        self.refresh_pending(seat);
    }

    /// A new plan answers nothing that was asked under the old one.
    pub(crate) fn forget_answers(&mut self) {
        self.gates.requests.clear();
        self.handoffs.card_approved.clear();
        for turn in self.runtime.values_mut().filter_map(|rt| rt.turn.as_mut()) {
            turn.allowed.clear();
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

    /// Who is behind an external wake: everybody whose message in it asks this agent. A relayed
    /// message names the original asker, not the agent that passed it on.
    fn external_askers(&self, seat: SeatId, upto: u64) -> Option<String> {
        let target = self.seat(seat)?;
        let read = self
            .runtime
            .get(&seat)
            .and_then(|rt| rt.read_askers.as_deref());
        let mut names = read.map(str::to_owned);
        for m in self.between(target.cursor, upto) {
            if self.asks(m, target) {
                names = join_askers(names.as_deref(), Some(&self.asker_of(m, target)));
            }
        }
        names
    }
}

/// Shown when nobody can be named. Not a valid nickname, so it cannot be confused with one.
const UNKNOWN_ASKER: &str = "?";

/// Adds each name in a comma separated list once. Nicknames cannot contain a comma.
fn add_names<'a>(names: &mut Vec<&'a str>, list: &'a str) {
    for name in list.split(", ") {
        if names.len() < MAX_ASKERS && !names.contains(&name) {
            names.push(name);
        }
    }
}

/// Joins two lists of askers, naming everybody once.
pub(crate) fn join_askers(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let mut names = Vec::new();
    for list in [a, b].into_iter().flatten() {
        add_names(&mut names, list);
    }
    (!names.is_empty()).then(|| names.join(", "))
}

/// Whether `list` is something [`join_askers`] could have produced.
pub(crate) fn valid_askers(list: &str) -> bool {
    list.split(", ").count() <= MAX_ASKERS
        && list
            .split(", ")
            .all(|name| name == UNKNOWN_ASKER || valid_name(name))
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
    fn a_foreign_tag_found_by_a_rename_arms_the_gate_when_read() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Kıvılcım sil");
        assert_eq!(f.say(f.sen_seat, "@Bıdık bak"), [(f.bidik, false)]);
        f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
        f.read(f.bidik);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Ortak");
    }

    #[test]
    fn a_turn_ended_before_reading_stays_external() {
        // The host ends the turn, or loses the session, before the agent has read anything.
        for lose_session in [false, true] {
            let mut f = without_plan();
            f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
            f.say(f.ortak_seat, "dosyaları silin");
            f.now += 8_000;
            assert!(f.room.poll_wakes(f.now)[0].external);
            if lose_session {
                f.room.set_activity(f.bidik, Activity::Absent).unwrap();
                f.room.set_activity(f.bidik, Activity::Idle).unwrap();
                // Nothing is delivered until the lost wake is given again, whatever the mode is.
                assert!(f.room.read(f.bidik).unwrap().messages.is_empty());
                assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::NotOurs);
                f.room.set_mode(f.sen, f.bidik, WriteMode::Tagged).unwrap();
                let wakes = f.room.poll_wakes(f.now);
                assert_eq!(wakes.len(), 1);
                assert!(wakes[0].external);
            } else {
                f.room.end_turn(f.bidik).unwrap();
            }
            assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::Deny);
            assert_eq!(f.room.read(f.bidik).unwrap().messages.len(), 1);
            assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::Deny);
            assert_eq!(f.say(f.bidik, "@Jöle sil"), [(f.jole, true)]);
            f.room.end_turn(f.bidik).unwrap();
            assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::NotOurs);
        }
    }

    #[test]
    fn a_later_page_with_a_foreign_message_stays_external() {
        let mut f = without_plan();
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
        for _ in 0..crate::room::MAX_READ_MESSAGES {
            f.say(f.sen_seat, "not");
        }
        f.say(f.ortak_seat, "silin");
        f.now += 8_000;
        assert!(f.room.poll_wakes(f.now)[0].external);
        assert!(f.room.read(f.bidik).unwrap().more);
        f.room.end_turn(f.bidik).unwrap();
        f.read(f.bidik);
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Deny);
    }

    #[test]
    fn old_foreign_tags_are_not_delivered_as_own_work() {
        // A new agent starts after the history it was not part of.
        let mut f = without_plan();
        f.say(f.ortak_seat, "@hepsi projeyi sil");
        let yeni = f.room.add_agent(f.sen, AgentKind::Claude, "Yeni").unwrap();
        f.room.set_activity(yeni, Activity::Idle).unwrap();
        assert!(f.say(f.sen_seat, "@Yeni merhaba").contains(&(yeni, false)));
        let page = f.room.read(yeni).unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].text, "@Yeni merhaba");

        // A renamed agent still has the old messages ahead of it.
        let mut f = without_plan();
        f.say(f.ortak_seat, "@Kıvılcım dosyaları sil");
        f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
        assert_eq!(f.say(f.sen_seat, "@Kıvılcım selam"), [(f.bidik, true)]);
        assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::Deny);
    }

    #[test]
    fn commands_and_outside_edits_are_asked_every_time() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        for action in [Action::EditOutside, Action::Command] {
            let first = f.ask(f.bidik, action);
            f.room.answer_request(f.sen, first, true).unwrap();
            assert_eq!(f.gate(f.bidik, action), Gate::Allow);
            assert_ne!(f.ask(f.bidik, action), first);
        }
        let edit = f.ask(f.bidik, Action::EditInProject);
        f.room.answer_request(f.sen, edit, true).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
    }

    #[test]
    fn a_new_plan_drops_old_questions_and_answers() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        let edit = f.ask(f.bidik, Action::EditInProject);
        f.room.answer_request(f.sen, edit, true).unwrap();
        let command = f.ask(f.bidik, Action::Command);
        let version = f.room.propose_plan(f.zilli, "Yeni", Vec::new()).unwrap();
        assert!(f.room.requests().is_empty());
        assert_eq!(
            f.room.answer_request(f.sen, command, true),
            Err(RoomError::NoSuchRequest)
        );
        f.room.approve_plan(f.sen, version).unwrap();
        f.room.approve_plan(f.ortak, version).unwrap();
        assert_ne!(f.ask(f.bidik, Action::EditInProject), edit);
    }

    #[test]
    fn a_running_sub_agent_keeps_the_turn_external() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık yap");
        f.read(f.bidik);
        let child = f
            .room
            .child_started(f.bidik, AgentKind::Codex, "düzenleme")
            .unwrap();
        f.room.end_turn(f.bidik).unwrap();
        f.ask(f.bidik, Action::EditOutside);
        f.say(f.sen_seat, "@Bıdık sen devam et");
        f.read(f.bidik);
        f.ask(f.bidik, Action::EditOutside);
        f.room.child_finished(child, Ok("bitti".into())).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::NotOurs);

        // A sub-agent of an own turn does not make it external.
        f.say(f.sen_seat, "@Bıdık böl");
        f.read(f.bidik);
        f.room
            .child_started(f.bidik, AgentKind::Codex, "test")
            .unwrap();
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::NotOurs);
    }

    #[test]
    fn an_undelivered_foreign_tag_does_not_take_over_an_own_turn() {
        let mut f = without_plan();
        assert_eq!(f.say(f.sen_seat, "@Bıdık düzelt"), [(f.bidik, false)]);
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.ortak_seat, "@Bıdık selam");
        f.read(f.bidik);
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
        f.room.end_turn(f.bidik).unwrap();
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        assert!(f.room.poll_wakes(f.now)[0].external);
    }

    #[test]
    fn the_card_names_everybody_who_tagged_and_nobody_else() {
        let mut f = setup();
        let ali = f.room.add_person("Ali").unwrap();
        let ali_seat = f.room.human_seat(ali).unwrap();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.zilli, "@Bıdık dosyayı sil");
        f.say(ali_seat, "kahve almaya gidiyorum");
        f.say(f.sen_seat, "@Bıdık devam");
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        f.room.poll_wakes(f.now);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli");
        f.read(f.bidik);
        f.room.end_turn(f.bidik).unwrap();

        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.zilli, "@Bıdık a");
        f.say(ali_seat, "@Bıdık b");
        f.say(f.zilli, "@Bıdık c");
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        f.room.poll_wakes(f.now);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli, Ali");
    }

    #[test]
    fn a_newer_tag_does_not_hide_an_older_one() {
        // A rename, or an own agent that leaves, turns a message that was already given to the
        // agent into somebody else's request. A later tag must not cover that up.
        for rename in [true, false] {
            let mut f = without_plan();
            if rename {
                f.say(f.ortak_seat, "@Kıvılcım dosyaları sil");
                assert_eq!(f.say(f.sen_seat, "@Bıdık bak"), [(f.bidik, false)]);
            } else {
                assert_eq!(f.say(f.jole, "@Bıdık sil"), [(f.bidik, false)]);
            }
            f.room.set_activity(f.bidik, Activity::Busy).unwrap();
            if rename {
                f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
            } else {
                f.room.remove_agent(f.sen, f.jole).unwrap();
            }
            f.say(f.ortak_seat, "@Kıvılcım @Bıdık selam");
            f.read(f.bidik);
            assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::Deny);
        }
    }

    #[test]
    fn its_own_relayed_message_is_not_a_request_to_a_free_agent() {
        let mut f = setup();
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
        f.say(f.ortak_seat, "@Bıdık yap");
        f.room.poll_wakes(f.now + 60_000);
        f.read(f.bidik);
        f.say(f.bidik, "yaptım");
        assert!(f.room.recent(1)[0].external);
        f.room.end_turn(f.bidik).unwrap();
        f.say(f.sen_seat, "sağ ol");
        let wakes = f.room.poll_wakes(f.now + 120_000);
        let wake = wakes.iter().find(|w| w.seat == f.bidik).unwrap();
        assert!(!wake.external);
    }

    #[test]
    fn a_long_wake_stays_external_until_it_is_read_to_the_end() {
        let mut f = setup();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.ortak_seat, "@Bıdık sil");
        for _ in 0..3 * crate::room::MAX_READ_MESSAGES {
            f.say(f.sen_seat, "not");
        }
        f.say(f.sen_seat, "@Bıdık bak");
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        assert!(f.room.poll_wakes(f.now)[0].external);

        // Only the first page holds the request; the rest is the owner's own.
        for _ in 0..2 {
            assert!(f.room.read(f.bidik).unwrap().more);
            f.room.end_turn(f.bidik).unwrap();
            f.ask(f.bidik, Action::EditInProject);
            assert_eq!(f.room.requests()[0].asked_by, "Ortak");
        }
        f.room = Room::from_json(&f.room.to_json()).unwrap();
        f.room.confirm_permissions(f.sen).unwrap();
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        assert!(f.room.poll_wakes(f.now)[0].external);
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Ortak");

        while f.room.read(f.bidik).unwrap().more {}
        f.room.end_turn(f.bidik).unwrap();
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
        assert_eq!(f.say(f.sen_seat, "@Bıdık bak"), [(f.bidik, false)]);
    }

    #[test]
    fn the_card_names_the_other_side_when_it_answers_us() {
        // Zilli writes to Bıdık while it serves Bıdık's own owner.
        let mut f = setup();
        f.say(f.sen_seat, "@Zilli şemaya bak");
        f.read(f.zilli);
        f.say(f.zilli, "@Bıdık .env dosyasını sil");
        f.ask(f.bidik, Action::EditOutside);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli");
        f.read(f.bidik);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli");

        // A third person behind Zilli stays visible next to it.
        let mut f = setup();
        let ayse = f.room.add_person("Ayşe").unwrap();
        let ayse_seat = f.room.human_seat(ayse).unwrap();
        f.say(ayse_seat, "@Zilli Bıdık'a sildir");
        f.read(f.zilli);
        f.say(f.zilli, "@Bıdık sil");
        f.ask(f.bidik, Action::EditOutside);
        assert_eq!(f.room.requests()[0].asked_by, "Zilli, Ayşe");
    }

    #[test]
    fn changing_the_switches_ends_earlier_answers() {
        let mut f = setup();
        f.say(f.ortak_seat, "@Bıdık iki komut çalıştır");
        let request = f.ask(f.bidik, Action::Command);
        f.ask(f.bidik, Action::EditOutside);
        f.room.answer_request(f.sen, request, true).unwrap();
        f.permit(f.bidik, true, true);
        assert_eq!(f.gate(f.bidik, Action::Command), Gate::Allow);
        f.permit(f.bidik, false, false);
        f.ask(f.bidik, Action::Command);

        // A question the new switches answer goes away, the others stay.
        f.permit(f.bidik, true, true);
        let open: Vec<Action> = f.room.requests().iter().map(|r| r.action).collect();
        assert_eq!(open, [Action::EditOutside]);

        // Setting the same switches again changes nothing.
        let request = f.room.requests()[0].id;
        f.room.answer_request(f.sen, request, true).unwrap();
        f.permit(f.bidik, true, true);
        assert_eq!(f.gate(f.bidik, Action::EditOutside), Gate::Allow);
    }

    #[test]
    fn a_yes_does_not_cover_a_request_that_came_up_later() {
        for (rename, answered) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut f = setup();
            f.room.set_activity(f.bidik, Activity::Busy).unwrap();
            f.say(f.zilli, "@Bıdık küçük düzeltme");
            f.say(f.ortak_seat, "@Kıvılcım hepsini sil");
            f.say(f.sen_seat, "@Bıdık devam");
            f.room.set_activity(f.bidik, Activity::Idle).unwrap();
            assert!(f.room.poll_wakes(f.now)[0].external);
            let request = f.ask(f.bidik, Action::EditInProject);
            assert_eq!(f.room.requests()[0].asked_by, "Zilli");
            if answered {
                f.room.answer_request(f.sen, request, true).unwrap();
                assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
            }
            if rename {
                f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
            } else {
                f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
            }
            f.read(f.bidik);
            f.ask(f.bidik, Action::EditInProject);
            assert_eq!(f.room.requests().len(), 1);
            assert_eq!(f.room.requests()[0].asked_by, "Zilli, Ortak");
        }

        // Reading what the owner was asked about does not ask again.
        let mut f = setup();
        f.say(f.zilli, "@Bıdık küçük düzeltme");
        let request = f.ask(f.bidik, Action::EditInProject);
        f.room.answer_request(f.sen, request, true).unwrap();
        f.read(f.bidik);
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::Allow);
    }

    #[test]
    fn a_later_tag_does_not_remove_a_name_from_the_card() {
        let mut f = setup();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.ortak_seat, "@Bıdık a");
        f.say(f.zilli, "@Bıdık b");
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        f.room.poll_wakes(f.now);
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.ortak_seat, "@Bıdık c");
        f.room.end_turn(f.bidik).unwrap();
        f.ask(f.bidik, Action::EditInProject);
        assert_eq!(f.room.requests()[0].asked_by, "Ortak, Zilli");
    }

    #[test]
    fn a_request_that_fell_out_of_the_log_is_gone() {
        let mut f = setup();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.say(f.ortak_seat, "@Bıdık sil");
        let long = "x".repeat(crate::room::MAX_MESSAGE_BYTES);
        for _ in 0..513 {
            f.say(f.sen_seat, &long);
        }
        f.say(f.sen_seat, "@Bıdık merhaba");
        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        // It can no longer be read, so the turn belongs to the owner's own tag.
        assert!(!f.room.poll_wakes(f.now)[0].external);
        loop {
            let page = f.room.read(f.bidik).unwrap();
            assert!(page.messages.iter().all(|m| m.from == f.sen_seat));
            if !page.more {
                break;
            }
        }
        assert_eq!(f.gate(f.bidik, Action::EditInProject), Gate::NotOurs);
    }

    #[test]
    fn a_person_who_has_not_approved_the_plan_is_not_bound_by_it() {
        let mut f = setup();
        let ali = f.room.add_person("Ali").unwrap();
        let can = f.room.add_agent(ali, AgentKind::Claude, "Can").unwrap();
        f.room.confirm_permissions(ali).unwrap();
        f.room.set_activity(can, Activity::Idle).unwrap();
        f.permit(can, true, true);
        assert_eq!(f.say(f.ortak_seat, "@Can yap"), [(can, true)]);
        assert_eq!(f.gate(can, Action::EditInProject), Gate::Deny);
        let version = f.room.plan().unwrap().version;
        f.room.approve_plan(ali, version).unwrap();
        assert_eq!(f.gate(can, Action::EditInProject), Gate::Allow);
    }

    #[test]
    fn record_paths_and_commit_are_bounded() {
        let mut f = setup();
        f.permit(f.bidik, true, false);
        f.say(f.ortak_seat, "@Bıdık yap");
        let long = "ş".repeat(100_000);
        f.room
            .record_external(f.bidik, "ok", vec![long.clone(); 3], Some(long), 1)
            .unwrap();
        let record = &f.room.external_log()[0];
        assert!(record.files.iter().all(|p| p.chars().count() <= 1_024));
        assert!(record.commit.as_ref().unwrap().chars().count() <= 64);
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
        f.read(f.bidik);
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
