//! The shared room in the window: opening it, its pop-ups, its message box and its agents.
//!
//! While the room is in front no session is active, so no key can reach a terminal by accident.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use ade_room::{AgentKind, AgentPermissions, SeatId, SeatKind, WriteMode};
use ade_sessions::{AgentKind as ProcessAgent, RoomLaunch, SessionId, SessionState};
use ade_ui::{
    AgentKind as UiAgent, Confirm, HitTarget, MainContent, SpringState, Toast, ToastTone,
    room::{
        AddAgentDialog, Avatar, Field, MAX_LISTED_ROOMS, MenuItem, Permission, PermissionDialog, PermissionRow,
        RoomComposer, RoomData, RoomDialog, RoomMenu, RoomTab, StartDialog, compute_room_scroll_metrics_approx,
    },
};

use super::{
    AppKey, AppModel, DamageKind, Effects, KeyMods, MINISTUR_SCROLL_SPRING_SPEC, TerminalView, room_bridge::OpenRoom,
};
use crate::{
    folder_path::{normalize_windows_folder_path, pick_initial_folder},
    room_files::{self, SavedRoom},
    room_host::RoomHost,
    room_link::{self, RoomCall, RoomLink},
    room_view,
};

/// Position of the room in the sidebar's `Features` list.
const FEATURE: usize = 1;
const MAX_FIELD_CHARS: usize = 60;

/// What the room needs in the window even while none is open.
pub(super) struct RoomUi {
    /// Where rooms are saved instead of next to Miny's own state.
    pub(super) dir: Option<PathBuf>,
    /// The rooms in the open start pop-up.
    listed: Vec<SavedRoom>,
    /// What was asked, with the title of the question.
    ask: Option<(Ask, String)>,
    /// Wakes the main loop when a tool call comes in.
    wake: Arc<dyn Fn() + Send + Sync>,
    /// The agents' way into the room, from the first agent on until the room is closed.
    link: Option<(RoomLink, mpsc::Receiver<RoomCall>)>,
    /// Where the keys lie instead of next to Miny's own state.
    pub(super) key_dir: Option<PathBuf>,
    /// Started instead of the real agents.
    #[cfg(test)]
    pub(super) fake_agent: Option<(String, Vec<String>)>,
}

impl RoomUi {
    pub(super) fn new(wake: Arc<dyn Fn() + Send + Sync>) -> RoomUi {
        RoomUi {
            dir: None,
            listed: Vec::new(),
            ask: None,
            wake,
            link: None,
            key_dir: None,
            #[cfg(test)]
            fake_agent: None,
        }
    }

    /// Makes the key with which `session` speaks in the room, and returns its file.
    fn make_key(&mut self, session: SessionId) -> Result<PathBuf, String> {
        let failed = |error: std::io::Error| format!("Oda bağlantısı açılamadı: {error}");
        if self.link.is_none() {
            let dir = self.key_dir.clone().or_else(room_link::default_dir).ok_or("Oda klasörü bulunamadı.")?;
            let (calls, incoming) = mpsc::channel();
            let wake = self.wake.clone();
            let hand_over = move |call| {
                if calls.send(call).is_ok() {
                    wake();
                }
            };
            self.link = Some((RoomLink::start(dir, Arc::new(hand_over)).map_err(failed)?, incoming));
        }
        let (link, _) = self.link.as_ref().ok_or_else(String::new)?;
        link.register(session).map_err(failed)
    }

    pub(super) fn drop_key(&self, session: SessionId) {
        if let Some((link, _)) = &self.link {
            link.revoke(session);
        }
    }
}

/// What the open confirmation is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Close,
    Remove(SeatId),
}

fn chrome() -> Effects {
    Effects::damage(DamageKind::Chrome)
}

fn now_ms() -> u64 {
    crate::remote::now_ms()
}

fn ready_nick(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Bıdık",
        AgentKind::Codex => "Zilli",
        AgentKind::Agy => "Jöle",
    }
}

fn room_kind(kind: UiAgent) -> Option<AgentKind> {
    match kind {
        UiAgent::Claude => Some(AgentKind::Claude),
        UiAgent::Codex => Some(AgentKind::Codex),
        UiAgent::Agy => Some(AgentKind::Agy),
        UiAgent::Shell => None,
    }
}

fn process_kind(kind: AgentKind) -> ProcessAgent {
    match kind {
        AgentKind::Claude => ProcessAgent::Claude,
        AgentKind::Codex => ProcessAgent::Codex,
        AgentKind::Agy => ProcessAgent::Agy,
    }
}

impl AppModel {
    /// Whether the window shows the room and not a session.
    pub fn room_in_front(&self) -> bool {
        self.active_session.is_none() && self.room.as_ref().is_some_and(|open| open.front)
    }

    /// Status of the room in the sidebar's list.
    pub(super) fn room_feature_status(&self) -> (String, bool) {
        let Some(open) = &self.room else {
            return ("Kapalı".to_owned(), false);
        };
        match open.host.room().seats().iter().filter(|s| s.kind != SeatKind::Human).count() {
            0 => ("Açık".to_owned(), true),
            n => (format!("{n} ajan"), true),
        }
    }

    /// The nickname of the agent in `id`, if it sits in the open room.
    pub(super) fn room_nick(&self, id: SessionId) -> Option<&str> {
        let host = &self.room.as_ref()?.host;
        host.room().seat(host.seat(id)?).map(|s| s.name.as_str())
    }

    /// Brings the room's part of the window up to date. Returns whether something changed.
    pub(super) fn sync_room(&mut self) -> bool {
        let Some(mut open) = self.room.take() else {
            self.ui.room_tab = None;
            return false;
        };
        open.front &= self.active_session.is_none();
        let front = open.front;
        self.ui.room_tab = Some(RoomTab { name: open.host.name().to_owned(), active: front });
        let mut changed = false;
        if front {
            changed = open.view.refresh(&open.host);
            let data = self.room_data(&open);
            changed |= match &self.ui.content {
                MainContent::Room(old) => old.seats != data.seats || old.place != data.place || old.paused != data.paused,
                _ => true,
            };
            self.ui.content = MainContent::Room(data);
        }
        self.room = Some(open);
        changed
    }

    fn room_data(&self, open: &OpenRoom) -> RoomData {
        let host = &open.host;
        RoomData {
            name: host.name().to_owned(),
            place: if host.save_failing() {
                "Oda kaydedilemiyor, yeniden deneniyor".to_owned()
            } else {
                room_view::place(host)
            },
            seats: room_view::seats(host, |kind| self.room_quota(kind), now_ms()),
            rows: open.view.rows.clone(),
            older: open.view.older,
            paused: host.room().paused_for_humans(),
            plan: open.view.plan.clone(),
            plan_open: open.plan_open,
            composer: RoomComposer {
                text: open.edit.text.clone(),
                cursor: open.edit.cursor,
                selection: open.edit.selection_range(),
                suggestions: open.suggestions(),
                picked: open.picked,
            },
            scroll_offset: open.scroll.value,
        }
    }

    /// Used part of the 5-hour quota (Codex: of its main window) of the account on this computer.
    fn room_quota(&self, kind: AgentKind) -> Option<u8> {
        let window = match kind {
            AgentKind::Claude => self.usage.claude_quota.as_ref()?.five_hour.as_ref(),
            AgentKind::Codex => self.usage.codex.as_ref()?.primary_quota.as_ref(),
            AgentKind::Agy => self.usage.agy.as_ref()?.groups.first()?.five_hour.as_ref(),
        };
        Some(100_u8.saturating_sub(window?.remaining_pct?))
    }

    fn rooms_dir(&self) -> Result<PathBuf, String> {
        self.room_ui.dir.clone().or_else(room_files::default_dir).ok_or_else(|| "Oda klasörü bulunamadı.".to_owned())
    }

    /// Closes everything that floats above the window.
    fn close_popups(&mut self) {
        self.ui.picker.open = false;
        self.ui.context_menu = None;
        self.ui.mcp_panel = None;
        self.mcp_panel_session = None;
        self.ui.search_focused = false;
        self.ui.settings_panel = None;
        self.ui.remote_panel = None;
        self.ui.room_menu = None;
    }

    fn show_room(&mut self) {
        self.close_popups();
        self.active_session = None;
        if let Some(open) = &mut self.room {
            open.front = true;
        }
        self.sync_ui();
    }

