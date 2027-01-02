//! Runs one open room: ties its agents to sessions, decides who is woken and answers their tools.
//!
//! The rules live in `ade-room`. This adds what they need from outside: the clock, what each
//! session is doing, and the disk. It never touches a terminal; [`RoomHost::tick`] names the
//! sessions that get the fixed wake line.
#![allow(dead_code)] // wired up with the room screen

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ade_room::{
    Activity, AgentEvent, AgentKind, FolderState, HandoffState, PersonId, ProjectCard, Room, RoomError, RoomTool,
    SeatId, SeatKind, TaskDraft, TaskState, ToolTask, Work, fold_name,
};
use ade_sessions::SessionId;

use crate::{
    room_files::{Meta, RoomFiles, SeatMeta},
    room_text,
};

/// How long a change waits for more changes before it is saved.
const SAVE_AFTER_MS: u64 = 2_000;
/// How long an agent must look idle before its turn counts as over; the status can flicker.
const IDLE_SETTLE_MS: u64 = 1_500;
/// How long a woken agent may take to show that it works.
const START_GRACE_MS: u64 = 20_000;
/// How often an agent is told about messages it does not read.
const MAX_TOLD: u8 = 3;
const MAX_ROOM_NAME_CHARS: usize = 60;

/// What a running session is doing. The room takes one that is missing as absent.
#[derive(Clone, Copy, Debug)]
pub struct SessionState {
    pub id: SessionId,
    pub activity: Activity,
    /// Something is on its way into its terminal, such as the wake line.
    pub typing: bool,
}

#[derive(Debug, Default)]
struct Link {
    folder: PathBuf,
    resume: Option<String>,
    session: Option<SessionId>,
    activity: Activity,
    idle_since: Option<u64>,
    typing: bool,
    rules_told: bool,
    told: Option<Told>,
    /// Running sub-agents and their numbers in the room.
    helpers: Vec<(AgentKind, String, u32)>,
    /// Messages read since it last wrote.
    just_read: usize,
}

/// The wake an agent was last told about.
#[derive(Debug)]
struct Told {
    upto: u64,
    /// Where its reading stood then. Reading on starts the count again.
    cursor: u64,
    times: u8,
    since_ms: u64,
    started: bool,
}

pub struct RoomHost {
    files: RoomFiles,
    name: String,
    room: Room,
    me: PersonId,
    links: BTreeMap<SeatId, Link>,
    dirty_since: Option<u64>,
    now_ms: u64,
    revision: u64,
    /// How many messages were read for an answer, by the number of the answer.
    read_for: BTreeMap<u64, usize>,
    /// The last message when a sub-agent started, by its number.
    child_after: BTreeMap<u32, u64>,
}

