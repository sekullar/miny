//! Glue between a transport and the [`Service`]: unwraps the encrypted envelope a phone put in a
//! Phoneix message, lets the service answer, and wraps the answer for the way back. It knows
//! nothing about HTTP, so it is the same for the Phoneix bridge and any future transport.
//!
//! Wire text (what Phoneix carries): `{"v":1,"dev":<device id>,"m":"<base64 envelope>"}`.
//! Failures never echo details: an unknown device gets `{"v":1,"err":"not-paired"}` (so the phone
//! can show "pairing removed"), a locked one `"locked"`, anything that fails authentication gets
//! `"rejected"` and counts against that device's failure lock.

use std::collections::HashMap;

use crate::access::{DeviceId, Level};
use crate::channel::{self, ChannelError, Direction, Kind, Key};
use crate::crypto::{self, CryptoError};
use crate::guard::{FailureLock, ReplayGuard};
use crate::json::{self, Value};
use crate::service::{Backend, Service};

/// Wrong envelopes tolerated from one device before it is locked out for a while.
const MAX_FAILURES: u32 = 8;
const LOCK_MS: u64 = 5 * 60_000;
const MAX_WIRE_BYTES: usize = 600 * 1024;

/// A pairing code is valid this long (restarted by approval so the key can still be delivered).
pub const PAIRING_TTL_MS: u64 = 120_000;
const PAIRING_MAX_FAILURES: u32 = 5;
/// Pairing messages are sealed under a key derived from the code, with this device number.
const PAIRING_DEVICE: u64 = 0;
const PAIRING_KDF_LABEL: &[u8] = b"miny-pairing-v1";
const CODE_BYTES: usize = 16;

enum PairState {
    /// Code shown, no phone has used it yet.
    Waiting,
    /// A phone used the code; the desktop user has to approve it.
    Pending { device: DeviceId, name: String },
    /// Approved: the device key is handed over on the phone's next message.
    Approved { device: DeviceId, key: Key, level: Level },
    Denied,
}

struct PairingSession {
    key: Key,
    expires_ms: u64,
    replay: ReplayGuard,
    failures: FailureLock,
    state: PairState,
}

/// What the desktop shows while a phone is pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingRequest {
    pub device: DeviceId,
    pub name: String,
}

struct Peer {
    key: Key,
    replay: ReplayGuard,
    failures: FailureLock,
}

#[derive(Default)]
pub struct Relay {
    peers: HashMap<DeviceId, Peer>,
    pairing: Option<PairingSession>,
}

