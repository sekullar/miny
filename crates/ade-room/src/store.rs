//! Persistence (JSON serialization and untrusted deserialization) for [`Room`].
//!
//! Uses `ade_remote::json` with schema version `"v": 1`. Sessions reopen with all permissions
//! cleared (`{false, false}`), agents `Absent`, local folder states `Unknown`, running turns and
//! open approval requests dropped, running sub-agents marked failed (`"Oda kapandı"`), and open
//! handoffs reset to [`HandoffState::WaitingOwner`] without carrying over prior card permissions.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ade_remote::json::{self, Value};

use crate::gate::{
    Child, ExternalRecord, GateState, MAX_CHILD_TITLE_CHARS, MAX_CHILDREN, MAX_RECORD_FILES,
    MAX_RECORDS, MAX_SUMMARY_CHARS, valid_askers,
};
use crate::handoff::{
    Handoff, HandoffState, HandoffStore, MAX_HANDOFF_RESULT_CHARS, MAX_HANDOFF_TITLE_CHARS,
    MAX_HANDOFFS, MAX_OPEN_HANDOFFS,
};
use crate::mood::MoodState;
use crate::plan::{
    FolderState, MAX_PLAN_BODY_BYTES, MAX_PLAN_TASKS, MAX_PROJECT_FIELD_BYTES, MAX_TASK_NOTE_BYTES,
    MAX_TASK_TITLE_CHARS, Plan, ProjectCard, Task, TaskDraft, TaskState, validate_area,
};
use crate::room::{
    Activity, MAX_AGENTS, MAX_LOG_BYTES, MAX_LOG_MESSAGES, MAX_MESSAGE_BYTES, MAX_PEOPLE, Message,
    PersonState, Room, SeatRuntime,
};
use crate::seat::{
    AgentKind, AgentPermissions, PersonId, Seat, SeatId, SeatKind, WriteMode, fold_name, valid_name,
};

/// Maximum serialized byte size of a saved room JSON document (16 MiB).
pub const MAX_ROOM_BYTES: usize = 16 * 1024 * 1024;
/// Current JSON schema version written by [`Room::to_json`].
const SCHEMA_VERSION: u64 = 1;
/// Maximum byte length allowed for a single file path or commit string in an external record.
const MAX_RECORD_PATH_BYTES: usize = 4 * 1024;

/// Errors returned when loading a saved room via [`Room::from_json`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Input exceeds [`MAX_ROOM_BYTES`].
    TooLarge,
    /// Input is malformed JSON or violates room invariants, bounds, or references.
    Invalid,
    /// Schema version `"v"` is not supported by this build.
    UnknownVersion,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::TooLarge => "saved room exceeds maximum byte size",
            Self::Invalid => "saved room data is invalid or corrupted",
            Self::UnknownVersion => "unsupported saved room schema version",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for StoreError {}

impl Room {
    /// Serializes the persistent room state to compact JSON, never exceeding [`MAX_ROOM_BYTES`].
    ///
    /// When the full room would exceed [`MAX_ROOM_BYTES`], the oldest messages are dropped first,
    /// followed by the oldest external request records if still needed.
    pub fn to_json(&self) -> String {
        let skeleton = self.build_json_value(&[], &[]);
        let base_len = json::to_string(&skeleton).len();

        let rec_lens: Vec<usize> = self
            .gates
            .records
            .iter()
            .map(|r| json::to_string(&encode_record(r)).len())
            .collect();
        let all_recs_extra: usize =
            rec_lens.iter().copied().sum::<usize>() + rec_lens.len().saturating_sub(1);

        let (mut msg_start, mut rec_start) =
            if base_len.saturating_add(all_recs_extra) <= MAX_ROOM_BYTES {
                let msg_budget = MAX_ROOM_BYTES - base_len - all_recs_extra;
                let mut used = 0usize;
                let mut kept = 0usize;
                for msg in self.messages.iter().rev() {
                    let m_len = json_message_len(msg);
                    let need = m_len + usize::from(kept > 0);
                    if used.saturating_add(need) <= msg_budget {
                        used += need;
                        kept += 1;
                    } else {
                        break;
                    }
                }
                (self.messages.len() - kept, 0)
            } else {
                let rec_budget = MAX_ROOM_BYTES.saturating_sub(base_len);
                let mut used = 0usize;
                let mut kept = 0usize;
                for &r_len in rec_lens.iter().rev() {
                    let need = r_len + usize::from(kept > 0);
                    if used.saturating_add(need) <= rec_budget {
                        used += need;
                        kept += 1;
                    } else {
                        break;
                    }
                }
                (self.messages.len(), rec_lens.len() - kept)
            };

        loop {
            let val = self.build_json_value(
                self.messages.get(msg_start..).unwrap_or(&[]),
                self.gates.records.get(rec_start..).unwrap_or(&[]),
            );
            let encoded = json::to_string(&val);
            if encoded.len() <= MAX_ROOM_BYTES {
                return encoded;
            }
            if msg_start < self.messages.len() {
                msg_start += 1;
            } else if rec_start < self.gates.records.len() {
                rec_start += 1;
            } else {
                return encoded;
            }
        }
    }

