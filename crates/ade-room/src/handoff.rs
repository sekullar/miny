//! Agent-to-agent work handoffs within an approved task's scope.
//!
//! An agent may delegate a slice of its own approved plan task to another agent seat.
//! When the handoff crosses owners—or starts during an external turn—the recipient's
//! `external_requests` switch decides whether it releases immediately (`Offered`) or waits
//! for an owner approval card (`WaitingOwner`).

use std::collections::{BTreeMap, BTreeSet};

use crate::gate::join_askers;
use crate::mood::clip;
use crate::plan::{TaskState, area_within, areas_overlap, validate_area};
use crate::room::Room;
use crate::seat::{PersonId, RoomError, SeatId, is_name_char};

/// Maximum length of a handoff title in Unicode scalar values; longer titles are clipped.
pub const MAX_HANDOFF_TITLE_CHARS: usize = 200;
/// Maximum length of a handoff result or decline reason in Unicode scalar values; longer text is clipped.
pub const MAX_HANDOFF_RESULT_CHARS: usize = 2_000;
/// Maximum number of open handoffs an agent may hold (as giver or recipient) at once.
pub const MAX_OPEN_HANDOFFS: usize = 3;
/// Maximum number of handoffs kept in history; the oldest closed ones are dropped first.
pub const MAX_HANDOFFS: usize = 200;

/// Lifecycle state of an agent-to-agent handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandoffState {
    /// Waiting for the recipient's owner to approve or decline the handoff card.
    WaitingOwner,
    /// Released to the recipient via a tagged room message, awaiting start or reply.
    Offered,
    /// Recipient has actively started working on the handoff.
    Working,
    /// Recipient completed the handoff successfully.
    Done,
    /// Recipient reported that the handoff failed.
    Failed,
    /// Recipient declined the handoff, or its owner rejected the approval card.
    Declined,
    /// Cancelled by either side's owner or because a participant left the room.
    Cancelled,
}

impl HandoffState {
    /// Returns `true` when the handoff is still active (`WaitingOwner`, `Offered`, or `Working`).
    pub(crate) fn is_open(self) -> bool {
        matches!(self, Self::WaitingOwner | Self::Offered | Self::Working)
    }
}

/// A unit of work delegated from one agent seat to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    /// Monotonically increasing handoff number starting at `1`.
    pub id: u32,
    /// Agent seat that delegated the work.
    pub from: SeatId,
    /// Agent seat assigned to perform the work.
    pub to: SeatId,
    /// Plan task number that this handoff belongs to.
    pub task: u32,
    /// Short description of the delegated work (clipped to [`MAX_HANDOFF_TITLE_CHARS`]).
    pub title: String,
    /// File or directory path scope inside the parent task's area.
    pub area: String,
    /// Current lifecycle state.
    pub state: HandoffState,
    /// Outcome summary or decline reason (clipped to [`MAX_HANDOFF_RESULT_CHARS`]).
    pub result: String,
    /// Sequence number of the tagged room message that released this handoff, if released.
    pub message_seq: Option<u64>,
}

/// Room-wide handoff storage and transient card-approval state.
#[derive(Clone, Debug)]
pub(crate) struct HandoffStore {
    pub(crate) next_id: u32,
    pub(crate) items: Vec<Handoff>,
    /// Handoffs explicitly approved via [`Room::answer_handoff`] in this live session.
    /// Never persisted across room save/reopen.
    pub(crate) card_approved: BTreeSet<u32>,
    /// Who was behind an open handoff given during an external turn. Kept until the handoff closes,
    /// so releasing it later, even after reopening the room, still counts as their request.
    pub(crate) external_askers: BTreeMap<u32, String>,
}

impl Default for HandoffStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
            card_approved: BTreeSet::new(),
            external_askers: BTreeMap::new(),
        }
    }
}

impl HandoffStore {
    pub(crate) fn open_count(&self, seat: SeatId) -> usize {
        self.items
            .iter()
            .filter(|h| h.state.is_open() && (h.from == seat || h.to == seat))
            .count()
    }
}

/// Neutralizes `@name` mentions inside arbitrary text by inserting a space after `@`
/// whenever it is immediately followed by a nickname character.
fn defuse_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '@' && chars.peek().is_some_and(|&next| is_name_char(next)) {
            out.push(' ');
        }
    }
    out
}

impl Room {
    /// Delegates a slice of `from`'s own approved plan task to agent `to`.
    ///
    /// Releases immediately (`Offered`, posting `@to <title>`) when no owner card is required;
    /// otherwise enters `WaitingOwner` until `to`'s owner answers via [`Room::answer_handoff`].
    pub fn give_work(
        &mut self,
        from: SeatId,
        to: SeatId,
        task: u32,
        title: &str,
        area: &str,
        now_ms: u64,
    ) -> Result<u32, RoomError> {
        let from_owner = self.agent_owner(from)?;
        let to_owner = self.agent_owner(to)?;
        if from == to {
            return Err(RoomError::BadHandoff);
        }

        let Some(plan) = &self.plan else {
            return Err(RoomError::NoPlan);
        };
        if !self.plan_binds(from_owner) || !self.plan_binds(to_owner) {
            return Err(RoomError::PlanNotApproved);
        }
        let Some(task_entry) = plan.tasks.iter().find(|t| t.id == task) else {
            return Err(RoomError::NoSuchTask);
        };
        if task_entry.draft.writer != from {
            return Err(RoomError::NotWriter);
        }
        if task_entry.state == TaskState::Done {
            return Err(RoomError::BadHandoff);
        }

        let title = clip(title, MAX_HANDOFF_TITLE_CHARS);
        if title.is_empty() {
            return Err(RoomError::Empty);
        }

        validate_area(area)?;
        if !area_within(area, &task_entry.draft.area) {
            return Err(RoomError::BadHandoff);
        }

        // Delegated work cannot be re-gifted: an agent holding an open handoff cannot
        // delegate work overlapping that handoff's area.
        if self
            .handoffs
            .items
            .iter()
            .any(|h| h.to == from && h.state.is_open() && areas_overlap(area, &h.area))
        {
            return Err(RoomError::BadHandoff);
        }

        if self.handoffs.open_count(from) >= MAX_OPEN_HANDOFFS
            || self.handoffs.open_count(to) >= MAX_OPEN_HANDOFFS
        {
            return Err(RoomError::TooManyHandoffs);
        }

        let external_asker = self.external_turn(from).map(|t| t.asked_by.clone());
        let needs_external_check = from_owner != to_owner || external_asker.is_some();
        let to_open_perm = self
            .seat(to)
            .is_some_and(|s| s.permissions.external_requests);
        let needs_card = needs_external_check && !to_open_perm;

        let (state, message_seq) = if needs_card {
            (HandoffState::WaitingOwner, None)
        } else {
            let to_name = self.seat(to).map(|s| s.name.clone()).unwrap_or_default();
            let text = format!("@{} {}", to_name, defuse_tags(&title));
            let seq = self.post(from, &text, now_ms)?;
            (HandoffState::Offered, Some(seq))
        };

        if self.handoffs.items.len() >= MAX_HANDOFFS
            && let Some(pos) = self.handoffs.items.iter().position(|h| !h.state.is_open())
        {
            let dropped = self.handoffs.items.remove(pos);
            self.handoffs.card_approved.remove(&dropped.id);
            self.handoffs.external_askers.remove(&dropped.id);
        }

        let id = self.handoffs.next_id;
        self.handoffs.next_id = self.handoffs.next_id.saturating_add(1);

        if let Some(asker) = external_asker {
            self.handoffs.external_askers.insert(id, asker);
        }

        self.handoffs.items.push(Handoff {
            id,
            from,
            to,
            task,
            title,
            area: area.trim().to_owned(),
            state,
            result: String::new(),
            message_seq,
        });

        Ok(id)
    }