    fn open_start_dialog(&mut self) {
        self.close_popups();
        let (_, tz_offset) = self.usage_clock();
        self.room_ui.listed = self.rooms_dir().map(|dir| room_files::list(&dir)).unwrap_or_default();
        self.room_ui.listed.truncate(MAX_LISTED_ROOMS);
        let my_name = self.room_ui.listed.iter().find(|r| !r.my_name.is_empty()).map(|r| r.my_name.clone());
        let rooms = self.room_ui.listed.iter().map(|r| {
            let agents = if r.agents == 0 { "ajan yok".to_owned() } else { format!("{} ajan", r.agents) };
            (r.name.clone(), format!("{} · {agents}", room_view::day(r.saved_ms, tz_offset)))
        });
        self.ui.room_dialog = Some(RoomDialog::Start(StartDialog {
            room_name: Field { focused: true, ..Field::default() },
            my_name: Field { text: my_name.unwrap_or_default(), ..Field::default() },
            rooms: rooms.collect(),
            error: None,
            can_create: false,
        }));
        self.check_dialog();
    }

    fn open_agent_dialog(&mut self) {
        let Some(open) = &self.room else {
            return;
        };
        let installed = |kind: UiAgent| {
            let command = super::to_process_agent(kind).command();
            command.is_some_and(|(name, env_var)| ade_sessions::resolve_agent_executable(name, env_var).is_some())
        };
        let kinds: Vec<(UiAgent, bool)> =
            [UiAgent::Claude, UiAgent::Codex, UiAgent::Agy].into_iter().map(|k| (k, installed(k))).collect();
        let kind = kinds.iter().find(|(_, here)| *here).map_or(UiAgent::Claude, |(k, _)| *k);
        let seats = open.host.room().seats().iter().rev();
        let last_folder = seats.filter_map(|s| open.host.folder(s.id)).next().map(Path::to_path_buf);
        let folder = last_folder
            .or_else(|| self.recent_folders.first().map(PathBuf::from))
            .unwrap_or_else(|| self.active_dir());
        let nick = room_kind(kind).map(|k| self.free_nick(k)).unwrap_or_default();
        self.close_popups();
        self.ui.room_dialog = Some(RoomDialog::AddAgent(AddAgentDialog {
            kinds,
            kind,
            permission: PermissionRow {
                seat: 0,
                who: Avatar::Agent(kind),
                name: nick.clone(),
                requests: false,
                commands: false,
            },
            nick: Field { text: nick, focused: true, error: None },
            folder: normalize_windows_folder_path(&folder.to_string_lossy()),
            recent: self.recent_folders.iter().take(3).cloned().collect(),
            error: None,
            can_add: false,
        }));
        self.check_dialog();
    }

    /// The usual nickname of `kind`, numbered when it is taken.
    fn free_nick(&self, kind: AgentKind) -> String {
        let base = ready_nick(kind);
        let taken = |name: &str| {
            let seats = self.room.iter().flat_map(|open| open.host.room().seats());
            seats.into_iter().any(|s| ade_room::fold_name(&s.name) == ade_room::fold_name(name))
        };
        let numbered = (2..100).map(|n| format!("{base}{n}"));
        std::iter::once(base.to_owned()).chain(numbered).find(|n| !taken(n)).unwrap_or_default()
    }

    /// Checks what is typed into the open pop-up.
    fn check_dialog(&mut self) {
        let bad_name = || Some("En çok 20 harf, rakam, tire ya da alt çizgi.".to_owned());
        let taken = |model: &AppModel, name: &str| {
            let folded = ade_room::fold_name(name);
            let mut seats = model.room.iter().flat_map(|open| open.host.room().seats());
            seats.any(|s| ade_room::fold_name(&s.name) == folded)
        };
        let Some(mut dialog) = self.ui.room_dialog.take() else {
            return;
        };
        match &mut dialog {
            RoomDialog::Start(d) => {
                let name = d.my_name.text.trim();
                let fits = ade_room::valid_name(name);
                d.my_name.error = if name.is_empty() || fits { None } else { bad_name() };
                d.can_create = fits && !d.room_name.text.trim().is_empty();
            }
            RoomDialog::AddAgent(d) => {
                let name = d.nick.text.trim();
                let fits = ade_room::valid_name(name);
                d.nick.error = match name {
                    "" => None,
                    _ if !fits => bad_name(),
                    _ if taken(self, name) => Some("Bu takma ad odada kullanılıyor.".to_owned()),
                    _ => None,
                };
                let installed = d.kinds.iter().any(|(kind, here)| *kind == d.kind && *here);
                d.can_add = fits && d.nick.error.is_none() && installed && !d.folder.is_empty();
                d.permission.name = name.to_owned();
                d.permission.who = Avatar::Agent(d.kind);
            }
            RoomDialog::Permissions(_) => {}
        }
        self.ui.room_dialog = Some(dialog);
    }

    /// The button that finishes the open pop-up.
    fn accept_dialog(&mut self) -> Effects {
        match self.ui.room_dialog.clone() {
            Some(RoomDialog::Start(d)) if d.can_create => {
                let created = self
                    .rooms_dir()
                    .and_then(|dir| RoomHost::create(&dir, d.room_name.text.trim(), d.my_name.text.trim(), now_ms()));
                match created {
                    Ok(mut host) => {
                        // Nobody is in it yet; each agent's permissions are asked when it is added.
                        let me = host.me();
                        let _ = host.act(|room| room.confirm_permissions(me));
                        self.ui.room_dialog = None;
                        self.room = Some(OpenRoom::new(host));
                        self.show_room();
                    }
                    Err(error) => self.dialog_error(error),
                }
            }
            Some(RoomDialog::AddAgent(d)) if d.can_add => self.add_room_agent(&d),
            Some(RoomDialog::Permissions(d)) => {
                self.ui.room_dialog = None;
                self.enter_room(&d);
            }
            _ => {}
        }
        chrome()
    }

    fn dialog_error(&mut self, error: String) {
        match &mut self.ui.room_dialog {
            Some(RoomDialog::Start(d)) => d.error = Some(error),
            Some(RoomDialog::AddAgent(d)) => d.error = Some(error),
            _ => self.room_toast("Ortak oda", error, ToastTone::Error),
        }
    }

    fn room_toast(&mut self, title: impl Into<String>, body: impl Into<String>, tone: ToastTone) {
        self.ui.toast = Some(Toast { title: title.into(), body: Some(body.into()), tone });
    }

    fn open_saved_room(&mut self, index: usize) {
        let Some(saved) = self.room_ui.listed.get(index).cloned() else {
            return;
        };
        match self.rooms_dir().and_then(|dir| RoomHost::open(&dir, &saved.id, now_ms())) {
            Ok(host) => {
                let me = host.me();
                let mine = host.room().seats().iter().filter(|s| s.owner == me && s.kind != SeatKind::Human);
                let agents: Vec<PermissionRow> = mine
                    .map(|s| PermissionRow {
                        seat: s.id.0,
                        who: room_view::avatar(&host, s.id),
                        name: s.name.clone(),
                        requests: false,
                        commands: false,
                    })
                    .collect();
                let dialog = PermissionDialog { room: host.name().to_owned(), agents };
                self.room = Some(OpenRoom::new(host));
                self.ui.room_dialog = None;
                self.show_room();
                if dialog.agents.is_empty() {
                    self.enter_room(&dialog);
                } else {
                    self.ui.room_dialog = Some(RoomDialog::Permissions(dialog));
                }
            }
            Err(error) => self.dialog_error(error),
        }
    }

    /// Takes the chosen permissions and starts the agents of an opened room.
    fn enter_room(&mut self, chosen: &PermissionDialog) {
        let Some(open) = &mut self.room else {
            return;
        };
        let me = open.host.me();
        for row in &chosen.agents {
            let permissions = AgentPermissions { external_requests: row.requests, commands: row.commands };
            let _ = open.host.act(|room| room.set_permissions(me, SeatId(row.seat), permissions));
        }
        let _ = open.host.act(|room| room.confirm_permissions(me));
        for row in &chosen.agents {
            self.start_seat(SeatId(row.seat));
        }
        self.sync_ui();
    }

