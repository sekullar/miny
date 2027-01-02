//! The room's pop-ups: open a room, add an agent, permissions on entering.

use crate::state::AgentKind;

use super::Avatar;

/// Most earlier rooms offered when opening one.
pub const MAX_LISTED_ROOMS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomDialog {
    Start(StartDialog),
    AddAgent(AddAgentDialog),
    Permissions(PermissionDialog),
}

/// A one-line text field. The caret stands at the end of `text`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Field {
    pub text: String,
    pub focused: bool,
    /// Why the text is not accepted; shown under the field.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartDialog {
    /// Field 0.
    pub room_name: Field,
    /// Field 1: the name the user is called by in the room.
    pub my_name: Field,
    /// Earlier rooms: name and a small line (`2 Ocak · 3 ajan`).
    pub rooms: Vec<(String, String)>,
    /// A room that could not be created or opened.
    pub error: Option<String>,
    pub can_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddAgentDialog {
    /// Claude, Codex, agy and whether each is installed.
    pub kinds: Vec<(AgentKind, bool)>,
    pub kind: AgentKind,
    /// Field 0.
    pub nick: Field,
    /// Folder the agent works in; chosen with the system's folder window.
    pub folder: String,
    pub recent: Vec<String>,
    pub permission: PermissionRow,
    pub error: Option<String>,
    pub can_add: bool,
}

/// Both permissions are for requests of other people's agents and start closed every time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRow {
    pub seat: u32,
    pub who: Avatar,
    pub name: String,
    pub requests: bool,
    pub commands: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDialog {
    pub room: String,
    pub agents: Vec<PermissionRow>,
}

/// A permission switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    Requests,
    Commands,
}

/// Small menu of a seat.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomMenu {
    pub seat: u32,
    /// Where it was opened; kept inside the window when drawn.
    pub anchor: (f32, f32),
    pub items: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    /// Takes something away; drawn in the error color.
    pub danger: bool,
}
