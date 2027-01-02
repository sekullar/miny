//! Shared versioned plan, task assignments, project card, and area conflict detection.

use std::collections::BTreeSet;

use crate::room::Room;
use crate::seat::{PersonId, RoomError, SeatId};

/// Maximum byte length of a plan body. An agent reads it in one tool result, which some agents cut
/// when it is long.
pub const MAX_PLAN_BODY_BYTES: usize = 24 * 1024;
/// Maximum number of tasks allowed in a single plan version.
pub const MAX_PLAN_TASKS: usize = 100;
/// Maximum length of a task title in Unicode scalar values.
pub const MAX_TASK_TITLE_CHARS: usize = 200;
/// Maximum byte length of a task's progress note.
pub const MAX_TASK_NOTE_BYTES: usize = 4 * 1024;
/// Maximum byte length of a task area path.
pub const MAX_AREA_BYTES: usize = 512;
/// Maximum byte length of each text field in [`ProjectCard`].
pub const MAX_PROJECT_FIELD_BYTES: usize = 512;

/// Input specification for a task when proposing a new plan version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDraft {
    /// Short task title.
    pub title: String,
    /// Seat responsible for writing the task's code.
    pub writer: SeatId,
    /// Optional seat assigned to review the task.
    pub reviewer: Option<SeatId>,
    /// File or directory path scope touched by this task.
    pub area: String,
}

/// Lifecycle state of a task inside a shared plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    /// Not started yet.
    Waiting,
    /// Actively being implemented.
    Working,
    /// Blocked on a dependency or question.
    Blocked,
    /// Ready for review.
    Review,
    /// Completed.
    Done,
    /// Was in progress when a new plan version was proposed; awaits re-approval.
    NeedsReapproval,
}

/// A numbered task tracked within a [`Plan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Stable task number (preserved across plan versions when title, writer, and area match).
    pub id: u32,
    /// Task specification (title, writer, reviewer, area).
    pub draft: TaskDraft,
    /// Current lifecycle state.
    pub state: TaskState,
    /// Latest progress note supplied by the writer.
    pub note: String,
}

/// A versioned shared plan with Markdown body and numbered tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Monotonically increasing plan version starting at `1`.
    pub version: u32,
    /// Markdown plan description.
    pub body: String,
    /// Tasks belonging to this plan version.
    pub tasks: Vec<Task>,
}

/// Verification status of a participant's local checkout for the shared project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderState {
    /// Local folder has not been checked yet.
    #[default]
    Unknown,
    /// Local folder is a clean checkout matching the project card.
    Ready,
    /// Local folder has a mismatch or error.
    Problem,
}

/// Shared repository metadata required before tasks can begin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCard {
    /// Git repository URL or identifier.
    pub repo: String,
    /// Name of the main branch (e.g. `"main"`).
    pub main_branch: String,
    /// Whether branch protection on `main_branch` is confirmed (`None` if unknown).
    pub main_protected: Option<bool>,
}