    fn add_room_agent(&mut self, d: &AddAgentDialog) {
        let (Some(open), Some(kind)) = (&mut self.room, room_kind(d.kind)) else {
            return;
        };
        let me = open.host.me();
        let permissions = AgentPermissions { external_requests: d.permission.requests, commands: d.permission.commands };
        match open.host.add_agent(kind, d.nick.text.trim(), Path::new(&d.folder)) {
            Ok(seat) => {
                let _ = open.host.act(|room| room.set_permissions(me, seat, permissions));
                self.ui.room_dialog = None;
                self.recent_folders.retain(|f| *f != d.folder);
                self.recent_folders.insert(0, d.folder.clone());
                self.recent_folders.truncate(5);
                self.mark_state_dirty();
                self.start_seat(seat);
                self.sync_ui();
            }
            Err(error) => self.dialog_error(error),
        }
    }

    /// Starts the agent of `seat` in its folder. The room stays in front.
    fn start_seat(&mut self, seat: SeatId) {
        let Some(open) = &self.room else {
            return;
        };
        let Some((name, SeatKind::Agent(kind))) = open.host.room().seat(seat).map(|s| (s.name.clone(), s.kind)) else {
            return;
        };
        let folder = open.host.folder(seat).map(Path::to_path_buf).unwrap_or_default();
        let resume = open.host.resume(seat).map(str::to_owned);
        if let Some(old) = open.host.session(seat) {
            self.end_room_session(old);
        }
        match self.launch_room_agent(kind, folder, resume) {
            Ok(id) => {
                self.views.insert(id, TerminalView::new(id, self.default_cols, self.default_rows));
                if let Some(open) = &mut self.room {
                    open.host.bind(seat, id);
                }
            }
            Err(error) => self.room_toast(format!("{name} başlatılamadı"), error, ToastTone::Error),
        }
    }

    fn launch_room_agent(
        &mut self,
        kind: AgentKind,
        folder: PathBuf,
        resume: Option<String>,
    ) -> Result<SessionId, String> {
        if !folder.is_dir() {
            return Err(format!("Klasör bulunamadı: {}", folder.display()));
        }
        // The agent asks for its tools as soon as it starts, so its key is there first.
        let session = self.manager.next_session_id();
        let key_file = self.room_ui.make_key(session)?;
        let started = self.spawn_room_agent(process_kind(kind), folder, resume, &key_file);
        if started.as_ref().ok() != Some(&session) {
            self.room_ui.drop_key(session);
        }
        started
    }

    fn spawn_room_agent(
        &mut self,
        agent: ProcessAgent,
        folder: PathBuf,
        resume: Option<String>,
        key_file: &Path,
    ) -> Result<SessionId, String> {
        #[cfg(test)]
        if let Some((program, args)) = self.room_ui.fake_agent.clone() {
            let args = args.into_iter().map(Into::into).collect();
            return self.manager.spawn_fake_with_config(agent, folder, program, args, self.terminal_config());
        }
        let bridge = ade_sessions::resolve_room_bin().ok_or("miny-room programı Miny'nin yanında bulunamadı.")?;
        let launch = RoomLaunch::prepare(agent, &folder, &bridge, key_file, &ade_state::default_mcp_temp_dir())?;
        self.manager.spawn_in_room(agent, folder, resume, launch, self.terminal_config())
    }

    /// Answers the tool calls that came in since the last time.
    pub(super) fn answer_room_calls(&mut self, now_ms: u64) {
        while let Some(call) = self.room_ui.link.as_ref().and_then(|(_, calls)| calls.try_recv().ok()) {
            let answer = self.room_call(call.session, call.tool, now_ms);
            // The caller may have given up in the meantime.
            let _ = call.reply.try_send(answer);
        }
    }

    /// Ends the session of a seat; the seat and its conversation stay.
    fn end_room_session(&mut self, id: SessionId) {
        self.room_ui.drop_key(id);
        self.keep_conversation(id);
        if self.manager.session(id).is_some() {
            self.terminate_session(id);
        }
        if let Some(open) = &mut self.room {
            open.host.unbind(id);
        }
    }

    /// Notes which conversation `id` is in, so that the seat goes on with it. This looks through the
    /// running programs, so it is only for the end of a session.
    fn keep_conversation(&mut self, id: SessionId) {
        let resume = self.manager.session(id).and_then(|s| self.claude_resume_id(s));
        if let (Some(open), Some(resume)) = (&mut self.room, resume) {
            open.host.set_resume(id, &resume);
        }
    }

    /// Saves the room and lets go of it, for the end of Miny.
    pub(super) fn leave_room_at_exit(&mut self) {
        let sessions: Vec<SessionId> = self.room.iter().flat_map(|o| o.host.sessions()).map(|(_, id)| id).collect();
        for id in sessions {
            self.keep_conversation(id);
        }
        self.room = None;
        self.room_ui.link = None;
    }

    fn close_room(&mut self) {
        let sessions: Vec<SessionId> = self.room.iter().flat_map(|o| o.host.sessions()).map(|(_, id)| id).collect();
        for id in sessions {
            self.end_room_session(id);
        }
        self.room = None;
        self.room_ui.link = None;
        self.ui.room_dialog = None;
        self.ui.room_menu = None;
        self.active_session = self.active_session.or_else(|| self.first_open_tab());
        self.sync_ui();
    }

    fn ask_room(&mut self, ask: Ask, title: String, body: &str, ok: &str) {
        self.room_ui.ask = Some((ask, title.clone()));
        self.pending_termination = None;
        self.pending_mcp_apply = None;
        self.ui.confirm = Some(Confirm {
            title,
            body: body.to_owned(),
            ok: ok.to_owned(),
            cancel: "Vazgeç".to_owned(),
            destructive: true,
        });
    }

    fn open_seat_menu(&mut self, seat: u32, anchor: (f32, f32)) {
        let Some(open) = &self.room else {
            return;
        };
        let running = open.host.session(SeatId(seat)).is_some_and(|id| self.manager.session(id).is_some());
        let item = |label: &str, danger| MenuItem { label: label.to_owned(), danger };
        let mut items = Vec::new();
        if running {
            items.push(item("Terminalini aç", false));
        }
        items.push(item("Yeniden başlat", false));
        items.push(item("Odadan çıkar…", true));
        self.ui.room_menu = Some(RoomMenu { seat, anchor, items });
    }

    fn pick_menu_item(&mut self, index: usize) {
        let Some(menu) = self.ui.room_menu.take() else {
            return;
        };
        let seat = SeatId(menu.seat);
        let Some(open) = &self.room else {
            return;
        };
        let session = open.host.session(seat);
        let name = open.host.room().seat(seat).map(|s| s.name.clone()).unwrap_or_default();
        // The first entry is only there for a running agent.
        match index + 3 - menu.items.len() {
            0 => {
                if let Some(id) = session {
                    self.select_session(id);
                }
            }
            1 => {
                self.start_seat(seat);
                self.sync_ui();
            }
            2 => self.ask_room(
                Ask::Remove(seat),
                format!("{name} odadan çıksın mı?"),
                "Oturumu kapanır. Yazdıkları odada kalır.",
                "Çıkar",
            ),
            _ => {}
        }
    }