    /// Parses and validates a saved room JSON document as untrusted foreign input.
    ///
    /// Restores people, seats, cursors, pending wakes, messages, plan, approvals, project card,
    /// external log, handoffs, sub-agents, counters, and last saved permissions. All active
    /// permissions reopen as `{false, false}`, folder states as [`FolderState::Unknown`], agents
    /// as [`Activity::Absent`], running turns/requests/moods/quota are dropped, running sub-agents
    /// finish with `Err("Oda kapandı")`, and open handoffs reset to [`HandoffState::WaitingOwner`].
    pub fn from_json(text: &str) -> Result<Room, StoreError> {
        if text.len() > MAX_ROOM_BYTES {
            return Err(StoreError::TooLarge);
        }
        let root = json::parse(text, MAX_ROOM_BYTES).map_err(|_| StoreError::Invalid)?;
        if !matches!(root, Value::Object(_)) {
            return Err(StoreError::Invalid);
        }

        let version = req_u64(&root, "v")?;
        if version != SCHEMA_VERSION {
            return Err(StoreError::UnknownVersion);
        }

        let host = PersonId(req_u32(&root, "host")?);
        let next_person_id = req_u32(&root, "next_person_id")?;
        let next_seat_id = req_u32(&root, "next_seat_id")?;
        let next_seq = req_u64(&root, "next_seq")?;
        let next_plan_version = req_u32(&root, "next_plan_version")?;
        let next_task_id = req_u32(&root, "next_task_id")?;
        let next_record_id = req_u64(&root, "next_record_id")?;
        let next_child_id = req_u32(&root, "next_child_id")?;
        let next_handoff_id = req_u32(&root, "next_handoff_id")?;

        if next_person_id == 0
            || next_seat_id == 0
            || next_seq == 0
            || next_plan_version == 0
            || next_task_id == 0
            || next_record_id == 0
            || next_child_id == 0
            || next_handoff_id == 0
        {
            return Err(StoreError::Invalid);
        }

        let last_human_seq = req_u64(&root, "last_human_seq")?;
        if last_human_seq >= next_seq {
            return Err(StoreError::Invalid);
        }
        let quiet_since_ms = opt_u64(&root, "quiet_since_ms")?;
        let agent_chain = req_u32(&root, "agent_chain")?;

        // 1. People
        let people_arr = req_array(&root, "people")?;
        if people_arr.is_empty() || people_arr.len() > MAX_PEOPLE {
            return Err(StoreError::Invalid);
        }
        let mut people = BTreeMap::new();
        for item in people_arr {
            let id = val_u32(item)?;
            if id == 0 || id >= next_person_id {
                return Err(StoreError::Invalid);
            }
            if people
                .insert(
                    PersonId(id),
                    PersonState {
                        permissions_confirmed: false,
                        folder: FolderState::Unknown,
                    },
                )
                .is_some()
            {
                return Err(StoreError::Invalid);
            }
        }
        if !people.contains_key(&host) {
            return Err(StoreError::Invalid);
        }

        // 2. Seats and seat runtime
        let seats_arr = req_array(&root, "seats")?;
        if seats_arr.len() > MAX_PEOPLE + MAX_AGENTS {
            return Err(StoreError::Invalid);
        }
        let mut seats = Vec::with_capacity(seats_arr.len());
        let mut runtime = BTreeMap::new();
        let mut seen_seat_ids = BTreeSet::new();
        let mut seen_folded_names = BTreeSet::new();
        let mut human_owners = BTreeSet::new();
        let mut agent_count = 0usize;

        for item in seats_arr {
            let id = SeatId(req_u32(item, "id")?);
            if id.0 == 0 || id.0 >= next_seat_id || !seen_seat_ids.insert(id) {
                return Err(StoreError::Invalid);
            }
            let owner = PersonId(req_u32(item, "owner")?);
            if !people.contains_key(&owner) {
                return Err(StoreError::Invalid);
            }
            let name = req_str(item, "name")?.to_owned();
            if !valid_name(&name) || !seen_folded_names.insert(fold_name(&name)) {
                return Err(StoreError::Invalid);
            }
            let kind = decode_seat_kind(req_str(item, "kind")?)?;
            match kind {
                SeatKind::Human => {
                    if !human_owners.insert(owner) {
                        return Err(StoreError::Invalid);
                    }
                }
                SeatKind::Agent(_) => {
                    agent_count += 1;
                    if agent_count > MAX_AGENTS {
                        return Err(StoreError::Invalid);
                    }
                }
            }
            let mode = decode_write_mode(req_str(item, "mode")?)?;
            let cursor = req_u64(item, "cursor")?;
            if cursor >= next_seq {
                return Err(StoreError::Invalid);
            }

            let last_perms = match item.get("last_permissions") {
                Some(Value::Null) => None,
                Some(v) => {
                    let p = decode_permissions(v)?;
                    if p.commands && !p.external_requests {
                        return Err(StoreError::Invalid);
                    }
                    Some(p)
                }
                None => return Err(StoreError::Invalid),
            };
            let last_permissions = match kind {
                SeatKind::Agent(_) => Some(last_perms.unwrap_or_default()),
                SeatKind::Human => None,
            };

            let read_askers = opt_str(item, "read_askers")?.map(str::to_owned);
            if read_askers.as_deref().is_some_and(|a| !valid_askers(a)) {
                return Err(StoreError::Invalid);
            }

            seats.push(Seat {
                id,
                owner,
                name,
                kind,
                mode,
                permissions: AgentPermissions::default(),
                cursor,
            });
            runtime.insert(
                id,
                SeatRuntime {
                    activity: match kind {
                        SeatKind::Human => Activity::Idle,
                        SeatKind::Agent(_) => Activity::Absent,
                    },
                    pending_tag: None,
                    read_askers,
                    granted_upto: cursor,
                    last_permissions,
                    mood: MoodState::default(),
                    turn: None,
                },
            );
        }

        // Every person must have a human seat.
        if human_owners.len() != people.len() {
            return Err(StoreError::Invalid);
        }

        // 3. Messages
        let msgs_arr = req_array(&root, "messages")?;
        if msgs_arr.len() > MAX_LOG_MESSAGES {
            return Err(StoreError::Invalid);
        }
        let mut messages = Vec::with_capacity(msgs_arr.len());
        let mut total_message_bytes = 0usize;
        let mut prev_seq = 0u64;
        for item in msgs_arr {
            let seq = req_u64(item, "seq")?;
            if seq == 0 || seq <= prev_seq || seq >= next_seq {
                return Err(StoreError::Invalid);
            }
            prev_seq = seq;

            let from = SeatId(req_u32(item, "from")?);
            if from.0 == 0 || from.0 >= next_seat_id {
                return Err(StoreError::Invalid);
            }
            let from_name = req_str(item, "from_name")?.to_owned();
            if !valid_name(&from_name) {
                return Err(StoreError::Invalid);
            }
            let text_body = req_str(item, "text")?.to_owned();
            if text_body.len() > MAX_MESSAGE_BYTES || text_body.trim().is_empty() {
                return Err(StoreError::Invalid);
            }
            total_message_bytes = total_message_bytes.saturating_add(text_body.len());
            if total_message_bytes > MAX_LOG_BYTES {
                return Err(StoreError::Invalid);
            }
            let at_ms = req_u64(item, "at_ms")?;
            let external = req_bool(item, "external")?;
            let asked_by = opt_str(item, "asked_by")?.map(str::to_owned);
            if let Some(ref asker) = asked_by
                && (!external || !valid_askers(asker))
            {
                return Err(StoreError::Invalid);
            }
            let tagged_arr = req_array(item, "tagged")?;
            if tagged_arr.len() > MAX_AGENTS {
                return Err(StoreError::Invalid);
            }
            let mut tagged = Vec::with_capacity(tagged_arr.len());
            for entry in tagged_arr {
                let seat = SeatId(val_u32(entry)?);
                if seat.0 == 0 || seat.0 >= next_seat_id || tagged.contains(&seat) {
                    return Err(StoreError::Invalid);
                }
                tagged.push(seat);
            }
            tagged.retain(|id| {
                seats
                    .iter()
                    .any(|s| s.id == *id && matches!(s.kind, SeatKind::Agent(_)))
            });
            messages.push(Message {
                seq,
                from,
                from_name,
                text: text_body,
                at_ms,
                external,
                asked_by,
                tagged,
                withdrawn: req_bool(item, "withdrawn")?,
            });
        }

        // 4. Plan and approvals
        let required_approvers = decode_person_set(&root, "required_approvers", &people)?;
        let approvals = decode_person_set(&root, "approvals", &people)?;
        let plan = match root.get("plan") {
            Some(Value::Null) => {
                if !required_approvers.is_empty() || !approvals.is_empty() {
                    return Err(StoreError::Invalid);
                }
                None
            }
            Some(v) if matches!(v, Value::Object(_)) => {
                let p_version = req_u32(v, "version")?;
                if p_version == 0 || p_version >= next_plan_version {
                    return Err(StoreError::Invalid);
                }
                let body = req_str(v, "body")?.to_owned();
                if body.len() > MAX_PLAN_BODY_BYTES || body.trim().is_empty() {
                    return Err(StoreError::Invalid);
                }
                let tasks_arr = req_array(v, "tasks")?;
                if tasks_arr.len() > MAX_PLAN_TASKS {
                    return Err(StoreError::Invalid);
                }
                let mut tasks = Vec::with_capacity(tasks_arr.len());
                let mut seen_task_ids = BTreeSet::new();
                for t in tasks_arr {
                    let id = req_u32(t, "id")?;
                    if id == 0 || id >= next_task_id || !seen_task_ids.insert(id) {
                        return Err(StoreError::Invalid);
                    }
                    let title = req_str(t, "title")?.to_owned();
                    if title.trim().is_empty() || title.chars().count() > MAX_TASK_TITLE_CHARS {
                        return Err(StoreError::Invalid);
                    }
                    let writer = SeatId(req_u32(t, "writer")?);
                    if writer.0 == 0 || writer.0 >= next_seat_id {
                        return Err(StoreError::Invalid);
                    }
                    let reviewer = opt_u32(t, "reviewer")?.map(SeatId);
                    if let Some(r) = reviewer
                        && (r.0 == 0 || r.0 >= next_seat_id)
                    {
                        return Err(StoreError::Invalid);
                    }
                    let area = req_str(t, "area")?.to_owned();
                    if validate_area(&area).is_err() {
                        return Err(StoreError::Invalid);
                    }
                    let state = decode_task_state(req_str(t, "state")?)?;
                    let note = req_str(t, "note")?.to_owned();
                    if note.len() > MAX_TASK_NOTE_BYTES {
                        return Err(StoreError::Invalid);
                    }
                    tasks.push(Task {
                        id,
                        draft: TaskDraft {
                            title,
                            writer,
                            reviewer,
                            area,
                        },
                        state,
                        note,
                    });
                }
                Some(Plan {
                    version: p_version,
                    body,
                    tasks,
                })
            }
            _ => return Err(StoreError::Invalid),
        };

        // 5. Project card
        let project = match root.get("project") {
            Some(Value::Null) => None,
            Some(v) if matches!(v, Value::Object(_)) => {
                let repo = req_str(v, "repo")?.to_owned();
                let main_branch = req_str(v, "main_branch")?.to_owned();
                if repo.len() > MAX_PROJECT_FIELD_BYTES
                    || main_branch.len() > MAX_PROJECT_FIELD_BYTES
                {
                    return Err(StoreError::Invalid);
                }
                let main_protected = opt_bool(v, "main_protected")?;
                Some(ProjectCard {
                    repo,
                    main_branch,
                    main_protected,
                })
            }
            _ => return Err(StoreError::Invalid),
        };

        // 6. External log records
        let rec_arr = req_array(&root, "external_log")?;
        if rec_arr.len() > MAX_RECORDS {
            return Err(StoreError::Invalid);
        }
        let mut records = Vec::with_capacity(rec_arr.len());
        let mut seen_record_ids = BTreeSet::new();
        for item in rec_arr {
            let id = req_u64(item, "id")?;
            if id == 0 || id >= next_record_id || !seen_record_ids.insert(id) {
                return Err(StoreError::Invalid);
            }
            let asked_by = req_str(item, "asked_by")?.to_owned();
            if !valid_askers(&asked_by) {
                return Err(StoreError::Invalid);
            }
            let agent = SeatId(req_u32(item, "agent")?);
            if agent.0 == 0 || agent.0 >= next_seat_id {
                return Err(StoreError::Invalid);
            }
            let owner = PersonId(req_u32(item, "owner")?);
            if owner.0 == 0 || owner.0 >= next_person_id {
                return Err(StoreError::Invalid);
            }
            let at_ms = req_u64(item, "at_ms")?;
            let summary = req_str(item, "summary")?.to_owned();
            if summary.trim().is_empty() || summary.chars().count() > MAX_SUMMARY_CHARS {
                return Err(StoreError::Invalid);
            }
            let files_arr = req_array(item, "files")?;
            if files_arr.len() > MAX_RECORD_FILES {
                return Err(StoreError::Invalid);
            }
            let mut files = Vec::with_capacity(files_arr.len());
            for f in files_arr {
                let s = f.as_str().ok_or(StoreError::Invalid)?;
                if s.len() > MAX_RECORD_PATH_BYTES {
                    return Err(StoreError::Invalid);
                }
                files.push(s.to_owned());
            }
            let commit = opt_str(item, "commit")?.map(str::to_owned);
            if let Some(ref c) = commit
                && c.len() > MAX_RECORD_PATH_BYTES
            {
                return Err(StoreError::Invalid);
            }
            let undone = req_bool(item, "undone")?;
            records.push(ExternalRecord {
                id,
                asked_by,
                agent,
                owner,
                at_ms,
                summary,
                files,
                commit,
                undone,
            });
        }

        // 7. Sub-agents (children): running ones finish with Err("Oda kapandı") on reopen.
        let children_arr = req_array(&root, "children")?;
        if children_arr.len() > MAX_CHILDREN {
            return Err(StoreError::Invalid);
        }
        let mut children = Vec::with_capacity(children_arr.len());
        let mut seen_child_ids = BTreeSet::new();
        for item in children_arr {
            let id = req_u32(item, "id")?;
            if id == 0 || id >= next_child_id || !seen_child_ids.insert(id) {
                return Err(StoreError::Invalid);
            }
            let parent = SeatId(req_u32(item, "parent")?);
            let parent_is_agent = seats
                .iter()
                .any(|s| s.id == parent && matches!(s.kind, SeatKind::Agent(_)));
            if !parent_is_agent {
                return Err(StoreError::Invalid);
            }
            let kind = decode_agent_kind(req_str(item, "kind")?)?;
            let title = req_str(item, "title")?.to_owned();
            if title.chars().count() > MAX_CHILD_TITLE_CHARS {
                return Err(StoreError::Invalid);
            }
            let asked_by = opt_str(item, "asked_by")?.map(str::to_owned);
            if asked_by.as_ref().is_some_and(|a| !valid_askers(a)) {
                return Err(StoreError::Invalid);
            }
            let result = match item.get("result") {
                Some(Value::Null) => Some(Err("Oda kapandı".to_owned())),
                Some(v) if matches!(v, Value::Object(_)) => {
                    if let Some(ok_val) = v.get("ok") {
                        let s = ok_val.as_str().ok_or(StoreError::Invalid)?;
                        if v.get("err").is_some() || s.chars().count() > MAX_SUMMARY_CHARS {
                            return Err(StoreError::Invalid);
                        }
                        Some(Ok(s.to_owned()))
                    } else if let Some(err_val) = v.get("err") {
                        let s = err_val.as_str().ok_or(StoreError::Invalid)?;
                        if s.chars().count() > MAX_SUMMARY_CHARS {
                            return Err(StoreError::Invalid);
                        }
                        Some(Err(s.to_owned()))
                    } else {
                        return Err(StoreError::Invalid);
                    }
                }
                _ => return Err(StoreError::Invalid),
            };
            children.push(Child {
                id,
                parent,
                kind,
                title,
                asked_by,
                result,
            });
        }

        // 8. Handoffs: open ones reset to WaitingOwner with no message_seq / no card permission.
        let handoffs_arr = req_array(&root, "handoffs")?;
        if handoffs_arr.len() > MAX_HANDOFFS {
            return Err(StoreError::Invalid);
        }
        let mut handoffs = Vec::with_capacity(handoffs_arr.len());
        let mut seen_handoff_ids = BTreeSet::new();
        let mut external_askers = BTreeMap::new();
        let mut open_counts: BTreeMap<SeatId, usize> = BTreeMap::new();
        let mut released: Vec<(SeatId, u64)> = Vec::new();

        for item in handoffs_arr {
            let id = req_u32(item, "id")?;
            if id == 0 || id >= next_handoff_id || !seen_handoff_ids.insert(id) {
                return Err(StoreError::Invalid);
            }
            let from = SeatId(req_u32(item, "from")?);
            let to = SeatId(req_u32(item, "to")?);
            if from.0 == 0
                || from.0 >= next_seat_id
                || to.0 == 0
                || to.0 >= next_seat_id
                || from == to
            {
                return Err(StoreError::Invalid);
            }
            let task = req_u32(item, "task")?;
            if task == 0 || task >= next_task_id {
                return Err(StoreError::Invalid);
            }
            let title = req_str(item, "title")?.to_owned();
            if title.trim().is_empty() || title.chars().count() > MAX_HANDOFF_TITLE_CHARS {
                return Err(StoreError::Invalid);
            }
            let area = req_str(item, "area")?.to_owned();
            if area.trim().is_empty() || validate_area(&area).is_err() {
                return Err(StoreError::Invalid);
            }
            let raw_state = decode_handoff_state(req_str(item, "state")?)?;
            let result = req_str(item, "result")?.to_owned();
            if result.chars().count() > MAX_HANDOFF_RESULT_CHARS {
                return Err(StoreError::Invalid);
            }
            let raw_msg_seq = opt_u64(item, "message_seq")?;
            if let Some(seq) = raw_msg_seq
                && (seq == 0 || seq >= next_seq)
            {
                return Err(StoreError::Invalid);
            }
            let asker = opt_str(item, "external_asker")?.map(str::to_owned);
            if let Some(ref a) = asker
                && !valid_askers(a)
            {
                return Err(StoreError::Invalid);
            }

            let (state, message_seq) = if raw_state.is_open() {
                let from_is_agent = seats
                    .iter()
                    .any(|s| s.id == from && matches!(s.kind, SeatKind::Agent(_)));
                let to_is_agent = seats
                    .iter()
                    .any(|s| s.id == to && matches!(s.kind, SeatKind::Agent(_)));
                if !from_is_agent || !to_is_agent {
                    return Err(StoreError::Invalid);
                }
                for seat_id in [from, to] {
                    let count = open_counts.entry(seat_id).or_insert(0);
                    *count += 1;
                    if *count > MAX_OPEN_HANDOFFS {
                        return Err(StoreError::Invalid);
                    }
                }
                if let Some(a) = asker {
                    external_askers.insert(id, a);
                }
                released.extend(raw_msg_seq.map(|seq| (to, seq)));
                (HandoffState::WaitingOwner, None)
            } else {
                (raw_state, raw_msg_seq)
            };

            handoffs.push(Handoff {
                id,
                from,
                to,
                task,
                title,
                area,
                state,
                result,
                message_seq,
            });
        }

        let mut room = Room {
            host,
            gates: GateState {
                next_id: next_record_id - 1,
                requests: Vec::new(),
                records,
                next_child_id: next_child_id - 1,
                children,
            },
            handoffs: HandoffStore {
                next_id: next_handoff_id,
                items: handoffs,
                card_approved: BTreeSet::new(),
                external_askers,
            },
            people,
            seats,
            runtime,
            messages,
            total_message_bytes,
            next_person_id,
            next_seat_id,
            next_seq,
            last_human_seq,
            quiet_since_ms,
            agent_chain,
            plan,
            next_plan_version,
            next_task_id,
            required_approvers,
            approvals,
            project,
        };
        // Jobs that were released but not seen wait for the owner again, and their old message no
        // longer wakes anybody. Jobs that do not belong to the plan are not kept open.
        for (to, seq) in released {
            room.withdraw(to, seq);
        }
        room.recheck_handoffs();
        // Wakes that were not read to the end are given again.
        let seats: Vec<SeatId> = room.seats.iter().map(|s| s.id).collect();
        for seat in seats {
            room.refresh_pending(seat);
        }
        Ok(room)
    }

