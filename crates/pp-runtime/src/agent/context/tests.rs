use super::*;
use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls, ChatCompletionRequestMessage,
    FunctionCall,
};
use async_openai::types::responses as r;
use pp_core::context::estimate_tokens;

const INCOMPLETE: &str = "cannot compact: unsupported or incomplete history";

fn chat_system(text: &str) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::System(
        async_openai::types::chat::ChatCompletionRequestSystemMessage {
            content: text.into(),
            name: None,
        },
    )
}

fn chat_user(text: &str) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::User(
        async_openai::types::chat::ChatCompletionRequestUserMessage {
            content: text.into(),
            name: None,
        },
    )
}

fn chat_assistant(text: &str) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::Assistant(
        async_openai::types::chat::ChatCompletionRequestAssistantMessage {
            content: Some(
                async_openai::types::chat::ChatCompletionRequestAssistantMessageContent::Text(
                    text.into(),
                ),
            ),
            ..Default::default()
        },
    )
}

fn chat_assistant_calls(ids: &[&str]) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::Assistant(
        async_openai::types::chat::ChatCompletionRequestAssistantMessage {
            tool_calls: Some(
                ids.iter()
                    .map(|id| {
                        ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
                            id: (*id).into(),
                            function: FunctionCall {
                                name: "read".into(),
                                arguments: format!("{{ \"path\" : \"{id}\" }}"),
                            },
                        })
                    })
                    .collect(),
            ),
            ..Default::default()
        },
    )
}

fn chat_tool(id: &str, text: &str) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::Tool(
        async_openai::types::chat::ChatCompletionRequestToolMessage {
            tool_call_id: id.into(),
            content: text.into(),
        },
    )
}

fn chat_summary_user() -> ChatCompletionRequestMessage {
    chat_user("[Context summary]\nremembered constraint\n[/Context summary]")
}

fn res_user(text: &str) -> r::InputItem {
    r::InputItem::EasyMessage(r::EasyInputMessage {
        role: r::Role::User,
        content: r::EasyInputContent::Text(text.into()),
        ..Default::default()
    })
}

fn res_reasoning(id: &str, encrypted: Option<&str>) -> r::InputItem {
    r::InputItem::Item(r::Item::Reasoning(r::ReasoningItem {
        id: Some(id.into()),
        summary: vec![r::SummaryPart::SummaryText(r::SummaryTextContent {
            text: "thought".into(),
        })],
        content: None,
        encrypted_content: encrypted.map(str::to_string),
        status: Some(r::OutputStatus::Completed),
    }))
}

fn res_assistant(id: &str, text: &str) -> r::InputItem {
    r::InputItem::Item(r::Item::Message(r::MessageItem::Output(r::OutputMessage {
        id: id.into(),
        role: r::AssistantRole::Assistant,
        status: r::OutputStatus::Completed,
        phase: None,
        content: vec![r::OutputMessageContent::OutputText(r::OutputTextContent {
            annotations: Vec::new(),
            logprobs: None,
            text: text.into(),
        })],
    })))
}

fn res_call(call_id: &str) -> r::InputItem {
    r::InputItem::Item(r::Item::FunctionCall(r::FunctionToolCall {
        call_id: call_id.into(),
        name: "read".into(),
        arguments: format!("{{ \"path\" : \"{call_id}\" }}"),
        id: Some(format!("provider-{call_id}")),
        status: Some(r::OutputStatus::Completed),
        namespace: None,
        caller: None,
        r#async: None,
    }))
}

fn res_output(call_id: &str, text: &str) -> r::InputItem {
    r::InputItem::Item(r::Item::FunctionCallOutput(
        r::FunctionCallOutputItemParam {
            call_id: Some(call_id.into()),
            output: r::FunctionCallOutput::Text(text.into()),
            id: None,
            status: None,
            name: None,
            namespace: None,
            caller: None,
        },
    ))
}

fn unsupported_chat() -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::Function(
        async_openai::types::chat::ChatCompletionRequestFunctionMessage {
            name: "legacy".into(),
            content: Some("result".into()),
        },
    )
}

fn unsupported_response_item() -> r::InputItem {
    r::InputItem::Item(r::Item::WebSearchCall(r::WebSearchToolCall {
        action: None,
        id: "web-1".into(),
        status: r::WebSearchCallStatus::Completed,
    }))
}

