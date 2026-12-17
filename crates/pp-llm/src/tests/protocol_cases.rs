use super::*;

#[test]
fn chat_decode_refusals_invalid_batches_and_usage_details() {
    let call = json!({"id":"x","type":"function","function":{"name":"write","arguments":"{}"}});
    for finish in ["length", "content_filter", "unknown"] {
        assert!(decode(json!({"role":"assistant","tool_calls":[call]}), finish).is_err());
    }
    assert!(
        decode(
            json!({"role":"assistant","tool_calls":[call,call]}),
            "tool_calls"
        )
        .is_err()
    );
    assert!(decode(json!({"role":"user","content":"wrong"}), "stop").is_err());
    assert!(decode(json!({"role":"assistant","content":null}), "stop").is_err());
    assert!(
        decode(
            json!({"role":"assistant","tool_calls":[call, {
                "id":"custom", "type":"custom", "custom_tool":{"name":"write","input":"{}"}
            }]}),
            "tool_calls"
        )
        .is_err()
    );

    for message in [
        json!({"role":"assistant","refusal":"Cannot help"}),
        json!({"role":"assistant","content":null,"tool_calls":null,"refusal":"Cannot help"}),
    ] {
        let turn = decode(message, "stop").unwrap();
        assert_eq!(
            turn.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "Cannot help".into()
            ))
        );
        assert!(turn.message.tool_calls.is_none());
        assert!(turn.refusal);
        assert_eq!(turn.usage, None);
    }

    let refusal_only = decode(json!({"role":"assistant","refusal":"no"}), "stop").unwrap();
    assert!(refusal_only.refusal);
    let mixed = decode(
        json!({"role":"assistant","content":"answer","refusal":"no"}),
        "stop",
    )
    .unwrap();
    assert!(!mixed.refusal);
    let blank_content = decode(
        json!({"role":"assistant","content":"  ","refusal":"no"}),
        "stop",
    )
    .unwrap();
    assert!(blank_content.refusal);
    let text_only = decode(json!({"role":"assistant","content":"answer"}), "stop").unwrap();
    assert!(!text_only.refusal);

    for (details, expected) in [
        (None, None),
        (Some(json!({"cached_tokens":0})), Some(0)),
        (Some(json!({"cached_tokens":40})), Some(40)),
    ] {
        let mut response = json!({
            "id":"fixture", "object":"chat.completion", "created":1, "model":"fixture",
            "choices":[{"index":0,"message":{"role":"assistant","content":"answer"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":12000,"completion_tokens":300,"total_tokens":12300}
        });
        if let Some(details) = details {
            response["usage"]["prompt_tokens_details"] = details;
        }
        let turn = into_completion_turn(serde_json::from_value(response).unwrap()).unwrap();
        assert_eq!(
            turn.usage,
            Some(TokenUsage {
                input_tokens: 12000,
                output_tokens: 300,
                cache_write_tokens: None,
                cached_tokens: expected,
                reasoning_tokens: None,
            })
        );
    }

    let response = json!({
        "id": "chatcmpl-reasoning",
        "object": "chat.completion",
        "created": 1,
        "model": "fixture-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 500,
            "completion_tokens": 200,
            "total_tokens": 700,
            "prompt_tokens_details": {"cached_tokens": 300},
            "completion_tokens_details": {"reasoning_tokens": 120}
        }
    });
    let turn = into_completion_turn(serde_json::from_value(response).unwrap()).unwrap();
    assert_eq!(
        turn.usage,
        Some(TokenUsage {
            input_tokens: 500,
            output_tokens: 200,
            cached_tokens: Some(300),
            cache_write_tokens: None,
            reasoning_tokens: Some(120),
        })
    );
}

#[test]
fn streaming_usage_extraction_across_chat_and_responses() {
    let server = TestServer::start().unwrap();
    let mut client = test_client(&format!("http://{}", server.addr()));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = request.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(json!({"role":"assistant","content":"answer"}), None).to_string(),
                )
                .unwrap();
            writer
                .frame(&chat_chunk(json!({}), Some("stop")).to_string())
                .unwrap();
            writer
                .frame(
                    r#"{"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":2,"model":"fixture-model","choices":[],"usage":{"prompt_tokens":12000,"completion_tokens":300,"total_tokens":12300}}"#,
                )
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = request.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(json!({"role":"assistant","content":"again"}), Some("stop"))
                        .to_string(),
                )
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();
        });
        let token = CancellationToken::new();
        let mut finished = None;
        let turn = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |event| {
                    if let AgentEvent::ModelRequestFinished { usage, success, .. } = event {
                        finished = Some((usage, success));
                    }
                },
            )
            .unwrap();
        assert_eq!(
            turn.usage,
            Some(TokenUsage {
                input_tokens: 12000,
                output_tokens: 300,
                cache_write_tokens: None,
                cached_tokens: None,
                reasoning_tokens: None,
            })
        );
        assert_eq!(finished, Some((turn.usage, true)));
        assert_eq!(
            turn.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "answer".into()
            ))
        );
        assert!(!turn.refusal);
        let token = CancellationToken::new();
        let mut finished = None;
        let turn = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |event| {
                    if let AgentEvent::ModelRequestFinished { usage, success, .. } = event {
                        finished = Some((usage, success));
                    }
                },
            )
            .unwrap();
        assert_eq!(turn.usage, None);
        assert_eq!(finished, Some((None, true)));
        assert_eq!(
            turn.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "again".into()
            ))
        );
    });

    let server = TestServer::start().unwrap();
    let mut client = test_client(&format!("http://{}", server.addr()));
    let completed = |usage: Option<Value>| {
        let mut response = json!({
            "id":"fixture", "object":"response", "created_at":0, "model":"fixture",
            "status":"completed",
            "output":[{"type":"message","id":"m","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"answer","annotations":[]}]}]
        });
        if let Some(usage) = usage {
            response["usage"] = usage;
        }
        json!({"type":"response.completed","sequence_number":5,"response":response}).to_string()
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = request.start_sse().unwrap();
            writer
                .frame(&completed(Some(json!({
                    "input_tokens":12000, "output_tokens":300, "total_tokens":12300,
                    "input_tokens_details":{"cached_tokens":40},
                    "output_tokens_details":{"reasoning_tokens":50}
                }))))
                .unwrap();
            writer.finish();
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = request.start_sse().unwrap();
            writer.frame(&completed(None)).unwrap();
            writer.finish();
        });
        let token = CancellationToken::new();
        let mut finished = None;
        let turn = client
            .respond(
                &CreateResponse::default(),
                &token,
                &mut || Ok(()),
                &mut |event| {
                    if let AgentEvent::ModelRequestFinished { usage, success, .. } = event {
                        finished = Some((usage, success));
                    }
                },
            )
            .unwrap();
        assert_eq!(turn.text, "answer");
        assert!(!turn.has_calls);
        assert!(!turn.refusal);
        assert_eq!(
            turn.usage,
            Some(TokenUsage {
                input_tokens: 12000,
                output_tokens: 300,
                cache_write_tokens: None,
                cached_tokens: Some(40),
                reasoning_tokens: Some(50),
            })
        );
        assert_eq!(finished, Some((turn.usage, true)));
        let token = CancellationToken::new();
        let mut finished = None;
        let turn = client
            .respond(
                &CreateResponse::default(),
                &token,
                &mut || Ok(()),
                &mut |event| {
                    if let AgentEvent::ModelRequestFinished { usage, success, .. } = event {
                        finished = Some((usage, success));
                    }
                },
            )
            .unwrap();
        assert_eq!(turn.usage, None);
        assert_eq!(finished, Some((None, true)));
    });
}

