//! What the person at this computer sees of a room: the conversation, the seats and the plan, as
//! text that is ready to be drawn.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ade_room::{
    AgentKind, Display, Handoff, HandoffState, Message, Mood, Room, Seat, SeatId, SeatKind, Tag, TaskState,
    WriteMode, fold_name, is_name_char, tag_spans,
};
use ade_ui::{
    AgentKind as UiAgent,
    room::{Avatar, PlanView, RoomRow, RowTone, SeatState, SeatView, TaskRow},
    sample::{MinisturBlock, SpanKind, StyledSpan},
};

use crate::{room_host::RoomHost, transcript_ministur::markdown_blocks};

/// Messages shown when a room opens, and how many more with each look back.
const PAGE: usize = 200;
const MAX_SUGGESTIONS: usize = 6;

/// The rows and the plan as they were last built.
pub struct RoomView {
    pub rows: Arc<Vec<RoomRow>>,
    pub plan: Option<PlanView>,
    pub older: bool,
    built: Option<u64>,
    messages: usize,
}

impl Default for RoomView {
    fn default() -> RoomView {
        RoomView { rows: Arc::default(), plan: None, older: false, built: None, messages: PAGE }
    }
}

impl RoomView {
    /// Builds the rows and the plan again if the room has changed. Returns whether it had.
    pub fn refresh(&mut self, host: &RoomHost) -> bool {
        if self.built == Some(host.revision()) {
            return false;
        }
        self.built = Some(host.revision());
        self.rows = Arc::new(rows(host, self.messages));
        self.older = host.room().recent(self.messages + 1).len() > self.messages;
        self.plan = plan(host);
        true
    }

    pub fn show_older(&mut self) {
        if self.older {
            self.messages += PAGE;
            self.built = None;
        }
    }
}

pub fn place(host: &RoomHost) -> String {
    match host.room().seats().iter().filter(|s| s.kind != SeatKind::Human).count() {
        0 => "Bu bilgisayarda · ajan yok".to_owned(),
        n => format!("Bu bilgisayarda · {n} ajan"),
    }
}

pub fn seats(host: &RoomHost, quota_used: impl Fn(AgentKind) -> Option<u8>, now_ms: u64) -> Vec<SeatView> {
    let room = host.room();
    room.seats()
        .iter()
        .map(|seat| {
            let mine = seat.owner == host.me();
            let (state, state_text) = match seat.kind {
                SeatKind::Human if room.plan_waits_for().contains(&seat.owner) => (SeatState::Waiting, "plan onayı bekliyor"),
                SeatKind::Human => (SeatState::Idle, if mine { "burada" } else { "bağlı" }),
                SeatKind::Agent(_) if host.ignores_messages(seat.id) => (SeatState::Waiting, "mesajları okumuyor"),
                SeatKind::Agent(_) => shown_state(room.display(seat.id, now_ms).unwrap_or(Display::Disconnected)),
            };
            let (detail, free, quota) = match seat.kind {
                SeatKind::Human => (if mine { "sen" } else { "insan" }.to_owned(), None, None),
                SeatKind::Agent(kind) => (
                    format!("{} · {}", program(kind), if mine { "senin" } else { owner_name(room, seat) }),
                    Some(seat.mode == WriteMode::Free),
                    if mine { quota_used(kind) } else { None },
                ),
            };
            SeatView {
                id: seat.id.0,
                who: avatar(host, seat.id),
                name: seat.name.clone(),
                detail,
                free,
                state,
                state_text: state_text.to_owned(),
                quota_used: quota,
                mine,
            }
        })
        .collect()
}