fn assert_incomplete_chat(messages: Vec<ChatCompletionRequestMessage>) {
    let error = completion_boundaries(&messages).unwrap_err().to_string();
    assert_eq!(error, INCOMPLETE);
}

fn assert_incomplete_responses(items: Vec<r::InputItem>) {
    let error = response_boundaries(&items).unwrap_err().to_string();
    assert_eq!(error, INCOMPLETE);
}

fn chat_exchange_boundaries_and_summaries_case() {
    {
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user("second"),
            chat_assistant("answer two"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![3, 5]);
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("read both"),
            chat_assistant_calls(&["a", "b"]),
            chat_tool("a", "result a"),
            chat_tool("b", "result b"),
            chat_user("second"),
            chat_assistant("answer two"),
        ];
        // The boundary sits after the complete batch (index 5), never between
        // the two results or between the assistant and its results.
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![5, 7]);
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("task"),
            chat_assistant_calls(&["a"]),
            chat_tool("a", "result a"),
            chat_assistant_calls(&["b"]),
            chat_tool("b", "result b"),
            chat_assistant("final answer"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![4, 6, 7]);
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("read both"),
            chat_assistant_calls(&["a", "b"]),
            chat_tool("b", "result b"),
            chat_tool("a", "result a"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![5]);
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user("unanswered"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![3]);
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("part one"),
            chat_user("part two"),
            chat_assistant("answer"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![4]);
    }

    {
        assert_eq!(completion_boundaries(&[]).unwrap(), Vec::<usize>::new());
        let system_only = vec![chat_system("system")];
        assert_eq!(
            completion_boundaries(&system_only).unwrap(),
            Vec::<usize>::new()
        );
        let pending = vec![chat_system("system"), chat_user("unanswered")];
        assert_eq!(
            completion_boundaries(&pending).unwrap(),
            Vec::<usize>::new()
        );
    }

    {
        // A previously compacted history keeps its summary as an ordinary user
        // message: it joins the following assistant reply and is not treated as a
        // special boundary of its own.
        let messages = vec![
            chat_system("system"),
            chat_summary_user(),
            chat_assistant("kept reply"),
            chat_user("later"),
            chat_assistant("later reply"),
        ];
        assert_eq!(completion_boundaries(&messages).unwrap(), vec![3, 5]);
    }
}

fn chat_rejected_shapes_and_developer_boundaries_case() {
    let shapes: Vec<Vec<ChatCompletionRequestMessage>> = vec![
        // missing: a result is missing within the batch.
        vec![
            chat_system("system"),
            chat_user("read both"),
            chat_assistant_calls(&["a", "b"]),
            chat_tool("a", "result a"),
        ],
        // missing: a tail call has no result at all.
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&["a"]),
        ],
        // duplicate: the same call receives a duplicate result.
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&["a"]),
            chat_tool("a", "result a"),
            chat_tool("a", "result a again"),
        ],
        // orphan: a result has no matching call.
        vec![
            chat_system("system"),
            chat_user("question"),
            chat_assistant("answer"),
            chat_tool("unknown", "orphan"),
        ],
        // orphan: the batch contains an extra result that does not belong to it.
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&["a"]),
            chat_tool("a", "result a"),
            chat_tool("b", "orphan"),
        ],
        // unsupported legacy function message
        vec![
            chat_system("system"),
            chat_user("question"),
            unsupported_chat(),
        ],
        // system message outside first position
        vec![
            chat_system("system"),
            chat_user("question"),
            chat_system("mid-history system"),
            chat_assistant("answer"),
        ],
        // assistant between batch and results
        vec![
            chat_system("system"),
            chat_user("read both"),
            chat_assistant_calls(&["a", "b"]),
            chat_tool("a", "result a"),
            chat_assistant("answer before results complete"),
        ],
        // user between batch and results
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&["a"]),
            chat_user("interjected"),
            chat_tool("a", "result a"),
        ],
        // blank tool call id
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&[""]),
            chat_tool("", "result"),
        ],
        // developer message inside open tool batch
        vec![
            chat_system("system"),
            chat_user("read"),
            chat_assistant_calls(&["a"]),
            chat_developer("interjected developer note"),
            chat_tool("a", "result a"),
        ],
    ];
    for messages in shapes {
        assert_incomplete_chat(messages);
    }

    let dev_ok = vec![
        chat_system("system"),
        chat_user("question"),
        chat_assistant("answer one"),
        chat_developer("Todo list still has unfinished items:\n- [in_progress] step"),
        chat_assistant("answer two"),
        chat_developer("LSP diagnostics (late):\nerror"),
    ];
    assert_eq!(completion_boundaries(&dev_ok).unwrap(), vec![3, 5]);
    assert_eq!(chat_cutoff(&dev_ok, None).unwrap(), Some(3));
}

