//! Core state machine for Miny's shared room ("Ortak Oda").
//!
//! Pure deterministic rules: takes events and timestamps (`now_ms`) and returns decisions,
//! with no OS, thread, clock, or I/O dependencies.

pub mod gate;
pub mod mood;
pub mod plan;
pub mod room;
pub mod seat;
pub mod tags;

pub use gate::{Action, Child, ExternalRecord, Gate, OwnerRequest};
pub use mood::{AgentEvent, Display, Mood, Work};
pub use plan::{FolderState, Plan, ProjectCard, Task, TaskDraft, TaskState};
pub use room::{Activity, Message, ReadPage, Room, Wake};
pub use seat::{
    AgentKind, AgentPermissions, PersonId, RoomError, Seat, SeatId, SeatKind, WriteMode, fold_name,
    valid_name,
};
pub use tags::{Tag, parse_tags};