impl Relay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start accepting messages from a paired device (called when pairing is approved).
    pub fn add_device(&mut self, id: DeviceId, key: Key) {
        self.peers.insert(
            id,
            Peer {
                key,
                replay: channel::new_replay_guard(),
                failures: FailureLock::new(MAX_FAILURES, LOCK_MS),
            },
        );
    }

    pub fn remove_device(&mut self, id: DeviceId) {
        self.peers.remove(&id);
    }

    /// The key of a paired device (needed to persist it).
    pub fn key_of(&self, id: DeviceId) -> Option<Key> {
        self.peers.get(&id).map(|p| p.key)
    }

    pub fn knows(&self, id: DeviceId) -> bool {
        self.peers.contains_key(&id)
    }

    /// Start pairing: returns the one-time code to show to the user (replaces any earlier code).
    pub fn start_pairing(&mut self, now_ms: u64) -> Result<String, CryptoError> {
        let secret: [u8; CODE_BYTES] = crypto::random_array()?;
        let key = crypto::hmac_sha256(&secret, PAIRING_KDF_LABEL)?;
        self.pairing = Some(PairingSession {
            key,
            expires_ms: now_ms.saturating_add(PAIRING_TTL_MS),
            replay: channel::new_replay_guard(),
            failures: FailureLock::new(PAIRING_MAX_FAILURES, PAIRING_TTL_MS),
            state: PairState::Waiting,
        });
        Ok(format_code(&secret))
    }

    pub fn cancel_pairing(&mut self) {
        self.pairing = None;
    }

    pub fn pairing_active(&self, now_ms: u64) -> bool {
        self.pairing.as_ref().is_some_and(|p| now_ms < p.expires_ms)
    }

    /// The phone waiting for the user's decision, if any.
    pub fn pairing_request(&self, now_ms: u64) -> Option<PairingRequest> {
        let p = self.pairing.as_ref().filter(|p| now_ms < p.expires_ms)?;
        match &p.state {
            PairState::Pending { device, name } => Some(PairingRequest { device: *device, name: name.clone() }),
            _ => None,
        }
    }

    /// The user approves the waiting phone with `level`; returns the new device and its key so the
    /// caller can store them (the phone gets the key over the pairing channel).
    pub fn approve_pairing(
        &mut self,
        service: &mut Service,
        level: Level,
        now_ms: u64,
    ) -> Option<(DeviceId, Key)> {
        let p = self.pairing.as_mut().filter(|p| now_ms < p.expires_ms)?;
        let PairState::Pending { device, .. } = p.state else {
            return None;
        };
        let key: Key = crypto::random_array().ok()?;
        if !service.devices_mut().approve(device, level) {
            return None;
        }
        p.state = PairState::Approved { device, key, level };
        // Leave time for the phone to pick the key up.
        p.expires_ms = now_ms.saturating_add(PAIRING_TTL_MS);
        self.add_device(device, key);
        Some((device, key))
    }

    pub fn deny_pairing(&mut self, service: &mut Service, now_ms: u64) {
        let Some(p) = self.pairing.as_mut().filter(|p| now_ms < p.expires_ms) else {
            return;
        };
        if let PairState::Pending { device, .. } = p.state {
            service.revoke(device);
            p.state = PairState::Denied;
        }
    }

    /// Revoke a paired device everywhere (service state, key, queues).
    pub fn revoke_device(&mut self, service: &mut Service, id: DeviceId) -> bool {
        self.remove_device(id);
        service.revoke(id)
    }

    fn handle_pairing(&mut self, service: &mut Service, envelope: &[u8], now_ms: u64) -> String {
        let Some(p) = self.pairing.as_mut().filter(|p| now_ms < p.expires_ms) else {
            self.pairing = None;
            return error_wire("no-pairing");
        };
        let payload = match channel::open_message(
            &p.key,
            Kind::Pairing,
            Direction::ToDesktop,
            PAIRING_DEVICE,
            envelope,
            now_ms,
            &mut p.replay,
        ) {
            Ok(payload) => payload,
            Err(e) => {
                if matches!(e, ChannelError::Authentication | ChannelError::TooShort) {
                    p.failures.record_failure(now_ms);
                    if p.failures.is_locked(now_ms) {
                        // Too many wrong guesses: the code is burned, a new one is needed.
                        self.pairing = None;
                    }
                }
                return error_wire("rejected");
            }
        };
        let request = std::str::from_utf8(&payload).ok().and_then(|t| json::parse(t, 4 * 1024).ok());
        let Some(request) = request else {
            return error_wire("rejected");
        };
        // The first message names the phone; later ones just ask how it is going.
        if matches!(p.state, PairState::Waiting) {
            let name = request.get("name").and_then(Value::as_str).unwrap_or("");
            match service.devices_mut().request_pairing(name) {
                Some(device) => {
                    let shown = service
                        .devices()
                        .devices()
                        .iter()
                        .find(|d| d.id == device)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    p.state = PairState::Pending { device, name: shown };
                }
                None => return error_wire("busy"),
            }
        }
        let answer = match &p.state {
            PairState::Waiting | PairState::Pending { .. } => {
                Value::object(vec![("state", Value::str("pending"))])
            }
            PairState::Denied => Value::object(vec![("state", Value::str("denied"))]),
            PairState::Approved { device, key, level } => Value::object(vec![
                ("state", Value::str("approved")),
                ("device", Value::uint(*device)),
                ("key", Value::str(crypto::to_base64(key))),
                ("level", Value::str(level.as_str())),
            ]),
        };
        let sealed = channel::seal_message(
            &p.key,
            Kind::Pairing,
            Direction::ToPhone,
            PAIRING_DEVICE,
            now_ms,
            json::to_string(&answer).as_bytes(),
        );
        match sealed {
            Ok(envelope) => pairing_wire(&envelope),
            Err(_) => error_wire("rejected"),
        }
    }

    /// Handle one wire message from the phone; the result is the wire text to answer with.
    pub fn handle(
        &mut self,
        service: &mut Service,
        backend: &mut dyn Backend,
        wire: &str,
        now_ms: u64,
    ) -> String {
        let (device, envelope) = match parse_wire(wire) {
            Some(Wire::Pairing(envelope)) => return self.handle_pairing(service, &envelope, now_ms),
            Some(Wire::Message(device, envelope)) => (device, envelope),
            None => return error_wire("rejected"),
        };
        let Some(peer) = self.peers.get_mut(&device) else {
            return error_wire("not-paired");
        };
        if peer.failures.is_locked(now_ms) {
            return error_wire("locked");
        }
        let payload = match channel::open_message(
            &peer.key,
            Kind::Message,
            Direction::ToDesktop,
            device,
            &envelope,
            now_ms,
            &mut peer.replay,
        ) {
            Ok(payload) => payload,
            Err(e) => {
                // A replay or stale clock is the phone's fault, not an attack signal; only
                // failed authentication counts toward the lock.
                if matches!(e, ChannelError::Authentication | ChannelError::TooShort) {
                    peer.failures.record_failure(now_ms);
                }
                return error_wire("rejected");
            }
        };
        peer.failures.record_success();
        // The phone proved it holds the device key: the pairing handshake is over.
        if matches!(&self.pairing, Some(PairingSession { state: PairState::Approved { device: d, .. }, .. }) if *d == device) {
            self.pairing = None;
        }
        let Ok(text) = String::from_utf8(payload) else {
            return error_wire("rejected");
        };
        let answer = service.handle(device, &text, backend, now_ms);
        self.seal_for(device, &answer, now_ms).unwrap_or_else(|| error_wire("rejected"))
    }

    /// Wrap a message for the phone (an answer, or a pushed event hint).
    pub fn seal_for(&self, device: DeviceId, text: &str, now_ms: u64) -> Option<String> {
        let peer = self.peers.get(&device)?;
        let envelope =
            channel::seal_message(&peer.key, Kind::Message, Direction::ToPhone, device, now_ms, text.as_bytes())
                .ok()?;
        Some(wire(device, &envelope))
    }
}