fn shown_state(display: Display) -> (SeatState, &'static str) {
    match display {
        Display::Disconnected => (SeatState::Gone, "kapalı"),
        Display::QuotaOut => (SeatState::Sleeping, "kotası bitti"),
        Display::WaitingApproval => (SeatState::Waiting, "seni bekliyor"),
        Display::Writing => (SeatState::Writing, "yazıyor"),
        Display::Coding => (SeatState::Writing, "kod yazıyor"),
        Display::Thinking => (SeatState::Thinking, "çalışıyor"),
        Display::Idle => (SeatState::Idle, "boşta"),
        Display::Mood(Mood::Happy) => (SeatState::Idle, "mutlu"),
        Display::Mood(Mood::Joy) => (SeatState::Idle, "sevindi"),
        Display::Mood(Mood::Sad) => (SeatState::Idle, "üzgün"),
        Display::Mood(Mood::Angry) => (SeatState::Idle, "sinirli"),
        Display::Mood(Mood::Love) => (SeatState::Idle, "bayıldı"),
    }
}

fn rows(host: &RoomHost, count: usize) -> Vec<RoomRow> {
    let room = host.room();
    let messages = room.recent(count);
    let released: BTreeMap<u64, &Handoff> =
        room.handoffs().iter().filter_map(|job| Some((job.message_seq?, job))).collect();
    let mut children: BTreeMap<u64, Vec<&ade_room::Child>> = BTreeMap::new();
    for child in room.children() {
        if let Some(after) = host.child_after(child.id) {
            children.entry(after).or_default().push(child);
        }
    }
    let marks = read_marks(room, messages);

    let mut out = Vec::with_capacity(messages.len() + 8);
    let add_children = |out: &mut Vec<RoomRow>, after: u64| {
        for child in children.get(&after).into_iter().flatten() {
            out.push(child_row(host, child));
        }
    };
    if messages.is_empty() {
        add_children(&mut out, 0);
    }
    for message in messages {
        match released.get(&message.seq) {
            Some(job) => out.push(job_row(host, job)),
            None => out.push(message_row(host, message)),
        }
        add_children(&mut out, message.seq);
        if let Some(names) = marks.get(&message.seq) {
            out.push(RoomRow::ReadUpTo(format!("{} buraya kadar okudu", and_list(names))));
        }
    }
    let waiting = room.handoffs().iter().filter(|job| job.state == HandoffState::WaitingOwner);
    out.extend(waiting.map(|job| job_row(host, job)));
    out
}

/// Where the agents that only read when tagged have stopped, if there is more to read.
fn read_marks<'a>(room: &'a Room, messages: &[Message]) -> BTreeMap<u64, Vec<&'a str>> {
    let mut marks: BTreeMap<u64, Vec<&str>> = BTreeMap::new();
    let tagged = room.seats().iter().filter(|s| s.kind != SeatKind::Human && s.mode == WriteMode::Tagged);
    for seat in tagged {
        let unread = messages.iter().position(|m| m.seq > seat.cursor && m.from != seat.id && !m.withdrawn);
        // Its own messages do not count as unread, so the line stands below them.
        let above = unread.and_then(|at| messages.get(at.checked_sub(1)?));
        if let Some(last) = above.filter(|_| seat.cursor > 0) {
            marks.entry(last.seq).or_default().push(&seat.name);
        }
    }
    marks
}

fn message_row(host: &RoomHost, message: &Message) -> RoomRow {
    let room = host.room();
    let seat = room.seat(message.from);
    let mut note = Vec::new();
    if let Some(asker) = &message.asked_by {
        note.push(format!("isteyen: {asker}"));
    }
    match host.read_for(message.seq) {
        0 | 1 => {}
        n => note.push(format!("{n} mesaj okudu")),
    }
    RoomRow::Message {
        seq: message.seq,
        from: message.from.0,
        who: avatar(host, message.from),
        name: seat.map_or_else(|| message.from_name.clone(), |s| s.name.clone()),
        mine: seat.is_some_and(|s| s.owner == host.me() && s.kind == SeatKind::Human),
        note: note.join(" · "),
        blocks: with_tags(room, markdown_blocks(&message.text)),
    }
}

