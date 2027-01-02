//! The tools an agent in a room can call: names, arguments and limits.
//!
//! The small program an agent starts offers this list, and the app that runs the room parses the
//! calls with it. Everything that arrives here was written by a model, so nothing is assumed.

use ade_remote::json::Value;

use crate::handoff::{MAX_HANDOFF_RESULT_CHARS, MAX_HANDOFF_TITLE_CHARS};
use crate::mood::Mood;
use crate::plan::{
    MAX_AREA_BYTES, MAX_PLAN_BODY_BYTES, MAX_PLAN_TASKS, MAX_TASK_NOTE_BYTES, MAX_TASK_TITLE_CHARS,
    TaskState,
};
use crate::room::MAX_MESSAGE_BYTES;

/// Longest nickname argument, with room for a leading `@` and decomposed letters.
const MAX_NAME_BYTES: usize = 256;

/// A checked tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomTool {
    /// Who is here, the rules, the plan and the caller's own tasks.
    Status,
    /// The messages the caller has not read yet.
    Read,
    /// A message to the room.
    Say { text: String },
    /// Nothing to add.
    Pass,
    /// The shared plan and its tasks.
    PlanRead,
    /// A new version of the plan.
    PlanPropose { body: String, tasks: Vec<ToolTask> },
    /// State and note of one of the caller's own tasks.
    TaskUpdate {
        task: u32,
        state: TaskState,
        note: String,
    },
    /// A part of one of the caller's tasks for another agent.
    WorkGive {
        to: String,
        task: u32,
        title: String,
        area: String,
    },
    /// The caller starts a job it was given.
    WorkStart { job: u32 },
    /// The caller finished a job, or failed at it.
    WorkFinish {
        job: u32,
        done: bool,
        result: String,
    },
    /// The caller does not take a job.
    WorkDecline { job: u32, reason: String },
    /// A short reaction on the caller's avatar.
    Mood { mood: Mood },
}

/// A task as an agent writes it, with nicknames instead of seats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolTask {
    pub title: String,
    pub writer: String,
    pub reviewer: Option<String>,
    pub area: String,
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    Bool,
    Choice(&'static [&'static str]),
    Tasks,
}

struct Arg {
    name: &'static str,
    kind: Kind,
    required: bool,
    about: &'static str,
}

struct Spec {
    name: &'static str,
    about: &'static str,
    args: &'static [Arg],
}

const fn arg(name: &'static str, kind: Kind, about: &'static str) -> Arg {
    Arg {
        name,
        kind,
        required: true,
        about,
    }
}

const fn optional(name: &'static str, kind: Kind, about: &'static str) -> Arg {
    Arg {
        name,
        kind,
        required: false,
        about,
    }
}

const STATES: &[&str] = &["waiting", "working", "blocked", "review", "done"];
const MOODS: &[&str] = &["happy", "joy", "sad", "angry"];

