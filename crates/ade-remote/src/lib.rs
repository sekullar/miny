//! Core of Miny remote management: protocol, permissions, event queue and abuse guards.
//!
//! This crate knows nothing about windows, sockets or the app model. Transports (a direct
//! local-network server and the Phoneix bridge client) feed it decoded messages and execute the
//! requests it lets through. It has no dependencies and starts no threads, so a Miny with remote
//! management switched off pays nothing for it.

pub mod access;
pub mod bridge;
pub mod channel;
pub mod crypto;
pub mod guard;
pub mod json;
pub mod protocol;
pub mod queue;
pub mod relay;
pub mod service;
pub mod store;

pub use access::{Device, DeviceBook, DeviceId, DeviceState, Level, authorize, required_level};
pub use guard::{FailureLock, RateLimiter, ReplayError, ReplayGuard};
pub use protocol::{
    Agent, Decision, DecodeError, ErrorCode, EventKind, EventRecord, Frame, RemoteError, Request,
    Response, decode_request, encode_event, encode_response, event_value,
};
pub use queue::{EventQueue, Replay};
pub use service::{Backend, LogEntry, Service, SessionInfo, SessionStatus};
pub use bridge::{BridgeClient, BridgeError, Incoming, LinkStatus};
pub use relay::{PairingRequest, Relay};
pub use store::{Stored, StoredDevice};