    /// Returns the permissions saved for agent `seat` in the previous session, if any.
    ///
    /// Used to pre-fill the opening permissions screen ("Geçen seferki gibi"); active permissions
    /// always reopen as `{false, false}` until the owner explicitly applies and confirms them.
    pub fn last_permissions(&self, seat: SeatId) -> Option<AgentPermissions> {
        let target = self.seat(seat)?;
        if !matches!(target.kind, SeatKind::Agent(_)) {
            return None;
        }
        self.runtime.get(&seat).and_then(|rt| rt.last_permissions)
    }

    fn build_json_value(&self, messages: &[Message], records: &[ExternalRecord]) -> Value {
        let people_val = Value::Array(
            self.people
                .keys()
                .map(|p| Value::uint(u64::from(p.0)))
                .collect(),
        );

        let seats_val = Value::Array(
            self.seats
                .iter()
                .map(|s| {
                    let rt = self.runtime.get(&s.id);
                    let person_confirmed = self
                        .people
                        .get(&s.owner)
                        .is_some_and(|p| p.permissions_confirmed);
                    let saved_perms = if matches!(s.kind, SeatKind::Agent(_)) {
                        let p = if person_confirmed || s.permissions != AgentPermissions::default()
                        {
                            s.permissions
                        } else {
                            rt.and_then(|r| r.last_permissions).unwrap_or(s.permissions)
                        };
                        encode_permissions(p)
                    } else {
                        Value::Null
                    };

                    Value::object(vec![
                        ("id", Value::uint(u64::from(s.id.0))),
                        ("owner", Value::uint(u64::from(s.owner.0))),
                        ("name", Value::str(s.name.as_str())),
                        ("kind", Value::str(encode_seat_kind(s.kind))),
                        ("mode", Value::str(encode_write_mode(s.mode))),
                        ("cursor", Value::uint(s.cursor)),
                        ("last_permissions", saved_perms),
                        (
                            "read_askers",
                            rt.and_then(|r| r.read_askers.as_deref())
                                .map_or(Value::Null, Value::str),
                        ),
                    ])
                })
                .collect(),
        );

        let messages_val = Value::Array(messages.iter().map(encode_message).collect());
        let records_val = Value::Array(records.iter().map(encode_record).collect());

        let plan_val = self.plan.as_ref().map_or(Value::Null, |p| {
            let tasks = Value::Array(
                p.tasks
                    .iter()
                    .map(|t| {
                        Value::object(vec![
                            ("id", Value::uint(u64::from(t.id))),
                            ("title", Value::str(t.draft.title.as_str())),
                            ("writer", Value::uint(u64::from(t.draft.writer.0))),
                            (
                                "reviewer",
                                t.draft
                                    .reviewer
                                    .map_or(Value::Null, |r| Value::uint(u64::from(r.0))),
                            ),
                            ("area", Value::str(t.draft.area.as_str())),
                            ("state", Value::str(encode_task_state(t.state))),
                            ("note", Value::str(t.note.as_str())),
                        ])
                    })
                    .collect(),
            );
            Value::object(vec![
                ("version", Value::uint(u64::from(p.version))),
                ("body", Value::str(p.body.as_str())),
                ("tasks", tasks),
            ])
        });

        let project_val = self.project.as_ref().map_or(Value::Null, |c| {
            Value::object(vec![
                ("repo", Value::str(c.repo.as_str())),
                ("main_branch", Value::str(c.main_branch.as_str())),
                (
                    "main_protected",
                    c.main_protected.map_or(Value::Null, Value::Bool),
                ),
            ])
        });

        let children_val = Value::Array(
            self.gates
                .children
                .iter()
                .map(|c| {
                    let res = match &c.result {
                        None => Value::Null,
                        Some(Ok(s)) => Value::object(vec![("ok", Value::str(s.as_str()))]),
                        Some(Err(s)) => Value::object(vec![("err", Value::str(s.as_str()))]),
                    };
                    Value::object(vec![
                        ("id", Value::uint(u64::from(c.id))),
                        ("parent", Value::uint(u64::from(c.parent.0))),
                        ("kind", Value::str(encode_agent_kind(c.kind))),
                        ("title", Value::str(c.title.as_str())),
                        (
                            "asked_by",
                            c.asked_by.as_deref().map_or(Value::Null, Value::str),
                        ),
                        ("result", res),
                    ])
                })
                .collect(),
        );

        let handoffs_val = Value::Array(
            self.handoffs
                .items
                .iter()
                .map(|h| {
                    let asker = self
                        .handoffs
                        .external_askers
                        .get(&h.id)
                        .map_or(Value::Null, |s| Value::str(s.as_str()));
                    Value::object(vec![
                        ("id", Value::uint(u64::from(h.id))),
                        ("from", Value::uint(u64::from(h.from.0))),
                        ("to", Value::uint(u64::from(h.to.0))),
                        ("task", Value::uint(u64::from(h.task))),
                        ("title", Value::str(h.title.as_str())),
                        ("area", Value::str(h.area.as_str())),
                        ("state", Value::str(encode_handoff_state(h.state))),
                        ("result", Value::str(h.result.as_str())),
                        (
                            "message_seq",
                            h.message_seq.map_or(Value::Null, Value::uint),
                        ),
                        ("external_asker", asker),
                    ])
                })
                .collect(),
        );

        Value::object(vec![
            ("v", Value::uint(SCHEMA_VERSION)),
            ("host", Value::uint(u64::from(self.host.0))),
            (
                "next_person_id",
                Value::uint(u64::from(self.next_person_id)),
            ),
            ("next_seat_id", Value::uint(u64::from(self.next_seat_id))),
            ("next_seq", Value::uint(self.next_seq)),
            (
                "next_plan_version",
                Value::uint(u64::from(self.next_plan_version)),
            ),
            ("next_task_id", Value::uint(u64::from(self.next_task_id))),
            (
                "next_record_id",
                Value::uint(self.gates.next_id.saturating_add(1)),
            ),
            (
                "next_child_id",
                Value::uint(u64::from(self.gates.next_child_id.saturating_add(1))),
            ),
            (
                "next_handoff_id",
                Value::uint(u64::from(self.handoffs.next_id)),
            ),
            ("last_human_seq", Value::uint(self.last_human_seq)),
            (
                "quiet_since_ms",
                self.quiet_since_ms
                    .map_or(Value::Null, |ms| Value::uint(safe_ms(ms))),
            ),
            ("agent_chain", Value::uint(u64::from(self.agent_chain))),
            ("people", people_val),
            ("seats", seats_val),
            ("messages", messages_val),
            ("plan", plan_val),
            (
                "required_approvers",
                Value::Array(
                    self.required_approvers
                        .iter()
                        .map(|p| Value::uint(u64::from(p.0)))
                        .collect(),
                ),
            ),
            (
                "approvals",
                Value::Array(
                    self.approvals
                        .iter()
                        .map(|p| Value::uint(u64::from(p.0)))
                        .collect(),
                ),
            ),
            ("project", project_val),
            ("external_log", records_val),
            ("children", children_val),
            ("handoffs", handoffs_val),
        ])
    }
}

