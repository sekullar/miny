//! Room state machine: participants, messages, read cursors, and wake scheduling.

use std::collections::{BTreeMap, BTreeSet};

use crate::gate::{GateState, Turn, join_askers};
use crate::handoff::HandoffStore;
use crate::mood::MoodState;
use crate::plan::{FolderState, Plan, ProjectCard, TaskState};
use crate::seat::{
    AgentKind, AgentPermissions, PersonId, RoomError, Seat, SeatId, SeatKind, WriteMode, fold_name,
    valid_name,
};
use crate::tags::{Tag, parse_tags};

/// Maximum number of human participants in a room.
pub const MAX_PEOPLE: usize = 4;
/// Maximum number of AI agent seats in a room.
pub const MAX_AGENTS: usize = 8;
/// Maximum byte length of a single room message (16 KiB).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// Maximum total message text bytes retained in the room log (8 MiB).
pub const MAX_LOG_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of messages retained in the room log.
pub const MAX_LOG_MESSAGES: usize = 20_000;
/// Maximum number of messages returned by a single [`Room::read`] call.
pub const MAX_READ_MESSAGES: usize = 200;
/// Maximum total message text bytes returned by a single [`Room::read`] call. Some agents cut long
/// tool results.
pub const MAX_READ_BYTES: usize = 24 * 1024;
/// Quiet duration in milliseconds before a [`WriteMode::Free`] agent wakes after human messages.
pub const QUIET_MS: u64 = 8_000;
/// Maximum consecutive agent messages without a human message before pausing agent wakes.
pub const MAX_AGENT_CHAIN: u32 = 6;

/// A posted room message with its monotonic sequence number and sender snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Monotonically increasing sequence number starting at `1`.
    pub seq: u64,
    /// Seat that posted this message.
    pub from: SeatId,
    /// Display name of the sender at the time the message was posted.
    pub from_name: String,
    /// UTF-8 message body.
    pub text: String,
    /// Timestamp in milliseconds passed by the caller.
    pub at_ms: u64,
    /// Whether this message originated from an external-request turn.
    pub external: bool,
    /// Who started the external request, when `external` is set.
    pub asked_by: Option<String>,
    /// Agents this message is meant for, by seat, so later renames and mode changes do not change
    /// that: the ones it tagged and the free ones it woke.
    pub tagged: Vec<SeatId>,
    /// A job that was taken back before its agent read it. Agents no longer get this message.
    pub withdrawn: bool,
}

/// One page of messages returned by [`Room::read`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadPage {
    /// Messages in ascending sequence order.
    pub messages: Vec<Message>,
    /// `true` when additional messages remain up to the current wake ceiling.
    pub more: bool,
}

/// Decision emitted by [`Room::poll_wakes`] instructing the host to wake an agent seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wake {
    /// Agent seat to wake.
    pub seat: SeatId,
    /// Upper sequence number the agent is authorized to read in this wake.
    pub upto: u64,
    /// `true` when any triggering message came from another person, their agent, or an external turn.
    pub external: bool,
}

