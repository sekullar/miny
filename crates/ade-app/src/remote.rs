//! Remote management inside the app: the [`RemoteHub`] (pairing, devices, persistence and the
//! status the Settings row shows) and the [`Runtime`] that talks to the Phoneix bridge on two small
//! background threads. Both exist only while the setting is on; when it is off nothing here runs,
//! holds memory, or opens a connection.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ade_remote::{
    Backend, BridgeClient, BridgeError, DeviceId, DeviceState, EventKind, Incoming, Level,
    PairingRequest, Relay, Service, Stored, StoredDevice, store,
};

/// Milliseconds since the Unix epoch (the clock the wire format uses).
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Where paired devices are kept: next to the state file (so tests and portable setups follow
/// `MINY_STATE_PATH`).
pub fn store_path() -> PathBuf {
    ade_state::default_state_path().with_file_name("remote.dat")
}

/// State of the link to the phone, as far as the desktop can tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Starting,
    /// Phoneix is not running (or its token changed and is being re-read).
    PhoneixMissing,
    /// The Phoneix phone app is too old for the bridge.
    PhoneOutdated,
    /// Waiting for the user to allow Miny on the phone.
    WaitingPermission,
    Denied,
    Ready { via: Option<String>, phone_online: bool },
}

/// What the desktop user is asked to decide through the confirm dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteConfirm {
    /// The one-time code is on screen, waiting for the phone to use it.
    ShowCode,
    ApprovePairing,
    Revoke(DeviceId),
}

pub struct RemoteHub {
    pub service: Service,
    pub relay: Relay,
    path: Option<PathBuf>,
    /// The stored file exists but could not be read: it is left untouched and nothing is saved
    /// over it, so a transient problem cannot erase the pairings.
    load_failed: bool,
    code: Option<String>,
    push_due: bool,
    pub link: Link,
}