    /// Clicks that belong to the room. `None` for everything else.
    pub(super) fn reduce_room_hit(&mut self, hit: &HitTarget, pointer: (f32, f32)) -> Option<Effects> {
        // Another question may have taken the place of the room's.
        let asked = self.room_ui.ask.as_ref().filter(|(_, title)| self.ui.confirm.as_ref().is_some_and(|c| c.title == *title));
        if let Some((ask, _)) = asked.cloned() {
            match hit {
                HitTarget::ConfirmOk => {
                    self.room_ui.ask = None;
                    self.ui.confirm = None;
                    match ask {
                        Ask::Close => self.close_room(),
                        Ask::Remove(seat) => self.remove_room_agent(seat),
                    }
                    return Some(chrome());
                }
                HitTarget::ConfirmCancel | HitTarget::None => {
                    self.room_ui.ask = None;
                    self.ui.confirm = None;
                    return Some(chrome());
                }
                _ => {}
            }
        }
        if self.ui.room_menu.is_some() && !matches!(hit, HitTarget::RoomMenuItem(_)) {
            self.ui.room_menu = None;
            if *hit == HitTarget::None {
                return Some(chrome());
            }
        }
        if self.ui.room_dialog.is_some()
            && let Some(effects) = self.reduce_dialog_hit(hit)
        {
            return Some(effects);
        }
        match hit {
            HitTarget::FeatureEntry(FEATURE) | HitTarget::RoomTab => {
                if self.room.is_some() {
                    self.show_room();
                } else {
                    self.open_start_dialog();
                }
                return Some(chrome());
            }
            _ => {}
        }
        let open = self.room.as_mut()?;
        let me = open.host.me();
        let done = match hit {
            HitTarget::RoomSend => return Some(self.send_to_room()),
            HitTarget::RoomComposer | HitTarget::RoomDialog => Ok(()),
            HitTarget::RoomSeatMode(seat) => {
                let seat = SeatId(*seat);
                let free = open.host.room().seat(seat).is_some_and(|s| s.mode == WriteMode::Free);
                let mode = if free { WriteMode::Tagged } else { WriteMode::Free };
                open.host.act(|room| room.set_mode(me, seat, mode))
            }
            HitTarget::RoomSeatMenu(seat) => {
                self.open_seat_menu(*seat, pointer);
                return Some(chrome());
            }
            HitTarget::RoomMenuItem(index) => {
                self.pick_menu_item(*index);
                return Some(chrome());
            }
            HitTarget::RoomAddAgent => {
                self.open_agent_dialog();
                return Some(chrome());
            }
            HitTarget::RoomOlder => {
                open.view.show_older();
                Ok(())
            }
            HitTarget::RoomResume => open.host.act(|room| room.resume_agents(me)),
            HitTarget::RoomApprovePlan => match open.view.plan.as_ref().map(|p| p.version) {
                Some(version) => open.host.act(|room| room.approve_plan(me, version)).map(|_| ()),
                None => Ok(()),
            },
            HitTarget::RoomPlanToggle => {
                open.plan_open = !open.plan_open;
                Ok(())
            }
            HitTarget::RoomSuggestion(index) => {
                open.picked = *index;
                open.take_suggestion();
                Ok(())
            }
            HitTarget::RoomClose => {
                if open.host.sessions().next().is_none() {
                    self.close_room();
                } else {
                    self.ask_room(
                        Ask::Close,
                        "Oda kapansın mı?".to_owned(),
                        "Odadaki ajanların oturumları da kapanır. Konuşma, plan ve takma adlar saklanır.",
                        "Kapat",
                    );
                }
                return Some(chrome());
            }
            _ => return None,
        };
        if let Err(error) = done {
            self.room_toast("Ortak oda", error, ToastTone::Warning);
        }
        self.sync_ui();
        Some(chrome())
    }

    fn remove_room_agent(&mut self, seat: SeatId) {
        let Some(open) = &self.room else {
            return;
        };
        let me = open.host.me();
        if let Some(id) = open.host.session(seat) {
            self.end_room_session(id);
        }
        if let Some(open) = &mut self.room
            && let Err(error) = open.host.act(|room| room.remove_agent(me, seat))
        {
            self.room_toast("Ortak oda", error, ToastTone::Warning);
        }
        self.sync_ui();
    }

    fn reduce_dialog_hit(&mut self, hit: &HitTarget) -> Option<Effects> {
        match hit {
            HitTarget::RoomDialogOk => return Some(self.accept_dialog()),
            HitTarget::RoomDialogRoom(index) => {
                self.open_saved_room(*index);
                return Some(chrome());
            }
            HitTarget::RoomDialogClose => {
                // Without an answer about the permissions nobody enters the room.
                if matches!(self.ui.room_dialog.take(), Some(RoomDialog::Permissions(_))) {
                    self.close_room();
                }
                return Some(chrome());
            }
            HitTarget::None => {
                if !matches!(self.ui.room_dialog, Some(RoomDialog::Permissions(_))) {
                    self.ui.room_dialog = None;
                }
                return Some(chrome());
            }
            HitTarget::RoomDialogBrowse => {
                let Some(RoomDialog::AddAgent(d)) = &self.ui.room_dialog else {
                    return Some(chrome());
                };
                if self.folder_dialog_open {
                    return Some(Effects::damage(DamageKind::None));
                }
                let start = pick_initial_folder(&d.folder, &self.recent_folders);
                self.folder_dialog_open = true;
                return Some(Effects { open_folder_dialog: Some(start), ..chrome() });
            }
            HitTarget::RoomDialog => return Some(Effects::damage(DamageKind::None)),
            _ => {}
        }
        match (self.ui.room_dialog.as_mut()?, hit) {
            (RoomDialog::Start(d), HitTarget::RoomDialogField(index)) => {
                d.room_name.focused = *index == 0;
                d.my_name.focused = *index == 1;
            }
            (RoomDialog::AddAgent(d), HitTarget::RoomDialogKind(kind)) => {
                let untouched = room_kind(d.kind).is_some_and(|k| d.nick.text.starts_with(ready_nick(k)));
                d.kind = *kind;
                d.error = None;
                if let (true, Some(kind)) = (untouched || d.nick.text.is_empty(), room_kind(*kind)) {
                    let nick = self.free_nick(kind);
                    if let Some(RoomDialog::AddAgent(d)) = &mut self.ui.room_dialog {
                        d.nick.text = nick;
                    }
                }
            }
            (RoomDialog::AddAgent(d), HitTarget::RoomDialogRecent(index)) => {
                if let Some(folder) = d.recent.get(*index) {
                    d.folder = normalize_windows_folder_path(folder);
                    d.error = None;
                }
            }
            (RoomDialog::AddAgent(d), HitTarget::RoomDialogPermission(_, which)) => toggle(&mut d.permission, *which),
            (RoomDialog::Permissions(d), HitTarget::RoomDialogPermission(seat, which)) => {
                if let Some(row) = d.agents.iter_mut().find(|a| a.seat == *seat) {
                    toggle(row, *which);
                }
            }
            (_, HitTarget::RoomDialogField(_)) => {}
            _ => return None,
        }
        self.check_dialog();
        Some(chrome())
    }

    /// Folder chosen in the system's window. Returns whether the room had asked for it.
    pub(super) fn room_folder_picked(&mut self, folder: Option<&Path>) -> bool {
        let Some(RoomDialog::AddAgent(d)) = &mut self.ui.room_dialog else {
            return false;
        };
        if let Some(folder) = folder {
            d.folder = normalize_windows_folder_path(&folder.to_string_lossy());
            d.error = None;
        }
        self.check_dialog();
        true
    }

    /// Keys for the room's pop-ups and its message box. `None` for everything else.
    pub(super) fn reduce_room_key(&mut self, key: &AppKey, text: Option<&str>, mods: KeyMods) -> Option<Effects> {
        if self.ui.confirm.is_some() {
            return None;
        }
        let paste = mods.ctrl && !mods.alt && matches!(key, AppKey::Char(c) if c.eq_ignore_ascii_case("v"));
        if self.ui.room_menu.is_some() && *key == AppKey::Escape {
            self.ui.room_menu = None;
            return Some(chrome());
        }
        if self.ui.room_dialog.is_some() {
            return Some(match key {
                _ if paste => Effects { request_paste: true, ..chrome() },
                AppKey::Escape => self.reduce_dialog_hit(&HitTarget::RoomDialogClose).unwrap_or_else(chrome),
                AppKey::Enter => self.accept_dialog(),
                AppKey::Tab => {
                    if let Some(RoomDialog::Start(d)) = &mut self.ui.room_dialog {
                        std::mem::swap(&mut d.room_name.focused, &mut d.my_name.focused);
                    }
                    chrome()
                }
                AppKey::Backspace => self.edit_field(|text| {
                    text.pop();
                }),
                AppKey::Space => self.edit_field(|text| text.push(' ')),
                _ => match text.filter(|t| !t.chars().any(char::is_control) && mods.ctrl == mods.alt) {
                    Some(typed) => self.edit_field(|text| text.push_str(typed)),
                    None => Effects::damage(DamageKind::None),
                },
            });
        }
        let blocked = self.ui.picker.open
            || self.ui.search_focused
            || self.ui.settings_panel.is_some()
            || self.ui.remote_panel.is_some()
            || self.ui.mcp_panel.is_some()
            || self.ui.context_menu.is_some();
        if blocked || !self.room_in_front() {
            return None;
        }
        if paste {
            return Some(Effects { request_paste: true, ..chrome() });
        }
        let open = self.room.as_mut()?;
        let plain = !mods.ctrl && !mods.alt && !mods.shift;
        let offered = open.suggestions().len();
        if offered > 0 && plain {
            match key {
                AppKey::Enter | AppKey::Tab => open.take_suggestion(),
                AppKey::Escape => open.close_suggestions(),
                AppKey::Down => open.picked = (open.picked + 1) % offered,
                AppKey::Up => open.picked = (open.picked + offered - 1) % offered,
                _ => return self.edit_message(key, text, mods),
            }
            self.sync_ui();
            return Some(chrome());
        }
        let page = (self.last_content_rect.h * 0.80).max(160.0);
        match key {
            AppKey::Enter if plain => Some(self.send_to_room()),
            AppKey::PageUp if plain => Some(self.scroll_room(page)),
            AppKey::PageDown if plain => Some(self.scroll_room(-page)),
            AppKey::End if mods.ctrl => Some(self.scroll_room(f32::MIN)),
            AppKey::Home if mods.ctrl => Some(self.scroll_room(f32::MAX)),
            _ => self.edit_message(key, text, mods),
        }
    }