fn responses_exchange_groups_and_summaries_case() {
    {
        let items = vec![
            res_user("read both"),
            res_reasoning("reason-1", Some("encrypted-blob")),
            res_call("a"),
            res_call("b"),
            res_output("a", "result a"),
            res_output("b", "result b"),
            res_user("second"),
            res_assistant("msg-1", "answer two"),
        ];
        // The encrypted reasoning stays inside the same exchange as the calls it
        // precedes: the only boundary before the next user item sits after the
        // final result (index 6), never between reasoning and the calls.
        assert_eq!(response_boundaries(&items).unwrap(), vec![6, 8]);
    }

    {
        let items = vec![
            res_user("read both"),
            res_call("a"),
            res_call("b"),
            res_output("b", "result b"),
            res_output("a", "result a"),
        ];
        assert_eq!(response_boundaries(&items).unwrap(), vec![5]);
    }

    {
        let items = vec![
            res_user("task"),
            res_reasoning("reason-1", None),
            res_assistant("msg-1", "I will read"),
            res_call("a"),
            res_output("a", "result a"),
            res_user("next"),
            res_assistant("msg-2", "answer"),
        ];
        assert_eq!(response_boundaries(&items).unwrap(), vec![5, 7]);
    }

    {
        let items = vec![
            res_user("first"),
            res_reasoning("reason-1", Some("encrypted-blob")),
            res_assistant("msg-1", "answer one"),
            res_user("second"),
            res_reasoning("reason-2", None),
            res_assistant("msg-2", "answer two"),
        ];
        // The plain assistant output group only closes when the next user item
        // appears, so reasoning can never be cut from its output message.
        assert_eq!(response_boundaries(&items).unwrap(), vec![3, 6]);
    }

    {
        let items = vec![
            res_user("first"),
            res_reasoning("reason-1", None),
            res_assistant("msg-1", "answer one"),
        ];
        assert_eq!(response_boundaries(&items).unwrap(), vec![3]);
    }

    {
        let items = vec![
            res_user("first"),
            res_assistant("msg-1", "answer one"),
            res_user("unanswered"),
        ];
        assert_eq!(response_boundaries(&items).unwrap(), vec![2]);
    }

    {
        let items = vec![
            res_user("[Context summary]\nremembered constraint\n[/Context summary]"),
            res_reasoning("reason-1", None),
            res_assistant("msg-1", "kept reply"),
            res_user("later"),
            res_assistant("msg-2", "later reply"),
        ];
        assert_eq!(response_boundaries(&items).unwrap(), vec![3, 5]);
    }
}

