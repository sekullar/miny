//! Authenticated, encrypted message envelope used between a phone and Miny.
//!
//! Wire format: `nonce (12 bytes) || AES-256-GCM(timestamp_ms (8 bytes, big endian) || payload)`.
//! The associated data binds every message to its **kind** (pairing or normal), its **direction**
//! (to the desktop or to the phone) and the **device id**, so
//! - a response can never be replayed back as a request (reflection),
//! - a message cannot be moved to another device or to the pairing channel,
//! - an old capture is rejected by the timestamp window and the replay guard.
//!
//! Replay state is only updated *after* a message authenticated, so unauthenticated junk can
//! neither fill the guard nor lock anything.

use crate::crypto::{self, CryptoError, KEY_LEN, NONCE_LEN, TAG_LEN};
use crate::guard::{ReplayError, ReplayGuard};

pub type Key = [u8; KEY_LEN];

/// Smallest valid envelope: nonce + timestamp + one payload byte + tag.
pub const MIN_ENVELOPE_LEN: usize = NONCE_LEN + 8 + 1 + TAG_LEN;
/// Messages older (or newer) than this are rejected.
pub const REPLAY_WINDOW_MS: u64 = 60_000;
/// Distinct messages remembered per key inside the window.
pub const REPLAY_MEMORY: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Pairing handshake, sealed with the one-time pairing token.
    Pairing,
    /// Normal traffic, sealed with the device key.
    Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    ToDesktop,
    ToPhone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelError {
    TooShort,
    /// Wrong key, altered message, or a message meant for another kind / direction / device.
    Authentication,
    /// Timestamp outside the window.
    Stale,
    /// The same message was already accepted.
    Replayed,
    Crypto,
}

fn associated_data(kind: Kind, direction: Direction, device: u64) -> [u8; 10] {
    let mut aad = [0u8; 10];
    aad[0] = match kind {
        Kind::Pairing => b'P',
        Kind::Message => b'M',
    };
    aad[1] = match direction {
        Direction::ToDesktop => b'd',
        Direction::ToPhone => b'p',
    };
    aad[2..].copy_from_slice(&device.to_be_bytes());
    aad
}

pub fn new_replay_guard() -> ReplayGuard {
    ReplayGuard::new(REPLAY_WINDOW_MS, REPLAY_MEMORY)
}

