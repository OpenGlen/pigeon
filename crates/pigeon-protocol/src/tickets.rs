//! Tickets as clients see them.

use pigeon_core::plan::PlanDraft;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketKind {
    /// The main ticket: holds the complete plan.
    Plan,
    Step,
    Substep,
}

/// What's stored. Whether an open ticket is blocked or ready is worked out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketStatus {
    Open,
    /// Taken by the scheduler; its session is being created.
    Starting,
    Running,
    NeedsYou,
    Done,
    Cancelled,
}

impl TicketStatus {
    pub const ALL: [TicketStatus; 6] = [
        Self::Open,
        Self::Starting,
        Self::Running,
        Self::NeedsYou,
        Self::Done,
        Self::Cancelled,
    ];
    pub fn name(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::NeedsYou => "needs_you",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.name() == s)
    }
    /// A session has it.
    pub fn active(&self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }
    pub fn over(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// The board's columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Blocked,
    Ready,
    InProgress,
    NeedsYou,
    Done,
}

impl Lane {
    pub const ALL: [Lane; 5] = [
        Lane::Blocked,
        Lane::Ready,
        Lane::InProgress,
        Lane::NeedsYou,
        Lane::Done,
    ];
    pub fn title(&self) -> &'static str {
        match self {
            Lane::Blocked => "Blocked",
            Lane::Ready => "Ready",
            Lane::InProgress => "In progress",
            Lane::NeedsYou => "Needs you",
            Lane::Done => "Done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocker {
    pub id: i64,
    pub text: String,
    pub resolved: bool,
}

/// One attempt at a ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketRun {
    pub id: String,
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
    pub session_path: Option<String>,
    pub mode: String,
    pub model: Option<String>,
    pub started: String,
    pub ended: Option<String>,
    /// How it ended.
    pub result: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub id: i64,
    pub project: String,
    /// `#12`, counted per project.
    pub number: i64,
    pub kind: TicketKind,
    /// The ticket it's part of.
    pub parent: Option<i64>,
    /// The main ticket (itself, for a main ticket).
    pub root: i64,
    pub title: String,
    /// The complete plan, or the step's details.
    pub body: String,
    pub acceptance: String,
    pub status: TicketStatus,
    pub lane: Lane,
    /// Why it needs you, or a note from whoever worked on it.
    pub note: String,
    pub files: Vec<String>,
    /// Ids of the tickets that must be done first.
    pub depends_on: Vec<i64>,
    pub blockers: Vec<Blocker>,
    pub runs: Vec<TicketRun>,
    pub created: String,
    pub updated: String,
    /// Main tickets: work is being started on its own.
    #[serde(default)]
    pub working: bool,
}

impl Ticket {
    pub fn label(&self) -> String {
        format!("#{}", self.number)
    }
    pub fn open_blockers(&self) -> impl Iterator<Item = &Blocker> {
        self.blockers.iter().filter(|b| !b.resolved)
    }
}

/// Approve the plan with exactly this id and revision.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovePlan {
    /// The session that made the plan, when it runs in the service.
    #[serde(default)]
    pub agent_id: Option<String>,
    pub draft_id: String,
    pub revision: u32,
    /// From a session that doesn't run in the service: the plan and its project.
    #[serde(default)]
    pub draft: Option<PlanDraft>,
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ListTickets {
    /// All projects when left out.
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TicketRef {
    pub id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateTicket {
    pub id: i64,
    /// `open`, `done` or `cancelled`.
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolveBlocker {
    pub blocker: i64,
    pub resolved: bool,
}

/// Start working on a main ticket (its steps, as they become ready) or on one
/// step, also again after it needed the user.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartTicket {
    pub id: i64,
    /// `default` (ask first) or `accept-edits`.
    pub mode: String,
    /// The default model when left out.
    #[serde(default)]
    pub model: Option<String>,
}

/// Start no more steps of a main ticket; with `stop`, stop those running too.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PauseTicket {
    pub id: i64,
    #[serde(default)]
    pub stop: bool,
}

/// The ticket a session works on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketTag {
    pub id: i64,
    pub number: i64,
    pub root: i64,
    pub root_title: String,
}

/// `data` of `ticket.updated`: the main ticket whose tickets changed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TicketsChanged {
    pub project: String,
    pub root: i64,
}

pub fn mark(t: &Ticket) -> &'static str {
    match (t.status, t.lane) {
        (TicketStatus::Cancelled, _) => "[-]",
        (_, Lane::Done) => "[x]",
        (_, Lane::InProgress) => "[>]",
        (_, Lane::NeedsYou) => "[!]",
        (_, Lane::Blocked) => "[~]",
        (_, Lane::Ready) => "[ ]",
    }
}

/// Why a ticket is where it is, in a few words.
pub fn why(t: &Ticket, all: &[Ticket]) -> String {
    let mut out: Vec<String> = Vec::new();
    if t.lane == Lane::Blocked {
        let waits: Vec<String> = all
            .iter()
            .filter(|d| t.depends_on.contains(&d.id) && !d.status.over())
            .map(Ticket::label)
            .collect();
        if !waits.is_empty() {
            out.push(format!("after {}", waits.join(", ")));
        }
        out.extend(t.open_blockers().map(|b| format!("needs: {}", b.text)));
    }
    if t.lane == Lane::NeedsYou && !t.note.is_empty() {
        out.push(t.note.clone());
    }
    if t.status == TicketStatus::Cancelled {
        out.push("cancelled".into());
    }
    out.join(" · ")
}

fn depth(t: &Ticket) -> usize {
    match t.kind {
        TicketKind::Plan => 0,
        TicketKind::Step => 1,
        TicketKind::Substep => 2,
    }
}

/// A plan's tickets as indented text.
pub fn tree_text(all: &[Ticket]) -> String {
    let mut s = String::new();
    for t in all {
        let pad = "  ".repeat(depth(t));
        let w = match t.kind {
            TicketKind::Plan => {
                let steps = all
                    .iter()
                    .filter(|x| x.root == t.id && x.kind == TicketKind::Step);
                let (n, done) = steps.fold((0, 0), |(n, d), x| {
                    (n + 1, d + usize::from(x.status.over()))
                });
                format!("{done} of {n} steps")
            }
            _ => why(t, all),
        };
        let tail = if w.is_empty() {
            String::new()
        } else {
            format!("  ({w})")
        };
        s.push_str(&format!(
            "{pad}{} {:<4} {}{tail}\n",
            mark(t),
            t.label(),
            t.title
        ));
    }
    s
}
