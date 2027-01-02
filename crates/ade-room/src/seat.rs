//! Room seats, identities, permissions, errors, and name validation.

use std::fmt;

/// Maximum length of a seat nickname in Unicode scalar values.
pub const MAX_NAME_CHARS: usize = 20;

/// Unique identifier for a human participant in a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PersonId(pub u32);

/// Unique identifier for a seat (human or agent) in a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SeatId(pub u32);

/// Kind of AI agent occupying an agent seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentKind {
    /// Claude Code agent.
    Claude,
    /// OpenAI Codex agent.
    Codex,
    /// Google Antigravity (`agy`) agent.
    Agy,
}

/// Whether a seat belongs to a human participant or an AI agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeatKind {
    /// A human participant's seat.
    Human,
    /// An AI agent's seat.
    Agent(AgentKind),
}

/// How an agent decides when to wake up and respond to room messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WriteMode {
    /// Wakes only when explicitly mentioned via `@name` or `@hepsi`.
    #[default]
    Tagged,
    /// Wakes after a quiet window following human messages, or on explicit tags.
    Free,
}

/// Per-session permissions granted by an agent's owner for external requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AgentPermissions {
    /// Whether the agent may edit project files on external requests without asking.
    pub external_requests: bool,
    /// Whether the agent may run shell commands on external requests without asking.
    pub commands: bool,
}

/// A seat in the room, owned by a person, representing either that person or one of their agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    /// Unique seat identifier.
    pub id: SeatId,
    /// Person who owns this seat.
    pub owner: PersonId,
    /// Display nickname in the room (unique case/Turkish-I folded).
    pub name: String,
    /// Whether this seat is human or an agent.
    pub kind: SeatKind,
    /// Wake/write mode for agent seats.
    pub mode: WriteMode,
    /// Session-scoped external permissions for agent seats.
    pub permissions: AgentPermissions,
    /// Sequence number of the last message read by this seat (`0` = none yet).
    pub cursor: u64,
}

/// Errors returned by room operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomError {
    /// The room has reached its person or agent limit.
    Full,
    /// A nickname violates length, character, or reserved-word rules.
    BadName,
    /// A task area path is absolute, contains a drive prefix, or traverses parent directories.
    BadArea,
    /// Another seat already uses the same folded nickname.
    NameTaken,
    /// Caller does not own the target seat, request, or record.
    NotOwner,
    /// Referenced seat or person does not exist in the room.
    NoSuchSeat,
    /// Operation requires an agent seat, but a human seat was given.
    NotAnAgent,
    /// Command permission cannot be enabled without external request permission.
    CommandsNeedExternal,
    /// Text payload exceeds the allowed byte limit.
    TooLong,
    /// Required text payload is empty or whitespace-only.
    Empty,
    /// Operation requires a proposed plan, but none exists yet.
    NoPlan,
    /// Plan version does not match the current plan or plan is already approved.
    StalePlan,
    /// Action requires all participants to approve the current plan first.
    PlanNotApproved,
    /// Project card fields or the writer's local folder are not ready.
    ProjectNotReady,
    /// Referenced task id does not exist in the current plan.
    NoSuchTask,
    /// Caller is not the assigned writer of the task.
    NotWriter,
    /// Operation requires a human seat.
    NotHuman,
    /// Requested mood is not permitted for this seat kind.
    MoodNotAllowed,
    /// Referenced approval request or record id does not exist.
    NoSuchRequest,
    /// Referenced handoff id does not exist.
    NoSuchHandoff,
    /// Handoff violates scope, recipient, or state rules.
    BadHandoff,
    /// Agent already has the maximum number of open handoffs.
    TooManyHandoffs,
}

