//! Permission levels and the paired-device book.
//!
//! Remote "send message" and "allow" mean running code on the computer, so every operation has a
//! minimum level, a freshly paired device starts at the lowest one, and only the desktop user can
//! raise it.

use crate::protocol::{ErrorCode, RemoteError, Request};

/// What a paired device may do. Ordered: each level includes the ones below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Read only: session list, snapshots, events.
    Observe,
    /// Plus answering permission cards.
    Approve,
    /// Plus sending messages and starting / stopping sessions.
    Full,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Observe => "observe",
            Level::Approve => "approve",
            Level::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "observe" => Some(Level::Observe),
            "approve" => Some(Level::Approve),
            "full" => Some(Level::Full),
            _ => None,
        }
    }
}

/// Lowest level that may perform `request`.
pub fn required_level(request: &Request) -> Level {
    match request {
        Request::List
        | Request::Snapshot { .. }
        | Request::Subscribe { .. }
        | Request::Unsubscribe { .. }
        | Request::Ack { .. }
        | Request::Events { .. } => Level::Observe,
        Request::Decide { .. } => Level::Approve,
        // Picking a listed option answers a prompt; typing free text is sending a message.
        Request::Choose { text: None, .. } => Level::Approve,
        Request::Choose { text: Some(_), .. } => Level::Full,
        Request::SendMessage { .. } | Request::Start { .. } | Request::Stop { .. } => Level::Full,
    }
}

pub fn authorize(level: Level, request: &Request) -> Result<(), RemoteError> {
    if level >= required_level(request) {
        Ok(())
    } else {
        Err(RemoteError::new(
            ErrorCode::Forbidden,
            "this device is not allowed to do that",
        ))
    }
}

pub type DeviceId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceState {
    /// Asked to pair; the desktop user has not decided yet. Cannot do anything.
    Pending,
    Active(Level),
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: DeviceId,
    /// Display name chosen by the phone; shown to the user, never trusted for decisions.
    pub name: String,
    pub state: DeviceState,
}

const MAX_DEVICE_NAME_BYTES: usize = 40;
const MAX_PENDING: usize = 4;

/// Paired devices and pairing requests (persistence is the caller's business).
#[derive(Clone, Debug, Default)]
pub struct DeviceBook {
    next_id: DeviceId,
    devices: Vec<Device>,
}

impl DeviceBook {
    /// Rebuild the book from stored devices. Only active devices are kept; ids are never reused
    /// (`next_id` is at least one past the highest id seen).
    pub fn restore(next_id: DeviceId, stored: Vec<Device>) -> Self {
        let devices: Vec<Device> = stored
            .into_iter()
            .filter(|d| matches!(d.state, DeviceState::Active(_)))
            .map(|mut d| {
                d.name = d.name.chars().filter(|c| !c.is_control()).take(MAX_DEVICE_NAME_BYTES).collect();
                d
            })
            .collect();
        let floor = devices.iter().map(|d| d.id).max().map_or(1, |m| m + 1);
        Self { next_id: next_id.max(floor).max(1), devices }
    }

    /// Next id that will be handed out (stored so ids stay unique across restarts).
    pub fn next_id(&self) -> DeviceId {
        self.next_id
    }

    pub fn new() -> Self {
        Self {
            next_id: 1,
            devices: Vec::new(),
        }
    }