impl RoomHost {
    /// Opens a new room with `me` as its first person.
    pub fn create(dir: &Path, name: &str, me: &str, now_ms: u64) -> Result<RoomHost, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_ROOM_NAME_CHARS || name.chars().any(char::is_control) {
            return Err(format!("Oda adı 1 ile {MAX_ROOM_NAME_CHARS} karakter arasında olmalı."));
        }
        if !ade_room::valid_name(me) {
            return Err(room_text::error(RoomError::BadName).to_owned());
        }
        let (room, me) = Room::new(me);
        Ok(RoomHost {
            files: RoomFiles::create(dir)?,
            name: name.to_owned(),
            room,
            me,
            links: BTreeMap::new(),
            dirty_since: Some(now_ms),
            now_ms,
            revision: 0,
            read_for: BTreeMap::new(),
            child_after: BTreeMap::new(),
        })
    }

    /// Opens a saved room. Its agents are absent until their sessions are bound again.
    pub fn open(dir: &Path, id: &str, now_ms: u64) -> Result<RoomHost, String> {
        let (files, room, meta) = RoomFiles::open(dir, id)?;
        let me = room.host();
        let mine = room.seats().iter().filter(|s| s.owner == me && s.kind != SeatKind::Human);
        let links = mine
            .map(|seat| {
                let saved = meta.seats.iter().find(|s| s.seat == seat.id);
                let link = saved.map_or_else(Link::default, |s| Link {
                    folder: s.folder.clone(),
                    resume: s.resume.clone(),
                    ..Link::default()
                });
                (seat.id, link)
            })
            .collect();
        let mut host = RoomHost {
            files,
            name: meta.name,
            room,
            me,
            links,
            dirty_since: None,
            now_ms,
            revision: 0,
            read_for: BTreeMap::new(),
            child_after: BTreeMap::new(),
        };
        host.check_folders();
        Ok(host)
    }

    pub fn id(&self) -> &str {
        self.files.id()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn me(&self) -> PersonId {
        self.me
    }

    pub fn my_name(&self) -> &str {
        let seat = self.room.human_seat(self.me).and_then(|id| self.room.seat(id));
        seat.map_or("", |s| s.name.as_str())
    }

    /// Grows with every change that can be seen in the conversation or the plan.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// How many messages the sender of message `seq` had read for it. Known while the room stays
    /// open.
    pub fn read_for(&self, seq: u64) -> usize {
        self.read_for.get(&seq).copied().unwrap_or(0)
    }

    /// The message after which sub-agent `child` started. Known while the room stays open.
    pub fn child_after(&self, child: u32) -> Option<u64> {
        self.child_after.get(&child).copied()
    }

    /// Whether the room could not be saved. It is tried again.
    pub fn save_failing(&self) -> bool {
        self.files.failing()
    }

    /// Adds an agent of this computer that works in `folder`.
    pub fn add_agent(&mut self, kind: AgentKind, nick: &str, folder: &Path) -> Result<SeatId, String> {
        if !folder.is_dir() {
            return Err("Bu klasör bulunamadı.".to_owned());
        }
        // agy finds the room through a file in its folder, so that file can name one seat only.
        let same_folder = |l: &Link| l.folder == folder;
        let taken = self.links.iter().any(|(id, l)| same_folder(l) && self.kind(*id) == Some(AgentKind::Agy));
        if kind == AgentKind::Agy && taken {
            return Err("Bu klasörde zaten bir agy var.".to_owned());
        }
        let me = self.me;
        let seat = self.act(|room| room.add_agent(me, kind, nick))?;
        self.links.insert(seat, Link { folder: folder.to_owned(), ..Link::default() });
        if self.room.project().is_none() {
            let repo = folder.file_name().map_or_else(|| "proje".into(), |n| n.to_string_lossy());
            let card = ProjectCard {
                repo: repo.chars().take(100).collect(),
                main_branch: current_branch(folder).unwrap_or_else(|| "main".to_owned()),
                main_protected: None,
            };
            let _ = self.room.set_project(me, card);
        }
        self.check_folders();
        Ok(seat)
    }

    /// Changes the room for the person at this computer.
    pub fn act<T>(&mut self, change: impl FnOnce(&mut Room) -> Result<T, RoomError>) -> Result<T, String> {
        let was_approved = self.room.plan_approved();
        let result = change(&mut self.room).map_err(|e| room_text::error(e).to_owned())?;
        if !was_approved && self.room.plan_approved() {
            for seat in self.links.keys() {
                let _ = self.room.agent_event(*seat, AgentEvent::PlanApproved, self.now_ms);
            }
        }
        let room = &self.room;
        self.links.retain(|seat, _| room.seat(*seat).is_some());
        self.touch();
        Ok(result)
    }

    /// Writes a message of the person at this computer.
    pub fn say(&mut self, text: &str, now_ms: u64) -> Result<u64, String> {
        let me = self.room.human_seat(self.me).ok_or(room_text::NOT_IN_ROOM)?;
        self.act(|room| room.post(me, text, now_ms))
    }

    /// Lets `session` speak for `seat`.
    pub fn bind(&mut self, seat: SeatId, session: SessionId) {
        self.unbind(session);
        if let Some(link) = self.links.get_mut(&seat) {
            link.session = Some(session);
            link.rules_told = false;
            link.told = None;
        }
    }

    pub fn unbind(&mut self, session: SessionId) {
        for link in self.links.values_mut().filter(|l| l.session == Some(session)) {
            link.session = None;
        }
    }

    /// The seats that have a session.
    pub fn sessions(&self) -> impl Iterator<Item = (SeatId, SessionId)> + '_ {
        self.links.iter().filter_map(|(seat, l)| Some((*seat, l.session?)))
    }

    pub fn session(&self, seat: SeatId) -> Option<SessionId> {
        self.links.get(&seat)?.session
    }

    pub fn seat(&self, session: SessionId) -> Option<SeatId> {
        self.links.iter().find(|(_, l)| l.session == Some(session)).map(|(seat, _)| *seat)
    }

    pub fn folder(&self, seat: SeatId) -> Option<&Path> {
        self.links.get(&seat).map(|l| l.folder.as_path())
    }

    pub fn resume(&self, seat: SeatId) -> Option<&str> {
        self.links.get(&seat)?.resume.as_deref()
    }

    /// Remembers the conversation an agent is in, to go on with it when the room opens again.
    pub fn set_resume(&mut self, session: SessionId, resume: &str) {
        let link = self.links.values_mut().find(|l| l.session == Some(session));
        if let Some(link) = link.filter(|l| l.resume.as_deref() != Some(resume)) {
            link.resume = Some(resume.to_owned());
            self.touch();
        }
    }

    /// Whether `seat` was told about its messages several times and still has not read them.
    pub fn ignores_messages(&self, seat: SeatId) -> bool {
        self.links.get(&seat).is_some_and(|l| {
            l.activity == Activity::Idle && l.told.as_ref().is_some_and(|t| t.times >= MAX_TOLD)
        }) && self.room.unread_wake(seat).is_some()
    }

    /// Follows the sessions and returns those that must get the wake line now.
    pub fn tick(&mut self, sessions: &[SessionState], now_ms: u64) -> Vec<SessionId> {
        self.now_ms = now_ms;
        for seat in self.links.keys().copied().collect::<Vec<_>>() {
            self.follow(seat, sessions);
        }

        let mut wake: Vec<SeatId> = self.room.poll_wakes(now_ms).into_iter().map(|w| w.seat).collect();
        if !wake.is_empty() {
            self.touch();
        }
        if self.room.permissions_confirmed(self.me) && !self.room.paused_for_humans() {
            let unread = self.links.iter().filter(|(seat, l)| {
                l.activity == Activity::Idle
                    && !wake.contains(seat)
                    && self.room.unread_wake(**seat).is_some_and(|upto| times_told(l, upto, self.cursor(**seat)) < MAX_TOLD)
            });
            let again: Vec<SeatId> = unread.map(|(seat, _)| *seat).collect();
            wake.extend(again);
        }
        let told = wake.into_iter().filter_map(|seat| self.tell(seat)).collect();

        if self.dirty_since.is_some_and(|since| now_ms.saturating_sub(since) >= SAVE_AFTER_MS || now_ms < since) {
            self.save();
        }
        told
    }

    /// When [`RoomHost::tick`] has something to do even if no session changes.
    pub fn next_due(&self) -> Option<u64> {
        let save = self.dirty_since.map(|since| since + SAVE_AFTER_MS);
        let quiet = self.room.quiet_at().filter(|at| {
            *at > self.now_ms && self.room.permissions_confirmed(self.me) && !self.room.paused_for_humans()
        });
        let links = self.links.values().filter(|l| l.session.is_some() && !l.typing).filter_map(|l| {
            let idle = l.idle_since?;
            let settled = idle + IDLE_SETTLE_MS;
            let started = l.told.as_ref().filter(|t| !t.started).map(|t| t.since_ms + START_GRACE_MS);
            (l.activity != Activity::Idle).then(|| settled.max(started.unwrap_or(0)))
        });
        let mood = self.room.next_mood_end(self.now_ms);
        links.chain(save).chain(quiet).chain(mood).min()
    }

    /// Takes over what a seat's session is doing.
    fn follow(&mut self, seat: SeatId, sessions: &[SessionState]) {
        let now = self.now_ms;
        let Some(link) = self.links.get_mut(&seat) else {
            return;
        };
        let state = link.session.and_then(|id| sessions.iter().find(|s| s.id == id));
        let mut next = state.map_or(Activity::Absent, |s| s.activity);
        let typing = state.is_some_and(|s| s.typing);
        link.typing = typing;
        if let Some(told) = &mut link.told {
            if typing || now < told.since_ms {
                told.since_ms = now;
            } else if next == Activity::Busy {
                told.started = true;
            }
        }
        if next == Activity::Idle {
            let since = link.idle_since.filter(|since| *since <= now).unwrap_or(now);
            link.idle_since = Some(since);
            let starting = link.told.as_ref().is_some_and(|t| !t.started && now - t.since_ms < START_GRACE_MS);
            let settled = now - since >= IDLE_SETTLE_MS;
            if typing || starting || (!settled && link.activity != Activity::Absent && link.activity != Activity::Idle) {
                next = Activity::Busy;
            }
        } else {
            link.idle_since = None;
        }
        if next == link.activity {
            return;
        }
        let before = std::mem::replace(&mut link.activity, next);
        if next == Activity::Absent {
            link.helpers.clear();
            link.told = None;
        }
        let _ = self.room.set_activity(seat, next);
        let work = if next == Activity::Busy { Work::Thinking } else { Work::None };
        let _ = self.room.set_work(seat, work);
        if next == Activity::Idle && before != Activity::Absent {
            let _ = self.room.end_turn(seat);
        }
    }

    /// Notes that `seat` gets the wake line and returns its session.
    fn tell(&mut self, seat: SeatId) -> Option<SessionId> {
        let upto = self.room.unread_wake(seat)?;
        let cursor = self.cursor(seat);
        let link = self.links.get_mut(&seat)?;
        let session = link.session?;
        let times = times_told(link, upto, cursor) + 1;
        link.told = Some(Told { upto, cursor, times, since_ms: self.now_ms, started: false });
        link.activity = Activity::Busy;
        let _ = self.room.set_activity(seat, Activity::Busy);
        Some(session)
    }

    fn cursor(&self, seat: SeatId) -> u64 {
        self.room.seat(seat).map_or(0, |s| s.cursor)
    }

    fn kind(&self, seat: SeatId) -> Option<AgentKind> {
        match self.room.seat(seat)?.kind {
            SeatKind::Agent(kind) => Some(kind),
            SeatKind::Human => None,
        }
    }

    /// Shows the sub-agents that run under `session`, each with its short title.
    pub fn set_helpers(&mut self, session: SessionId, running: &[(AgentKind, String)]) {
        let Some(seat) = self.seat(session) else {
            return;
        };
        let Some(link) = self.links.get_mut(&seat) else {
            return;
        };
        let mut left: Vec<&(AgentKind, String)> = running.iter().collect();
        let mut changed = false;
        let room = &mut self.room;
        link.helpers.retain(|(kind, title, id)| {
            if let Some(at) = left.iter().position(|(k, t)| k == kind && t == title) {
                left.remove(at);
                return true;
            }
            let _ = room.child_finished(*id, Ok("Bitti".to_owned()));
            changed = true;
            false
        });
        let last = room.recent(1).first().map_or(0, |m| m.seq);
        for (kind, title) in left {
            if let Ok(id) = room.child_started(seat, *kind, title) {
                self.child_after.insert(id, last);
                link.helpers.push((*kind, title.clone(), id));
                changed = true;
            }
        }
        if changed {
            self.touch();
        }
    }

    /// Answers a tool call of the agent in `session`.
    pub fn answer(&mut self, session: SessionId, tool: RoomTool, now_ms: u64) -> Result<String, String> {
        self.now_ms = now_ms;
        let seat = self.seat(session).ok_or(room_text::NOT_IN_ROOM)?;
        if let Some(link) = self.links.get_mut(&seat) {
            // It works, whatever its screen looks like.
            link.idle_since = None;
            if let Some(told) = &mut link.told {
                told.started = true;
            }
        }
        match tool {
            RoomTool::Status => Ok(room_text::status(&self.room, seat, &self.name)),
            RoomTool::PlanRead => Ok(room_text::plan(&self.room)),
            RoomTool::Read => {
                let page = self.act(|room| room.read(seat))?;
                let first = self.links.get_mut(&seat).is_some_and(|l| {
                    l.just_read += page.messages.len();
                    !page.messages.is_empty() && !std::mem::replace(&mut l.rules_told, true)
                });
                Ok(room_text::page(&self.room, seat, &page, first))
            }
            RoomTool::Say { text } => {
                let seq = self.act(|room| room.post(seat, &text, now_ms))?;
                let read = self.links.get_mut(&seat).map_or(0, |l| std::mem::take(&mut l.just_read));
                if read > 0 {
                    self.read_for.insert(seq, read);
                }
                let mut out = format!("Gönderildi (#{seq}).");
                if self.room.paused_for_humans() {
                    out.push_str(" Ajanlar art arda çok yazdı; bir insan yazana kadar kimse uyandırılmayacak.");
                }
                Ok(out)
            }
            RoomTool::Pass if self.room.unread_wake(seat).is_some() => {
                Err("Okunmamış mesajın var: önce room_read çağır.".to_owned())
            }
            RoomTool::Pass => Ok("Tamam, bu sefer bir şey yazmadın.".to_owned()),
            RoomTool::PlanPropose { body, tasks } => {
                let tasks = tasks.into_iter().map(|t| self.draft(t)).collect::<Result<Vec<_>, _>>()?;
                let version = self.act(|room| room.propose_plan(seat, &body, tasks))?;
                Ok(format!("Plan sürüm {version} önerildi. İnsanların onayı bekleniyor."))
            }
            RoomTool::TaskUpdate { task, state, note } => {
                self.act(|room| room.update_task(seat, task, state, &note))?;
                if state == TaskState::Done {
                    let _ = self.room.agent_event(seat, AgentEvent::TaskDone, now_ms);
                }
                Ok(format!("Görev {task} güncellendi."))
            }
            RoomTool::WorkGive { to, task, title, area } => {
                let to_seat = self.named(&to)?;
                let job = self.act(|room| room.give_work(seat, to_seat, task, &title, &area, now_ms))?;
                let waits = self.room.handoffs().iter().any(|h| h.id == job && h.state == HandoffState::WaitingOwner);
                Ok(if waits {
                    format!("İş {job} hazır. {to} alabilsin diye sahibinin izni bekleniyor.")
                } else {
                    format!("İş {job}, {to} adlı ajana verildi. Bitince odaya yazılır.")
                })
            }
            RoomTool::WorkStart { job } => {
                self.act(|room| room.start_handoff(seat, job))?;
                Ok(format!("İş {job} sende, başlayabilirsin."))
            }
            RoomTool::WorkFinish { job, done, result } => {
                let result = if done { Ok(result) } else { Err(result) };
                self.act(|room| room.finish_handoff(seat, job, result, now_ms))?;
                Ok(format!("İş {job} kapandı, sonucu veren ajana bildirildi."))
            }
            RoomTool::WorkDecline { job, reason } => {
                self.act(|room| room.decline_handoff(seat, job, &reason, now_ms))?;
                Ok(format!("İş {job} geri çevrildi."))
            }
            RoomTool::Mood { mood } => {
                self.act(|room| room.set_mood(seat, mood, now_ms))?;
                Ok("Tepkin gösteriliyor.".to_owned())
            }
        }
    }

    fn named(&self, name: &str) -> Result<SeatId, String> {
        let folded = fold_name(name);
        let seat = self.room.seats().iter().find(|s| fold_name(&s.name) == folded);
        seat.map(|s| s.id).ok_or_else(|| room_text::no_such_name(&self.room, name))
    }

    fn draft(&self, task: ToolTask) -> Result<TaskDraft, String> {
        Ok(TaskDraft {
            title: task.title,
            writer: self.named(&task.writer)?,
            reviewer: task.reviewer.map(|r| self.named(&r)).transpose()?,
            area: task.area,
        })
    }

    /// Everybody in the room works on this computer, so the folders only have to be there.
    fn check_folders(&mut self) {
        let ready = self.links.values().all(|l| l.folder.is_dir());
        let state = if ready { FolderState::Ready } else { FolderState::Problem };
        let _ = self.room.set_folder(self.me, state);
    }

    fn touch(&mut self) {
        self.dirty_since.get_or_insert(self.now_ms);
        self.revision += 1;
    }

    fn save(&mut self) {
        let seats = self.links.iter().map(|(seat, l)| SeatMeta {
            seat: *seat,
            folder: l.folder.clone(),
            resume: l.resume.clone(),
        });
        let meta = Meta {
            name: self.name.clone(),
            my_name: self.my_name().to_owned(),
            saved_ms: self.now_ms,
            seats: seats.collect(),
        };
        self.files.save(&self.room, &meta);
        self.dirty_since = None;
    }
}