fn encode_permissions(p: AgentPermissions) -> Value {
    Value::object(vec![
        ("external_requests", Value::Bool(p.external_requests)),
        ("commands", Value::Bool(p.commands)),
    ])
}

fn decode_permissions(v: &Value) -> Result<AgentPermissions, StoreError> {
    Ok(AgentPermissions {
        external_requests: req_bool(v, "external_requests")?,
        commands: req_bool(v, "commands")?,
    })
}

fn encode_message(m: &Message) -> Value {
    Value::object(vec![
        ("seq", Value::uint(m.seq)),
        ("from", Value::uint(u64::from(m.from.0))),
        ("from_name", Value::str(m.from_name.as_str())),
        ("text", Value::str(m.text.as_str())),
        ("at_ms", Value::uint(safe_ms(m.at_ms))),
        ("external", Value::Bool(m.external)),
        (
            "asked_by",
            m.asked_by.as_deref().map_or(Value::Null, Value::str),
        ),
        (
            "tagged",
            Value::Array(
                m.tagged
                    .iter()
                    .map(|s| Value::uint(u64::from(s.0)))
                    .collect(),
            ),
        ),
        ("withdrawn", Value::Bool(m.withdrawn)),
    ])
}

fn encode_record(r: &ExternalRecord) -> Value {
    Value::object(vec![
        ("id", Value::uint(r.id)),
        ("asked_by", Value::str(r.asked_by.as_str())),
        ("agent", Value::uint(u64::from(r.agent.0))),
        ("owner", Value::uint(u64::from(r.owner.0))),
        ("at_ms", Value::uint(safe_ms(r.at_ms))),
        ("summary", Value::str(r.summary.as_str())),
        (
            "files",
            Value::Array(r.files.iter().map(|f| Value::str(f.as_str())).collect()),
        ),
        (
            "commit",
            r.commit.as_deref().map_or(Value::Null, Value::str),
        ),
        ("undone", Value::Bool(r.undone)),
    ])
}

/// JSON numbers hold whole milliseconds only up to 2^53 - 1.
fn safe_ms(ms: u64) -> u64 {
    ms.min((1 << 53) - 1)
}

/// Exact serialized byte length of a JSON-encoded string matching `ade_remote::json::to_string`.
fn json_str_len(s: &str) -> usize {
    let mut len = 2;
    for ch in s.chars() {
        len += match ch {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        };
    }
    len
}

fn uint_len(mut n: u64) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

/// Exact serialized byte length of [`encode_message`] without allocating intermediate strings.
fn json_message_len(m: &Message) -> usize {
    // {"seq":..,"from":..,"from_name":..,"text":..,"at_ms":..,"external":..,"asked_by":..,"tagged":[..],"withdrawn":..}
    7 + uint_len(m.seq)
        + 8
        + uint_len(u64::from(m.from.0))
        + 13
        + json_str_len(&m.from_name)
        + 8
        + json_str_len(&m.text)
        + 9
        + uint_len(safe_ms(m.at_ms))
        + 12
        + if m.external { 4 } else { 5 }
        + 12
        + m.asked_by.as_deref().map_or(4, json_str_len)
        + 12
        + m.tagged.len().saturating_sub(1)
        + m.tagged
            .iter()
            .map(|s| uint_len(u64::from(s.0)))
            .sum::<usize>()
        + 13
        + if m.withdrawn { 4 } else { 5 }
        + 1
}

