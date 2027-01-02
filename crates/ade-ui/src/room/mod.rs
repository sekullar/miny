//! The shared room's chat view: what the app hands over to be drawn.
//!
//! Every text arrives ready to show; this crate only knows the fixed labels of its own controls.

mod dialogs;

use std::sync::Arc;

use ade_core::Rect;

use crate::sample::MinisturBlock;
use crate::scrollbar::ScrollMetrics;
use crate::state::AgentKind;

pub use dialogs::{
    AddAgentDialog, Field, MAX_LISTED_ROOMS, MenuItem, Permission, PermissionDialog, PermissionRow, RoomDialog,
    RoomMenu, StartDialog,
};

/// Most rows a view receives; older ones are fetched with [`crate::HitTarget::RoomOlder`].
pub const MAX_ROWS: usize = 500;

/// Whose picture is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Avatar {
    Me,
    Partner,
    Agent(AgentKind),
    /// Somebody who has left the room.
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatState {
    Idle,
    Thinking,
    Writing,
    /// Waits for its owner (a permission prompt or a question).
    Waiting,
    /// Out of quota.
    Sleeping,
    /// No running session.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatView {
    pub id: u32,
    pub who: Avatar,
    pub name: String,
    /// Kind and owner (`Claude · senin`).
    pub detail: String,
    /// `None` for a human; otherwise whether the agent speaks without being tagged.
    pub free: Option<bool>,
    pub state: SeatState,
    /// State in words (`boşta`, `onay bekliyor`).
    pub state_text: String,
    /// Used part of the 5-hour quota in percent; without it no bar is drawn.
    pub quota_used: Option<u8>,
    /// The user's own seat: only these have working controls.
    pub mine: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowTone {
    Quiet,
    Good,
    Waiting,
    Bad,
}

#[derive(Debug, Clone)]
pub enum RoomRow {
    Message {
        seq: u64,
        /// Sender's seat, to tell consecutive messages of one sender.
        from: u32,
        who: Avatar,
        name: String,
        mine: bool,
        /// Small text next to the name (`3 mesaj okudu`); often empty.
        note: String,
        /// Tags (`@Bıdık`) arrive as `SpanKind::Mint` spans.
        blocks: Vec<MinisturBlock>,
    },
    /// Work one agent gave to another.
    Job {
        id: u32,
        who: Avatar,
        text: String,
        state: String,
        tone: RowTone,
    },
    /// A sub-agent an agent runs.
    Child {
        id: u32,
        who: Avatar,
        text: String,
        state: String,
        tone: RowTone,
    },
    /// `Bıdık buraya kadar okudu`
    ReadUpTo(String),
    Note(String),
}

#[derive(Debug, Clone)]
pub struct TaskRow {
    pub id: u32,
    pub who: Avatar,
    pub title: String,
    pub state: String,
    pub tone: RowTone,
}

#[derive(Debug, Clone)]
pub struct PlanView {
    pub version: u32,
    pub approved: bool,
    /// Names still to approve this version.
    pub waits_for: Vec<String>,
    /// The user has not approved this version yet.
    pub can_approve: bool,
    pub body: Arc<Vec<MinisturBlock>>,
    pub tasks: Vec<TaskRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomComposer {
    pub text: String,
    /// UTF-8 byte offset of the caret inside `text`.
    pub cursor: usize,
    /// UTF-8 byte range `[start, end)` of the selected text.
    pub selection: Option<(usize, usize)>,
    /// Nicknames offered while a tag is typed; empty when the list is closed.
    pub suggestions: Vec<(Avatar, String)>,
    /// Highlighted suggestion.
    pub picked: usize,
}

#[derive(Debug, Clone)]
pub struct RoomData {
    pub name: String,
    /// `Bu bilgisayarda · 3 ajan`
    pub place: String,
    pub seats: Vec<SeatView>,
    /// Oldest first, at most [`MAX_ROWS`]. The same pointer means the same rows.
    pub rows: Arc<Vec<RoomRow>>,
    /// There are older messages than the first row.
    pub older: bool,
    /// The agents talked among themselves for long enough and wait for the user.
    pub paused: bool,
    pub plan: Option<PlanView>,
    /// In a narrow window the plan covers the conversation while this is set.
    pub plan_open: bool,
    pub composer: RoomComposer,
    /// Vertical scroll offset upward from the newest row.
    pub scroll_offset: f32,
}

/// The room's own tab, left of the session tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomTab {
    pub name: String,
    pub active: bool,
}

/// The conversation's visible part of `content` and how far it can scroll, without a painter.
pub fn compute_room_scroll_metrics_approx(content: Rect, _data: &RoomData) -> (Rect, ScrollMetrics) {
    (content, ScrollMetrics { total: 0.0, visible: content.h, offset_from_bottom: 0.0 })
}