fn job_row(host: &RoomHost, job: &Handoff) -> RoomRow {
    let (state, tone) = match job.state {
        HandoffState::WaitingOwner => ("izin bekliyor", RowTone::Waiting),
        HandoffState::Offered => ("sırada", RowTone::Quiet),
        HandoffState::Working => ("yapılıyor", RowTone::Quiet),
        HandoffState::Done => ("bitti", RowTone::Good),
        HandoffState::Failed => ("olmadı", RowTone::Bad),
        HandoffState::Declined => ("geri çevrildi", RowTone::Bad),
        HandoffState::Cancelled => ("geri alındı", RowTone::Quiet),
    };
    let room = host.room();
    RoomRow::Job {
        id: job.id,
        who: avatar(host, job.from),
        text: format!("{} → {}: {}", name(room, job.from), name(room, job.to), one_line(&job.title)),
        state: state.to_owned(),
        tone,
    }
}

fn child_row(host: &RoomHost, child: &ade_room::Child) -> RoomRow {
    let (state, tone) = match &child.result {
        None => ("çalışıyor", RowTone::Quiet),
        Some(Ok(_)) => ("bitti", RowTone::Good),
        Some(Err(_)) => ("olmadı", RowTone::Bad),
    };
    RoomRow::Child {
        id: child.id,
        who: Avatar::Agent(ui_agent(child.kind)),
        text: format!("{} · alt ajan: {}", name(host.room(), child.parent), one_line(&child.title)),
        state: state.to_owned(),
        tone,
    }
}

fn plan(host: &RoomHost) -> Option<PlanView> {
    let room = host.room();
    let plan = room.plan()?;
    let approved = room.plan_approved();
    let waits_for = room.plan_waits_for();
    let tasks = plan.tasks.iter().map(|task| {
        let (state, tone) = match task.state {
            TaskState::Done => ("bitti", RowTone::Good),
            _ if !approved => ("onay bekliyor", RowTone::Quiet),
            TaskState::Waiting => ("sırada", RowTone::Quiet),
            TaskState::Working => ("yapılıyor", RowTone::Quiet),
            TaskState::Review => ("incelemede", RowTone::Quiet),
            TaskState::Blocked => ("takıldı", RowTone::Bad),
            TaskState::NeedsReapproval => ("yeniden onay bekliyor", RowTone::Waiting),
        };
        TaskRow {
            id: task.id,
            who: avatar(host, task.draft.writer),
            title: one_line(&task.draft.title),
            state: state.to_owned(),
            tone,
        }
    });
    Some(PlanView {
        version: plan.version,
        approved,
        can_approve: waits_for.contains(&host.me()),
        waits_for: waits_for
            .into_iter()
            .filter_map(|p| room.human_seat(p))
            .map(|seat| name(room, seat).to_owned())
            .collect(),
        body: Arc::new(markdown_blocks(&plan.body)),
        tasks: tasks.collect(),
    })
}

/// The tag that is being typed at the caret: where it starts and its letters so far.
pub fn open_tag(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;
    let letters = before.get(start + 1..)?;
    let joined = before.get(..start)?.chars().next_back().is_some_and(char::is_alphanumeric);
    (!joined && letters.chars().all(is_name_char)).then_some((start, letters))
}

/// Nicknames that go on from `letters`, and `hepsi` for everybody.
pub fn suggestions(host: &RoomHost, letters: &str) -> Vec<(Avatar, String)> {
    let letters = fold_name(letters);
    let others = host.room().seats().iter().filter(|s| s.owner != host.me() || s.kind != SeatKind::Human);
    let mut found: Vec<(Avatar, String)> = others
        .filter(|s| fold_name(&s.name).starts_with(&letters))
        .map(|s| (avatar(host, s.id), s.name.clone()))
        .collect();
    let agents = host.room().seats().iter().filter(|s| s.kind != SeatKind::Human).count();
    if agents > 1 && "hepsi".starts_with(&letters) {
        found.truncate(MAX_SUGGESTIONS - 1);
        found.push((Avatar::Me, "hepsi".to_owned()));
    }
    found.truncate(MAX_SUGGESTIONS);
    found
}