    /// Register a pairing request. Returns `None` when too many are already waiting, so a
    /// misbehaving phone cannot flood the desktop with approval cards.
    pub fn request_pairing(&mut self, name: &str) -> Option<DeviceId> {
        let pending = self
            .devices
            .iter()
            .filter(|d| d.state == DeviceState::Pending)
            .count();
        if pending >= MAX_PENDING {
            return None;
        }
        let name: String = name
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_DEVICE_NAME_BYTES)
            .collect();
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.devices.push(Device {
            id,
            name: if name.trim().is_empty() {
                "Telefon".to_owned()
            } else {
                name
            },
            state: DeviceState::Pending,
        });
        Some(id)
    }

    /// The desktop user approves (or changes the level of) a device.
    pub fn approve(&mut self, id: DeviceId, level: Level) -> bool {
        match self.devices.iter_mut().find(|d| d.id == id) {
            Some(d) if d.state != DeviceState::Revoked => {
                d.state = DeviceState::Active(level);
                true
            }
            _ => false,
        }
    }

    /// Takes effect immediately; a revoked device can never be re-approved, it must pair again.
    pub fn revoke(&mut self, id: DeviceId) -> bool {
        match self.devices.iter_mut().find(|d| d.id == id) {
            Some(d) => {
                d.state = DeviceState::Revoked;
                true
            }
            None => false,
        }
    }

    /// Level a device may act with right now (`None` while pending, revoked or unknown).
    pub fn level_of(&self, id: DeviceId) -> Option<Level> {
        match self.devices.iter().find(|d| d.id == id)?.state {
            DeviceState::Active(level) => Some(level),
            DeviceState::Pending | DeviceState::Revoked => None,
        }
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// Check a request from `id` against its current level.
    pub fn check(&self, id: DeviceId, request: &Request) -> Result<(), RemoteError> {
        match self.level_of(id) {
            Some(level) => authorize(level, request),
            None => Err(RemoteError::new(
                ErrorCode::Forbidden,
                "this device is not paired",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Agent, Decision};

    fn all_requests() -> Vec<Request> {
        vec![
            Request::List,
            Request::Snapshot { session: "s".into(), older: false },
            Request::Subscribe { session: "s".into() },
            Request::Unsubscribe { session: "s".into() },
            Request::Ack { seq: 1 },
            Request::Events { after: 0 },
            Request::Decide {
                session: "s".into(),
                approval: "a".into(),
                decision: Decision::Deny,
            },
            Request::Choose { session: "s".into(), number: 1, text: None },
            Request::Choose { session: "s".into(), number: 3, text: Some("x".into()) },
            Request::SendMessage { session: "s".into(), text: "x".into() },
            Request::Start { agent: Agent::Claude, cwd: "C:\\x".into() },
            Request::Stop { session: "s".into() },
        ]
    }

    #[test]
    fn levels_are_ordered_and_gate_each_operation() {
        assert!(Level::Observe < Level::Approve && Level::Approve < Level::Full);
        for request in all_requests() {
            let need = required_level(&request);
            assert!(authorize(Level::Full, &request).is_ok());
            assert_eq!(authorize(Level::Observe, &request).is_ok(), need == Level::Observe);
            assert_eq!(
                authorize(Level::Approve, &request).is_ok(),
                need <= Level::Approve
            );
        }
        // The dangerous operations really are the top level.
        for request in all_requests() {
            if matches!(
                request,
                Request::SendMessage { .. } | Request::Start { .. } | Request::Stop { .. }
            ) {
                assert_eq!(required_level(&request), Level::Full);
            }
        }
    }

    #[test]
    fn level_names_round_trip() {
        for level in [Level::Observe, Level::Approve, Level::Full] {
            assert_eq!(Level::parse(level.as_str()), Some(level));
        }
        assert_eq!(Level::parse("root"), None);
    }

    #[test]
    fn pairing_flow_pending_then_approved_then_revoked() {
        let mut book = DeviceBook::new();
        let id = book.request_pairing("Pixel 9").unwrap();
        assert_eq!(book.level_of(id), None, "pending devices can do nothing");
        assert!(book.check(id, &Request::List).is_err());

        assert!(book.approve(id, Level::Observe));
        assert!(book.check(id, &Request::List).is_ok());
        assert!(book.check(id, &Request::Stop { session: "s".into() }).is_err());

        assert!(book.approve(id, Level::Full), "the desktop can raise the level");
        assert!(book.check(id, &Request::Stop { session: "s".into() }).is_ok());

        assert!(book.revoke(id));
        assert!(book.check(id, &Request::List).is_err(), "revocation is immediate");
        assert!(!book.approve(id, Level::Full), "a revoked device cannot be re-approved");
    }

    #[test]
    fn unknown_devices_and_pending_floods_are_refused() {
        let mut book = DeviceBook::new();
        assert!(book.check(99, &Request::List).is_err());
        assert!(!book.approve(99, Level::Full));
        for _ in 0..MAX_PENDING {
            assert!(book.request_pairing("x").is_some());
        }
        assert!(book.request_pairing("x").is_none(), "pairing requests are capped");
    }

    #[test]
    fn device_names_are_sanitised() {
        let mut book = DeviceBook::new();
        let id = book.request_pairing("Ev\u{7}\nTelefonu").unwrap();
        assert_eq!(book.devices().iter().find(|d| d.id == id).unwrap().name, "EvTelefonu");
        let id2 = book.request_pairing(&"a".repeat(500)).unwrap();
        assert_eq!(
            book.devices().iter().find(|d| d.id == id2).unwrap().name.len(),
            MAX_DEVICE_NAME_BYTES
        );
        let id3 = book.request_pairing("   ").unwrap();
        assert_eq!(book.devices().iter().find(|d| d.id == id3).unwrap().name, "Telefon");
    }
}
