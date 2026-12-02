use super::client::types::{InputItem, MessageItem, OpenAILanguageModelOptions, OutputContent};
use crate::Error;
use crate::core::language_model::{LanguageModelOptions, LanguageModelResponseContentType};
use crate::core::tools::{ToolCallInfo, ToolResultInfo};
use crate::core::{AssistantMessage, Message};
use serde_json::json;

#[test]
fn responses_tool_replay_serializes_complete_inline_history() {
    let mut call = ToolCallInfo::new("lookup");
    call.id("call_lookup");
    call.input(json!({"key":"value"}));
    let mut result = ToolResultInfo::new("lookup");
    result.id("call_lookup");
    result.output(json!("line one\nline two"));
    let options = LanguageModelOptions {
        messages: vec![
            Message::Assistant("Prior text".to_owned().into()).into(),
            Message::Assistant(AssistantMessage::new(
                LanguageModelResponseContentType::Reasoning {
                    content: "Display only".into(),
                    extensions: Default::default(),
                },
                None,
            ))
            .into(),
            Message::Assistant(AssistantMessage::new(
                LanguageModelResponseContentType::ToolCall(call),
                None,
            ))
            .into(),
            Message::Tool(result).into(),
        ],
        ..Default::default()
    };
    let request: OpenAILanguageModelOptions = options.try_into().unwrap();
    let wire = serde_json::to_value(request).unwrap();
    assert_eq!(
        wire["input"],
        json!([
            {"type":"message","role":"assistant","status":"completed",
             "content":[{"type":"output_text","text":"Prior text"}]},
            {"type":"function_call","call_id":"call_lookup","name":"lookup",
             "arguments":"{\"key\":\"value\"}"},
            {"type":"function_call_output","call_id":"call_lookup","output":"line one\nline two"}
        ])
    );
}

#[test]
fn responses_tool_output_encodes_structured_values_once_and_keeps_errors_as_text() {
    for (output, expected) in [
        (Ok(json!({"ok":true})), r#"{"ok":true}"#),
        (
            Err(Error::ToolCallError("missing".into())),
            "Tool error: missing",
        ),
    ] {
        let mut result = ToolResultInfo::new("lookup");
        result.id("call_lookup");
        result.output = output;
        let item: Option<InputItem> = Message::Tool(result).try_into().unwrap();
        assert_eq!(serde_json::to_value(item).unwrap()["output"], expected);
    }
}

#[test]
fn responses_decodes_output_text_without_optional_metadata() {
    let item: MessageItem = serde_json::from_value(json!({
        "type":"message","role":"assistant","id":"msg_fixture","status":"completed",
        "content":[{"type":"output_text","text":"complete"}]
    }))
    .unwrap();
    let MessageItem::OutputMessage { content, .. } = item else {
        panic!("expected an output message");
    };
    assert_eq!(
        content,
        vec![OutputContent::OutputText {
            text: "complete".into(),
            annotations: vec![],
            logprobs: vec![],
        }]
    );
}