fn responses_rejected_shapes_and_developer_boundaries_case() {
    let shapes: Vec<Vec<r::InputItem>> = vec![
        // missing: a result is missing within the batch.
        vec![
            res_user("read both"),
            res_call("a"),
            res_call("b"),
            res_output("a", "result a"),
        ],
        // missing: a tail call has no result at all.
        vec![res_user("read"), res_call("a")],
        // duplicate: the same call receives a duplicate result.
        vec![
            res_user("read"),
            res_call("a"),
            res_output("a", "result a"),
            res_output("a", "result a again"),
        ],
        // orphan: a result has no matching call.
        vec![
            res_user("question"),
            res_assistant("msg-1", "answer"),
            res_output("unknown", "orphan"),
        ],
        // orphan: the batch contains an extra result that does not belong to it.
        vec![
            res_user("read"),
            res_call("a"),
            res_output("a", "result a"),
            res_output("b", "orphan"),
        ],
        // unsupported web search item
        vec![res_user("question"), unsupported_response_item()],
        // Reusing an already-answered call_id while the same batch is still open
        vec![
            res_user("read"),
            res_call("a"),
            res_call("b"),
            res_output("a", "result one"),
            res_call("a"),
            res_output("b", "result b"),
            res_output("a", "result two"),
        ],
        // developer message mid-batch
        vec![
            res_user("read"),
            res_call("a"),
            res_developer("interjected developer note"),
            res_output("a", "result a"),
        ],
        vec![res_user("task"), res_reasoning("reason", Some("encrypted"))],
        vec![
            res_user("task"),
            res_reasoning("reason", None),
            res_user("next"),
        ],
        vec![
            res_user("task"),
            res_call(" a "),
            res_output("a", "wrong identity"),
        ],
    ];
    for items in shapes {
        assert_incomplete_responses(items);
    }

    // Chat consecutive call_ids & trailing assistant & converted assistant & developer boundaries
    assert_incomplete_chat(vec![
        chat_system("system"),
        chat_user("task"),
        chat_assistant_calls(&["a"]),
        chat_assistant_calls(&["b"]),
        chat_tool("a", "one"),
        chat_tool("b", "two"),
    ]);
    assert_incomplete_chat(vec![
        chat_system("system"),
        chat_user("task"),
        chat_assistant_calls(&[" a "]),
        chat_tool("a", "wrong identity"),
    ]);

    let chat_reused = vec![
        chat_system("system"),
        chat_user("read"),
        chat_assistant_calls(&["a"]),
        chat_tool("a", "result one"),
        chat_assistant_calls(&["a"]),
        chat_tool("a", "result two"),
    ];
    assert_eq!(completion_boundaries(&chat_reused).unwrap(), vec![4, 6]);
    assert_eq!(chat_cutoff(&chat_reused, None).unwrap(), Some(4));

    let res_reused = vec![
        res_user("read"),
        res_call("a"),
        res_output("a", "result one"),
        res_call("a"),
        res_output("a", "result two"),
    ];
    assert_eq!(response_boundaries(&res_reused).unwrap(), vec![3, 5]);
    assert_eq!(response_cutoff(&res_reused, None).unwrap(), Some(3));

    let trailing = vec![
        res_user("read"),
        res_call("a"),
        res_output("a", "result a"),
        res_assistant("msg-1", "final answer"),
    ];
    assert_eq!(response_boundaries(&trailing).unwrap(), vec![3, 4]);

    let converted = vec![
        res_user("question"),
        res_assistant_easy("reply"),
        res_user("next"),
        res_assistant("native", "next reply"),
    ];
    assert_eq!(response_boundaries(&converted).unwrap(), vec![2, 4]);
    assert_eq!(response_cutoff(&converted, None).unwrap(), Some(2));

    let dev_res = vec![
        res_user("question"),
        res_assistant("msg-1", "answer one"),
        res_developer("Todo list still has unfinished items:\n- [in_progress] step"),
        res_assistant("msg-2", "answer two"),
        res_structured_developer("LSP diagnostics (late):\nerror"),
    ];
    assert_eq!(response_boundaries(&dev_res).unwrap(), vec![2, 4]);
    assert_eq!(response_cutoff(&dev_res, None).unwrap(), Some(2));
}

fn chat_developer(text: &str) -> ChatCompletionRequestMessage {
    ChatCompletionRequestMessage::Developer(
        async_openai::types::chat::ChatCompletionRequestDeveloperMessage {
            content: text.into(),
            name: None,
        },
    )
}

fn res_assistant_easy(text: &str) -> r::InputItem {
    r::InputItem::EasyMessage(r::EasyInputMessage {
        role: r::Role::Assistant,
        content: r::EasyInputContent::Text(text.into()),
        ..Default::default()
    })
}

fn res_developer(text: &str) -> r::InputItem {
    r::InputItem::EasyMessage(r::EasyInputMessage {
        role: r::Role::Developer,
        content: text.into(),
        ..Default::default()
    })
}

fn res_structured_developer(text: &str) -> r::InputItem {
    r::InputItem::Item(r::Item::Message(r::MessageItem::Input(r::InputMessage {
        content: vec![r::InputContent::InputText(r::InputTextContent {
            text: text.into(),
            prompt_cache_breakpoint: None,
        })],
        role: r::InputRole::Developer,
        status: None,
    })))
}