/// Seal `payload` (must not be empty) for the other side.
pub fn seal_message(
    key: &Key,
    kind: Kind,
    direction: Direction,
    device: u64,
    now_ms: u64,
    payload: &[u8],
) -> Result<Vec<u8>, ChannelError> {
    if payload.is_empty() {
        return Err(ChannelError::TooShort);
    }
    let nonce: [u8; NONCE_LEN] = crypto::random_array().map_err(|_| ChannelError::Crypto)?;
    let mut plain = Vec::with_capacity(8 + payload.len());
    plain.extend_from_slice(&now_ms.to_be_bytes());
    plain.extend_from_slice(payload);
    let sealed = crypto::seal(key, &nonce, &associated_data(kind, direction, device), &plain)
        .map_err(|_| ChannelError::Crypto)?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Verify and open an envelope; `guard` is the replay state of this key.
pub fn open_message(
    key: &Key,
    kind: Kind,
    direction: Direction,
    device: u64,
    data: &[u8],
    now_ms: u64,
    guard: &mut ReplayGuard,
) -> Result<Vec<u8>, ChannelError> {
    if data.len() < MIN_ENVELOPE_LEN {
        return Err(ChannelError::TooShort);
    }
    let (nonce_bytes, sealed) = data.split_at(NONCE_LEN);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(nonce_bytes);
    let plain = crypto::open(key, &nonce, &associated_data(kind, direction, device), sealed)
        .map_err(|e| match e {
            CryptoError::Authentication | CryptoError::BadLength => ChannelError::Authentication,
            CryptoError::Unavailable => ChannelError::Crypto,
        })?;
    if plain.len() < 9 {
        return Err(ChannelError::TooShort);
    }
    let mut ts = [0u8; 8];
    ts.copy_from_slice(&plain[..8]);
    let timestamp_ms = u64::from_be_bytes(ts);
    let mut nonce_id = [0u8; 8];
    nonce_id.copy_from_slice(&nonce[..8]);
    guard
        .check(timestamp_ms, u64::from_be_bytes(nonce_id), now_ms)
        .map_err(|e| match e {
            ReplayError::Stale => ChannelError::Stale,
            ReplayError::Replayed => ChannelError::Replayed,
        })?;
    Ok(plain[8..].to_vec())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn key() -> Key {
        crypto::random_array().unwrap()
    }

    fn seal(key: &Key, kind: Kind, dir: Direction, dev: u64, at: u64, p: &[u8]) -> Vec<u8> {
        seal_message(key, kind, dir, dev, at, p).unwrap()
    }

    #[test]
    fn a_message_round_trips_once() {
        let k = key();
        let mut guard = new_replay_guard();
        let m = seal(&k, Kind::Message, Direction::ToDesktop, 7, NOW, b"merhaba");
        assert_eq!(
            open_message(&k, Kind::Message, Direction::ToDesktop, 7, &m, NOW + 500, &mut guard).unwrap(),
            b"merhaba"
        );
        assert_eq!(
            open_message(&k, Kind::Message, Direction::ToDesktop, 7, &m, NOW + 600, &mut guard),
            Err(ChannelError::Replayed),
            "the same bytes must not be accepted twice"
        );
    }

    #[test]
    fn two_seals_of_the_same_payload_differ_and_both_open() {
        let k = key();
        let mut guard = new_replay_guard();
        let a = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW, b"x");
        let b = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW, b"x");
        assert_ne!(a, b, "fresh random nonce each time");
        assert!(open_message(&k, Kind::Message, Direction::ToDesktop, 1, &a, NOW, &mut guard).is_ok());
        assert!(open_message(&k, Kind::Message, Direction::ToDesktop, 1, &b, NOW, &mut guard).is_ok());
    }

    #[test]
    fn old_and_future_messages_are_stale() {
        let k = key();
        let mut guard = new_replay_guard();
        let old = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW - 120_000, b"x");
        let future = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW + 120_000, b"x");
        assert_eq!(
            open_message(&k, Kind::Message, Direction::ToDesktop, 1, &old, NOW, &mut guard),
            Err(ChannelError::Stale)
        );
        assert_eq!(
            open_message(&k, Kind::Message, Direction::ToDesktop, 1, &future, NOW, &mut guard),
            Err(ChannelError::Stale)
        );
    }

    #[test]
    fn kind_direction_and_device_are_bound_to_the_message() {
        let k = key();
        let m = seal(&k, Kind::Message, Direction::ToDesktop, 5, NOW, b"x");
        let try_open = |kind, dir, dev| {
            open_message(&k, kind, dir, dev, &m, NOW, &mut new_replay_guard())
        };
        assert!(try_open(Kind::Message, Direction::ToDesktop, 5).is_ok());
        // A response must not be accepted as a request (reflection).
        assert_eq!(try_open(Kind::Message, Direction::ToPhone, 5), Err(ChannelError::Authentication));
        // Moved to another device or to the pairing channel.
        assert_eq!(try_open(Kind::Message, Direction::ToDesktop, 6), Err(ChannelError::Authentication));
        assert_eq!(try_open(Kind::Pairing, Direction::ToDesktop, 5), Err(ChannelError::Authentication));
    }

    #[test]
    fn tampering_wrong_key_and_short_input_never_open() {
        let k = key();
        let m = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW, b"gizli");
        for i in 0..m.len() {
            let mut bad = m.clone();
            bad[i] ^= 0x40;
            assert!(
                open_message(&k, Kind::Message, Direction::ToDesktop, 1, &bad, NOW, &mut new_replay_guard()).is_err(),
                "flipping byte {i} must be detected"
            );
        }
        assert_eq!(
            open_message(&key(), Kind::Message, Direction::ToDesktop, 1, &m, NOW, &mut new_replay_guard()),
            Err(ChannelError::Authentication)
        );
        assert_eq!(
            open_message(&k, Kind::Message, Direction::ToDesktop, 1, &m[..20], NOW, &mut new_replay_guard()),
            Err(ChannelError::TooShort)
        );
        assert_eq!(
            seal_message(&k, Kind::Message, Direction::ToDesktop, 1, NOW, b""),
            Err(ChannelError::TooShort)
        );
    }

    #[test]
    fn junk_cannot_fill_the_replay_guard() {
        let k = key();
        let mut guard = new_replay_guard();
        for i in 0..2_000u32 {
            let junk = vec![(i % 251) as u8; 64];
            assert!(open_message(&k, Kind::Message, Direction::ToDesktop, 1, &junk, NOW, &mut guard).is_err());
        }
        let m = seal(&k, Kind::Message, Direction::ToDesktop, 1, NOW, b"hala calisir");
        assert!(open_message(&k, Kind::Message, Direction::ToDesktop, 1, &m, NOW, &mut guard).is_ok());
    }
}