const SPECS: &[Spec] = &[
    Spec {
        name: "room_status",
        about: "Who is in the shared room, your own nickname, the room rules, the plan version and your tasks. Call it first.",
        args: &[],
    },
    Spec {
        name: "room_read",
        about: "Read the room messages you have not seen yet. Call it again while it says that more are waiting.",
        args: &[],
    },
    Spec {
        name: "room_say",
        about: "Write a message to everybody in the room. `@nickname` addresses one of them, `@hepsi` all.",
        args: &[arg("text", Kind::Text, "The message, short Markdown.")],
    },
    Spec {
        name: "room_pass",
        about: "Say nothing this time. Use it when you were woken but have nothing to add.",
        args: &[],
    },
    Spec {
        name: "plan_read",
        about: "Read the shared plan, its tasks and the open jobs.",
        args: &[],
    },
    Spec {
        name: "plan_propose",
        about: "Propose a new version of the whole plan. People approve it; you cannot.",
        args: &[
            arg("body", Kind::Text, "The plan in Markdown."),
            arg("tasks", Kind::Tasks, "Every task of the plan."),
        ],
    },
    Spec {
        name: "task_update",
        about: "Set the state and the progress note of a task you write.",
        args: &[
            arg("task", Kind::Number, "Task number from the plan."),
            arg("state", Kind::Choice(STATES), "New state."),
            optional("note", Kind::Text, "One or two sentences on the progress."),
        ],
    },
    Spec {
        name: "work_give",
        about: "Give another agent a part of a task you write. Its owner may have to allow it first.",
        args: &[
            arg("to", Kind::Text, "Nickname of the agent."),
            arg("task", Kind::Number, "Your task the job belongs to."),
            arg("title", Kind::Text, "What to do, in one sentence."),
            arg("area", Kind::Text, "File or folder inside the task's area."),
        ],
    },
    Spec {
        name: "work_start",
        about: "Say that you start a job you were given.",
        args: &[arg("job", Kind::Number, "Job number.")],
    },
    Spec {
        name: "work_finish",
        about: "Report the result of a job you were given.",
        args: &[
            arg("job", Kind::Number, "Job number."),
            arg("done", Kind::Bool, "false when it could not be done."),
            arg("result", Kind::Text, "What was done, or why not."),
        ],
    },
    Spec {
        name: "work_decline",
        about: "Refuse a job you were given.",
        args: &[
            arg("job", Kind::Number, "Job number."),
            arg("reason", Kind::Text, "Why, in one sentence."),
        ],
    },
    Spec {
        name: "room_mood",
        about: "Show a short reaction on your avatar.",
        args: &[arg("mood", Kind::Choice(MOODS), "The reaction.")],
    },
];

/// The list for MCP's `tools/list`.
pub fn tool_list() -> Value {
    Value::Array(
        SPECS
            .iter()
            .map(|spec| {
                Value::object(vec![
                    ("name", Value::str(spec.name)),
                    ("description", Value::str(spec.about)),
                    ("inputSchema", schema(spec.args)),
                ])
            })
            .collect(),
    )
}

fn schema(args: &[Arg]) -> Value {
    let required = args.iter().filter(|a| a.required);
    Value::object(vec![
        ("type", Value::str("object")),
        (
            "properties",
            Value::object(args.iter().map(|a| (a.name, property(a))).collect()),
        ),
        (
            "required",
            Value::Array(required.map(|a| Value::str(a.name)).collect()),
        ),
        ("additionalProperties", Value::Bool(false)),
    ])
}

fn property(arg: &Arg) -> Value {
    let kind = match arg.kind {
        Kind::Text | Kind::Choice(_) => "string",
        Kind::Number => "integer",
        Kind::Bool => "boolean",
        Kind::Tasks => "array",
    };
    let mut fields = vec![
        ("type", Value::str(kind)),
        ("description", Value::str(arg.about)),
    ];
    match arg.kind {
        Kind::Choice(words) => {
            fields.push((
                "enum",
                Value::Array(words.iter().map(|w| Value::str(*w)).collect()),
            ));
        }
        Kind::Tasks => fields.push(("items", schema(TASK_ARGS))),
        Kind::Text | Kind::Number | Kind::Bool => {}
    }
    Value::object(fields)
}

const TASK_ARGS: &[Arg] = &[
    arg("title", Kind::Text, "Short title."),
    arg(
        "writer",
        Kind::Text,
        "Nickname of the one who writes the code.",
    ),
    optional(
        "reviewer",
        Kind::Text,
        "Nickname of the one who reviews it.",
    ),
    arg(
        "area",
        Kind::Text,
        "File or folder the task touches, relative to the project.",
    ),
];