    fn edit_field(&mut self, edit: impl FnOnce(&mut String)) -> Effects {
        let field = match &mut self.ui.room_dialog {
            Some(RoomDialog::Start(d)) if d.room_name.focused => &mut d.room_name,
            Some(RoomDialog::Start(d)) => &mut d.my_name,
            Some(RoomDialog::AddAgent(d)) => &mut d.nick,
            _ => return Effects::damage(DamageKind::None),
        };
        edit(&mut field.text);
        if let Some((at, _)) = field.text.char_indices().nth(MAX_FIELD_CHARS) {
            field.text.truncate(at);
        }
        self.check_dialog();
        chrome()
    }

    fn edit_message(&mut self, key: &AppKey, text: Option<&str>, mods: KeyMods) -> Option<Effects> {
        let open = self.room.as_mut()?;
        let before = (open.edit.text.len(), open.edit.cursor);
        let edited = open.edit.key(key, text, mods)?;
        if before != (open.edit.text.len(), open.edit.cursor) {
            open.caret_moved();
        }
        if !edited.redraw {
            return Some(Effects { copy_text: edited.copy, ..Effects::damage(DamageKind::None) });
        }
        self.sync_ui();
        Some(Effects { copy_text: edited.copy, ..chrome() })
    }

    /// Text from the clipboard. Returns whether the room took it.
    pub(super) fn paste_into_room(&mut self, text: &str) -> bool {
        if self.ui.room_dialog.is_some() {
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
            let clean: String = line.chars().filter(|c| !c.is_control()).collect();
            self.edit_field(|field| field.push_str(&clean));
            return true;
        }
        if !self.room_in_front() || self.ui.picker.open {
            return false;
        }
        let Some(open) = &mut self.room else {
            return false;
        };
        open.edit.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
        open.caret_moved();
        self.sync_ui();
        true
    }

    fn send_to_room(&mut self) -> Effects {
        let Some(open) = &mut self.room else {
            return Effects::damage(DamageKind::None);
        };
        if open.edit.text.trim().is_empty() {
            return Effects::damage(DamageKind::None);
        }
        match open.host.say(open.edit.text.trim(), now_ms()) {
            Ok(_) => {
                open.edit = crate::text_edit::TextEdit::default();
                open.caret_moved();
                open.scroll = SpringState::settled(0.0, MINISTUR_SCROLL_SPRING_SPEC);
            }
            Err(error) => self.room_toast("Mesaj gönderilemedi", error, ToastTone::Warning),
        }
        self.sync_ui();
        chrome()
    }

    fn max_room_scroll(&self) -> f32 {
        match &self.ui.content {
            MainContent::Room(data) => compute_room_scroll_metrics_approx(self.last_content_rect, data).1.max_offset(),
            _ => 0.0,
        }
    }

    /// Scrolls the conversation by `delta` pixels, up when positive.
    pub(super) fn scroll_room(&mut self, delta: f32) -> Effects {
        let max = self.max_room_scroll();
        let reduced = self.motion.reduced_motion;
        let Some(open) = &mut self.room else {
            return Effects::damage(DamageKind::None);
        };
        let target = (open.scroll.target + delta).clamp(0.0, max);
        if target == open.scroll.target && !open.scroll.is_animating() {
            return Effects::damage(DamageKind::None);
        }
        open.scroll.set_target(target);
        open.scroll.advance(1.0 / 60.0, reduced);
        self.show_room_scroll(max);
        chrome()
    }

    /// Puts the conversation at `offset` at once. Returns whether it moved.
    pub(super) fn set_room_scroll(&mut self, offset: f32) -> bool {
        let max = self.max_room_scroll();
        let Some(open) = &mut self.room else {
            return false;
        };
        let before = open.scroll.value;
        open.scroll = SpringState::settled(offset.clamp(0.0, max), MINISTUR_SCROLL_SPRING_SPEC);
        self.show_room_scroll(max);
        self.room.as_ref().is_some_and(|open| (open.scroll.value - before).abs() > 0.2)
    }

    /// Moves a running scroll on. Returns whether the conversation has to be drawn again.
    pub(super) fn advance_room_scroll(&mut self, dt: f32) -> bool {
        let max = self.max_room_scroll();
        let reduced = self.motion.reduced_motion;
        let Some(open) = self.room.as_mut().filter(|open| open.scroll.is_animating()) else {
            return false;
        };
        open.scroll.advance(dt, reduced);
        self.show_room_scroll(max);
        true
    }

    fn show_room_scroll(&mut self, max: f32) {
        if let (Some(open), MainContent::Room(data)) = (&mut self.room, &mut self.ui.content) {
            if !open.scroll.is_animating() {
                open.scroll = SpringState::settled(open.scroll.value.clamp(0.0, max), MINISTUR_SCROLL_SPRING_SPEC);
            }
            data.scroll_offset = open.scroll.value.clamp(0.0, max);
        }
    }

    pub(super) fn room_scroll_animating(&self) -> bool {
        self.room_in_front() && self.room.as_ref().is_some_and(|open| open.scroll.is_animating())
    }

    /// Whether the session of a seat has ended for good.
    pub(super) fn room_session_is_gone(&self, id: SessionId) -> bool {
        self.manager.session(id).is_none_or(|s| s.info.state == SessionState::NotFound)
    }
}

fn toggle(row: &mut PermissionRow, which: Permission) {
    match which {
        Permission::Requests => {
            row.requests = !row.requests;
            row.commands &= row.requests;
        }
        // Commands on request need the requests themselves.
        Permission::Commands => {
            row.commands = !row.commands;
            row.requests |= row.commands;
        }
    }
}

impl OpenRoom {
    /// Nicknames for the tag at the caret. Empty once the whole nickname is there.
    fn suggestions(&self) -> Vec<(Avatar, String)> {
        let Some((start, letters)) = room_view::open_tag(&self.edit.text, self.edit.cursor) else {
            return Vec::new();
        };
        if self.edit.selection_range().is_some() || self.closed_tag == Some(start) {
            return Vec::new();
        }
        let found = room_view::suggestions(&self.host, letters);
        let complete = found.iter().any(|(_, name)| ade_room::fold_name(name) == ade_room::fold_name(letters));
        if complete { Vec::new() } else { found }
    }

    fn close_suggestions(&mut self) {
        self.closed_tag = room_view::open_tag(&self.edit.text, self.edit.cursor).map(|(start, _)| start);
    }

    fn take_suggestion(&mut self) {
        let Some((_, name)) = self.suggestions().into_iter().nth(self.picked) else {
            return;
        };
        let Some((start, _)) = room_view::open_tag(&self.edit.text, self.edit.cursor) else {
            return;
        };
        let spaced = self.edit.text.get(self.edit.cursor..).is_some_and(|rest| rest.starts_with(char::is_whitespace));
        self.edit.anchor = Some(start);
        self.edit.insert(&format!("@{name}{}", if spaced { "" } else { " " }));
        self.caret_moved();
    }

