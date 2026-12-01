use super::*;
use crate::core::{DynamicModel, LanguageModelRequest, Message};
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEXT: &str = r#"data: {"choices":[{"index":0,"delta":{"content":"Hello"}}]}

"#;
const FINISH: &str = r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

"#;
const EARLY_USAGE: &str = r#"data: {"usage":{"prompt_tokens":10,"completion_tokens":1,"total_tokens":11}}

"#;
const FINISH_WITH_USAGE: &str = r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}

"#;
const FINAL_USAGE: &str = r#"data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":8,"cache_write_tokens":2},"completion_tokens_details":{"reasoning_tokens":2}}}

"#;
const DONE: &str = "data: [DONE]\n\n";

async fn serve_stream(
    server: &MockServer,
    body: String,
    request_usage: bool,
) -> OpenAIChatCompletions<DynamicModel> {
    let mut mock = Mock::given(method("POST")).and(path("/chat/completions"));
    if request_usage {
        mock = mock.and(body_partial_json(json!({
            "stream_options": {"include_usage": true}
        })));
    }
    mock.respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .expect(1)
        .mount(server)
        .await;

    let mut model = OpenAIChatCompletions::<DynamicModel>::model_name("test-model");
    model.settings.base_url = server.uri();
    model.settings.api_key = "test-key".to_string();
    model
}

#[tokio::test]
async fn stream_usage_tail_reaches_request_response() {
    let server = MockServer::start().await;
    let model = serve_stream(
        &server,
        [TEXT, EARLY_USAGE, FINISH_WITH_USAGE, FINAL_USAGE, DONE].concat(),
        true,
    )
    .await;
    let mut response = LanguageModelRequest::builder()
        .model(model)
        .messages(vec![Message::User("Hello".into())])
        .body(json!({"stream_options": {"include_usage": true}}))
        .build()
        .stream_text()
        .await
        .unwrap();

    let mut text = String::new();
    while let Some(chunk) = response.stream.next().await {
        match chunk {
            LanguageModelStreamChunkType::TextDelta(delta) => text.push_str(&delta),
            LanguageModelStreamChunkType::Failed(error) => panic!("{error}"),
            _ => {}
        }
    }
    assert_eq!(text, "Hello");
    assert_eq!(
        response.usage().await,
        Usage {
            input_tokens: Some(10),
            output_tokens: Some(5),
            cached_tokens: Some(8),
            reasoning_tokens: Some(2),
        }
    );
}

#[tokio::test]
async fn parallel_tool_calls_share_one_stream_usage_snapshot() {
    let server = MockServer::start().await;
    let tools = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [
                    {"index": 0, "id": "first", "function": {"name": "tool", "arguments": "{}"}},
                    {"index": 1, "id": "second", "function": {"name": "tool", "arguments": "{}"}}
                ]
            },
            "finish_reason": "tool_calls"
        }]
    });
    let body = format!("data: {tools}\n\n{FINAL_USAGE}{DONE}");
    let mut model = serve_stream(&server, body, false).await;
    let observed = std::sync::Arc::new(std::sync::Mutex::new(None));
    let observation = observed.clone();
    let mut options = LanguageModelOptions::default();
    options.observe_chat_usage(move |usage| {
        *observation.lock().unwrap() = usage
            .pointer("/prompt_tokens_details/cache_write_tokens")
            .and_then(serde_json::Value::as_u64);
    });
    let mut stream = model.stream_text(options).await.unwrap();
    let mut calls = Vec::new();
    let mut reported_usage = Vec::new();
    while calls.len() < 2 {
        for chunk in stream.next().await.unwrap().unwrap() {
            if let LanguageModelStreamChunk::Done(message) = chunk {
                let LanguageModelResponseContentType::ToolCall(call) = message.content else {
                    panic!("expected a tool call completion");
                };
                calls.push(call.tool.id);
                reported_usage.extend(message.usage);
            }
        }
    }
    calls.sort();
    assert_eq!(calls, ["first", "second"]);
    assert_eq!(reported_usage.len(), 1);
    assert_eq!(reported_usage[0].output_tokens, Some(5));
    assert_eq!(*observed.lock().unwrap(), Some(2));
}

#[tokio::test]
async fn clean_eof_requires_a_finish_reason() {
    for (body, finished) in [([TEXT, FINISH].concat(), true), (TEXT.to_string(), false)] {
        let server = MockServer::start().await;
        let mut model = serve_stream(&server, body, false).await;
        let mut stream = model
            .stream_text(LanguageModelOptions::default())
            .await
            .unwrap();
        loop {
            match stream.next().await.unwrap() {
                Ok(chunks) => {
                    if let Some(message) = chunks.into_iter().find_map(|chunk| match chunk {
                        LanguageModelStreamChunk::Done(message) => Some(message),
                        _ => None,
                    }) {
                        assert!(finished);
                        assert_eq!(message.usage, None);
                        break;
                    }
                }
                Err(Error::ApiError { details, .. }) => {
                    assert!(!finished);
                    assert_eq!(details, "Stream ended");
                    break;
                }
                Err(error) => panic!("unexpected stream error: {error}"),
            }
        }
    }
}