fn chat_cutoff(
    messages: &[ChatCompletionRequestMessage],
    context_window: Option<u64>,
) -> Result<Option<usize>> {
    let boundaries = completion_boundaries(messages)?;
    let budget = retained_suffix_budget(context_window);
    select_cutoff(&boundaries, budget, |index| {
        let suffix = &messages[index..];
        estimate_tokens(&suffix)
    })
}

fn response_cutoff(items: &[r::InputItem], context_window: Option<u64>) -> Result<Option<usize>> {
    let boundaries = response_boundaries(items)?;
    let budget = retained_suffix_budget(context_window);
    select_cutoff(&boundaries, budget, |index| {
        let suffix = &items[index..];
        estimate_tokens(&suffix)
    })
}

fn chat_retention_cutoffs_and_budgets_case() {
    {
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user("second"),
            chat_assistant("answer two"),
            chat_user("third"),
            chat_assistant("answer three"),
        ];
        // Every exchange is small, so the earliest safe cutoff (right after the
        // first complete exchange) already fits the default budget.
        assert_eq!(chat_cutoff(&messages, None).unwrap(), Some(3));
        assert_eq!(chat_cutoff(&messages, Some(1_000_000)).unwrap(), Some(3));
    }

    {
        let big = "x".repeat(55_000);
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user(&big),
            chat_assistant("answer two"),
            chat_user("third"),
            chat_assistant("answer three"),
        ];
        // The suffix from cutoff 3 holds the huge second exchange.
        let suffix = &messages[3..];
        let suffix_tokens = estimate_tokens(&suffix).unwrap();
        assert!(suffix_tokens > 16_384);
        // Unknown capacity keeps the fixed 16384 budget instead of an unlimited one.
        assert_eq!(chat_cutoff(&messages, None).unwrap(), Some(5));
        // The budget is capped at 16384 rather than growing with window/5.
        assert_eq!(chat_cutoff(&messages, Some(1_000_000)).unwrap(), Some(5));
        // A smaller exchange exercises window/5 below the fixed cap.
        let mut messages = messages;
        messages[3] = chat_user(&"x".repeat(1000));
        let suffix_tokens = estimate_tokens(&&messages[3..]).unwrap();
        // An exact fit keeps the earliest cutoff.
        assert_eq!(
            chat_cutoff(&messages, Some(5 * suffix_tokens)).unwrap(),
            Some(3)
        );
        // One token short pushes the cutoff to the next boundary.
        assert_eq!(
            chat_cutoff(&messages, Some(5 * (suffix_tokens - 1))).unwrap(),
            Some(5)
        );
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user("second"),
            chat_assistant("answer two"),
        ];
        // Even a near-zero budget never splits the retained exchange: the cutoff
        // falls on the only candidate boundary rather than inside the suffix.
        assert_eq!(chat_cutoff(&messages, Some(5)).unwrap(), Some(3));
    }

    {
        let messages = vec![
            chat_system("system"),
            chat_user("first"),
            chat_assistant("answer one"),
            chat_user("second"),
            chat_assistant("answer two"),
            chat_user("unanswered"),
        ];
        assert_eq!(chat_cutoff(&messages, None).unwrap(), Some(3));
    }

    {
        // A stored summary is regular history: it can be re-summarized together
        // with the exchanges that follow it, never pinned as a fixed prefix.
        let messages = vec![
            chat_system("system"),
            chat_summary_user(),
            chat_assistant("kept reply"),
            chat_user("later"),
            chat_assistant("later reply"),
        ];
        assert_eq!(chat_cutoff(&messages, None).unwrap(), Some(3));
        let only_summary = vec![
            chat_system("system"),
            chat_summary_user(),
            chat_assistant("kept reply"),
        ];
        assert_eq!(chat_cutoff(&only_summary, None).unwrap(), None::<usize>);
    }
}