impl Room {
    /// Proposes a new plan version, clearing prior approvals and flagging running tasks.
    ///
    /// Tasks whose title, writer, and area match a task in the previous plan preserve their task
    /// id and progress note; active tasks transition to [`TaskState::NeedsReapproval`].
    pub fn propose_plan(
        &mut self,
        by: SeatId,
        body: &str,
        tasks: Vec<TaskDraft>,
    ) -> Result<u32, RoomError> {
        if self.seat(by).is_none() {
            return Err(RoomError::NoSuchSeat);
        }
        if body.len() > MAX_PLAN_BODY_BYTES {
            return Err(RoomError::TooLong);
        }
        if body.trim().is_empty() {
            return Err(RoomError::Empty);
        }
        if tasks.len() > MAX_PLAN_TASKS {
            return Err(RoomError::TooLong);
        }
        for draft in &tasks {
            if draft.title.chars().count() > MAX_TASK_TITLE_CHARS {
                return Err(RoomError::TooLong);
            }
            if draft.title.trim().is_empty() {
                return Err(RoomError::Empty);
            }
            validate_area(&draft.area)?;
            if self.seat(draft.writer).is_none() {
                return Err(RoomError::NoSuchSeat);
            }
            if let Some(reviewer) = draft.reviewer
                && self.seat(reviewer).is_none()
            {
                return Err(RoomError::NoSuchSeat);
            }
        }

        let prev_tasks = self
            .plan
            .as_ref()
            .map(|p| p.tasks.as_slice())
            .unwrap_or(&[]);
        let mut matched_ids = BTreeSet::new();
        let mut new_tasks = Vec::with_capacity(tasks.len());

        for draft in tasks {
            let prev = prev_tasks.iter().find(|t| {
                !matched_ids.contains(&t.id)
                    && t.draft.title == draft.title
                    && t.draft.writer == draft.writer
                    && t.draft.area == draft.area
            });

            if let Some(prev) = prev {
                matched_ids.insert(prev.id);
                let state = match prev.state {
                    TaskState::Working | TaskState::Blocked | TaskState::Review => {
                        TaskState::NeedsReapproval
                    }
                    other => other,
                };
                new_tasks.push(Task {
                    id: prev.id,
                    draft,
                    state,
                    note: prev.note.clone(),
                });
            } else {
                let id = self.next_task_id;
                self.next_task_id = self.next_task_id.saturating_add(1);
                new_tasks.push(Task {
                    id,
                    draft,
                    state: TaskState::Waiting,
                    note: String::new(),
                });
            }
        }

        let version = self.next_plan_version;
        self.next_plan_version = self.next_plan_version.saturating_add(1);
        self.plan = Some(Plan {
            version,
            body: body.to_owned(),
            tasks: new_tasks,
        });
        self.required_approvers = self.people.keys().copied().collect();
        self.approvals.clear();
        self.forget_answers();
        self.recheck_handoffs();

        Ok(version)
    }