impl RemoteHub {
    /// Open the hub, loading previously paired devices from `path` (`None`: memory only, tests).
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let mut load_failed = false;
        if let Some(p) = &path {
            match store::load(p) {
                Ok(Some(stored)) => {
                    service = Service::with_devices(stored.book());
                    for d in &stored.devices {
                        relay.add_device(d.id, d.key);
                    }
                }
                Ok(None) => {}
                Err(_) => load_failed = true,
            }
        }
        Self { service, relay, path, load_failed, code: None, push_due: false, link: Link::Starting }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if self.load_failed {
            return;
        }
        let devices = self
            .service
            .devices()
            .devices()
            .iter()
            .filter_map(|d| match d.state {
                DeviceState::Active(level) => Some(StoredDevice {
                    id: d.id,
                    name: d.name.clone(),
                    level,
                    key: self.relay.key_of(d.id)?,
                }),
                _ => None,
            })
            .collect();
        let _ = store::save(path, &Stored { next_id: self.service.devices().next_id(), devices });
    }

    pub fn handle_wire(&mut self, backend: &mut dyn Backend, wire: &str, now_ms: u64) -> String {
        self.relay.handle(&mut self.service, backend, wire, now_ms)
    }

    pub fn publish(&mut self, kind: EventKind, session: &str) {
        self.service.publish(kind, session, None);
        self.push_due = true;
    }

    /// Wire messages that tell the phone "something happened, ask for events".
    pub fn take_pushes(&mut self, now_ms: u64) -> Vec<String> {
        if !std::mem::take(&mut self.push_due) {
            return Vec::new();
        }
        self.service
            .devices()
            .devices()
            .iter()
            .filter(|d| matches!(d.state, DeviceState::Active(_)))
            .filter_map(|d| self.relay.seal_for(d.id, r#"{"push":"events"}"#, now_ms))
            .collect()
    }

    /// The device currently paired, if any.
    pub fn paired_device(&self) -> Option<(DeviceId, String, Level)> {
        self.service.devices().devices().iter().find_map(|d| match d.state {
            DeviceState::Active(level) => Some((d.id, d.name.clone(), level)),
            _ => None,
        })
    }

    pub fn start_pairing(&mut self, now_ms: u64) -> bool {
        match self.relay.start_pairing(now_ms) {
            Ok(code) => {
                self.code = Some(code);
                true
            }
            Err(_) => false,
        }
    }

    /// The code to type on the phone while pairing is open.
    pub fn code_text(&self, now_ms: u64) -> Option<&str> {
        self.code.as_deref().filter(|_| self.relay.pairing_active(now_ms))
    }

    pub fn cancel_pairing(&mut self) {
        self.relay.cancel_pairing();
        self.code = None;
    }

    pub fn pending(&self, now_ms: u64) -> Option<PairingRequest> {
        self.relay.pairing_request(now_ms)
    }

    pub fn approve(&mut self, now_ms: u64) -> bool {
        let done = self.relay.approve_pairing(&mut self.service, Level::Full, now_ms).is_some();
        if done {
            self.code = None;
            self.save();
        }
        done
    }

    pub fn deny(&mut self, now_ms: u64) {
        self.relay.deny_pairing(&mut self.service, now_ms);
        self.code = None;
    }

    pub fn revoke(&mut self, id: DeviceId) {
        self.relay.revoke_device(&mut self.service, id);
        self.save();
    }

    /// One line for the Settings row.
    pub fn status_text(&self, now_ms: u64) -> String {
        if self.load_failed {
            return "Kayıt dosyası okunamadı".into();
        }
        if let Some(p) = self.pending(now_ms) {
            return format!("Onay bekliyor: {}", p.name);
        }
        if self.code_text(now_ms).is_some() {
            return "Telefondan kod bekleniyor".into();
        }
        if let Some((_, name, _)) = self.paired_device() {
            return match &self.link {
                Link::Ready { via: Some(via), phone_online: true } => {
                    format!("{name} bağlı ({})", via_label(via))
                }
                Link::Ready { phone_online: true, .. } => format!("{name} bağlı"),
                Link::Ready { .. } => format!("{name} · çevrimdışı"),
                other => format!("{name} · {}", link_label(other)),
            };
        }
        link_label(&self.link).to_owned()
    }

    /// What the pop-up shows, derived from the same state as the Settings row.
    pub fn panel(&self, now_ms: u64) -> ade_ui::RemotePanelData {
        use ade_ui::RemoteStage;
        let stage = if self.load_failed {
            RemoteStage::Problem(
                "Eşleşme kaydı okunamadı. Dosya silinmedi; bozuksa telefonu yeniden eşleştirmek için dosyayı kaldırman gerekir.".into(),
            )
        } else if let Some(p) = self.pending(now_ms) {
            RemoteStage::Approval(p.name)
        } else if let Some(code) = self.code_text(now_ms) {
            RemoteStage::Code(code.to_owned())
        } else if let Some((_, name, _)) = self.paired_device() {
            RemoteStage::Paired {
                name,
                online: matches!(self.link, Link::Ready { phone_online: true, .. }),
            }
        } else {
            RemoteStage::Ready
        };
        let link_note = match &self.link {
            Link::Starting => "Phoneix aranıyor…".to_owned(),
            Link::PhoneixMissing => "Phoneix çalışmıyor; telefonla bağlantı için açık olması gerekir.".to_owned(),
            Link::PhoneOutdated => "Telefondaki Phoneix güncel değil.".to_owned(),
            Link::WaitingPermission => "Telefonda Phoneix'ten Miny'ye izin vermen bekleniyor.".to_owned(),
            Link::Denied => "Telefonda Phoneix, Miny'nin kullanımını reddetti.".to_owned(),
            Link::Ready { via: Some(via), .. } => format!("Phoneix bağlı ({})", via_label(via)),
            Link::Ready { .. } => "Phoneix bağlı".to_owned(),
        };
        ade_ui::RemotePanelData {
            stage,
            status: self.status_text(now_ms),
            link_note,
            action: self.action_label(now_ms).to_owned(),
            app_qr: false,
        }
    }

    /// Two words for the sidebar `Features` entry, and whether the feature is working right now.
    pub fn short_status(&self, now_ms: u64) -> (String, bool) {
        if self.load_failed {
            return ("Hata".into(), false);
        }
        if self.pending(now_ms).is_some() {
            return ("Onay bekliyor".into(), false);
        }
        if self.code_text(now_ms).is_some() {
            return ("Kod bekliyor".into(), false);
        }
        if self.paired_device().is_some() {
            return match &self.link {
                Link::Ready { phone_online: true, .. } => ("Bağlı".into(), true),
                Link::Ready { .. } => ("Telefon çevrimdışı".into(), false),
                Link::PhoneixMissing | Link::Starting => ("Phoneix yok".into(), false),
                _ => ("Bağlı değil".into(), false),
            };
        }
        ("Eşleşme yok".into(), false)
    }

    /// Label of the row's button, empty when nothing can be done right now.
    pub fn action_label(&self, now_ms: u64) -> &'static str {
        if self.load_failed || self.pending(now_ms).is_some() {
            ""
        } else if self.paired_device().is_some() {
            "Kaldır"
        } else if self.relay.pairing_active(now_ms) {
            "İptal"
        } else {
            "Eşleştir"
        }
    }
}

