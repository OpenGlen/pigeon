//! `todo_write`: the agent's visible task list.

use async_trait::async_trait;
use pigeon_core::session::Record;
use pigeon_core::{
    AgentEvent, Todo, TodoStatus, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec, todo_progress,
};
use serde_json::{Value, json};

pub struct TodoWrite;

const MAX_ITEMS: usize = 30;

/// Parse and check a task list; at most one item may be in progress.
pub fn parse(input: &Value) -> Result<Vec<Todo>, String> {
    let items = input
        .get("items")
        .and_then(Value::as_array)
        .ok_or("`items` must be a list")?;
    if items.len() > MAX_ITEMS {
        return Err(format!("at most {MAX_ITEMS} items"));
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let todo: Todo = serde_json::from_value(it.clone())
            .map_err(|e| format!("item {}: {e} (each item needs `content` and `status`: pending, in_progress or done)", i + 1))?;
        if todo.content.trim().is_empty() {
            return Err(format!("item {} has no content", i + 1));
        }
        if todo
            .subtasks
            .iter()
            .any(|s| s.content.trim().is_empty() || !s.subtasks.is_empty())
        {
            return Err(format!(
                "item {}: sub-items need content and can't have their own sub-items",
                i + 1
            ));
        }
        out.push(todo);
    }
    if out
        .iter()
        .filter(|t| t.status == TodoStatus::InProgress)
        .count()
        > 1
    {
        return Err("only one item can be in_progress at a time".into());
    }
    Ok(out)
}

pub fn render(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "The task list is empty.".into();
    }
    pigeon_core::todo_rows(todos)
        .into_iter()
        .map(|(depth, t)| {
            let mark = match t.status {
                TodoStatus::Done => "[x]",
                TodoStatus::InProgress => "[>]",
                TodoStatus::Pending => "[ ]",
            };
            format!("{}{mark} {}", "  ".repeat(depth), t.content)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[async_trait]
impl Tool for TodoWrite {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "todo_write".into(),
            description: "Keep a task list the user can see. Use it for work with three or more steps: \
                write the plan first, mark one item in_progress before starting it and done as soon as it is \
                finished. Give an item `subtasks` (its concrete steps: files, functions, tests) when it has more than one. \
                Each call replaces the whole list."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string", "description": "What to do, as a short imperative"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "done"]},
                                "subtasks": {
                                    "type": "array",
                                    "description": "Sub-checklist: the concrete steps of this item",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "content": {"type": "string"},
                                            "status": {"type": "string", "enum": ["pending", "in_progress", "done"]}
                                        },
                                        "required": ["content", "status"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["content", "status"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["items"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        match parse(input) {
            Ok(t) => {
                let (done, total, cur) = todo_progress(&t);
                match cur {
                    Some(c) => format!("{done}/{total} · {c}"),
                    None => format!("{done}/{total}"),
                }
            }
            Err(_) => "task list".into(),
        }
    }
    async fn preview(
        &self,
        input: &Value,
        _ctx: &ToolCtx,
    ) -> Result<Option<pigeon_core::Preview>, String> {
        parse(input).map(|_| None)
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let todos = match parse(&input) {
            Ok(t) => t,
            Err(e) => return ToolOutput::error(e),
        };
        if let Some(s) = &ctx.services {
            s.emit(AgentEvent::Todos(todos.clone()));
            s.record(Record::Todos {
                todos: todos.clone(),
            });
        }
        let (done, total, _) = todo_progress(&todos);
        ToolOutput::ok(format!("Task list updated:\n{}", render(&todos)))
            .with_summary(format!("{done}/{total} done"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_items() {
        assert!(parse(&json!({"items": []})).unwrap().is_empty());
        let t = parse(&json!({"items": [{"content": "a", "status": "done"}, {"content": "b", "status": "in_progress"}]})).unwrap();
        assert_eq!(todo_progress(&t), (1, 2, Some("b".into())));
        assert!(parse(&json!({"items": [{"content": "a", "status": "in_progress"}, {"content": "b", "status": "in_progress"}]})).is_err());
        assert!(parse(&json!({"items": [{"content": " ", "status": "pending"}]})).is_err());
        assert!(parse(&json!({"items": [{"content": "a", "status": "later"}]})).is_err());
        assert!(parse(&json!({})).is_err());
        assert_eq!(render(&t), "[x] a\n[>] b");
        let t = parse(&json!({"items": [{"content": "a", "status": "pending", "subtasks": [{"content": "a1", "status": "done"}]}]})).unwrap();
        assert_eq!(render(&t), "[ ] a\n  [x] a1");
        assert!(parse(&json!({"items": [{"content": "a", "status": "pending", "subtasks": [{"content": "", "status": "done"}]}]})).is_err());
    }
}