    /// Reassigns the writer of `task` before the current plan is approved, bumping the plan
    /// version and clearing approvals. Choosing the current writer is a no-op.
    pub fn set_writer(&mut self, by: PersonId, task: u32, writer: SeatId) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        if self.plan.is_none() {
            return Err(RoomError::NoPlan);
        }
        if self.plan_approved() {
            return Err(RoomError::StalePlan);
        }
        if self.seat(writer).is_none() {
            return Err(RoomError::NoSuchSeat);
        }
        let Some(plan) = self.plan.as_mut() else {
            return Err(RoomError::NoPlan);
        };
        let Some(target) = plan.tasks.iter_mut().find(|t| t.id == task) else {
            return Err(RoomError::NoSuchTask);
        };
        if target.draft.writer == writer {
            return Ok(());
        }
        target.draft.writer = writer;
        let version = self.next_plan_version;
        self.next_plan_version = self.next_plan_version.saturating_add(1);
        plan.version = version;
        self.approvals.clear();
        self.forget_answers();
        self.recheck_handoffs();
        Ok(())
    }

    /// Records `by`'s approval for plan `version`. Returns `true` once all required humans approve.
    pub fn approve_plan(&mut self, by: PersonId, version: u32) -> Result<bool, RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        let Some(plan) = &self.plan else {
            return Err(RoomError::NoPlan);
        };
        if plan.version != version {
            return Err(RoomError::StalePlan);
        }
        self.approvals.insert(by);
        Ok(self.plan_approved())
    }

    /// Returns the current plan, if one has been proposed.
    pub fn plan(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }

    /// Returns `true` when the current plan has been approved by every required human participant.
    pub fn plan_approved(&self) -> bool {
        self.plan.is_some()
            && !self.required_approvers.is_empty()
            && self
                .required_approvers
                .iter()
                .all(|p| self.approvals.contains(p))
    }

    /// Whether the plan is approved and `owner` is one of those who approved it. Somebody who joined
    /// later has to approve it before others can have their agents work on it.
    pub(crate) fn plan_binds(&self, owner: PersonId) -> bool {
        self.plan_approved() && self.approvals.contains(&owner)
    }

    /// People whose approval the current plan still needs.
    pub fn plan_waits_for(&self) -> Vec<PersonId> {
        match self.plan {
            Some(_) => self
                .required_approvers
                .difference(&self.approvals)
                .copied()
                .collect(),
            None => Vec::new(),
        }
    }

    /// Sets or updates the shared project card.
    pub fn set_project(&mut self, by: PersonId, card: ProjectCard) -> Result<(), RoomError> {
        if !self.people.contains_key(&by) {
            return Err(RoomError::NoSuchSeat);
        }
        if card.repo.len() > MAX_PROJECT_FIELD_BYTES
            || card.main_branch.len() > MAX_PROJECT_FIELD_BYTES
        {
            return Err(RoomError::TooLong);
        }
        self.project = Some(card);
        Ok(())
    }

    /// Returns the shared project card, if configured.
    pub fn project(&self) -> Option<&ProjectCard> {
        self.project.as_ref()
    }

    /// Records the local folder verification state for `person`.
    pub fn set_folder(&mut self, person: PersonId, state: FolderState) -> Result<(), RoomError> {
        let Some(entry) = self.people.get_mut(&person) else {
            return Err(RoomError::NoSuchSeat);
        };
        entry.folder = state;
        Ok(())
    }

    /// Returns the local folder verification state for `person`, if in the room.
    pub fn folder(&self, person: PersonId) -> Option<FolderState> {
        self.people.get(&person).map(|p| p.folder)
    }

    /// Updates a task's state and progress note. Only the task's assigned writer may call this.
    pub fn update_task(
        &mut self,
        by: SeatId,
        task: u32,
        state: TaskState,
        note: &str,
    ) -> Result<(), RoomError> {
        let Some(caller_owner) = self.seat(by).map(|s| s.owner) else {
            return Err(RoomError::NoSuchSeat);
        };
        let Some(plan) = &self.plan else {
            return Err(RoomError::NoPlan);
        };
        let Some(existing) = plan.tasks.iter().find(|t| t.id == task) else {
            return Err(RoomError::NoSuchTask);
        };
        if existing.draft.writer != by {
            return Err(RoomError::NotWriter);
        }
        if note.len() > MAX_TASK_NOTE_BYTES {
            return Err(RoomError::TooLong);
        }

        if matches!(
            state,
            TaskState::Working | TaskState::Review | TaskState::Done
        ) && !self.plan_approved()
        {
            return Err(RoomError::PlanNotApproved);
        }
        if state == TaskState::Working && !self.project_ready_for(caller_owner) {
            return Err(RoomError::ProjectNotReady);
        }

        if let Some(plan_mut) = self.plan.as_mut()
            && let Some(target) = plan_mut.tasks.iter_mut().find(|t| t.id == task)
        {
            target.state = state;
            target.note = note.to_owned();
        }
        if state == TaskState::Done {
            self.recheck_handoffs();
        }
        Ok(())
    }

    /// Returns pairs of non-completed task ids whose declared file/directory areas overlap.
    pub fn area_conflicts(&self) -> Vec<(u32, u32)> {
        let Some(plan) = &self.plan else {
            return Vec::new();
        };
        let mut conflicts = Vec::new();
        for (idx, a) in plan.tasks.iter().enumerate() {
            if a.state == TaskState::Done {
                continue;
            }
            for b in plan.tasks.get(idx + 1..).unwrap_or(&[]) {
                if b.state == TaskState::Done {
                    continue;
                }
                if areas_overlap(&a.draft.area, &b.draft.area) {
                    conflicts.push((a.id.min(b.id), a.id.max(b.id)));
                }
            }
        }
        conflicts
    }

    fn project_ready_for(&self, owner: PersonId) -> bool {
        let card_ready = self
            .project
            .as_ref()
            .is_some_and(|c| !c.repo.trim().is_empty() && !c.main_branch.trim().is_empty());
        let folder_ready = self
            .people
            .get(&owner)
            .is_some_and(|p| p.folder == FolderState::Ready);
        card_ready && folder_ready
    }
}

/// Validates a relative task area path against length and unsafe path rules.
pub(crate) fn validate_area(area: &str) -> Result<(), RoomError> {
    if area.len() > MAX_AREA_BYTES {
        return Err(RoomError::TooLong);
    }
    let trimmed = area.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(RoomError::BadArea);
    }
    for seg in trimmed.split(['/', '\\']) {
        if seg == ".." {
            return Err(RoomError::BadArea);
        }
        let bytes = seg.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(RoomError::BadArea);
        }
    }
    Ok(())
}