fn encode_agent_kind(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Agy => "agy",
    }
}

fn decode_agent_kind(s: &str) -> Result<AgentKind, StoreError> {
    match s {
        "claude" => Ok(AgentKind::Claude),
        "codex" => Ok(AgentKind::Codex),
        "agy" => Ok(AgentKind::Agy),
        _ => Err(StoreError::Invalid),
    }
}

fn encode_seat_kind(kind: SeatKind) -> &'static str {
    match kind {
        SeatKind::Human => "human",
        SeatKind::Agent(a) => encode_agent_kind(a),
    }
}

fn decode_seat_kind(s: &str) -> Result<SeatKind, StoreError> {
    match s {
        "human" => Ok(SeatKind::Human),
        other => decode_agent_kind(other).map(SeatKind::Agent),
    }
}

fn encode_write_mode(mode: WriteMode) -> &'static str {
    match mode {
        WriteMode::Tagged => "tagged",
        WriteMode::Free => "free",
    }
}

fn decode_write_mode(s: &str) -> Result<WriteMode, StoreError> {
    match s {
        "tagged" => Ok(WriteMode::Tagged),
        "free" => Ok(WriteMode::Free),
        _ => Err(StoreError::Invalid),
    }
}

fn encode_task_state(state: TaskState) -> &'static str {
    match state {
        TaskState::Waiting => "waiting",
        TaskState::Working => "working",
        TaskState::Blocked => "blocked",
        TaskState::Review => "review",
        TaskState::Done => "done",
        TaskState::NeedsReapproval => "needs_reapproval",
    }
}

fn decode_task_state(s: &str) -> Result<TaskState, StoreError> {
    match s {
        "waiting" => Ok(TaskState::Waiting),
        "working" => Ok(TaskState::Working),
        "blocked" => Ok(TaskState::Blocked),
        "review" => Ok(TaskState::Review),
        "done" => Ok(TaskState::Done),
        "needs_reapproval" => Ok(TaskState::NeedsReapproval),
        _ => Err(StoreError::Invalid),
    }
}

fn encode_handoff_state(state: HandoffState) -> &'static str {
    match state {
        HandoffState::WaitingOwner => "waiting_owner",
        HandoffState::Offered => "offered",
        HandoffState::Working => "working",
        HandoffState::Done => "done",
        HandoffState::Failed => "failed",
        HandoffState::Declined => "declined",
        HandoffState::Cancelled => "cancelled",
    }
}

fn decode_handoff_state(s: &str) -> Result<HandoffState, StoreError> {
    match s {
        "waiting_owner" => Ok(HandoffState::WaitingOwner),
        "offered" => Ok(HandoffState::Offered),
        "working" => Ok(HandoffState::Working),
        "done" => Ok(HandoffState::Done),
        "failed" => Ok(HandoffState::Failed),
        "declined" => Ok(HandoffState::Declined),
        "cancelled" => Ok(HandoffState::Cancelled),
        _ => Err(StoreError::Invalid),
    }
}

fn decode_person_set(
    obj: &Value,
    key: &str,
    people: &BTreeMap<PersonId, PersonState>,
) -> Result<BTreeSet<PersonId>, StoreError> {
    let arr = req_array(obj, key)?;
    let mut set = BTreeSet::new();
    for item in arr {
        let p = PersonId(val_u32(item)?);
        if !people.contains_key(&p) || !set.insert(p) {
            return Err(StoreError::Invalid);
        }
    }
    Ok(set)
}

fn val_u64(v: &Value) -> Result<u64, StoreError> {
    v.as_u64().ok_or(StoreError::Invalid)
}

fn val_u32(v: &Value) -> Result<u32, StoreError> {
    let n = val_u64(v)?;
    u32::try_from(n).map_err(|_| StoreError::Invalid)
}

fn req_u64(obj: &Value, key: &str) -> Result<u64, StoreError> {
    obj.get(key).ok_or(StoreError::Invalid).and_then(val_u64)
}

fn req_u32(obj: &Value, key: &str) -> Result<u32, StoreError> {
    obj.get(key).ok_or(StoreError::Invalid).and_then(val_u32)
}

fn opt_u64(obj: &Value, key: &str) -> Result<Option<u64>, StoreError> {
    match obj.get(key) {
        Some(Value::Null) => Ok(None),
        Some(v) => val_u64(v).map(Some),
        None => Err(StoreError::Invalid),
    }
}

fn opt_u32(obj: &Value, key: &str) -> Result<Option<u32>, StoreError> {
    match obj.get(key) {
        Some(Value::Null) => Ok(None),
        Some(v) => val_u32(v).map(Some),
        None => Err(StoreError::Invalid),
    }
}

fn req_bool(obj: &Value, key: &str) -> Result<bool, StoreError> {
    obj.get(key)
        .and_then(Value::as_bool)
        .ok_or(StoreError::Invalid)
}

fn opt_bool(obj: &Value, key: &str) -> Result<Option<bool>, StoreError> {
    match obj.get(key) {
        Some(Value::Null) => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or(StoreError::Invalid),
        None => Err(StoreError::Invalid),
    }
}

fn req_str<'a>(obj: &'a Value, key: &str) -> Result<&'a str, StoreError> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or(StoreError::Invalid)
}

fn opt_str<'a>(obj: &'a Value, key: &str) -> Result<Option<&'a str>, StoreError> {
    match obj.get(key) {
        Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or(StoreError::Invalid),
        None => Err(StoreError::Invalid),
    }
}

