//! Images in requests for each provider family.

use pigeon_core::{Block, ImageRef, Message, Role};
use serde_json::json;

fn setup() -> (tempfile::TempDir, ImageRef) {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("a.png");
    std::fs::write(&p, b"PNGDATA").unwrap();
    (
        t,
        ImageRef {
            media_type: "image/png".into(),
            path: p,
            width: 2,
            height: 2,
        },
    )
}

fn history(i: &ImageRef) -> Vec<Message> {
    vec![
        Message {
            role: Role::User,
            content: vec![
                Block::Text {
                    text: "look".into(),
                },
                Block::Image(i.clone()),
            ],
        },
        Message::assistant(vec![Block::ToolCall {
            id: "c1".into(),
            name: "shot".into(),
            input: json!({}),
            extra: None,
        }]),
        Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                id: "c1".into(),
                output: "took it".into(),
                is_error: false,
                images: vec![i.clone()],
            }],
        },
    ]
}

const B64: &str = "UE5HREFUQQ==";

#[test]
fn anthropic() {
    let (_t, i) = setup();
    let m = pigeon_providers::anthropic::to_messages(&history(&i));
    assert_eq!(
        m[0]["content"][1],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": B64}})
    );
    let tr = &m[2]["content"][0];
    assert_eq!(tr["type"], "tool_result");
    assert_eq!(tr["content"][0], json!({"type": "text", "text": "took it"}));
    assert_eq!(tr["content"][1]["source"]["data"], B64);
}

#[test]
fn openai_compatible() {
    let (_t, i) = setup();
    let m = pigeon_providers::openai_compat::to_messages(&history(&i));
    assert_eq!(m[0]["content"][0], json!({"type": "text", "text": "look"}));
    assert_eq!(
        m[0]["content"][1]["image_url"]["url"],
        format!("data:image/png;base64,{B64}")
    );
    // tool message first (text only), then the images in a user message.
    assert_eq!(
        m[2],
        json!({"role": "tool", "tool_call_id": "c1", "content": "took it"})
    );
    assert_eq!(m[3]["role"], "user");
    assert_eq!(m[3]["content"][0]["text"], "Images from tool call c1:");
    assert_eq!(m[3]["content"][1]["type"], "image_url");
    // Text-only messages keep the plain string form.
    let plain = pigeon_providers::openai_compat::to_messages(&[Message::user_text("hi")]);
    assert_eq!(plain[0]["content"], "hi");
}

#[test]
fn gemini() {
    let (_t, i) = setup();
    let c = pigeon_providers::gemini::to_contents(&history(&i));
    assert_eq!(
        c[0]["parts"][1],
        json!({"inlineData": {"mimeType": "image/png", "data": B64}})
    );
    assert!(c[2]["parts"][0].get("functionResponse").is_some());
    assert_eq!(c[2]["parts"][1]["inlineData"]["data"], B64);
}

#[test]
fn missing_file_becomes_a_note() {
    let i = ImageRef {
        media_type: "image/png".into(),
        path: "/nonexistent/x.png".into(),
        width: 1,
        height: 1,
    };
    let m = pigeon_providers::anthropic::to_messages(&[Message {
        role: Role::User,
        content: vec![Block::Image(i)],
    }]);
    assert_eq!(
        m[0]["content"][0]["text"],
        "[image missing: /nonexistent/x.png]"
    );
}