    fn caret_moved(&mut self) {
        self.picked = 0;
        let tag = room_view::open_tag(&self.edit.text, self.edit.cursor).map(|(start, _)| start);
        if self.closed_tag != tag {
            self.closed_tag = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{AppEvent, tests::MODEL_PTY_LOCK},
        room_host::tests::temp_dir,
    };
    use std::time::{Duration, Instant};

    const PLAIN: KeyMods = KeyMods { ctrl: false, shift: false, alt: false };

    /// The window, used with clicks and keys only.
    struct Window {
        model: AppModel,
        dir: PathBuf,
    }

    impl Window {
        fn new() -> Window {
            let dir = temp_dir("window");
            Window { model: Window::start(&dir), dir }
        }

        fn start(dir: &Path) -> AppModel {
            let mut model = AppModel::new(Arc::new(|| {}));
            model.room_ui.dir = Some(dir.join("rooms"));
            model.room_ui.key_dir = Some(dir.join("keys"));
            let wait = vec!["/C".to_owned(), "ping -n 60 127.0.0.1 >NUL".to_owned()];
            model.room_ui.fake_agent = Some(("cmd.exe".to_owned(), wait));
            model.recent_folders = vec![dir.to_string_lossy().into_owned()];
            model.sync_ui();
            model
        }

        /// Ends Miny the way it ends when its window is closed, and starts it again.
        fn restart(&mut self) {
            let mut effects = self.model.reduce(AppEvent::CloseRequested);
            if !effects.exit_app {
                effects = self.key(AppKey::Enter);
            }
            assert!(effects.exit_app);
            let saved = self.model.exit_state_snapshot.take().unwrap();
            assert!(saved.sessions.is_empty(), "the room starts its agents itself");
            assert!(saved.recent_sessions.is_empty(), "and goes on with their conversations");
            self.model = Window::start(&self.dir);
        }

        fn hit(&mut self, target: HitTarget) -> Effects {
            self.model.reduce(AppEvent::Hit { target, pointer_logical: (40.0, 50.0) })
        }

        fn key(&mut self, key: AppKey) -> Effects {
            self.model.reduce(AppEvent::KeyPress { key, text: None, mods: PLAIN })
        }

        fn write(&mut self, text: &str) {
            for c in text.chars() {
                let c = c.to_string();
                self.model.reduce(AppEvent::KeyPress { key: AppKey::Char(c.clone()), text: Some(c), mods: PLAIN });
            }
        }

        fn create(&mut self) {
            self.hit(HitTarget::FeatureEntry(FEATURE));
            self.write("Sipariş");
            self.key(AppKey::Tab);
            self.write("Efe");
            self.key(AppKey::Enter);
        }

        /// Adds an agent that need not be installed here.
        fn add(&mut self, kind: UiAgent, nick: &str) {
            self.hit(HitTarget::RoomAddAgent);
            let Some(RoomDialog::AddAgent(d)) = &mut self.model.ui.room_dialog else {
                panic!("no pop-up");
            };
            d.kinds.iter_mut().for_each(|k| k.1 = true);
            self.hit(HitTarget::RoomDialogKind(kind));
            for _ in 0..30 {
                self.key(AppKey::Backspace);
            }
            self.write(nick);
            self.hit(HitTarget::RoomDialogOk);
        }

        fn room(&self) -> &RoomData {
            match &self.model.ui.content {
                MainContent::Room(data) => data,
                other => panic!("the room is not shown: {other:?}"),
            }
        }

        fn host(&self) -> &RoomHost {
            &self.model.room.as_ref().unwrap().host
        }

        fn seat(&self, name: &str) -> SeatId {
            self.host().room().seats().iter().find(|s| s.name == name).unwrap().id
        }

        fn keys(&self) -> Vec<PathBuf> {
            let dir = std::fs::read_dir(self.dir.join("keys"));
            dir.into_iter().flatten().flatten().map(|e| e.path()).collect()
        }

        /// What the agent of `seat` gets when it calls `tool`, over the same program and connection as
        /// a real one.
        fn call(&mut self, seat: SeatId, tool: &str, args: &str) -> String {
            let id = self.host().session(seat).unwrap();
            let key = self.dir.join("keys").join(format!("{}-{}.json", std::process::id(), id.as_ui_id()));
            self.call_with(key, tool, args)
        }

        fn call_with(&mut self, key: PathBuf, tool: &str, args: &str) -> String {
            let request = format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#
            );
            let caller = std::thread::spawn(move || {
                let mut out = Vec::new();
                miny_room::serve(request.as_bytes(), &mut out, &key).unwrap();
                String::from_utf8(out).unwrap()
            });
            let started = Instant::now();
            while !caller.is_finished() && started.elapsed() < Duration::from_secs(20) {
                self.model.tick_room(Instant::now(), now_ms());
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(caller.is_finished(), "{tool} got no answer");
            caller.join().unwrap()
        }

        fn start_dialog(&self) -> &StartDialog {
            match &self.model.ui.room_dialog {
                Some(RoomDialog::Start(d)) => d,
                other => panic!("not the start pop-up: {other:?}"),
            }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            self.model.manager.terminate_all();
            self.model.room = None;
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn create_add_agent_talk_close_reopen() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        assert_eq!((w.model.ui.features[1].label.as_str(), w.model.ui.features[1].status.as_str()), ("Ortak oda", "Kapalı"));
        w.create();
        assert_eq!((w.room().name.as_str(), w.room().seats.len()), ("Sipariş", 1));
        assert_eq!(w.model.ui.room_tab, Some(RoomTab { name: "Sipariş".into(), active: true }));

        w.add(UiAgent::Claude, "Bıdık");
        w.add(UiAgent::Codex, "Zilli");
        assert!(w.model.ui.room_dialog.is_none());
        assert_eq!(w.model.manager.sessions().len(), 2);
        assert_eq!(w.room().seats.len(), 3, "the room stays in front of the started agents");
        assert_eq!(w.model.ui.features[1].status, "2 ajan");
        let titles: Vec<&str> = w.model.ui.sessions.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Bıdık · ortak oda", "Zilli · ortak oda"]);

        w.write("@b");
        let offered: Vec<&str> = w.room().composer.suggestions.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(offered, ["Bıdık"]);
        w.key(AppKey::Enter);
        w.write("planı çıkar");
        assert_eq!(w.room().composer.text, "@Bıdık planı çıkar");
        w.key(AppKey::Enter);
        assert_eq!((w.room().rows.len(), w.room().composer.text.as_str()), (1, ""));
        w.hit(HitTarget::RoomSeatMode(w.seat("Zilli").0));
        assert_eq!(w.room().seats[2].free, Some(true));

        w.hit(HitTarget::RoomClose);
        assert!(w.model.ui.confirm.is_some());
        w.key(AppKey::Escape);
        assert!(w.model.ui.confirm.is_none() && w.model.room.is_some());
        w.hit(HitTarget::RoomClose);
        w.key(AppKey::Enter);
        assert!(w.model.room.is_none() && w.model.manager.sessions().is_empty());
        assert!(w.model.recent_sessions.is_empty(), "their conversations go on in the room");
        assert!(matches!(w.model.ui.content, MainContent::Welcome { .. }));

        w.hit(HitTarget::FeatureEntry(FEATURE));
        assert_eq!(w.start_dialog().my_name.text, "Efe");
        assert!(w.start_dialog().rooms[0].1.ends_with("2 ajan"), "{:?}", w.start_dialog().rooms);
        w.hit(HitTarget::RoomDialogRoom(0));
        let Some(RoomDialog::Permissions(d)) = w.model.ui.room_dialog.clone() else {
            panic!("permissions are asked at every opening");
        };
        assert!(d.agents.len() == 2 && d.agents.iter().all(|a| !a.requests && !a.commands));
        assert!(w.model.manager.sessions().is_empty(), "nobody starts before the answer");
        let (bidik, zilli) = (w.seat("Bıdık"), w.seat("Zilli"));
        w.hit(HitTarget::RoomDialogPermission(bidik.0, Permission::Commands));
        w.hit(HitTarget::RoomDialogOk);
        assert_eq!(w.model.manager.sessions().len(), 2);
        let allowed = |w: &Window, seat| w.host().room().seat(seat).unwrap().permissions;
        assert_eq!(allowed(&w, bidik), AgentPermissions { external_requests: true, commands: true });
        assert_eq!(allowed(&w, zilli), AgentPermissions::default());
        assert_eq!(w.room().rows.len(), 1);
        assert_eq!(w.room().seats[2].free, Some(true));
    }

    #[test]
    fn the_room_opens_again_after_miny_was_closed() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        let seat = w.seat("Bıdık");
        let id = w.host().session(seat).unwrap();
        w.model.manager.set_resume_id(id, Some("0b7f3a52-1111-4222-8333-444455556666".into()));
        w.write("merhaba");
        w.key(AppKey::Enter);
        w.restart();
        assert!(w.model.room.is_none());
        w.hit(HitTarget::FeatureEntry(FEATURE));
        w.hit(HitTarget::RoomDialogRoom(0));
        w.key(AppKey::Escape);
        assert!(w.model.room.is_none(), "without an answer the room is not entered");
        assert!(w.model.manager.sessions().is_empty());
        w.hit(HitTarget::FeatureEntry(FEATURE));
        w.hit(HitTarget::RoomDialogRoom(0));
        w.hit(HitTarget::None);
        assert!(w.model.ui.room_dialog.is_some(), "a click beside it is no answer");
        let me = w.host().me();
        assert!(!w.host().room().permissions_confirmed(me));
        w.key(AppKey::Enter);
        assert!(w.host().room().permissions_confirmed(me));
        assert_eq!((w.room().rows.len(), w.room().seats.len()), (1, 2));
        assert_eq!(w.host().resume(seat), Some("0b7f3a52-1111-4222-8333-444455556666"), "it goes on in its conversation");
    }

    #[test]
    fn commands_are_only_allowed_together_with_requests() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.hit(HitTarget::RoomAddAgent);
        let row = |w: &Window| match &w.model.ui.room_dialog {
            Some(RoomDialog::AddAgent(d)) => (d.permission.requests, d.permission.commands),
            other => panic!("no pop-up: {other:?}"),
        };
        assert_eq!(row(&w), (false, false));
        w.hit(HitTarget::RoomDialogPermission(0, Permission::Commands));
        assert_eq!(row(&w), (true, true));
        w.hit(HitTarget::RoomDialogPermission(0, Permission::Requests));
        assert_eq!(row(&w), (false, false));
        w.hit(HitTarget::RoomDialogPermission(0, Permission::Requests));
        let Some(RoomDialog::AddAgent(d)) = &mut w.model.ui.room_dialog else {
            unreachable!();
        };
        d.kinds.iter_mut().for_each(|k| k.1 = true);
        w.hit(HitTarget::RoomDialogKind(UiAgent::Claude));
        w.hit(HitTarget::RoomDialogOk);
        let seat = w.host().room().seat(w.seat("Bıdık")).unwrap();
        assert_eq!(seat.permissions, AgentPermissions { external_requests: true, commands: false });
    }