/// Current live availability of a seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    /// No active session attached (default for newly created agents).
    #[default]
    Absent,
    /// Ready to receive a wake.
    Idle,
    /// Currently processing a turn; incoming wakes queue and merge.
    Busy,
    /// Waiting on a user approval prompt; incoming wakes queue and merge.
    WaitingApproval,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PersonState {
    pub(crate) permissions_confirmed: bool,
    pub(crate) folder: FolderState,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SeatRuntime {
    pub(crate) activity: Activity,
    /// Last message meant for this agent that no wake has covered yet.
    pub(crate) pending_tag: Option<u64>,
    /// Who asked for something in the part of the current wake that was already read. Empty once
    /// the wake is read to the end.
    pub(crate) read_askers: Option<String>,
    pub(crate) granted_upto: u64,
    pub(crate) last_permissions: Option<AgentPermissions>,
    pub(crate) mood: MoodState,
    pub(crate) turn: Option<Turn>,
}

/// Whether `tags` contains the nickname `name`.
fn tags_name(tags: &[Tag], name: &str) -> bool {
    let folded = fold_name(name);
    tags.iter()
        .any(|t| matches!(t, Tag::Name(n) if *n == folded))
}

/// Pure state machine governing a shared Miny room.
#[derive(Clone, Debug)]
pub struct Room {
    pub(crate) host: PersonId,
    pub(crate) gates: GateState,
    pub(crate) handoffs: HandoffStore,
    pub(crate) people: BTreeMap<PersonId, PersonState>,
    pub(crate) seats: Vec<Seat>,
    pub(crate) runtime: BTreeMap<SeatId, SeatRuntime>,
    pub(crate) messages: Vec<Message>,
    pub(crate) total_message_bytes: usize,
    pub(crate) next_person_id: u32,
    pub(crate) next_seat_id: u32,
    pub(crate) next_seq: u64,
    pub(crate) last_human_seq: u64,
    pub(crate) quiet_since_ms: Option<u64>,
    pub(crate) agent_chain: u32,
    pub(crate) plan: Option<Plan>,
    pub(crate) next_plan_version: u32,
    pub(crate) next_task_id: u32,
    pub(crate) required_approvers: BTreeSet<PersonId>,
    pub(crate) approvals: BTreeSet<PersonId>,
    pub(crate) project: Option<ProjectCard>,
}

impl Room {
    /// Creates a new room with one host participant.
    ///
    /// If `host_name` is not a valid nickname, falls back to `"Host"` rather than panicking.
    pub fn new(host_name: &str) -> (Room, PersonId) {
        let name = if valid_name(host_name) {
            host_name.to_owned()
        } else {
            "Host".to_owned()
        };
        let host = PersonId(1);
        let host_seat = SeatId(1);

        let mut people = BTreeMap::new();
        people.insert(host, PersonState::default());

        let seats = vec![Seat {
            id: host_seat,
            owner: host,
            name,
            kind: SeatKind::Human,
            mode: WriteMode::Tagged,
            permissions: AgentPermissions::default(),
            cursor: 0,
        }];

        let mut runtime = BTreeMap::new();
        runtime.insert(
            host_seat,
            SeatRuntime {
                activity: Activity::Idle,
                ..SeatRuntime::default()
            },
        );

        let room = Room {
            host,
            people,
            seats,
            runtime,
            messages: Vec::new(),
            total_message_bytes: 0,
            gates: GateState::default(),
            handoffs: HandoffStore::default(),
            next_person_id: 2,
            next_seat_id: 2,
            next_seq: 1,
            last_human_seq: 0,
            quiet_since_ms: None,
            agent_chain: 0,
            plan: None,
            next_plan_version: 1,
            next_task_id: 1,
            required_approvers: BTreeSet::new(),
            approvals: BTreeSet::new(),
            project: None,
        };
        (room, host)
    }

    /// Adds a new human participant and their human seat to the room.
    pub fn add_person(&mut self, name: &str) -> Result<PersonId, RoomError> {
        if self.people.len() >= MAX_PEOPLE {
            return Err(RoomError::Full);
        }
        if !valid_name(name) {
            return Err(RoomError::BadName);
        }
        if self.name_taken(name, None) {
            return Err(RoomError::NameTaken);
        }

        let person = PersonId(self.next_person_id);
        self.next_person_id = self.next_person_id.saturating_add(1);
        let seat_id = SeatId(self.next_seat_id);
        self.next_seat_id = self.next_seat_id.saturating_add(1);

        self.people.insert(person, PersonState::default());
        self.seats.push(Seat {
            id: seat_id,
            owner: person,
            name: name.to_owned(),
            kind: SeatKind::Human,
            mode: WriteMode::Tagged,
            permissions: AgentPermissions::default(),
            cursor: 0,
        });
        self.runtime.insert(
            seat_id,
            SeatRuntime {
                activity: Activity::Idle,
                ..SeatRuntime::default()
            },
        );

        Ok(person)
    }

    /// Returns the room host's identifier.
    pub fn host(&self) -> PersonId {
        self.host
    }

    /// Removes an agent seat owned by `by`.
    ///
    /// Past messages and names remain (and count as external because the sender seat is gone).
    /// Unfinished tasks written by this agent become [`TaskState::Blocked`].
    pub fn remove_agent(&mut self, by: PersonId, seat: SeatId) -> Result<(), RoomError> {
        let Some(target) = self.seats.iter().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if target.owner != by {
            return Err(RoomError::NotOwner);
        }
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return Err(RoomError::NotAnAgent);
        }
        self.remove_seat_internal(seat);
        Ok(())
    }

    /// Removes `person` and all of their agent seats from the room.
    ///
    /// Allowed when `by` is the host removing another participant, or `by == person` leaving on
    /// their own. The host can never be removed ([`RoomError::NotOwner`]).
    pub fn remove_person(&mut self, by: PersonId, person: PersonId) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) || !self.people.contains_key(&person) {
            return Err(RoomError::NoSuchSeat);
        }
        if person == self.host || (by != self.host && by != person) {
            return Err(RoomError::NotOwner);
        }

        let owned_seats: Vec<SeatId> = self
            .seats
            .iter()
            .filter(|s| s.owner == person)
            .map(|s| s.id)
            .collect();

        self.people.remove(&person);
        self.required_approvers.remove(&person);
        self.approvals.remove(&person);

        for seat_id in owned_seats {
            self.remove_seat_internal(seat_id);
        }

        Ok(())
    }

    /// Returns the human seat belonging to `person`, if `person` is in the room.
    pub fn human_seat(&self, person: PersonId) -> Option<SeatId> {
        self.seats
            .iter()
            .find(|s| s.owner == person && s.kind == SeatKind::Human)
            .map(|s| s.id)
    }

    /// Returns a seat by its identifier.
    pub fn seat(&self, id: SeatId) -> Option<&Seat> {
        self.seats.iter().find(|s| s.id == id)
    }

    /// Returns all seats currently in the room.
    pub fn seats(&self) -> &[Seat] {
        &self.seats
    }

    /// Adds a new AI agent seat owned by `owner`. New agents start in [`Activity::Absent`].
    pub fn add_agent(
        &mut self,
        owner: PersonId,
        kind: AgentKind,
        name: &str,
    ) -> Result<SeatId, RoomError> {
        if !self.people.contains_key(&owner) {
            return Err(RoomError::NoSuchSeat);
        }
        let agent_count = self
            .seats
            .iter()
            .filter(|s| matches!(s.kind, SeatKind::Agent(_)))
            .count();
        if agent_count >= MAX_AGENTS {
            return Err(RoomError::Full);
        }
        if !valid_name(name) {
            return Err(RoomError::BadName);
        }
        if self.name_taken(name, None) {
            return Err(RoomError::NameTaken);
        }

        let seat_id = SeatId(self.next_seat_id);
        self.next_seat_id = self.next_seat_id.saturating_add(1);

        self.seats.push(Seat {
            id: seat_id,
            owner,
            name: name.to_owned(),
            kind: SeatKind::Agent(kind),
            mode: WriteMode::Tagged,
            permissions: AgentPermissions::default(),
            // Older messages were not written to this agent; `recent` still shows them.
            cursor: self.next_seq.saturating_sub(1),
        });
        self.runtime.insert(seat_id, SeatRuntime::default());

        Ok(seat_id)
    }

    /// Renames a seat owned by `by`. Past messages retain the sender name they were posted with.
    pub fn rename(&mut self, by: PersonId, seat: SeatId, name: &str) -> Result<(), RoomError> {
        let Some(existing) = self.seats.iter().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if existing.owner != by {
            return Err(RoomError::NotOwner);
        }
        if !valid_name(name) {
            return Err(RoomError::BadName);
        }
        if self.name_taken(name, Some(seat)) {
            return Err(RoomError::NameTaken);
        }
        if let Some(target) = self.seats.iter_mut().find(|s| s.id == seat) {
            target.name = name.to_owned();
        }
        self.adopt_tags(seat);
        Ok(())
    }

    /// Changes the wake/write mode of an agent seat owned by `by`.
    pub fn set_mode(
        &mut self,
        by: PersonId,
        seat: SeatId,
        mode: WriteMode,
    ) -> Result<(), RoomError> {
        let Some(target) = self.seats.iter_mut().find(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        if target.owner != by {
            return Err(RoomError::NotOwner);
        }
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return Err(RoomError::NotAnAgent);
        }
        target.mode = mode;
        Ok(())
    }

    /// Updates the live activity status of `seat`.
    pub fn set_activity(&mut self, seat: SeatId, activity: Activity) -> Result<(), RoomError> {
        let Some(rt) = self.runtime.get_mut(&seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        rt.activity = activity;
        if activity == Activity::Absent {
            self.session_lost(seat);
        }
        Ok(())
    }

    /// Confirms the opening permissions screen for `by`, allowing their agents to wake.
    pub fn confirm_permissions(&mut self, by: PersonId) -> Result<(), RoomError> {
        let Some(person) = self.people.get_mut(&by) else {
            return Err(RoomError::NoSuchSeat);
        };
        person.permissions_confirmed = true;
        Ok(())
    }

    /// Posts a message from `from` at timestamp `now_ms`, returning its sequence number.
    pub fn post(&mut self, from: SeatId, text: &str, now_ms: u64) -> Result<u64, RoomError> {
        // A message written while serving an external request carries that request on.
        let asked_by = self.external_turn(from).map(|t| t.asked_by.clone());
        self.post_as(from, text, now_ms, asked_by)
    }

    /// Posts a message that carries on the request of `asked_by`, when given.
    pub(crate) fn post_as(
        &mut self,
        from: SeatId,
        text: &str,
        now_ms: u64,
        asked_by: Option<String>,
    ) -> Result<u64, RoomError> {
        let Some(sender) = self.seats.iter().find(|s| s.id == from) else {
            return Err(RoomError::NoSuchSeat);
        };
        let sender_kind = sender.kind;
        let sender_name = sender.name.clone();

        if text.len() > MAX_MESSAGE_BYTES {
            return Err(RoomError::TooLong);
        }
        if text.trim().is_empty() {
            return Err(RoomError::Empty);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let tags = parse_tags(text);
        let tag_all = tags.iter().any(|t| matches!(t, Tag::All));
        let tagged: Vec<SeatId> = self
            .seats
            .iter()
            .filter(|s| s.id != from && matches!(s.kind, SeatKind::Agent(_)))
            .filter(|s| tag_all || tags_name(&tags, &s.name))
            .map(|s| s.id)
            .collect();
        for seat in &tagged {
            if let Some(rt) = self.runtime.get_mut(seat) {
                rt.pending_tag = Some(seq);
            }
        }

        self.total_message_bytes = self.total_message_bytes.saturating_add(text.len());
        self.messages.push(Message {
            seq,
            from,
            from_name: sender_name,
            text: text.to_owned(),
            at_ms: now_ms,
            external: asked_by.is_some(),
            asked_by,
            tagged,
            withdrawn: false,
        });
        self.prune_messages();

        match sender_kind {
            SeatKind::Human => {
                self.agent_chain = 0;
                self.last_human_seq = seq;
                self.quiet_since_ms = Some(now_ms);
            }
            SeatKind::Agent(_) => {
                self.agent_chain = self.agent_chain.saturating_add(1);
            }
        }

        Ok(seq)
    }

    /// Reads the next page of unread messages for agent `seat` up to its latest granted wake.
    ///
    /// Returns an empty page when no wake ceiling is ahead of the seat's cursor.
    pub fn read(&mut self, seat: SeatId) -> Result<ReadPage, RoomError> {
        let Some(idx) = self.seats.iter().position(|s| s.id == seat) else {
            return Err(RoomError::NoSuchSeat);
        };
        let Some(target) = self.seats.get(idx) else {
            return Err(RoomError::NoSuchSeat);
        };
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return Err(RoomError::NotAnAgent);
        }

        let cursor = target.cursor;
        let granted_upto = self.runtime.get(&seat).map_or(0, |rt| rt.granted_upto);
        if cursor >= granted_upto {
            return Ok(ReadPage {
                messages: Vec::new(),
                more: false,
            });
        }

        let mut page: Vec<Message> = Vec::new();
        let mut total_bytes = 0usize;
        let mut more = false;
        let mut new_cursor = granted_upto;

        let unread = self.between(cursor, granted_upto);
        for msg in unread.iter().filter(|m| !m.withdrawn) {
            let next_bytes = total_bytes.saturating_add(msg.text.len());
            if !page.is_empty() && (page.len() >= MAX_READ_MESSAGES || next_bytes > MAX_READ_BYTES)
            {
                more = true;
                new_cursor = page.last().map_or(cursor, |m| m.seq);
                break;
            }
            total_bytes = next_bytes;
            page.push(msg.clone());
        }

        // Reading somebody else's request outside its wake still counts as serving it.
        if self.external_turn(seat).is_none() && self.unread_external_wake(target) {
            self.start_turn(seat, granted_upto, true);
        }
        let Some(target) = self.seats.get(idx) else {
            return Err(RoomError::NoSuchSeat);
        };
        let mut askers = None;
        for m in page.iter().filter(|m| self.asks(m, target)) {
            askers = join_askers(askers.as_deref(), Some(&self.asker_of(m, target)));
        }
        if let Some(rt) = self.runtime.get_mut(&seat) {
            rt.read_askers = if more {
                join_askers(rt.read_askers.as_deref(), askers.as_deref())
            } else {
                None
            };
        }
        self.note_new_requests(seat, &page);
        if let Some(target_mut) = self.seats.get_mut(idx) {
            target_mut.cursor = new_cursor;
        }

        Ok(ReadPage {
            messages: page,
            more,
        })
    }

    /// Last message of a wake `seat` was given and has not read to the end.
    pub fn unread_wake(&self, seat: SeatId) -> Option<u64> {
        let cursor = self.seat(seat)?.cursor;
        let upto = self.runtime.get(&seat)?.granted_upto;
        let waiting = self.between(cursor, upto).iter().any(|m| !m.withdrawn);
        waiting.then_some(upto)
    }

    /// When the free agents may be woken for what people wrote, if they are waiting for quiet.
    pub fn quiet_at(&self) -> Option<u64> {
        let waiting = self.seats.iter().any(|s| {
            let granted = self.runtime.get(&s.id).map_or(0, |rt| rt.granted_upto);
            matches!(s.kind, SeatKind::Agent(_))
                && s.mode == WriteMode::Free
                && self.last_human_seq > s.cursor.max(granted)
        });
        let since = self.quiet_since_ms.filter(|_| waiting)?;
        Some(since.saturating_add(QUIET_MS))
    }

    /// Whether `person` has answered the opening permissions screen.
    pub fn permissions_confirmed(&self, person: PersonId) -> bool {
        self.people
            .get(&person)
            .is_some_and(|p| p.permissions_confirmed)
    }

    /// Returns up to `count` most recent messages without moving any cursor.
    pub fn recent(&self, count: usize) -> &[Message] {
        let start = self.messages.len().saturating_sub(count);
        self.messages.get(start..).unwrap_or(&[])
    }

    /// Computes all agent wakes due at `now_ms`. Each emitted wake is consumed and not repeated.
    ///
    /// A wake also starts the agent's turn, so the external gate is armed before the agent reads
    /// anything. The host ends it with [`Room::end_turn`] when the agent is idle again.
    pub fn poll_wakes(&mut self, now_ms: u64) -> Vec<Wake> {
        if let Some(since) = self.quiet_since_ms
            && now_ms < since
        {
            self.quiet_since_ms = Some(now_ms);
        }

        if self.paused_for_humans() {
            return Vec::new();
        }

        let quiet_ready = self
            .quiet_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= QUIET_MS);
        let last_seq = self.messages.last().map_or(0, |m| m.seq);

        let mut wakes = Vec::new();
        for seat in &self.seats {
            if !matches!(seat.kind, SeatKind::Agent(_)) {
                continue;
            }
            let confirmed = self
                .people
                .get(&seat.owner)
                .is_some_and(|p| p.permissions_confirmed);
            if !confirmed {
                continue;
            }
            let Some(rt) = self.runtime.get(&seat.id) else {
                continue;
            };
            if rt.activity != Activity::Idle {
                continue;
            }

            let delivered = seat.cursor.max(rt.granted_upto);
            let tag_ready = rt.pending_tag.is_some_and(|seq| seq > delivered);
            let free_ready =
                seat.mode == WriteMode::Free && quiet_ready && self.last_human_seq > delivered;

            if !tag_ready && !free_ready {
                continue;
            }

            let upto = match (seat.mode, rt.pending_tag) {
                (WriteMode::Free, _) => last_seq,
                (WriteMode::Tagged, Some(tag_seq)) => tag_seq,
                (WriteMode::Tagged, None) => continue,
            };
            if upto <= delivered {
                continue;
            }

            if let Some(rt_mut) = self.runtime.get_mut(&seat.id) {
                rt_mut.pending_tag = None;
                rt_mut.granted_upto = rt_mut.granted_upto.max(upto);
            }
            let external = self.unread_external_wake(seat);

            wakes.push(Wake {
                seat: seat.id,
                upto,
                external,
            });
        }

        for wake in &wakes {
            self.mark_free_wake(wake.seat);
            self.start_turn(wake.seat, wake.upto, wake.external);
        }
        wakes
    }

    /// Returns `true` when agents hit the consecutive-message chain limit and await human resume.
    pub fn paused_for_humans(&self) -> bool {
        self.agent_chain >= MAX_AGENT_CHAIN
    }

    /// Resets the agent chain counter so paused agents can wake again.
    pub fn resume_agents(&mut self, by: PersonId) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        self.agent_chain = 0;
        Ok(())
    }

    fn name_taken(&self, name: &str, ignore: Option<SeatId>) -> bool {
        let folded = fold_name(name);
        self.seats
            .iter()
            .any(|s| Some(s.id) != ignore && fold_name(&s.name) == folded)
    }

    pub(crate) fn seat_owner(&self, id: SeatId) -> Option<PersonId> {
        self.seats.iter().find(|s| s.id == id).map(|s| s.owner)
    }

    /// Messages after `after`, up to and including `upto`.
    pub(crate) fn between(&self, after: u64, upto: u64) -> &[Message] {
        let start = self.messages.partition_point(|m| m.seq <= after);
        let end = self.messages.partition_point(|m| m.seq <= upto);
        self.messages.get(start..end).unwrap_or(&[])
    }

    /// Whether `m` comes from another person, their agent, or a relayed external request.
    pub(crate) fn foreign(&self, m: &Message, seat: &Seat) -> bool {
        m.from != seat.id && (m.external || self.seat_owner(m.from) != Some(seat.owner))
    }

    /// Whether `m` asks `seat` for something on behalf of somebody else. A free agent acts on any
    /// message, a tagged one only on messages that tag it.
    pub(crate) fn asks(&self, m: &Message, seat: &Seat) -> bool {
        !m.withdrawn
            && (seat.mode == WriteMode::Free || m.tagged.contains(&seat.id))
            && self.foreign(m, seat)
    }

    /// Whether the wake `seat` has not read to the end holds an external request, read or not.
    pub(crate) fn unread_external_wake(&self, seat: &Seat) -> bool {
        let Some(rt) = self.runtime.get(&seat.id) else {
            return false;
        };
        rt.granted_upto > seat.cursor
            && (rt.read_askers.is_some()
                || self
                    .between(seat.cursor, rt.granted_upto)
                    .iter()
                    .any(|m| self.asks(m, seat)))
    }

    /// Marks unread messages of others that pass `meant` as meant for agent `seat`.
    fn mark_meant(&mut self, seat: SeatId, meant: impl Fn(&Message) -> bool) {
        let Some(cursor) = self.seat(seat).map(|s| s.cursor) else {
            return;
        };
        let start = self.messages.partition_point(|m| m.seq <= cursor);
        for m in self.messages.iter_mut().skip(start) {
            if m.from != seat && !m.tagged.contains(&seat) && meant(m) {
                m.tagged.push(seat);
            }
        }
    }

    /// A free agent is woken for everything it has not read, and that stays meant for it, also when its mode changes later.
    fn mark_free_wake(&mut self, seat: SeatId) {
        if self.seat(seat).is_some_and(|s| s.mode == WriteMode::Free) {
            self.mark_meant(seat, |_| true);
        }
    }

    /// Unread messages that already carried an agent's new name are meant for it.
    fn adopt_tags(&mut self, seat: SeatId) {
        let Ok(name) = self
            .agent_owner(seat)
            .map(|_| self.seat(seat).map_or(String::new(), |s| s.name.clone()))
        else {
            return;
        };
        self.mark_meant(seat, |m| tags_name(&parse_tags(&m.text), &name));
        self.refresh_pending(seat);
    }

    /// Takes back message `seq`, which was written for `seat`, unless it was already read.
    pub(crate) fn withdraw(&mut self, seat: SeatId, seq: u64) {
        if self.seat(seat).is_none_or(|s| seq <= s.cursor) {
            return;
        }
        let Ok(index) = self.messages.binary_search_by_key(&seq, |m| m.seq) else {
            return;
        };
        let Some(m) = self.messages.get_mut(index) else {
            return;
        };
        m.withdrawn = true;
        for seat in m.tagged.clone() {
            self.refresh_pending(seat);
        }
    }

    /// Finds the last message meant for `seat` that no wake has covered.
    pub(crate) fn refresh_pending(&mut self, seat: SeatId) {
        let Some(cursor) = self.seat(seat).map(|s| s.cursor) else {
            return;
        };
        let delivered = self
            .runtime
            .get(&seat)
            .map_or(cursor, |rt| rt.granted_upto.max(cursor));
        let pending = self
            .between(delivered, u64::MAX)
            .iter()
            .rev()
            .find(|m| !m.withdrawn && m.tagged.contains(&seat))
            .map(|m| m.seq);
        if let Some(rt) = self.runtime.get_mut(&seat) {
            rt.pending_tag = pending;
            if pending.is_none() && rt.granted_upto <= cursor {
                // Nothing of the wake is left to read.
                rt.read_askers = None;
            }
        }
    }

    fn prune_messages(&mut self) {
        let len = self.messages.len();
        if len <= MAX_LOG_MESSAGES && self.total_message_bytes <= MAX_LOG_BYTES {
            return;
        }
        let mut drop_count = 0usize;
        let mut bytes = self.total_message_bytes;
        while len.saturating_sub(drop_count) > MAX_LOG_MESSAGES || bytes > MAX_LOG_BYTES {
            let Some(msg) = self.messages.get(drop_count) else {
                break;
            };
            bytes = bytes.saturating_sub(msg.text.len());
            drop_count += 1;
        }
        if drop_count > 0 {
            self.messages.drain(..drop_count);
            self.total_message_bytes = bytes;
        }
    }

    fn remove_seat_internal(&mut self, seat: SeatId) {
        // While the seat still exists, so that its unread jobs are taken back.
        self.cancel_handoffs_of(seat);
        self.seats.retain(|s| s.id != seat);
        self.runtime.remove(&seat);
        self.gates.forget_seat(seat);
        for m in &mut self.messages {
            m.tagged.retain(|s| *s != seat);
        }

        if let Some(plan) = self.plan.as_mut() {
            for task in &mut plan.tasks {
                if task.draft.writer == seat && task.state != TaskState::Done {
                    task.state = TaskState::Blocked;
                    task.note = "Yazan odadan ayrıldı".to_owned();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seat::{AgentKind, PersonId, RoomError, SeatId, WriteMode};

    struct Fixture {
        room: Room,
        sen: PersonId,
        ortak: PersonId,
        sen_seat: SeatId,
        ortak_seat: SeatId,
        bidik: SeatId,
        jole: SeatId,
        zilli: SeatId,
    }

    fn setup() -> Fixture {
        let (mut room, sen) = Room::new("Sen");
        let ortak = room.add_person("Ortak").unwrap();
        let sen_seat = room.human_seat(sen).unwrap();
        let ortak_seat = room.human_seat(ortak).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        let jole = room.add_agent(sen, AgentKind::Agy, "Jöle").unwrap();
        let zilli = room.add_agent(ortak, AgentKind::Codex, "Zilli").unwrap();
        for seat in [bidik, jole, zilli] {
            room.set_activity(seat, Activity::Idle).unwrap();
        }
        room.confirm_permissions(sen).unwrap();
        room.confirm_permissions(ortak).unwrap();
        Fixture {
            room,
            sen,
            ortak,
            sen_seat,
            ortak_seat,
            bidik,
            jole,
            zilli,
        }
    }

    fn wake_and_read(room: &mut Room, seat: SeatId, now_ms: u64) -> Vec<String> {
        let wakes = room.poll_wakes(now_ms);
        assert!(
            wakes.iter().any(|w| w.seat == seat),
            "expected wake for {seat:?}"
        );
        let page = room.read(seat).unwrap();
        assert!(!page.more);
        page.messages.into_iter().map(|m| m.text).collect()
    }

    #[test]
    fn tagged_agent_reads_from_last_tag_to_this_tag() {
        let mut f = setup();
        f.room.post(f.sen_seat, "bir", 100).unwrap();
        f.room.post(f.ortak_seat, "iki", 200).unwrap();
        f.room.post(f.sen_seat, "@Bıdık üç", 300).unwrap();
        assert_eq!(
            wake_and_read(&mut f.room, f.bidik, 300),
            vec!["bir", "iki", "@Bıdık üç"]
        );

        f.room.post(f.ortak_seat, "dört", 400).unwrap();
        f.room.post(f.sen_seat, "@bidik beş", 500).unwrap();
        f.room.post(f.ortak_seat, "altı", 600).unwrap();
        assert_eq!(
            wake_and_read(&mut f.room, f.bidik, 600),
            vec!["dört", "@bidik beş"]
        );
        // No pending wake -> empty read page; "altı" waits for the next tag.
        let empty = f.room.read(f.bidik).unwrap();
        assert!(empty.messages.is_empty());
        assert!(!empty.more);
    }

    #[test]
    fn free_agent_wakes_once_after_eight_quiet_seconds() {
        let mut f = setup();
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();

        f.room.post(f.sen_seat, "m1", 0).unwrap();
        f.room.post(f.ortak_seat, "m2", 1_000).unwrap();
        f.room.post(f.sen_seat, "m3", 2_000).unwrap();
        f.room.post(f.ortak_seat, "m4", 3_000).unwrap();

        assert!(f.room.poll_wakes(10_999).is_empty());
        let wakes = f.room.poll_wakes(11_000);
        assert_eq!(wakes.len(), 1);
        assert_eq!(
            wakes[0],
            Wake {
                seat: f.bidik,
                upto: 4,
                external: true,
            }
        );
        assert!(f.room.poll_wakes(60_000).is_empty());

        let page = f.room.read(f.bidik).unwrap();
        assert_eq!(page.messages.len(), 4);
        assert!(!page.more);
    }

    #[test]
    fn agents_wake_each_other_only_by_tag_and_stop_after_six() {
        let mut f = setup();
        f.room.set_mode(f.ortak, f.zilli, WriteMode::Free).unwrap();

        // Untagged agent message does not wake even a Free agent.
        f.room.post(f.bidik, "sessiz not", 100).unwrap();
        assert!(f.room.poll_wakes(20_000).is_empty());

        // Reset chain with a human message, then Bıdık and Zilli ping-pong 6 times.
        f.room.post(f.sen_seat, "@Bıdık başla", 21_000).unwrap();
        let w = f.room.poll_wakes(21_000);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].seat, f.bidik);
        f.room.read(f.bidik).unwrap();

        let mut t = 22_000;
        for turn in 1..=6 {
            let (from, expected_to, text) = if turn % 2 == 1 {
                (f.bidik, f.zilli, format!("@Zilli tur {turn}"))
            } else {
                (f.zilli, f.bidik, format!("@Bıdık tur {turn}"))
            };
            f.room.post(from, &text, t).unwrap();
            t += 1_000;
            if turn < 6 {
                assert!(!f.room.paused_for_humans());
                let wakes = f.room.poll_wakes(t);
                assert_eq!(wakes.len(), 1);
                assert_eq!(wakes[0].seat, expected_to);
                assert!(wakes[0].external);
                f.room.read(expected_to).unwrap();
            }
        }

        assert!(f.room.paused_for_humans());
        assert!(f.room.poll_wakes(t).is_empty());
        f.room.resume_agents(f.sen).unwrap();
        assert!(!f.room.paused_for_humans());
        let resumed = f.room.poll_wakes(t);
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].seat, f.bidik);
    }

    #[test]
    fn tag_waits_while_busy_or_absent_and_merges() {
        let mut f = setup();

        // Busy: two tags merge into one Wake with upto = second tag.
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        let s1 = f.room.post(f.sen_seat, "@Bıdık ilk", 100).unwrap();
        let s2 = f.room.post(f.ortak_seat, "@Bıdık ikinci", 200).unwrap();
        assert!(s2 > s1);
        assert!(f.room.poll_wakes(300).is_empty());

        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(400);
        assert_eq!(
            wakes,
            vec![Wake {
                seat: f.bidik,
                upto: s2,
                external: true,
            }]
        );
        let read1 = f.room.read(f.bidik).unwrap();
        assert_eq!(read1.messages.len(), 2);

        // Absent (e.g. account switch): tags and intervening messages are not lost.
        f.room.set_activity(f.bidik, Activity::Absent).unwrap();
        f.room.post(f.sen_seat, "aradaki not", 500).unwrap();
        let s4 = f.room.post(f.sen_seat, "@Bıdık gelince bak", 600).unwrap();
        assert!(f.room.poll_wakes(700).is_empty());

        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(800);
        assert_eq!(
            wakes,
            vec![Wake {
                seat: f.bidik,
                upto: s4,
                external: false,
            }]
        );
        let texts: Vec<_> = f
            .room
            .read(f.bidik)
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.text)
            .collect();
        assert_eq!(texts, vec!["aradaki not", "@Bıdık gelince bak"]);
    }

    #[test]
    fn no_wake_before_permissions_are_confirmed() {
        let (mut room, sen) = Room::new("Sen");
        let sen_seat = room.human_seat(sen).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        room.set_activity(bidik, Activity::Idle).unwrap();

        room.post(sen_seat, "@Bıdık merhaba", 100).unwrap();
        assert!(room.poll_wakes(100).is_empty());

        room.confirm_permissions(sen).unwrap();
        let wakes = room.poll_wakes(100);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, bidik);
    }

    #[test]
    fn pages_are_limited_by_count_and_size() {
        let mut f = setup();

        // 201 short messages, last one tags Bıdık.
        for i in 1..=200 {
            f.room.post(f.sen_seat, &format!("m{i}"), i).unwrap();
        }
        f.room.post(f.sen_seat, "@Bıdık son", 201).unwrap();
        assert_eq!(f.room.poll_wakes(201).len(), 1);

        assert_eq!(f.room.unread_wake(f.bidik), Some(201));
        let p1 = f.room.read(f.bidik).unwrap();
        assert_eq!(p1.messages.len(), 200);
        assert_eq!(f.room.unread_wake(f.bidik), Some(201));
        assert!(p1.more);
        let p2 = f.room.read(f.bidik).unwrap();
        assert_eq!(p2.messages.len(), 1);
        assert!(!p2.more);
        assert_eq!(f.room.unread_wake(f.bidik), None);
        let p3 = f.room.read(f.bidik).unwrap();
        assert!(p3.messages.is_empty());
        assert!(!p3.more);

        // Four of these five messages fill a page.
        let mut f2 = setup();
        let quarter = MAX_READ_BYTES / 4;
        let big = "a".repeat(quarter);
        for i in 1..=4 {
            f2.room.post(f2.sen_seat, &big, i).unwrap();
        }
        let tagged_big = format!("@Jöle {}", "b".repeat(quarter - 7));
        assert_eq!(tagged_big.len(), quarter);
        f2.room.post(f2.sen_seat, &tagged_big, 5).unwrap();
        assert_eq!(f2.room.poll_wakes(5).len(), 1);

        let b1 = f2.room.read(f2.jole).unwrap();
        let bytes1: usize = b1.messages.iter().map(|m| m.text.len()).sum();
        assert!(bytes1 <= MAX_READ_BYTES);
        assert_eq!(b1.messages.len(), 4);
        assert!(b1.more);

        let b2 = f2.room.read(f2.jole).unwrap();
        assert_eq!(b2.messages.len(), 1);
        assert!(!b2.more);
    }

    #[test]
    fn clock_going_back_restarts_the_quiet_timer() {
        let mut f = setup();
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();

        assert_eq!(f.room.quiet_at(), None);
        f.room.post(f.sen_seat, "selam", 50_000).unwrap();
        assert_eq!(f.room.quiet_at(), Some(58_000));
        assert!(f.room.poll_wakes(10_000).is_empty());
        assert_eq!(f.room.quiet_at(), Some(18_000));
        assert!(f.room.poll_wakes(17_999).is_empty());
        let wakes = f.room.poll_wakes(18_000);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.bidik);
        assert_eq!(f.room.quiet_at(), None);
    }

    #[test]
    fn limits() {
        let (mut room, p1) = Room::new("P1");
        let p2 = room.add_person("P2").unwrap();
        let _p3 = room.add_person("P3").unwrap();
        let _p4 = room.add_person("P4").unwrap();
        assert_eq!(room.add_person("P5"), Err(RoomError::Full));

        let mut agents = Vec::new();
        for i in 1..=8 {
            let a = room
                .add_agent(p1, AgentKind::Claude, &format!("Ajan{i}"))
                .unwrap();
            agents.push(a);
        }
        assert_eq!(
            room.add_agent(p1, AgentKind::Codex, "Ajan9"),
            Err(RoomError::Full)
        );

        let s1 = room.human_seat(p1).unwrap();
        assert_eq!(
            room.post(s1, &"x".repeat(16_385), 1),
            Err(RoomError::TooLong)
        );
        assert!(room.post(s1, &"x".repeat(16_384), 2).is_ok());
        assert_eq!(room.post(s1, "   \t\n ", 3), Err(RoomError::Empty));

        assert_eq!(
            room.rename(p1, agents[0], "ajan2"),
            Err(RoomError::NameTaken)
        );
        assert_eq!(
            room.rename(p2, agents[0], "YeniAd"),
            Err(RoomError::NotOwner)
        );
        assert_eq!(
            room.set_mode(p2, agents[0], WriteMode::Free),
            Err(RoomError::NotOwner)
        );
    }

    #[test]
    fn agent_self_tag_and_at_hepsi_do_not_wake_self() {
        let mut f = setup();
        f.room.post(f.bidik, "@Bıdık kendi notum", 100).unwrap();
        assert!(f.room.poll_wakes(100).is_empty());

        let seq = f.room.post(f.bidik, "@hepsi bakın", 200).unwrap();
        let wakes = f.room.poll_wakes(200);
        assert_eq!(
            wakes,
            vec![
                Wake {
                    seat: f.jole,
                    upto: seq,
                    external: false,
                },
                Wake {
                    seat: f.zilli,
                    upto: seq,
                    external: true,
                },
            ]
        );
    }

    #[test]
    fn tagging_a_human_produces_no_wake_and_human_cannot_read() {
        let mut f = setup();
        f.room.post(f.ortak_seat, "@Sen merhaba", 100).unwrap();
        assert!(f.room.poll_wakes(100).is_empty());
        assert_eq!(f.room.read(f.sen_seat), Err(RoomError::NotAnAgent));
    }

    #[test]
    fn cursor_order_survives_absent_recent_and_unwoken_reads() {
        let mut f = setup();
        f.room.post(f.sen_seat, "bir", 100).unwrap();
        f.room.post(f.sen_seat, "@Bıdık iki", 200).unwrap();
        assert_eq!(
            wake_and_read(&mut f.room, f.bidik, 200),
            vec!["bir", "@Bıdık iki"]
        );
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, 2);

        // recent() and read() without a new wake do not move any cursor.
        assert_eq!(f.room.recent(1).len(), 1);
        assert_eq!(f.room.recent(10).len(), 2);
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, 2);
        assert_eq!(f.room.seat(f.jole).unwrap().cursor, 0);
        assert!(f.room.read(f.bidik).unwrap().messages.is_empty());
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, 2);

        // Agent detaches (Absent), gets renamed, messages arrive, then new session attaches.
        f.room.set_activity(f.bidik, Activity::Absent).unwrap();
        f.room.post(f.bidik, "eski adla", 250).unwrap();
        f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
        f.room.post(f.ortak_seat, "üç", 300).unwrap();
        let s_tag = f.room.post(f.sen_seat, "@Kıvılcım dört", 400).unwrap();
        f.room.post(f.ortak_seat, "beş", 500).unwrap();

        // Historical message retains the sender name from when it was posted.
        assert_eq!(f.room.recent(4)[0].from_name, "Bıdık");

        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(600);
        assert_eq!(
            wakes,
            vec![Wake {
                seat: f.bidik,
                upto: s_tag,
                external: false,
            }]
        );
        let page = f.room.read(f.bidik).unwrap();
        let seqs: Vec<u64> = page.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, vec![3, 4, 5]);
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, s_tag);
    }

    #[test]
    fn multibyte_utf8_at_16kb_boundary() {
        let mut f = setup();
        // 2-byte UTF-8 char ('ü'): 8192 * 2 = 16_384 bytes (exact limit).
        let exact_2b = "ü".repeat(8_192);
        assert_eq!(exact_2b.len(), MAX_MESSAGE_BYTES);
        assert!(f.room.post(f.sen_seat, &exact_2b, 1).is_ok());

        let over_2b = format!("{exact_2b}a");
        assert_eq!(over_2b.len(), MAX_MESSAGE_BYTES + 1);
        assert_eq!(
            f.room.post(f.sen_seat, &over_2b, 2),
            Err(RoomError::TooLong)
        );

        // 4-byte UTF-8 emoji: 4096 * 4 = 16_384 bytes (exact limit).
        let exact_4b = "😀".repeat(4_096);
        assert_eq!(exact_4b.len(), MAX_MESSAGE_BYTES);
        assert!(f.room.post(f.sen_seat, &exact_4b, 3).is_ok());

        let over_4b = format!("{exact_4b}😀");
        assert_eq!(
            f.room.post(f.sen_seat, &over_4b, 4),
            Err(RoomError::TooLong)
        );
    }

    #[test]
    fn two_agents_tagged_at_once_wake_together_with_own_external_flags() {
        let mut f = setup();
        let seq = f
            .room
            .post(f.sen_seat, "@Bıdık ve @Zilli inceleyin", 100)
            .unwrap();
        let wakes = f.room.poll_wakes(100);
        assert_eq!(
            wakes,
            vec![
                Wake {
                    seat: f.bidik,
                    upto: seq,
                    external: false,
                },
                Wake {
                    seat: f.zilli,
                    upto: seq,
                    external: true,
                },
            ]
        );
        assert!(f.room.poll_wakes(100).is_empty());
    }

    #[test]
    fn external_flags_and_waiting_approval_and_invalid_host_name() {
        // Invalid host name never panics.
        let (room, host) = Room::new("hepsi");
        assert_eq!(
            room.seat(room.human_seat(host).unwrap()).unwrap().name,
            "Host"
        );

        let mut f = setup();
        // Tagged mode: unrelated message from Ortak does not make Sen's tag external.
        f.room.post(f.ortak_seat, "merhaba", 100).unwrap();
        f.room.post(f.sen_seat, "@Bıdık özetle", 200).unwrap();
        let w = f.room.poll_wakes(200);
        assert_eq!(w.len(), 1);
        assert!(!w[0].external);
        f.room.read(f.bidik).unwrap();

        // WaitingApproval queues and merges tags, propagating external if any trigger was external.
        f.room
            .set_activity(f.bidik, Activity::WaitingApproval)
            .unwrap();
        f.room.post(f.ortak_seat, "@Bıdık kontrol et", 300).unwrap();
        let s2 = f
            .room
            .post(f.sen_seat, "@Bıdık bir de şuna bak", 400)
            .unwrap();
        assert!(f.room.poll_wakes(400).is_empty());

        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        let w = f.room.poll_wakes(500);
        assert_eq!(
            w,
            vec![Wake {
                seat: f.bidik,
                upto: s2,
                external: true,
            }]
        );
        f.room.read(f.bidik).unwrap();

        // Free mode: only own messages -> external == false; other person's -> external == true.
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
        f.room.post(f.sen_seat, "kendi notum", 1_000).unwrap();
        let w = f.room.poll_wakes(9_000);
        assert_eq!(w.len(), 1);
        assert!(!w[0].external);
        f.room.read(f.bidik).unwrap();

        f.room.post(f.ortak_seat, "ortağın notu", 10_000).unwrap();
        let w = f.room.poll_wakes(18_000);
        assert_eq!(w.len(), 1);
        assert!(w[0].external);
    }

    #[test]
    fn unread_external_tag_stays_external_when_turn_ends_without_reading() {
        let mut f = setup();
        // Ortak tags Bıdık -> wake is external, but Bıdık finishes turn without calling read().
        let s1 = f
            .room
            .post(f.ortak_seat, "@Bıdık şunu değiştir", 100)
            .unwrap();
        let w1 = f.room.poll_wakes(100);
        assert_eq!(
            w1,
            vec![Wake {
                seat: f.bidik,
                upto: s1,
                external: true,
            }]
        );

        // Next turn: owner tags Bıdık. Because s1 was never read, Bıdık will read s1 now -> must be external!
        let s2 = f.room.post(f.sen_seat, "@Bıdık devam et", 200).unwrap();
        let w2 = f.room.poll_wakes(200);
        assert_eq!(
            w2,
            vec![Wake {
                seat: f.bidik,
                upto: s2,
                external: true,
            }]
        );

        // Now Bıdık actually reads everything (s1 and s2).
        let page = f.room.read(f.bidik).unwrap();
        assert_eq!(page.messages.len(), 2);
        assert!(!page.more);

        // Owner's next tag after full read is no longer external.
        let s3 = f.room.post(f.sen_seat, "@Bıdık şimdi temiz", 300).unwrap();
        let w3 = f.room.poll_wakes(300);
        assert_eq!(
            w3,
            vec![Wake {
                seat: f.bidik,
                upto: s3,
                external: false,
            }]
        );
    }

    #[test]
    fn unread_external_tag_stays_external_when_read_leaves_more_true() {
        let mut f = setup();
        for i in 1..=200 {
            f.room.post(f.sen_seat, &format!("msg {i}"), i).unwrap();
        }
        // External tag lands on page 2 (seq 201).
        let s_ext = f.room.post(f.ortak_seat, "@Bıdık 201. mesaj", 201).unwrap();
        let w1 = f.room.poll_wakes(201);
        assert_eq!(w1.len(), 1);
        assert!(w1[0].external);

        // Agent reads only page 1 (200 messages, more == true) and stops before seq 201.
        let p1 = f.room.read(f.bidik).unwrap();
        assert_eq!(p1.messages.len(), 200);
        assert!(p1.more);
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, 200);

        // Owner tags at seq 202: seq 201 is still unread -> wake MUST still be external.
        let s_own = f.room.post(f.sen_seat, "@Bıdık devam", 202).unwrap();
        let w2 = f.room.poll_wakes(202);
        assert_eq!(
            w2,
            vec![Wake {
                seat: f.bidik,
                upto: s_own,
                external: true,
            }]
        );

        // Agent now finishes reading page 2 (seqs 201 and 202).
        let p2 = f.room.read(f.bidik).unwrap();
        assert!(!p2.more);
        assert_eq!(
            p2.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![s_ext, s_own]
        );
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, s_own);

        // Next owner tag after full read is external == false.
        let s_next = f.room.post(f.sen_seat, "@Bıdık bitti", 203).unwrap();
        let w3 = f.room.poll_wakes(203);
        assert_eq!(
            w3,
            vec![Wake {
                seat: f.bidik,
                upto: s_next,
                external: false,
            }]
        );
    }

    #[test]
    fn log_prunes_oldest_messages_past_20000_keeping_seqs_cursors_and_wakes() {
        let mut f = setup();
        for i in 1..=20_004u64 {
            f.room.post(f.sen_seat, "k", i).unwrap();
        }
        let s_last = f.room.post(f.sen_seat, "@Bıdık son", 20_005).unwrap();
        assert_eq!(s_last, 20_005);

        let all = f.room.recent(usize::MAX);
        assert_eq!(all.len(), 20_000);
        assert_eq!(all.first().unwrap().seq, 6);
        assert_eq!(all.last().unwrap().seq, 20_005);

        let wakes = f.room.poll_wakes(20_005);
        assert_eq!(
            wakes,
            vec![Wake {
                seat: f.bidik,
                upto: 20_005,
                external: false,
            }]
        );
        let first_page = f.room.read(f.bidik).unwrap();
        assert_eq!(first_page.messages.first().unwrap().seq, 6);
        assert_eq!(first_page.messages.len(), 200);
        assert!(first_page.more);
        assert_eq!(f.room.seat(f.bidik).unwrap().cursor, 205);

        // Another post increments seq monotonically and prunes seq 6.
        let s_next = f.room.post(f.sen_seat, "@Jöle yeni", 20_006).unwrap();
        assert_eq!(s_next, 20_006);
        assert_eq!(f.room.recent(usize::MAX).len(), 20_000);
        assert_eq!(f.room.recent(usize::MAX).first().unwrap().seq, 7);
        assert_eq!(f.room.poll_wakes(20_006)[0].seat, f.jole);
    }

    #[test]
    fn log_prunes_oldest_messages_past_8mib_keeping_seqs_and_wakes() {
        let mut f = setup();
        let chunk = "a".repeat(16_384);
        for i in 1..=519u64 {
            f.room.post(f.sen_seat, &chunk, i).unwrap();
        }
        let prefix = "@Bıdık ";
        let tagged = format!("{prefix}{}", "b".repeat(16_384 - prefix.len()));
        assert_eq!(tagged.len(), 16_384);
        let s_last = f.room.post(f.sen_seat, &tagged, 520).unwrap();
        assert_eq!(s_last, 520);

        let all = f.room.recent(usize::MAX);
        let total_bytes: usize = all.iter().map(|m| m.text.len()).sum();
        assert!(total_bytes <= 8 * 1024 * 1024);
        assert_eq!(all.len(), 512);
        assert_eq!(all.first().unwrap().seq, 9);
        assert_eq!(all.last().unwrap().seq, 520);

        let wakes = f.room.poll_wakes(520);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].upto, 520);
        let page = f.room.read(f.bidik).unwrap();
        assert_eq!(page.messages.first().unwrap().seq, 9);
        assert!(page.more);
    }

    #[test]
    fn host_and_remove_agent_permissions_and_effects() {
        use crate::plan::{FolderState, ProjectCard, TaskDraft, TaskState};

        let mut f = setup();
        assert_eq!(f.room.host(), f.sen);

        // Authorization and seat kind checks.
        assert_eq!(
            f.room.remove_agent(f.ortak, f.bidik),
            Err(RoomError::NotOwner)
        );
        assert_eq!(
            f.room.remove_agent(f.sen, f.sen_seat),
            Err(RoomError::NotAnAgent)
        );
        assert_eq!(
            f.room.remove_agent(f.sen, SeatId(999)),
            Err(RoomError::NoSuchSeat)
        );

        // Set up an approved plan with two tasks written by Jöle: one Done, one Working.
        let v = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan",
                vec![
                    TaskDraft {
                        title: "Done task".to_owned(),
                        writer: f.jole,
                        reviewer: None,
                        area: "src/done".to_owned(),
                    },
                    TaskDraft {
                        title: "Active task".to_owned(),
                        writer: f.jole,
                        reviewer: None,
                        area: "src/active".to_owned(),
                    },
                ],
            )
            .unwrap();
        f.room.approve_plan(f.sen, v).unwrap();
        f.room.approve_plan(f.ortak, v).unwrap();
        f.room
            .set_project(
                f.sen,
                ProjectCard {
                    repo: "https://example.com/repo".to_owned(),
                    main_branch: "main".to_owned(),
                    main_protected: Some(true),
                },
            )
            .unwrap();
        f.room.set_folder(f.sen, FolderState::Ready).unwrap();
        f.room
            .update_task(f.jole, 1, TaskState::Done, "tamam")
            .unwrap();
        f.room
            .update_task(f.jole, 2, TaskState::Working, "sürüyor")
            .unwrap();

        // Jöle (same owner as Bıdık) tags Bıdık while Bıdık is Busy, then Jöle is removed.
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        let s_jole = f.room.post(f.jole, "@Bıdık kontrol et", 100).unwrap();
        assert_eq!(f.room.remove_agent(f.sen, f.jole), Ok(()));
        assert!(f.room.seat(f.jole).is_none());

        // Past message and sender name remain; missing sender seat makes it external.
        let last_msg = f.room.recent(1)[0].clone();
        assert_eq!(last_msg.seq, s_jole);
        assert_eq!(last_msg.from_name, "Jöle");

        f.room.set_activity(f.bidik, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(200);
        assert_eq!(
            wakes,
            vec![Wake {
                seat: f.bidik,
                upto: s_jole,
                external: true,
            }]
        );

        // Finished task remains Done; unfinished task becomes Blocked with Turkish note.
        let plan = f.room.plan().unwrap();
        assert_eq!(plan.tasks[0].state, TaskState::Done);
        assert_eq!(plan.tasks[0].note, "tamam");
        assert_eq!(plan.tasks[1].state, TaskState::Blocked);
        assert_eq!(plan.tasks[1].note, "Yazan odadan ayrıldı");

        // Same nickname can be reused, but SeatId is never reused.
        let new_jole = f.room.add_agent(f.sen, AgentKind::Agy, "Jöle").unwrap();
        assert!(new_jole.0 > f.jole.0);
    }

    #[test]
    fn remove_person_auth_cascades_approvals_tasks_and_capacity() {
        use crate::plan::{TaskDraft, TaskState};

        let mut f = setup();
        let p3 = f.room.add_person("Ucuncu").unwrap();

        // Host cannot be removed (neither by host nor by another person).
        assert_eq!(f.room.remove_person(f.sen, f.sen), Err(RoomError::NotOwner));
        assert_eq!(
            f.room.remove_person(f.ortak, f.sen),
            Err(RoomError::NotOwner)
        );
        // Non-host cannot remove another person.
        assert_eq!(f.room.remove_person(f.ortak, p3), Err(RoomError::NotOwner));
        // Unknown person or caller.
        assert_eq!(
            f.room.remove_person(f.sen, PersonId(99)),
            Err(RoomError::NoSuchSeat)
        );
        assert_eq!(
            f.room.remove_person(PersonId(99), p3),
            Err(RoomError::NoSuchSeat)
        );

        // Plan requires Sen, Ortak, and Ucuncu; Sen approves.
        let v = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan",
                vec![
                    TaskDraft {
                        title: "Host task".to_owned(),
                        writer: f.bidik,
                        reviewer: None,
                        area: "src/a".to_owned(),
                    },
                    TaskDraft {
                        title: "Partner task".to_owned(),
                        writer: f.zilli,
                        reviewer: None,
                        area: "src/b".to_owned(),
                    },
                ],
            )
            .unwrap();
        assert_eq!(f.room.approve_plan(f.sen, v), Ok(false));
        assert!(!f.room.plan_approved());

        // Ucuncu removes themselves; plan still awaits Ortak.
        assert_eq!(f.room.remove_person(p3, p3), Ok(()));
        assert!(f.room.human_seat(p3).is_none());
        assert!(!f.room.plan_approved());

        // Ortak posts a message, then host removes Ortak -> Zilli also removed.
        f.room.set_mode(f.sen, f.bidik, WriteMode::Free).unwrap();
        f.room.post(f.ortak_seat, "gidiyorum", 1_000).unwrap();
        assert_eq!(f.room.remove_person(f.sen, f.ortak), Ok(()));
        assert!(f.room.human_seat(f.ortak).is_none());
        assert!(f.room.seat(f.zilli).is_none());

        // Pending approval from Ortak dropped -> Sen's approval is now sufficient!
        assert!(f.room.plan_approved());

        // Zilli's unfinished task is Blocked with the required note; Bıdık's is untouched.
        let plan = f.room.plan().unwrap();
        assert_eq!(plan.tasks[0].state, TaskState::Waiting);
        assert_eq!(plan.tasks[1].state, TaskState::Blocked);
        assert_eq!(plan.tasks[1].note, "Yazan odadan ayrıldı");

        // Ortak's message remains and is treated as external for Free mode agent.
        assert_eq!(f.room.recent(1)[0].from_name, "Ortak");
        let wakes = f.room.poll_wakes(9_000);
        assert_eq!(wakes.len(), 1);
        assert!(wakes[0].external);

        // Same names can be taken again, but PersonId and SeatId are never reused.
        let new_ortak = f.room.add_person("Ortak").unwrap();
        assert!(new_ortak.0 > p3.0);
        let new_ortak_seat = f.room.human_seat(new_ortak).unwrap();
        assert!(new_ortak_seat.0 > f.ortak_seat.0);
        let new_zilli = f
            .room
            .add_agent(new_ortak, AgentKind::Codex, "Zilli")
            .unwrap();
        assert!(new_zilli.0 > f.zilli.0);

        // Removing frees person and agent capacity slots.
        let p4 = f.room.add_person("Dort").unwrap();
        let p5 = f.room.add_person("Bes").unwrap();
        assert_eq!(f.room.add_person("Alti"), Err(RoomError::Full));
        f.room.remove_person(f.sen, p4).unwrap();
        assert!(f.room.add_person("Alti").is_ok());
        f.room.remove_person(f.sen, p5).unwrap();
    }
}