#[test]
fn retry_precheck_failure_closes_pending_request_lifecycle() {
    use pp_config::task_status::View;

    for use_responses in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let stats_db = dir.path().join("stats.db");
        let server = TestServer::start().unwrap();

        let settings_path = dir.path().join("settings.yml");
        let models_path = dir.path().join("models.yml");
        std::fs::write(
            &models_path,
            format!(
                "providers:\n  fixture:\n    api_key: k\n    base_url: http://{}\n    models:\n      primary:\n        model: gpt-5\n        cost:\n          input: 1.0\n          cacheRead: 0.0\n          output: 1.0\n",
                server.addr()
            ),
        )
        .unwrap();
        let catalog =
            pp_config::config::ModelCatalog::from_files(&settings_path, &models_path).unwrap();
        let view = View::default();
        let ledger = view.accounting(&catalog);

        let mut client = test_client(&format!("http://{}", server.addr()));
        client.model_reference = "fixture/primary".into();
        client.task_accounting = Some(ledger);
        client.stats_context = Some(pp_stats::RequestContext {
            cwd: dir.path().to_path_buf(),
            model_reference: "fixture/primary".into(),
            purpose: "chat",
            session_file: None,
            unlinked_requests: None,
            first_request: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            skills: Vec::new(),
            database: pp_stats::Database::new(stats_db.clone()),
        });

        let token = CancellationToken::new();
        let mut started = 0usize;
        let mut finished = Vec::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let req = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                req.respond(
                    Response::builder()
                        .status(429)
                        .header("Retry-After", "0")
                        .body(Body::from("rate limit"))
                        .unwrap(),
                )
                .unwrap();
            });
            let mut on_event = |event| match event {
                AgentEvent::ModelRequestStarted => started += 1,
                AgentEvent::ModelRequestFinished { success, .. } => finished.push(success),
                _ => {}
            };
            let mut precheck = |attempt: u32| {
                if attempt >= 2 {
                    bail!("simulated auth refresh failure");
                }
                Ok(())
            };
            let res: Result<()> = if use_responses {
                client
                    .respond_request_with(
                        &CreateResponse::default(),
                        &token,
                        &mut || Ok(()),
                        &mut on_event,
                        false,
                        None,
                        &mut precheck,
                        None,
                    )
                    .map(|_| ())
            } else {
                client
                    .complete_request_with(
                        &CreateChatCompletionRequest::default(),
                        &token,
                        &mut || Ok(()),
                        &mut on_event,
                        false,
                        None,
                        &mut precheck,
                        None,
                    )
                    .map(|_| ())
            };
            assert!(res.is_err());
        });
        assert_eq!(started, 1);
        assert_eq!(finished, vec![false]);
        assert!(client.stats_key.is_some());
        assert_eq!(view.snapshot().unwrap().live, 0.0);
        assert_eq!(usage_of(&client, "fixture/primary"), 1);
    }
}