    #[test]
    fn agents_speak_in_the_room_through_their_own_connection() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        assert!(w.keys().is_empty(), "nothing listens before the first agent");
        w.add(UiAgent::Claude, "Bıdık");
        w.add(UiAgent::Codex, "Zilli");
        assert_eq!(w.keys().len(), 2);
        let (bidik, zilli) = (w.seat("Bıdık"), w.seat("Zilli"));
        assert!(w.call(bidik, "room_say", r#"{"text":"Merhaba, ben geldim."}"#).contains("Gönderildi"));
        assert!(w.call(zilli, "room_status", "{}").contains("Zilli"));
        let said = w.host().room().recent(5).iter().map(|m| (m.from, m.text.clone())).collect::<Vec<_>>();
        assert_eq!(said, [(bidik, "Merhaba, ben geldim.".to_owned())]);
        w.model.tick_room(Instant::now() + Duration::from_secs(1), now_ms());
        assert_eq!(w.room().rows.len(), 1, "it is on the screen without a click");

        // A key ends with its session.
        let old = w.keys().into_iter().find(|k| k.to_string_lossy().contains("-s1.")).unwrap();
        let copy = w.dir.join("copy.json");
        std::fs::copy(&old, &copy).unwrap();
        w.hit(HitTarget::RoomSeatMenu(bidik.0));
        w.hit(HitTarget::RoomMenuItem(1));
        assert!(!old.exists() && w.keys().len() == 2);
        assert!(w.call_with(copy, "room_say", r#"{"text":"hâlâ buradayım"}"#).contains("bir odada değil"));
        assert!(w.call(bidik, "room_say", r#"{"text":"Döndüm."}"#).contains("Gönderildi"));
        assert_eq!(w.host().room().recent(5).len(), 2);
    }

    #[test]
    fn closing_the_app_saves_the_room_and_removes_keys() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        for close_room in [true, false] {
            w.create();
            w.add(UiAgent::Claude, "Bıdık");
            assert_eq!(w.keys().len(), 1);
            if close_room {
                w.hit(HitTarget::RoomClose);
                w.hit(HitTarget::ConfirmOk);
            } else {
                w.restart();
            }
            assert!(w.keys().is_empty());
        }
        assert_eq!(room_files::list(&w.dir.join("rooms")).len(), 2);
    }

    #[test]
    fn an_agent_whose_tab_was_closed_has_no_key() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        w.hit(HitTarget::TabClose(0));
        w.model.tick_room(Instant::now() + Duration::from_secs(1), now_ms());
        assert!(w.keys().is_empty());
    }

    #[test]
    fn the_remote_entry_still_opens_its_own_panel() {
        let mut w = Window::new();
        w.hit(HitTarget::FeatureEntry(0));
        assert!(w.model.ui.remote_panel.is_some() && w.model.ui.room_dialog.is_none());
        w.hit(HitTarget::FeatureEntry(FEATURE));
        assert!(w.model.ui.remote_panel.is_none() && w.model.ui.room_dialog.is_some());
        w.hit(HitTarget::None);
        assert!(w.model.ui.room_dialog.is_none());
    }

    #[test]
    fn keys_in_the_room_never_reach_a_terminal() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        let ctrl = KeyMods { ctrl: true, ..PLAIN };
        for (key, mods) in [
            (AppKey::Enter, PLAIN),
            (AppKey::Left, PLAIN),
            (AppKey::Escape, PLAIN),
            (AppKey::Tab, PLAIN),
            (AppKey::Char("c".into()), ctrl),
            (AppKey::Char("x".into()), PLAIN),
        ] {
            let text = matches!(key, AppKey::Char(_)).then(|| "x".to_owned());
            let effects = w.model.reduce(AppEvent::KeyPress { key: key.clone(), text, mods });
            assert!(!effects.forward_terminal_key || w.model.active_session.is_none(), "{key:?}");
            assert!(!w.model.ui.picker.open, "{key:?}");
        }
        assert!(w.model.typed_log.take().is_empty());
        assert!(w.model.room_in_front());

        // Its terminal is one click away, and then the keys are for the agent.
        let id = w.host().session(w.seat("Bıdık")).unwrap();
        w.hit(HitTarget::RoomSeatMenu(w.seat("Bıdık").0));
        w.hit(HitTarget::RoomMenuItem(0));
        assert_eq!(w.model.active_session, Some(id));
        assert!(!w.model.room_in_front() && w.model.ui.room_tab.as_ref().is_some_and(|t| !t.active));
        w.hit(HitTarget::RoomTab);
        assert_eq!(w.room().composer.text, "x", "the draft is kept");
    }

    #[test]
    fn an_agent_can_be_restarted_and_taken_out() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        let seat = w.seat("Bıdık");
        let first = w.host().session(seat).unwrap();
        let next = w.model.manager.next_session_id();
        w.hit(HitTarget::RoomSeatMenu(seat.0));
        w.hit(HitTarget::RoomMenuItem(1));
        let second = w.host().session(seat).unwrap();
        assert!(first != second && w.model.manager.session(first).is_none());
        assert_eq!(second, next, "its key is made before it starts");

        // Closing its tab ends the session; the seat waits for a restart.
        w.hit(HitTarget::TabClose(0));
        w.model.tick_room(std::time::Instant::now(), now_ms());
        assert_eq!(w.host().session(seat), None);
        w.hit(HitTarget::RoomTab);
        w.hit(HitTarget::RoomSeatMenu(seat.0));
        assert_eq!(w.model.ui.room_menu.as_ref().unwrap().items.len(), 2);
        w.hit(HitTarget::RoomMenuItem(0));
        assert!(w.host().session(seat).is_some_and(|id| w.model.manager.session(id).is_some()));

        w.hit(HitTarget::RoomSeatMenu(seat.0));
        w.hit(HitTarget::RoomMenuItem(2));
        assert_eq!(w.room().seats.len(), 2, "asked first");
        w.hit(HitTarget::ConfirmCancel);
        assert_eq!(w.room().seats.len(), 2);
        w.hit(HitTarget::RoomSeatMenu(seat.0));
        w.hit(HitTarget::RoomMenuItem(2));
        w.hit(HitTarget::ConfirmOk);
        assert_eq!(w.room().seats.len(), 1);
        assert!(w.model.manager.sessions().is_empty());
    }

    #[test]
    fn the_answer_to_another_question_does_not_close_the_room() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        w.hit(HitTarget::RoomClose);
        w.key(AppKey::Escape);
        let id = w.host().session(w.seat("Bıdık")).unwrap();
        w.hit(HitTarget::SessionRow(id.as_ui_id()));
        let ctrl_shift = KeyMods { ctrl: true, shift: true, alt: false };
        w.model.reduce(AppEvent::KeyPress { key: AppKey::Char("w".into()), text: None, mods: ctrl_shift });
        assert!(w.model.ui.confirm.as_ref().is_some_and(|c| c.title.starts_with("Oturum")));
        w.hit(HitTarget::ConfirmOk);
        assert!(w.model.room.is_some() && w.model.manager.sessions().is_empty());
    }

