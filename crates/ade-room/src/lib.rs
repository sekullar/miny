//! Core state machine for Miny's shared room ("Ortak Oda").
//!
//! Pure deterministic rules: takes events and timestamps (`now_ms`) and returns decisions,
//! with no OS, thread, clock, or I/O dependencies.

pub mod gate;
pub mod handoff;
pub mod mood;
pub mod plan;
pub mod room;
pub mod seat;
pub mod store;
pub mod tags;
pub mod tools;

pub use gate::{Action, Child, ExternalRecord, Gate, OwnerRequest};
pub use handoff::{Handoff, HandoffState};
pub use mood::{AgentEvent, Display, Mood, Work};
pub use plan::{FolderState, Plan, ProjectCard, Task, TaskDraft, TaskState};
pub use room::{Activity, MAX_AGENT_CHAIN, Message, ReadPage, Room, Wake};
pub use seat::{
    AgentKind, AgentPermissions, PersonId, RoomError, Seat, SeatId, SeatKind, WriteMode, fold_name,
    is_name_char, valid_name,
};
pub use store::{MAX_ROOM_BYTES, StoreError};
pub use tags::{Tag, parse_tags, tag_spans};
pub use tools::{RoomTool, ToolTask, tool_list};
