//! Room state machine: participants, messages, read cursors, and wake scheduling.

use std::collections::{BTreeMap, BTreeSet};

use crate::plan::{FolderState, Plan, ProjectCard};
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
/// Maximum number of messages returned by a single [`Room::read`] call.
pub const MAX_READ_MESSAGES: usize = 200;
/// Maximum total message text bytes returned by a single [`Room::read`] call (64 KiB).
pub const MAX_READ_BYTES: usize = 64 * 1024;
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
    pub(crate) pending_tag: Option<u64>,
    pub(crate) pending_tag_external: bool,
    pub(crate) granted_upto: u64,
}

/// Pure state machine governing a shared Miny room.
#[derive(Clone, Debug)]
pub struct Room {
    pub(crate) people: BTreeMap<PersonId, PersonState>,
    pub(crate) seats: Vec<Seat>,
    pub(crate) runtime: BTreeMap<SeatId, SeatRuntime>,
    pub(crate) messages: Vec<Message>,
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
                pending_tag: None,
                pending_tag_external: false,
                granted_upto: 0,
            },
        );

        let room = Room {
            people,
            seats,
            runtime,
            messages: Vec::new(),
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
                pending_tag: None,
                pending_tag_external: false,
                granted_upto: 0,
            },
        );

        Ok(person)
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
            cursor: 0,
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
        let Some(sender) = self.seats.iter().find(|s| s.id == from) else {
            return Err(RoomError::NoSuchSeat);
        };
        let sender_owner = sender.owner;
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

        // Turn-scoped external propagation is added in Task 7; messages start non-external here.
        let msg_external = false;

        self.messages.push(Message {
            seq,
            from,
            from_name: sender_name,
            text: text.to_owned(),
            at_ms: now_ms,
            external: msg_external,
        });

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

        let tags = parse_tags(text);
        if !tags.is_empty() {
            let tag_all = tags.iter().any(|t| matches!(t, Tag::All));
            for target in &self.seats {
                if target.id == from || !matches!(target.kind, SeatKind::Agent(_)) {
                    continue;
                }
                let matched = tag_all || {
                    let folded = fold_name(&target.name);
                    tags.iter()
                        .any(|t| matches!(t, Tag::Name(name) if *name == folded))
                };
                if matched && let Some(rt) = self.runtime.get_mut(&target.id) {
                    rt.pending_tag = Some(seq);
                    if sender_owner != target.owner || msg_external {
                        rt.pending_tag_external = true;
                    }
                }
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

        let mut page = Vec::new();
        let mut total_bytes = 0usize;
        let mut more = false;

        for msg in self
            .messages
            .iter()
            .filter(|m| m.seq > cursor && m.seq <= granted_upto)
        {
            let next_bytes = total_bytes.saturating_add(msg.text.len());
            if !page.is_empty() && (page.len() >= MAX_READ_MESSAGES || next_bytes > MAX_READ_BYTES)
            {
                more = true;
                break;
            }
            total_bytes = next_bytes;
            page.push(msg.clone());
        }

        if let Some(last) = page.last()
            && let Some(target_mut) = self.seats.get_mut(idx)
        {
            target_mut.cursor = last.seq;
        }

        Ok(ReadPage {
            messages: page,
            more,
        })
    }

    /// Returns up to `count` most recent messages without moving any cursor.
    pub fn recent(&self, count: usize) -> &[Message] {
        let start = self.messages.len().saturating_sub(count);
        self.messages.get(start..).unwrap_or(&[])
    }

    /// Computes all agent wakes due at `now_ms`. Each emitted wake is consumed and not repeated.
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

            let (upto, external) = match seat.mode {
                WriteMode::Tagged => {
                    let Some(tag_seq) = rt.pending_tag else {
                        continue;
                    };
                    (tag_seq, rt.pending_tag_external)
                }
                WriteMode::Free => {
                    let upto = last_seq;
                    let ext = rt.pending_tag_external
                        || self.range_has_external(seat.id, seat.owner, seat.cursor, upto);
                    (upto, ext)
                }
            };

            if upto <= delivered {
                continue;
            }

            if let Some(rt_mut) = self.runtime.get_mut(&seat.id) {
                rt_mut.pending_tag = None;
                rt_mut.pending_tag_external = false;
                rt_mut.granted_upto = rt_mut.granted_upto.max(upto);
            }

            wakes.push(Wake {
                seat: seat.id,
                upto,
                external,
            });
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

    fn seat_owner(&self, id: SeatId) -> Option<PersonId> {
        self.seats.iter().find(|s| s.id == id).map(|s| s.owner)
    }

    fn range_has_external(
        &self,
        target: SeatId,
        target_owner: PersonId,
        after_seq: u64,
        upto_seq: u64,
    ) -> bool {
        self.messages
            .iter()
            .filter(|m| m.seq > after_seq && m.seq <= upto_seq && m.from != target)
            .any(|m| m.external || self.seat_owner(m.from) != Some(target_owner))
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
    fn pages_hold_200_messages_or_64_kib() {
        let mut f = setup();

        // 201 short messages, last one tags Bıdık.
        for i in 1..=200 {
            f.room.post(f.sen_seat, &format!("m{i}"), i).unwrap();
        }
        f.room.post(f.sen_seat, "@Bıdık son", 201).unwrap();
        assert_eq!(f.room.poll_wakes(201).len(), 1);

        let p1 = f.room.read(f.bidik).unwrap();
        assert_eq!(p1.messages.len(), 200);
        assert!(p1.more);
        let p2 = f.room.read(f.bidik).unwrap();
        assert_eq!(p2.messages.len(), 1);
        assert!(!p2.more);
        let p3 = f.room.read(f.bidik).unwrap();
        assert!(p3.messages.is_empty());
        assert!(!p3.more);

        // 5 x 16 KiB messages; first page holds <= 65_536 bytes + more.
        let mut f2 = setup();
        let big = "a".repeat(16_384);
        for i in 1..=4 {
            f2.room.post(f2.sen_seat, &big, i).unwrap();
        }
        let tagged_big = format!("@Jöle {}", "b".repeat(16_384 - 7));
        assert_eq!(tagged_big.len(), 16_384);
        f2.room.post(f2.sen_seat, &tagged_big, 5).unwrap();
        assert_eq!(f2.room.poll_wakes(5).len(), 1);

        let b1 = f2.room.read(f2.jole).unwrap();
        let bytes1: usize = b1.messages.iter().map(|m| m.text.len()).sum();
        assert!(bytes1 <= 65_536);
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

        f.room.post(f.sen_seat, "selam", 50_000).unwrap();
        assert!(f.room.poll_wakes(10_000).is_empty());
        assert!(f.room.poll_wakes(17_999).is_empty());
        let wakes = f.room.poll_wakes(18_000);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.bidik);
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
}