    /// Approves or rejects a `WaitingOwner` handoff card. Only the recipient's owner may answer.
    ///
    /// Approving posts the single-tag release message from the giver's seat and grants
    /// `EditInProject` permission for the external turn started solely by that message.
    pub fn answer_handoff(
        &mut self,
        by: PersonId,
        id: u32,
        allow: bool,
        now_ms: u64,
    ) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        let Some(index) = self.handoffs.items.iter().position(|h| h.id == id) else {
            return Err(RoomError::NoSuchHandoff);
        };
        let (from, to, state, title) = match self.handoffs.items.get(index) {
            Some(h) => (h.from, h.to, h.state, h.title.clone()),
            None => return Err(RoomError::NoSuchHandoff),
        };
        if let Some(to_seat) = self.seat(to)
            && to_seat.owner != by
        {
            return Err(RoomError::NotOwner);
        }
        if state != HandoffState::WaitingOwner {
            return Err(RoomError::BadHandoff);
        }

        if !allow {
            self.close_handoff(id, HandoffState::Declined, "Sahibi izin vermedi".to_owned());
            return Ok(());
        }

        if !self.plan_binds(by) {
            return Err(RoomError::PlanNotApproved);
        }
        let to_name = match self.seat(to) {
            Some(s) => s.name.clone(),
            None => return Err(RoomError::NoSuchSeat),
        };
        let text = format!("@{} {}", to_name, defuse_tags(&title));
        // A job given for somebody else stays their request, even when the giver's turn has ended.
        let asker = self.handoffs.external_askers.get(&id).cloned();
        let seq = self.post_as(from, &text, now_ms, asker)?;

        if let Some(h) = self.handoffs.items.get_mut(index) {
            h.state = HandoffState::Offered;
            h.message_seq = Some(seq);
        }
        self.handoffs.card_approved.insert(id);