impl fmt::Display for RoomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::Full => "room capacity reached",
            Self::BadName => "invalid seat name",
            Self::BadArea => "invalid task area path",
            Self::NameTaken => "seat name is already taken",
            Self::NotOwner => "caller does not own this seat",
            Self::NoSuchSeat => "seat or person not found",
            Self::NotAnAgent => "seat is not an agent",
            Self::CommandsNeedExternal => "commands permission requires external requests enabled",
            Self::TooLong => "content exceeds maximum byte length",
            Self::Empty => "content must not be empty",
            Self::NoPlan => "no plan has been proposed",
            Self::StalePlan => "plan version is stale or already approved",
            Self::PlanNotApproved => "plan is not approved by all participants",
            Self::ProjectNotReady => "project card or local folder is not ready",
            Self::NoSuchTask => "task not found in current plan",
            Self::NotWriter => "caller is not the writer of this task",
            Self::NotHuman => "seat is not a human",
            Self::MoodNotAllowed => "mood is not allowed for this seat",
            Self::NoSuchRequest => "request or record not found",
            Self::NoSuchHandoff => "handoff not found",
            Self::BadHandoff => "invalid handoff operation",
            Self::TooManyHandoffs => "too many open handoffs",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for RoomError {}

/// Returns whether `c` is allowed inside a seat nickname (`alphanumeric`, `'-'`, or `'_'`).
pub(crate) fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

/// Folds a nickname for case- and Turkish-I-insensitive comparison.
///
/// Maps `I`, `ı`, `İ`, and `i` to ASCII `'i'`, then lowercases all remaining characters.
pub fn fold_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            'I' | 'ı' | 'İ' | 'i' => out.push('i'),
            _ => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// Validates a seat nickname: 1..=20 characters, only alphanumeric/`-`/`_`, and not `"hepsi"`.
pub fn valid_name(name: &str) -> bool {
    let count = name.chars().count();
    if count == 0 || count > MAX_NAME_CHARS {
        return false;
    }
    if !name.chars().all(is_name_char) {
        return false;
    }
    fold_name(name) != "hepsi"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_i_variants_are_one_name() {
        for n in ["Bıdık", "BIDIK", "bidik", "BİDİK"] {
            assert_eq!(fold_name(n), "bidik");
        }
    }

    #[test]
    fn names_are_bounded() {
        assert!(valid_name("Zilli") && valid_name(&"a".repeat(20)));
        for bad in ["", "iki kelime", "hepsi", "Hepsi"] {
            assert!(!valid_name(bad));
        }
        assert!(!valid_name(&"a".repeat(21)));
    }

    #[test]
    fn multibyte_names_and_error_display_behave_correctly() {
        // 20 multibyte Turkish characters (40 bytes) are valid; 21 are rejected.
        assert!(valid_name(&"ğ".repeat(20)));
        assert!(!valid_name(&"ğ".repeat(21)));
        assert!(!valid_name("HEPSİ"));
        assert!(!valid_name("hepsı"));
        assert!(valid_name("Ajan_1-test"));

        let all_errors = [
            RoomError::Full,
            RoomError::BadName,
            RoomError::BadArea,
            RoomError::NameTaken,
            RoomError::NotOwner,
            RoomError::NoSuchSeat,
            RoomError::NotAnAgent,
            RoomError::CommandsNeedExternal,
            RoomError::TooLong,
            RoomError::Empty,
            RoomError::NoPlan,
            RoomError::StalePlan,
            RoomError::PlanNotApproved,
            RoomError::ProjectNotReady,
            RoomError::NoSuchTask,
            RoomError::NotWriter,
            RoomError::NotHuman,
            RoomError::MoodNotAllowed,
            RoomError::NoSuchRequest,
            RoomError::NoSuchHandoff,
            RoomError::BadHandoff,
            RoomError::TooManyHandoffs,
        ];
        for err in all_errors {
            let text = err.to_string();
            assert!(!text.is_empty());
            let dyn_err: &dyn std::error::Error = &err;
            assert_eq!(dyn_err.to_string(), text);
        }
    }
}