impl Drop for RoomHost {
    fn drop(&mut self) {
        if self.dirty_since.is_some() {
            self.save();
        }
    }
}

fn times_told(link: &Link, upto: u64, cursor: u64) -> u8 {
    let told = link.told.as_ref().filter(|t| t.upto == upto && t.cursor == cursor);
    told.map_or(0, |t| t.times)
}

fn current_branch(folder: &Path) -> Option<String> {
    let head = std::fs::read_to_string(folder.join(".git").join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    (!branch.is_empty() && branch.len() <= 200).then(|| branch.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ade_room::WriteMode;
    use Activity::{Busy, Idle, WaitingApproval};

    /// A new empty folder for one test.
    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("miny-room-{name}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const CLAUDE: SessionId = SessionId(1);
    const AGY: SessionId = SessionId(2);

    /// A room of one person with Claude "Bıdık" and agy "Zilli", both idle.
    struct Desk {
        host: RoomHost,
        dir: PathBuf,
        now: u64,
        doing: [Activity; 2],
        typing: [bool; 2],
        bidik: SeatId,
        zilli: SeatId,
    }

    impl Desk {
        fn new(name: &str) -> Desk {
            let dir = temp_dir(name);
            let work = dir.join("proje");
            std::fs::create_dir_all(&work).unwrap();
            let mut host = RoomHost::create(&dir.join("rooms"), "Deneme", "Efe", 1_000).unwrap();
            let bidik = host.add_agent(AgentKind::Claude, "Bıdık", &work).unwrap();
            let zilli = host.add_agent(AgentKind::Agy, "Zilli", &work).unwrap();
            host.bind(bidik, CLAUDE);
            host.bind(zilli, AGY);
            let me = host.me();
            host.act(|room| room.confirm_permissions(me)).unwrap();
            let mut desk =
                Desk { host, dir, now: 1_000, doing: [Idle; 2], typing: [false; 2], bidik, zilli };
            assert!(desk.pass(0).is_empty());
            desk
        }

        /// Lets time pass and returns who got the wake line.
        fn pass(&mut self, ms: u64) -> Vec<SessionId> {
            self.now += ms;
            let sessions = [CLAUDE, AGY].map(|id| {
                let at = usize::from(id == AGY);
                SessionState { id, activity: self.doing[at], typing: self.typing[at] }
            });
            self.host.tick(&sessions, self.now)
        }

        fn say(&mut self, text: &str) {
            self.host.say(text, self.now).unwrap();
        }

        fn ask(&mut self, session: SessionId, tool: RoomTool) -> Result<String, String> {
            self.host.answer(session, tool, self.now)
        }

        /// The agent works for a while, answers with `text` if given, and is idle again.
        fn turn(&mut self, session: SessionId, text: Option<&str>) -> (String, Vec<SessionId>) {
            let at = usize::from(session == AGY);
            self.doing[at] = Busy;
            let mut woken = self.pass(1_000);
            let read = self.ask(session, RoomTool::Read).unwrap();
            if let Some(text) = text {
                self.ask(session, RoomTool::Say { text: text.into() }).unwrap();
            }
            self.doing[at] = Idle;
            woken.extend(self.pass(1_000));
            woken.extend(self.pass(IDLE_SETTLE_MS));
            (read, woken)
        }

        fn free(&mut self, seat: SeatId) {
            let me = self.host.me();
            self.host.act(|room| room.set_mode(me, seat, WriteMode::Free)).unwrap();
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn tagged_agent_gets_three_messages_then_only_the_new_ones() {
        let mut d = Desk::new("tagged");
        d.say("bir");
        d.say("iki");
        assert!(d.pass(60_000).is_empty());
        d.say("@Bıdık üç");
        assert_eq!(d.pass(10), [CLAUDE]);
        let (read, woken) = d.turn(CLAUDE, Some("gördüm"));
        for part in ["Oda kuralları", "> bir", "> iki", "> @Bıdık üç", "#1 Efe (insan, sahibin):", "#3 Efe (insan, sahibin), sana:", "Hepsi bu."] {
            assert!(read.contains(part), "{part}: {read}");
        }
        assert!(woken.is_empty());
        d.say("@bıdık dört");
        assert_eq!(d.pass(10), [CLAUDE]);
        let (read, _) = d.turn(CLAUDE, None);
        assert!(read.contains("> @bıdık dört"));
        assert!(!read.contains("> @Bıdık üç") && !read.contains("Oda kuralları"), "{read}");
        assert_eq!(d.ask(CLAUDE, RoomTool::Read).unwrap(), "Yeni mesaj yok.");
    }

    #[test]
    fn free_agent_wakes_once_for_four_messages_and_may_pass() {
        let mut d = Desk::new("free");
        d.free(d.bidik);
        for text in ["a", "b", "c", "d"] {
            d.say(text);
            assert!(d.pass(3_000).is_empty());
        }
        let due = d.host.next_due().unwrap();
        assert!(due > d.now);
        assert_eq!(d.pass(5_000), [CLAUDE]);
        d.doing[0] = Busy;
        d.pass(100);
        assert!(d.ask(CLAUDE, RoomTool::Pass).unwrap_err().contains("room_read"));
        d.ask(CLAUDE, RoomTool::Read).unwrap();
        assert!(d.ask(CLAUDE, RoomTool::Pass).is_ok());
        d.doing[0] = Idle;
        assert!(d.pass(100).is_empty());
        assert!(d.pass(600_000).is_empty());
        assert_eq!(d.host.room().recent(10).len(), 4);
    }

    #[test]
    fn two_agents_stop_after_six_and_ask() {
        let mut d = Desk::new("chain");
        d.say("@Bıdık @Zilli tartışın");
        let mut next = d.pass(10);
        assert_eq!(next, [CLAUDE, AGY]);
        let mut turns = 0;
        while let Some(session) = next.pop() {
            turns += 1;
            assert!(turns < 20, "they never stop");
            let text = if session == CLAUDE { "@Zilli bence hayır" } else { "@Bıdık bence evet" };
            next.extend(d.turn(session, Some(text)).1);
        }
        assert!(d.host.room().paused_for_humans());
        // The last one may already have been woken when the sixth message came.
        let written = d.host.room().recent(50).len();
        assert!((7..=8).contains(&written), "{written}");
        assert!(d.pass(600_000).is_empty());
        let me = d.host.me();
        d.host.act(|room| room.resume_agents(me)).unwrap();
        assert!(!d.pass(10).is_empty());
    }

    #[test]
    fn an_agent_that_never_reads_is_woken_at_most_three_times() {
        let mut d = Desk::new("deaf");
        d.say("@Zilli bak");
        let mut wakes = 0;
        for _ in 0..400 {
            // It works for a moment after each wake line, but does not read.
            if d.pass(1_000).contains(&AGY) {
                wakes += 1;
                assert!(!d.host.ignores_messages(d.zilli));
                d.doing[1] = Busy;
                d.pass(500);
                d.doing[1] = Idle;
            }
        }
        assert_eq!(wakes, 3);
        assert!(d.host.ignores_messages(d.zilli));
        d.say("@Zilli bir daha");
        assert_eq!(d.pass(10), [AGY]);
        d.turn(AGY, None);
        assert!(!d.host.ignores_messages(d.zilli));
        assert!(d.pass(600_000).is_empty());
    }

    #[test]
    fn a_long_backlog_is_read_over_several_turns() {
        let mut d = Desk::new("backlog");
        for i in 0..9 {
            d.say(&format!("{i}{}", "x".repeat(12_000)));
        }
        d.say("@Zilli hepsini oku");
        // Two messages fit a page, and it reads one page per turn. Each turn gets further, so the
        // limit for agents that do not read does not apply.
        let mut woken = d.pass(10);
        let mut pages = 0;
        while woken == [AGY] {
            pages += 1;
            let (read, next) = d.turn(AGY, None);
            assert_eq!(read.contains("Devamı var"), pages < 5, "page {pages}");
            woken = next;
        }
        assert_eq!(pages, 5);
        assert!(d.pass(600_000).is_empty());
    }

    #[test]
    fn a_wake_line_that_cannot_be_typed_yet_does_not_count_as_ignored() {
        let mut d = Desk::new("typing");
        d.say("@Bıdık bak");
        assert_eq!(d.pass(10), [CLAUDE]);
        // The model holds the line back, for example while the user types something.
        d.typing[0] = true;
        for _ in 0..100 {
            assert!(d.pass(10_000).is_empty());
        }
        assert!(d.host.next_due().is_none_or(|due| due > d.now), "the main loop must not spin");
        d.typing[0] = false;
        assert!(d.pass(START_GRACE_MS - 1).is_empty());
        let (read, woken) = d.turn(CLAUDE, None);
        assert!(read.contains("> @Bıdık bak"));
        assert!(woken.is_empty() && d.pass(600_000).is_empty());
    }

    #[test]
    fn nobody_is_woken_while_busy_asking_or_before_the_permissions_are_answered() {
        let mut d = Desk::new("busy");
        d.doing = [Busy, WaitingApproval];
        d.pass(10);
        d.say("@hepsi selam");
        assert!(d.pass(600_000).is_empty());
        d.doing = [Idle, Idle];
        // A short gap between two steps is not the end of a turn.
        assert_eq!(d.pass(10), []);
        d.doing[0] = Busy;
        d.pass(10);
        assert_eq!(d.pass(IDLE_SETTLE_MS), [AGY]);
        d.doing[0] = Idle;
        d.pass(10);
        assert_eq!(d.pass(IDLE_SETTLE_MS), [CLAUDE]);

        let mut d = Desk::new("closed");
        d.pass(SAVE_AFTER_MS);
        let (rooms, id) = (d.dir.join("rooms"), d.host.id().to_owned());
        d.say("@Zilli selam");
        let old = std::mem::replace(&mut d.host, RoomHost::create(&rooms, "x", "Efe", 0).unwrap());
        drop(old);
        d.host = RoomHost::open(&rooms, &id, d.now).unwrap();
        d.host.bind(d.zilli, AGY);
        assert!(d.pass(10).is_empty() && d.pass(600_000).is_empty());
        let me = d.host.me();
        d.host.act(|room| room.confirm_permissions(me)).unwrap();
        assert_eq!(d.pass(10), [AGY]);
    }

    #[test]
    fn a_message_of_the_user_on_its_way_holds_the_wake_back() {
        let mut d = Desk::new("own");
        d.typing[0] = true;
        d.pass(60_000);
        d.say("@Bıdık bak");
        assert!(d.pass(10).is_empty());
        assert!(d.host.next_due().is_none_or(|due| due > d.now), "the main loop must not spin");
        d.typing[0] = false;
        assert_eq!(d.pass(10), [CLAUDE]);
    }

    #[test]
    fn a_busy_free_agent_does_not_keep_the_main_loop_awake() {
        let mut d = Desk::new("spin");
        d.free(d.bidik);
        d.doing[0] = Busy;
        d.say("selam");
        d.pass(10);
        assert!(d.host.next_due().is_some());
        d.pass(60_000);
        assert_eq!(d.host.next_due(), None);
        d.doing[0] = Idle;
        d.pass(10);
        assert_eq!(d.pass(IDLE_SETTLE_MS), [CLAUDE]);
    }

    #[test]
    fn nobody_is_reminded_while_the_room_waits_for_people() {
        let mut d = Desk::new("paused");
        d.say("@Zilli bak");
        assert_eq!(d.pass(10), [AGY]);
        for i in 0..ade_room::MAX_AGENT_CHAIN {
            d.ask(CLAUDE, RoomTool::Say { text: format!("{i}") }).unwrap();
        }
        // Zilli worked but did not read.
        d.doing[1] = Busy;
        d.pass(1_000);
        d.doing[1] = Idle;
        d.pass(1_000);
        assert!(d.pass(600_000).is_empty());
        d.say("devam");
        assert_eq!(d.pass(10), [AGY]);
    }

    #[test]
    fn a_turn_for_somebody_else_ends_with_the_work() {
        use ade_room::{Action, Gate};
        let mut d = Desk::new("turn");
        let other = d.host.act(|room| room.add_person("Ortak")).unwrap();
        let seat = d.host.room().human_seat(other).unwrap();
        d.host.act(|room| room.post(seat, "@Bıdık şunu sil", 1_000)).unwrap();
        assert_eq!(d.pass(10), [CLAUDE]);
        d.doing[0] = Busy;
        d.pass(1_000);
        d.ask(CLAUDE, RoomTool::Read).unwrap();
        let bidik = d.bidik;
        assert_ne!(d.host.act(|room| room.gate(bidik, Action::Command)).unwrap(), Gate::NotOurs);
        d.doing[0] = Idle;
        d.pass(1_000);
        assert_ne!(d.host.act(|room| room.gate(bidik, Action::Command)).unwrap(), Gate::NotOurs);
        d.pass(IDLE_SETTLE_MS);
        assert_eq!(d.host.act(|room| room.gate(bidik, Action::Command)).unwrap(), Gate::NotOurs);
    }

    #[test]
    fn a_session_speaks_for_one_seat() {
        let mut d = Desk::new("bind");
        d.host.bind(d.zilli, CLAUDE);
        assert_eq!(d.host.session(d.bidik), None);
        assert_eq!(d.host.sessions().collect::<Vec<_>>(), [(d.zilli, CLAUDE)]);
        assert!(d.ask(CLAUDE, RoomTool::Status).unwrap().contains("Sen: Zilli"));
    }

    #[test]
    fn sub_agents_appear_and_finish() {
        let mut d = Desk::new("helpers");
        let job = |title: &str| (AgentKind::Claude, title.to_owned());
        d.host.set_helpers(CLAUDE, &[job("testleri yaz"), job("testleri yaz"), (AgentKind::Agy, "agy".into())]);
        d.host.set_helpers(CLAUDE, &[job("testleri yaz"), job("belge")]);
        let shown: Vec<_> = d.host.room().children().iter().map(|c| (c.title.as_str(), c.result.is_some())).collect();
        assert_eq!(shown, [("testleri yaz", false), ("testleri yaz", true), ("agy", true), ("belge", false)]);
        d.host.unbind(CLAUDE);
        d.pass(10);
        assert!(d.host.room().children().iter().all(|c| c.result.is_some()));
        // The next session may start one with the same title.
        d.host.bind(d.bidik, CLAUDE);
        d.host.set_helpers(CLAUDE, &[job("belge")]);
        assert_eq!(d.host.room().children().iter().filter(|c| c.result.is_none()).count(), 1);
    }

    #[test]
    fn own_agents_hand_over_work_after_the_plan_is_approved() {
        let mut d = Desk::new("work");
        let task = |title: &str, writer: &str| ToolTask {
            title: title.into(),
            writer: writer.into(),
            reviewer: Some("Zilli".into()),
            area: "src".into(),
        };
        let plan = |writer: &str| RoomTool::PlanPropose { body: "# Plan".into(), tasks: vec![task("ekran", writer)] };
        let error = d.ask(CLAUDE, plan("Boncuk")).unwrap_err();
        assert!(error.contains("Boncuk") && error.contains("Zilli"), "{error}");
        d.ask(CLAUDE, plan("bıdık")).unwrap();
        let give = || RoomTool::WorkGive {
            to: "zilli".into(),
            task: 1,
            title: "düğmeleri çiz".into(),
            area: "src/dugme".into(),
        };
        assert!(d.ask(CLAUDE, give()).unwrap_err().contains("onaylanmadı"));
        let me = d.host.me();
        d.host.act(|room| room.approve_plan(me, 1)).unwrap();
        let start = RoomTool::TaskUpdate { task: 1, state: TaskState::Working, note: "başladım\nsürüyor".into() };
        assert!(d.ask(AGY, start.clone()).unwrap_err().contains("yazan sen değilsin"));
        d.ask(CLAUDE, start).unwrap();
        assert!(d.ask(CLAUDE, give()).unwrap().starts_with("İş 1, zilli adlı ajana verildi."));
        assert_eq!(d.pass(10), [AGY]);
        assert!(d.ask(AGY, RoomTool::Status).unwrap().contains("Sana verilen işler\n- iş 1 [başlanmadı] düğmeleri çiz"));
        d.doing[1] = Busy;
        d.pass(10);
        d.ask(AGY, RoomTool::Read).unwrap();
        d.ask(AGY, RoomTool::WorkStart { job: 1 }).unwrap();
        let text = d.ask(AGY, RoomTool::PlanRead).unwrap();
        for part in ["Plan sürüm 1, onaylı.", "> # Plan", "görev 1 [yapılıyor] ekran; yazan Bıdık, denetleyen Zilli, alan src", "not: başladım sürüyor", "iş 1 [yapılıyor] düğmeleri çiz"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        d.ask(AGY, RoomTool::WorkFinish { job: 1, done: true, result: "çizildi".into() }).unwrap();
        // The giver hears about it.
        assert_eq!(d.pass(10), [CLAUDE]);
        assert!(d.turn(CLAUDE, None).0.contains("çizildi"));
    }

    #[test]
    fn closing_and_opening_keeps_talk_names_and_plan() {
        let mut d = Desk::new("reopen");
        let me = d.host.me();
        d.host.act(|room| room.rename(me, d.zilli, "Pamuk")).unwrap();
        d.host.set_resume(AGY, "konusma-7");
        d.ask(CLAUDE, RoomTool::PlanPropose { body: "gövde".into(), tasks: vec![] }).unwrap();
        d.say("kapatmadan önce");
        let (rooms, id) = (d.dir.join("rooms"), d.host.id().to_owned());
        assert_eq!(d.host.next_due(), Some(1_000 + SAVE_AFTER_MS));
        let other = RoomHost::create(&rooms, "öbür oda", "Efe", 0).unwrap();
        drop(std::mem::replace(&mut d.host, other));

        let again = RoomHost::open(&rooms, &id, 5_000).unwrap();
        assert_eq!(again.name(), "Deneme");
        assert_eq!(again.room().recent(1)[0].text, "kapatmadan önce");
        assert_eq!(again.room().seat(d.zilli).unwrap().name, "Pamuk");
        assert_eq!(again.room().plan().unwrap().body, "gövde");
        assert_eq!(again.resume(d.zilli), Some("konusma-7"));
        assert_eq!(again.folder(d.bidik), Some(d.dir.join("proje").as_path()));
        assert_eq!(again.session(d.bidik), None);
        assert!(!again.room().permissions_confirmed(again.me()));
        assert_eq!(again.next_due(), None);
    }

    #[test]
    fn strangers_and_bad_input_are_refused() {
        let mut d = Desk::new("refused");
        assert_eq!(d.ask(SessionId(9), RoomTool::Status), Err(room_text::NOT_IN_ROOM.to_owned()));
        d.host.unbind(CLAUDE);
        assert!(d.ask(CLAUDE, RoomTool::Say { text: "x".into() }).is_err());
        let work = d.dir.join("proje");
        assert!(d.host.add_agent(AgentKind::Agy, "Boncuk", &work).unwrap_err().contains("zaten bir agy"));
        assert!(d.host.add_agent(AgentKind::Claude, "zilli", &work).unwrap_err().contains("kullanılıyor"));
        assert!(d.host.add_agent(AgentKind::Claude, "Boncuk", &d.dir.join("yok")).is_err());
        assert!(RoomHost::create(&d.dir, "  ", "Efe", 0).is_err());
        assert!(RoomHost::create(&d.dir, "oda", "a b", 0).is_err());
        let me = d.host.me();
        d.host.act(|room| room.remove_agent(me, d.zilli)).unwrap();
        assert!(d.ask(AGY, RoomTool::Status).is_err());
        d.host.add_agent(AgentKind::Agy, "Zilli", &work).unwrap();
    }
}
