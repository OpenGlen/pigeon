//! Plans: what `submit_plan` (or a checklist) describes, before it becomes
//! tickets. A draft has an id that stays while the plan is being discussed and
//! a revision that grows with every change, so approving names exactly what
//! the user saw.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::{Todo, TodoStatus};

/// The tool that hands over a plan.
pub const SUBMIT_PLAN: &str = "submit_plan";

pub const MAX_STEPS: usize = 30;
pub const MAX_SUBSTEPS: usize = 20;
const MAX_PLAN_CHARS: usize = 100_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSubstep {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// Short name other steps refer to.
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub details: String,
    /// Files (or folders) this step changes, relative to the project.
    #[serde(default)]
    pub files: Vec<String>,
    /// Keys of the steps that must be done first.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// What only the user can provide: a decision, a key, a file.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// How to tell it's done.
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub substeps: Vec<PlanSubstep>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDraft {
    pub id: String,
    pub revision: u32,
    pub title: String,
    /// The complete plan, as Markdown.
    pub plan: String,
    pub steps: Vec<PlanStep>,
    /// Made from a plain checklist: the order is a guess (one after another).
    #[serde(default)]
    pub from_checklist: bool,
}

/// A path inside the project in one spelling, or why it can't be one.
fn project_file(p: &str) -> Result<String, String> {
    let p = p.trim().replace('\\', "/");
    let drive = p.as_bytes().get(1) == Some(&b':');
    if p.starts_with('/') || p.starts_with('~') || drive {
        return Err(format!("`{p}` must be relative to the project"));
    }
    let parts: Vec<&str> = p
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.contains(&"..") {
        return Err(format!("`{p}` leaves the project"));
    }
    if parts.is_empty() {
        return Err(format!("`{p}` isn't a file or folder in the project"));
    }
    Ok(parts.join("/"))
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A list of strings; a single string counts as a list of one.
fn texts(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = match v {
        Value::Array(a) => a.iter().map(text).collect(),
        other => vec![text(other)],
    };
    out.retain(|s| !s.is_empty());
    let mut seen = BTreeSet::new();
    out.retain(|s| seen.insert(s.clone()));
    out
}

impl PlanDraft {
    /// Read and check what the model sent to `submit_plan`.
    pub fn from_input(v: &Value) -> Result<Self, String> {
        let items = v["steps"].as_array().ok_or("`steps` must be a list")?;
        let mut steps = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            let n = i + 1;
            let mut s = PlanStep {
                key: text(&it["key"]),
                title: text(&it["title"]),
                details: text(&it["details"]),
                files: texts(&it["files"]),
                depends_on: texts(&it["depends_on"]),
                blockers: texts(&it["blockers"]),
                acceptance: text(&it["acceptance"]),
                substeps: Vec::new(),
            };
            if s.key.is_empty() {
                s.key = n.to_string();
            }
            for sub in it["substeps"].as_array().into_iter().flatten() {
                // Plain strings are accepted too.
                let (title, details) = match sub {
                    Value::String(_) => (text(sub), String::new()),
                    _ => (text(&sub["title"]), text(&sub["details"])),
                };
                if title.is_empty() {
                    return Err(format!("step {n} has a sub-step without a title"));
                }
                s.substeps.push(PlanSubstep { title, details });
            }
            steps.push(s);
        }
        let draft = Self {
            title: text(&v["title"]),
            plan: text(&v["plan"]),
            steps,
            ..Self::default()
        };
        draft.checked()
    }

    /// A plan from a plain checklist. Nothing says what depends on what, so
    /// each step waits for the one before it.
    pub fn from_checklist(title: &str, plan: &str, todos: &[Todo]) -> Result<Self, String> {
        let steps = todos
            .iter()
            .enumerate()
            .map(|(i, t)| PlanStep {
                key: (i + 1).to_string(),
                title: t.content.clone(),
                depends_on: if i > 0 { vec![i.to_string()] } else { vec![] },
                substeps: t
                    .subtasks
                    .iter()
                    .map(|s| PlanSubstep {
                        title: s.content.clone(),
                        details: String::new(),
                    })
                    .collect(),
                ..PlanStep::default()
            })
            .collect();
        let title = title.trim().lines().next().unwrap_or("").trim();
        let title: String = title.chars().take(80).collect();
        Self {
            title: if title.is_empty() {
                "Plan".into()
            } else {
                title
            },
            plan: plan.trim().chars().take(MAX_PLAN_CHARS).collect(),
            steps,
            from_checklist: true,
            ..Self::default()
        }
        .checked()
    }

    fn checked(mut self) -> Result<Self, String> {
        if self.title.is_empty() {
            return Err("the plan needs a `title`".into());
        }
        if self.plan.chars().count() > MAX_PLAN_CHARS {
            return Err(format!("`plan` is longer than {MAX_PLAN_CHARS} characters"));
        }
        if self.steps.is_empty() {
            return Err("the plan needs at least one step".into());
        }
        if self.steps.len() > MAX_STEPS {
            return Err(format!("at most {MAX_STEPS} steps"));
        }
        let mut keys = BTreeSet::new();
        for s in &mut self.steps {
            if s.title.is_empty() {
                return Err(format!("step `{}` needs a title", s.key));
            }
            if !keys.insert(s.key.clone()) {
                return Err(format!("two steps have the key `{}`", s.key));
            }
            if s.substeps.len() > MAX_SUBSTEPS {
                return Err(format!(
                    "step `{}`: at most {MAX_SUBSTEPS} sub-steps",
                    s.key
                ));
            }
            let mut files = BTreeSet::new();
            for f in &s.files {
                files.insert(project_file(f).map_err(|e| format!("step `{}`: {e}", s.key))?);
            }
            s.files = files.into_iter().collect();
        }
        for s in &self.steps {
            for d in &s.depends_on {
                if *d == s.key {
                    return Err(format!("step `{}` depends on itself", s.key));
                }
                if !keys.contains(d) {
                    return Err(format!(
                        "step `{}` depends on `{d}`, which isn't a step (steps: {})",
                        s.key,
                        keys.iter().cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
            }
        }
        self.waves()?;
        self.end_with_verification();
        Ok(self)
    }

    /// The last step verifies everything, after all the others.
    fn end_with_verification(&mut self) {
        let wanted = |s: &PlanStep| {
            s.key.to_lowercase().contains("verif") || s.title.to_lowercase().starts_with("verif")
        };
        let needed: BTreeSet<String> = self
            .steps
            .iter()
            .flat_map(|s| s.depends_on.iter().cloned())
            .collect();
        let found = self
            .steps
            .iter()
            .rposition(|s| wanted(s) && !needed.contains(&s.key));
        let mut last = match found {
            Some(i) => self.steps.remove(i),
            None => {
                let mut key = "verify".to_string();
                while self.steps.iter().any(|s| s.key == key) {
                    key.push('_');
                }
                PlanStep {
                    key,
                    title: "Verify".into(),
                    details: "Check that everything works together: build, run the tests and try the change.".into(),
                    ..PlanStep::default()
                }
            }
        };
        last.depends_on = self.steps.iter().map(|s| s.key.clone()).collect();
        self.steps.push(last);
    }

    /// Steps by when they can start: everything in one wave only needs earlier
    /// waves. Fails on a cycle.
    pub fn waves(&self) -> Result<Vec<Vec<usize>>, String> {
        let at: BTreeMap<&str, usize> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (s.key.as_str(), i))
            .collect();
        let mut done = vec![false; self.steps.len()];
        let mut out = Vec::new();
        while done.iter().any(|d| !d) {
            let wave: Vec<usize> = (0..self.steps.len())
                .filter(|&i| {
                    !done[i]
                        && self.steps[i]
                            .depends_on
                            .iter()
                            .all(|d| at.get(d.as_str()).is_some_and(|&j| done[j]))
                })
                .collect();
            if wave.is_empty() {
                let left: Vec<&str> = (0..self.steps.len())
                    .filter(|&i| !done[i])
                    .map(|i| self.steps[i].key.as_str())
                    .collect();
                return Err(format!(
                    "these steps wait for each other in a circle: {}",
                    left.join(", ")
                ));
            }
            for &i in &wave {
                done[i] = true;
            }
            out.push(wave);
        }
        Ok(out)
    }

    /// What a step waits for, as the user reads it: "after 1, 2 · needs: a key".
    pub fn step_note(&self, i: usize) -> String {
        let s = &self.steps[i];
        let mut out = Vec::new();
        let after: Vec<usize> = (0..self.steps.len())
            .filter(|&j| s.depends_on.contains(&self.steps[j].key))
            .map(|j| j + 1)
            .collect();
        if after.len() > 1 && after.len() == self.steps.len() - 1 {
            out.push("after all others".to_string());
        } else if !after.is_empty() {
            let l: Vec<String> = after.iter().map(usize::to_string).collect();
            out.push(format!("after {}", l.join(", ")));
        }
        out.extend(s.blockers.iter().map(|b| format!("needs: {b}")));
        out.join(" · ")
    }

    /// The order of work in one line: "1, 3 together → 2 → 4".
    pub fn order(&self) -> String {
        self.waves()
            .unwrap_or_default()
            .iter()
            .map(|w| {
                let l: Vec<String> = w.iter().map(|i| (i + 1).to_string()).collect();
                let together = if w.len() > 1 { " together" } else { "" };
                format!("{}{together}", l.join(", "))
            })
            .collect::<Vec<_>>()
            .join(" → ")
    }

    /// The plan as a task list.
    pub fn todos(&self) -> Vec<Todo> {
        self.steps
            .iter()
            .map(|s| {
                let mut t = Todo::new(s.title.clone(), TodoStatus::Pending);
                t.subtasks = s
                    .substeps
                    .iter()
                    .map(|x| Todo::new(x.title.clone(), TodoStatus::Pending))
                    .collect();
                t
            })
            .collect()
    }

    /// The same plan, apart from its id and revision.
    pub fn same_as(&self, other: &Self) -> bool {
        (&self.title, &self.plan, &self.steps) == (&other.title, &other.plan, &other.steps)
    }

    /// Take the place of `before`: same id, next revision (a new id without one).
    pub fn following(mut self, before: Option<&Self>) -> Self {
        (self.id, self.revision) = match before {
            Some(b) => (b.id.clone(), b.revision + 1),
            None => (uuid::Uuid::new_v4().to_string(), 1),
        };
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(steps: Value) -> Result<PlanDraft, String> {
        PlanDraft::from_input(&json!({"title": "Dark mode", "plan": "text", "steps": steps}))
    }

    #[test]
    fn steps_dependencies_and_verification() {
        let d = plan(json!([
            {"key": "tokens", "title": "Theme tokens", "files": ["./src/tokens.rs", "src\\tokens.rs"],
             "substeps": [{"title": "dark values"}, "contrast test"]},
            {"key": "toggle", "title": "Toggle", "depends_on": ["tokens"]},
            {"key": "logo", "title": "Logo", "blockers": ["the dark logo file"]},
        ]))
        .unwrap();
        assert_eq!(d.steps.len(), 4);
        assert_eq!(d.steps[0].files, ["src/tokens.rs"]);
        assert_eq!(d.steps[0].substeps[1].title, "contrast test");
        assert_eq!(d.steps[3].title, "Verify");
        assert_eq!(d.steps[3].depends_on, ["tokens", "toggle", "logo"]);
        assert_eq!(d.waves().unwrap(), vec![vec![0, 2], vec![1], vec![3]]);
        assert_eq!(d.todos()[0].subtasks.len(), 2);
        assert_eq!(d.order(), "1, 3 together → 2 → 4");
        assert_eq!(d.step_note(1), "after 1");
        assert_eq!(d.step_note(2), "needs: the dark logo file");
        assert_eq!(d.step_note(3), "after all others");
        let back: PlanDraft = serde_json::from_value(serde_json::to_value(&d).unwrap()).unwrap();
        assert_eq!(back, d);
    }

    #[test]
    fn its_own_verification_step_goes_last_and_waits_for_all() {
        let d = plan(json!([
            {"key": "v", "title": "Verify it", "substeps": ["cargo test"]},
            {"key": "a", "title": "A"}, {"key": "b", "title": "B"}
        ]))
        .unwrap();
        assert_eq!(d.steps.len(), 3);
        assert_eq!(d.steps[2].key, "v");
        assert_eq!(d.steps[2].depends_on, ["a", "b"]);
        // One that others wait for isn't the final check.
        let d = plan(json!([
            {"key": "verify", "title": "Verify the idea"},
            {"key": "a", "title": "A", "depends_on": ["verify"]}
        ]))
        .unwrap();
        assert_eq!(d.steps.len(), 3);
        assert_eq!(d.steps[2].key, "verify_");
        assert!(d.waves().is_ok());
    }

    #[test]
    fn bad_plans_say_why() {
        for (steps, want) in [
            (json!([]), "at least one step"),
            (json!("x"), "must be a list"),
            (json!([{"title": ""}]), "needs a title"),
            (
                json!([{"key": "a", "title": "A"}, {"key": "a", "title": "B"}]),
                "two steps",
            ),
            (
                json!([{"key": "a", "title": "A", "depends_on": ["a"]}]),
                "itself",
            ),
            (
                json!([{"key": "a", "title": "A", "depends_on": ["z"]}]),
                "isn't a step",
            ),
            (
                json!([{"key": "a", "title": "A", "depends_on": ["b"]}, {"key": "b", "title": "B", "depends_on": ["a"]}]),
                "circle",
            ),
            (
                json!([{"title": "A", "files": ["../x"]}]),
                "leaves the project",
            ),
            (
                json!([{"title": "A", "files": ["a/../../x"]}]),
                "leaves the project",
            ),
            (
                json!([{"title": "A", "files": ["/etc/passwd"]}]),
                "relative",
            ),
            (json!([{"title": "A", "files": ["C:\\x"]}]), "relative"),
            (json!([{"title": "A", "files": ["~/x"]}]), "relative"),
            (json!([{"title": "A", "files": ["."]}]), "isn't a file"),
            (
                json!([{"title": "A", "substeps": [{}]}]),
                "sub-step without",
            ),
        ] {
            let e = plan(steps.clone()).unwrap_err();
            assert!(e.contains(want), "{steps}: {e}");
        }
        let many: Vec<Value> = (0..31).map(|i| json!({"title": format!("s{i}")})).collect();
        assert!(plan(json!(many)).unwrap_err().contains("at most 30"));
        assert!(
            PlanDraft::from_input(&json!({"steps": [{"title": "A"}]}))
                .unwrap_err()
                .contains("title")
        );
    }

    #[test]
    fn a_checklist_runs_one_step_after_another() {
        let todos = crate::services::checklist_from_markdown("- [ ] One\n  - [ ] a\n- [ ] Two\n");
        let d = PlanDraft::from_checklist("Do it\nplease", "the text", &todos).unwrap();
        assert!(d.from_checklist);
        assert_eq!(d.title, "Do it");
        assert_eq!(d.waves().unwrap(), vec![vec![0], vec![1], vec![2]]);
        assert!(d.steps.iter().all(|s| s.files.is_empty()));
    }

    #[test]
    fn revisions() {
        let d = plan(json!([{"title": "A"}])).unwrap();
        let one = d.clone().following(None);
        let two = d.clone().following(Some(&one));
        assert_eq!((one.revision, two.revision), (1, 2));
        assert_eq!(one.id, two.id);
        assert!(one.same_as(&two) && !one.id.is_empty());
    }
}