/// Marks the tags of people who are in the room.
fn with_tags(room: &Room, blocks: Vec<MinisturBlock>) -> Vec<MinisturBlock> {
    let names: BTreeSet<String> = room.seats().iter().map(|s| fold_name(&s.name)).collect();
    let known = |tag: &Tag| match tag {
        Tag::All => true,
        Tag::Name(name) => names.contains(name),
    };
    let mark = |spans: Vec<StyledSpan>| {
        let mut out = Vec::with_capacity(spans.len());
        for span in spans {
            if !matches!(span.kind, SpanKind::Normal | SpanKind::Bold) {
                out.push(span);
                continue;
            }
            let mut done = 0;
            let mut push = |range: std::ops::Range<usize>, kind: SpanKind| {
                if let Some(text) = span.text.get(range).filter(|t| !t.is_empty()) {
                    out.push(StyledSpan { text: text.to_owned(), kind });
                }
            };
            for (range, _) in tag_spans(&span.text).into_iter().filter(|(_, tag)| known(tag)) {
                push(done..range.start, span.kind);
                done = range.end;
                push(range, SpanKind::Mint);
            }
            push(done..span.text.len(), span.kind);
        }
        out
    };
    blocks
        .into_iter()
        .map(|block| match block {
            MinisturBlock::Paragraph(spans) => MinisturBlock::Paragraph(mark(spans)),
            other => other,
        })
        .collect()
}

pub fn avatar(host: &RoomHost, seat: SeatId) -> Avatar {
    match host.room().seat(seat) {
        None => Avatar::Left,
        Some(seat) => match seat.kind {
            SeatKind::Agent(kind) => Avatar::Agent(ui_agent(kind)),
            SeatKind::Human if seat.owner == host.me() => Avatar::Me,
            SeatKind::Human => Avatar::Partner,
        },
    }
}

pub fn ui_agent(kind: AgentKind) -> UiAgent {
    match kind {
        AgentKind::Claude => UiAgent::Claude,
        AgentKind::Codex => UiAgent::Codex,
        AgentKind::Agy => UiAgent::Agy,
    }
}

pub fn program(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude",
        AgentKind::Codex => "Codex",
        AgentKind::Agy => "agy",
    }
}

fn owner_name<'a>(room: &'a Room, seat: &Seat) -> &'a str {
    room.human_seat(seat.owner).map_or("?", |owner| name(room, owner))
}

fn name(room: &Room, seat: SeatId) -> &str {
    room.seat(seat).map_or("(ayrıldı)", |s| s.name.as_str())
}