#[test]
fn chat_completion_reasoning_tokens_extracted_from_details() {
    let response = json!({
        "id": "chatcmpl-reasoning",
        "object": "chat.completion",
        "created": 1,
        "model": "fixture-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 500,
            "completion_tokens": 200,
            "total_tokens": 700,
            "prompt_tokens_details": {"cached_tokens": 300},
            "completion_tokens_details": {"reasoning_tokens": 120}
        }
    });
    let turn = into_completion_turn(serde_json::from_value(response).unwrap()).unwrap();
    assert_eq!(
        turn.usage,
        Some(TokenUsage {
            input_tokens: 500,
            output_tokens: 200,
            cached_tokens: Some(300),
            cache_write_tokens: None,
            reasoning_tokens: Some(120),
        })
    );
}

#[test]
fn streaming_chat_recovers_dsml_tool_calls_from_reasoning_and_rejects_empty_reasoning() {
    use async_openai::types::chat::ChatCompletionMessageToolCalls;

    let server = TestServer::start().unwrap();
    let mut client = test_client(&format!("http://{}", server.addr()));
    client.rate_limit_retry_budget = Duration::ZERO;

    let dsml_reasoning = "Need to update CSS.\n\n\
<｜DSML｜ calls>\n\
<｜DSML｜ invoke name=\"edit\">\n\
<｜DSML｜ parameter name=\"edits\" string=\"false\">[{\"oldText\": \"a\", \"newText\": \"b\"}]</｜DSML｜ parameter>\n\
<｜DSML｜ parameter name=\"path\" string=\"true\">src/styles.css</｜DSML｜ parameter>\n\
</｜DSML｜ invoke>\n\
</｜DSML｜ calls>";

    std::thread::scope(|scope| {
        scope.spawn(|| {
            // 1) delta.reasoning with valid trailing DSML block (opencode-go DeepSeek shape)
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(
                        json!({"role":"assistant","reasoning": dsml_reasoning}),
                        None,
                    )
                    .to_string(),
                )
                .unwrap();
            writer
                .frame(&chat_chunk(json!({}), Some("stop")).to_string())
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();

            // 2) delta.reasoning_content with valid trailing DSML block -> cleans reasoning_content
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(
                        json!({"role":"assistant","reasoning_content": dsml_reasoning}),
                        None,
                    )
                    .to_string(),
                )
                .unwrap();
            writer
                .frame(&chat_chunk(json!({}), Some("stop")).to_string())
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();

            // 3) reasoning with no DSML and no content -> still fails validation
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(
                        json!({"role":"assistant","reasoning":"Still thinking..."}),
                        None,
                    )
                    .to_string(),
                )
                .unwrap();
            writer
                .frame(&chat_chunk(json!({}), Some("stop")).to_string())
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();

            // 4) normal content present -> DSML inside reasoning is never parsed
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(
                    &chat_chunk(
                        json!({"role":"assistant","reasoning": dsml_reasoning, "content": "Done."}),
                        Some("stop"),
                    )
                    .to_string(),
                )
                .unwrap();
            writer.frame("[DONE]").unwrap();
            writer.finish();
        });

        let token = CancellationToken::new();
        let turn = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .unwrap();
        assert!(turn.message.content.is_none());
        let calls = turn.message.tool_calls.as_deref().unwrap();
        assert_eq!(calls.len(), 1);
        let ChatCompletionMessageToolCalls::Function(call) = &calls[0] else {
            panic!("expected function tool call");
        };
        assert_eq!(call.function.name, "edit");
        assert_eq!(
            serde_json::from_str::<Value>(&call.function.arguments).unwrap(),
            json!({"edits": [{"oldText": "a", "newText": "b"}], "path": "src/styles.css"})
        );

        let turn2 = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            turn2.reasoning_content.as_deref(),
            Some("Need to update CSS.")
        );
        assert_eq!(turn2.message.tool_calls.as_deref().map(<[_]>::len), Some(1));

        let err = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .err()
            .expect("empty reasoning should fail");
        assert!(
            err.to_string()
                .contains("Chat Completions protocol: response has neither text nor tool calls"),
            "{err:#}"
        );

        let turn4 = client
            .complete(
                &CreateChatCompletionRequest::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .unwrap();
        assert!(turn4.message.tool_calls.is_none());
        assert_eq!(
            turn4.message.content,
            Some(ChatCompletionRequestAssistantMessageContent::Text(
                "Done.".into()
            ))
        );
    });
}