fn via_label(via: &str) -> &'static str {
    match via {
        "lan" => "yerel ağ",
        "tailscale" => "Tailscale",
        _ => "çevrimdışı",
    }
}

fn link_label(link: &Link) -> &'static str {
    match link {
        Link::Starting => "Phoneix aranıyor…",
        Link::PhoneixMissing => "Phoneix çalışmıyor",
        Link::PhoneOutdated => "Telefondaki Phoneix güncel değil",
        Link::WaitingPermission => "Telefonda izin bekleniyor",
        Link::Denied => "Telefonda izin reddedildi",
        Link::Ready { .. } => "Eşleşmiş telefon yok",
    }
}

// ---------------------------------------------------------------------------------------------
// Phoneix bridge runtime
// ---------------------------------------------------------------------------------------------

/// What the background threads report to the main loop.
#[derive(Debug)]
pub enum RemoteWake {
    Message(Incoming),
    Link(Link),
}

enum Outgoing {
    Reply { id: String, data: String },
    Send { data: String },
}

/// How long a pushed hint stays queued in Phoneix while the phone is out of reach.
const PUSH_TTL_MS: u64 = 10 * 60_000;
const REGISTER_EVERY: Duration = Duration::from_secs(60);
const REGISTER_EVERY_WHILE_WAITING: Duration = Duration::from_secs(15);

type Wake = Arc<dyn Fn(RemoteWake) + Send + Sync>;

pub struct Runtime {
    stop: Arc<AtomicBool>,
    outbox: Sender<Outgoing>,
}

impl Runtime {
    /// Start the poller and the sender. Messages that arrive after `stop` are dropped by the
    /// threads themselves; a poll in flight finishes first (at most 25 s, then the thread ends).
    pub fn start(wake: Wake) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let client: Arc<Mutex<Option<BridgeClient>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        {
            let (stop, client) = (stop.clone(), client.clone());
            let _ = thread::Builder::new()
                .name("miny-remote-poll".into())
                .spawn(move || poll_loop(&stop, &client, &wake));
        }
        {
            let stop = stop.clone();
            let _ = thread::Builder::new()
                .name("miny-remote-send".into())
                .spawn(move || send_loop(&stop, &client, &rx));
        }
        Self { stop, outbox: tx }
    }

    pub fn reply(&self, id: String, data: String) {
        let _ = self.outbox.send(Outgoing::Reply { id, data });
    }

    pub fn push(&self, data: String) {
        let _ = self.outbox.send(Outgoing::Send { data });
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn read_client() -> Option<BridgeClient> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let text = std::fs::read_to_string(PathBuf::from(home).join(".dynbar-ecosystem").join("phoneix.json")).ok()?;
    BridgeClient::from_config(&text)
}

fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let end = Instant::now() + total;
    while !stop.load(Ordering::Acquire) && Instant::now() < end {
        thread::sleep(Duration::from_millis(200));
    }
}

fn poll_loop(stop: &AtomicBool, shared: &Mutex<Option<BridgeClient>>, wake: &Wake) {
    let mut last_link: Option<Link> = None;
    let report = |link: Link, last: &mut Option<Link>| {
        if last.as_ref() != Some(&link) {
            *last = Some(link.clone());
            wake(RemoteWake::Link(link));
        }
    };
    let mut registered: Option<(Instant, Option<bool>)> = None;
    while !stop.load(Ordering::Acquire) {
        let Some(client) = read_client() else {
            *shared.lock().unwrap_or_else(|e| e.into_inner()) = None;
            report(Link::PhoneixMissing, &mut last_link);
            sleep_unless_stopped(stop, Duration::from_secs(10));
            continue;
        };
        *shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(client.clone());

        let due = registered.is_none_or(|(at, allowed)| {
            at.elapsed() >= if allowed == Some(true) { REGISTER_EVERY } else { REGISTER_EVERY_WHILE_WAITING }
        });
        if due {
            match client.register() {
                Ok(allowed) => {
                    registered = Some((Instant::now(), allowed));
                    let link = match allowed {
                        Some(true) => {
                            let status = client.status().ok();
                            Link::Ready {
                                via: status.as_ref().and_then(|s| s.via.clone()),
                                phone_online: status.as_ref().is_some_and(|s| s.phone_online),
                            }
                        }
                        Some(false) => Link::Denied,
                        None => Link::WaitingPermission,
                    };
                    report(link, &mut last_link);
                }
                Err(BridgeError::BadResponse) => {
                    report(Link::PhoneOutdated, &mut last_link);
                    sleep_unless_stopped(stop, Duration::from_secs(30));
                    continue;
                }
                Err(_) => {
                    registered = None;
                    report(Link::PhoneixMissing, &mut last_link);
                    sleep_unless_stopped(stop, Duration::from_secs(10));
                    continue;
                }
            }
        }
        if registered.is_some_and(|(_, allowed)| allowed != Some(true)) {
            sleep_unless_stopped(stop, Duration::from_secs(5));
            continue;
        }

        let started = Instant::now();
        match client.poll(ade_remote::bridge::POLL_WAIT_MS) {
            Ok(messages) => {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                for message in messages {
                    wake(RemoteWake::Message(message));
                }
                // An answer that comes back at once with nothing in it must not become a busy loop.
                if started.elapsed() < Duration::from_secs(1) {
                    sleep_unless_stopped(stop, Duration::from_secs(2));
                }
            }
            Err(_) => {
                // Phoneix restarted (registration is forgotten) or went away: register again.
                registered = None;
                sleep_unless_stopped(stop, Duration::from_secs(5));
            }
        }
    }
}