/// `Bıdık, Jöle ve Zilli`
fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [most @ .., last] => format!("{} ve {last}", most.join(", ")),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `2 Ocak` in local time.
pub fn day(epoch_ms: u64, tz_offset_secs: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık",
    ];
    let secs = i64::try_from(epoch_ms / 1000).unwrap_or(0) + tz_offset_secs;
    // Days of a year that starts on 1 March, so the leap day comes last.
    let z = secs.div_euclid(86_400) + 719_468;
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let name = usize::try_from((month + 2) % 12).ok().and_then(|m| MONTHS.get(m)).copied();
    format!("{day} {}", name.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        room_host::{SessionState, tests::temp_dir},
        room_text,
    };
    use ade_room::{Activity, RoomTool, ToolTask};
    use ade_sessions::SessionId;
    use std::path::PathBuf;

    const BIDIK: SessionId = SessionId(1);
    const ZILLI: SessionId = SessionId(2);

    struct Table {
        host: RoomHost,
        view: RoomView,
        dir: PathBuf,
        now: u64,
        bidik: SeatId,
        zilli: SeatId,
    }

    impl Table {
        fn new() -> Table {
            let dir = temp_dir("view");
            let mut host = RoomHost::create(&dir.join("rooms"), "Sipariş", "Efe", 0).unwrap();
            let bidik = host.add_agent(AgentKind::Claude, "Bıdık", &dir).unwrap();
            let zilli = host.add_agent(AgentKind::Codex, "Zilli", &dir).unwrap();
            host.bind(bidik, BIDIK);
            host.bind(zilli, ZILLI);
            let me = host.me();
            host.act(|room| room.confirm_permissions(me)).unwrap();
            let mut t = Table { host, view: RoomView::default(), dir, now: 0, bidik, zilli };
            t.pass();
            t
        }

        /// Both agents are idle and get what waits for them.
        fn pass(&mut self) {
            for _ in 0..40 {
                self.now += 1_000;
                let idle = |id| SessionState { id, activity: Activity::Idle, typing: false };
                self.host.tick(&[idle(BIDIK), idle(ZILLI)], self.now);
            }
        }

        fn say(&mut self, text: &str) {
            self.host.say(text, self.now).unwrap();
        }

        fn call(&mut self, who: SessionId, tool: RoomTool) {
            self.host.answer(who, tool, self.now).unwrap();
        }

        /// The conversation as short lines.
        fn lines(&mut self) -> Vec<String> {
            self.view.refresh(&self.host);
            self.view
                .rows
                .iter()
                .map(|row| match row {
                    RoomRow::Message { name, mine, note, blocks, .. } => {
                        let who = if *mine { "ben" } else { name.as_str() };
                        let note = if note.is_empty() { String::new() } else { format!(" ({note})") };
                        format!("{who}{note}: {}", text(blocks))
                    }
                    RoomRow::Job { text, state, .. } | RoomRow::Child { text, state, .. } => format!("{text} [{state}]"),
                    RoomRow::ReadUpTo(text) | RoomRow::Note(text) => format!("-- {text}"),
                })
                .collect()
        }

        fn shown(&self, seat: SeatId) -> SeatView {
            let quota = |kind| (kind == AgentKind::Claude).then_some(42);
            seats(&self.host, quota, self.now).into_iter().find(|s| s.id == seat.0).unwrap()
        }
    }

    impl Drop for Table {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Plain text with tags in square brackets.
    fn text(blocks: &[MinisturBlock]) -> String {
        let spans = blocks.iter().flat_map(|b| match b {
            MinisturBlock::Paragraph(spans) => spans.as_slice(),
            _ => &[],
        });
        spans.map(|s| if s.kind == SpanKind::Mint { format!("[{}]", s.text) } else { s.text.clone() }).collect()
    }

    #[test]
    fn the_conversation_shows_who_wrote_and_how_far_agents_have_read() {
        let mut t = Table::new();
        assert!(t.lines().is_empty());
        t.say("Giriş ekranını ben alayım.");
        t.say("@Bıdık planı çıkar, @yok biri değil");
        t.pass();
        t.call(BIDIK, RoomTool::Read);
        t.call(BIDIK, RoomTool::Say { text: "Tamam.".into() });
        assert_eq!(
            t.lines(),
            ["ben: Giriş ekranını ben alayım.", "ben: [@Bıdık] planı çıkar, @yok biri değil", "Bıdık (2 mesaj okudu): Tamam."],
            "its own message is no news for Bıdık, and Zilli has read nothing yet"
        );
        t.say("Token süresi 1 saat.");
        assert_eq!(
            t.lines()[2..],
            ["Bıdık (2 mesaj okudu): Tamam.", "-- Bıdık buraya kadar okudu", "ben: Token süresi 1 saat."]
        );
        assert!(!t.view.rows.iter().any(|r| matches!(r, RoomRow::ReadUpTo(s) if s.contains("Zilli"))));
        t.say("@Bıdık yaz bunu");
        t.pass();
        t.call(BIDIK, RoomTool::Read);
        t.call(BIDIK, RoomTool::Say { text: "Yazdım.".into() });
        assert_eq!(t.lines().last().unwrap(), "Bıdık (2 mesaj okudu): Yazdım.", "counted from its last message");
    }

    #[test]
    fn a_mark_stands_where_tagged_agents_stopped_reading() {
        let mut t = Table::new();
        t.say("@hepsi merhaba");
        t.pass();
        t.call(BIDIK, RoomTool::Read);
        t.call(ZILLI, RoomTool::Read);
        t.say("veritabanı Postgres olsun");
        assert_eq!(
            t.lines(),
            ["ben: [@hepsi] merhaba", "-- Bıdık ve Zilli buraya kadar okudu", "ben: veritabanı Postgres olsun"]
        );
        let me = t.host.me();
        let zilli = t.zilli;
        t.host.act(|room| room.set_mode(me, zilli, WriteMode::Free)).unwrap();
        assert_eq!(t.lines()[1], "-- Bıdık buraya kadar okudu");
        t.call(BIDIK, RoomTool::Read);
        t.call(BIDIK, RoomTool::Say { text: "Olur.".into() });
        assert_eq!(t.lines().last().unwrap(), "Bıdık: Olur.", "reading the one message it answers is no news");
    }

    #[test]
    fn a_job_that_was_taken_back_is_not_unread() {
        let mut t = Table::new();
        let task = ToolTask { title: "Giriş".into(), writer: "Bıdık".into(), reviewer: None, area: "src".into() };
        t.call(BIDIK, RoomTool::PlanPropose { body: "Plan".into(), tasks: vec![task] });
        let me = t.host.me();
        t.host.act(|room| room.approve_plan(me, 1)).unwrap();
        t.say("@Zilli hazır ol");
        t.pass();
        t.call(ZILLI, RoomTool::Read);
        let give = RoomTool::WorkGive { to: "Zilli".into(), task: 1, title: "test".into(), area: "src/t".into() };
        t.call(BIDIK, give);
        let marks = |t: &mut Table| t.lines().iter().filter(|l| l.contains("Zilli buraya kadar")).count();
        assert_eq!(marks(&mut t), 1);
        t.host.act(|room| room.cancel_handoff(me, 1)).unwrap();
        assert_eq!(marks(&mut t), 0);
    }

    #[test]
    fn rows_are_only_built_again_after_a_change() {
        let mut t = Table::new();
        t.say("bir");
        assert!(t.view.refresh(&t.host));
        let rows = t.view.rows.clone();
        t.pass();
        t.view.refresh(&t.host);
        let settled = t.view.rows.clone();
        t.pass();
        assert!(!t.view.refresh(&t.host));
        assert!(Arc::ptr_eq(&settled, &t.view.rows));
        t.say("iki");
        assert!(t.view.refresh(&t.host));
        assert!(!Arc::ptr_eq(&rows, &t.view.rows));
    }

    #[test]
    fn older_messages_come_in_pages() {
        let mut t = Table::new();
        for i in 0..PAGE + 5 {
            t.say(&format!("mesaj {i}"));
        }
        assert_eq!(t.lines().len(), PAGE);
        assert!(t.view.older);
        assert_eq!(t.lines()[0], "ben: mesaj 5");
        t.view.show_older();
        assert_eq!(t.lines().len(), PAGE + 5);
        assert!(!t.view.older);
        t.view.show_older();
        assert_eq!(t.lines().len(), PAGE + 5);
    }

    #[test]
    fn plan_jobs_and_sub_agents_are_visible() {
        let mut t = Table::new();
        t.view.refresh(&t.host);
        assert!(t.view.plan.is_none());
        let task = ToolTask { title: "Giriş ekranı".into(), writer: "Bıdık".into(), reviewer: None, area: "src".into() };
        t.call(BIDIK, RoomTool::PlanPropose { body: "# Plan\nKısa.".into(), tasks: vec![task] });
        t.view.refresh(&t.host);
        let plan = t.view.plan.clone().unwrap();
        assert_eq!((plan.version, plan.approved, plan.can_approve), (1, false, true));
        assert_eq!(plan.waits_for, ["Efe"]);
        assert_eq!((plan.tasks[0].who, plan.tasks[0].state.as_str()), (Avatar::Agent(UiAgent::Claude), "onay bekliyor"));
        let me_seat = t.host.room().human_seat(t.host.me()).unwrap();
        assert_eq!(t.shown(me_seat).state_text, "plan onayı bekliyor");

        let me = t.host.me();
        t.host.act(|room| room.approve_plan(me, 1)).unwrap();
        let give = RoomTool::WorkGive { to: "Zilli".into(), task: 1, title: "giriş\ntestleri".into(), area: "src/t".into() };
        t.call(BIDIK, give);
        assert_eq!(t.lines(), ["Bıdık → Zilli: giriş testleri [sırada]"], "the job stands for its message");
        assert!(t.view.plan.as_ref().is_some_and(|p| p.approved && !p.can_approve && p.tasks[0].state == "sırada"));
        t.call(ZILLI, RoomTool::WorkStart { job: 1 });
        assert_eq!(t.lines(), ["Bıdık → Zilli: giriş testleri [yapılıyor]"]);

        t.host.set_helpers(ZILLI, &[(AgentKind::Claude, "testleri çalıştır".into())]);
        t.say("nasıl gidiyor");
        let child = "Zilli · alt ajan: testleri çalıştır";
        assert_eq!(t.lines()[1..], [format!("{child} [çalışıyor]"), "ben: nasıl gidiyor".into()]);
        t.host.set_helpers(ZILLI, &[]);
        assert_eq!(t.lines()[1], format!("{child} [bitti]"));
    }

    #[test]
    fn seats_say_what_everybody_does() {
        let mut t = Table::new();
        let bidik = t.shown(t.bidik);
        assert_eq!((bidik.detail.as_str(), bidik.free, bidik.quota_used), ("Claude · senin", Some(false), Some(42)));
        assert_eq!((bidik.state, bidik.state_text.as_str()), (SeatState::Idle, "boşta"));
        assert_eq!(t.shown(t.zilli).quota_used, None);
        let asks = SessionState { id: BIDIK, activity: Activity::WaitingApproval, typing: false };
        t.now += 1_000;
        t.host.tick(&[asks], t.now);
        assert_eq!(t.shown(t.bidik).state, SeatState::Waiting);
        assert_eq!(t.shown(t.zilli).state, SeatState::Gone);
        assert_eq!(place(&t.host), "Bu bilgisayarda · 2 ajan");

        // Told three times and still not read.
        t.say("@Bıdık bak");
        t.pass();
        t.pass();
        assert_eq!(t.shown(t.bidik).state_text, "mesajları okumuyor");
        let me = t.host.me();
        let bidik = t.bidik;
        t.host.act(|room| room.remove_agent(me, bidik)).unwrap();
        assert_eq!(avatar(&t.host, bidik), Avatar::Left);
        assert_ne!(room_text::NOT_IN_ROOM, "");
    }

    #[test]
    fn a_tag_is_completed_while_it_is_typed() {
        let t = Table::new();
        assert_eq!(open_tag("selam @B", 8), Some((6, "B")));
        assert_eq!(open_tag("selam @B sonra", 8), Some((6, "B")));
        assert_eq!(open_tag("@", 1), Some((0, "")));
        for (text, cursor) in [("ali@b", 5), ("@Bıdık ", 9), ("selam", 5), ("@ş", 2)] {
            assert_eq!(open_tag(text, cursor), None, "{text:?}");
        }
        let names = |letters: &str| suggestions(&t.host, letters).into_iter().map(|(_, n)| n).collect::<Vec<_>>();
        assert_eq!(names(""), ["Bıdık", "Zilli", "hepsi"]);
        for letters in ["bi", "BI", "bı", "Bİ"] {
            assert_eq!(names(letters), ["Bıdık"], "{letters}");
        }
        assert_eq!(names("HE"), ["hepsi"]);
        assert!(names("x").is_empty());
    }

    #[test]
    fn days_are_written_out() {
        assert_eq!(day(0, 0), "1 Ocak");
        assert_eq!(day(0, -3_600), "31 Aralık");
        assert_eq!(day(951_782_400_000, 0), "29 Şubat");
        assert_eq!(day(951_868_800_000, 0), "1 Mart");
        assert_eq!(day(1_798_927_200_000, 3 * 3_600), "3 Ocak");
    }
}