#[test]
fn streaming_responses_recovers_dsml_tool_calls_from_reasoning_and_rejects_empty_reasoning() {
    use async_openai::types::responses::{OutputItem, ReasoningItemContent, SummaryPart};

    let server = TestServer::start().unwrap();
    let mut client = test_client(&format!("http://{}", server.addr()));
    client.rate_limit_retry_budget = Duration::ZERO;

    let dsml_summary = "Inspect camera.\n\n\
<｜DSML｜ calls>\n\
<｜DSML｜ invoke name=\"read\">\n\
<｜DSML｜ parameter name=\"path\" string=\"true\">src/solar/camera.ts</｜DSML｜ parameter>\n\
</｜DSML｜ invoke>\n\
</｜DSML｜ calls>";

    let dsml_content = "Check todo.\n\
<｜DSML｜function_calls>\n\
<｜DSML｜invoke name=\"todo\">\n\
</｜DSML｜invoke>\n\
</｜DSML｜function_calls>";

    let completed_reasoning = |item: Value| {
        json!({
            "type": "response.completed",
            "sequence_number": 2,
            "response": {
                "id": "resp-dsml",
                "object": "response",
                "created_at": 0,
                "model": "deepseek/deepseek-v4.1-flash",
                "status": "completed",
                "output": [item]
            }
        })
        .to_string()
    };

    std::thread::scope(|scope| {
        scope.spawn(|| {
            // 1) Reasoning summary_text with trailing DSML (command-code DeepSeek shape)
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(&completed_reasoning(json!({
                    "type": "reasoning",
                    "id": "rs_1",
                    "status": "completed",
                    "summary": [{"type": "summary_text", "text": dsml_summary}]
                })))
                .unwrap();
            writer.finish();

            // 2) Reasoning content reasoning_text with trailing v3.2 DSML
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(&completed_reasoning(json!({
                    "type": "reasoning",
                    "id": "rs_2",
                    "status": "completed",
                    "summary": [],
                    "content": [{"type": "reasoning_text", "text": dsml_content}]
                })))
                .unwrap();
            writer.finish();

            // 3) Reasoning without DSML -> still fails validation
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut writer = req.start_sse().unwrap();
            writer
                .frame(&completed_reasoning(json!({
                    "type": "reasoning",
                    "id": "rs_3",
                    "status": "completed",
                    "summary": [{"type": "summary_text", "text": "Only thinking, no calls."}]
                })))
                .unwrap();
            writer.finish();
        });

        let token = CancellationToken::new();
        let turn1 = client
            .respond(
                &CreateResponse::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .unwrap();
        assert!(turn1.has_calls);
        assert_eq!(turn1.output.len(), 2);
        let OutputItem::Reasoning(reasoning) = &turn1.output[0] else {
            panic!("expected reasoning item first");
        };
        let SummaryPart::SummaryText(part) = &reasoning.summary[0];
        assert_eq!(part.text, "Inspect camera.");
        let OutputItem::FunctionCall(call) = &turn1.output[1] else {
            panic!("expected recovered function call");
        };
        assert_eq!(call.name, "read");
        assert_eq!(
            serde_json::from_str::<Value>(&call.arguments).unwrap(),
            json!({"path": "src/solar/camera.ts"})
        );

        let turn2 = client
            .respond(
                &CreateResponse::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .unwrap();
        assert!(turn2.has_calls);
        let OutputItem::Reasoning(reasoning) = &turn2.output[0] else {
            panic!("expected reasoning item first");
        };
        let ReasoningItemContent::ReasoningText(part) = &reasoning.content.as_deref().unwrap()[0];
        assert_eq!(part.text, "Check todo.");
        let OutputItem::FunctionCall(call) = &turn2.output[1] else {
            panic!("expected recovered function call");
        };
        assert_eq!(call.name, "todo");
        assert_eq!(call.arguments, "{}");

        let err = client
            .respond(
                &CreateResponse::default(),
                &token,
                &mut || Ok(()),
                &mut |_| {},
            )
            .err()
            .expect("empty reasoning should fail");
        assert!(
            err.to_string()
                .contains("Responses protocol: response has neither text nor tool calls"),
            "{err:#}"
        );
    });
}