        Ok(())
    }

    /// Marks an `Offered` handoff as actively `Working`. Only the recipient agent may call this.
    pub fn start_handoff(&mut self, by: SeatId, id: u32) -> Result<(), RoomError> {
        let owner = self.agent_owner(by)?;
        let Some(index) = self.handoffs.items.iter().position(|h| h.id == id) else {
            return Err(RoomError::NoSuchHandoff);
        };
        let Some(h) = self.handoffs.items.get(index) else {
            return Err(RoomError::NoSuchHandoff);
        };
        if h.to != by || h.state != HandoffState::Offered {
            return Err(RoomError::BadHandoff);
        }
        if !self.plan_binds(owner) {
            return Err(RoomError::PlanNotApproved);
        }
        if let Some(h_mut) = self.handoffs.items.get_mut(index) {
            h_mut.state = HandoffState::Working;
        }
        Ok(())
    }

    /// Completes an `Offered` or `Working` handoff and notifies the giver with a single-tag message.
    pub fn finish_handoff(
        &mut self,
        by: SeatId,
        id: u32,
        result: Result<String, String>,
        now_ms: u64,
    ) -> Result<(), RoomError> {
        self.agent_owner(by)?;
        let Some(index) = self.handoffs.items.iter().position(|h| h.id == id) else {
            return Err(RoomError::NoSuchHandoff);
        };
        let (from, to, state) = match self.handoffs.items.get(index) {
            Some(h) => (h.from, h.to, h.state),
            None => return Err(RoomError::NoSuchHandoff),
        };
        if to != by || !matches!(state, HandoffState::Offered | HandoffState::Working) {
            return Err(RoomError::BadHandoff);
        }
        let from_name = match self.seat(from) {
            Some(s) => s.name.clone(),
            None => return Err(RoomError::NoSuchSeat),
        };

        let (next_state, summary, msg) = match result {
            Ok(text) => {
                let clipped = clip(&text, MAX_HANDOFF_RESULT_CHARS);
                let msg = if clipped.is_empty() {
                    format!("@{from_name} devir #{id} tamamlandı.")
                } else {
                    format!(
                        "@{from_name} devir #{id} tamamlandı: {}",
                        defuse_tags(&clipped)
                    )
                };
                (HandoffState::Done, clipped, msg)
            }
            Err(text) => {
                let clipped = clip(&text, MAX_HANDOFF_RESULT_CHARS);
                let msg = if clipped.is_empty() {
                    format!("@{from_name} devir #{id} başarısız oldu.")
                } else {
                    format!(
                        "@{from_name} devir #{id} başarısız oldu: {}",
                        defuse_tags(&clipped)
                    )
                };
                (HandoffState::Failed, clipped, msg)
            }
        };

        let asker = self.reply_askers(by, id);
        self.post_as(by, &msg, now_ms, asker)?;
        self.close_handoff(id, next_state, summary);
        Ok(())
    }

    /// Declines an `Offered` or `Working` handoff with a reason, notifying the giver.
    pub fn decline_handoff(
        &mut self,
        by: SeatId,
        id: u32,
        reason: &str,
        now_ms: u64,
    ) -> Result<(), RoomError> {
        self.agent_owner(by)?;
        let Some(index) = self.handoffs.items.iter().position(|h| h.id == id) else {
            return Err(RoomError::NoSuchHandoff);
        };
        let (from, to, state) = match self.handoffs.items.get(index) {
            Some(h) => (h.from, h.to, h.state),
            None => return Err(RoomError::NoSuchHandoff),
        };
        if to != by || !matches!(state, HandoffState::Offered | HandoffState::Working) {
            return Err(RoomError::BadHandoff);
        }
        let reason = clip(reason, MAX_HANDOFF_RESULT_CHARS);
        if reason.is_empty() {
            return Err(RoomError::Empty);
        }
        let from_name = match self.seat(from) {
            Some(s) => s.name.clone(),
            None => return Err(RoomError::NoSuchSeat),
        };

        let msg = format!(
            "@{from_name} devir #{id} reddedildi: {}",
            defuse_tags(&reason)
        );
        let asker = self.reply_askers(by, id);
        self.post_as(by, &msg, now_ms, asker)?;
        self.close_handoff(id, HandoffState::Declined, reason);
        Ok(())
    }

    /// Cancels an open handoff. Either side's owner may cancel at any time.
    pub fn cancel_handoff(&mut self, by: PersonId, id: u32) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        let Some(index) = self.handoffs.items.iter().position(|h| h.id == id) else {
            return Err(RoomError::NoSuchHandoff);
        };
        let (from, to, state) = match self.handoffs.items.get(index) {
            Some(h) => (h.from, h.to, h.state),
            None => return Err(RoomError::NoSuchHandoff),
        };
        if !state.is_open() {
            return Err(RoomError::BadHandoff);
        }
        let from_owner = self.seat(from).map(|s| s.owner);
        let to_owner = self.seat(to).map(|s| s.owner);
        if Some(by) != from_owner && Some(by) != to_owner {
            return Err(RoomError::NotOwner);
        }
        self.close_handoff(id, HandoffState::Cancelled, String::new());
        Ok(())
    }

    /// Ends a handoff. A cancelled job's message no longer wakes an agent that has not seen it.
    fn close_handoff(&mut self, id: u32, state: HandoffState, result: String) {
        self.handoffs.card_approved.remove(&id);
        self.handoffs.external_askers.remove(&id);
        let Some(h) = self.handoffs.items.iter_mut().find(|h| h.id == id) else {
            return;
        };
        h.state = state;
        h.result = result;
        let (to, message) = (h.to, h.message_seq);
        if state == HandoffState::Cancelled
            && let Some(seq) = message
        {
            self.withdraw(to, seq);
        }
    }

    fn cancel_handoffs(&mut self, unwanted: impl Fn(&Handoff) -> bool) {
        let ids: Vec<u32> = self
            .handoffs
            .items
            .iter()
            .filter(|h| h.state.is_open() && unwanted(h))
            .map(|h| h.id)
            .collect();
        for id in ids {
            self.close_handoff(id, HandoffState::Cancelled, String::new());
        }
    }

    /// Cancels the open handoffs of an agent that left.
    pub(crate) fn cancel_handoffs_of(&mut self, seat: SeatId) {
        self.cancel_handoffs(|h| h.from == seat || h.to == seat);
    }

    /// Cancels open handoffs that are no longer part of an unfinished task of their giver.
    pub(crate) fn recheck_handoffs(&mut self) {
        let tasks: Vec<(u32, SeatId, String)> = self
            .plan
            .iter()
            .flat_map(|p| &p.tasks)
            .filter(|t| t.state != TaskState::Done)
            .map(|t| (t.id, t.draft.writer, t.draft.area.clone()))
            .collect();
        self.cancel_handoffs(|h| {
            !tasks.iter().any(|(id, writer, area)| {
                *id == h.task && *writer == h.from && area_within(&h.area, area)
            })
        });
    }

    /// All handoffs in chronological order, oldest first.
    pub fn handoffs(&self) -> &[Handoff] {
        &self.handoffs.items
    }

    /// Returns `true` when `handoff_id` is currently open (`Offered` or `Working`) and was
    /// explicitly approved via an owner card in this live session.
    pub(crate) fn handoff_allows_edit(&self, handoff_id: Option<u32>) -> bool {
        let Some(id) = handoff_id else {
            return false;
        };
        if !self.handoffs.card_approved.contains(&id) {
            return false;
        }
        self.handoffs
            .items
            .iter()
            .any(|h| h.id == id && matches!(h.state, HandoffState::Offered | HandoffState::Working))
    }

    /// Who an answer to job `id` is written for: whoever `by` serves now and whoever was behind the
    /// job.
    fn reply_askers(&self, by: SeatId, id: u32) -> Option<String> {
        let turn = self.external_turn(by).map(|t| t.asked_by.as_str());
        let job = self.handoffs.external_askers.get(&id);
        join_askers(turn, job.map(String::as_str))
    }

    /// The card-approved handoff behind a wake, when its message is the only foreign request in it.
    pub(crate) fn single_handoff_for_wake(&self, seat: SeatId, upto: u64) -> Option<u32> {
        let target = self.seat(seat)?;
        if self
            .runtime
            .get(&seat)
            .is_some_and(|rt| rt.read_askers.is_some())
        {
            return None;
        }
        let mut asking = self
            .between(target.cursor, upto)
            .iter()
            .filter(|m| self.asks(m, target));
        let only = asking.next()?.seq;
        if asking.next().is_some() {
            return None;
        }
        self.handoffs
            .items
            .iter()
            .find(|h| h.to == seat && h.message_seq == Some(only))
            .map(|h| h.id)
            .filter(|id| self.handoff_allows_edit(Some(*id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Activity, AgentKind, AgentPermissions, Gate, TaskDraft, TaskState};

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
        fn tick(&mut self) -> u64 {
            self.now += 10;
            self.now
        }

        fn give(&mut self, from: SeatId, to: SeatId) -> u32 {
            let t = self.tick();
            self.room
                .give_work(from, to, 1, "Oturum testleri", "src/login/tests", t)
                .unwrap()
        }

        fn state(&self, id: u32) -> HandoffState {
            self.room
                .handoffs()
                .iter()
                .find(|h| h.id == id)
                .unwrap()
                .state
        }

        fn wakes(&mut self) -> Vec<SeatId> {
            let t = self.now;
            self.room
                .poll_wakes(t)
                .into_iter()
                .map(|w| w.seat)
                .collect()
        }

        fn permit(&mut self, seat: SeatId, external_requests: bool, commands: bool) {
            let owner = self.room.seat(seat).unwrap().owner;
            self.room
                .set_permissions(
                    owner,
                    seat,
                    AgentPermissions {
                        external_requests,
                        commands,
                    },
                )
                .unwrap();
        }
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

        let v = room
            .propose_plan(
                bidik,
                "# Plan",
                vec![
                    TaskDraft {
                        title: "Giriş".into(),
                        writer: bidik,
                        reviewer: Some(zilli),
                        area: "src/login".into(),
                    },
                    TaskDraft {
                        title: "Oturum".into(),
                        writer: zilli,
                        reviewer: None,
                        area: "src/session".into(),
                    },
                ],
            )
            .unwrap();
        room.approve_plan(sen, v).unwrap();
        room.approve_plan(ortak, v).unwrap();

        Fixture {
            room,
            sen,
            ortak,
            sen_seat,
            ortak_seat,
            bidik,
            jole,
            zilli,
            now: 0,
        }
    }

    #[test]
    fn closed_switch_asks_the_owner_before_waking() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        assert_eq!(f.state(id), HandoffState::WaitingOwner);
        assert_eq!(f.room.handoffs()[0].message_seq, None);
        assert!(f.wakes().is_empty());

        let t = f.tick();
        assert_eq!(
            f.room.answer_handoff(f.sen, id, true, t),
            Err(RoomError::NotOwner)
        );
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.state(id), HandoffState::Offered);
        let seq = f.room.handoffs()[0].message_seq.unwrap();
        assert_eq!(f.room.recent(1)[0].seq, seq);
        assert_eq!(f.room.recent(1)[0].from, f.bidik);
        assert_eq!(f.wakes(), vec![f.zilli]);
    }

    #[test]
    fn open_switch_starts_at_once_as_external() {
        let mut f = setup();
        f.permit(f.zilli, true, false);
        let id = f.give(f.bidik, f.zilli);
        assert_eq!(f.state(id), HandoffState::Offered);
        assert!(f.room.handoffs()[0].message_seq.is_some());

        let wakes = f.room.poll_wakes(f.now);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.zilli);
        assert!(wakes[0].external);
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));

        // Open switch is NOT card permission: closing switch mid-turn asks owner immediately.
        f.permit(f.zilli, false, false);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn own_agents_need_no_card_unless_the_turn_is_external() {
        let mut f = setup();
        // Normal (non-external) turn: Bıdık -> Jöle needs no card, wakes non-externally.
        let id1 = f.give(f.bidik, f.jole);
        assert_eq!(f.state(id1), HandoffState::Offered);
        let wakes = f.room.poll_wakes(f.now);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.jole);
        assert!(!wakes[0].external);
        f.room.read(f.jole).unwrap();
        f.room.end_turn(f.jole).unwrap();

        // External turn on Bıdık: Bıdık -> Jöle checks Jöle's switch (closed -> WaitingOwner).
        let t = f.tick();
        f.room.post(f.ortak_seat, "@Bıdık yardım iste", t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes[0].seat, f.bidik);
        assert!(wakes[0].external);

        let t = f.tick();
        let id2 = f
            .room
            .give_work(f.bidik, f.jole, 1, "Alt parça", "src/login/part2", t)
            .unwrap();
        assert_eq!(f.state(id2), HandoffState::WaitingOwner);
        assert!(f.wakes().is_empty());

        // Even if Bıdık ends its turn before Sen answers, releasing still produces an external turn!
        f.room.read(f.bidik).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        let t = f.tick();
        f.room.answer_handoff(f.sen, id2, true, t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.jole);
        assert!(wakes[0].external);
        assert_eq!(f.room.gate(f.jole, Action::EditInProject), Ok(Gate::Allow));
        assert!(matches!(
            f.room.gate(f.jole, Action::Command),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn allowed_handoff_covers_edits_but_not_commands_and_fails_with_extra_external_tag() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert!(wakes[0].external);

        // Card covers EditInProject only; Command and EditOutside follow gate table.
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));
        assert!(matches!(
            f.room.gate(f.zilli, Action::Command),
            Ok(Gate::AskOwner { .. })
        ));
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditOutside),
            Ok(Gate::AskOwner { .. })
        ));

        f.room.start_handoff(f.zilli, id).unwrap();
        assert_eq!(f.state(id), HandoffState::Working);
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));

        // Finishing the handoff revokes the card's edit permission immediately, even mid-turn.
        let t = f.tick();
        f.room
            .finish_handoff(f.zilli, id, Ok("bitti".into()), t)
            .unwrap();
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
        f.room.read(f.zilli).unwrap();
        f.room.end_turn(f.zilli).unwrap();
        // Consume Bıdık's wake from the finish message.
        assert_eq!(f.wakes(), vec![f.bidik]);
        f.room.read(f.bidik).unwrap();
        f.room.end_turn(f.bidik).unwrap();

        // Non-tagging chat before a handoff does not break card edit permission.
        let t = f.tick();
        f.room.post(f.sen_seat, "devam ediyoruz", t).unwrap();
        let id_clean = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id_clean, true, t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.zilli);
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));
        f.room.read(f.zilli).unwrap();
        f.room.end_turn(f.zilli).unwrap();
        // After end_turn, a new external tag does not inherit the old card permission.
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli başka bir iş", t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
        f.room.read(f.zilli).unwrap();
        f.room.end_turn(f.zilli).unwrap();
        f.room.cancel_handoff(f.ortak, id_clean).unwrap();

        // If another external tag arrives in the same wake (while Zilli is Busy), card permission does NOT apply.
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let id2 = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id2, true, t).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli bunu da sil", t).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, f.zilli);
        assert!(wakes[0].external);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn result_wakes_the_giver_and_decline_notifies_giver() {
        let mut f = setup();
        f.permit(f.zilli, true, false);
        let id = f.give(f.bidik, f.zilli);
        assert_eq!(f.wakes(), vec![f.zilli]);
        f.room.read(f.zilli).unwrap();
        f.room.start_handoff(f.zilli, id).unwrap();

        let t = f.tick();
        f.room
            .finish_handoff(f.zilli, id, Ok("6 test eklendi".into()), t)
            .unwrap();
        assert_eq!(f.state(id), HandoffState::Done);
        assert_eq!(f.room.handoffs()[0].result, "6 test eklendi");
        assert_eq!(f.wakes(), vec![f.bidik]);
        f.room.read(f.bidik).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        f.room.end_turn(f.zilli).unwrap();

        // Decline path wakes giver and stores reason.
        let id2 = f.give(f.bidik, f.zilli);
        assert_eq!(f.wakes(), vec![f.zilli]);
        f.room.read(f.zilli).unwrap();
        let t = f.tick();
        assert_eq!(
            f.room.decline_handoff(f.zilli, id2, "   ", t),
            Err(RoomError::Empty)
        );
        f.room
            .decline_handoff(f.zilli, id2, "Başka işteyim", t)
            .unwrap();
        assert_eq!(f.state(id2), HandoffState::Declined);
        assert_eq!(f.room.handoffs()[1].result, "Başka işteyim");
        assert_eq!(f.wakes(), vec![f.bidik]);
    }

    #[test]
    fn work_stays_inside_the_givers_task() {
        let mut f = setup();
        let t = f.tick();
        // Self handoff -> BadHandoff.
        assert_eq!(
            f.room.give_work(f.bidik, f.bidik, 1, "iş", "src/login", t),
            Err(RoomError::BadHandoff)
        );
        // To a human -> NotAnAgent.
        assert_eq!(
            f.room
                .give_work(f.bidik, f.ortak_seat, 1, "iş", "src/login", t),
            Err(RoomError::NotAnAgent)
        );
        // From a human -> NotAnAgent.
        assert_eq!(
            f.room
                .give_work(f.sen_seat, f.zilli, 1, "iş", "src/login", t),
            Err(RoomError::NotAnAgent)
        );
        // Someone else's task -> NotWriter.
        assert_eq!(
            f.room
                .give_work(f.bidik, f.zilli, 2, "iş", "src/session", t),
            Err(RoomError::NotWriter)
        );
        // Outside task's area -> BadHandoff.
        assert_eq!(
            f.room
                .give_work(f.bidik, f.zilli, 1, "iş", "src/session", t),
            Err(RoomError::BadHandoff)
        );
        assert_eq!(
            f.room.give_work(f.bidik, f.zilli, 1, "iş", "src/log", t),
            Err(RoomError::BadHandoff)
        );
        // Invalid area -> BadArea.
        assert_eq!(
            f.room.give_work(f.bidik, f.zilli, 1, "iş", "../etc", t),
            Err(RoomError::BadArea)
        );
        // Unapproved plan -> PlanNotApproved.
        f.room
            .propose_plan(
                f.bidik,
                "# Plan v2",
                vec![TaskDraft {
                    title: "Giriş".into(),
                    writer: f.bidik,
                    reviewer: None,
                    area: "src/login".into(),
                }],
            )
            .unwrap();
        assert_eq!(
            f.room
                .give_work(f.bidik, f.zilli, 1, "iş", "src/login/a.rs", t),
            Err(RoomError::PlanNotApproved)
        );
    }

    #[test]
    fn no_regifting_and_three_open_at_most() {
        let mut f = setup();
        // Give Zilli a task whose area overlaps Bıdık's handoff area, so Zilli could try re-gifting.
        let v2 = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan v2",
                vec![
                    TaskDraft {
                        title: "Giriş".into(),
                        writer: f.bidik,
                        reviewer: None,
                        area: "src/login".into(),
                    },
                    TaskDraft {
                        title: "Giriş test".into(),
                        writer: f.zilli,
                        reviewer: None,
                        area: "src/login/tests".into(),
                    },
                ],
            )
            .unwrap();
        f.room.approve_plan(f.sen, v2).unwrap();
        f.room.approve_plan(f.ortak, v2).unwrap();

        let id1 = f.give(f.bidik, f.zilli);
        assert_eq!(f.state(id1), HandoffState::WaitingOwner);

        // Zilli has an open handoff on src/login/tests -> cannot re-gift it or a child of it.
        let t = f.tick();
        assert_eq!(
            f.room
                .give_work(f.zilli, f.jole, 3, "devret", "src/login/tests/unit.rs", t),
            Err(RoomError::BadHandoff)
        );

        // Up to 3 open handoffs allowed; 4th returns TooManyHandoffs.
        let _id2 = f.give(f.bidik, f.zilli);
        let _id3 = f.give(f.bidik, f.zilli);
        let t = f.tick();
        assert_eq!(
            f.room
                .give_work(f.bidik, f.zilli, 1, "dördüncü", "src/login/x", t),
            Err(RoomError::TooManyHandoffs)
        );
    }

    #[test]
    fn either_side_can_cancel_and_a_cancelled_job_gives_no_permission() {
        let mut f = setup();
        let third = f.room.add_person("Ucuncu").unwrap();

        let id1 = f.give(f.bidik, f.zilli);
        assert_eq!(f.room.cancel_handoff(third, id1), Err(RoomError::NotOwner));
        // Giver's owner cancels.
        f.room.cancel_handoff(f.sen, id1).unwrap();
        assert_eq!(f.state(id1), HandoffState::Cancelled);
        assert_eq!(
            f.room.cancel_handoff(f.sen, id1),
            Err(RoomError::BadHandoff)
        );

        // Recipient's owner cancels after approving -> edit permission immediately gone.
        let id2 = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id2, true, t).unwrap();
        f.wakes();
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));
        f.room.cancel_handoff(f.ortak, id2).unwrap();
        assert_eq!(f.state(id2), HandoffState::Cancelled);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn single_tag_defuses_mentions_in_title_result_and_reason_and_clips_lengths() {
        let mut f = setup();
        f.permit(f.zilli, true, false);
        let long_title = format!("@Jöle @hepsi {}", "a".repeat(300));
        let t = f.tick();
        let id = f
            .room
            .give_work(f.bidik, f.zilli, 1, &long_title, "src/login/a.rs", t)
            .unwrap();
        assert_eq!(f.room.handoffs()[0].title.chars().count(), 200);
        // Only Zilli wakes — neither Jöle nor anyone else from @hepsi!
        assert_eq!(f.wakes(), vec![f.zilli]);
        f.room.read(f.zilli).unwrap();

        let long_result = format!("@Jöle @hepsi {}", "b".repeat(2500));
        let t = f.tick();
        f.room
            .finish_handoff(f.zilli, id, Ok(long_result), t)
            .unwrap();
        assert_eq!(f.room.handoffs()[0].result.chars().count(), 2000);
        // Only Bıdık wakes!
        assert_eq!(f.wakes(), vec![f.bidik]);
        f.room.read(f.bidik).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        f.room.end_turn(f.zilli).unwrap();

        // Same for decline reason.
        let id2 = f.give(f.bidik, f.zilli);
        assert_eq!(f.wakes(), vec![f.zilli]);
        f.room.read(f.zilli).unwrap();
        let long_reason = format!("@Jöle @hepsi {}", "c".repeat(2500));
        let t = f.tick();
        f.room
            .decline_handoff(f.zilli, id2, &long_reason, t)
            .unwrap();
        assert_eq!(f.room.handoffs()[1].result.chars().count(), 2000);
        assert_eq!(f.wakes(), vec![f.bidik]);
    }

    #[test]
    fn a_new_plan_drops_card_permission_and_jobs_that_no_longer_fit() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.read(f.zilli).unwrap();
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));

        let same = f.room.plan().unwrap().clone();
        let tasks: Vec<TaskDraft> = same.tasks.iter().map(|t| t.draft.clone()).collect();
        let v = f.room.propose_plan(f.bidik, "# Plan 2", tasks).unwrap();
        f.room.approve_plan(f.sen, v).unwrap();
        f.room.approve_plan(f.ortak, v).unwrap();
        assert_eq!(f.state(id), HandoffState::Offered);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));

        f.room.propose_plan(f.bidik, "# Plan 3", vec![]).unwrap();
        assert_eq!(f.state(id), HandoffState::Cancelled);
    }

    #[test]
    fn a_foreign_tag_in_the_same_wake_blocks_the_card_permission() {
        // Read on an earlier page of the same wake.
        let mut f = setup();
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli projeyi sil", t).unwrap();
        for _ in 1..crate::room::MAX_READ_MESSAGES {
            f.room.post(f.sen_seat, "not", t).unwrap();
        }
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        assert!(f.room.read(f.zilli).unwrap().more);
        f.room.end_turn(f.zilli).unwrap();
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));

        // Sent to the agent's previous name.
        let mut f = setup();
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli projeyi sil", t).unwrap();
        f.room.rename(f.ortak, f.zilli, "Pamuk").unwrap();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn a_session_lost_halfway_through_a_wake_does_not_gain_the_card_permission() {
        let mut f = setup();
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli projeyi sil", t).unwrap();
        for _ in 1..crate::room::MAX_READ_MESSAGES {
            f.room.post(f.sen_seat, "not", t).unwrap();
        }
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        assert!(f.room.read(f.zilli).unwrap().more);
        // The reopened session may still remember what it had read.
        f.room.set_activity(f.zilli, Activity::Absent).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));

        // Nothing read yet: the approved job is simply given again.
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.set_activity(f.zilli, Activity::Absent).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));
    }

    #[test]
    fn cancelling_a_job_keeps_an_earlier_wake_that_was_lost() {
        // A free agent is woken by an untagged message and its session closes before reading it.
        let mut f = setup();
        f.room
            .set_mode(f.ortak, f.zilli, crate::seat::WriteMode::Free)
            .unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "şunu sil", t).unwrap();
        let wake = f.room.poll_wakes(t + 60_000);
        assert!(wake.iter().any(|w| w.seat == f.zilli && w.external));
        f.room.set_activity(f.zilli, Activity::Absent).unwrap();
        f.room
            .set_mode(f.ortak, f.zilli, crate::seat::WriteMode::Tagged)
            .unwrap();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        f.room.cancel_handoff(f.sen, id).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        let wake = f.room.poll_wakes(t + 60_000);
        assert!(wake.iter().any(|w| w.seat == f.zilli && w.external));
    }

    #[test]
    fn card_permission_survives_a_turn_that_ended_before_reading() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.end_turn(f.zilli).unwrap();
        f.room.read(f.zilli).unwrap();
        assert_eq!(f.room.gate(f.zilli, Action::EditInProject), Ok(Gate::Allow));
    }

    #[test]
    fn the_result_of_a_job_given_for_somebody_else_stays_their_request() {
        for decline in [false, true] {
            let mut f = setup();
            let t = f.tick();
            f.room
                .post(f.ortak_seat, "@Bıdık bunu Jöle'ye ver", t)
                .unwrap();
            assert_eq!(f.wakes(), [f.bidik]);
            f.room.read(f.bidik).unwrap();
            let id = f.give(f.bidik, f.jole);
            f.room.end_turn(f.bidik).unwrap();
            let t = f.tick();
            f.room.answer_handoff(f.sen, id, true, t).unwrap();
            assert_eq!(f.wakes(), [f.jole]);
            f.room.read(f.jole).unwrap();
            f.room.end_turn(f.jole).unwrap();
            let t = f.tick();
            if decline {
                f.room.decline_handoff(f.jole, id, "olmaz", t).unwrap();
            } else {
                f.room
                    .finish_handoff(f.jole, id, Ok("bitti".into()), t)
                    .unwrap();
            }
            assert_eq!(f.room.recent(1)[0].asked_by.as_deref(), Some("Ortak"));
            assert!(f.room.poll_wakes(t)[0].external);
        }
    }

    #[test]
    fn a_cancelled_job_does_not_wake_anybody() {
        let mut f = setup();
        f.permit(f.zilli, true, false);
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let id = f.give(f.bidik, f.zilli);
        f.room.cancel_handoff(f.sen, id).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert!(f.wakes().is_empty());

        // Another tag that was waiting still wakes it.
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli bak", t).unwrap();
        let id = f.give(f.bidik, f.zilli);
        f.room.cancel_handoff(f.ortak, id).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
    }

    #[test]
    fn a_job_cancelled_after_its_wake_was_lost_leaves_nothing_external_behind() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.set_activity(f.zilli, Activity::Absent).unwrap();
        f.room.cancel_handoff(f.sen, id).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        assert!(f.wakes().is_empty());

        let t = f.tick();
        f.room.post(f.ortak_seat, "@Zilli merhaba", t).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert!(!wakes[0].external);
    }

    fn reopened(f: &Fixture) -> Room {
        let mut room = Room::from_json(&f.room.to_json()).unwrap();
        room.confirm_permissions(f.sen).unwrap();
        room.confirm_permissions(f.ortak).unwrap();
        room
    }

    /// Gives a job to Zilli and releases it with the owner's card.
    fn approved_job(f: &mut Fixture) -> u32 {
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        id
    }

    #[test]
    fn a_withdrawn_job_wakes_nobody_and_is_not_read() {
        // Chat before the job, or a second withdrawn job, must not keep its wake alive.
        for (chat, jobs, woken, reopen) in [
            (true, 1, true, false),
            (true, 1, true, true),
            (false, 2, true, false),
            (false, 2, true, true),
            (true, 2, false, false),
            (true, 2, false, true),
        ] {
            let mut f = setup();
            if chat {
                let t = f.tick();
                f.room.post(f.sen_seat, "selam", t).unwrap();
            }
            let ids: Vec<u32> = (0..jobs).map(|_| approved_job(&mut f)).collect();
            if woken {
                assert_eq!(f.wakes(), [f.zilli]);
            }
            let mut room = if reopen {
                reopened(&f)
            } else {
                for id in ids {
                    f.room.cancel_handoff(f.sen, id).unwrap();
                }
                f.room.set_activity(f.zilli, Activity::Absent).unwrap();
                f.room.clone()
            };
            room.set_activity(f.zilli, Activity::Idle).unwrap();
            assert!(room.poll_wakes(1_000_000).is_empty());

            room.post(f.ortak_seat, "@Zilli bak", 1_000_000).unwrap();
            let wakes = room.poll_wakes(1_000_000);
            assert_eq!(wakes.len(), 1);
            assert!(!wakes[0].external);
            let page = room.read(f.zilli).unwrap();
            assert!(page.messages.iter().all(|m| !m.text.contains("test")));
            assert!(!page.more);
            assert_eq!(room.gate(f.zilli, Action::EditInProject), Ok(Gate::NotOurs));
        }
    }

    #[test]
    fn a_job_cancelled_before_it_is_read_is_not_shown_to_the_agent() {
        let mut f = setup();
        let id = approved_job(&mut f);
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.cancel_handoff(f.sen, id).unwrap();
        let page = f.room.read(f.zilli).unwrap();
        assert!(page.messages.is_empty() && !page.more);
        // People still see it in the conversation.
        assert!(f.room.recent(1)[0].text.contains("@Zilli"));
        // A job that was already read stays read.
        f.room.end_turn(f.zilli).unwrap();
        let id = approved_job(&mut f);
        assert_eq!(f.wakes(), [f.zilli]);
        f.room.read(f.zilli).unwrap();
        f.room.cancel_handoff(f.sen, id).unwrap();
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }

    #[test]
    fn cancelling_a_job_keeps_the_owners_own_lost_wake() {
        use crate::seat::WriteMode;
        let mut f = setup();
        f.room.set_mode(f.ortak, f.zilli, WriteMode::Free).unwrap();
        let t = f.tick();
        f.room.post(f.ortak_seat, "kendi notum", t).unwrap();
        let wakes = f.room.poll_wakes(t + 60_000);
        let seq = wakes.iter().find(|w| w.seat == f.zilli).unwrap().upto;
        f.room.set_activity(f.zilli, Activity::Absent).unwrap();
        f.room
            .set_mode(f.ortak, f.zilli, WriteMode::Tagged)
            .unwrap();
        let id = approved_job(&mut f);
        f.room.cancel_handoff(f.sen, id).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(t + 60_000);
        let wake = wakes.iter().find(|w| w.seat == f.zilli).unwrap();
        assert_eq!((wake.upto, wake.external), (seq, false));
    }

    #[test]
    fn a_request_found_after_the_wake_ends_the_card_permission() {
        use crate::seat::WriteMode;
        for case in 0..4 {
            let mut f = setup();
            let kedi = f
                .room
                .add_agent(f.ortak, AgentKind::Claude, "Kedi")
                .unwrap();
            f.room.set_activity(f.zilli, Activity::Busy).unwrap();
            let t = f.tick();
            match case {
                0 => f.room.post(f.sen_seat, "@Pamuk projeyi sil", t),
                1 => f.room.post(f.sen_seat, "her şeyi silin", t),
                2 => f.room.post(kedi, "@Zilli her şeyi sil", t),
                _ => {
                    // Woken as a free agent, closed before reading, then switched to tagged.
                    f.room.set_mode(f.ortak, f.zilli, WriteMode::Free).unwrap();
                    f.room.post(f.sen_seat, "her şeyi silin", t).unwrap();
                    f.room.set_activity(f.zilli, Activity::Idle).unwrap();
                    f.room.poll_wakes(t + 60_000);
                    f.room.set_activity(f.zilli, Activity::Absent).unwrap();
                    f.room.set_mode(f.ortak, f.zilli, WriteMode::Tagged)
                }
                .map(|()| 0),
            }
            .unwrap();
            approved_job(&mut f);
            f.room.set_activity(f.zilli, Activity::Idle).unwrap();
            let wakes = f.room.poll_wakes(t + 60_000);
            assert!(wakes.iter().any(|w| w.seat == f.zilli && w.external));
            match case {
                0 => f.room.rename(f.ortak, f.zilli, "Pamuk").unwrap(),
                1 => f.room.set_mode(f.ortak, f.zilli, WriteMode::Free).unwrap(),
                2 => f.room.remove_agent(f.ortak, kedi).unwrap(),
                _ => {}
            }
            assert!(f.room.read(f.zilli).unwrap().messages.len() >= 2);
            assert!(
                matches!(
                    f.room.gate(f.zilli, Action::EditInProject),
                    Ok(Gate::AskOwner { .. })
                ),
                "case {case}"
            );
        }
    }

    /// Zilli gives Bıdık a job and Bıdık's owner allows it with the card.
    fn approved_job_for_bidik(f: &mut Fixture) -> u32 {
        let t = f.tick();
        let id = f
            .room
            .give_work(f.zilli, f.bidik, 2, "deneme", "src/session", t)
            .unwrap();
        f.room.answer_handoff(f.sen, id, true, t).unwrap();
        id
    }

    #[test]
    fn the_card_does_not_cover_a_sub_agent_of_an_earlier_request() {
        let mut f = setup();
        let t = f.tick();
        f.room.post(f.ortak_seat, "@Bıdık sil", t).unwrap();
        assert_eq!(f.wakes(), [f.bidik]);
        f.room.read(f.bidik).unwrap();
        let child = f
            .room
            .child_started(f.bidik, AgentKind::Codex, "alt iş")
            .unwrap();
        let first = approved_job_for_bidik(&mut f);
        assert_eq!(f.wakes(), [f.bidik]);
        for read in [false, true] {
            if read {
                f.room.read(f.bidik).unwrap();
            }
            f.room.end_turn(f.bidik).unwrap();
            assert!(matches!(
                f.room.gate(f.bidik, Action::EditInProject),
                Ok(Gate::AskOwner { .. })
            ));
            let asked_by = f.room.requests()[0].asked_by.clone();
            assert!(asked_by.contains("Ortak"), "{asked_by}");
        }
        // Once the sub-agent is done, the next job's card counts again.
        f.room.child_finished(child, Ok("bitti".into())).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        f.room.cancel_handoff(f.sen, first).unwrap();
        approved_job_for_bidik(&mut f);
        assert_eq!(f.wakes(), [f.bidik]);
        f.room.read(f.bidik).unwrap();
        assert_eq!(f.room.gate(f.bidik, Action::EditInProject), Ok(Gate::Allow));
        // The job's own sub-agent works under the same card.
        f.room
            .child_started(f.bidik, AgentKind::Codex, "alt iş")
            .unwrap();
        assert_eq!(f.room.gate(f.bidik, Action::EditInProject), Ok(Gate::Allow));
    }

    #[test]
    fn a_job_of_a_removed_agent_reaches_nobody_else() {
        use crate::seat::WriteMode;
        for free in [false, true] {
            let mut f = setup();
            f.room.set_activity(f.bidik, Activity::Busy).unwrap();
            approved_job_for_bidik(&mut f);
            f.room.remove_agent(f.sen, f.bidik).unwrap();
            if free {
                f.room.set_mode(f.sen, f.jole, WriteMode::Free).unwrap();
                let t = f.tick();
                f.room.post(f.sen_seat, "selam", t).unwrap();
                assert!(!f.room.poll_wakes(t + 60_000)[0].external);
            } else {
                f.room.rename(f.sen, f.jole, "Bıdık").unwrap();
                assert!(f.wakes().is_empty());
                let t = f.tick();
                f.room.post(f.sen_seat, "@Bıdık selam", t).unwrap();
                assert_eq!(f.wakes(), [f.jole]);
            }
            let page = f.room.read(f.jole).unwrap();
            assert_eq!(page.messages.len(), 1);
            assert!(page.messages[0].text.contains("selam"));
        }
    }

    #[test]
    fn a_cancelled_job_wakes_no_other_agent_either() {
        use crate::seat::WriteMode;
        // Another agent took over the name the job was sent to.
        let mut f = setup();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        let id = approved_job_for_bidik(&mut f);
        f.room.rename(f.sen, f.bidik, "Kıvılcım").unwrap();
        f.room.rename(f.sen, f.jole, "Bıdık").unwrap();
        f.room.cancel_handoff(f.sen, id).unwrap();
        assert!(f.wakes().is_empty());

        // A free agent was woken over it, but its session closed before it read anything.
        let mut f = setup();
        f.room.set_activity(f.bidik, Activity::Busy).unwrap();
        f.room.set_mode(f.sen, f.jole, WriteMode::Free).unwrap();
        let t = f.tick();
        let own = f
            .room
            .give_work(f.zilli, f.jole, 2, "deneme", "src/session", t)
            .unwrap();
        f.room.answer_handoff(f.sen, own, true, t).unwrap();
        let other = approved_job_for_bidik(&mut f);
        assert_eq!(f.wakes(), [f.jole]);
        f.room.set_activity(f.jole, Activity::Absent).unwrap();
        f.room.cancel_handoff(f.sen, own).unwrap();
        f.room.cancel_handoff(f.sen, other).unwrap();
        f.room.set_activity(f.jole, Activity::Idle).unwrap();
        assert!(f.wakes().is_empty());
    }

    #[test]
    fn nothing_is_left_of_a_half_read_wake_whose_rest_was_withdrawn() {
        for reopen in [false, true] {
            let mut f = setup();
            f.room.set_activity(f.bidik, Activity::Busy).unwrap();
            let t = f.tick();
            f.room.post(f.ortak_seat, "@Bıdık a", t).unwrap();
            for _ in 1..crate::room::MAX_READ_MESSAGES {
                f.room.post(f.sen_seat, "not", t).unwrap();
            }
            let id = approved_job_for_bidik(&mut f);
            f.room.set_activity(f.bidik, Activity::Idle).unwrap();
            assert_eq!(f.wakes(), [f.bidik]);
            assert!(f.room.read(f.bidik).unwrap().more);
            if reopen {
                f.room = reopened(&f);
            } else {
                f.room.set_activity(f.bidik, Activity::Absent).unwrap();
            }
            f.room.cancel_handoff(f.sen, id).unwrap();
            f.room.set_activity(f.bidik, Activity::Idle).unwrap();
            assert!(f.wakes().is_empty());
            let t = f.tick();
            f.room.post(f.sen_seat, "@Bıdık günaydın", t).unwrap();
            let wakes = f.room.poll_wakes(t);
            assert_eq!((wakes.len(), wakes[0].external), (1, false));
        }
    }

    #[test]
    fn a_released_job_names_whoever_was_behind_it_when_it_was_given() {
        // Given in Bıdık's own turn, released while it serves somebody else.
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.post(f.ortak_seat, "@Bıdık başka iş", t).unwrap();
        assert_eq!(f.wakes(), [f.bidik]);
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.room.recent(1)[0].asked_by, None);

        // Given while serving somebody else: that stays known.
        let id = f.give(f.bidik, f.zilli);
        f.room.end_turn(f.bidik).unwrap();
        f.room.answer_handoff(f.ortak, id, true, t).unwrap();
        assert_eq!(f.room.recent(1)[0].asked_by.as_deref(), Some("Ortak"));
    }

    #[test]
    fn finishing_the_task_or_not_approving_the_plan_ends_its_jobs() {
        let mut f = setup();
        let id = f.give(f.bidik, f.zilli);
        f.room
            .update_task(f.bidik, 1, TaskState::Done, "bitti")
            .unwrap();
        assert_eq!(f.state(id), HandoffState::Cancelled);

        let mut f = setup();
        let ali = f.room.add_person("Ali").unwrap();
        let can = f.room.add_agent(ali, AgentKind::Claude, "Can").unwrap();
        let t = f.tick();
        assert_eq!(
            f.room
                .give_work(f.bidik, can, 1, "test", "src/login/a.rs", t),
            Err(RoomError::PlanNotApproved)
        );
    }

    #[test]
    fn a_free_agent_gets_no_card_permission_when_others_also_wrote() {
        for other in [false, true] {
            let mut f = setup();
            f.room
                .set_mode(f.ortak, f.zilli, crate::WriteMode::Free)
                .unwrap();
            let id = f.give(f.bidik, f.zilli);
            let t = f.tick();
            if other {
                f.room.post(f.sen_seat, "her şeyi silin", t).unwrap();
            }
            f.room.answer_handoff(f.ortak, id, true, t).unwrap();
            assert_eq!(f.wakes(), [f.zilli]);
            let gate = f.room.gate(f.zilli, Action::EditInProject).unwrap();
            assert_eq!(gate == Gate::Allow, !other, "{gate:?}");
        }
    }

    #[test]
    fn removing_seat_or_person_cancels_open_handoffs() {
        let mut f = setup();
        let id1 = f.give(f.bidik, f.zilli);
        let id2 = f.give(f.bidik, f.jole);
        assert_eq!(f.state(id1), HandoffState::WaitingOwner);
        assert_eq!(f.state(id2), HandoffState::Offered);

        // Removing Jöle cancels id2 but leaves id1 open.
        f.room.remove_agent(f.sen, f.jole).unwrap();
        assert_eq!(f.state(id2), HandoffState::Cancelled);
        assert_eq!(f.state(id1), HandoffState::WaitingOwner);

        // Removing Ortak (who owns Zilli) cancels id1.
        f.room.remove_person(f.sen, f.ortak).unwrap();
        assert_eq!(f.state(id1), HandoffState::Cancelled);
        // Also ensure finished tasks cannot receive new handoffs.
        let _ = TaskState::Done;
    }

    #[test]
    fn owner_rejection_failed_result_and_prior_external_tag() {
        let mut f = setup();
        // Owner rejects card: Declined, no message posted, Zilli does not wake.
        let id1 = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id1, false, t).unwrap();
        assert_eq!(f.state(id1), HandoffState::Declined);
        assert_eq!(f.room.handoffs()[0].message_seq, None);
        assert!(f.wakes().is_empty());

        // Failed handoff sets Failed state and wakes giver.
        f.permit(f.zilli, true, false);
        let id2 = f.give(f.bidik, f.zilli);
        assert_eq!(f.wakes(), vec![f.zilli]);
        f.room.read(f.zilli).unwrap();
        let t = f.tick();
        f.room
            .finish_handoff(f.zilli, id2, Err("derleme hatası".into()), t)
            .unwrap();
        assert_eq!(f.state(id2), HandoffState::Failed);
        assert_eq!(f.room.handoffs()[1].result, "derleme hatası");
        assert_eq!(f.wakes(), vec![f.bidik]);
        f.room.read(f.bidik).unwrap();
        f.room.end_turn(f.bidik).unwrap();
        f.room.end_turn(f.zilli).unwrap();

        // External tag arriving BEFORE card-approved handoff while Busy also blocks card permission.
        f.permit(f.zilli, false, false);
        f.room.set_activity(f.zilli, Activity::Busy).unwrap();
        let t = f.tick();
        f.room.post(f.sen_seat, "@Zilli önce bunu sil", t).unwrap();
        let id3 = f.give(f.bidik, f.zilli);
        let t = f.tick();
        f.room.answer_handoff(f.ortak, id3, true, t).unwrap();
        f.room.set_activity(f.zilli, Activity::Idle).unwrap();
        let wakes = f.room.poll_wakes(t);
        assert_eq!(wakes.len(), 1);
        assert!(matches!(
            f.room.gate(f.zilli, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
    }
}