fn req_array<'a>(obj: &'a Value, key: &str) -> Result<&'a [Value], StoreError> {
    match obj.get(key) {
        Some(Value::Array(items)) => Ok(items.as_slice()),
        _ => Err(StoreError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Display, Gate, Mood, Work};

    fn make_rich_room() -> (Room, PersonId, PersonId, SeatId, SeatId, SeatId, SeatId) {
        let (mut room, sen) = Room::new("Sen");
        let ortak = room.add_person("Ortak").unwrap();
        let sen_seat = room.human_seat(sen).unwrap();
        let ortak_seat = room.human_seat(ortak).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        let zilli = room.add_agent(ortak, AgentKind::Codex, "Zilli").unwrap();
        room.set_activity(bidik, Activity::Idle).unwrap();
        room.set_activity(zilli, Activity::Idle).unwrap();
        room.confirm_permissions(sen).unwrap();
        room.confirm_permissions(ortak).unwrap();
        room.set_permissions(
            sen,
            bidik,
            AgentPermissions {
                external_requests: true,
                commands: true,
            },
        )
        .unwrap();

        let v = room
            .propose_plan(
                bidik,
                "# Plan",
                vec![TaskDraft {
                    title: "Giriş".into(),
                    writer: bidik,
                    reviewer: Some(zilli),
                    area: "src/login".into(),
                }],
            )
            .unwrap();
        room.approve_plan(sen, v).unwrap();
        room.approve_plan(ortak, v).unwrap();
        room.set_project(
            sen,
            ProjectCard {
                repo: "https://example.com/app".into(),
                main_branch: "main".into(),
                main_protected: Some(true),
            },
        )
        .unwrap();
        room.set_folder(sen, FolderState::Ready).unwrap();
        room.update_task(bidik, 1, TaskState::Working, "başladı")
            .unwrap();

        (room, sen, ortak, sen_seat, ortak_seat, bidik, zilli)
    }

    #[test]
    fn json_message_len_matches_exact_encoded_bytes() {
        let samples = [
            Message {
                seq: 1,
                from: SeatId(2),
                from_name: "Bıdık".into(),
                text: "selam \"dünya\" \\ \n\r\t \u{0001} \u{001f}".into(),
                at_ms: 123_456,
                external: false,
                asked_by: None,
                tagged: vec![],
                withdrawn: true,
            },
            Message {
                seq: 999_999,
                from: SeatId(12),
                from_name: "Ortak".into(),
                text: "ğüşiöç😀".into(),
                at_ms: 0,
                external: true,
                asked_by: Some("Ortak".into()),
                tagged: vec![SeatId(3), SeatId(12)],
                withdrawn: false,
            },
        ];
        for msg in &samples {
            assert_eq!(
                json_message_len(msg),
                json::to_string(&encode_message(msg)).len()
            );
        }
    }

    #[test]
    fn reopening_keeps_talk_plan_and_names_but_no_permission() {
        let (mut room, sen, ortak, sen_seat, ortak_seat, bidik, zilli) = make_rich_room();
        room.post(sen_seat, "plan tamam", 100).unwrap();
        room.post(ortak_seat, "@Bıdık kontrol et", 200).unwrap();
        let wakes = room.poll_wakes(200);
        assert_eq!(wakes.len(), 1);
        room.read(bidik).unwrap();
        room.record_external(
            bidik,
            "Kontrol edildi",
            vec!["src/login/mod.rs".into()],
            Some("abc123".into()),
            250,
        )
        .unwrap();
        room.end_turn(bidik).unwrap();

        // Start a handoff and approve it (Offered), plus a running child and a finished child.
        let hid = room
            .give_work(bidik, zilli, 1, "Test yaz", "src/login/tests", 300)
            .unwrap();
        room.answer_handoff(ortak, hid, true, 310).unwrap();
        room.poll_wakes(310);
        room.read(zilli).unwrap();
        room.start_handoff(zilli, hid).unwrap();

        let running_child = room
            .child_started(bidik, AgentKind::Codex, "tarama")
            .unwrap();
        let done_child = room
            .child_started(bidik, AgentKind::Agy, "inceleme")
            .unwrap();
        room.child_finished(done_child, Ok("temiz".into())).unwrap();

        // Set mood, quota, and queue a pending tag while Bıdık is Busy.
        room.set_work(bidik, Work::Coding).unwrap();
        room.set_mood(bidik, Mood::Joy, 320).unwrap();
        room.set_quota_out(bidik, true).unwrap();
        room.set_activity(bidik, Activity::Busy).unwrap();
        room.post(sen_seat, "@Bıdık yeni görev", 350).unwrap();

        let saved = room.to_json();
        let mut reopened = Room::from_json(&saved).unwrap();

        // Talk, plan, approvals, project card, names, cursors, external log preserved.
        assert_eq!(reopened.recent(10), room.recent(10));
        assert_eq!(reopened.plan(), room.plan());
        assert!(reopened.plan_approved());
        assert_eq!(reopened.project(), room.project());
        assert_eq!(reopened.external_log(), room.external_log());
        assert_eq!(reopened.seat(bidik).unwrap().name, "Bıdık");
        assert_eq!(
            reopened.seat(bidik).unwrap().cursor,
            room.seat(bidik).unwrap().cursor
        );

        // Permissions reopen as {false, false}; last_permissions remembers {true, true}.
        assert_eq!(
            reopened.seat(bidik).unwrap().permissions,
            AgentPermissions::default()
        );
        assert_eq!(
            reopened.last_permissions(bidik),
            Some(AgentPermissions {
                external_requests: true,
                commands: true
            })
        );
        assert_eq!(reopened.last_permissions(sen_seat), None);

        // Folder state, mood, quota reset; agents start Absent.
        assert_eq!(reopened.folder(sen), Some(FolderState::Unknown));
        assert_eq!(reopened.display(bidik, 320), Ok(Display::Disconnected));

        // Running child ended with Err("Oda kapandı"); finished child preserved.
        assert_eq!(
            reopened
                .children()
                .iter()
                .find(|c| c.id == running_child)
                .unwrap()
                .result,
            Some(Err("Oda kapandı".to_owned()))
        );
        assert_eq!(
            reopened
                .children()
                .iter()
                .find(|c| c.id == done_child)
                .unwrap()
                .result,
            Some(Ok("temiz".to_owned()))
        );

        // Open handoff reset to WaitingOwner; old card permission is gone.
        let h = &reopened.handoffs()[0];
        assert_eq!(h.state, HandoffState::WaitingOwner);
        assert_eq!(h.message_seq, None);

        // Agents do not wake before confirm_permissions + Idle.
        assert!(reopened.poll_wakes(400).is_empty());
        reopened.confirm_permissions(sen).unwrap();
        assert!(reopened.poll_wakes(400).is_empty());
        reopened.set_activity(bidik, Activity::Idle).unwrap();
        assert_eq!(reopened.display(bidik, 320), Ok(Display::Idle));
        let wakes = reopened.poll_wakes(400);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, bidik);
    }

    #[test]
    fn one_time_grants_open_turns_and_requests_are_not_saved_and_granted_unread_wake_reissues() {
        let (mut room, sen, ortak, _sen_seat, ortak_seat, bidik, zilli) = make_rich_room();
        room.set_permissions(sen, bidik, AgentPermissions::default())
            .unwrap();

        // Start external turn on Bıdık, grant one-time EditInProject, open Command request,
        // and DO NOT read the wake yet!
        room.post(ortak_seat, "@Bıdık düzenle", 100).unwrap();
        let wakes = room.poll_wakes(100);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, bidik);
        assert!(wakes[0].external);

        let req = match room.gate(bidik, Action::EditInProject).unwrap() {
            Gate::AskOwner { request } => request,
            other => panic!("expected AskOwner, got {other:?}"),
        };
        room.answer_request(sen, req, true).unwrap();
        assert_eq!(room.gate(bidik, Action::EditInProject), Ok(Gate::Allow));
        let _cmd_req = room.gate(bidik, Action::Command).unwrap();
        assert_eq!(room.requests().len(), 1);

        // Also test handoff card permission does not survive reopen.
        let hid = room
            .give_work(bidik, zilli, 1, "Alt iş", "src/login/a.rs", 110)
            .unwrap();
        room.answer_handoff(ortak, hid, true, 120).unwrap();
        let _ = room.poll_wakes(120);
        assert_eq!(room.gate(zilli, Action::EditInProject), Ok(Gate::Allow));

        let saved = room.to_json();
        let mut reopened = Room::from_json(&saved).unwrap();

        // Requests and running turn are gone.
        assert!(reopened.requests().is_empty());
        assert_eq!(
            reopened.gate(bidik, Action::EditInProject),
            Ok(Gate::NotOurs)
        );
        assert_eq!(
            reopened.gate(zilli, Action::EditInProject),
            Ok(Gate::NotOurs)
        );

        // Granted-but-unread wakes MUST NOT be lost: they re-emit after confirm + Idle!
        reopened.confirm_permissions(sen).unwrap();
        reopened.confirm_permissions(ortak).unwrap();
        reopened.set_activity(bidik, Activity::Idle).unwrap();
        reopened.set_activity(zilli, Activity::Idle).unwrap();

        let wakes = reopened.poll_wakes(200);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, bidik);
        assert!(wakes[0].external);

        // Bıdık's old one-time grant is gone; Zilli's unseen job waits for its owner again.
        assert!(matches!(
            reopened.gate(bidik, Action::EditInProject),
            Ok(Gate::AskOwner { .. })
        ));
        assert_eq!(reopened.handoffs()[0].state, HandoffState::WaitingOwner);

        // Reading returns the unread message!
        let page = reopened.read(bidik).unwrap();
        assert_eq!(page.messages[0].text, "@Bıdık düzenle");
    }

    #[test]
    fn external_mark_survives_reopening() {
        let (mut room, sen, _ortak, _sen_seat, ortak_seat, bidik, _zilli) = make_rich_room();
        let jole = room.add_agent(sen, AgentKind::Agy, "Jöle").unwrap();
        room.set_activity(jole, Activity::Idle).unwrap();

        // Ortak -> Bıdık (external turn) -> Bıdık tags Jöle while Jöle is Absent -> msg.external = true.
        room.post(ortak_seat, "@Bıdık söyle Jöle yapsın", 100)
            .unwrap();
        room.poll_wakes(100);
        room.read(bidik).unwrap();
        room.set_activity(jole, Activity::Absent).unwrap();
        room.post(bidik, "@Jöle yap", 110).unwrap();
        assert!(room.recent(1)[0].external);
        assert_eq!(room.recent(1)[0].asked_by.as_deref(), Some("Ortak"));

        let saved = room.to_json();
        let mut reopened = Room::from_json(&saved).unwrap();
        assert!(reopened.recent(1)[0].external);
        assert_eq!(reopened.recent(1)[0].asked_by.as_deref(), Some("Ortak"));

        reopened.confirm_permissions(sen).unwrap();
        reopened.set_activity(jole, Activity::Idle).unwrap();
        let wakes = reopened.poll_wakes(200);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].seat, jole);
        assert!(wakes[0].external);
    }

    #[test]
    fn external_requests_keep_their_gate_after_reopening() {
        // A free agent was woken by an untagged foreign message and had not read it yet.
        let (mut room, sen, ortak, _, ortak_seat, bidik, _) = make_rich_room();
        room.set_mode(sen, bidik, WriteMode::Free).unwrap();
        room.post(ortak_seat, "silelim", 10).unwrap();
        assert!(room.poll_wakes(9_000)[0].external);
        let child = room.child_started(bidik, AgentKind::Codex, "x").unwrap();
        let mut back = Room::from_json(&room.to_json()).unwrap();
        assert_eq!(back.children()[0].id, child);
        assert_eq!(back.children()[0].asked_by.as_deref(), Some("Ortak"));
        back.set_mode(sen, bidik, WriteMode::Tagged).unwrap();
        back.confirm_permissions(sen).unwrap();
        back.confirm_permissions(ortak).unwrap();
        back.set_activity(bidik, Activity::Idle).unwrap();
        let wakes = back.poll_wakes(9_010);
        assert_eq!(wakes.len(), 1);
        assert!(wakes[0].external);

        // Names behind unread tags survive even when several people are behind one wake.
        let (mut room, sen, ortak, _, ortak_seat, bidik, zilli) = make_rich_room();
        room.set_activity(bidik, Activity::Busy).unwrap();
        room.post(ortak_seat, "@Bıdık a", 10).unwrap();
        room.post(zilli, "@Bıdık b", 11).unwrap();
        let mut back = Room::from_json(&room.to_json()).unwrap();
        back.confirm_permissions(sen).unwrap();
        back.confirm_permissions(ortak).unwrap();
        back.set_activity(bidik, Activity::Idle).unwrap();
        assert!(back.poll_wakes(12)[0].external);
        back.gate(bidik, Action::EditInProject).unwrap();
        assert_eq!(back.requests()[0].asked_by, "Ortak, Zilli");
        // Messages and records carrying that list can be reopened too.
        back.read(bidik).unwrap();
        back.post(bidik, "yapıyorum", 13).unwrap();
        back.record_external(bidik, "ok", vec![], None, 14).unwrap();
        let again = Room::from_json(&back.to_json()).unwrap();
        assert_eq!(again.external_log()[0].asked_by, "Ortak, Zilli");
    }

    #[test]
    fn a_job_given_during_an_external_turn_stays_external_after_reopening() {
        // With an open switch the job is released at once, otherwise by the owner's card.
        for open in [false, true] {
            let (mut room, sen, ortak, _, ortak_seat, bidik, _) = make_rich_room();
            let jole = room.add_agent(sen, AgentKind::Agy, "Jöle").unwrap();
            room.set_activity(jole, Activity::Idle).unwrap();
            let permissions = AgentPermissions {
                external_requests: open,
                commands: false,
            };
            room.set_permissions(sen, jole, permissions).unwrap();
            room.post(ortak_seat, "@Bıdık bunu Jöle'ye ver", 10)
                .unwrap();
            assert!(room.poll_wakes(10)[0].external);
            room.read(bidik).unwrap();
            let id = room
                .give_work(bidik, jole, 1, "test", "src/login/tests", 11)
                .unwrap();
            if !open {
                room.answer_handoff(sen, id, true, 12).unwrap();
            }
            assert_eq!(room.handoffs()[0].state, HandoffState::Offered);

            let mut back = Room::from_json(&room.to_json()).unwrap();
            back.confirm_permissions(sen).unwrap();
            back.confirm_permissions(ortak).unwrap();
            back.set_activity(jole, Activity::Idle).unwrap();
            back.poll_wakes(13);
            back.read(jole).unwrap();
            back.end_turn(jole).unwrap();
            back.answer_handoff(sen, id, true, 14).unwrap();
            let wakes = back.poll_wakes(14);
            assert_eq!(wakes.len(), 1);
            assert!(wakes[0].external);
            assert!(matches!(
                back.gate(jole, Action::Command),
                Ok(Gate::AskOwner { .. })
            ));
            assert_eq!(back.requests()[0].asked_by, "Ortak");
        }
    }

    #[test]
    fn a_full_room_opens_after_a_person_takes_a_tagged_name() {
        let (mut room, sen) = Room::new("Sen");
        let ortak = room.add_person("Ortak").unwrap();
        for i in 1..=8 {
            room.add_agent(sen, AgentKind::Claude, &format!("A{i}"))
                .unwrap();
        }
        let ortak_seat = room.human_seat(ortak).unwrap();
        room.post(ortak_seat, "@hepsi @Yeni", 10).unwrap();
        room.rename(sen, room.human_seat(sen).unwrap(), "Yeni")
            .unwrap();
        assert!(Room::from_json(&room.to_json()).is_ok());
    }

    #[test]
    fn removing_an_agent_keeps_the_room_and_its_file_alike() {
        let (mut room, sen) = Room::new("Sen");
        let sen_seat = room.human_seat(sen).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        room.post(sen_seat, "@Bıdık merhaba", 10).unwrap();
        room.remove_agent(sen, bidik).unwrap();
        let back = Room::from_json(&room.to_json()).unwrap();
        assert_eq!(back.recent(1), room.recent(1));
    }

    #[test]
    fn tags_of_agents_that_left_do_not_fill_a_message() {
        let (mut room, sen) = Room::new("Sen");
        let sen_seat = room.human_seat(sen).unwrap();
        for i in 1..=8 {
            let seat = room
                .add_agent(sen, AgentKind::Claude, &format!("A{i}"))
                .unwrap();
            room.remove_agent(sen, seat).unwrap();
        }
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        room.set_mode(sen, bidik, WriteMode::Free).unwrap();
        room.post(sen_seat, "selam", 10).unwrap();
        // A file may name eight agents that are gone.
        let saved = room
            .to_json()
            .replacen("\"tagged\":[]", "\"tagged\":[2,3,4,5,6,7,8,9]", 1);
        let mut back = Room::from_json(&saved).unwrap();
        back.confirm_permissions(sen).unwrap();
        back.set_activity(bidik, Activity::Idle).unwrap();
        assert_eq!(back.poll_wakes(60_000).len(), 1);
        assert!(Room::from_json(&back.to_json()).is_ok());
    }

    #[test]
    fn an_unseen_job_waits_for_its_owner_again_after_reopening() {
        for woken in [false, true] {
            let (mut room, sen, ortak, .., bidik, zilli) = make_rich_room();
            let id = room
                .give_work(bidik, zilli, 1, "test", "src/login/a.rs", 10)
                .unwrap();
            room.answer_handoff(ortak, id, true, 20).unwrap();
            if woken {
                assert_eq!(room.poll_wakes(20).len(), 1);
            }
            let saved = room.to_json();
            let open = || {
                let mut back = Room::from_json(&saved).unwrap();
                back.confirm_permissions(sen).unwrap();
                back.confirm_permissions(ortak).unwrap();
                back.set_activity(zilli, Activity::Idle).unwrap();
                assert_eq!(back.handoffs()[0].state, HandoffState::WaitingOwner);
                assert!(back.poll_wakes(30).is_empty());
                back
            };
            let mut back = open();
            back.answer_handoff(ortak, id, false, 31).unwrap();
            assert!(back.poll_wakes(31).is_empty());

            let mut back = open();
            back.answer_handoff(ortak, id, true, 31).unwrap();
            assert_eq!(back.poll_wakes(31).len(), 1);
            assert_eq!(back.gate(zilli, Action::EditInProject), Ok(Gate::Allow));
        }
    }

    #[test]
    fn jobs_outside_the_plan_are_not_kept_open() {
        let (mut room, .., bidik, zilli) = make_rich_room();
        room.give_work(bidik, zilli, 1, "test", "src/login/a.rs", 10)
            .unwrap();
        let saved = room.to_json();
        for (from, to) in [
            ("\"area\":\"src/login/a.rs\"", "\"area\":\"src/secret\""),
            ("\"state\":\"working\"", "\"state\":\"done\""),
        ] {
            assert!(saved.contains(from));
            let back = Room::from_json(&saved.replacen(from, to, 1)).unwrap();
            assert_eq!(back.handoffs()[0].state, HandoffState::Cancelled);
        }
    }

    #[test]
    fn askers_and_tags_from_a_file_are_checked() {
        let (mut room, _, _, _, ortak_seat, bidik, _) = make_rich_room();
        room.post(ortak_seat, "@Bıdık a", 10).unwrap();
        room.poll_wakes(10);
        room.read(bidik).unwrap();
        room.post(bidik, "tamam", u64::MAX).unwrap();
        let saved = room.to_json();
        assert!(Room::from_json(&saved).is_ok());
        let asked = "\"asked_by\":\"Ortak\"";
        let many = ["Ali"; 9].join(", ");
        for bad in ["", "a b", "Ali,Can", &"a".repeat(21), &many] {
            let text = saved.replacen(asked, &format!("\"asked_by\":\"{bad}\""), 1);
            assert_ne!(text, saved);
            assert_eq!(Room::from_json(&text).unwrap_err(), StoreError::Invalid);
        }
        let tagged = format!("\"tagged\":[{}]", bidik.0);
        for bad in ["[0]", "[999]", "[3,3]", "null"] {
            let text = saved.replacen(&tagged, &format!("\"tagged\":{bad}"), 1);
            assert_ne!(text, saved);
            assert_eq!(Room::from_json(&text).unwrap_err(), StoreError::Invalid);
        }
    }

    #[test]
    fn the_fullest_possible_room_can_be_reopened() {
        let (mut room, sen, ortak, _, _, bidik, zilli) = make_rich_room();
        let bad = |n: usize| "\u{1}".repeat(n);
        let tasks = (0..MAX_PLAN_TASKS)
            .map(|i| TaskDraft {
                title: format!("{i}{}", bad(MAX_TASK_TITLE_CHARS - 3)),
                writer: bidik,
                reviewer: None,
                area: format!("src/{i}"),
            })
            .collect();
        let body = format!("x{}", bad(MAX_PLAN_BODY_BYTES - 1));
        let v = room.propose_plan(bidik, &body, tasks).unwrap();
        room.approve_plan(sen, v).unwrap();
        room.approve_plan(ortak, v).unwrap();
        let plan = room.plan().unwrap().tasks.clone();
        for task in &plan {
            let note = (1..=MAX_MESSAGE_BYTES)
                .rev()
                .find(|n| {
                    room.update_task(bidik, task.id, TaskState::Blocked, &bad(*n))
                        .is_ok()
                })
                .unwrap();
            assert!(note > 1_000);
        }
        for i in 0..MAX_CHILDREN {
            let child = room
                .child_started(bidik, AgentKind::Codex, &format!("{i}{}x", bad(190)))
                .unwrap();
            let text = format!("x{}x", bad(MAX_SUMMARY_CHARS - 2));
            room.child_finished(child, Ok(text)).unwrap();
        }
        for i in 0..1_000u64 {
            let title = format!("x{}x", bad(MAX_HANDOFF_TITLE_CHARS - 2));
            let id = room
                .give_work(bidik, zilli, plan[0].id, &title, "src/0", i)
                .unwrap();
            room.answer_handoff(ortak, id, true, i).unwrap();
            let text = format!("x{}x", bad(MAX_HANDOFF_RESULT_CHARS - 2));
            room.finish_handoff(zilli, id, Ok(text), i).unwrap();
        }
        let saved = room.to_json();
        assert!(saved.len() <= MAX_ROOM_BYTES, "{}", saved.len());
        let back = Room::from_json(&saved).unwrap();
        assert!(!back.recent(10).is_empty());
        assert_eq!(back.plan(), room.plan());
    }

    #[test]
    fn broken_and_foreign_inputs_return_errors_never_panic() {
        let (room, ..) = make_rich_room();
        let valid = room.to_json();

        assert_eq!(Room::from_json("").unwrap_err(), StoreError::Invalid);
        assert_eq!(Room::from_json("{").unwrap_err(), StoreError::Invalid);
        assert_eq!(Room::from_json("[]").unwrap_err(), StoreError::Invalid);
        assert_eq!(
            Room::from_json(&valid.replacen("\"v\":1", "\"v\":99", 1)).unwrap_err(),
            StoreError::UnknownVersion
        );
        assert_eq!(
            Room::from_json(&" ".repeat(MAX_ROOM_BYTES + 1)).unwrap_err(),
            StoreError::TooLarge
        );

        // Counter not greater than max ID -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"next_person_id\":3", "\"next_person_id\":2", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        assert_eq!(
            Room::from_json(&valid.replacen("\"next_seat_id\":5", "\"next_seat_id\":4", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        // Invalid permissions (commands without external_requests) -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen(
                "\"external_requests\":true,\"commands\":true",
                "\"external_requests\":false,\"commands\":true",
                1
            ))
            .unwrap_err(),
            StoreError::Invalid
        );
        // Duplicate person ID -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"people\":[1,2]", "\"people\":[1,1]", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        // More than 4 people -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"people\":[1,2]", "\"people\":[1,2,3,4,5]", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        // Duplicate folded seat name -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"name\":\"Zilli\"", "\"name\":\"BIDIK\"", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        // Bad seat name ("hepsi") -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"name\":\"Zilli\"", "\"name\":\"hepsi\"", 1))
                .unwrap_err(),
            StoreError::Invalid
        );
        // Non-increasing message sequence numbers -> Invalid.
        let (mut room2, _, _, sen_seat, ..) = make_rich_room();
        room2.post(sen_seat, "bir", 10).unwrap();
        room2.post(sen_seat, "iki", 20).unwrap();
        let saved2 = room2.to_json();
        assert_eq!(
            Room::from_json(&saved2.replacen("\"seq\":2", "\"seq\":1", 1)).unwrap_err(),
            StoreError::Invalid
        );
        // Missing owner -> Invalid.
        assert_eq!(
            Room::from_json(&valid.replacen("\"owner\":2", "\"owner\":99", 1)).unwrap_err(),
            StoreError::Invalid
        );
        // Text bound exceeded in plan body -> Invalid.
        let huge_plan = valid.replacen(
            "\"# Plan\"",
            &format!("\"{}\"", "x".repeat(MAX_PLAN_BODY_BYTES + 1)),
            1,
        );
        assert_eq!(
            Room::from_json(&huge_plan).unwrap_err(),
            StoreError::Invalid
        );
        // StoreError Display + Error trait.
        for e in [
            StoreError::TooLarge,
            StoreError::Invalid,
            StoreError::UnknownVersion,
        ] {
            let dyn_e: &dyn std::error::Error = &e;
            assert!(!dyn_e.to_string().is_empty());
        }
    }

    #[test]
    fn eight_mib_escape_heavy_conversation_always_fits_and_round_trips() {
        let (mut room, _sen, _ortak, sen_seat, ..) = make_rich_room();
        // 512 messages of 16 KiB each = 8 MiB packed with quotes, backslashes, newlines, tabs,
        // and control chars (\u0001 -> 6 bytes in JSON), expanding to ~24 MiB before pruning.
        let pattern = "\"\\\n\t\u{0001}\r\"\\";
        let payload = pattern.repeat(MAX_MESSAGE_BYTES / pattern.len());
        assert_eq!(payload.len(), MAX_MESSAGE_BYTES);
        for i in 0..512u64 {
            room.post(sen_seat, &payload, i * 10).unwrap();
        }
        assert_eq!(room.recent(1)[0].seq, 512);

        let encoded = room.to_json();
        assert!(
            encoded.len() <= MAX_ROOM_BYTES,
            "encoded length {} exceeded MAX_ROOM_BYTES {}",
            encoded.len(),
            MAX_ROOM_BYTES
        );
        let reopened = Room::from_json(&encoded).unwrap();
        // Oldest messages were dropped to fit; the newest message survived intact.
        assert!(reopened.recent(1000).len() < 512);
        assert!(!reopened.recent(1).is_empty());
        assert_eq!(reopened.recent(1)[0].seq, 512);
        assert_eq!(reopened.recent(1)[0].text, payload);
    }

    #[test]
    fn extra_foreign_json_invariants_and_resaving_last_permissions() {
        let (mut room, _sen, _ortak, _sen_seat, ortak_seat, bidik, _zilli) = make_rich_room();
        // Resaving before confirm_permissions keeps last_permissions intact.
        let first = room.to_json();
        let reopened_once = Room::from_json(&first).unwrap();
        let second = reopened_once.to_json();
        let reopened_twice = Room::from_json(&second).unwrap();
        assert_eq!(
            reopened_twice.seat(bidik).unwrap().permissions,
            AgentPermissions::default()
        );
        assert_eq!(
            reopened_twice.last_permissions(bidik),
            Some(AgentPermissions {
                external_requests: true,
                commands: true,
            })
        );

        // 9 agents in JSON -> Invalid.
        let mut big = make_rich_room().0;
        for i in 0..6 {
            big.add_agent(PersonId(1), AgentKind::Claude, &format!("Ek{i}"))
                .unwrap();
        }
        let mut big_json = big.to_json();
        let start = big_json.find("{\"id\":10,").unwrap();
        let end = big_json.find("],\"messages\"").unwrap();
        let extra_seat = big_json[start..end]
            .replacen("\"id\":10,", ",\"id\":99,", 1)
            .replacen(",\"id\"", "\"id\"", 1)
            .replacen("Ek5", "Dokuzuncu", 1);
        let extra_seat = format!(",{extra_seat}");
        big_json = big_json.replacen("\"next_seat_id\":11", "\"next_seat_id\":100", 1);
        let seats_end = big_json.find("],\"messages\"").unwrap();
        big_json.insert_str(seats_end, &extra_seat);
        assert_eq!(Room::from_json(&big_json).unwrap_err(), StoreError::Invalid);

        // Duplicate seat id -> Invalid.
        assert_eq!(
            Room::from_json(&first.replacen("\"id\":4,\"owner\":2", "\"id\":3,\"owner\":2", 1))
                .unwrap_err(),
            StoreError::Invalid
        );

        // External records: also check pruning order when records themselves overflow 16 MiB.
        room.post(ortak_seat, "@Bıdık kaydet", 10).unwrap();
        room.poll_wakes(10);
        let big_files: Vec<String> = (0..100)
            .map(|i| format!("src/{}/f{i}.rs", "a".repeat(200)))
            .collect();
        let big_summary = "s".repeat(MAX_SUMMARY_CHARS);
        for i in 0..900u64 {
            room.record_external(
                bidik,
                &big_summary,
                big_files.clone(),
                Some("abc".into()),
                20 + i,
            )
            .unwrap();
        }
        let encoded = room.to_json();
        assert!(encoded.len() <= MAX_ROOM_BYTES);
        let reopened = Room::from_json(&encoded).unwrap();
        assert!(reopened.recent(10).is_empty());
        assert!(reopened.external_log().len() < 900);
        assert!(!reopened.external_log().is_empty());
        assert_eq!(reopened.external_log().last().unwrap().id, 900);
    }
}