impl RoomTool {
    /// Checks a call. The error is a sentence for the agent.
    pub fn parse(name: &str, args: &Value) -> Result<RoomTool, String> {
        Ok(match name {
            "room_status" => RoomTool::Status,
            "room_read" => RoomTool::Read,
            "room_say" => RoomTool::Say {
                text: text(args, "text", MAX_MESSAGE_BYTES)?,
            },
            "room_pass" => RoomTool::Pass,
            "plan_read" => RoomTool::PlanRead,
            "plan_propose" => RoomTool::PlanPropose {
                body: text(args, "body", MAX_PLAN_BODY_BYTES)?,
                tasks: tasks(args)?,
            },
            "task_update" => RoomTool::TaskUpdate {
                task: number(args, "task")?,
                state: state(args)?,
                note: optional_text(args, "note", MAX_TASK_NOTE_BYTES)?.unwrap_or_default(),
            },
            "work_give" => RoomTool::WorkGive {
                to: nickname(args, "to")?,
                task: number(args, "task")?,
                title: text(args, "title", MAX_HANDOFF_TITLE_CHARS * 4)?,
                area: text(args, "area", MAX_AREA_BYTES)?,
            },
            "work_start" => RoomTool::WorkStart {
                job: number(args, "job")?,
            },
            "work_finish" => RoomTool::WorkFinish {
                job: number(args, "job")?,
                done: args
                    .get("done")
                    .and_then(Value::as_bool)
                    .ok_or("\"done\" true ya da false olmalı.")?,
                result: text(args, "result", MAX_HANDOFF_RESULT_CHARS * 4)?,
            },
            "work_decline" => RoomTool::WorkDecline {
                job: number(args, "job")?,
                reason: text(args, "reason", MAX_HANDOFF_RESULT_CHARS * 4)?,
            },
            "room_mood" => RoomTool::Mood { mood: mood(args)? },
            _ => return Err("Böyle bir oda aracı yok.".to_owned()),
        })
    }
}

fn text(args: &Value, key: &str, max_bytes: usize) -> Result<String, String> {
    optional_text(args, key, max_bytes)?.ok_or_else(|| format!("\"{key}\" boş olamaz."))
}

/// `None` when it is missing, null or blank.
fn optional_text(args: &Value, key: &str, max_bytes: usize) -> Result<Option<String>, String> {
    let value = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(value) => value
            .as_str()
            .ok_or_else(|| format!("\"{key}\" metin olmalı."))?,
    };
    if value.len() > max_bytes {
        return Err(format!("\"{key}\" çok uzun (en çok {max_bytes} bayt)."));
    }
    Ok((!value.trim().is_empty()).then(|| value.to_owned()))
}

fn number(args: &Value, key: &str) -> Result<u32, String> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("\"{key}\" bir sayı olmalı."))
}

/// Agents write nicknames with or without the `@`.
fn nickname(args: &Value, key: &str) -> Result<String, String> {
    let name = text(args, key, MAX_NAME_BYTES)?;
    let name = name.trim();
    Ok(name.strip_prefix('@').unwrap_or(name).to_owned())
}

fn tasks(args: &Value) -> Result<Vec<ToolTask>, String> {
    let Some(Value::Array(items)) = args.get("tasks") else {
        return Err("\"tasks\" bir liste olmalı.".to_owned());
    };
    if items.len() > MAX_PLAN_TASKS {
        return Err(format!("Planda en çok {MAX_PLAN_TASKS} görev olabilir."));
    }
    items
        .iter()
        .map(|item| {
            let reviewer = match optional_text(item, "reviewer", MAX_NAME_BYTES)? {
                Some(_) => Some(nickname(item, "reviewer")?),
                None => None,
            };
            Ok(ToolTask {
                title: text(item, "title", MAX_TASK_TITLE_CHARS * 4)?,
                writer: nickname(item, "writer")?,
                reviewer,
                area: text(item, "area", MAX_AREA_BYTES)?,
            })
        })
        .collect()
}

fn state(args: &Value) -> Result<TaskState, String> {
    Ok(match args.get("state").and_then(Value::as_str) {
        Some("waiting") => TaskState::Waiting,
        Some("working") => TaskState::Working,
        Some("blocked") => TaskState::Blocked,
        Some("review") => TaskState::Review,
        Some("done") => TaskState::Done,
        _ => {
            return Err(format!(
                "\"state\" şunlardan biri olmalı: {}.",
                STATES.join(", ")
            ));
        }
    })
}