fn send_loop(stop: &AtomicBool, shared: &Mutex<Option<BridgeClient>>, rx: &Receiver<Outgoing>) {
    while !stop.load(Ordering::Acquire) {
        let item = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(item) => item,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let client = shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(client) = client else { continue };
        let _ = match item {
            Outgoing::Reply { id, data } => client.reply(&id, &data),
            Outgoing::Send { data } => client.send(&data, PUSH_TTL_MS),
        };
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// A backend with no sessions: pairing and authentication tests do not need any.
    struct NoSessions;
    impl Backend for NoSessions {
        fn sessions(&self) -> Vec<ade_remote::SessionInfo> {
            Vec::new()
        }
        fn snapshot(&mut self, _s: &str, _m: usize) -> Option<ade_remote::json::Value> {
            None
        }
    }

    use super::*;
    use ade_remote::channel::{self, Direction, Kind};
    use ade_remote::crypto;
    use ade_remote::json::{self, Value};

    const NOW: u64 = 1_800_000_000_000;

    fn temp_store(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("miny-hub-{name}-{}", std::process::id())).join("remote.dat")
    }

    /// Run the whole pairing from the phone's side through the hub.
    fn pair(hub: &mut RemoteHub, name: &str) -> (DeviceId, [u8; 32]) {
        assert!(hub.start_pairing(NOW));
        let code = hub.code.clone().unwrap();
        let secret = parse_code(&code);
        let pk = crypto::hmac_sha256(&secret, b"miny-pairing-v1").unwrap();
        let send = |hub: &mut RemoteHub, at: u64, text: &str| -> Value {
            let env = channel::seal_message(&pk, Kind::Pairing, Direction::ToDesktop, 0, at, text.as_bytes()).unwrap();
            let wire = json::to_string(&Value::object(vec![
                ("v", Value::uint(1)),
                ("pair", Value::uint(1)),
                ("m", Value::str(crypto::to_base64(&env))),
            ]));
            let reply = json::parse(&hub.handle_wire(&mut NoSessions, &wire, at + 1), 1 << 20).unwrap();
            let env = crypto::from_base64(reply.get("m").unwrap().as_str().unwrap()).unwrap();
            let payload = channel::open_message(&pk, Kind::Pairing, Direction::ToPhone, 0, &env, at + 2, &mut channel::new_replay_guard()).unwrap();
            json::parse(std::str::from_utf8(&payload).unwrap(), 1 << 20).unwrap()
        };
        let hello = format!(r#"{{"op":"hello","name":"{name}"}}"#);
        assert_eq!(send(hub, NOW + 10, &hello).get("state").and_then(Value::as_str), Some("pending"));
        assert_eq!(hub.pending(NOW + 11).unwrap().name, name);
        assert!(hub.approve(NOW + 12));
        let done = send(hub, NOW + 20, r#"{"op":"status"}"#);
        assert_eq!(done.get("state").and_then(Value::as_str), Some("approved"));
        let key: [u8; 32] = crypto::from_base64(done.get("key").unwrap().as_str().unwrap()).unwrap().try_into().unwrap();
        (done.get("device").and_then(Value::as_u64).unwrap(), key)
    }

    fn parse_code(code: &str) -> [u8; 16] {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let (mut bits, mut have, mut out) = (0u32, 0, Vec::new());
        for c in code.chars().filter(|c| *c != '-') {
            bits = (bits << 5) | A.iter().position(|&b| b as char == c).unwrap() as u32;
            have += 5;
            if have >= 8 {
                out.push((bits >> (have - 8)) as u8);
                have -= 8;
            }
        }
        out.try_into().unwrap()
    }

    #[test]
    fn pairing_is_remembered_across_restarts_and_revoking_forgets_it() {
        let path = temp_store("persist");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let mut hub = RemoteHub::open(Some(path.clone()));
        assert_eq!(hub.action_label(NOW), "Eşleştir");
        let (device, key) = pair(&mut hub, "Galaxy A36");
        assert_eq!(hub.paired_device().map(|d| d.1), Some("Galaxy A36".to_owned()));
        assert_eq!(hub.action_label(NOW + 30), "Kaldır");

        // A new process: the device and its key are back, and the old key still works.
        let mut again = RemoteHub::open(Some(path.clone()));
        assert_eq!(again.paired_device().map(|d| d.0), Some(device));
        let env = channel::seal_message(&key, Kind::Message, Direction::ToDesktop, device, NOW + 40, br#"{"v":1,"id":1,"op":"list"}"#).unwrap();
        let wire = json::to_string(&Value::object(vec![
            ("v", Value::uint(1)),
            ("dev", Value::uint(device)),
            ("m", Value::str(crypto::to_base64(&env))),
        ]));
        let reply = json::parse(&again.handle_wire(&mut NoSessions, &wire, NOW + 41), 1 << 20).unwrap();
        assert!(reply.get("err").is_none(), "the restored device must be answered");

        again.revoke(device);
        let after = RemoteHub::open(Some(path.clone()));
        assert!(after.paired_device().is_none(), "revoking is permanent");
        assert_eq!(after.action_label(NOW), "Eşleştir");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_damaged_store_is_reported_and_never_overwritten() {
        let path = temp_store("damaged");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"bozuk dosya").unwrap();
        let mut hub = RemoteHub::open(Some(path.clone()));
        assert_eq!(hub.status_text(NOW), "Kayıt dosyası okunamadı");
        assert_eq!(hub.action_label(NOW), "");
        hub.revoke(1);
        assert_eq!(std::fs::read(&path).unwrap(), b"bozuk dosya", "the file is left as it was");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn status_text_follows_the_pairing_and_link_state() {
        let mut hub = RemoteHub::open(None);
        assert_eq!(hub.status_text(NOW), "Phoneix aranıyor…");
        hub.link = Link::WaitingPermission;
        assert_eq!(hub.status_text(NOW), "Telefonda izin bekleniyor");
        hub.link = Link::Ready { via: Some("tailscale".into()), phone_online: true };
        assert_eq!(hub.status_text(NOW), "Eşleşmiş telefon yok");
        assert!(hub.start_pairing(NOW));
        assert_eq!(hub.status_text(NOW + 1), "Telefondan kod bekleniyor");
        assert_eq!(hub.action_label(NOW + 1), "İptal");
        hub.cancel_pairing();
        assert_eq!(hub.action_label(NOW + 1), "Eşleştir");
        let (_, _) = pair(&mut hub, "Galaxy A36");
        assert_eq!(hub.status_text(NOW + 100), "Galaxy A36 bağlı (Tailscale)");
        hub.link = Link::PhoneixMissing;
        assert_eq!(hub.status_text(NOW + 100), "Galaxy A36 · Phoneix çalışmıyor");
    }

    #[test]
    fn pushes_are_sealed_per_device_and_only_when_something_happened() {
        let mut hub = RemoteHub::open(None);
        assert!(hub.take_pushes(NOW).is_empty());
        let (device, key) = pair(&mut hub, "Telefon");
        hub.publish(EventKind::SessionFinished, "s1");
        let pushes = hub.take_pushes(NOW + 50);
        assert_eq!(pushes.len(), 1);
        assert!(!pushes[0].contains("events"), "the hint is encrypted");
        let reply = json::parse(&pushes[0], 1 << 20).unwrap();
        assert_eq!(reply.get("dev").and_then(Value::as_u64), Some(device));
        let env = crypto::from_base64(reply.get("m").unwrap().as_str().unwrap()).unwrap();
        let text = channel::open_message(&key, Kind::Message, Direction::ToPhone, device, &env, NOW + 51, &mut channel::new_replay_guard()).unwrap();
        assert_eq!(text, br#"{"push":"events"}"#);
        assert!(hub.take_pushes(NOW + 60).is_empty(), "one hint per burst of events");
    }
}
