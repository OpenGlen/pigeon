//! `ask_user`: a multiple-choice question to the user.

use async_trait::async_trait;
use pigeon_core::{
    Question, QuestionOption, QuestionReply, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec,
};
use serde_json::{Value, json};

pub struct AskUser;

pub const NO_USER: &str = "No user is available to answer (non-interactive run). Choose the most reasonable option yourself and state the assumption in your answer.";

/// Parse the tool input into a question (2–4 options with distinct labels).
pub fn parse(id: &str, input: &Value) -> Result<Question, String> {
    let question = input
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if question.is_empty() {
        return Err("`question` is required".into());
    }
    let opts = input
        .get("options")
        .and_then(Value::as_array)
        .ok_or("`options` must be a list of 2 to 4 choices")?;
    if !(2..=4).contains(&opts.len()) {
        return Err("give 2 to 4 options (the user can always type their own answer)".into());
    }
    let mut options: Vec<QuestionOption> = Vec::new();
    for o in opts {
        let opt: QuestionOption = match o {
            Value::String(s) => QuestionOption {
                label: s.clone(),
                description: String::new(),
            },
            other => {
                serde_json::from_value(other.clone()).map_err(|e| format!("bad option: {e}"))?
            }
        };
        if opt.label.trim().is_empty() {
            return Err("every option needs a label".into());
        }
        if options.iter().any(|x| x.label == opt.label) {
            return Err(format!("duplicate option {}", opt.label));
        }
        options.push(opt);
    }
    Ok(Question {
        id: id.to_string(),
        question,
        options,
        multi_select: input
            .get("multi_select")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

pub fn result_text(reply: &QuestionReply) -> String {
    match reply {
        QuestionReply::Chosen { labels } if labels.len() == 1 => format!("The user chose: {}", labels[0]),
        QuestionReply::Chosen { labels } => format!("The user chose: {}", labels.join("; ")),
        QuestionReply::Other { text } => format!("The user answered in their own words: {text}"),
        QuestionReply::Dismissed => {
            "The user dismissed the question without answering. Continue with your best judgement and state the assumption, or ask differently if you cannot continue.".into()
        }
    }
}

#[async_trait]
impl Tool for AskUser {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_user".into(),
            description: "Ask the user a question with 2 to 4 options when a requirement is unclear or a choice is \
                theirs to make. The user can also type their own answer. Don't use it for things you can find out \
                yourself, or to ask for permission to run a tool (that is asked automatically)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "The question, ending with a question mark"},
                    "options": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": {"type": "string", "description": "Short choice text (1-5 words)"},
                                "description": {"type": "string", "description": "What this choice means"}
                            },
                            "required": ["label"],
                            "additionalProperties": false
                        }
                    },
                    "multi_select": {"type": "boolean", "description": "Allow choosing several options"}
                },
                "required": ["question", "options"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
    async fn preview(
        &self,
        input: &Value,
        _ctx: &ToolCtx,
    ) -> Result<Option<pigeon_core::Preview>, String> {
        parse("", input).map(|_| None)
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(services) = &ctx.services else {
            return ToolOutput::ok(NO_USER).with_summary("no user");
        };
        let q = match parse(&services.call_id, &input) {
            Ok(q) => q,
            Err(e) => return ToolOutput::error(e),
        };
        match services.ask(q, &ctx.cancel).await {
            None if ctx.cancel.is_cancelled() => ToolOutput::error("Cancelled by the user."),
            None => ToolOutput::ok(NO_USER).with_summary("no user"),
            Some(reply) => {
                let summary = reply.display();
                ToolOutput::ok(result_text(&reply)).with_summary(summary)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_questions() {
        let q = parse("c1", &json!({"question": "Which db?", "options": [{"label": "SQLite", "description": "simple"}, "Postgres"]})).unwrap();
        assert_eq!(q.options.len(), 2);
        assert_eq!(q.options[1].label, "Postgres");
        assert!(!q.multi_select);
        assert!(parse("c", &json!({"question": "x", "options": ["a"]})).is_err());
        assert!(parse("c", &json!({"question": "x", "options": ["a", "a"]})).is_err());
        assert!(parse("c", &json!({"question": "", "options": ["a", "b"]})).is_err());
        assert_eq!(
            result_text(&QuestionReply::Chosen {
                labels: vec!["SQLite".into()]
            }),
            "The user chose: SQLite"
        );
    }
}