    #[test]
    fn enter_answers_a_question_while_no_session_is_shown() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        for in_room in [true, false] {
            if !in_room {
                w.model.room.as_mut().unwrap().front = false;
                w.model.sync_ui();
                assert!(matches!(w.model.ui.content, MainContent::Welcome { .. }));
            }
            w.model.reduce(AppEvent::CloseRequested);
            w.key(AppKey::Left);
            assert!(w.model.ui.confirm.is_some() && !w.model.ui.picker.open);
            w.key(AppKey::Escape);
            assert!(w.model.ui.confirm.is_none());
        }
        w.model.reduce(AppEvent::CloseRequested);
        let effects = w.key(AppKey::Enter);
        assert!(effects.exit_app && !w.model.ui.picker.open);
    }

    #[test]
    fn the_window_is_drawn_again_only_when_the_room_changed() {
        let mut w = Window::new();
        w.create();
        assert!(!w.model.sync_room());
        let host = &mut w.model.room.as_mut().unwrap().host;
        let me = host.me();
        let seat = host.add_agent(AgentKind::Claude, "Bıdık", &w.dir).unwrap();
        assert!(w.model.sync_room());
        assert!(!w.model.sync_room());
        let host = &mut w.model.room.as_mut().unwrap().host;
        host.act(|room| room.set_mode(me, seat, WriteMode::Free)).unwrap();
        let later = std::time::Instant::now() + std::time::Duration::from_secs(1);
        assert!(w.model.tick_room(later, now_ms()));
        assert!(!w.model.tick_room(later + std::time::Duration::from_secs(1), now_ms()));
    }

    #[test]
    fn what_cannot_work_is_refused_with_a_reason() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.hit(HitTarget::FeatureEntry(FEATURE));
        w.key(AppKey::Enter);
        assert!(w.model.room.is_none(), "a room needs a name");
        w.write("Oda");
        w.hit(HitTarget::RoomDialogField(1));
        w.write("E f");
        assert!(w.start_dialog().my_name.error.is_some() && !w.start_dialog().can_create);
        w.key(AppKey::Backspace);
        w.key(AppKey::Backspace);
        assert!(w.start_dialog().can_create);
        w.key(AppKey::Tab);
        for _ in 0..3 {
            w.key(AppKey::Backspace);
        }
        w.key(AppKey::Space);
        assert!(!w.start_dialog().can_create, "a blank name is no name");
        w.write("Oda");
        w.key(AppKey::Enter);
        assert!(w.model.room.is_some());

        w.add(UiAgent::Agy, "Jöle");
        w.add(UiAgent::Codex, "JÖLE");
        let Some(RoomDialog::AddAgent(d)) = &w.model.ui.room_dialog else {
            panic!("the name is taken");
        };
        assert!(d.nick.error.is_some() && !d.can_add);
        w.key(AppKey::Escape);
        w.add(UiAgent::Agy, "Jöle2");
        let Some(RoomDialog::AddAgent(d)) = &w.model.ui.room_dialog else {
            panic!("one agy in each folder");
        };
        assert!(d.error.as_ref().is_some_and(|e| e.contains("agy")), "{:?}", d.error);
        w.key(AppKey::Escape);

        // The pop-up offers a free nickname and follows the kind until one is typed.
        w.hit(HitTarget::RoomAddAgent);
        w.hit(HitTarget::RoomDialogKind(UiAgent::Agy));
        let nick = |w: &Window| match &w.model.ui.room_dialog {
            Some(RoomDialog::AddAgent(d)) => d.nick.text.clone(),
            _ => String::new(),
        };
        assert_eq!(nick(&w), "Jöle2");
        w.hit(HitTarget::RoomDialogKind(UiAgent::Claude));
        assert_eq!(nick(&w), "Bıdık");
        for _ in 0..5 {
            w.key(AppKey::Backspace);
        }
        w.write("Kaptan");
        w.hit(HitTarget::RoomDialogKind(UiAgent::Agy));
        assert_eq!(nick(&w), "Kaptan", "a typed nickname is kept");
        let ctrl = KeyMods { ctrl: true, ..PLAIN };
        let typed = |mods| AppEvent::KeyPress { key: AppKey::Char("b".into()), text: Some("b".into()), mods };
        w.model.reduce(typed(ctrl));
        assert_eq!(nick(&w), "Kaptan", "a shortcut is not a letter");
        w.model.reduce(typed(KeyMods { alt: true, ..ctrl }));
        assert_eq!(nick(&w), "Kaptanb", "AltGr writes letters");
        for here in [true, false] {
            if let Some(RoomDialog::AddAgent(d)) = &mut w.model.ui.room_dialog {
                d.kinds.iter_mut().for_each(|k| k.1 = here);
            }
            w.hit(HitTarget::RoomDialogKind(UiAgent::Claude));
            let Some(RoomDialog::AddAgent(d)) = &w.model.ui.room_dialog else {
                unreachable!();
            };
            assert_eq!(d.can_add, here, "only what is installed can be added");
        }
        w.model.reduce(AppEvent::FolderPicked(crate::model::FolderPickOutcome::Selected(w.dir.join("yok"))));
        w.hit(HitTarget::RoomDialogOk);
        assert!(w.model.ui.room_dialog.is_some(), "the folder is not there");
    }

    #[test]
    fn suggestions_close_and_pasted_text_goes_into_the_message() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Window::new();
        w.create();
        w.add(UiAgent::Claude, "Bıdık");
        w.write("@");
        assert_eq!(w.room().composer.suggestions.len(), 1, "one agent is not everybody");
        w.key(AppKey::Backspace);
        w.add(UiAgent::Codex, "Zilli");
        w.write("@");
        assert_eq!(w.room().composer.suggestions.len(), 3);
        w.key(AppKey::Down);
        assert_eq!(w.room().composer.picked, 1);
        w.key(AppKey::Up);
        w.key(AppKey::Up);
        w.key(AppKey::Tab);
        assert_eq!(w.room().composer.text, "@hepsi ");
        w.write("@z");
        w.key(AppKey::Escape);
        assert!(w.room().composer.suggestions.is_empty());
        w.write("i");
        assert!(w.room().composer.suggestions.is_empty(), "closed for this tag");
        w.model.reduce(AppEvent::PasteText(" bir\r\niki @".into()));
        assert_eq!(w.room().composer.text, "@hepsi @zi bir\niki @");
        assert_eq!(w.room().composer.suggestions.len(), 3);
        w.hit(HitTarget::RoomSuggestion(1));
        assert_eq!(w.room().composer.text, "@hepsi @zi bir\niki @Zilli ");
        w.hit(HitTarget::RoomSend);
        assert_eq!(w.room().rows.len(), 1);
        w.write("@zilli");
        assert!(w.room().composer.suggestions.is_empty(), "nothing is left to complete");
        w.key(AppKey::Backspace);
        assert_eq!(w.room().composer.suggestions.len(), 1);
        w.model.reduce(AppEvent::KeyPress { key: AppKey::Left, text: None, mods: KeyMods { shift: true, ..PLAIN } });
        assert!(w.room().composer.suggestions.is_empty(), "marked text is not completed");
        w.write(" ");
        w.model.room.as_mut().unwrap().edit = crate::text_edit::TextEdit::default();

        // A tag put in front of a word does not get a second space.
        w.write("@z bak");
        for _ in 0..4 {
            w.key(AppKey::Left);
        }
        w.key(AppKey::Enter);
        assert_eq!(w.room().composer.text, "@Zilli bak");

        // Letters typed into the search stay out of the message.
        w.model.ui.search_focused = true;
        w.write("ara");
        assert_eq!(w.room().composer.text, "@Zilli bak");
        w.model.ui.search_focused = false;
        w.hit(HitTarget::RoomSend);
        w.write("  boşluklu  ");
        w.key(AppKey::Enter);
        let last = w.host().room().recent(1).last().map(|m| m.text.clone());
        assert_eq!(last.as_deref(), Some("boşluklu"));
        w.hit(HitTarget::RoomSend);
        assert_eq!(w.room().rows.len(), 3, "an empty message is not sent");
    }
}