fn responses_retention_cutoffs_and_budgets_case() {
    {
        let items = vec![
            res_user("first"),
            res_call("a"),
            res_output("a", "result a"),
            res_user("second"),
            res_assistant("msg-1", "answer two"),
        ];
        assert_eq!(response_cutoff(&items, None).unwrap(), Some(3));
    }

    {
        let big = "x".repeat(55_000);
        let items = vec![
            res_user("first"),
            res_call("a"),
            res_output("a", "result a"),
            res_user(&big),
            res_assistant("msg-1", "answer two"),
            res_user("third"),
            res_assistant("msg-2", "answer three"),
        ];
        // The suffix from cutoff 3 holds the oversized middle exchange, so the
        // cutoff moves to the next boundary and keeps the last exchange intact.
        assert_eq!(response_cutoff(&items, None).unwrap(), Some(5));
        assert_eq!(response_cutoff(&items, Some(1_000_000)).unwrap(), Some(5));
    }

    {
        let items = vec![
            res_user("first"),
            res_call("a"),
            res_output("a", "result a"),
            res_user("second"),
            res_reasoning("reason-2", Some("opaque-native-state")),
            res_call("b"),
            res_output("b", "result b"),
        ];
        let cutoff = response_cutoff(&items, None).unwrap().unwrap();
        assert_eq!(cutoff, 3);
        // The retained suffix keeps the whole second exchange, encrypted reasoning
        // included, exactly as it appeared in the native history.
        let suffix = &items[cutoff..];
        assert_eq!(suffix.len(), 4);
        let r::InputItem::Item(r::Item::Reasoning(reasoning)) = &suffix[1] else {
            panic!("retained suffix must keep the native reasoning item");
        };
        assert_eq!(
            reasoning.encrypted_content.as_deref(),
            Some("opaque-native-state")
        );
    }

    {
        let items = vec![
            res_user("first"),
            res_call("a"),
            res_output("a", "result a"),
            res_user("second"),
            res_assistant("msg-1", "answer two"),
        ];
        assert_eq!(response_cutoff(&items, Some(5)).unwrap(), Some(3));
    }
}

#[test]
fn context_cutoff_selection_and_automatic_candidate_thresholds() {
    let mut spec = SummarySpec {
        edit_mode: pp_config::config::EditMode::Replace,
        fallback: None,
        fallback_used: &std::cell::Cell::new(false),
        summary_think_level: pp_core::model::ThinkLevel::None,
        fallback_system_without_tools: None,
        cutoff: 0,
        instruction: "",
        output_limit: 0,
        context_window: Some(32768),
        threshold_percent: 80,
        automatic: true,
        before_tokens: 30000,
    };
    // 32768 * 80% = 26214.4: the integer just below must remain acceptable.
    assert!(candidate_accepted(&spec, 26214));
    assert!(!candidate_accepted(&spec, 26215));
    spec.before_tokens = 26214;
    assert!(!candidate_accepted(&spec, 26214));
    spec.context_window = Some(10000);
    spec.before_tokens = 12000;
    assert!(!candidate_accepted(&spec, 8000));
    assert!(candidate_accepted(&spec, 7999));

    let cheap = |_: usize| Ok(0_u64);
    assert_eq!(select_cutoff(&[], 100, cheap).unwrap(), None::<usize>);
    assert_eq!(select_cutoff(&[5], u64::MAX, cheap).unwrap(), None::<usize>);

    let cost = |boundary: usize| {
        Ok(match boundary {
            3 => 100_u64,
            5 => 50,
            _ => 10,
        })
    };
    assert_eq!(select_cutoff(&[3, 5, 7], 100, cost).unwrap(), Some(3));
    assert_eq!(select_cutoff(&[3, 5, 7], 50, cost).unwrap(), Some(5));
    assert_eq!(select_cutoff(&[3, 5, 7], 99, cost).unwrap(), Some(5));
    assert_eq!(select_cutoff(&[3, 5, 7], 1, cost).unwrap(), Some(5));
}

#[test]
fn context_exchange_boundaries_and_summaries_both_protocols() {
    chat_exchange_boundaries_and_summaries_case();
    responses_exchange_groups_and_summaries_case();
}

#[test]
fn context_rejected_shapes_and_developer_boundaries_both_protocols() {
    chat_rejected_shapes_and_developer_boundaries_case();
    responses_rejected_shapes_and_developer_boundaries_case();
}

#[test]
fn context_retention_cutoffs_and_budgets_both_protocols() {
    chat_retention_cutoffs_and_budgets_case();
    responses_retention_cutoffs_and_budgets_case();
}