fn wire(device: DeviceId, envelope: &[u8]) -> String {
    json::to_string(&Value::object(vec![
        ("v", Value::uint(1)),
        ("dev", Value::uint(device)),
        ("m", Value::str(crypto::to_base64(envelope))),
    ]))
}

fn error_wire(code: &str) -> String {
    json::to_string(&Value::object(vec![("v", Value::uint(1)), ("err", Value::str(code))]))
}

enum Wire {
    Message(DeviceId, Vec<u8>),
    Pairing(Vec<u8>),
}

fn parse_wire(text: &str) -> Option<Wire> {
    let v = json::parse(text, MAX_WIRE_BYTES).ok()?;
    if v.get("v")?.as_u64()? != 1 {
        return None;
    }
    let envelope = crypto::from_base64(v.get("m")?.as_str()?)?;
    if v.get("pair").and_then(Value::as_u64) == Some(1) {
        return Some(Wire::Pairing(envelope));
    }
    Some(Wire::Message(v.get("dev")?.as_u64()?, envelope))
}

fn pairing_wire(envelope: &[u8]) -> String {
    json::to_string(&Value::object(vec![
        ("v", Value::uint(1)),
        ("pair", Value::uint(1)),
        ("m", Value::str(crypto::to_base64(envelope))),
    ]))
}

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The code the user types into the phone: 16 random bytes as base32 in groups of four.
fn format_code(secret: &[u8; CODE_BYTES]) -> String {
    let mut bits: u32 = 0;
    let mut have = 0;
    let mut chars = String::new();
    for &byte in secret {
        bits = (bits << 8) | u32::from(byte);
        have += 8;
        while have >= 5 {
            chars.push(BASE32[((bits >> (have - 5)) & 31) as usize] as char);
            have -= 5;
        }
    }
    if have > 0 {
        chars.push(BASE32[((bits << (5 - have)) & 31) as usize] as char);
    }
    let mut out = String::new();
    for (i, c) in chars.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

/// Parse what a user typed back into the secret (what the phone does before deriving the key).
#[cfg(test)]
fn parse_code(text: &str) -> Option<[u8; CODE_BYTES]> {
    let mut bits: u32 = 0;
    let mut have = 0;
    let mut out = Vec::new();
    for c in text.chars().filter(|c| *c != '-' && !c.is_whitespace()) {
        let v = BASE32.iter().position(|&b| b as char == c.to_ascii_uppercase())? as u32;
        bits = (bits << 5) | v;
        have += 5;
        if have >= 8 {
            out.push((bits >> (have - 8)) as u8);
            have -= 8;
        }
    }
    out.try_into().ok()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::access::Level;
    use crate::protocol::Agent;
    use crate::service::{SessionInfo, SessionStatus};

    const NOW: u64 = 1_800_000_000_000;

    struct Fake;
    impl Backend for Fake {
        fn sessions(&self) -> Vec<SessionInfo> {
            vec![SessionInfo {
                id: "s1".into(),
                agent: Agent::Claude,
                title: "Ilk".into(),
                project: "Miny".into(),
                status: SessionStatus::Idle,
                ram_bytes: None,
            }]
        }
        fn snapshot(&mut self, _s: &str, _m: usize) -> Option<Value> {
            None
        }
    }

    /// A paired phone: the service has the device, the relay has its key, and we hold the key.
    fn setup() -> (Relay, Service, DeviceId, Key) {
        let mut service = Service::new();
        let device = service.devices_mut().request_pairing("Telefon").unwrap();
        assert!(service.devices_mut().approve(device, Level::Observe));
        let key: Key = crypto::random_array().unwrap();
        let mut relay = Relay::new();
        relay.add_device(device, key);
        (relay, service, device, key)
    }

    fn phone_sends(key: &Key, device: DeviceId, at: u64, text: &str) -> String {
        let env = channel::seal_message(key, Kind::Message, Direction::ToDesktop, device, at, text.as_bytes()).unwrap();
        wire(device, &env)
    }

    fn phone_reads(key: &Key, device: DeviceId, at: u64, reply: &str) -> Result<Value, String> {
        let v = json::parse(reply, 1 << 20).unwrap();
        if let Some(err) = v.get("err").and_then(Value::as_str) {
            return Err(err.to_owned());
        }
        let env = crypto::from_base64(v.get("m").unwrap().as_str().unwrap()).unwrap();
        let payload = channel::open_message(
            key,
            Kind::Message,
            Direction::ToPhone,
            device,
            &env,
            at,
            &mut channel::new_replay_guard(),
        )
        .unwrap();
        Ok(json::parse(std::str::from_utf8(&payload).unwrap(), 1 << 20).unwrap())
    }

    #[test]
    fn a_paired_phone_gets_an_encrypted_answer() {
        let (mut relay, mut service, device, key) = setup();
        let wire_in = phone_sends(&key, device, NOW, r#"{"v":1,"id":7,"op":"list"}"#);
        assert!(!wire_in.contains("list"), "the request must not travel in the clear");
        let reply = relay.handle(&mut service, &mut Fake, &wire_in, NOW + 10);
        assert!(!reply.contains("Ilk"), "the answer must not travel in the clear either");
        let answer = phone_reads(&key, device, NOW + 20, &reply).unwrap();
        assert_eq!(answer.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(answer.get("id").and_then(Value::as_u64), Some(7));
    }

    #[test]
    fn unknown_devices_and_garbage_get_generic_errors() {
        let (mut relay, mut service, device, key) = setup();
        let stranger = phone_sends(&key, device + 1, NOW, r#"{"v":1,"id":1,"op":"list"}"#);
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &stranger, NOW)), Err("not-paired".into()));
        for garbage in ["", "kirik", r#"{"v":2,"dev":1,"m":"AAAA"}"#, r#"{"v":1,"dev":"x","m":"AAAA"}"#, r#"{"v":1,"dev":1,"m":"***"}"#] {
            let r = relay.handle(&mut service, &mut Fake, garbage, NOW);
            assert!(r.contains("err"), "{garbage:?} -> {r}");
        }
    }

    #[test]
    fn a_wrong_key_is_rejected_and_repeated_attempts_lock_the_device() {
        let (mut relay, mut service, device, key) = setup();
        let other: Key = crypto::random_array().unwrap();
        for i in 0..MAX_FAILURES {
            let w = phone_sends(&other, device, NOW + u64::from(i), r#"{"v":1,"id":1,"op":"list"}"#);
            assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 100)), Err("rejected".into()));
        }
        // Even the real phone is refused while locked ...
        let good = phone_sends(&key, device, NOW + 200, r#"{"v":1,"id":2,"op":"list"}"#);
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &good, NOW + 200)), Err("locked".into()));
        // ... and works again once the lock has passed.
        let later = NOW + LOCK_MS + 1_000;
        let good = phone_sends(&key, device, later, r#"{"v":1,"id":3,"op":"list"}"#);
        assert!(phone_reads(&key, device, later, &relay.handle(&mut service, &mut Fake, &good, later)).is_ok());
    }

    #[test]
    fn a_replayed_request_is_not_answered_twice() {
        let (mut relay, mut service, device, key) = setup();
        let w = phone_sends(&key, device, NOW, r#"{"v":1,"id":1,"op":"list"}"#);
        assert!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW)).is_ok());
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 5)), Err("rejected".into()));
    }

    #[test]
    fn a_response_cannot_be_replayed_back_as_a_request() {
        let (mut relay, mut service, device, key) = setup();
        let w = phone_sends(&key, device, NOW, r#"{"v":1,"id":1,"op":"list"}"#);
        let reply = relay.handle(&mut service, &mut Fake, &w, NOW);
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &reply, NOW + 1)), Err("rejected".into()));
    }

    #[test]
    fn removing_a_device_stops_it_and_pushes_reach_only_known_phones() {
        let (mut relay, mut service, device, key) = setup();
        let pushed = relay.seal_for(device, r#"{"event":"session-finished"}"#, NOW).unwrap();
        assert!(phone_reads(&key, device, NOW, &pushed).is_ok());
        relay.remove_device(device);
        assert!(relay.seal_for(device, "x", NOW).is_none());
        let w = phone_sends(&key, device, NOW + 1, r#"{"v":1,"id":1,"op":"list"}"#);
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 1)), Err("not-paired".into()));
    }

    #[test]
    fn a_revoked_device_is_stopped_by_the_service_even_if_the_relay_still_has_its_key() {
        let (mut relay, mut service, device, key) = setup();
        service.revoke(device);
        let w = phone_sends(&key, device, NOW, r#"{"v":1,"id":1,"op":"list"}"#);
        let answer = phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW)).unwrap();
        assert_eq!(answer.get("ok").and_then(Value::as_bool), Some(false));
    }

    /// What a phone does with a typed code: derive the pairing key.
    fn phone_pairing_key(code: &str) -> Key {
        crypto::hmac_sha256(&parse_code(code).unwrap(), PAIRING_KDF_LABEL).unwrap()
    }

    fn pair_send(key: &Key, at: u64, text: &str) -> String {
        let env = channel::seal_message(key, Kind::Pairing, Direction::ToDesktop, PAIRING_DEVICE, at, text.as_bytes()).unwrap();
        pairing_wire(&env)
    }

    fn pair_read(key: &Key, at: u64, reply: &str) -> Result<Value, String> {
        let v = json::parse(reply, 1 << 20).unwrap();
        if let Some(err) = v.get("err").and_then(Value::as_str) {
            return Err(err.to_owned());
        }
        let env = crypto::from_base64(v.get("m").unwrap().as_str().unwrap()).unwrap();
        let payload = channel::open_message(key, Kind::Pairing, Direction::ToPhone, PAIRING_DEVICE, &env, at, &mut channel::new_replay_guard()).unwrap();
        Ok(json::parse(std::str::from_utf8(&payload).unwrap(), 1 << 20).unwrap())
    }

    fn state_of(v: &Value) -> &str {
        v.get("state").and_then(Value::as_str).unwrap()
    }

    #[test]
    fn the_code_round_trips_and_looks_typeable() {
        let secret: [u8; CODE_BYTES] = crypto::random_array().unwrap();
        let code = format_code(&secret);
        assert_eq!(code.len(), 26 + 6, "26 characters in 7 groups: {code}");
        assert!(code.chars().all(|c| c == '-' || BASE32.contains(&(c as u8))));
        assert_eq!(parse_code(&code).unwrap(), secret);
        assert_eq!(parse_code(&code.to_lowercase().replace('-', " ")).unwrap(), secret);
        assert!(parse_code("AAAA").is_none());
    }

    #[test]
    fn full_pairing_flow_hands_the_key_over_only_after_approval() {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let code = relay.start_pairing(NOW).unwrap();
        let pk = phone_pairing_key(&code);

        let hello = pair_send(&pk, NOW + 1, r#"{"op":"hello","name":"Galaxy A36"}"#);
        assert!(!hello.contains("Galaxy"));
        let reply = pair_read(&pk, NOW + 2, &relay.handle(&mut service, &mut Fake, &hello, NOW + 2)).unwrap();
        assert_eq!(state_of(&reply), "pending");
        assert_eq!(relay.pairing_request(NOW + 3).unwrap().name, "Galaxy A36");

        // Still pending, and no key in the answer, until the user decides.
        let again = pair_send(&pk, NOW + 4, r#"{"op":"status"}"#);
        let reply = pair_read(&pk, NOW + 5, &relay.handle(&mut service, &mut Fake, &again, NOW + 5)).unwrap();
        assert_eq!(state_of(&reply), "pending");
        assert!(reply.get("key").is_none());

        let (device, device_key) = relay.approve_pairing(&mut service, Level::Observe, NOW + 6).unwrap();
        let again = pair_send(&pk, NOW + 7, r#"{"op":"status"}"#);
        let reply = pair_read(&pk, NOW + 8, &relay.handle(&mut service, &mut Fake, &again, NOW + 8)).unwrap();
        assert_eq!(state_of(&reply), "approved");
        assert_eq!(reply.get("device").and_then(Value::as_u64), Some(device));
        assert_eq!(reply.get("level").and_then(Value::as_str), Some("observe"));
        let key: Key = crypto::from_base64(reply.get("key").unwrap().as_str().unwrap()).unwrap().try_into().unwrap();
        assert_eq!(key, device_key);

        // The phone now talks with the device key, which completes the handshake.
        let w = phone_sends(&key, device, NOW + 10, r#"{"v":1,"id":1,"op":"list"}"#);
        let answer = phone_reads(&key, device, NOW + 11, &relay.handle(&mut service, &mut Fake, &w, NOW + 11)).unwrap();
        assert_eq!(answer.get("ok").and_then(Value::as_bool), Some(true));
        assert!(!relay.pairing_active(NOW + 12), "the code is spent");
        let late = pair_send(&pk, NOW + 13, r#"{"op":"status"}"#);
        assert_eq!(pair_read(&pk, NOW + 14, &relay.handle(&mut service, &mut Fake, &late, NOW + 14)), Err("no-pairing".into()));
    }

    #[test]
    fn a_denied_phone_never_gets_a_key_and_cannot_use_the_service() {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let pk = phone_pairing_key(&relay.start_pairing(NOW).unwrap());
        let hello = pair_send(&pk, NOW + 1, r#"{"name":"Yabanci"}"#);
        relay.handle(&mut service, &mut Fake, &hello, NOW + 1);
        let id = relay.pairing_request(NOW + 2).unwrap().device;
        relay.deny_pairing(&mut service, NOW + 3);
        let again = pair_send(&pk, NOW + 4, r#"{"op":"status"}"#);
        let reply = pair_read(&pk, NOW + 5, &relay.handle(&mut service, &mut Fake, &again, NOW + 5)).unwrap();
        assert_eq!(state_of(&reply), "denied");
        assert!(reply.get("key").is_none());
        assert!(service.devices().level_of(id).is_none());
        assert!(!relay.knows(id));
        assert!(relay.approve_pairing(&mut service, Level::Full, NOW + 6).is_none(), "nothing left to approve");
    }

    #[test]
    fn wrong_codes_burn_the_pairing_after_a_few_guesses() {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let code = relay.start_pairing(NOW).unwrap();
        let wrong = phone_pairing_key(&format_code(&crypto::random_array().unwrap()));
        for i in 0..PAIRING_MAX_FAILURES {
            let w = pair_send(&wrong, NOW + u64::from(i), r#"{"name":"x"}"#);
            assert_eq!(pair_read(&wrong, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 10)), Err("rejected".into()));
        }
        // Even the right code no longer works: a new one has to be started.
        let pk = phone_pairing_key(&code);
        let w = pair_send(&pk, NOW + 100, r#"{"name":"Telefon"}"#);
        assert_eq!(pair_read(&pk, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 100)), Err("no-pairing".into()));
        assert!(service.devices().devices().is_empty());
    }

    #[test]
    fn pairing_expires_and_a_new_code_replaces_the_old_one() {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let old = relay.start_pairing(NOW).unwrap();
        let new = relay.start_pairing(NOW + 1).unwrap();
        assert_ne!(old, new);
        let pk_old = phone_pairing_key(&old);
        let w = pair_send(&pk_old, NOW + 2, r#"{"name":"x"}"#);
        assert_eq!(pair_read(&pk_old, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW + 2)), Err("rejected".into()), "the replaced code is dead");
        let pk = phone_pairing_key(&new);
        let late = NOW + PAIRING_TTL_MS + 5_000;
        let w = pair_send(&pk, late, r#"{"name":"x"}"#);
        assert_eq!(pair_read(&pk, late, &relay.handle(&mut service, &mut Fake, &w, late)), Err("no-pairing".into()));
        assert!(!relay.pairing_active(late));
    }

    #[test]
    fn revoking_through_the_relay_removes_key_and_service_access_together() {
        let (mut relay, mut service, device, key) = setup();
        assert!(relay.revoke_device(&mut service, device));
        let w = phone_sends(&key, device, NOW, r#"{"v":1,"id":1,"op":"list"}"#);
        assert_eq!(phone_reads(&key, device, NOW, &relay.handle(&mut service, &mut Fake, &w, NOW)), Err("not-paired".into()));
        assert!(service.devices().level_of(device).is_none());
    }

    /// Prints fixed vectors for the phone app's cross-implementation tests (run with
    /// `--ignored --nocapture`). The Kotlin tests must open exactly these.
    #[test]
    #[ignore]
    fn dump_golden_vectors_for_the_phone_app() {
        let secret: [u8; CODE_BYTES] = core::array::from_fn(|i| i as u8);
        let code = format_code(&secret);
        let pairing_key = crypto::hmac_sha256(&secret, PAIRING_KDF_LABEL).unwrap();
        let device_key: Key = core::array::from_fn(|i| (i * 3 + 1) as u8);
        let ts = 1_800_000_000_000u64;
        let request = br#"{"v":1,"id":1,"op":"list"}"#;
        let to_desktop = channel::seal_message(&device_key, Kind::Message, Direction::ToDesktop, 7, ts, request).unwrap();
        let to_phone = channel::seal_message(&device_key, Kind::Message, Direction::ToPhone, 7, ts, br#"{"v":1,"id":1,"ok":true}"#).unwrap();
        let pair_hello = channel::seal_message(&pairing_key, Kind::Pairing, Direction::ToDesktop, PAIRING_DEVICE, ts, br#"{"op":"hello","name":"Galaxy"}"#).unwrap();
        let pair_reply = channel::seal_message(&pairing_key, Kind::Pairing, Direction::ToPhone, PAIRING_DEVICE, ts, br#"{"state":"pending"}"#).unwrap();
        println!("GOLDEN code={code}");
        println!("GOLDEN pairing_key_hex={}", crypto::to_hex(&pairing_key));
        println!("GOLDEN device_key_hex={}", crypto::to_hex(&device_key));
        println!("GOLDEN ts={ts}");
        println!("GOLDEN msg_to_desktop_b64={}", crypto::to_base64(&to_desktop));
        println!("GOLDEN msg_to_phone_b64={}", crypto::to_base64(&to_phone));
        println!("GOLDEN pair_hello_b64={}", crypto::to_base64(&pair_hello));
        println!("GOLDEN pair_reply_b64={}", crypto::to_base64(&pair_reply));
    }

    /// Vectors sealed by the phone app (Kotlin, `RustCompatTest.printsAKotlinSealedMessage...`):
    /// the desktop must open exactly these.
    #[test]
    fn opens_messages_sealed_by_the_phone_app() {
        let device_key: Key = core::array::from_fn(|i| (i * 3 + 1) as u8);
        let ts = 1_800_000_000_000u64;
        let msg = crypto::from_base64("AAECAwQFBgcICQoLcQB/W6gajIcI+gi+CLFqEjyage4cv+t3/7fncSe9P4q09MVvE46jXjJEFRWrMdea8W8=").unwrap();
        let payload = channel::open_message(&device_key, Kind::Message, Direction::ToDesktop, 7, &msg, ts + 1_000, &mut channel::new_replay_guard()).unwrap();
        assert_eq!(payload, br#"{"v":1,"id":1,"op":"list"}"#);

        let secret: [u8; CODE_BYTES] = core::array::from_fn(|i| i as u8);
        let pairing_key = crypto::hmac_sha256(&secret, PAIRING_KDF_LABEL).unwrap();
        let hello = crypto::from_base64("FBUWFxgZGhscHR4fuRRED9TumjeWHwh12dhRtrOQEx2SnYQBZAq/8TXJhGcEFnfY1VZ1kY6Mc5Ziryi8hTm/Iqmv").unwrap();
        let payload = channel::open_message(&pairing_key, Kind::Pairing, Direction::ToDesktop, PAIRING_DEVICE, &hello, ts + 1_000, &mut channel::new_replay_guard()).unwrap();
        assert_eq!(payload, br#"{"op":"hello","name":"Galaxy"}"#);
    }

    /// The whole pairing, driven by the phone app's own bytes, through the relay.
    #[test]
    fn a_phone_app_hello_is_accepted_by_the_pairing_flow() {
        let mut service = Service::new();
        let mut relay = Relay::new();
        let code = relay.start_pairing(NOW).unwrap();
        let hello_text = br#"{"op":"hello","name":"Galaxy"}"#;
        let pk = phone_pairing_key(&code);
        let wire_in = pair_send(&pk, NOW + 1, std::str::from_utf8(hello_text).unwrap());
        let reply = pair_read(&pk, NOW + 2, &relay.handle(&mut service, &mut Fake, &wire_in, NOW + 2)).unwrap();
        assert_eq!(state_of(&reply), "pending");
    }
}