fn mood(args: &Value) -> Result<Mood, String> {
    Ok(match args.get("mood").and_then(Value::as_str) {
        Some("happy") => Mood::Happy,
        Some("joy") => Mood::Joy,
        Some("sad") => Mood::Sad,
        Some("angry") => Mood::Angry,
        _ => {
            return Err(format!(
                "\"mood\" şunlardan biri olmalı: {}.",
                MOODS.join(", ")
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ade_remote::json::parse;

    fn call(name: &str, args: &str) -> Result<RoomTool, String> {
        RoomTool::parse(name, &parse(args, 1 << 20).unwrap())
    }

    #[test]
    fn every_offered_tool_can_be_called_with_its_own_schema() {
        let Value::Array(tools) = tool_list() else {
            panic!("list");
        };
        assert_eq!(tools.len(), 12);
        for tool in &tools {
            let name = tool.get("name").and_then(Value::as_str).unwrap();
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            let schema = tool.get("inputSchema").unwrap();
            let Some(Value::Object(properties)) = schema.get("properties") else {
                panic!("{name} has no properties");
            };
            let args = properties
                .iter()
                .map(|(key, p)| {
                    let value = match p.get("type").and_then(Value::as_str).unwrap() {
                        "string" => match p.get("enum") {
                            Some(Value::Array(words)) => words[0].clone(),
                            _ => Value::str("x"),
                        },
                        "integer" => Value::uint(1),
                        "boolean" => Value::Bool(true),
                        _ => Value::Array(Vec::new()),
                    };
                    (key.clone(), value)
                })
                .collect();
            assert!(
                RoomTool::parse(name, &Value::Object(args)).is_ok(),
                "{name}"
            );
            // Without arguments only tools that need none may pass.
            let needs = matches!(schema.get("required"), Some(Value::Array(r)) if !r.is_empty());
            assert_eq!(
                RoomTool::parse(name, &Value::object(vec![])).is_err(),
                needs,
                "{name}"
            );
        }
    }

    #[test]
    fn arguments_are_checked() {
        assert_eq!(
            call("room_say", r#"{"text":"@Zilli bak"}"#),
            Ok(RoomTool::Say {
                text: "@Zilli bak".into()
            })
        );
        for (name, args) in [
            ("room_say", r#"{"text":"   "}"#),
            ("room_say", r#"{"text":5}"#),
            ("room_say", r#"{}"#),
            ("task_update", r#"{"task":1.5,"state":"done"}"#),
            ("task_update", r#"{"task":4294967296,"state":"done"}"#),
            ("task_update", r#"{"task":1,"state":"needs_reapproval"}"#),
            ("work_finish", r#"{"job":1,"done":"yes","result":"x"}"#),
            ("room_mood", r#"{"mood":"love"}"#),
            ("plan_propose", r#"{"body":"p","tasks":"x"}"#),
            (
                "plan_propose",
                r#"{"body":"p","tasks":[{"title":"a","area":"src"}]}"#,
            ),
            ("room_reed", "{}"),
        ] {
            assert!(call(name, args).is_err(), "{name} {args}");
        }
        let long = format!(r#"{{"text":"{}"}}"#, "a".repeat(MAX_MESSAGE_BYTES + 1));
        assert!(call("room_say", &long).is_err());
    }

    #[test]
    fn nicknames_may_carry_an_at_sign_and_a_reviewer_is_optional() {
        let plan = call(
            "plan_propose",
            r#"{"body":"p","tasks":[
                {"title":"a","writer":"@Zilli","reviewer":" @Bıdık ","area":"src/a"},
                {"title":"b","writer":"Zilli","reviewer":"","area":"src/b"}]}"#,
        );
        let Ok(RoomTool::PlanPropose { tasks, .. }) = plan else {
            panic!("{plan:?}");
        };
        assert_eq!(tasks[0].writer, "Zilli");
        assert_eq!(tasks[0].reviewer.as_deref(), Some("Bıdık"));
        assert_eq!(tasks[1].reviewer, None);
    }
}