/// Splits an area string into normalized lowercase path segments; returns `None` when empty.
pub(crate) fn area_segments(area: &str) -> Option<Vec<String>> {
    let trimmed = area.trim();
    if trimmed.is_empty() {
        return None;
    }
    let segs: Vec<String> = trimmed
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .map(str::to_lowercase)
        .collect();
    if segs.is_empty() { None } else { Some(segs) }
}

/// Returns `true` when two non-empty path areas overlap (one is a segment prefix of the other).
pub(crate) fn areas_overlap(a: &str, b: &str) -> bool {
    let (Some(sa), Some(sb)) = (area_segments(a), area_segments(b)) else {
        return false;
    };
    sa.iter().zip(sb.iter()).all(|(x, y)| x == y)
}

/// Returns `true` when both areas are valid and non-empty and `inner` is equal to or nested
/// inside `outer` (case-insensitive, ordinary Unicode lowercase).
pub(crate) fn area_within(inner: &str, outer: &str) -> bool {
    if validate_area(inner).is_err() || validate_area(outer).is_err() {
        return false;
    }
    let (Some(si), Some(so)) = (area_segments(inner), area_segments(outer)) else {
        return false;
    };
    si.len() >= so.len() && si.iter().zip(so.iter()).all(|(x, y)| x == y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::Room;
    use crate::seat::{AgentKind, PersonId, RoomError, SeatId};

    struct PlanFixture {
        room: Room,
        sen: PersonId,
        ortak: PersonId,
        sen_seat: SeatId,
        bidik: SeatId,
        zilli: SeatId,
    }

    fn setup() -> PlanFixture {
        let (mut room, sen) = Room::new("Sen");
        let ortak = room.add_person("Ortak").unwrap();
        let sen_seat = room.human_seat(sen).unwrap();
        let bidik = room.add_agent(sen, AgentKind::Claude, "Bıdık").unwrap();
        let zilli = room.add_agent(ortak, AgentKind::Codex, "Zilli").unwrap();
        PlanFixture {
            room,
            sen,
            ortak,
            sen_seat,
            bidik,
            zilli,
        }
    }

    fn draft(title: &str, writer: SeatId, area: &str) -> TaskDraft {
        TaskDraft {
            title: title.to_owned(),
            writer,
            reviewer: None,
            area: area.to_owned(),
        }
    }

    fn set_ready_project(f: &mut PlanFixture) {
        f.room
            .set_project(
                f.sen,
                ProjectCard {
                    repo: "https://github.com/example/app".to_owned(),
                    main_branch: "main".to_owned(),
                    main_protected: Some(true),
                },
            )
            .unwrap();
        f.room.set_folder(f.sen, FolderState::Ready).unwrap();
    }

    #[test]
    fn work_needs_every_human_and_a_ready_project() {
        let mut f = setup();
        let v = f
            .room
            .propose_plan(
                f.bidik,
                "# Plan v1",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        assert_eq!(v, 1);
        assert!(!f.room.plan_approved());
        assert_eq!(
            f.room.update_task(f.bidik, 1, TaskState::Working, ""),
            Err(RoomError::PlanNotApproved)
        );

        assert_eq!(f.room.approve_plan(f.sen, v), Ok(false));
        assert!(!f.room.plan_approved());
        assert_eq!(f.room.approve_plan(f.ortak, v), Ok(true));
        assert!(f.room.plan_approved());

        // Project card not set yet.
        assert_eq!(
            f.room.update_task(f.bidik, 1, TaskState::Working, ""),
            Err(RoomError::ProjectNotReady)
        );

        // Repo and branch set, but Sen's folder still Unknown.
        f.room
            .set_project(
                f.sen,
                ProjectCard {
                    repo: "https://github.com/example/app".to_owned(),
                    main_branch: "main".to_owned(),
                    main_protected: Some(true),
                },
            )
            .unwrap();
        assert_eq!(
            f.room.update_task(f.bidik, 1, TaskState::Working, ""),
            Err(RoomError::ProjectNotReady)
        );

        f.room.set_folder(f.sen, FolderState::Ready).unwrap();
        assert_eq!(
            f.room
                .update_task(f.bidik, 1, TaskState::Working, "starting"),
            Ok(())
        );
        let plan = f.room.plan().unwrap();
        assert_eq!(plan.tasks[0].state, TaskState::Working);
        assert_eq!(plan.tasks[0].note, "starting");
    }

    #[test]
    fn a_new_version_clears_approvals_and_flags_running_tasks() {
        let mut f = setup();
        let v1 = f
            .room
            .propose_plan(
                f.bidik,
                "# Plan v1",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        f.room.approve_plan(f.sen, v1).unwrap();
        f.room.approve_plan(f.ortak, v1).unwrap();
        set_ready_project(&mut f);
        f.room
            .update_task(f.bidik, 1, TaskState::Working, "halfway")
            .unwrap();

        let v2 = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan v2",
                vec![
                    draft("Login", f.bidik, "src/login"),
                    draft("Session API", f.zilli, "src/session"),
                ],
            )
            .unwrap();
        assert_eq!(v2, 2);
        assert!(!f.room.plan_approved());

        let plan = f.room.plan().unwrap();
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(plan.tasks[0].id, 1);
        assert_eq!(plan.tasks[0].state, TaskState::NeedsReapproval);
        assert_eq!(plan.tasks[0].note, "halfway");
        assert_eq!(plan.tasks[1].id, 2);
        assert_eq!(plan.tasks[1].state, TaskState::Waiting);

        assert_eq!(f.room.approve_plan(f.sen, 1), Err(RoomError::StalePlan));
    }

    #[test]
    fn humans_pick_the_writer_before_approval() {
        let mut f = setup();
        let v = f
            .room
            .propose_plan(
                f.bidik,
                "# Plan",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        assert_eq!(f.room.approve_plan(f.sen, v), Ok(false));

        // Changing writer before full approval succeeds, bumps version, and clears approvals.
        assert_eq!(f.room.set_writer(f.ortak, 1, f.zilli), Ok(()));
        assert_eq!(f.room.plan().unwrap().tasks[0].draft.writer, f.zilli);
        let v2 = f.room.plan().unwrap().version;
        assert_eq!(v2, v + 1);

        // Old version is now stale; both humans must approve the new version.
        assert_eq!(f.room.approve_plan(f.ortak, v), Err(RoomError::StalePlan));
        assert_eq!(f.room.approve_plan(f.ortak, v2), Ok(false));
        assert_eq!(f.room.approve_plan(f.sen, v2), Ok(true));

        // After approval, set_writer is rejected as StalePlan.
        assert_eq!(
            f.room.set_writer(f.sen, 1, f.bidik),
            Err(RoomError::StalePlan)
        );
    }

    #[test]
    fn only_the_writer_moves_a_task() {
        let mut f = setup();
        let v = f
            .room
            .propose_plan(
                f.bidik,
                "# Plan",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        f.room.approve_plan(f.sen, v).unwrap();
        f.room.approve_plan(f.ortak, v).unwrap();
        set_ready_project(&mut f);

        assert_eq!(
            f.room.update_task(f.zilli, 1, TaskState::Working, ""),
            Err(RoomError::NotWriter)
        );
        assert_eq!(
            f.room.update_task(f.sen_seat, 1, TaskState::Working, ""),
            Err(RoomError::NotWriter)
        );
    }

    #[test]
    fn overlapping_areas_warn_but_do_not_block() {
        let mut f = setup();
        let v = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan",
                vec![
                    draft("Login dir", f.bidik, "src/login"),
                    draft("Login form", f.zilli, "src/login/form.rs"),
                    draft("Logging", f.bidik, "src/log"),
                ],
            )
            .unwrap();
        assert_eq!(f.room.area_conflicts(), vec![(1, 2)]);

        // Overlap warns but does not block starting either task.
        f.room.approve_plan(f.sen, v).unwrap();
        f.room.approve_plan(f.ortak, v).unwrap();
        set_ready_project(&mut f);
        f.room.set_folder(f.ortak, FolderState::Ready).unwrap();

        assert_eq!(
            f.room.update_task(f.bidik, 1, TaskState::Working, ""),
            Ok(())
        );
        assert_eq!(
            f.room.update_task(f.zilli, 2, TaskState::Working, ""),
            Ok(())
        );
    }

    #[test]
    fn required_approvers_snapshot_at_proposal_time() {
        let mut f = setup();
        let v1 = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan v1",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();

        // A third person joins AFTER v1 was proposed; v1 only requires Sen and Ortak.
        let p3 = f.room.add_person("Ucuncu").unwrap();
        assert_eq!(f.room.approve_plan(f.sen, v1), Ok(false));
        assert_eq!(f.room.approve_plan(f.ortak, v1), Ok(true));
        assert!(f.room.plan_approved());

        // Proposing v2 now includes the third person in required approvers.
        let v2 = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan v2",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        assert_eq!(f.room.approve_plan(f.sen, v2), Ok(false));
        assert_eq!(f.room.approve_plan(f.ortak, v2), Ok(false));
        assert_eq!(f.room.approve_plan(p3, v2), Ok(true));
        assert!(f.room.plan_approved());
    }

    #[test]
    fn area_conflicts_normalize_slashes_ignore_empty_and_done_tasks() {
        let mut f = setup();
        let v = f
            .room
            .propose_plan(
                f.sen_seat,
                "# Plan",
                vec![
                    draft("A", f.bidik, "src\\login\\"),
                    draft("B", f.zilli, "./src/login/form.rs"),
                    draft("C", f.bidik, ""),
                ],
            )
            .unwrap();
        assert_eq!(f.room.area_conflicts(), vec![(1, 2)]);

        // Marking task 1 Done removes the live conflict.
        f.room.approve_plan(f.sen, v).unwrap();
        f.room.approve_plan(f.ortak, v).unwrap();
        set_ready_project(&mut f);
        f.room
            .update_task(f.bidik, 1, TaskState::Done, "finished")
            .unwrap();
        assert!(f.room.area_conflicts().is_empty());
    }

    #[test]
    fn set_writer_bumps_version_and_same_writer_is_noop() {
        let mut f = setup();
        let v1 = f
            .room
            .propose_plan(
                f.bidik,
                "# Plan",
                vec![draft("Login", f.bidik, "src/login")],
            )
            .unwrap();
        assert_eq!(v1, 1);
        assert_eq!(f.room.approve_plan(f.sen, v1), Ok(false));

        // Selecting the SAME writer is a no-op: version and prior approvals are preserved.
        assert_eq!(f.room.set_writer(f.ortak, 1, f.bidik), Ok(()));
        assert_eq!(f.room.plan().unwrap().version, 1);

        // Changing to a different writer bumps version and invalidates approvals of v1.
        assert_eq!(f.room.set_writer(f.ortak, 1, f.zilli), Ok(()));
        assert_eq!(f.room.plan().unwrap().version, 2);
        assert_eq!(f.room.approve_plan(f.ortak, 1), Err(RoomError::StalePlan));
        assert_eq!(f.room.approve_plan(f.sen, 2), Ok(false));

        // Same writer again does not clear Sen's v2 approval.
        assert_eq!(f.room.set_writer(f.ortak, 1, f.zilli), Ok(()));
        assert_eq!(f.room.plan().unwrap().version, 2);
        assert_eq!(f.room.approve_plan(f.ortak, 2), Ok(true));
        assert!(f.room.plan_approved());
    }

    #[test]
    fn plan_and_project_input_limits_return_too_long() {
        let mut f = setup();

        let ok_body = "x".repeat(MAX_PLAN_BODY_BYTES);
        assert!(f.room.propose_plan(f.sen_seat, &ok_body, vec![]).is_ok());
        let big_body = "x".repeat(MAX_PLAN_BODY_BYTES + 1);
        assert_eq!(
            f.room.propose_plan(f.sen_seat, &big_body, vec![]),
            Err(RoomError::TooLong)
        );

        // Task count: 100 ok, 101 TooLong.
        let tasks_100: Vec<_> = (0..100)
            .map(|i| draft(&format!("T{i}"), f.bidik, "src/a"))
            .collect();
        assert!(f.room.propose_plan(f.sen_seat, "ok", tasks_100).is_ok());
        let tasks_101: Vec<_> = (0..101)
            .map(|i| draft(&format!("T{i}"), f.bidik, "src/a"))
            .collect();
        assert_eq!(
            f.room.propose_plan(f.sen_seat, "too many", tasks_101),
            Err(RoomError::TooLong)
        );

        // Task title: 200 multibyte chars ok, 201 TooLong.
        let ok_title = "ğ".repeat(200);
        assert!(
            f.room
                .propose_plan(f.sen_seat, "ok", vec![draft(&ok_title, f.bidik, "src/a")])
                .is_ok()
        );
        let big_title = "ğ".repeat(201);
        assert_eq!(
            f.room
                .propose_plan(f.sen_seat, "bad", vec![draft(&big_title, f.bidik, "src/a")]),
            Err(RoomError::TooLong)
        );

        // Area: 512 bytes ok, 513 TooLong.
        let ok_area = "a".repeat(512);
        assert!(
            f.room
                .propose_plan(f.sen_seat, "ok", vec![draft("T", f.bidik, &ok_area)])
                .is_ok()
        );
        let big_area = "a".repeat(513);
        assert_eq!(
            f.room
                .propose_plan(f.sen_seat, "bad", vec![draft("T", f.bidik, &big_area)]),
            Err(RoomError::TooLong)
        );

        // Project card fields: 512 bytes ok, 513 TooLong.
        let ok_field = "r".repeat(512);
        let big_field = "r".repeat(513);
        assert!(
            f.room
                .set_project(
                    f.sen,
                    ProjectCard {
                        repo: ok_field.clone(),
                        main_branch: ok_field.clone(),
                        main_protected: None,
                    }
                )
                .is_ok()
        );
        assert_eq!(
            f.room.set_project(
                f.sen,
                ProjectCard {
                    repo: big_field.clone(),
                    main_branch: "main".to_owned(),
                    main_protected: None,
                }
            ),
            Err(RoomError::TooLong)
        );
        assert_eq!(
            f.room.set_project(
                f.sen,
                ProjectCard {
                    repo: "repo".to_owned(),
                    main_branch: big_field,
                    main_protected: None,
                }
            ),
            Err(RoomError::TooLong)
        );
    }

    #[test]
    fn areas_are_case_insensitive_and_reject_bad_paths() {
        let mut f = setup();
        f.room
            .propose_plan(
                f.sen_seat,
                "# Plan",
                vec![
                    draft("A", f.bidik, "Src/Login"),
                    draft("B", f.zilli, "src/login/Form.rs"),
                    draft("C", f.bidik, "src/Bıdık"),
                    draft("D", f.zilli, "src/BIDIK"),
                ],
            )
            .unwrap();
        // Plain lowercase: Src/Login overlaps src/login/Form.rs, but Bıdık != BIDIK (not fold_name).
        assert_eq!(f.room.area_conflicts(), vec![(1, 2)]);

        for bad in [
            "..",
            "../secret",
            "src/../secret",
            "src\\..\\secret",
            "C:foo",
            "C:\\proj",
            "c:/proj",
            "/etc/passwd",
            "\\server\\share",
        ] {
            assert_eq!(
                f.room
                    .propose_plan(f.sen_seat, "# Bad", vec![draft("X", f.bidik, bad)]),
                Err(RoomError::BadArea),
                "expected BadArea for {bad:?}"
            );
        }
    }

    #[test]
    fn area_within_checks_same_or_subfolder_and_rejects_empty_or_bad() {
        assert!(area_within("src/login", "src/login"));
        assert!(area_within("SRC\\Login\\Form.rs", "src/login"));
        assert!(area_within("./src/login/sub/file.rs", "src/login/"));
        assert!(!area_within("src/login", "src/login/form.rs"));
        assert!(!area_within("src/log", "src/login"));
        assert!(!area_within("src/login2", "src/login"));
        assert!(!area_within("", "src/login"));
        assert!(!area_within("src/login", ""));
        assert!(!area_within("", ""));
        assert!(!area_within(".", "src/login"));
        assert!(!area_within("src/login", "."));
        assert!(!area_within("src/login/../other", "src/login"));
        assert!(!area_within("C:/src/login", "src/login"));
    }
}
